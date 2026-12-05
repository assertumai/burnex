import assert from 'node:assert/strict';
import { chmodSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { createClaudeAdapter } from '../src/parts/backends/claude/adapter.js';
import { describeMissingBinary, findExecutable } from '../src/parts/pipeline/backend/binary.js';
import {
  classifyFailureOutput,
  classifyFailureStatus,
  classifyFailureText,
} from '../src/parts/pipeline/backend/failure.js';
import { createFakeBackend, initLine, resultLine, type FakeBackend } from '../src/parts/pipeline/backend/fake.js';
import { createBackendSlots } from '../src/parts/pipeline/backend/slots.js';
import { describeRefusal, type BackendAdapter } from '../src/parts/pipeline/backend/types.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { createSessionRegistry, executeAgentStep } from '../src/parts/pipeline/run/exec/agentStep.js';
import { backoffDelay, DEFAULT_BACKOFF } from '../src/parts/pipeline/run/exec/backoff.js';
import { createLineBuffer, describeTruncatedLine } from '../src/parts/pipeline/run/exec/lines.js';
import { readEvents, readStatus, resolveRun } from '../src/parts/pipeline/run/journal/reader.js';
import { runPipeline, type RunOptions, type RunResult } from '../src/parts/pipeline/run/runner.js';
import { BurnexError, ExitCode } from '../src/kernel/errors.js';
import type { BackendConfig, Config } from '../src/parts/pipeline/config/resolve.js';
import type { AgentStep } from '../src/parts/pipeline/document/model.js';
import { makeProject, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

/** Конверт результата Claude Code с ошибкой API: код состояния и текст. */
function apiErrorLine(status: number | null, text: string): string {
  return JSON.stringify({
    type: 'result',
    subtype: 'success',
    is_error: true,
    api_error_status: status,
    terminal_reason: 'api_error',
    result: text,
  });
}

const OVERLOADED = apiErrorLine(
  529,
  'API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}',
);
const TOO_LONG = apiErrorLine(
  400,
  'API Error: 400 {"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 215000 tokens > 200000 maximum"}}',
);
const BAD_REQUEST = apiErrorLine(
  400,
  'API Error: 400 {"type":"error","error":{"type":"invalid_request_error","message":"tools.0.custom.name: String should match pattern"}}',
);

const PIPELINE = `
version: 1
kind: pipeline
name: backend-failures
jobs:
  build:
    steps:
      - id: plan
        agent: fake
        prompt: "Сделай план"
        attempts: { max: 3 }
`;

/** Быстрое расписание пауз: настоящие длятся секунды и минуты. */
const FAST: NonNullable<RunOptions['backoff']> = {
  transient: { baseMs: 20, maxMs: 40, retries: 2 },
};

async function run(
  project: Project,
  backends: Readonly<Record<string, FakeBackend | BackendAdapter>>,
  options: {
    readonly configOverride?: Partial<Config['defaults']>;
    readonly signal?: AbortSignal;
    readonly backoff?: RunOptions['backoff'];
    /** Заранее известный корень прогонов — нужен тесту, читающему журнал по ходу исполнения. */
    readonly runsRoot?: string;
  } = {},
): Promise<RunResult> {
  return runPipeline({
    expanded: expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config }),
    config: {
      ...project.config,
      runs: { ...project.config.runs, root: options.runsRoot ?? tempDir('runs-') },
      defaults: { ...project.config.defaults, ...options.configOverride },
    },
    projectRoot: project.root,
    cwd: project.root,
    ...(options.signal === undefined ? {} : { signal: options.signal }),
    backoff: options.backoff ?? FAST,
    adapterFor: (name) => {
      const backend = backends[name];
      assert.ok(backend !== undefined, `нет поддельного бэкенда для «${name}»`);
      return 'adapter' in backend ? backend.adapter : backend;
    },
  });
}

/** Дождаться появления события в журнале прогона, ещё идущего. */
async function waitForRunEvent(runsRoot: string, projectRoot: string, kind: string, timeoutMs = 60_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      if (readEvents(resolveRun(runsRoot, projectRoot)).some((event) => event.kind === kind)) return;
    } catch {
      // Журнал прогона ещё не создан — рано, пробуем снова.
    }
    if (Date.now() > deadline) throw new Error(`событие ${kind} не появилось за ${timeoutMs}мс`);
    await sleep(20);
  }
}

