import { createHash } from 'node:crypto';
import { relative, sep } from 'node:path';

import { BurnexError } from '../../../kernel/errors.js';
import { mediaTypeOf } from '../../../kernel/fs/mediaType.js';
import type { AwaitingDecision, DecisionChoice, DecisionEffect, DecisionRecord, DecisionRound, EvidenceItem } from './journal/schema.js';
import type { Pipeline } from '../document/model.js';
import type { StepKindDecisionChoice, StepKindDecisionResult, StepKindEvidence } from '../contract.js';
import { describeWidening, resolveOfferedRestart, restartAddressIndex } from './restartPoint.js';

/**
 * Чистая часть решения человека (`user-decision-steps`, design.md решение 5):
 * идентификатор ожидания, проверка предложенного исхода по объявленному
 * ожиданию и тексты отказов. Общая для движка (`decisionWait.ts`), команды
 * (`cli/commands/decide.ts`) и демона (`ui/screens/decisions`) — три места
 * согласны в том, что решение допустимо, потому что здесь ровно одна функция,
 * а не три её копии.
 *
 * Модуль не зависит ни от раннера, ни от демона, ни от CLI: только от формы
 * записей журнала.
 */

/** Составляющие идентификатора ожидания. */
export interface WaitIdentity {
  readonly job: string;
  readonly step: string;
  /** Номер попытки — тот же цикл `runAttempts`, что и у прочих шагов. */
  readonly attempt: number;
  /** Итерация цикла `until`, если работа его объявляет. */
  readonly iteration?: number;
  /** Момент начала этого ожидания, ISO 8601. */
  readonly since: string;
}

/**
 * Идентификатор ожидания: решение принадлежит **ожиданию**, не шагу
 * (design.md, решение 5) — шаг внутри `until` спрашивает человека на каждой
 * итерации, и решение прошлой не смеет закрыть следующую; та же попытка,
 * начатая заново при возобновлении прогона, начинает ожидание с новым `since`
 * и потому получает новый идентификатор.
 */
export function computeWaitId(identity: WaitIdentity): string {
  return createHash('sha256')
    .update(
      JSON.stringify({
        job: identity.job,
        step: identity.step,
        attempt: identity.attempt,
        iteration: identity.iteration ?? null,
        since: identity.since,
      }),
    )
    .digest('hex')
    .slice(0, 16);
}

/** Решение, предложенное человеком, — до проверки по объявленному ожиданию. */
export interface ProposedDecision {
  readonly outcome: string;
  readonly reason?: string;
  readonly restartFrom?: string;
  /** `id` выбранного варианта (`decision.choices`). */
  readonly choice?: string;
}

/** Решение, прошедшее проверку: исход и его эффект из закрытого набора. */
export interface ValidatedDecision {
  readonly outcome: string;
  readonly effect: DecisionEffect;
  readonly reason?: string;
  /** Действующая точка перезапуска — та, с которой возобновление встанет. */
  readonly restartFrom?: string;
  /** Адрес, названный человеком, когда действующая точка шире него. */
  readonly restartRequested?: string;
  /** Почему точка шире названной — словами для журнала и терминала. */
  readonly restartNote?: string;
  readonly choice?: string;
}

/**
 * Выбрать ожидание, к которому относится решение: по имени шага, если оно
 * названо, иначе — единственное, если оно ровно одно.
 *
 * Голое имя шага (`gate` вместо `build/gate`) допустимо, пока оно
 * однозначно: шаг с тем же именем в двух параллельных работах — законный
 * пайплайн, и молча решить за первую из них значило бы принять решение не за
 * тот шаг. Неоднозначность отвергается тем же перечнем, что и ожидания без
 * названного шага.
 */
export function selectAwaiting(
  awaiting: readonly AwaitingDecision[],
  step?: string,
): AwaitingDecision {
  if (awaiting.length === 0) {
    throw new BurnexError('Прогон не ждёт решения', {
      hint: 'burnex status покажет, идёт ли прогон и чего он ждёт',
    });
  }

  if (step !== undefined) {
    // Полный адрес `работа/шаг` сильнее голого имени: он назван однозначно, и
    // одноимённый шаг соседней работы его не оспаривает.
    const exact = awaiting.find((item) => `${item.job}/${item.step}` === step);
    if (exact !== undefined) return exact;

    const byName = awaiting.filter((item) => item.step === step);
    if (byName.length === 0) {
      throw new BurnexError(`Прогон не ждёт решения на шаге ${step}`, {
        hint: `Ожидающие шаги: ${listSteps(awaiting)}`,
      });
    }
    if (byName.length > 1) {
      throw new BurnexError(`Шаг ${step} ждёт решения в нескольких работах — назовите работа/шаг`, {
        hint: `Ожидающие шаги: ${listSteps(byName)}`,
      });
    }
    return byName[0] as AwaitingDecision;
  }

  if (awaiting.length > 1) {
    throw new BurnexError('Прогон ждёт решения на нескольких шагах — укажите --step', {
      hint: `Ожидающие шаги: ${listSteps(awaiting)}`,
    });
  }

  return awaiting[0] as AwaitingDecision;
}

