import { appendFileSync, closeSync, openSync, readSync } from 'node:fs';

import { ExitCode } from '../../../../kernel/errors.js';
import { JOURNAL_FORMAT } from './format.js';
import { listRunsByKey, readManifestSoft, readStatusSoft, readUsageSoft } from './reader.js';
import { runPaths, shortRunId } from './paths.js';
import { atomicWrite } from './writer.js';
import type { EventInput, JobRecord, RunManifest, RunStatus, UsageReport } from './schema.js';

export interface RunnerExit {
  readonly pid: number;
  readonly exitCode: number | null;
  readonly signal: NodeJS.Signals | null;
}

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
    const manifest = readManifestSoft(paths).manifest;
    if (manifest?.pid !== exit.pid) continue;

    const status = readStatusSoft(paths).status;
    if (status === undefined) return false;

    // `failed` допускается только как промежуточное состояние уже начатого
    // восстановления. Чужой терминальный отказ без нашего события трогать
    // нельзя: runner успел завершить его штатно.
    if (status.status !== 'running' && status.status !== 'failed') return false;
    const seen = scanEvents(paths.events, exit.pid);
    const { interrupted, finished } = seen;
    if (status.status === 'failed' && interrupted === undefined) return false;

    const now = new Date().toISOString();
    const terminalExitCode = exit.exitCode !== null && exit.exitCode !== 0
      ? exit.exitCode
      : ExitCode.configError;
    const reason = `${INTERRUPTED_DETAIL} (pid ${exit.pid}, ${describeExit(exit)})`;
    const runningJobs = status.jobs.filter((job) => job.status === 'running');
    const jobs = status.jobs.map((job) => finishRunningJob(job, now, reason));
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
              command: `burnex resume ${shortRunId(runId)} --from ${blocked.id}`,
              blocked_by: blocked.id,
            },
          }),
      updated_at: now,
    };
    const finishedAt = manifest.finished_at ?? interrupted?.ts ?? now;
    const terminalManifest: RunManifest = {
      ...manifest,
      finished_at: finishedAt,
      status: 'failed',
      exit_code: terminalExitCode,
      format: JOURNAL_FORMAT,
    };

    const usage = readUsageSoft(paths).summary;
    const complete =
      interrupted !== undefined &&
      finished &&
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
    if (interrupted === undefined) appendRecoveryEvent(paths.events, seen, {
      kind: 'run.interrupted',
      pid: exit.pid,
      exit_code: exit.exitCode,
      signal: exit.signal,
      detail: INTERRUPTED_DETAIL,
    });
    atomicWrite(paths.status, `${JSON.stringify(terminalStatus, null, 2)}\n`);
    atomicWrite(paths.manifest, `${JSON.stringify(terminalManifest, null, 2)}\n`);
    finalizeUsage(paths.usage, usage);
    if (!finished) appendRecoveryEvent(paths.events, seen, {
      kind: 'run.finished',
      status: 'failed',
      exit_code: terminalExitCode,
    });
    return true;
  }
  return false;
}

function finishRunningJob(job: JobRecord, finishedAt: string, reason: string): JobRecord {
  if (job.status !== 'running') return job;
  return { ...job, status: 'failed', reason, finished_at: finishedAt };
}

function describeExit(exit: RunnerExit): string {
  if (exit.signal !== null) return `сигнал ${exit.signal}`;
  return `код ${exit.exitCode ?? 'неизвестен'}`;
}

function finalizeUsage(path: string, usage: UsageReport | undefined): void {
  if (usage === undefined || usage.partial !== true) return;
  const { partial: _partial, ...terminal } = usage;
  atomicWrite(path, `${JSON.stringify(terminal, null, 2)}\n`);
}

/** Что восстановлению нужно от событий журнала. */
interface SeenEvents {
  /** Номер следующего события. */
  next: number;
  /** Файл кончается недописанной строкой. */
  torn: boolean;
  /** Событие `run.interrupted` этого процесса. */
  interrupted?: { readonly ts?: string };
  finished: boolean;
}

/**
 * Журнал читается построчно, а не целиком: он бывает в сотни мегабайт, а демон
 * живёт долго. Строка, которая не разбирается, пропускается; журнал может
 * оборваться и до первой записи события.
 */
function scanEvents(path: string, pid: number): SeenEvents {
  const seen: SeenEvents = { next: 0, torn: false, finished: false };
  const accept = (line: Buffer): void => {
    let event: { seq?: unknown; kind?: unknown; pid?: unknown; ts?: string; status?: unknown } | null;
    try {
      event = JSON.parse(line.toString('utf8'));
    } catch {
      return;
    }
    if (typeof event?.seq === 'number') seen.next = Math.max(seen.next, event.seq + 1);
    if (event?.kind === 'run.interrupted' && event.pid === pid) {
      seen.interrupted ??= event.ts === undefined ? {} : { ts: event.ts };
    }
    if (event?.kind === 'run.finished' && event.status === 'failed') seen.finished = true;
  };

  let handle: number;
  try {
    handle = openSync(path, 'r');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return seen;
    throw error;
  }
  try {
    const chunk = Buffer.allocUnsafe(1 << 16);
    let parts: Buffer[] = [];
    for (let size = readSync(handle, chunk); size > 0; size = readSync(handle, chunk)) {
      let from = 0;
      for (let end = chunk.indexOf(10); end !== -1 && end < size; end = chunk.indexOf(10, from)) {
        accept(Buffer.concat([...parts, chunk.subarray(from, end)]));
        parts = [];
        from = end + 1;
      }
      if (from < size) parts.push(Buffer.from(chunk.subarray(from, size)));
    }
    seen.torn = parts.length > 0;
    if (seen.torn) accept(Buffer.concat(parts));
  } finally {
    closeSync(handle);
  }
  return seen;
}

function appendRecoveryEvent(path: string, seen: SeenEvents, input: EventInput): void {
  const line = JSON.stringify({ ts: new Date().toISOString(), seq: seen.next, ...input });
  appendFileSync(path, `${seen.torn ? '\n' : ''}${line}\n`, { mode: 0o600 });
  seen.next += 1;
  seen.torn = false;
}
