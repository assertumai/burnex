import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import type { Context } from 'cordis';

import { DOCS_URL, FIRST_STEPS, Home, homeStats, homeView, RECENT_FAILURES_LIMIT } from '../src/pages/Home';
import { bindRouterKernel } from '../src/router';
import type { AwaitingDecision, Overview, ProposalsStreamEvent, RunOverview, RunUsageOverview } from '../src/api';

/**
 * Экран «Home» (`ui-dashboard`, «Корень витрины — обзор происходящего»): что ждёт
 * человека, что идёт, что недавно упало и сколько потрачено за сегодня; без
 * единого прогона — первые шаги. Свёртка обзора — чистые функции, проверяются
 * без DOM; разметка — статическим рендером, как и у прочих страниц витрины.
 */

const TABLE = [
  { id: 'r-runs', path: '/runs', target: { kind: 'screen', id: 'screen-runs' } },
  { id: 'r-run', path: '/runs/:projectKey/:runId', target: { kind: 'screen', id: 'screen-run' } },
  { id: 'r-decisions', path: '/decisions', target: { kind: 'screen', id: 'screen-decisions' } },
  { id: 'r-projects', path: '/projects', target: { kind: 'screen', id: 'screen-projects' } },
];
bindRouterKernel({ routes: { get: () => ({ table: TABLE }) } } as unknown as Context);

const NOW = new Date('2026-10-31T12:00:00Z');

const BASE = { abandoned: false, swept: false, filesGone: false, unreadable: false } as const;

function wait(id: string, since: string, prompt?: string): AwaitingDecision {
  return { wait_id: id, job: 'gate', step: 'approve', outcomes: {}, since, ...(prompt === undefined ? {} : { prompt }) };
}

function run(fields: Partial<RunOverview> & Pick<RunOverview, 'runId'>): RunOverview {
  return { shortId: fields.runId, pipeline: 'p', running: false, ...BASE, ...fields };
}

function overview(): Overview {
  return {
    generatedAt: NOW.toISOString(),
    projects: [
      {
        key: 'a',
        path: '/tmp/shop',
        runs: [
          run({ runId: 'a-1', pipeline: 'reindex', running: true, startedAt: '2026-10-31T10:00:00Z', usage: { billableTokens: 10, costUsd: 1.5 } as RunUsageOverview, costLimitUsd: 5, current: { job: 'index' } }),
          run({ runId: 'a-2', startedAt: '2026-10-30T10:00:00Z', usage: { billableTokens: 10, costUsd: 9 } as RunUsageOverview }),
          run({ runId: 'a-3', pipeline: 'nightly', status: 'failed', startedAt: '2026-10-31T09:00:00Z', finishedAt: '2026-10-31T09:01:00Z', failure: { job: 'tests', step: 'unit', reason: 'код возврата 2 вместо 0', cause: 'expect_failed', check: { predicate: 'exit_code', expected: 0, actual: 2 } } }),
          run({ runId: 'a-5', pipeline: 'index', status: 'failed', interrupted: true, startedAt: '2026-10-30T08:00:00Z', finishedAt: '2026-10-30T08:01:00Z', failure: { job: 'scan', reason: 'runner завершился без терминальной записи журнала' } }),
          run({ runId: 'a-4', pipeline: 'old', status: 'failed', startedAt: '2026-10-01T09:00:00Z', finishedAt: '2026-10-01T09:01:00Z' }),
        ],
      },
      {
        key: 'b',
        runs: [
          run({ runId: 'b-1', pipeline: 'release', running: true, startedAt: '2026-10-31T11:00:00Z', awaiting: [wait('w1', '2026-10-31T11:30:00Z', 'Ship it?')] }),
          run({ runId: 'b-2', pipeline: 'migrate', running: true, startedAt: '2026-10-31T11:00:00Z', awaiting: [wait('w2', '2026-10-31T11:10:00Z')] }),
          run({ runId: 'b-3', pipeline: 'lost', running: true, abandoned: true, startedAt: '2026-10-31T08:00:00Z' }),
        ],
      },
    ],
  };
}

