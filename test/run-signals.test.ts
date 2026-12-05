import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { cancelOnSignals } from '../src/parts/pipeline/run/signals.js';

/**
 * Первый сигнал и снятие слушателей проверяются в процессе теста; повторный
 * сигнал завершает процесс и потому проверяется на настоящем процессе
 * прогона — `run-liveness.test.ts`.
 */
describe('cancelOnSignals: сигналы завершения на время прогона', () => {
  const SIGNALS = ['SIGINT', 'SIGTERM', 'SIGHUP'] as const;
  const counts = (): number[] => SIGNALS.map((signal) => process.listenerCount(signal));

  it('первый сигнал любого из трёх видов отменяет прогон', () => {
    for (const signal of SIGNALS) {
      const controller = new AbortController();
      const release = cancelOnSignals(controller);
      try {
        process.emit(signal, signal);
        assert.equal(controller.signal.aborted, true, `${signal} обязан отменить прогон`);
      } finally {
        release();
      }
    }
  });

  it('снятие убирает слушателей всех сигналов', () => {
    const before = counts();
    const release = cancelOnSignals(new AbortController());
    assert.deepEqual(counts(), before.map((count) => count + 1));

    release();

    assert.deepEqual(counts(), before);
  });
});
