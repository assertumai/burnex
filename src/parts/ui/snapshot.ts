import { existsSync, readdirSync, statSync } from 'node:fs';
import { basename, dirname, join, relative } from 'node:path';

import {
  findStepDir,
  isRunAlive,
  listLoopPasses,
  listRunsByKey,
  readExpectReports,
  readManifestSoft,
  readStatusSoft,
  readUsageSoft,
  type JournalProblem,
  type readStatus,
} from '../pipeline/run/journal/reader.js';
import { runPaths, type RunPaths } from '../pipeline/run/journal/paths.js';
import {
  ContextReportSchema,
  type BudgetDimension,
  type BudgetState,
  type LoopRecord,
  type AwaitingDecision,
  type RunManifest,
  type CostSource,
  type DecisionRecord,
  type StatusValue,
  type UsageRecord,
  type UsageReport,
} from '../pipeline/run/journal/schema.js';
import { renderDisplay, type DisplayData } from '../pipeline/document/display.js';
import { readLockJobs, type LockJob, type LockStep } from '../pipeline/document/lockRead.js';
import { layoutJobs, type GraphLoop, type JobGraph } from './graph.js';
import { readJournalJson } from './file.js';
import { reconcileRun } from '../pipeline/run/journal/recover.js';
import { readActivity, type RunActivity } from './activity.js';
import { locateFailure, type FailurePointer, type HaltCause } from './runFailure.js';
import { readStepTail, type StepTail } from './stepOutput.js';
import { readJobServices, type ServiceSnapshot } from './jobServices.js';
import { continuations } from './runsView.js';

/**
 * Детальный снимок одного прогона: что каждая работа получила на вход и что
 * отдала на выход.
 *
 * Три источника. `status.json` — исполнение (статусы, попытки, причины).
 * `pipeline.lock.yml` — определение (промпт, команда, `needs`, объявленный
 * выход), нужное, чтобы показать работу, которая ещё не исполнялась. Файлы
 * шага — фактические данные.
 */

/** Уровни контекста в том же порядке, в каком их склеивает `assembleContext`. */
export type ContextLevel = 'upstream' | 'pipeline' | 'job' | 'step';

export interface ContextBreakdown {
  readonly levels: Readonly<Record<ContextLevel, number>> & { readonly profile?: number };
  readonly total: number;
}

export interface JournalFileRef {
  readonly name: string;
  /** Путь относительно каталога прогона — абсолютные наружу не отдаются. */
  readonly path: string;
  readonly bytes: number;
}

/** Расход, взятый из сводки: `null`, пока сводка не записана или не читается. */
export interface UsageSnapshot {
  readonly billableTokens: number | null;
  readonly wallclockMs: number | null;
  /** `null` также означает «ни одна попытка не сообщила цены», а не ноль. */
  readonly costUsd: number | null;
  /** Источник цены; нет — сообщённая (запись прежней формы), метки не нужно. */
  readonly costSource?: CostSource;
}

/** Модель одной попытки шага, как её сообщил бэкенд в `usage.json`. */
export interface AttemptModel {
  readonly attempt: number;
  /** Отсутствует, если бэкенду не передавали `--model` вовсе — движок этого не подменяет. */
  readonly model?: string;
}

export interface StepSnapshot {
  readonly id: string;
  readonly kind: 'agent' | 'run' | 'script' | 'plugin' | 'review' | 'discuss';
  readonly agent?: string;
  /** Модель, объявленная определением, — из `pipeline.lock.yml`. */
  readonly model?: string;
  /**
   * Модели попыток, которыми шаг фактически исполнился, — из `usage.json`.
   * Это факт, а не намерение: ступень эскалации вправе сменить модель между
   * попытками, и объявленная `model` этого не покажет. Живёт рядом с ней, а
   * не вместо: `usage.json` переживает `burnex gc`, `pipeline.lock.yml` —
   * нет, и убранный прогон обязан сохранить хотя бы это (design.md, Решение 4).
   */
  readonly attemptModels: readonly AttemptModel[];
  readonly status?: StatusValue;
  readonly reason?: string;
  /** Причина неуспеха из закрытого перечня движка (`cause` записи шага). */
  readonly cause?: HaltCause;
  readonly attempts: number;
  /**
   * Отрезок исполнения шага: начало первой попытки и конец последней.
   * Собственных времён у записи шага нет — она пишется целиком по его
   * завершении, — а попытки свои времена несут.
   */
  readonly startedAt?: string;
  readonly finishedAt?: string;
  /** Промпт агентского шага из лока. */
  readonly prompt?: string;
  /** Команда командного шага из лока. */
  readonly command?: string;
  /** Путь скрипта, объявленный документом, — у шага script. */
  readonly scriptPath?: string;
  /** Имя раннера, которым скрипт разрешён исполниться. */
  readonly scriptRunner?: string;
  /** Объявлен ли вход контракта (`input`) — у шага script. */
  readonly hasScriptInput?: boolean;
  /** Путь объявленной схемы выхода — у script означает проверку файла, а не разбор stdout. */
  readonly scriptOutputSchemaPath?: string;
  /** Имя переиспользуемого шага — у script, собранного из манифеста (`uses`). */
  readonly usesName?: string;
  /** Слой, в котором разрешён манифест. */
  readonly usesLayer?: string;
  /** Путь манифеста, из которого собран шаг. */
  readonly usesManifestPath?: string;
  /** Сведённые параметры вызова, с применёнными умолчаниями. */
  readonly usesParams?: Readonly<Record<string, unknown>>;
  /** Имя вида шага плагинного вида — из лока, а у прогона без лока из записи шага. */
  readonly pluginKindName?: string;
  /** Плагин, внёсший этот вид шага в этом прогоне, — из записи шага. */
  readonly pluginPlugin?: string;
  /** Поля шага — из лока, с нераскрытыми отложенными подстановками. */
  readonly pluginFields?: unknown;
  /**
   * Почему поля показаны как записаны, а не подписями из схемы вклада: снимок
   * строится по журналу прошлого прогона, который вправе пережить плагин, и
   * действующий реестр здесь не спрашивается вовсе. Названная причина вместо
   * пустой карточки и слова «неизвестно» (design.md, решение 11).
   */
  readonly pluginNote?: string;
  /**
   * Ожидание решения на этом шаге, если оно идёт прямо сейчас
   * (`user-decision-steps`, design.md решение 11) — тем же полем состояния,
   * что и обзор, найденное по адресу работа/шаг.
   */
  readonly awaiting?: AwaitingDecision;
  /** Решение, применённое к ожиданию этого шага, если оно уже принято. */
  readonly decision?: DecisionRecord;
  readonly context: readonly string[];
  /** Разрез контекста: есть только у исполнившегося агентского шага. */
  readonly contextBreakdown?: ContextBreakdown;
  readonly files: readonly JournalFileRef[];
  readonly usage: UsageSnapshot;
}

