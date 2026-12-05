import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { buildStepEnv, injectedVariables, parseEnvFile } from '../src/parts/pipeline/run/exec/env.js';
import { BUILTIN_CONFIG } from '../src/parts/pipeline/config/defaults.js';
import { runProcess } from '../src/parts/pipeline/run/exec/process.js';
import { planAttempt, runAttempts } from '../src/parts/pipeline/run/exec/attempts.js';
import { executeRunStep } from '../src/parts/pipeline/run/exec/runStep.js';
import { jobScratchDir } from '../src/parts/pipeline/run/journal/paths.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { runPipeline } from '../src/parts/pipeline/run/runner.js';
import { makeProject, testBaseEnv } from './helpers.js';
import type { Attempts, RunStep } from '../src/parts/pipeline/document/model.js';
import { tempDir } from './tmp.js';

const NO_ATTEMPTS: Attempts = { max: 1, escalation: [] };

function makeRunStep(overrides: Partial<RunStep> = {}): RunStep {
  return {
    kind: 'run',
    id: 'c',
    index: 1,
    env: {},
    context: [],
    contextInherit: true,
    contextExclude: [],
    timeoutMs: 5_000,
    expect: [],
    attempts: NO_ATTEMPTS,
    command: ['echo', 'ok'],
    ...overrides,
  } as RunStep;
}

