import { expandPipeline } from '../document/expand.js';
import { hasErrors, lintPipeline, type Diagnostic } from '../domain/lint.js';
import { resolveConfig, type Config } from '../config/resolve.js';
import type { Registry } from '../../../kernel/registry.js';
import { ExitCode, isBurnexError, type BurnexError, type ExitCodeValue } from '../../../kernel/errors.js';
import { DocumentSchemaError } from '../document/load.js';
import { locateAt } from '../document/position.js';
import { palette, type Palette } from '../../../kernel/cli/color.js';
import { diagnosticLines } from '../../../kernel/cli/output.js';
import { defaultPipelineName, hasLegacyCabinet, legacyCabinetDiagnostic } from '../../../kernel/dirs.js';
import { defaultPipelineTarget } from './target.js';
import { resolvePipelineTarget } from '../domain/package-schema.js';
import type { PipelineCommandEnv } from '../contract.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

/**
 * Место диагностики одной строкой: `файл:строка:колонка: путь` — формой, по
 * которой терминал и редактор переходят к месту. Позицию несёт сама
 * диагностика либо она ищется по пути в тексте файла; путь, которого в тексте
 * нет (значение из другого слоя), оставляет место без позиции, как прежде.
 */
function describeLocation(diagnostic: Diagnostic): string {
  const { file, at } = diagnostic;
  if (file === undefined) return at ?? '';
  const position =
    diagnostic.line !== undefined && diagnostic.column !== undefined
      ? { line: diagnostic.line, column: diagnostic.column }
      : at === undefined
        ? undefined
        : locateAt(file, at);
  if (position === undefined) return at === undefined ? file : `${file}: ${at}`;
  const anchored = `${file}:${position.line}:${position.column}`;
  // Место в текстовом файле (промпт) путём и было позицией — повторять нечего.
  return at === undefined || /^\d+:\d+$/.test(at) ? anchored : `${anchored}: ${at}`;
}

export function formatDiagnostic(diagnostic: Diagnostic, colors: Palette = palette(false)): string[] {
  return diagnosticLines(
    {
      severity: diagnostic.severity,
      message: diagnostic.message,
      location: describeLocation(diagnostic),
      hint: diagnostic.hint,
    },
    colors,
  );
}

/** Отказ движка как диагностика линта: то же сообщение, место и подсказка. */
export function errorDiagnostic(error: BurnexError): Diagnostic {
  return {
    severity: 'error',
    message: error.message,
    ...(error.file === undefined ? {} : { file: error.file }),
    ...(error.at === undefined ? {} : { at: error.at }),
    ...(error.hint === undefined ? {} : { hint: error.hint }),
  };
}

/** Ответ `burnex lint --json`: устойчивая форма для сценариев и редакторов. */
export interface LintReport {
  readonly pipeline: string;
  /** Ложно, если среди диагностик есть ошибка, — тогда код возврата 2. */
  readonly ok: boolean;
  readonly errors: number;
  readonly warnings: number;
  readonly diagnostics: readonly Diagnostic[];
}

/**
 * Отказ раскрытия диагностиками: отказ схемы документа несёт все свои
 * замечания разом (`DocumentSchemaError`), любой другой — одно.
 */
function expansionDiagnostics(error: BurnexError, pipelinePath: string | undefined): Diagnostic[] {
  if (error instanceof DocumentSchemaError) {
    return error.problems.map((problem) => ({
      severity: 'error',
      message: problem.message,
      ...(error.file === undefined ? {} : { file: error.file }),
      ...(problem.at === undefined ? {} : { at: problem.at }),
      ...(problem.line === undefined ? {} : { line: problem.line }),
      ...(problem.column === undefined ? {} : { column: problem.column }),
      ...(problem.hint === undefined ? {} : { hint: problem.hint }),
    }));
  }
  // Отказ разбора шага называет только путь: файл ему неизвестен. Путь
  // отсчитан от документа пайплайна, поэтому им место и дополняется — иначе
  // строка «где» не называла бы файла вовсе.
  const file = error.file ?? pipelinePath;
  return [
    {
      severity: 'error',
      message: error.message,
      ...(file === undefined ? {} : { file }),
      ...(error.at === undefined ? {} : { at: error.at }),
      ...(error.hint === undefined ? {} : { hint: error.hint }),
    },
  ];
}