/**
 * Цикл по группе работ, как его видит участник. Запись работы в `status.json`
 * описывает её последний проход, поэтому номер прохода и вердикт берутся из
 * записи цикла (design.md изменения ui-run-graph-loops, Решение 1).
 */
export interface JobLoopSnapshot {
  readonly id: string;
  /** Проходов начато к этому моменту. */
  readonly iterations: number;
  readonly maxIterations: number;
  /**
   * Идущий проход — только у цикла в статусе `running`: у законченного «текущий
   * проход» читатель спутал бы с идущим.
   */
  readonly current?: number;
  readonly verdict?: NonNullable<LoopRecord['verdict']>;
  readonly status: StatusValue;
  /**
   * Проходы работы, чьи каталоги есть на диске, по возрастанию. Отдельно от
   * `iterations`: проход, не дошедший до шагов, каталога не имеет, а
   * переключатель предлагает только то, что можно прочитать.
   */
  readonly passes: readonly number[];
}

export interface JobSnapshot {
  readonly id: string;
  readonly description?: string;
  readonly status?: StatusValue;
  readonly reason?: string;
  /**
   * Отрезок исполнения работы. Это не то же, что `usage.wallclockMs`: там
   * оплачиваемое время попыток, здесь — реальный отрезок от начала работы до
   * её конца. У идущей работы конца ещё нет, и по одному началу витрина
   * считает, сколько работа идёт.
   */
  readonly startedAt?: string;
  readonly finishedAt?: string;
  readonly needs: readonly string[];
  /** Условие исполнения работы: показывает, почему работа может не выполниться. */
  readonly if?: string;
  readonly on: 'success' | 'failure' | 'always';
  /** Дорожка, объявленная на месте подключения работы. */
  readonly lane?: string;
  /** Экземпляр матрицы: имя матрицы и значения осей. */
  readonly matrix?: { readonly of: string; readonly values: Readonly<Record<string, string>> };
  /** Группа сессий, объявленная на месте подключения работы. */
  readonly sessionGroup?: string;
  readonly context: readonly string[];
  /** Выходы предшественников, доступные этой работе. */
  readonly inputs: readonly JournalFileRef[];
  /** Собственный опубликованный выход, если работа его объявляет и уже дала. */
  readonly output?: JournalFileRef;
  /** Работа объявляет выход, но ещё не опубликовала его. */
  readonly outputDeclared: boolean;
  /** Цикл, в который входит работа; у работы вне цикла ключа нет. */
  readonly loop?: JobLoopSnapshot;
  /**
   * Подпись работы, раскрытая против данных прогона. Отсутствует и когда
   * подпись не объявлена, и когда ни одно её поле не раскрылось.
   */
  readonly display?: Readonly<Record<string, string>>;
  /** Данные, опубликованные самой работой (`burnex data`). */
  readonly data?: Readonly<Record<string, string>>;
  /** Сервисы работы (`services:`) по событиям журнала; у работы без сервисов поля нет. */
  readonly services?: readonly ServiceSnapshot[];
  readonly steps: readonly StepSnapshot[];
  readonly usage: UsageSnapshot;
}

/**
 * Расход прогона против объявленного бюджета — блок `budget` состояния, как
 * его ведёт движок. Потолка, которого пайплайн не объявил, в снимке нет: шапка
 * страницы рисует шкалу только там, где есть с чем сравнивать.
 */
