import { isAbsolute } from 'node:path';

import { z } from 'zod';

// Схема документа `plugins.patch.yml` переехала в ядро (design.md изменения
// `source-tree-microkernel-layout`, Решение 5): формат патча описывает дерево
// строк, а не конфигурацию движка. Реэкспорт сохраняет прежних потребителей
// этого модуля нетронутыми.
export { PluginPatchRowSchema, PluginsPatchDocumentSchema, type PluginPatchRow, type PluginsPatchDocument } from '../../../kernel/tree/patch.js';

export const ModelNameSchema = z.string().trim().min(1).regex(/\S/);
export const EffortSchema = z.string().trim().min(1).regex(/\S/);
export const ModelTierSchema = z.string().regex(
  /^[a-z][a-z0-9_-]*$/,
  'model tier must start with a lowercase letter and contain only lowercase letters, digits, hyphens, and underscores',
);
export const ModelTierSelectionSchema = z.union([
  ModelNameSchema,
  z.object({ model: ModelNameSchema, effort: EffortSchema.optional() }).strict(),
]);
export const ModelTiersSchema = z.record(ModelTierSchema, ModelTierSelectionSchema);

/**
 * Схема конфигурации в «сыром» виде: величины ещё строки, всё необязательно,
 * потому что каждый источник задаёт только свою часть. Приведение к числам
 * выполняется один раз после слияния слоёв — см. finalize.ts.
 *
 * Схемы строгие: неизвестный ключ в конфигурации почти всегда опечатка, и
 * молча проглатывать её дороже, чем отклонить.
 */

const amount = z.union([z.string(), z.number()]);

export const RawRunsSchema = z
  .object({
    root: z.string().optional(),
    keep: amount.optional(),
  })
  .strict();

export const RawWorkspaceSchema = z
  .object({
    mode: z.enum(['cwd', 'worktree', 'copy']).optional(),
    path: z.string().optional(),
  })
  .strict();

export const RawDefaultsSchema = z
  .object({
    agent: z.string().optional(),
    model: z.string().optional(),
    effort: EffortSchema.optional(),
    workspace: RawWorkspaceSchema.optional(),
    session: z.enum(['shared', 'per_step']).optional(),
    concurrency: z.number().int().positive().optional(),
    fail_fast: z.boolean().optional(),
    step_timeout: amount.optional(),
    stall_timeout: amount.optional(),
    stall_action: z.enum(['notify', 'kill']).optional(),
    max_wait: amount.optional(),
  })
  .strict();

export const RawLimitsSchema = z
  .object({
    tokens: amount.optional(),
    cost: amount.optional(),
    wallclock: amount.optional(),
    concurrency: z.number().int().positive().optional(),
    attempts: z.number().int().positive().optional(),
    iterations: z.number().int().positive().optional(),
  })
  .strict();

export const RawContextSchema = z
  .object({
    inline_threshold: amount.optional(),
    max_tokens: amount.optional(),
    note_max_tokens: amount.optional(),
    deny: z.array(z.string()).optional(),
  })
  .strict();

export const RawPermissionsSchema = z
  .object({
    mode: z.string().optional(),
    allow: z.array(z.string()).optional(),
    deny: z.array(z.string()).optional(),
    enforce: z.enum(['inherit', 'strict']).optional(),
  })
  .strict();

/**
 * Имя переменной учётных данных бэкенда (`secrets-keychain-provider`,
 * design.md, решение 2): образец имени переменной окружения. Префикс
 * `BURNEX_` занят движком — тот же довод, что у `env` секрета пайплайна.
 */
const CredentialNameSchema = z
  .string()
  .regex(/^[A-Z_][A-Z0-9_]*$/, 'имя переменной учётных данных — ЗАГЛАВНЫЕ буквы, цифры и подчёркивание')
  // Запрет префикса — тоже образец, а не refine: refine в опубликованную
  // JSON-схему не попадает, и редактор принял бы имя, которое разбор отклонит.
  .regex(/^(?!BURNEX_|STEPCAST_)/, 'префиксы BURNEX_ и STEPCAST_ зарезервированы движком');

