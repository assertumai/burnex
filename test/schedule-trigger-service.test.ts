import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { resolveConfig, type Config } from '../src/parts/pipeline/config/resolve.js';
import type { LaunchRunOptions } from '../src/parts/ui/runLaunch.js';
import { runScheduleCommand } from '../src/parts/ui/commands/schedule.js';
import { buildSchedule } from '../src/parts/ui/schedule.js';
import { appendDecisions, createTriggerService, describeDecision } from '../src/parts/ui/triggers/service.js';
import {
  DECISION_LOG_LIMIT,
  readTriggerState,
  setEntryPaused,
  setServiceEnabled,
  triggerStatePath,
  updateTriggerState,
} from '../src/parts/ui/triggers/state.js';
import { makeJournalBed, seedRun, waitFor } from './helpers.js';

/**
 * Сервис триггеров демона (`schedule-catchup-and-keep-awake`): оборот с
 * подменёнными часами и подменённым запуском. Настоящих прогонов здесь нет —
 * `launchRun` записывает просьбу и, как настоящий runner, подписывает манифест
 * нового прогона своим pid.
 */

const PIPELINE = `kind: pipeline
name: nightly
triggers:
  schedule:
    - { cron: '0 3 * * *', timezone: UTC }
jobs:
  build:
    steps:
      - { id: compile, run: [echo, ok] }
`;

interface Bed {
  readonly runsRoot: string;
  readonly projectRoot: string;
  readonly home: string;
  readonly file: string;
  readonly config: Config;
  readonly launches: LaunchRunOptions[];
  readonly clock: { now: number };
  service(overrides?: {
    exitCode?: number;
    keepAwake?: (pid: number) => void;
    config?: Config;
    log?: (line: string) => void;
  }): ReturnType<typeof createTriggerService>;
}

let nextPid = 40_000;

function bed(pipeline = PIPELINE, configYaml = ''): Bed {
  const { runsRoot, projectRoot, home } = makeJournalBed();
  const dir = join(projectRoot, '.burnex', 'pipelines');
  mkdirSync(dir, { recursive: true });
  const file = join(dir, 'nightly.yml');
  writeFileSync(file, pipeline);
  if (configYaml !== '') writeFileSync(join(home, '.burnex', 'config.yml'), `runs:\n  root: ${runsRoot}\n${configYaml}`);
  const { config } = resolveConfig({ cwd: home, home, projectPath: null });
  const launches: LaunchRunOptions[] = [];
  const clock = { now: Date.parse('2026-11-02T02:00:30Z') };

  return {
    runsRoot,
    projectRoot,
    home,
    file,
    config,
    launches,
    clock,
    service: (overrides = {}) =>
      createTriggerService({
        runsRoot,
        config: overrides.config ?? config,
        home,
        projectRoot,
        now: () => clock.now,
        launchWaitMs: 2_000,
        log: overrides.log ?? (() => undefined),
        ...(overrides.keepAwake === undefined ? {} : { keepAwake: overrides.keepAwake }),
        launchRun: (options) => {
          launches.push(options);
          const pid = nextPid++;
          if (overrides.exitCode === undefined) {
            // Настоящий runner подписывает манифест нового прогона своим pid.
            seedRun(runsRoot, projectRoot, {
              runId: `2026-11-02T03-00-0${launches.length}Z-sched${launches.length}`,
              manifest: { pipeline: 'nightly', pipeline_file: file, pid },
            });
          }
          options.onSpawn?.({
            pid,
            exited: overrides.exitCode === undefined ? new Promise(() => undefined) : Promise.resolve(overrides.exitCode),
          });
        },
      }),
  };
}

const at = (iso: string): number => Date.parse(iso);

describe('schedule-trigger-service: выключатель', () => {
  it('выключенный по умолчанию сервис ничего не запускает и состояния не пишет', async () => {
    const b = bed();
    const service = b.service();
    await service.tick();
    b.clock.now = at('2026-11-02T03:00:01Z');
    assert.deepEqual(await service.tick(), []);
    assert.equal(b.launches.length, 0);
    assert.equal(existsSync(triggerStatePath(b.home)), false);
  });
});