export interface RunBudgetSnapshot {
  readonly tokensUsed: number;
  readonly tokensLimit?: number;
  /** Нет — ни одна попытка не сообщила цены: это «неизвестно», а не ноль. */
  readonly costUsedUsd?: number;
  readonly costLimitUsd?: number;
  /** Источник денежного расхода: оценка по каталогу цен помечается словом. */
  readonly costSource?: CostSource;
  /** Попытки без известной цены: денежный потолок мог не применяться. */
  readonly costUnreportedAttempts?: number;
  /** Время прогона по счёту движка: без сна до сброса окна и без ожидания решений. */
  readonly wallclockMs: number;
  readonly wallclockLimitMs?: number;
  /** Миг, на который записаны величины, — от него шапка досчитывает время идущего прогона. */
  readonly asOf: string;
  /**
   * Время прогона идёт прямо сейчас: процесс жив, не спит и не ждёт решения.
   * Сон и ожидание движок из времени вычитает, и тикающая шкала там врала бы.
   */
  readonly ticking: boolean;
  /** Первое превышение потолка, остановившее исполнение. */
  readonly exceeded?: {
    readonly scope: string;
    readonly dimension?: BudgetDimension;
    readonly used: number;
    readonly limit: number;
    readonly job: string;
    readonly step: string;
  };
}

/** Чем прогон был запущен — чтобы запустить такой же (`ui-dashboard`, «Запустить снова»). */
export interface RunLaunchSnapshot {
  /** Пайплайн тем же видом, каким его называет экран пайплайнов и `POST /api/run`. */
  readonly pipeline: string;
  readonly inputs: Readonly<Record<string, string>>;
  readonly env?: Readonly<Record<string, string>>;
  readonly shadow?: true;
  readonly agent?: string;
}

/**
 * Первая непройденная жёсткая проверка последней попытки упавшего шага —
 * из его `expect.json`. По имени предиката витрина называет отказ своими
 * словами («exit code 2, expected 0»), а `detail` — слова движка.
 */
export interface FailedCheck {
  readonly predicate: string;
  readonly detail?: string;
  readonly expected?: unknown;
  readonly actual?: unknown;
}

/** Указатель отказа и хвост вывода упавшего шага — для полосы отказа. */
export interface RunFailureSnapshot extends FailurePointer {
  readonly tail?: StepTail;
  readonly check?: FailedCheck;
}

/** Сколько последних строк вывода упавшего шага несёт снимок. */
const FAILURE_TAIL_LINES = 20;

export interface RunSnapshot {
  readonly runId: string;
  readonly projectKey: string;
  readonly pipeline: string;
  readonly status?: StatusValue;
  /** Начало и конец прогона из манифеста: у идущего конца ещё нет. */
  readonly startedAt?: string;
  readonly finishedAt?: string;
  /** Прогон, из которого этот получен возобновлением. */
  readonly resumedFrom?: string;
  /** Самый новый прогон проекта, возобновлённый прямо из этого (см. `RunOverview.continuedIn`). */
  readonly continuedIn?: string;
  /** Расход против объявленного бюджета; нет у убранного целиком прогона и при нечитаемом состоянии. */
  readonly budget?: RunBudgetSnapshot;
  /** Чем прогон запущен; нет при нечитаемом манифесте. */
  readonly launch?: RunLaunchSnapshot;
  /** Где и почему прогон остановился; нет у идущего и у успешного. */
  readonly failure?: RunFailureSnapshot;
  /** Команда возобновления, записанная движком в состояние. */
  readonly resume?: { readonly command: string; readonly blockedBy?: string };
  /** Состояние осталось `running`, а процесса нет: прогон оборван. */
  readonly abandoned?: true;
  readonly jobs: readonly JobSnapshot[];
  /** Раскладка работ по зависимостям: браузеру остаётся отрисовка. */
  readonly graph: JobGraph;
  /** Режим прогона из манифеста: `shadow` — внешние действия записаны, а не совершены. */
  readonly mode?: 'shadow';
  /** Агент, выбранный `run --agent`; шапка страницы прогона показывает его рядом с режимом. */
  readonly agentOverride?: string;
  /** Прогон убран: остались только манифест, состояние и расход. */
  readonly swept: boolean;
  /**
   * У прогона нет каталога вовсе — снимок собран по записи хранилища расхода
   * (Решение 12 изменения run-stats-retention). Работы, шаги и их расход
   * показаны по записи; контекста, файлов и попыток у них нет — запись их не
   * несёт (Решение 5).
   */
  readonly filesGone: boolean;
  /**
   * Процесс прогона жив (`isRunAlive`). Ключ есть только у живого: по нему
   * страница не предлагает возобновление, которое демон всё равно откажет
   * (`409`). Статус `running` для этого мало — брошенный прогон остаётся в нём.
   */
  readonly alive?: true;
  /**
   * Идущие шаги живого прогона, новейшие первыми, — строка «текущей работы»
   * страницы прогона. Ключ есть только у живого прогона, у которого шаг идёт.
   */
  readonly activity?: readonly RunActivity[];
  /**
   * Прогон оборван: его процесс исчез, не записав исхода, и статус `failed`
   * записала сверка (`interrupted_at` состояния). Ключ есть только у такого
   * прогона.
   */
  readonly interrupted?: true;
  /**
   * Прогон завершился успехом, не исполнив ни одной работы: все пропущены
   * условиями (`all_skipped` состояния). Ключ есть только у такого прогона.
   */
  readonly allSkipped?: true;
  /** Исключение движка вне работы, оборвавшее прогон (`error` состояния). */
  readonly error?: string;
  /** Итог прогона — только у снимка, собранного по записи (`filesGone: true`). */
  readonly total?: UsageSnapshot;
  /**
   * Дата прейскуранта, по которому считалась оценка прогона, — из его сводки
   * (старый прогон показывает свою дату). Есть, только если в расходе есть оценка.
   */
  readonly costCatalogAsOf?: string;
  /** Разрез по моделям — только у снимка, собранного по записи. */
  readonly models?: readonly { readonly model: string; readonly billableTokens: number; readonly costUsd: number | null }[];
  /**
   * Диагноз беды чтения журнала: манифеста, состояния или сводки расхода — в
   * этом же порядке. Отсутствует, когда файлы прогона читаются штатно.
   */
  readonly problem?: JournalProblem;
}

