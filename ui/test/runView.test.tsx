import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  activeStep,
  activityLine,
  budgetMeters,
  budgetWallclockMs,
  failureWhere,
  GROUP_STEPS_FROM,
  interruptedStep,
  jobStateIn,
  jobState,
  outputOpenByDefault,
  parseSelection,
  pickFocus,
  relaunchPrefill,
  resolveFocus,
  resumeCommand,
  resumeJob,
  runElapsedMs,
  runState,
  runTimeline,
  selectionSearch,
  shortRunId,
  SILENCE_NOTICE_MS,
  stepGroups,
  stepState,
  stepStateIn,
  typicalRun,
  typicalRunText,
} from '../src/runView';
import { AWAITING, job, snapshot, step } from './support/run';

/**
 * Решения страницы прогона (`ui-dashboard`, «Страница прогона показывает
 * главное первым»): выбор при открытии, выбор в адресе, слова состояния,
 * шкалы бюджета и команда возобновления — чистыми функциями, без DOM.
 */

describe('страница прогона: выбор в адресе', () => {
  it('читает работу, шаг и попытку из строки запроса', () => {
    assert.deepEqual(parseSelection('?job=build&step=test&attempt=2'), { job: 'build', step: 'test', attempt: 2 });
  });

  it('шаг без работы и мусор в попытке не считаются выбором', () => {
    assert.deepEqual(parseSelection('?step=test'), {});
    assert.deepEqual(parseSelection('?job=build&step=test&attempt=x'), { job: 'build', step: 'test' });
    assert.deepEqual(parseSelection('?job=build&attempt=2'), { job: 'build' });
    assert.deepEqual(parseSelection(''), {});
  });

  it('пишет выбор, не трогая чужие параметры адреса', () => {
    assert.equal(selectionSearch('?tab=x', { job: 'build', step: 'test' }), '?tab=x&job=build&step=test');
    assert.equal(selectionSearch('?job=a&step=b&attempt=3', { job: 'c' }), '?job=c');
  });

  it('пустой выбор снимает свои ключи — адрес без них значит «страница следит сама»', () => {
    assert.equal(selectionSearch('?job=a&step=b', {}), '');
    assert.equal(selectionSearch('?tab=x&job=a', {}), '?tab=x');
  });

  it('разбор и запись обратны друг другу', () => {
    const selection = { job: 'a b', step: 'c/d', attempt: 4 };
    assert.deepEqual(parseSelection(selectionSearch('', selection)), selection);
  });
});

