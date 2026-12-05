import { parseDuration } from '../../../../plugin/index.js';
import type { PluginDiagnostic } from '../../../../plugin/index.js';
import type { DecisionEffect, DecisionOutcome, LintSite, StepKindDecisionChoice } from '../../surface.js';
import { EVIDENCE_LIMITS, escapesTree, type ShowItem } from './evidence.js';

/**
 * Поля вида шага `decision` (design.md изменения `user-decision-steps`,
 * решения 1, 6, 7): вопрос, допустимые исходы, необязательный срок и исход по
 * истечении. Написан только импортами из `burnex/plugin`, соседей этого
 * каталога и встроенных модулей Node — та же дистанция, что у плагина Codex.
 */

/** Форма одного исхода в документе: короткая (имя эффекта) либо полная (эффект и подпись). */
export type RawOutcome = DecisionEffect | { readonly effect: DecisionEffect; readonly label?: string };

export interface DecisionFields {
  readonly prompt: string;
  readonly outcomes: Readonly<Record<string, RawOutcome>>;
  readonly deadline?: string;
  readonly on_expire?: string;
  readonly show?: readonly ShowItem[];
  /** Варианты выбора: перечень в документе либо ссылка `${…}` на список выше по графу. */
  readonly choices?: readonly RawChoice[] | string;
  readonly default_choice?: string;
}

/**
 * Один вариант выбора в документе или в списке выше по графу: строка (она же
 * `id`) либо объект с `id` и необязательными `label`, `description`. Прочие
 * поля объекта не теряются — они уходят в выход шага (`choice_item`).
 */
export type RawChoice = string | { readonly id: string | number; readonly label?: string; readonly description?: string };

/** Предел вариантов одного ожидания: карточка — не каталог, а запись ожидания переписывается на каждом шаге. */
export const CHOICE_LIMIT = 24;

/** Целая подстановка — то, что раскрывается в список, а не в строку. */
const REFERENCE_PATTERN = '^\\$\\{[^}]+\\}$';

const CHOICES_SCHEMA = {
  description: `Варианты, из которых человек выбирает один (не больше ${CHOICE_LIMIT}): перечень строк или объектов { id, label?, description? } либо ссылка \${jobs.<работа>.output.<список>} / \${steps.<шаг>.output.<список>}`,
  anyOf: [
    {
      type: 'array',
      items: {
        anyOf: [
          { type: 'string', minLength: 1 },
          {
            type: 'object',
            properties: {
              id: { anyOf: [{ type: 'string', minLength: 1 }, { type: 'integer' }] },
              label: { type: 'string' },
              description: { type: 'string' },
            },
            required: ['id'],
          },
        ],
      },
    },
    { type: 'string', pattern: REFERENCE_PATTERN, description: 'Ссылка на список выше по графу' },
  ],
};

/** Закрытый набор эффектов — тот же, что у движка (`DecisionEffect`). */
export const EFFECTS: readonly DecisionEffect[] = ['continue', 'reject', 'restart'];

const EFFECT_SCHEMA = { type: 'string', enum: [...EFFECTS] };

const TITLE_SCHEMA = { type: 'string', description: 'Подпись материала для человека' };

/** Одна запись `show`: ровно один из ключей image/file/link/diff и необязательная подпись. */
function showItemSchema(key: string, value: Record<string, unknown>): Record<string, unknown> {
  return {
    type: 'object',
    properties: { [key]: value, title: TITLE_SCHEMA },
    required: [key],
    additionalProperties: false,
  };
}

const SHOW_SCHEMA = {
  type: 'array',
  description: `Что человек видит до решения (не больше ${EVIDENCE_LIMITS.items} записей): image/file — путь или глоб в рабочем дереве работы, link — адрес, diff: true — сводка изменений дерева`,
  maxItems: EVIDENCE_LIMITS.items,
  items: {
    anyOf: [
      showItemSchema('image', { type: 'string', description: 'Картинки: путь или глоб относительно рабочего дерева' }),
      showItemSchema('file', { type: 'string', description: 'Документ (markdown, текст, HTML, JSON) относительно рабочего дерева' }),
      showItemSchema('link', { type: 'string', description: 'Адрес, открываемый в новой вкладке' }),
      showItemSchema('diff', { const: true, description: 'Сводка изменений рабочего дерева относительно HEAD' }),
    ],
  },
};

