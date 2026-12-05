import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  attentionEvents,
  attentionSummary,
  createAttentionLedger,
  documentTitle,
  faviconBadge,
  pendingProposals,
  waitingDecisions,
} from '../src/attention';
import { parseThemePreference, THEME_PREFERENCES } from '../src/theme';
import type { AwaitingDecision, Overview, ProposalsStreamEvent, RunOverview } from '../src/api';

/**
 * «Тебя ждут» (`ui-dashboard`, «Сигналы внимания»): счётчики, заголовок
 * вкладки, метка значка и события для уведомлений рабочего стола — чистые
 * функции над обзором, без DOM и без Notification API.
 */

const BASE = { abandoned: false, swept: false, filesGone: false, unreadable: false } as const;

function wait(id: string, since: string, prompt?: string): AwaitingDecision {
  return { wait_id: id, job: 'gate', step: 'approve', outcomes: {}, since, ...(prompt === undefined ? {} : { prompt }) };
}

function run(fields: Partial<RunOverview> & Pick<RunOverview, 'runId'>): RunOverview {
  return { shortId: fields.runId, pipeline: 'deploy', running: false, ...BASE, ...fields };
}

function overview(...runs: RunOverview[]): Overview {
  return { generatedAt: '2026-10-31T12:00:00Z', projects: [{ key: 'k', path: '/work/shop', runs }] };
}

describe('attention: счётчики', () => {
  it('ожидания решения собраны со всех проектов, дольше всех ждущее первым', () => {
    const found = waitingDecisions({
      generatedAt: '',
      projects: [
        { key: 'a', path: '/work/shop', runs: [run({ runId: 'r1', running: true, awaiting: [wait('w1', '2026-10-31T11:00:00Z', 'Ship?')] })] },
        { key: 'b', runs: [run({ runId: 'r2', running: true, awaiting: [wait('w2', '2026-10-31T10:00:00Z')] })] },
      ],
    });
    assert.deepEqual(found.map((entry) => [entry.waitId, entry.projectName, entry.prompt]), [
      ['w2', 'b', undefined],
      ['w1', 'shop', 'Ship?'],
    ]);
    assert.deepEqual(waitingDecisions(undefined), []);
  });

  it('предложения считаются только ждущие решения', () => {
    const record = (id: string, state: 'pending' | 'accepted'): ProposalsStreamEvent['projects'][number]['records'][number] =>
      ({ id, target: 't', action: 'create', origin: {}, baseFingerprint: null, state, createdAt: '2026-10-31T12:00:00Z' });
    const proposals: ProposalsStreamEvent = {
      projects: [{ projectKey: 'a', records: [record('p1', 'pending'), record('p2', 'accepted')], invalid: [] }],
    };
    assert.equal(pendingProposals(proposals), 1);
    assert.equal(pendingProposals(undefined), 0);
    assert.deepEqual(attentionSummary(overview(run({ runId: 'r1', running: true, awaiting: [wait('w1', '2026-10-31T11:00:00Z')] })), proposals), {
      decisions: 1,
      proposals: 1,
    });
  });
});

describe('attention: вкладка браузера', () => {
  it('заголовок начинается со счётчика ждущих решений и называет экран', () => {
    assert.equal(documentTitle('Runs', 2), '(2) Needs input — Runs — burnex');
    assert.equal(documentTitle('Runs', 0), 'Runs — burnex');
    assert.equal(documentTitle(undefined, 1), '(1) Needs input — burnex');
    assert.equal(documentTitle(undefined, 0), 'burnex');
    assert.equal(documentTitle('burnex', 0), 'burnex');
  });

  it('метка значка: пусто без ожиданий, число до девяти, дальше 9+', () => {
    assert.equal(faviconBadge(0), '');
    assert.equal(faviconBadge(1), '1');
    assert.equal(faviconBadge(9), '9');
    assert.equal(faviconBadge(12), '9+');
  });
});

describe('attention: события для уведомлений', () => {
  it('первый обзор событий не даёт: страница не пересказывает прошлое', () => {
    const first = overview(run({ runId: 'r1', running: true, awaiting: [wait('w1', '2026-10-31T11:00:00Z')] }), run({ runId: 'r2', status: 'failed' }));
    assert.deepEqual(attentionEvents(undefined, first), []);
    assert.deepEqual(attentionEvents(first, undefined), []);
  });

  it('новое ожидание решения — событие с вопросом и адресом прогона', () => {
    const before = overview(run({ runId: 'r1', running: true }));
    const after = overview(run({ runId: 'r1', running: true, awaiting: [wait('w1', '2026-10-31T11:00:00Z', 'Apply the plan?')] }));
    assert.deepEqual(attentionEvents(before, after), [
      { kind: 'decision', key: 'decision:k/r1:w1', projectKey: 'k', runId: 'r1', title: 'Needs your input', body: 'deploy · shop: Apply the plan?' },
    ]);
    // Тот же обзор ещё раз — ожидание уже известно, события нет.
    assert.deepEqual(attentionEvents(after, after), []);
  });

  it('прогон, появившийся уже ждущим, — тоже событие', () => {
    const after = overview(run({ runId: 'r9', running: true, awaiting: [wait('w1', '2026-10-31T11:00:00Z')] }));
    const events = attentionEvents(overview(), after);
    assert.equal(events.length, 1);
    assert.equal(events[0]?.body, 'deploy · shop is waiting at approve');
  });

  it('отказ и завершение — события только у прогона, который прежний обзор видел идущим', () => {
    const before = overview(run({ runId: 'r1', running: true }), run({ runId: 'r2', running: true }), run({ runId: 'r3', running: true }));
    const after = overview(
      run({ runId: 'r1', status: 'failed', failure: { job: 'tests', step: 'unit' } }),
      run({ runId: 'r2', status: 'success' }),
      run({ runId: 'r3', status: 'budget_exceeded' }),
      run({ runId: 'r4', status: 'failed' }),
    );
    assert.deepEqual(
      attentionEvents(before, after).map((event) => [event.kind, event.key, event.title, event.body]),
      [
        ['failed', 'failed:k/r1', 'Run failed', 'deploy · shop at unit'],
        ['finished', 'finished:k/r2', 'Run finished', 'deploy · shop'],
        ['failed', 'failed:k/r3', 'Run stopped: budget exceeded', 'deploy · shop'],
      ],
    );
  });

  it('память о сказанном пропускает событие с тем же ключом один раз', () => {
    const before = overview(run({ runId: 'r1', running: true }));
    const after = overview(run({ runId: 'r1', status: 'failed' }));
    const ledger = createAttentionLedger();
    assert.equal(ledger.fresh(attentionEvents(before, after)).length, 1);
    // Поток начался заново после обрыва и принёс тот же переход ещё раз.
    assert.deepEqual(ledger.fresh(attentionEvents(before, after)), []);
  });
});

describe('theme: выбор человека', () => {
  it('сохранённое значение читается строго: всё, кроме light и dark, — системная тема', () => {
    assert.deepEqual(THEME_PREFERENCES, ['system', 'light', 'dark']);
    assert.equal(parseThemePreference('light'), 'light');
    assert.equal(parseThemePreference('dark'), 'dark');
    assert.equal(parseThemePreference('system'), 'system');
    assert.equal(parseThemePreference(null), 'system');
    assert.equal(parseThemePreference('sepia'), 'system');
  });
});
