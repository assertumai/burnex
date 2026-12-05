/**
 * Небольшое подмножество Markdown для реплик агента: заголовки, абзацы,
 * списки, цитаты, блоки кода, черта, таблицы GFM и строчная разметка (код, жирный, курсив,
 * ссылки). Разбор в данные, а не в HTML: компонент рисует их элементами React,
 * и текст агента никогда не попадает в разметку страницы как HTML — агент не
 * может подделать интерфейс витрины своей репликой.
 */

export type MdInline =
  | { readonly kind: 'text'; readonly text: string }
  | { readonly kind: 'code'; readonly text: string }
  | { readonly kind: 'strong'; readonly text: string }
  | { readonly kind: 'em'; readonly text: string }
  | { readonly kind: 'link'; readonly text: string; readonly href: string };

export type MdBlock =
  | { readonly kind: 'heading'; readonly level: 1 | 2 | 3; readonly text: string }
  | { readonly kind: 'paragraph'; readonly text: string }
  | { readonly kind: 'list'; readonly ordered: boolean; readonly items: readonly string[] }
  | { readonly kind: 'quote'; readonly text: string }
  | { readonly kind: 'code'; readonly lang?: string; readonly text: string }
  | { readonly kind: 'rule' }
  | {
      readonly kind: 'table';
      readonly align: readonly ('left' | 'center' | 'right' | undefined)[];
      readonly head: readonly string[];
      readonly rows: readonly (readonly string[])[];
    };

const FENCE = /^\s*(```|~~~)\s*([\w+-]*)\s*$/;
const HEADING = /^(#{1,6})\s+(.*)$/;
const BULLET = /^\s*[-*+]\s+(.*)$/;
const NUMBERED = /^\s*\d+[.)]\s+(.*)$/;
const RULE = /^\s*([-*_])(\s*\1){2,}\s*$/;
const QUOTE = /^\s*>\s?(.*)$/;
const TABLE_DELIMITER = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

/** Ячейки строки таблицы GFM; `\|` — вертикальная черта внутри ячейки. */
function tableCells(line: string): string[] {
  let body = line.trim();
  if (body.startsWith('|')) body = body.slice(1);
  if (body.endsWith('|') && !body.endsWith('\\|')) body = body.slice(0, -1);
  return body.split(/(?<!\\)\|/).map((cell) => cell.trim().replace(/\\\|/g, '|'));
}

/** Строка — шапка таблицы, если за ней строка разделителя с тем же числом колонок. */
function tableAt(lines: readonly string[], index: number): number | undefined {
  const head = lines[index] ?? '';
  const delimiter = lines[index + 1] ?? '';
  if (!head.includes('|') || !delimiter.includes('-') || !TABLE_DELIMITER.test(delimiter)) return undefined;
  const width = tableCells(head).length;
  return width > 0 && tableCells(delimiter).length === width ? width : undefined;
}

export function parseMarkdown(source: string): readonly MdBlock[] {
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  const blocks: MdBlock[] = [];
  let paragraph: string[] = [];

  const flush = (): void => {
    if (paragraph.length === 0) return;
    blocks.push({ kind: 'paragraph', text: paragraph.join('\n') });
    paragraph = [];
  };

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index] ?? '';
    const fence = FENCE.exec(line);
    if (fence !== null) {
      flush();
      const body: string[] = [];
      index += 1;
      while (index < lines.length && !(lines[index] ?? '').trim().startsWith(fence[1] ?? '```')) {
        body.push(lines[index] ?? '');
        index += 1;
      }
      const lang = fence[2];
      blocks.push({ kind: 'code', ...(lang === undefined || lang === '' ? {} : { lang }), text: body.join('\n') });
      continue;
    }
    if (line.trim() === '') {
      flush();
      continue;
    }
    const heading = HEADING.exec(line);
    if (heading !== null) {
      flush();
      const level = Math.min(3, heading[1]?.length ?? 1) as 1 | 2 | 3;
      blocks.push({ kind: 'heading', level, text: (heading[2] ?? '').trim() });
      continue;
    }
    if (RULE.test(line)) {
      flush();
      blocks.push({ kind: 'rule' });
      continue;
    }
    const bullet = BULLET.exec(line);
    const numbered = bullet === null ? NUMBERED.exec(line) : null;
    if (bullet !== null || numbered !== null) {
      flush();
      const ordered = numbered !== null;
      const pattern = ordered ? NUMBERED : BULLET;
      const items: string[] = [(bullet ?? numbered)?.[1] ?? ''];
      while (index + 1 < lines.length) {
        const next = lines[index + 1] ?? '';
        const item = pattern.exec(next);
        if (item !== null) {
          items.push(item[1] ?? '');
        } else if (next.trim() !== '' && /^\s{2,}/.test(next)) {
          // Продолжение пункта — строка с отступом.
          items[items.length - 1] = `${items[items.length - 1] ?? ''} ${next.trim()}`;
        } else {
          break;
        }
        index += 1;
      }
      blocks.push({ kind: 'list', ordered, items });
      continue;
    }
    const width = tableAt(lines, index);
    if (width !== undefined) {
      flush();
      const align = tableCells(lines[index + 1] ?? '').map((cell) =>
        cell.startsWith(':') && cell.endsWith(':') ? 'center' : cell.endsWith(':') ? 'right' : cell.startsWith(':') ? 'left' : undefined,
      );
      const head = tableCells(line);
      const rows: string[][] = [];
      index += 1;
      while (index + 1 < lines.length && (lines[index + 1] ?? '').includes('|') && (lines[index + 1] ?? '').trim() !== '') {
        const cells = tableCells(lines[index + 1] ?? '');
        rows.push(Array.from({ length: width }, (_, column) => cells[column] ?? ''));
        index += 1;
      }
      blocks.push({ kind: 'table', align, head, rows });
      continue;
    }
    const quote = QUOTE.exec(line);
    if (quote !== null) {
      flush();
      const body = [quote[1] ?? ''];
      while (index + 1 < lines.length) {
        const next = QUOTE.exec(lines[index + 1] ?? '');
        if (next === null) break;
        body.push(next[1] ?? '');
        index += 1;
      }
      blocks.push({ kind: 'quote', text: body.join('\n') });
      continue;
    }
    paragraph.push(line);
  }
  flush();
  return blocks;
}

