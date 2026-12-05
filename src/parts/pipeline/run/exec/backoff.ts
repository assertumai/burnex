/**
 * Паузы перед повтором шага после отказа бэкенда.
 *
 * Два расписания: временный сбой (перегрузка, 5xx, сеть) и упор в окно
 * лимита подписки, момент сброса которого бэкенд не сообщил либо сообщил в
 * прошлом. Оба — нарастающая пауза с разбросом и предел числа пауз подряд:
 * без паузы повтор бил бы в тот же сбой немедленно, без предела — бесконечно.
 *
 * Значения — константы движка, а не ключи конфигурации: подменяются только
 * изнутри, ради проверок (`RunOptions.backoff`), тем же приёмом, что интервал
 * опроса решений.
 */
export interface BackoffSchedule {
  /** Первая пауза; каждая следующая вдвое длиннее. */
  readonly baseMs: number;
  /** Потолок одной паузы. */
  readonly maxMs: number;
  /** Сколько пауз подряд допустимо, прежде чем шаг откажет. */
  readonly retries: number;
}

export interface BackoffPolicy {
  /** Временный сбой бэкенда: 5 с, 10 с, 20 с, 40 с, 80 с — около трёх минут на всё. */
  readonly transient: BackoffSchedule;
  /**
   * Упор в окно лимита без известного момента сброса: 1, 2, 4, 8, 15 минут.
   * `retries` ограничивает и число ожиданий окна подряд вообще — с известным
   * моментом сброса тоже: окно, не освободившееся за столько ожиданий, само
   * не освободится.
   */
  readonly window: BackoffSchedule;
  /**
   * Наименьший сон до сообщённого момента сброса. Момент «через миллисекунду»
   * иначе превращал бы ожидание в плотный цикл переисполнений.
   */
  readonly minWindowWaitMs: number;
}

export const DEFAULT_BACKOFF: BackoffPolicy = {
  transient: { baseMs: 5_000, maxMs: 300_000, retries: 5 },
  window: { baseMs: 60_000, maxMs: 900_000, retries: 5 },
  minWindowWaitMs: 1_000,
};

/** Доля паузы, на которую её удлиняет разброс: одновременные работы не бьют в бэкенд разом. */
const JITTER = 0.25;

/**
 * Длина паузы номер `retry` (с единицы): удвоение от `baseMs` до потолка
 * `maxMs` плюс разброс. Разброс только удлиняет паузу — `baseMs` остаётся
 * её нижней границей.
 */
export function backoffDelay(
  schedule: BackoffSchedule,
  retry: number,
  random: () => number = Math.random,
): number {
  const exponential = Math.min(schedule.maxMs, schedule.baseMs * 2 ** Math.max(retry - 1, 0));
  return Math.round(exponential * (1 + JITTER * random()));
}

/** Счёт пауз одного исполнения шага: «подряд» — пока шаг не завершился. */
export interface BackoffState {
  transientRetries: number;
  windowWaits: number;
  /** Сколько из ожиданий окна прошло без известного момента сброса. */
  blindWindowWaits: number;
}

export function createBackoffState(): BackoffState {
  return { transientRetries: 0, windowWaits: 0, blindWindowWaits: 0 };
}
