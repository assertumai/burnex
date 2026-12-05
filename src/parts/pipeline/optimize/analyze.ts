import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';

import { parseStepDirName, type RunPaths } from '../run/journal/paths.js';
import {
  collectWitnesses,
  lockStepEntry,
  readStepRecordRaw,
  traceOptionsFor,
  type Witness,
} from './history.js';
import { renderReport } from './report.js';
import { CANDIDATES_VERSION, deriveCandidates, type RuleResult } from './rules.js';
import { buildStepTrace, type Trace } from './trace.js';

/**
 * Разбор сессии агентского шага: трейс → свидетели → кандидаты → отчёт
 * (design.md изменения `agent-session-optimize`, Решение 2). Один код на оба
 * способа вызова — настройку шага `optimize:` и команду `burnex optimize`.
 *
 * Пишет только в `optimize/` разбираемого шага и не бросает: отказ разбора
 * не вправе изменить исход шага, поэтому ошибка уходит в `report.md`.
 */

export const OPTIMIZE_DIR = 'optimize';

/** Потолок времени сбора свидетелей: разбор синхронен и держит шаг. */
const HISTORY_BUDGET_MS = 30_000;

export interface OptimizeInput {
  readonly paths: RunPaths;
  readonly jobId: string;
  readonly stepId: string;
  /** Каталог шага — тот, что вернул поиск каталога шага (последний проход). */
  readonly stepDir: string;
  readonly history: number;
  /** Сессия шага, если запись шага ещё не на диске (вызов из исполнения). */
  readonly sessionId?: string | undefined;
  /**
   * Шаг продолжает сессию оборванного шага прошлого прогона. Исполнение
   * называет это само: запись шага с `continued_from` на момент разбора ещё
   * не на диске.
   */
  readonly continued?: boolean | undefined;
}

export interface OptimizeOutcome {
  /** Каталог `optimize/` шага. */
  readonly dir: string;
  readonly format: Trace['format'] | undefined;
  readonly candidates: number;
  readonly rejected: number;
  readonly unrecognizedShare: number | undefined;
  readonly witnesses: number;
  readonly error?: string;
}

/**
 * Продолжает ли шаг общую или чужую сессию: та же сессия у другой работы
 * либо у более раннего шага своей работы, или запись о продолжении сессии
 * другого прогона.
 */
function continuesSession(input: OptimizeInput): boolean {
  if (input.continued === true) return true;
  const own = readStepRecordRaw(input.stepDir);
  if (typeof own?.continued_from === 'string') return true;
  const sessionId = input.sessionId ?? (typeof own?.session === 'string' ? own.session : undefined);
  if (sessionId === undefined) return false;
  const ownIndex = parseStepDirName(basename(input.stepDir))?.index ?? Number.POSITIVE_INFINITY;

  let status: unknown;
  try {
    status = JSON.parse(readFileSync(input.paths.status, 'utf8'));
  } catch {
    return false;
  }
  const jobs = (status as { jobs?: unknown } | null)?.jobs;
  if (!Array.isArray(jobs)) return false;
  for (const job of jobs as { id?: unknown; steps?: unknown }[]) {
    if (!Array.isArray(job.steps)) continue;
    for (const step of job.steps as { id?: unknown; index?: unknown; session?: unknown }[]) {
      if (step.session !== sessionId) continue;
      if (job.id !== input.jobId) return true;
      if (step.id !== input.stepId && typeof step.index === 'number' && step.index < ownIndex) return true;
    }
  }
  return false;
}

function writeJson(path: string, value: unknown): void {
  writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`, { mode: 0o600 });
}

export function optimizeStep(input: OptimizeInput): OptimizeOutcome {
  const dir = join(input.stepDir, OPTIMIZE_DIR);
  const base = { runId: input.paths.runId, jobId: input.jobId, stepId: input.stepId };
  let trace: Trace | undefined;
  let witnesses: readonly Witness[] = [];
  let result: RuleResult | undefined;

  try {
    // Повторный разбор заменяет прежний целиком.
    rmSync(dir, { recursive: true, force: true });
    mkdirSync(dir, { recursive: true });

    trace = buildStepTrace(input.stepDir, traceOptionsFor(input.paths, input.jobId));
    writeJson(join(dir, 'trace.json'), trace);

    const notes: string[] = [];
    if (trace.format !== 'unsupported') {
      const collected = collectWitnesses({
        paths: input.paths,
        jobId: input.jobId,
        stepId: input.stepId,
        limit: input.history,
        deadline: Date.now() + HISTORY_BUDGET_MS,
      });
      witnesses = collected.witnesses;
      if (collected.truncated) {
        notes.push(`Сбор свидетелей остановлен потолком времени: взято ${witnesses.length} из ${input.history}.`);
      }
      const lockEntry = lockStepEntry(input.paths.lock, input.jobId, input.stepId);
      if (lockEntry === undefined) {
        notes.push('Запись шага в `pipeline.lock.yml` не прочитана: объявленные инструменты не сверялись.');
      }
      result = deriveCandidates({
        runId: input.paths.runId,
        trace,
        witnesses,
        lockEntry,
        sessionShared: continuesSession(input),
      });
    }

    writeJson(join(dir, 'candidates.json'), {
      version: CANDIDATES_VERSION,
      run: input.paths.runId,
      job: input.jobId,
      step: input.stepId,
      format: trace.format,
      coverage: trace.coverage,
      witnesses: witnesses.map((witness) => ({
        run: witness.runId,
        same_definition: witness.sameDefinition,
        calls: witness.trace.calls.length,
      })),
      candidates: result?.candidates ?? [],
      rejected_candidates: result?.rejected_candidates ?? [],
      possible_programs: result?.possible_programs ?? [],
    });
    writeFileSync(join(dir, 'report.md'), renderReport({ ...base, trace, result, witnesses, notes }), { mode: 0o600 });

    return {
      dir,
      format: trace.format,
      candidates: result?.candidates.length ?? 0,
      rejected: result?.rejected_candidates.length ?? 0,
      unrecognizedShare: trace.coverage.unrecognizedShare,
      witnesses: witnesses.length,
    };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    try {
      mkdirSync(dir, { recursive: true });
      writeFileSync(
        join(dir, 'report.md'),
        renderReport({ ...base, trace, witnesses, errors: [`Разбор не завершён: ${message}`] }),
        { mode: 0o600 },
      );
    } catch {
      // Отчёт записать некуда — исход шага от этого не зависит.
    }
    return {
      dir,
      format: trace?.format,
      candidates: 0,
      rejected: 0,
      unrecognizedShare: trace?.coverage.unrecognizedShare,
      witnesses: witnesses.length,
      error: message,
    };
  }
}
