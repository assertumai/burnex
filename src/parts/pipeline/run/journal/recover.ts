import { appendFileSync, readFileSync, statSync } from 'node:fs';

import { ExitCode } from '../../../../kernel/errors.js';
import { isProcessAlive, processIdentity } from '../../../../kernel/process.js';
import { JOURNAL_FORMAT } from './format.js';
import {
  listRunsByKey,
  readEvents,
  readManifestSoft,
  readStatusSoft,
  readUsageSoft,
  runLiveness,
} from './reader.js';
import { runPaths, shortRunId, type RunPaths } from './paths.js';
import { atomicWrite } from './writer.js';
import type { Event, EventInput, JobRecord, RunManifest, RunStatus, UsageReport } from './schema.js';

export interface RunnerExit {
  readonly pid: number;
  readonly exitCode: number | null;
  readonly signal: NodeJS.Signals | null;
}

/**
 * Чем кончился прогон, не записавший исхода сам:
 *
 * - `interrupted` — процесс-владелец исчез (убит, упал, обесточен). Код и
 *   сигнал знает тот, кто видел выход (демон, сам процесс на аварийном
 *   выходе); читатель, заставший лишь мёртвый pid, пишет `null`;
 * - `errored` — движок жив, но исключение вне работы оборвало прогон: его
 *   записывает сам процесс прогона, причиной — текст исключения.
 */
export type RunTermination =
  | {
      readonly kind: 'interrupted';
      readonly pid?: number;
      readonly exitCode: number | null;
      readonly signal: NodeJS.Signals | null;
    }
  | { readonly kind: 'errored'; readonly detail: string; readonly exitCode: number };

const INTERRUPTED_DETAIL = 'runner завершился без терминальной записи журнала';

/**
 * Завершить журнал runner, за которым наблюдал демон и который исчез, пока
 * состояние ещё было `running`.
 *
 * PID связывает событие `exit` с конкретным журналом без догадки по `latest`:
 * рядом могут одновременно стартовать несколько прогонов. Функция
 * идемпотентна — уже терминальный журнал не переписывается и повторных
 * событий не получает.
 */
export function finalizeInterruptedRun(
  runsRoot: string,
  projectKey: string,
  exit: RunnerExit,
): boolean {
  for (const runId of listRunsByKey(runsRoot, projectKey)) {
    const paths = runPaths(runsRoot, projectKey, runId);
    if (readManifestSoft(paths).manifest?.pid !== exit.pid) continue;
    const terminated = terminateRun(paths, { kind: 'interrupted', ...exit });
    reapOrphanServices(paths);
    return terminated;
  }
  return false;
}

/**
 * Ленивая сверка: прогон, чьё состояние `running`, а владелец доказуемо мёртв
 * (`runLiveness` — `dead`), получает терминальную запись обрыва. Зовут её
 * читатели — `status`, `resume`, `gc`, обзор витрины: процесс, убитый
 * `SIGKILL` или вместе с машиной, записать исход не может, и без сверки прогон
 * остался бы `running` навсегда.
 *
 * Владелец, чья смерть не доказана (`unknown`), не трогается. Отказ записи
 * (каталог только для чтения, диск полон) читателя не роняет: прогон остаётся
 * как был, и сверку повторит следующий читатель.
 */
export function reconcileRun(
  paths: RunPaths,
  now: number = Date.now(),
  notice?: (line: string) => void,
): boolean {
  // Сервисы снимаются и у прогона, исход которого уже записан: его мог
  // записать демон, видевший выход runner, а сервисы при этом пережили обрыв.
  for (const reaped of reapOrphanServices(paths, now)) {
    notice?.(`остановлен осиротевший сервис ${reaped.service} (pid ${reaped.pid})`);
  }
  if (runLiveness(paths, now) !== 'dead') return false;
  const pid = readManifestSoft(paths).manifest?.pid;
  try {
    return terminateRun(paths, {
      kind: 'interrupted',
      ...(pid === undefined ? {} : { pid }),
      exitCode: null,
      signal: null,
    });
  } catch {
    return false;
  }
}

/**
 * Состояние прогона, не дожившего до первой записи `status.json`: всё, что
 * оно обязано нести, есть в манифесте, а работ и расхода ещё не было.
 */
function initialStatus(manifest: RunManifest, now: string): RunStatus {
  return {
    run_id: manifest.run_id,
    pipeline: manifest.pipeline,
    lock_hash: manifest.lock_hash,
    status: 'running',
    workspace: manifest.workspace,
    ...(manifest.resumed_from === undefined ? {} : { resumed_from: manifest.resumed_from }),
    inputs: manifest.inputs,
    jobs: [],
    budget: { tokens_used: 0, wallclock_ms: 0 },
    updated_at: now,
  };
}