function fileRef(runDir: string, absolute: string): JournalFileRef | undefined {
  let bytes: number;
  try {
    bytes = statSync(absolute).size;
  } catch {
    return undefined;
  }
  return {
    name: relative(runDir, absolute).split(/[\\/]/).pop() ?? '',
    path: relative(runDir, absolute).replace(/\\/g, '/'),
    bytes,
  };
}

/** Все файлы каталога шага: перечисляются как есть, а не по ожидаемым именам. */
function stepFiles(runDir: string, dir: string | undefined): JournalFileRef[] {
  if (dir === undefined || !existsSync(dir)) return [];
  const out: JournalFileRef[] = [];
  for (const name of readdirSync(dir).sort()) {
    const ref = fileRef(runDir, join(dir, name));
    if (ref !== undefined) out.push(ref);
  }
  return out;
}

function contextBreakdown(dir: string | undefined): ContextBreakdown | undefined {
  if (dir === undefined) return undefined;
  const parsed = ContextReportSchema.safeParse(readJournalJson(join(dir, 'context.json')));
  if (!parsed.success) return undefined;

  const levels: Record<ContextLevel, number> = { upstream: 0, pipeline: 0, job: 0, step: 0 };
  let profile = 0;
  for (const entry of parsed.data.entries) {
    // Уровень профиля агента (`profile:<имя>`) — отдельной суммой, только
    // когда он есть: прежние снимки шага не меняются.
    if (entry.origin.startsWith('profile:')) profile += entry.tokens;
    else levels[entry.origin as ContextLevel] += entry.tokens;
  }

  return { levels: profile === 0 ? levels : { ...levels, profile }, total: parsed.data.total_tokens };
}

function stepUsage(summary: UsageReport | undefined, jobId: string, stepId: string): UsageSnapshot {
  const step = summary?.jobs[jobId]?.steps[stepId];
  return {
    billableTokens: step?.billable_tokens ?? null,
    wallclockMs: step?.wallclock_ms ?? null,
    costUsd: step?.cost_usd ?? null,
    ...(step?.cost_source === undefined ? {} : { costSource: step.cost_source }),
  };
}

/**
 * Модели попыток шага в порядке исполнения. Прежняя форма сводки хранит
 * `attempts` числом (см. `journal/schema.ts`), и препроцессор приводит его к
 * пустому списку — старый прогон отдаёт объявленную модель и не отдаёт
 * исполнявшихся, без отказа.
 */
function attemptModels(
  summary: UsageReport | undefined,
  jobId: string,
  stepId: string,
): readonly AttemptModel[] {
  const all = summary?.jobs[jobId]?.steps[stepId]?.attempts ?? [];
  // Работа с попытками: карточка показывает шаги последней попытки работы, и
  // модели берутся её же — иначе номера попыток шага встречались бы дважды.
  const lastJobAttempt = Math.max(0, ...all.map((attempt) => attempt.job_attempt ?? 0));
  const attempts =
    lastJobAttempt === 0 ? all : all.filter((attempt) => attempt.job_attempt === lastJobAttempt);
  return attempts.map((attempt) => ({
    attempt: attempt.attempt,
    ...(attempt.model === undefined ? {} : { model: attempt.model }),
  }));
}

function jobUsage(summary: UsageReport | undefined, jobId: string): UsageSnapshot {
  const job = summary?.jobs[jobId];
  return {
    billableTokens: job?.billable_tokens ?? null,
    wallclockMs: job?.wallclock_ms ?? null,
    costUsd: job?.cost_usd ?? null,
    ...(job?.cost_source === undefined ? {} : { costSource: job.cost_source }),
  };
}

/**
 * Шаг плагинного вида на карточке прогона (design.md изменения
 * `step-kinds-registry`, решение 11): имя вида и поля — из замка, плагин,
 * внёсший вид, — из записи шага. Действующий реестр здесь не спрашивается:
 * прогон вправе пережить плагин, которым он снят, и карточка обязана быть
 * целой и тогда, когда вида в реестре больше нет. Поэтому же вместо подписей
 * из схемы вклада карточка несёт названную причину — чем показанные поля
 * являются и откуда взяты.
 */