/** JSON Schema полей — та же поверхность, что у любого плагинного вида шага. */
export const DECISION_FIELDS_SCHEMA: Readonly<Record<string, unknown>> = {
  type: 'object',
  properties: {
    prompt: { type: 'string', description: 'Вопрос, показываемый человеку' },
    outcomes: {
      type: 'object',
      description: 'Допустимые исходы: имя → эффект (continue|reject|restart) либо { effect, label }',
      additionalProperties: {
        oneOf: [
          EFFECT_SCHEMA,
          {
            type: 'object',
            properties: { effect: EFFECT_SCHEMA, label: { type: 'string' } },
            required: ['effect'],
            additionalProperties: false,
          },
        ],
      },
    },
    deadline: { type: 'string', description: 'Срок ожидания длительностью, например 4h — считается от начала ожидания' },
    on_expire: { type: 'string', description: 'Исход по истечении срока — имя из outcomes, не restart' },
    show: SHOW_SCHEMA,
    choices: CHOICES_SCHEMA,
    default_choice: { type: 'string', description: 'Вариант, применяемый вместе с on_expire по истечении срока — id из choices' },
  },
  required: ['prompt', 'outcomes'],
  additionalProperties: false,
};

/** Схема структурированного выхода — движок проверяет ей `outcome.structured`. */
export const DECISION_OUTPUT_SCHEMA: Readonly<Record<string, unknown>> = {
  type: 'object',
  properties: {
    outcome: { type: 'string' },
    effect: EFFECT_SCHEMA,
    by: { type: 'string', enum: ['user', 'deadline'] },
    reason: { type: 'string' },
    restart_from: { type: 'string' },
    choice: { type: 'string', description: 'id выбранного варианта (decision.choices)' },
    choice_item: {
      type: 'object',
      description: 'Выбранный вариант целиком: id, label, description и прочие поля элемента списка',
    },
  },
  required: ['outcome', 'effect', 'by'],
  additionalProperties: false,
};

/** Нормализовать исход к полной форме — короткая запись эффектом-строкой равна `{ effect }` без подписи. */
export function normalizeOutcome(raw: RawOutcome): DecisionOutcome {
  return typeof raw === 'string' ? { effect: raw } : raw;
}

/** Все исходы поля в нормализованной форме, по имени. */
export function normalizedOutcomes(fields: DecisionFields): Readonly<Record<string, DecisionOutcome>> {
  return Object.fromEntries(
    Object.entries(fields.outcomes).map(([name, raw]) => [name, normalizeOutcome(raw)]),
  );
}

/**
 * Статическая проверка объявления (design.md, решение 7): пустой перечень
 * исходов, исход с эффектом вне закрытого набора, негодная длительность срока,
 * исход по истечении срока вне объявленного перечня, исход по истечении
 * `restart` (крутил бы прогон по кругу без человека) и срок без объявленного
 * исхода по истечении.
 *
 * Проверки повторяют то, что схема полей уже описывает формой (эффект,
 * длительность): схема отказывает при разборе документа, а хук — там же, но
 * своим текстом, называющим шаг и исход; главное же, что оба отказа случаются
 * до захода, а не посреди прогона. Разбор срока — единственный способ
 * поймать `4hh` заранее: в исполнителе он упал бы исключением после того, как
 * все вышележащие работы уже исполнены.
 */