describe('schedule-trigger-service: срабатывание', () => {
  it('момент наступил — прогон запущен с --scheduled и номером записи, решение записано', async () => {
    const b = bed();
    setServiceEnabled(triggerStatePath(b.home), true, new Date(b.clock.now));
    const service = b.service();

    assert.deepEqual(await service.tick(), [], 'первый оборот только запоминает рубеж');
    b.clock.now = at('2026-11-02T03:00:01Z');
    const decisions = await service.tick();

    assert.equal(b.launches.length, 1);
    const launch = b.launches[0]!;
    assert.equal(launch.pipeline, '.burnex/pipelines/nightly.yml');
    assert.deepEqual(launch.scheduled, { entry: 0, moment: '2026-11-02T03:00:00.000Z', catchup: false });
    assert.equal(decisions.length, 1);
    assert.equal(decisions[0]?.outcome, 'fired');
    assert.equal(decisions[0]?.runId, '2026-11-02T03-00-01Z-sched1');

    const state = readTriggerState(triggerStatePath(b.home));
    assert.equal(state.log.at(-1)?.runId, '2026-11-02T03-00-01Z-sched1');
    assert.match(describeDecision(state.log.at(-1)!), /запущен прогон 2026-11-02T03-00-01Z-sched1/);
  });

  it('перезапуск демона после запуска момент не повторяет', async () => {
    const b = bed();
    setServiceEnabled(triggerStatePath(b.home), true, new Date(b.clock.now));
    await b.service().tick();
    b.clock.now = at('2026-11-02T03:00:01Z');
    await b.service().tick();
    b.clock.now = at('2026-11-02T03:00:40Z');
    // Новый экземпляр — как поднятый заново демон: состояние только в файле.
    assert.deepEqual(await b.service().tick(), []);
    assert.equal(b.launches.length, 1);
  });

  it('два демона на одном домашнем каталоге: момент запускает только один из них', async () => {
    const b = bed();
    const file = triggerStatePath(b.home);
    setServiceEnabled(file, true, new Date(b.clock.now));
    const first = b.service();
    const second = b.service();
    await first.tick();
    await second.tick();

    b.clock.now = at('2026-11-02T03:00:01Z');
    // Обороты идут вперемешку: оба прочли состояние до того, как один из них
    // записал рубеж, — заявка под блокировкой решает, чей момент.
    const [a, c] = await Promise.all([first.tick(), second.tick()]);

    assert.equal(b.launches.length, 1, 'момент запущен ровно один раз');
    assert.deepEqual([...a, ...c].map((decision) => decision.outcome), ['fired']);
    const fired = readTriggerState(file).log.filter((decision) => decision.outcome === 'fired');
    assert.equal(fired.length, 1, 'в журнале сервиса одно решение о моменте');

    // Следующий оборот обоих моментов не повторяет.
    b.clock.now = at('2026-11-02T03:00:40Z');
    assert.deepEqual([...(await first.tick()), ...(await second.tick())], []);
    assert.equal(b.launches.length, 1);
  });

  it('два демона на одном домашнем каталоге: пропуск на паузе записан один раз', async () => {
    const b = bed();
    const file = triggerStatePath(b.home);
    setServiceEnabled(file, true, new Date(b.clock.now));
    const first = b.service();
    const second = b.service();
    await first.tick();
    setEntryPaused(file, Object.keys(readTriggerState(file).entries)[0]!, true);

    b.clock.now = at('2026-11-02T03:00:01Z');
    await Promise.all([first.tick(), second.tick()]);
    assert.equal(readTriggerState(file).log.filter((decision) => decision.reason === 'paused').length, 1);
  });

  it('момент, проспанный демоном, догоняется одним прогоном с --catchup', async () => {
    const b = bed();
    setServiceEnabled(triggerStatePath(b.home), true, new Date(b.clock.now));
    await b.service().tick();
    // Демон лежал с 2:00 до 4:10 — момент 3:00 в окне догона (2 ч).
    b.clock.now = at('2026-11-02T04:10:00Z');
    const decisions = await b.service().tick();
    assert.equal(b.launches.length, 1);
    assert.equal(b.launches[0]?.scheduled?.catchup, true);
    assert.equal(decisions[0]?.catchup, true);
  });

  it('момент старше окна догона поглощается с причиной missed', async () => {
    const b = bed();
    setServiceEnabled(triggerStatePath(b.home), true, new Date(b.clock.now));
    await b.service().tick();
    b.clock.now = at('2026-11-02T09:00:00Z');
    const decisions = await b.service().tick();
    assert.equal(b.launches.length, 0);
    assert.equal(decisions[0]?.reason, 'missed');
  });

  it('окно догона берётся из ui.triggers.max_catchup_hours', async () => {
    const b = bed(PIPELINE, 'ui:\n  triggers:\n    max_catchup_hours: 8\n');
    assert.equal(b.config.ui.triggers.maxCatchupHours, 8);
    setServiceEnabled(triggerStatePath(b.home), true, new Date(b.clock.now));
    await b.service().tick();
    b.clock.now = at('2026-11-02T09:00:00Z');
    await b.service().tick();
    assert.equal(b.launches.length, 1);
  });
});

