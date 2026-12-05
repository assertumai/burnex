import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';
import type { Context } from 'cordis';

import { Runs } from '../src/pages/Runs';
import { bindRouterKernel } from '../src/router';
import type { Overview, RunOverview } from '../src/api';

/**
 * Список прогонов как рабочая поверхность (`ui-dashboard`, «Список прогонов —
 * рабочая поверхность»): бейджи состояния, ждущие первыми, быстрые виды с
 * числами, вид из адреса страницы, относительное время с точным рядом, цена,
 * названная оценкой. Порядок и отбор — `test/ui-runs-view.test.ts`; здесь —
 * то, что из них видно на странице.
 */

bindRouterKernel({
  routes: {
    get: () => ({ table: [{ id: 'r-run', path: '/runs/:projectKey/:runId', target: { kind: 'screen', id: 'screen-run' } }] }),
  },
} as unknown as Context);

const BASE = { abandoned: false, swept: false, filesGone: false, unreadable: false } as const;

function run(fields: Partial<RunOverview> & Pick<RunOverview, 'runId'>): RunOverview {
  return { shortId: fields.runId, pipeline: fields.runId, running: false, ...BASE, ...fields };
}

function overview(): Overview {
  return {
    generatedAt: '2026-11-11T12:00:00Z',
    projects: [
      {
        key: 'k',
        path: '/work/shop',
        runs: [
          run({ runId: 'deploy', status: 'success', startedAt: '2026-11-11T11:00:00Z', finishedAt: '2026-11-11T11:00:05Z' }),
          run({ runId: 'nightly', status: 'failed', startedAt: '2026-11-11T10:00:00Z', finishedAt: '2026-11-11T10:00:04Z', failure: { job: 'tests', step: 'unit' } }),
          run({
            runId: 'release', status: 'running', running: true, startedAt: '2026-11-11T09:00:00Z',
            awaiting: [{ wait_id: 'w1', job: 'gate', step: 'approve', outcomes: {}, since: '2026-11-11T09:01:00Z' }],
          }),
          run({ runId: 'reindex', status: 'running', running: true, startedAt: '2026-11-11T11:30:00Z', current: { job: 'index' } }),
        ],
      },
    ],
  };
}

function withWindow(search: string, body: () => void): void {
  const globals = globalThis as Record<string, unknown>;
  const previous = globals['window'];
  globals['window'] = { location: { search, pathname: '/runs' }, localStorage: { getItem: () => null } };
  try {
    body();
  } finally {
    globals['window'] = previous;
  }
}

/** Прогоны списка по порядку строк — по ссылкам на страницу прогона. */
function rowNames(markup: string): string[] {
  const names = [...markup.matchAll(/href="\/runs\/k\/([^"]+)"/g)].map((match) => match[1] ?? '');
  return names.filter((name, index) => names.indexOf(name) === index);
}

describe('runs: список как рабочая поверхность', () => {
  it('ждущий человека прогон стоит первым, затем остальные — свежие сверху', () => {
    withWindow('', () => {
      const markup = renderToStaticMarkup(<Runs overview={overview()} navigate={() => {}} />);
      assert.deepEqual(rowNames(markup), ['release', 'reindex', 'deploy', 'nightly']);
    });
  });

  it('состояние показано бейджем со словом, а не цветной точкой; у ждущего — «Needs input»', () => {
    withWindow('', () => {
      const markup = renderToStaticMarkup(<Runs overview={overview()} navigate={() => {}} />);
      assert.match(markup, /sc-status sc-status--waiting[^>]*>.*?<span class="sc-status-label">Needs input<\/span>/s);
      assert.match(markup, /sc-status--running[^>]*>.*?<span class="sc-status-label">Running<\/span>/s);
      assert.match(markup, /sc-status--failed[^>]*>.*?<span class="sc-status-label">Failed<\/span>/s);
      assert.match(markup, /sc-status--success[^>]*>.*?<span class="sc-status-label">Succeeded<\/span>/s);
    });
  });

  it('быстрые виды несут числа и сообщают, какой выбран', () => {
    withWindow('', () => {
      const markup = renderToStaticMarkup(<Runs overview={overview()} navigate={() => {}} />);
      const chips = [...markup.matchAll(/<button[^>]*class="runs-view[^"]*"[^>]*aria-pressed="(true|false)"[^>]*>(.*?)<\/button>/gs)].map(
        (match) => [(match[2] ?? '').replace(/<svg.*?<\/svg>/gs, '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim(), match[1]],
      );
      assert.deepEqual(chips, [
        ['All 4', 'true'],
        ['Needs you 1', 'false'],
        ['Running 1', 'false'],
        ['Failed 1', 'false'],
      ]);
    });
  });

  it('вид списка восстанавливается из адреса страницы', () => {
    withWindow('?view=failed', () => {
      const markup = renderToStaticMarkup(<Runs overview={overview()} navigate={() => {}} />);
      assert.deepEqual(rowNames(markup), ['nightly']);
    });
    withWindow('?q=rein', () => {
      const markup = renderToStaticMarkup(<Runs overview={overview()} navigate={() => {}} />);
      assert.deepEqual(rowNames(markup), ['reindex']);
      assert.match(markup, /type="search"[^>]*value="rein"/);
    });
  });

  it('время — относительное, с точным в элементе time; цена названа оценкой', () => {
    withWindow('', () => {
      const markup = renderToStaticMarkup(<Runs overview={overview()} navigate={() => {}} />);
      assert.match(markup, /<time datetime="2026-11-11T11:00:00Z" title="[^"]+">[^<]+<\/time>/i);
      assert.match(markup, /Est\. cost/);
      assert.doesNotMatch(markup, /sort-button[^>]*>Cost</);
    });
  });

  it('строка ведёт на прогон ссылкой в имени, а место отказа названо под бейджем', () => {
    withWindow('', () => {
      const markup = renderToStaticMarkup(<Runs overview={overview()} navigate={() => {}} />);
      assert.match(markup, /href="\/runs\/k\/nightly"/);
      assert.match(markup, /class="run-where"[^>]*>.*?tests.*?unit/s);
    });
  });

  it('без единого прогона — пустое состояние, а не пустая таблица', () => {
    withWindow('', () => {
      const markup = renderToStaticMarkup(<Runs overview={{ generatedAt: '', projects: [] }} navigate={() => {}} />);
      assert.doesNotMatch(markup, /<table/);
    });
  });
});
