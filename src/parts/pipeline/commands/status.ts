import { resolveConfig, type Config } from '../config/resolve.js';
import { describePlan, planResume, readSourceRun } from '../run/resumePlan.js';
import type { RunPaths } from '../run/journal/paths.js';
import { findProjectRoot } from '../run/journal/paths.js';
import { readManifestSoft, readStatus, resolveRun, runLiveness } from '../run/journal/reader.js';
import { reconcileRun } from '../run/journal/recover.js';
import { describeBudgetAmounts } from '../run/budget/accumulator.js';
import { estimateMark, estimateNote } from '../run/budget/costSource.js';
import type { RunStatus } from '../run/journal/schema.js';
import { shortRunId } from '../run/journal/paths.js';
import { formatDuration, formatMoney, formatTokens } from '../../../kernel/units.js';
import { ExitCode, type ExitCodeValue } from '../../../kernel/errors.js';
import { knownLanes } from '../domain/lanes/lanes.js';
import { describeRunMerges } from '../run/treeMerge.js';
import { mergedLanes, readLaneMerge, type LaneMergeRecord } from '../domain/lanes/mergeRecord.js';
import { formatColumns } from '../../../kernel/cli/output.js';
import { paintStatus, palette, type Palette } from '../../../kernel/cli/color.js';
import { BurnexError } from '../../../kernel/errors.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

const STATUS_LABEL: Record<string, string> = {
  pending: 'ожидает',
  running: 'идёт',
  success: 'успех',
  failed: 'отказ',
  skipped: 'пропущена',
  canceled: 'отменена',
  budget_exceeded: 'бюджет исчерпан',
};

/**
 * Ответ `burnex status --json`: устойчивая выжимка состояния для сценариев.
 * Полное состояние прогона лежит рядом, в `status.json` каталога `dir`.
 */
export interface StatusReport {
  readonly run_id: string;
  readonly short_id: string;
  readonly pipeline: string;
  readonly status: RunStatus['status'];
  readonly dir: string;
  /** Момент пробуждения прогона, уснувшего до сброса окна лимита; иначе `null`. */
  readonly wake_at: string | null;
  readonly awaiting: readonly { readonly job: string; readonly step: string; readonly outcomes: readonly string[] }[];
  readonly jobs: readonly {
    readonly id: string;
    readonly status: string;
    /** Причина отказа или пропуска; `null` у работы без неё. */
    readonly detail: string | null;
    readonly failed_step: { readonly id: string; readonly attempt: number; readonly reason: string } | null;
  }[];
  readonly budget: RunStatus['budget'];
  /** Команда возобновления, если прогон можно продолжить; иначе `null`. */
  readonly resume: string | null;
  /** Успех, в котором не исполнилась ни одна работа: все пропущены условиями. */
  readonly all_skipped: boolean;
}

function statusReport(status: RunStatus, dir: string): StatusReport {
  return {
    run_id: status.run_id,
    short_id: shortRunId(status.run_id),
    pipeline: status.pipeline,
    status: status.status,
    dir,
    wake_at: status.wake_at ?? null,
    awaiting: (status.awaiting ?? []).map((entry) => ({
      job: entry.job,
      step: entry.step,
      outcomes: Object.keys(entry.outcomes),
    })),
    jobs: status.jobs.map((job) => {
      const detail = job.status === 'failed' ? failureDetail(job) : (job.reason ?? '');
      return { id: job.id, status: job.status, detail: detail === '' ? null : detail, failed_step: failedStep(job) ?? null };
    }),
    budget: status.budget,
    resume: status.resume?.command ?? null,
    all_skipped: status.all_skipped === true,
  };
}

