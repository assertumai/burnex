import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import type { Context } from 'cordis';

import type { Overview, PipelineView, RunOverview, RunSnapshot, ScheduleOverview } from '../src/api';
import { CANCEL_RUN_CONSEQUENCE, CANCEL_RUN_QUESTION, CancelRunButton, requestCancel } from '../src/components/CancelRun';
import { ConfigNotice, configProblemPlace } from '../src/components/ConfigNotice';
import { groupFailures } from '../src/failureGroups';
import { Home, homeView } from '../src/pages/Home';
import { sharedFailure } from '../src/pages/Pipelines';
import { RunDetail } from '../src/pages/RunDetail';
import { failedRemovals } from '../src/pages/Runs';
import { ScheduleList } from '../src/pages/Schedule';
import { SecretsList } from '../src/pages/Secrets';
import { bindRouterKernel } from '../src/router';
import { mapViewSearch, parseMapView } from '../src/runView';

/**
 * Правки по ручной проверке витрины: отмена живого прогона, продолженный
 * отказ, одна запись о беде конфигурации, спокойные пустые состояния,
 * «Run now» расписания и вид карты прогона в адресе. Как и остальные тесты
 * витрины — статический рендер и чистые функции: клика в тестах нет.
 */

const TABLE = [
  { id: 'r-runs', path: '/runs', target: { kind: 'screen', id: 'screen-runs' } },
  { id: 'r-run', path: '/runs/:projectKey/:runId', target: { kind: 'screen', id: 'screen-run' } },
  { id: 'r-decisions', path: '/decisions', target: { kind: 'screen', id: 'screen-decisions' } },
];
bindRouterKernel({ routes: { get: () => ({ table: TABLE }) } } as unknown as Context);

const BASE = { abandoned: false, swept: false, filesGone: false, unreadable: false } as const;

function run(fields: Partial<RunOverview> & Pick<RunOverview, 'runId'>): RunOverview {
  return { shortId: fields.runId, pipeline: 'p', running: false, ...BASE, ...fields };
}

function snapshot(overrides: Partial<RunSnapshot> = {}): RunSnapshot {
  return {
    runId: '2026-12-05T01-00-00Z-aaa111',
    projectKey: 'proj',
    pipeline: 'demo',
    status: 'running',
    jobs: [],
    graph: { nodes: [], edges: [], columns: 0 },
    swept: false,
    filesGone: false,
    ...overrides,
  };
}

function page(current: RunSnapshot): string {
  return renderToStaticMarkup(
    <RunDetail projectKey="proj" runId={current.runId} snapshot={current} navigate={() => undefined} now={Date.parse('2026-12-05T02:00:00Z')} />,
  );
}

describe('отмена живого прогона', () => {
  it('у живого прогона в шапке — тихая «Cancel run», не главная кнопка', () => {
    const html = page(snapshot({ alive: true }));
    assert.match(html, /class="[^"]*sc-button--ghost[^"]*run-cancel[^"]*"[^>]*>.*Cancel run/);
  });

  it('у оборванного и законченного прогона отмены нет', () => {
    assert.doesNotMatch(page(snapshot({ alive: true, abandoned: true })), /run-cancel/);
    assert.doesNotMatch(page(snapshot({ status: 'success' })), /run-cancel/);
  });

  it('строка списка — иконка с именем прогона в подписи', () => {
    const html = renderToStaticMarkup(<CancelRunButton address="proj/r1" compact shortId="aaa111" />);
    assert.match(html, /aria-label="Cancel run aaa111"/);
  });

  it('вопрос называет последствие и обратимость', () => {
    assert.equal(CANCEL_RUN_QUESTION, 'Cancel this run?');
    assert.equal(CANCEL_RUN_CONSEQUENCE, 'Running steps and services are stopped. You can resume it later.');
  });

  it('шлёт адрес прогона; отказ демона — его фразой', async () => {
    const sent: unknown[] = [];
    const ok = await requestCancel('proj/r1', async (address) => {
      sent.push(address);
      return { ok: true, result: 'canceled', status: 'canceled' };
    });
    assert.deepEqual(sent, ['proj/r1']);
    assert.deepEqual(ok, { failed: false, text: 'Run canceled. You can resume it later.' });
    const pending = await requestCancel('proj/r1', async () => ({ ok: true, result: 'pending', status: 'running' }));
    assert.equal(pending.failed, false);
    assert.match(pending.text, /Stopping the run/);
    const refused = await requestCancel('proj/r1', async () => {
      throw new Error('Run already finished');
    });
    assert.deepEqual(refused, { failed: true, text: 'Run already finished' });
  });
});