/**
 * Запись учётных данных: `provider` и параметры провайдера соседними ключами,
 * та же форма, что у объявления в `secrets:` пайплайна, без `env` — его роль
 * играет ключ записи. Параметры проверяет схема провайдера, а не эта.
 */
const RawCredentialSchema = z.object({ provider: z.string().min(1) }).catchall(z.unknown());

export const RawBackendSchema = z
  .object({
    command: z.string().optional(),
    enabled: z.boolean().optional(),
    default_model: ModelNameSchema.optional(),
    model_tiers: ModelTiersSchema.optional(),
    concurrency: z.number().int().positive().optional(),
    cache_read_weight: z.number().min(0).optional(),
    sessions: z.boolean().optional(),
    structured_output: z.boolean().optional(),
    // Возможность адаптера отсекать настройки вне репозитория и запрещать
    // неназванное — наравне с sessions/structured_output. Флаг «умею», а не
    // желание: выключенный превращает `enforce: strict` в ошибку конфигурации,
    // не в послабление.
    strict_permissions: z.boolean().optional(),
    // Возможность работать с MCP-серверами — то же устройство, что у
    // strict_permissions: флаг говорит, что о бэкенде объявили, возможность
    // адаптера — что он умеет, и расходиться они могут (design.md, решение 6).
    mcp: z.boolean().optional(),
    // Желание, а не возможность: `false` просит адаптер запустить агента без
    // MCP-серверов и коннекторов пользователя (`session-cache-stable-prefix`).
    // Умолчание `true` — окружение пользователя не трогается.
    user_mcp: z.boolean().optional(),
    permissions: RawPermissionsSchema.optional(),
    env: z.record(z.string(), z.string()).optional(),
    credentials: z.record(CredentialNameSchema, RawCredentialSchema).optional(),
  })
  .strict();

/**
 * Сервис триггеров демона (`schedule-catchup-and-keep-awake`): свойства
 * машины, а не репозитория, — секция допустима только в домашнем конфиге
 * (`GLOBAL_ONLY_KEYS`). Включение сервиса и пауза записей — не здесь: это
 * состояние пользователя, которое меняют экран и `burnex schedule`, а
 * переписывать YAML человека из фонового процесса демон не вправе.
 */
export const RawTriggersSchema = z
  .object({
    /** Окно догона пропущенного момента в часах; `0` — только момент текущей минуты. */
    max_catchup_hours: z.number().min(0).optional(),
    /** Держать macOS бодрой (`caffeinate`) на время прогона, запущенного по расписанию. */
    keep_awake: z.boolean().optional(),
  })
  .strict();

export const RawUiSchema = z
  .object({
    port: z.number().int().positive().optional(),
    triggers: RawTriggersSchema.optional(),
  })
  .strict();

/** События, о которых сообщают хуки `notify` (`docs/config.md`, «Уведомления»). */
export const NOTIFY_EVENTS = [
  'decision_waiting',
  'run_failed',
  'run_finished',
  'budget_exceeded',
  'schedule_skipped',
] as const;

export type NotifyEvent = (typeof NOTIFY_EVENTS)[number];

/**
 * Хуки уведомлений: команда оболочки (полезная нагрузка — JSON на stdin) и/или
 * POST вебхука (та же нагрузка телом). Допустимы в обоих слоях: проект
 * вправе позвать свой канал, как вправе объявить `project.check`.
 */