function listSteps(awaiting: readonly AwaitingDecision[]): string {
  return awaiting.map((item) => `${item.job}/${item.step}`).join(', ');
}

/**
 * Проверить предложенное решение по объявленному ожиданию: исход — из
 * перечня, `reject` требует причины, `restart` — названного шага. Точка
 * перезапуска разрешается в ту, с которой возобновление действительно встанет
 * (`run/restartPoint.ts`): шаг работы с общим диалогом агента — в начало
 * работы, участник цикла — в его точку входа. Точка, с которой встать нельзя,
 * — отказ здесь, пока ожидание открыто, а не отмена прогона после него.
 *
 * `knownSteps` — адреса пайплайна с их действующей точкой
 * (`pipelineStepAddresses`; голый перечень адресов тоже принимается и точку не
 * расширяет). Перечень `restart_targets`, записанный ожиданием, сильнее него:
 * предложенное человеку и есть допустимое. Без того и другого (лёгкая проверка
 * демона на ожидании прежней формы) существование шага не проверяется —
 * только то, что он назван.
 */
export function validateDecision(
  awaiting: AwaitingDecision,
  proposed: ProposedDecision,
  knownSteps?: ReadonlySet<string> | ReadonlyMap<string, string>,
): ValidatedDecision {
  const spec = awaiting.outcomes[proposed.outcome];
  if (spec === undefined) {
    throw new BurnexError(`Исход ${proposed.outcome} не входит в перечень ожидания`, {
      hint: `Допустимы: ${Object.keys(awaiting.outcomes).join(', ')}`,
    });
  }

  if (spec.effect === 'reject' && (proposed.reason === undefined || proposed.reason.trim() === '')) {
    throw new BurnexError('Отклонение требует причины', { hint: 'Укажите --reason «почему»' });
  }

  let restart: Pick<ValidatedDecision, 'restartFrom' | 'restartRequested' | 'restartNote'> = {};
  if (spec.effect === 'restart') {
    if (proposed.restartFrom === undefined) {
      throw new BurnexError('Перезапуск требует шага, с которого продолжить', {
        hint: `Укажите --from job[/step]${offeredHint(awaiting)}`,
      });
    }
    restart = resolveRestart(awaiting, proposed.restartFrom, knownSteps);
  }

  const choice = validateChoice(awaiting, spec.effect, proposed);

  return {
    outcome: proposed.outcome,
    effect: spec.effect,
    ...(proposed.reason === undefined ? {} : { reason: proposed.reason }),
    ...restart,
    ...(choice === undefined ? {} : { choice }),
  };
}

/**
 * Выбор варианта (`decision.choices`): исход с эффектом `continue` у
 * ожидания с вариантами принимается только с одним из предложенных `id` —
 * прогон, пошедший дальше без выбора, продолжил бы неизвестно что. У
 * `reject` и `restart` выбор необязателен, но названный проверяется так же:
 * в запись решения не попадает вариант, которого человеку не предлагали.
 */
function validateChoice(
  awaiting: AwaitingDecision,
  effect: DecisionEffect,
  proposed: ProposedDecision,
): string | undefined {
  const choices = awaiting.choices;
  if (choices === undefined) {
    if (proposed.choice === undefined) return undefined;
    throw new BurnexError('Ожидание не предлагает вариантов выбора', { hint: 'Уберите --choice' });
  }
  const offered = `Варианты: ${choices.map((choice) => choice.id).join(', ')}`;
  if (proposed.choice === undefined) {
    if (effect !== 'continue') return undefined;
    throw new BurnexError(`Исход ${proposed.outcome} требует выбрать вариант`, {
      hint: `Укажите --choice <id>. ${offered}`,
    });
  }
  if (!choices.some((choice) => choice.id === proposed.choice)) {
    throw new BurnexError(`Варианта ${proposed.choice} нет среди предложенных`, { hint: offered });
  }
  return proposed.choice;
}

