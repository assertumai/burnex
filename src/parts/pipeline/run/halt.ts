/**
 * Закрытый перечень причин, по которым прогон вправе остановиться досрочно.
 *
 * Список закрыт намеренно. Каждая причина либо объявлена пользователем в
 * пайплайне (`expect`, `attempts`, `until`, бюджет), либо им же вызвана
 * (отмена), либо означает, что шаг физически не запустился. Ничего другого
 * останавливать прогон не имеет права — в частности, внутренний учёт движка:
 * снятие якоря состояния дерева, вычисление диффов, чтение прошлых прогонов.
 * Их неудача проходит через `bookkeeping` и статусов не касается.
 *
 * Инструмент, не доходящий до цели по непонятной пользователю внутренней
 * причине, не используют — поэтому расширение этого списка требует такого же
 * обоснования, как изменение кодов возврата.
 */
export const HaltCause = {
  /** Непройденный предикат `expect` при исчерпанных попытках. */
  expectFailed: 'expect_failed',
  /** Шаг не завершился за отведённое время. */
  timeout: 'timeout',
  /** Процесс шага не удалось запустить. */
  spawnFailed: 'spawn_failed',
  /** Предел итераций цикла исчерпан, а его проверки не прошли. */
  untilNotMet: 'until_not_met',
  /** Предел проходов цикла по группе работ исчерпан, а условие продолжения всё ещё истинно. */
  loopExhausted: 'loop_exhausted',
  /** Превышен объявленный потолок расхода. */
  budgetExceeded: 'budget_exceeded',
  /** Прогон отменён пользователем или сигналом. */
  canceled: 'canceled',
  /** Упор в окно лимита подписки бэкенда, когда ожидание не состоялось. */
  backendRateLimited: 'backend_rate_limited',
  /** Бэкенд отказал аутентификацией. */
  backendUnauthenticated: 'backend_unauthenticated',
  /**
   * Бэкенд недоступен: его CLI не запускается либо временный сбой (перегрузка,
   * 5xx, сеть) пережил все повторы с паузами.
   */
  backendUnavailable: 'backend_unavailable',
  /**
   * Бэкенд отклонил запрос так, что повтор с тем же входом его не изменит:
   * переполнение окна контекста либо некорректный запрос.
   */
  backendRejected: 'backend_rejected',
} as const;

export type HaltCauseValue = (typeof HaltCause)[keyof typeof HaltCause];

/**
 * Причины, при которых упавшую работу с `attempts.max > 1` исполняют заново.
 * Белый список, а не чёрный: новая причина в `HaltCause` по умолчанию не
 * повторяется, пока её не внесут сюда явно, — лишний повтор стоит денег и
 * времени. Исчерпание цикла по группе работ — исход цикла, а не работы: его повтор
 * не лечит. Бюджет и окно лимита не восстановятся от повтора, отмена — воля
 * пользователя, отказ аутентификации повтор воспроизведёт. Недоступный
 * бэкенд свои повторы с паузами уже исчерпал, а отклонённый запрос повтор
 * воспроизведёт дословно.
 */
export const RETRYABLE_JOB_CAUSES: readonly HaltCauseValue[] = [
  HaltCause.expectFailed,
  HaltCause.timeout,
  HaltCause.spawnFailed,
  HaltCause.untilNotMet,
];

/** Перечень целиком: тест сверяет с ним фактический набор причин. */
export const HALT_CAUSES: readonly HaltCauseValue[] = Object.values(HaltCause);

export function isHaltCause(value: unknown): value is HaltCauseValue {
  return typeof value === 'string' && (HALT_CAUSES as readonly string[]).includes(value);
}

/** Человекочитаемое имя причины для состояния прогона и вывода команд. */
export function describeHaltCause(cause: HaltCauseValue): string {
  switch (cause) {
    case HaltCause.expectFailed:
      return 'проверка результата не пройдена';
    case HaltCause.timeout:
      return 'шаг не уложился в отведённое время';
    case HaltCause.spawnFailed:
      return 'процесс шага не удалось запустить';
    case HaltCause.untilNotMet:
      return 'предел итераций цикла исчерпан';
    case HaltCause.loopExhausted:
      return 'предел проходов цикла исчерпан';
    case HaltCause.budgetExceeded:
      return 'превышен объявленный бюджет';
    case HaltCause.canceled:
      return 'прогон отменён';
    case HaltCause.backendRateLimited:
      return 'упор в окно лимита подписки бэкенда';
    case HaltCause.backendUnauthenticated:
      return 'отказ аутентификации бэкенда';
    case HaltCause.backendUnavailable:
      return 'бэкенд недоступен';
    case HaltCause.backendRejected:
      return 'бэкенд отклонил запрос';
  }
}
