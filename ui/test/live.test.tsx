import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { Context } from 'cordis';

import { LiveService, OFFLINE_AFTER_FAILURES, RECONNECT_DELAYS_MS, reconnectDelay, type LiveClock } from '../src/services/live';
import { fakeEventSources as fakeFactory } from './support/live';
import type { Overview } from '../src/api';

/**
 * Сервис `live` на подставном источнике событий (design.md
 * `cordis-kernel-browser`, Решение 10): события доходят до данных, смена
 * наблюдаемого адреса не плодит подписок, снятие области закрывает источник.
 * Сам подставной источник — в `ui/test/support/live.ts`: им пользуются и
 * тесты ядра, которое заводит `live` наравне с реестром слотов.
 */

const SAMPLE_OVERVIEW = { projects: [] } as unknown as Overview;

/** Часы под управлением теста: таймеры срабатывают только по `advance`. */
function fakeClock(): LiveClock & { advance(ms: number): void; readonly pending: number } {
  let now = 1_000_000;
  let seq = 0;
  const timers = new Map<number, { readonly at: number; readonly callback: () => void }>();
  return {
    now: () => now,
    setTimeout(callback, ms) {
      seq += 1;
      timers.set(seq, { at: now + ms, callback });
      return seq;
    },
    clearTimeout(handle) {
      timers.delete(handle as number);
    },
    advance(ms) {
      now += ms;
      for (const [id, timer] of [...timers]) {
        if (timer.at > now) continue;
        timers.delete(id);
        timer.callback();
      }
    },
    get pending() {
      return timers.size;
    },
  };
}

describe('live: события доходят до данных', () => {
  it('overview, backlog, widgets, run — каждое своим полем; состояние переходит в live', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    new LiveService(ctx, factory);

    sources[0]!.emit('overview', SAMPLE_OVERVIEW);
    assert.deepEqual(ctx.live.get().overview, SAMPLE_OVERVIEW);
    assert.equal(ctx.live.get().state, 'live');

    sources[0]!.emit('run', { status: 'running' });
    assert.deepEqual(ctx.live.get().snapshot, { status: 'running' });
  });

  it('build несёт отпечаток страницы демона; переподключение к новой сборке его меняет', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    new LiveService(ctx, factory);
    assert.equal(ctx.live.get().build, undefined);

    sources[0]!.emit('build', { build: 'aaaa' });
    assert.equal(ctx.live.get().build, 'aaaa');
    sources[0]!.emit('build', { build: 'bbbb' });
    assert.equal(ctx.live.get().build, 'bbbb');
  });

  it('подписчики уведомляются при изменении данных', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    new LiveService(ctx, factory);

    let notified = 0;
    ctx.live.subscribe(() => {
      notified++;
    });
    sources[0]!.emit('overview', SAMPLE_OVERVIEW);
    assert.equal(notified, 1);
  });
});

describe('live: смена наблюдаемого адреса', () => {
  it('не плодит подписок — закрывает прежнюю, открывает ровно одну новую', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    new LiveService(ctx, factory);

    ctx.live.follow('proj/run-1');
    assert.equal(sources.length, 2);
    assert.equal(sources[0]!.closed, true);
    assert.match(sources[1]!.url, /run=proj%2Frun-1/);
    assert.equal(sources[1]!.closed, false);

    // Повторный `follow` тем же адресом не пересоздаёт подписку.
    ctx.live.follow('proj/run-1');
    assert.equal(sources.length, 2);
    assert.equal(sources[1]!.closed, false);
  });

  it('следит за новым адресом', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    new LiveService(ctx, factory);

    ctx.live.follow('proj/run-1');
    ctx.live.follow('proj/run-2');
    assert.equal(sources.length, 3);
    assert.equal(sources[1]!.closed, true);
    assert.match(sources[2]!.url, /run=proj%2Frun-2/);
  });

  it('сбрасывает снимок прогона и переходит в connecting — обзор и очередь переживают смену', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    new LiveService(ctx, factory);

    sources[0]!.emit('overview', SAMPLE_OVERVIEW);
    sources[0]!.emit('run', { status: 'running' });
    assert.notEqual(ctx.live.get().snapshot, undefined);

    ctx.live.follow('proj/run-1');
    assert.equal(ctx.live.get().snapshot, undefined);
    assert.equal(ctx.live.get().state, 'connecting');
    assert.deepEqual(ctx.live.get().overview, SAMPLE_OVERVIEW);
  });
});

describe('live: время жизни подписки', () => {
  it('снятие области закрывает источник', async () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();

    const fiber = await ctx.plugin({
      name: 'holder',
      apply(inner) {
        new LiveService(inner, factory);
      },
    });
    assert.equal(sources[0]!.closed, false);

    await fiber.dispose();
    assert.equal(sources[0]!.closed, true);
  });
});