describe('step-execution: окружение', () => {
  // Сценарий: «Перекрытие по уровням»
  it('шаг перекрывает пайплайн', () => {
    const { env } = buildStepEnv({
      base: {},
      envFiles: [],
      pipeline: { NODE_ENV: 'test' },
      job: {},
      step: { NODE_ENV: 'development' },
      injected: {},
      deny: [],
      cwd: '/tmp',
    });
    assert.equal(env.NODE_ENV, 'development');
  });

  it('наследует окружение процесса целиком', () => {
    const { env } = buildStepEnv({
      base: { JAVA_HOME: '/opt/java', SSH_AUTH_SOCK: '/tmp/agent.sock' },
      envFiles: [],
      pipeline: {},
      job: {},
      step: {},
      injected: {},
      deny: [],
      cwd: '/tmp',
    });
    assert.equal(env.JAVA_HOME, '/opt/java');
    assert.equal(env.SSH_AUTH_SOCK, '/tmp/agent.sock');
  });

  it('умолчания запретов не ломают git по ssh', () => {
    // Шаблон SSH_* выглядел осторожным, но вычёркивал адрес сокета агента, и
    // первый же шаг с git по ssh переставал работать.
    const { env } = buildStepEnv({
      base: { SSH_AUTH_SOCK: '/tmp/agent.sock', SSH_AGENT_PID: '42', MY_PRIVATE_KEY: 'секрет' },
      envFiles: [],
      pipeline: {},
      job: {},
      step: {},
      injected: {},
      deny: BUILTIN_CONFIG.env_deny ?? [],
      cwd: '/tmp',
    });

    assert.equal(env.SSH_AUTH_SOCK, '/tmp/agent.sock');
    assert.equal(env.SSH_AGENT_PID, '42');
    assert.equal(env.MY_PRIVATE_KEY, undefined, 'ключи по-прежнему вычёркиваются');
  });

  // Сценарий: «Запрет применяется последним»
  it('вычёркивает переменную под запретом и сообщает, каким шаблоном', () => {
    const { env, denied } = buildStepEnv({
      base: { GH_TOKEN: 'из окружения' },
      envFiles: [],
      pipeline: {},
      job: { AWS_REGION: 'eu-west-1' },
      step: { HARMLESS: '1' },
      injected: {},
      deny: ['*_TOKEN', 'AWS_*'],
      cwd: '/tmp',
    });

    assert.equal(env.GH_TOKEN, undefined);
    assert.equal(env.AWS_REGION, undefined);
    assert.equal(env.HARMLESS, '1');
    assert.deepEqual(
      denied.map((item) => [item.name, item.pattern]).sort(),
      [
        ['AWS_REGION', 'AWS_*'],
        ['GH_TOKEN', '*_TOKEN'],
      ],
    );
  });

  it('читает переменные из env_files', () => {
    const dir = tempDir('exec-');
    writeFileSync(join(dir, '.env.test'), '# комментарий\nAPI_BASE="https://x"\nexport CI=1\nмусор\n');

    const { env } = buildStepEnv({
      base: {},
      envFiles: ['.env.test'],
      pipeline: {},
      job: {},
      step: {},
      injected: {},
      deny: [],
      cwd: dir,
    });

    assert.equal(env.API_BASE, 'https://x');
    assert.equal(env.CI, '1');
    assert.equal(parseEnvFile(join(dir, 'нет.env')).X, undefined);
  });

  // Сценарий: «Инжектируемые переменные»
  it('добавляет переменные stepcast', () => {
    const injected = injectedVariables({
      runId: 'r1',
      runDir: '/runs/r1',
      binPath: '/usr/local/lib/node_modules/stepcast/dist/src/bin.js',
      jobId: 'build',
      jobDir: '/runs/r1/jobs/build',
      stepId: 'compile',
      stepDir: '/runs/r1/jobs/build/steps/01-compile',
      attempt: 2,
      jobAttempt: 1,
      jobAttemptMax: 1,
      workspace: '/work',
      artifacts: '/runs/r1/artifacts',
      scratch: '/runs/r1/jobs/build/scratch',
    });

    const { env } = buildStepEnv({
      base: {},
      envFiles: [],
      pipeline: {},
      job: {},
      step: {},
      injected,
      deny: [],
      cwd: '/tmp',
    });

    assert.equal(env.BURNEX_RUN_ID, 'r1');
    assert.equal(env.BURNEX_JOB, 'build');
    assert.equal(env.BURNEX_STEP, 'compile');
    assert.equal(env.BURNEX_ATTEMPT, '2');
    assert.equal(env.BURNEX_WORKSPACE, '/work');
    assert.equal(env.BURNEX_BIN, '/usr/local/lib/node_modules/stepcast/dist/src/bin.js');
    assert.equal(env.BURNEX_SCRATCH, '/runs/r1/jobs/build/scratch');
  });

  // Сценарий: «Инжектируемые переменные не переопределяются»
  it('не даёт шагу подменить переменные stepcast', () => {
    const { env } = buildStepEnv({
      base: {},
      envFiles: [],
      pipeline: {},
      job: {},
      step: { BURNEX_JOB: 'подделка', BURNEX_BIN: 'подделка', BURNEX_SCRATCH: 'подделка' },
      injected: {
        BURNEX_JOB: 'build',
        BURNEX_BIN: '/real/bin.js',
        BURNEX_SCRATCH: '/runs/r1/jobs/build/scratch',
      },
      deny: [],
      cwd: '/tmp',
    });
    assert.equal(env.BURNEX_JOB, 'build');
    assert.equal(env.BURNEX_BIN, '/real/bin.js');
    assert.equal(env.BURNEX_SCRATCH, '/runs/r1/jobs/build/scratch');
  });

  it('переменные stepcast не попадают под запреты', () => {
    const { env, denied } = buildStepEnv({
      base: {},
      envFiles: [],
      pipeline: {},
      job: {},
      step: {},
      injected: { BURNEX_RUN_ID: 'r1', BURNEX_SCRATCH: '/runs/r1/jobs/build/scratch', STEPCAST_RUN_ID: 'r1' },
      deny: ['BURNEX_*', 'STEPCAST_*'],
      cwd: '/tmp',
    });
    assert.equal(env.BURNEX_RUN_ID, 'r1');
    assert.equal(env.BURNEX_SCRATCH, '/runs/r1/jobs/build/scratch');
    // Прежнее имя переходного периода — тоже переменная движка.
    assert.equal(env.STEPCAST_RUN_ID, 'r1');
    assert.deepEqual(denied, []);
  });
});

