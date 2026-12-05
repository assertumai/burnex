import { execFile } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { createServer, connect } from 'node:net';
import { join, relative, resolve } from 'node:path';

import { childProcessStart } from '../../../kernel/process.js';
import { formatDuration } from '../../../kernel/units.js';
import type { Service } from '../document/model.js';
import type { ServiceScopeEntry } from '../document/late.js';
import { serviceEnvName } from '../document/services.js';
import type { Masker } from './journal/mask.js';
import type { EventInput } from './journal/schema.js';
import { runProcess, type ProcessResult } from './exec/process.js';

/**
 * Сервисы работы во время прогона: выделение портов, запуск, ожидание
 * готовности, надзор и снятие.
 *
 * Сервис запускается через тот же `runProcess`, что и шаг: своя группа
 * процессов, логи в файлы, маскирование секретов. Отличие одно — вызов не
 * ждут до конца: процесс живёт, пока идёт работа, и снимается отменой его
 * собственного сигнала (SIGTERM группе, SIGKILL после отсрочки).
 */

/** Адрес, на котором сервисы слушают, и откуда их опрашивает проба. */
export const SERVICE_HOST = '127.0.0.1';

/** Отсрочка между SIGTERM и SIGKILL группе сервиса при снятии. */
export const SERVICE_GRACE_MS = 5_000;

/**
 * Предел файла лога сервиса (`stdout.log`, `stderr.log`), байт. Сервис живёт
 * всю работу, включая ожидание решения человеком, и болтливый сервер разработки
 * за ночь заполнил бы диск. Переросший файл уходит в `<имя>.1`, запись идёт в
 * новый: на диске — не больше двух пределов на поток, и это хвост вывода.
 */
export const SERVICE_LOG_MAX_BYTES = 10 * 1024 * 1024;

/** Пауза между пробами готовности. */
const PROBE_INTERVAL_MS = 100;

/** Предел одной пробы: зависший ответ не должен съесть всё ожидание. */
const PROBE_TIMEOUT_MS = 1_000;

/** Сколько последних строк вывода сервиса попадает в причину отказа. */
const TAIL_LINES = 20;

/** Сервис живёт, пока идёт работа: предел вызова — наибольший, что принимает таймер. */
const SERVICE_LIFETIME_MS = 2_147_483_647;

/**
 * Группы процессов сервисов, ещё не снятых. Процесс прогона, уходящий
 * нештатно (второй Ctrl-C, исключение мимо обёртки, `process.exit`),
 * добивает их синхронно в слушателе `exit` — иначе сервис пережил бы прогон.
 */
const liveGroups = new Set<number>();
let exitHooked = false;

function trackGroup(pid: number): void {
  liveGroups.add(pid);
  if (exitHooked) return;
  exitHooked = true;
  process.on('exit', () => {
    for (const group of liveGroups) signalGroup(group, 'SIGKILL');
    liveGroups.clear();
  });
}

function signalGroup(pid: number, signal: NodeJS.Signals | 0): boolean {
  try {
    process.kill(process.platform === 'win32' ? pid : -pid, signal);
    return true;
  } catch {
    return false;
  }
}

/** Свободный порт на петле: ОС выдаёт его слушателю на порту 0, слушатель тут же закрывается. */
function freePort(): Promise<number> {
  return new Promise((resolvePort, reject) => {
    const server = createServer();
    server.unref();
    server.once('error', reject);
    server.listen(0, SERVICE_HOST, () => {
      const address = server.address();
      const port = typeof address === 'object' && address !== null ? address.port : 0;
      server.close(() => resolvePort(port));
    });
  });
}

/** Порты сервисов работы: объявленные как есть, `auto` — свободные. */
export async function allocatePorts(services: readonly Service[]): Promise<Map<string, number>> {
  const ports = new Map<string, number>();
  for (const service of services) {
    if (service.port === undefined) continue;
    ports.set(service.name, service.port === 'auto' ? await freePort() : service.port);
  }
  return ports;
}

/** Величины сервисов для подстановок `${services.<имя>.*}`. */
export function serviceScope(
  services: readonly Service[],
  ports: ReadonlyMap<string, number>,
): Record<string, ServiceScopeEntry> {
  return Object.fromEntries(
    services.map((service) => {
      const port = ports.get(service.name);
      return [
        service.name,
        {
          host: SERVICE_HOST,
          ...(port === undefined ? {} : { port, url: `http://${SERVICE_HOST}:${port}` }),
        },
      ];
    }),
  );
}

