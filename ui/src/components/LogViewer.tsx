import { useEffect, useLayoutEffect, useMemo, useRef, useState, type JSX, type KeyboardEvent } from 'react';

import { Button, Icon, Input, Tooltip, toast } from '@burnex/ui';
import {
  WRAP_CHUNK_LINES,
  findMatches,
  logText,
  markSpans,
  nearestMatch,
  parseAnsi,
  settleLine,
  stripAnsi,
  windowRange,
  wrapStart,
  type LogBuffer,
  type LogMatch,
  type RenderedSpan,
} from '../logView';
import { TABLET_VIEWPORT_QUERY } from '../viewport';
import './stepOutput.css';

/**
 * Просмотр потока вывода: номера строк, поиск по всему накопленному тексту,
 * перенос, копирование, слежение за концом и окно показа.
 *
 * Слежение включено, пока читатель стоит у конца: новый вывод прокручивает
 * вид сам. Прокрутка вверх его снимает — вид больше не уезжает из-под глаз, —
 * а вернуться к концу можно кнопкой «Jump to latest» или клавишей End.
 *
 * Без переноса строки одной высоты, и отрисовываются только видимые
 * (`windowRange`); с переносом высота неизвестна, и показывается хвост,
 * который читатель расширяет назад кусками (`wrapStart`).
 */

/** Высота строки без переноса — та же, что `--log-row` в `stepOutput.css`. */
const ROW_HEIGHT = 20;
/** Высота вида до первого измерения: статический рендер и первый кадр. */
const DEFAULT_VIEWPORT = 480;
/** Ближе этого к концу вид считается стоящим у конца. */
const PIN_SLACK = 12;
const WRAP_STORAGE_KEY = 'burnex.log.wrap';

/**
 * Перенос строк: выбор человека, а без него — по ширине окна. На телефоне
 * и планшете лог стоит в узкой колонке, длинная строка stderr без переноса
 * уходила за край рамки, и причину отказа приходилось искать прокруткой вбок.
 */
function storedWrap(): boolean {
  try {
    const stored = typeof localStorage === 'undefined' ? null : localStorage.getItem(WRAP_STORAGE_KEY);
    if (stored !== null) return stored === '1';
  } catch {
    // Хранилище недоступно: решает ширина окна.
  }
  return typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia(TABLET_VIEWPORT_QUERY).matches;
}

function spanClass(span: RenderedSpan): string | undefined {
  const classes: string[] = [];
  if (span.fg !== undefined) classes.push(`ansi-${span.fg}`);
  if (span.bold === true) classes.push('ansi-bold');
  if (span.dim === true) classes.push('ansi-dim');
  if (span.italic === true) classes.push('ansi-italic');
  if (span.underline === true) classes.push('ansi-underline');
  return classes.length === 0 ? undefined : classes.join(' ');
}

function Row({
  number,
  text,
  ranges,
  gutter,
}: {
  readonly number: number;
  readonly text: string;
  readonly ranges: readonly { readonly start: number; readonly end: number; readonly current: boolean }[];
  readonly gutter: number;
}): JSX.Element {
  const spans = markSpans(parseAnsi(settleLine(text)), ranges);
  return (
    <div className="log-row" data-line={number}>
      {/* Номер строки не выделяется: скопированный текст остаётся выводом шага. */}
      <span className="log-n" style={{ width: `${gutter}ch` }} aria-hidden="true">
        {number}
      </span>
      <span className="log-text">
        {spans.map((span, index) =>
          span.match === undefined ? (
            <span key={index} className={spanClass(span)}>
              {span.text}
            </span>
          ) : (
            <mark key={index} className={span.match === 'current' ? 'log-match current' : 'log-match'}>
              {span.text}
            </mark>
          ),
        )}
      </span>
    </div>
  );
}