function proposals(): ProposalsStreamEvent {
  const record = (id: string, state: 'pending' | 'accepted'): ProposalsStreamEvent['projects'][number]['records'][number] =>
    ({ id, target: 't', action: 'create', origin: {}, baseFingerprint: null, state, createdAt: NOW.toISOString() });
  return {
    projects: [
      { projectKey: 'a', records: [record('p1', 'pending'), record('p2', 'accepted')], invalid: [] },
      { projectKey: 'b', records: [record('p3', 'pending')], invalid: [] },
    ],
  };
}

/** Тот же обзор, но «сегодня» — настоящие часы: `Home` берёт время сам. */
function liveOverview(): Overview {
  const base = overview();
  const today = new Date().toISOString();
  // Прерванный прогон — позавчера: в окне недавних отказов, но не сегодня.
  const earlier = new Date(Date.now() - 2 * 24 * 60 * 60 * 1000).toISOString();
  return {
    ...base,
    projects: base.projects.map((project) => ({
      ...project,
      runs: project.runs.map((entry) =>
        entry.runId === 'a-1' ? { ...entry, startedAt: today } : entry.runId === 'a-3'
            ? { ...entry, startedAt: today, finishedAt: today }
            : entry.runId === 'a-5'
              ? { ...entry, startedAt: earlier, finishedAt: earlier }
              : entry,
      ),
    })),
  };
}

describe('home: свёртка чисел', () => {
  it('считает проекты, идущие прогоны, ожидания, предложения и сегодняшний расход', () => {
    assert.deepEqual(homeStats(overview(), proposals(), NOW), {
      projects: 2,
      running: 4,
      awaiting: 2,
      pendingProposals: 2,
      runsToday: 5,
      costToday: 1.5,
    });
  });

  it('без данных — нули, а не отказ', () => {
    assert.deepEqual(homeStats(undefined, undefined, NOW), {
      projects: 0, running: 0, awaiting: 0, pendingProposals: 0, runsToday: 0, costToday: 0,
    });
  });
});

describe('home: обзор работы', () => {
  it('ждущие решения — отдельно от идущих, дольше всех ждущий первым', () => {
    const view = homeView(overview(), NOW);
    assert.deepEqual(view.waiting.map((entry) => entry.waitId), ['w2', 'w1']);
    // Идёт только тот, кто не ждёт человека и не оборван.
    assert.deepEqual(view.running.map((entry) => entry.run.runId), ['a-1']);
    assert.equal(view.running[0]?.projectName, 'shop');
  });

  it('недавние отказы — только за неделю и не больше предела', () => {
    const view = homeView(overview(), NOW);
    assert.deepEqual(view.failures.map((entry) => entry.run.runId), ['a-3', 'a-5']);

    const many: Overview = {
      generatedAt: NOW.toISOString(),
      projects: [
        {
          key: 'a',
          runs: Array.from({ length: RECENT_FAILURES_LIMIT + 3 }, (_, index) =>
            run({ runId: `f-${index}`, status: 'failed', startedAt: `2026-10-31T0${index}:00:00Z`, finishedAt: `2026-10-31T0${index}:30:00Z` }),
          ),
        },
      ],
    };
    const failures = homeView(many, NOW).failures.map((entry) => entry.run.runId);
    assert.equal(failures.length, RECENT_FAILURES_LIMIT);
    assert.equal(failures[0], `f-${RECENT_FAILURES_LIMIT + 2}`, 'свежий отказ первым');
  });

  it('расход за сегодня называет прогоны без цены, а потолок складывается по идущим прогонам с потолком', () => {
    const view = homeView(overview(), NOW);
    // Сегодня начаты a-1, a-3, b-1, b-2, b-3; цена сообщена только у a-1.
    assert.deepEqual(view.today, { runs: 5, costUsd: 1.5, estimated: false, unpriced: 4 });
    assert.deepEqual(view.cap, { usedUsd: 1.5, limitUsd: 5, runs: 1 });
  });

  it('оценка по прейскуранту помечает сумму оценкой; без потолков потолка нет', () => {
    const estimated: Overview = {
      generatedAt: NOW.toISOString(),
      projects: [
        { key: 'a', runs: [run({ runId: 'e-1', running: true, startedAt: '2026-10-31T10:00:00Z', usage: { billableTokens: 1, costUsd: 2, costSource: 'estimated' } as unknown as RunUsageOverview })] },
      ],
    };
    const view = homeView(estimated, NOW);
    assert.equal(view.today.estimated, true);
    assert.equal(view.cap, undefined);
  });

  it('без обзора — пустой вид, а не отказ', () => {
    assert.deepEqual(homeView(undefined, NOW), {
      waiting: [], running: [], failures: [], recent: [], today: { runs: 0, costUsd: 0, estimated: false, unpriced: 0 }, cap: undefined,
    });
  });
});

