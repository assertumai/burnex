import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  collectFilterValues,
  continuations,
  countQuickViews,
  formatRunsQuery,
  lastPathSegment,
  needsYou,
  parseRunsQuery,
  runDuration,
  runState,
  unknownPathLabel,
  viewRuns,
  DEFAULT_SORT,
  EMPTY_FILTERS,
  type ProjectLike,
  type RunFilters,
  type RunLike,
  type SortOrder,
} from '../src/parts/ui/runsView.js';

/** Прогон обзора с разумными умолчаниями — тест переопределяет только то, что проверяет. */
function run(overrides: Partial<RunLike> & { readonly runId: string }): RunLike {
  return {
    pipeline: 'demo',
    running: false,
    ...overrides,
  };
}

function project<R extends RunLike>(key: string, runs: readonly R[], path?: string): ProjectLike<R> {
  return { key, ...(path === undefined ? {} : { path }), runs };
}

describe('runsView: фильтры', () => {
  it('объединяются по «и»: проект и статус вместе сужают список', () => {
    const projects = [
      project('p1', [
        run({ runId: 'a', status: 'failed' }),
        run({ runId: 'b', status: 'success' }),
      ]),
      project('p2', [run({ runId: 'c', status: 'failed' })]),
    ];

    const filters: RunFilters = { project: 'p1', status: 'failed' };
    const rows = viewRuns(projects, filters, DEFAULT_SORT, 0);

    assert.deepEqual(rows.map((row) => row.address), ['p1/a']);
  });

  it('два файла пайплайна с одним именем не смешиваются', () => {
    const projects = [
      project('p1', [
        run({ runId: 'a', pipeline: 'build', pipelineFile: 'a.yml' }),
        run({ runId: 'b', pipeline: 'build', pipelineFile: 'b.yml' }),
      ]),
    ];

    const values = collectFilterValues(projects);
    assert.equal(values.pipelines.length, 2, 'два файла — два разных значения фильтра');

    const fileA = values.pipelines.find((option) => option.label.includes('a.yml'));
    assert.ok(fileA !== undefined);

    const rows = viewRuns(projects, { pipeline: fileA.value }, DEFAULT_SORT, 0);
    assert.deepEqual(rows.map((row) => row.address), ['p1/a']);
  });

  it('прогон без файла пайплайна отбирается по имени', () => {
    const projects = [
      project('p1', [
        run({ runId: 'a', pipeline: 'named' }),
        run({ runId: 'b', pipeline: 'named' }),
        run({ runId: 'c', pipeline: '' }),
      ]),
    ];

    const values = collectFilterValues(projects);
    assert.equal(values.pipelines.length, 2, '«named» и «unnamed» — два разных значения');

    const named = values.pipelines.find((option) => option.label === 'named');
    assert.ok(named !== undefined);
    const rows = viewRuns(projects, { pipeline: named.value }, DEFAULT_SORT, 0);
    assert.deepEqual(
      rows.map((row) => row.address).sort(),
      ['p1/a', 'p1/b'],
    );
  });

  it('выбранное значение, исчезнувшее из обзора, даёт пустой список, а не другую линзу', () => {
    const projects = [project('p1', [run({ runId: 'a', status: 'success' })])];

    const rows = viewRuns(projects, { project: 'ушедший-проект' }, DEFAULT_SORT, 0);
    assert.deepEqual(rows, []);
  });
});

