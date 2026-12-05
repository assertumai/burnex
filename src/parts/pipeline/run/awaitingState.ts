import type { AwaitingDecision, DecisionRound } from './journal/schema.js';

/**
 * Ожидания решения, идущие в прогоне прямо сейчас — тот же приём, что
 * `waitState.ts` у `wake_at`: перечень, а не одно поле, потому что работы
 * идут параллельно и два ожидания решения одновременно — законное состояние.
 */
export interface AwaitingState {
  /** Начать ожидание; возвращает снятие именно этой записи. */
  begin(entry: AwaitingDecision): () => void;
  /** Все незавершённые ожидания — то, что уходит в `RunStatus.awaiting`. */
  list(): readonly AwaitingDecision[];
  /** Снять все незавершённые ожидания — при выходе из области прогона. */
  clear(): void;
  /**
   * Запомнить применённое решение шага — следующий круг того же шага (шаг
   * решения внутри цикла) покажет человеку, что он отвечал раньше и почему.
   */
  remember(job: string, step: string, round: DecisionRound): void;
  /** Решения прошлых кругов шага в этом прогоне, старшее первым, не больше `MAX_DECISION_ROUNDS`. */
  rounds(job: string, step: string): readonly DecisionRound[];
}

/** Сколько прошлых кругов несёт запись ожидания: состояние прогона переписывается на каждом шаге. */
export const MAX_DECISION_ROUNDS = 10;

export function createAwaitingState(): AwaitingState {
  const pending = new Map<string, AwaitingDecision>();
  const history = new Map<string, DecisionRound[]>();

  return {
    begin(entry) {
      pending.set(entry.wait_id, entry);
      return () => {
        pending.delete(entry.wait_id);
      };
    },
    list() {
      return [...pending.values()];
    },
    clear() {
      pending.clear();
    },
    remember(job, step, round) {
      const key = `${job}/${step}`;
      const list = [...(history.get(key) ?? []), round];
      history.set(key, list.slice(-MAX_DECISION_ROUNDS));
    },
    rounds(job, step) {
      return history.get(`${job}/${step}`) ?? [];
    },
  };
}
