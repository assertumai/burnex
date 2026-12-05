import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, resolve as resolvePath } from 'node:path';

import type { BackendConfig, Config } from '../config/resolve.js';
import { describeBundledBackend, describeKnownAgents } from '../config/agentProfiles.js';
import { docsUrl } from '../document/docs.js';
import { closestName } from '../document/suggest.js';
import { ENGINE_FIELDS as DISCUSS_ENGINE_FIELDS } from '../steps/discuss/discuss.js';
import type { BackendAdapter } from '../backend/types.js';
import { PERMISSIVE_MODES } from '../../backends/claude/adapter.js';
import { effectivePermissions } from '../backend/permissions.js';
import { parseExpression, references, type Expr } from './expr/parse.js';
import { buildGraph, skipCascade } from './graph.js';
import { isBurnexError } from '../../../kernel/errors.js';
import { describeBroken, describeResourceConflict, describeScriptUnresolved } from '../document/expand.js';
import { describeStrategyUnresolved } from '../document/reviewStrategy.js';
import { agentCallsOf } from '../steps/review/participants.js';
import { buildPublishedSchemas, pluginPredicateEntries, pluginStepKindEntries } from '../document/published-schema.js';
import { builtinRegistry } from '../../builtin.js';
import { hasPredicateEvaluator, hasStepExecutor } from '../contract.js';
import { availableNames, nativePredicateNames, nativeStepKindNames, type Registry } from '../../../kernel/registry.js';
import { backendsInUse, describeSecretParamsIssue } from '../secrets/declaration.js';
import { isGitWorktree } from './anchor/git.js';
import { jobTree, treeDiagnostics, treeKey } from '../run/trees.js';
import { keyRejection, MAX_OUTPUT_KEYS, needsJobSegment } from '../run/jobOutputs.js';
import {
  describeCopyRejection,
  describeNoCommitForWorktree,
  describeTrackedByRoot,
  hasCommit,
  rootTracksPart,
  workspacePathNeedsCopy,
} from '../run/workspace.js';
import { checkScheduleEntry } from './trigger/entry.js';
import { checkServices } from './serviceLint.js';
import { checkLoopSubstitutions, loopReferenceProblem } from './loopLint.js';
import { checkShellInjection } from './shellLint.js';
import { formatDuration, formatMoney, formatTokens } from '../../../kernel/units.js';
import type {
  ContextEntry,
  ExpandedPipeline,
  Job,
  McpServers,
  Pipeline,
  Predicate,
  Step,
  Substitution,
} from '../document/model.js';
import { isPanelStep } from '../document/model.js';
import type { Graph } from './graph.js';
import { cabinetDir } from '../../../kernel/dirs.js';

/**
 * Статическая проверка раскрытого пайплайна.
 *
 * Ошибки раскрытия фатальны и прерывают работу на первой же — без раскрытия
 * проверять нечего. Здесь наоборот: диагностики собираются все сразу, потому
 * что линтер, сообщающий об одной проблеме за прогон, заставляет чинить их по
 * одной.
 */

export type Severity = 'error' | 'warning';

export interface Diagnostic {
  readonly severity: Severity;
  readonly message: string;
  readonly file?: string;
  readonly at?: string;
  /**
   * Строка и колонка в `file`, если место известно точнее пути `at`. Без них
   * позицию находит печать диагностики — по пути в тексте файла.
   */
  readonly line?: number;
  readonly column?: number;
  readonly hint?: string;
}

export interface LintOptions {
  readonly config: Config;
  /**
   * Корень рабочей директории: от него отсчитываются пути контекста. Каталог
   * файла пайплайна основанием не годится — пайплайн живёт и в
   * `.burnex/pipelines/`, а контекст всё равно считается от корня проекта.
   */
  readonly cwd?: string;
  /** Проверять ли существование путей, зависящих от рабочей директории. */
  readonly resolvePaths?: boolean;
  /**
   * Реестр вкладов: им проверяются бэкенд судьи и значения предикатов
   * плагинов. Без значения — только встроенные вклады.
   */
  readonly registry?: Registry;
}

/**
 * То же, но с реестром на месте: умолчание `builtinRegistry()` раскрывается
 * один раз на вызов `lintPipeline` и дальше передаётся, а не пересчитывается на
 * каждое обращение (design.md изменения `cordis-kernel-daemon`, Решение 13).
 * Каждый такой вызов поднимает корневой контекст, и документ с N предикатами
 * плагинов стоил бы N корней за проход.
 */
interface ResolvedLintOptions extends LintOptions {
  readonly registry: Registry;
}

