import { BurnexError, parseDuration } from '../../../../plugin/index.js';
import { defineStepKind } from '../../surface.js';
import type { StepKindOutcome } from '../../surface.js';

import { collectEvidence } from './evidence.js';
import {
  DECISION_FIELDS_SCHEMA,
  DECISION_OUTPUT_SCHEMA,
  lintDecisionFields,
  normalizedOutcomes,
  resolveChoices,
  type DecisionFields,
  type ResolvedChoices,
} from './fields.js';

/**
 * Вид шага `decision` (`user-decision-steps`, design.md решение 1): первый
 * плагинный вид в поставке. Написан только через `burnex/plugin` и соседей
 * этого каталога — тот же контракт, что видит сторонний автор плагина, и
 * потому проверка контракта настоящим вкладом, а не предположением.
 *
 * Исполнитель — три строки: прочитать поля, позвать `decision.request`, отдать
 * исход. Судьбу прогона (continue/reject/restart) решает движок; вклад несёт
 * только форму полей и вопрос.
 */
export const stepDecisionContribution = defineStepKind<DecisionFields>({
  name: 'decision',
  title: 'Решение',
  fields: DECISION_FIELDS_SCHEMA,
  output: DECISION_OUTPUT_SCHEMA,
  waits: true,
  lint: lintDecisionFields,
  async execute(input): Promise<StepKindOutcome> {
    const fields = input.fields;
    if (input.decision === undefined) {
      // Недостижимо на практике: способность даётся движком только виду,
      // объявившему `waits: true`, а `decision` объявляет его как раз здесь.
      throw new Error('Движок не дал шагу decision способность ожидания');
    }

    // Материалы разрешаются здесь, в момент открытия ожидания: глоб видит
    // дерево таким, каким его оставили работы выше, а копии в каталоге шага
    // остаются тем, что человек видел, когда решал.
    const evidence = fields.show === undefined ? undefined : collectEvidence(fields.show, input.cwd, input.stepDir);
    // Варианты — тоже в момент открытия: ссылка на список выше по графу уже
    // раскрыта поздней подстановкой, и предложено ровно то, что записано в
    // ожидание.
    const choices = fields.choices === undefined ? undefined : choicesOf(fields);

    const result = await input.decision.request({
      outcomes: normalizedOutcomes(fields),
      prompt: fields.prompt,
      ...(fields.deadline === undefined ? {} : { deadlineMs: parseDuration(fields.deadline) }),
      ...(fields.on_expire === undefined ? {} : { onExpire: fields.on_expire }),
      ...(evidence === undefined ? {} : { evidence }),
      ...(choices === undefined ? {} : { choices: choices.choices }),
      ...(fields.default_choice === undefined ? {} : { defaultChoice: fields.default_choice }),
    });
    const item = result.choice === undefined ? undefined : choices?.items.get(result.choice);

    // Достигнуто только эффектом continue: reject и restart отдаются отказом
    // обещания движка раньше, чем управление вернётся сюда.
    return {
      structured: {
        outcome: result.outcome,
        effect: result.effect,
        by: result.by,
        ...(result.reason === undefined ? {} : { reason: result.reason }),
        ...(result.restartFrom === undefined ? {} : { restart_from: result.restartFrom }),
        ...(result.choice === undefined ? {} : { choice: result.choice }),
        ...(item === undefined ? {} : { choice_item: item }),
      },
    };
  },
});

/**
 * Варианты ожидания из раскрытого поля: список, приведённый к форме ожидания,
 * — иначе шаг отказывает до открытия ожидания, называя, что пришло. Человеку
 * не задают вопрос, на который нельзя ответить.
 */
function choicesOf(fields: DecisionFields): ResolvedChoices {
  if (!Array.isArray(fields.choices)) {
    throw new BurnexError(`choices шага decision раскрылся не в список: ${JSON.stringify(fields.choices)}`, {
      hint: 'Ссылка должна называть список — массив строк или объектов { id, label?, description? }',
    });
  }
  const resolved = resolveChoices(fields.choices);
  if (resolved.problems.length > 0) {
    throw new BurnexError(`choices шага decision негодны: ${resolved.problems.join('; ')}`, {
      hint: 'Каждый вариант — строка или { id, label?, description? } с уникальным id',
    });
  }
  const fallback = fields.default_choice;
  if (fallback !== undefined && !resolved.items.has(fallback)) {
    throw new BurnexError(`default_choice «${fallback}» шага decision нет среди вариантов`, {
      hint: `Варианты: ${resolved.choices.map((choice) => choice.id).join(', ')}`,
    });
  }
  return resolved;
}
