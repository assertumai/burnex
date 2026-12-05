import { spawn } from 'node:child_process';

import type { Config } from '../../pipeline/config/resolve.js';
import { dispatchNotification } from '../../pipeline/notify/dispatch.js';
import { notifyLogFile } from '../../pipeline/notify/runEvents.js';
import { runPaths } from '../../pipeline/run/journal/paths.js';
import { isRunAlive, listRuns, readManifestSoft, readResetHint } from '../../pipeline/run/journal/reader.js';
import type { KernelCache } from '../pipelines.js';
import type { LaunchRunFn, SpawnedRunner } from '../runLaunch.js';
import { awaitLaunchedRun, knownRuns } from '../runLaunch/launched.js';
import { canonicalPath, collectSchedules, type CollectedEntry, type CollectedPipeline, type CollectedProject } from '../schedule.js';
import { dueMoment } from './due.js';
import { readTriggerState, setServiceHost, triggerStatePath, updateTriggerState, type TriggerDecision } from './state.js';

/**
 * Сервис триггеров в демоне (`schedule-catchup-and-keep-awake`, «Сервис
 * триггеров — один модуль, два носителя»; носитель здесь один — демон).
 *
 * Оборот раз в минуту, выровненный по началу минуты: собрать расписания всех
 * проектов демона, для каждой записи решить, наступил ли момент
 * (`due.ts`), и запустить прогон тем же путём, что кнопка «Run»
 * (`launchRun` с `--scheduled`, `--schedule-entry`, `--catchup`). Моменты
 * считаются по настенному времени, а не по числу тиков: опоздавший после сна
 * таймер ничего не теряет и ничего не удваивает.
 *
 * Запуск — не больше одного раза на момент: рассмотренный рубеж записи
 * пишется в состояние до порождения прогона, и перезапуск демона между ними
 * момент не повторит.
 */

const MINUTE_MS = 60_000;
/** Сдвиг оборота от начала минуты: момент `0 3 * * *` уже наступил, когда оборот его ищет. */
const TICK_OFFSET_MS = 1_000;

export interface TriggerServiceOptions {
  readonly runsRoot: string;
  readonly config: Config;
  readonly home: string;
  readonly kernelCache?: KernelCache;
  /** Корень проекта демона — его расписания срабатывают и до первого прогона (`BuildScheduleOptions.alsoProject`). */
  readonly projectRoot?: string;
  readonly launchRun: LaunchRunFn;
  /** Строка в лог демона (`ui.log`). */
  readonly log?: (line: string) => void;
  /** Часы оборота: подмена в проверках. */
  readonly now?: () => number;
  /** Порт витрины — для адреса экрана расписаний в уведомлении. */
  readonly port?: () => number;
  /** Удержание бодрости на время прогона; по умолчанию `caffeinate -i -w <pid>` на macOS. */
  readonly keepAwake?: (pid: number) => void;
  /** Сколько ждать манифест порождённого прогона (`awaitLaunchedRun`). */
  readonly launchWaitMs?: number;
}

export interface TriggerService {
  /** Миг подъёма сервиса, ISO — «работает с …» на экране. */
  readonly startedAt: string;
  /** Один оборот; решения, принятые им. */
  tick(): Promise<readonly TriggerDecision[]>;
  /** Запустить обороты: первый сразу (догон после подъёма), дальше — в начале каждой минуты. */
  start(): void;
  stop(): void;
}

/**
 * `caffeinate -i -w <pid>` — отсоединённым процессом: он завершается сам
 * вместе с прогоном и не зависит от жизни демона. `-i` не удерживает от сна по
 * закрытой крышке — это ограничение macOS, названное в документации.
 */
export function caffeinate(pid: number): void {
  if (process.platform !== 'darwin') return;
  const child = spawn('/usr/bin/caffeinate', ['-i', '-w', String(pid)], { detached: true, stdio: 'ignore' });
  child.on('error', () => undefined);
  child.unref();
}

interface AliveCheck {
  readonly alive?: string;
  /** `pipeline_file` последнего завершённого прогона — его написанием спрашивается окно лимита. */
  readonly lastFinishedFile?: string;
}

/**
 * Живой прогон пайплайна и написание файла его последнего завершённого
 * прогона. Файлы сравниваются без симлинков — `burnex run` пишет путь от своего
 * рабочего каталога (см. `canonicalPath`). Живой прогон того же пайплайна
 * отменяет момент, кто бы его ни запустил: человек, кнопка или расписание.
 */