function jobOf(result: RunResult, id: string): ReturnType<typeof readStatus>['jobs'][number] {
  const job = readStatus(result.journal.paths).jobs.find((item) => item.id === id);
  assert.ok(job !== undefined, `работа ${id} не найдена в состоянии`);
  return job;
}

function eventsOf(result: RunResult, kind: string): ReturnType<typeof readEvents> {
  return readEvents(result.journal.paths).filter((event) => event.kind === kind);
}

function makeAgentStep(overrides: Partial<AgentStep> = {}): AgentStep {
  return {
    kind: 'agent',
    id: 'ask',
    index: 1,
    env: {},
    context: [],
    contextInherit: true,
    contextExclude: [],
    timeoutMs: 5_000,
    expect: [],
    attempts: { max: 1, escalation: [] },
    agent: 'fake',
    session: 'default',
    prompt: 'сделай',
    ...overrides,
  } as AgentStep;
}

const CLAUDE: BackendConfig = {
  command: 'claude',
  enabled: true,
  defaultModel: 'sonnet',
  concurrency: 2,
  cacheReadWeight: 0.1,
  sessions: true,
  structuredOutput: true,
  strictPermissions: true,
  mcp: true,
  permissions: undefined,
  env: {},
};

describe('agent-backend: общая классификация отказа по тексту и коду', () => {
  it('временный сбой узнаётся по перегрузке, 5xx, сети и DNS', () => {
    for (const text of [
      'API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}',
      'Internal Server Error',
      'unexpected status 503 Service Unavailable',
      'error: stream disconnected before completion',
      'request to https://api.example.com failed, reason: read ECONNRESET',
      'getaddrinfo ENOTFOUND api.example.com',
      'Connection error.',
      'Request timed out.',
      'TypeError: fetch failed',
    ]) {
      assert.equal(classifyFailureText(text), 'transient', text);
    }
  });

  it('переполнение окна контекста узнаётся по формулировке провайдера', () => {
    for (const text of [
      'prompt is too long: 215000 tokens > 200000 maximum',
      "This model's maximum context length is 128000 tokens",
      'context_length_exceeded',
      'Your input exceeds the context window of this model',
    ]) {
      assert.equal(classifyFailureText(text), 'context_overflow', text);
    }
  });

  it('обычный отказ задачи класса не получает', () => {
    for (const text of [
      'Тесты не прошли: 3 из 12',
      'error TS2322: Type string is not assignable to type number',
      'Перегружать оператор нельзя',
      'exit status 1',
      'The file has 500 lines',
    ]) {
      assert.equal(classifyFailureText(text), undefined, text);
    }
  });

  it('код состояния решает класс раньше текста', () => {
    assert.equal(classifyFailureStatus(429, ''), 'rate_limit');
    assert.equal(classifyFailureStatus(401, ''), 'unauthenticated');
    assert.equal(classifyFailureStatus(403, ''), 'unauthenticated');
    assert.equal(classifyFailureStatus(408, ''), 'transient');
    assert.equal(classifyFailureStatus(500, ''), 'transient');
    assert.equal(classifyFailureStatus(529, ''), 'transient');
    assert.equal(classifyFailureStatus(413, ''), 'context_overflow');
    assert.equal(classifyFailureStatus(400, 'prompt is too long'), 'context_overflow');
    assert.equal(classifyFailureStatus(400, 'unknown field'), 'invalid_request');
    assert.equal(classifyFailureStatus(404, 'model not found'), 'invalid_request');
    // Код, которого в перечне нет, не угадывается.
    assert.equal(classifyFailureStatus(402, 'overloaded'), undefined);
  });

  it('classifyFailureOutput смотрит сообщение потока, затем хвост stderr', () => {
    assert.deepEqual(classifyFailureOutput({ exitCode: 1, stderr: '', message: 'Connection error.' }), {
      class: 'transient',
      message: 'Connection error.',
    });

    const stderr = `${'шум\n'.repeat(50)}Error: getaddrinfo ENOTFOUND api.example.com\n`;
    const fromStderr = classifyFailureOutput({ exitCode: 1, stderr });
    assert.equal(fromStderr?.class, 'transient');
    assert.match(fromStderr?.message ?? '', /ENOTFOUND/);
    assert.ok((fromStderr?.message ?? '').split('\n').length <= 3, 'в причину идут последние строки, а не весь stderr');

    assert.equal(classifyFailureOutput({ exitCode: 1, stderr: 'тесты не прошли' }), undefined);
    assert.equal(classifyFailureOutput({ exitCode: 1, stderr: '' }), undefined);
  });

  it('каждый класс отказа назван по-своему', () => {
    const texts = (['rate_limit', 'unauthenticated', 'transient', 'context_overflow', 'invalid_request'] as const).map(
      (refusalClass) => describeRefusal({ class: refusalClass, message: 'текст бэкенда' }),
    );
    assert.equal(new Set(texts).size, texts.length);
    for (const text of texts) assert.match(text, /текст бэкенда/);
  });

  it('точка в конце текста бэкенда не удваивается перед способом починки', () => {
    const text = describeRefusal({ class: 'invalid_request', message: 'It may not exist. Run --model to pick a different model.' });
    assert.match(text, /different model\. Повтор/);
    assert.doesNotMatch(text, /\.\./);
  });
});