/** Ссылка показывается ссылкой, только если ведёт по http(s): иные схемы остаются текстом. */
function safeHref(href: string): string | undefined {
  return /^https?:\/\//i.test(href.trim()) ? href.trim() : undefined;
}

// Курсив и жирный через подчёркивание — только на границе слова: `file_path_name` остаётся именем.
const INLINE =
  /(`+)([^`]+?)\1|\*\*([^*]+?)\*\*|(?<!\w)__([^_]+?)__(?!\w)|\*([^*\s][^*]*?)\*|(?<!\w)_([^_\s][^_]*?)_(?!\w)|(!?)\[([^\]]*)\]\(([^)\s]+)\)/g;

export function parseInline(text: string): readonly MdInline[] {
  const out: MdInline[] = [];
  let last = 0;
  for (const match of text.matchAll(INLINE)) {
    const at = match.index ?? 0;
    if (at > last) out.push({ kind: 'text', text: text.slice(last, at) });
    if (match[2] !== undefined) out.push({ kind: 'code', text: match[2] });
    else if (match[3] !== undefined || match[4] !== undefined) out.push({ kind: 'strong', text: match[3] ?? match[4] ?? '' });
    else if (match[5] !== undefined || match[6] !== undefined) out.push({ kind: 'em', text: match[5] ?? match[6] ?? '' });
    else if (match[8] !== undefined && match[9] !== undefined) {
      // Картинка документа не грузится: показывается ссылкой с подписью.
      const href = safeHref(match[9]);
      const label = match[7] === '!' ? `image: ${match[8] === '' ? match[9] : match[8]}` : match[8];
      out.push(href === undefined ? { kind: 'text', text: match[0] } : { kind: 'link', text: label, href });
    }
    last = at + match[0].length;
  }
  if (last < text.length) out.push({ kind: 'text', text: text.slice(last) });
  return out;
}
