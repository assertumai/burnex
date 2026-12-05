import { setTimeout as delay } from 'node:timers/promises';

import { shortRunId, type RunPaths } from './journal/paths.js';
import { readManifestSoft, readStatusSoft, runLiveness } from './journal/reader.js';
import { reconcileRun } from './journal/recover.js';
import type { StatusValue } from './journal/schema.js';

/**
 * Отмена прогона снаружи — общая часть `burnex cancel` и `POST /api/run/cancel`.
 *
 * Отменяет не этот код, а сам прогон: его процессу посылается тот же сигнал,
 * что и Ctrl-C в терминале (`SIGINT`), и обработчик `run/signals.ts`
 * останавливает шаги и сервисы и записывает исход `canceled` тем же путём,
 * что при Ctrl-C. Второй сигнал (`force`, `SIGTERM` вслед за `SIGINT`) — путь
 * повторного Ctrl-C: процесс синхронно записывает обрыв и выходит, не
 * дожидаясь шагов.
 *
 * Сигнал посылается только владельцу, подтверждённому записью манифеста
 * (`pid` + `process_start`, `runLiveness`): номер процесса ОС переиспользует,
 * и сигнал по одному `pid` мог бы достаться постороннему процессу.
 */

/** Сигнал, которым прогон просят остановиться, — тот же, что шлёт Ctrl-C. */
export const CANCEL_SIGNAL = 'SIGINT';

/** Сколько по умолчанию ждать, пока прогон запишет свой исход. */
export const DEFAULT_CANCEL_WAIT_MS = 60_000;

/**
 * Второй сигнал `force` — другого вида: два одинаковых сигнала, посланных
 * подряд, ядро вправе слить в один, и второго тогда не было бы вовсе.
 */
export const FORCE_SIGNAL = 'SIGTERM';

const POLL_MS = 100;

export type CancelResult =
  /** Прогон остановился и записал исход (обычно `canceled`). */
  | { readonly kind: 'stopped'; readonly status: StatusValue; readonly pid: number }
  /** Сигнал послан, но исход за отведённое время не записан. */
  | { readonly kind: 'pending'; readonly pid: number }
  /** Прогон уже закончен — отменять нечего. */
  | { readonly kind: 'finished'; readonly status: StatusValue | undefined }
  /** Владелец мёртв, исход не записан: прогон сверен как оборванный. */
  | { readonly kind: 'interrupted' }
  /** Процесс-владелец принадлежит другому пользователю — сигнал ему не послать. */
  | { readonly kind: 'foreign'; readonly pid: number }
  /** Владелец не подтверждён записью манифеста — сигнал мог бы достаться постороннему. */
  | { readonly kind: 'unverified'; readonly pid: number | undefined }
  /**
   * Windows: отмены снаружи нет. Node там не доставляет `SIGINT` чужому
   * процессу, а завершает его сразу — прогон не остановил бы шаги и не записал
   * бы `canceled`; отметки запуска (`process_start`) на Windows тоже нет.
   */
  | { readonly kind: 'unsupported'; readonly pid: number | undefined };

export interface CancelOptions {
  /** Второй сигнал: процесс записывает обрыв и выходит, не дожидаясь шагов. */
  readonly force?: boolean;
  /** Сколько ждать исхода; `0` — только послать сигнал. */
  readonly waitMs?: number;
  /** Строка хода ожидания — раз в несколько секунд, для терминала. */
  readonly onProgress?: (line: string) => void;
  /** Подмена посылки сигнала — для проверок. */
  readonly kill?: (pid: number, signal: NodeJS.Signals) => void;
  /** Подмена платформы — для проверок. */
  readonly platform?: NodeJS.Platform;
}

/** Исход прогона, если он записан; `undefined` — прогон идёт либо состояние не читается. */
function terminalStatus(paths: RunPaths): StatusValue | undefined {
  const { status } = readStatusSoft(paths);
  if (status === undefined || status.status === 'running') return undefined;
  return status.status;
}

/**
 * Отменить прогон: послать сигнал владельцу и дождаться записанного исхода.
 * Отказы, о которых надо сказать человеку, — не исключения, а виды
 * результата: команда и маршрут говорят о них каждый на своём языке.
 */
export async function cancelRun(paths: RunPaths, options: CancelOptions = {}): Promise<CancelResult> {
  const kill = options.kill ?? ((pid: number, signal: NodeJS.Signals) => process.kill(pid, signal));
  const liveness = runLiveness(paths);

  if (liveness === 'none') return { kind: 'finished', status: terminalStatus(paths) };
  if (liveness === 'dead') {
    reconcileRun(paths);
    return { kind: 'interrupted' };
  }

  const manifest = readManifestSoft(paths).manifest;
  const pid = manifest?.pid;
  if ((options.platform ?? process.platform) === 'win32') return { kind: 'unsupported', pid };
  // `unknown` — манифест без `pid`; `process_start` нет — живость судится по
  // одному номеру, и сигнал по нему мог бы попасть в чужой процесс.
  if (liveness === 'unknown' || pid === undefined || manifest?.process_start === undefined) {
    return { kind: 'unverified', pid };
  }

  try {
    kill(pid, CANCEL_SIGNAL);
    if (options.force === true) kill(pid, FORCE_SIGNAL);
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === 'EPERM') return { kind: 'foreign', pid };
    // Процесс исчез между проверкой и сигналом: исход записал он сам либо
    // запишет сверка ниже.
    if (code !== 'ESRCH') throw error;
  }

  const waitMs = options.waitMs ?? DEFAULT_CANCEL_WAIT_MS;
  const started = Date.now();
  let reported = started;
  for (;;) {
    const status = terminalStatus(paths);
    if (status !== undefined) return { kind: 'stopped', status, pid };
    if (runLiveness(paths) === 'dead') {
      reconcileRun(paths);
      return { kind: 'stopped', status: terminalStatus(paths) ?? 'failed', pid };
    }
    const now = Date.now();
    if (now - started >= waitMs) return { kind: 'pending', pid };
    if (options.onProgress !== undefined && now - reported >= 5000) {
      reported = now;
      options.onProgress(
        `прогон ${shortRunId(paths.runId)} останавливает шаги и сервисы… (${Math.round((now - started) / 1000)} с)`,
      );
    }
    await delay(POLL_MS);
  }
}
