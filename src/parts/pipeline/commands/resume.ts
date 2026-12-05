import { resolveConfig, type Config } from '../config/resolve.js';
import { resolveConfigWithAgent } from '../config/agentOverride.js';
import type { Registry } from '../../../kernel/registry.js';
import { BurnexError, ExitCode, isBurnexError, type ExitCodeValue } from '../../../kernel/errors.js';
import { findProjectRoot, shortRunId, type RunPaths } from '../run/journal/paths.js';
import type { PipelineCommandEnv } from '../contract.js';
import { isRunAlive, readManifestSoft, resolveRun } from '../run/journal/reader.js';
import { reconcileRun, settleOrphanServices } from '../run/journal/recover.js';
import { describePlan, planResume, readSourceRun } from '../run/resumePlan.js';
import { runPipeline } from '../run/runner.js';
import { cancelOnSignals } from '../run/signals.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import { formatDiagnostic } from './lint.js';
import { createRunNotifier } from '../notify/runEvents.js';
import type { Event } from '../run/journal/schema.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

/**
 * Продолжить цепочку по просьбе о перезапуске (design.md изменения
 * `user-decision-steps`, решение 4): прогон, законченный исходом `restart`,
 * возобновляется с названного места в том же процессе — цепочку ведёт
 * команда, а не `runPipeline`, поэтому прогон, запущенный кнопкой витрины
 * отсоединённым процессом, продолжает себя сам, без участия демона.
 *
 * Предела цепочке нет намеренно: каждое звено стоит собственного решения
 * человека, а единственный путь к самозацикливанию без него — `restart`
 * исходом по истечении срока — закрыт линтом вклада `decision` (design.md,
 * решение 7).
 */
export async function continueRestartChain(
  from: string,
  sourcePaths: RunPaths,
  baseConfig: Config,
  cwd: string,
  write: (line: string) => void,
  registry?: Registry,
  /**
   * Сигнал отмены команды — тот же, что получил первый прогон цепочки. Без
   * него звено цепочки Ctrl-C не отменял бы вовсе: обработчик команды взводит
   * контроллер, а слушать его в звене было бы некому — особенно заметно на
   * звене, стоящем на шаге решения, которое ждёт бессрочно.
   */
  signal?: AbortSignal,
  /** Наблюдатель уведомлений команды, начавшей цепочку: звенья — тоже её прогоны. */
  onEvent?: (event: Event) => void,
): Promise<ExitCodeValue> {
  const projectRoot = findProjectRoot(cwd);
  const source = readSourceRun(sourcePaths);
  const config = configForSource(baseConfig, source.manifest.agent_override, cwd, registry);

  const { expanded, plan } = planResume({
    cwd,
    config,
    source,
    from,
    ...(registry === undefined ? {} : { registry }),
  });
  for (const line of describePlan(plan)) write(line);

  const result = await runPipeline({
    expanded,
    config,
    projectRoot,
    cwd,
    ...(registry === undefined ? {} : { registry }),
    ...(signal === undefined ? {} : { signal }),
    ...(onEvent === undefined ? {} : { onEvent }),
    resume: { plan, source },
  });

  write(`прогон ${shortRunId(result.journal.paths.runId)}: ${result.status}`);
  write(`журнал: ${result.journal.paths.dir}`);

  if (result.restart !== undefined) {
    return continueRestartChain(result.restart.from, result.journal.paths, baseConfig, cwd, write, registry, signal, onEvent);
  }
  return result.exitCode;
}

/**
 * Возобновлённый прогон исполняет шаги тем же агентом, что исходный: слой флага
 * `run --agent` восстанавливается из манифеста до раскрытия пайплайна (у
 * `resume` собственного флага нет). Без `agent_override` конфигурация
 * остаётся той, что дала точка входа.
 */
function configForSource(
  config: Config,
  agentOverride: string | undefined,
  cwd: string,
  registry: Registry | undefined,
): Config {
  if (agentOverride === undefined) return config;
  return resolveConfigWithAgent({ cwd, agent: agentOverride, ...(registry === undefined ? {} : { registry }) });
}

