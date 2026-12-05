import type { HaltCause, RunFailureSnapshot, RunSnapshot, StepSnapshot } from './api';
import { fmtDuration, fmtTokens } from './format';

/**
 * Причина отказа словами витрины. Движок пишет причину по-русски (так принято
 * для его сообщений), а всё, что показывает браузер, — английское: заголовок
 * выводится из закрытых перечней движка — `cause` записи шага и имени
 * непройденной проверки (`expect.json`), — а исходный текст движка остаётся
 * подробностью под ним. Незнакомая причина заголовком не притворяется:
 * заголовком становится сам текст движка.
 *
 * Одно место на все отказы страницы: полоса отказа прогона и строка шага
 * говорят одними словами.
 */

export interface FailureWords {
  /** Что случилось — короткая английская фраза. */
  readonly headline: string;
  /** Подробность по-английски: пояснение витрины либо текст, написанный человеком. Нет — сказать нечего сверх заголовка. */
  readonly detail?: string;
  /**
   * Текст движка как записан — по-русски, как все его сообщения. Витрина
   * английская, и в показе по умолчанию ему места нет: страница прячет его
   * под раскрытие «Engine message» (`EngineMessage`).
   */
  readonly engine?: string;
}

const CYRILLIC = /[\u0400-\u04FF]/;

/** Текст написан движком по-русски, а не витриной: в английском показе он — подробность под раскрытием. */
export function isEngineProse(text: string | undefined): text is string {
  return text !== undefined && CYRILLIC.test(text);
}

/** Текст причины — английской подробностью либо текстом движка, по тому, на каком он языке. */
function reasonPart(reason: string | undefined): Pick<FailureWords, 'detail' | 'engine'> {
  if (reason === undefined || reason.trim() === '') return {};
  return isEngineProse(reason) ? { engine: reason } : { detail: reason };
}

/** Заголовки по `cause` записи шага — закрытый перечень `HaltCauseSchema`. */
const CAUSE_HEADLINE: Readonly<Record<HaltCause, string>> = {
  expect_failed: 'A check did not pass',
  timeout: 'Timed out',
  spawn_failed: 'The command could not be started',
  until_not_met: 'The retry condition was never met',
  loop_exhausted: 'The loop ran out of passes',
  budget_exceeded: 'Budget exceeded',
  canceled: 'Canceled',
  backend_rate_limited: 'The agent hit its rate limit',
  backend_unauthenticated: 'The agent is not signed in',
  backend_unavailable: 'The agent backend is unavailable',
  backend_rejected: 'The agent backend rejected the request',
};

/** Заголовки по имени непройденной проверки — они точнее общего `expect_failed`. */
const CHECK_HEADLINE: Readonly<Record<string, string>> = {
  timeout: 'Timed out',
  canceled: 'Canceled',
  stalled: 'Stalled — the agent stopped producing output',
  backend: 'The agent backend failed',
  spawn_failed: 'The command could not be started',
  file_exists: 'An expected file is missing',
  cmd: 'A check command failed',
  script: 'A check script failed',
  schema: 'The output does not match its schema',
  output_schema: 'The output does not match its schema',
  step_output: 'The step output is invalid',
  params_schema: 'The step parameters are invalid',
  step_kind: 'Unknown step kind',
  judge: 'The judge did not accept the result',
  changed_only: 'Files changed outside the allowed paths',
  knowledge_valid: 'The knowledge entries are invalid',
};

function codeOf(value: unknown): string | undefined {
  if (typeof value === 'number' && Number.isFinite(value)) return String(value);
  if (value === null) return 'none';
  return undefined;
}

/** Код возврата: «Exited with code 2», а при ожидании не нуля — с ожидаемым. */
function exitHeadline(check: NonNullable<RunFailureSnapshot['check']>): string | undefined {
  const actual = codeOf(check.actual);
  if (actual === undefined) return undefined;
  const expected = codeOf(check.expected);
  if (actual === 'none') return 'The process ended without an exit code';
  return expected === undefined || expected === '0'
    ? `Exited with code ${actual}`
    : `Exited with code ${actual}, expected ${expected}`;
}