describe('schedule-trigger-service: пропуски', () => {
  it('запись на паузе: момент пропущен с причиной paused и не догоняется после снятия паузы', async () => {
    const b = bed();
    const file = triggerStatePath(b.home);
    setServiceEnabled(file, true, new Date(b.clock.now));
    const service = b.service();
    await service.tick();
    const key = Object.keys(readTriggerState(file).entries)[0]!;
    setEntryPaused(file, key, true);

    b.clock.now = at('2026-11-02T03:00:01Z');
    const decisions = await service.tick();
    assert.equal(decisions[0]?.reason, 'paused');
    assert.equal(b.launches.length, 0);

    setEntryPaused(file, key, false);
    b.clock.now = at('2026-11-02T03:05:00Z');
    assert.deepEqual(await service.tick(), []);
    assert.equal(b.launches.length, 0);
  });

  it('идёт прогон того же пайплайна — момент пропущен с причиной overlap и прогоном', async () => {
    const b = bed();
    setServiceEnabled(triggerStatePath(b.home), true, new Date(b.clock.now));
    seedRun(b.runsRoot, b.projectRoot, {
      runId: '2026-11-02T01-00-00Z-busy',
      status: 'running',
      manifest: { pipeline: 'nightly', pipeline_file: b.file, started_at: new Date().toISOString(), pid: process.pid, finished_at: undefined },
    });
    const service = b.service();
    await service.tick();
    b.clock.now = at('2026-11-02T03:00:01Z');
    const decisions = await service.tick();
    assert.equal(b.launches.length, 0);
    assert.equal(decisions[0]?.reason, 'overlap');
    assert.equal(decisions[0]?.runId, '2026-11-02T01-00-00Z-busy');
  });

  it('runner вышел, не начав прогона, — решение failed с кодом выхода', async () => {
    const b = bed();
    setServiceEnabled(triggerStatePath(b.home), true, new Date(b.clock.now));
    const service = b.service({ exitCode: 2 });
    await service.tick();
    b.clock.now = at('2026-11-02T03:00:01Z');
    const decisions = await service.tick();
    assert.equal(decisions[0]?.outcome, 'failed');
    assert.equal(decisions[0]?.reason, 'launch_failed');
    assert.match(decisions[0]?.detail ?? '', /кодом 2/);
  });
});

describe('schedule-trigger-service: keep_awake и уведомления', () => {
  it('keep_awake: true — удержание получает pid порождённого прогона; без ключа не зовётся', async () => {
    for (const [yaml, expected] of [['ui:\n  triggers:\n    keep_awake: true\n', 1], ['', 0]] as const) {
      const b = bed(PIPELINE, yaml);
      const held: number[] = [];
      setServiceEnabled(triggerStatePath(b.home), true, new Date(b.clock.now));
      const service = b.service({ keepAwake: (pid) => held.push(pid) });
      await service.tick();
      b.clock.now = at('2026-11-02T03:00:01Z');
      await service.tick();
      assert.equal(held.length, expected, yaml);
    }
  });

  it('пропуск по занятости зовёт хук schedule_skipped с причиной и адресом экрана', async () => {
    const out = join(makeJournalBed().home, 'notified.jsonl');
    const b = bed(PIPELINE, `notify:\n  command: 'cat >> ${out}'\n`);
    setServiceEnabled(triggerStatePath(b.home), true, new Date(b.clock.now));
    seedRun(b.runsRoot, b.projectRoot, {
      runId: '2026-11-02T01-00-00Z-busy',
      status: 'running',
      manifest: { pipeline: 'nightly', pipeline_file: b.file, started_at: new Date().toISOString(), pid: process.pid, finished_at: undefined },
    });
    const service = b.service();
    await service.tick();
    b.clock.now = at('2026-11-02T03:00:01Z');
    await service.tick();

    // Доставка асинхронна и не держит оборот: ждём строку журнала доставки
    // (она пишется после выхода команды), а не время.
    const delivered = join(b.home, '.burnex', 'notify.log');
    for (let i = 0; i < 400 && !existsSync(delivered); i += 1) await new Promise((resolve) => setTimeout(resolve, 25));
    assert.match(readFileSync(delivered, 'utf8'), /schedule_skipped: команда — доставлено/);
    const payload = JSON.parse(readFileSync(out, 'utf8').trim()) as Record<string, unknown>;
    assert.equal(payload.event, 'schedule_skipped');
    assert.equal(payload.pipeline, '.burnex/pipelines/nightly.yml');
    assert.equal((payload.schedule as Record<string, unknown>).reason, 'overlap');
    assert.match(String(payload.url), /\/schedule$/);
  });
});

