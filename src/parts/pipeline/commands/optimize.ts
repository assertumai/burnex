import { basename, dirname, join } from 'node:path';

import { resolveConfig } from '../config/resolve.js';
import { DEFAULT_OPTIMIZE_HISTORY } from '../document/model.js';
import { optimizeStep } from '../optimize/analyze.js';
import { readStepRecordRaw } from '../optimize/history.js';
import { findProjectRoot, runPaths, type RunPaths } from '../run/journal/paths.js';
import { findStepDir, isRunAlive, readStatus, resolveRun } from '../run/journal/reader.js';
import { ExitCode, BurnexError, type ExitCodeValue } from '../../../kernel/errors.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

/**
 * Разбор сессии агентского шага прогона, который не исполняется (design.md изменения
 * `agent-session-optimize`, Решение 2): та же форма адреса, что у
 * `burnex logs`, и тот же код, что зовёт настройка шага `optimize:`.
 * Настройки в пайплайне прогона для команды не нужно.
 */

interface Target {
  readonly job: string;
  readonly step: string;
}

/** Предел переходов по `reused_from`: цепочка возобновлений конечна, цикл — порча журнала. */
const REUSE_DEPTH = 20;

function agentSteps(paths: RunPaths): Target[] {
  return readStatus(paths).jobs.flatMap((job) =>
    job.steps.filter((step) => step.kind === 'agent').map((step) => ({ job: job.id, step: step.id })),
  );
}

function parseTarget(target: string): Target {
  const separator = target.indexOf('/');
  if (separator === -1) {
    throw new BurnexError(`Шаг адресуется как <работа>/<шаг>, получено ${target}`, {
      hint: 'Например: implement/write-code',
    });
  }
  return { job: target.slice(0, separator), step: target.slice(separator + 1) };
}

/**
 * Каталог шага, чья сессия на самом деле исполнялась: у переиспользованного
 * шага потока нет, только запись с `reused_from`, — разбирается шаг того
 * прогона, из которого запись перенесена.
 */
function sourceOf(paths: RunPaths, target: Target): { readonly paths: RunPaths; readonly stepDir: string } {
  let current = paths;
  for (let depth = 0; depth < REUSE_DEPTH; depth += 1) {
    const stepDir = findStepDir(current, target.job, target.step);
    if (stepDir === undefined) {
      throw new BurnexError(`Шаг ${target.job}/${target.step} в прогоне ${current.runId} не найден`, { file: current.dir });
    }
    const reusedFrom = readStepRecordRaw(stepDir)?.reused_from;
    if (typeof reusedFrom !== 'string') return { paths: current, stepDir };
    current = runPaths(dirname(current.projectDir), basename(current.projectDir), reusedFrom);
  }
  throw new BurnexError(`Цепочка reused_from шага ${target.job}/${target.step} длиннее ${REUSE_DEPTH} прогонов`, {
    file: paths.dir,
  });
}

/**
 * Живой прогон не разбирается: поток шага ещё пишется, и трейс вышел бы
 * неполным. Оборванный прогон (не живой, без `finished_at`) разбирается.
 */
function refuseAlive(paths: RunPaths): void {
  if (!isRunAlive(paths)) return;
  throw new BurnexError(`Прогон ${paths.runId} ещё идёт: разбирается только прогон, который не исполняется`, {
    file: paths.dir,
    hint: 'Дождитесь конца прогона и повторите команду',
  });
}

export function runOptimizeCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
): ExitCodeValue {
  const { config } = resolveConfig({ cwd });
  const projectRoot = findProjectRoot(cwd);
  const paths = resolveRun(config.runs.root, projectRoot, args.positional[0]);
  refuseAlive(paths);

  const available = agentSteps(paths);
  const requested = args.positional[1];
  let targets = available;
  if (requested !== undefined) {
    const target = parseTarget(requested);
    if (!available.some((item) => item.job === target.job && item.step === target.step)) {
      throw new BurnexError(`${requested} — не агентский шаг прогона ${paths.runId}`, {
        hint:
          available.length === 0
            ? 'В прогоне нет агентских шагов'
            : `Агентские шаги прогона: ${available.map((item) => `${item.job}/${item.step}`).join(', ')}`,
      });
    }
    targets = [target];
  }

  if (targets.length === 0) {
    write(`В прогоне ${paths.runId} нет агентских шагов`);
    return ExitCode.ok;
  }

  // Источники — до первого разбора: отказ из-за живого прогона-источника не
  // должен оставить часть шагов разобранной.
  const sources = targets.map((target) => ({ target, source: sourceOf(paths, target) }));
  for (const { source } of sources) {
    if (source.paths.runId !== paths.runId) refuseAlive(source.paths);
  }

  let failed = false;
  for (const { target, source } of sources) {
    const outcome = optimizeStep({
      paths: source.paths,
      jobId: target.job,
      stepId: target.step,
      stepDir: source.stepDir,
      // Ручной разбор берёт фиксированное число свидетелей: настройка
      // `history` шага из замка прогона команде не указ.
      history: DEFAULT_OPTIMIZE_HISTORY,
    });
    const name = `${target.job}/${target.step}`;
    const origin = source.paths.runId === paths.runId ? '' : ` (переиспользован из прогона ${source.paths.runId})`;
    if (outcome.error !== undefined) {
      failed = true;
      write(`${name}${origin}: разбор не завершён — ${outcome.error}`);
    } else if (outcome.format === 'unsupported') {
      write(`${name}${origin}: формат потока не поддержан`);
    } else {
      write(
        `${name}${origin}: кандидатов ${outcome.candidates}, отклонено ${outcome.rejected}, ` +
          `свидетелей ${outcome.witnesses}, нераспознанных строк ${((outcome.unrecognizedShare ?? 0) * 100).toFixed(1)}%`,
      );
    }
    write(`  ${join(outcome.dir, 'report.md')}`);
  }

  return failed ? ExitCode.jobFailed : ExitCode.ok;
}

export const row = commandRow(
  {
    name: 'optimize',
    spec: {
      description: 'разобрать сессию агентского шага: кандидаты на вынос в код и в контекст',
      positional: ['run', 'job/step'],
      flags: {},
    },
    run: (args, io, env) => Promise.resolve(runOptimizeCommand(args, io.out, env.cwd)),
  },
  { inject: PIPELINE_SERVICES },
);
