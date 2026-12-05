import { resolveConfig, type Config } from '../config/resolve.js';
import type { Registry } from '../../../kernel/registry.js';
import { ExitCode, isBurnexError, BurnexError, type ExitCodeValue } from '../../../kernel/errors.js';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

import { findProjectRoot, projectKey, runPaths, shortRunId, type RunPaths } from '../run/journal/paths.js';
import { findStepDir, readStatus } from '../run/journal/reader.js';
import type { Event, RunManifest, RunStatus } from '../run/journal/schema.js';
import { hasErrors, lintPipeline } from '../domain/lint.js';
import { expandPipeline } from '../document/expand.js';
import { displayInputs } from '../document/displayInputs.js';
import { readInputDeclarations, readInputFiles } from '../document/inputFiles.js';
import { ParamsError, exampleRunCommand, inputsTable } from '../document/params.js';
import type { RawParam } from '../document/schema.js';
import { resolvePipelineTarget } from '../domain/package-schema.js';
import type { PipelineCommandEnv } from '../contract.js';
import { runPipeline } from '../run/runner.js';
import { cancelOnSignals } from '../run/signals.js';
import { validateEnvOverrides } from '../run/envOverrides.js';
import { assertShadowDeclarations } from '../run/shadow.js';
import { resolveConfigWithAgent } from '../config/agentOverride.js';
import { checkScheduleEntry } from '../domain/trigger/entry.js';
import type { ExpandedPipeline } from '../document/model.js';
import type { UsageSnapshot } from '../run/budget/accumulator.js';
import { renderProgressLine } from './progress.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import { errorDiagnostic, formatDiagnostic } from './lint.js';
import { continueRestartChain } from './resume.js';
import { combineObservers, createRunNotifier } from '../notify/runEvents.js';
import { failedStep } from './status.js';
import { defaultPipelineTarget } from './target.js';
import { paintStatus, palette, type Palette } from '../../../kernel/cli/color.js';
import { formatColumns } from '../../../kernel/cli/output.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

/** Потоки и краски команды сверх основного вывода. */
export interface RunCommandIo {
  /**
   * Куда печатаются диагностики и сводка отказа — stderr у настоящей команды,
   * тем же потоком, каким печатает отказы диспетчер. Без него (прямой вызов)
   * всё идёт в основной вывод.
   */
  readonly err?: (line: string) => void;
  readonly colors?: Palette;
  readonly errColors?: Palette;
}

/**
 * Конфигурация приходит из окружения команды, когда точка входа уже разрешила
 * её вместе с плагинами: повторный `resolveConfig({ cwd })` терял бы слой
 * умолчаний плагинных бэкендов, и `backends.<имя>` плагина не существовало бы
 * для команды, хотя `burnex config` его показывает. Без `config` (прямой
 * вызов из тестов) команда разрешает конфигурацию сама, как прежде.
 */