describe('step-execution: процесс', () => {
  // Сценарий: «Форма списком»
  it('исполняет список argv без оболочки', async () => {
    const result = await runProcess({
      command: ['echo', 'a b', '$HOME'],
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 5_000,
    });
    assert.equal(result.exitCode, 0);
    assert.equal(result.stdout.trim(), 'a b $HOME', 'подстановка оболочки не выполняется');
  });

  it('лог с пределом переносит переросшую часть в .1 и хранит хвост вывода', async () => {
    const dir = tempDir('exec-');
    const stdoutPath = join(dir, 'stdout.log');
    // Строки уходят отдельными записями с паузой: так кусков в канале несколько.
    const script =
      "const fs = require('fs'); let i = 0; const tick = () => { fs.writeSync(1, String(i).padStart(99, '.') + '\\n'); i += 1; if (i < 50) setTimeout(tick, 2); }; tick();";
    const result = await runProcess({
      command: [process.execPath, '-e', script],
      cwd: dir,
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 10_000,
      stdoutPath,
      maxFileBytes: 1_000,
    });
    assert.equal(result.exitCode, 0);
    // Сколько кусков дойдёт из канала, решает ОС: перенос в `.1` случается,
    // когда кусков несколько, а кусок больше предела сам урезается до хвоста.
    const current = readFileSync(stdoutPath, 'utf8');
    const previous = existsSync(`${stdoutPath}.1`) ? readFileSync(`${stdoutPath}.1`, 'utf8') : '';
    assert.ok(Buffer.byteLength(current) <= 1_000, `файл лога в пределе: ${Buffer.byteLength(current)}`);
    assert.ok(Buffer.byteLength(previous) <= 1_000);
    if (previous !== '') assert.match(current, /^\[burnex: лог перерос 1000 байт, предыдущая часть — stdout\.log\.1\]/);
    assert.match(current, /\.49\n$/, 'хвост вывода на месте');
    assert.doesNotMatch(current + previous, /\.{97}0\n/, 'начало вывода отброшено');
  });

  // Сценарий: «Форма строкой»
  it('исполняет строку через оболочку платформы', async () => {
    const result = await runProcess({
      command: 'echo one && echo two',
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 5_000,
    });
    assert.equal(result.exitCode, 0);
    assert.deepEqual(result.stdout.trim().split('\n'), ['one', 'two']);
  });

  // Сценарий: «Рабочая директория»
  it('запускает процесс в рабочей директории работы', async () => {
    const dir = tempDir('exec-');
    mkdirSync(join(dir, 'inner'));
    const result = await runProcess({
      command: ['pwd'],
      cwd: join(dir, 'inner'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 5_000,
    });
    assert.match(result.stdout.trim(), /inner$/);
  });

  it('передаёт окружение и не наследует лишнего', async () => {
    const result = await runProcess({
      command: 'echo "$MARKER-$HOME"',
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '', MARKER: 'да' },
      timeoutMs: 5_000,
    });
    assert.equal(result.stdout.trim(), 'да-');
  });

  it('пишет потоки в файлы построчным текстом', async () => {
    const dir = tempDir('exec-');
    const result = await runProcess({
      command: 'echo вывод; echo ошибка 1>&2',
      cwd: dir,
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 5_000,
      stdoutPath: join(dir, 'stdout.log'),
      stderrPath: join(dir, 'stderr.log'),
    });

    assert.equal(result.exitCode, 0);
    assert.equal(readFileSync(join(dir, 'stdout.log'), 'utf8').trim(), 'вывод');
    assert.equal(readFileSync(join(dir, 'stderr.log'), 'utf8').trim(), 'ошибка');
  });

  // Сценарий: «Шаг превысил время»
  it('прерывает шаг по таймауту', async () => {
    const result = await runProcess({
      command: ['sleep', '5'],
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 150,
      graceMs: 200,
    });
    assert.equal(result.outcome, 'timeout');
    assert.notEqual(result.signal, null);
  });

  // Сценарий: «Процесс не завершился по SIGTERM»
  it('добивает процесс, переживший мягкий сигнал', async () => {
    // Ловушка на SIGTERM: процесс переживает мягкий сигнал и уходит только
    // по SIGKILL — ровно тот случай, ради которого нужна отсрочка. Прерывание
    // приходит, когда ловушка уже стоит (процесс сам говорит «готов»): по
    // таймеру оно под нагрузкой опережало `trap`, и оболочка честно умирала
    // от мягкого сигнала — добивать было некого.
    const controller = new AbortController();
    const result = await runProcess({
      command: "trap '' TERM; echo готов; sleep 5",
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 30_000,
      graceMs: 150,
      signal: controller.signal,
      onStdout: (chunk) => {
        if (chunk.includes('готов')) controller.abort();
      },
    });
    assert.equal(result.outcome, 'canceled');
    assert.equal(result.forceKilled, true);
  });

  it('убивает всё дерево процессов, а не только потомка', async () => {
    const dir = tempDir('exec-');
    const marker = join(dir, 'внук-жив');
    const result = await runProcess({
      // Внук переживёт смерть родителя, если убивать не группу.
      command: `sh -c '(sleep 1; echo x > ${marker}) & sleep 5'`,
      cwd: dir,
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 100,
      graceMs: 150,
    });

    assert.equal(result.outcome, 'timeout');
    await new Promise((resolve) => setTimeout(resolve, 1500));
    assert.equal(existsSync(marker), false, 'внук должен быть убит вместе с группой');
  });

  // Сценарий: «Молчание процесса»
  it('сообщает о тишине, не прерывая шаг', async () => {
    const silences: number[] = [];
    const result = await runProcess({
      command: 'echo начали; sleep 0.4; echo кончили',
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 5_000,
      stallTimeoutMs: 100,
      onStall: (ms) => silences.push(ms),
    });

    assert.equal(result.outcome, 'exited');
    assert.equal(result.exitCode, 0);
    assert.ok(silences.length > 0, 'молчание должно быть замечено');
    assert.match(result.stdout, /кончили/, 'шаг не прерван');
  });

  it('прерывается по внешней отмене', async () => {
    const controller = new AbortController();
    setTimeout(() => controller.abort(), 100);
    const result = await runProcess({
      command: ['sleep', '5'],
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 10_000,
      graceMs: 200,
      signal: controller.signal,
    });
    assert.equal(result.outcome, 'canceled');
  });

  it('сигнал, взведённый до запуска, процесса не заводит', async () => {
    const dir = tempDir('exec-');
    const marker = join(dir, 'запущен');
    const controller = new AbortController();
    controller.abort();

    const started = Date.now();
    const result = await runProcess({
      command: `echo x > ${marker}; sleep 5`,
      cwd: dir,
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 10_000,
      signal: controller.signal,
    });

    assert.equal(result.outcome, 'canceled');
    assert.equal(result.exitCode, null);
    assert.ok(Date.now() - started < 1_000, 'отмена до запуска не ждёт ни процесса, ни его таймаута');
    assert.equal(existsSync(marker), false, 'процесс не должен был стартовать');
  });

  it('добивает внука, пережившего мягкий сигнал, когда прямой потомок уже вышел', async () => {
    const dir = tempDir('exec-');
    const marker = join(dir, 'внук-жив');
    const controller = new AbortController();
    const result = await runProcess({
      // Внук игнорирует SIGTERM и не держит труб движка: прямой потомок
      // выходит по мягкому сигналу сразу, и без ожидания группы таймер
      // добивания снимался бы вместе с ним — внук доживал бы своё.
      // Игнорирование ставится до порождения внука и наследуется им, сам
      // потомок затем возвращает умолчание; отмена приходит только после
      // «готов» — иначе под нагрузкой сигнал застал бы оболочку раньше внука.
      command: `trap '' TERM; (sleep 2; echo x > ${marker}) >/dev/null 2>&1 & trap - TERM; echo готов; sleep 5`,
      cwd: dir,
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 10_000,
      graceMs: 200,
      signal: controller.signal,
      onStdout: (chunk) => {
        if (chunk.includes('готов')) controller.abort();
      },
    });

    assert.equal(result.outcome, 'canceled');
    assert.equal(result.forceKilled, true, 'группу пришлось добивать из-за внука');
    await new Promise((resolve) => setTimeout(resolve, 2300));
    assert.equal(existsSync(marker), false, 'внук должен быть убит, а не дожить до записи');
  });

  it('interrupt: первым идёт SIGINT, и процесс успевает завершиться сам', async () => {
    const script =
      "process.on('SIGINT', () => { console.log('получен SIGINT'); process.exit(0); });" +
      "process.on('SIGTERM', () => { console.log('получен SIGTERM'); process.exit(0); });" +
      "console.log('готов'); setTimeout(() => {}, 10000);";
    const controller = new AbortController();
    const result = await runProcess({
      command: [process.execPath, '-e', script],
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 10_000,
      graceMs: 5_000,
      interrupt: true,
      signal: controller.signal,
      // Отмена — только когда обработчики уже стоят: иначе SIGINT застал бы
      // процесс на старте и завершил его умолчательным действием.
      onStdout: (chunk) => {
        if (chunk.includes('готов')) controller.abort();
      },
    });

    assert.equal(result.outcome, 'canceled');
    assert.match(result.stdout, /получен SIGINT/);
    assert.doesNotMatch(result.stdout, /получен SIGTERM/);
    assert.equal(result.forceKilled, false);
  });

  it('interrupt: процесс, переживший SIGINT, получает SIGTERM, а затем SIGKILL', async () => {
    const script =
      "process.on('SIGINT', () => console.log('получен SIGINT'));" +
      "process.on('SIGTERM', () => console.log('получен SIGTERM'));" +
      "console.log('готов'); setTimeout(() => {}, 10000);";
    const controller = new AbortController();
    const result = await runProcess({
      command: [process.execPath, '-e', script],
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 10_000,
      // Ступень SIGINT не длиннее отсрочки добивания: 150мс до SIGTERM и
      // ещё 150мс до SIGKILL.
      graceMs: 150,
      interrupt: true,
      signal: controller.signal,
      onStdout: (chunk) => {
        if (chunk.includes('готов')) controller.abort();
      },
    });

    assert.equal(result.outcome, 'canceled');
    assert.match(result.stdout, /получен SIGINT[\s\S]*получен SIGTERM/);
    assert.equal(result.forceKilled, true);
  });

  it('stallAction: kill завершает молчащий процесс с исходом stalled', async () => {
    const silences: number[] = [];
    const started = Date.now();
    const result = await runProcess({
      command: 'echo начали; sleep 5; echo кончили',
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 10_000,
      graceMs: 200,
      stallTimeoutMs: 150,
      stallAction: 'kill',
      onStall: (ms) => silences.push(ms),
    });

    assert.equal(result.outcome, 'stalled');
    assert.deepEqual(silences, [150], 'о молчании сообщено один раз — перед завершением');
    assert.doesNotMatch(result.stdout, /кончили/);
    assert.ok(Date.now() - started < 4_000, 'процесс завершён, а не дождался собственного конца');
  });

  it('stallAction: kill не трогает процесс, который пишет вывод', async () => {
    const result = await runProcess({
      command: 'for i in 1 2 3 4 5; do echo $i; sleep 0.1; done',
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 10_000,
      stallTimeoutMs: 2_000,
      stallAction: 'kill',
    });

    assert.equal(result.outcome, 'exited');
    assert.equal(result.exitCode, 0);
  });

  it('вывод сверх предела памяти теряет середину, а не конец', async () => {
    const script =
      "console.log('НАЧАЛО'); for (let i = 0; i < 20000; i++) console.log('строка ' + i);" +
      "console.log('ПРИЧИНА ОТКАЗА В КОНЦЕ');";
    const result = await runProcess({
      command: [process.execPath, '-e', script],
      cwd: tempDir('exec-'),
      env: { PATH: process.env.PATH ?? '' },
      timeoutMs: 10_000,
      maxCapturedBytes: 200,
    });

    assert.equal(result.exitCode, 0);
    assert.match(result.stdout, /^НАЧАЛО/);
    assert.match(result.stdout, /\[вывод обрезан\]/);
    assert.match(result.stdout, /ПРИЧИНА ОТКАЗА В КОНЦЕ\n$/);
    assert.doesNotMatch(result.stdout, /строка 100\n/, 'середина вывода в память не попадает');
  });
});

