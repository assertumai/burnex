import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

import { resolveConfig } from '../config/resolve.js';
import { findProjectRoot, parsePassDirName, serviceLogDir } from '../run/journal/paths.js';
import { findStepDir, follow, resolveRun } from '../run/journal/reader.js';
import { ExitCode, BurnexError, type ExitCodeValue } from '../../../kernel/errors.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

/**
 * Логи шага или поток событий прогона.
 *
 * Без `--follow` печатается то, что уже записано; с ним вывод продолжает
 * появляться по мере работы. Девяностоминутный прогон без живого вывода — это
 * про «непонятно, работает ли оно вообще».
 */
export async function runLogsCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
): Promise<ExitCodeValue> {
  const { config } = resolveConfig({ cwd });
  const projectRoot = findProjectRoot(cwd);
  const paths = resolveRun(config.runs.root, projectRoot, args.positional[0]);
  const target = args.positional[1];

  const files = target === undefined ? [paths.events] : stepLogFiles(paths, target);

  if (args.flags.follow === true) {
    const first = files[0];
    if (first === undefined) return ExitCode.ok;
    for await (const line of follow(first)) write(line);
    return ExitCode.ok;
  }

  for (const file of files) {
    if (!existsSync(file)) continue;
    const content = readFileSync(file, 'utf8');
    if (content === '') continue;
    if (files.length > 1) write(`--- ${file} ---`);
    for (const line of content.replace(/\n$/, '').split('\n')) write(line);
  }

  return ExitCode.ok;
}

function stepLogFiles(paths: ReturnType<typeof resolveRun>, target: string): string[] {
  const separator = target.indexOf('/');
  if (separator === -1) {
    throw new BurnexError(`Шаг адресуется как <работа>/<шаг>, получено ${target}`, {
      hint: 'Например: implement/write-code',
    });
  }

  const jobId = target.slice(0, separator);
  const stepId = target.slice(separator + 1);

  // `<работа>/services/<сервис>` — логи сервиса работы. Идентификатор шага
  // косой черты не содержит, так что адрес с ним не спорит.
  if (stepId.startsWith('services/')) {
    const service = stepId.slice('services/'.length);
    const dir = latestServiceLogDir(paths, jobId, service);
    if (dir === undefined) {
      throw new BurnexError(`Сервиса ${service} у работы ${jobId} в прогоне не найдено`, { file: paths.dir });
    }
    return [join(dir, 'stdout.log'), join(dir, 'stderr.log')];
  }

  const dir = findStepDir(paths, jobId, stepId);

  if (dir === undefined) {
    throw new BurnexError(`Шаг ${target} в прогоне не найден`, { file: paths.dir });
  }

  return [join(dir, 'stdout.log'), join(dir, 'stderr.log')];
}

/** Каталог логов сервиса; у участника цикла — последнего прохода, в котором сервис поднимался. */
function latestServiceLogDir(paths: ReturnType<typeof resolveRun>, jobId: string, service: string): string | undefined {
  const dir = serviceLogDir(paths, jobId, service);
  if (!existsSync(dir)) return undefined;
  const passes = readdirSync(dir)
    .map(parsePassDirName)
    .filter((value): value is number => value !== undefined)
    .sort((a, b) => a - b);
  const last = passes.at(-1);
  return last === undefined ? dir : serviceLogDir(paths, jobId, service, last);
}

export const row = commandRow(
  {
    name: 'logs',
    spec: {
      description: 'показать логи прогона или шага',
      positional: ['run', 'job/step'],
      flags: {
        follow: { kind: 'boolean', description: 'продолжать показывать вывод по мере записи' },
      },
      group: 'observe',
      order: 3,
      requiredPositional: 0,
      examples: [
        'burnex logs',
        'burnex logs latest build/check',
        'burnex logs 3f9a1c build/check --follow',
        'burnex logs latest e2e/services/web',
      ],
    },
    run: (args, io, env) => runLogsCommand(args, io.out, env.cwd),
  },
  { inject: PIPELINE_SERVICES },
);