describe('home: разметка', () => {
  it('плитки ведут туда, где число раскрыто; плитки «Projects» нет — проекты не число дня', () => {
    const markup = renderToStaticMarkup(<Home overview={liveOverview()} proposals={proposals()} navigate={() => {}} />);
    assert.match(markup, /<a class="home-tile home-tile--attention" href="\/decisions">/);
    assert.match(markup, /href="\/runs\?view=running"/);
    assert.match(markup, /href="\/runs\?view=failed"/);
    assert.doesNotMatch(markup, /home-tile-label">Projects</);
    // Маршрута на Usage в таблице нет — плитка остаётся с причиной, а не исчезает.
    assert.match(markup, /no route: no active route leads to target screen:screen-usage/);
    assert.match(markup, /Spent today \(est\.\)/);
    assert.match(markup, /\$1\.50/);
  });

  it('разделы называют ожидание, идущий прогон с местом и потолком и отказ с причиной', () => {
    const markup = renderToStaticMarkup(<Home overview={liveOverview()} proposals={proposals()} navigate={() => {}} />);
    assert.match(markup, /Ship it\?/);
    assert.match(markup, /href="\/runs\/b\/b-1"/);
    assert.match(markup, /Decide/);
    assert.match(markup, /reindex/);
    assert.match(markup, /of \$5\.00/);
    assert.match(markup, /tests/);
    // Отказ назван по-английски по перечням движка; русский текст движка на главной не показывается.
    assert.match(markup, /Exited with code 2/);
    assert.match(markup, /Interrupted — the engine process stopped/);
    assert.doesNotMatch(markup, /[а-яё]/i);
    // Заголовки идут по порядку: один h1 страницы, разделы — h2.
    assert.equal(markup.match(/<h1/g)?.length, 1);
    assert.match(markup, /<h2[^>]*>Needs you/);
    assert.match(markup, /<h2[^>]*>Running now/);
    assert.match(markup, /<h2[^>]*>Recent failures/);
  });

  it('без единого проекта — первые шаги: три копируемые команды и ссылка на документацию', () => {
    const markup = renderToStaticMarkup(<Home overview={{ generatedAt: NOW.toISOString(), projects: [] }} proposals={undefined} navigate={() => {}} />);
    assert.deepEqual(FIRST_STEPS.map((step) => step.command.split(' ').slice(0, 2).join(' ')), ['burnex init', 'burnex lint', 'burnex run']);
    for (const step of FIRST_STEPS) {
      assert.ok(markup.includes(`aria-label="Copy command: ${step.command}"`), `кнопка копирования для «${step.command}»`);
    }
    assert.ok(markup.includes(`href="${DOCS_URL}"`));
    assert.doesNotMatch(markup, /home-tile/, 'без прогонов плитки с нулями не показываются');
  });

  it('до прихода обзора — «Loading…», а не нули и не первые шаги', () => {
    const markup = renderToStaticMarkup(<Home overview={undefined} proposals={undefined} navigate={() => {}} />);
    assert.match(markup, /Loading…/);
    assert.doesNotMatch(markup, /home-tile|home-onboarding/);
  });
});
