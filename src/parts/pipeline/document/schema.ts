import { z } from 'zod';

import {
  CheckCommandSchema,
  ContextEntrySchema,
  EffortSchema,
  ModelTierSchema,
  RawKnowledgeSchema,
  RawSpecSchema,
  RelativeRepoPathSchema,
} from '../config/schema.js';
import { BurnexError } from '../../../kernel/errors.js';
import { paramDeclarationIssues } from './params.js';
import { isEngineVariable } from '../../../kernel/env-names.js';

/**
 * Схемы документов пайплайна и работы в исходном виде — до подстановок и
 * раскрытия. Строгие: неизвестный ключ почти всегда опечатка.
 */

const amount = z.union([z.string(), z.number()]);
/**
 * Числовые поля, не измеряющие величину: `concurrency`, счётчики итераций и
 * попыток, процент, код возврата. Проверка формы (целое, диапазон, знак)
 * переезжает в разбор из units.ts — она выполняется после раскрытия
 * подстановок, а до него строка `${params.n}` не проходит ни одну из них.
 */
const count = z.union([z.string(), z.number()]);

// Значение параметра проверяется после подстановки, до выбора модели.
const SelectionShape = {
  agent: z.string().optional(),
  model: z.string().optional(),
  effort: EffortSchema.optional(),
  model_tier: z.union([
    ModelTierSchema,
    z.string().regex(/^\$\{[^}]+\}$/, 'model_tier: ожидается имя tier или подстановка'),
  ]).optional(),
};

const ContextUpstreamSchema = z.union([
  z.literal('all'),
  z.literal('none'),
  z.array(z.string()),
]);

/**
 * Схемы документа собираются от перечня плагинных предикатов.
 *
 * Ключ предиката в `expect` и `until.check` — закрытое объединение: опечатка
 * `exit_cod` обязана быть отказом разбора, а не молча пропущенным полем.
 * Значит перечень допустимых ключей зависит от загруженных плагинов, и схема
 * не может быть константой. Всё, что от предикатов не зависит, остаётся вне
 * фабрики и строится один раз.
 */
/**
 * Ветви встроенных предикатов, по одной именованной константе — тем же
 * приёмом, что ветви встроенных видов шага (`AgentStepSchema` и соседи):
 * извлечены из фабрики, чтобы `BuiltinPredicateSchema` и объединение ветвей
 * внутри фабрики (`builtin-predicates-as-row`, design.md, Решение 4)
 * ссылались на одни и те же объекты, а не строили их заново с риском
 * разойтись.
 */
const ExitCodePredicateSchema = z.object({ exit_code: count }).strict();
const FileExistsPredicateSchema = z.object({ file_exists: z.string() }).strict();
const SchemaPredicateSchema = z.object({ schema: z.string() }).strict();
const MatchesPredicateSchema = z.object({ matches: z.string() }).strict();
const NotMatchesPredicateSchema = z.object({ not_matches: z.string() }).strict();
const ChangedOnlyPredicateSchema = z.object({ changed_only: z.array(z.string()) }).strict();
const KnowledgeValidPredicateSchema = z.object({ knowledge_valid: z.boolean() }).strict();
const CmdPredicateSchema = z.object({ cmd: z.string() }).strict();
// Тот же образец, что у `script` шага: пустая строка внутри слоя дала бы сам
// каталог слоя (см. комментарий у ScriptStepSchema).
const ScriptPredicateSchema = z.object({ script: z.string().min(1).regex(/\S/) }).strict();
const JudgePredicateSchema = z
  .object({
    judge: z.string(),
    hard: z.boolean().optional(),
    agent: z.string().optional(),
    model: z.string().optional(),
  })
  .strict();

/**
 * Ветви встроенных предикатов в каноническом порядке — том же, в котором
 * форма разбора каждого объявлена в `pipeline/expand.ts` (`toPredicate`) и в
 * котором строка встроенных предикатов их регистрирует
 * (`src/parts/pipeline/expect/row.ts`). Умолчание четвёртого параметра
 * `buildDocumentSchemas`: с ним константа `BuiltinPredicateSchema` и схема,
 * поставляемая пакетом, остаются byte-в-byte прежними.
 */
export const DEFAULT_NATIVE_PREDICATES: readonly string[] = [
  'exit_code',
  'file_exists',
  'schema',
  'matches',
  'not_matches',
  'changed_only',
  'knowledge_valid',
  'cmd',
  'script',
  'judge',
];

/**
 * Совпал ли поданный состав предикатов внутренней формы с дефолтным — по
 * составу, а не по длине и не по порядку, тем же приёмом и по той же
 * причине, что и `isDefaultNativeStepKinds`: спрашивают об этом быстрый путь
 * готовых схем (`expandPipeline`), ранний путь печати
 * (`buildPublishedSchemas`) и сообщение команды `burnex schema`.
 *
 * Порядок не сверяется намеренно — и это не упрощение: десять позиций
 * объединения `PredicateSchema` фиксированы каноническим порядком всегда
 * (`buildDocumentSchemas`), поэтому перестановка поданного перечня печатает
 * ту же схему, и «входит ли предикат в состав» — единственный вопрос, на
 * который перечень отвечает.
 */
export function isDefaultNativePredicates(nativePredicates: readonly string[]): boolean {
  return (
    nativePredicates.length === DEFAULT_NATIVE_PREDICATES.length &&
    DEFAULT_NATIVE_PREDICATES.every((name) => nativePredicates.includes(name))
  );
}

/**
 * Объявлена перечислением тех же десяти констант в каноническом порядке:
 * `RawPredicate`/`RawBuiltinPredicate` держатся на точном размеченном
 * объединении ровно этих десяти форм, и разбор каждой ветви в `expand.ts`
 * (сужение оператором `in`) опирается именно на него.
 */
export const BuiltinPredicateSchema = z.union([
  ExitCodePredicateSchema,
  FileExistsPredicateSchema,
  SchemaPredicateSchema,
  MatchesPredicateSchema,
  NotMatchesPredicateSchema,
  ChangedOnlyPredicateSchema,
  KnowledgeValidPredicateSchema,
  CmdPredicateSchema,
  ScriptPredicateSchema,
  JudgePredicateSchema,
]);

/**
 * Имя секрета (`secrets-named-providers`, design.md, решение 1): слаг с
 * ограничением длины. Строчные буквы — чтобы имя секрета не путалось с именем
 * переменной окружения, которое выводится из него в верхнем регистре.
 */
export const SECRET_NAME_PATTERN = /^[a-z][a-z0-9_-]{0,63}$/;

/** Имя переменной окружения секрета: то, что процесс шага сможет прочесть. */
export const SECRET_ENV_PATTERN = /^[A-Za-z_][A-Za-z0-9_]*$/;

