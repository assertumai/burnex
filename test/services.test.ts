import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { createServer as createHttpServer, type Server } from 'node:http';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { builtinRegistry } from '../src/parts/builtin.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { jobLockHash } from '../src/parts/pipeline/document/lock.js';
import type { Event } from '../src/parts/pipeline/run/journal/schema.js';
import { lintPipeline, type Diagnostic } from '../src/parts/pipeline/domain/lint.js';
import { readEvents, readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import { parseTcpTarget } from '../src/parts/pipeline/run/services.js';
import { runPaths, serviceLogDir, type RunPaths } from '../src/parts/pipeline/run/journal/paths.js';
import { writeDecisionRecord } from '../src/parts/pipeline/run/journal/writer.js';
import { runPipeline, type RunResult } from '../src/parts/pipeline/run/runner.js';
import { isBurnexError } from '../src/kernel/errors.js';
import { makeProject, testBaseEnv, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * Сервер для тестов: слушает порт из первого аргумента, отвечает `hello`,
 * пишет `listening` в stdout. `EXIT_AFTER_MS` — выйти кодом 3 через столько
 * миллисекунд после готовности; `CHILD=1` — завести внука `sleep` в своей
 * группе, `IGNORE_TERM=1` — не выходить по SIGTERM.
 */
const SERVER = `
const http = require('node:http');
const { spawn } = require('node:child_process');
if (process.env.CHILD === '1') spawn('sleep', ['300'], { stdio: 'ignore' });
if (process.env.IGNORE_TERM === '1') process.on('SIGTERM', () => console.log('SIGTERM ignored'));
console.log('booting');
http.createServer((req, res) => res.end('hello')).listen(Number(process.argv[2]), '127.0.0.1', () => {
  console.log('listening');
  if (process.env.EXIT_AFTER_MS) setTimeout(() => process.exit(3), Number(process.env.EXIT_AFTER_MS));
});
`;

/** Шаг, проверяющий сервис по переменной окружения: ответ `hello` — успех. */
const FETCH = `[node, -e, "fetch(process.env.BURNEX_SERVICE_WEB_URL).then(r => r.text()).then(t => process.exit(t === 'hello' ? 0 : 1), () => process.exit(2))"]`;

function pipeline(service: string, steps: string, extra = ''): string {
  return `
version: 1
kind: pipeline
name: сервисы
jobs:
  e2e:
${extra}    services:
      web:
${service}
    steps:
${steps}
`;
}

const WEB = `        run: [node, server.cjs, "\${service.port}"]
        port: auto
        ready: { http: "\${service.url}/", timeout: 20s }`;

/** Тот же сервис с готовностью по строке вывода: она видна сразу, без опроса. */
const WEB_LOG = WEB.replace(/ready: .*/, 'ready: { log: listening }');

function project(yaml: string): Project {
  return makeProject({ 'burnex.yml': yaml, 'server.cjs': SERVER });
}

function expand(target: Project) {
  return expandPipeline({ pipelinePath: target.path('burnex.yml'), config: target.config, registry: builtinRegistry() });
}

function start(target: Project, options: { signal?: AbortSignal; runsRoot?: string } = {}): Promise<RunResult> {
  const registry = builtinRegistry();
  const runsRoot = options.runsRoot ?? tempDir('runs-');
  return runPipeline({
    expanded: expandPipeline({ pipelinePath: target.path('burnex.yml'), config: target.config, registry }),
    config: { ...target.config, runs: { ...target.config.runs, root: runsRoot } },
    projectRoot: target.root,
    cwd: target.root,
    baseEnv: testBaseEnv(),
    registry,
    decisionPollIntervalMs: 20,
    ...(options.signal === undefined ? {} : { signal: options.signal }),
  });
}

function serviceEvents(paths: RunPaths): Extract<Event, { kind: `service.${string}` }>[] {
  return readEvents(paths).filter(
    (event): event is Extract<Event, { kind: `service.${string}` }> => event.kind.startsWith('service.'),
  );
}

function servicePid(paths: RunPaths): number {
  const started = serviceEvents(paths).find((event) => event.kind === 'service.started');
  assert.ok(started?.kind === 'service.started' && started.pid !== undefined, 'service.started с pid');
  return started.pid;
}

/** Есть ли в группе процессов хоть один процесс. */
function groupAlive(pid: number): boolean {
  try {
    process.kill(-pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function waitUntil(predicate: () => boolean, timeoutMs = 20_000): Promise<void> {
  const started = Date.now();
  while (!predicate()) {
    if (Date.now() - started > timeoutMs) throw new Error('условие не выполнилось вовремя');
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

async function findRunPaths(runsRoot: string): Promise<RunPaths> {
  await waitUntil(() => existsSync(runsRoot) && readdirSync(runsRoot).some((name) => name !== 'projects.json'));
  const key = readdirSync(runsRoot).find((name) => name !== 'projects.json') as string;
  await waitUntil(() => readdirSync(join(runsRoot, key)).some((name) => name !== 'latest'));
  const runId = readdirSync(join(runsRoot, key)).find((name) => name !== 'latest') as string;
  return runPaths(runsRoot, key, runId);
}

function lint(yaml: string): Diagnostic[] {
  const target = project(yaml);
  return lintPipeline(expand(target), { config: target.config, cwd: target.root });
}

describe('job-services: объявление', () => {
  it('раскрытие даёт модель: порт auto, проба http, умолчание срока готовности', () => {
    const job = expand(project(pipeline(WEB, '      - { id: t, run: [node, -v] }'))).pipeline.jobs[0];
    const service = job?.services?.[0];
    assert.equal(service?.name, 'web');
    assert.equal(service?.port, 'auto');
    assert.deepEqual(service?.ready, { kind: 'http', target: '${service.url}/', timeoutMs: 20_000 });
    assert.deepEqual(service?.command, ['node', 'server.cjs', '${service.port}']);
  });

  it('работа без сервисов поля не получает, и её хеш прежний', () => {
    const target = project(`
version: 1
kind: pipeline
jobs:
  a:
    steps: [{ id: t, run: [node, -v] }]
`);
    const job = expand(target).pipeline.jobs[0];
    assert.equal(job !== undefined && 'services' in job, false);
  });

  it('правка сервиса меняет хеш работы — шаги не переиспользуются возобновлением', () => {
    const before = expand(project(pipeline(WEB, '      - { id: t, run: [node, -v] }')));
    const after = expand(project(pipeline(WEB.replace('timeout: 20s', 'timeout: 30s'), '      - { id: t, run: [node, -v] }')));
    assert.notEqual(
      jobLockHash(before.pipeline, before.pipeline.jobs[0]!),
      jobLockHash(after.pipeline, after.pipeline.jobs[0]!),
    );
  });

  for (const [title, ready, pattern] of [
    ['без пробы готовности', '', /не объявляет готовность/],
    ['с двумя пробами', 'ready: { http: "http://x", tcp: 1 }', /несколько проб готовности: http, tcp/],
    ['с неразбираемым образцом log', 'ready: { log: "(" }', /не разбирается как регулярное выражение/],
  ] as const) {
    it(`сервис ${title} отклоняется раскрытием`, () => {
      const target = project(pipeline(`        run: node server.cjs\n        ${ready}`, '      - { id: t, run: [node, -v] }'));
      assert.throws(() => expand(target), (error: unknown) => isBurnexError(error) && pattern.test(error.message));
    });
  }

  it('порт вне диапазона отклоняется', () => {
    const target = project(pipeline('        run: node server.cjs\n        port: 70000\n        ready: { delay: 1s }', '      - { id: t, run: [node, -v] }'));
    assert.throws(() => expand(target), (error: unknown) => isBurnexError(error) && /Порт сервиса вне диапазона/.test(error.message));
  });
});

describe('job-services: линт', () => {
  const messages = (diagnostics: readonly Diagnostic[]): string[] => diagnostics.map((item) => `${item.severity}: ${item.message}`);

  it('ссылка на необъявленный сервис, на порт сервиса без port и ${service.*} вне сервиса — ошибки', () => {
    const found = messages(
      lint(
        pipeline(
          `${WEB}\n      worker:\n        run: node w.cjs\n        ready: { log: started }`,
          '      - { id: t, run: "echo ${services.wbe.url} ${services.worker.url} ${service.port} ${services.web.nope}" }',
        ),
      ),
    );
    assert.ok(found.some((line) => /error: .*\$\{services\.wbe\.url\} — сервиса wbe у неё нет/.test(line)), found.join('\n'));
    assert.ok(found.some((line) => /error: .*\$\{services\.worker\.url\}, а сервис worker не объявляет port/.test(line)));
    assert.ok(found.some((line) => /error: .*\$\{service\.port\} вне объявления сервиса/.test(line)));
    assert.ok(found.some((line) => /error: .*\$\{services\.web\.nope\} — у сервиса нет такого поля/.test(line)));
  });

  it('верные ссылки ошибок не дают', () => {
    const found = lint(pipeline(WEB, '      - { id: t, run: "echo ${services.web.url} ${services.web.port} ${services.web.host}" }'));
    assert.deepEqual(found.filter((item) => item.severity === 'error'), []);
  });

  it('ссылка на сервис с уровня пайплайна — ошибка', () => {
    const found = messages(lint(pipeline(WEB, '      - { id: t, run: [node, -v] }').replace('jobs:', 'env:\n  U: "${services.web.url}"\njobs:')));
    assert.ok(found.some((line) => /error: Подстановка \$\{services\.web\.url\} вне работы/.test(line)), found.join('\n'));
  });

  it('два сервиса работы на одном порту — ошибка', () => {
    const found = messages(
      lint(
        pipeline(
          '        run: node a.cjs\n        port: 8080\n        ready: { delay: 1s }\n      api:\n        run: node b.cjs\n        port: 8080\n        ready: { delay: 1s }',
          '      - { id: t, run: [node, -v] }',
        ),
      ),
    );
    assert.ok(found.some((line) => /error: Сервисы web и api работы e2e объявляют один порт 8080/.test(line)), found.join('\n'));
  });

  it('сервис в рабочей копии пользователя рядом с агентским шагом — предупреждение', () => {
    const found = messages(lint(pipeline(WEB, '      - { id: a, agent: claude, prompt: проверь }')));
    assert.ok(found.some((line) => /warning: Сервисы работы e2e запускаются в рабочей копии пользователя/.test(line)), found.join('\n'));
    const commandOnly = messages(lint(pipeline(WEB, '      - { id: t, run: [node, -v] }')));
    assert.ok(!commandOnly.some((line) => /рабочей копии пользователя/.test(line)));
  });
});

describe('job-services: прогон', () => {
  it('сервис готов до первого шага, адрес доходит переменной и подстановкой, после работы группа снята', async () => {
    const target = project(
      pipeline(
        `${WEB}\n        env: { CHILD: "1" }`,
        `      - id: env\n        run: ${FETCH}\n      - id: subst\n        run: [node, -e, "fetch('\${services.web.url}').then(r => r.text()).then(t => process.exit(t === 'hello' ? 0 : 1))"]`,
      ),
    );
    const result = await start(target);
    assert.equal(result.status, 'success');

    const paths = result.journal.paths;
    const events = serviceEvents(paths);
    assert.deepEqual(
      events.map((event) => event.kind),
      ['service.started', 'service.ready', 'service.exited'],
    );
    const started = events[0];
    assert.ok(started?.kind === 'service.started');
    assert.match(started.url ?? '', /^http:\/\/127\.0\.0\.1:\d+$/);
    assert.equal(started.log, join('jobs', 'e2e', 'services', 'web'));
    const exited = events[2];
    assert.ok(exited?.kind === 'service.exited' && exited.expected);

    const log = readFileSync(join(serviceLogDir(paths, 'e2e', 'web'), 'stdout.log'), 'utf8');
    assert.match(log, /listening/);
    assert.equal(groupAlive(servicePid(paths)), false, 'ни сервиса, ни его внука не осталось');
  });

  it('неготовый сервис роняет работу до первого шага с последними строками вывода', async () => {
    // Срок готовности — с запасом на запуск процесса сервиса под нагрузкой: за
    // секунду занятой машины `node` не всегда успевает напечатать первую строку.
    const target = project(
      pipeline(
        '        run: [node, -e, "console.log(\'booting\'); setInterval(() => {}, 1000)"]\n        port: auto\n        ready: { tcp: "${service.port}", timeout: 5s }',
        '      - { id: t, run: [node, -e, "require(\'fs\').writeFileSync(\'ran\', \'\')"] }',
      ),
    );
    const result = await start(target);
    assert.equal(result.status, 'failed');
    const job = readStatus(result.journal.paths).jobs[0];
    assert.equal(job?.cause, 'spawn_failed');
    assert.match(job?.reason ?? '', /сервис web не стал готов за 5s \(ready\.tcp \d+\)/);
    assert.match(job?.reason ?? '', /последние строки вывода:\nbooting/);
    assert.equal(existsSync(target.path('ran')), false, 'шаг не исполнялся');
    assert.equal(groupAlive(servicePid(result.journal.paths)), false);
  });

  it('обязательный сервис, вышедший посреди работы, прерывает шаг и роняет работу его причиной', async () => {
    const target = project(
      pipeline(
        `${WEB_LOG}\n        env: { EXIT_AFTER_MS: "1000" }`,
        '      - { id: wait, run: [node, -e, "setTimeout(() => {}, 60000)"] }',
      ),
    );
    const started = Date.now();
    const result = await start(target);
    assert.ok(Date.now() - started < 30_000, 'шаг прерван, а не дожит до конца');
    assert.equal(result.status, 'failed');
    const job = readStatus(result.journal.paths).jobs[0];
    assert.match(job?.reason ?? '', /^сервис web завершился посреди работы \(код 3\)/);
    const exited = serviceEvents(result.journal.paths).find((event) => event.kind === 'service.exited');
    assert.ok(exited?.kind === 'service.exited' && !exited.expected && exited.exit_code === 3);
  });

  it('необязательный сервис, вышедший посреди работы, работу не роняет', async () => {
    const target = project(
      pipeline(
        `${WEB_LOG}\n        optional: true\n        env: { EXIT_AFTER_MS: "300" }`,
        '      - { id: wait, run: [node, -e, "setTimeout(() => {}, 3000)"] }',
      ),
    );
    const result = await start(target);
    assert.equal(result.status, 'success');
    const exited = serviceEvents(result.journal.paths).find((event) => event.kind === 'service.exited');
    assert.ok(exited?.kind === 'service.exited' && !exited.expected);
    assert.match(exited.detail ?? '', /необязательный/);
  });

  it('отмена прогона снимает сервис, не пережидающий SIGTERM, вместе с внуком', async () => {
    const target = project(
      pipeline(`${WEB}\n        env: { CHILD: "1", IGNORE_TERM: "1" }`, '      - { id: wait, run: [node, -e, "setTimeout(() => {}, 60000)"] }'),
    );
    const runsRoot = tempDir('runs-');
    const controller = new AbortController();
    const promise = start(target, { signal: controller.signal, runsRoot });
    const paths = await findRunPaths(runsRoot);
    await waitUntil(() => readEvents(paths).some((event) => event.kind === 'step.started'));
    const pid = servicePid(paths);
    assert.equal(groupAlive(pid), true);
    controller.abort();
    const result = await promise;
    assert.equal(result.status, 'canceled');
    assert.equal(groupAlive(pid), false, 'группа добита после отсрочки');
  });

  it('сервис жив, пока работа ждёт решения, и снят после него', async () => {
    const target = project(
      pipeline(
        WEB,
        '      - id: look\n        decision:\n          prompt: "Откройте ${services.web.url}"\n          outcomes: { approve: continue }',
      ),
    );
    const runsRoot = tempDir('runs-');
    const promise = start(target, { runsRoot });
    const paths = await findRunPaths(runsRoot);
    await waitUntil(() => (readStatus(paths).awaiting?.length ?? 0) > 0);
    const started = serviceEvents(paths).find((event) => event.kind === 'service.started');
    assert.ok(started?.kind === 'service.started' && started.url !== undefined);
    assert.equal(await (await fetch(started.url)).text(), 'hello', 'превью отвечает во время ожидания');
    assert.match(readStatus(paths).awaiting?.[0]?.prompt ?? '', /^Откройте http:\/\/127\.0\.0\.1:\d+$/);

    writeDecisionRecord(paths, readStatus(paths).awaiting?.[0]?.wait_id as string, { outcome: 'approve' });
    const result = await promise;
    assert.equal(result.status, 'success');
    assert.equal(groupAlive(servicePid(paths)), false);
    await assert.rejects(fetch(started.url));
  });

  it('объявленный порт, занятый чужим сервером, роняет работу до запуска сервиса', async (t) => {
    const impostor = await listen(createHttpServer((_request, response) => response.end('IMPOSTOR')));
    t.after(() => impostor.server.close());
    const target = project(
      pipeline(
        `        run: [node, server.cjs, "${impostor.port}"]\n        port: ${impostor.port}\n        ready: { http: "\${service.url}/", timeout: 10s }`,
        '      - { id: t, run: [node, -e, "require(\'fs\').writeFileSync(\'ran\', \'\')"] }',
      ),
    );
    const result = await start(target);
    assert.equal(result.status, 'failed');
    const job = readStatus(result.journal.paths).jobs[0];
    assert.equal(job?.cause, 'spawn_failed');
    assert.match(job?.reason ?? '', new RegExp(`^порт ${impostor.port} сервиса web уже занят`));
    assert.deepEqual(serviceEvents(result.journal.paths), [], 'сервис не запускался');
    assert.equal(existsSync(target.path('ran')), false, 'шаг не исполнялся');
  });

  it('сервис, чей процесс вышел, готовым не считается, даже если проба ответила', async (t) => {
    const dir = tempDir('svc-');
    const pidFile = join(dir, 'svc.pid');
    // Чужой сервер отвечает пробе, только когда процесс сервиса уже вышел.
    const impostor = await listen(
      createHttpServer((_request, response) => {
        const answer = (): void => {
          if (!existsSync(pidFile) || pidAlive(Number(readFileSync(pidFile, 'utf8')))) {
            setTimeout(answer, 10);
            return;
          }
          response.end('IMPOSTOR');
        };
        answer();
      }),
    );
    t.after(() => impostor.server.close());
    const target = project(
      pipeline(
        `        run: [node, -e, "require('fs').writeFileSync(${JSON.stringify(pidFile).replaceAll('"', "'")}, String(process.pid))"]\n        ready: { http: "http://127.0.0.1:${impostor.port}/", timeout: 20s }`,
        '      - { id: t, run: [node, -e, "0"] }',
      ),
    );
    const result = await start(target);
    assert.equal(result.status, 'failed');
    assert.equal(serviceEvents(result.journal.paths).some((event) => event.kind === 'service.ready'), false);
    assert.match(readStatus(result.journal.paths).jobs[0]?.reason ?? '', /сервис web завершился, не дождавшись готовности/);
  });

  it('ready.http путём от корня раскрывается от адреса сервиса, ready.tcp понимает [::1]:порт', async () => {
    const target = project(
      pipeline(
        `${WEB.replace(/ready: .*/, 'ready: { http: /health, timeout: 20s }')}`,
        `      - id: env\n        run: ${FETCH}`,
      ) +
        `  v6:
    services:
      web:
        run: [node, -e, "require('node:http').createServer((q, r) => r.end('hello')).listen(Number(process.env.PORT), '::1')"]
        port: auto
        env: { PORT: "\${service.port}" }
        ready: { tcp: "[::1]:\${service.port}", timeout: 20s }
    steps:
      - { id: t, run: [node, -e, "0"] }
`,
    );
    const result = await start(target);
    assert.equal(result.status, 'success', JSON.stringify(readStatus(result.journal.paths).jobs));
    assert.deepEqual(parseTcpTarget('[::1]:8080'), { host: '::1', port: 8080 });
    assert.deepEqual(parseTcpTarget('localhost:81'), { host: 'localhost', port: 81 });
    assert.deepEqual(parseTcpTarget('82'), { host: '127.0.0.1', port: 82 });
  });
});

describe('job-services: линт пробы http', () => {
  it('путь без port и не-адрес — ошибки; путь при port — нет', () => {
    const relative = (ready: string, port = ''): string[] =>
      lint(pipeline(`        run: [node, server.cjs, "1"]\n${port}        ready: { http: "${ready}" }`, '      - { id: t, run: [echo] }'))
        .filter((item) => item.severity === 'error')
        .map((item) => item.message);
    assert.ok(relative('/health').some((message) => /— путь \/health, а сервис не объявляет port/.test(message)));
    assert.ok(relative('health', '        port: auto\n').some((message) => /— не адрес: health/.test(message)));
    assert.deepEqual(relative('/health', '        port: auto\n'), []);
  });
});

function listen(server: Server): Promise<{ server: Server; port: number }> {
  return new Promise((resolveListen) => {
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      resolveListen({ server, port: typeof address === 'object' && address !== null ? address.port : 0 });
    });
  });
}

function pidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}