/**
 * Записать терминальный исход прогона, который не записал его сам, — по
 * тому, что лежит на диске. Идемпотентна: уже терминальный журнал не
 * переписывается и повторных событий не получает; прерванная на середине
 * запись доводится до конца следующим вызовом.
 */
export function terminateRun(paths: RunPaths, termination: RunTermination): boolean {
  const manifest = readManifestSoft(paths).manifest;
  if (manifest === undefined) return false;

  const now = new Date().toISOString();
  const read = readStatusSoft(paths);
  // Состояния ещё не было — прогон оборвался до первой его записи. Состояние,
  // которое есть, но не читается, не трогается: переписать документ, которого
  // читатель не понял, значило бы уничтожить его.
  const status = read.status ?? (read.problem?.kind === 'missing' ? initialStatus(manifest, now) : undefined);
  if (status === undefined) return false;

  const events = readEvents(paths);
  const markerKind = termination.kind === 'interrupted' ? 'run.interrupted' : 'run.errored';
  const marker = events.find(
    (event) =>
      event.kind === markerKind &&
      (event.kind !== 'run.interrupted' || termination.kind !== 'interrupted' || event.pid === termination.pid),
  );
  // `failed` допускается только как промежуточное состояние уже начатого
  // восстановления. Чужой терминальный отказ без нашего события трогать
  // нельзя: runner успел завершить его штатно.
  if (status.status !== 'running' && marker === undefined) return false;

  const terminalExitCode =
    termination.exitCode !== null && termination.exitCode !== 0 ? termination.exitCode : ExitCode.configError;
  const reason =
    termination.kind === 'errored'
      ? `ошибка движка: ${termination.detail}`
      : `${INTERRUPTED_DETAIL} (${describeExit(termination)})`;
  // Выход, которого никто не видел, случился не сейчас, а когда-то раньше:
  // концом прогона называется последний след его жизни в журнале. Иначе
  // прогон, убитый месяц назад и сверенный сегодня, выглядел бы шедшим месяц
  // и завершившимся только что — и уборка по возрасту его бы не взяла.
  const observed = termination.kind === 'errored' || termination.exitCode !== null || termination.signal !== null;
  const endedAt = observed ? (marker?.ts ?? now) : (lastActivity(paths, manifest, read.status, events) ?? now);
  const runningJobs = status.jobs.filter((job) => job.status === 'running');
  // Работа, оборванная посреди ожидания решения, называет шаг: иначе отказ
  // выглядел бы падением работы, а не потерянным вопросом к человеку.
  const waiting = status.awaiting ?? [];
  const jobs = status.jobs.map((job) => {
    const gates = waiting.filter((entry) => entry.job === job.id).map((entry) => entry.step);
    return finishRunningJob(job, endedAt, gates.length === 0 ? reason : `${reason}; ждал решения на шаге ${gates.join(', ')}`);
  });
  const blocked = runningJobs[0];

  const { wake_at: _wakeAt, awaiting: _awaiting, ...stableStatus } = status;
  const terminalStatus: RunStatus = {
    ...stableStatus,
    status: 'failed',
    jobs,
    ...(blocked === undefined
      ? {}
      : {
          resume: {
            // Ожидание решения открывается заново простым возобновлением:
            // шаги до гейта переиспользуются, `--from` переисполнил бы их.
            command:
              waiting.length === 0
                ? `burnex resume ${shortRunId(paths.runId)} --from ${blocked.id}`
                : `burnex resume ${shortRunId(paths.runId)}`,
            blocked_by: blocked.id,
          },
        }),
    ...(termination.kind === 'interrupted'
      ? { interrupted_at: status.interrupted_at ?? marker?.ts ?? now }
      : { error: termination.detail }),
    updated_at: now,
  };
  const terminalManifest: RunManifest = {
    ...manifest,
    finished_at: manifest.finished_at ?? endedAt,
    status: 'failed',
    exit_code: terminalExitCode,
    format: JOURNAL_FORMAT,
  };

  const usage = readUsageSoft(paths).summary;
  const finished = events.find(
    (event) => event.kind === 'run.finished' && event.status === 'failed',
  );
  const complete =
    marker !== undefined &&
    finished !== undefined &&
    status.status === 'failed' &&
    runningJobs.length === 0 &&
    manifest.status === 'failed' &&
    manifest.finished_at !== undefined &&
    manifest.exit_code !== undefined &&
    usage?.partial !== true;
  if (complete) return false;

  // Диагностическое событие служит устойчивым маркером восстановления. Оно
  // разрешает повторному вызову продолжить уже из промежуточного `failed`,
  // но `run.finished` ещё не публикуется: потребитель терминального события
  // должен всегда видеть уже завершённые документы журнала.
  if (marker === undefined) {
    appendRecoveryEvent(
      paths.events,
      events,
      termination.kind === 'interrupted'
        ? {
            kind: 'run.interrupted',
            ...(termination.pid === undefined ? {} : { pid: termination.pid }),
            exit_code: termination.exitCode,
            signal: termination.signal,
            detail: INTERRUPTED_DETAIL,
          }
        : { kind: 'run.errored', detail: termination.detail },
    );
  }
  atomicWrite(paths.status, `${JSON.stringify(terminalStatus, null, 2)}\n`, { durable: true });
  atomicWrite(paths.manifest, `${JSON.stringify(terminalManifest, null, 2)}\n`, { durable: true });
  finalizeUsage(paths.usage, usage);
  if (finished === undefined) appendRecoveryEvent(paths.events, readEvents(paths), {
    kind: 'run.finished',
    status: 'failed',
    exit_code: terminalExitCode,
  });
  return true;
}

