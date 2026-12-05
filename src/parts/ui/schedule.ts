import { existsSync, realpathSync } from 'node:fs';
import { homedir } from 'node:os';
import { relative, resolve } from 'node:path';

import type { Config } from '../pipeline/config/resolve.js';
import type { CronMask } from '../pipeline/domain/trigger/cron.js';
import { listPipelineEntries } from '../pipeline/domain/project/pipelines.js';
import { checkScheduleEntry } from '../pipeline/domain/trigger/entry.js';
import { nextOccurrence } from '../pipeline/domain/trigger/cron.js';
import { displayInputs } from '../pipeline/document/displayInputs.js';
import { expandPipeline } from '../pipeline/document/expand.js';
import { readInputDeclarations } from '../pipeline/document/inputFiles.js';
import { inputFieldsOf } from './runLaunch/inputCheck.js';
import { projectKey, runPaths } from '../pipeline/run/journal/paths.js';
import { listRuns, readManifestSoft, readStatusSoft } from '../pipeline/run/journal/reader.js';
import { shownProjects } from './projects.js';
import type { RunManifest } from '../pipeline/run/journal/schema.js';
import {
  projectSection,
  toFailure,
  withProjectSection,
  type Failure,
  type KernelCache,
} from './pipelines.js';
import { homeRoot } from '../../kernel/dirs.js';
import {
  lastDecisionFor,
  readTriggerState,
  scheduleEntryKey,
  triggerStatePath,
  type TriggerDecision,
  type TriggerState,
} from './triggers/state.js';

/**
 * Расписания проектов для экрана «Schedule» (`ui-schedule-view`, design.md),
 * `burnex schedule` и сервиса триггеров демона.
 *
 * Читается раскрытый документ, а не сырой YAML: подключённые работы, пакеты и
 * слои разрешаются так же, как при запуске. Один обход (`collectSchedules`)
 * служит и показу, и срабатыванию: что экран называет расписанием, то сервис
 * и запускает. Ничто здесь не пишет в проект.
 */

/** Последний прогон, запущенный по записи расписания. */
export interface LastScheduledRun {
  readonly runId: string;
  readonly moment: string;
  readonly catchup: boolean;
  readonly status?: string;
}

export interface ScheduleEntryView {
  readonly index: number;
  readonly cron?: string;
  /** Пояс записи; у записи без пояса — пояс машины демона (`defaultTimezone`). */
  readonly timezone?: string;
  readonly defaultTimezone: boolean;
  /** Ближайший момент срабатывания, ISO в UTC. Нет, если запись не прошла проверку. */
  readonly next?: string;
  /** Причина отказа теми же словами, что у `burnex lint`. */
  readonly error?: string;
  readonly lastRun?: LastScheduledRun;
  /** Ключ записи в состоянии сервиса (`triggers/state.ts`): им её ставят на паузу. Нет у записи с ошибкой. */
  readonly key?: string;
  /** Запись на паузе: наступающие моменты пропускаются с этой причиной. */
  readonly paused: boolean;
  /** Последнее решение сервиса по записи: запуск, пропуск с причиной или отказ запуска. */
  readonly lastDecision?: TriggerDecision;
}

export interface SchedulePipelineView {
  /** Адрес пайплайна, как на «Pipelines». */
  readonly pipeline: string;
  /** Имя пайплайна из документа (`name:`) — заголовок строки; адрес — приглушённо под ним. */
  readonly name?: string;
  /**
   * У пайплайна есть обязательный вход без умолчания: «Run now» открывает
   * форму запуска, а не запускает сразу.
   */
  readonly needsInputs: boolean;
  readonly entries: readonly ScheduleEntryView[];
}

/** Пайплайн, который не раскрылся: причина — как на «Pipelines». */
export interface SchedulePipelineFailure extends Failure {
  readonly pipeline: string;
}

export interface ProjectScheduleView {
  readonly projectKey: string;
  readonly projectPath: string;
  /** Конфигурация или плагины проекта не загрузились: ни пайплайнов, ни записей. */
  readonly error?: string;
  readonly errorFile?: string;
  readonly errorAt?: string;
  readonly errorHint?: string;
  readonly pipelines: readonly SchedulePipelineView[];
  readonly pipelineErrors: readonly SchedulePipelineFailure[];
}