function pluginStepFields(
  definition: LockStep | undefined,
  record: ReturnType<typeof readStatus>['jobs'][number]['steps'][number] | undefined,
): Partial<StepSnapshot> {
  const name = definition?.pluginKindName ?? record?.plugin_step?.name;
  if (name === undefined) return {};
  const plugin = record?.plugin_step?.plugin;
  return {
    pluginKindName: name,
    ...(plugin === undefined ? {} : { pluginPlugin: plugin }),
    ...(definition?.pluginFields === undefined ? {} : { pluginFields: definition.pluginFields }),
    pluginNote:
      plugin === undefined
        ? `fields shown from the run lock: step kind ${name} was contributed by a plugin the journal does not name`
        : `fields shown from the run lock: step kind ${name} was contributed by plugin ${plugin}`,
  };
}

function buildStep(
  paths: RunPaths,
  jobId: string,
  definition: LockStep | undefined,
  record: ReturnType<typeof readStatus>['jobs'][number]['steps'][number] | undefined,
  summary: UsageReport | undefined,
  awaiting: readonly AwaitingDecision[] | undefined,
): StepSnapshot {
  const id = definition?.id ?? record?.id ?? '';
  const dir = findStepDir(paths, jobId, id);
  const kind = definition?.kind ?? record?.kind ?? 'run';
  const breakdown = kind === 'agent' ? contextBreakdown(dir) : undefined;
  const ownAwaiting = awaiting?.find((item) => item.job === jobId && item.step === id);

  return {
    id,
    kind,
    ...(record?.status === undefined ? {} : { status: record.status }),
    ...(record?.reason === undefined ? {} : { reason: record.reason }),
    ...(record?.cause === undefined ? {} : { cause: record.cause }),
    ...(ownAwaiting === undefined ? {} : { awaiting: ownAwaiting }),
    ...(record?.decision === undefined ? {} : { decision: record.decision }),
    attempts: record?.attempts.length ?? 0,
    ...(record?.attempts[0]?.started_at === undefined
      ? {}
      : { startedAt: record.attempts[0].started_at }),
    ...(record?.attempts.at(-1)?.finished_at === undefined
      ? {}
      : { finishedAt: record.attempts.at(-1)?.finished_at as string }),
    ...(definition?.agent === undefined ? {} : { agent: definition.agent }),
    ...(definition?.model === undefined ? {} : { model: definition.model }),
    attemptModels: attemptModels(summary, jobId, id),
    ...(definition?.prompt === undefined ? {} : { prompt: definition.prompt }),
    ...(definition?.command === undefined ? {} : { command: definition.command }),
    ...(definition?.scriptPath === undefined ? {} : { scriptPath: definition.scriptPath }),
    ...(definition?.scriptRunner === undefined ? {} : { scriptRunner: definition.scriptRunner }),
    ...(definition?.hasScriptInput === undefined ? {} : { hasScriptInput: definition.hasScriptInput }),
    ...(definition?.scriptOutputSchemaPath === undefined
      ? {}
      : { scriptOutputSchemaPath: definition.scriptOutputSchemaPath }),
    ...(definition?.usesName === undefined ? {} : { usesName: definition.usesName }),
    ...(definition?.usesLayer === undefined ? {} : { usesLayer: definition.usesLayer }),
    ...(definition?.usesManifestPath === undefined ? {} : { usesManifestPath: definition.usesManifestPath }),
    ...(definition?.usesParams === undefined ? {} : { usesParams: definition.usesParams }),
    ...pluginStepFields(definition, record),
    context: definition?.context ?? [],
    ...(breakdown === undefined ? {} : { contextBreakdown: breakdown }),
    files: stepFiles(paths.dir, dir),
    usage: stepUsage(summary, jobId, id),
  };
}

function buildLoop(
  paths: RunPaths,
  jobId: string,
  loops: readonly LoopRecord[] | undefined,
): JobLoopSnapshot | undefined {
  const loop = loops?.find((candidate) => candidate.jobs.includes(jobId));
  if (loop === undefined) return undefined;
  return {
    id: loop.id,
    iterations: loop.iterations,
    maxIterations: loop.max_iterations,
    ...(loop.status === 'running' ? { current: loop.iterations } : {}),
    ...(loop.verdict === undefined ? {} : { verdict: loop.verdict }),
    status: loop.status,
    passes: listLoopPasses(paths, jobId),
  };
}