export function runStatusCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
  colors: Palette = palette(false),
  notice: (line: string) => void = write,
): ExitCodeValue {
  const { config } = resolveConfig({ cwd });
  const projectRoot = findProjectRoot(cwd);
  const flagRun = args.flags.run as string | undefined;
  const positionalRun = args.positional[0];
  if (flagRun !== undefined && positionalRun !== undefined && flagRun !== positionalRun) {
    throw new BurnexError(`Прогон назван дважды и по-разному: ${positionalRun} и --run ${flagRun}`, {
      hint: 'Назовите прогон один раз: burnex status <прогон>',
    });
  }
  const paths = resolveRun(config.runs.root, projectRoot, flagRun ?? positionalRun);
  // Прогон, чей процесс исчез, не записав исхода (SIGKILL, отключение
  // питания), получает его здесь: иначе команда называла бы «идёт» прогон,
  // которого уже некому вести.
  reconcileRun(paths, Date.now(), notice);
  const status = readStatus(paths);
  const exitCode = status.status === 'failed' ? ExitCode.jobFailed : ExitCode.ok;

  if (args.flags.json === true) {
    write(JSON.stringify(statusReport(status, paths.dir), null, 2));
    return exitCode;
  }

  const sleeping = status.status === 'running' && status.wake_at !== undefined;
  const state =
    status.interrupted_at !== undefined
      ? colors.red('оборван')
      : sleeping
        ? 'спит'
        : paintStatus(colors, status.status, label(status.status));
  write(`прогон ${shortRunId(status.run_id)}  ${status.pipeline}  ${state}`);
  write(`каталог: ${paths.dir}`);
  if (status.all_skipped === true) {
    write('ничего не исполнено: все работы пропущены условиями — проверьте if, on и входы');
  }
  if (status.interrupted_at !== undefined) {
    write('процесс прогона завершился, не записав исхода; идущие работы помечены отказом');
  }
  if (status.error !== undefined) write(`ошибка движка: ${status.error}`);
  // Состояние `running` без записи о владельце (манифест прежней формы):
  // подтвердить, что прогон идёт, нечем, и молча называть его идущим нельзя.
  if (status.status === 'running' && runLiveness(paths) === 'unknown') {
    write('процесс прогона неизвестен: манифест не называет pid, жив ли прогон, проверить нечем');
  }
  // Манифест журнала прежней версии engine не несёт вовсе — «версия движка не
  // умела писать это поле», а не «движок лежал вне дерева», и строка молчит,
  // не притворяясь одним из двух. Читается мягко: строка о движке —
  // необязательная деталь вывода, и манифест, разошедшийся по версии формата
  // или испорченный, не вправе отнимать у читателя весь остальной ответ,
  // который целиком берётся из `status.json`.
  const engine = readManifestSoft(paths).manifest?.engine;
  if (engine !== undefined) {
    write(
      `движок: ${engine.root} → ${engine.entry}${engine.pinned ? ' (снимок)' : ''}`,
    );
  }
  if (sleeping) write(`проснётся: ${status.wake_at}`);

  // Ожидание решения — тем же местом, где печатается пробуждение спящего
  // прогона: и то и другое читается из непустого поля состояния, а не из
  // нового значения статуса (design.md изменения `user-decision-steps`,
  // решение 2).
  for (const entry of status.awaiting ?? []) {
    const outcomes = Object.keys(entry.outcomes).join(', ');
    write(`ждёт решения: ${entry.job}/${entry.step} — исходы: ${outcomes}${entry.deadline === undefined ? '' : `, срок: ${entry.deadline}`}`);
  }
  if ((status.awaiting ?? []).length > 0) {
    write(`посмотреть вопрос и материалы: burnex decide ${shortRunId(paths.runId)}; ответить: burnex decide ${shortRunId(paths.runId)} <исход>`);
  }

  const rows: string[][] = [];
  for (const job of status.jobs) {
    const detail = job.status === 'failed' ? failureDetail(job) : (job.reason ?? '');
    // Работа с попытками: сколько их ушло, иначе шаг последней попытки читался
    // бы как единственный.
    const tries = job.attempts === undefined ? '' : ` (попыток работы: ${job.attempts})`;
    rows.push([
      `  ${job.id}`,
      paintStatus(colors, job.status, label(job.status)),
      tries === '' ? detail : `${detail}${tries}`.trimStart(),
    ]);
  }
  for (const line of formatColumns(rows)) write(line);
  for (const line of describeRunMerges(paths, status)) write(line);

  // Запись работы-участника описывает её последний проход; сколько проходов
  // прошёл цикл и чем кончил, видно только здесь.
  for (const loop of status.loops ?? []) {
    const verdict = loop.verdict === undefined ? '' : `${loop.verdict}, `;
    const cause = loop.cause === undefined ? '' : ` [${loop.cause}]`;
    write(
      `цикл ${loop.id}: ${verdict}проход ${loop.iterations} из ${loop.max_iterations}, ${label(loop.status)}${cause}${loop.reason === undefined ? '' : ` — ${loop.reason}`}`,
    );
  }

  const budget = status.budget;
  const used = formatTokens(budget.tokens_used);
  const limit = budget.tokens_limit === undefined ? '—' : formatTokens(budget.tokens_limit);
  const costUsed = `${estimateMark(budget.cost_source)}${formatMoney(Math.round((budget.cost_used_usd ?? 0) * 1_000_000))}`;
  const costLimit =
    budget.cost_limit_usd === undefined ? '—' : formatMoney(Math.round(budget.cost_limit_usd * 1_000_000));
  write(
    `расход: ${used} из ${limit} токенов, ${costUsed} из ${costLimit}, ${formatDuration(budget.wallclock_ms)}`,
  );
  if (budget.cost_catalog_as_of !== undefined) write(estimateNote(budget.cost_catalog_as_of));
  if (budget.cost_unreported_attempts !== undefined && budget.cost_unreported_attempts > 0) {
    write(`цена неполна: ${budget.cost_unreported_attempts} попыток без сообщённой цены`);
  }

  // Причина остановки по бюджету читается из состояния, а не собирается
  // разбором статусов работ: шаг, перешедший потолок, мог отчитаться успехом,
  // и тогда среди работ её попросту нет (run-journal, «Причина остановки
  // читается из состояния»).
  if (budget.exceeded !== undefined) {
    write(`потолок перейдён: ${describeExceededState(budget.exceeded)}`);
  }

  // Исход сведения читается из каталога прогона, а не из git log: это и
  // требует спека — «остановлен по бюджету, дорожки сведены» и «остановлен
  // по бюджету, сведение не выполнено» различимы этим выводом одним.
  //
  // Перечень — известные прогону дорожки вместе с теми, на которые запись
  // исхода есть: запись пишет посторонний процесс (`merge-lanes`), и умолчать
  // о записанном исходе оттого, что состояние про дорожку не знает, значило бы
  // потерять ровно тот факт, ради которого запись заведена.
  const lanes = [...new Set([...knownLanes(status.jobs), ...mergedLanes(paths.dir)])].sort();
  for (const lane of lanes) {
    write(`дорожка ${lane}: ${describeLaneMerge(readLaneMerge(paths.dir, lane))}`);
  }

  if (status.resume !== undefined) {
    write(`продолжить: ${status.resume.command}`);
  }

  // Объяснение инвалидации: почему каждый шаг будет переиспользован или нет.
  // Тот же объект, что ляжет в основание решения при возобновлении, — иначе
  // объяснение и поведение однажды разойдутся.
  if (args.flags.explain === true) {
    write('');
    write('при возобновлении:');
    for (const line of explainInvalidation(paths, config, cwd)) write(`  ${line}`);
  }

  return exitCode;
}