describe('agent-backend: классы отказа в потоке Claude Code', () => {
  const adapter = createClaudeAdapter(CLAUDE);

  const refusalOf = (line: string): unknown => {
    const event = adapter.parseLine(line);
    assert.equal(event.kind, 'result');
    return event.kind === 'result' ? event.refusal : undefined;
  };

  it('529 и 5xx — временный сбой', () => {
    assert.deepEqual(refusalOf(OVERLOADED), {
      class: 'transient',
      statusCode: 529,
      message: 'API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}',
    });
    assert.equal((refusalOf(apiErrorLine(500, 'API Error: 500 Internal server error')) as { class: string }).class, 'transient');
  });

  it('400 с переполнением окна — context_overflow, прочий 400 — invalid_request', () => {
    assert.equal((refusalOf(TOO_LONG) as { class: string }).class, 'context_overflow');
    assert.equal((refusalOf(BAD_REQUEST) as { class: string }).class, 'invalid_request');
  });

  it('ошибка API без кода состояния классифицируется по тексту', () => {
    assert.equal((refusalOf(apiErrorLine(null, 'API Error: Connection error.')) as { class: string }).class, 'transient');
    assert.equal(
      (refusalOf(apiErrorLine(null, 'Prompt is too long')) as { class: string }).class,
      'context_overflow',
    );
    assert.equal(refusalOf(apiErrorLine(null, 'что-то пошло не так')), undefined);
  });

  it('ошибка без признака ошибки API отказом бэкенда не становится', () => {
    const line = JSON.stringify({
      type: 'result',
      subtype: 'error_max_turns',
      is_error: true,
      result: 'internal server error в логах проекта',
    });
    assert.equal(refusalOf(line), undefined);
  });

  it('строка с законным JSON, но не записью, не роняет разбор', () => {
    for (const line of ['null', '42', '"строка"', '[1, 2]']) {
      assert.deepEqual(adapter.parseLine(line), { kind: 'unparsed', line });
    }
  });

  it('адаптер называет свой исполняемый файл и классифицирует stderr', () => {
    assert.equal(adapter.binary, 'claude');
    assert.equal(
      adapter.classifyFailure?.({ exitCode: 1, stderr: 'Error: connect ECONNREFUSED 127.0.0.1:443' })?.class,
      'transient',
    );
    // Текст записи результата без признака ошибки API — слова агента о задаче.
    assert.equal(
      adapter.classifyFailure?.({ exitCode: 1, stderr: '', message: 'Тест упал: connection refused' }),
      undefined,
    );
  });
});