/** Переменные `BURNEX_SERVICE_<ИМЯ>_URL` и `_PORT` — каждому шагу работы и каждому её сервису. */
export function serviceVariables(
  services: readonly Service[],
  ports: ReadonlyMap<string, number>,
): Record<string, string> {
  const out: Record<string, string> = {};
  for (const service of services) {
    const port = ports.get(service.name);
    if (port === undefined) continue;
    out[serviceEnvName(service.name, 'PORT')] = String(port);
    out[serviceEnvName(service.name, 'URL')] = `http://${SERVICE_HOST}:${port}`;
  }
  return out;
}

export interface JobServicesOptions {
  readonly job: string;
  /** Сервисы с уже раскрытыми подстановками. */
  readonly services: readonly Service[];
  readonly ports: ReadonlyMap<string, number>;
  /** Рабочее дерево работы: от него отсчитывается `cwd` сервиса. */
  readonly cwd: string;
  readonly runDir: string;
  readonly logDir: (service: Service) => string;
  readonly env: (service: Service) => Readonly<Record<string, string>>;
  readonly event: (event: EventInput) => void;
  /** Отмена прогона: ожидание готовности прерывается ею. */
  readonly signal?: AbortSignal;
  readonly masker?: Masker;
  readonly graceMs?: number;
  /** Предел файла лога сервиса; по умолчанию `SERVICE_LOG_MAX_BYTES`. */
  readonly logMaxBytes?: number;
}

export type ServicesStart =
  | { readonly kind: 'ready' }
  | { readonly kind: 'failed'; readonly reason: string }
  | { readonly kind: 'canceled' };

interface Running {
  readonly service: Service;
  readonly controller: AbortController;
  readonly done: Promise<ProcessResult>;
  readonly tail: string[];
  pid: number | undefined;
  exited: ProcessResult | undefined;
  /** Снятие начато движком: выход после этого — не отказ сервиса. */
  stopping: boolean;
  /** Строка вывода совпала с образцом `ready.log`. */
  logMatched: boolean;
}

/**
 * Сервисы одной работы. `signal` взводится, когда обязательный сервис
 * вышел посреди работы: шаги, идущие под ним, прерываются, а `failure`
 * называет причину, которой работа и откажет.
 */
export class JobServices {
  readonly #options: JobServicesOptions;
  readonly #abort = new AbortController();
  readonly #running: Running[] = [];
  #failure: string | undefined;
  /** Все сервисы готовы: выход после этого — отказ работы, до этого — отказ запуска. */
  #serving = false;
  #stopped = false;

  constructor(options: JobServicesOptions) {
    this.#options = options;
  }

  /** Сигнал отказа сервиса: взводится выходом обязательного сервиса посреди работы. */
  get signal(): AbortSignal {
    return this.#abort.signal;
  }

  /** Причина отказа работы по вине сервиса, если он случился. */
  get failure(): string | undefined {
    return this.#failure;
  }

  /**
   * Поднять сервисы по порядку объявления, дожидаясь готовности каждого до
   * запуска следующего: сервис ниже вправе опираться на сервис выше.
   */
  async start(): Promise<ServicesStart> {
    for (const service of this.#options.services) {
      // Объявленный порт, занятый чужим сервером, — отказ до запуска: сервис
      // не смог бы его слушать, а проба готовности ответила бы чужому серверу,
      // и шаги пошли бы против него.
      if (typeof service.port === 'number') {
        const occupant = await portOccupant(service.port);
        if (occupant !== undefined) {
          return {
            kind: 'failed',
            reason: `порт ${service.port} сервиса ${service.name} уже занят${occupant === '' ? '' : ` (${occupant})`}: остановите процесс, занявший порт, либо объявите port: auto`,
          };
        }
      }
      const running = this.#launch(service);
      const outcome = await this.#awaitReady(running);
      if (outcome.kind !== 'ready') return outcome;
    }
    this.#serving = true;
    // Сервис мог выйти между своей готовностью и готовностью последнего:
    // работа тогда отказывает, не начав шагов.
    const dead = this.#running.find((running) => running.exited !== undefined && running.service.optional !== true);
    if (dead !== undefined) {
      return {
        kind: 'failed',
        reason: withTail(`сервис ${dead.service.name} завершился до начала шагов (${describeExit(dead.exited as ProcessResult)})`, dead.tail),
      };
    }
    return { kind: 'ready' };
  }