export async function runRunCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
  registry?: Registry,
  resolvedConfig?: Config,
  io: RunCommandIo = {},
): Promise<ExitCodeValue> {
  const fail = io.err ?? write;
  const colors = io.colors ?? palette(false);
  const errColors = io.errColors ?? palette(false);
  const quiet = args.flags.quiet === true;
  const target = args.positional[0] ?? defaultPipelineTarget(cwd, 'run');
  // `burnex:<имя>` называет пайплайн поставки, а не файл каталога запуска
  // (`pipeline-definition`, «Ссылка на поставку называет и пайплайн, а не
  // только схему»), `<пакет>:<имя>` — пайплайн пакета: путь разрешается не от
  // `cwd`, и слои `script`/`step` пайплайна ищутся от `cwd`, а не от каталога,
  // где файл лежит (`projectRoot` ниже). Конфигурация нужна раньше цели: пакеты
  // home лежат рядом с глобальным конфигом.
  const baseConfig = resolvedConfig ?? resolveConfig({ cwd }).config;
  // Повторное разрешение — только при флаге: без него действует конфигурация
  // точки входа. Отказ (неизвестный агент) случается до раскрытия пайплайна и,
  // как отказ `--env`, до каталога прогона — в том числе при `--dry-run`.
  const agentOverride = typeof args.flags.agent === 'string' ? args.flags.agent : undefined;
  let config = baseConfig;
  if (agentOverride !== undefined) {
    try {
      config = resolveConfigWithAgent({ cwd, agent: agentOverride, ...(registry === undefined ? {} : { registry }) });
    } catch (error) {
      if (!isBurnexError(error)) throw error;
      for (const line of formatDiagnostic(
        { severity: 'error', message: error.message, ...(error.hint === undefined ? {} : { hint: error.hint }) },
        errColors,
      )) {
        fail(line);
      }
      return error.exitCode;
    }
  }
  const { pipelinePath, outsideProject, address } = resolvePipelineTarget(cwd, target, {
    globalConfigDir: config.globalConfigDir,
  });
  const readable = readInputDeclarations(pipelinePath);
  if (args.flags.inputs === true) {
    // Документ, чьих входов не прочесть, разбирается раскрытием: оно и
    // назовёт причину тем же отказом, что и запуск.
    if (readable === undefined) {
      expandPipeline({ pipelinePath, config, inputs: displayInputs(pipelinePath), ...(registry === undefined ? {} : { registry }) });
    }
    for (const line of describeInputs(target, readable ?? {})) write(line);
    return ExitCode.ok;
  }
  const declaredInputs = readable ?? {};
  const typedInputs = (args.flags.input as Record<string, string> | undefined) ?? {};
  const inputs = readInputFiles(declaredInputs, typedInputs, cwd);
  const envOverrides = (args.flags.env as Record<string, string> | undefined) ?? {};

  let expanded: ExpandedPipeline;
  try {
    expanded = expandPipeline({
      pipelinePath,
      config,
      inputs,
      ...(registry === undefined ? {} : { registry }),
      ...(outsideProject ? { projectRoot: cwd } : {}),
    });
  } catch (error) {
    if (!(error instanceof ParamsError) || error.what !== 'inputs') throw error;
    // Отказ входов — самый частый отказ запуска: вместо «чего не хватает» по
    // одному за попытку — все претензии разом, таблица входов и готовая
    // команда, которую остаётся дополнить.
    const onlyMissing = error.problems.every((problem) => problem.kind === 'missing');
    for (const line of formatDiagnostic(
      {
        severity: 'error',
        message: error.message,
        hint: [
          ...(onlyMissing ? [] : error.details),
          // В пример идут только годные значения: отвергнутое пришлось бы
          // править и в нём.
          ...describeInputs(
            target,
            error.declared,
            Object.fromEntries(
              Object.entries(typedInputs).filter(([name]) => !error.problems.some((problem) => problem.name === name)),
            ),
          ),
        ].join('\n'),
      },
      errColors,
    )) {
      fail(line);
    }
    return error.exitCode;
  }

  // До записи прогона: отказ не должен оставлять после себя каталог журнала.
  const shadow = args.flags.shadow === true;
  let trigger: RunManifest['trigger'];
  try {
    validateEnvOverrides(envOverrides, expanded.pipeline.env);
    // И при `--dry-run`: проверка объявлений — часть вопроса «пойдёт ли такой
    // прогон», на который сухой запуск отвечает.
    if (shadow) assertShadowDeclarations(expanded.pipeline);
    trigger = resolveScheduledTrigger(args, expanded.pipeline);
  } catch (error) {
    if (!isBurnexError(error)) throw error;
    for (const line of formatDiagnostic(
      { severity: 'error', message: error.message, ...(error.hint === undefined ? {} : { hint: error.hint }) },
      errColors,
    )) {
      fail(line);
    }
    return error.exitCode;
  }

  // Проверка перед запуском бесплатна по сравнению с прогоном, поэтому она
  // безусловна: ловить структурную ошибку после первого агентского шага
  // означает платить за неё токенами.
  const diagnostics = lintPipeline(expanded, { config, cwd, ...(registry === undefined ? {} : { registry }) });
  for (const diagnostic of diagnostics) {
    for (const line of formatDiagnostic(diagnostic, errColors)) fail(line);
  }
  if (hasErrors(diagnostics)) return ExitCode.configError;

  if (args.flags['dry-run'] === true) {
    write(`ok: ${target} — проверка пройдена, прогон не запускался`);
    return ExitCode.ok;
  }

  const controller = new AbortController();
  const releaseSignals = cancelOnSignals(controller);

  const projectRoot = findProjectRoot(cwd);
  // Уведомления — от процесса, исполняющего прогон: он видит событие в миг
  // записи и тогда, когда демон не поднят (`notify/runEvents.ts`).
  const notifier = createRunNotifier({ config, projectRoot, report: fail });
  const onEvent = combineObservers<[Event, UsageSnapshot]>(
    quiet ? undefined : buildProgressObserver(config, projectRoot, write, colors),
    notifier?.onEvent,
  );

  try {
    const result = await runPipeline({
      expanded,
      config,
      projectRoot,
      cwd,
      ...(address === undefined ? {} : { pipelineAddress: address }),
      ...(registry === undefined ? {} : { registry }),
      signal: controller.signal,
      ...(Object.keys(envOverrides).length === 0 ? {} : { envOverrides }),
      ...(shadow ? { mode: 'shadow' as const } : {}),
      ...(agentOverride === undefined ? {} : { agentOverride }),
      ...(trigger === undefined ? {} : { trigger }),
      ...(onEvent === undefined ? {} : { onEvent }),
    });

    const runId = shortRunId(result.journal.paths.runId);
    write(`прогон ${runId}: ${paintStatus(colors, result.status)}`);
    write(`журнал: ${result.journal.paths.dir}`);

    if (result.costLimitUnapplied) {
      write(
        'предупреждение: денежный потолок объявлен, но ни одна попытка не сообщила цены — потолок не применялся',
      );
    }

    // В изолированном режиме результат остался в стороне. Молча закончить —
    // значит оставить пользователя гадать, где его работа.
    const finalStatus = readStatus(result.journal.paths);
    const isolated = finalStatus.jobs.filter(
      (job) => job.workspace !== undefined && job.workspace.mode !== 'cwd',
    );
    if (isolated.length > 0) {
      // Каталог принадлежит дереву, а не работе: работы одного дерева
      // называются одной строкой (`named-workspace-trees`).
      const byPath = new Map<string, { mode: string; tree?: string; jobs: string[] }>();
      for (const job of isolated) {
        const workspace = job.workspace as NonNullable<typeof job.workspace>;
        const entry = byPath.get(workspace.path) ?? {
          mode: workspace.mode,
          ...(workspace.tree === undefined ? {} : { tree: workspace.tree }),
          jobs: [],
        };
        entry.jobs.push(job.id);
        byPath.set(workspace.path, entry);
      }
      write('рабочие деревья:');
      for (const [path, entry] of byPath) {
        const tree = entry.tree === undefined || entry.tree === 'own' ? '' : `дерево ${entry.tree}, `;
        write(`  ${entry.jobs.join(', ')} (${tree}${entry.mode}): ${path}`);
      }
      write(`наложить результат на текущее дерево: burnex apply ${runId}`);
    }

    if (result.restart !== undefined) {
      // Сигнал отмены идёт в цепочку: обработчики SIGINT/SIGTERM стоят до
      // конца команды, и звено цепочки обязано слушать тот же контроллер —
      // иначе Ctrl-C на ожидающем звене не отменял бы ничего. `await` здесь
      // обязателен: без него `finally` ниже снял бы обработчики сигналов
      // сразу, пока звено ещё идёт, и Ctrl-C (или `burnex cancel`) убивал бы
      // процесс, не дав звену записать исход.
      return await continueRestartChain(
        result.restart.from,
        result.journal.paths,
        config,
        cwd,
        write,
        registry,
        controller.signal,
        notifier?.onEvent,
      );
    }

    if (finalStatus.all_skipped === true) {
      write('ничего не исполнено: все работы пропущены условиями — проверьте if, on и входы');
    }
    if (result.status === 'success') {
      if (!quiet) for (const line of nextSteps(finalStatus, runId)) write(line);
    } else {
      for (const line of failureSummary(finalStatus, result.journal.paths, runId, errColors)) fail(line);
    }
    return result.exitCode;
  } catch (error) {
    if (!isBurnexError(error)) throw error;
    for (const line of formatDiagnostic(errorDiagnostic(error), errColors)) fail(line);
    return error.exitCode;
  } finally {
    // Хук ограничен `notify.timeout`: процесс не выходит раньше доставки
    // `run_finished`, но и не висит на зависшем канале.
    await notifier?.settle();
    releaseSignals();
  }
}