const SecretNameSchema = z
  .string()
  .regex(SECRET_NAME_PATTERN, `имя секрета должно соответствовать ${SECRET_NAME_PATTERN.source}`);

/**
 * Объявление секрета. Параметры провайдера лежат соседними ключами, поэтому
 * объект открытый: форму этих ключей знает схема вклада провайдера, а не эта
 * (`secrets/declare.ts`), так же как поля плагинного вида шага.
 */
const SecretDeclarationSchema = z
  .object({
    provider: z.string().min(1),
    env: z
      .string()
      .regex(SECRET_ENV_PATTERN, 'env секрета — имя переменной окружения')
      .refine((value) => !isEngineVariable(value), {
        message: 'env секрета не может начинаться с BURNEX_ или STEPCAST_: префикс принадлежит движку',
      })
      .optional(),
  })
  .loose();

/**
 * Секреты называют только командные шаги и шаги плагинных видов: агентскому
 * шагу ключ не дан (design.md, решение 2), и строгий объект его ветви
 * отклоняет `secrets` сам.
 */
const StepSecretsShape = {
  secrets: z.array(SecretNameSchema).optional(),
};

/**
 * Объявление входа пайплайна (`inputs`) и параметра работы (`params`): правила
 * у них одни (`params.ts`). `description`, `example`, `enum`, `min` и `max`
 * описывают вход для человека — форма запуска витрины и таблица входов CLI
 * строятся из них, — а `enum` и границы ещё и проверяются при запуске.
 * Согласованность самого объявления (умолчание из перечня, `enum` только у
 * строки) проверяет `paramDeclarationIssues`: так отказ называет ключ
 * объявления, а не всплывает при первом запуске без значения.
 */
export const ParamSchema = z
  .object({
    type: z.enum(['string', 'text', 'bool', 'int']),
    required: z.boolean().optional(),
    default: z.union([z.string(), z.number(), z.boolean()]).optional(),
    description: z.string().describe('Одна строка о смысле входа: форма запуска и таблица входов CLI').optional(),
    example: z.string().describe('Пример значения — подсказка в пустом поле формы и в примере команды').optional(),
    enum: z.array(z.string()).min(1).describe('Допустимые значения входа типа string').optional(),
    min: z.number().int().describe('Нижняя граница входа типа int').optional(),
    max: z.number().int().describe('Верхняя граница входа типа int').optional(),
  })
  .strict()
  .superRefine((param, ctx) => {
    for (const issue of paramDeclarationIssues(param)) {
      ctx.addIssue({ code: 'custom', message: issue.message, path: [issue.key] });
    }
  });

/**
 * Форма имени переиспользуемого шага (design.md, решение 2): один сегмент из
 * строчных латинских букв, цифр и дефисов. Путь и форма `автор/имя` отклонены
 * отдельными сообщениями, а не общим «недопустимый символ»: обе формы
 * напрашиваются, и отказ должен сказать, что делать, а не просто что не так.
 */
/** Имя цикла — слаг, как идентификатор работы. */
const LOOP_NAME_PATTERN = /^[a-z0-9]+(-[a-z0-9]+)*$/;
const STEP_NAME_PATTERN = /^[a-z0-9]+(-[a-z0-9]+)*$/;

function describeUsesNameIssue(value: string): string | undefined {
  if (value.startsWith('./') || value.startsWith('../') || value.startsWith('/')) {
    return 'uses называет переиспользуемый шаг по имени, а не путь к файлу — для файла по пути есть шаг script';
  }
  if (value.includes('/')) {
    return 'uses пока не поддерживает форму автор/имя — назовите один сегмент имени шага';
  }
  if (!STEP_NAME_PATTERN.test(value)) {
    return 'uses: имя шага — один сегмент из строчных латинских букв, цифр и дефисов';
  }
  return undefined;
}

const UsesNameSchema = z.string().superRefine((value, ctx) => {
  const issue = describeUsesNameIssue(value);
  if (issue !== undefined) ctx.addIssue(issue);
});

/**
 * Ключ шага `uses`, который объявляет манифест шага (design.md, решение 10):
 * присутствие отклоняется своим сообщением, отсутствие — норма. Строгий объект
 * отклонил бы такой ключ и сам, но сказал бы «неизвестный ключ», отправив
 * автора искать опечатку там, где её нет: ключ известен формату и объявляется
 * в `step.yml`, а не на месте вызова.
 */
function declaredByManifest(key: string) {
  return z
    .never({ error: `ключ ${key} объявляет манифест шага, а не место вызова` })
    .describe(`Объявляется манифестом переиспользуемого шага (step.yml), а не шагом uses`)
    .optional();
}

/**
 * Ключ выбора агента на шаге `review` (`review-strategies`, design.md,
 * решение 3): участников объявляет стратегия, и строгий объект сказал бы
 * «неизвестный ключ» там, где ключ известен формату — только объявляется в
 * другом месте. Тот же приём, что `declaredByManifest`.
 */
function declaredByStrategy(key: string, kind: 'review' | 'discuss' = 'review') {
  const strategy = kind === 'review' ? 'стратегия ревью' : 'стратегия обсуждения';
  return z
    .never({ error: `ключ ${key} на шаге ${kind} не объявляется: участников и их агентов объявляет ${strategy}` })
    .describe(`Участников шага ${kind} и их агентов объявляет ${strategy}, а не шаг`)
    .optional();
}

/**
 * Документ манифеста переиспользуемого шага (`step.yml`, design.md). Строгий
 * объект: незнакомое поле — почти всегда опечатка, как и у документов
 * пайплайна и работы. `params` и `output_schema` — не сами схемы, а значения,
 * которые читает `src/parts/pipeline/document/steps.ts`: `params` обязана быть
 * объектной JSON Schema, но это проверяется при чтении манифеста, а не здесь
 * — zod не выражает «объектная JSON Schema» точнее, чем «объект».
 */
export const StepManifestSchema = z
  .object({
    version: z.literal(1),
    kind: z.literal('step'),
    name: z.string().min(1),
    description: z.string().min(1),
    file: z.string().min(1).regex(/\S/),
    params: z.record(z.string(), z.unknown()).optional(),
    output_schema: z.string().optional(),
    runner: z.string().optional(),
  })
  .strict();

export type StepManifestDocument = z.infer<typeof StepManifestSchema>;

/**
 * Ключи, которые вид шага плагина не вправе занять: общая часть шага — своими
 * ключами документа, встроенные виды — своими собственными (design.md,
 * решение 3). Отказ на совпадении — `assertStepKindNameAvailable` ниже, рядом
 * с перечнем: второй копии перечня в репозитории нет.
 */
