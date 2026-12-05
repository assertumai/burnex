/**
 * Модель просмотра вывода шага без отрисовки: накопление строк, разбор
 * ANSI-раскраски, поиск и окно показа. Просмотрщик (`components/LogViewer`)
 * только держит прокрутку — правила здесь, где их проверяет тест.
 */

/**
 * Потолок строк в памяти вкладки. Демон отдаёт не больше мегабайта за раз, но
 * раскрытый вывод долгого шага дописывается часами: без потолка вкладка росла
 * бы без предела. Отброшенное начало называется словами над выводом.
 */
export const MAX_LOG_LINES = 50_000;

export interface LogBuffer {
  /** Строки по порядку; последняя — недописанная, если `partial`. */
  readonly lines: readonly string[];
  /** Последняя строка ещё не закончена переводом строки. */
  readonly partial: boolean;
  /** Номер первой сохранённой строки, с единицы: растёт, когда начало отброшено. */
  readonly first: number;
}

export const EMPTY_LOG: LogBuffer = { lines: [], partial: false, first: 1 };

/**
 * Возврат каретки без перевода строки — индикатор прогресса, перерисовывающий
 * строку: от строки остаётся то, что было бы видно в терминале, — последний
 * её вариант.
 */
export function settleLine(line: string): string {
  const body = line.endsWith('\r') ? line.slice(0, -1) : line;
  const at = body.lastIndexOf('\r');
  return at === -1 ? body : body.slice(at + 1);
}

/** Дописать пришедший кусок: недописанная строка продолжается, а не дублируется. */
export function appendLog(buffer: LogBuffer, chunk: string, maxLines: number = MAX_LOG_LINES): LogBuffer {
  if (chunk === '') return buffer;
  const parts = chunk.split('\n');
  const lines = buffer.lines.slice();
  if (buffer.partial) parts[0] = `${lines.pop() ?? ''}${parts[0] ?? ''}`;

  const tail = parts.pop() ?? '';
  for (const part of parts) lines.push(settleLine(part));
  const partial = tail !== '';
  if (partial) lines.push(tail);

  const dropped = Math.max(0, lines.length - maxLines);
  return {
    lines: dropped === 0 ? lines : lines.slice(dropped),
    partial,
    first: buffer.first + dropped,
  };
}

/** Весь накопленный текст без управляющих последовательностей — для буфера обмена. */
export function logText(buffer: LogBuffer): string {
  return buffer.lines.map((line) => stripAnsi(settleLine(line))).join('\n');
}

/**
 * Управляющие последовательности терминала: CSI (`ESC [ … буква`), OSC
 * (`ESC ] … BEL` или `ESC \`) и двухсимвольные. Раскраска (SGR, `…m`)
 * разбирается отдельно; всё прочее — движение курсора, очистка строки,
 * заголовок окна — в просмотре смысла не имеет и вырезается.
 */
const ANSI_PATTERN = /\u001b(?:\[[0-9;:?]*[ -/]*[@-~]|\][^\u0007\u001b]*(?:\u0007|\u001b\\)?|[@-Z\\-_])/g;

export function stripAnsi(text: string): string {
  return text.includes('\u001b') ? text.replace(ANSI_PATTERN, '') : text;
}

/** Кусок строки с одним оформлением. `fg` — номер цвета 0–15 палитры терминала. */
export interface AnsiSpan {
  readonly text: string;
  readonly fg?: number;
  readonly bold?: true;
  readonly dim?: true;
  readonly italic?: true;
  readonly underline?: true;
}

interface AnsiStyle {
  fg?: number;
  bold?: true;
  dim?: true;
  italic?: true;
  underline?: true;
}

/**
 * Применить параметры SGR к оформлению. Шестнадцать цветов палитры
 * сопоставляются теме (`stepOutput.css`); 256-цветный и полноцветный текст
 * остаётся цветом по умолчанию — произвольный цвет на фоне темы не обязан
 * читаться. Цвет фона не применяется по той же причине.
 */
function applySgr(style: AnsiStyle, params: readonly number[]): void {
  for (let index = 0; index < params.length; index += 1) {
    const code = params[index] ?? 0;
    if (code === 0) {
      delete style.fg;
      delete style.bold;
      delete style.dim;
      delete style.italic;
      delete style.underline;
    } else if (code === 1) style.bold = true;
    else if (code === 2) style.dim = true;
    else if (code === 3) style.italic = true;
    else if (code === 4) style.underline = true;
    else if (code === 22) {
      delete style.bold;
      delete style.dim;
    } else if (code === 23) delete style.italic;
    else if (code === 24) delete style.underline;
    else if (code >= 30 && code <= 37) style.fg = code - 30;
    else if (code >= 90 && code <= 97) style.fg = code - 90 + 8;
    else if (code === 39) delete style.fg;
    else if (code === 38 || code === 48) {
      // Расширенный цвет: `38;5;N` или `38;2;R;G;B` — параметры пропускаются.
      index += params[index + 1] === 5 ? 2 : params[index + 1] === 2 ? 4 : 0;
      if (code === 38) delete style.fg;
    }
  }
}