function buildJob(
  paths: RunPaths,
  definition: LockJob | undefined,
  record: ReturnType<typeof readStatus>['jobs'][number] | undefined,
  publishedJobs: ReadonlySet<string>,
  summary: UsageReport | undefined,
  data: DisplayData,
  awaiting: readonly AwaitingDecision[] | undefined,
  loops: readonly LoopRecord[] | undefined,
): JobSnapshot {
  const id = definition?.id ?? record?.id ?? '';
  const loop = buildLoop(paths, id, loops);
  const needs = definition?.needs ?? [];

  // Вход работы — выходы её предшественников: тот же источник, из которого
  // движок берёт ${jobs.*.output.*}. `needs: all` означает всех, кто опубликовал.
  const upstream = needs.includes('all')
    ? [...publishedJobs].filter((job) => job !== id)
    : needs.filter((job) => publishedJobs.has(job));

  const inputs = upstream
    .map((job) => fileRef(paths.dir, join(paths.artifacts, `${job}.json`)))
    .filter((ref): ref is JournalFileRef => ref !== undefined);

  const output = publishedJobs.has(id)
    ? fileRef(paths.dir, join(paths.artifacts, `${id}.json`))
    : undefined;

  const stepIds = definition?.steps.map((step) => step.id) ?? record?.steps.map((s) => s.id) ?? [];

  return {
    id,
    ...(definition?.description === undefined ? {} : { description: definition.description }),
    ...(record?.status === undefined ? {} : { status: record.status }),
    ...(record?.reason === undefined ? {} : { reason: record.reason }),
    ...(record?.started_at === undefined ? {} : { startedAt: record.started_at }),
    ...(record?.finished_at === undefined ? {} : { finishedAt: record.finished_at }),
    needs,
    ...(definition?.if === undefined ? {} : { if: definition.if }),
    on: definition?.on ?? 'success',
    ...(definition?.lane === undefined ? {} : { lane: definition.lane }),
    ...(definition?.matrix === undefined ? {} : { matrix: definition.matrix }),
    ...(definition?.sessionGroup === undefined ? {} : { sessionGroup: definition.sessionGroup }),
    context: definition?.context ?? [],
    inputs,
    ...(output === undefined ? {} : { output }),
    outputDeclared: definition?.publishesOutput ?? false,
    ...(loop === undefined ? {} : { loop }),
    // Подпись раскрывается здесь и только здесь — против данных, записанных к
    // этому моменту. Отсюда и работает самоссылка `${jobs.<сам>.data.*}`:
    // движок раскрывает определение работы до её первого шага, а витрина —
    // после того, как работа успела записать.
    ...((): { display?: Readonly<Record<string, string>> } => {
      const rendered = renderDisplay(definition?.display, data);
      return rendered === undefined ? {} : { display: rendered };
    })(),
    ...(record?.data === undefined ? {} : { data: record.data }),
    steps: stepIds.map((stepId) =>
      buildStep(
        paths,
        id,
        definition?.steps.find((step) => step.id === stepId),
        record?.steps.find((step) => step.id === stepId),
        summary,
        awaiting,
      ),
    ),
    usage: jobUsage(summary, id),
  };
}

function graphLoop(loop: JobLoopSnapshot): GraphLoop {
  return {
    id: loop.id,
    iterations: loop.iterations,
    maxIterations: loop.maxIterations,
    ...(loop.current === undefined ? {} : { current: loop.current }),
    ...(loop.verdict === undefined ? {} : { verdict: loop.verdict }),
    status: loop.status,
  };
}

/** Опубликованные выходы: файлы, реально лежащие в `artifacts/`. */
function publishedOutputs(paths: RunPaths): Set<string> {
  try {
    return new Set(
      readdirSync(paths.artifacts)
        .filter((name) => name.endsWith('.json'))
        .map((name) => name.slice(0, -'.json'.length)),
    );
  } catch {
    return new Set();
  }
}

function buildBudget(budget: BudgetState, asOf: string, ticking: boolean): RunBudgetSnapshot {
  return {
    tokensUsed: budget.tokens_used,
    ...(budget.tokens_limit === undefined ? {} : { tokensLimit: budget.tokens_limit }),
    ...(budget.cost_used_usd === undefined ? {} : { costUsedUsd: budget.cost_used_usd }),
    ...(budget.cost_limit_usd === undefined ? {} : { costLimitUsd: budget.cost_limit_usd }),
    ...(budget.cost_source === undefined ? {} : { costSource: budget.cost_source }),
    ...(budget.cost_unreported_attempts === undefined || budget.cost_unreported_attempts === 0
      ? {}
      : { costUnreportedAttempts: budget.cost_unreported_attempts }),
    wallclockMs: budget.wallclock_ms,
    ...(budget.wallclock_limit_ms === undefined ? {} : { wallclockLimitMs: budget.wallclock_limit_ms }),
    asOf,
    ticking,
    ...(budget.exceeded === undefined
      ? {}
      : {
          exceeded: {
            scope: budget.exceeded.scope,
            ...(budget.exceeded.dimension === undefined ? {} : { dimension: budget.exceeded.dimension }),
            used: budget.exceeded.used,
            limit: budget.exceeded.limit,
            job: budget.exceeded.job,
            step: budget.exceeded.step,
          },
        }),
  };
}

/**
 * Файл пайплайна тем же видом, что `RunOverview.pipelineFile`: адрес пакета
 * как есть, файл проекта — относительно его корня через прямой слэш. Путь вне
 * корня отдаётся как записан: запуск им маршрут всё равно проверит сам.
 */
function buildLaunch(manifest: RunManifest): RunLaunchSnapshot {
  const rel = relative(manifest.project_root, manifest.pipeline_file).replace(/\\/g, '/');
  const outside = rel === '' || rel === '..' || rel.startsWith('../');
  return {
    pipeline: manifest.pipeline_address ?? (outside ? manifest.pipeline_file : rel),
    inputs: Object.fromEntries(Object.entries(manifest.inputs).map(([name, value]) => [name, String(value)])),
    ...(manifest.env_overrides === undefined ? {} : { env: manifest.env_overrides }),
    ...(manifest.mode === 'shadow' ? { shadow: true as const } : {}),
    ...(manifest.agent_override === undefined ? {} : { agent: manifest.agent_override }),
  };
}

/**
 * Первая непройденная жёсткая проверка последней попытки шага. Отчёта нет
 * (шаг не дошёл до проверок) или он не читается — проверки нет, и это не
 * ошибка: полоса отказа тогда говорит словами движка.
 */