export const STEP_COMMON_KEYS: readonly string[] = [
  'id',
  'env',
  'context',
  'context_inherit',
  'context_exclude',
  'context_max_tokens',
  'timeout',
  'budget',
  'expect',
  'attempts',
  'secrets',
];

/** Ключ встроенного вида шага → вид(ы) шага, которым он принадлежит (design.md, решение 3). */
export const BUILTIN_STEP_KIND_KEY_OWNERS: Readonly<Record<string, readonly string[]>> = {
  prompt: ['agent', 'review', 'discuss'],
  review: ['review'],
  discuss: ['discuss'],
  implementer: ['review'],
  agent: ['agent'],
  model: ['agent'],
  effort: ['agent'],
  model_tier: ['agent'],
  session: ['agent'],
  permissions: ['agent', 'review', 'discuss'],
  mcp: ['agent'],
  run: ['run'],
  on_fail: ['run', 'script', 'uses'],
  script: ['script', 'uses'],
  args: ['script', 'uses'],
  runner: ['script', 'uses'],
  input: ['script', 'uses'],
  output_schema: ['agent', 'run', 'script', 'uses', 'review', 'discuss'],
  uses: ['uses'],
  with: ['uses'],
  external: ['agent', 'run', 'script', 'uses'],
};

/** Ключи, занятые вкладом вида шага в документе: объявленные `document.keys`, иначе — одно имя. */
function occupiedKeys(contribution: { readonly name: string; readonly document?: { readonly keys?: readonly string[] } }): readonly string[] {
  return contribution.document?.keys ?? [contribution.name];
}

/**
 * Проверить один ключ против общей части шага и ключей встроенных видов.
 * `owner` отличает проверяемое: `undefined` — проверяется имя вида, иначе —
 * один из объявленных им `document.keys`, и отказ называет вид, которому этот
 * ключ принадлежит. Переименовывать в двух случаях нужно разное, и сказать
 * отказ обязан именно это.
 */
function assertKeyAvailable(key: string, owner: string | undefined): void {
  const isName = owner === undefined;
  const subject = isName ? `Имя вида шага ${key} занято` : `Ключ ${key} вида шага ${owner} занят`;
  if (STEP_COMMON_KEYS.includes(key)) {
    throw new BurnexError(`${subject} ключом общей части шага`, {
      hint: isName
        ? 'Ключи общей части (id, env, context, timeout, expect, attempts, …) не могут стать именем вида шага'
        : 'Ключи общей части (id, env, context, timeout, expect, attempts, …) вид шага занять не вправе',
    });
  }
  const owningKinds = BUILTIN_STEP_KIND_KEY_OWNERS[key];
  if (owningKinds !== undefined) {
    throw new BurnexError(`${subject} ключом встроенного вида шага ${owningKinds.join(', ')}`, {
      hint: isName
        ? 'Выберите другое имя: ключи встроенных видов не могут стать именем плагинного вида шага'
        : 'Выберите другой ключ: ключи встроенных видов шага плагинному виду недоступны',
    });
  }
}

/**
 * Отказ регистрации вида шага плагином на имени или занятом ключе документа
 * (design.md, решение 3; design.md изменения `step-kind-document-contract`,
 * Решение 2, Решение 7): ключом общей части шага, ключом встроенного вида либо
 * ключом, уже занятым другим видом. Проверка — при регистрации, а не при
 * первом разборе документа: имя `expect` не должно дожить до первого
 * пайплайна, который его использует. Эту функцию подаёт конструктору сервиса
 * `steps` строка `pipeline` (`src/parts/pipeline/row.ts`), заводящая сам
 * сервис, — параметром сборки ядра она не приходит вовсе
 * (`pipeline-owns-services`, Решение 1). Вклад и уже занятые вклады приходят в
 * неё непрозрачными значениями, так что доменного типа не узнаёт ни ядро, ни
 * механизм сервиса (`kernel-domain-free-imports`).
 */
export function assertStepKindNameAvailable(
  name: string,
  contribution: unknown,
  taken: ReadonlyMap<string, unknown>,
): void {
  const candidate = contribution as { readonly name: string; readonly document?: { readonly keys?: readonly string[] } };
  // Имя проверяется наравне с занятыми ключами, а не вместо них: вид,
  // объявивший свою форму записи, ключом-именем в документе ничего не
  // занимает, но именем `expect` или `prompt` он всё равно звался бы в
  // реестре, диагностике и витрине именем чужого ключа — а спека требует
  // отвергать при регистрации «имя вида шага **и** всякий объявленный им
  // занятый ключ». В занятые ключи ветви схемы документа имя при этом не
  // попадает: там его нет (`occupiedKeys`).
  const keys = occupiedKeys(candidate);
  const checked = keys.includes(name) ? keys : [name, ...keys];

  for (const key of checked) {
    assertKeyAvailable(key, key === name ? undefined : name);

    for (const [otherName, otherValue] of taken) {
      // Совпадение имени — не это правило: тот же ключ у той же строки не
      // столкновение, а отказ регистрации на занятом имени, который
      // `ContributionService.register` даёт своим текстом, называющим обоих
      // владельцев по имени плагина, — здесь его повторять нечем.
      if (otherName === name) continue;
      const other = otherValue as { readonly name: string; readonly document?: { readonly keys?: readonly string[] } };
      if (!occupiedKeys(other).includes(key)) continue;
      throw new BurnexError(`Ключ ${key} занят: его объявляют вид шага ${otherName} и вид шага ${name}`, {
        hint: 'Ключ вида шага не вправе совпасть с ключом, уже занятым другим видом — переименуйте один из них',
      });
    }
  }
}

/** Вид шага, приносящий свою ветвь схемы документа: имя и занятые им ключи (design.md, Решение 1). */
export interface PluginStepKindKeys {
  readonly name: string;
  readonly keys: readonly string[];
}

/**
 * Имена видов внутренней формы `native` в каноническом порядке — том же, в
 * котором их ветви стоят в объединении `StepSchema` (`builtin-step-kinds-as-rows`,
 * design.md, Решение 4). Умолчание третьего параметра `buildDocumentSchemas`:
 * с ним константы модуля (`StepSchema`, `PipelineDocumentSchema`, …) и схема,
 * поставляемая пакетом, остаются byte-в-byte прежними.
 */
export const DEFAULT_NATIVE_STEP_KINDS: readonly string[] = ['agent', 'run', 'script', 'uses', 'review', 'discuss'];