export const row = commandRow(
  {
    name: 'status',
    spec: {
      description: 'показать состояние прогона',
      positional: ['run'],
      requiredPositional: 0,
      flags: {
        run: { kind: 'string', description: 'идентификатор прогона, по умолчанию последний — то же, что позиционный аргумент' },
        explain: {
          kind: 'boolean',
          description: 'объяснить по каждому шагу, будет ли он переиспользован при возобновлении',
        },
        json: {
          kind: 'boolean',
          description: 'печатать состояние машинным JSON: прогон, работы с причинами отказа, расход, команда возобновления',
        },
      },
      group: 'observe',
      order: 1,
      examples: ['burnex status', 'burnex status 3f9a1c --explain', 'burnex status --json'],
    },
    run: (args, io, env) => runStatusCommand(args, io.out, env.cwd, palette(io.color?.out), io.err),
  },
  { inject: PIPELINE_SERVICES },
);

function explainInvalidation(
  paths: RunPaths,
  config: Config,
  cwd: string,
): string[] {
  const source = readSourceRun(paths);
  // Тот же код, что и у `resume --dry-run`: объяснение и решение не должны
  // расходиться.
  const { plan } = planResume({ cwd, config, source });
  return describePlan(plan);
}

function label(status: string): string {
  return STATUS_LABEL[status] ?? status;
}

