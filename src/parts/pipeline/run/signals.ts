import { constants } from 'node:os';

import { interruptOwnedRuns } from './ownedRuns.js';

/**
 * Сигналы, которыми процесс прогона просят закончить: Ctrl-C, `kill`,
 * закрытый терминал. Без слушателя `SIGHUP` Node завершает процесс молча, и
 * прогон, запущенный в закрытой потом вкладке, оставался бы `running`.
 */
const STOP_SIGNALS = ['SIGINT', 'SIGTERM', 'SIGHUP'] as const;

/**
 * Связать сигналы завершения с отменой прогона на время команды.
 *
 * Первый сигнал — отмена: прогон останавливает идущие шаги и сам записывает
 * исход `canceled`. Повторный сигнал означает, что ждать этого не хотят:
 * журналу прогона синхронно записывается обрыв, и процесс выходит кодом
 * `128 + номер сигнала` — раньше второй Ctrl-C убивал процесс обработчиком по
 * умолчанию, и прогон оставался `running` навсегда.
 *
 * Возвращает снятие слушателей — его зовут в `finally` команды.
 */
export function cancelOnSignals(controller: AbortController): () => void {
  const onSignal = (signal: NodeJS.Signals): void => {
    if (!controller.signal.aborted) {
      controller.abort();
      return;
    }
    interruptOwnedRuns({ exitCode: null, signal });
    process.exit(128 + (constants.signals[signal] ?? 0));
  };
  for (const signal of STOP_SIGNALS) process.on(signal, onSignal);
  return () => {
    for (const signal of STOP_SIGNALS) process.removeListener(signal, onSignal);
  };
}
