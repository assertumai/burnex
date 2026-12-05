import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { parseCron, type CronMask } from '../src/parts/pipeline/domain/trigger/cron.js';
import { dueMoment, type DueInput } from '../src/parts/ui/triggers/due.js';

/**
 * Окно догона (`schedule-catchup-and-keep-awake`): какой момент записи
 * рассматривается на обороте. Функция чистая — часы и «последний
 * рассмотренный» подаются параметрами, сна нет.
 */

function mask(expression: string): CronMask {
  const parsed = parseCron(expression);
  assert.ok(parsed.ok, expression);
  return parsed.mask;
}

const HOUR = 3_600_000;
const at = (iso: string): number => Date.parse(iso);

function due(overrides: Partial<DueInput> & Pick<DueInput, 'now'>): ReturnType<typeof dueMoment> {
  return dueMoment({ mask: mask('0 3 * * *'), timezone: 'UTC', considered: undefined, windowMs: 2 * HOUR, ...overrides });
}

describe('schedule-catchup: момент вовремя', () => {
  it('момент текущей минуты запускается без пометки догона', () => {
    const outcome = due({ considered: at('2026-11-02T02:59:01Z'), now: at('2026-11-02T03:00:01Z') });
    assert.deepEqual(outcome, { kind: 'due', moment: at('2026-11-02T03:00:00Z'), catchup: false, considered: at('2026-11-02T03:00:00Z') });
  });

  it('до момента — ничего, рубеж сдвигается на «сейчас»', () => {
    const outcome = due({ considered: at('2026-11-02T01:00:00Z'), now: at('2026-11-02T02:30:00Z') });
    assert.deepEqual(outcome, { kind: 'none', considered: at('2026-11-02T02:30:00Z') });
  });

  it('повторный оборот после запуска момент не повторяет', () => {
    const outcome = due({ considered: at('2026-11-02T03:00:00Z'), now: at('2026-11-02T03:10:00Z') });
    assert.equal(outcome.kind, 'none');
  });
});

describe('schedule-catchup: проспанный момент', () => {
  it('машина спала с 2:00 до 4:30 — в 4:30 один прогон по моменту 3:00, догоном', () => {
    const outcome = due({ considered: at('2026-11-02T02:00:00Z'), now: at('2026-11-02T04:30:00Z') });
    assert.deepEqual(outcome, { kind: 'due', moment: at('2026-11-02T03:00:00Z'), catchup: true, considered: at('2026-11-02T03:00:00Z') });
  });

  it('сутки простоя ежечасного расписания — один момент (последний), остальные поглощены', () => {
    const outcome = dueMoment({
      mask: mask('0 * * * *'),
      timezone: 'UTC',
      considered: at('2026-11-01T12:20:00Z'),
      now: at('2026-11-02T12:20:00Z'),
      windowMs: 2 * HOUR,
    });
    assert.equal(outcome.kind, 'due');
    if (outcome.kind !== 'due') return;
    assert.equal(outcome.moment, at('2026-11-02T12:00:00Z'));
    assert.equal(outcome.catchup, true);
    assert.equal(outcome.absorbedSince, at('2026-11-01T13:00:00Z'));
  });

  it('момент старше окна поглощается без запуска', () => {
    const outcome = due({ considered: at('2026-11-02T02:00:00Z'), now: at('2026-11-02T09:00:00Z') });
    assert.deepEqual(outcome, { kind: 'missed', moment: at('2026-11-02T03:00:00Z'), considered: at('2026-11-02T09:00:00Z') });
  });

  it('окно 0 — момент прошлой минуты поглощается', () => {
    const outcome = due({ considered: at('2026-11-02T02:00:00Z'), now: at('2026-11-02T03:01:05Z'), windowMs: 0 });
    assert.equal(outcome.kind, 'missed');
  });

  it('окно 0 — момент текущей минуты запускается', () => {
    const outcome = due({ considered: at('2026-11-02T02:00:00Z'), now: at('2026-11-02T03:00:40Z'), windowMs: 0 });
    assert.equal(outcome.kind, 'due');
  });
});

describe('schedule-catchup: история', () => {
  it('впервые увиденное расписание не догоняется: рассмотрено по «сейчас»', () => {
    const outcome = due({ considered: undefined, now: at('2026-11-02T03:30:00Z') });
    assert.deepEqual(outcome, { kind: 'none', considered: at('2026-11-02T03:30:00Z') });
  });

  it('время выключенного сервиса не догоняется: отсчёт от мига включения', () => {
    const outcome = due({
      considered: at('2026-11-01T00:00:00Z'),
      floor: at('2026-11-02T03:30:00Z'),
      now: at('2026-11-02T03:31:01Z'),
    });
    assert.equal(outcome.kind, 'none');
  });

  it('несуществующий в поясе момент (переход на летнее время) не наступает', () => {
    // 29 марта 2026, Европа/Берлин: 02:00 → 03:00, минуты 2:30 нет.
    const outcome = dueMoment({
      mask: mask('30 2 * * *'),
      timezone: 'Europe/Berlin',
      considered: at('2026-03-28T23:00:00Z'),
      now: at('2026-03-29T02:00:00Z'),
      windowMs: 2 * HOUR,
    });
    assert.equal(outcome.kind, 'none');
  });
});