export function lintDecisionFields(fields: unknown, site: LintSite): readonly PluginDiagnostic[] {
  if (typeof fields !== 'object' || fields === null) return [];
  const value = fields as Partial<DecisionFields>;
  const diagnostics: PluginDiagnostic[] = [];

  const outcomeNames = Object.keys(value.outcomes ?? {});
  if (outcomeNames.length === 0) {
    diagnostics.push({
      severity: 'error',
      message: `Шаг decision (${site.at}) объявляет пустой перечень outcomes`,
      hint: 'Объявите хотя бы один исход',
    });
  }

  for (const [name, raw] of Object.entries(value.outcomes ?? {})) {
    const effect = typeof raw === 'string' ? raw : (raw as { effect?: unknown } | null)?.effect;
    if (typeof effect === 'string' && (EFFECTS as readonly string[]).includes(effect)) continue;
    diagnostics.push({
      severity: 'error',
      message: `Исход ${name} шага decision (${site.at}) объявляет эффект ${JSON.stringify(effect ?? null)}, которого нет`,
      hint: `Допустимы: ${EFFECTS.join(', ')}`,
    });
  }

  if (value.deadline !== undefined) {
    try {
      parseDuration(value.deadline);
    } catch (error) {
      diagnostics.push({
        severity: 'error',
        message: `deadline шага decision (${site.at}): ${error instanceof Error ? error.message : String(error)}`,
        hint: 'Срок объявляется длительностью — 30m, 4h, 2d',
      });
    }
  }

  if (value.on_expire !== undefined) {
    if (!outcomeNames.includes(value.on_expire)) {
      diagnostics.push({
        severity: 'error',
        message: `on_expire шага decision (${site.at}) называет исход «${value.on_expire}», которого нет в outcomes`,
        hint: `Объявлены: ${outcomeNames.join(', ') || 'нет'}`,
      });
    } else {
      const spec = normalizeOutcome((value.outcomes as Record<string, RawOutcome>)[value.on_expire] as RawOutcome);
      if (spec.effect === 'restart') {
        diagnostics.push({
          severity: 'error',
          message: `on_expire шага decision (${site.at}) не вправе быть исходом с эффектом restart`,
          hint: 'Прогон, перезапускающий себя по истечении срока, крутился бы без участия человека — выберите continue или reject',
        });
      }
    }
  }

  for (const [index, item] of (Array.isArray(value.show) ? value.show : []).entries()) {
    const path = showPath(item);
    if (path === undefined || !escapesTree(path)) continue;
    diagnostics.push({
      severity: 'error',
      message: `show[${index}] шага decision (${site.at}) называет путь вне рабочего дерева: ${path}`,
      hint: 'Материалы берутся только из рабочего дерева работы — путь относительный, без ..',
    });
  }

  diagnostics.push(...lintChoices(value, site));

  if (value.deadline !== undefined && value.on_expire === undefined) {
    diagnostics.push({
      severity: 'error',
      message: `Шаг decision (${site.at}) объявляет deadline без on_expire`,
      hint: 'Срок без исхода не решает ничего — назовите on_expire',
    });
  }

  return diagnostics;
}

/** Варианты, приведённые к форме ожидания, и элементы, из которых они взяты. */
export interface ResolvedChoices {
  readonly choices: readonly StepKindDecisionChoice[];
  /** Элемент списка целиком, с `id` строкой, — то, что станет `choice_item`. */
  readonly items: ReadonlyMap<string, Readonly<Record<string, unknown>>>;
  /** Что с перечнем не так — словами, по одному на ошибку; пусто — перечень годен. */
  readonly problems: readonly string[];
}

/**
 * Привести перечень вариантов к форме ожидания. Строка — это `id`; у объекта
 * `id` — строка или целое число (YAML `- id: 1`), `label` и `description`
 * берутся как есть, прочие поля остаются в элементе для выхода шага. Одна
 * функция для линта (статический перечень) и для исполнителя (перечень,
 * раскрытый из списка выше по графу): правила у обоих одни.
 */