/** Сколько последних строк вывода отказавшего шага печатает сводка отказа. */
const FAILURE_TAIL_LINES = 10;

/** Сколько отказавших работ сводка разбирает подробно: остальные называются числом. */
const FAILURE_JOBS_SHOWN = 3;

/** Хвост файла лога: последние непустые строки и имя файла; `undefined` — файла нет или он пуст. */
function logTail(dir: string, name: string): { readonly name: string; readonly lines: readonly string[] } | undefined {
  const file = join(dir, name);
  if (!existsSync(file)) return undefined;
  const lines = readFileSync(file, 'utf8')
    .split('\n')
    .map((line) => line.trimEnd())
    .filter((line) => line !== '');
  return lines.length === 0 ? undefined : { name, lines: lines.slice(-FAILURE_TAIL_LINES) };
}

/**
 * Сводка отказа в конце `burnex run`: какой шаг какой работы отказал и
 * почему, хвост его вывода и точные команды — посмотреть лог целиком и
 * продолжить. Лента называет причину одной строкой среди прочих; сводка —
 * то, что остаётся на экране последним.
 */
export function failureSummary(
  status: RunStatus,
  paths: RunPaths,
  runId: string,
  colors: Palette = palette(false),
): string[] {
  const lines: string[] = [];
  const failed = status.jobs.filter((job) => job.status === 'failed');
  for (const job of failed.slice(0, FAILURE_JOBS_SHOWN)) {
    const step = failedStep(job);
    if (step === undefined) {
      lines.push(`${colors.red('отказ')}: работа ${job.id}${job.reason === undefined ? '' : ` — ${job.reason}`}`);
      continue;
    }
    lines.push(
      `${colors.red('отказ')}: ${job.id}/${step.id}, попытка ${step.attempt}${step.reason === '' ? '' : ` — ${step.reason}`}`,
    );
    const dir = findStepDir(paths, job.id, step.id);
    // stderr — первым: причина чаще там; шаг, пишущий только в stdout
    // (сборщики, тесты), показывается хвостом stdout.
    const tail = dir === undefined ? undefined : (logTail(dir, 'stderr.log') ?? logTail(dir, 'stdout.log'));
    if (tail !== undefined) {
      lines.push(`  последние строки ${tail.name}:`);
      for (const line of tail.lines) lines.push(`    ${line}`);
    }
    lines.push(`  логи шага: burnex logs ${runId} ${job.id}/${step.id}`);
  }
  if (failed.length > FAILURE_JOBS_SHOWN) {
    lines.push(`и ещё отказавших работ: ${failed.length - FAILURE_JOBS_SHOWN} — все покажет burnex status ${runId}`);
  }
  if (status.resume !== undefined) lines.push(`продолжить: ${status.resume.command}`);
  return lines;
}