/**
 * Последний след жизни прогона: позднейшее из событий, записанных им самим,
 * последней записи его состояния и отметки жизни — времени изменения
 * `status.json`, которое процесс прогона обновляет, пока жив (`HEARTBEAT_MS`
 * в `ownedRuns.ts`): долгий молчащий шаг событий не пишет. События
 * восстановления в счёт не идут — их пишет не прогон.
 */
function lastActivity(
  paths: RunPaths,
  manifest: RunManifest,
  status: RunStatus | undefined,
  events: readonly Event[],
): string | undefined {
  const own = events.filter(
    (event) => event.kind !== 'run.interrupted' && event.kind !== 'run.errored' && event.kind !== 'run.finished',
  );
  const running = status?.status === 'running';
  const moments = [manifest.started_at, own.at(-1)?.ts, running ? status.updated_at : undefined, running ? heartbeatOf(paths) : undefined];
  let latest: string | undefined;
  for (const moment of moments) {
    if (moment === undefined || Number.isNaN(Date.parse(moment))) continue;
    if (latest === undefined || Date.parse(moment) > Date.parse(latest)) latest = moment;
  }
  return latest;
}

/** Отметка жизни идущего прогона; файла нет — отметки нет. */
function heartbeatOf(paths: RunPaths): string | undefined {
  try {
    return statSync(paths.status).mtime.toISOString();
  } catch {
    return undefined;
  }
}

function finishRunningJob(job: JobRecord, finishedAt: string, reason: string): JobRecord {
  if (job.status !== 'running') return job;
  return { ...job, status: 'failed', reason, finished_at: finishedAt };
}

function describeExit(exit: Extract<RunTermination, { kind: 'interrupted' }>): string {
  const pid = exit.pid === undefined ? '' : `pid ${exit.pid}, `;
  if (exit.signal !== null) return `${pid}сигнал ${exit.signal}`;
  // Ни кода, ни сигнала: выхода никто не видел, читатель застал мёртвый pid.
  return exit.exitCode === null ? `${pid}процесс исчез` : `${pid}код ${exit.exitCode}`;
}

function finalizeUsage(path: string, usage: UsageReport | undefined): void {
  if (usage === undefined || usage.partial !== true) return;
  const { partial: _partial, ...terminal } = usage;
  atomicWrite(path, `${JSON.stringify(terminal, null, 2)}\n`);
}

function appendRecoveryEvent(
  path: string,
  existing: readonly { readonly seq: number }[],
  input: EventInput,
): void {
  let raw = '';
  try {
    raw = readFileSync(path, 'utf8');
  } catch {
    // Журнал может оборваться до первой записи события: восстановление
    // заведёт файл с терминальной парой с нуля.
  }
  const sequence = existing.reduce((maximum, event) => Math.max(maximum, event.seq), -1) + 1;
  const line = JSON.stringify({
    ts: new Date().toISOString(),
    seq: sequence,
    ...input,
  });
  const boundary = raw !== '' && !raw.endsWith('\n') ? '\n' : '';
  appendFileSync(path, `${boundary}${line}\n`, {
    mode: 0o600,
  });
}

