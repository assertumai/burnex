import type { BackendConfig } from '../config/resolve.js';
import type { McpServers, Permissions } from '../document/model.js';
import type { CostSource, Usage } from '../run/journal/schema.js';
import { describeMissingBinary } from './binary.js';

/**
 * Контракт адаптера агентского бэкенда.
 *
 * Ни одна строка движка не знает про флаги конкретного CLI. Это не чистота
 * ради чистоты: если флаги протекут наружу, поддержка второго бэкенда
 * превратится в ветвления по всему коду.
 */

export interface BackendCapabilities {
  /** Умеет продолжать сессию по идентификатору. */
  readonly sessions: boolean;
  /** Умеет отдавать структурированный вывод по переданной схеме. */
  readonly structuredOutput: boolean;
  /** Умеет применять `enforce: strict` — отсекать настройки вне репозитория и запрещать неназванное. */
  readonly strictPermissions: boolean;
  /**
   * Умеет транслировать объявление MCP-серверов в параметры запуска.
   * Обязательное поле, а не необязательное с умолчанием: адаптер плагина,
   * написанный до появления этой возможности, обязан объявить её явно —
   * молчаливое «нет» для чужого адаптера неотличимо от забытого поля.
   */
  readonly mcp: boolean;
  /** Умеет передать reasoning effort выбранному агентскому CLI. */
  readonly effort?: boolean;
  /**
   * Сообщает ли бэкенд цену вызова сам (`reported_cost_usd`). Необязательное
   * поле: отсутствие значит «неизвестно» и для проверки на старте
   * приравнивается к `false` — у чужого адаптера лучше лишнее предупреждение,
   * чем молчание о шаге, который денежный потолок не защищает.
   */
  readonly reportsCost?: boolean;
  /**
   * Кто выдаёт идентификатор сессии. `'engine'` — движок заводит его до
   * запуска и передаёт бэкенду (Claude Code принимает `--session-id`).
   * `'backend'` — идентификатор нити заводит сам бэкенд и сообщает его
   * первой записью потока (`BackendEvent` с `kind: 'session_started'`);
   * движок способен передать его обратно только на продолжении, когда он
   * уже известен (design.md, решение 3). Обязательное поле, а не
   * необязательное с умолчанием, — по прецеденту `mcp`: молчаливое «engine»
   * для чужого адаптера неотличимо от забытого поля, а перепутанное
   * направление стоило бы попытки продолжения несуществующей у бэкенда нити.
   */
  readonly sessionIdSource: 'engine' | 'backend';
  /**
   * Умеет начать новую сессию форком существующей: новая помнит исходный
   * диалог, исходная не меняется (`review-defend`, решение 4). Необязательное
   * поле: отсутствие — «не умеет», и движок такому адаптеру `forkFrom` не
   * передаёт; защитник ревью идёт свежим агентом с причиной `no_fork`.
   */
  readonly forkSessions?: boolean;
  /**
   * Бэкенд надёжно отдаёт итоговый текст ответа, и схему вызова держит движок:
   * дописывает её в промпт, берёт последний JSON-блок текста и проверяет той
   * же схемой (`backend-structured-output`, решения 1–4). Нужна адаптеру без
   * нативного `structuredOutput` (Cursor, Copilot); при обеих возможностях
   * главнее нативная. Необязательное поле: отсутствие — «не умеет».
   */
  readonly schemaFromText?: boolean;
  /**
   * Нативная схема входит в начало запроса (у Claude Code `--json-schema` —
   * инструмент `StructuredOutput`): новая или другая схема заставляет бэкенд
   * заново записать историю сессии в кеш. Тогда агентский вызов в сессии
   * держит схему текстом (`session-cache-stable-prefix`, решение 1).
   */
  readonly schemaInPrefix?: boolean;
  /**
   * Адаптер умеет исполнить `user_mcp: false` — запустить агента без
   * MCP-серверов и коннекторов пользователя (`session-cache-stable-prefix`,
   * решение 3).
   */
  readonly isolateUserMcp?: boolean;
}

/**
 * Режим схемы для агентского вызова (шаг, участник `review`, ход защиты):
 * на бэкенде с сессиями, чья нативная схема входит в начало запроса, — текст,
 * иначе тот же выбор, что `structuredOutputMode`. Судья сюда не ходит: его
 * сессия всегда новая, и нативная схема кеша не ломает.
 */