/** Что делать после успешного прогона: состояние, вывод шага, витрина. */
function nextSteps(status: RunStatus, runId: string): string[] {
  const job = status.jobs.findLast((entry) => entry.steps.length > 0);
  const step = job?.steps.at(-1);
  const address = job === undefined || step === undefined ? '<работа>/<шаг>' : `${job.id}/${step.id}`;
  return [
    'дальше:',
    ...formatColumns([
      [`  burnex status ${runId}`, 'состояние работ и расход'],
      [`  burnex logs ${runId} ${address}`, 'вывод шага'],
      ['  burnex up', 'витрина: прогоны в браузере'],
    ]),
  ];
}

/**
 * Наблюдатель ленты хода прогона: по `run.started` первыми строками печатает
 * идентификатор прогона и путь к каталогу журнала — до того, как исполнится
 * хоть одна работа, — затем по одной строке на печатаемое событие.
 *
 * Время строки считается от `run.started` по меткам времени самих событий, а
 * не через `usage.elapsedMs()` снимка: тот вычитает сон и после
 * `budget.waiting` пошёл бы назад.
 */
function buildProgressObserver(
  config: Config,
  projectRoot: string,
  write: (line: string) => void,
  colors: Palette,
): (event: Event, usage: UsageSnapshot) => void {
  let startedAtMs: number | undefined;
  const loopLimits = new Map<string, number>();
  return (event, usage) => {
    if (event.kind === 'loop.started') loopLimits.set(event.loop, event.max_iterations);
    if (event.kind === 'run.started') {
      startedAtMs = Date.parse(event.ts);
      const paths = runPaths(config.runs.root, projectKey(projectRoot), event.run_id);
      write(`прогон ${shortRunId(event.run_id)}`);
      write(`журнал: ${paths.dir}`);
    }
    const elapsedMs = startedAtMs === undefined ? 0 : Date.parse(event.ts) - startedAtMs;
    const rendered = renderProgressLine(event, usage, elapsedMs, loopLimits, colors);
    if (rendered !== undefined) write(rendered);
  };
}