/** Метасимволы глоба. Глоб запрашивает совпадения, и их отсутствие не ошибка. */
const GLOB = /[*?[]/;

/** Правило имени слага: то же, что у идентификатора работы и у пунктов витрины. */
const KEBAB_CASE = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

interface DeclaredPath {
  readonly path: string;
  /** Каталог, от которого путь отсчитывается. Пусто — путь уже абсолютный. */
  readonly base?: string;
  readonly declaredAt: string;
  /** Ключи карты подстановок, под которыми этот путь мог быть записан. */
  readonly keys?: readonly string[];
  readonly file: string;
  readonly kind: string;
}

/**
 * Проверить, что объявленный путь существует.
 *
 * Пропускается то, что проверить нельзя: путь с подстановкой — его значение
 * появляется только в прогоне, а произведённый работой выше по графу файл на
 * момент линта и не обязан существовать; глоб — по той же причине, что и
 * пустой результат поиска не ошибка.
 *
 * Исключение — путь, целиком собранный из `${project.*}`: это пространство
 * объявляет то, что в репозитории есть до прогона (команда проверки, каталог
 * документов, файл правил), а не то, что прогон произведёт, — в отличие от
 * `inputs` и `params`, которыми как раз и адресуют ещё не созданное
 * (`changes/${inputs.change}/tasks.md`). Пропуск такого пути прятал бы
 * опечатку в объявлении: файл, названный `project.spec.rules`, иначе не
 * проверяет никто, и промах виден только отказом работы посреди прогона.
 */
/**
 * Ключи карты подстановок несут значение с подстановкой из пространства, чьё
 * значение известно только в прогоне (`jobs`, `run`, `env` — всегда) либо
 * известно только для примера, а не для настоящих данных (`inputs`,
 * `params` — линт гоняют и без реальных значений). Пропускается и явный глоб:
 * пустой результат поиска не ошибка. `${project.*}` — исключение: это
 * пространство объявляет то, что в репозитории есть до прогона, и опечатка в
 * нём иначе не поймана никем.
 */
function pathCheckSkipped(
  path: string,
  keys: readonly string[],
  substitutions: ExpandedPipeline['substitutions'],
): boolean {
  const applied = keys.flatMap((key) => [...(substitutions.get(key) ?? [])]);
  if (applied.some((item) => item.deferred || item.namespace !== 'project')) return true;
  return path.includes('${') || GLOB.test(path);
}

function checkDeclaredPath(
  declared: DeclaredPath,
  substitutions: ExpandedPipeline['substitutions'],
  push: (diagnostic: Diagnostic) => void,
): void {
  const keys = declared.keys ?? [declared.declaredAt];
  if (pathCheckSkipped(declared.path, keys, substitutions)) return;

  const full =
    declared.base === undefined ? declared.path : resolvePath(declared.base, declared.path);
  if (existsSync(full)) return;

  push({
    severity: 'error',
    message: `${declared.kind} не найден: ${full}`,
    file: declared.file,
    at: declared.declaredAt,
  });
}

/** Проверить пути записей контекста одного уровня. */
function checkContext(
  entries: readonly ContextEntry[],
  base: string,
  file: string,
  prefix: string,
  substitutions: ExpandedPipeline['substitutions'],
  push: (diagnostic: Diagnostic) => void,
  knowledgeDeclared = false,
): void {
  for (const [index, entry] of entries.entries()) {
    if (entry.kind === 'knowledge') {
      // Запись знания без объявленной практики памяти отклоняется здесь, а не
      // в прогоне: молчаливо пустой контекст выглядел бы работающим шагом с
      // беднее объявленного контекстом, и разбирать это пришлось бы по
      // результату агента, а не по диагностике.
      if (knowledgeDeclared) continue;
      push({
        severity: 'error',
        message: 'Запись контекста knowledge объявлена, но практика памяти не объявлена',
        file,
        at: `${prefix}.${index}`,
        hint: 'Объявите project.knowledge в .burnex/config.yml или уберите запись',
      });
      continue;
    }
    if (entry.kind !== 'path') continue;
    checkDeclaredPath(
      {
        path: entry.path,
        base,
        declaredAt: `${prefix}.${index}`,
        // Запись контекста бывает строкой и объектом, и подстановка
        // записывается под разными ключами.
        keys: [`${prefix}.${index}`, `${prefix}.${index}.path`],
        file,
        kind: 'Файл контекста',
      },
      substitutions,
      push,
    );
  }
}

/** Пространства, чьи имена в `if` известны заранее. */
const STATIC_NAMESPACES = new Set(['inputs', 'run', 'env', 'jobs']);

/** Метка, зарезервированная за --lanes all команды сведения (design.md, решение 3). */
const RESERVED_LANE = 'all';

/**
 * Словарь меток `lane`, объявленных пайплайном: имя работы → её метка и
 * замкнутое множество встреченных меток. Собирается один раз в
 * `lintPipeline` и передаётся всем проверкам «работа дорожки не адресует
 * чужую дорожку» — ни одна не перебирает `pipeline.jobs` собственным
 * проходом ради того же ответа.
 */
interface LaneDictionary {
  readonly laneOf: ReadonlyMap<string, string>;
  readonly lanes: ReadonlySet<string>;
}

function laneDictionary(jobs: readonly Job[]): LaneDictionary {
  const laneOf = new Map<string, string>();
  const lanes = new Set<string>();
  for (const job of jobs) {
    if (job.lane === undefined) continue;
    laneOf.set(job.id, job.lane);
    lanes.add(job.lane);
  }
  return { laneOf, lanes };
}

/**
 * «Работа дорожки не адресует чужую дорожку» (design.md, решение 2): работа с
 * меткой `lane: X` не вправе называть в `needs` работу с меткой `lane: Y ≠ X`
 * — дорожки независимы до сведения, и такая зависимость не «рискованна», а
 * бессмысленна. Работа без метки правилу не подлежит: `slots`, `merge` и
 * `finalize` адресуют все дорожки по назначению.
 */
function checkLaneNeeds(
  job: Job,
  laneOf: LaneDictionary['laneOf'],
  file: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  if (job.lane === undefined || job.needs === 'all') return;
  for (const other of job.needs) {
    const otherLane = laneOf.get(other);
    if (otherLane === undefined || otherLane === job.lane) continue;
    push({
      severity: 'error',
      message: `Работа ${job.id} (дорожка ${job.lane}) называет в needs работу ${other} дорожки ${otherLane}`,
      file,
      at: `jobs.${job.id}.needs`,
      hint: 'Дорожки независимы до сведения — уберите работу из needs либо снимите метку lane',
    });
  }
}

/**
 * То же правило для `context_upstream` — рядом с `checkContextUpstream`, но
 * отдельной диагностикой: «работа не выше по графу» и «работа чужой дорожки»
 * — разные причины, и чинятся по-разному.
 */
function checkLaneContextUpstream(job: Job, laneOf: LaneDictionary['laneOf'], push: (diagnostic: Diagnostic) => void): void {
  if (job.lane === undefined) return;
  const selector = job.contextUpstream;
  if (selector === 'all' || selector === 'none') return;
  for (const other of selector) {
    const otherLane = laneOf.get(other);
    if (otherLane === undefined || otherLane === job.lane) continue;
    push({
      severity: 'error',
      message: `context_upstream работы ${job.id} (дорожка ${job.lane}) называет работу ${other} дорожки ${otherLane}`,
      file: job.source,
      at: `jobs.${job.id}.context_upstream`,
      hint: 'Дорожки независимы до сведения — уберите работу из context_upstream либо снимите метку lane',
    });
  }
}

/**
 * То же правило для подстановок `${jobs.<id>...}`: имя работы, называющей
 * чужую дорожку, и сегмент пути, равный чужой метке (случай
 * `${jobs.slots.output.lanes.a.repo.check}` в работе дорожки `b`). Проход по
 * той же карте подстановок, что и `checkJobSubstitutions` — префикс
 * `jobs.<id>.`, без `display`: подпись живёт по своим правилам и подстановки
 * в неё раскрывает витрина, а не движок (см. `checkDisplaySubstitutions`) —
 * ссылка оттуда на данные соседней дорожки такой же исполнительной связи не
 * создаёт.
 *
 * Сегмент, равный собственной метке работы, ошибкой не является: это и есть
 * основной случай обращения к своему слоту.
 */
function checkLaneSubstitutions(
  job: Job,
  lanes: LaneDictionary['lanes'],
  laneOf: LaneDictionary['laneOf'],
  substitutions: ExpandedPipeline['substitutions'],
  pipelineFile: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  if (job.lane === undefined) return;
  const prefix = `jobs.${job.id}.`;
  const displayPrefix = `${prefix}display.`;

  for (const [key, list] of substitutions) {
    if (!key.startsWith(prefix) || key.startsWith(displayPrefix)) continue;

    for (const item of list) {
      if (item.namespace !== 'jobs') continue;
      const segments = item.path.split('.');
      const other = segments[0];
      const location = substitutionLocation(item, key, pipelineFile);

      const otherLane = other === undefined ? undefined : laneOf.get(other);
      if (otherLane !== undefined && otherLane !== job.lane) {
        push({
          severity: 'error',
          message: `Работа ${job.id} (дорожка ${job.lane}) подставляет ${item.expression} — работа ${other} дорожки ${otherLane}`,
          ...location,
          hint: 'Дорожки независимы до сведения — обратитесь к работе своей дорожки либо снимите метку lane',
        });
        continue;
      }

      const foreignSegment = segments.find((segment) => segment !== job.lane && lanes.has(segment));
      if (foreignSegment !== undefined) {
        push({
          severity: 'error',
          message: `Работа ${job.id} (дорожка ${job.lane}) подставляет ${item.expression} — сегмент пути «${foreignSegment}» совпадает с меткой чужой дорожки`,
          ...location,
          hint: 'Если это дорожка — обратитесь к своей; если совпадение случайно, переименуйте дорожку',
        });
      }
    }
  }
}

/**
 * Группа сессий: работы, объявившие одинаковый `session_group`, продолжают
 * один диалог агента. Три условия делают это исполнимым, и ни одно из них не
 * видно в прогоне до того, как станет поздно, — поэтому они здесь.
 */
function checkSessionGroups(
  pipeline: ExpandedPipeline['pipeline'],
  graph: ReturnType<typeof buildGraph>['graph'],
  push: (diagnostic: Diagnostic) => void,
): void {
  const groups = new Map<string, Job[]>();
  for (const job of pipeline.jobs) {
    if (job.sessionGroup === undefined) continue;
    const members = groups.get(job.sessionGroup) ?? [];
    members.push(job);
    groups.set(job.sessionGroup, members);
  }

  for (const [name, members] of groups) {
    // Цикл until: его новая итерация начинает сессии заново, а сессия группы
    // переживает границу работы — «заново» для неё значило бы оборвать диалог
    // работам, которые уже закончились. Разрешить одно из двух нельзя молча.
    for (const job of members) {
      if (job.until === undefined) continue;
      push({
        severity: 'error',
        message: `Работа ${job.id} объявляет цикл until и состоит в группе сессий ${name}`,
        file: pipeline.file,
        at: `jobs.${job.id}.session_group`,
        hint: 'Новая итерация until начинает сессии заново, а сессия группы живёт дольше работы: перенесите условие в предикат cmd шага и повторяйте шаг через attempts',
      });
    }

    // Попытки работы — то же самое: новая попытка начинает сессии заново.
    for (const job of members) {
      if (job.attempts.max <= 1) continue;
      push({
        severity: 'error',
        message: `Работа ${job.id} объявляет attempts.max = ${job.attempts.max} и состоит в группе сессий ${name}`,
        file: pipeline.file,
        at: `jobs.${job.id}.attempts`,
        hint: 'Новая попытка работы начинает сессии заново, а сессия группы живёт дольше работы: повторяйте шаги через attempts шага или выведите работу из группы',
      });
    }

    // Порядок: две работы группы не вправе идти одновременно — иначе один и
    // тот же диалог продолжают два процесса разом.
    for (const [index, job] of members.entries()) {
      for (const other of members.slice(index + 1)) {
        const ordered =
          graph.upstream.get(job.id)?.has(other.id) === true ||
          graph.upstream.get(other.id)?.has(job.id) === true;
        if (ordered) continue;
        push({
          severity: 'error',
          message: `Работы ${job.id} и ${other.id} состоят в группе сессий ${name}, но не упорядочены зависимостями`,
          file: pipeline.file,
          at: `jobs.${other.id}.needs`,
          hint: 'Одну сессию нельзя продолжать двумя работами одновременно — свяжите их needs либо разведите по разным группам',
        });
      }
    }

    // Рабочее дерево: у агента посреди диалога не должен смениться каталог
    // (`named-workspace-trees`, решение 8). Работы группы обязаны идти в
    // одном дереве: личное дерево и область `job` дают каждой свой каталог.
    if (members.length < 2) continue;
    if (pipeline.workspace.scope === 'job' && pipeline.workspace.mode !== 'cwd') {
      for (const job of members) {
        push({
          severity: 'error',
          message: `Работа ${job.id} состоит в группе сессий ${name} при scope: job`,
          file: pipeline.file,
          at: `jobs.${job.id}.session_group`,
          hint: 'При scope: job у каждой работы свой каталог, и диалог группы сменил бы агенту каталог посреди сессии: объявите scope: run или разведите работы по разным группам',
        });
      }
      continue;
    }
    const first = members[0] as Job;
    for (const job of members.slice(1)) {
      if (treeKey(job) === treeKey(first)) continue;
      const own = jobTree(job).kind === 'own' ? job : jobTree(first).kind === 'own' ? first : undefined;
      const modeDiffers = job.workspace.mode !== first.workspace.mode;
      push({
        severity: 'error',
        message: modeDiffers
          ? `Работы группы сессий ${name} объявляют разные режимы рабочего дерева: ${first.id} — ${first.workspace.mode}, ${job.id} — ${job.workspace.mode}`
          : `Работы группы сессий ${name} исполняются в разных деревьях: ${first.id} — ${first.workspace.tree ?? 'cwd'}, ${job.id} — ${job.workspace.tree ?? 'cwd'}`,
        file: pipeline.file,
        at: modeDiffers ? `jobs.${job.id}.workspace.mode` : `jobs.${(own ?? job).id}.workspace.tree`,
        hint: 'Работы одного диалога обязаны видеть одно дерево: объявите им одно workspace.tree',
      });
    }
  }
}

/** Сравнение без учёта порядка ключей: печать схемы не гарантирует его. */
function sortKeys(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(sortKeys);
  if (value === null || typeof value !== 'object') return value;
  const sorted: Record<string, unknown> = {};
  for (const key of Object.keys(value as Record<string, unknown>).sort()) {
    sorted[key] = sortKeys((value as Record<string, unknown>)[key]);
  }
  return sorted;
}

function jsonEqual(left: unknown, right: unknown): boolean {
  return JSON.stringify(sortKeys(left)) === JSON.stringify(sortKeys(right));
}

const SCHEMA_TARGETS = [
  { file: 'pipeline.schema.json', key: 'pipeline' as const },
  { file: 'job.schema.json', key: 'job' as const },
];

/**
 * Устаревшая схема проекта (design.md, решение 6): `.burnex/schema/*.json`
 * ветшает ровно так же, как врал бы статический файл пакета, — состав
 * плагинов поменялся, а файл остался. Проверка стоит печати схем в память, и
 * только если хотя бы один файл найден: проект, не пользовавшийся командой
 * `burnex schema`, о ней от линта не узнаёт вовсе.
 */
function checkPublishedSchema(base: string, registry: Registry, push: (diagnostic: Diagnostic) => void): void {
  const dir = join(cabinetDir(base), 'schema');
  const targets = SCHEMA_TARGETS.map((target) => ({ ...target, path: join(dir, target.file) }));
  if (!targets.some((target) => existsSync(target.path))) return;

  // Тот же перечень, каким печатает команда `burnex schema`: сверка со
  // «свежим» выводом верна лишь пока сборка перечня у них одна — включая
  // состав видов внутренней формы (`builtin-step-kinds-as-rows`): отключённый
  // встроенный вид шага тоже обязан ловиться этой сверкой, не только плагинный.
  const current = buildPublishedSchemas(
    pluginPredicateEntries(registry),
    pluginStepKindEntries(registry),
    nativeStepKindNames(registry),
    nativePredicateNames(registry),
  );

  for (const target of targets) {
    if (!existsSync(target.path)) continue;

    let stale: boolean;
    let reason: string | undefined;
    try {
      stale = !jsonEqual(JSON.parse(readFileSync(target.path, 'utf8')), current[target.key]);
    } catch (error) {
      stale = true;
      reason = error instanceof Error ? error.message : String(error);
    }
    if (!stale) continue;

    push({
      severity: 'warning',
      message:
        reason === undefined
          ? `Схема проекта устарела: ${target.path} расходится с действующим составом плагинов`
          : `Схема проекта нечитаема: ${target.path} — ${reason}`,
      file: target.path,
      hint: 'Перегенерируйте: burnex schema',
    });
  }
}

/**
 * Статическая проверка предиката плагина — то же, что проверка пути у
 * `schema`: сказать до первого токена всё, что видно без запуска. Общая для
 * `expect` шага и `until.check` работы: место объявления на проверку влиять
 * не должно.
 */
function lintPluginPredicate(
  predicate: Extract<Predicate, { kind: 'plugin' }>,
  at: string,
  file: string,
  cwd: string,
  options: ResolvedLintOptions,
  push: (diagnostic: Diagnostic) => void,
): void {
  const contribution = options.registry.predicates.get(predicate.name);
  const site = { file, at: `${at}.${predicate.name}`, cwd };

  // Вклад сужается признаком вычислителя, а не именем сервиса (design.md,
  // решение 4): запись `kind: 'plugin'` в модели приходит только от предиката
  // без встроенной формы, но реестр между разбором и линтом мог смениться
  // (`resolveWithPlugins` перечитывает состав) — тогда имя предиката вправе
  // занять встроенная форма, и хук `lint` у неё нет вовсе.
  if (contribution === undefined || !hasPredicateEvaluator(contribution)) return;

  for (const diagnostic of contribution.lint?.(predicate.value, site) ?? []) {
    push({
      severity: diagnostic.severity,
      message: diagnostic.message,
      file,
      at: site.at,
      ...(diagnostic.hint === undefined ? {} : { hint: diagnostic.hint }),
    });
  }
}

/**
 * Статическая проверка шага плагинного вида — тот же путь, что у плагинного
 * предиката (`lintPluginPredicate` выше): хук вклада зовётся с полями и
 * адресом, диагностики печатаются с файлом и путём поля наравне со своими.
 * Адрес места — адрес ключа для формы `fields`, адрес самого шага для формы
 * `document`: у разобранных полей вклада с собственной формой записи пути в
 * документе нет (design.md изменения `step-kind-document-contract`, Решение
 * 6) — вопрос решает объявленное вкладом, а не происхождение (Решение 4).
 */
function lintPluginStepKind(
  step: Extract<Step, { kind: 'plugin' }>,
  at: string,
  file: string,
  cwd: string,
  options: ResolvedLintOptions,
  push: (diagnostic: Diagnostic) => void,
): void {
  const contribution = options.registry.steps.get(step.name);
  if (contribution === undefined || !hasStepExecutor(contribution)) return;
  const site = { file, at: contribution.document !== undefined ? at : `${at}.${step.name}`, cwd };

  for (const diagnostic of contribution.lint?.(step.fields, site) ?? []) {
    push({
      severity: diagnostic.severity,
      message: diagnostic.message,
      file,
      at: site.at,
      ...(diagnostic.hint === undefined ? {} : { hint: diagnostic.hint }),
    });
  }
}

/**
 * Ожидающий вид объявляет `waits` (design.md изменения `user-decision-steps`,
 * решение 6): движок не гонит его исполнителя против `step.timeoutMs`, и
 * объявленный на таком шаге таймаут не применяется — предупреждение, а не
 * молчание, потому что объявленное, но не применяемое хуже, чем не
 * названное. Вторая попытка на ожидающем шаге означала бы, что человека
 * переспрашивают, не сказав ему, почему, — отказ, а не предупреждение.
 *
 * Проверка идёт по признаку `waits` вклада, а не по имени `decision`: вид,
 * который заведёт плагин, подчиняется тому же правилу.
 */
function checkWaitingStepKind(
  job: Job,
  step: Extract<Step, { kind: 'plugin' }>,
  at: string,
  options: ResolvedLintOptions,
  push: (diagnostic: Diagnostic) => void,
): void {
  const contribution = options.registry.steps.get(step.name);
  if (contribution === undefined || !hasStepExecutor(contribution) || contribution.waits !== true) return;

  if (step.timeoutMs !== options.config.defaults.stepTimeoutMs) {
    push({
      severity: 'warning',
      message: `Шаг ${job.id}/${step.id} вида ${step.name} объявляет timeout, но он не применяется`,
      file: job.source,
      at: `${at}.timeout`,
      hint: 'Вид шага сам распоряжается сроком (waits: true) — движок не гонит его исполнителя против timeout',
    });
  }

  if (step.attempts.max > 1) {
    push({
      severity: 'error',
      message: `Шаг ${job.id}/${step.id} вида ${step.name} объявляет attempts.max > 1`,
      file: job.source,
      at: `${at}.attempts`,
      hint: 'Вторая попытка означала бы повторный вопрос человеку, не сказав ему, почему — уберите attempts',
    });
  }
}

/**
 * Зовёт ли шаг модель — и, значит, тратит ли непредсказуемо.
 *
 * Агентский шаг зовёт её собой, но не он один: судья (`judge:`) в `expect`
 * командного шага — такой же вызов бэкенда с таким же расходом, входящим в те
 * же потолки (`runJudgePass` в `src/parts/pipeline/run/runner.ts`). Работа из одних
 * командных шагов с судьями стоит ровно столько же, сколько агентская, и
 * освобождать её от потолка прогона без собственного потолка так же нельзя.
 */
function callsModel(step: Step): boolean {
  return step.kind === 'agent' || isPanelStep(step) || step.expect.some((predicate) => predicate.kind === 'judge');
}

export function lintPipeline(expanded: ExpandedPipeline, given: LintOptions): Diagnostic[] {
  // Умолчание реестра раскрывается здесь и только здесь: встроенное ядро
  // поднимается один раз на проход, а не на каждое обращение внутри него
  // (Решение 13 изменения `cordis-kernel-daemon`). Вызывающий, у которого
  // реестр уже есть, передаёт его, как передавал.
  const options: ResolvedLintOptions = { ...given, registry: given.registry ?? builtinRegistry() };
  const { pipeline, substitutions } = expanded;
  const diagnostics: Diagnostic[] = [];
  const push = (diagnostic: Diagnostic): void => {
    diagnostics.push(diagnostic);
  };

  const { graph, problems } = buildGraph(pipeline);

  for (const problem of problems) {
    const at = `jobs.${problem.job}.needs`;
    switch (problem.kind) {
      case 'unknown_dependency': {
        const similar = problem.detail
          .map((missing) => closestName(missing, graph.byId.keys()))
          .filter((name) => name !== undefined);
        push({
          severity: 'error',
          message: `Работа ${problem.job} зависит от несуществующих работ: ${problem.detail.join(', ')}`,
          file: pipeline.file,
          at,
          hint:
            similar.length > 0
              ? `Возможно, имелось в виду «${[...new Set(similar)].join('», «')}»`
              : `Объявлены: ${[...graph.byId.keys()].sort().join(', ')}`,
        });
        break;
      }
      case 'cycle':
        push({
          severity: 'error',
          message: `Цикл в зависимостях: ${problem.detail.join(' → ')} → ${problem.detail[0]}`,
          file: pipeline.file,
          at,
        });
        break;
      case 'unreachable':
        push({
          severity: 'error',
          message: `Работа ${problem.job} недостижима: зависит от участника цикла (${problem.detail.join(', ')})`,
          file: pipeline.file,
          at,
        });
        break;
      case 'redundant_dependency':
        push({
          severity: 'warning',
          message: `Работа ${problem.job} перечисляет транзитивные зависимости: ${problem.detail.join(', ')}`,
          file: pipeline.file,
          at,
          hint: 'Достаточно прямых зависимостей — транзитивные подразумеваются. Перечислять транзитивную стоит, только когда прямая может быть пропущена (if, on: failure, skip_exit_code): тогда запись осмысленна, и этого замечания о ней нет',
        });
        break;
    }
  }

  checkSkipCascades(pipeline, graph, push);
  checkOutputFields(pipeline, substitutions, graph, options.registry, push);
  checkStepOutputSubstitutions(pipeline, substitutions, graph.byId, options.registry, push);
  checkListReferences(pipeline, graph, options.registry, push);

  const envDenyMatchers = pipeline.envDeny.map(compileNameGlob);

  // Рабочая директория на этапе линта ещё не подготовлена, но её содержимое
  // берётся из каталога проекта: в режиме `cwd` он с ней совпадает, а
  // `worktree` и `copy` копируют дерево из него же.
  const base = options.cwd ?? dirname(pipeline.file);

  checkPublishedSchema(base, options.registry, push);
  checkSecrets(pipeline, substitutions, options.registry, push);
  checkBackendCredentials(pipeline, options.config, options.registry, push);

  // Практика памяти объявлена — значит записи `knowledge:` и предикат
  // `knowledge_valid` имеют кем разрешаться. Значение уже слито (пайплайн
  // поверх конфигурации) в `expandPipeline`, поэтому линт читает одно поле, а
  // не сравнивает два слоя заново.
  const knowledgeDeclared = pipeline.knowledge.provider !== undefined;

  checkContext(pipeline.context, base, pipeline.file, 'context', substitutions, push, knowledgeDeclared);
  checkPipelineSubstitutions(substitutions, graph.byId, pipeline.file, push);
  checkSessionGroups(pipeline, graph, push);
  checkLoops(pipeline, graph, push);
  checkServices(expanded, push);
  checkLoopSubstitutions(expanded, push);
  checkShellInjection(expanded, push);

  // Считается один раз: обе стороны правила «работа дорожки не адресует
  // чужую» (needs, context_upstream, подстановки, условие if) смотрят в один
  // и тот же словарь, а не перебирают pipeline.jobs каждая своим проходом.
  const { laneOf, lanes } = laneDictionary(pipeline.jobs);

  for (const job of pipeline.jobs) {
    const at = `jobs.${job.id}`;
    checkContext(job.context, base, job.source, `${at}.context`, substitutions, push, knowledgeDeclared);

    for (const [index, predicate] of job.until?.check.entries() ?? []) {
      // Предикат цикла проверяется тем же хуком, что и предикат шага:
      // объявленный в `until.check`, он вычисляется так же и обязан быть
      // проверен так же — иначе статическая проверка зависела бы от того, в
      // каком из двух мест предикат объявлен.
      if (predicate.kind === 'plugin') {
        lintPluginPredicate(predicate, `${at}.until.check.${index}`, job.source, base, options, push);
        continue;
      }
      if (predicate.kind === 'script') {
        checkScriptPredicate(
          predicate,
          `условия сходимости работы ${job.id}`,
          job.source,
          `${at}.until.check.${index}`,
          substitutions,
          push,
        );
        continue;
      }
      if (predicate.kind !== 'schema') continue;
      checkDeclaredPath(
        {
          path: predicate.path,
          declaredAt: `${at}.until.check.${index}.schema`,
          file: job.source,
          kind: 'Файл схемы',
        },
        substitutions,
        push,
      );
    }

    if (job.lane !== undefined && !KEBAB_CASE.test(job.lane)) {
      push({
        severity: 'error',
        message: `Работа ${job.id} объявляет lane «${job.lane}», не являющийся слагом в kebab-case`,
        file: pipeline.file,
        at: `${at}.lane`,
        hint: 'Слаг — строчные латинские буквы, цифры и дефис, как у идентификатора работы',
      });
    }

    if (job.lane === RESERVED_LANE) {
      push({
        severity: 'error',
        message: `Работа ${job.id} объявляет lane «${RESERVED_LANE}» — имя зарезервировано`,
        file: pipeline.file,
        at: `${at}.lane`,
        hint: `${RESERVED_LANE} значит «все дорожки» в --lanes команды burnex merge-lanes — выберите другую метку`,
      });
    }

    const upstreamOf = graph.upstream.get(job.id) ?? new Set();
    checkCondition(job, upstreamOf, pipeline, graph.byId, laneOf, push);
    checkJobSubstitutions(job, upstreamOf, substitutions, graph.byId, pipeline.file, push);
    checkJobDataSubstitutions(job, substitutions, graph.byId, pipeline.file, push);
    checkJobOutputs(job, graph, pipeline, push);
    checkDisplaySubstitutions(job, substitutions, graph.byId, pipeline.file, push);
    checkContextUpstream(job, upstreamOf, push);
    checkLaneNeeds(job, laneOf, pipeline.file, push);
    checkLaneContextUpstream(job, laneOf, push);
    checkLaneSubstitutions(job, lanes, laneOf, substitutions, pipeline.file, push);
    checkEnv(job.env, envDenyMatchers, pipeline.envDeny, job.source, `${at}.env`, push);

    if (job.context.length > 0 && !job.steps.some((step) => step.kind === 'agent' || isPanelStep(step))) {
      push({
        severity: 'warning',
        message: `У работы ${job.id} объявлен context, но нет агентских шагов`,
        file: job.source,
        at: `${at}.context`,
        hint: 'Контекст читают только агентские шаги',
      });
    }

    for (const step of job.steps) {
      checkStep(
        job,
        step,
        base,
        options,
        substitutions,
        envDenyMatchers,
        pipeline.envDeny,
        push,
        knowledgeDeclared,
        pipeline.mcp,
        pipeline.file,
      );
    }
  }

  checkLimits(pipeline, options.config, push);
  checkTriggers(pipeline, push);

  if (pipeline.budget === undefined) {
    push({
      severity: 'warning',
      message: 'У пайплайна нет бюджета',
      file: pipeline.file,
      at: 'budget',
      hint: 'Повторы будут ограничены только attempts.max',
    });
  }

  for (const job of pipeline.jobs) {
    if (job.until === undefined || job.budget !== undefined) continue;
    // Худший случай работы с циклом = Σ по шагам (бюджет × attempts.max) ×
    // max_iterations × attempts.max работы. Без собственного бюджета он
    // ограничен только сверху бюджетом пайплайна, а это обычно не то, чего
    // ждёт автор.
    const attempts = job.steps.reduce((sum, step) => sum + step.attempts.max, 0);
    const jobAttempts = job.attempts.max;
    push({
      severity: 'warning',
      message: `У работы ${job.id} есть цикл until, но нет собственного бюджета`,
      file: job.source,
      at: `jobs.${job.id}.budget`,
      hint: `Худший случай: до ${attempts * job.until.maxIterations * jobAttempts} исполнений шагов (${job.until.maxIterations} итераций${jobAttempts > 1 ? `, ${jobAttempts} попыток работы` : ''})`,
    });
  }

  for (const job of pipeline.jobs) {
    // Освобождение задумано для работ, подключённых отработать после отказа:
    // на обычной работе оно было бы просто дырой в потолке прогона
    // (design.md, решение 5).
    if (job.budgetExempt === true && job.on === 'success') {
      push({
        severity: 'error',
        message: `Работа ${job.id} объявляет budget_exempt при on: success`,
        file: pipeline.file,
        at: `jobs.${job.id}.budget_exempt`,
        hint: 'Освобождение допустимо только для работ с on: always/failure — тех, что подключены отработать после отказа',
      });
    }

    // Без собственного потолка освобождённая работа, зовущая модель, осталась
    // бы за остановленным потолком прогона с неограниченной ценой.
    if (job.budgetExempt === true && job.budget === undefined && job.steps.some(callsModel)) {
      push({
        severity: 'error',
        message: `Освобождённая работа ${job.id} зовёт модель, но не объявляет собственный budget`,
        file: job.source,
        at: `jobs.${job.id}.budget`,
        hint: 'budget_exempt снимает потолок прогона — без своего потолка цена работы за остановкой ничем не ограничена',
      });
    }

    // Работа, подключённая отработать после отказа, но не освобождённая явно,
    // после остановки по бюджету попросту не запустится — стоит услышать это
    // здесь, а не по итогам ночного прогона.
    if (
      job.budgetExempt !== true &&
      pipeline.budget !== undefined &&
      (job.on === 'always' || job.on === 'failure')
    ) {
      push({
        severity: 'warning',
        message: `Работа ${job.id} с on: ${job.on} не освобождена от потолка прогона`,
        file: pipeline.file,
        at: `jobs.${job.id}.budget_exempt`,
        hint: 'После остановки по бюджету эта работа не запустится, пока не объявлен budget_exempt: true',
      });
    }
  }

  for (const job of pipeline.jobs) {
    if (!workspacePathNeedsCopy(job.workspace)) continue;
    push({
      severity: 'error',
      message: 'Путь размещения рабочей копии допустим только при режиме copy',
      file: job.source,
      at: `jobs.${job.id}.workspace.path`,
      hint: `Работа объявляет workspace.mode: ${job.workspace.mode}`,
    });
  }

  const nestedRepos = options.config.project.nestedRepos ?? [];
  if (nestedRepos.length > 0) {
    // Копия `.git` не содержит: то же самое отклонение и та же причина, что
    // в `checkWorkspaceAvailability` (run/workspace.ts) — только раньше,
    // статически. `worktree` при пригодном составе не отклоняется.
    for (const job of pipeline.jobs) {
      if (job.workspace.mode !== 'copy') continue;
      const { message, hint } = describeCopyRejection(job.id);
      push({ severity: 'error', message, file: job.source, at: `jobs.${job.id}.workspace.mode`, hint });
    }

    // Часть без коммита и путь, занятый файлами корня, — те же два отказа,
    // что и в `checkWorkspaceAvailability`, и только для работ в режиме
    // worktree. Требуют настоящего репозитория: на дереве, где `base` им не
    // является (лог не запущен из проекта, часть ещё не склонирована), они
    // молчат — тем же правом, каким `checkDeclaredPath` молчит про путь,
    // который на момент линта проверить нечем. Полная проверка остаётся за
    // `checkWorkspaceAvailability`, исполняемой перед первой работой.
    if (pipeline.jobs.some((job) => job.workspace.mode === 'worktree') && isGitWorktree(base)) {
      for (const relDir of nestedRepos) {
        const full = join(base, relDir);
        if (!isGitWorktree(full)) continue;

        if (!hasCommit(full)) {
          const { message, hint } = describeNoCommitForWorktree(relDir);
          push({ severity: 'error', message, file: pipeline.file, at: 'project.nested_repos', hint });
          continue;
        }

        if (rootTracksPart(base, relDir)) {
          const { message, hint } = describeTrackedByRoot(relDir);
          push({ severity: 'error', message, file: pipeline.file, at: 'project.nested_repos', hint });
        }
      }
    }
  }

  for (const diagnostic of treeDiagnostics(pipeline, graph)) push(diagnostic);

  // Форк защитника `defend` видит сессию имплементатора только в его каталоге:
  // Claude хранит сессии по каталогу (`named-workspace-trees`, решение 8).
  // В другом дереве защитник будет свежим — это не ошибка, но автор ждал форка.
  for (const job of pipeline.jobs) {
    for (const [index, step] of job.steps.entries()) {
      if (step.kind !== 'review' || step.implementer === undefined) continue;
      const implementer = graph.byId.get(step.implementer.job);
      if (implementer === undefined || treeKey(implementer) === treeKey(job)) continue;
      push({
        severity: 'warning',
        message: `Шаг ${job.id}/${step.id} называет имплементатора ${step.implementer.job}.${step.implementer.step} из другого рабочего дерева`,
        file: job.source,
        at: `jobs.${job.id}.steps.${index}.implementer`,
        hint: `Работа ${implementer.id} идёт в дереве ${implementer.workspace.tree ?? 'cwd'}, а ${job.id} — в ${job.workspace.tree ?? 'cwd'}: форк сессии не найдёт каталога, и защитник будет свежим (other_tree). Поместите работы в одно дерево`,
      });
    }
  }

  checkMatrixTrees(pipeline, push);

  if (pipeline.workspace.mode === 'cwd' && pipeline.concurrency > 1) {
    push({
      severity: 'warning',
      message: `workspace.mode: cwd при concurrency: ${pipeline.concurrency}`,
      file: pipeline.file,
      at: 'concurrency',
      hint: 'В режиме cwd работы делят одно дерево и будут мешать друг другу',
    });
  }

  return diagnostics;
}

/**
 * Экземпляры матрицы, оставленные в общем дереве. Дерево — ресурс
 * планировщика: в нём одновременно идёт одна работа, и экземпляры исполняются
 * по очереди, каждый поверх правок предыдущего, сколько бы ни разрешал
 * `concurrency`. При `concurrency: 1` это и так ожидаемо, и замечания нет;
 * при большем — автор, скорее всего, ждал параллельности.
 */
function checkMatrixTrees(pipeline: Pipeline, push: (diagnostic: Diagnostic) => void): void {
  if (pipeline.concurrency <= 1) return;
  const groups = new Map<string, Job[]>();
  for (const job of pipeline.jobs) {
    if (job.matrix !== undefined) groups.set(job.matrix.of, [...(groups.get(job.matrix.of) ?? []), job]);
  }
  for (const [name, instances] of groups) {
    const [first] = instances;
    if (first === undefined || instances.length < 2) continue;
    const keys = new Set(instances.map(treeKey));
    if (keys.size !== 1) continue;
    const tree = jobTree(first);
    // Режим cwd называет общее замечание пайплайна: каталог там один на всех.
    if (tree.kind !== 'shared') continue;
    push({
      severity: 'warning',
      message: `Экземпляры матрицы ${name} (${instances.length}) делят дерево ${tree.name} и исполняются по очереди, хотя concurrency: ${pipeline.concurrency}`,
      file: pipeline.file,
      at: `jobs.${name}.matrix`,
      hint:
        `Чтобы экземпляры шли параллельно, дайте работе workspace: { tree: own } — у каждого экземпляра будет своё дерево от одного источника — или объявите workspace.scope: job. Деревья не сливаются сами: файлы экземпляров приносит в своё дерево следующая работа шагом merge_trees: { from: [${name}] }`,
    });
  }
}

function checkCondition(
  job: Job,
  upstream: ReadonlySet<string>,
  pipeline: Pipeline,
  byId: ReadonlyMap<string, Job>,
  laneOf: LaneDictionary['laneOf'],
  push: (diagnostic: Diagnostic) => void,
): void {
  if (job.if === undefined) return;
  const { inputs, concurrency, file } = pipeline;
  const at = `jobs.${job.id}.if`;
  const lanes = new Set(laneOf.values());

  let expression;
  try {
    expression = parseExpression(job.if, at);
  } catch (error) {
    push({
      severity: 'error',
      message: isBurnexError(error) ? error.message : String(error),
      file,
      at,
      ...(isBurnexError(error) && error.hint !== undefined ? { hint: error.hint } : {}),
    });
    return;
  }

  checkExpressionTypes(expression, inputs, `Условие работы ${job.id}`, file, at, push);

  for (const path of references(expression)) {
    const namespace = path[0] as string;
    // Проход цикла виден условию участника: `if` решается в начале прохода.
    if (namespace === 'loop') {
      const problem = loopReferenceProblem(
        pipeline.loops,
        job.id,
        path.slice(1),
        `Условие работы ${job.id} читает`,
        path.join('.'),
      );
      if (problem !== undefined) push({ severity: 'error', message: problem.message, file, at, hint: problem.hint });
      continue;
    }
    if (!STATIC_NAMESPACES.has(namespace)) {
      push({
        severity: 'error',
        message: `Неизвестное пространство ${namespace} в условии работы ${job.id}`,
        file,
        at,
        hint:
          namespace === 'matrix'
            ? `Значение оси матрицы подставляется в условие текстом, в кавычках: if: "'${'${'}${path.join('.')}${'}'}' != 'ru'"`
            : `Доступны: ${[...STATIC_NAMESPACES].sort().join(', ')}`,
      });
      continue;
    }

    if (namespace === 'inputs') {
      const name = path[1];
      if (name === undefined || !Object.hasOwn(inputs, name)) {
        push({
          severity: 'error',
          message: `Условие работы ${job.id} обращается к необъявленному входу ${name ?? ''}`,
          file,
          at,
          hint: `Объявлены: ${Object.keys(inputs).sort().join(', ') || 'нет'}`,
        });
      }
      continue;
    }

    if (namespace === 'jobs') {
      const other = path[1];

      // Отсутствующее в графе имя не разрешится ни при каком порядке
      // исполнения — это ошибка независимо от concurrency и needs, в отличие
      // от существующего соседа ниже, чей исход просто ещё не гарантирован.
      if (other !== undefined && !byId.has(other)) {
        push({
          severity: 'error',
          message: `Условие работы ${job.id} обращается к несуществующей работе ${other}`,
          file,
          at,
          hint: similarJobsHint(other, byId),
        });
        continue;
      }

      // Условие вычисляется в момент готовности работы: до этого момента
      // известны исходы только тех работ, что выше по графу.
      if (other !== undefined && job.needs !== 'all' && !upstream.has(other)) {
        // При concurrency: 1 работы идут в порядке объявления — обращение
        // остаётся строгой ошибкой, потому что от неё зависит порядок,
        // который явно нигде не заявлен. При параллелизме тот же порядок
        // никем не гарантирован вовсе, и жёсткий отказ здесь — не о точности
        // диагностики, а о старом правиле; сообщать о риске правильнее
        // предупреждением, называющим причину, чем гасить прогон ошибкой,
        // которая в части случаев (соседняя работа успела раньше) окажется
        // ложной тревогой.
        if (concurrency > 1) {
          push({
            severity: 'warning',
            message: `Условие работы ${job.id} ссылается на работу ${other}, не входящую в её зависимости`,
            file,
            at,
            hint: `При concurrency: ${concurrency} исход ${other} к этому моменту может быть ещё не известен — добавьте её в needs или используйте needs: all`,
          });
        } else {
          push({
            severity: 'error',
            message: `Условие работы ${job.id} обращается к работе ${other}, которой нет выше по графу`,
            file,
            at,
            hint: `Добавьте ${other} в needs или используйте needs: all`,
          });
        }
      }

      // Данные читателя сверяются с объявлением производителя и здесь:
      // условие — третий потребитель `jobs.<работа>.data.<ключ>` наравне с
      // полями шага и подписью, и вычисляется оно по записи работы, куда
      // необъявленный ключ не попадает ни при каком ходе прогона. Без сверки
      // такое условие тихо считалось бы по отсутствующему значению — работа
      // пропускалась бы вместо отказа до захода.
      const producer = other === undefined ? undefined : byId.get(other);
      if (producer !== undefined && path[2] === 'data') {
        const dataKey = path[3];
        if (dataKey === undefined || !producer.data.includes(dataKey)) {
          push({
            severity: 'error',
            message: `Условие работы ${job.id} читает jobs.${path.slice(1).join('.')} — работа ${other} не объявляет ключ данных «${dataKey ?? '?'}»`,
            file,
            at,
            hint:
              producer.data.length === 0
                ? `Работа ${other} не объявляет ни одного ключа данных`
                : `Объявлены: ${producer.data.join(', ')}`,
          });
        }
      }

      // Пятое место правила «работа дорожки не адресует чужую дорожку»
      // (design.md, решение 2): условие if разбирается структурно тем же
      // `references`, а не читается строкой, — тот же случай, что и сегмент
      // пути подстановки (self-improve.yml несёт условия вида
      // jobs.slots.output.lanes.<буква>...).
      if (job.lane !== undefined) {
        const otherLane = other === undefined ? undefined : laneOf.get(other);
        if (otherLane !== undefined && otherLane !== job.lane) {
          push({
            severity: 'error',
            message: `Условие работы ${job.id} (дорожка ${job.lane}) обращается к работе ${other} дорожки ${otherLane}`,
            file,
            at,
            hint: 'Дорожки независимы до сведения — обратитесь к работе своей дорожки либо снимите метку lane',
          });
        } else {
          const foreignSegment = path.slice(1).find((segment) => segment !== job.lane && lanes.has(segment));
          if (foreignSegment !== undefined) {
            push({
              severity: 'error',
              message: `Условие работы ${job.id} (дорожка ${job.lane}) обращается к jobs.${path.slice(1).join('.')} — сегмент «${foreignSegment}» совпадает с меткой чужой дорожки`,
              file,
              at,
              hint: 'Если это дорожка — обратитесь к своей; если совпадение случайно, переименуйте дорожку',
            });
          }
        }
      }
    }
  }
}

/** Тип значения выражения, известный до запуска; `unknown` — узнается только в прогоне. */
type ExpressionType = 'string' | 'number' | 'boolean' | 'list' | 'unknown';

const EXPRESSION_TYPE_NAMES: Readonly<Record<Exclude<ExpressionType, 'unknown'>, string>> = {
  string: 'строка',
  number: 'число',
  boolean: 'логическое значение',
  list: 'список',
};

/** Выражение текстом — для сообщения: имя поля, литерал или вызов. */
function describeExpression(expr: Expr): string {
  switch (expr.kind) {
    case 'literal':
      return typeof expr.value === 'string' ? `'${expr.value}'` : String(expr.value);
    case 'ref':
      return expr.path.join('.');
    case 'call':
      return `${expr.name}(${expr.args.map(describeExpression).join(', ')})`;
    case 'not':
      return `not ${describeExpression(expr.operand)}`;
    case 'binary':
      return `${describeExpression(expr.left)} ${expr.op} ${describeExpression(expr.right)}`;
  }
}

/**
 * Типовые промахи `len`, `in` и `contains`, видимые до запуска: длина числа и
 * принадлежность числу или логическому значению. Во время исполнения такое
 * выражение не падает — длина неопределена, принадлежность ложна, — и условие
 * тихо пропускает работу, поэтому промах называется здесь, ошибкой.
 *
 * Тип известен у литералов, входов пайплайна (по раскрытому значению, то есть
 * по объявленному `type`), `jobs.<работа>.status` и `jobs.<работа>.data.*`
 * (строки), `loop.iteration` и `loop.max_iterations` (числа) и у самих
 * `len` (число) и `in`/`contains` (логическое). Выход работы типа до запуска
 * не имеет — о нём линт молчит.
 */
function checkExpressionTypes(
  expression: Expr,
  inputs: Readonly<Record<string, unknown>>,
  subject: string,
  file: string,
  at: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  const typeOf = (expr: Expr): ExpressionType => {
    switch (expr.kind) {
      case 'literal':
        return typeof expr.value === 'string' ? 'string' : typeof expr.value === 'number' ? 'number' : 'boolean';
      case 'not':
        return 'boolean';
      case 'call':
        return expr.name === 'len' ? 'number' : 'boolean';
      case 'binary':
        return expr.op === 'and' || expr.op === 'or' ? 'unknown' : 'boolean';
      case 'ref': {
        const [namespace, name, field] = expr.path;
        if (namespace === 'inputs' && name !== undefined && Object.hasOwn(inputs, name) && expr.path.length === 2) {
          const value = inputs[name];
          if (typeof value === 'string') return 'string';
          if (typeof value === 'number') return 'number';
          if (typeof value === 'boolean') return 'boolean';
          return 'unknown';
        }
        if (namespace === 'jobs' && (field === 'status' ? expr.path.length === 3 : field === 'data' && expr.path.length === 4)) {
          return 'string';
        }
        if (namespace === 'loop' && (name === 'iteration' || name === 'max_iterations')) return 'number';
        return 'unknown';
      }
    }
  };

  const collection = (operand: Expr, operation: string): void => {
    const type = typeOf(operand);
    if (type !== 'number' && type !== 'boolean') return;
    push({
      severity: 'error',
      message: `${subject}: ${operation} — ${describeExpression(operand)} — ${EXPRESSION_TYPE_NAMES[type]}, а нужна строка или список`,
      file,
      at,
      hint: 'len, in и contains работают со строкой (длина, подстрока) и со списком (длина, элемент); у числа и логического значения их нет, и условие молча оказалось бы ложным',
    });
  };

  const walk = (expr: Expr): void => {
    switch (expr.kind) {
      case 'call':
        expr.args.forEach(walk);
        collection(expr.args[0] as Expr, describeExpression(expr));
        return;
      case 'binary':
        walk(expr.left);
        walk(expr.right);
        if (expr.op === 'in') collection(expr.right, describeExpression(expr));
        return;
      case 'not':
        walk(expr.operand);
        return;
      default:
        return;
    }
  };
  walk(expression);
}

/**
 * Каскад пропуска, съедающий всё ниже условия: работа с `if` пропущена, и
 * вслед за ней пропускается каждая работа ниже по графу — у каждой пропущены
 * все зависимости. Прогон при этом завершается успехом, не сделав ничего из
 * объявленного после условия: так необязательное согласование
 * (`if: not inputs.skip_gate`) тихо отключает всю остальную часть пайплайна.
 *
 * Замечание молчит, когда ниже условия остаётся хоть одна исполняемая работа
 * (сведение дорожек с `on: always`, работа со второй, непропущенной
 * зависимостью): тогда пропуск ветви — обычное устройство графа, а не дыра.
 * Ставится оно на первую жертву — прямую зависимую условной работы: остальные
 * пропускаются уже вслед за ней, и чинится запись её `needs`. Работа с
 * собственным `if` жертвой не считается: её пропуск записан в документе явно.
 * Повторив условие на первой работе ниже, автор записал пропуск всей цепочки,
 * и работа с тем же условием, что у условной работы выше неё, развилкой уже
 * не считается — иначе замечание пришлось бы гасить на каждом звене.
 */
function checkSkipCascades(pipeline: Pipeline, graph: Graph, push: (diagnostic: Diagnostic) => void): void {
  const reported = new Set<string>();
  for (const gate of graph.main) {
    if (gate.if === undefined) continue;
    const above = graph.upstream.get(gate.id);
    if (graph.main.some((other) => above?.has(other.id) === true && other.if === gate.if)) continue;
    const below = graph.main.filter((job) => graph.upstream.get(job.id)?.has(gate.id) === true);
    const skipped = skipCascade(graph, gate.id);
    if (below.length === 0 || below.some((job) => !skipped.has(job.id))) continue;

    const victim = (graph.dependents.get(gate.id) ?? [])
      .map((id) => graph.byId.get(id))
      .find((job) => job !== undefined && job.if === undefined && !reported.has(job.id));
    if (victim === undefined) continue;
    reported.add(victim.id);

    const direct = graph.dependencies.get(victim.id) ?? [];
    const others = below.length - 1;
    // Работа, исполняемая и без условной: ближайшая к ней сверху, не входящая в каскад.
    const anchor = [...(graph.dependencies.get(gate.id) ?? [])].reverse().find((id) => !skipped.has(id));
    push({
      severity: 'warning',
      message:
        `Когда условие if работы ${gate.id} ложно, прогон завершится успехом, не исполнив ничего ниже неё: ` +
        `работа ${victim.id}${others > 0 ? ` и ещё ${others} за ней` : ''} будет молча пропущена`,
      file: pipeline.file,
      at: `jobs.${victim.id}.needs`,
      hint:
        `Работа, у которой пропущены все зависимости (${direct.join(', ')}), пропускается сама. ` +
        `Чтобы ${victim.id} исполнялась и без ${gate.id}, добавьте в needs работу, исполняемую всегда` +
        (anchor === undefined ? '' : ` (например, needs: [${[anchor, ...direct].join(', ')}])`) +
        `, либо объявите on: always; если пропуск задуман — запишите его явно собственным if работы ${victim.id}`,
    });
  }
}

/** Что известно о выходе работы-производителя до прогона. */
type ProducerOutput =
  /** Работа не объявляет `output` — выхода у неё не будет ни при каком ходе прогона. */
  | { readonly kind: 'none' }
  /** Схема выхода прочитана: `extra` — поля, которые движок добавляет сверх неё. */
  | { readonly kind: 'schema'; readonly schema: unknown; readonly extra: readonly string[]; readonly source: string }
  /** Выход есть, но его схему статически не узнать (скрипт без схемы, путь с подстановкой). */
  | { readonly kind: 'opaque' };

function readJsonSchema(path: string): unknown {
  if (path.includes('${') || !existsSync(path)) return undefined;
  try {
    return JSON.parse(readFileSync(path, 'utf8')) as unknown;
  } catch {
    return undefined;
  }
}

/**
 * Схема, которой будет соответствовать выход работы: объявленная самой
 * работой (`output.schema`) либо шагом, чей вывод становится выходом, — тем,
 * что назван `output.from`, а без него последним шагом со структурированным
 * выводом, как и выбирает исполнение.
 */
function producerOutput(job: Job, registry: Registry): ProducerOutput {
  if (job.output === undefined) return { kind: 'none' };

  const structured = (step: Step): boolean =>
    step.kind === 'agent' || step.kind === 'run' ? step.outputSchemaPath !== undefined : true;
  const step =
    job.output.from === undefined
      ? [...job.steps].reverse().find(structured)
      : job.steps.find((candidate) => candidate.id === job.output?.from);
  // Поля движка (`agreed`, `unresolved`…) шаг discuss домешивает в итог сам.
  const extra = step?.kind === 'discuss' ? DISCUSS_ENGINE_FIELDS : [];

  const declared = job.output.schemaPath ?? (step === undefined || step.kind === 'plugin' ? undefined : step.outputSchemaPath);
  if (declared !== undefined) {
    const schema = readJsonSchema(declared);
    return schema === undefined ? { kind: 'opaque' } : { kind: 'schema', schema, extra, source: declared };
  }
  if (step?.kind === 'plugin') {
    const contribution = registry.steps.get(step.name);
    const schema = contribution !== undefined && hasStepExecutor(contribution) ? contribution.output : undefined;
    if (schema !== undefined) return { kind: 'schema', schema, extra, source: `вид шага ${step.name}` };
  }
  return { kind: 'opaque' };
}

interface UndeclaredField {
  readonly field: string;
  /** Схема закрыта (`additionalProperties: false`): поля в выходе не будет вовсе. */
  readonly closed: boolean;
  readonly declared: readonly string[];
}

/**
 * Первое поле пути, которого схема выхода не объявляет. Спуск идёт только по
 * тому, что схема говорит однозначно (`properties`, `items`, локальный
 * `$ref`); на комбинаторах, `patternProperties` и схеме-значении
 * `additionalProperties` он останавливается молча — там поле может быть.
 */
function undeclaredField(root: unknown, segments: readonly string[], extra: readonly string[]): UndeclaredField | undefined {
  let node = root;
  for (const [index, segment] of segments.entries()) {
    for (let hops = 0; hops < 8; hops += 1) {
      const ref = (node as { $ref?: unknown } | null)?.$ref;
      if (typeof ref !== 'string') break;
      if (!ref.startsWith('#/')) return undefined;
      node = ref
        .slice(2)
        .split('/')
        .reduce<unknown>((current, part) => (current as Record<string, unknown> | undefined)?.[part], root);
    }
    if (typeof node !== 'object' || node === null) return undefined;
    const schema = node as Record<string, unknown>;
    if ('oneOf' in schema || 'anyOf' in schema || 'allOf' in schema || 'patternProperties' in schema) return undefined;

    const properties = schema.properties as Record<string, unknown> | undefined;
    if (properties !== undefined) {
      if (Object.hasOwn(properties, segment)) {
        node = properties[segment];
        continue;
      }
      if (index === 0 && extra.includes(segment)) return undefined;
      if (typeof schema.additionalProperties === 'object' && schema.additionalProperties !== null) return undefined;
      return { field: segment, closed: schema.additionalProperties === false, declared: Object.keys(properties) };
    }
    if (schema.items !== undefined && /^\d+$/.test(segment)) {
      node = schema.items;
      continue;
    }
    return undefined;
  }
  return undefined;
}

/**
 * Обращения к выходу работы, которых её схема не обещает: подстановки
 * `${jobs.<работа>.output.<поле>}`, условия `if` и `while` циклов.
 *
 * Без проверки опечатка в имени поля видна только отказом позднего раскрытия —
 * после того, как работа-производитель уже исполнена и оплачена; в условии её
 * не видно вовсе: отсутствующее поле ложно, и работа тихо пропускается.
 * Закрытая схема (`additionalProperties: false`) делает промах достоверным —
 * это ошибка; открытая поля не запрещает, поэтому там предупреждение.
 */
function checkOutputFields(
  pipeline: Pipeline,
  substitutions: ExpandedPipeline['substitutions'],
  graph: Graph,
  registry: Registry,
  push: (diagnostic: Diagnostic) => void,
): void {
  const outputs = new Map<string, ProducerOutput>();
  const outputOf = (job: Job): ProducerOutput => {
    const known = outputs.get(job.id);
    if (known !== undefined) return known;
    const found = producerOutput(job, registry);
    outputs.set(job.id, found);
    return found;
  };

  const reported = new Set<string>();
  const check = (
    path: readonly string[],
    subject: string,
    location: { readonly file: string; readonly at: string },
  ): void => {
    const [producerId, space, ...fields] = path;
    if (producerId === undefined || space !== 'output') return;
    const producer = graph.byId.get(producerId);
    if (producer === undefined) return;

    const mark = `${location.file}\u0000${location.at}\u0000${path.join('.')}`;
    if (reported.has(mark)) return;
    const output = outputOf(producer);

    if (output.kind === 'none') {
      reported.add(mark);
      push({
        severity: 'error',
        message: `${subject} jobs.${path.join('.')}, а работа ${producerId} выхода не объявляет`,
        ...location,
        hint: `Выход публикует только работа с ключом output: добавьте в работу ${producerId} output: { from: <шаг> }; шагу agent или run нужен ещё output_schema`,
      });
      return;
    }
    if (output.kind !== 'schema') return;

    const missing = undeclaredField(output.schema, fields, output.extra);
    if (missing === undefined) return;
    reported.add(mark);
    const closest = closestName(missing.field, missing.declared);
    push({
      severity: missing.closed ? 'error' : 'warning',
      message: `${subject} jobs.${path.join('.')} — схема выхода работы ${producerId} не объявляет поле «${missing.field}»`,
      ...location,
      hint: [
        closest === undefined ? undefined : `Возможно, имелось в виду «${closest}»`,
        `Объявлены: ${missing.declared.join(', ') || 'нет'} (${output.source})`,
        missing.closed
          ? 'Схема закрыта (additionalProperties: false): такого поля в выходе не будет'
          : 'Схема поля не запрещает, но и не обещает: без него подстановка откажет посреди прогона, а условие молча окажется ложным',
      ]
        .filter((part) => part !== undefined)
        .join('. '),
    });
  };

  for (const [key, list] of substitutions) {
    const [space, ownerId, field] = key.split('.');
    const owner = space === 'jobs' ? ownerId : undefined;
    // Подпись живёт по своим правилам (`checkDisplaySubstitutions`): выход ей недоступен вовсе.
    if (owner !== undefined && field === 'display') continue;
    for (const item of list) {
      if (item.namespace !== 'jobs') continue;
      const path = item.path.split('.');
      // Ссылку работы на саму себя разбирает `checkJobSubstitutions`.
      if (path[0] === owner) continue;
      check(
        path,
        `${owner === undefined ? 'Пайплайн' : `Работа ${owner}`} подставляет`,
        substitutionLocation(item, key, pipeline.file),
      );
    }
  }

  const condition = (text: string, subject: string, at: string): void => {
    let expression;
    try {
      expression = parseExpression(text, at);
    } catch {
      // Неразборчивое выражение называет своя проверка (`checkCondition`, `checkLoopWhile`).
      return;
    }
    for (const path of references(expression)) {
      if (path[0] === 'jobs') check(path.slice(1), subject, { file: pipeline.file, at });
    }
  };
  for (const job of pipeline.jobs) {
    if (job.if !== undefined) condition(job.if, `Условие работы ${job.id} читает`, `jobs.${job.id}.if`);
  }
  for (const loop of pipeline.loops) {
    if (loop.while !== undefined) condition(loop.while, `Условие while цикла ${loop.id} читает`, `loops.${loop.id}.while`);
  }
}

/** Путь подстановки внутри шага: `jobs.<работа>.steps.<номер>…`. */
const STEP_FIELD_KEY = /^jobs\.([^.]+)\.steps\.(\d+)(?:\.|$)/;

/**
 * Подстановки `${steps.<шаг>.output.<поле>}` — выход предыдущего шага той же
 * работы. Раскрываются перед самим шагом, поэтому допустимы только в полях
 * шага и только от шага выше по работе; шаг-производитель обязан давать
 * структурированный выход, а поле — быть объявлено его схемой (то же правило,
 * что у `${jobs.<работа>.output.<поле>}`, `checkOutputFields`). Иначе промах
 * виден лишь отказом посреди работы — после того, как шаги выше уже оплачены.
 */
function checkStepOutputSubstitutions(
  pipeline: Pipeline,
  substitutions: ExpandedPipeline['substitutions'],
  byId: ReadonlyMap<string, Job>,
  registry: Registry,
  push: (diagnostic: Diagnostic) => void,
): void {
  const reported = new Set<string>();
  for (const [key, list] of substitutions) {
    for (const item of list) {
      if (item.namespace !== 'steps') continue;
      const location = substitutionLocation(item, key, pipeline.file);
      const mark = `${location.file}\u0000${location.at}\u0000${item.expression}`;
      if (reported.has(mark)) continue;
      const report = (message: string, hint: string, severity: Diagnostic['severity'] = 'error'): void => {
        reported.add(mark);
        push({ severity, message, ...location, hint });
      };

      // Подпись разбирает `checkDisplaySubstitutions`: у неё свой перечень.
      if (/^jobs\.[^.]+\.display\./.test(key)) continue;
      const owner = STEP_FIELD_KEY.exec(key);
      const job = owner === null ? undefined : byId.get(owner[1] as string);
      if (owner === null || job === undefined) {
        report(
          `${key.startsWith('jobs.') ? `Работа ${key.split('.')[1]}` : 'Пайплайн'} подставляет ${item.expression} вне шага`,
          'Выход шага раскрывается перед следующим шагом той же работы и доступен только в полях шага: prompt, run, env, input, with, expect',
        );
        continue;
      }

      const index = Number(owner[2]);
      const reader = job.steps[index];
      const [producerId, space, ...fields] = item.path.split('.');
      const subject = `Шаг ${job.id}/${reader?.id ?? index} подставляет ${item.expression}`;
      const stepIds = job.steps.map((step) => step.id);
      const position = job.steps.findIndex((step) => step.id === producerId);
      if (producerId === undefined || position === -1) {
        const closest = producerId === undefined ? undefined : closestName(producerId, stepIds);
        report(
          `${subject} — шага ${producerId ?? '?'} в работе ${job.id} нет`,
          [
            closest === undefined ? undefined : `Возможно, имелось в виду «${closest}»`,
            `Шаги работы: ${stepIds.join(', ')}. Выход шага другой работы читается подстановкой jobs.<работа>.output`,
          ]
            .filter((part) => part !== undefined)
            .join('. '),
        );
        continue;
      }
      if (position >= index) {
        report(
          `${subject} — шаг ${producerId} идёт ${position === index ? 'этим же шагом' : 'ниже'}, его выхода к этому моменту нет`,
          'Подстановка читает выход шага, исполненного раньше в той же работе',
        );
        continue;
      }
      if (space !== 'output') {
        report(
          `${subject} — у шага доступен только выход: steps.${producerId}.output.<поле>`,
          `Статус и данные шага в подстановке не раскрываются; поле выхода — ${'${'}steps.${producerId}.output.<поле>${'}'}`,
        );
        continue;
      }

      const producer = job.steps[position] as Step;
      if ((producer.kind === 'agent' || producer.kind === 'run') && producer.outputSchemaPath === undefined) {
        report(
          `${subject} — шаг ${producerId} структурированного выхода не даёт`,
          `Объявите шагу ${producerId} output_schema: без схемы ${producer.kind === 'agent' ? 'агентский шаг' : 'шаг run'} выхода не публикует`,
        );
        continue;
      }
      const extra = producer.kind === 'discuss' ? DISCUSS_ENGINE_FIELDS : [];
      const declared = producer.kind === 'plugin' ? undefined : producer.outputSchemaPath;
      const contribution = producer.kind === 'plugin' ? registry.steps.get(producer.name) : undefined;
      const schema =
        declared !== undefined
          ? readJsonSchema(declared)
          : contribution !== undefined && hasStepExecutor(contribution)
            ? contribution.output
            : undefined;
      if (schema === undefined) continue;
      const missing = undeclaredField(schema, fields, extra);
      if (missing === undefined) continue;
      const closest = closestName(missing.field, missing.declared);
      report(
        `${subject} — схема выхода шага ${producerId} не объявляет поле «${missing.field}»`,
        [
          closest === undefined ? undefined : `Возможно, имелось в виду «${closest}»`,
          `Объявлены: ${missing.declared.join(', ') || 'нет'} (${declared ?? `вид шага ${producer.kind === 'plugin' ? producer.name : producer.kind}`})`,
          missing.closed
            ? 'Схема закрыта (additionalProperties: false): такого поля в выходе не будет'
            : 'Схема поля не запрещает, но и не обещает: без него подстановка откажет посреди работы',
        ]
          .filter((part) => part !== undefined)
          .join('. '),
        missing.closed ? 'error' : 'warning',
      );
    }
  }
}

/** Поле вида шага, принимающее список либо целую ссылку `${…}` на список выше по графу. */
const WHOLE_REFERENCE = /^\$\{\s*(jobs|steps)\.([A-Za-z0-9_.-]+)\s*\}$/;

/**
 * Принимает ли поле схемы вклада «список или ссылку на него»: `anyOf` с
 * ветвью-массивом и ветвью-строкой целой подстановки (как `decision.choices`).
 * Признак — форма схемы, а не имя вида: поле стороннего вида с той же формой
 * проверяется тем же правилом.
 */
function acceptsListReference(schema: unknown): boolean {
  const branches = (schema as { anyOf?: unknown } | null)?.anyOf;
  if (!Array.isArray(branches)) return false;
  const list = branches.some((branch) => (branch as { type?: unknown } | null)?.type === 'array');
  const reference = branches.some((branch) => {
    const pattern = (branch as { pattern?: unknown } | null)?.pattern;
    return typeof pattern === 'string' && pattern.startsWith('^\\$\\{');
  });
  return list && reference;
}

/**
 * Узел схемы по пути полей — только там, где схема говорит однозначно
 * (`properties`, `items`, локальный `$ref`); иначе `undefined`, и проверять
 * нечего.
 */
function schemaNodeAt(root: unknown, segments: readonly string[]): Record<string, unknown> | undefined {
  let node = root;
  const follow = (): void => {
    for (let hops = 0; hops < 8; hops += 1) {
      const ref = (node as { $ref?: unknown } | null)?.$ref;
      if (typeof ref !== 'string' || !ref.startsWith('#/')) return;
      node = ref
        .slice(2)
        .split('/')
        .reduce<unknown>((current, part) => (current as Record<string, unknown> | undefined)?.[part], root);
    }
  };
  for (const segment of segments) {
    follow();
    if (typeof node !== 'object' || node === null) return undefined;
    const schema = node as Record<string, unknown>;
    const properties = schema.properties as Record<string, unknown> | undefined;
    if (properties !== undefined && Object.hasOwn(properties, segment)) node = properties[segment];
    else if (schema.items !== undefined && /^\d+$/.test(segment)) node = schema.items;
    else return undefined;
  }
  follow();
  return typeof node === 'object' && node !== null ? (node as Record<string, unknown>) : undefined;
}

/**
 * Ссылка на список (`choices: ${jobs.ideas.output.concepts}`), чья схема
 * выхода объявляет поле не списком: такая подстановка раскрылась бы строкой
 * или объектом и отказала шаг уже после того, как работа-производитель
 * исполнена и оплачена. Где схема молчит (нет схемы, комбинатор, тип не
 * назван), проверять нечего — откажет исполнитель, назвав, что пришло.
 */
function checkListReferences(
  pipeline: Pipeline,
  graph: Graph,
  registry: Registry,
  push: (diagnostic: Diagnostic) => void,
): void {
  for (const job of pipeline.jobs) {
    for (const [index, step] of job.steps.entries()) {
      if (step.kind !== 'plugin' || typeof step.fields !== 'object' || step.fields === null) continue;
      const contribution = registry.steps.get(step.name);
      if (contribution === undefined || !hasStepExecutor(contribution)) continue;
      const properties = (contribution.fields as { properties?: Record<string, unknown> }).properties ?? {};
      for (const [field, value] of Object.entries(step.fields as Record<string, unknown>)) {
        if (typeof value !== 'string' || !acceptsListReference(properties[field])) continue;
        const match = WHOLE_REFERENCE.exec(value);
        if (match === null) continue;
        const [producerId, space, ...path] = (match[2] as string).split('.');
        if (producerId === undefined || space !== 'output') continue;

        let schema: unknown;
        if (match[1] === 'jobs') {
          const producer = graph.byId.get(producerId);
          const output = producer === undefined ? undefined : producerOutput(producer, registry);
          schema = output?.kind === 'schema' ? output.schema : undefined;
        } else {
          const producer = job.steps.find((candidate) => candidate.id === producerId);
          if (producer?.kind === 'plugin') {
            const kind = registry.steps.get(producer.name);
            schema = kind !== undefined && hasStepExecutor(kind) ? kind.output : undefined;
          } else if (producer !== undefined && 'outputSchemaPath' in producer && producer.outputSchemaPath !== undefined) {
            schema = readJsonSchema(producer.outputSchemaPath);
          }
        }
        const type = schemaNodeAt(schema, path)?.type;
        const types = typeof type === 'string' ? [type] : Array.isArray(type) ? type : undefined;
        if (types === undefined || types.includes('array')) continue;
        const base = contribution.document !== undefined ? `jobs.${job.id}.steps.${index}` : `jobs.${job.id}.steps.${index}.${step.name}`;
        push({
          severity: 'error',
          message: `${field} шага ${job.id}/${step.id} ссылается на ${value}, а схема выхода объявляет это поле типом ${types.join(' | ')}, не списком`,
          file: job.source,
          at: `${base}.${field}`,
          hint: 'Ссылка должна называть список (type: array) — массив строк или объектов',
        });
      }
    }
  }
}

/**
 * Подстановки внутри блока `display`.
 *
 * Правила здесь свои и обратны правилам полей, потребляемых шагом. Подпись
 * раскрывается витриной в момент отрисовки, против уже записанных данных, —
 * поэтому самоссылка `${jobs.<сам>.data.*}` тут законна, а требование «работа
 * выше по графу» бессмысленно: к отрисовке в графе завершились все.
 *
 * Проверяется ровно то, что на этапе разбора и правда неверно: имя работы,
 * которой в пайплайне нет, и обращение не к `data` — единственному
 * пространству, которое витрина умеет раскрыть.
 */
function checkDisplaySubstitutions(
  job: Job,
  substitutions: ExpandedPipeline['substitutions'],
  byId: ReadonlyMap<string, Job>,
  pipelineFile: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  const prefix = `jobs.${job.id}.display.`;

  for (const [key, list] of substitutions) {
    if (!key.startsWith(prefix)) continue;

    for (const item of list) {
      // Неотложенное имя (`inputs`, `params`, `project`) уже раскрыто разбором
      // и до витрины доезжает литералом: проверять в подписи нечего.
      if (!item.deferred) continue;
      const location = substitutionLocation(item, key, pipelineFile);

      if (item.namespace !== 'jobs') {
        push({
          severity: 'error',
          message: `display работы ${job.id} подставляет ${item.expression} — в подписи доступно только пространство jobs.<работа>.data.<ключ>`,
          ...location,
          hint: 'Подпись раскрывается витриной, а не движком: пространства run и env к этому моменту принадлежат уже завершённому прогону',
        });
        continue;
      }

      const [other, namespace, dataKey] = item.path.split('.');
      if (other === undefined || !byId.has(other)) {
        push({
          severity: 'error',
          message: `display работы ${job.id} подставляет ${item.expression} — работы ${other ?? '?'} нет в пайплайне`,
          ...location,
          hint: similarJobsHint(other ?? '', byId),
        });
        continue;
      }

      if (namespace !== 'data') {
        push({
          severity: 'error',
          message: `display работы ${job.id} подставляет ${item.expression} — в подписи доступны только данные работы`,
          ...location,
          hint: `Допустимо ${'${'}jobs.${other}.data.<ключ>${'}'}: их публикует сама работа командой burnex data`,
        });
        continue;
      }

      // Подпись раскрывается мягко (ключ без значения — просто пустое поле),
      // но ключ, которого объявление производителя не содержит вовсе, не
      // раскроется ни при каком ходе прогона — это опечатка, а не пустое
      // место (design.md, решение 8).
      const producer = byId.get(other) as Job;
      if (dataKey === undefined || !producer.data.includes(dataKey)) {
        push({
          severity: 'error',
          message: `display работы ${job.id} подставляет ${item.expression} — работа ${other} не объявляет ключ данных «${dataKey ?? '?'}»`,
          ...location,
          hint:
            producer.data.length === 0
              ? `Работа ${other} не объявляет ни одного ключа данных`
              : `Объявлены: ${producer.data.join(', ')}`,
        });
      }
    }
  }
}

/**
 * Идентификаторы работ, похожие на отсутствующее имя, — для подсказки. Похож
 * тот, чей префикс до первого дефиса совпадает: типичный промах — общий файл
 * промпта на пайплайне с дорожками, называющий работу без её суффикса
 * (`propose` вместо `propose-a`/`propose-b`).
 */
function similarJobsHint(missing: string, byId: ReadonlyMap<string, Job>): string {
  const instances = [...byId.values()].filter((job) => job.matrix?.of === missing).map((job) => job.id);
  if (instances.length > 0) {
    return `${missing} — матрица: её выход, статус и данные есть только у экземпляров (${instances.join(', ')}); сошлитесь на нужный экземпляр. Ждать все экземпляры можно и по имени матрицы — needs: [${missing}]`;
  }
  const all = [...byId.keys()];
  const prefix = missing.split('-')[0];
  const similar = all.filter((id) => id !== missing && id.split('-')[0] === prefix).sort();
  if (similar.length > 0) return `Похожие идентификаторы: ${similar.join(', ')}`;
  return `Объявлены: ${all.sort().join(', ') || 'нет'}`;
}

/**
 * Место подстановки: для поля документа — объявивший его файл и точечный путь
 * поля, для текста, взятого из подключённого файла (промпт), — сам этот файл и
 * позиция выражения в нём.
 *
 * Объявивший файл берётся из самой подстановки: у тела подключённой работы это
 * `jobs/*.yml`, а у `with` и прочей обвязки того же подключения — пайплайн,
 * и по одному лишь ключу карты их не различить.
 */
function substitutionLocation(
  item: Substitution,
  key: string,
  pipelineFile: string,
): { file: string; at: string } {
  if (item.origin === undefined) return { file: item.file ?? pipelineFile, at: key };
  return { file: item.origin, at: `${item.line}:${item.column}` };
}

/**
 * Подстановки `${jobs.<id>.*}` в полях самого пайплайна — контексте, env,
 * бюджете: они принадлежат не работе, и перебор по работам их не видит.
 *
 * Проверяется только существование имени: у поля уровня пайплайна нет
 * предшественниц, оно раскрывается в каждой работе отдельно, и «выше по графу»
 * для него не определено. Отсутствующее же имя не разрешится ни у одной.
 */
function checkPipelineSubstitutions(
  substitutions: ExpandedPipeline['substitutions'],
  byId: ReadonlyMap<string, Job>,
  pipelineFile: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  const flagged = new Set<string>();

  for (const [key, list] of substitutions) {
    if (key.startsWith('jobs.')) continue;

    for (const item of list) {
      if (item.namespace !== 'jobs') continue;
      const other = item.path.split('.')[0];
      if (other === undefined || byId.has(other) || flagged.has(other)) continue;
      flagged.add(other);
      push({
        severity: 'error',
        message: `Пайплайн подставляет ${item.expression} — работы ${other} нет в пайплайне`,
        ...substitutionLocation(item, key, pipelineFile),
        hint: similarJobsHint(other, byId),
      });
    }
  }
}

/**
 * Подстановки `${jobs.<id>.*}` в определении работы (контекст, env, run,
 * бюджет, промпт — всё, что не `if`).
 *
 * Имя, отсутствующее в графе, не разрешится ни при каком порядке исполнения —
 * это ошибка независимо от concurrency и needs. Имя, которое в графе есть, но
 * не входит в число предшественниц, — тоже ошибка, а не предупреждение: выход
 * публикует работа выше по графу, и у работы вне предшественниц он на момент
 * подстановки не опубликован ни при каком concurrency — в отличие от `if`,
 * читающего исход, а не выход, где порядок объявления при concurrency: 1
 * порой достаточен.
 */
function checkJobSubstitutions(
  job: Job,
  upstream: ReadonlySet<string>,
  substitutions: ExpandedPipeline['substitutions'],
  byId: ReadonlyMap<string, Job>,
  pipelineFile: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  const prefix = `jobs.${job.id}.`;
  const displayPrefix = `${prefix}display.`;
  const flagged = new Set<string>();

  for (const [key, list] of substitutions) {
    if (!key.startsWith(prefix)) continue;
    // Подпись живёт по своим правилам и проверяется отдельно: её раскрывает
    // витрина в момент отрисовки, а не движок перед исполнением работы.
    if (key.startsWith(displayPrefix)) continue;

    for (const item of list) {
      if (item.namespace !== 'jobs') continue;
      // path подстановки уже без пространства: у `${jobs.propose.output.slug}`
      // это `propose.output.slug`, поэтому идентификатор работы — первый сегмент.
      const other = item.path.split('.')[0];

      // Собственные данные вне подписи: поля, потребляемые шагом, раскрываются
      // один раз на работу, до первого её шага, — и там работа заведомо ещё
      // ничего не опубликовала. Ссылка не опасна, она попросту не работает.
      if (other === job.id && item.path.split('.')[1] === 'data') {
        if (flagged.has(`${job.id}.data`)) continue;
        flagged.add(`${job.id}.data`);
        push({
          severity: 'error',
          message: `Работа ${job.id} подставляет ${item.expression} — собственные данные вне display`,
          ...substitutionLocation(item, key, pipelineFile),
          hint: 'Поля, потребляемые шагом, раскрываются до первого шага работы, когда данных ещё нет; собственные данные читает только display',
        });
        continue;
      }

      if (other === undefined || other === job.id || flagged.has(other)) continue;

      const location = substitutionLocation(item, key, pipelineFile);

      if (!byId.has(other)) {
        flagged.add(other);
        push({
          severity: 'error',
          message: `Работа ${job.id} подставляет ${item.expression} — работы ${other} нет в пайплайне`,
          ...location,
          hint: similarJobsHint(other, byId),
        });
        continue;
      }

      if (job.needs === 'all' || upstream.has(other)) continue;
      flagged.add(other);

      push({
        severity: 'error',
        message: `Работа ${job.id} подставляет ${item.expression} — выход работы ${other}, не входящей в её зависимости`,
        ...location,
        hint: `Добавьте ${other} в needs или используйте needs: all`,
      });
    }
  }
}

/**
 * `${jobs.<работа>.data.<ключ>}` в полях, потребляемых шагом, сверяется с
 * объявлением названной работы — тем же образцом, что и разбор отказа записи
 * во время исполнения (`journal/data.ts`). Отдельная функция, а не ветка
 * `checkJobSubstitutions`: там подстановки одного и того же чужого `other`
 * схлопываются флагом после первой находки (`flagged.has(other)` в начале
 * цикла), а здесь разные ключи одной работы обязаны получить каждый свою
 * диагностику.
 */
function checkJobDataSubstitutions(
  job: Job,
  substitutions: ExpandedPipeline['substitutions'],
  byId: ReadonlyMap<string, Job>,
  pipelineFile: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  const prefix = `jobs.${job.id}.`;
  const displayPrefix = `${prefix}display.`;
  const flagged = new Set<string>();

  for (const [key, list] of substitutions) {
    if (!key.startsWith(prefix) || key.startsWith(displayPrefix)) continue;

    for (const item of list) {
      if (item.namespace !== 'jobs') continue;
      const [other, namespace, dataKey] = item.path.split('.');
      // Самоссылка на собственные данные вне display — уже отдельная ошибка
      // выше по функции; здесь она не дублируется.
      if (other === undefined || other === job.id || namespace !== 'data' || dataKey === undefined) {
        continue;
      }

      const producer = byId.get(other);
      // Отсутствие работы в пайплайне называет соседняя проверка выше.
      if (producer === undefined || producer.data.includes(dataKey)) continue;

      const flagKey = `${other}.${dataKey}`;
      if (flagged.has(flagKey)) continue;
      flagged.add(flagKey);

      push({
        severity: 'error',
        message: `Работа ${job.id} подставляет ${item.expression} — работа ${other} не объявляет ключ данных «${dataKey}»`,
        ...substitutionLocation(item, key, pipelineFile),
        hint:
          producer.data.length === 0
            ? `Работа ${other} не объявляет ни одного ключа данных`
            : `Объявлены: ${producer.data.join(', ')}`,
      });
    }
  }
}

const NEEDS_REFERENCE = /\$\{?NEEDS_([A-Za-z0-9_]+)/g;

/** Тексты работы, где упоминание `$NEEDS_…` что-то значит: команды `run` и предикаты `cmd`. */
function commandTexts(job: Job): { readonly text: string; readonly at: string }[] {
  const out: { text: string; at: string }[] = [];
  for (const step of job.steps) {
    const at = `jobs.${job.id}.steps.${step.index - 1}`;
    if (step.kind === 'run') {
      const parts = typeof step.command === 'string' ? [step.command] : step.command;
      for (const part of parts) out.push({ text: part, at: `${at}.run` });
    }
    if (step.kind === 'plugin') continue;
    for (const predicate of step.expect) {
      if (predicate.kind === 'cmd') out.push({ text: predicate.command, at: `${at}.expect` });
    }
  }
  for (const predicate of job.until?.check ?? []) {
    if (predicate.kind === 'cmd') out.push({ text: predicate.command, at: `jobs.${job.id}.until` });
  }
  return out;
}

/**
 * Выходы работы (`outputs:`) и упоминания `$NEEDS_<РАБОТА>_<КЛЮЧ>` в её командах
 * (job-outputs-key-value, design.md, решение 8).
 *
 * Упоминание необъявленного ключа — ошибка именно потому, что статически
 * существование ключа доказать нечем; пайплайн, который на него полагается,
 * объявляет его. Проверяется только текст документа: ссылка из внешнего
 * скрипта, который зовёт `run`, статически не видна.
 */
function checkJobOutputs(
  job: Job,
  graph: Graph,
  pipeline: Pipeline,
  push: (diagnostic: Diagnostic) => void,
): void {
  const at = `jobs.${job.id}`;
  const policy = { envDeny: pipeline.envDeny, secretEnvs: pipeline.secrets.map((secret) => secret.env) };

  const seen = new Set<string>();
  for (const key of job.outputs) {
    if (seen.has(key)) {
      push({
        severity: 'error',
        message: `Работа ${job.id} объявляет выход «${key}» повторно`,
        file: job.source,
        at: `${at}.outputs`,
      });
      continue;
    }
    seen.add(key);
    const rejection = keyRejection(job.id, key, policy);
    if (rejection !== undefined) {
      push({
        severity: 'error',
        message: `Работа ${job.id} не может объявить выход «${key}»: ${rejection}`,
        file: job.source,
        at: `${at}.outputs`,
        hint: 'Секреты выходами не передают — для них есть secrets:',
      });
    }
  }
  if (seen.size > MAX_OUTPUT_KEYS) {
    push({
      severity: 'error',
      message: `Работа ${job.id} объявляет ${seen.size} выходов — предел ${MAX_OUTPUT_KEYS}`,
      file: job.source,
      at: `${at}.outputs`,
    });
  }

  const direct = graph.dependencies.get(job.id) ?? [];
  const bySegment = new Map<string, string[]>();
  for (const id of direct) {
    const segment = needsJobSegment(id);
    bySegment.set(segment, [...(bySegment.get(segment) ?? []), id]);
  }
  for (const [segment, ids] of bySegment) {
    if (ids.length < 2) continue;
    push({
      severity: 'error',
      message: `Прямые зависимости ${ids.join(' и ')} работы ${job.id} дают один сегмент NEEDS_${segment}_ — их выходы не различить`,
      file: job.source,
      at: `${at}.needs`,
      hint: 'Переименуйте одну из работ: идентификаторы различаются только дефисом, подчёркиванием или регистром',
    });
  }

  const reported = new Set<string>();
  for (const { text, at: where } of commandTexts(job)) {
    for (const match of text.matchAll(NEEDS_REFERENCE)) {
      const name = match[1] as string;
      if (reported.has(name)) continue;
      reported.add(name);

      const reference = `NEEDS_${name}`;
      const prefixed = direct.filter((id) => name.startsWith(`${needsJobSegment(id)}_`));
      if (prefixed.length === 0) {
        const indirect = [...graph.byId.keys()].find((id) => name.startsWith(`${needsJobSegment(id)}_`));
        push({
          severity: 'error',
          message: `Работа ${job.id} упоминает ${reference}, но не зависит напрямую от работы, которая его публикует`,
          file: job.source,
          at: where,
          hint:
            indirect === undefined
              ? 'Выходы получают только прямые зависимости (needs)'
              : `Добавьте ${indirect} в needs: выходы получают только прямые зависимости`,
        });
        continue;
      }

      // Подходит только та зависимость, у которой остаток имени — её объявленный ключ.
      const declaring = prefixed.filter((id) =>
        graph.byId.get(id)?.outputs.includes(name.slice(needsJobSegment(id).length + 1)) === true,
      );
      if (declaring.length === 1) continue;
      if (declaring.length > 1) {
        push({
          severity: 'error',
          message: `Ссылка ${reference} в работе ${job.id} неоднозначна: подходят работы ${declaring.join(' и ')}`,
          file: job.source,
          at: where,
          hint: 'Переименуйте ключ или работу, чтобы имя читалось одним способом',
        });
        continue;
      }
      const producers = prefixed.map((id) => {
        const declared = graph.byId.get(id)?.outputs ?? [];
        return `${id}: ${declared.length === 0 ? 'выходов не объявлено' : declared.join(', ')}`;
      });
      push({
        severity: 'error',
        message: `Работа ${job.id} упоминает ${reference} — ключ не объявлен в outputs работы ${prefixed.join(' и ')}`,
        file: job.source,
        at: where,
        hint: `Объявлено — ${producers.join('; ')}`,
      });
    }
  }
}

/**
 * Перечень `context_upstream`, называющий работу вне предшественников.
 *
 * Блок контекста собирается из выходов работ выше по графу, и имя за их
 * пределами в перечне не отбирает ничего: работа, названная явно, в блок не
 * попадает, и шаг молча получает контекст беднее заявленного. Это ошибка
 * определения — перечень называет ровно то, что автор хотел видеть.
 */
function checkContextUpstream(
  job: Job,
  upstream: ReadonlySet<string>,
  push: (diagnostic: Diagnostic) => void,
): void {
  const selector = job.contextUpstream;
  if (selector === 'all' || selector === 'none') return;

  for (const other of selector) {
    if (upstream.has(other)) continue;
    push({
      severity: 'error',
      message: `context_upstream работы ${job.id} называет работу ${other}, которой нет выше по графу`,
      file: job.source,
      at: `jobs.${job.id}.context_upstream`,
      hint:
        other === job.id
          ? 'Работа не может взять в контекст собственный выход'
          : `Добавьте ${other} в needs или уберите её из context_upstream`,
    });
  }
}

function checkStep(
  job: Job,
  step: Step,
  base: string,
  options: ResolvedLintOptions,
  substitutions: ExpandedPipeline['substitutions'],
  envDenyMatchers: readonly RegExp[],
  envDenyPatterns: readonly string[],
  push: (diagnostic: Diagnostic) => void,
  knowledgeDeclared = false,
  pipelineMcp?: McpServers,
  pipelineFile?: string,
): void {
  const at = `jobs.${job.id}.steps.${step.index - 1}`;

  checkEnv(step.env, envDenyMatchers, envDenyPatterns, job.source, `${at}.env`, push);

  // Ключ принят форматом и записан в замок, но исполнителя у него нет: шаг,
  // на чей разбор сбоя автор рассчитывает, просто упадёт без `analysis.md`.
  // Молчать об этом значило бы обещать то, чего прогон не сделает.
  if ((step.kind === 'run' || step.kind === 'script') && step.onFail !== undefined) {
    push({
      severity: 'warning',
      message: `Шаг ${job.id}/${step.id} объявляет on_fail.analyze, но эта версия движка разбор сбоя не исполняет`,
      file: job.source,
      at: `${at}.on_fail`,
      hint: 'Ключ принимается, а агент после отказа шага не вызывается и analysis.md не пишется. Разбор сбоя сегодня — отдельная работа с on: failure и агентским шагом',
    });
  }

  // Выход кодом пропуска разбирается до `expect` (`runStep.ts`), поэтому
  // ожидание того же кода недостижимо: шаг, вышедший им, станет пропуском, а не
  // пройдёт предикат. Значение предиката число уже здесь — подстановка,
  // нераскрытая к разбору, отклонена раньше, и молча пропускать нечего.
  if ((step.kind === 'run' || step.kind === 'script') && step.skipExitCode !== undefined) {
    for (const predicate of step.expect) {
      if (predicate.kind === 'exit_code' && predicate.value === step.skipExitCode) {
        push({
          severity: 'error',
          message: `Шаг ${job.id}/${step.id}: expect exit_code ${predicate.value} совпадает с кодом пропуска skip_exit_code ${step.skipExitCode}`,
          file: job.source,
          at: `${at}.expect`,
          hint: 'Выход этим кодом объявлен пропуском и до expect не доходит — ожидание недостижимо. Выберите другой код пропуска или уберите ожидание',
        });
      }
    }
  }

  // Пустой префикс argv оставил бы исполнять пустую команду: первым элементом
  // стала бы сама строка `run`, а оболочки не было бы вовсе. Отказ — на шаге,
  // которому значение досталось, каким бы уровнем оно ни было объявлено.
  if (step.kind === 'run' && step.shell !== undefined && step.shell.length === 0) {
    push({
      severity: 'error',
      message: `Шаг ${job.id}/${step.id}: shell — пустой список`,
      file: job.source,
      at: `${at}.shell`,
      hint: 'Первым элементом идёт исполняемый файл оболочки, например [bash, -lc]. Уберите ключ, чтобы использовать sh -c',
    });
  }

  if (step.kind === 'review') checkReviewStep(job, step, at, options, push);
  if (step.kind === 'discuss') checkDiscussStep(job, step, at, options, push);

  // Участник шага `review` проверяется тем же кодом, что агентский шаг:
  // адрес называет участника, а место ключа — шаг `review` (агента участнику
  // объявляет стратегия, а не документ).
  for (const { id, call } of agentCallsOf(step)) {
    const address = isPanelStep(step) ? `${job.id}/${step.id}/${id}` : `${job.id}/${step.id}`;
    const agentAt = isPanelStep(step) ? `${at}.${step.kind}` : `${at}.agent`;
    const backend = options.config.backends[call.agent];
    if (backend === undefined) {
      push({
        severity: 'error',
        message: `Неизвестный бэкенд ${call.agent} у шага ${address}`,
        file: job.source,
        at: agentAt,
        hint: describeKnownAgents(options.config.agents, Object.keys(options.config.backends), call.agent),
      });
    } else if (!backend.enabled) {
      push({
        severity: 'error',
        message: `Бэкенд ${call.agent} выключен в конфигурации`,
        file: job.source,
        at: agentAt,
      });
    } else {
      const capable = declaredCapabilities(call.agent, backend, options.registry);
      checkPermissionsEnforce(job, call, call.agent, capable, at, push);
      checkMcp(job, call, call.agent, capable, at, pipelineMcp, pipelineFile, push);
      if (call.outputSchemaPath !== undefined && !capable.structuredOutput && !capable.schemaFromText) {
        push({
          severity: 'error',
          message: `Бэкенд ${call.agent} не поддерживает структурированный вывод, нужный для output_schema шага ${address}`,
          file: job.source,
          at: `${at}.output_schema`,
          hint: capabilityHint(call.agent, capable.configured.structuredOutput, 'structured_output', 'output_schema'),
        });
      }
    }
  }

  if (
    (step.kind === 'agent' || step.kind === 'run' || step.kind === 'script' || isPanelStep(step)) &&
    step.outputSchemaPath !== undefined
  ) {
    // Схему выхода шага `uses` объявляет манифест, а не место вызова: ключа
    // `output_schema` в документе у такого шага нет вовсе, и указывать на
    // него значило бы отправить автора править файл, где искомого нет.
    const uses = step.kind === 'script' ? step.uses : undefined;
    if (uses?.manifestPath === undefined) {
      checkDeclaredPath(
        {
          path: step.outputSchemaPath,
          declaredAt: `${at}.output_schema`,
          file: job.source,
          kind: 'Файл схемы',
        },
        substitutions,
        push,
      );
    } else if (!existsSync(step.outputSchemaPath)) {
      push({
        severity: 'error',
        message: `Шаг ${job.id}/${step.id}: файл схемы выхода шага ${uses.name} не найден: ${step.outputSchemaPath}`,
        file: uses.manifestPath,
        at: 'output_schema',
      });
    }
  }

  if (step.kind === 'script') checkScriptStep(job, step, at, substitutions, push);

  if (step.kind === 'plugin') {
    lintPluginStepKind(step, at, job.source, base, options, push);
    checkWaitingStepKind(job, step, at, options, push);
  }

  checkContext(step.context, base, job.source, `${at}.context`, substitutions, push, knowledgeDeclared);

  for (const [index, predicate] of step.expect.entries()) {
    if (predicate.kind === 'knowledge_valid' && !knowledgeDeclared) {
      push({
        severity: 'error',
        message: 'Предикат knowledge_valid объявлен, но практика памяти не объявлена',
        file: job.source,
        at: `${at}.expect.${index}.knowledge_valid`,
        hint: 'Объявите project.knowledge в .burnex/config.yml или уберите предикат',
      });
    }
    if (predicate.kind === 'schema') {
      checkDeclaredPath(
        {
          path: predicate.path,
          declaredAt: `${at}.expect.${index}.schema`,
          file: job.source,
          kind: 'Файл схемы',
        },
        substitutions,
        push,
      );
      continue;
    }
    if (predicate.kind === 'script') {
      checkScriptPredicate(
        predicate,
        `шага ${job.id}/${step.id}`,
        job.source,
        `${at}.expect.${index}`,
        substitutions,
        push,
      );
      continue;
    }
    if (predicate.kind === 'plugin') {
      lintPluginPredicate(predicate, `${at}.expect.${index}`, job.source, base, options, push);
      continue;
    }
    if (predicate.kind !== 'judge') continue;

    const backendName = predicate.agent ?? options.config.defaults.agent;
    const backend = options.config.backends[backendName];
    if (backend === undefined) {
      push({
        severity: 'error',
        message: `Неизвестный бэкенд судьи ${backendName} у шага ${job.id}/${step.id}`,
        file: job.source,
        at: `${at}.expect.${index}.agent`,
        hint: [describeBundledBackend(backendName), `Настроены: ${Object.keys(options.config.backends).sort().join(', ')}`]
          .filter((part) => part !== undefined)
          .join('. '),
      });
      continue;
    }
    const judgeCapable = declaredCapabilities(backendName, backend, options.registry);
    if (!judgeCapable.structuredOutput && !judgeCapable.schemaFromText) {
      push({
        severity: 'error',
        message: `Бэкенд судьи ${backendName} не поддерживает структурированный вывод`,
        file: job.source,
        at: `${at}.expect.${index}.agent`,
        hint: backend.structuredOutput
          ? `Вердикт судьи принимается только структурой { pass, reason }, а адаптер бэкенда ${backendName} структурированного вывода не объявляет, хотя backends.${backendName}.structured_output включён — назначьте судье другой бэкенд`
          : 'Вердикт судьи принимается только структурой { pass, reason } — бэкенд обязан объявлять structured_output: true',
      });
    }
    // Настроенный бэкенд без адаптера — отказ прогона на первом вызове судьи;
    // линт обязан назвать это раньше, чем потрачен первый токен.
    const { registry } = options;
    if (!registry.backends.has(backendName)) {
      push({
        severity: 'error',
        message: `Адаптер бэкенда судьи ${backendName} не предоставлен ни встроенно, ни плагином`,
        file: job.source,
        at: `${at}.expect.${index}.agent`,
        hint: `Доступны: ${availableNames(registry, 'backends').join(', ')}. Плагин объявляется ключом plugins: ${docsUrl('plugins')}`,
      });
    }
  }

  // Предикат плагина структурен наравне со встроенными: он вычисляется без
  // обращения к агенту, и предупреждать «гейт держится только на суждении»
  // при нём было бы неправдой.
  const structural = step.expect.filter((predicate) => predicate.kind !== 'judge' || predicate.hard);
  if (step.expect.length > 0 && structural.length === 0) {
    push({
      severity: 'warning',
      message: `У шага ${job.id}/${step.id} нет структурных предикатов`,
      file: job.source,
      at: `${at}.expect`,
      hint: 'Гейт держится только на суждении агента',
    });
  }

  // Факт работы за шаг проверяет и условие сходимости работы: `until.check`
  // вычисляется после шагов итерации, и шаг, не сделавший ничего, оставит его
  // красным. Замечание при таком цикле было бы ложным — и не имело бы записи,
  // на которой оно молчит.
  const verifiedByLoop = job.until?.check.some((predicate) => !isChangedOnly(predicate)) === true;
  if (step.expect.length === 1 && isChangedOnly(step.expect[0]) && !verifiedByLoop) {
    push({
      severity: 'warning',
      message: `У шага ${job.id}/${step.id} единственный предикат — changed_only`,
      file: job.source,
      at: `${at}.expect`,
      hint: 'Он проверяет границы изменений, но не факт работы: шаг, не сделавший ничего, его пройдёт',
    });
  }
}

/**
 * Диагностика неразрешённого шага `script` — по тому, какой из трёх шагов
 * разрешения не сработал (`resolveScript` в `expand.ts`). Ненайденный файл
 * пропускает ту же проверку, что и прочие объявленные пути
 * (`pathCheckSkipped`): значение с подстановкой или глобом линт не проверяет.
 * Неизвестный раннер и неразрешимый выбор от этого правила не зависят — они
 * возникают только когда файл уже найден, и способ, каким собран его путь,
 * на них не влияет.
 */
/**
 * Шаг `review` (`review-strategies`): промах стратегии — ошибка, как промах
 * `uses`; стратегия только из домашнего слоя и локальный профиль, перекрывший
 * профиль настроек, — предупреждения (design.md, «Риски»; решение 1).
 */
function checkReviewStep(
  job: Job,
  step: Extract<Step, { kind: 'review' }>,
  at: string,
  options: ResolvedLintOptions,
  push: (diagnostic: Diagnostic) => void,
): void {
  if (step.unresolved !== undefined) {
    push({
      severity: 'error',
      message: `Шаг ${job.id}/${step.id}: ${describeStrategyUnresolved(step.unresolved)}`,
      file: step.unresolved.reason === 'invalid' ? step.unresolved.path : job.source,
      at: step.unresolved.reason === 'invalid' && step.unresolved.at !== undefined ? step.unresolved.at : `${at}.review`,
    });
    return;
  }
  if (step.strategy.layer === 'home') {
    push({
      severity: 'warning',
      message: `Шаг ${job.id}/${step.id} зависит от стратегии ревью ${step.strategy.name ?? step.strategy.ref} домашнего слоя`,
      file: job.source,
      at: `${at}.review`,
      hint: `Стратегия найдена только в ${step.strategy.path ?? '~/.burnex/review-strategies/'}: на другой машине прогон её не найдёт — положите её в .burnex/review-strategies/ проекта`,
    });
  }
  // Имплементатор нужен только защите (`review-defend`, решение 2): при
  // другом режиме поле ничего бы не делало, а автор ждал бы защиты. Ссылку
  // саму проверяет раскрытие — без графа работ её не разрешить.
  if (step.implementer !== undefined && step.mode !== 'defend') {
    push({
      severity: 'error',
      message: `Шаг ${job.id}/${step.id} называет имплементатора ${step.implementer.job}.${step.implementer.step}, а стратегия ${step.strategy.name ?? step.strategy.ref} — в режиме ${step.mode}`,
      file: job.source,
      at: `${at}.implementer`,
      hint: 'implementer действует только при mode: defend стратегии: смените режим стратегии или уберите поле',
    });
  }
  const reported = new Set<string>();
  for (const participant of [
    ...step.reviewers,
    ...(step.aggregator === undefined ? [] : [step.aggregator]),
    ...(step.defender === undefined ? [] : [step.defender]),
  ]) {
    const name = participant.profile;
    if (participant.localProfile !== true || name === undefined || reported.has(name)) continue;
    const shadowed = options.config.agents[name];
    if (shadowed === undefined) continue;
    reported.add(name);
    push({
      severity: 'warning',
      message: `Стратегия ревью ${step.strategy.name ?? step.strategy.ref} перекрывает профиль ${name} настроек своим`,
      file: step.strategy.path ?? job.source,
      at: `profiles.${name}`,
      hint: `Участники стратегии исполняются её профилем; профиль настроек объявлен в ${shadowed.file}`,
    });
  }
}

/**
 * Шаг `discuss` (`discuss-step`): промах стратегии обсуждения, стратегия
 * только из домашнего слоя и локальный профиль, перекрывающий профиль
 * настроек, — теми же словами, что у шага `review`.
 */
function checkDiscussStep(
  job: Job,
  step: Extract<Step, { kind: 'discuss' }>,
  at: string,
  options: ResolvedLintOptions,
  push: (diagnostic: Diagnostic) => void,
): void {
  if (step.unresolved !== undefined) {
    push({
      severity: 'error',
      message: `Шаг ${job.id}/${step.id}: ${describeStrategyUnresolved(step.unresolved, 'стратегия обсуждения')}`,
      file: step.unresolved.reason === 'invalid' ? step.unresolved.path : job.source,
      at: step.unresolved.reason === 'invalid' && step.unresolved.at !== undefined ? step.unresolved.at : `${at}.discuss`,
    });
    return;
  }
  if (step.strategy.layer === 'home') {
    push({
      severity: 'warning',
      message: `Шаг ${job.id}/${step.id} зависит от стратегии обсуждения ${step.strategy.name ?? step.strategy.ref} домашнего слоя`,
      file: job.source,
      at: `${at}.discuss`,
      hint: `Стратегия найдена только в ${step.strategy.path ?? '~/.burnex/discussion-strategies/'}: на другой машине прогон её не найдёт — положите её в .burnex/discussion-strategies/ проекта`,
    });
  }
  const reported = new Set<string>();
  for (const participant of [...step.participants, ...(step.author === undefined ? [] : [step.author]), ...(step.aggregator === undefined ? [] : [step.aggregator])]) {
    const name = participant.profile;
    if (participant.localProfile !== true || name === undefined || reported.has(name)) continue;
    const shadowed = options.config.agents[name];
    if (shadowed === undefined) continue;
    reported.add(name);
    push({
      severity: 'warning',
      message: `Стратегия обсуждения ${step.strategy.name ?? step.strategy.ref} перекрывает профиль ${name} настроек своим`,
      file: step.strategy.path ?? job.source,
      at: `profiles.${name}`,
      hint: `Участники стратегии исполняются её профилем; профиль настроек объявлен в ${shadowed.file}`,
    });
  }
}

function checkScriptStep(
  job: Job,
  step: Extract<Step, { kind: 'script' }>,
  at: string,
  substitutions: ExpandedPipeline['substitutions'],
  push: (diagnostic: Diagnostic) => void,
): void {
  const unresolved = step.unresolved;
  if (unresolved === undefined) return;

  // Шаг, собранный из манифеста, отказывает и по причинам, общим с шагом
  // `script`: раннер выбирается теми же тремя правилами. Место объявления у
  // них при этом другое — манифест, а не документ пайплайна, — и сообщение
  // обязано называть его, а не ключи `runner`/`script`, которых у шага `uses`
  // в документе нет.
  const uses = step.uses;

  switch (unresolved.reason) {
    case 'file_not_found': {
      if (pathCheckSkipped(step.path, [`${at}.script`], substitutions)) return;
      push({
        severity: 'error',
        message: `Файл скрипта шага ${job.id}/${step.id} не найден ни в одном слое`,
        file: job.source,
        at: `${at}.script`,
        hint: `Искали: ${unresolved.searched.join(', ')}${describeBroken(unresolved.broken)}`,
      });
      return;
    }

    case 'resource_conflict': {
      push({
        severity: 'error',
        message: `Шаг ${job.id}/${step.id}: ${describeResourceConflict(unresolved)}`,
        file: job.source,
        at: unresolved.resource === 'step' ? `${at}.uses` : `${at}.script`,
        hint: 'Переименуйте ресурс в одном из пакетов, уберите один из пакетов либо положите свою копию в свободный каталог .burnex/',
      });
      return;
    }

    case 'unknown_runner': {
      const known = `Известны: ${unresolved.known.join(', ') || '(таблица раннеров пуста)'}`;
      push(
        uses === undefined
          ? {
              severity: 'error',
              message: `Шаг ${job.id}/${step.id} называет неизвестный раннер ${unresolved.runner}`,
              file: job.source,
              at: `${at}.runner`,
              hint: known,
            }
          : {
              severity: 'error',
              message: `Шаг ${job.id}/${step.id}: манифест шага ${uses.name} называет неизвестный раннер ${unresolved.runner}`,
              file: uses.manifestPath ?? job.source,
              at: uses.manifestPath === undefined ? `${at}.uses` : 'runner',
              hint: known,
            },
      );
      return;
    }

    case 'runner_undetermined': {
      const extensions = `Известные расширения таблицы раннеров: ${unresolved.extensions.join(', ') || '(таблица раннеров пуста)'}`;
      push(
        uses === undefined
          ? {
              severity: 'error',
              message: `Раннер шага ${job.id}/${step.id} не определяется ни расширением, ни shebang`,
              file: job.source,
              at: `${at}.script`,
              hint: `${extensions}. Назовите runner явно`,
            }
          : {
              severity: 'error',
              message: `Шаг ${job.id}/${step.id}: раннер шага ${uses.name} не определяется ни расширением файла, ни shebang`,
              file: uses.manifestPath ?? job.source,
              at: uses.manifestPath === undefined ? `${at}.uses` : 'file',
              hint: `${extensions}. Назовите runner в манифесте шага`,
            },
      );
      return;
    }

    // Пять причин ниже — отказ шага `uses` (design.md изменения
    // reusable-steps, решение 8). Имя шага `uses` никогда не несёт
    // подстановки — форма проверена разбором (`UsesNameSchema`), — и
    // `pathCheckSkipped` здесь не нужен ни одной из них.
    case 'step_not_found': {
      push({
        severity: 'error',
        message: `Шаг ${job.id}/${step.id}: переиспользуемый шаг ${unresolved.name} не найден ни в одном слое`,
        file: job.source,
        at: `${at}.uses`,
        hint: `Искали: ${unresolved.searched.join(', ')}${describeBroken(unresolved.broken)}`,
      });
      return;
    }

    case 'manifest_invalid': {
      push({
        severity: 'error',
        message: `Шаг ${job.id}/${step.id}: манифест шага ${unresolved.name} некорректен`,
        file: job.source,
        at: `${at}.uses`,
        hint: `${unresolved.manifestPath}: ${unresolved.detail}`,
      });
      return;
    }

    case 'name_mismatch': {
      push({
        severity: 'error',
        message: `Шаг ${job.id}/${step.id}: манифест объявляет name: ${unresolved.manifestName}, а каталог называется ${unresolved.name}`,
        file: job.source,
        at: `${at}.uses`,
        hint: unresolved.manifestPath,
      });
      return;
    }

    case 'step_file_missing': {
      push({
        severity: 'error',
        message: `Шаг ${job.id}/${step.id}: файл шага ${unresolved.name} не найден`,
        file: job.source,
        at: `${at}.uses`,
        hint: `Ожидался ${unresolved.expectedPath} (манифест ${unresolved.manifestPath})`,
      });
      return;
    }

    case 'params_invalid': {
      push({
        severity: 'error',
        message: `Шаг ${job.id}/${step.id}: параметры не проходят манифест шага ${unresolved.name}`,
        file: job.source,
        at: `${at}.with`,
        hint: `${unresolved.manifestPath}: ${unresolved.detail}`,
      });
      return;
    }
  }
}

/**
 * Диагностика неразрешённого предиката `script` — тот же образец, что у шага
 * `script` (`checkScriptStep`), разбитый по причине из `unresolved.reason`;
 * общая для `expect` шага и `until.check` работы, различающихся только тем,
 * как называть место объявления (`label`).
 */
function checkScriptPredicate(
  predicate: Extract<Predicate, { kind: 'script' }>,
  label: string,
  file: string,
  at: string,
  substitutions: ExpandedPipeline['substitutions'],
  push: (diagnostic: Diagnostic) => void,
): void {
  const unresolved = predicate.unresolved;
  if (unresolved === undefined) return;

  if (unresolved.reason === 'file_not_found') {
    if (pathCheckSkipped(predicate.path, [`${at}.script`], substitutions)) return;
    push({
      severity: 'error',
      message: `Файл предиката script у ${label} не найден ни в одном слое`,
      file,
      at: `${at}.script`,
      hint: `Искали: ${unresolved.searched.join(', ')}${describeBroken(unresolved.broken)}`,
    });
    return;
  }

  if (unresolved.reason === 'resource_conflict') {
    push({
      severity: 'error',
      message: `Предикат script у ${label}: ${describeResourceConflict(unresolved)}`,
      file,
      at: `${at}.script`,
    });
    return;
  }

  if (unresolved.reason === 'unknown_runner') {
    push({
      severity: 'error',
      message: `Предикат script у ${label} называет неизвестный раннер ${unresolved.runner}`,
      file,
      at,
      hint: `Известны: ${unresolved.known.join(', ') || '(таблица раннеров пуста)'}`,
    });
    return;
  }

  if (unresolved.reason === 'runner_undetermined') {
    push({
      severity: 'error',
      message: `Раннер предиката script у ${label} не определяется ни расширением, ни shebang`,
      file,
      at: `${at}.script`,
      hint: `Известные расширения таблицы раннеров: ${unresolved.extensions.join(', ') || '(таблица раннеров пуста)'}`,
    });
    return;
  }

  // Причины `uses` шага сюда не доходят: предикат `script` собирается
  // `resolveScript`, которая их не производит вовсе (`src/parts/pipeline/document/steps.ts`
  // — только у шага `uses`). Ветка на случай будущего расхождения типов —
  // с тем же текстом, что даёт движок.
  push({
    severity: 'error',
    message: `Предикат script у ${label} не разрешился`,
    file,
    at: `${at}.script`,
    hint: describeScriptUnresolved(unresolved),
  });
}

function isChangedOnly(predicate: Predicate | undefined): boolean {
  return predicate?.kind === 'changed_only';
}

/**
 * `enforce: strict`, который не может быть исполнен, — ошибка, а не тихое
 * послабление: оставленный без диагностики, он вернул бы ровно ту ложь
 * границы, ради устранения которой заведён режим (см. design.md).
 *
 * Политика шага уже несёт ближайшее объявление (шаг сильнее работы —
 * `expand.ts`), а базовый режим бэкенда применяется поверх неё по тому же
 * правилу, каким его применяет адаптер в `launch` (`effectivePermissions`).
 */
function checkPermissionsEnforce(
  job: Job,
  step: Step,
  backendName: string,
  backend: CapableBackend,
  at: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  if (step.kind !== 'agent') return;
  // Временный режим совместимости: Codex принимает переносимые декларации
  // прав, но пока их не применяет. Долг описан в codex-strict-permissions.
  if (backendName === 'codex') return;
  const effective = effectivePermissions(step.permissions, backend.permissions);
  if ((effective?.enforce ?? 'inherit') !== 'strict') return;

  const { at: enforceAt, file: enforceFile } = enforceOrigin(job, step, backendName, at);

  if (effective?.mode !== undefined && (PERMISSIVE_MODES as readonly string[]).includes(effective.mode)) {
    push({
      severity: 'error',
      message: `Шаг ${job.id}/${step.id}: enforce: strict рядом с mode: ${effective.mode} — разрешающий режим бэкенда ${backendName}`,
      ...(enforceFile === undefined ? {} : { file: enforceFile }),
      at: enforceAt,
      hint: 'enforce: strict требует режима, отклоняющего неназванное — уберите mode либо смените его на запрещающий',
    });
  }

  if (!backend.strictPermissions) {
    push({
      severity: 'error',
      message: `Шаг ${job.id}/${step.id}: бэкенд ${backendName} не объявляет возможность применять enforce: strict`,
      ...(enforceFile === undefined ? {} : { file: enforceFile }),
      at: enforceAt,
      hint: capabilityHint(backendName, backend.configured.strictPermissions, 'strict_permissions', 'enforce: strict'),
    });
  }
}

/**
 * Конфигурация бэкенда, в которой флаги возможностей сужены до того, что
 * объявил сам адаптер. Флаг — то, что о бэкенде сказал пользователь,
 * возможность — то, что адаптер умеет; предстартовые проверки прогона
 * спрашивают адаптер, и линт, читающий один флаг, молчал бы там, где прогон
 * откажет (адаптер `cursor-agent` этих флагов не читает вовсе). Адаптер,
 * который не собрать — вклада нет или он отказал, — сужения не даёт: об
 * отсутствии адаптера линт говорит отдельно, а об отказе скажет прогон.
 */
interface CapableBackend extends BackendConfig {
  /** Флаги, как их объявила конфигурация, — для подсказки. */
  readonly configured: Pick<BackendConfig, 'structuredOutput' | 'strictPermissions' | 'mcp'>;
  /**
   * Схему держит движок по итоговому тексту (`backend-structured-output`):
   * объявление адаптера, а не флаг конфигурации. Адаптер, который не собрать,
   * её не даёт: остаётся то, что говорит флаг `structured_output`, как прежде.
   */
  readonly schemaFromText: boolean;
}

function declaredCapabilities(name: string, backend: BackendConfig, registry: Registry): CapableBackend {
  const configured = {
    structuredOutput: backend.structuredOutput,
    strictPermissions: backend.strictPermissions,
    mcp: backend.mcp,
  };
  let capabilities: BackendAdapter['capabilities'] | undefined;
  try {
    capabilities = registry.backends.get(name)?.create(backend).capabilities;
  } catch {
    capabilities = undefined;
  }
  if (capabilities === undefined) return { ...backend, configured, schemaFromText: false };
  return {
    ...backend,
    configured,
    schemaFromText: capabilities.schemaFromText === true,
    structuredOutput: backend.structuredOutput && capabilities.structuredOutput,
    strictPermissions: backend.strictPermissions && capabilities.strictPermissions,
    mcp: backend.mcp && capabilities.mcp,
  };
}

/**
 * Подсказка к недостающей возможности. Советовать включить флаг можно, только
 * пока он выключен: включённый флаг при выключенной возможности адаптера
 * ничего не меняет, и совет «включите» отправил бы автора по кругу.
 */
function capabilityHint(name: string, configured: boolean, key: string, remove: string): string {
  if (!configured) return `Включите backends.${name}.${key} в конфигурации либо снимите ${remove}`;
  return `Адаптер бэкенда ${name} этой возможности не объявляет, и флаг backends.${name}.${key} её не включает — переведите шаг на другой бэкенд либо снимите ${remove}`;
}

/**
 * Место, где `enforce` объявлен на самом деле.
 *
 * `expand.ts` копирует политику работы в каждый её шаг тем же объектом, и
 * назвать в диагностике `jobs.<id>.steps.<n>.permissions.enforce` значило бы
 * указать на поле, которого в файле нет. Тождество ссылки здесь и отличает
 * скопированную политику от объявленной шагом: `toPermissions` для шага
 * строит новый объект.
 */
function enforceOrigin(
  job: Job,
  step: Extract<Step, { kind: 'agent' }>,
  backendName: string,
  at: string,
): { readonly at: string; readonly file?: string } {
  if (step.permissions?.enforce === undefined) {
    return { at: `backends.${backendName}.permissions.enforce` };
  }
  if (job.permissions !== undefined && step.permissions === job.permissions) {
    return { at: `jobs.${job.id}.permissions.enforce`, file: job.source };
  }
  return { at: `${at}.permissions.enforce`, file: job.source };
}

/**
 * Ошибка на объявлении серверов для бэкенда без возможности, и предупреждение
 * о сервере, чьё имя не встречается ни в одной записи `allow` под `strict`.
 * Место обеих диагностик — там, где объявление сделано на самом деле, тем же
 * приёмом тождества ссылки, что `enforceOrigin`.
 */
function checkMcp(
  job: Job,
  step: Step,
  backendName: string,
  backend: CapableBackend,
  at: string,
  pipelineMcp: McpServers | undefined,
  pipelineFile: string | undefined,
  push: (diagnostic: Diagnostic) => void,
): void {
  if (step.kind !== 'agent' || step.mcp === undefined) return;

  const { at: mcpAt, file: mcpFile } = mcpOrigin(job, step, pipelineMcp, pipelineFile, at);

  // Пустое объявление (`mcp: {}`) — снятие унаследованного, и от бэкенда оно
  // не требует ничего: серверов у шага не будет ни при какой возможности.
  // Отклонять его значило бы запретить снимать серверы там, где их и так нет.
  if (!backend.mcp && Object.keys(step.mcp).length > 0) {
    push({
      severity: 'error',
      message: `Шаг ${job.id}/${step.id}: бэкенд ${backendName} не объявляет возможность работать с MCP-серверами`,
      ...(mcpFile === undefined ? {} : { file: mcpFile }),
      at: mcpAt,
      hint: capabilityHint(backendName, backend.configured.mcp, 'mcp', 'объявление mcp'),
    });
  }

  const effective = effectivePermissions(step.permissions, backend.permissions);
  if ((effective?.enforce ?? 'inherit') !== 'strict') return;

  const allow = effective?.allow ?? [];
  for (const name of Object.keys(step.mcp)) {
    if (allow.some((entry) => entry.includes(name))) continue;
    push({
      severity: 'warning',
      message: `Шаг ${job.id}/${step.id}: инструменты сервера ${name} будут отклонены под enforce: strict — имя не встречается ни в одной записи allow`,
      ...(mcpFile === undefined ? {} : { file: mcpFile }),
      at: mcpAt,
      hint: `Назовите сервер в allow, например mcp__${name}`,
    });
  }
}

/**
 * Место, где объявление `mcp` сделано на самом деле — пайплайн, работа или
 * шаг. `expand.ts` копирует объявление вышестоящего уровня в шаг тем же
 * объектом (design.md, решение 2), и тождество ссылки отличает копию от
 * собственного объявления — тем же приёмом, что `enforceOrigin`.
 */
function mcpOrigin(
  job: Job,
  step: Extract<Step, { kind: 'agent' }>,
  pipelineMcp: McpServers | undefined,
  pipelineFile: string | undefined,
  at: string,
): { readonly at: string; readonly file?: string } {
  if (job.mcp !== undefined && step.mcp === job.mcp) {
    return { at: `jobs.${job.id}.mcp`, file: job.source };
  }
  if (pipelineMcp !== undefined && step.mcp === pipelineMcp) {
    return { at: 'mcp', ...(pipelineFile === undefined ? {} : { file: pipelineFile }) };
  }
  return { at: `${at}.mcp`, file: job.source };
}

/**
 * Учётные данные бэкендов, которыми идёт пайплайн (`secrets-keychain-provider`,
 * design.md, решение 3): провайдер и параметры отказывают здесь теми же словами,
 * что и при запуске. Платформа не проверяется — документ с `keychain`
 * законно линтуется в CI на Linux, падать должен запуск, которому значение
 * действительно нужно.
 */
function checkBackendCredentials(
  pipeline: ExpandedPipeline['pipeline'],
  config: Config,
  registry: Registry,
  push: (diagnostic: Diagnostic) => void,
): void {
  for (const backend of backendsInUse(pipeline, config.defaults.agent)) {
    for (const [variable, credential] of Object.entries(config.backends[backend]?.credentials ?? {})) {
      const at = `backends.${backend}.credentials.${variable}`;
      const provider = registry.secretProviders.get(credential.provider);
      if (provider === undefined) {
        const known = availableNames(registry, 'secretProviders');
        push({
          severity: 'error',
          message: `Учётные данные ${at} объявляют провайдера ${credential.provider}, которого нет в реестре`,
          file: config.globalConfigFile,
          at: `${at}.provider`,
          hint: known.length === 0 ? 'Провайдеров не заведено вовсе' : `Доступны: ${known.join(', ')}`,
        });
        continue;
      }
      const issue = describeSecretParamsIssue(provider, credential.params);
      if (issue !== undefined) {
        push({
          severity: 'error',
          message: `Параметры ${at} не соответствуют схеме провайдера ${credential.provider}: ${issue}`,
          file: config.globalConfigFile,
          at,
        });
      }
    }
  }
}

/**
 * Статические правила секретов (`secrets-named-providers`, design.md, решения
 * 3, 6 и 7). Необъявленный секрет на шаге и `secrets` на агентском шаге сюда не
 * доходят: их отклоняет уже разбор документа тем же текстом, а линт зовёт
 * разбор первым (`commands/lint.ts`).
 */
function checkSecrets(
  pipeline: ExpandedPipeline['pipeline'],
  substitutions: ExpandedPipeline['substitutions'],
  registry: Registry,
  push: (diagnostic: Diagnostic) => void,
): void {
  if (pipeline.secrets.length === 0) return;
  const file = pipeline.file;

  const named = new Set(pipeline.jobs.flatMap((job) => job.steps.flatMap((step) => step.secrets ?? [])));
  const byEnv = new Map<string, string[]>();

  for (const secret of pipeline.secrets) {
    const at = `secrets.${secret.name}`;
    byEnv.set(secret.env, [...(byEnv.get(secret.env) ?? []), secret.name]);

    const provider = registry.secretProviders.get(secret.provider);
    if (provider === undefined) {
      const known = availableNames(registry, 'secretProviders');
      push({
        severity: 'error',
        message: `Секрет ${secret.name} объявляет провайдера ${secret.provider}, которого нет в реестре`,
        file,
        at: `${at}.provider`,
        hint: known.length === 0 ? 'Провайдеров не заведено вовсе' : `Доступны: ${known.join(', ')}`,
      });
    } else {
      const issue = describeSecretParamsIssue(provider, secret.params);
      if (issue !== undefined) {
        push({
          severity: 'error',
          message: `Параметры секрета ${secret.name} не соответствуют схеме провайдера ${secret.provider}: ${issue}`,
          file,
          at,
        });
      }
    }

    if (!named.has(secret.name)) {
      push({
        severity: 'warning',
        message: `Секрет ${secret.name} объявлен, но ни один шаг его не называет`,
        file,
        at,
        hint: 'Неиспользуемый секрет не разрешается при запуске; назовите его в secrets: шага или удалите объявление',
      });
    }
  }

  for (const [env, names] of byEnv) {
    if (names.length < 2) continue;
    push({
      severity: 'error',
      message: `Секреты ${names.join(' и ')} объявляют одну переменную окружения ${env}`,
      file,
      at: `secrets.${names[1]}.env`,
      hint: 'Шагу достаётся одно значение на имя переменной — разведите env',
    });
  }

  const owner = new Map(pipeline.secrets.map((secret) => [secret.env, secret.name]));
  const clash = (names: Readonly<Record<string, string>>, where: string, declaredIn: string, at: string): void => {
    for (const name of Object.keys(names)) {
      const secret = owner.get(name);
      if (secret === undefined) continue;
      push({
        severity: 'error',
        message: `Переменная ${name} в ${where} совпадает с env секрета ${secret}`,
        file: declaredIn,
        at: `${at}.${name}`,
        hint: 'Две разные величины под одним именем: значение секрета накладывается последним и затёрло бы явное — переименуйте одну из них',
      });
    }
  };
  clash(pipeline.env, 'env пайплайна', file, 'env');
  for (const job of pipeline.jobs) {
    clash(job.env, `env работы ${job.id}`, job.source, `jobs.${job.id}.env`);
    for (const step of job.steps) {
      clash(step.env, `env шага ${job.id}/${step.id}`, job.source, `jobs.${job.id}.steps.${step.index - 1}.env`);
    }
  }

  for (const [at, list] of substitutions) {
    for (const substitution of list) {
      if (substitution.namespace !== 'env') continue;
      const secret = owner.get(substitution.path);
      if (secret === undefined) continue;
      push({
        severity: 'error',
        message: `Подстановка ${'${'}${substitution.expression}} раскрыла бы значение секрета ${secret}`,
        file: substitution.file ?? file,
        at,
        hint: `Переменная ${substitution.path} — env секрета ${secret}: подстановкой он не раскрывается, назовите его в secrets: командного шага`,
      });
    }
  }
}

function checkEnv(
  env: Readonly<Record<string, string>>,
  matchers: readonly RegExp[],
  patterns: readonly string[],
  file: string,
  at: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  for (const name of Object.keys(env)) {
    const index = matchers.findIndex((matcher) => matcher.test(name));
    if (index === -1) continue;
    push({
      severity: 'error',
      message: `Переменная ${name} объявлена в env, но попадает под запрет ${patterns[index]}`,
      file,
      at: `${at}.${name}`,
      hint: 'Запреты снизу не отменяются: переименуйте переменную или измените env_deny в конфигурации',
    });
  }
}

/**
 * Пространства, доступные в `while` цикла: исходы участников прохода и
 * сведения о самом цикле. `inputs`, `env` и `run` за проход не меняются, и
 * условие продолжения на них давало бы цикл, который выходит сразу или не
 * выходит никогда (design.md, решение 3).
 */
const LOOP_WHILE_NAMESPACES = new Set(['jobs', 'loop']);
const LOOP_WHILE_FIELDS = new Set(['id', 'iteration', 'max_iterations']);

/**
 * Проверить объявленные циклы: состав, топологию и условие продолжения.
 *
 * Правила заранее отказывают в том, что планировщик не смог бы исполнить
 * однозначно: работа в двух циклах, внешняя работа между участниками, несколько
 * точек входа. Молча исполнить такой цикл «как получится» значило бы получить
 * разные исходы на одном и том же документе.
 */
function checkLoops(
  pipeline: ExpandedPipeline['pipeline'],
  graph: ReturnType<typeof buildGraph>['graph'],
  push: (diagnostic: Diagnostic) => void,
): void {
  const file = pipeline.file;
  const loopsOf = new Map<string, string[]>();

  for (const loop of pipeline.loops) {
    const seen = new Set<string>();
    for (const [index, id] of loop.jobs.entries()) {
      const at = `loops.${loop.id}.jobs.${index}`;
      if (!graph.byId.has(id)) {
        push({
          severity: 'error',
          message: `Цикл ${loop.id} называет участника ${id}, которого нет в jobs`,
          file,
          at,
          hint: similarJobsHint(id, graph.byId),
        });
        continue;
      }
      if (seen.has(id)) {
        push({
          severity: 'error',
          message: `Работа ${id} повторена в цикле ${loop.id}`,
          file,
          at,
          hint: 'Участник входит в цикл один раз',
        });
        continue;
      }
      seen.add(id);
      loopsOf.set(id, [...(loopsOf.get(id) ?? []), loop.id]);
    }
  }

  for (const [id, loops] of loopsOf) {
    if (loops.length < 2) continue;
    push({
      severity: 'error',
      message: `Работа ${id} состоит в двух циклах: ${loops.join(' и ')}`,
      file,
      at: `loops.${loops[1]}.jobs`,
      hint: 'Циклы не пересекаются и не вкладываются: работа состоит не больше чем в одном',
    });
  }

  for (const loop of pipeline.loops) {
    const members = [...new Set(loop.jobs)].filter((id) => graph.byId.has(id));
    const memberSet = new Set(members);

    let hasTerminalMember = false;
    for (const id of members) {
      const job = graph.byId.get(id) as Job;
      if (job.needs === 'all') {
        hasTerminalMember = true;
        push({
          severity: 'error',
          message: `Участник ${id} цикла ${loop.id} объявляет needs: all`,
          file: job.source,
          at: `jobs.${id}.needs`,
          hint: 'Вторая фаза ждёт весь основной граф, а цикл — часть основного графа',
        });
      }
      if (job.sessionGroup !== undefined) {
        push({
          severity: 'error',
          message: `Участник ${id} цикла ${loop.id} состоит в session_group ${job.sessionGroup}`,
          file: job.source,
          at: `jobs.${id}.session_group`,
          hint: 'Каждый проход начинает сессии заново, а сессия группы живёт дольше одной работы',
        });
      }
    }

    // Внешняя работа на пути между участниками: она исполнялась бы один раз
    // между проходами — её пришлось бы либо ждать до вердикта (тупик), либо
    // исполнять до конца цикла (видимость промежуточного исхода).
    for (const job of graph.main) {
      if (memberSet.has(job.id)) continue;
      const above = graph.upstream.get(job.id) ?? new Set<string>();
      const from = members.find((id) => above.has(id));
      if (from === undefined) continue;
      const to = members.find((id) => graph.upstream.get(id)?.has(job.id) ?? false);
      if (to === undefined) continue;
      push({
        severity: 'error',
        message: `Работа ${job.id} стоит на пути между участниками ${from} и ${to} цикла ${loop.id}`,
        file,
        at: `loops.${loop.id}.jobs`,
        hint: 'Внешняя работа исполнялась бы один раз между проходами: включите её в цикл или перенесите выше или ниже цикла',
      });
    }

    if (!hasTerminalMember) {
      const entries = members.filter(
        (id) => !(graph.dependencies.get(id) ?? []).some((dependency) => memberSet.has(dependency)),
      );
      if (entries.length > 1) {
        push({
          severity: 'error',
          message: `У цикла ${loop.id} больше одной точки входа: ${entries.join(', ')}`,
          file,
          at: `loops.${loop.id}.jobs`,
          hint: 'Точка входа — участник без участников среди needs; цикл с двумя началами выражается работой-развилкой перед циклом или двумя циклами',
        });
      }
    }

    if (loop.costMicroUsd === undefined) {
      push({
        severity: 'warning',
        message: `У цикла ${loop.id} нет cost`,
        file,
        at: `loops.${loop.id}`,
        hint: `Расход всех участников умножается на max_iterations (${loop.maxIterations}); потолок ловит это только на уровне прогона`,
      });
    }

    if (loop.while !== undefined) checkLoopWhile(loop, memberSet, graph, file, push);
  }
}

function checkLoopWhile(
  loop: ExpandedPipeline['pipeline']['loops'][number],
  members: ReadonlySet<string>,
  graph: ReturnType<typeof buildGraph>['graph'],
  file: string,
  push: (diagnostic: Diagnostic) => void,
): void {
  const at = `loops.${loop.id}.while`;
  let expression;
  try {
    expression = parseExpression(loop.while as string, at);
  } catch (error) {
    push({
      severity: 'error',
      message: isBurnexError(error) ? error.message : String(error),
      file,
      at,
      ...(isBurnexError(error) && error.hint !== undefined ? { hint: error.hint } : {}),
    });
    return;
  }

  checkExpressionTypes(expression, {}, `Условие while цикла ${loop.id}`, file, at, push);

  for (const path of references(expression)) {
    const namespace = path[0] as string;
    if (!LOOP_WHILE_NAMESPACES.has(namespace)) {
      push({
        severity: 'error',
        message: `Условие while цикла ${loop.id} обращается к пространству ${namespace}`,
        file,
        at,
        hint: 'Доступны jobs (участники цикла) и loop: внешняя величина за проход не меняется',
      });
      continue;
    }

    if (namespace === 'loop') {
      const field = path[1];
      if (field === undefined || !LOOP_WHILE_FIELDS.has(field)) {
        push({
          severity: 'error',
          message: `Условие while цикла ${loop.id} обращается к неизвестному полю loop.${field ?? ''}`,
          file,
          at,
          hint: `Доступны: ${[...LOOP_WHILE_FIELDS].map((name) => `loop.${name}`).join(', ')}`,
        });
      }
      continue;
    }

    const other = path[1];
    if (other === undefined || !members.has(other)) {
      push({
        severity: 'error',
        message: `Условие while цикла ${loop.id} обращается к работе ${other ?? ''}, не входящей в цикл`,
        file,
        at,
        hint: `Участники: ${[...members].sort().join(', ')}`,
      });
      continue;
    }

    const field = path[2];
    const job = graph.byId.get(other);
    if (job !== undefined && (field === 'output' || field === 'data') && (job.if !== undefined || job.on !== 'success')) {
      push({
        severity: 'warning',
        message: `Условие while цикла ${loop.id} читает ${field} участника ${other}, который может быть пропущен`,
        file,
        at,
        hint: `В проходе, где ${other} пропущен, значения нет, выражение ложно, и цикл тихо выходит с done: проверяйте jobs.${other}.status или условие, учитывающее пропуск`,
      });
    }
  }
}

function checkLimits(
  pipeline: ExpandedPipeline['pipeline'],
  config: Config,
  push: (diagnostic: Diagnostic) => void,
): void {
  const { limits } = config;
  // Пайплайн и проектный конфиг потолок только ужесточают; поднять его —
  // решение владельца машины, и подсказка называет, куда оно записывается.
  const raiseHint = (key: 'tokens' | 'cost' | 'wallclock', value: string): string =>
    `Потолок поднимает только домашний конфиг: limits.${key}: ${value.replace(/\.00$/, '')} в ~/.burnex/config.yml. Проект и пайплайн могут его лишь ужесточить; действующее значение и источник — burnex config`;

  if (pipeline.concurrency > limits.concurrency) {
    push({
      severity: 'error',
      message: `concurrency ${pipeline.concurrency} превышает потолок limits.concurrency ${limits.concurrency}`,
      file: pipeline.file,
      at: 'concurrency',
    });
  }

  const budgets: Array<{ readonly at: string; readonly budget: Job['budget'] }> = [
    { at: 'budget', budget: pipeline.budget },
    ...pipeline.jobs.map((job) => ({ at: `jobs.${job.id}.budget`, budget: job.budget })),
  ];

  for (const { at, budget } of budgets) {
    if (budget === undefined) continue;
    if (budget.tokens !== undefined && budget.tokens > limits.tokens) {
      push({
        severity: 'error',
        message: `budget.tokens ${formatTokens(budget.tokens)} превышает потолок limits.tokens ${formatTokens(limits.tokens)}`,
        file: pipeline.file,
        at: `${at}.tokens`,
        hint: raiseHint('tokens', formatTokens(budget.tokens)),
      });
    }
    if (budget.wallclockMs !== undefined && budget.wallclockMs > limits.wallclockMs) {
      push({
        severity: 'error',
        message: `budget.wallclock ${formatDuration(budget.wallclockMs)} превышает потолок limits.wallclock ${formatDuration(limits.wallclockMs)}`,
        file: pipeline.file,
        at: `${at}.wallclock`,
        hint: raiseHint('wallclock', formatDuration(budget.wallclockMs)),
      });
    }
  }

  for (const loop of pipeline.loops) {
    if (loop.costMicroUsd !== undefined && loop.costMicroUsd > limits.costMicroUsd) {
      push({
        severity: 'error',
        message: `loops.${loop.id}.cost ${formatMoney(loop.costMicroUsd)} превышает потолок limits.cost ${formatMoney(limits.costMicroUsd)}`,
        file: pipeline.file,
        at: `loops.${loop.id}.cost`,
        hint: raiseHint('cost', formatMoney(loop.costMicroUsd)),
      });
    }
    if (loop.wallclockMs !== undefined && loop.wallclockMs > limits.wallclockMs) {
      push({
        severity: 'error',
        message: `loops.${loop.id}.wallclock ${formatDuration(loop.wallclockMs)} превышает потолок limits.wallclock ${formatDuration(limits.wallclockMs)}`,
        file: pipeline.file,
        at: `loops.${loop.id}.wallclock`,
        hint: raiseHint('wallclock', formatDuration(loop.wallclockMs)),
      });
    }
  }

  // Денежный потолок объявляется на трёх уровнях, включая шаг — тем и
  // отличается от tokens/wallclock, которые лимитируются только сверху.
  const costBudgets: Array<{ readonly at: string; readonly file: string; readonly budget: Job['budget'] }> = [
    { at: 'budget', file: pipeline.file, budget: pipeline.budget },
    ...pipeline.jobs.map((job) => ({ at: `jobs.${job.id}.budget`, file: job.source, budget: job.budget })),
    ...pipeline.jobs.flatMap((job) =>
      job.steps.map((step) => ({
        at: `jobs.${job.id}.steps.${step.index - 1}.budget`,
        file: job.source,
        budget: step.budget,
      })),
    ),
  ];

  for (const { at, file, budget } of costBudgets) {
    if (budget?.costMicroUsd === undefined) continue;
    if (budget.costMicroUsd > limits.costMicroUsd) {
      push({
        severity: 'error',
        message: `budget.cost ${formatMoney(budget.costMicroUsd)} превышает потолок limits.cost ${formatMoney(limits.costMicroUsd)}`,
        file,
        at: `${at}.cost`,
        hint: raiseHint('cost', formatMoney(budget.costMicroUsd)),
      });
    }
  }
}

/**
 * Проверить объявленное расписание: наличие и разбор `cron`, известность
 * часового пояса и выполнимость маски.
 *
 * Выполнимость проверяется по календарю (`isSatisfiable`), а не перебором от
 * «сейчас»: вердикт линта не должен зависеть от дня, в который его позвали,
 * а расписание, чьё ближайшее срабатывание лежит у края горизонта перебора,
 * иначе принималось бы или отклонялось по-разному в разные дни.
 */
function checkTriggers(pipeline: ExpandedPipeline['pipeline'], push: (diagnostic: Diagnostic) => void): void {
  const schedule = pipeline.triggers?.schedule ?? [];

  // По объявлению запускает сервис триггеров демона — и только он: без
  // поднятого `burnex up` и включённого сервиса момент проходит молча.
  if (schedule.length > 0) {
    push({
      severity: 'warning',
      message: 'triggers.schedule объявлено: срабатывает только в демоне витрины (burnex up) при включённом сервисе триггеров',
      file: pipeline.file,
      at: 'triggers.schedule',
      hint: 'Включить сервис: burnex schedule enable; записи и ближайшие моменты: burnex schedule. Без демона — внешним планировщиком (cron, launchd): burnex run <пайплайн> --scheduled <момент ISO 8601> --schedule-entry <номер записи>',
    });
  }

  for (const [index, entry] of schedule.entries()) {
    const checked = checkScheduleEntry(entry, index);
    if (checked.ok) continue;
    const at = `triggers.schedule.${index}`;
    push({
      severity: 'error',
      message: checked.reason,
      file: pipeline.file,
      at: checked.at === '' ? at : `${at}.${checked.at}`,
    });
  }
}

/** Глоб по имени переменной: `*` покрывает любую последовательность символов. */
export function compileNameGlob(pattern: string): RegExp {
  const escaped = pattern.replace(/[.*+?^${}()|[\]\\]/g, (char) =>
    char === '*' ? '.*' : `\\${char}`,
  );
  // На Windows имена переменных окружения регистронезависимы, и запрет,
  // который обходится сменой регистра, — не запрет.
  const flags = process.platform === 'win32' ? 'i' : '';
  return new RegExp(`^${escaped}$`, flags);
}

export function hasErrors(diagnostics: readonly Diagnostic[]): boolean {
  return diagnostics.some((diagnostic) => diagnostic.severity === 'error');
}