describe('страница прогона: что показать первым', () => {
  const done = job('prep', { status: 'success', steps: [step('lint', { status: 'success' })] });

  it('отказ сильнее всего: упавший шаг из указателя демона', () => {
    const run = snapshot({
      status: 'failed',
      failure: { kind: 'failed', job: 'build', step: 'test' },
      jobs: [done, job('build', { status: 'failed', steps: [step('compile', { status: 'success' }), step('test', { status: 'failed' })] })],
    });
    assert.deepEqual(pickFocus(run), { job: 'build', step: 'test' });
  });

  it('без отказа — шаг, ждущий решения, даже когда рядом идёт другая работа', () => {
    const run = snapshot({
      jobs: [
        job('side', { status: 'running', startedAt: '2026-01-01T00:05:00.000Z', steps: [step('work')] }),
        job('gate', { status: 'running', steps: [step('ask', { awaiting: AWAITING })] }),
      ],
    });
    assert.deepEqual(pickFocus(run), { job: 'gate', step: 'ask' });
  });

  it('идущий шаг — первый без записи в состоянии; из параллельных работ — начатая позже', () => {
    const run = snapshot({
      jobs: [
        job('a', { status: 'running', startedAt: '2026-01-01T00:00:00.000Z', steps: [step('one')] }),
        job('b', {
          status: 'running',
          startedAt: '2026-01-01T00:01:00.000Z',
          steps: [step('one', { status: 'success' }), step('two'), step('three')],
        }),
      ],
    });
    assert.deepEqual(pickFocus(run), { job: 'b', step: 'two' });
  });

  it('упавшая работа без указателя: её последний упавший шаг', () => {
    const run = snapshot({
      status: 'failed',
      jobs: [done, job('build', { status: 'failed', steps: [step('a', { status: 'failed' }), step('b', { status: 'failed' })] })],
    });
    assert.deepEqual(pickFocus(run), { job: 'build', step: 'b' });
  });

  it('когда внимания ничто не требует, страница остаётся на прежнем шаге, а не прыгает в начало', () => {
    const run = snapshot({ status: 'success', jobs: [done, job('apply', { status: 'success', steps: [step('push', { status: 'success' })] })] });
    assert.deepEqual(pickFocus(run, { job: 'apply', step: 'push' }), { job: 'apply', step: 'push' });
    assert.deepEqual(pickFocus(run), { job: 'prep', step: 'lint' });
  });

  it('прогон без работ ничего не выбирает', () => {
    assert.equal(pickFocus(snapshot()), undefined);
  });

  it('выбор читателя сильнее собственного выбора страницы', () => {
    const run = snapshot({
      jobs: [done, job('build', { status: 'running', steps: [step('compile', { status: 'success' }), step('test')] })],
    });
    const focus = resolveFocus(run, { job: 'prep', step: 'lint' }, pickFocus(run));
    assert.equal(focus.job?.id, 'prep');
    assert.equal(focus.step, 'lint');
  });

  it('ссылка на работу, которой в прогоне нет, уступает автоматическому выбору', () => {
    const run = snapshot({ jobs: [done, job('build', { status: 'running', steps: [step('test')] })] });
    const focus = resolveFocus(run, { job: 'gone' }, pickFocus(run));
    assert.equal(focus.job?.id, 'build');
    assert.equal(focus.step, 'test');
  });

  it('выбранная работа без названного шага показывает свой идущий шаг', () => {
    const run = snapshot({ jobs: [job('build', { status: 'running', steps: [step('a', { status: 'success' }), step('b')] })] });
    assert.equal(resolveFocus(run, { job: 'build' }, undefined).step, 'b');
    assert.equal(activeStep(run.jobs[0]!)?.id, 'b');
  });
});

describe('страница прогона: вывод выбранного шага', () => {
  it('раскрыт у исполнявшегося и у идущего шага', () => {
    const running = job('build', { status: 'running', steps: [step('a', { status: 'success' }), step('b'), step('c')] });
    assert.equal(outputOpenByDefault(running, running.steps[0]!), true);
    assert.equal(outputOpenByDefault(running, running.steps[1]!), true);
    assert.equal(outputOpenByDefault(job('x', { status: 'failed', steps: [] }), step('t', { status: 'failed' })), true);
  });

  it('закрыт у шага, который не начинался, пропущен или ждёт решения: читать там нечего', () => {
    const running = job('build', { status: 'running', steps: [step('a', { status: 'success' }), step('b'), step('c')] });
    assert.equal(outputOpenByDefault(running, running.steps[2]!), false);
    assert.equal(outputOpenByDefault(job('x', { status: 'skipped' }), step('t', { status: 'skipped' })), false);
    assert.equal(outputOpenByDefault(job('x', { status: 'skipped' }), step('t')), false);
    const gate = job('gate', { status: 'running', steps: [step('ask', { awaiting: AWAITING })] });
    assert.equal(outputOpenByDefault(gate, gate.steps[0]!), false);
  });
});

describe('страница прогона: слово состояния', () => {
  it('прогон, ждущий решения, не называется идущим', () => {
    const run = snapshot({ alive: true, jobs: [job('gate', { status: 'running', steps: [step('ask', { awaiting: AWAITING })] })] });
    assert.deepEqual(runState(run), { kind: 'waiting', label: 'Needs input' });
    assert.deepEqual(jobState(run.jobs[0]!), { kind: 'waiting', label: 'Needs input' });
  });

  it('оборванный прогон назван оборванным — и по отметке движка, и без неё', () => {
    assert.deepEqual(runState(snapshot({ abandoned: true })), { kind: 'canceled', label: 'Interrupted' });
    assert.deepEqual(runState(snapshot({ status: 'failed', interrupted: true })), { kind: 'canceled', label: 'Interrupted' });
  });

  it('остальные состояния — словом общего словаря', () => {
    assert.equal(runState(snapshot({ status: 'success' })).label, 'Succeeded');
    assert.deepEqual(runState(snapshot({ status: 'success', allSkipped: true })), { kind: 'skipped', label: 'Nothing ran' });
    assert.equal(runState(snapshot({ status: 'budget_exceeded' })).kind, 'failed');
    assert.equal(runState(snapshot({ status: 'running' })).label, 'Running');
  });

  it('идущий шаг записи не имеет — слово берётся из положения в работе', () => {
    const running = job('build', { status: 'running', steps: [step('a', { status: 'success' }), step('b'), step('c')] });
    assert.equal(stepState(running, running.steps[1]!).kind, 'running');
    assert.deepEqual(stepState(running, running.steps[2]!), { kind: 'queued', label: 'Not started' });
    assert.equal(stepState(running, running.steps[0]!).label, 'Succeeded');
  });
});