describe('runsView: порядок', () => {
  const NOW = 1_000_000;

  it('по времени начала, в обе стороны', () => {
    const projects = [
      project('p1', [
        run({ runId: 'old', startedAt: '2026-01-01T00:00:00.000Z' }),
        run({ runId: 'new', startedAt: '2026-02-01T00:00:00.000Z' }),
      ]),
    ];

    const desc = viewRuns(projects, {}, { metric: 'startedAt', direction: 'desc' }, NOW);
    assert.deepEqual(desc.map((row) => row.address), ['p1/new', 'p1/old']);

    const asc = viewRuns(projects, {}, { metric: 'startedAt', direction: 'asc' }, NOW);
    assert.deepEqual(asc.map((row) => row.address), ['p1/old', 'p1/new']);
  });

  it('по длительности, в обе стороны', () => {
    const projects = [
      project('p1', [
        run({ runId: 'short', durationMs: 1_000 }),
        run({ runId: 'long', durationMs: 60_000 }),
      ]),
    ];

    const order: SortOrder = { metric: 'duration', direction: 'desc' };
    assert.deepEqual(
      viewRuns(projects, {}, order, NOW).map((row) => row.address),
      ['p1/long', 'p1/short'],
    );
    assert.deepEqual(
      viewRuns(projects, {}, { ...order, direction: 'asc' }, NOW).map((row) => row.address),
      ['p1/short', 'p1/long'],
    );
  });

  it('по стоимости, в обе стороны', () => {
    const projects = [
      project('p1', [
        run({ runId: 'cheap', usage: { costUsd: 1, billableTokens: 0 } }),
        run({ runId: 'costly', usage: { costUsd: 9, billableTokens: 0 } }),
      ]),
    ];

    const order: SortOrder = { metric: 'cost', direction: 'desc' };
    assert.deepEqual(
      viewRuns(projects, {}, order, NOW).map((row) => row.address),
      ['p1/costly', 'p1/cheap'],
    );
    assert.deepEqual(
      viewRuns(projects, {}, { ...order, direction: 'asc' }, NOW).map((row) => row.address),
      ['p1/cheap', 'p1/costly'],
    );
  });

  it('по числу токенов, в обе стороны', () => {
    const projects = [
      project('p1', [
        run({ runId: 'few', usage: { costUsd: null, billableTokens: 10 } }),
        run({ runId: 'many', usage: { costUsd: null, billableTokens: 1_000 } }),
      ]),
    ];

    const order: SortOrder = { metric: 'tokens', direction: 'desc' };
    assert.deepEqual(
      viewRuns(projects, {}, order, NOW).map((row) => row.address),
      ['p1/many', 'p1/few'],
    );
    assert.deepEqual(
      viewRuns(projects, {}, { ...order, direction: 'asc' }, NOW).map((row) => row.address),
      ['p1/few', 'p1/many'],
    );
  });

  it('прогон без величины уходит в конец при обоих направлениях', () => {
    const projects = [
      project('p1', [
        run({ runId: 'unreported', startedAt: '2026-01-01T00:00:00.000Z' }),
        run({ runId: 'null-cost', usage: { costUsd: null, billableTokens: 5 }, startedAt: '2026-01-02T00:00:00.000Z' }),
        run({ runId: 'priced', usage: { costUsd: 3, billableTokens: 5 }, startedAt: '2026-01-03T00:00:00.000Z' }),
      ]),
    ];

    const order: SortOrder = { metric: 'cost', direction: 'desc' };
    const desc = viewRuns(projects, {}, order, NOW).map((row) => row.address);
    assert.deepEqual(desc.slice(0, 1), ['p1/priced']);
    assert.deepEqual(desc.slice(1).sort(), ['p1/null-cost', 'p1/unreported'].sort());

    const asc = viewRuns(projects, {}, { ...order, direction: 'asc' }, NOW).map((row) => row.address);
    assert.deepEqual(
      asc.slice(0, 1),
      ['p1/priced'],
      'единственная известная величина идёт первой и при возрастании — неизвестные не приравниваются к нулю',
    );
    assert.deepEqual(asc.slice(1).sort(), ['p1/null-cost', 'p1/unreported'].sort());
  });

  it('равные величины идут новейшими первыми', () => {
    const projects = [
      project('p1', [
        run({ runId: 'older', usage: { costUsd: 5, billableTokens: 0 }, startedAt: '2026-01-01T00:00:00.000Z' }),
        run({ runId: 'newer', usage: { costUsd: 5, billableTokens: 0 }, startedAt: '2026-02-01T00:00:00.000Z' }),
      ]),
    ];

    const order: SortOrder = { metric: 'cost', direction: 'desc' };
    assert.deepEqual(
      viewRuns(projects, {}, order, NOW).map((row) => row.address),
      ['p1/newer', 'p1/older'],
    );
  });

  it('идущий прогон встаёт по длительности, посчитанной от начала', () => {
    const startedAt = new Date(NOW - 5_000).toISOString();
    const projects = [
      project('p1', [
        run({ runId: 'going', running: true, startedAt, durationMs: 1 }),
        run({ runId: 'done', durationMs: 2_000 }),
      ]),
    ];

    const order: SortOrder = { metric: 'duration', direction: 'desc' };
    assert.deepEqual(
      viewRuns(projects, {}, order, NOW).map((row) => row.address),
      ['p1/going', 'p1/done'],
      'у идущего прогона длительность — 5с от начала, дольше готовых 2с у завершённого',
    );
  });

  it('умолчание — новейшими первыми', () => {
    const projects = [
      project('p1', [
        run({ runId: 'old', startedAt: '2026-01-01T00:00:00.000Z' }),
        run({ runId: 'new', startedAt: '2026-02-01T00:00:00.000Z' }),
      ]),
    ];

    assert.deepEqual(
      viewRuns(projects, {}, DEFAULT_SORT, NOW).map((row) => row.address),
      ['p1/new', 'p1/old'],
    );
  });
});

