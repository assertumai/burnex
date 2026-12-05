import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';

import { parse as parseYaml } from 'yaml';

import { runPaths, type RunPaths } from '../run/journal/paths.js';
import { findStepDir, isRunAlive, listRunsByKey } from '../run/journal/reader.js';
import { buildStepTrace, type Trace, type TraceOptions } from './trace.js';

/**
 * Свидетели: трейсы того же шага из прошлых прогонов (design.md изменения
 * `agent-session-optimize`, Решение 6). По одной сессии устойчивый повтор не
 * отличить от случайности. Прошлые прогоны только читаются.
 */

export interface Witness {
  readonly runId: string;
  readonly trace: Trace;
  /** Запись шага в `pipeline.lock.yml` прогона совпадает с текущей. */
  readonly sameDefinition: boolean;
}

export interface WitnessQuery {
  readonly paths: RunPaths;
  readonly jobId: string;
  readonly stepId: string;
  /** Сколько прошлых прогонов взять; переиспользованные шаги в счёт не идут. */
  readonly limit: number;
  /** Момент (мс эпохи), после которого сбор прекращается: разбор не должен держать шаг. */
  readonly deadline?: number;
}

export interface WitnessResult {
  readonly witnesses: readonly Witness[];
  /** Сбор остановлен потолком времени раньше, чем набрано `limit`. */
  readonly truncated: boolean;
}

function readJsonRecord(path: string): Record<string, unknown> | undefined {
  try {
    const value: unknown = JSON.parse(readFileSync(path, 'utf8'));
    return typeof value === 'object' && value !== null && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : undefined;
  } catch {
    return undefined;
  }
}

/** Манифест прогона сырым чтением: журнал прежней формы строгую схему не проходит, а нужны два поля. */
export function readRunManifestRaw(paths: RunPaths): Record<string, unknown> | undefined {
  return readJsonRecord(paths.manifest);
}

/** `step.json` каталога шага; `undefined` — шаг не завершён или запись не читается. */
export function readStepRecordRaw(stepDir: string): Record<string, unknown> | undefined {
  return readJsonRecord(join(stepDir, 'step.json'));
}

/** Запись шага в замке прогона — как записана, без разбора в модель. */
export function lockStepEntry(
  lockPath: string,
  jobId: string,
  stepId: string,
): Record<string, unknown> | undefined {
  let document: unknown;
  try {
    document = parseYaml(readFileSync(lockPath, 'utf8'));
  } catch {
    return undefined;
  }
  const jobs = (document as { jobs?: unknown } | null)?.jobs;
  if (!Array.isArray(jobs)) return undefined;
  const job = jobs.find((entry) => (entry as { id?: unknown } | null)?.id === jobId) as
    | { steps?: unknown }
    | undefined;
  if (!Array.isArray(job?.steps)) return undefined;
  return job.steps.find((entry) => (entry as { id?: unknown } | null)?.id === stepId) as
    | Record<string, unknown>
    | undefined;
}

/**
 * Хеш определения шага для сравнения прогонов. Считается при разборе и в
 * замок не пишется. Справочные поля (`profile`) и сама настройка `optimize`
 * сняты: включение разбора не делает прошлые прогоны «другим определением».
 */
export function stepEntryHash(entry: Record<string, unknown> | undefined): string | undefined {
  if (entry === undefined) return undefined;
  const { optimize: _optimize, profile: _profile, ...definition } = entry;
  return createHash('sha256').update(JSON.stringify(definition)).digest('hex').slice(0, 16);
}

/**
 * Корни нормализации путей шага: рабочее дерево работы и прогона внутри
 * каталога прогона и корень проекта из манифеста.
 */
export function traceOptionsFor(paths: RunPaths, jobId: string): TraceOptions {
  const projectRoot = readRunManifestRaw(paths)?.project_root;
  return {
    roots: [
      join(paths.workspace, 'jobs', jobId),
      paths.workspace,
      ...(typeof projectRoot === 'string' ? [projectRoot] : []),
    ],
    runDir: paths.dir,
  };
}

function pipelineIdentity(manifest: Record<string, unknown> | undefined): string | undefined {
  if (typeof manifest?.pipeline !== 'string') return undefined;
  return `${manifest.pipeline}\0${typeof manifest.pipeline_file === 'string' ? manifest.pipeline_file : ''}`;
}

export function collectWitnesses(query: WitnessQuery): WitnessResult {
  const { paths, jobId, stepId } = query;
  if (query.limit <= 0) return { witnesses: [], truncated: false };

  const identity = pipelineIdentity(readRunManifestRaw(paths));
  const currentHash = stepEntryHash(lockStepEntry(paths.lock, jobId, stepId));
  const runsRoot = dirname(paths.projectDir);
  const key = basename(paths.projectDir);

  const witnesses: Witness[] = [];
  // Идентификатор прогона начинается моментом старта: «прошлые» — те, что меньше.
  for (const runId of listRunsByKey(runsRoot, key).filter((id) => id < paths.runId)) {
    if (witnesses.length >= query.limit) break;
    if (query.deadline !== undefined && Date.now() > query.deadline) return { witnesses, truncated: true };

    const past = runPaths(runsRoot, key, runId);
    if (identity === undefined || pipelineIdentity(readRunManifestRaw(past)) !== identity) continue;
    // Живой прогон ещё пишет поток шага: трейс вышел бы неполным. В `limit` он
    // не засчитывается; оборванный прогон (не живой, без `finished_at`) берётся.
    if (isRunAlive(past)) continue;

    const stepDir = findStepDir(past, jobId, stepId);
    if (stepDir === undefined) continue;
    const record = readStepRecordRaw(stepDir);
    // Переиспользованный шаг своей сессии не имеет: пропускается и в `limit` не засчитывается.
    if (record === undefined || record.kind !== 'agent' || record.reused_from !== undefined) continue;
    if (!existsSync(join(stepDir, 'stdout.log'))) continue;

    const pastHash = stepEntryHash(lockStepEntry(past.lock, jobId, stepId));
    witnesses.push({
      runId,
      trace: buildStepTrace(stepDir, traceOptionsFor(past, jobId)),
      sameDefinition: currentHash !== undefined && pastHash === currentHash,
    });
  }
  return { witnesses, truncated: false };
}