/** Отказ одного шага или работы: проверка, затем `cause`, затем текст движка. */
export function failureWords(input: {
  readonly cause?: HaltCause | undefined;
  readonly check?: RunFailureSnapshot['check'];
  readonly reason?: string | undefined;
}): FailureWords {
  const { cause, check, reason } = input;
  const detail = reasonPart(reason);
  if (check !== undefined) {
    const headline = check.predicate === 'exit_code' ? exitHeadline(check) : CHECK_HEADLINE[check.predicate];
    if (headline !== undefined) return { headline, ...detail };
  }
  if (cause !== undefined && Object.hasOwn(CAUSE_HEADLINE, cause)) return { headline: CAUSE_HEADLINE[cause], ...detail };
  // Английская причина без перечня — сама заголовок; русская заголовком не становится.
  if (detail.detail !== undefined) return { headline: detail.detail };
  return { headline: 'Failed', ...detail };
}

/**
 * Область потолка по-английски. Движок записывает её в журнал своими словами
 * (`пайплайн`, `работа <id>`, `цикл <id>`); незнакомая область остаётся как
 * записана.
 */
export function budgetScopeLabel(scope: string): string {
  if (scope === 'пайплайн') return 'the pipeline';
  const named = /^(работа|цикл) (.+)$/.exec(scope);
  if (named === null) return scope;
  return `${named[1] === 'работа' ? 'job' : 'loop'} ${named[2]}`;
}

/** Слова полосы отказа прогона: что остановило его, независимо от того, где. */
export function runFailureWords(run: RunSnapshot): FailureWords | undefined {
  const failure = run.failure;
  if (failure === undefined) return undefined;
  switch (failure.kind) {
    case 'interrupted':
      return {
        headline: 'Interrupted — the engine process stopped',
        detail: `Nothing is executing. The run stopped while ${failure.job} was running; resume to continue from there.`,
      };
    case 'rejected':
      return {
        headline: 'Rejected by a person',
        ...(failure.reason === undefined ? {} : { detail: failure.reason }),
      };
    case 'canceled':
      return { headline: 'Canceled', ...reasonPart(failure.reason) };
    case 'budget': {
      const exceeded = run.budget?.exceeded;
      if (exceeded === undefined) return { headline: 'Budget exceeded', ...reasonPart(failure.reason) };
      const fmt = exceeded.dimension === 'tokens' ? fmtTokens : exceeded.dimension === 'wallclock' ? fmtDuration : String;
      const what = exceeded.dimension === 'wallclock' ? 'time' : (exceeded.dimension ?? 'budget');
      const amounts = exceeded.dimension === 'cost' ? '' : `: ${fmt(exceeded.used)} of ${fmt(exceeded.limit)}`;
      return {
        headline: `The ${what} limit of ${budgetScopeLabel(exceeded.scope)} was reached${amounts}`,
        ...reasonPart(failure.reason),
      };
    }
    case 'failed':
      return failureWords({ cause: failure.cause, check: failure.check, reason: failure.reason });
  }
}

/** Слова отказа шага в его карточке — без проверки: её снимок несёт только для упавшего шага прогона. */
export function stepFailureWords(step: StepSnapshot, check?: RunFailureSnapshot['check']): FailureWords | undefined {
  if (step.status !== 'failed' && step.status !== 'budget_exceeded') return undefined;
  return failureWords({ cause: step.cause, check, reason: step.reason });
}

/**
 * Одна строка отказа для списка (главная, список прогонов): английский
 * заголовок по перечням движка, без текста движка — его читают на странице
 * прогона. Оборванный прогон называется обрывом, а не отказом.
 */
export function runListFailureText(run: {
  readonly status?: string;
  readonly interrupted?: true;
  readonly abandoned?: boolean;
  readonly failure?: { readonly reason?: string; readonly cause?: HaltCause; readonly check?: RunFailureSnapshot['check'] };
}): string | undefined {
  if (run.interrupted === true || run.abandoned === true) return 'Interrupted — the engine process stopped';
  if (run.status === 'budget_exceeded') return 'Budget exceeded';
  if (run.failure === undefined) return undefined;
  const words = failureWords(run.failure);
  return words.headline === 'Failed' && words.engine !== undefined ? undefined : words.headline;
}