function inspectRuns(runsRoot: string, project: CollectedProject, pipeline: CollectedPipeline): AliveCheck {
  let alive: string | undefined;
  let lastFinishedFile: string | undefined;
  for (const runId of listRuns(runsRoot, project.path)) {
    const paths = runPaths(runsRoot, project.key, runId);
    const { manifest } = readManifestSoft(paths);
    if (manifest === undefined || canonicalPath(manifest.pipeline_file) !== pipeline.file) continue;
    // Живость — по настоящим часам, не по часам оборота: она о процессе ОС.
    if (alive === undefined && isRunAlive(paths)) alive = runId;
    if (lastFinishedFile === undefined && manifest.finished_at !== undefined) lastFinishedFile = manifest.pipeline_file;
    if (alive !== undefined && lastFinishedFile !== undefined) break;
  }
  return { ...(alive === undefined ? {} : { alive }), ...(lastFinishedFile === undefined ? {} : { lastFinishedFile }) };
}

/** Фраза решения для лога демона и уведомления. */
export function describeDecision(decision: TriggerDecision): string {
  const absorbed = decision.absorbedSince === undefined ? '' : `; более ранние моменты с ${decision.absorbedSince} поглощены`;
  return `${decisionHead(decision)}${absorbed}`;
}

function decisionHead(decision: TriggerDecision): string {
  const where = `${decision.pipeline} #${decision.entry} (${decision.cron}) на ${decision.moment}`;
  switch (decision.outcome) {
    case 'fired':
      return `${where}: запущен${decision.catchup === true ? ' догоном' : ''}${decision.runId === undefined ? '' : ` прогон ${decision.runId}`}`;
    case 'failed':
      return `${where}: запуск не удался${decision.detail === undefined ? '' : ` — ${decision.detail}`}`;
    case 'skipped':
      switch (decision.reason) {
        case 'overlap':
          return `${where}: пропущен — ещё идёт прогон${decision.runId === undefined ? '' : ` ${decision.runId}`} того же пайплайна`;
        case 'paused':
          return `${where}: пропущен — запись на паузе`;
        case 'reset_window':
          return `${where}: пропущен — окно лимита подписки не сброшено${decision.detail === undefined ? '' : ` (${decision.detail})`}`;
        case 'missed':
          return `${where}: пропущен — момент старше окна догона`;
        default:
          return `${where}: пропущен`;
      }
  }
}

interface Candidate {
  readonly project: CollectedProject;
  readonly pipeline: CollectedPipeline;
  readonly entry: CollectedEntry & { readonly key: string; readonly cron: string };
}