describe('runner-disposers: запуск процесса не оставляет взведённых таймеров', () => {
  /**
   * Считает таймеры, заведённые за время вызова, и те из них, что сняты.
   * Взведённый таймер, переживший вызов, держит ссылку на замыкание шага —
   * а у процесса, не сумевшего стартовать, снимать его было некому.
   */
  async function timersAfter(call: () => Promise<unknown>): Promise<{ created: number; leaked: number }> {
    const realSet = globalThis.setTimeout;
    const realClear = globalThis.clearTimeout;
    const live = new Set<unknown>();
    let created = 0;

    globalThis.setTimeout = ((handler: never, ms: never, ...rest: never[]) => {
      const timer = realSet(handler, ms, ...rest);
      created += 1;
      live.add(timer);
      return timer;
    }) as typeof setTimeout;
    globalThis.clearTimeout = ((timer: never) => {
      live.delete(timer);
      return realClear(timer);
    }) as typeof clearTimeout;

    try {
      await call();
    } finally {
      globalThis.setTimeout = realSet;
      globalThis.clearTimeout = realClear;
    }
    return { created, leaked: live.size };
  }

  it('снимает таймеры процесса, который не удалось запустить', async () => {
    const dir = tempDir('exec-');
    const { created, leaked } = await timersAfter(() =>
      runProcess({
        command: [join(dir, 'команды-нет')],
        cwd: dir,
        env: {},
        timeoutMs: 60_000,
      }),
    );

    assert.ok(created > 0, 'таймеры вообще заводились');
    assert.equal(leaked, 0);
  });

  it('снимает таймеры после обычного завершения', async () => {
    const dir = tempDir('exec-');
    const { leaked } = await timersAfter(() =>
      runProcess({
        command: ['sh', '-c', 'echo готово'],
        cwd: dir,
        env: {},
        timeoutMs: 60_000,
        stallTimeoutMs: 30_000,
        onStall: () => undefined,
      }),
    );

    assert.equal(leaked, 0);
  });
});

