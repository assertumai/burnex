import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { budgetScopeLabel, failureWords, isEngineProse, runFailureWords, runListFailureText, stepFailureWords } from '../src/failureCause';
import { snapshot, step } from './support/run';

/**
 * Слова отказа (`ui-dashboard`, «Причина отказа — английским заголовком»):
 * заголовок выводится из закрытых перечней движка, русский текст движка
 * остаётся подробностью под раскрытием (`engine`), а не английской строкой.
 */

describe('слова отказа: заголовок из проверки и причины', () => {
  it('код возврата называется числом, ожидаемый ненулевой — тоже', () => {
    assert.deepEqual(failureWords({ check: { predicate: 'exit_code', actual: 2, expected: 0 }, reason: 'код возврата 2' }), {
      headline: 'Exited with code 2',
      engine: 'код возврата 2',
    });
    assert.equal(failureWords({ check: { predicate: 'exit_code', actual: 1, expected: 3 } }).headline, 'Exited with code 1, expected 3');
  });

  it('имя проверки точнее общей причины', () => {
    assert.equal(failureWords({ cause: 'expect_failed', check: { predicate: 'file_exists' } }).headline, 'An expected file is missing');
    assert.equal(failureWords({ cause: 'timeout' }).headline, 'Timed out');
    assert.equal(failureWords({ cause: 'backend_rate_limited' }).headline, 'The agent hit its rate limit');
  });

  it('незнакомая русская причина заголовком не становится; английская — становится', () => {
    assert.deepEqual(failureWords({ reason: 'что-то сломалось' }), { headline: 'Failed', engine: 'что-то сломалось' });
    assert.deepEqual(failureWords({ reason: 'disk full' }), { headline: 'disk full' });
    assert.deepEqual(failureWords({}), { headline: 'Failed' });
  });

  it('текст движка узнаётся по кириллице', () => {
    assert.equal(isEngineProse('код возврата 2 вместо 0'), true);
    assert.equal(isEngineProse('exit code 2'), false);
    assert.equal(isEngineProse(undefined), false);
  });
});

describe('слова отказа: прогон и шаг', () => {
  it('оборванный прогон назван оборванным и объяснён', () => {
    const words = runFailureWords(snapshot({ failure: { kind: 'interrupted', job: 'build' } }));
    assert.equal(words?.headline, 'Interrupted — the engine process stopped');
    assert.match(words?.detail ?? '', /while build was running/);
  });

  it('превышение бюджета называет величины, текст движка — подробностью', () => {
    const run = snapshot({
      failure: { kind: 'budget', job: 'build', step: 'test', reason: 'превышен бюджет' },
      budget: {
        tokensUsed: 120_000,
        wallclockMs: 0,
        asOf: '2026-01-01T00:00:00.000Z',
        ticking: false,
        exceeded: { scope: 'пайплайн', dimension: 'tokens', used: 120_000, limit: 100_000, job: 'build', step: 'test' },
      },
    });
    const words = runFailureWords(run);
    assert.match(words?.headline ?? '', /^The tokens limit of the pipeline was reached: .*120.* of .*100/);
    assert.equal(words?.engine, 'превышен бюджет');
    assert.equal(words?.detail, undefined);
  });

  it('обычный отказ — по причине и проверке из снимка', () => {
    const run = snapshot({
      failure: { kind: 'failed', job: 'a', step: 'b', cause: 'expect_failed', check: { predicate: 'exit_code', actual: 2 }, reason: 'код 2' },
    });
    assert.deepEqual(runFailureWords(run), { headline: 'Exited with code 2', engine: 'код 2' });
    assert.equal(runFailureWords(snapshot()), undefined);
  });

  it('у шага — только у упавшего', () => {
    assert.equal(stepFailureWords(step('a', { status: 'success' })), undefined);
    assert.equal(stepFailureWords(step('a', { status: 'failed', cause: 'timeout', reason: 'таймаут' }))?.headline, 'Timed out');
  });

  it('область потолка из журнала названа по-английски', () => {
    assert.equal(budgetScopeLabel('пайплайн'), 'the pipeline');
    assert.equal(budgetScopeLabel('работа build'), 'job build');
    assert.equal(budgetScopeLabel('цикл review'), 'loop review');
    assert.equal(budgetScopeLabel('something else'), 'something else');
  });
});

describe('слова отказа: строка списка', () => {
  it('отказ — английским заголовком без текста движка, обрыв — обрывом', () => {
    assert.equal(
      runListFailureText({ status: 'failed', failure: { reason: 'код возврата 2 вместо 0', check: { predicate: 'exit_code', actual: 2, expected: 0 } } }),
      'Exited with code 2',
    );
    assert.equal(
      runListFailureText({ status: 'failed', interrupted: true, failure: { reason: 'runner завершился без терминальной записи' } }),
      'Interrupted — the engine process stopped',
    );
    assert.equal(runListFailureText({ status: 'budget_exceeded', failure: { reason: 'превышен бюджет' } }), 'Budget exceeded');
    // Ни перечня, ни английского текста — строка молчит, а не выдумывает причину.
    assert.equal(runListFailureText({ status: 'failed', failure: { reason: 'что-то сломалось' } }), undefined);
    assert.equal(runListFailureText({ status: 'failed', failure: { cause: 'timeout' } }), 'Timed out');
  });
});