/**
 * Перейдённый потолок из состояния прогона: область, величины в единицах
 * своего измерения и адрес шага, на котором он сработал. Величины печатаются
 * тем же кодом, что и в журнале (`describeBudgetAmounts`): микродоллары,
 * миллисекунды и проценты, напечатанные как есть, читались бы как токены.
 */
function describeExceededState(exceeded: NonNullable<RunStatus['budget']['exceeded']>): string {
  const amounts =
    exceeded.dimension === undefined
      ? `израсходовано ${exceeded.used} при потолке ${exceeded.limit}`
      : describeBudgetAmounts(exceeded.dimension, exceeded.used, exceeded.limit);
  return `${exceeded.scope}: ${amounts} (${exceeded.job}/${exceeded.step})`;
}

/** Коммиты сведения дорожки, текстом: `репозиторий: sha`, через запятую. */
function describeCommits(commits: Readonly<Record<string, string>> | undefined): string {
  const entries = Object.entries(commits ?? {});
  if (entries.length === 0) return '';
  return ` (коммиты: ${entries.map(([repo, sha]) => `${repo}: ${sha}`).join(', ')})`;
}

/**
 * Исход сведения дорожки для `burnex status` — та же запись, которую пишет
 * `burnex merge-lanes` (`src/parts/pipeline/domain/lanes/mergeRecord.ts`). Дорожка без
 * записи называется дорожкой, сведение которой не выполнялось: молчание об
 * этом читалось бы как «неизвестно», а не как факт прогона.
 */
function describeLaneMerge(record: LaneMergeRecord | undefined): string {
  if (record === undefined) return 'сведение не выполнялось';
  switch (record.kind) {
    case 'merged':
      return `сведена, пункт «${record.slug}»${describeCommits(record.commits)}`;
    case 'already_merged':
      return `уже сведена ранее${record.slug === undefined ? '' : `, пункт «${record.slug}»`}`;
    case 'empty':
      return 'пропущена — слот не заполнен';
    case 'no_item':
      return 'пропущена — пункт очереди ей не доставался';
    case 'check_failed':
      return `не сведена, откачена${record.reason === undefined ? '' : `: ${record.reason}`}`;
    case 'not_reached':
      return `не сведена, не пробована${record.reason === undefined ? '' : `: ${record.reason}`}`;
    default:
      return `не сведена${record.reason === undefined ? '' : `: ${record.reason}`}`;
  }
}

/** Отказавший шаг работы: его последняя попытка и её причина. Нет — работа отказала не шагом. */
export function failedStep(
  job: RunStatus['jobs'][number],
): { readonly id: string; readonly attempt: number; readonly reason: string } | undefined {
  const failed = job.steps.find((step) => step.status === 'failed');
  if (failed === undefined) return undefined;
  const attempt = failed.attempts.at(-1);
  return { id: failed.id, attempt: attempt?.attempt ?? 1, reason: attempt?.reason ?? failed.reason ?? '' };
}

function failureDetail(job: RunStatus['jobs'][number]): string {
  const failed = failedStep(job);
  if (failed !== undefined) {
    return `шаг ${failed.id}, попытка ${failed.attempt}${failed.reason === '' ? '' : `: ${failed.reason}`}`;
  }
  if (job.last_check !== undefined) {
    const names = job.last_check
      .filter((item) => !item.passed && item.hard)
      .map((item) => item.predicate)
      .join(', ');
    if (names !== '') return `check не пройден: ${names}`;
  }
  return job.reason ?? '';
}