export function callSchemaMode(capabilities: BackendCapabilities): 'native' | 'text' | undefined {
  const mode = structuredOutputMode(capabilities);
  if (mode === 'native' && capabilities.schemaInPrefix === true && capabilities.schemaFromText === true && capabilities.sessions) {
    return 'text';
  }
  return mode;
}

/**
 * Каким путём вызов получит структуру по схеме: нативным флагом CLI,
 * проверкой итогового текста движком либо никаким. Единственное место, где
 * решается приоритет, — его спрашивают исполнение, судья, предстарт, линт и
 * выбор защитника.
 */
export function structuredOutputMode(capabilities: BackendCapabilities): 'native' | 'text' | undefined {
  if (capabilities.structuredOutput) return 'native';
  if (capabilities.schemaFromText === true) return 'text';
  return undefined;
}

export interface AgentInvocation {
  readonly prompt: string;
  readonly cwd: string;
  readonly model?: string;
  readonly effort?: string;
  readonly sessionId?: string;
  /** true — продолжить существующую сессию, false — начать с этим идентификатором. */
  readonly resumeSession: boolean;
  /**
   * Начать сессию форком сессии с этим идентификатором (`review-defend`,
   * решение 4). Приходит только адаптеру с `forkSessions` и только пока
   * сессия псевдонима не начата — то есть с `resumeSession: false`; новый
   * идентификатор — `sessionId` (движок выдаёт сам) либо запись потока
   * (бэкенд выдаёт сам).
   */
  readonly forkFrom?: string;
  readonly outputSchemaPath?: string;
  readonly permissions?: Permissions;
  /** Действующее для шага объявление MCP-серверов — своё либо унаследованное. */
  readonly mcpServers?: McpServers;
  /** Каталог черновиков работы: доступен бэкенду, только когда права заявлены жёстким режимом. */
  readonly scratchDir?: string;
}

export interface LaunchSpec {
  readonly command: readonly string[];
  /** Промпт уходит через stdin: контекст легко перерастает предел аргументов. */
  readonly stdin: string;
  readonly env?: Readonly<Record<string, string>>;
}

/**
 * Классы отказа бэкенда — то, что движок обрабатывает иначе, чем обычный
 * отказ шага. Перечень закрыт: каждому классу отвечает своя политика, и
 * расширять его — решение того же веса, что смена кодов возврата.
 *
 * - `rate_limit` — упор в окно лимита подписки: ждать сброса либо остановить
 *   прогон (`on_exceed`);
 * - `unauthenticated` — отказ аутентификации: остановка с указанием, что
 *   чинить;
 * - `transient` — временный сбой на стороне бэкенда или сети (перегрузка,
 *   5xx, обрыв соединения, DNS): повтор с нарастающей паузой, без расхода
 *   объявленных `attempts`;
 * - `context_overflow` — запрос не помещается в окно контекста модели;
 * - `invalid_request` — бэкенд отклонил запрос как некорректный.
 *
 * Последние два повтором с тем же входом не лечатся: попытки шага на них
 * прекращаются. Всё остальное движок обрабатывает как обычный отказ шага.
 */
export type BackendRefusalClass =
  | 'rate_limit'
  | 'unauthenticated'
  | 'transient'
  | 'context_overflow'
  | 'invalid_request';

export interface BackendRefusal {
  readonly class: BackendRefusalClass;
  /** Сообщение бэкенда как есть, без пересказа: причина шага должно быть его показывать. */
  readonly message: string;
  /** Код состояния ответа, если бэкенд его назвал. */
  readonly statusCode?: number;
  /** Разобранный момент сброса окна лимита, миллисекунды эпохи. */
  readonly resetAt?: number;
}

/**
 * Один поднятый бэкендом MCP-сервер, как его сообщила запись `init`.
 * `connected: false` — сервер объявлен настройками бэкенда, но не подключён.
 */
export interface McpServerStatus {
  readonly name: string;
  readonly connected: boolean;
}