describe('продолженный отказ', () => {
  const failed = snapshot({
    status: 'failed',
    failure: { kind: 'failed', job: 'build', reason: 'код возврата 2' },
    continuedIn: '2026-12-05T01-30-00Z-bbb222',
  });

  it('страница ведёт к продолжению вместо главного «Resume»', () => {
    const html = page(failed);
    assert.match(html, /Continued in/);
    assert.match(html, /href="\/runs\/proj\/2026-12-05T01-30-00Z-bbb222"/);
    assert.doesNotMatch(html, /Resume from build/);
    assert.doesNotMatch(html, /sc-button--primary[^>]*>.*Run again/);
  });

  it('главная не держит продолженный отказ среди недавних', () => {
    const overview: Overview = {
      generatedAt: '2026-12-05T02:00:00Z',
      projects: [
        {
          key: 'k',
          runs: [
            run({ runId: 'old', status: 'failed', finishedAt: '2026-12-05T01:00:00Z', continuedIn: 'new' }),
            run({ runId: 'new', status: 'success', finishedAt: '2026-12-05T01:40:00Z', resumedFrom: 'old' }),
          ],
        },
      ],
    };
    assert.deepEqual(homeView(overview, new Date('2026-12-05T02:00:00Z')).failures, []);
  });
});

describe('главная без внимания — недавние прогоны', () => {
  const quiet: Overview = {
    generatedAt: '2026-12-05T02:00:00Z',
    projects: [{ key: 'k', path: '/work/shop', runs: [run({ runId: 'r1', pipeline: 'build', status: 'success', finishedAt: '2026-12-05T01:00:00Z' })] }],
  };

  it('единственный успешный прогон виден в «Recent runs»', () => {
    const html = renderToStaticMarkup(<Home overview={quiet} proposals={undefined} navigate={() => undefined} />);
    assert.match(html, /Recent runs/);
    assert.match(html, /href="\/runs\/k\/r1"/);
  });

  it('когда что-то ждёт или идёт — раздела нет', () => {
    const busy: Overview = {
      ...quiet,
      projects: [{ key: 'k', runs: [...(quiet.projects[0]?.runs ?? []), run({ runId: 'r2', running: true, status: 'running' })] }],
    };
    const html = renderToStaticMarkup(<Home overview={busy} proposals={undefined} navigate={() => undefined} />);
    assert.doesNotMatch(html, /Recent runs/);
  });
});

describe('групповое удаление', () => {
  it('сводка — только об отказах', () => {
    const outcomes = [
      { address: 'k/a', outcome: 'removed' as const },
      { address: 'k/b', outcome: 'skipped_alive' as const, reason: 'run is in progress' },
    ];
    assert.deepEqual(
      failedRemovals({ freedBytes: 10, outcomes } as unknown as Parameters<typeof failedRemovals>[0]).map((item) => item.address),
      ['k/b'],
    );
  });
});

describe('беда конфигурации — один раз', () => {
  const problem = {
    kind: 'syntax' as const,
    message: 'Конфигурация не разбирается как YAML',
    file: '/home/me/.burnex/config.yml',
    at: '5:3',
    hint: 'Разборщик YAML: Flow sequence …',
  };

  it('уведомление каркаса: английский заголовок, файл с местом, текст движка — под «Details», «Recheck»', () => {
    const html = renderToStaticMarkup(<ConfigNotice problem={problem} onRecheck={async () => undefined} />);
    assert.match(html, /Your burnex config has a problem/);
    assert.match(html, /\/home\/me\/\.burnex\/config\.yml:5:3/);
    assert.match(html, /<details class="config-notice-details"><summary>Details<\/summary><pre>Конфигурация не разбирается как YAML/);
    assert.match(html, /Recheck/);
    assert.equal(configProblemPlace({ kind: 'other', message: 'x' }), undefined);
  });

  it('одинаковые отказы складываются в одну группу', () => {
    const groups = groupFailures(
      [
        { error: 'A', errorFile: '/f', errorAt: '1:1' },
        { error: 'A', errorFile: '/f', errorAt: '1:1' },
        { error: 'B' },
        {},
      ],
      (item) => item,
    );
    assert.deepEqual(groups.map((group) => [group.failure.error, group.items.length]), [['A', 2], ['B', 1]]);
  });

  it('«Pipelines»: общий для всех отказ — одной записью; хоть один раскрытый — по карточкам', () => {
    const broken = (file: string): PipelineView =>
      ({ projectKey: 'k', projectPath: '/w', file, name: '', jobs: [], inputs: [], error: 'E', errorFile: '/home/me/.burnex/config.yml', errorAt: '5:3' }) as unknown as PipelineView;
    assert.equal(sharedFailure([broken('a.yml'), broken('b.yml')])?.errorAt, '5:3');
    assert.equal(sharedFailure([broken('a.yml')]), undefined);
    assert.equal(sharedFailure([broken('a.yml'), { ...broken('b.yml'), error: undefined } as unknown as PipelineView]), undefined);
  });

  it('«Secrets» и «Schedule»: три проекта с одной бедой — одна запись, а не три', () => {
    const fail = { error: 'Конфигурация не разбирается как YAML', errorFile: '/home/me/.burnex/config.yml', errorAt: '5:3' };
    const secrets = renderToStaticMarkup(
      <SecretsList
        overview={{
          generatedAt: '',
          projects: ['a', 'b', 'c'].map((key) => ({ projectKey: key, projectPath: `/w/${key}`, providers: [], secrets: [], credentials: [], pipelineErrors: [], ...fail })),
        }}
      />,
    );
    assert.equal(secrets.split('can’t be read').length - 1, 1);
    assert.match(secrets, /Secrets of 3 projects can’t be read/);
    const schedule = renderToStaticMarkup(
      <ScheduleList
        overview={{
          generatedAt: '',
          service: { present: false },
          projects: ['a', 'b', 'c'].map((key) => ({ projectKey: key, projectPath: `/w/${key}`, pipelines: [], pipelineErrors: [], ...fail })),
        }}
        now={0}
      />,
    );
    assert.equal(schedule.split('can’t be read').length - 1, 1);
  });
});

