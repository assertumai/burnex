import { utimesSync } from 'node:fs';

import type { RunPaths } from './journal/paths.js';
import { terminateRun } from './journal/recover.js';

/**
 * Прогоны, которые ведёт этот процесс и чей журнал ещё не терминален.
 *
 * Прогон обязан получить исход, чем бы ни кончился его процесс. Штатный конец
 * пишет сам `runPipeline`; здесь — конец нештатный, но ещё дающий процессу
 * слово: неперехваченное исключение, отклонённый промис, `process.exit` из
 * чужого кода, опустевший цикл событий с невыполненным прогоном. Во всех этих
 * случаях Node зовёт слушателей `exit`, и синхронной записи журнала этого
 * хватает. Процесс, убитый без слова (`SIGKILL`, отключение питания), записать
 * ничего не может — его прогон сверяет первый же читатель (`reconcileRun`).
 */
const owned = new Set<RunPaths>();
let hooked = false;

/**
 * Как часто процесс отмечает, что его прогоны живы. Отметка — время изменения
 * `status.json`: шаг может молчать минутами (агент думает, `sleep` в
 * оболочке), и без неё последним следом жизни убитого `SIGKILL` прогона
 * оставалось бы начало такого шага — длительность оборванного прогона
 * выходила бы короче настоящей на всё молчание (`lastActivity` в
 * `journal/recover.ts`).
 */
export const HEARTBEAT_MS = 2_000;
let heartbeat: NodeJS.Timeout | undefined;

/** Отметить жизнь всех прогонов процесса; ведёт её таймер, но вызывается и напрямую. */
export function touchOwnedRuns(now: Date = new Date()): void {
  for (const paths of owned) {
    try {
      utimesSync(paths.status, now, now);
    } catch {
      // Состояния ещё нет или оно меняется в этот миг: отметку даст следующий такт.
    }
  }
}

/** Взять прогон под присмотр процесса. Возвращает снятие — его зовут, когда исход записан. */
export function ownRun(paths: RunPaths): () => void {
  owned.add(paths);
  if (!hooked) {
    hooked = true;
    process.on('exit', (code) => interruptOwnedRuns({ exitCode: code, signal: null }));
  }
  if (heartbeat === undefined) {
    // Таймер не держит процесс: прогон кончается своим ходом, а не по отметке.
    heartbeat = setInterval(() => touchOwnedRuns(), HEARTBEAT_MS);
    heartbeat.unref();
  }
  return () => {
    owned.delete(paths);
    stopHeartbeatIfIdle();
  };
}

function stopHeartbeatIfIdle(): void {
  if (owned.size > 0 || heartbeat === undefined) return;
  clearInterval(heartbeat);
  heartbeat = undefined;
}

/**
 * Записать обрыв всем прогонам процесса, не дошедшим до исхода, — последним
 * синхронным действием перед выходом. Отказ записи молча пропускается:
 * процесс уже уходит, и прогон сверит читатель.
 */
export function interruptOwnedRuns(exit: {
  readonly exitCode: number | null;
  readonly signal: NodeJS.Signals | null;
}): void {
  for (const paths of owned) {
    try {
      terminateRun(paths, { kind: 'interrupted', pid: process.pid, ...exit });
    } catch {
      // См. выше: мёртвый pid при `running` — достаточный след для сверки.
    }
  }
  owned.clear();
  stopHeartbeatIfIdle();
}