export type BackendEvent =
  | {
      readonly kind: 'init';
      readonly data: Record<string, unknown>;
      /**
       * Разобранный состав серверов рядом с сырыми данными — `undefined`,
       * когда запись состава не несёт вовсе (старый CLI, чужой адаптер):
       * несообщённое не значит «серверов нет», и сверять с объявленным
       * тогда нечего (design.md, решение 7).
       */
      readonly mcpServers?: readonly McpServerStatus[];
      /**
       * Идентификатор сессии, если бэкенд называет его той же записью, что и
       * начало разговора (Codex: `thread.started` с `thread_id`). `parseLine`
       * отдаёт одно событие на строку и состояния между строками не держит —
       * экземпляр адаптера один на прогон и обслуживает одновременные шаги, —
       * поэтому разнести такую запись на `init` и `session_started` нечем.
       * Движок обрабатывает поле так же, как `session_started`.
       */
      readonly sessionId?: string;
    }
  | {
      readonly kind: 'tool_use';
      readonly name: string;
      readonly input: unknown;
      /** Claude attaches usage to the same assistant message as the tool call. */
      readonly usage?: Partial<Usage>;
      /** Stable within duplicate stream records of one Claude model turn. */
      readonly messageId?: string;
    }
  | { readonly kind: 'usage'; readonly usage: Partial<Usage>; readonly messageId?: string }
  | {
      readonly kind: 'result';
      readonly text?: string;
      readonly structured?: unknown;
      readonly usage?: Partial<Usage>;
      readonly failed?: boolean;
      readonly refusal?: BackendRefusal;
      /** Отказы бэкенда в разрешении на вызов инструмента за эту попытку. */
      readonly permissionDenials?: readonly PermissionDenial[];
    }
  /**
   * Кусок текстового ответа: одна строка stdout CLI, который печатает простой
   * текст, а не поток записей. Движок копит куски попытки и склеивает их через
   * перевод строки, отсекая пустые куски по краям; `result` с текстом главнее. Копить строки самому адаптеру
   * нельзя: экземпляр один на прогон и обслуживает одновременные шаги, их
   * строки перемешались бы.
   */
  | { readonly kind: 'text'; readonly text: string }
  | { readonly kind: 'unparsed'; readonly line: string }
  | { readonly kind: 'ignored' }
  | {
      readonly kind: 'session_started';
      /** Идентификатор нити, как его завёл и назвал сам бэкенд. */
      readonly sessionId: string;
    };

/** Один отказ бэкенда в разрешении на вызов инструмента. */
export interface PermissionDenial {
  readonly tool: string;
  readonly input: unknown;
}

/** Имя предиката, которым отказ бэкенда попадает в результаты предикатов. */
export const BACKEND_REFUSAL_PREDICATE = 'backend_refusal';

/**
 * Имя предиката, которым попадает в результаты отказ запуска самого CLI
 * бэкенда — шага или судьи: команды нет, она не исполняема либо процесс не
 * завёлся. Повтором не лечится — попытки шага на нём прекращаются.
 */
export const BACKEND_UNAVAILABLE_PREDICATE = 'backend_unavailable';

/** Коды ошибки запуска, означающие «команды нет либо она не исполняема». */
const MISSING_BINARY_CODES = new Set(['ENOENT', 'EACCES', 'ENOEXEC']);

/**
 * Причина отказа запуска CLI бэкенда — что именно не запустилось, у какого
 * бэкенда и чем это чинится. `error` — ошибка запуска, как её назвал процесс.
 */
export function describeSpawnFailure(
  backend: string,
  binary: string,
  error: { readonly message: string; readonly code?: string } | undefined,
): string {
  const missing = describeMissingBinary(backend, binary);
  if (error === undefined || (error.code !== undefined && MISSING_BINARY_CODES.has(error.code))) {
    return `${missing.message}. ${missing.hint}`;
  }
  return `CLI бэкенда ${backend} не удалось запустить (${binary}): ${error.message}. Проверить окружение — burnex doctor`;
}

/** Есть ли среди результатов попытки отказ запуска CLI бэкенда. */
export function hasBackendUnavailable(results: readonly { readonly predicate: string }[]): boolean {
  return results.some((item) => item.predicate === BACKEND_UNAVAILABLE_PREDICATE);
}