describe('step-execution: строки потока с пределом длины', () => {
  it('отдаёт строки по переводу строки и хвост — по flush', () => {
    const lines: string[] = [];
    const buffer = createLineBuffer((line) => lines.push(line));
    buffer.push('пер');
    buffer.push('вая\nвторая\nтре');
    assert.deepEqual(lines, ['первая', 'вторая']);
    buffer.push('тья');
    buffer.flush();
    assert.deepEqual(lines, ['первая', 'вторая', 'третья']);
    buffer.flush();
    assert.equal(lines.length, 3, 'пустой хвост не отдаётся');
  });

  it('строка длиннее предела теряет начало, а не конец, и не копится в памяти', () => {
    const seen: { line: string; dropped: number }[] = [];
    const buffer = createLineBuffer((line, dropped) => seen.push({ line, dropped }), 10);
    for (let index = 0; index < 100; index += 1) buffer.push('abcdefghij');
    buffer.push('КОНЕЦ\nследующая\n');

    assert.equal(seen.length, 2);
    // Предел держит хвост, ждущий продолжения; кусок, закрывший строку,
    // дописывается к нему целиком.
    assert.equal(seen[0]?.line, 'abcdefghijКОНЕЦ');
    assert.equal(seen[0]?.dropped, 990);
    assert.deepEqual(seen[1], { line: 'следующая', dropped: 0 });
    assert.match(describeTruncatedLine(seen[0]?.line ?? '', seen[0]?.dropped ?? 0), /отброшено 990 символов/);
  });
});

describe('backend-slots: отмена ожидания и передача места', () => {
  it('отмена снимает вызов с очереди, не заводя его', async () => {
    const slots = createBackendSlots(() => 1);
    // Место держится, пока тест сам его не отпустит: «отмена не ждёт
    // освобождения» проверяется тем, что ожидание снято при всё ещё занятом
    // месте, а не замером времени, который под нагрузкой ничего не доказывает.
    let release = (): void => {};
    const holder = slots.run(
      'fake',
      () =>
        new Promise<void>((resolve) => {
          release = resolve;
        }),
    );
    const controller = new AbortController();
    let called = false;

    const waiting = slots.run(
      'fake',
      async () => {
        called = true;
        return 'исполнен';
      },
      { signal: controller.signal, canceled: () => 'отменён' },
    );
    setImmediate(() => controller.abort());

    assert.equal(await waiting, 'отменён');
    assert.equal(slots.active('fake'), 1, 'отмена не ждёт освобождения места');
    assert.equal(called, false);
    release();
    await holder;
    assert.equal(slots.active('fake'), 0, 'снятое ожидание места за собой не оставляет');
  });

  it('сигнал, взведённый до постановки в очередь, вызов не заводит', async () => {
    const slots = createBackendSlots(() => 1);
    const holder = slots.run('fake', () => sleep(50));
    const controller = new AbortController();
    controller.abort();

    const result = await slots.run('fake', async () => 'исполнен', {
      signal: controller.signal,
      canceled: () => 'отменён',
    });
    assert.equal(result, 'отменён');
    await holder;
  });

  it('свободное место отмена не трогает: вызов исполняется', async () => {
    const slots = createBackendSlots(() => 1);
    const controller = new AbortController();
    controller.abort();
    // Место свободно — ждать нечего; отмену идущего вызова ведёт сам вызов.
    const result = await slots.run('fake', async () => 'исполнен', {
      signal: controller.signal,
      canceled: () => 'отменён',
    });
    assert.equal(result, 'исполнен');
  });

  it('освобождённое место достаётся первому в очереди, а не пришедшему позже', async () => {
    const slots = createBackendSlots(() => 1);
    const order: string[] = [];
    let late: Promise<void> | undefined;

    const first = slots.run('fake', async () => {
      await sleep(30);
      order.push('first');
    });
    const queued = slots.run('fake', async () => {
      order.push('queued');
      await sleep(10);
    });
    // Вызов приходит ровно в момент освобождения места — раньше, чем
    // ожидающий успевает проснуться. Без передачи места он бы его перехватил.
    void first.then(() => {
      late = slots.run('fake', async () => {
        order.push('late');
      });
    });

    await first;
    await queued;
    await late;
    assert.deepEqual(order, ['first', 'queued', 'late']);
    assert.equal(slots.active('fake'), 0);
  });
});