/**
 * Сервис триггеров (`schedule-catchup-and-keep-awake`). Форма `present: false`
 * осталась от времени, когда сервиса не было, и сохранена для совместимости
 * ответа; сегодня сервис есть всегда, а срабатывает он только в живом демоне.
 */
export type TriggerServiceView =
  | { readonly present: false }
  | {
      readonly present: true;
      /** Общий выключатель (`burnex schedule enable`, экран). Умолчание — выключен. */
      readonly enabled: boolean;
      /** Сервис работает: демон поднят. Без демона расписания не срабатывают. */
      readonly running: boolean;
      /** С какого мига работает демон, ISO. */
      readonly since?: string;
      readonly keepAwake: boolean;
      readonly maxCatchupHours: number;
      /**
       * Файл состояния сервиса не читался и отложен в сторону: куда и когда.
       * Сервис из-за этого выключен; отметка снимается переключением сервиса.
       */
      readonly corrupt?: { readonly file: string; readonly at: string };
    };

export interface ScheduleOverview {
  readonly projects: readonly ProjectScheduleView[];
  readonly service: TriggerServiceView;
  /** Последние решения сервиса, новые первыми. */
  readonly recent: readonly TriggerDecision[];
  readonly generatedAt: string;
}

/** Что о сервисе знает тот, кто строит ответ: демон — о себе, CLI — по pid-файлу. */
export interface TriggerRuntime {
  readonly running: boolean;
  readonly since?: string;
}

export interface BuildScheduleOptions {
  readonly home?: string;
  readonly kernelCache?: KernelCache;
  /** Опорный момент «ближайшего»: параметр, чтобы тесты не зависели от часов. */
  readonly now?: Date;
  readonly signal?: AbortSignal;
  readonly runtime?: TriggerRuntime;
  /**
   * Корень проекта, который нужно рассмотреть, даже если указатели журнала его
   * ещё не знают: проект демона (`burnex up` поднят в нём) или каталог вызова
   * `burnex schedule`. У нового проекта прогонов нет, а расписание есть — и оно
   * должно срабатывать с первого же момента. Попадает в ответ, только если в
   * нём объявлено хоть одно расписание.
   */
  readonly alsoProject?: string;
}

/** Сколько последних решений несёт ответ: экран показывает их свёрнутым списком. */
const RECENT_DECISIONS = 30;

export function triggerServiceView(config: Config, state: TriggerState, runtime: TriggerRuntime = { running: false }): TriggerServiceView {
  return {
    present: true,
    enabled: state.enabled,
    running: runtime.running,
    ...(runtime.since === undefined ? {} : { since: runtime.since }),
    keepAwake: config.ui.triggers.keepAwake,
    maxCatchupHours: config.ui.triggers.maxCatchupHours,
    ...(state.corrupt === undefined ? {} : { corrupt: state.corrupt }),
  };
}

/** Запись расписания, прошедшая проверку: её рассматривает сервис. */
export interface CollectedEntry {
  readonly index: number;
  readonly cron?: string;
  readonly timezone?: string;
  readonly defaultTimezone: boolean;
  /** Отказ проверки словами линта; у годной записи нет. */
  readonly error?: string;
  readonly mask?: CronMask;
  /** Пояс, в котором считается момент (объявленный либо пояс машины). */
  readonly zone?: string;
  readonly key?: string;
}

export interface CollectedPipeline {
  /** Адрес, как на «Pipelines», — им же пайплайн запускается (`POST /api/run`). */
  readonly address: string;
  /** Файл пайплайна без симлинков: по нему ищутся прогоны пайплайна. */
  readonly file: string;
  /** Имя из документа (`name:`). */
  readonly name: string;
  /** Есть обязательный вход без умолчания. */
  readonly needsInputs: boolean;
  readonly entries: readonly CollectedEntry[];
}

export interface CollectedProject extends Partial<Failure> {
  readonly key: string;
  readonly path: string;
  /** Конфигурация с секциями проекта; нет, если она не загрузилась. */
  readonly config?: Config;
  readonly pipelines: readonly CollectedPipeline[];
  readonly pipelineErrors: readonly SchedulePipelineFailure[];
}

type ScheduledManifest = RunManifest & { readonly trigger: NonNullable<RunManifest['trigger']> };

/**
 * Прогоны проекта, запущенные по расписанию, — одним проходом по манифестам.
 * Нечитаемый манифест пропускается: у него нет поля, по которому его можно
 * отнести к записи.
 */