describe('schedule-trigger-service: состояние', () => {
  it('журнал решений ограничен', () => {
    const b = bed();
    const file = triggerStatePath(b.home);
    const decision = {
      at: '2026-11-02T03:00:01.000Z',
      key: 'k',
      projectKey: 'p',
      project: '/p',
      pipeline: 'x.yml',
      entry: 0,
      cron: '0 3 * * *',
      moment: '2026-11-02T03:00:00.000Z',
      outcome: 'skipped' as const,
      reason: 'paused' as const,
    };
    updateTriggerState(file, (state) => ({ ...state, log: Array.from({ length: DECISION_LOG_LIMIT + 50 }, () => decision) }));
    assert.equal(readTriggerState(file).log.length, DECISION_LOG_LIMIT);
  });

  it('нечитаемый файл состояния откладывается рядом и называется — один раз в журнале демона, в burnex schedule и в ответе', async () => {
    const b = bed();
    const file = triggerStatePath(b.home);
    writeFileSync(file, '{не json');

    const state = readTriggerState(file);
    assert.equal(state.enabled, false);
    const aside = state.corrupt?.file ?? '';
    assert.match(aside, /triggers\.json\.corrupt-/);
    assert.equal(readFileSync(aside, 'utf8'), '{не json', 'прежний файл сохранён как был');
    assert.equal(readTriggerState(file).corrupt?.file, aside, 'отметка держится, второго отложенного файла нет');

    const logged: string[] = [];
    const service = b.service({ log: (line) => logged.push(line) });
    await service.tick();
    await service.tick();
    assert.equal(logged.filter((line) => line.includes(aside)).length, 1);

    const lines = await scheduleLines(b);
    assert.ok(lines.some((line) => line.includes(`был повреждён и отложен: ${aside}`)), lines.join('\n'));
    const overview = await buildSchedule(b.runsRoot, b.config, { home: b.home, now: new Date(b.clock.now) });
    assert.ok(overview.service.present && overview.service.corrupt?.file === aside);

    setServiceEnabled(file, true);
    assert.equal(readTriggerState(file).corrupt, undefined, 'переключение сервиса снимает отметку');
  });

  it('запись под блокировкой: демон и CLI в разных процессах не теряют изменений друг друга', async () => {
    const b = bed();
    const file = triggerStatePath(b.home);
    const module = new URL('../src/parts/ui/triggers/state.js', import.meta.url).href;
    const rounds = 300;
    const script = `const { setEntryPaused } = await import(${JSON.stringify(module)}); for (let i = 0; i < ${rounds}; i += 1) setEntryPaused(${JSON.stringify(file)}, 'child-' + i, true);`;
    const child = spawn(process.execPath, ['--input-type=module', '-e', script], { stdio: 'ignore' });
    const done = new Promise<number | null>((resolve) => child.once('exit', resolve));
    // Писать начинаем, когда пишет и второй процесс: иначе гонке негде случиться.
    await waitFor(() => existsSync(file), 'второй процесс начал писать');
    for (let i = 0; i < rounds; i += 1) setEntryPaused(file, `parent-${i}`, true);
    assert.equal(await done, 0);
    const keys = Object.keys(readTriggerState(file).entries);
    assert.equal(keys.filter((key) => key.startsWith('parent-')).length, rounds);
    assert.equal(keys.filter((key) => key.startsWith('child-')).length, rounds);
    assert.equal(existsSync(`${file}.lock`), false, 'блокировка снята');
  });
});