/**
 * Конфигурация приходит из окружения команды, когда точка входа уже разрешила
 * её вместе с плагинами: повторный `resolveConfig({ cwd })` терял бы слой
 * умолчаний плагинных бэкендов, и `backends.<имя>` плагина не существовало бы
 * для команды, хотя `burnex config` его показывает. Без `config` (прямой
 * вызов из тестов) команда разрешает конфигурацию сама, как прежде.
 */
export function runLintCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
  registry?: Registry,
  resolvedConfig?: Config,
  colors: Palette = palette(false),
): ExitCodeValue {
  const json = args.flags.json === true;
  const config = resolvedConfig ?? resolveConfig({ cwd }).config;
  const inputs = (args.flags.input as Record<string, string> | undefined) ?? {};

  let target = args.positional[0] ?? defaultPipelineName(cwd);
  let diagnostics: Diagnostic[];
  let pipelinePath: string | undefined;
  try {
    target = args.positional[0] ?? defaultPipelineTarget(cwd, 'lint');
    const resolved = resolvePipelineTarget(cwd, target, { globalConfigDir: config.globalConfigDir });
    pipelinePath = resolved.pipelinePath;
    const { outsideProject } = resolved;
    const expanded = expandPipeline({
      pipelinePath,
      config,
      inputs,
      ...(registry === undefined ? {} : { registry }),
      ...(outsideProject ? { projectRoot: cwd } : {}),
    });
    diagnostics = lintPipeline(expanded, { config, cwd, ...(registry === undefined ? {} : { registry }) });
    if (hasLegacyCabinet(cwd)) diagnostics.push(legacyCabinetDiagnostic(cwd));
  } catch (error) {
    // Без раскрытия проверять нечего, поэтому такая ошибка фатальна; замечаний
    // в ней больше одного, только когда документ отклонила схема.
    if (!isBurnexError(error)) throw error;
    const failures = expansionDiagnostics(error, pipelinePath);
    if (!json) {
      for (const diagnostic of failures) {
        for (const line of formatDiagnostic(diagnostic, colors)) write(line);
      }
      if (failures.length > 1) write(`${target}: ошибок ${failures.length}, предупреждений 0`);
      return ExitCode.configError;
    }
    diagnostics = failures;
  }

  const errors = diagnostics.filter((item) => item.severity === 'error').length;
  const warnings = diagnostics.length - errors;

  if (json) {
    const report: LintReport = { pipeline: target, ok: errors === 0, errors, warnings, diagnostics };
    write(JSON.stringify(report, null, 2));
    return errors === 0 ? ExitCode.ok : ExitCode.configError;
  }

  for (const diagnostic of diagnostics) {
    for (const line of formatDiagnostic(diagnostic, colors)) write(line);
  }

  if (hasErrors(diagnostics)) {
    write(`${target}: ошибок ${errors}, предупреждений ${warnings}`);
    return ExitCode.configError;
  }

  write(warnings === 0 ? `${colors.green('ok')}: ${target}` : `${colors.green('ok')}: ${target} (предупреждений ${warnings})`);
  return ExitCode.ok;
}

export const row = commandRow<PipelineCommandEnv>(
  {
    name: 'lint',
    spec: {
      description: 'статически проверить пайплайн, ничего не запуская',
      positional: ['pipeline'],
      flags: {
        input: { kind: 'keyValue', description: 'значение входа пайплайна: --input имя=значение' },
        json: { kind: 'boolean', description: 'печатать диагностики машинным JSON: pipeline, ok, errors, warnings, diagnostics' },
      },
      group: 'start',
      order: 2,
      requiredPositional: 0,
      examples: ['burnex lint', 'burnex lint .burnex/pipelines/review.yml --input topic=кеш'],
    },
    run: (args, io, env) => runLintCommand(args, io.out, env.cwd, env.registry, env.config, palette(io.color?.out)),
  },
  { inject: PIPELINE_SERVICES },
);