/**
 * Путь, по которому сравнивается файл пайплайна. `pipeline_file` записан
 * процессом `burnex run` из его рабочего каталога, а демон раскрывает
 * документ от `project.path` журнала: через симлинк или `/var` против
 * `/private/var` на macOS один файл пишется по-разному. Исчезнувший файл
 * остаётся как есть — сравнить его можно только по написанию.
 */
export function canonicalPath(path: string): string {
  try {
    return realpathSync(path);
  } catch {
    return resolve(path);
  }
}

function scheduledRuns(runsRoot: string, projectKey: string, projectPath: string) {
  const found: { readonly runId: string; readonly manifest: ScheduledManifest; readonly status?: string }[] = [];
  for (const runId of listRuns(runsRoot, projectPath)) {
    const paths = runPaths(runsRoot, projectKey, runId);
    const { manifest } = readManifestSoft(paths);
    if (manifest?.trigger?.kind !== 'schedule') continue;
    const status = manifest.status ?? readStatusSoft(paths).status?.status;
    found.push({
      runId,
      manifest: { ...manifest, pipeline_file: canonicalPath(manifest.pipeline_file) } as ScheduledManifest,
      ...(status === undefined ? {} : { status }),
    });
  }
  return found;
}

async function collectProject(
  project: { readonly key: string; readonly path: string },
  config: Config,
  options: BuildScheduleOptions,
): Promise<CollectedProject> {
  let forProject: Config;
  let registry;
  try {
    const overrides = await projectSection(project.path, options.home, options.kernelCache);
    forProject = withProjectSection(config, overrides);
    registry = overrides.registry;
  } catch (error) {
    return { key: project.key, path: project.path, ...toFailure(error, project.path), pipelines: [], pipelineErrors: [] };
  }

  const listed = listPipelineEntries(project.path, {
    globalConfigDir: homeRoot(options.home ?? homedir()),
  });

  const pipelines: CollectedPipeline[] = [];
  const pipelineErrors: SchedulePipelineFailure[] = [];
  for (const listedEntry of listed) {
    const address = listedEntry.address ?? relative(project.path, listedEntry.path).replace(/\\/g, '/');
    try {
      const { pipeline } = expandPipeline({
        pipelinePath: listedEntry.path,
        config: forProject,
        registry,
        inputs: displayInputs(listedEntry.path),
        ...(listedEntry.address === undefined ? {} : { projectRoot: project.path }),
      });
      const schedule = pipeline.triggers?.schedule ?? [];
      if (schedule.length === 0) continue;

      const entries = schedule.map((declared, index): CollectedEntry => {
        const base = {
          index,
          ...(declared.cron === undefined ? {} : { cron: declared.cron }),
          ...(declared.timezone === undefined ? {} : { timezone: declared.timezone }),
          defaultTimezone: declared.timezone === undefined,
        };
        const checked = checkScheduleEntry(declared, index);
        if (!checked.ok) return { ...base, error: checked.reason };
        return {
          ...base,
          mask: checked.mask,
          zone: checked.timezone,
          key: scheduleEntryKey(project.key, address, declared.cron!, declared.timezone),
        };
      });
      const needsInputs = inputFieldsOf(readInputDeclarations(listedEntry.path) ?? {}).some((field) => field.required);
      pipelines.push({ address, file: canonicalPath(pipeline.file), name: pipeline.name, needsInputs, entries });
    } catch (error) {
      pipelineErrors.push({ pipeline: address, ...toFailure(error, project.path) });
    }
  }

  return { key: project.key, path: project.path, config: forProject, pipelines, pipelineErrors };
}

/**
 * Расписания всех проектов, которые видит демон, — по указателям журнала, как
 * на экранах Projects и Pipelines. Последовательно, как в `buildPipelines`:
 * параллельный импорт чужих плагинов порядка не ускоряет, а ответ делает
 * недетерминированным.
 */
