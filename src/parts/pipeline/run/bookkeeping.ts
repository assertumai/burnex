import type { RunJournal } from './journal/writer.js';

/**
 * Внутренний учёт движка.
 *
 * Снятие якоря состояния дерева, вычисление диффов, запись производных файлов
 * журнала, чтение данных прошлого прогона — всё это пользователь не заказывал.
 * Он заказывал реализацию фичи. Поэтому неудача любой такой операции пишется в
 * журнал и на этом заканчивается: статус шага, работы и прогона она не
 * трогает, исполнение продолжается.
 *
 * Последствие ограничено утратой зависящей возможности и наступает позже, в
 * другом месте: шаг без снятого якоря не переиспользуется при возобновлении,
 * предикат `changed_only` помечается невычисленным, `diff.patch` не пишется.
 *
 * Возврат `undefined` означает «не получилось» и обязывает вызывающего иметь
 * ветку без результата. Тип это гарантирует.
 */
export interface BookkeepingScope {
  readonly journal: RunJournal;
  readonly job?: string;
  readonly step?: string;
}

/**
 * Сообщить об отказе учёта. Сама запись в журнал — тоже учёт и тоже может
 * отказать (диск полон, каталог прогона снят): тогда отказ называется в
 * потоке ошибок и на этом заканчивается. Обещание «учёт не останавливает
 * исполнение» иначе нарушалось бы ровно там, где оно нужнее всего.
 */
function report(scope: BookkeepingScope, operation: string, error: unknown): void {
  const detail = error instanceof Error ? error.message : String(error);
  try {
    scope.journal.event({
      kind: 'bookkeeping.failed',
      operation,
      ...(scope.job === undefined ? {} : { job: scope.job }),
      ...(scope.step === undefined ? {} : { step: scope.step }),
      detail,
    });
  } catch (journalError) {
    const reason = journalError instanceof Error ? journalError.message : String(journalError);
    process.stderr.write(`burnex: отказ учёта «${operation}» не записан в журнал (${reason}): ${detail}\n`);
  }
}

/** Синхронная операция учёта. Исключение превращается в запись журнала. */
export function bookkeep<T>(
  scope: BookkeepingScope,
  operation: string,
  run: () => T,
): T | undefined {
  try {
    return run();
  } catch (error) {
    report(scope, operation, error);
    return undefined;
  }
}

/** Асинхронная операция учёта. */
export async function bookkeepAsync<T>(
  scope: BookkeepingScope,
  operation: string,
  run: () => Promise<T>,
): Promise<T | undefined> {
  try {
    return await run();
  } catch (error) {
    report(scope, operation, error);
    return undefined;
  }
}