/** Отсрочка между SIGTERM и SIGKILL группе осиротевшего сервиса — та же, что при штатном снятии (`SERVICE_GRACE_MS`). */
export const ORPHAN_SERVICE_GRACE_MS = 5_000;

export interface ReapedService {
  readonly job: string;
  readonly service: string;
  readonly pid: number;
}

/** Доведение снятия до SIGKILL, ещё не законченное: возобновление ждёт его, прежде чем поднять сервисы заново. */
const pendingReaps = new Set<Promise<void>>();

/**
 * Снять сервисы прогона, чей runner умер, не сняв их сам (`kill -9`, падение
 * машины движка): у каждого `service.started` без парного `service.exited`
 * группа процессов получает SIGTERM, а через `ORPHAN_SERVICE_GRACE_MS` —
 * SIGKILL, если ещё жива.
 *
 * Сигнал посылается только процессу, тождество которого доказано отметкой
 * запуска из события (`process_start`): pid мог достаться постороннему
 * процессу. Без отметки (журнал прежнего формата, Windows) и при сверке, не
 * давшей ответа, сервис не трогается. Сервис, которого уже нет либо чей pid
 * носит посторонний, закрывается в журнале без сигнала — чтобы следующий
 * читатель не сверял его заново.
 *
 * Живой владелец (или владелец, смерть которого не доказана) свои сервисы
 * держит сам: тогда функция ничего не делает.
 */
export function reapOrphanServices(paths: RunPaths, now: number = Date.now()): ReapedService[] {
  // Дёшево отсечь прогоны без сервисов: сверку зовут на каждый прогон
  // `gc`, а проверка владельца на macOS стоит вызова `ps`.
  let raw: string;
  try {
    raw = readFileSync(paths.events, 'utf8');
  } catch {
    return [];
  }
  if (!raw.includes('"service.started"')) return [];
  const open = new Map<string, Extract<Event, { kind: 'service.started' }>>();
  for (const event of readEvents(paths)) {
    if (event.kind === 'service.started') open.set(`${event.job}\u0000${event.service}`, event);
    if (event.kind === 'service.exited') open.delete(`${event.job}\u0000${event.service}`);
  }
  if (open.size === 0) return [];

  const manifest = readManifestSoft(paths).manifest;
  if (manifest?.pid === undefined) return [];
  if (isProcessAlive(manifest.pid, Date.parse(manifest.started_at), now, manifest.process_start)) return [];

  const reaped: ReapedService[] = [];
  for (const started of open.values()) {
    if (started.pid === undefined || started.process_start === undefined) continue;
    const identity = processIdentity(started.pid, started.process_start, now);
    if (identity === 'unknown') continue;
    if (identity === 'same') {
      signalGroup(started.pid, 'SIGTERM');
      track(escalate(started.pid));
      reaped.push({ job: started.job, service: started.service, pid: started.pid });
    }
    try {
      appendRecoveryEvent(paths.events, readEvents(paths), {
        kind: 'service.exited',
        job: started.job,
        service: started.service,
        exit_code: null,
        signal: identity === 'same' ? 'SIGTERM' : null,
        expected: true,
        detail:
          identity === 'same'
            ? `остановлен осиротевший сервис ${started.service} (pid ${started.pid}): прогон оборван`
            : `сервис ${started.service} не пережил обрыв прогона`,
      });
    } catch {
      // Журнал не записывается — сервис уже снят; следующий читатель не
      // найдёт его живым и закроет запись сам.
    }
  }
  return reaped;
}

/** Дождаться конца снятия осиротевших сервисов, начатого в этом процессе. */
export async function settleOrphanServices(): Promise<void> {
  await Promise.all([...pendingReaps]);
}

function track(promise: Promise<void>): void {
  pendingReaps.add(promise);
  void promise.finally(() => pendingReaps.delete(promise));
}

/** Группа не опустела за отсрочку — добить. Таймер не отпускается: CLI дождётся конца снятия, прежде чем выйти. */
async function escalate(pid: number): Promise<void> {
  const deadline = Date.now() + ORPHAN_SERVICE_GRACE_MS;
  while (signalGroup(pid, 0)) {
    if (Date.now() >= deadline) {
      signalGroup(pid, 'SIGKILL');
      return;
    }
    await new Promise((resolveWait) => setTimeout(resolveWait, 50));
  }
}

function signalGroup(pid: number, signal: NodeJS.Signals | 0): boolean {
  try {
    process.kill(process.platform === 'win32' ? pid : -pid, signal);
    return true;
  } catch {
    return false;
  }
}
