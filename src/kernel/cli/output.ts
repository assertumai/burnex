import { ExitCode, isBurnexError, type ExitCodeValue } from '../errors.js';
import { palette, visibleLength, type Palette } from './color.js';

/**
 * Строки диагностики единого вида «что / где / что делать». Подсказка из
 * нескольких строк получает отступ на каждой: прежде отступ доставался только
 * первой, и перечень в подсказке ломал выравнивание.
 */
export function diagnosticLines(
  diagnostic: {
    readonly severity: 'error' | 'warning';
    readonly message: string;
    readonly location?: string | undefined;
    readonly hint?: string | undefined;
  },
  colors: Palette = palette(false),
): string[] {
  const label = diagnostic.severity === 'error' ? colors.red('ошибка') : colors.yellow('предупреждение');
  const lines = [`${label}: ${diagnostic.message}`];
  if (diagnostic.location !== undefined && diagnostic.location !== '') lines.push(`  где: ${diagnostic.location}`);
  if (diagnostic.hint !== undefined) {
    for (const line of diagnostic.hint.split('\n')) lines.push(`  ${line}`);
  }
  return lines;
}

/** Единая печать диагностики: всё, что видит пользователь при отказе. */
export function reportError(
  error: unknown,
  write: (line: string) => void,
  colors: Palette = palette(false),
): ExitCodeValue {
  if (isBurnexError(error)) {
    for (const line of diagnosticLines(
      { severity: 'error', message: error.message, location: error.location(), hint: error.hint },
      colors,
    )) {
      write(line);
    }
    return error.exitCode;
  }

  // Сюда попадает только то, чего движок не предвидел, — это дефект, и стек
  // здесь полезнее вежливой формулировки.
  const message = error instanceof Error ? (error.stack ?? error.message) : String(error);
  write(`${colors.red('внутренняя ошибка')}: ${message}`);
  return ExitCode.configError;
}

/**
 * Отказ команды для машинного вывода (`--json`): `{ "error": { "message",
 * "hint"? } }`. Код выхода тот же, что у человеческого отказа (`reportError`).
 */
export function jsonError(error: unknown): string {
  const payload = isBurnexError(error)
    ? { message: error.message, ...(error.hint === undefined ? {} : { hint: error.hint }) }
    : { message: `внутренняя ошибка: ${error instanceof Error ? error.message : String(error)}` };
  return JSON.stringify({ error: payload }, null, 2);
}

/**
 * Выравнивание колонок для табличного вывода команд. Ширина считается по
 * видимым знакам: раскрашенная ячейка не сдвигает соседние.
 */
export function formatColumns(rows: readonly (readonly string[])[]): string[] {
  if (rows.length === 0) return [];
  const widths: number[] = [];
  for (const row of rows) {
    row.forEach((cell, index) => {
      widths[index] = Math.max(widths[index] ?? 0, visibleLength(cell));
    });
  }
  return rows.map((row) =>
    row
      .map((cell, index) =>
        index === row.length - 1 ? cell : `${cell}${' '.repeat((widths[index] ?? 0) - visibleLength(cell))}`,
      )
      .join('  ')
      .trimEnd(),
  );
}