export function failedCheck(paths: RunPaths, jobId: string, stepId: string): FailedCheck | undefined {
  let reports: ReturnType<typeof readExpectReports>;
  try {
    reports = readExpectReports(paths, jobId, stepId);
  } catch {
    return undefined;
  }
  const failed = reports.at(-1)?.results.find((result) => !result.passed && result.hard);
  if (failed === undefined) return undefined;
  return {
    predicate: failed.predicate,
    ...(failed.detail === undefined ? {} : { detail: failed.detail }),
    ...(failed.expected === undefined ? {} : { expected: failed.expected }),
    ...(failed.actual === undefined ? {} : { actual: failed.actual }),
  };
}

/** Самый новый соседний прогон, возобновлённый прямо из этого, — по манифестам каталога проекта. */
function continuationOf(paths: RunPaths): string | undefined {
  const runsRoot = dirname(paths.projectDir);
  const key = basename(paths.projectDir);
  const siblings = listRunsByKey(runsRoot, key)
    .filter((runId) => runId > paths.runId)
    .map((runId) => {
      const resumedFrom = readManifestSoft(runPaths(runsRoot, key, runId)).manifest?.resumed_from;
      return { runId, ...(resumedFrom === undefined ? {} : { resumedFrom }) };
    });
  return continuations(siblings).get(paths.runId);
}

export function buildSnapshot(paths: RunPaths, projectKeyValue: string): RunSnapshot {
  // Прогон, чей процесс доказуемо мёртв, получает записанный обрыв до чтения —
  // тем же правилом, что обзор, `burnex runs` и `burnex status`: страница не
  // называет идущим прогон, которого некому вести, даже если открыта по
  // ссылке раньше, чем обзор успел его сверить.
  if (readStatusSoft(paths).status?.status === 'running') reconcileRun(paths);
  const { status, problem: statusProblem } = readStatusSoft(paths);
  // Манифест читается ради диагноза: беда `run.json` — тот самый случай, ради
  // которого страница и объясняет причину, и пользователь, перешедший сюда из
  // строки обзора за подробностями, обязан найти здесь тот же ответ. Порядок
  // тот же, что в обзоре: манифест первым, отсутствие ещё не записанного
  // состояния бедой не считается.
  const { manifest, problem: manifestProblem } = readManifestSoft(paths);
  const { summary, problem: usageProblem } = readUsageSoft(paths);
  const told = (candidate: JournalProblem | undefined): JournalProblem | undefined =>
    candidate?.kind === 'missing' ? undefined : candidate;
  const problem = manifestProblem ?? told(statusProblem) ?? told(usageProblem);

  // Уборка сносит всё, кроме манифеста, состояния и расхода: по отсутствию
  // каталога работ прогон и опознаётся как убранный.
  const swept = !existsSync(paths.jobs);
  const definitions = readLockJobs(paths.lock);
  const published = publishedOutputs(paths);

  // Порядок работ задаёт лок; работы, оставшиеся только в состоянии
  // (например, после уборки лока), дописываются следом.
  // Данные всех работ прогона: подпись одной работы вправе назвать другую.
  const data: DisplayData = Object.fromEntries(
    (status?.jobs ?? [])
      .filter((job) => job.data !== undefined)
      .map((job) => [job.id, { data: job.data as Readonly<Record<string, string>> }]),
  );

  const ids = [...definitions.map((job) => job.id)];
  for (const record of status?.jobs ?? []) {
    if (!ids.includes(record.id)) ids.push(record.id);
  }

  const jobs = ids.map((id) =>
    buildJob(
      paths,
      definitions.find((job) => job.id === id),
      status?.jobs.find((job) => job.id === id),
      published,
      summary,
      data,
      status?.awaiting,
      status?.loops,
    ),
  );

  const alive = isRunAlive(paths);
  const abandoned = status?.status === 'running' && !alive;
  const services = readJobServices(paths, alive);
  const interruption =
    abandoned || status?.interrupted_at !== undefined
      ? { ...(status?.resume?.blocked_by === undefined ? {} : { blockedBy: status.resume.blocked_by }) }
      : undefined;
  const pointer = swept ? undefined : locateFailure(status?.status, jobs, status?.budget.exceeded, interruption);
  const failedStep =
    pointer?.step === undefined
      ? undefined
      : jobs.find((job) => job.id === pointer.job)?.steps.find((step) => step.id === pointer.step);
  const tail =
    pointer === undefined || failedStep === undefined
      ? undefined
      : readStepTail(paths, pointer.job, failedStep.id, failedStep.kind, FAILURE_TAIL_LINES);
  const check = pointer === undefined || failedStep === undefined ? undefined : failedCheck(paths, pointer.job, failedStep.id);
  const waiting = status?.wake_at !== undefined || (status?.awaiting ?? []).length > 0;
  const activity = alive && status?.status === 'running' ? readActivity(paths) : [];
  // Продолжение ищется только у прогона, который вообще можно возобновить:
  // успешный и идущий не продолжают, и читать соседние манифесты им незачем.
  const continuedIn =
    status?.status === 'failed' || status?.status === 'canceled' || status?.status === 'budget_exceeded'
      ? continuationOf(paths)
      : undefined;

  return {
    runId: paths.runId,
    projectKey: projectKeyValue,
    pipeline: status?.pipeline ?? '',
    ...(status?.status === undefined ? {} : { status: status.status }),
    ...(manifest?.started_at === undefined ? {} : { startedAt: manifest.started_at }),
    ...(manifest?.finished_at === undefined ? {} : { finishedAt: manifest.finished_at }),
    ...(manifest?.resumed_from === undefined ? {} : { resumedFrom: manifest.resumed_from }),
    ...(continuedIn === undefined ? {} : { continuedIn }),
    ...(status === undefined
      ? {}
      : { budget: buildBudget(status.budget, status.updated_at, alive && status.status === 'running' && !waiting) }),
    ...(manifest === undefined ? {} : { launch: buildLaunch(manifest) }),
    ...(pointer === undefined
      ? {}
      : { failure: { ...pointer, ...(tail === undefined ? {} : { tail }), ...(check === undefined ? {} : { check }) } }),
    ...(status?.resume === undefined
      ? {}
      : {
          resume: {
            command: status.resume.command,
            ...(status.resume.blocked_by === undefined ? {} : { blockedBy: status.resume.blocked_by }),
          },
        }),
    ...(abandoned ? { abandoned: true as const } : {}),
    jobs: services.size === 0 ? jobs : jobs.map((job) => (services.has(job.id) ? { ...job, services: services.get(job.id)! } : job)),
    graph: layoutJobs(
      jobs.map((job) => ({
        id: job.id,
        needs: job.needs,
        on: job.on,
        ...(job.if === undefined ? {} : { if: job.if }),
        ...(job.status === undefined ? {} : { status: job.status }),
        ...(job.display === undefined ? {} : { display: job.display }),
        ...(job.matrix === undefined ? {} : { matrix: job.matrix.of }),
        // Перечень проходов узлу не нужен: он живёт в карточке работы.
        ...(job.loop === undefined ? {} : { loop: graphLoop(job.loop) }),
      })),
    ),
    ...(manifest?.mode === undefined ? {} : { mode: manifest.mode }),
    ...(manifest?.agent_override === undefined ? {} : { agentOverride: manifest.agent_override }),
    swept,
    filesGone: false,
    ...(alive ? { alive: true as const } : {}),
    ...(activity.length === 0 ? {} : { activity }),
    ...(status?.interrupted_at === undefined ? {} : { interrupted: true as const }),
    ...(status?.all_skipped === true ? { allSkipped: true as const } : {}),
    ...(status?.error === undefined ? {} : { error: status.error }),
    ...(summary?.cost_catalog_as_of === undefined ? {} : { costCatalogAsOf: summary.cost_catalog_as_of }),
    ...(problem === undefined ? {} : { problem }),
  };
}