describe('step-execution: попытки', () => {
  // Сценарий: «Умолчание числа попыток»
  it('без объявления выполняется одна попытка', async () => {
    let calls = 0;
    const result = await runAttempts({
      attempts: NO_ATTEMPTS,
      run: async () => {
        calls += 1;
        return { passed: false, value: calls };
      },
    });
    assert.equal(calls, 1);
    assert.equal(result.passed, false);
  });

  // Сценарий: «Успех со второй попытки»
  it('останавливается на успешной попытке и хранит обе', async () => {
    const result = await runAttempts<number>({
      attempts: { max: 3, escalation: [] },
      run: async (plan) => ({ passed: plan.attempt === 2, value: plan.attempt }),
    });
    assert.equal(result.passed, true);
    assert.equal(result.attemptsUsed, 2);
    assert.deepEqual(result.outcomes, [1, 2]);
  });

  // Сценарий: «Исчерпание попыток»
  it('исчерпывает попытки и отдаёт отказ', async () => {
    const result = await runAttempts<number>({
      attempts: { max: 3, escalation: [] },
      run: async (plan) => ({ passed: false, value: plan.attempt }),
    });
    assert.equal(result.passed, false);
    assert.equal(result.attemptsUsed, 3);
  });

  it('прекращает попытки, когда внешний ограничитель против', async () => {
    const result = await runAttempts<number>({
      attempts: { max: 5, escalation: [] },
      run: async (plan) => ({ passed: false, value: plan.attempt }),
      canContinue: (attempt) => attempt < 2,
    });
    assert.equal(result.attemptsUsed, 2);
    assert.equal(result.stoppedEarly, true);
  });

  // Неустранимый отказ бэкенда прекращает попытки немедленно, не расходуя
  // оставшиеся: см. requirement «Повторные попытки» в step-execution/spec.md.
  it('терминальная попытка прекращает цикл, даже когда max позволяет ещё', async () => {
    let calls = 0;
    const result = await runAttempts<number>({
      attempts: { max: 3, escalation: [] },
      run: async (plan) => {
        calls += 1;
        return { passed: false, value: plan.attempt, terminal: true };
      },
    });
    assert.equal(calls, 1);
    assert.equal(result.passed, false);
    assert.equal(result.attemptsUsed, 1);
    assert.equal(result.stoppedEarly, true);
  });

  // Сценарий: «Передача причины отказа»
  it('первая ступень эскалации добавляет вывод отказа со второй попытки', () => {
    const attempts: Attempts = {
      max: 3,
      escalation: [{ includeFailure: true }, { includeFailure: true, model: 'opus' }],
    };
    assert.equal(planAttempt(1, attempts).includeFailure, false, 'первая попытка идёт как объявлено');
    assert.equal(planAttempt(2, attempts).includeFailure, true);
  });

  // Сценарий: «Смена модели на поздней попытке»
  it('вторая ступень меняет модель на третьей попытке', () => {
    const attempts: Attempts = {
      max: 3,
      escalation: [{ includeFailure: true }, { includeFailure: true, model: 'opus' }],
    };
    assert.equal(planAttempt(2, attempts).model, undefined);
    assert.equal(planAttempt(3, attempts).model, 'opus');
  });

  // Сценарий: «Список короче числа попыток»
  it('повторяет последнюю ступень, когда список короче max', () => {
    const attempts: Attempts = {
      max: 5,
      escalation: [{ includeFailure: false }, { includeFailure: true, model: 'opus' }],
    };
    assert.equal(planAttempt(4, attempts).model, 'opus');
    assert.equal(planAttempt(5, attempts).model, 'opus');
  });
});