function resolveRestart(
  awaiting: AwaitingDecision,
  requested: string,
  knownSteps: ReadonlySet<string> | ReadonlyMap<string, string> | undefined,
): Pick<ValidatedDecision, 'restartFrom' | 'restartRequested' | 'restartNote'> {
  let from = requested;
  if (knownSteps !== undefined) {
    if (!knownSteps.has(requested)) {
      throw new BurnexError(`Шаг ${requested} в прогоне не найден`, {
        hint: awaiting.restart_targets === undefined
          ? `Доступны: ${[...knownSteps.keys()].sort().join(', ')}`
          : `Можно перезапустить с: ${awaiting.restart_targets.map((target) => target.from).join(', ')}`,
      });
    }
    if (knownSteps instanceof Map) from = knownSteps.get(requested) ?? requested;
  }

  const targets = awaiting.restart_targets;
  if (targets !== undefined) {
    const offered = resolveOfferedRestart(targets, from);
    if (offered === undefined) {
      throw new BurnexError(`С ${requested} перезапустить этот прогон нельзя`, {
        hint: `Можно перезапустить с: ${targets.map((target) => target.from).join(', ')}`,
      });
    }
    from = offered.from;
    if (from === requested) return { restartFrom: from };
    const why = offered.why ?? (offered.scope === 'loop' ? 'loop' : undefined);
    return {
      restartFrom: from,
      restartRequested: requested,
      ...(why === undefined ? {} : { restartNote: describeWidening(why, from) }),
    };
  }

  return from === requested ? { restartFrom: from } : { restartFrom: from, restartRequested: requested };
}

function offeredHint(awaiting: AwaitingDecision): string {
  const targets = awaiting.restart_targets;
  return targets === undefined || targets.length === 0 ? '' : `; можно: ${targets.map((target) => target.from).join(', ')}`;
}

/**
 * Адреса, допустимые как точка перезапуска, с их действующей точкой: имя
 * работы либо `работа/шаг` — та же форма, что принимает `--from` команды
 * `resume`. Проверяется здесь, на приёме решения (командой либо движком), а не
 * посреди возобновления.
 */
export function pipelineStepAddresses(pipeline: Pipeline): ReadonlyMap<string, string> {
  return restartAddressIndex(pipeline);
}

/** Результат `request()` в форму записи журнала (snake_case полей файла). */
export function toDecisionRecord(result: StepKindDecisionResult): DecisionRecord {
  return {
    outcome: result.outcome,
    effect: result.effect,
    by: result.by,
    ...(result.reason === undefined ? {} : { reason: result.reason }),
    ...(result.restartFrom === undefined ? {} : { restart_from: result.restartFrom }),
    ...(result.choice === undefined ? {} : { choice: result.choice }),
  };
}

/** Вариант контракта в форму записи ожидания: пустые подписи не пишутся. */
export function toChoiceRecord(choice: StepKindDecisionChoice): DecisionChoice {
  return {
    id: choice.id,
    ...(choice.label === undefined ? {} : { label: choice.label }),
    ...(choice.description === undefined ? {} : { description: choice.description }),
  };
}

/**
 * Материалы ожидания в форму записи журнала: путь копии — относительно
 * каталога прогона, тип содержимого — по общей таблице с отдающим маршрутом
 * демона. Копия, оказавшаяся вне каталога прогона (вклад положил её не в свой
 * каталог шага), в перечень пути не получает: демон её всё равно не отдал бы,
 * и честнее сказать «не найдено», чем показать битую картинку.
 */
export function toEvidenceRecords(evidence: readonly StepKindEvidence[], runDir: string): EvidenceItem[] {
  return evidence.map((item) => {
    const { path, ...rest } = item;
    if (path === undefined) return rest;
    const rel = relative(runDir, path);
    if (rel === '' || rel.startsWith('..') || rel.startsWith(sep) || rel.includes(`..${sep}`)) {
      return { ...rest, problem: 'not_found' };
    }
    const mediaType = mediaTypeOf(path);
    return { ...rest, path: rel.split(sep).join('/'), ...(mediaType === undefined ? {} : { media_type: mediaType }) };
  });
}

/** Применённое решение в запись истории шага — момент применения ставится здесь. */
export function decisionRound(decision: ValidatedDecision, by: 'user' | 'deadline'): DecisionRound {
  return {
    outcome: decision.outcome,
    effect: decision.effect,
    by,
    ...(decision.reason === undefined ? {} : { reason: decision.reason }),
    ...(decision.choice === undefined ? {} : { choice: decision.choice }),
    at: new Date().toISOString(),
  };
}