/**
 * Совпал ли поданный состав видов внутренней формы с дефолтным — по составу, а
 * не по длине и не по ссылке. Спрашивают об этом трое: быстрый путь готовых
 * констант (`expandPipeline`), ранний путь печати (`buildPublishedSchemas`) и
 * сообщение команды «схема совпадает с поставляемой пакетом»
 * (`cli/commands/schema.ts`), — и ответ у всех троих обязан быть один.
 *
 * Порядок не сверяется намеренно: ветви объединения `StepSchema` собираются в
 * каноническом порядке всегда, а перечень отвечает лишь на вопрос «входит ли
 * вид в состав» (Решение 4). Длина же перестала бы быть верным ответом в тот
 * день, когда внутренней формой окажется вид вне канонической четвёрки, —
 * молча и без единого падающего теста.
 */
export function isDefaultNativeStepKinds(nativeStepKinds: readonly string[]): boolean {
  return (
    nativeStepKinds.length === DEFAULT_NATIVE_STEP_KINDS.length &&
    DEFAULT_NATIVE_STEP_KINDS.every((name) => nativeStepKinds.includes(name))
  );
}

export function buildDocumentSchemas(
  pluginPredicates: readonly string[] = [],
  pluginStepKinds: readonly PluginStepKindKeys[] = [],
  nativeStepKinds: readonly string[] = DEFAULT_NATIVE_STEP_KINDS,
  nativePredicates: readonly string[] = DEFAULT_NATIVE_PREDICATES,
) {
  // Имя без ветви — именованный отказ сборки (design.md, Решение 4), тем же
  // приёмом, что и у `nativeStepKinds` ниже: опечатка в имени, поданном
  // `buildDocumentSchemas`, обязана назвать предикат сразу, а не тихо сузить
  // объединение и разбиться о документ много позже, дампом ветвей.
  for (const name of nativePredicates) {
    if (!DEFAULT_NATIVE_PREDICATES.includes(name)) {
      throw new BurnexError(`Предикат ${name} не имеет ветви схемы документа: неизвестный внутренний предикат`, {
        hint: `Внутренние предикаты: ${DEFAULT_NATIVE_PREDICATES.join(', ')}; проверьте имя, поданное buildDocumentSchemas`,
      });
    }
  }

  /**
   * Объединение ветвей предиката — десять позиций встроенных предикатов
   * фиксированы всегда, а не отданы порядку и длине `nativePredicates`, тем
   * же приёмом и по той же причине, что у `StepSchema` ниже (design.md,
   * Решение 4): предикат вне состава занимает позицию `z.never()`, а не
   * пропадает из массива. Так `PredicateSchema` остаётся размеченным
   * объединением ровно этих десяти форм (`z.infer` отбрасывает `never` из
   * объединения сам), а `RawStep['expect']` и `UntilSchema.check` —
   * `RawPredicate`, на котором стоит сужение оператором `in` в `expand.ts`,
   * а не `unknown`, закрытым приведением на каждом месте разбора.
   *
   * Ветвь плагинного предиката: ключ известен, а форму значения проверяет
   * JSON Schema вклада при раскрытии (`expand.ts`), потому что zod-модель
   * чужой версии в это объединение не положить.
   */
  const PredicateSchema = z.union([
    nativePredicates.includes('exit_code') ? ExitCodePredicateSchema : z.never(),
    nativePredicates.includes('file_exists') ? FileExistsPredicateSchema : z.never(),
    nativePredicates.includes('schema') ? SchemaPredicateSchema : z.never(),
    nativePredicates.includes('matches') ? MatchesPredicateSchema : z.never(),
    nativePredicates.includes('not_matches') ? NotMatchesPredicateSchema : z.never(),
    nativePredicates.includes('changed_only') ? ChangedOnlyPredicateSchema : z.never(),
    nativePredicates.includes('knowledge_valid') ? KnowledgeValidPredicateSchema : z.never(),
    nativePredicates.includes('cmd') ? CmdPredicateSchema : z.never(),
    nativePredicates.includes('script') ? ScriptPredicateSchema : z.never(),
    nativePredicates.includes('judge') ? JudgePredicateSchema : z.never(),
    ...pluginPredicates.map((name) => z.object({ [name]: z.unknown() }).strict()),
  ]);

  const BudgetSchema = z
    .object({
      tokens: amount.optional(),
      cost: amount.optional(),
      wallclock: amount.optional(),
      rate_limit_pct: count.optional(),
      on_exceed: z.enum(['wait', 'stop']).optional(),
    })
    .strict();

  const WorkspaceSchema = z
    .object({
      mode: z.enum(['cwd', 'worktree', 'copy']).optional(),
      path: z.string().optional(),
    })
    .strict();

  const LiveFileSchema = z
    .object({
      path: RelativeRepoPathSchema,
      writeback: z.literal('always'),
      commit_on_success: z.boolean(),
    })
    .strict();

  /**
   * Область и деревья объявляются только пайплайном (`named-workspace-trees`,
   * решение 1): у работы их нет, и `.strict()` её блока их отклоняет. Имя
   * дерева — слаг, как имя цикла: из него собирается каталог
   * `<base>/trees/<дерево>/`.
   */
  const TreeNameSchema = z.string().regex(LOOP_NAME_PATTERN, 'имя дерева — слаг: строчные буквы, цифры и дефисы');
  const PipelineWorkspaceSchema = WorkspaceSchema.extend({
    scope: z.enum(['run', 'job']).optional(),
    trees: z.array(TreeNameSchema).min(1).optional(),
    source: z.literal('commit').optional(),
    preserve_local_changes: z.boolean().optional(),
    live_files: z.array(LiveFileSchema).optional(),
  });

  /**
   * `inherit` осмыслен только на работе — источник наследования выбирается для
   * конкретной зависимой работы, а не для пайплайна целиком. На уровне
   * пайплайна и в `defaults.workspace` он отклоняется `.strict()` схемы выше,
   * которая этого ключа не знает.
   */
  const JobWorkspaceSchema = WorkspaceSchema.extend({
    inherit: z.string().optional(),
    tree: TreeNameSchema.optional(),
  });

  /**
   * Имя сервера — слаг: из него бэкенд строит имена инструментов
   * (`mcp__<сервер>__<инструмент>` у Claude Code), и пробел или точка в имени
   * дали бы инструмент, который нельзя назвать в `allow` (design.md, решение 3).
   */
  const McpServerNameSchema = z
    .string()
    .regex(/^[A-Za-z0-9_-]+$/, 'имя сервера должно состоять из букв, цифр, дефиса и подчёркивания');

  /**
   * Сервер объявляется процессом либо конечной точкой — ровно один транспорт.
   * `command` только списком argv: сервер поднимается без оболочки, и правила
   * разбиения строки на слова у движка нет (design.md, решение 3).
   */
  const McpServerSchema = z.union([
    z
      .object({
        command: z.array(z.string()).min(1),
        env: z.record(z.string(), z.string()).optional(),
      })
      .strict(),
    z
      .object({
        url: z.string(),
        headers: z.record(z.string(), z.string()).optional(),
      })
      .strict(),
  ]);

  const McpSchema = z.record(McpServerNameSchema, McpServerSchema);

  const PermissionsSchema = z
    .object({
      mode: z.string().optional(),
      allow: z.array(z.string()).optional(),
      deny: z.array(z.string()).optional(),
      enforce: z.enum(['inherit', 'strict']).optional(),
    })
    .strict();

  const AttemptsSchema = z
    .object({
      max: count,
      escalation: z
        .array(
          z
            .object({ include_failure: z.boolean().optional(), model: z.string().optional() })
            .strict(),
        )
        .optional(),
    })
    .strict();

  /**
   * Попытки работы: тот же `{ max }`, что у шага, но без `escalation` — что
   * считать «выводом отказа» работы из нескольких шагов, не решено, и ключ
   * оставлен свободным, чтобы добавить его позже, не меняя смысла.
   */
  const JobAttemptsSchema = z.object({ max: count }).strict();

  const StepCommonShape = {
    id: z.string().min(1),
    env: z.record(z.string(), z.string()).optional(),
    context: z.array(ContextEntrySchema).optional(),
    context_inherit: z.boolean().optional(),
    context_exclude: z.array(z.string()).optional(),
    context_max_tokens: amount.optional(),
    timeout: amount.optional(),
    budget: BudgetSchema.optional(),
    expect: z.array(PredicateSchema).optional(),
    attempts: AttemptsSchema.optional(),
  };

  /**
   * Код выхода, которым командный шаг объявляет «делать нечего». Не в
   * `StepCommonShape`: у шага `agent` и у плагинного вида кода выхода нет, и
   * строгие схемы этих ветвей отклоняют ключ сами. На корне, в теле работы и на
   * месте подключения тот же ключ — наследуемое значение для командных шагов.
   */
  const SkipExitCodeShape = { skip_exit_code: count.optional() };

  /**
   * Оболочка строкового `run`: префикс argv, за которым идёт сама команда.
   * Пустой список схема пропускает намеренно — отказ ему даёт `lint` с путём
   * ключа, а не безымянная ошибка разбора. Как и `skip_exit_code`, не в
   * `StepCommonShape`: у `script`, `agent` и плагинных видов ключ неизвестен.
   */
  const ShellShape = { shell: z.array(z.string()).optional() };

  /**
   * Объявление «шаг действует вовне рабочего дерева» (`shadow-run-mode`,
   * design.md, решение 1). Только у четырёх встроенных видов: плагинному виду
   * признак объявляется в контракте (`StepKindContribution.external`), а не в
   * документе, и строгая ветвь плагинного шага ключ отклоняет сама.
   */
  const ExternalShape = { external: z.boolean().optional() };

  const AgentStepSchema = z
    .object({
      ...StepCommonShape,
      ...ExternalShape,
      ...SelectionShape,
      session: z.string().optional(),
      prompt: z.string(),
      output_schema: z.string().optional(),
      permissions: PermissionsSchema.optional(),
      mcp: McpSchema.optional(),
    })
    .strict();

  const RunStepSchema = z
    .object({
      ...StepCommonShape,
      ...StepSecretsShape,
      ...ExternalShape,
      ...SkipExitCodeShape,
      ...ShellShape,
      run: z.union([z.string(), z.array(z.string())]),
      on_fail: z.object({ analyze: z.string(), prompt: z.string() }).strict().optional(),
      output_schema: z.string().optional(),
    })
    .strict();

  /**
   * Шаг `script`: файл со своим кодом, а не команда (`docs/pipeline-format.md`).
   * Строковой формы нет — оболочка в исполнении не участвует, и `args`
   * поэтому только список. `input` — объявленный вход контракта файлов
   * (`docs/pipeline-format.md`, раздел script): отображение, значения полей —
   * любой JSON. `output_schema` означает проверку файла выхода шага, а не
   * разбор `stdout`, как у `run` (design.md, решение 1, решение 6).
   *
   * Пустое значение `script` отклоняется здесь, а не разрешением пути: пустая
   * строка внутри слоя даёт сам каталог слоя, и шаг молча указал бы на него
   * вместо файла. Требование записано парой `.min(1).regex(/\S/)` — образец
   * переносится в публикуемую JSON Schema, где `.trim()` выразить нечем.
   */
  const ScriptStepSchema = z
    .object({
      ...StepCommonShape,
      ...StepSecretsShape,
      ...ExternalShape,
      ...SkipExitCodeShape,
      script: z.string().min(1).regex(/\S/),
      args: z.array(z.string()).optional(),
      runner: z.string().optional(),
      on_fail: z.object({ analyze: z.string(), prompt: z.string() }).strict().optional(),
      input: z.record(z.string(), z.unknown()).optional(),
      output_schema: z.string().optional(),
    })
    .strict();

  /**
   * Шаг `uses`: имя переиспользуемого шага, а не путь (design.md, решение 2).
   * `script`, `args`, `runner`, `input` и `output_schema` объявляет манифест, и
   * место вызова их не переопределяет (design.md, решение 10). Объявлены они
   * здесь `declaredByManifest`, а не просто отсечены строгим объектом:
   * «неизвестный ключ runner» звучит так, будто ключа нет во всём формате, —
   * тогда как он есть, просто объявляется в другом месте, и сказать нужно
   * именно это. `with` — отображение, значения любые представимые в JSON, как
   * `input` шага `script`: главный случай — объект из выхода работы выше по
   * графу.
   */
  const UsesStepSchema = z
    .object({
      ...StepCommonShape,
      ...StepSecretsShape,
      ...ExternalShape,
      ...SkipExitCodeShape,
      uses: UsesNameSchema,
      with: z.record(z.string(), z.unknown()).optional(),
      on_fail: z.object({ analyze: z.string(), prompt: z.string() }).strict().optional(),
      script: declaredByManifest('script'),
      args: declaredByManifest('args'),
      runner: declaredByManifest('runner'),
      input: declaredByManifest('input'),
      output_schema: declaredByManifest('output_schema'),
    })
    .strict();

  /**
   * Шаг `review` (`review-strategies`, design.md, решение 3): задача и форма
   * итога — с шага, участники — со стратегии. `output_schema` обязательна:
   * выход шага — вердикт агрегатора, и последующие работы читают его так же,
   * как выход прежнего агентского шага.
   */
  const ReviewStepSchema = z
    .object({
      ...StepCommonShape,
      review: z.string().min(1).regex(/\S/),
      prompt: z.string(),
      output_schema: z.string(),
      permissions: PermissionsSchema.optional(),
      // Имплементатор режима `defend` (`review-defend`, решение 2): `<шаг>`
      // своей работы либо `<работа>.<шаг>`. Ссылку проверяет раскрытие —
      // ей нужен граф работ, а не один шаг.
      implementer: z
        .string()
        .min(1)
        .regex(/\S/)
        .describe('Агентский шаг, чья сессия защищает код в режиме defend: <шаг> своей работы либо <работа>.<шаг>')
        .optional(),
      agent: declaredByStrategy('agent'),
      model: declaredByStrategy('model'),
      model_tier: declaredByStrategy('model_tier'),
      effort: declaredByStrategy('effort'),
      session: z
        .never({ error: 'ключ session на шаге review не объявляется: сессии участников живут только внутри шага' })
        .describe('Сессии участников шага review живут только внутри шага')
        .optional(),
    })
    .strict();

  /**
   * Шаг `discuss` (`discuss-step`, design.md, решение 1): задача и форма
   * итога — с шага, участники, автор и агрегатор — со стратегии обсуждения.
   * `output_schema` обязательна: выход шага — проектный документ агрегатора.
   */
  const DiscussStepSchema = z
    .object({
      ...StepCommonShape,
      discuss: z.string().min(1).regex(/\S/).describe('Стратегия обсуждения: имя либо ./путь/к/файлу.yml'),
      prompt: z.string(),
      output_schema: z.string(),
      permissions: PermissionsSchema.optional(),
      agent: declaredByStrategy('agent', 'discuss'),
      model: declaredByStrategy('model', 'discuss'),
      model_tier: declaredByStrategy('model_tier', 'discuss'),
      effort: declaredByStrategy('effort', 'discuss'),
      session: z
        .never({ error: 'ключ session на шаге discuss не объявляется: сессии участников живут только внутри шага' })
        .describe('Сессии участников шага discuss живут только внутри шага')
        .optional(),
      implementer: z
        .never({ error: 'ключ implementer на шаге discuss не объявляется: черновик защищает автор стратегии' })
        .describe('У шага discuss нет имплементатора: черновик защищает автор стратегии')
        .optional(),
    })
    .strict();

  /**
   * Плагинный вид шага занимает перечень ключей — своё имя, если не объявил
   * собственную форму записи, либо объявленные `document.keys` (design.md
   * изменения `step-kind-document-contract`, Решение 1, Решение 3) — рядом с
   * общей частью шага: `id`, `expect`, `timeout` и прочие ключи
   * `StepCommonShape` остаются доступны наравне со встроенными видами, а
   * форму значения под занятыми ключами проверяет JSON Schema вклада при
   * раскрытии (`expand.ts`), а не эта схема — как и у плагинного предиката.
   */
  const PluginStepSchema = (keys: readonly string[]) => {
    // Обязателен ровно один из занятых ключей, остальные — необязательны, и
    // ветвь поэтому собирается объединением по каждому ключу. Всем сразу
    // обязательными их сделала бы одна `z.unknown()` (в zod 4 это
    // обязательный ключ) — и вид, объявивший ключ-спутник, то есть ровно форму
    // `uses:` + `with:`, отклонял бы всякий шаг без него, да ещё дампом
    // объединения ветвей, а не своими словами. Какие из занятых ключей
    // обязательны на самом деле, знает только `document.schema` вклада, и
    // отказ даёт она (design.md изменения `step-kind-document-contract`,
    // Решение 6); шаг, не назвавший ни одного занятого ключа, этим видом не
    // узнан вовсе — его отклоняет `rejectUnknownStepKinds` до схемы.
    const branch = (required: string) =>
      z
        .object({
          ...StepCommonShape,
          ...StepSecretsShape,
          ...Object.fromEntries(
            keys.map((key) => [key, key === required ? z.unknown() : z.unknown().optional()]),
          ),
        })
        .strict();
    const [first, ...rest] = keys;
    if (first === undefined) return z.object({ ...StepCommonShape, ...StepSecretsShape }).strict();
    return rest.length === 0 ? branch(first) : z.union([branch(first), ...rest.map(branch)]);
  };

  // Имя без ветви — именованный отказ сборки (design.md, Решение 4), а не
  // молчаливый пропуск: иначе опечатка в имени, поданном `buildDocumentSchemas`,
  // тихо сузила бы объединение и разбилась о шаг много позже, дампом ветвей.
  const NATIVE_STEP_KIND_NAMES = ['agent', 'run', 'script', 'uses', 'review', 'discuss'] as const;
  for (const name of nativeStepKinds) {
    if (!(NATIVE_STEP_KIND_NAMES as readonly string[]).includes(name)) {
      throw new BurnexError(`Вид шага ${name} не имеет ветви схемы документа: неизвестный внутренний вид`, {
        hint: 'Внутренние виды шага — agent, run, script, uses, review, discuss; проверьте имя, поданное buildDocumentSchemas',
      });
    }
  }

  /**
   * Объединение ветвей шага — четыре позиции встроенных видов фиксированы
   * всегда, а не отданы длине `nativeStepKinds` (design.md, Решение 4): вид,
   * которого состав не содержит, занимает позицию `z.never()` — ветвью,
   * не принимающей ничего и не несущей ни одного своего ключа, — а не
   * пропадает из массива. Так `StepSchema` остаётся размеченным объединением
   * ровно этих четырёх форм (`z.infer` отбрасывает `never` из объединения
   * сам), на котором ниже стоит сужение по `'run' in raw` и подобное
   * (`parseRunStep`, функция `capable`), — а не общим `ZodTypeAny`, стёршим
   * его до `any`. Ноль и одна ветвь поэтому не особые случаи для арности
   * `z.union`: четыре позиции (пусть все — `z.never()`) плюс плагинные дают
   * не меньше тех же четырёх аргументов, что и в дефолте.
   */
  const StepSchema = z.union([
    nativeStepKinds.includes('agent') ? AgentStepSchema : z.never(),
    nativeStepKinds.includes('run') ? RunStepSchema : z.never(),
    nativeStepKinds.includes('script') ? ScriptStepSchema : z.never(),
    nativeStepKinds.includes('uses') ? UsesStepSchema : z.never(),
    nativeStepKinds.includes('review') ? ReviewStepSchema : z.never(),
    nativeStepKinds.includes('discuss') ? DiscussStepSchema : z.never(),
    ...pluginStepKinds.map((kind) => PluginStepSchema(kind.keys)),
  ]);

  const UntilSchema = z
    .object({
      max_iterations: count.optional(),
      check: z.array(PredicateSchema),
    })
    .strict();

  const OutputSchema = z
    .object({ from: z.string().optional(), schema: z.string().optional() })
    .strict();

  /**
   * Проба готовности сервиса. Ключи пробы схема делает необязательными
   * намеренно: «ровно одна проба» проверяет раскрытие, называя сервис и
   * путь ключа, а не безымянная ошибка объединения.
   */
  const ServiceReadySchema = z
    .object({
      http: z.string().optional(),
      tcp: amount.optional(),
      log: z.string().optional(),
      delay: amount.optional(),
      timeout: amount.optional(),
    })
    .strict();

  const ServiceSchema = z
    .object({
      run: z.union([z.string(), z.array(z.string()).min(1)]),
      port: z.union([z.literal('auto'), count]).optional(),
      ready: ServiceReadySchema.optional(),
      env: z.record(z.string(), z.string()).optional(),
      cwd: z.string().optional(),
      optional: z.boolean().optional(),
    })
    .strict();

  const ServicesSchema = z.record(
    z.string().regex(LOOP_NAME_PATTERN, 'имя сервиса — слаг: строчные буквы, цифры и дефисы'),
    ServiceSchema,
  );

  /** Тело работы — общая часть для отдельного файла и описания на месте. */
  const JobBodyShape = {
    ...SelectionShape,
    name: z.string().optional(),
    description: z.string().optional(),
    session: z.enum(['shared', 'per_step']).optional(),
    workspace: JobWorkspaceSchema.optional(),
    env: z.record(z.string(), z.string()).optional(),
    context: z.array(ContextEntrySchema).optional(),
    context_upstream: ContextUpstreamSchema.optional(),
    output: OutputSchema.optional(),
    // Объявленные входы — опция для тех, кому нужна предсказуемость: отпечаток
    // считается только по ним, под ответственность автора.
    inputs: z.array(z.string()).optional(),
    // Ключи данных, которые работа вправе опубликовать. Список именной, а не
    // шаблонный: форма ключа не отличает объявленную публикацию от случайной
    // (см. design.md решение 2), значит нужно именно перечисление. Каждое имя
    // проверяется тем же разбором, что и ключ при записи (`assertDataKey`).
    data: z.array(z.string()).optional(),
    // Имена выходов, которые работа обязана опубликовать в
    // `$BURNEX_JOB_OUTPUTS`. Форму имени проверяет разбор документа тем же
    // выражением, что и движок (`run/jobOutputs.ts`): здесь нужно сообщение с
    // именем работы, а схема его не знает.
    outputs: z.array(z.string()).optional(),
    budget: BudgetSchema.optional(),
    ...SkipExitCodeShape,
    ...ShellShape,
    until: UntilSchema.optional(),
    attempts: JobAttemptsSchema.optional(),
    permissions: PermissionsSchema.optional(),
    mcp: McpSchema.optional(),
    services: ServicesSchema.optional(),
    steps: z.array(StepSchema).min(1),
  };

  const JobDocumentSchema = z
    .object({
      version: z.literal(1).optional(),
      kind: z.literal('job'),
      params: z.record(z.string(), ParamSchema).optional(),
      ...JobBodyShape,
    })
    .strict();

  /**
   * Подпись работы в витрине: произвольные имена в шаблоны значений.
   *
   * Блок, а не плоское поле `title` прямо в обвязке: обвязка строгая, и
   * неизвестный ключ в ней отклоняется разбором — это ловит `titile`, `neds` и
   * `wokspace` на `burnex lint`, до захода. Разрешить произвольные имена
   * прямо в обвязке значило бы потерять эту проверку для всей обвязки целиком.
   * Блок сохраняет строгость снаружи и даёт полную свободу имён внутри.
   */
  const DisplaySchema = z.record(z.string(), z.string());

  /** Обвязка: живёт только на месте подключения, внутри файла работы запрещена. */
  const WiringShape = {
    needs: z.union([z.literal('all'), z.array(z.string())]).optional(),
    on: z.enum(['success', 'failure', 'always']).optional(),
    if: z.string().optional(),
    lane: z.string().optional(),
    display: DisplaySchema.optional(),
    /**
     * Имя сессии, общей нескольким работам. Ключ обвязки, а не поля работы:
     * работа не знает, с кем её поставят в один диалог, — это решает тот, кто
     * собирает пайплайн. Отдельное имя, а не строка на `session`: там уже живёт
     * перечисление `shared | per_step`, и два вида значения на одном ключе
     * различались бы только формой.
     */
    session_group: z.string().optional(),
    /**
     * Освобождение от потолка прогона. Ключ обвязки, а не поля работы: «тратит
     * ли эта работа деньги прогона» решает тот, кто собирает пайплайн, а не
     * автор работы — та же работа в другом пайплайне может быть обычной.
     * Допустимость только при `on: always`/`on: failure` проверяет линт, не
     * схема: здесь она не видна без соседнего поля `on`.
     */
    budget_exempt: z.boolean().optional(),
    /**
     * Статическая матрица: оси в списки значений (или в строку через запятую —
     * так приходит вход пайплайна). Ключ обвязки: размножить работу решает тот,
     * кто собирает пайплайн. Имена осей, значения и предел экземпляров
     * проверяет разбор (`matrix.ts`) — с сообщением, называющим работу.
     */
    matrix: z
      .record(z.string(), z.union([z.array(z.union([z.string(), z.number(), z.boolean()])).min(1), z.string()]))
      .optional(),
  };

  const JobUseSchema = z
    .object({
      ...SelectionShape,
      uses: z.string(),
      with: z.record(z.string(), z.union([z.string(), z.number(), z.boolean()])).optional(),
      ...WiringShape,
      description: z.string().optional(),
      session: z.enum(['shared', 'per_step']).optional(),
      workspace: JobWorkspaceSchema.optional(),
      env: z.record(z.string(), z.string()).optional(),
      context: z.array(ContextEntrySchema).optional(),
      context_upstream: ContextUpstreamSchema.optional(),
      budget: BudgetSchema.optional(),
      ...SkipExitCodeShape,
      ...ShellShape,
    })
    .strict();

  const JobInlineSchema = z.object({ ...WiringShape, ...JobBodyShape }).strict();

  const JobEntrySchema = z.union([JobUseSchema, JobInlineSchema]);

  /**
   * `cron` объявлен необязательным намеренно: отсутствие поля — это не поломка
   * формы документа, а незаполненная запись расписания, и назвать её должен
   * линт («запись расписания N не содержит обязательного поля cron»), а не общая
   * ошибка схемы, в тексте которой имя поля не звучит. Линт бесплатен и
   * безусловен перед прогоном (`src/parts/pipeline/commands/run.ts`), поэтому запись без
   * `cron` до запуска не доходит.
   */
  const ScheduleTriggerEntrySchema = z
    .object({ cron: z.string().optional(), timezone: z.string().optional() })
    .strict();

  /**
   * Ключ `triggers` заведён с запасом на вторую объявленную, но нереализованную
   * форму запуска — по событию GitHub. В этом изменении внутри него
   * признаётся только `schedule` — `.strict()` отклоняет любой другой вид сам,
   * называя его в сообщении об ошибке (см. `validateDocument`).
   */
  const TriggersSchema = z.object({ schedule: z.array(ScheduleTriggerEntrySchema).optional() }).strict();

  /**
   * Тот же состав, что у секции `project` конфигурации: объявление здесь
   * перекрывает конфигурацию, а не заводит второй формат. Модели значений —
   * буквально те же, что в конфигурации, а не их копия: копии расходятся.
   */
  const ProjectSchema = z
    .object({
      check: CheckCommandSchema.optional(),
      tools: z.array(CheckCommandSchema).min(1).optional(),
      spec: RawSpecSchema.optional(),
      knowledge: RawKnowledgeSchema.optional(),
      edit_paths: z.array(RelativeRepoPathSchema).min(1).optional(),
    })
    .strict();

  /**
   * Цикл по группе работ. Ни `on_exceed`, ни `tokens`, ни `rate_limit_pct`
   * тут нет: бюджет цикла — деньги и время, окно лимита сторожится на уровне
   * прогона, а `.strict()` отклоняет лишнее ключом, а не молчанием.
   * `max_iterations` обязателен, но его отсутствие отклоняет раскрытие, а не
   * схема: путь `loops.<id>.max_iterations` и текст отказа тогда такие же,
   * как у `until`.
   */
  const LoopSchema = z
    .object({
      jobs: z.array(z.string()).min(1),
      while: z.string().optional(),
      max_iterations: count.optional(),
      cost: amount.optional(),
      wallclock: amount.optional(),
    })
    .strict();

  const PipelineDocumentSchema = z
    .object({
      version: z.literal(1).optional(),
      kind: z.literal('pipeline').optional(),
      ...SelectionShape,
      name: z.string().optional(),
      inputs: z.record(z.string(), ParamSchema).optional(),
      workspace: PipelineWorkspaceSchema.optional(),
      env: z.record(z.string(), z.string()).optional(),
      env_files: z.array(z.string()).optional(),
      env_deny: z.array(z.string()).optional(),
      secrets: z.record(SecretNameSchema, SecretDeclarationSchema).optional(),
      context: z.array(ContextEntrySchema).optional(),
      context_upstream: ContextUpstreamSchema.optional(),
      triggers: TriggersSchema.optional(),
      project: ProjectSchema.optional(),
      defaults: z
        .object({
          ...SelectionShape,
          session: z.enum(['shared', 'per_step']).optional(),
          workspace: WorkspaceSchema.optional(),
        })
        .strict()
        .optional(),
      budget: BudgetSchema.optional(),
      ...SkipExitCodeShape,
      ...ShellShape,
      mcp: McpSchema.optional(),
      concurrency: count.optional(),
      fail_fast: z.boolean().optional(),
      jobs: z.record(z.string(), JobEntrySchema),
      loops: z
        .record(z.string().regex(LOOP_NAME_PATTERN, 'имя цикла — слаг: строчные буквы, цифры и дефисы'), LoopSchema)
        .optional(),
    })
    .strict();
  return {
    PredicateSchema,
    AgentStepSchema,
    UsesStepSchema,
    ReviewStepSchema,
    DiscussStepSchema,
    StepSchema,
    BudgetSchema,
    McpSchema,
    ParamSchema,
    ScheduleTriggerEntrySchema,
    TriggersSchema,
    ProjectSchema,
    JobDocumentSchema,
    JobEntrySchema,
    LoopSchema,
    ServicesSchema,
    PipelineDocumentSchema,
  };
}