describe('agent-backend: исполняемый файл CLI', () => {
  it('голое имя ищется по PATH, путь берётся как есть', () => {
    const dir = tempDir('bin-');
    const tool = join(dir, 'agent-cli');
    writeFileSync(tool, '#!/bin/sh\nexit 0\n');
    chmodSync(tool, 0o755);
    const plain = join(dir, 'not-executable');
    writeFileSync(plain, 'текст');
    chmodSync(plain, 0o644);

    assert.equal(findExecutable('agent-cli', `/nonexistent:${dir}`, dir), tool);
    assert.equal(findExecutable('agent-cli', '/nonexistent', dir), undefined);
    assert.equal(findExecutable('agent-cli', undefined, dir), undefined);
    assert.equal(findExecutable('not-executable', dir, dir), undefined, 'файл без права исполнения — не команда');
    assert.equal(findExecutable(tool, '', '/'), tool);
    assert.equal(findExecutable('./agent-cli', '', dir), tool);
    assert.equal(findExecutable(dir, '', '/'), undefined, 'каталог — не команда');
  });

  it('сообщение называет команду, бэкенд, ключ конфигурации и burnex doctor', () => {
    const { message, hint } = describeMissingBinary('codex', 'codex-cli');
    assert.match(message, /CLI бэкенда codex не запускается: команда codex-cli/);
    assert.match(hint, /backends\.codex\.command/);
    assert.match(hint, /burnex doctor/);
  });
});

describe('step-execution: расписание пауз', () => {
  it('пауза удваивается от базовой до потолка, разброс её только удлиняет', () => {
    const schedule = { baseMs: 100, maxMs: 500, retries: 5 };
    assert.deepEqual(
      [1, 2, 3, 4, 5].map((retry) => backoffDelay(schedule, retry, () => 0)),
      [100, 200, 400, 500, 500],
    );
    assert.equal(backoffDelay(schedule, 1, () => 1), 125);
    assert.ok(DEFAULT_BACKOFF.transient.retries > 0 && DEFAULT_BACKOFF.window.retries > 0);
  });
});

describe('agent-backend: CLI бэкенда не запускается', () => {
  function missingCliBackend(): { adapter: BackendAdapter; launches: () => number } {
    const fake = createFakeBackend({ lines: [] });
    let launches = 0;
    return {
      adapter: {
        ...fake.adapter,
        launch: (invocation) => {
          launches += 1;
          return { command: ['burnex-test-no-such-cli', '--print'], stdin: invocation.prompt };
        },
      },
      launches: () => launches,
    };
  }

  it('попытка окончательна: вторая не делается, причина называет команду и бэкенд', async () => {
    const dir = tempDir('backend-');
    const backend = missingCliBackend();

    const result = await executeAgentStep({
      step: makeAgentStep({ attempts: { max: 3, escalation: [] } }),
      adapter: backend.adapter,
      cwd: dir,
      stepDir: dir,
      sessions: createSessionRegistry(),
      buildPrompt: () => 'промпт',
      env: () => ({ PATH: process.env.PATH ?? '' }),
    });

    assert.equal(result.status, 'failed');
    assert.equal(backend.launches(), 1, 'отсутствующий CLI не появится ко второй попытке');
    assert.equal(result.attempts.length, 1);
    const failure = result.results.at(-1)?.find((item) => !item.passed);
    assert.equal(failure?.predicate, 'backend_unavailable');
    assert.match(failure?.detail ?? '', /CLI бэкенда fake не запускается: команда burnex-test-no-such-cli/);
    assert.match(failure?.detail ?? '', /burnex doctor/);
    assert.doesNotMatch(failure?.detail ?? '', /отменён/i);
  });

  it('прогон завершается кодом backendUnavailable и причиной backend_unavailable', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE });
    const backend = missingCliBackend();

    const result = await run(project, { fake: backend.adapter });

    assert.equal(result.status, 'failed');
    assert.equal(result.exitCode, ExitCode.backendUnavailable);
    assert.equal(backend.launches(), 1);
    const job = jobOf(result, 'build');
    assert.equal(job.cause, 'backend_unavailable');
    assert.match(job.reason ?? '', /burnex-test-no-such-cli/);
  });

  it('предстартовая проверка отказывает до первого шага, когда адаптер назвал отсутствующую команду', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE });
    const fake = createFakeBackend({ lines: [initLine(), resultLine({ text: 'готово' })] });
    const adapter: BackendAdapter = { ...fake.adapter, binary: 'burnex-test-no-such-cli' };

    await assert.rejects(
      run(project, { fake: adapter }),
      (error: unknown) =>
        error instanceof BurnexError &&
        error.exitCode === ExitCode.backendUnavailable &&
        /CLI бэкенда fake не запускается: команда burnex-test-no-such-cli/.test(error.message) &&
        /burnex doctor/.test(error.hint ?? ''),
    );
    assert.equal(fake.invocations.length, 0, 'ни один шаг не начат');
  });

  it('предстартовая проверка пропускает найденную команду', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE });
    const fake = createFakeBackend({ lines: [initLine(), resultLine({ text: 'готово' })] });
    const adapter: BackendAdapter = { ...fake.adapter, binary: process.execPath };

    const result = await run(project, { fake: adapter });
    assert.equal(result.status, 'success');
  });

  it('PATH, переопределённый пайплайном, предстартовую проверку снимает', async () => {
    const project = makeProject({
      'burnex.yml': PIPELINE.replace('jobs:', `env:\n  PATH: "${process.env.PATH ?? ''}"\njobs:`),
    });
    const fake = createFakeBackend({ lines: [initLine(), resultLine({ text: 'готово' })] });
    const adapter: BackendAdapter = { ...fake.adapter, binary: 'burnex-test-no-such-cli' };

    const result = await run(project, { fake: adapter });
    assert.equal(result.status, 'success', 'поддельный запуск идёт мимо названной команды и проходит');
  });
});