describe('live: обрыв потока и возврат связи', () => {
  it('паузы между попытками растут и упираются в последнюю', () => {
    assert.deepEqual([1, 2, 3, 4, 5, 6, 7, 40].map(reconnectDelay), [1000, 2000, 4000, 8000, 15000, 30000, 30000, 30000]);
    assert.equal(reconnectDelay(0), RECONNECT_DELAYS_MS[0]);
  });

  it('обрыв закрывает источник, называет состояние «переподключение» и назначает попытку', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    const clock = fakeClock();
    new LiveService(ctx, factory, clock);
    sources[0]!.emit('overview', SAMPLE_OVERVIEW);

    sources[0]!.emit('error', undefined);
    const state = ctx.live.get();
    assert.equal(state.state, 'reconnecting');
    assert.equal(state.failures, 1);
    assert.equal(state.retryAt, clock.now() + 1000);
    assert.equal(sources[0]!.closed, true);
    assert.equal(sources.length, 1, 'новый источник открывается только по истечении паузы');
    // Показанное не теряется: человек видит прежние данные и знает, что они могли устареть.
    assert.deepEqual(state.overview, SAMPLE_OVERVIEW);

    clock.advance(1000);
    assert.equal(sources.length, 2);
    assert.equal(ctx.live.get().state, 'reconnecting');
    assert.equal(ctx.live.get().retryAt, undefined);
  });

  it('после нескольких отказов подряд состояние — «нет связи», а попытки продолжаются', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    const clock = fakeClock();
    new LiveService(ctx, factory, clock);

    for (let failure = 1; failure <= OFFLINE_AFTER_FAILURES; failure += 1) {
      sources.at(-1)!.emit('error', undefined);
      assert.equal(ctx.live.get().state, failure < OFFLINE_AFTER_FAILURES ? 'reconnecting' : 'offline');
      clock.advance(reconnectDelay(failure));
    }
    assert.equal(sources.length, OFFLINE_AFTER_FAILURES + 1);
    assert.equal(ctx.live.get().state, 'offline');
  });

  it('первое же событие нового соединения возвращает «live», обнуляет счёт и обновляет данные', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    const clock = fakeClock();
    new LiveService(ctx, factory, clock);
    sources[0]!.emit('overview', SAMPLE_OVERVIEW);
    sources[0]!.emit('error', undefined);
    clock.advance(1000);

    const fresh = { projects: [], generatedAt: 'later' } as unknown as Overview;
    sources[1]!.emit('overview', fresh);
    const state = ctx.live.get();
    assert.equal(state.state, 'live');
    assert.equal(state.failures, 0);
    assert.equal(state.lastEventAt, clock.now());
    assert.deepEqual(state.overview, fresh);

    // Следующий обрыв снова начинает с короткой паузы.
    sources[1]!.emit('error', undefined);
    assert.equal(ctx.live.get().retryAt, clock.now() + 1000);
  });

  it('retryNow не ждёт паузы и не плодит источников при повторе', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    const clock = fakeClock();
    new LiveService(ctx, factory, clock);
    sources[0]!.emit('error', undefined);

    ctx.live.retryNow();
    assert.equal(sources.length, 2);
    assert.equal(clock.pending, 0, 'назначенная попытка снята');
    ctx.live.retryNow();
    assert.equal(sources.length, 2, 'пока попытка идёт, вторая не открывается');

    clock.advance(60_000);
    assert.equal(sources.length, 2);
  });

  it('retryNow при живой связи ничего не делает', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    new LiveService(ctx, factory, fakeClock());
    sources[0]!.emit('overview', SAMPLE_OVERVIEW);

    ctx.live.retryNow();
    assert.equal(sources.length, 1);
    assert.equal(sources[0]!.closed, false);
  });

  it('событие закрытого источника не воскрешает состояние', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    new LiveService(ctx, factory, fakeClock());
    sources[0]!.emit('error', undefined);

    sources[0]!.emit('overview', SAMPLE_OVERVIEW);
    assert.equal(ctx.live.get().state, 'reconnecting');
    assert.equal(ctx.live.get().overview, undefined);
  });

  it('смена адреса во время паузы снимает попытку и начинает заново', () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    const clock = fakeClock();
    new LiveService(ctx, factory, clock);
    sources[0]!.emit('error', undefined);

    ctx.live.follow('proj/run-1');
    assert.equal(ctx.live.get().state, 'connecting');
    assert.equal(ctx.live.get().failures, 0);
    assert.equal(clock.pending, 0);
    clock.advance(60_000);
    assert.equal(sources.length, 2);
  });

  it('снятие области снимает и назначенную попытку', async () => {
    const ctx = new Context();
    const { factory, sources } = fakeFactory();
    const clock = fakeClock();
    const fiber = await ctx.plugin({
      name: 'holder',
      apply(inner) {
        new LiveService(inner, factory, clock);
      },
    });
    sources[0]!.emit('error', undefined);
    assert.equal(clock.pending, 1);

    await fiber.dispose();
    assert.equal(clock.pending, 0);
    clock.advance(60_000);
    assert.equal(sources.length, 1);
  });
});