/** Конфигурация — из окружения команды, см. комментарий у `runRunCommand`. */
export async function runResumeCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
  registry?: Registry,
  resolvedConfig?: Config,
): Promise<ExitCodeValue> {
  const baseConfig = resolvedConfig ?? resolveConfig({ cwd }).config;
  const projectRoot = findProjectRoot(cwd);

  try {
    const sourcePaths = resolveRun(baseConfig.runs.root, projectRoot, args.positional[0]);
    // Прогон, чей процесс исчез, не записав исхода, получает его здесь: план
    // возобновления строится по терминальному состоянию. А прогон с живым
    // владельцем возобновлять нельзя — второй процесс работал бы в тех же
    // рабочих деревьях одновременно с первым. Пробный запуск ничего не
    // исполняет и отказа не заслуживает.
    reconcileRun(sourcePaths, Date.now(), write);
    if (args.flags['dry-run'] !== true && isRunAlive(sourcePaths)) {
      const pid = readManifestSoft(sourcePaths).manifest?.pid;
      throw new BurnexError(
        `Прогон ${shortRunId(sourcePaths.runId)} ещё исполняется${pid === undefined ? '' : ` (процесс ${pid})`} — возобновить можно только остановленный прогон`,
        {
          hint: `Дождитесь его конца или остановите процесс${pid === undefined ? '' : ` (kill ${pid})`}; состояние: burnex status --run ${shortRunId(sourcePaths.runId)}`,
        },
      );
    }
    const source = readSourceRun(sourcePaths);
    const config = configForSource(baseConfig, source.manifest.agent_override, cwd, registry);

    // Входы берутся из исходного прогона; `--set` их переопределяет и тем
    // самым меняет ключи всех зависящих шагов.
    const overrides = (args.flags.set as Record<string, string> | undefined) ?? {};
    const from = typeof args.flags.from === 'string' ? args.flags.from : undefined;

    const { expanded, plan } = planResume({
      cwd,
      config,
      source,
      overrides,
      ...(from === undefined ? {} : { from }),
      ...(registry === undefined ? {} : { registry }),
    });

    for (const line of describePlan(plan)) write(line);

    if (args.flags['dry-run'] === true) {
      write('пробный запуск: ничего не исполнено, прогон не создан');
      return ExitCode.ok;
    }

    // Отмена — тем же приёмом, что у `burnex run`: возобновлённый прогон
    // останавливается на шаге решения так же, как первый, и выйти из него
    // Ctrl-C обязан так же.
    // Сервисы оборванного прогона, снятые сверкой выше, должны освободить
    // свои порты до того, как возобновлённый прогон поднимет их заново.
    await settleOrphanServices();
    const controller = new AbortController();
    const releaseSignals = cancelOnSignals(controller);
    // Возобновлённый прогон — такой же прогон: о решении и итоге сообщает он сам.
    const notifier = createRunNotifier({ config, projectRoot, report: write });

    try {
      const result = await runPipeline({
        expanded,
        config,
        projectRoot,
        cwd,
        ...(registry === undefined ? {} : { registry }),
        signal: controller.signal,
        ...(notifier === undefined ? {} : { onEvent: notifier.onEvent }),
        resume: { plan, source },
      });

      write(`прогон ${shortRunId(result.journal.paths.runId)}: ${result.status}`);
      write(`журнал: ${result.journal.paths.dir}`);

      if (result.restart !== undefined) {
        // `await` держит обработчики сигналов и уведомитель до конца цепочки
        // (см. тот же вызов в `run.ts`).
        return await continueRestartChain(
          result.restart.from,
          result.journal.paths,
          baseConfig,
          cwd,
          write,
          registry,
          controller.signal,
          notifier?.onEvent,
        );
      }
      return result.exitCode;
    } finally {
      await notifier?.settle();
      releaseSignals();
    }
  } catch (error) {
    if (!isBurnexError(error)) throw error;
    for (const line of formatDiagnostic({
      severity: 'error',
      message: error.message,
      ...(error.file === undefined ? {} : { file: error.file }),
      ...(error.at === undefined ? {} : { at: error.at }),
      ...(error.hint === undefined ? {} : { hint: error.hint }),
    })) {
      write(line);
    }
    return error.exitCode;
  }
}

export const row = commandRow<PipelineCommandEnv>(
  {
    name: 'resume',
    spec: {
      description: 'возобновить прогон, переиспользовав шаги с совпавшим ключом',
      positional: ['run'],
      flags: {
        from: { kind: 'string', description: 'начать заново с работы или шага: --from job[/step]' },
        set: { kind: 'keyValue', description: 'переопределить вход: --set имя=значение' },
        'dry-run': { kind: 'boolean', description: 'показать план, ничего не исполняя' },
      },
      group: 'continue',
      order: 1,
      requiredPositional: 0,
      examples: ['burnex resume', 'burnex resume 3f9a1c --from build/check', 'burnex resume --dry-run'],
    },
    run: (args, io, env) => runResumeCommand(args, io.out, env.cwd, env.registry, env.config),
  },
  { inject: PIPELINE_SERVICES },
);