/** Строка, разбитая на куски оформления. Строка без ESC — один кусок, без разбора. */
export function parseAnsi(line: string): readonly AnsiSpan[] {
  if (!line.includes('\u001b')) return line === '' ? [] : [{ text: line }];

  const spans: AnsiSpan[] = [];
  const style: AnsiStyle = {};
  let last = 0;
  const push = (text: string): void => {
    if (text !== '') spans.push({ text, ...style });
  };

  for (const match of line.matchAll(ANSI_PATTERN)) {
    push(line.slice(last, match.index));
    last = match.index + match[0].length;
    const sequence = match[0];
    if (sequence.startsWith('\u001b[') && sequence.endsWith('m')) {
      const body = sequence.slice(2, -1);
      applySgr(style, body === '' ? [0] : body.split(/[;:]/).map((value) => Number(value) || 0));
    }
  }
  push(line.slice(last));
  return spans;
}

/** Совпадение поиска: строка (индекс в буфере) и отрезок её видимого текста. */
export interface LogMatch {
  readonly line: number;
  readonly start: number;
  readonly end: number;
}

/** Больше совпадений просмотрщик не считает: счётчик честно говорит «и больше». */
export const MAX_LOG_MATCHES = 5_000;

/**
 * Совпадения запроса по всему накопленному выводу, а не по видимому окну:
 * поиск, молча пропускающий неотрисованное, давал бы ложное «не найдено».
 * Ищется по видимому тексту — без управляющих последовательностей.
 */
export function findMatches(
  lines: readonly string[],
  query: string,
  limit: number = MAX_LOG_MATCHES,
): { readonly matches: readonly LogMatch[]; readonly capped: boolean } {
  const needle = query.toLowerCase();
  if (needle === '') return { matches: [], capped: false };

  const matches: LogMatch[] = [];
  for (let line = 0; line < lines.length; line += 1) {
    const text = stripAnsi(settleLine(lines[line] ?? '')).toLowerCase();
    let from = text.indexOf(needle);
    while (from !== -1) {
      if (matches.length === limit) return { matches, capped: true };
      matches.push({ line, start: from, end: from + needle.length });
      from = text.indexOf(needle, from + needle.length);
    }
  }
  return { matches, capped: false };
}

/**
 * С какого совпадения начать при новом запросе: первое на видимой строке или
 * ниже, а когда ниже ничего нет — последнее. Читатель журнала смотрит на его
 * конец, и «1 из 41» где-то в начале вывода увело бы его от места, где он был.
 */
export function nearestMatch(matches: readonly LogMatch[], fromLine: number): number {
  const after = matches.findIndex((match) => match.line >= fromLine);
  return after === -1 ? matches.length - 1 : after;
}

/** Кусок строки для показа: оформление и то, попадает ли он в совпадение поиска. */
export interface RenderedSpan extends AnsiSpan {
  readonly match?: 'match' | 'current';
}

/**
 * Наложить совпадения поиска на куски оформления: кусок режется по границам
 * совпадений, и подсветка не теряет цвет строки.
 */
export function markSpans(
  spans: readonly AnsiSpan[],
  ranges: readonly { readonly start: number; readonly end: number; readonly current: boolean }[],
): readonly RenderedSpan[] {
  if (ranges.length === 0) return spans;
  const out: RenderedSpan[] = [];
  let offset = 0;
  for (const span of spans) {
    const end = offset + span.text.length;
    let cursor = offset;
    for (const range of ranges) {
      if (range.end <= cursor || range.start >= end) continue;
      const from = Math.max(range.start, cursor);
      const to = Math.min(range.end, end);
      if (from > cursor) out.push({ ...span, text: span.text.slice(cursor - offset, from - offset) });
      out.push({ ...span, text: span.text.slice(from - offset, to - offset), match: range.current ? 'current' : 'match' });
      cursor = to;
    }
    if (cursor < end) out.push({ ...span, text: span.text.slice(cursor - offset) });
    offset = end;
  }
  return out;
}

/** Какие строки отрисовать и сколько места оставить над ними и под ними. */
export interface LogWindow {
  readonly start: number;
  readonly end: number;
  readonly padTop: number;
  readonly padBottom: number;
}

/**
 * Окно показа при строках равной высоты (перенос выключен): отрисовываются
 * только видимые строки с запасом, остальное место занимают отступы — длинный
 * вывод не кладёт в страницу десятки тысяч узлов.
 */
export function windowRange(
  scrollTop: number,
  viewportHeight: number,
  rowHeight: number,
  total: number,
  overscan: number = 30,
): LogWindow {
  const first = Math.floor(Math.max(0, scrollTop) / rowHeight);
  const visible = Math.ceil(viewportHeight / rowHeight);
  const start = Math.max(0, Math.min(total, first - overscan));
  const end = Math.max(start, Math.min(total, first + visible + overscan));
  return { start, end, padTop: start * rowHeight, padBottom: (total - end) * rowHeight };
}

/** Сколько строк показывается разом с переносом: высота строк там неизвестна, и окно — хвост. */
export const WRAP_CHUNK_LINES = 1_000;

/**
 * Первая показанная строка при включённом переносе: хвост в `WRAP_CHUNK_LINES`
 * строк, расширяемый читателем назад кусками. `extra` — сколько кусков он уже
 * попросил; `reveal` — строка, которую обязан показать поиск.
 */
export function wrapStart(total: number, extra: number, reveal?: number): number {
  const start = Math.max(0, total - WRAP_CHUNK_LINES * (extra + 1));
  return reveal === undefined ? start : Math.max(0, Math.min(start, reveal - 20));
}

/** Какой поток командного шага показать первым: у упавшего причина в `stderr`. */
export function initialStream(failed: boolean, stderrHasText: boolean, stdoutHasText: boolean): 'stdout' | 'stderr' {
  if (stderrHasText && (failed || !stdoutHasText)) return 'stderr';
  return 'stdout';
}