/** ISO 8601 с явным поясом (`Z` или `±hh:mm`): момент без пояса значил бы пояс машины запускающего. */
const ISO_MOMENT_WITH_ZONE =
  /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})(?::(\d{2})(?:\.\d+)?)?(?:Z|[+-](\d{2}):(\d{2}))$/;

/**
 * Момент, который есть в календаре. `Date.parse` в V8 принимает день до 31 при
 * любом месяце и молча переносит `2026-02-30` на 2 марта, поэтому поля
 * сверяются явно: в манифест не должен попасть момент, которого не было.
 */
function isCalendarMoment(text: string): boolean {
  const match = ISO_MOMENT_WITH_ZONE.exec(text);
  if (match === null) return false;
  const [, year, month, day, hour, minute, second = 0, offsetHour = 0, offsetMinute = 0] = match.map((group) =>
    group === undefined ? undefined : Number(group),
  );
  if (month! < 1 || month! > 12) return false;
  const daysInMonth = new Date(Date.UTC(year!, month!, 0)).getUTCDate();
  if (day! < 1 || day! > daysInMonth) return false;
  if (hour! > 23 || minute! > 59 || second > 59) return false;
  if (offsetHour > 23 || offsetMinute > 59) return false;
  return !Number.isNaN(Date.parse(text));
}

/**
 * Флаги `--scheduled`, `--schedule-entry`, `--catchup` → происхождение прогона
 * для манифеста. Всё проверяется до создания каталога прогона. Что момент —
 * действительно момент выражения, не проверяется: это знание запускающего.
 */
