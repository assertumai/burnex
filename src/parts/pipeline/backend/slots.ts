/**
 * Места бэкенда: сколько его вызовов может идти одновременно.
 *
 * Счёт живёт рядом с адаптерами, а не в планировщике: планировщик знает
 * работы, а предел считает вызовы, и один агентский шаг может смениться
 * вызовом судьи того же бэкенда. Место занимает вызов — не работа и не шаг, —
 * и вызов, удерживающий место, другого места не ждёт: иначе предел давал бы
 * взаимную блокировку.
 */
export interface BackendSlots {
  /**
   * Дождаться места бэкенда, исполнить вызов и освободить место при любом его
   * исходе — успехе, отказе, таймауте и отмене одинаково.
   *
   * `wait` делает само ожидание места отменяемым: сигнал, взведённый раньше,
   * чем место досталось, снимает вызов с очереди, и вместо `call` отдаётся
   * `wait.canceled()` — процесса, который пришлось бы тут же убивать, не
   * заводится вовсе. Без `wait` очередь ждёт до конца, как прежде.
   */
  run<T>(backend: string, call: () => Promise<T>, wait?: SlotWait<T>): Promise<T>;
  /** Число идущих сейчас вызовов бэкенда — для проверок и разбора. */
  active(backend: string): number;
}

export interface SlotWait<T> {
  readonly signal: AbortSignal | undefined;
  /** Исход вызова, до которого очередь не дошла из-за отмены. */
  readonly canceled: () => T;
}

interface Counter {
  active: number;
  /** Ожидающие места, в порядке обращения: очередь без приоритетов. */
  readonly waiting: (() => void)[];
}

export function createBackendSlots(limitFor: (backend: string) => number): BackendSlots {
  const counters = new Map<string, Counter>();

  const counterOf = (backend: string): Counter => {
    const existing = counters.get(backend);
    if (existing !== undefined) return existing;
    const created: Counter = { active: 0, waiting: [] };
    counters.set(backend, created);
    return created;
  };

  /**
   * Встать в очередь. `true` — место передано ожидающему (и уже числится за
   * ним в `active`), `false` — ожидание снято отменой.
   */
  const queue = (counter: Counter, signal: AbortSignal | undefined): Promise<boolean> =>
    new Promise<boolean>((resolve) => {
      if (signal?.aborted === true) {
        resolve(false);
        return;
      }
      const grant = (): void => {
        signal?.removeEventListener('abort', onAbort);
        resolve(true);
      };
      const onAbort = (): void => {
        const index = counter.waiting.indexOf(grant);
        if (index !== -1) counter.waiting.splice(index, 1);
        resolve(false);
      };
      counter.waiting.push(grant);
      signal?.addEventListener('abort', onAbort, { once: true });
    });

  return {
    async run<T>(backend: string, call: () => Promise<T>, wait?: SlotWait<T>): Promise<T> {
      // Предел меньше единицы означал бы вызов, которому места не будет
      // никогда: прогресс важнее буквального прочтения настройки.
      const limit = Math.max(1, Math.floor(limitFor(backend)));
      const counter = counterOf(backend);

      if (counter.active >= limit) {
        const granted = await queue(counter, wait?.signal);
        // Снять ожидание способна только отмена, а она приходит через `wait`.
        if (!granted && wait !== undefined) return wait.canceled();
      } else {
        counter.active += 1;
      }

      try {
        return await call();
      } finally {
        // Место передаётся первому в очереди, а не объявляется свободным:
        // счётчик при передаче не уменьшается, и между освобождением и
        // пробуждением ожидающего место не успеет занять вызов, пришедший
        // позже. Свободным оно становится, только когда ждать некому.
        const next = counter.waiting.shift();
        if (next === undefined) counter.active -= 1;
        else next();
      }
    },
    active(backend) {
      return counters.get(backend)?.active ?? 0;
    },
  };
}
