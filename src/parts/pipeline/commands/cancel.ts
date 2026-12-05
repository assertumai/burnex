import { resolveConfig, type Config } from '../config/resolve.js';
import { findProjectRoot, shortRunId, type RunPaths } from '../run/journal/paths.js';
import { readStatusSoft, resolveRun } from '../run/journal/reader.js';
import { cancelRun, DEFAULT_CANCEL_WAIT_MS, type CancelResult } from '../run/cancel.js';
import { BurnexError, ExitCode, type ExitCodeValue } from '../../../kernel/errors.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';
import type { PipelineCommandEnv } from '../contract.js';

/**
 * `burnex cancel <run>` — остановить идущий прогон не из его терминала.
 * Отменяет сам прогон, получив тот же сигнал, что дал бы Ctrl-C
 * (`run/cancel.ts`); команда только находит владельца, посылает сигнал и ждёт
 * записанного исхода.
 */

/** Ответ `burnex cancel --json`. */
export interface CancelReport {
  readonly run_id: string;
  readonly short_id: string;
  /**
   * `canceled` — прогон остановлен и записал исход; `pending` — сигнал послан,
   * исход ещё не записан; `finished` — прогон уже был закончен; `interrupted`
   * — владелец был мёртв, прогон сверен как оборванный; `foreign` — процесс
   * чужого пользователя; `unverified` — владелец не подтверждён записью
   * манифеста.
   */
  readonly result: 'canceled' | CancelResult['kind'];
  /** Состояние прогона после команды; `null` — не читается. */
  readonly status: string | null;
  readonly pid: number | null;
  readonly dir: string;
}

/** Конфигурация — из окружения команды, см. комментарий у `runRunCommand`. */
export async function runCancelCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
  resolvedConfig?: Config,
): Promise<ExitCodeValue> {
  const config = resolvedConfig ?? resolveConfig({ cwd }).config;
  const paths = resolveRun(config.runs.root, findProjectRoot(cwd), args.positional[0]);
  const id = shortRunId(paths.runId);
  const json = args.flags.json === true;

  const timeout = args.flags.timeout;
  if (timeout !== undefined && (typeof timeout !== 'number' || !Number.isFinite(timeout) || timeout < 0)) {
    throw new BurnexError(`Флаг --timeout требует неотрицательного числа секунд, получено ${String(timeout)}`, {
      at: '--timeout',
    });
  }

  if (!json) write(`прогон ${id}: посылаю сигнал остановки…`);
  const result = await cancelRun(paths, {
    force: args.flags.force === true,
    waitMs: timeout === undefined ? DEFAULT_CANCEL_WAIT_MS : timeout * 1000,
    ...(json ? {} : { onProgress: write }),
  });

  const report = cancelReport(paths, result);
  if (json) write(JSON.stringify(report, null, 2));
  else for (const line of describeCancel(id, result, report)) write(line);
  return cancelExitCode(result);
}

export function cancelReport(paths: RunPaths, result: CancelResult): CancelReport {
  const status = readStatusSoft(paths).status?.status ?? null;
  return {
    run_id: paths.runId,
    short_id: shortRunId(paths.runId),
    result: result.kind === 'stopped' && result.status === 'canceled' ? 'canceled' : result.kind,
    status,
    pid: 'pid' in result && result.pid !== undefined ? result.pid : null,
    dir: paths.dir,
  };
}

/**
 * Код выхода: `0` — прогон остановлен (отменён, закончился сам за время
 * ожидания или был оборван и сверен); `1` — сигнал послан, но исход не
 * записан, либо прогон уже был закончен; `2` — сигнал послать нельзя.
 */
export function cancelExitCode(result: CancelResult): ExitCodeValue {
  switch (result.kind) {
    case 'stopped':
    case 'interrupted':
      return ExitCode.ok;
    case 'pending':
    case 'finished':
      return ExitCode.jobFailed;
    case 'foreign':
    case 'unverified':
    case 'unsupported':
      return ExitCode.configError;
  }
}

function describeCancel(id: string, result: CancelResult, report: CancelReport): string[] {
  switch (result.kind) {
    case 'stopped':
      return result.status === 'canceled'
        ? [`прогон ${id}: canceled — шаги и сервисы остановлены`, `журнал: ${report.dir}`]
        : [`прогон ${id}: ${result.status} — прогон закончился до отмены`, `журнал: ${report.dir}`];
    case 'pending':
      return [
        `прогон ${id}: сигнал отправлен процессу ${result.pid}, но исход ещё не записан`,
        `  Подождите и проверьте: burnex status ${id}; не ждать шагов: burnex cancel ${id} --force`,
      ];
    case 'finished':
      return [`прогон ${id} уже закончен (${result.status ?? 'состояние не читается'}) — отменять нечего`];
    case 'interrupted':
      return [
        `прогон ${id}: процесс-владелец уже исчез — прогон записан оборванным (failed)`,
        `  Продолжить: burnex resume ${id}`,
      ];
    case 'foreign':
      return [
        `прогон ${id} ведёт процесс ${result.pid} другого пользователя — послать ему сигнал нельзя`,
        `  Остановите его от имени владельца: kill -INT ${result.pid}`,
      ];
    case 'unverified':
      return [
        `прогон ${id}: владелец не подтверждён записью манифеста${result.pid === undefined ? '' : ` (процесс ${result.pid})`} — сигнал мог бы достаться постороннему процессу`,
        '  Остановите прогон в его терминале (Ctrl-C) или убедитесь, что процесс — burnex, и пошлите kill -INT сами',
      ];
    case 'unsupported':
      return [
        `прогон ${id}: на Windows отмена снаружи не поддерживается — ОС не доставляет процессу${result.pid === undefined ? '' : ` ${result.pid}`} Ctrl-C извне, а убитый процесс не записал бы исход canceled`,
        '  Остановите прогон в его терминале (Ctrl-C)',
      ];
  }
}

export const row = commandRow<PipelineCommandEnv>(
  {
    name: 'cancel',
    spec: {
      description:
        'остановить идущий прогон: его процесс получает тот же сигнал, что от Ctrl-C, останавливает шаги и сервисы и записывает исход canceled',
      summary: 'остановить идущий прогон',
      positional: ['run'],
      requiredPositional: 0,
      flags: {
        force: { kind: 'boolean', description: 'не ждать шагов: второй сигнал, как повторный Ctrl-C, — прогон записывается оборванным' },
        timeout: { kind: 'number', description: `сколько секунд ждать записанного исхода, по умолчанию ${DEFAULT_CANCEL_WAIT_MS / 1000}` },
        json: { kind: 'boolean', description: 'печатать итог машинным JSON' },
      },
      group: 'continue',
      order: 4,
      examples: ['burnex cancel', 'burnex cancel 3f9a1c', 'burnex cancel latest --force'],
    },
    run: (args, io, env) => runCancelCommand(args, io.out, env.cwd, env.config),
  },
  { inject: PIPELINE_SERVICES },
);