  #launch(service: Service): Running {
    const options = this.#options;
    const logDir = options.logDir(service);
    mkdirSync(logDir, { recursive: true });
    const controller = new AbortController();
    const tail: string[] = [];
    let partial = '';
    const holder: { running?: Running } = {};
    const onOutput = (chunk: string): void => {
      const lines = (partial + chunk).split('\n');
      partial = lines.pop() ?? '';
      for (const line of lines) {
        tail.push(line);
        if (tail.length > TAIL_LINES) tail.shift();
        this.#matchLog(holder.running, line);
      }
      if (partial !== '') this.#matchLog(holder.running, partial);
    };
    const command =
      typeof service.command === 'string' && service.shell !== undefined
        ? [...service.shell, service.command]
        : service.command;
    const pidBox: { pid?: number; start?: string } = {};
    const done = runProcess({
      command,
      cwd: service.cwd === undefined ? options.cwd : resolve(options.cwd, service.cwd),
      env: options.env(service),
      timeoutMs: SERVICE_LIFETIME_MS,
      graceMs: options.graceMs ?? SERVICE_GRACE_MS,
      signal: controller.signal,
      stdoutPath: join(logDir, 'stdout.log'),
      stderrPath: join(logDir, 'stderr.log'),
      maxFileBytes: options.logMaxBytes ?? SERVICE_LOG_MAX_BYTES,
      onStdout: onOutput,
      onStderr: onOutput,
      ...(options.masker === undefined ? {} : { masker: options.masker }),
      onSpawn: (pid) => {
        pidBox.pid = pid;
        const start = childProcessStart(pid);
        if (start !== undefined) pidBox.start = start;
        trackGroup(pid);
      },
    });
    const running: Running = {
      service,
      controller,
      done,
      tail,
      pid: pidBox.pid,
      exited: undefined,
      stopping: false,
      logMatched: false,
    };
    holder.running = running;
    this.#running.push(running);

    const port = options.ports.get(service.name);
    options.event({
      kind: 'service.started',
      job: options.job,
      service: service.name,
      ...(running.pid === undefined ? {} : { pid: running.pid }),
      ...(pidBox.start === undefined ? {} : { process_start: pidBox.start }),
      ...(port === undefined ? {} : { port, url: `http://${SERVICE_HOST}:${port}` }),
      log: relative(options.runDir, logDir),
    });