/**
 * Человекочитаемая причина отказа — одна на все места, где отказ виден
 * пользователю: запись попытки, причина шага и работы, вывод `stepcast
 * status`. Способ починки живёт здесь же: иначе он доходит только до той
 * записи, где его написали, а до остальных — нет.
 */
export function describeRefusal(refusal: BackendRefusal): string {
  // Текст CLI нередко уже кончается точкой: вторая точка перед способом починки лишняя.
  const said = refusal.message.replace(/[.\s]+$/, '');
  switch (refusal.class) {
    case 'unauthenticated':
      return `отказ аутентификации бэкенда: ${said}. Обновите аутентификацию бэкенда и возобновите прогон командой burnex resume.`;
    case 'transient':
      return `временный сбой бэкенда: ${refusal.message}`;
    case 'context_overflow':
      return `запрос не помещается в окно контекста модели: ${said}. Повтор с тем же входом не поможет: сократите контекст шага (context, выходы прошлых работ) либо начните разговор заново (session: per_step).`;
    case 'invalid_request':
      return `бэкенд отклонил запрос как некорректный: ${said}. Повтор с тем же входом не поможет: проверьте модель и параметры шага.`;
    case 'rate_limit': {
      const resets =
        refusal.resetAt === undefined ? '' : `; окно сбросится ${new Date(refusal.resetAt).toISOString()}`;
      return `упор в окно лимита подписки бэкенда: ${refusal.message}${resets}`;
    }
  }
}

/**
 * Достать классификацию отказа из результатов предикатов попытки. Работает
 * одинаково для отказа самого шага и отказа судьи внутри него: оба кладут
 * классификацию в `actual` записи с этим именем предиката.
 */
export function extractRefusal(
  results: readonly { readonly predicate: string; readonly actual?: unknown }[],
): BackendRefusal | undefined {
  const found = results.find((item) => item.predicate === BACKEND_REFUSAL_PREDICATE);
  return found?.actual as BackendRefusal | undefined;
}

/**
 * Завершившийся отказом вызов CLI — то, по чему адаптер классифицирует отказ,
 * не оставивший классификации в потоке (`BackendAdapter.classifyFailure`).
 */
export interface BackendFailure {
  readonly exitCode: number | null;
  /** Хвост stderr процесса: причина отказа CLI почти всегда в последних строках. */
  readonly stderr: string;
  /** Текст последней записи потока, которой бэкенд сообщил об ошибке, если такая была. */
  readonly message?: string;
}

export interface BackendAdapter {
  readonly name: string;
  readonly capabilities: BackendCapabilities;
  /**
   * Исполняемый файл CLI, как он будет назван запуску: имя для поиска по
   * `PATH` либо путь. По нему движок до первого шага проверяет, что CLI
   * вообще запускается. Необязательное поле: адаптер, который его не назвал,
   * предстартовой проверки не получает, и отсутствие CLI обнаружится на
   * первом вызове.
   */
  readonly binary?: string;
  /** Собрать запуск. Здесь и только здесь живут флаги конкретного CLI. */
  launch(invocation: AgentInvocation): LaunchSpec;
  /**
   * Разобрать одну строку потока. Неизвестная запись возвращает `ignored`,
   * неразбираемая — `unparsed`: бэкенды обновляются сами и добавляют поля,
   * и падать от нового поля недопустимо. При исполнении движок передаёт
   * тот же вызов, что получил launch.
   */
  parseLine(line: string, invocation?: AgentInvocation): BackendEvent;
  /**
   * Классифицировать отказ вызова, который завершился ненулевым кодом и не
   * оставил классификации в потоке: CLI упал раньше, чем успел написать
   * конверт результата (сеть, DNS), либо причину назвал только stderr.
   * `undefined` — обычный отказ шага. Необязательный метод: без него такой
   * отказ всегда обычный.
   */
  classifyFailure?(failure: BackendFailure): BackendRefusal | undefined;
  /**
   * Поля объявленных прав, которые адаптер примет и не применит. Движок
   * называет их событием `backend.degraded` до первого шага: объявленная и
   * молча не действующая граница хуже отсутствующей. Необязательный метод:
   * адаптер, который отказывает на неподдерживаемом объявлении либо
   * применяет его целиком, метода не заводит.
   */
  ignoredPermissions?(permissions: Permissions): readonly string[];
}

