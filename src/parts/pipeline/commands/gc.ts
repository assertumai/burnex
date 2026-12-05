import { resolveConfig } from '../config/resolve.js';
import { findProjectRoot, projectKey, shortRunId } from '../run/journal/paths.js';
import {
  backfillUsageStore,
  readUsageStore,
  removeUsageRecords,
  selectUsageRecords,
  usageRecordAddress,
  type UsageRecordSelectTraits,
} from '../run/journal/usageStore.js';
import { cleanupRun, listCandidates, selectOlderThan } from '../run/cleanup.js';
import { isRunGuarded } from '../run/journal/reader.js';
import { reconcileRun } from '../run/journal/recover.js';
import { formatBytes, parseDuration } from '../../../kernel/units.js';
import { ExitCode, BurnexError, type ExitCodeValue } from '../../../kernel/errors.js';
import { formatColumns } from '../../../kernel/cli/output.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

/**
 * `burnex gc` — две отдельные цели, которых один вызов не смешивает
 * (design.md изменения run-stats-retention, Решение 14): без `--stats` цель —
 * каталоги прогонов (`--older-than` снимает их, как и раньше); со `--stats` —
 * записи хранилища расхода, а файлов вызов не трогает вовсе.
 */

const HINT_REMOVE_FILES = 'удаление файлов: burnex gc --older-than <длительность>, например 30d';
const HINT_REMOVE_STATS =
  'снятие записей: burnex gc --stats --older-than <срок> | --stats --failed | --stats --project <ключ> (весь проект)';

function statsTraitsOf(args: ParsedArgs): UsageRecordSelectTraits {
  const olderThan = args.flags['older-than'] as string | undefined;
  return {
    ...(args.flags['failed'] === true ? { failed: true } : {}),
    ...(olderThan === undefined ? {} : { olderThanMs: parseDuration(olderThan, '--older-than') }),
  };
}

function hasTrait(traits: UsageRecordSelectTraits): boolean {
  return traits.failed === true || traits.olderThanMs !== undefined;
}

/**
 * Цель «записи хранилища расхода»: файлов прогонов вызов не касается.
 *
 * Область — тот же проект, что и у цели «файлы»: `listCandidates` отбирает
 * каталоги проекта рабочего каталога, и `burnex gc --stats --older-than 1y`,
 * набранная внутри проекта, обязана снимать записи этого же проекта, а не всей
 * установки. Чужой проект адресуется явно — `--project <ключ>`, тем ключом,
 * который называет отчёт; названный явно, он и сам признак отбора: без срока и
 * исхода снимает свою область целиком.
 */
function runGcStats(
  runsRoot: string,
  projectRoot: string,
  args: ParsedArgs,
  write: (line: string) => void,
): ExitCodeValue {
  backfillUsageStore(runsRoot);
  const named = args.flags['project'] as string | undefined;
  const project = named ?? projectKey(projectRoot);
  const traits = statsTraitsOf(args);

  if (!hasTrait(traits) && named === undefined) {
    // Без единого признака отбор не отбирает ничего (design.md, Решение 14) —
    // отчёт называет все записи кандидатами, а не отбор пустого множества.
    const { records, corrupted } = readUsageStore(runsRoot);
    const candidates = [...records.values()].filter((record) => record.project.key === project);

    if (candidates.length === 0) {
      write('записей хранилища расхода ещё нет, снимать нечего');
      return ExitCode.ok;
    }

    const rows = candidates.map((record) => [
      `  ${record.project.key}/${shortRunId(record.run_id)}`,
      record.finished_at ?? record.started_at,
      record.status,
    ]);
    for (const line of formatColumns(rows)) write(line);
    write(
      `записей: ${candidates.length}` + (corrupted > 0 ? `, испорченных строк: ${corrupted}` : ''),
    );
    write(HINT_REMOVE_STATS);
    return ExitCode.ok;
  }

  const selected = selectUsageRecords(runsRoot, traits, { project });
  if (selected.length === 0) {
    write('нет записей, подходящих под признак отбора');
    return ExitCode.ok;
  }

  const removed = removeUsageRecords(runsRoot, selected.map((entry) => entry.address));
  for (const entry of selected) write(`снята запись: ${usageRecordAddress(entry.record)}`);
  write(`снято записей: ${removed}`);
  return ExitCode.ok;
}

/**
 * `burnex gc` без stdin: без `--older-than` — только отчёт, ничего не
 * удаляется; с ним — удаляет прогоны старше порога. Никакого диалога.
 */
