import { appendFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';

import { homeRoot } from './dirs.js';

/**
 * Журнал падений движка: `~/.burnex/crash.log`.
 *
 * Стек необработанной ошибки Node печатает в stderr — и он пропадает вместе с
 * терминалом, конвейером или агентом, который команду запускал. Журнал
 * оставляет запись на диске: когда, какая команда (без значений аргументов),
 * в каком каталоге и чем упала. Сюда попадает только непредвиденное — необработанное исключение и
 * «внутренняя ошибка»; отказ с объяснением (`BurnexError`) падением не
 * считается.
 */

/** Та часть `process`, на которую опирается журнал: тест подставляет свою. */
export interface CrashLogProcess {
  readonly pid: number;
  readonly argv: readonly string[];
  cwd(): string;
  on(event: string, listener: (...args: never[]) => void): unknown;
}

export interface CrashLogOptions {
  readonly file?: string;
  readonly proc?: CrashLogProcess;
  readonly now?: () => Date;
}

export function crashLogPath(home?: string): string {
  return join(homeRoot(home), 'crash.log');
}

export function describeError(error: unknown): string {
  if (error instanceof Error) return error.stack ?? `${error.name}: ${error.message}`;
  return String(error);
}

/**
 * Командная строка без значений: имя команды и имена опций. Значения
 * (`--env KEY=value`, `--input name=value`, позиционные) могут нести секреты,
 * а журнал падений маскирование прогона не проходит.
 */
export function safeArgs(args: readonly string[]): string[] {
  const [command, ...rest] = args;
  if (command === undefined) return [];
  const options = rest.filter((arg) => arg.startsWith('-')).map((arg) => arg.split('=')[0] as string);
  return command.startsWith('-') ? [command.split('=')[0] as string, ...options] : [command, ...options];
}

/** Дописать запись о падении. Недоступный журнал не меняет исход команды. */
export function recordCrash(origin: string, error: unknown, options: CrashLogOptions = {}): void {
  const proc = options.proc ?? (process as unknown as CrashLogProcess);
  const file = options.file ?? crashLogPath();
  const now = options.now ?? (() => new Date());
  try {
    const command = ['burnex', ...safeArgs(proc.argv.slice(2))].join(' ');
    mkdirSync(dirname(file), { recursive: true });
    appendFileSync(
      file,
      `${now().toISOString()} ${command} (процесс ${proc.pid}, каталог ${proc.cwd()}) упал (${origin}): ${describeError(error)}\n`,
      { mode: 0o600 },
    );
  } catch {
    // Нет места или прав: запись справочная.
  }
}

/**
 * Записывать необработанные исключения и отклонённые обещания любой команды.
 * Монитор не отменяет умолчательное поведение: стек напечатает и процесс
 * завершит сам Node.
 */
export function installCrashLog(options: CrashLogOptions = {}): void {
  const proc = options.proc ?? (process as unknown as CrashLogProcess);
  proc.on('uncaughtExceptionMonitor', ((error: unknown, origin: string) => {
    recordCrash(origin, error, options);
  }) as (...args: never[]) => void);
}