async function scheduleLines(b: Bed): Promise<string[]> {
  const lines: string[] = [];
  await runScheduleCommand({ command: 'schedule', positional: [], flags: {} }, (line) => lines.push(line), b.projectRoot, b.config, {
    home: b.home,
    now: new Date(b.clock.now),
  });
  return lines;
}

describe('schedule-trigger-service: burnex schedule', () => {
  async function cli(b: Bed, ...positional: string[]): Promise<string[]> {
    const lines: string[] = [];
    await runScheduleCommand({ command: 'schedule', positional, flags: {} }, (line) => lines.push(line), b.projectRoot, b.config, {
      home: b.home,
      now: new Date(b.clock.now),
    });
    return lines;
  }

  it('без демона говорит, что ничего не срабатывает, и перечисляет запись', async () => {
    const b = bed();
    const lines = await cli(b);
    assert.match(lines[0] ?? '', /демон: не запущен — расписания не срабатывают/);
    assert.match(lines[1] ?? '', /сервис триггеров: выключен/);
    assert.ok(lines.some((line) => /nightly\.yml#0\s+0 3 \* \* \*\s+UTC/.test(line)));
  });

  it('демон прежней версии без записи ui.pid (up --foreground) виден по отметке запущенного сервиса', async () => {
    const b = bed();
    const service = b.service();
    service.start();
    try {
      assert.equal(readTriggerState(triggerStatePath(b.home)).host?.pid, process.pid);
      const lines = await cli(b);
      assert.match(lines[0] ?? '', /^демон: работает/);
    } finally {
      service.stop();
    }
    assert.equal(readTriggerState(triggerStatePath(b.home)).host, undefined);
  });

  it('pause и resume ставят и снимают паузу записи по адресу <пайплайн>#<номер>', async () => {
    const b = bed();
    assert.deepEqual(await cli(b, 'pause', 'nightly#0'), ['запись .burnex/pipelines/nightly.yml#0 на паузе — её моменты пропускаются']);
    const paused = Object.values(readTriggerState(triggerStatePath(b.home)).entries);
    assert.deepEqual(paused.map((entry) => entry.paused), [true]);
    await cli(b, 'resume', 'nightly#0');
    const resumed = Object.values(readTriggerState(triggerStatePath(b.home)).entries);
    assert.deepEqual(resumed.map((entry) => entry.paused), [undefined]);
  });

  it('неизвестная запись отклоняется с перечнем', async () => {
    const b = bed();
    await assert.rejects(cli(b, 'pause', 'nightly#3'));
  });
});

describe('schedule-trigger-service: журнал решений', () => {
  const decision = (moment: string, reason?: 'paused' | 'overlap', key = 'p:nightly'): Parameters<typeof appendDecisions>[1][number] => ({
    at: moment,
    key,
    projectKey: 'p',
    project: '/p',
    pipeline: 'nightly.yml',
    entry: 0,
    cron: '* * * * *',
    moment,
    outcome: reason === undefined ? 'fired' : 'skipped',
    ...(reason === undefined ? {} : { reason }),
  });

  it('подряд идущие паузы записи сворачиваются в одну строку с мигом первой', () => {
    let log = appendDecisions([], [decision('2026-11-02T03:00:00Z')]);
    for (const minute of ['01', '02', '03']) log = appendDecisions(log, [decision(`2026-11-02T03:${minute}:00Z`, 'paused')]);
    log = appendDecisions(log, [decision('2026-11-02T03:04:00Z', 'paused', 'p:other')]);
    assert.deepEqual(
      log.map((entry) => [entry.key, entry.moment, entry.reason, entry.absorbedSince]),
      [
        ['p:nightly', '2026-11-02T03:00:00Z', undefined, undefined],
        ['p:nightly', '2026-11-02T03:03:00Z', 'paused', '2026-11-02T03:01:00Z'],
        ['p:other', '2026-11-02T03:04:00Z', 'paused', undefined],
      ],
    );
  });

  it('пропуск другой причины паузы не сворачивает', () => {
    const log = appendDecisions(appendDecisions([], [decision('2026-11-02T03:01:00Z', 'paused')]), [decision('2026-11-02T03:02:00Z', 'overlap')]);
    assert.equal(log.length, 2);
  });
});