export async function collectSchedules(
  runsRoot: string,
  config: Config,
  options: BuildScheduleOptions = {},
): Promise<CollectedProject[]> {
  const projects: CollectedProject[] = [];
  const shown = shownProjects(runsRoot);
  for (const project of shown) {
    if (options.signal?.aborted === true) break;
    if (project.path === undefined || !existsSync(project.path)) continue;
    projects.push(await collectProject({ key: project.key, path: project.path }, config, options));
  }

  const extra = options.alsoProject === undefined || !existsSync(options.alsoProject) ? undefined : projectKey(options.alsoProject);
  if (extra !== undefined && options.alsoProject !== undefined && !shown.some((project) => project.key === extra)) {
    const collected = await collectProject({ key: extra, path: realpathSync(options.alsoProject) }, config, options);
    if (collected.pipelines.length > 0) projects.push(collected);
  }
  return projects;
}

function projectView(runsRoot: string, project: CollectedProject, state: TriggerState, now: Date): ProjectScheduleView {
  if (project.error !== undefined) {
    return {
      projectKey: project.key,
      projectPath: project.path,
      error: project.error,
      ...(project.errorFile === undefined ? {} : { errorFile: project.errorFile }),
      ...(project.errorAt === undefined ? {} : { errorAt: project.errorAt }),
      ...(project.errorHint === undefined ? {} : { errorHint: project.errorHint }),
      pipelines: [],
      pipelineErrors: [],
    };
  }

  // Прогоны читаются лениво и один раз на проект: пайплайна с расписанием
  // может не быть вовсе, и тогда сканировать манифесты незачем.
  const runs = project.pipelines.length === 0 ? [] : scheduledRuns(runsRoot, project.key, project.path);

  const pipelines = project.pipelines.map((pipeline): SchedulePipelineView => ({
    pipeline: pipeline.address,
    ...(pipeline.name === '' ? {} : { name: pipeline.name }),
    needsInputs: pipeline.needsInputs,
    entries: pipeline.entries.map((entry): ScheduleEntryView => {
      // Последний — по `started_at`; сравнение строк ISO в UTC совпадает с
      // сравнением моментов, а у манифеста без `started_at` быть его нет.
      // Совпадение по файлу, выражению и поясу, а не по номеру: документ
      // правят, и номера сдвигаются (design.md, Решение 3).
      const matching = runs
        .filter(
          ({ manifest }) =>
            manifest.pipeline_file === pipeline.file &&
            manifest.trigger.cron === entry.cron &&
            manifest.trigger.timezone === entry.timezone,
        )
        .sort((a, b) => b.manifest.started_at.localeCompare(a.manifest.started_at))[0];
      const lastRun: LastScheduledRun | undefined =
        matching === undefined
          ? undefined
          : {
              runId: matching.runId,
              moment: matching.manifest.trigger.moment,
              catchup: matching.manifest.trigger.catchup,
              ...(matching.status === undefined ? {} : { status: matching.status }),
            };
      const common = {
        index: entry.index,
        ...(entry.cron === undefined ? {} : { cron: entry.cron }),
        defaultTimezone: entry.defaultTimezone,
        ...(lastRun === undefined ? {} : { lastRun }),
      };

      if (entry.mask === undefined || entry.zone === undefined || entry.key === undefined) {
        return {
          ...common,
          ...(entry.timezone === undefined ? {} : { timezone: entry.timezone }),
          error: entry.error ?? '',
          paused: false,
        };
      }

      const next = nextOccurrence(entry.mask, entry.zone, now.getTime());
      const lastDecision = lastDecisionFor(state, entry.key);
      return {
        ...common,
        timezone: entry.zone,
        ...(next.ok ? { next: new Date(next.at).toISOString() } : { error: next.reason }),
        key: entry.key,
        paused: state.entries[entry.key]?.paused === true,
        ...(lastDecision === undefined ? {} : { lastDecision }),
      };
    }),
  }));

  return {
    projectKey: project.key,
    projectPath: project.path,
    pipelines,
    pipelineErrors: project.pipelineErrors,
  };
}

export async function buildSchedule(
  runsRoot: string,
  config: Config,
  options: BuildScheduleOptions = {},
): Promise<ScheduleOverview> {
  const now = options.now ?? new Date();
  const state = readTriggerState(triggerStatePath(options.home ?? homedir()));
  const collected = await collectSchedules(runsRoot, config, options);
  return {
    projects: collected.map((project) => projectView(runsRoot, project, state, now)),
    service: triggerServiceView(config, state, options.runtime),
    recent: state.log.slice(-RECENT_DECISIONS).reverse(),
    generatedAt: now.toISOString(),
  };
}