function resolveScheduledTrigger(args: ParsedArgs, pipeline: ExpandedPipeline['pipeline']): RunManifest['trigger'] {
  const moment = args.flags.scheduled;
  const entryFlag = args.flags['schedule-entry'];
  const catchup = args.flags.catchup === true;

  if (moment === undefined && entryFlag === undefined) {
    if (catchup) throw new BurnexError('Флаг --catchup допустим только вместе с --scheduled и --schedule-entry');
    return undefined;
  }
  if (moment === undefined) throw new BurnexError('Флаг --schedule-entry требует пары --scheduled <момент>');
  if (entryFlag === undefined) throw new BurnexError('Флаг --scheduled требует пары --schedule-entry <номер>');

  const momentText = String(moment);
  if (!isCalendarMoment(momentText)) {
    throw new BurnexError(
      `Флаг --scheduled требует момент ISO 8601 с поясом (например 2026-11-01T03:00:00Z), получено ${momentText}`,
    );
  }

  const entryText = String(entryFlag);
  const entry = /^\d+$/.test(entryText) ? Number(entryText) : -1;
  const schedule = pipeline.triggers?.schedule ?? [];
  if (entry < 0 || entry >= schedule.length) {
    throw new BurnexError(
      `Запись расписания ${entryText} не существует: в triggers.schedule пайплайна записей ${schedule.length}`,
    );
  }

  const declared = schedule[entry]!;
  const checked = checkScheduleEntry(declared, entry);
  if (!checked.ok) throw new BurnexError(checked.reason);

  return {
    kind: 'schedule',
    entry,
    cron: declared.cron!,
    ...(declared.timezone === undefined ? {} : { timezone: declared.timezone }),
    moment: momentText,
    catchup,
  };
}

/**
 * Входы пайплайна для человека (`run --inputs` и отказ входов): таблица и
 * готовая команда. Цель команды берётся той, какой её набрали: пример должен
 * запускаться из того же каталога без правки пути.
 */
function describeInputs(
  target: string,
  declared: Readonly<Record<string, RawParam>>,
  provided: Readonly<Record<string, string>> = {},
): string[] {
  if (Object.keys(declared).length === 0) return ['Пайплайн не объявляет входов'];
  return [
    'Входы пайплайна:',
    ...inputsTable(declared).map((line) => `  ${line}`),
    `Пример: ${exampleRunCommand(target, declared, provided)}`,
  ];
}

export const row = commandRow<PipelineCommandEnv>(
  {
    name: 'run',
    spec: {
      description: 'выполнить пайплайн',
      positional: ['pipeline'],
      flags: {
        input: {
          kind: 'keyValue',
          description: 'значение входа пайплайна: --input имя=значение; у входа type: text — --input имя=@файл',
        },
        inputs: { kind: 'boolean', description: 'показать входы пайплайна и пример команды, не запуская' },
        env: {
          kind: 'keyValue',
          description: 'переопределить объявленную переменную env пайплайна на этот прогон: --env ИМЯ=значение',
        },
        'dry-run': { kind: 'boolean', description: 'только проверить, не запуская работы' },
        shadow: {
          kind: 'boolean',
          description:
            'исполнить локальное, а действия шагов с external: true записать, не совершая (external обязателен у каждого шага)',
        },
        agent: {
          kind: 'string',
          description:
            'профиль или бэкенд агента на этот прогон — слой флага над defaults.agent; агент шага или работы документа, pipeline_agents и step_agents сильнее флага, агент корня документа — только при agent_policy: force',
        },
        scheduled: {
          kind: 'string',
          description:
            'пометить прогон как запущенный по расписанию в этот момент ISO 8601 с поясом (только с --schedule-entry)',
        },
        'schedule-entry': {
          kind: 'string',
          description: 'номер записи triggers.schedule, по которой запущен прогон (только с --scheduled)',
        },
        catchup: { kind: 'boolean', description: 'прогон — догон пропущенного момента (только с --scheduled)' },
        quiet: { kind: 'boolean', description: 'не печатать ход прогона' },
      },
      group: 'start',
      order: 3,
      requiredPositional: 0,
      examples: ['burnex run', 'burnex run burnex.yml --input topic=кеш', 'burnex run burnex.yml --inputs', 'burnex run --dry-run'],
    },
    run: (args, io, env) =>
      runRunCommand(args, io.out, env.cwd, env.registry, env.config, {
        err: io.err,
        colors: palette(io.color?.out),
        errColors: palette(io.color?.err),
      }),
  },
  { inject: PIPELINE_SERVICES },
);