    void done.then((result) => {
      running.exited = result;
      if (partial !== '') {
        tail.push(partial);
        if (tail.length > TAIL_LINES) tail.shift();
      }
      if (running.stopping) return;
      this.#exitedUnexpectedly(running, result);
    });
    return running;
  }

  #matchLog(running: Running | undefined, line: string): void {
    if (running === undefined || running.logMatched || running.service.ready.kind !== 'log') return;
    if (new RegExp(running.service.ready.target ?? '').test(line)) running.logMatched = true;
  }

  async #awaitReady(running: Running): Promise<ServicesStart> {
    const { service } = running;
    const { ready } = service;
    const started = Date.now();
    const deadline = started + (ready.kind === 'delay' ? Math.max(ready.timeoutMs, ready.delayMs ?? 0) : ready.timeoutMs);
    const signal = this.#options.signal;

    for (;;) {
      if (signal?.aborted === true) return { kind: 'canceled' };
      if (running.exited !== undefined) {
        return {
          kind: 'failed',
          reason: withTail(`сервис ${service.name} завершился, не дождавшись готовности (${describeExit(running.exited)})`, running.tail),
        };
      }
      // Проба могла ответить чужим голосом: готовым считается только сервис,
      // чей процесс жив в момент удачной пробы.
      if ((await this.#probe(running, started)) && (await stillRunning(running))) {
        this.#options.event({
          kind: 'service.ready',
          job: this.#options.job,
          service: service.name,
          waited_ms: Date.now() - started,
        });
        return { kind: 'ready' };
      }
      if (Date.now() >= deadline) {
        const reason = withTail(
          `сервис ${service.name} не стал готов за ${formatDuration(ready.timeoutMs)} (${describeProbe(service)})`,
          running.tail,
        );
        // Неготовый сервис снимается сразу и называет причину сам:
        // событие выхода иначе сказало бы только «снят движком».
        await this.#stopOne(running, reason);
        return { kind: 'failed', reason };
      }
      await sleep(PROBE_INTERVAL_MS, signal);
    }
  }

  async #probe(running: Running, started: number): Promise<boolean> {
    const { ready } = running.service;
    switch (ready.kind) {
      case 'delay':
        return Date.now() - started >= (ready.delayMs ?? 0);
      case 'log':
        return running.logMatched;
      case 'http':
        return probeHttp(this.#httpTarget(running.service));
      case 'tcp':
        return probeTcp(ready.target ?? '');
    }
  }

  /** Адрес пробы: путь от корня (`/health`) раскрывается от адреса самого сервиса. */
  #httpTarget(service: Service): string {
    const target = service.ready.target ?? '';
    const port = this.#options.ports.get(service.name);
    return target.startsWith('/') && port !== undefined ? `http://${SERVICE_HOST}:${port}${target}` : target;
  }

  #exitedUnexpectedly(running: Running, result: ProcessResult): void {
    const { service } = running;
    const optional = service.optional === true;
    const when = this.#serving ? 'посреди работы' : 'до готовности';
    const detail = `сервис ${service.name} завершился ${when} (${describeExit(result)})`;
    this.#options.event({
      kind: 'service.exited',
      job: this.#options.job,
      service: service.name,
      exit_code: result.exitCode,
      signal: result.signal,
      expected: false,
      detail: optional ? `${detail}; сервис необязательный, работа продолжается` : detail,
    });
    if (optional || !this.#serving || this.#failure !== undefined || this.#stopped) return;
    this.#failure = withTail(detail, running.tail);
    this.#abort.abort();
  }

  async #stopOne(running: Running, detail?: string): Promise<void> {
    if (running.stopping) return;
    running.stopping = true;
    const alreadyExited = running.exited !== undefined;
    running.controller.abort();
    const result = await running.done;
    // Прямой потомок мог выйти сам, оставив группу: внук, переживший его,
    // добивается так же — мягко, затем силой.
    if (running.pid !== undefined) {
      await reapGroup(running.pid, this.#options.graceMs ?? SERVICE_GRACE_MS);
      liveGroups.delete(running.pid);
    }
    if (alreadyExited) return;
    this.#options.event({
      kind: 'service.exited',
      job: this.#options.job,
      service: running.service.name,
      exit_code: result.exitCode,
      signal: result.signal,
      expected: true,
      ...(detail === undefined ? {} : { detail }),
    });
  }

  /**
   * Снять все сервисы работы — в обратном порядке запуска. Повторный вызов
   * ничего не делает: снятие стоит и в `finally` работы, и в её области.
   */
  async stop(): Promise<void> {
    this.#stopped = true;
    for (const running of [...this.#running].reverse()) await this.#stopOne(running);
  }
}

/**
 * Жив ли процесс сервиса сейчас. Выход доходит до `running.exited` через цикл
 * событий, поэтому — оборот цикла и прямая проверка pid: процесс, которого
 * движок уже дождался, сигнала 0 не принимает, даже если событие выхода ещё в
 * очереди.
 */
async function stillRunning(running: Running): Promise<boolean> {
  await new Promise((resolveTurn) => setImmediate(resolveTurn));
  if (running.exited !== undefined) return false;
  if (running.pid === undefined) return true;
  try {
    process.kill(running.pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'EPERM';
  }
}

/**
 * Кто слушает объявленный порт, если слушает: `undefined` — порт свободен;
 * строка — занят (`pid N`, когда `lsof` его назвал, иначе пустая строка).
 *
 * Две проверки, потому что одна не ловит всего: соединение с `127.0.0.1` и
 * `::1` находит слушателя на любом адресе, включая `0.0.0.0` (привязку к
 * петле поверх него macOS разрешила бы); привязка к `127.0.0.1` находит порт,
 * занятый без приёма соединений.
 */
export async function portOccupant(port: number): Promise<string | undefined> {
  const listening = (await probeTcp(`${SERVICE_HOST}:${port}`)) || (await probeTcp(`[::1]:${port}`));
  if (!listening && (await canBind(port))) return undefined;
  const pid = await listenerPid(port);
  return pid === undefined ? '' : `pid ${pid}`;
}

function canBind(port: number): Promise<boolean> {
  return new Promise((resolveBind) => {
    const server = createServer();
    server.unref();
    server.once('error', () => resolveBind(false));
    server.listen(port, SERVICE_HOST, () => server.close(() => resolveBind(true)));
  });
}

/** Pid слушателя порта по `lsof`, если он есть в системе и ответил быстро. */
function listenerPid(port: number): Promise<number | undefined> {
  if (process.platform === 'win32') return Promise.resolve(undefined);
  return new Promise((resolvePid) => {
    execFile('lsof', ['-nP', `-iTCP:${port}`, '-sTCP:LISTEN', '-t'], { timeout: 2_000 }, (error, stdout) => {
      const pid = Number(String(stdout).split('\n')[0]);
      resolvePid(error === null && Number.isInteger(pid) && pid > 0 ? pid : undefined);
    });
  });
}

/** HTTP-ответ с кодом 2xx–4xx — сервис отвечает; 5xx и отказ соединения — ещё нет. */
async function probeHttp(url: string): Promise<boolean> {
  try {
    const response = await fetch(url, { redirect: 'manual', signal: AbortSignal.timeout(PROBE_TIMEOUT_MS) });
    await response.body?.cancel();
    return response.status >= 200 && response.status < 500;
  } catch {
    return false;
  }
}

/**
 * Хост и порт цели `ready.tcp`: порт, `хост:порт` либо `[адрес IPv6]:порт` —
 * скобки снимаются, иначе соединяться пришлось бы с хостом `[::1]`.
 */
export function parseTcpTarget(target: string): { readonly host: string; readonly port: number } {
  const bracketed = /^\[([^\]]+)\]:([^:]*)$/.exec(target);
  if (bracketed !== null) return { host: bracketed[1] as string, port: Number(bracketed[2]) };
  const separator = target.lastIndexOf(':');
  return {
    host: separator === -1 ? SERVICE_HOST : target.slice(0, separator),
    port: Number(separator === -1 ? target : target.slice(separator + 1)),
  };
}

/** Соединение TCP принято — сервис слушает. Цель — как у `parseTcpTarget`. */
function probeTcp(target: string): Promise<boolean> {
  const { host, port } = parseTcpTarget(target);
  if (!Number.isInteger(port) || port <= 0) return Promise.resolve(false);
  return new Promise((resolveProbe) => {
    const socket = connect({ host, port });
    const finish = (ok: boolean): void => {
      socket.destroy();
      resolveProbe(ok);
    };
    socket.setTimeout(PROBE_TIMEOUT_MS, () => finish(false));
    socket.once('connect', () => finish(true));
    socket.once('error', () => finish(false));
  });
}

/** Дождаться, пока группа опустеет; не опустела за отсрочку — добить. */
async function reapGroup(pid: number, graceMs: number): Promise<void> {
  if (process.platform === 'win32' || !signalGroup(pid, 0)) return;
  signalGroup(pid, 'SIGTERM');
  const deadline = Date.now() + graceMs;
  while (signalGroup(pid, 0)) {
    if (Date.now() >= deadline) {
      signalGroup(pid, 'SIGKILL');
      return;
    }
    await sleep(50);
  }
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolveSleep) => {
    const timer = setTimeout(done, ms);
    function done(): void {
      clearTimeout(timer);
      signal?.removeEventListener('abort', done);
      resolveSleep();
    }
    signal?.addEventListener('abort', done, { once: true });
  });
}

function describeProbe(service: Service): string {
  const { ready } = service;
  return ready.kind === 'delay' ? `ready.delay ${formatDuration(ready.delayMs ?? 0)}` : `ready.${ready.kind} ${ready.target ?? ''}`;
}

function describeExit(result: ProcessResult): string {
  if (result.outcome === 'spawn_failed') return `не запустился: ${result.spawnError?.message ?? 'команда недоступна'}`;
  if (result.signal !== null) return `сигнал ${result.signal}`;
  return `код ${result.exitCode ?? 'нет'}`;
}

/** Причина с последними строками вывода сервиса: почему он не поднялся, почти всегда сказано там. */
function withTail(reason: string, tail: readonly string[]): string {
  const lines = tail.filter((line) => line.trim() !== '');
  return lines.length === 0 ? `${reason}; вывода не было` : `${reason}; последние строки вывода:\n${lines.join('\n')}`;
}