describe('step-execution: шаг целиком', () => {
  it('успешный шаг завершается с одной попыткой', async () => {
    const dir = tempDir('exec-');
    const result = await executeRunStep({
      step: makeRunStep(),
      cwd: dir,
      stepDir: dir,
      env: () => ({ PATH: process.env.PATH ?? '' }),
    });

    assert.equal(result.status, 'success');
    assert.equal(result.attempts.length, 1);
    assert.equal(result.attempts[0]?.exit_code, 0);
    assert.ok(existsSync(join(dir, 'stdout.log')));
  });

  it('повторяет упавший шаг и хранит каждую попытку отдельно', async () => {
    const dir = tempDir('exec-');
    const result = await executeRunStep({
      step: makeRunStep({
        command: ['false'],
        attempts: { max: 3, escalation: [] },
        expect: [{ kind: 'exit_code', value: 0 }],
      }),
      cwd: dir,
      stepDir: dir,
      env: (plan) => ({ PATH: process.env.PATH ?? '', BURNEX_ATTEMPT: String(plan.attempt) }),
    });

    assert.equal(result.status, 'failed');
    assert.equal(result.attempts.length, 3);
    assert.deepEqual(
      result.attempts.map((attempt) => attempt.attempt),
      [1, 2, 3],
    );
    // Логи каждой попытки лежат отдельно: иначе диагноз «проходит с третьего
    // раза» опирался бы только на счётчик.
    assert.ok(existsSync(join(dir, 'stdout.log')));
    assert.ok(existsSync(join(dir, 'stdout.2.log')));
    assert.ok(existsSync(join(dir, 'stdout.3.log')));
  });

  it('уважает объявленный ожидаемый код возврата', async () => {
    const dir = tempDir('exec-');
    const result = await executeRunStep({
      step: makeRunStep({
        command: 'exit 3',
        expect: [{ kind: 'exit_code', value: 3 }],
      }),
      cwd: dir,
      stepDir: dir,
      env: () => ({ PATH: process.env.PATH ?? '' }),
    });
    assert.equal(result.status, 'success');
  });

  it('таймаут завершает шаг отказом с внятной причиной', async () => {
    const dir = tempDir('exec-');
    const result = await executeRunStep({
      step: makeRunStep({ command: ['sleep', '5'], timeoutMs: 120 }),
      cwd: dir,
      stepDir: dir,
      graceMs: 150,
      env: () => ({ PATH: process.env.PATH ?? '' }),
    });

    assert.equal(result.status, 'failed');
    assert.match(result.reason ?? '', /не завершился/);
  });
});