describe('спокойные пустые состояния', () => {
  it('«Secrets»: проекты без секретов — одно пустое состояние, а не по карточке на проект', () => {
    const html = renderToStaticMarkup(
      <SecretsList
        overview={{
          generatedAt: '',
          projects: ['a', 'b'].map((key) => ({ projectKey: key, projectPath: `/w/${key}`, providers: [], secrets: [], credentials: [], pipelineErrors: [] })),
        }}
      />,
    );
    assert.equal(html.split('No secrets declared').length - 1, 1);
  });

  it('«Schedule»: проекты без расписаний — одной строкой после проектов с расписаниями', () => {
    const entry = { index: 0, cron: '0 4 * * *', defaultTimezone: true, next: '2026-11-01T03:00:00.000Z', key: 'k0', paused: false };
    const overview: ScheduleOverview = {
      generatedAt: '',
      service: { present: false },
      projects: [
        { projectKey: 'e1', projectPath: '/w/empty1', pipelines: [], pipelineErrors: [] },
        { projectKey: 'e2', projectPath: '/w/empty2', pipelines: [], pipelineErrors: [] },
        {
          projectKey: 's',
          projectPath: '/w/shop',
          pipelines: [{ pipeline: '.burnex/pipelines/nightly.yml', name: 'nightly-checks', needsInputs: false, entries: [entry] }],
          pipelineErrors: [],
        },
      ],
    };
    const html = renderToStaticMarkup(<ScheduleList overview={overview} now={0} onRun={() => undefined} />);
    assert.doesNotMatch(html, /empty1/);
    assert.match(html, /2 projects have no schedules\./);
    assert.match(html, /class="schedule-pipeline"[^>]*>nightly-checks</, 'строка подписана именем пайплайна');
    assert.match(html, /schedule-file mono">\.burnex\/pipelines\/nightly\.yml</, 'путь файла — приглушённо');
    assert.match(html, />Run now<\/button>/, 'без обязательных входов — запуск сразу, без многоточия');
  });

  it('«Schedule»: пауза — словом «Paused» вместо ближайшего момента; со входами — «Run now…»', () => {
    const overview: ScheduleOverview = {
      generatedAt: '',
      service: { present: false },
      projects: [
        {
          projectKey: 's',
          projectPath: '/w/shop',
          pipelines: [
            {
              pipeline: 'burnex.yml',
              needsInputs: true,
              entries: [{ index: 0, cron: '0 4 * * *', defaultTimezone: true, next: '2026-11-01T03:00:00.000Z', key: 'k0', paused: true }],
            },
          ],
          pipelineErrors: [],
        },
      ],
    };
    const html = renderToStaticMarkup(<ScheduleList overview={overview} now={0} onRun={() => undefined} />);
    assert.match(html, /<span class="schedule-never">Paused<\/span>/);
    assert.doesNotMatch(html, /dateTime="2026-11-01T03:00:00.000Z"/);
    assert.match(html, />Run now…<\/button>/);
  });
});

describe('вид карты прогона в адресе', () => {
  it('читается из адреса; чужое значение — как отсутствие', () => {
    assert.equal(parseMapView('?view=timeline&job=a'), 'timeline');
    assert.equal(parseMapView('?view=graph'), 'graph');
    assert.equal(parseMapView('?view=nope'), undefined);
    assert.equal(parseMapView(''), undefined);
  });

  it('пишется рядом с выбором работы, не трогая его', () => {
    assert.equal(mapViewSearch('?job=build&step=test', 'timeline'), '?job=build&step=test&view=timeline');
    assert.equal(mapViewSearch('?view=timeline', 'graph'), '?view=graph');
  });
});
