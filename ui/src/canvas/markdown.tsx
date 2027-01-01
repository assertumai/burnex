import type { JSX, ReactNode } from 'react';

import { MermaidDiagram } from '../components/Mermaid';

/**
 * Markdown документа на доске: заголовки, списки, задачи, таблицы, цитаты, код,
 * диаграммы Mermaid. Строит элементы React, а не разметку строкой: HTML из
 * текста остаётся текстом, а доску правят и агенты.
 */

const INLINE = /(`+)(.+?)\1|\*\*(.+?)\*\*|__(.+?)__|~~(.+?)~~|\*([^\s*](?:.*?[^\s*])?)\*|(?<![\p{L}\p{N}_])_([^\s_](?:.*?[^\s_])?)_(?![\p{L}\p{N}_])|!?\[([^\]]*)\]\(([^()\s]+)\)|(https?:\/\/[^\s<>()]+[^\s<>().,;:!?])/gu;

/** Ссылка с доски ведёт только в сеть или почту: `javascript:` и соседи остаются текстом. */
function safeHref(href: string): string | undefined {
  return /^(https?:\/\/|mailto:)/i.test(href) ? href : undefined;
}

function link(href: string, label: ReactNode, key: number): ReactNode {
  const safe = safeHref(href);
  return safe === undefined ? (
    label
  ) : (
    <a key={key} href={safe} target="_blank" rel="noopener noreferrer">
      {label}
    </a>
  );
}

export function inline(text: string): ReactNode[] {
  const out: ReactNode[] = [];
  let at = 0;
  for (const match of text.matchAll(INLINE)) {
    if (match.index > at) out.push(text.slice(at, match.index));
    at = match.index + match[0].length;
    const [, , code, bold, bold2, struck, italic, italic2, label, href, bare] = match;
    const key = match.index;
    if (code !== undefined) out.push(<code key={key}>{code}</code>);
    else if (bold !== undefined || bold2 !== undefined) out.push(<strong key={key}>{inline((bold ?? bold2) as string)}</strong>);
    else if (struck !== undefined) out.push(<del key={key}>{inline(struck)}</del>);
    else if (italic !== undefined || italic2 !== undefined) out.push(<em key={key}>{inline((italic ?? italic2) as string)}</em>);
    else if (href !== undefined) out.push(link(href, label === '' ? href : label, key));
    else if (bare !== undefined) out.push(link(bare, bare, key));
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}

const ITEM = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/;
const FENCE = /^\s*(```+|~~~+)\s*(\S*)/;
const RULE = /^\s*([-*_])(\s*\1){2,}\s*$/;
const HEADING = /^(#{1,6})\s+(.*?)\s*#*$/;
const DIVIDER = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

function cells(line: string): string[] {
  return line.trim().replace(/^\||\|$/g, '').split('|').map((cell) => cell.trim());
}

interface Item {
  readonly depth: number;
  readonly mark: string;
  text: string;
}

/** Список из плоских строк с отступами. */
function list(items: readonly Item[], key: number): JSX.Element {
  const depth = (items[0] as Item).depth;
  const rows: { item: Item; inner: Item[] }[] = [];
  for (const item of items) {
    const last = rows[rows.length - 1];
    if (last !== undefined && item.depth > depth) last.inner.push(item);
    else rows.push({ item, inner: [] });
  }
  const body = rows.map(({ item, inner }, index) => {
    const task = /^\[([ xX])\]\s+(.*)$/s.exec(item.text);
    return (
      <li key={index} className={task === null ? undefined : 'cv-task'}>
        {task === null ? null : <input type="checkbox" checked={task[1] !== ' '} readOnly tabIndex={-1} />}
        {inline(task === null ? item.text : (task[2] as string))}
        {inner.length === 0 ? null : list(inner, 0)}
      </li>
    );
  });
  const mark = (items[0] as Item).mark;
  return /\d/.test(mark) ? (
    <ol key={key} start={Number.parseInt(mark, 10)}>
      {body}
    </ol>
  ) : (
    <ul key={key}>{body}</ul>
  );
}

export function Markdown({ text }: { readonly text: string }): JSX.Element {
  const lines = text.split('\n');
  const out: ReactNode[] = [];
  let at = 0;
  const line = (): string => lines[at] ?? '';
  while (at < lines.length) {
    const key = at;
    const fence = FENCE.exec(line());
    const heading = HEADING.exec(line());
    if (line().trim() === '') {
      at += 1;
    } else if (fence !== null) {
      const body: string[] = [];
      for (at += 1; at < lines.length && !line().trim().startsWith(fence[1] as string); at += 1) body.push(line());
      at += 1;
      const source = body.join('\n');
      out.push(fence[2] === 'mermaid' ? <MermaidDiagram key={key} source={source} /> : <pre key={key}><code>{source}</code></pre>);
    } else if (heading !== null) {
      const Tag = `h${(heading[1] as string).length}` as 'h1';
      out.push(<Tag key={key}>{inline(heading[2] as string)}</Tag>);
      at += 1;
    } else if (RULE.test(line())) {
      out.push(<hr key={key} />);
      at += 1;
    } else if (line().trimStart().startsWith('>')) {
      const body: string[] = [];
      for (; line().trimStart().startsWith('>'); at += 1) body.push(line().trimStart().replace(/^>\s?/, ''));
      out.push(<blockquote key={key}>{inline(body.join('\n'))}</blockquote>);
    } else if (line().includes('|') && DIVIDER.test(lines[at + 1] ?? '') && (lines[at + 1] ?? '').includes('-')) {
      const head = cells(line());
      const body: string[][] = [];
      for (at += 2; line().includes('|'); at += 1) body.push(cells(line()));
      out.push(
        <table key={key}>
          <thead><tr>{head.map((cell, index) => <th key={index}>{inline(cell)}</th>)}</tr></thead>
          <tbody>{body.map((row, index) => <tr key={index}>{head.map((_, column) => <td key={column}>{inline(row[column] ?? '')}</td>)}</tr>)}</tbody>
        </table>,
      );
    } else if (ITEM.test(line())) {
      const items: Item[] = [];
      for (; at < lines.length && line().trim() !== ''; at += 1) {
        const item = ITEM.exec(line());
        if (item !== null) items.push({ depth: (item[1] as string).replace(/\t/g, '  ').length, mark: item[2] as string, text: item[3] as string });
        else if (/^\s/.test(line())) (items[items.length - 1] as Item).text += ` ${line().trim()}`;
        else break;
      }
      out.push(list(items, key));
    } else {
      const body: string[] = [];
      do {
        body.push(line());
        at += 1;
      } while (at < lines.length && line().trim() !== '' && !FENCE.test(line()) && !HEADING.test(line()) && !ITEM.test(line()) && !line().trimStart().startsWith('>') && !RULE.test(line()));
      out.push(<p key={key}>{inline(body.join('\n'))}</p>);
    }
  }
  return <div className="cv-md">{out}</div>;
}