/**
 * Снимок прогона, чей каталог удалён, — собранный по записи хранилища
 * расхода вместо файлов. Показывает то, что запись несёт: итог, работы,
 * шаги и модели (design.md изменения run-stats-retention, Решение 12).
 * Контекста, файлов, попыток и предикатов у такого снимка нет — запись их не
 * несёт (Решение 5), а не потому, что они были и потерялись.
 */
export function buildSnapshotFromRecord(record: UsageRecord, projectKeyValue: string): RunSnapshot {
  const jobs: JobSnapshot[] = Object.entries(record.jobs).map(([jobId, job]) => ({
    id: jobId,
    needs: [],
    on: 'success',
    context: [],
    inputs: [],
    outputDeclared: false,
    steps: Object.entries(job.steps).map(([stepId, step]) => ({
      id: stepId,
      // Вид шага (agent/run) запись не несёт (Решение 5) — «agent» ближе к
      // типичному шагу и не более неверен, чем любой другой выбор наугад;
      // на отображение расхода это поле не влияет.
      kind: 'agent' as const,
      attempts: 0,
      attemptModels: [],
      context: [],
      files: [],
      usage: {
        billableTokens: step.billable_tokens,
        wallclockMs: step.wallclock_ms,
        costUsd: step.cost_usd ?? null,
        ...(step.cost_source === undefined ? {} : { costSource: step.cost_source }),
      },
    })),
    usage: {
      billableTokens: job.billable_tokens,
      wallclockMs: job.wallclock_ms,
      costUsd: job.cost_usd ?? null,
      ...(job.cost_source === undefined ? {} : { costSource: job.cost_source }),
    },
  }));

  return {
    runId: record.run_id,
    projectKey: projectKeyValue,
    pipeline: record.pipeline.name,
    status: record.status,
    jobs,
    graph: layoutJobs(jobs.map((job) => ({ id: job.id, needs: job.needs, on: job.on }))),
    swept: false,
    filesGone: true,
    total: {
      billableTokens: record.total.billable_tokens,
      wallclockMs: record.total.wallclock_ms,
      costUsd: record.total.cost_usd ?? null,
      ...(record.total.cost_source === undefined ? {} : { costSource: record.total.cost_source }),
    },
    ...(record.cost_catalog_as_of === undefined ? {} : { costCatalogAsOf: record.cost_catalog_as_of }),
    models: Object.entries(record.models)
      .map(([model, slice]) => ({
        model,
        billableTokens: slice.billable_tokens,
        costUsd: slice.cost_usd ?? null,
      }))
      .sort((a, b) => (b.costUsd ?? 0) - (a.costUsd ?? 0) || b.billableTokens - a.billableTokens),
  };
}