describe('runsView: длительность идущего прогона', () => {
  it('считается от начала до текущего момента', () => {
    const started = new Date('2026-01-01T00:00:00.000Z').getTime();
    const now = started + 5_000;
    assert.equal(runDuration(run({ runId: 'a', running: true, startedAt: new Date(started).toISOString() }), now), 5_000);
  });

  it('у завершённого — готовое значение обзора', () => {
    assert.equal(runDuration(run({ runId: 'a', running: false, durationMs: 42 }), 999), 42);
  });
});

describe('ui-runs-view: подпись проекта', () => {
  it('заголовок — последний сегмент пути, хвостовой слэш не считается', () => {
    assert.equal(lastPathSegment('/Users/me/stepcast'), 'stepcast');
    assert.equal(lastPathSegment('/Users/me/stepcast/'), 'stepcast');
    assert.equal(lastPathSegment('stepcast'), 'stepcast');
  });

  it('проект без пути подписан ключом и пометкой — той же в фильтре и в колонке', () => {
    assert.equal(unknownPathLabel('p1'), 'p1 (path unknown)');
    const values = collectFilterValues([project('p1', [run({ runId: 'a' })])]);
    assert.equal(values.projects[0]?.label, 'p1 (path unknown)');
  });
});

describe('ui-runs-view: прогон, который ждёт человека', () => {
  const waiting = run({ runId: 'w', status: 'running', running: true, awaiting: [{}], startedAt: '2026-01-01T00:00:00Z' });
  const working = run({ runId: 'r', status: 'running', running: true, startedAt: '2026-01-03T00:00:00Z' });
  const lost = run({ runId: 'l', status: 'running', running: true, abandoned: true, startedAt: '2026-01-02T00:00:00Z' });
  const failed = run({ runId: 'f', status: 'failed', startedAt: '2026-01-04T00:00:00Z' });
  const overBudget = run({ runId: 'b', status: 'budget_exceeded', startedAt: '2026-01-05T00:00:00Z' });
  const projects = [project('p1', [waiting, working, lost, failed, overBudget])];

  it('состояние выводится поверх статуса журнала: ждёт, оборван, иначе — статус', () => {
    assert.equal(needsYou(waiting), true);
    assert.equal(needsYou(working), false);
    assert.equal(runState(waiting), 'waiting');
    assert.equal(runState(working), 'running');
    assert.equal(runState(lost), 'interrupted');
    assert.equal(runState(failed), 'failed');
    assert.equal(runState(run({ runId: 'x' })), undefined);
  });

  it('в порядке по умолчанию ждущий стоит первым, хотя начат раньше всех', () => {
    assert.deepEqual(
      viewRuns(projects, {}, DEFAULT_SORT, 0).map((row) => row.run.runId),
      ['w', 'b', 'f', 'r', 'l'],
    );
  });

  it('выбранный человеком порядок ждущего наверх не выносит', () => {
    assert.deepEqual(
      viewRuns(projects, {}, { metric: 'startedAt', direction: 'asc' }, 0).map((row) => row.run.runId),
      ['w', 'l', 'r', 'f', 'b'],
    );
  });

  it('быстрые виды: ждут тебя, идут, отказали — оборванный не идёт, ждущий не работает', () => {
    const ids = (view: RunFilters['view']): string[] =>
      viewRuns(projects, { ...(view === undefined ? {} : { view }) }, DEFAULT_SORT, 0).map((row) => row.run.runId);
    assert.deepEqual(ids('needs-you'), ['w']);
    assert.deepEqual(ids('running'), ['r']);
    assert.deepEqual(ids('failed'), ['b', 'f']);
    assert.deepEqual(countQuickViews(projects), { 'needs-you': 1, running: 1, failed: 2 });
  });
});