describe('страница прогона: список шагов', () => {
  it('короткая работа — по порядку пайплайна, без групп', () => {
    const short = job('a', { steps: [step('x', { status: 'success' }), step('y', { status: 'failed' })] });
    assert.deepEqual(
      stepGroups(short, undefined).map((group) => [group.key, group.steps.map((item) => item.id)]),
      [['ordered', ['x', 'y']]],
    );
  });

  it('длинная работа — сначала требующее внимания, успешные свёрнуты со счётом', () => {
    const ids = Array.from({ length: GROUP_STEPS_FROM }, (_, index) => `s${index}`);
    const long = job('a', {
      status: 'running',
      steps: ids.map((id, index) => step(id, index < 3 ? { status: 'success' } : index === 3 ? { status: 'failed' } : {})),
    });
    const groups = stepGroups(long, undefined);
    assert.deepEqual(
      groups.map((group) => [group.key, group.label, group.collapsed]),
      [
        ['attention', 'Needs attention', false],
        ['pending', 'Up next', false],
        ['succeeded', 'Succeeded (3)', true],
      ],
    );
    // Выбранный успешный шаг раскрывает свою группу: выбор не прячется.
    assert.equal(stepGroups(long, 's1').find((group) => group.key === 'succeeded')?.collapsed, false);
  });
});

describe('страница прогона: текущая работа', () => {
  const NOW = Date.parse('2026-01-01T00:10:00.000Z');
  const running = job('build', {
    status: 'running',
    steps: [step('test', { usage: { billableTokens: 1200, wallclockMs: null, costUsd: null } })],
  });

  it('называет шаг, время с начала и токены', () => {
    const run = snapshot({
      alive: true,
      jobs: [running],
      activity: [{ job: 'build', step: 'test', attempt: 1, startedAt: '2026-01-01T00:09:00.000Z', lastOutputAt: '2026-01-01T00:09:59.000Z' }],
    });
    assert.deepEqual(activityLine(run, NOW), { job: 'build', step: 'test', attempt: 1, elapsedMs: 60_000, tokens: 1200, others: 0 });
  });

  it('долгая тишина названа, пауза бэкенда считается обратным ходом и тишиной не считается', () => {
    const silentSince = new Date(NOW - SILENCE_NOTICE_MS - 1000).toISOString();
    const silent = snapshot({
      alive: true,
      jobs: [running],
      activity: [{ job: 'build', step: 'test', attempt: 2, startedAt: silentSince }],
    });
    assert.equal(activityLine(silent, NOW)?.silentMs, SILENCE_NOTICE_MS + 1000);

    const paused = snapshot({
      alive: true,
      jobs: [running],
      activity: [
        {
          job: 'build',
          step: 'test',
          attempt: 2,
          startedAt: silentSince,
          waiting: { until: new Date(NOW + 42_000).toISOString(), reason: 'rate_limit', retry: 2, maxRetries: 5 },
        },
      ],
    });
    const line = activityLine(paused, NOW);
    assert.equal(line?.silentMs, undefined);
    assert.deepEqual(line?.waiting, { reason: 'rate_limit', remainingMs: 42_000, retry: 2, maxRetries: 5 });
  });

  it('у неживого прогона строки нет', () => {
    const run = snapshot({ jobs: [running], activity: [{ job: 'build', step: 'test', attempt: 1, startedAt: '2026-01-01T00:09:00.000Z' }] });
    assert.equal(activityLine(run, NOW), undefined);
  });
});