describe('agent-backend: временный сбой повторяется с паузой', () => {
  it('после паузы шаг переисполняется и проходит; пауза видна в журнале', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE.replace('attempts: { max: 3 }', 'attempts: { max: 1 }') });
    const fake = createFakeBackend({
      lines: (index) => (index === 0 ? [initLine(), OVERLOADED] : [initLine(), resultLine({ text: 'план готов' })]),
      exitCode: (index) => (index === 0 ? 1 : 0),
    });

    const before = Date.now();
    const result = await run(project, { fake });

    // attempts.max: 1 — повтор после временного сбоя попыткой шага не считается.
    assert.equal(result.status, 'success');
    assert.equal(fake.invocations.length, 2);

    const refused = eventsOf(result, 'backend.refused');
    assert.equal(refused.length, 1);
    assert.equal(refused[0]?.kind === 'backend.refused' ? refused[0].class : undefined, 'transient');

    const waits = eventsOf(result, 'backend.waiting');
    assert.equal(waits.length, 1);
    const wait = waits[0];
    assert.ok(wait?.kind === 'backend.waiting');
    assert.equal(wait.class, 'transient');
    assert.equal(wait.job, 'build');
    assert.equal(wait.step, 'plan');
    assert.equal(wait.retry, 1);
    assert.equal(wait.max_retries, 2);
    assert.ok(wait.wait_ms >= 20 && wait.wait_ms <= 25, `пауза по расписанию с разбросом: ${wait.wait_ms}`);
    assert.ok(wait.until >= before + wait.wait_ms, 'событие называет момент, до которого прогон ждёт');
    assert.equal(eventsOf(result, 'backend.resumed').length, 1);
  });

  it('исчерпанные паузы дают отказ с причиной backend_unavailable и кодом 4', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE });
    const fake = createFakeBackend({ lines: [initLine(), OVERLOADED], exitCode: 1 });

    const result = await run(project, { fake });

    assert.equal(result.status, 'failed');
    assert.equal(result.exitCode, ExitCode.backendUnavailable);
    // Первый вызов и два повтора по расписанию; attempts.max: 3 сюда не
    // примешивается — число вызовов задаёт расписание пауз.
    assert.equal(fake.invocations.length, 3);
    assert.equal(eventsOf(result, 'backend.waiting').length, 2);
    const job = jobOf(result, 'build');
    assert.equal(job.cause, 'backend_unavailable');
    assert.match(job.reason ?? '', /повторы с паузами исчерпаны \(2\)/);
    assert.match(job.reason ?? '', /Overloaded/);
  });

  it('отмена прерывает паузу немедленно', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE });
    const fake = createFakeBackend({ lines: [initLine(), OVERLOADED], exitCode: 1 });
    const controller = new AbortController();
    const runsRoot = tempDir('runs-');

    const pending = run(project, { fake }, {
      signal: controller.signal,
      runsRoot,
      backoff: { transient: { baseMs: 600_000, maxMs: 600_000, retries: 3 } },
    });
    // Отмена — когда прогон уже спит: момент виден по событию журнала.
    await waitForRunEvent(runsRoot, project.root, 'backend.waiting');
    const aborted = Date.now();
    controller.abort();
    const result = await pending;

    assert.equal(result.status, 'canceled');
    assert.equal(fake.invocations.length, 1);
    assert.ok(Date.now() - aborted < 30_000, 'десятиминутная пауза не досыпается');
    assert.equal(eventsOf(result, 'backend.waiting').length, 1);
    assert.equal(eventsOf(result, 'backend.resumed').length, 0);
  });

  it('пауза засчитывается в wallclock: исчерпанный потолок останавливает шаг без нового вызова', async () => {
    const project = makeProject({
      'burnex.yml': PIPELINE.replace('attempts: { max: 3 }', 'attempts: { max: 3 }\n        budget:\n          wallclock: 2s'),
    });
    const fake = createFakeBackend({ lines: [initLine(), OVERLOADED], exitCode: 1 });

    const result = await run(project, { fake }, {
      backoff: { transient: { baseMs: 2_500, maxMs: 2_500, retries: 3 } },
    });

    assert.equal(result.status, 'budget_exceeded');
    assert.equal(fake.invocations.length, 1, 'после паузы вызов не тратится: потолок уже исчерпан');
    const exceeded = eventsOf(result, 'budget.exceeded');
    assert.equal(exceeded[0]?.kind === 'budget.exceeded' ? exceeded[0].dimension : undefined, 'wallclock');
  });
});