describe('ui-runs-view: поиск по тексту', () => {
  const projects = [
    project(
      'k1',
      [
        run({ runId: '2026-01-01T00-00-00Z-aaa111', startedAt: '2026-01-01T00:00:00Z', shortId: 'aaa111', pipeline: 'deploy-site', description: 'Ship the landing page' }),
        run({ runId: '2026-01-02T00-00-00Z-bbb222', startedAt: '2026-01-02T00:00:00Z', shortId: 'bbb222', pipeline: 'review', pipelineFile: 'flows/review.yml' }),
      ],
      '/Users/me/shop',
    ),
    project('k2', [run({ runId: '2026-01-03T00-00-00Z-ccc333', startedAt: '2026-01-03T00:00:00Z', shortId: 'ccc333', pipeline: 'deploy-api' })], '/Users/me/api'),
  ];
  const found = (query: string): string[] =>
    viewRuns(projects, { query }, DEFAULT_SORT, 0).map((row) => row.run.shortId ?? '');

  it('ищет по пайплайну, идентификатору прогона, проекту и описанию, без регистра', () => {
    assert.deepEqual(found('DEPLOY'), ['ccc333', 'aaa111']);
    assert.deepEqual(found('bbb2'), ['bbb222']);
    assert.deepEqual(found('shop'), ['bbb222', 'aaa111']);
    assert.deepEqual(found('landing'), ['aaa111']);
    assert.deepEqual(found('flows/review'), ['bbb222']);
  });

  it('каждое слово запроса обязано найтись: слова сужают, а не расширяют', () => {
    assert.deepEqual(found('deploy shop'), ['aaa111']);
    assert.deepEqual(found('deploy nothing'), []);
  });

  it('пустой запрос и пробелы ничего не отбирают', () => {
    assert.equal(found('   ').length, 3);
  });
});

describe('ui-runs-view: вид списка в адресе', () => {
  it('вид по умолчанию даёт пустую строку запроса — адрес остаётся чистым', () => {
    assert.equal(formatRunsQuery({ filters: EMPTY_FILTERS, order: DEFAULT_SORT }), '');
    assert.deepEqual(parseRunsQuery(''), { filters: {}, order: DEFAULT_SORT });
  });

  it('фильтры, поиск и порядок переживают запись в адрес и чтение из него', () => {
    const state = {
      filters: { project: 'k1', pipeline: 'file:flows/review.yml', status: 'failed', view: 'failed', query: 'deploy site' },
      order: { metric: 'cost', direction: 'asc' },
    } as const;
    const query = formatRunsQuery(state);
    assert.equal(query, 'q=deploy+site&view=failed&project=k1&pipeline=file%3Aflows%2Freview.yml&status=failed&sort=cost&dir=asc');
    assert.deepEqual(parseRunsQuery(`?${query}`), state);
  });

  it('порядок по убыванию пишется без направления', () => {
    assert.equal(formatRunsQuery({ filters: {}, order: { metric: 'tokens', direction: 'desc' } }), 'sort=tokens');
    assert.deepEqual(parseRunsQuery('sort=tokens').order, { metric: 'tokens', direction: 'desc' });
  });

  it('незнакомые значения отбрасываются, а не ломают экран', () => {
    assert.deepEqual(parseRunsQuery('?view=everything&sort=colour&dir=sideways&q='), { filters: {}, order: DEFAULT_SORT });
  });
});

describe('ui-dashboard: продолжения возобновлённых прогонов', () => {
  it('родителю достаётся новейший прямой потомок, самоссылка не считается', () => {
    const map = continuations([
      { runId: 'a' },
      { runId: 'b', resumedFrom: 'a' },
      { runId: 'c', resumedFrom: 'a' },
      { runId: 'd', resumedFrom: 'c' },
      { runId: 'e', resumedFrom: 'e' },
    ]);
    assert.equal(map.get('a'), 'c');
    assert.equal(map.get('c'), 'd');
    assert.equal(map.has('e'), false);
    assert.equal(map.size, 2);
  });
});