describe('страница прогона: шкала времени', () => {
  it('строка на начатую работу, ожидание человека — отдельным видом отрезка', () => {
    const run = snapshot({
      status: 'success',
      startedAt: '2026-01-01T00:00:00.000Z',
      finishedAt: '2026-01-01T00:03:00.000Z',
      jobs: [
        job('build', {
          status: 'success',
          startedAt: '2026-01-01T00:00:00.000Z',
          finishedAt: '2026-01-01T00:01:00.000Z',
          steps: [step('compile', { status: 'success', attempts: 2, startedAt: '2026-01-01T00:00:00.000Z', finishedAt: '2026-01-01T00:01:00.000Z' })],
        }),
        job('gate', {
          status: 'success',
          startedAt: '2026-01-01T00:01:00.000Z',
          finishedAt: '2026-01-01T00:03:00.000Z',
          steps: [
            step('ask', {
              status: 'success',
              startedAt: '2026-01-01T00:01:00.000Z',
              finishedAt: '2026-01-01T00:03:00.000Z',
              decision: { outcome: 'approve', effect: 'continue', by: 'human' } as never,
            }),
          ],
        }),
        job('later'),
      ],
    });
    const timeline = runTimeline(run, Date.parse('2026-01-01T00:10:00.000Z'));
    assert.ok(timeline !== undefined);
    assert.equal(timeline.notStarted, 1);
    assert.equal(timeline.end - timeline.start, 180_000);
    assert.deepEqual(
      timeline.rows.map((row) => [row.job, row.segments.map((segment) => [segment.step, segment.kind, segment.retries])]),
      [
        ['build', [['compile', 'work', 1]]],
        ['gate', [['ask', 'human', 0]]],
      ],
    );
  });

  it('прогон без начатых работ шкалы не имеет', () => {
    assert.equal(runTimeline(snapshot({ jobs: [job('a')] }), 0), undefined);
  });
});

describe('страница прогона: время и бюджет', () => {
  const NOW = Date.parse('2026-01-01T00:10:00.000Z');
  const budget = {
    tokensUsed: 90_000,
    tokensLimit: 100_000,
    wallclockMs: 60_000,
    wallclockLimitMs: 600_000,
    asOf: '2026-01-01T00:09:00.000Z',
    ticking: true,
  };

  it('у идущего прогона время считается до «сейчас», у завершённого — до конца', () => {
    assert.equal(runElapsedMs(snapshot({ startedAt: '2026-01-01T00:00:00.000Z', alive: true }), NOW), 600_000);
    assert.equal(
      runElapsedMs(snapshot({ startedAt: '2026-01-01T00:00:00.000Z', finishedAt: '2026-01-01T00:02:00.000Z' }), NOW),
      120_000,
    );
  });

  it('у оборванного прогона время останавливается на последней записи состояния', () => {
    const run = snapshot({ startedAt: '2026-01-01T00:00:00.000Z', abandoned: true, budget: { ...budget, ticking: false } });
    assert.equal(runElapsedMs(run, NOW), 540_000);
  });

  it('шкалы строятся только для объявленных потолков', () => {
    const meters = budgetMeters(budget, NOW);
    assert.deepEqual(meters.map((meter) => meter.key), ['tokens', 'wallclock']);
    assert.deepEqual(budgetMeters({ ...budget, tokensLimit: undefined, wallclockLimitMs: undefined } as never, NOW), []);
    assert.deepEqual(budgetMeters(undefined, NOW), []);
  });

  it('близость к потолку названа словом, а не одним цветом', () => {
    const [tokens, time] = budgetMeters(budget, NOW);
    assert.equal(tokens?.state, 'near');
    assert.equal(tokens?.stateWord, 'near limit');
    assert.equal(tokens?.percent, 90);
    assert.equal(time?.state, 'ok');
    assert.equal(time?.stateWord, undefined);
  });

  it('перейдённый потолок — «limit reached»', () => {
    const [tokens] = budgetMeters({ ...budget, tokensUsed: 120_000 }, NOW);
    assert.equal(tokens?.state, 'over');
    assert.equal(tokens?.stateWord, 'limit reached');
  });

  it('время бюджета досчитывается от записи, только пока оно идёт', () => {
    assert.equal(budgetWallclockMs(budget, NOW), 120_000);
    // Прогон спит или ждёт решения: движок этого времени не считает, и шкала стоит.
    assert.equal(budgetWallclockMs({ ...budget, ticking: false }, NOW), 60_000);
  });
});

