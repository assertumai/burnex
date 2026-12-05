import { resolveConfig } from '../config/resolve.js';
import { findProjectRoot, projectKey, runPaths, shortRunId } from '../run/journal/paths.js';
import { isRunAlive, listRuns, readManifestSoft, readStatusSoft, readUsageSoft } from '../run/journal/reader.js';
import { reconcileRun } from '../run/journal/recover.js';
import { estimateMark } from '../run/budget/costSource.js';
import type { CostSource } from '../run/journal/schema.js';
import { formatMoney } from '../../../kernel/units.js';
import { BurnexError, ExitCode, type ExitCodeValue } from '../../../kernel/errors.js';
import { paintStatus, palette, type Palette } from '../../../kernel/cli/color.js';
import { formatColumns } from '../../../kernel/cli/output.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

/**
 * Перечень прогонов проекта, новейшие первыми. Читается теми же мягкими
 * читателями журнала, что обзор витрины и `burnex status`: прогон, чей
 * манифест или состояние не разбирается, остаётся строкой перечня — с
 * прочерками, а не отказом всей команды.
 */

/** Сколько прогонов печатается без `--limit`. */
export const DEFAULT_RUNS_LIMIT = 20;

/** Одна запись `burnex runs --json`. Поля, которых прочитать не удалось, — `null`. */
export interface RunListEntry {
  readonly id: string;
  readonly short_id: string;
  readonly pipeline: string | null;
  /** Значение `status` журнала: `running`, `success`, `failed`, `canceled`, `budget_exceeded`… */
  readonly status: string | null;
  /** Жив ли процесс идущего прогона; `null` у прогона, который не идёт. */
  readonly alive: boolean | null;
  /**
   * Прогон оборван: его процесс исчез, не записав исхода, и отказ записала
   * сверка (`interrupted_at` состояния). Состояние такого прогона — `failed`.
   */
  readonly interrupted: boolean;
  readonly started_at: string | null;
  readonly finished_at: string | null;
  /** У идущего прогона — от старта до сих пор. */
  readonly duration_ms: number | null;
  /** `null` — цена ни разу не сообщена, а не «потрачено ноль». */
  readonly cost_usd: number | null;
  /** Источник цены: `reported`, `catalog` (оценка по каталогу) или `mixed`. */
  readonly cost_source: CostSource | null;
  readonly tokens: number | null;
  /** Успех, в котором не исполнилась ни одна работа: все пропущены условиями. */
  readonly all_skipped: boolean;
  /** Сколько решений человека ждёт идущий прогон; у остальных — ноль. */
  readonly awaiting: number;
  /** Команда возобновления, записанная движком или сверкой; `null` — продолжать нечего. */
  readonly resume: string | null;
  readonly dir: string;
}

export interface RunList {
  readonly project: string;
  /** Сколько прогонов у проекта всего — перечень может быть урезан `--limit`. */
  readonly total: number;
  readonly runs: readonly RunListEntry[];
}

const RUN_STATUS_LABEL: Record<string, string> = {
  pending: 'ожидает',
  running: 'идёт',
  success: 'успех',
  failed: 'отказ',
  skipped: 'пропущен',
  canceled: 'отменён',
  budget_exceeded: 'бюджет исчерпан',
};

/** Длительность прогона: у идущего — до сих пор, у завершённого без отметки конца — неизвестна. */
function durationMs(startedAt: string | undefined, finishedAt: string | undefined, running: boolean, now: Date): number | null {
  if (startedAt === undefined || (!running && finishedAt === undefined)) return null;
  const from = Date.parse(startedAt);
  const to = running ? now.getTime() : Date.parse(finishedAt as string);
  return Number.isNaN(from) || Number.isNaN(to) ? null : Math.max(0, to - from);
}

export function readRunList(runsRoot: string, projectRoot: string, limit: number, now: Date = new Date()): RunList {
  const key = projectKey(projectRoot);
  const ids = listRuns(runsRoot, projectRoot);
  const runs = ids.slice(0, limit).map((id): RunListEntry => {
    const paths = runPaths(runsRoot, key, id);
    // Тот же порядок, что у `status` и обзора витрины: прогон, чей процесс
    // доказуемо мёртв, сначала получает записанный обрыв и лишь потом читается —
    // иначе перечень называл бы его идущим.
    if (readStatusSoft(paths).status?.status === 'running') reconcileRun(paths, now.getTime());
    const { manifest } = readManifestSoft(paths);
    const { status: state } = readStatusSoft(paths);
    const status = state?.status ?? manifest?.status ?? null;
    const running = status === 'running';
    // Состояние завершённого прогона уже несёт итог расхода; сводка нужна
    // лишь тому, чьё состояние не прочиталось.
    const usage = state === undefined ? readUsageSoft(paths).summary : undefined;
    const costUsd = state?.budget.cost_used_usd ?? usage?.total.cost_usd;
    return {
      id,
      short_id: shortRunId(id),
      pipeline: manifest?.pipeline ?? state?.pipeline ?? null,
      status,
      alive: running ? isRunAlive(paths, now.getTime()) : null,
      interrupted: state?.interrupted_at !== undefined,
      started_at: manifest?.started_at ?? null,
      finished_at: manifest?.finished_at ?? null,
      duration_ms: durationMs(manifest?.started_at, manifest?.finished_at ?? state?.updated_at, running, now),
      cost_usd: costUsd ?? null,
      cost_source: state?.budget.cost_source ?? null,
      tokens: state?.budget.tokens_used ?? usage?.total.billable_tokens ?? null,
      all_skipped: state?.all_skipped === true,
      awaiting: running ? (state?.awaiting ?? []).length : 0,
      resume: state?.resume?.command ?? null,
      dir: paths.dir,
    };
  });
  return { project: projectRoot, total: ids.length, runs };
}