/** Один уровень effort, который CLI объявил для конкретной модели. */
export interface BackendEffort {
  readonly name: string;
  readonly description?: string;
}

/** Одна модель, которую CLI назвал сам, — подсказка странице, а не перечень допустимого. */
export interface BackendModel {
  /** Имя, которое уйдёт в `--model` / `-m` и ляжет в конфигурацию. */
  readonly name: string;
  /** Человекочитаемое имя от CLI; сохраняется всё равно `name`. */
  readonly label?: string;
  /** Пояснение от CLI, если оно было: показывается рядом, но не сохраняется. */
  readonly title?: string;
  readonly defaultEffort?: string;
  readonly efforts?: readonly BackendEffort[];
}

/** Ответ пробы перечисления моделей — то же, что отдаёт исполненный процесс. */
export interface ProbeOutput {
  readonly stdout: string;
  readonly stderr: string;
  readonly exitCode: number | null;
}

/**
 * Перечисление моделей бэкенда — необязательный вклад рядом с `defaults`
 * (`BackendContribution.models`), а не метод адаптера: список спрашивают, не
 * исполняя ни одного шага, и заводить ради него адаптер незачем.
 *
 * `probe` только описывает запуск — как `launch` — и ничего не исполняет: его
 * ведёт движок под тем же надзором, что и шаг (`runProcess`, argv без
 * оболочки, таймаут). Плагин, заведший собственный `spawn`, мог бы подвесить
 * демон, который его опрашивает (design.md, решение 2).
 *
 * Разбор при этом остаётся у вклада: формат ответа CLI — знание вклада, а не
 * движка. Пустой список от `parse` — честное «не распознано», а не «моделей
 * нет» (design.md, решение 6).
 */
export interface ModelDiscovery {
  /** Чем спросить у CLI. Та же форма, что у запуска шага. */
  probe(config: BackendConfig): LaunchSpec;
  /** Разобрать ответ. Пустой список — «не распознано». */
  parse(output: ProbeOutput): readonly BackendModel[];
}

/** Пустой расход: несообщаемые поля остаются null, а не нулём. */
export function emptyUsage(backend: string, model: string | undefined, wallclockMs: number): Usage {
  return {
    backend,
    ...(model === undefined ? {} : { model }),
    tokens_in: null,
    tokens_out: null,
    cache_read: null,
    cache_write: null,
    wallclock_ms: wallclockMs,
  };
}

/**
 * Слить частичные сведения о расходе, не подменяя отсутствующее нулём.
 *
 * `peak_prefix_tokens` — исключение из общего правила «патч перезаписывает
 * поле»: он копится максимумом, а не последним значением. Итоговая запись
 * `result` бэкенда не несёт пика вовсе (его считает только код движка), но
 * если когда-нибудь понесёт — меньшее значение не должно затереть уже
 * накопленный больший пик попытки.
 */
export function mergeUsage(base: Usage, patch: Partial<Usage> | undefined): Usage {
  if (patch === undefined) return base;
  const out: Usage = { ...base };
  for (const [key, value] of Object.entries(patch)) {
    if (value === undefined) continue;
    if (key === 'peak_prefix_tokens') {
      out.peak_prefix_tokens = maxOptional(base.peak_prefix_tokens, value as number);
      continue;
    }
    (out as Record<string, unknown>)[key] = value;
  }
  return out;
}

/**
 * Цена вызова из нарастающей цены сессии (`session_cost_usd`): минус то, что
 * сессия стоила до него (`before`; у новой сессии — ноль). Неизвестная
 * прежняя цена оставляет нарастающую как есть: для потолка завысить лучше,
 * чем занизить. Запись без нарастающей цены не меняется.
 */
export function withCallCost(patch: Partial<Usage>, before: number | undefined): Partial<Usage> {
  const total = patch.session_cost_usd;
  if (total === undefined) return patch;
  return { ...patch, reported_cost_usd: before === undefined ? total : Math.max(0, total - before) };
}

/**
 * Сложить расход двух независимых вызовов — шага и вызванного им судьи.
 * В отличие от `mergeUsage` (патч поверх того же потока), здесь складываются
 * показания двух разных процессов: несообщаемое поле остаётся несообщаемым,
 * только если оно таким было у обоих, иначе за него считается то, что есть.
 */