export const RawNotifySchema = z
  .object({
    command: z.string().trim().min(1).optional(),
    webhook: z
      .string()
      .url()
      .refine((value) => /^https?:\/\//.test(value), 'адрес вебхука должен начинаться с http:// или https://')
      .optional(),
    events: z.array(z.enum(NOTIFY_EVENTS)).optional(),
    timeout: amount.optional(),
  })
  .strict();

/**
 * Имя записи таблицы раннеров: тот же образец, каким проверяется имя
 * MCP-сервера (`src/parts/pipeline/document/schema.ts`) — движок строит из него
 * составные идентификаторы (индекс расширений, отчёт `burnex config`), и
 * пробел или точка там неуместны.
 */
const RunnerNameSchema = z
  .string()
  .regex(/^[A-Za-z0-9_-]+$/, 'имя раннера должно состоять из букв, цифр, дефиса и подчёркивания');

/**
 * Запись таблицы раннеров: «имя → argv-префикс» (design.md, решение 4).
 * `command` только списком argv — раннер запускается без оболочки, и правил
 * разбиения строки на слова у движка нет. `extensions` необязателен: запись,
 * добавленная только ради своего `runner:` на шаге, расширений не закрепляет.
 *
 * Необязателен и `command` — но только в отдельном слое: слои сливаются по
 * листьям в обе стороны, и требовать команду в каждом файле значило бы
 * запретить домашнему конфигу закрепить расширение за встроенным раннером,
 * не повторив его команду копией. Что запись, слитая из всех слоёв, команду
 * всё-таки имеет, проверяет `buildRunners` — там, где видны все слои сразу.
 */
export const RawRunnerSchema = z
  .object({
    command: z.array(z.string().trim().min(1).regex(/\S/)).min(1).optional(),
    extensions: z.array(z.string().regex(/^\.\S+$/, 'расширение должно начинаться с точки')).optional(),
    /**
     * Обёртка раннера (`stepcast-configuration`): `burnex:<имя>` — файл,
     * поставляемый пакетом; путь — по правилам значения `script`; `none` —
     * снять унаследованную обёртку. Форма и неизвестное имя проверяются в
     * `buildRunners`, где видны все слои сразу.
     */
    wrapper: z.string().min(1).optional(),
  })
  .strict();

/**
 * Команда проверки репозитория. Пустая строка отклоняется здесь же: пустая
 * команда даёт нулевой код возврата, то есть зелёный гейт на любом коде.
 *
 * Требование записано дважды нарочно. `.trim().min(1)` отвергает строку из
 * одних пробелов в движке; `.regex(/\S/)` говорит то же самое образцом,
 * который переносится в публикуемую JSON Schema. Обрезку JSON Schema выразить
 * не умеет, и без образца редактор принимал бы `check: "   "`, которое движок
 * отклоняет, — опубликованный контракт врал бы о поведении.
 *
 * Модель одна на конфигурацию и на документ пайплайна (`src/parts/pipeline/document/
 * schema.ts`): объявление в пайплайне перекрывает конфигурацию, а не заводит
 * второй формат, и разъехаться этим двум требованиям нечем.
 */
export const CheckCommandSchema = z.string().trim().min(1).regex(/\S/);

/**
 * Относительный путь от корня репозитория: непустой, не абсолютный, без
 * сегмента `..`. Требование не про аккуратность — `dir` раскрывается в
 * границу правок `<dir>/**`, и пустое значение дало бы `changed_only: /**`
 * (петлю без границ), а `..` вывел бы границу за пределы проверяемого
 * дерева.
 *
 * Непустота записана той же парой, что у `CheckCommandSchema`: `.trim()` в
 * модели и образец `\S` в JSON Schema — обрезку опубликованная схема
 * выразить не умеет. Проверки «не абсолютный» и «без ..» идут `.refine()` и
 * в публикуемую схему не переносятся: их отклонение — не то, что редактор
 * обязан подсветить заранее, а разбор конфигурации отклонит и так.
 */
export const RelativeRepoPathSchema = z
  .string()
  .trim()
  .min(1)
  .regex(/\S/)
  .refine((value) => !isAbsolute(value), 'Ожидается относительный путь от корня репозитория')
  .refine(
    (value) => !value.split('/').includes('..'),
    'Путь не может выходить за корень репозитория сегментом ..',
  );

/**
 * Объявление практики спецификации проекта: где лежат документы изменения,
 * по каким правилам они пишутся, каким инструментом заводятся и какой
 * командой проверяются. Каждый ключ необязателен сам по себе — слои
 * конфигурации сливаются по листьям, и репозиторий может объявить часть
 * группы. Умолчаний нет: путь, имя или команда, подставленные за автора,
 * указывали бы в чужом репозитории на несуществующее.
 */
export const RawSpecSchema = z
  .object({
    dir: RelativeRepoPathSchema.optional(),
    rules: RelativeRepoPathSchema.optional(),
    // Та же непустая строка, что и у команды проверки: право, собранное из
    // пустого имени, либо тихо расширяет разрешённое, либо отказывает без
    // причины.
    tool: CheckCommandSchema.optional(),
    // Команда, которой движок проверяет документы изменения, — целиком, как
    // `project.check`, а не имя практики: движок её не разбирает и передаёт
    // оболочке как есть. Слаг изменения приходит переменной `SPEC_CHANGE`
    // (её объявляет работа петли — declare здесь ничего о ней не обязан
    // знать). Ключ не заменяет `tool`: `tool` — только имя для записи права
    // (`Bash(${params.spec_tool} *)`), а команду для исполнения собрать из
    // одного имени нельзя без знания грамматики подкоманд конкретной
    // практики.
    check: CheckCommandSchema.optional(),
  })
  .strict();

/**
 * Объявление практики памяти проекта: каким источником читается знание
 * репозитория, где оно лежит и по каким правилам пишется. Устроено тем же
 * порядком, что `RawSpecSchema`, и по той же причине: движок знает, что у
 * репозитория есть память, но про её раскладку не знает ничего — раскладку
 * знает источник.
 *
 * `provider` — единственный ключ с закрытым перечнем: `fs` — встроенный
 * источник (раскладка описана в docs/knowledge.md), `cmd` — любой свой,
 * названный ключом `command`. Умолчания нет ни у одного ключа: источник,
 * подставленный за автора, читал бы в чужом репозитории несуществующий
 * каталог, а величины (`index_max_tokens`, `spec_index_max_tokens`,
 * `unit_max_tokens`, `stale_after`, `timeout`) умолчания как раз имеют — они
 * про поведение движка и источника, а не про устройство чужого дерева, и
 * объявлены встроенным слоем конфигурации.
 */
export const RawKnowledgeSchema = z
  .object({
    provider: z.enum(['fs', 'cmd']).optional(),
    // Команда своего источника — та же непустая строка, что `check` и
    // `spec.tool`: движок её не разбирает, а передаёт оболочке глаголом
    // первым аргументом.
    command: CheckCommandSchema.optional(),
    dir: RelativeRepoPathSchema.optional(),
    rules: RelativeRepoPathSchema.optional(),
    // Дисциплина памяти: считает только записи единиц знания. Упор в этот
    // предел чинится слиянием единиц, и только им.
    index_max_tokens: amount.optional(),
    // Производная часть оглавления — записи каталогов практики спецификации.
    // Отдельный ключ, потому что число открытых изменений пишущим память не
    // управляется и слиянием единиц знания не чинится (design.md, решение 1).
    spec_index_max_tokens: amount.optional(),
    // Тело одной единицы знания. За него платит каждый отбор по области, а не
    // только оглавление, — предел не зависит от двух других.
    unit_max_tokens: amount.optional(),
    stale_after: amount.optional(),
    timeout: amount.optional(),
  })
  .strict();

/**
 * Объявление репозитория: чем он проверяет себя, какими инструментами, по
 * какой практике спецификации и в каких границах его правят. Каждый ключ
 * объяснён у себя же — общего у них только то, что все необязательны и все
 * рассказывают о репозитории, а не о движке.
 */
/**
 * Каталог вложенного репозитория: та же `RelativeRepoPathSchema`, что у
 * `spec.dir` и `edit_paths`, но с дополнительным отказом символам шаблона
 * глоба (`*`, `?`) — значение здесь конкретный каталог, а не образец, по
 * нему заводится отдельное частное состояние составного якоря и им же
 * префиксуются пути в `changedPaths` и `diff.patch`.
 */
const NestedRepoDirSchema = RelativeRepoPathSchema.refine(
  (value) => !/[*?]/.test(value),
  'Путь не может содержать символы шаблона глоба (*, ?)',
);

/**
 * Объектная форма элемента `nested_repos`: вложенный репозиторий объявляет
 * себя тем же языком, каким корень объявляет себя в секции `project` —
 * `CheckCommandSchema` и `RawSpecSchema` переиспользуются, а не копируются,
 * чтобы диагностика отказа не разошлась с одноимёнными ключами `project`.
 */
export const NestedRepoDeclarationSchema = z
  .object({
    dir: NestedRepoDirSchema,
    check: CheckCommandSchema.optional(),
    // Инструменты этого репозитория — той же моделью, что `project.tools`, и
    // тем же смыслом: имена, а не записи прав. В отличие от `check` и `spec`,
    // ключ не замещает корневой, а дополняет его (`resolveItemRepo`): `git`,
    // `npm` и прочее из корневого перечня верны в любом дереве, а `./gradlew`
    // — только там, где лежит обёртка. Репозиторий, объявивший своё, получает
    // корневое плюс своё; не объявивший — ровно корневое, как до этого ключа.
    tools: z.array(CheckCommandSchema).min(1).optional(),
    spec: RawSpecSchema.optional(),
  })
  .strict();

export type NestedRepoDeclaration = z.infer<typeof NestedRepoDeclarationSchema>;

export const RawProjectSchema = z
  .object({
    check: CheckCommandSchema.optional(),
    // Инструменты репозитория — имена, а не готовые записи прав (форма права
    // знает файл работы, не конфигурация). Список, а не строка с
    // разделителем: разделитель не даёт объявить имя с пробелом (`npm run`,
    // `./gradlew`). Пустой список отклоняется здесь же: объявление, не
    // называющее ни одного инструмента, почти наверняка забытая правка, а не
    // «инструментов нет» — для второго ключ просто не заводят. Каждый элемент
    // — та же непустая строка, что `check` и `spec.tool`
    // (`CheckCommandSchema` переиспользуется, а не копируется); пробел внутри
    // значения намеренно допущен теми же причинами.
    tools: z.array(CheckCommandSchema).min(1).optional(),
    spec: RawSpecSchema.optional(),
    // Практика памяти репозитория: чем читается знание, где лежит, по каким
    // правилам пишется. Соседствует со `spec` не случайно — это второе
    // объявление того же рода: движок узнаёт, что практика есть, и не узнаёт,
    // как она устроена.
    knowledge: RawKnowledgeSchema.optional(),
    // Границы правок репозитория: пути и шаблоны глоба от корня, правка
    // которых и есть работа над ним. Модель — `RelativeRepoPathSchema`, та
    // же, что у `spec.dir`: пути в предикат `changed_only` приходят
    // сравнением двух снимков дерева (`git diff-tree --name-only`) и потому
    // всегда относительны корню рабочего дерева — абсолютный путь и путь с
    // `..` не совпали бы ни с одним из них никогда, то есть были бы тихо
    // бесполезной записью, а не расширенной границей. Шаблоны глоба
    // (`src/**`) модель пропускает беспрепятственно.
    //
    // Список между слоями заменяется целиком (ключ не входит ни в
    // `UNION_LIST_KEYS`, ни в `TIGHTEN_ONLY_KEYS`) — так же, как `tools`:
    // граница одного репозитория не «дополняется» соседним слоем, а задаётся
    // им заново. Пустой список отклоняется той же причиной, что `tools: []`,
    // — объявление, не называющее ни одного пути, почти наверняка забытая
    // правка, а не «границ нет»: для последнего ключ просто не заводят.
    edit_paths: z.array(RelativeRepoPathSchema).min(1).optional(),
    // Вложенные репозитории дерева: каждый элемент называет каталог,
    // который сам является рабочим деревом git — строкой, как раньше, либо
    // объектом `{ dir, check, spec }`, где репозиторий заодно объявляет
    // свою команду проверки и практику спецификации (`NestedRepoDeclarationSchema`).
    // Обе формы называют один и тот же каталог: второго места, где
    // перечислены те же пути, изменение сознательно не заводит (design.md,
    // решение 7). Пустой список отклоняется той же причиной, что `tools: []`
    // и `edit_paths: []`; повтор каталога — в любой из форм — тоже отказ
    // разбора (`canonicalizeNestedRepos` в resolve.ts), потому что два
    // объявления одного каталога несравнимы по приоритету между собой.
    //
    // В отличие от соседей по секции, у ключа нет пайплайнового слоя
    // (`ProjectSchema` в src/parts/pipeline/document/schema.ts его не заводит) и он
    // не публикуется подстановкой `${project.*}`: состав описывает форму
    // состояния дерева, которая обязана быть одна на дерево, а не
    // значение, которое документ пайплайна вправе переопределить или
    // куда-то вставить. Та же причина закрывает объявления самих вложенных
    // репозиториев (`check`/`spec` объектной формы) от подстановки: значений
    // тут по числу репозиториев, и выбрать из них нечем, пока не выбран
    // пункт очереди.
    nested_repos: z.array(z.union([NestedRepoDirSchema, NestedRepoDeclarationSchema])).min(1).optional(),
    // Режим доставки правки кабинета агентом (`ui-proposals`, `stepcast-
    // configuration`): `queue` (умолчание) ставит предложение в очередь,
    // `direct` пишет цель немедленно. Ключ репозитория, не машины: попадает в
    // `PROJECT_ONLY_KEYS` тем же хвостовым шаблоном `project.**`, отдельной
    // строки не заводит.
    proposals: z.enum(['queue', 'direct']).optional(),
  })
  .strict();

/**
 * Запись контекста — одна схема для документа пайплайна (`context` шага,
 * работы, корня) и для профиля агента (`agents.<имя>.context`). Живёт здесь,
 * а не в схеме документа: схема документа импортирует схему конфигурации, и
 * обратный импорт замкнул бы цикл.
 */
export const ContextEntrySchema = z.union([
  z.string(),
  z
    .object({
      path: z.string(),
      mode: z.enum(['inline', 'reference', 'auto']).optional(),
      // Только у формы объектом: строковая запись — это короткая форма для
      // «как получится», и требование совпадений в ней негде выразить.
      required: z.boolean().optional(),
    })
    .strict(),
  z.object({ text: z.string() }).strict(),
  // Материалы пункта очереди: путь называет JSON-файл записи пункта, из
  // которого движок берёт только `goal` и `details`. Лишние ключи — отказ:
  // `required` и прочее из формы `path` здесь нечем исполнить.
  z
    .object({
      item_refs: z.string(),
      mode: z.enum(['inline', 'reference', 'auto']).optional(),
    })
    .strict(),
  // Запись, разрешаемая источником знания. Три формы селектора и ни одной
  // сверх них: свободный запрос (`query`) потребовал бы от источника
  // недетерминированного отбора, а воспроизводимость прогона в движке стоит
  // выше удобства формулировки.
  //
  // `scope` и `id` принимают строку и список: список нужен подстановке
  // `${project.edit_paths}`, которая раскрывается по элементу на значение и
  // в скалярном поле не раскрывается вовсе.
  z
    .object({
      knowledge: z.union([
        z.literal('index'),
        z
          .object({
            scope: z.union([z.string(), z.array(z.string())]).optional(),
            id: z.union([z.string(), z.array(z.string())]).optional(),
            budget: amount.optional(),
          })
          .strict(),
      ]),
    })
    .strict(),
]);

/**
 * Запись выбора пользователя для пайплайна или шага (`agent-policy-and-pipeline-agents`,
 * design.md, решение 2): частичный выбор, любое поле необязательно, но хотя бы
 * одно названо. `model` и `model_tier` вместе отклоняются: в документе
 * пайплайна `model` молча побеждает tier, но в записи пользователя пара почти
 * наверняка след двух правок с экрана, и о намерении можно только гадать.
 *
 * Оба ограничения — `refine`, а в публикуемую схему он не попадает; поэтому
 * они же дописаны в `.meta`, тем же приёмом, что у манифеста плагина, иначе
 * редактор принимал бы записи, которые разбор отклонит.
 */
export const AgentSelectionSchema = z
  .object({
    agent: z.string().min(1).regex(/\S/).optional(),
    model: ModelNameSchema.optional(),
    model_tier: ModelTierSchema.optional(),
    effort: EffortSchema.optional(),
  })
  .strict()
  .refine((value) => Object.keys(value).length > 0, {
    message: 'запись выбора пуста: назовите хотя бы одно из agent, model, model_tier, effort',
  })
  .refine((value) => value.model === undefined || value.model_tier === undefined, {
    message: 'запись выбора называет и model, и model_tier: оставьте одно из двух',
  })
  .meta({ minProperties: 1, not: { required: ['model', 'model_tier'] } });

export type AgentSelection = z.infer<typeof AgentSelectionSchema>;

/**
 * Ключи записей — имя пайплайна, идентификатор работы и шага. Точка в ключе
 * запрещена: слияние слоёв идёт по точечным путям (`merge.ts`), и ключ с точкой
 * развалился бы на два уровня. Имя пайплайна с точкой записью не адресуется.
 */
const AgentEntryKeySchema = z
  .string()
  .min(1)
  .regex(/^[^.]+$/, 'ключ записи выбора не может содержать точку');

/**
 * Имя профиля агента (`agent-profiles`, design.md, решение 1) — тот же образец,
 * что у имени уровня модели. Отказы на `default` и на имени бэкенда — в
 * разрешении конфигурации (`buildAgentProfiles`): имена подключённых бэкендов
 * схема одного файла не видит.
 */
export const ProfileNameSchema = z.string().regex(
  /^[a-z][a-z0-9_-]*$/,
  'имя профиля должно начинаться со строчной буквы и состоять из строчных букв, цифр, дефиса и подчёркивания',
);

/**
 * Профиль агента: бэкенд, модель либо уровень, effort и контекст, который
 * получает каждый агентский шаг этого профиля. `model` и `model_tier` вместе
 * отклоняются тем же правилом, что у записи выбора; `context` — те же записи,
 * что `context` шага.
 */
export const AgentProfileSchema = z
  .object({
    backend: z.string().trim().min(1).regex(/\S/),
    model: ModelNameSchema.optional(),
    model_tier: ModelTierSchema.optional(),
    effort: EffortSchema.optional(),
    context: z.array(ContextEntrySchema).optional(),
  })
  .strict()
  .refine((value) => value.model === undefined || value.model_tier === undefined, {
    message: 'профиль называет и model, и model_tier: оставьте одно из двух',
  })
  .meta({ not: { required: ['model', 'model_tier'] } });

export type RawAgentProfile = z.infer<typeof AgentProfileSchema>;

export const AgentPolicySchema = z.enum(['force', 'fallback']);
export type AgentPolicy = z.infer<typeof AgentPolicySchema>;

export const RawConfigSchema = z
  .object({
    version: z.literal(1).optional(),
    kind: z.literal('config').optional(),
    runs: RawRunsSchema.optional(),
    defaults: RawDefaultsSchema.optional(),
    limits: RawLimitsSchema.optional(),
    env_deny: z.array(z.string()).optional(),
    context: RawContextSchema.optional(),
    /**
     * Модули плагинов, расширяющих движок (`docs/plugins.md`). Ключ допустим в
     * обоих слоях и между ними объединяется: глобальный называет машинное
     * (адаптер бэкенда, установленный на этой машине), проектный — то, от чего
     * зависит пайплайн репозитория. Пустой список отклоняется — объявление, не
     * объявляющее ничего, забытая правка, а не осмысленное значение.
     */
    plugins: z.array(z.string().min(1).regex(/\S/, 'модуль плагина не может быть пустым')).min(1).optional(),
    backends: z.record(z.string(), RawBackendSchema).optional(),
    // Таблица раннеров допустима в обоих слоях (в отличие от
    // `backends.*.command`): раннер обычно имя в PATH, и зависимость проекта
    // от него — законное содержимое проектного конфига (design.md, решение 6).
    runners: z.record(RunnerNameSchema, RawRunnerSchema).optional(),
    ui: RawUiSchema.optional(),
    notify: RawNotifySchema.optional(),
    project: RawProjectSchema.optional(),
    /**
     * Кто сильнее, документ пайплайна или выбор пользователя (`defaults.agent`,
     * `pipeline_agents`, `step_agents`). Умолчание `force` — встроенный слой.
     */
    agent_policy: AgentPolicySchema.optional(),
    /**
     * Профили агентов (`agent-profiles`): имя → бэкенд, модель или уровень,
     * effort и контекст. Между слоями профиль заменяется целиком
     * (`REPLACE_WHOLE_KEYS`).
     */
    agents: z.record(ProfileNameSchema, AgentProfileSchema).optional(),
    /** Выбор пользователя для пайплайна по `name` его документа. */
    pipeline_agents: z.record(AgentEntryKeySchema, AgentSelectionSchema).optional(),
    /** Выбор пользователя для шага: пайплайн → работа → шаг. */
    step_agents: z
      .record(AgentEntryKeySchema, z.record(AgentEntryKeySchema, z.record(AgentEntryKeySchema, AgentSelectionSchema)))
      .optional(),
  })
  .strict();

export type RawConfig = z.infer<typeof RawConfigSchema>;
export type RawBackend = z.infer<typeof RawBackendSchema>;

/**
 * Ключи, допустимые только в глобальном конфиге. Проектный конфиг лежит в
 * репозитории и попадает в ревью, поэтому машинно-зависимым путям там не место.
 * Шаблон `*` совпадает с одним сегментом пути.
 */
export const GLOBAL_ONLY_KEYS = [
  'runs.root',
  'backends.*.command',
  'backends.*.credentials.**',
  // Сон, `caffeinate` и окно догона — свойства машины: клон репозитория не
  // вправе решать, будить ли чужой ноутбук.
  'ui.triggers.**',
] as const;

/**
 * Ключи, допустимые только в проектном конфиге. Глобальный конфиг общий всем
 * репозиториям машины и не может объявлять команду одного из них.
 *
 * Хвостовая форма `**` — «этот ключ и всё под ним». Перечисление уровней
 * (`project.*`, `project.*.*`) не годится: `matchesKeyPattern` сравнивает
 * пути посегментно и требует равной длины, а значит каждое новое углубление
 * секции `project` (как `project.spec.dir`) открывало бы дыру в глобальном
 * конфиге молча, пока про него не вспомнят здесь.
 */
export const PROJECT_ONLY_KEYS = ['project.**'] as const;

/** Списки, которые между слоями объединяются, а не заменяются. */
export const UNION_LIST_KEYS = ['env_deny', 'context.deny', 'plugins'] as const;

/**
 * Записи, которые ближний слой заменяет целиком, а не по листьям: профиль,
 * склеенный из `backend` одного файла и `context` другого, — агент, которого
 * не объявлял никто (`agent-profiles`, design.md, решение 1).
 */
export const REPLACE_WHOLE_KEYS = ['agents.*'] as const;

/**
 * Потолки, которые вправе поднять домашний конфиг пользователя
 * (`~/.burnex/config.yml`) — и только он: это величины, в которые упирается
 * длинный прогон (время, деньги, трафик токенов), а не устройство прогона.
 * Проектный конфиг лежит в репозитории и приезжает вместе с чужим пайплайном,
 * поэтому поднять себе потолок он не может, как и флаг, и документ пайплайна.
 */
export const HOME_RAISABLE_KEYS = ['limits.tokens', 'limits.cost', 'limits.wallclock'] as const;

/** Потолки: между слоями берётся строжайшее значение, поднять их снизу нельзя. */
export const TIGHTEN_ONLY_KEYS = [
  'limits.tokens',
  'limits.cost',
  'limits.wallclock',
  'limits.concurrency',
  'limits.attempts',
  'limits.iterations',
] as const;