describe('step-execution: BURNEX_SCRATCH в прогоне', () => {
  it('доходит до командного шага', async () => {
    const project = makeProject({
      'burnex.yml': `
version: 1
kind: pipeline
name: scratch-env
workspace: { mode: cwd }
jobs:
  build:
    steps:
      - id: show
        run: [sh, -c, 'echo "$BURNEX_SCRATCH" > seen.txt']
        expect: [{ exit_code: 0 }]
`,
    });
    const runsRoot = tempDir('runs-');
    const result = await runPipeline({
      expanded: expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config }),
      config: { ...project.config, runs: { ...project.config.runs, root: runsRoot } },
      projectRoot: project.root,
      cwd: project.root,
      baseEnv: testBaseEnv(),
    });

    assert.equal(result.status, 'success');
    assert.equal(
      readFileSync(project.path('seen.txt'), 'utf8').trim(),
      jobScratchDir(result.journal.paths, 'build'),
    );
  });

  // Сценарий: «Каталог общий для шагов работы». Каталог заведён у работы, а не
  // у шага, — иначе живая проверка не может ни разложить черновик заранее, ни
  // забрать его на следующем шаге.
  it('открывает следующему шагу работы то, что записал предыдущий', async () => {
    const project = makeProject({
      'burnex.yml': `
version: 1
kind: pipeline
name: scratch-shared
workspace: { mode: cwd }
jobs:
  build:
    steps:
      - id: write
        run: [sh, -c, 'echo черновик > "$BURNEX_SCRATCH/заметка.txt"']
        expect: [{ exit_code: 0 }]
      - id: read
        run: [sh, -c, 'cat "$BURNEX_SCRATCH/заметка.txt" > прочитано.txt']
        expect: [{ exit_code: 0 }]
`,
    });
    const runsRoot = tempDir('runs-');
    const result = await runPipeline({
      expanded: expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config }),
      config: { ...project.config, runs: { ...project.config.runs, root: runsRoot } },
      projectRoot: project.root,
      cwd: project.root,
      baseEnv: testBaseEnv(),
    });

    assert.equal(result.status, 'success');
    assert.equal(readFileSync(project.path('прочитано.txt'), 'utf8').trim(), 'черновик');
  });

  // Каталог черновиков общий на всю работу, а не на итерацию: шаг должен
  // видеть один и тот же путь на каждом проходе цикла.
  it('остаётся тем же путём на каждой итерации работы', async () => {
    const project = makeProject({
      'burnex.yml': `
version: 1
kind: pipeline
name: scratch-env-loop
workspace: { mode: cwd }
jobs:
  looped:
    until:
      max_iterations: 2
      check:
        - cmd: 'false'
    steps:
      - id: append
        run: [sh, -c, 'echo "$BURNEX_SCRATCH" >> seen.txt']
        expect: [{ exit_code: 0 }]
`,
    });
    const runsRoot = tempDir('runs-');
    const result = await runPipeline({
      expanded: expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config }),
      config: { ...project.config, runs: { ...project.config.runs, root: runsRoot } },
      projectRoot: project.root,
      cwd: project.root,
      baseEnv: testBaseEnv(),
    });

    const scratch = jobScratchDir(result.journal.paths, 'looped');
    const lines = readFileSync(project.path('seen.txt'), 'utf8').trim().split('\n');
    assert.deepEqual(lines, [scratch, scratch]);
  });
});
