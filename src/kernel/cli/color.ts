/**
 * Цвет вывода CLI. Вывод burnex — простой построчный текст, и остаётся им
 * везде, где его читает не человек: цвет включается только на терминале и
 * только когда окружение его не запрещает. Перенаправление в файл или в
 * конвейер не получает ни одной управляющей последовательности.
 */

export interface ColorStream {
  readonly isTTY?: boolean;
}

/**
 * Раскрашивать ли поток: терминал, `NO_COLOR` не задан непустым
 * (https://no-color.org), `FORCE_COLOR` не равен `0`, `TERM` не `dumb`.
 */
export function colorEnabled(
  stream: ColorStream,
  env: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  if (stream.isTTY !== true) return false;
  if (env.NO_COLOR !== undefined && env.NO_COLOR !== '') return false;
  if (env.FORCE_COLOR === '0' || env.FORCE_COLOR === 'false') return false;
  return env.TERM !== 'dumb';
}

export interface Palette {
  readonly red: (text: string) => string;
  readonly green: (text: string) => string;
  readonly yellow: (text: string) => string;
  readonly cyan: (text: string) => string;
  readonly dim: (text: string) => string;
  readonly bold: (text: string) => string;
}

const plain = (text: string): string => text;

const PLAIN: Palette = { red: plain, green: plain, yellow: plain, cyan: plain, dim: plain, bold: plain };

function sgr(open: number, close: number): (text: string) => string {
  return (text) => (text === '' ? text : `\u001b[${open}m${text}\u001b[${close}m`);
}

const ANSI: Palette = {
  red: sgr(31, 39),
  green: sgr(32, 39),
  yellow: sgr(33, 39),
  cyan: sgr(36, 39),
  dim: sgr(2, 22),
  bold: sgr(1, 22),
};

/** Палитра потока: при выключенном цвете каждая краска — тождество. */
export function palette(enabled: boolean | undefined): Palette {
  return enabled === true ? ANSI : PLAIN;
}

/** Видимая ширина строки — без управляющих последовательностей цвета. */
export function visibleLength(text: string): number {
  return text.replace(/\u001b\[[0-9;]*m/g, '').length;
}

/** Краска слова состояния прогона, работы или шага; незнакомое слово не красится. */
export function paintStatus(colors: Palette, status: string, text: string = status): string {
  switch (status) {
    case 'success':
      return colors.green(text);
    case 'failed':
    case 'budget_exceeded':
      return colors.red(text);
    case 'canceled':
    case 'skipped':
      return colors.yellow(text);
    case 'running':
      return colors.cyan(text);
    default:
      return text;
  }
}