export function LogViewer({
  buffer,
  label,
  live,
}: {
  readonly buffer: LogBuffer;
  /** Имя вида для вспомогательных технологий: «stdout of step build». */
  readonly label: string;
  /** Вывод ещё пишется: слово у счётчика строк и объявление новых строк. */
  readonly live: boolean;
}): JSX.Element {
  const [wrap, setWrap] = useState(storedWrap);
  const [query, setQuery] = useState('');
  const [current, setCurrent] = useState(0);
  const [pinned, setPinned] = useState(true);
  const [view, setView] = useState({ top: 0, height: DEFAULT_VIEWPORT });
  const [extra, setExtra] = useState(0);
  /** Сколько строк было, когда читатель ушёл от конца, — для счётчика новых. */
  const [seen, setSeen] = useState(0);
  const scroller = useRef<HTMLDivElement | null>(null);

  const total = buffer.lines.length;
  const { matches, capped } = useMemo(() => findMatches(buffer.lines, query), [buffer, query]);
  const active = matches.length === 0 ? undefined : matches[Math.min(current, matches.length - 1)];
  const byLine = useMemo(() => {
    const index = new Map<number, LogMatch[]>();
    for (const match of matches) {
      const list = index.get(match.line);
      if (list === undefined) index.set(match.line, [match]);
      else list.push(match);
    }
    return index;
  }, [matches]);
  const gutter = String(buffer.first + Math.max(0, total - 1)).length;
  const longest = useMemo(
    () => buffer.lines.reduce((max, line) => Math.max(max, stripAnsi(line).length), 0),
    [buffer],
  );

  // У конца окно считается от конца, а не от запомненной прокрутки: новый
  // вывод виден тем же кадром, что и пришёл, без кадра со старым окном.
  const bottomTop = Math.max(0, total * ROW_HEIGHT - view.height);
  const range = wrap
    ? { start: wrapStart(total, extra, active?.line), end: total, padTop: 0, padBottom: 0 }
    : windowRange(pinned ? bottomTop : view.top, view.height, ROW_HEIGHT, total);

  useLayoutEffect(() => {
    const element = scroller.current;
    if (element === null || !pinned) return;
    element.scrollTop = element.scrollHeight;
  }, [pinned, total, buffer, wrap]);

  useEffect(() => {
    const element = scroller.current;
    if (element === null) return undefined;
    const measure = (): void => setView((prev) => (prev.height === element.clientHeight ? prev : { ...prev, height: element.clientHeight }));
    measure();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const onScroll = (): void => {
    const element = scroller.current;
    if (element === null) return;
    const atEnd = element.scrollHeight - element.scrollTop - element.clientHeight <= PIN_SLACK;
    if (!atEnd && pinned) setSeen(total);
    setPinned(atEnd);
    setView({ top: element.scrollTop, height: element.clientHeight });
  };

  const jumpToLatest = (): void => {
    setPinned(true);
    const element = scroller.current;
    if (element !== null) element.scrollTop = element.scrollHeight;
  };

  /** Показать совпадение: снять слежение и подвести строку к верхней трети вида. */
  const reveal = (index: number, match: LogMatch | undefined = matches[index]): void => {
    if (match === undefined) return;
    setCurrent(index);
    if (pinned) setSeen(total);
    setPinned(false);
    const element = scroller.current;
    if (element === null || wrap) return;
    const top = Math.max(0, match.line * ROW_HEIGHT - element.clientHeight / 3);
    element.scrollTop = top;
    setView({ top, height: element.clientHeight });
  };

  // С переносом высота строк неизвестна: строка совпадения находится в
  // отрисованном и подводится средствами браузера.
  useEffect(() => {
    if (!wrap || active === undefined || pinned) return;
    scroller.current
      ?.querySelector(`[data-line="${buffer.first + active.line}"]`)
      ?.scrollIntoView({ block: 'center' });
  }, [wrap, active?.line, current, pinned]);

  /**
   * Верхняя видимая строка при переносе. Высота строк там неизвестна, поэтому
   * она читается из отрисованного: первая строка, чей низ ниже края прокрутки.
   * У конца вывода видимым считается его хвост.
   */
  const wrappedTopLine = (rows: number): number => {
    const element = scroller.current;
    if (pinned || element === null) return Math.max(0, total - rows);
    for (const row of element.querySelectorAll<HTMLElement>('.log-row')) {
      if (row.offsetTop + row.offsetHeight > element.scrollTop) return Number(row.dataset['line']) - buffer.first;
    }
    return Math.max(0, total - rows);
  };

  /**
   * Новый запрос начинает с совпадения рядом с тем, что читатель видит: вид не
   * уезжает в начало вывода, пока совпадение есть на экране. Выбор делается
   * в обработчике ввода, а не эффектом после отрисовки: иначе один кадр показал
   * бы прежнее совпадение, и вид с переносом успел бы к нему уехать.
   */
  const search = (value: string): void => {
    setQuery(value);
    const found = findMatches(buffer.lines, value).matches;
    if (found.length === 0) {
      setCurrent(0);
      return;
    }
    const rows = Math.floor(view.height / ROW_HEIGHT);
    const topLine = wrap ? wrappedTopLine(rows) : Math.floor((pinned ? bottomTop : view.top) / ROW_HEIGHT);
    const index = nearestMatch(found, topLine);
    const line = found[index]?.line ?? 0;
    if (!wrap && line >= topLine && line < topLine + rows) setCurrent(index);
    else reveal(index, found[index]);
  };

  const step = (delta: number): void => {
    if (matches.length === 0) return;
    reveal((Math.min(current, matches.length - 1) + delta + matches.length) % matches.length);
  };

  const onSearchKey = (event: KeyboardEvent<HTMLInputElement>): void => {
    if (event.key === 'Enter') {
      event.preventDefault();
      step(event.shiftKey ? -1 : 1);
    } else if (event.key === 'Escape' && query !== '') {
      event.preventDefault();
      search('');
    }
  };

  const onViewKey = (event: KeyboardEvent<HTMLDivElement>): void => {
    if (event.key === 'End') {
      event.preventDefault();
      jumpToLatest();
    } else if (event.key === 'Home') {
      event.preventDefault();
      setPinned(false);
      setSeen(total);
      if (scroller.current !== null) scroller.current.scrollTop = 0;
    }
  };

  const toggleWrap = (): void => {
    const next = !wrap;
    setWrap(next);
    try {
      localStorage.setItem(WRAP_STORAGE_KEY, next ? '1' : '0');
    } catch {
      // Хранилище недоступно (приватный режим): выбор живёт до перезагрузки.
    }
  };

  const copy = (): void => {
    if (typeof navigator === 'undefined' || navigator.clipboard === undefined) {
      toast({ title: 'Copy failed', description: 'The clipboard is not available here — select the text instead.', variant: 'error' });
      return;
    }
    navigator.clipboard.writeText(logText(buffer)).then(
      () => toast({ title: `Copied ${total.toLocaleString('en-US')} ${total === 1 ? 'line' : 'lines'}`, id: 'log-copy' }),
      () => toast({ title: 'Copy failed', description: 'Select the text instead.', variant: 'error', id: 'log-copy' }),
    );
  };

  const rangesOf = (line: number): { start: number; end: number; current: boolean }[] =>
    (byLine.get(line) ?? []).map((match) => ({ start: match.start, end: match.end, current: match === active }));

  const matchCount =
    query === ''
      ? ''
      : matches.length === 0
        ? 'No matches'
        : `${Math.min(current, matches.length - 1) + 1} of ${matches.length}${capped ? '+' : ''}`;
  const fresh = Math.max(0, total - seen);

  return (
    <div className="log-viewer">
      <div className="log-toolbar">
        <Input
          type="search"
          className="log-search"
          placeholder="Search"
          aria-label={`Search in ${label}`}
          value={query}
          onChange={(event) => {
            search(event.target.value);
          }}
          onKeyDown={onSearchKey}
        />
        <span className="log-count" role="status" aria-live="polite">
          {matchCount}
        </span>
        {query === '' ? null : (
          <>
            <Button size="icon" variant="ghost" className="sc-button--sm" disabled={matches.length === 0} aria-label="Previous match" onClick={() => step(-1)}>
              <Icon name="arrow-up" size={14} />
            </Button>
            <Button size="icon" variant="ghost" className="sc-button--sm" disabled={matches.length === 0} aria-label="Next match" onClick={() => step(1)}>
              <Icon name="arrow-down" size={14} />
            </Button>
          </>
        )}
        <span className="log-spacer" />
        <span className="log-lines">
          {total.toLocaleString('en-US')} {total === 1 ? 'line' : 'lines'}
          {live ? ' · live' : ''}
        </span>
        <Tooltip content={wrap ? 'Stop wrapping long lines' : 'Wrap long lines'} decorative>
          <Button size="sm" variant="ghost" aria-pressed={wrap} onClick={toggleWrap}>
            Wrap
          </Button>
        </Tooltip>
        <Tooltip content="Copy the whole output" side="left" decorative>
          <Button size="icon" variant="ghost" className="sc-button--sm" aria-label="Copy" onClick={copy}>
            <Icon name="copy" size={14} />
          </Button>
        </Tooltip>
      </div>

      {buffer.first > 1 ? (
        <div className="truncated">
          Output truncated — showing the last {total.toLocaleString('en-US')} lines; the first{' '}
          {(buffer.first - 1).toLocaleString('en-US')} were dropped from this view.
        </div>
      ) : null}

      <div className="log-frame">
        <div
          ref={scroller}
          className={wrap ? 'log-view wrap' : 'log-view'}
          role="log"
          aria-label={label}
          aria-live="off"
          tabIndex={0}
          onScroll={onScroll}
          onKeyDown={onViewKey}
        >
          {wrap && range.start > 0 ? (
            <div className="log-earlier">
              <Button size="sm" variant="link" onClick={() => setExtra((value) => value + 1)}>
                Show {Math.min(WRAP_CHUNK_LINES, range.start).toLocaleString('en-US')} earlier lines
              </Button>{' '}
              <span className="small dim">({range.start.toLocaleString('en-US')} above)</span>
            </div>
          ) : null}
          <div
            className="log-sizer"
            style={
              wrap
                ? undefined
                : { paddingTop: range.padTop, paddingBottom: range.padBottom, minWidth: `calc(${longest + gutter}ch + 2.4rem)` }
            }
          >
            {buffer.lines.slice(range.start, range.end).map((line, offset) => {
              const index = range.start + offset;
              return (
                <Row
                  // Ключ — номер строки в выводе: окно сдвигается, а строка остаётся собой.
                  key={buffer.first + index}
                  number={buffer.first + index}
                  text={line}
                  ranges={query === '' ? [] : rangesOf(index)}
                  gutter={gutter}
                />
              );
            })}
          </div>
        </div>
        {pinned ? null : (
          <Button size="sm" variant="primary" className="log-jump" onClick={jumpToLatest}>
            Jump to latest{live && fresh > 0 ? ` · ${fresh.toLocaleString('en-US')} new` : ''}
          </Button>
        )}
      </div>
    </div>
  );
}