/** Момент старта местным временем: `2026-12-04 18:54`. */
export function formatStarted(iso: string | null): string {
  if (iso === null) return '—';
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return '—';
  const pad = (value: number): string => String(value).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function statusCell(entry: RunListEntry, colors: Palette): string {
  if (entry.status === null) return 'не читается';
  // Обрыв записан сверкой — тем же словом и цветом, что у `burnex status`.
  if (entry.interrupted) return colors.red('оборван');
  // Состояние осталось `running`, а живого процесса нет, но и смерть его не
  // доказана (манифест прежней формы без pid): назвать прогон идущим нельзя.
  if (entry.status === 'running' && entry.alive === false) return colors.yellow('оборван');
  // Зелёный успех без единой исполненной работы вводил бы в заблуждение.
  if (entry.all_skipped) return colors.yellow('всё пропущено');
  // Прогон стоит на вопросе к человеку: «идёт» скрывало бы, что ход за ним.
  if (entry.status === 'running' && entry.awaiting > 0) return colors.yellow('ждёт решения');
  return paintStatus(colors, entry.status, RUN_STATUS_LABEL[entry.status] ?? entry.status);
}

/**
 * Длительность для чтения глазами — двумя старшими единицами: `1h 2m`, `3m 7s`.
 * `formatDuration()` печатает точную величину конфига и на некруглом числе
 * отдаёт одни секунды (`3747s`); округление здесь одно, до секунд, чтобы
 * разряды не складывались в `59m 60s`.
 */
export function formatSpan(ms: number): string {
  const total = Math.max(0, Math.round(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  if (hours >= 24) {
    const days = Math.floor(hours / 24);
    return hours % 24 === 0 ? `${days}d` : `${days}d ${hours % 24}h`;
  }
  if (hours > 0) return minutes === 0 ? `${hours}h` : `${hours}h ${minutes}m`;
  if (minutes > 0) return seconds === 0 ? `${minutes}m` : `${minutes}m ${seconds}s`;
  return `${seconds}s`;
}

function costCell(entry: RunListEntry): string {
  if (entry.cost_usd === null) return '—';
  return `${estimateMark(entry.cost_source ?? undefined)}${formatMoney(Math.round(entry.cost_usd * 1_000_000))}`;
}

export function runRunsCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
  colors: Palette = palette(false),
): ExitCodeValue {
  const limit = (args.flags.limit as number | undefined) ?? DEFAULT_RUNS_LIMIT;
  if (!Number.isInteger(limit) || limit < 1) {
    throw new BurnexError(`Флаг --limit требует целого положительного числа, получено ${limit}`, { at: '--limit' });
  }

  const { config } = resolveConfig({ cwd });
  const list = readRunList(config.runs.root, findProjectRoot(cwd), limit);

  if (args.flags.json === true) {
    write(JSON.stringify(list, null, 2));
    return ExitCode.ok;
  }

  if (list.runs.length === 0) {
    write('прогонов ещё не было');
    write('запустить пайплайн: burnex run');
    return ExitCode.ok;
  }

  const rows: string[][] = [['прогон', 'пайплайн', 'состояние', 'начат', 'длительность', 'цена']];
  for (const entry of list.runs) {
    rows.push([
      entry.short_id,
      entry.pipeline ?? '—',
      statusCell(entry, colors),
      formatStarted(entry.started_at),
      entry.duration_ms === null ? '—' : formatSpan(entry.duration_ms),
      costCell(entry),
    ]);
  }
  for (const line of formatColumns(rows)) write(line);

  // Новейший оборванный прогон — тот, который пользователь, вероятнее всего,
  // хочет продолжить: подсказка называет его команду возобновления.
  const interrupted = list.runs.find((entry) => entry.interrupted && entry.resume !== null);
  if (interrupted !== undefined) write(`продолжить оборванный ${interrupted.short_id}: ${interrupted.resume ?? ''}`);

  const waiting = list.runs.find((entry) => entry.status === 'running' && entry.awaiting > 0);
  if (waiting !== undefined) write(`ответить на вопрос ${waiting.short_id}: burnex decide ${waiting.short_id}`);

  if (list.total > list.runs.length) {
    write(`показано ${list.runs.length} из ${list.total} — весь перечень: burnex runs --limit ${list.total}`);
  }
  write('подробности прогона: burnex status <прогон>');
  return ExitCode.ok;
}

export const row = commandRow(
  {
    name: 'runs',
    spec: {
      description: 'перечислить прогоны проекта, новейшие первыми: состояние, начало, длительность, цена',
      summary: 'перечислить последние прогоны проекта',
      group: 'observe',
      order: 2,
      flags: {
        limit: { kind: 'number', description: `сколько прогонов показать, по умолчанию ${DEFAULT_RUNS_LIMIT}` },
        json: { kind: 'boolean', description: 'печатать перечень машинным JSON' },
      },
      examples: ['burnex runs', 'burnex runs --limit 5 --json'],
    },
    run: (args, io, env) => runRunsCommand(args, io.out, env.cwd, palette(io.color?.out)),
  },
  { inject: PIPELINE_SERVICES },
);