export function resolveChoices(list: readonly unknown[]): ResolvedChoices {
  const choices: StepKindDecisionChoice[] = [];
  const items = new Map<string, Readonly<Record<string, unknown>>>();
  const problems: string[] = [];
  if (list.length === 0) problems.push('перечень вариантов пуст');
  if (list.length > CHOICE_LIMIT) problems.push(`вариантов ${list.length}, больше предела ${CHOICE_LIMIT}`);

  for (const [index, raw] of list.entries()) {
    const record = typeof raw === 'object' && raw !== null && !Array.isArray(raw) ? (raw as Record<string, unknown>) : undefined;
    const rawId = typeof raw === 'string' ? raw : record?.id;
    const id = typeof rawId === 'string' ? rawId.trim() : Number.isInteger(rawId) ? String(rawId) : undefined;
    if (id === undefined || id === '') {
      problems.push(
        record === undefined && typeof raw !== 'string'
          ? `вариант ${index + 1} — не строка и не объект`
          : `у варианта ${index + 1} нет id`,
      );
      continue;
    }
    if (items.has(id)) {
      problems.push(`id ${id} повторяется`);
      continue;
    }
    const label = typeof record?.label === 'string' && record.label.trim() !== '' ? record.label : undefined;
    const description =
      typeof record?.description === 'string' && record.description.trim() !== '' ? record.description : undefined;
    choices.push({ id, ...(label === undefined ? {} : { label }), ...(description === undefined ? {} : { description }) });
    items.set(id, { ...record, id });
  }
  return { choices, items, problems };
}

/** Есть ли в `choices` перечень, а не ссылка, — его можно проверить до прогона. */
function staticChoices(value: Partial<DecisionFields>): readonly unknown[] | undefined {
  return Array.isArray(value.choices) ? value.choices : undefined;
}

/**
 * Проверки вариантов выбора: перечень в документе — пустой, с повтором `id`,
 * сверх предела; `default_choice` без `choices` или вне перечня; срок,
 * который применил бы исход `continue` без варианта. Ссылку на список выше
 * по графу проверяет общий линт (`domain/lint.ts`) — по схеме выхода работы.
 */
function lintChoices(value: Partial<DecisionFields>, site: LintSite): PluginDiagnostic[] {
  const diagnostics: PluginDiagnostic[] = [];
  const list = staticChoices(value);
  const resolved = list === undefined ? undefined : resolveChoices(list);
  for (const problem of resolved?.problems ?? []) {
    diagnostics.push({
      severity: 'error',
      message: `choices шага decision (${site.at}): ${problem}`,
      hint: 'Каждый вариант — строка или { id, label?, description? } с уникальным id',
    });
  }

  if (value.default_choice !== undefined) {
    if (value.choices === undefined) {
      diagnostics.push({
        severity: 'error',
        message: `default_choice шага decision (${site.at}) объявлен без choices`,
        hint: 'Вариант по умолчанию выбирается из choices — объявите их или уберите default_choice',
      });
    } else if (resolved !== undefined && !resolved.choices.some((choice) => choice.id === value.default_choice)) {
      diagnostics.push({
        severity: 'error',
        message: `default_choice шага decision (${site.at}) называет вариант «${value.default_choice}», которого нет в choices`,
        hint: `Объявлены: ${resolved.choices.map((choice) => choice.id).join(', ') || 'нет'}`,
      });
    }
  }

  if (value.choices === undefined) return diagnostics;
  const outcomes = Object.values(value.outcomes ?? {}).map((raw) => normalizeOutcome(raw as RawOutcome));
  if (!outcomes.some((spec) => spec.effect === 'continue')) {
    diagnostics.push({
      severity: 'warning',
      message: `Шаг decision (${site.at}) объявляет choices, но ни одного исхода с эффектом continue`,
      hint: 'Вариант выбирается вместе с исходом continue — без него выбор некому применить',
    });
  }
  const expire = value.on_expire === undefined ? undefined : (value.outcomes as Record<string, RawOutcome> | undefined)?.[value.on_expire];
  if (expire !== undefined && normalizeOutcome(expire).effect === 'continue' && value.default_choice === undefined) {
    diagnostics.push({
      severity: 'error',
      message: `on_expire шага decision (${site.at}) применил бы исход «${value.on_expire}» с эффектом continue без варианта`,
      hint: 'Назовите default_choice — вариант, с которым прогон пойдёт дальше по истечении срока, — либо выберите on_expire с эффектом reject',
    });
  }
  return diagnostics;
}

/** Путь записи `show` с файлом, если он записан статически (без подстановки). */
function showPath(item: unknown): string | undefined {
  if (typeof item !== 'object' || item === null) return undefined;
  const record = item as { image?: unknown; file?: unknown };
  const path = record.image ?? record.file;
  return typeof path === 'string' && !path.includes('${') ? path : undefined;
}