describe('страница прогона: отказ и возобновление', () => {
  it('место остановки — работа и шаг', () => {
    assert.equal(failureWhere(snapshot({ failure: { kind: 'failed', job: 'build', step: 'test' } })), 'build › test');
    assert.equal(failureWhere(snapshot({ failure: { kind: 'interrupted', job: 'build' } })), 'build');
    assert.equal(failureWhere(snapshot()), undefined);
  });

  it('команда возобновления — записанная движком; у оборванного прогона собирается тем же видом', () => {
    const recorded = snapshot({
      failure: { kind: 'failed', job: 'build' },
      resume: { command: 'burnex resume ab12cd --from build', blockedBy: 'build' },
    });
    assert.equal(resumeCommand(recorded, 'ab12cd'), 'burnex resume ab12cd --from build');
    assert.equal(resumeJob(recorded), 'build');

    const abandoned = snapshot({ failure: { kind: 'interrupted', job: 'deploy' } });
    assert.equal(resumeCommand(abandoned, 'ab12cd'), 'burnex resume ab12cd --from deploy');
    assert.equal(resumeJob(abandoned), 'deploy');
    assert.equal(resumeCommand(snapshot(), 'ab12cd'), undefined);
  });

  it('короткий идентификатор — хвост полного', () => {
    assert.equal(shortRunId('20260101-000000-ab12cd'), 'ab12cd');
  });

  it('«запустить снова» берёт пайплайн, входы, env, режим и агента прошлого запуска', () => {
    const run = snapshot({ launch: { pipeline: 'burnex.yml', inputs: { target: 'x' }, env: { A: '1' }, shadow: true, agent: 'codex' } });
    assert.deepEqual(relaunchPrefill(run), {
      projectKey: 'proj',
      pipeline: 'burnex.yml',
      inputs: { target: 'x' },
      env: { A: '1' },
      shadow: true,
      agent: 'codex',
    });
    assert.equal(relaunchPrefill(snapshot()), undefined);
  });
});

describe('пайплайн: обычный прогон по истории', () => {
  const run = (status: 'success' | 'failed', durationMs: number, costUsd: number | null, extra: object = {}): never =>
    ({ runId: `r${durationMs}`, status, running: false, durationMs, usage: { costUsd }, ...extra }) as never;

  it('медиана успешных прогонов и потолок, если объявлен', () => {
    const typical = typicalRun([run('success', 60_000, 0.02), run('success', 120_000, 0.04, { costLimitUsd: 1 }), run('failed', 5_000, 0.5), run('success', 600_000, null)]);
    assert.deepEqual(typical, { samples: 3, durationMs: 120_000, costUsd: 0.03, costLimitUsd: 1 });
    assert.equal(typicalRunText(typical), 'usually 2m · $0.0300 · budget $1.00');
  });

  it('без истории сказать нечего', () => {
    assert.equal(typicalRun([]), undefined);
    assert.equal(typicalRunText(undefined), undefined);
  });
});

describe('страница прогона: оборванный шаг', () => {
  const build = job('build', { status: 'failed', steps: [step('compile', { status: 'success' }), step('test'), step('pack')] });
  const run = snapshot({ status: 'failed', interrupted: true, failure: { kind: 'interrupted', job: 'build' }, jobs: [build] });

  it('шаг без записи на оборванной работе назван оборванным, а не «не начатым»', () => {
    assert.equal(interruptedStep(run, build)?.id, 'test');
    assert.deepEqual(stepStateIn(run, build, build.steps[1]!), { kind: 'canceled', label: 'Interrupted' });
    assert.equal(stepStateIn(run, build, build.steps[2]!).label, 'Not started');
    assert.equal(jobStateIn(run, build).label, 'Interrupted');
  });

  it('у обычного отказа оборванного шага нет', () => {
    const failed = snapshot({ status: 'failed', failure: { kind: 'failed', job: 'build' }, jobs: [build] });
    assert.equal(interruptedStep(failed, build), undefined);
    assert.equal(jobStateIn(failed, build).label, 'Failed');
  });
});