export function runGcCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
): ExitCodeValue {
  const { config } = resolveConfig({ cwd });
  const projectRoot = findProjectRoot(cwd);
  const runsRoot = config.runs.root;

  const statsTarget = args.flags['stats'] === true;
  const failedFlag = args.flags['failed'] === true;
  const projectFlag = args.flags['project'] as string | undefined;

  // `--failed`/`--project` снимают записи, а не файлы: без `--stats` цель
  // вызова — файлы, и эти признаки для неё не определены. Разрешить это
  // молча значило бы иногда снимать не то, что человек имел в виду; отказ
  // называет, какая из двух целей эти признаки понимает.
  if (!statsTarget && (failedFlag || projectFlag !== undefined)) {
    throw new BurnexError(
      '--failed и --project снимают записи хранилища расхода и действуют только вместе с --stats',
      { hint: 'За один вызов gc снимает либо файлы (--older-than), либо записи (--stats) — не то и другое сразу' },
    );
  }

  if (statsTarget) return runGcStats(runsRoot, projectRoot, args, write);

  const candidates = listCandidates(runsRoot, projectRoot);
  const olderThan = args.flags['older-than'] as string | undefined;
  // Прогон, чей процесс исчез, не записав исхода, получает его здесь — после
  // отбора: возраст такого прогона уже посчитан от его начала. Прогон с живым
  // владельцем (или с владельцем, смерть которого не доказана) уборке не
  // подлежит, сколько бы он ни шёл: снять каталоги из-под идущего прогона —
  // потеря работы, а не уборка.
  for (const candidate of candidates) reconcileRun(candidate.paths, Date.now(), write);
  const guarded = new Set(
    candidates.filter((candidate) => isRunGuarded(candidate.paths)).map((candidate) => candidate.runId),
  );

  if (olderThan === undefined) {
    backfillUsageStore(runsRoot);
    const key = projectKey(projectRoot);
    const { records, corrupted } = readUsageStore(runsRoot);
    const recordCount = [...records.values()].filter((record) => record.project.key === key).length;

    if (candidates.length === 0 && recordCount === 0) {
      write('прогонов ещё не было, убирать нечего');
      return ExitCode.ok;
    }

    if (candidates.length > 0) {
      const rows = candidates.map((candidate) => [
        `  ${shortRunId(candidate.runId)}`,
        candidate.endedAt,
        formatBytes(candidate.sizeBytes),
        ...(guarded.has(candidate.runId) ? ['идёт — уборке не подлежит'] : []),
      ]);
      for (const line of formatColumns(rows)) write(line);

      const total = candidates.reduce((sum, candidate) => sum + candidate.sizeBytes, 0);
      write(`итого: ${formatBytes(total)}, прогонов ${candidates.length}`);
    } else {
      write('каталогов прогонов нет');
    }

    write(`записей хранилища расхода: ${recordCount}` + (corrupted > 0 ? `, испорченных строк: ${corrupted}` : ''));
    write(HINT_REMOVE_FILES);
    write(HINT_REMOVE_STATS);
    return ExitCode.ok;
  }

  if (candidates.length === 0) {
    write('прогонов ещё не было, убирать нечего');
    return ExitCode.ok;
  }

  const thresholdMs = parseDuration(olderThan, '--older-than');
  const selected = selectOlderThan(candidates, thresholdMs);

  if (selected.length === 0) {
    write('нет прогонов старше указанного порога');
    return ExitCode.ok;
  }

  let freed = 0;
  let removed = 0;
  for (const candidate of selected) {
    if (guarded.has(candidate.runId)) {
      write(`пропущен: ${shortRunId(candidate.runId)} — прогон ещё идёт`);
      continue;
    }
    const result = cleanupRun(candidate.paths);
    freed += candidate.sizeBytes;
    removed += 1;
    write(`удалён: ${shortRunId(candidate.runId)} (${formatBytes(candidate.sizeBytes)})`);
    for (const item of result.unresolvedWorktrees) {
      write(`  не снята запись рабочего дерева: ${item}`);
    }
    for (const item of result.preservedWorkspaces) {
      write(`  каталог сохранён ради продолжения прогоном ${shortRunId(item.adoptedBy)}: ${item.path}`);
    }
  }
  write(
    `освобождено: ${formatBytes(freed)}, прогонов ${removed}` +
      (removed === selected.length ? '' : `, пропущено идущих: ${selected.length - removed}`),
  );
  return ExitCode.ok;
}

export const row = commandRow(
  {
    name: 'gc',
    spec: {
      description:
        'уборка: две отдельные цели — файлы прогонов (умолчание) и записи хранилища расхода (--stats); без ключей только отчёт',
      flags: {
        'older-than': {
          kind: 'string',
          description: 'удалить прогоны (или, вместе с --stats, записи) старше этой длительности, например 30d',
        },
        stats: {
          kind: 'boolean',
          description: 'снять записи хранилища расхода вместо файлов прогонов; --failed и --project действуют только с ним',
        },
        failed: {
          kind: 'boolean',
          description: 'отбирать отказавшие прогоны — только вместе с --stats',
        },
        project: {
          kind: 'string',
          description: 'ограничить отбор ключом проекта — только вместе с --stats',
        },
      },
      group: 'project',
      order: 8,
      summary: 'уборка прогонов и записей расхода; без флагов — только отчёт',
      examples: ['burnex gc', 'burnex gc --older-than 30d'],
    },
    run: (args, io, env) => runGcCommand(args, io.out, env.cwd),
  },
  { inject: PIPELINE_SERVICES },
);