describe('agent-backend: отказы, которые повтор не исправит', () => {
  for (const [name, line, pattern] of [
    ['переполнение окна контекста', TOO_LONG, /не помещается в окно контекста|окно контекста/],
    ['некорректный запрос', BAD_REQUEST, /запрос/],
  ] as const) {
    it(`${name}: одна попытка, причина backend_rejected, пауз нет`, async () => {
      const project = makeProject({ 'burnex.yml': PIPELINE });
      const fake = createFakeBackend({ lines: [initLine(), line], exitCode: 1 });

      const result = await run(project, { fake });

      assert.equal(result.status, 'failed');
      assert.equal(result.exitCode, ExitCode.jobFailed);
      assert.equal(fake.invocations.length, 1, 'attempts.max: 3 не расходуется на тот же отказ');
      assert.equal(eventsOf(result, 'backend.waiting').length, 0);
      const job = jobOf(result, 'build');
      assert.equal(job.cause, 'backend_rejected');
      assert.match(job.reason ?? '', pattern);
    });
  }

  it('обычный отказ задачи по-прежнему повторяется по attempts.max', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE });
    const fake = createFakeBackend({ lines: [initLine(), resultLine({ text: 'не вышло' })], exitCode: 1 });

    const result = await run(project, { fake });

    assert.equal(result.status, 'failed');
    assert.equal(fake.invocations.length, 3);
    assert.equal(eventsOf(result, 'backend.refused').length, 0);
    assert.equal(eventsOf(result, 'backend.waiting').length, 0);
  });

  it('CLI, упавший без конверта результата, классифицируется адаптером по stderr', async () => {
    const dir = tempDir('backend-');
    const fake = createFakeBackend({ lines: [] });
    const adapter: BackendAdapter = {
      ...fake.adapter,
      launch: (invocation) => ({
        command: [
          process.execPath,
          '-e',
          "console.error('Error: getaddrinfo ENOTFOUND api.example.com'); process.exit(1);",
        ],
        stdin: invocation.prompt,
      }),
      classifyFailure: classifyFailureOutput,
    };

    const result = await executeAgentStep({
      step: makeAgentStep({ attempts: { max: 3, escalation: [] } }),
      adapter,
      cwd: dir,
      stepDir: dir,
      sessions: createSessionRegistry(),
      buildPrompt: () => 'промпт',
      env: () => ({ PATH: process.env.PATH ?? '' }),
    });

    assert.equal(result.status, 'failed');
    assert.equal(result.attempts.length, 1, 'класс отказа решает движок прогона, а не цикл попыток');
    assert.equal(result.last?.refusal?.class, 'transient');
    assert.match(result.last?.refusal?.message ?? '', /ENOTFOUND/);
  });
});