export function sumUsage(base: Usage, addition: Usage): Usage {
  // Суммируется *сообщённая* цена, как и прежде: сырое поле остаётся тем,
  // что сказал бэкенд. Действующая цена считается отдельно ниже.
  const reported = sumOptional(base.reported_cost_usd, addition.reported_cost_usd);
  const effective = [effectiveCost(base), effectiveCost(addition)].filter((part) => part !== undefined);
  const cost = effective.length === 0 ? undefined : effective.reduce((sum, part) => sum + part.usd, 0);
  const sources = new Set(effective.map((part) => part.source));
  const source: CostSource | undefined =
    sources.size === 0 ? undefined : sources.size === 1 ? [...sources][0]! : 'mixed';
  const peak = maxOptional(base.peak_prefix_tokens, addition.peak_prefix_tokens);
  return {
    backend: base.backend,
    ...((addition.pricing ?? base.pricing) === undefined ? {} : { pricing: addition.pricing ?? base.pricing }),
    ...(base.model === undefined ? {} : { model: base.model }),
    tokens_in: sumNullable(base.tokens_in, addition.tokens_in),
    tokens_out: sumNullable(base.tokens_out, addition.tokens_out),
    cache_read: sumNullable(base.cache_read, addition.cache_read),
    cache_write: sumNullable(base.cache_write, addition.cache_write),
    wallclock_ms: base.wallclock_ms + addition.wallclock_ms,
    ...(reported === undefined ? {} : { reported_cost_usd: reported }),
    ...(cost === undefined || source === undefined ? {} : { cost_usd: cost, cost_source: source }),
    ...(base.cost_incomplete === true || addition.cost_incomplete === true ? { cost_incomplete: true } : {}),
    // Пик — максимум одного обращения, а не сумма: два независимых вызова
    // (шаг и вызванный им судья) не складывают своих префиксов.
    ...(peak === undefined ? {} : { peak_prefix_tokens: peak }),
    // rate_limits намеренно не складывается: у окна лимитов нечего суммировать
    // — значение последнего сообщения и есть текущее состояние окна.
  };
}

/**
 * Действующая цена записи расхода и её источник. Запись прежней формы
 * (`cost_usd` нет) значила ровно сообщённую цену — её и возвращает; запись
 * без обеих цен неучтена в деньгах.
 */
export function effectiveCost(
  usage: Pick<Usage, 'reported_cost_usd' | 'cost_usd' | 'cost_source'>,
): { readonly usd: number; readonly source: CostSource } | undefined {
  if (usage.cost_usd !== undefined) return { usd: usage.cost_usd, source: usage.cost_source ?? 'reported' };
  if (usage.reported_cost_usd !== undefined) return { usd: usage.reported_cost_usd, source: 'reported' };
  return undefined;
}

function sumNullable(a: number | null, b: number | null): number | null {
  if (a === null && b === null) return null;
  return (a ?? 0) + (b ?? 0);
}

/** Как `sumNullable`, но для необязательного поля (не сообщено — undefined, а не null). */
function sumOptional(a: number | undefined, b: number | undefined): number | undefined {
  if (a === undefined && b === undefined) return undefined;
  return (a ?? 0) + (b ?? 0);
}

/** Максимум двух необязательных величин: несообщённое не участвует и не выигрывает как ноль. */
function maxOptional(a: number | undefined, b: number | undefined): number | undefined {
  if (a === undefined) return b;
  if (b === undefined) return a;
  return Math.max(a, b);
}

/**
 * Объём одного обращения к API — сумма `tokens_in + cache_read + cache_write`
 * той дельты, что бэкенд сообщил для одного сообщения потока. Отсутствует,
 * если ни одно из трёх полей не пришло: считать пик нулём в этом случае
 * означало бы выдать отсутствие данных за факт маленького обращения.
 */
export function messagePrefix(delta: Partial<Usage> | undefined): number | undefined {
  const scope = delta?.pricing?.input_scope;
  if (delta === undefined || (scope !== undefined && scope !== 'request')) return undefined;
  const { tokens_in, cache_read, cache_write } = delta;
  if (tokens_in == null && cache_read == null && cache_write == null) return undefined;
  return (tokens_in ?? 0) + (cache_read ?? 0) + (cache_write ?? 0);
}