export function createTriggerService(options: TriggerServiceOptions): TriggerService {
  const clock = options.now ?? Date.now;
  const file = triggerStatePath(options.home);
  const log = options.log ?? (() => undefined);
  /** Отложенный файл состояния, о котором журнал демона уже сказал: говорится один раз. */
  let reportedCorrupt: string | undefined;
  const keepAwake = options.keepAwake ?? caffeinate;
  const startedAt = new Date(clock()).toISOString();
  let timer: NodeJS.Timeout | undefined;
  let stopped = true;

  const notifySkipped = (project: CollectedProject, decision: TriggerDecision): void => {
    if (decision.reason === 'paused') return;
    const channel = (project.config ?? options.config).notify;
    const port = options.port?.() ?? options.config.ui.port;
    void dispatchNotification(
      channel,
      {
        event: 'schedule_skipped',
        ts: decision.at,
        project: project.path,
        pipeline: decision.pipeline,
        ...(decision.runId === undefined ? {} : { run_id: decision.runId }),
        message: describeDecision(decision),
        url: `http://127.0.0.1:${port}/schedule`,
        schedule: { entry: decision.entry, cron: decision.cron, moment: decision.moment, reason: decision.reason ?? 'launch_failed' },
      },
      { logFile: notifyLogFile(options.config), report: log },
    );
  };

  const launch = async (candidate: Candidate, moment: number, catchup: boolean): Promise<Pick<TriggerDecision, 'outcome' | 'runId' | 'detail' | 'reason'>> => {
    const { project, pipeline, entry } = candidate;
    const known = knownRuns(options.runsRoot, project.key);
    const spawned: { child?: SpawnedRunner; error?: Error } = {};
    options.launchRun({
      cwd: project.path,
      runsRoot: options.runsRoot,
      projectKey: project.key,
      pipeline: pipeline.address,
      scheduled: { entry: entry.index, moment: new Date(moment).toISOString(), catchup },
      onError: (error) => {
        spawned.error = error;
        log(`расписание: burnex run ${pipeline.address} не запустился: ${error.message}`);
      },
      onSpawn: (child) => {
        spawned.child = child;
      },
    });
    if (spawned.child === undefined) return { outcome: 'fired' };

    if (options.config.ui.triggers.keepAwake && spawned.child.pid !== undefined) keepAwake(spawned.child.pid);
    const launched = await awaitLaunchedRun({
      runsRoot: options.runsRoot,
      projectKey: project.key,
      known,
      child: spawned.child,
      ...(options.launchWaitMs === undefined ? {} : { timeoutMs: options.launchWaitMs }),
    });
    if (launched.kind === 'exited') {
      const detail =
        spawned.error?.message ??
        (launched.exitCode === null ? 'процесс не запустился' : `burnex run вышел с кодом ${launched.exitCode}, не начав прогона`);
      return { outcome: 'failed', reason: 'launch_failed', detail };
    }
    return { outcome: 'fired', ...(launched.kind === 'run' ? { runId: launched.runId } : {}) };
  };

  const tick = async (): Promise<readonly TriggerDecision[]> => {
    const state = readTriggerState(file);
    if (state.corrupt !== undefined && state.corrupt.file !== reportedCorrupt) {
      reportedCorrupt = state.corrupt.file;
      log(`расписания: файл состояния был повреждён и отложен в ${state.corrupt.file}; сервис выключен — включить заново: burnex schedule enable`);
    }
    if (!state.enabled) return [];

    const projects = await collectSchedules(options.runsRoot, options.config, {
      home: options.home,
      ...(options.kernelCache === undefined ? {} : { kernelCache: options.kernelCache }),
      ...(options.projectRoot === undefined ? {} : { alsoProject: options.projectRoot }),
    });
    // Часы читаются после обхода: раскрытие пайплайнов не мгновенно, и
    // момент, наступивший за время обхода, должен попасть в этот же оборот.
    const now = clock();
    const windowMs = options.config.ui.triggers.maxCatchupHours * 60 * MINUTE_MS;
    const floor = state.enabledAt === undefined ? undefined : Date.parse(state.enabledAt);

    const considered = new Map<string, string>();
    let decisions: TriggerDecision[] = [];
    const launches: { candidate: Candidate; base: TriggerDecision; moment: number; catchup: boolean }[] = [];

    for (const project of projects) {
      for (const pipeline of project.pipelines) {
        for (const entry of pipeline.entries) {
          if (entry.mask === undefined || entry.zone === undefined || entry.key === undefined || entry.cron === undefined) continue;
          const own = state.entries[entry.key];
          const due = dueMoment({
            mask: entry.mask,
            timezone: entry.zone,
            considered: own?.considered === undefined ? undefined : Date.parse(own.considered),
            ...(floor === undefined ? {} : { floor }),
            now,
            windowMs,
          });
          considered.set(entry.key, new Date(due.considered).toISOString());
          if (due.kind === 'none') continue;

          const base: TriggerDecision = {
            at: new Date(now).toISOString(),
            key: entry.key,
            projectKey: project.key,
            project: project.path,
            pipeline: pipeline.address,
            entry: entry.index,
            cron: entry.cron,
            moment: new Date(due.moment).toISOString(),
            outcome: 'skipped',
            ...(due.absorbedSince === undefined ? {} : { absorbedSince: new Date(due.absorbedSince).toISOString() }),
          };
          if (own?.paused === true) {
            decisions.push({ ...base, reason: 'paused' });
            continue;
          }
          if (due.kind === 'missed') {
            decisions.push({ ...base, reason: 'missed' });
            continue;
          }

          const runs = inspectRuns(options.runsRoot, project, pipeline);
          if (runs.alive !== undefined) {
            decisions.push({ ...base, reason: 'overlap', runId: runs.alive });
            continue;
          }
          const reset = runs.lastFinishedFile === undefined ? undefined : readResetHint(options.runsRoot, project.path, runs.lastFinishedFile);
          if (reset !== undefined && reset.resetsAt > now) {
            decisions.push({ ...base, reason: 'reset_window', detail: `сброс ${new Date(reset.resetsAt).toISOString()}` });
            continue;
          }
          launches.push({ candidate: { project, pipeline, entry: { ...entry, key: entry.key, cron: entry.cron } }, base, moment: due.moment, catchup: due.catchup });
        }
      }
    }

    // Рубежи — до порождения прогонов: упавший между ними демон момент не
    // повторит. Запись рубежа под блокировкой — она же заявка на момент: если
    // другой процесс на том же домашнем каталоге (второй демон) успел
    // рассмотреть этот момент между нашим чтением и блокировкой, момент его —
    // решение по нему не принимается и не пишется второй раз.
    const moments = new Map<string, string>();
    for (const decision of [...decisions, ...launches.map((launch) => launch.base)]) moments.set(decision.key, decision.moment);
    const claimedElsewhere = new Set<string>();
    updateTriggerState(file, (fresh) => {
      const entries = { ...fresh.entries };
      for (const [key, moment] of considered) {
        const theirs = entries[key]?.considered === undefined ? undefined : Date.parse(entries[key].considered);
        const ours = moments.get(key);
        if (theirs !== undefined && ours !== undefined && theirs >= Date.parse(ours)) {
          claimedElsewhere.add(key);
          continue;
        }
        // Рубеж не отступает: другой процесс мог рассмотреть дальше нашего.
        if (theirs !== undefined && theirs > Date.parse(moment)) continue;
        entries[key] = { ...entries[key], considered: moment };
      }
      return { ...fresh, entries };
    });
    const ownLaunches = launches.filter((launch) => !claimedElsewhere.has(launch.base.key));
    decisions = decisions.filter((decision) => !claimedElsewhere.has(decision.key));

    for (const { candidate, base, moment, catchup } of ownLaunches) {
      const result = await launch(candidate, moment, catchup);
      decisions.push({ ...base, ...result, ...(result.outcome === 'fired' ? { catchup } : {}) });
    }

    // Пауза повторяется каждой минутой: в лог демона идёт только первая.
    const previous = readTriggerState(file).log;
    const pausedBefore = new Set(
      decisions.filter((decision) => decision.reason === 'paused' && previous.findLast((entry) => entry.key === decision.key)?.reason === 'paused').map((decision) => decision.key),
    );
    if (decisions.length > 0) {
      updateTriggerState(file, (fresh) => ({ ...fresh, log: appendDecisions(fresh.log, decisions) }));
      for (const decision of decisions) {
        if (decision.reason === 'paused' && pausedBefore.has(decision.key)) continue;
        log(`расписание: ${describeDecision(decision)}`);
        if (decision.outcome !== 'fired') {
          const project = projects.find((candidate) => candidate.key === decision.projectKey);
          if (project !== undefined) notifySkipped(project, decision);
        }
      }
    }
    return decisions;
  };

  const schedule = (): void => {
    if (stopped) return;
    const now = clock();
    const delay = MINUTE_MS - (now % MINUTE_MS) + TICK_OFFSET_MS;
    timer = setTimeout(() => void run(), delay);
    timer.unref();
  };

  const run = async (): Promise<void> => {
    try {
      await tick();
    } catch (error) {
      log(`расписание: оборот не удался: ${(error as Error).message}`);
    }
    schedule();
  };

  return {
    startedAt,
    tick,
    start: () => {
      if (!stopped) return;
      stopped = false;
      try {
        setServiceHost(file, { pid: process.pid, startedAt });
      } catch (error) {
        log(`расписания: не записать состояние сервиса — ${error instanceof Error ? error.message : String(error)}`);
      }
      timer = setTimeout(() => void run(), 0);
      timer.unref();
    },
    stop: () => {
      if (!stopped) {
        try {
          setServiceHost(file, undefined);
        } catch {
          // Остановка демона не должна падать на записи состояния: отметка
          // мёртвого процесса читается как «не запущен» по проверке pid.
        }
      }
      stopped = true;
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
    },
  };
}

/**
 * Дописать решения в журнал. Пропуск по паузе повторяется каждой минутой, и
 * журнал из 200 строк иначе за три часа паузы забыл бы всё остальное: подряд
 * идущие паузы записи сворачиваются в одну строку с последним моментом и
 * мигом первой (`absorbedSince`).
 */
export function appendDecisions(log: readonly TriggerDecision[], decisions: readonly TriggerDecision[]): TriggerDecision[] {
  const next = [...log];
  for (const decision of decisions) {
    if (decision.reason === 'paused') {
      const index = next.findLastIndex((entry) => entry.key === decision.key);
      const last = index === -1 ? undefined : next[index];
      if (last?.reason === 'paused') {
        next.splice(index, 1);
        next.push({ ...decision, absorbedSince: last.absorbedSince ?? last.moment });
        continue;
      }
    }
    next.push(decision);
  }
  return next;
}