describe('step-execution: stall_action', () => {
  const hanging = (): FakeBackend =>
    createFakeBackend({
      lines: (index) => (index === 0 ? [initLine()] : [initLine(), resultLine({ text: 'готово' })]),
      hangMs: (index) => (index === 0 ? 20_000 : 0),
    });

  it('kill: молчащая попытка завершается отказом stalled и повторяется по attempts.max', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE });
    const fake = hanging();

    // Порог с запасом: под нагрузкой процесс второй попытки стартует не
    // мгновенно, и короткий порог принял бы его запуск за молчание.
    const started = Date.now();
    const result = await run(project, { fake }, {
      configOverride: { stallTimeoutMs: 4_000, stallAction: 'kill' },
    });

    assert.equal(result.status, 'success');
    assert.equal(fake.invocations.length, 2, 'вторая попытка сделана после остановленной первой');
    assert.ok(Date.now() - started < 18_000, 'первая попытка не дожидалась своего конца');
    assert.equal(eventsOf(result, 'step.stalled').length, 1);
  });

  it('kill без оставшихся попыток: шаг отказывает с причиной о молчании', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE.replace('attempts: { max: 3 }', 'attempts: { max: 1 }') });
    const fake = hanging();

    const result = await run(project, { fake }, {
      configOverride: { stallTimeoutMs: 1_500, stallAction: 'kill' },
    });

    assert.equal(result.status, 'failed');
    assert.equal(fake.invocations.length, 1);
    const job = jobOf(result, 'build');
    assert.equal(job.cause, 'timeout');
    assert.match(job.reason ?? '', /молчал 1500 мс/);
    assert.match(job.reason ?? '', /stall_action: kill/);
  });

  it('notify (умолчание): молчание только сообщается, попытка доживает до конца', async () => {
    const project = makeProject({ 'burnex.yml': PIPELINE });
    const fake = createFakeBackend({
      lines: [initLine(), resultLine({ text: 'готово' })],
      hangMs: 1_200,
    });

    const result = await run(project, { fake }, { configOverride: { stallTimeoutMs: 300 } });

    assert.equal(result.status, 'success');
    assert.equal(fake.invocations.length, 1);
    assert.ok(eventsOf(result, 'step.stalled').length >= 1);
  });
});

describe('agent-backend: права, которые адаптер не применяет', () => {
  const WITH_PERMISSIONS = PIPELINE.replace(
    'attempts: { max: 3 }',
    'permissions:\n          allow: ["Bash(git *)"]\n          deny: ["Bash(rm *)"]',
  );

  it('названы событием backend.degraded до первого шага, прогон не останавливается', async () => {
    const project = makeProject({ 'burnex.yml': WITH_PERMISSIONS });
    const fake = createFakeBackend({ lines: [initLine(), resultLine({ text: 'готово' })] });
    const adapter: BackendAdapter = {
      ...fake.adapter,
      ignoredPermissions: (permissions) => [
        ...((permissions.allow ?? []).length > 0 ? ['allow'] : []),
        ...((permissions.deny ?? []).length > 0 ? ['deny'] : []),
      ],
    };

    const result = await run(project, { fake: adapter });

    assert.equal(result.status, 'success');
    const degraded = eventsOf(result, 'backend.degraded');
    assert.equal(degraded.length, 1);
    const event = degraded[0];
    assert.ok(event?.kind === 'backend.degraded');
    assert.equal(event.backend, 'fake');
    assert.equal(event.capability, 'permissions');
    assert.match(event.detail, /не применяет permissions: allow, deny/);
    assert.match(event.detail, /build\/plan/);
  });

  it('адаптер, применяющий права целиком, события не даёт', async () => {
    const project = makeProject({ 'burnex.yml': WITH_PERMISSIONS });
    const fake = createFakeBackend({ lines: [initLine(), resultLine({ text: 'готово' })] });

    const result = await run(project, { fake });

    assert.equal(result.status, 'success');
    assert.equal(eventsOf(result, 'backend.degraded').length, 0);
  });
});