/**
 * Схемы для одних встроенных предикатов. Ими пользуются генерация публикуемых
 * JSON Schema и все места, куда реестр не доходит; разбор документа берёт
 * схемы от действующего реестра.
 */
const BUILTIN_SCHEMAS = buildDocumentSchemas();

export const StepSchema = BUILTIN_SCHEMAS.StepSchema;
export const JobDocumentSchema = BUILTIN_SCHEMAS.JobDocumentSchema;
export const JobEntrySchema = BUILTIN_SCHEMAS.JobEntrySchema;
export const PipelineDocumentSchema = BUILTIN_SCHEMAS.PipelineDocumentSchema;
// Типы документов выводятся из схем встроенного набора: плагинная ветвь
// добавляет ключ, но не меняет формы остальных полей.
type BuiltinSchemas = typeof BUILTIN_SCHEMAS;

export type PipelineDocument = z.infer<BuiltinSchemas['PipelineDocumentSchema']>;
export type JobDocument = z.infer<BuiltinSchemas['JobDocumentSchema']>;
export type JobEntry = z.infer<BuiltinSchemas['JobEntrySchema']>;
export type RawStep = z.infer<BuiltinSchemas['StepSchema']>;
export type RawAgentStep = z.infer<BuiltinSchemas['AgentStepSchema']>;
export type RawUsesStep = z.infer<BuiltinSchemas['UsesStepSchema']>;
export type RawReviewStep = z.infer<BuiltinSchemas['ReviewStepSchema']>;
export type RawDiscussStep = z.infer<BuiltinSchemas['DiscussStepSchema']>;
/** Предикат в документе: встроенная ветвь либо ключ, внесённый плагином. */
export type RawBuiltinPredicate = z.infer<typeof BuiltinPredicateSchema>;
export type RawPredicate = RawBuiltinPredicate | Readonly<Record<string, unknown>>;
export type RawContextEntry = z.infer<typeof ContextEntrySchema>;
export type RawBudget = z.infer<BuiltinSchemas['BudgetSchema']>;
export type RawMcp = z.infer<BuiltinSchemas['McpSchema']>;
export type RawParam = z.infer<BuiltinSchemas['ParamSchema']>;
export type RawScheduleTrigger = z.infer<BuiltinSchemas['ScheduleTriggerEntrySchema']>;
export type RawTriggers = z.infer<BuiltinSchemas['TriggersSchema']>;
export type RawLoop = z.infer<BuiltinSchemas['LoopSchema']>;
export type RawServices = z.infer<BuiltinSchemas['ServicesSchema']>;
export type RawProject = z.infer<BuiltinSchemas['ProjectSchema']>;

/** Ключи обвязки, недопустимые внутри документа работы. */
export const WIRING_KEYS = [
  'needs',
  'on',
  'if',
  'with',
  'triggers',
  'lane',
  'display',
  'session_group',
  'budget_exempt',
  'matrix',
] as const;
