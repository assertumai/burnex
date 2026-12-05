import { useEffect, useLayoutEffect, useMemo, useRef, useState, type JSX } from 'react';

import { Alert, AlertDescription, Button, EmptyState, Icon, StatusIcon } from '@burnex/ui';
import { fetchStepOutput, type StepOutputStream } from '../api';
import { fmtBytes, fmtCost, fmtTokens } from '../format';
import { EMPTY_LOG, appendLog, initialStream, type LogBuffer } from '../logView';
import {
  mergeToolOutcomes,
  parseTranscript,
  toolSummary,
  trajectory,
  type ToolCallEntry,
  type ToolResultEntry,
  type Trajectory,
  type TranscriptEntry,
  type TurnItem,
} from '../transcript';
import { LogViewer } from './LogViewer';
import { Markdown } from './Markdown';
import './stepOutput.css';

/**
 * Показ вывода шага: разобранный ход агентского шага или два помеченных
 * потока командного, с живым дописыванием, пока окно раскрыто.
 *
 * Опрос по смещению, не поток событий (design.md, Решение 4): раз в секунду,
 * пока раскрыто и демон не назвал вывод завершённым (Решение 5). Крупный файл
 * приходит с конца (Решение 8); режем всегда с хвоста — в отличие от
 * `FileView`, здесь смысла показывать начало нет: причина того, что шаг
 * делает, всегда в последних строках.
 */

const POLL_MS = 1000;

/** Сколько реплик хода агента показывается разом; прежние открываются кусками по столько же. */
export const TRANSCRIPT_CHUNK = 100;

interface RawStream {
  readonly log: LogBuffer;
  readonly exists: boolean;
  readonly bytes: number;
  readonly truncatedFrom?: number;
}

const EMPTY_RAW: RawStream = { log: EMPTY_LOG, exists: false, bytes: 0 };

/** Дописать пришедший кусок потока; `restarted` — файл усечён или заменён, начинаем с него. */
function appendRaw(prev: RawStream, chunk: StepOutputStream | undefined): RawStream {
  if (chunk === undefined) return prev;
  const base = chunk.restarted ? EMPTY_RAW : prev;
  // Признак усечения приходит один раз — с тем куском, что отдан с конца.
  // Следующие куски обычные, и брать признак только из них значило бы снять
  // плашку через секунду после раскрытия, оставив текст обрезанным с начала:
  // читатель принял бы обрубок за полный вывод.
  const truncatedFrom = chunk.truncatedFrom ?? base.truncatedFrom;
  return {
    log: appendLog(base.log, chunk.content),
    exists: chunk.exists,
    bytes: chunk.bytes,
    ...(truncatedFrom === undefined ? {} : { truncatedFrom }),
  };
}

/** Первая показанная реплика хода: хвост в `TRANSCRIPT_CHUNK`, расширенный читателем на `extra` кусков. */
export function transcriptStart(total: number, extra: number): number {
  return Math.max(0, total - TRANSCRIPT_CHUNK * (extra + 1));
}

/**
 * Плотность хода (P24 «Transcript verbosity levels»): `summary` — реплики и
 * однострочные вызовы; `normal` — плюс свёрнутые размышления и неразобранные
 * строки; `everything` — всё раскрыто, с входами и исходами вызовов и
 * служебными записями потока. Выбор помнится в
 * браузере: читатель, которому нужен разбор, не переключает его на каждом шаге.
 */
export type TranscriptDensity = 'summary' | 'normal' | 'everything';

export const TRANSCRIPT_DENSITIES: readonly TranscriptDensity[] = ['summary', 'normal', 'everything'];

const DENSITY_STORAGE_KEY = 'burnex.transcript.density';

const DENSITY_LABEL: Readonly<Record<TranscriptDensity, string>> = {
  summary: 'Summary',
  normal: 'Normal',
  everything: 'Everything',
};

export function storedDensity(): TranscriptDensity {
  try {
    const value = typeof localStorage === 'undefined' ? null : localStorage.getItem(DENSITY_STORAGE_KEY);
    return value === 'summary' || value === 'everything' ? value : 'normal';
  } catch {
    return 'normal';
  }
}

function storeDensity(value: TranscriptDensity): void {
  try {
    localStorage.setItem(DENSITY_STORAGE_KEY, value);
  } catch {
    // Хранилище недоступно (приватный режим): выбор живёт до перезагрузки.
  }
}

/** Вход или исход вызова инструмента: текст как есть, иначе разложенный JSON. */
function payloadText(value: unknown): string {
  if (typeof value === 'string') return value;
  if (Array.isArray(value) && value.every((part) => typeof (part as { text?: unknown }).text === 'string')) {
    return value.map((part) => (part as { text: string }).text).join('\n');
  }
  return JSON.stringify(value, null, 2) ?? '';
}

/** Вызов инструмента одной строкой: имя и главный аргумент; раскрывается во вход и исход. */
function ToolRow({
  call,
  open,
  live,
}: {
  readonly call: ToolCallEntry | ToolResultEntry;
  readonly open: boolean;
  readonly live: boolean;
}): JSX.Element {
  const outcome = call.kind === 'tool_call' ? call.outcome : call.outcome;
  const error = outcome?.isError === true;
  const argument = call.kind === 'tool_call' ? toolSummary(call.input) : '';
  return (
    <details className={error ? 'tr-tool error' : 'tr-tool'} open={open}>
      <summary>
        <Icon name={call.kind === 'tool_call' && call.name === 'Bash' ? 'terminal' : 'wrench'} size={13} className="tr-tool-icon" />
        <span className="tr-tool-name">{call.kind === 'tool_call' ? call.name : 'tool result'}</span>
        <span className="tr-tool-arg">{argument}</span>
        {error ? <StatusIcon kind="failed" size={13} label="error" /> : null}
        {outcome === undefined && call.kind === 'tool_call' ? (
          live ? <StatusIcon kind="running" size={13} label="running" /> : <span className="tr-note">no outcome</span>
        ) : null}
      </summary>
      <div className="tr-tool-body">
        {call.kind === 'tool_call' ? (
          <>
            <div className="tr-label">Input</div>
            <pre>{payloadText(call.input)}</pre>
          </>
        ) : null}
        {outcome === undefined ? null : (
          <>
            <div className="tr-label">{error ? 'Error' : 'Output'}</div>
            <pre>{payloadText(outcome.content)}</pre>
          </>
        )}
      </div>
    </details>
  );
}

/**
 * Показана ли запись на выбранной плотности. Служебная запись потока
 * (`rate_limit_event`, подвиды `system`) — только на полной: настоящий CLI шлёт
 * их на каждом ходу, и на обычной плотности они заслоняли бы реплики сырым JSON.
 */
export function turnItemVisible(item: TurnItem, density: TranscriptDensity): boolean {
  if (item.kind === 'thinking') return density !== 'summary';
  if (item.kind === 'raw') return item.service === true ? density === 'everything' : density !== 'summary';
  return true;
}

/** Итог, дословно повторяющий последнюю реплику, отдельным блоком не показывается. */
export function resultRepeatsLastReply(view: Trajectory): boolean {
  const result = view.result?.text?.trim();
  if (result === undefined) return false;
  const last = view.turns.at(-1)?.items.findLast((item) => item.kind === 'text');
  return last?.kind === 'text' && last.text.trim() === result;
}

function TurnItemView({
  item,
  density,
  live,
}: {
  readonly item: TurnItem;
  readonly density: TranscriptDensity;
  readonly live: boolean;
}): JSX.Element | null {
  switch (item.kind) {
    case 'text':
      return <Markdown text={item.text} className="tr-text" />;
    case 'thinking':
      return (
        <details className="tr-thinking" open={density === 'everything'}>
          <summary>Thinking</summary>
          <div className="tr-thinking-body">{item.text}</div>
        </details>
      );
    case 'raw':
      return <pre className="tr-raw">{item.line}</pre>;
    case 'tools': {
      const open = density === 'everything';
      if (item.calls.length === 1) {
        const [call] = item.calls;
        return call === undefined ? null : <ToolRow call={call} open={open} live={live} />;
      }
      const errors = item.calls.filter((call) => call.outcome?.isError === true).length;
      return (
        <details className="tr-group" open={open}>
          <summary>
            <Icon name={item.name === 'Bash' ? 'terminal' : 'wrench'} size={13} className="tr-tool-icon" />
            <span className="tr-tool-name">{item.name}</span>
            <span className="tr-count">× {item.calls.length}</span>
            <span className="tr-tool-arg">
              {item.calls
                .map((call) => (call.kind === 'tool_call' ? toolSummary(call.input) : ''))
                .filter((text) => text !== '')
                .slice(0, 3)
                .join(', ')}
            </span>
            {errors === 0 ? null : <StatusIcon kind="failed" size={13} label={`${errors} failed`} />}
          </summary>
          <div className="tr-group-body">
            {item.calls.map((call, index) => (
              <ToolRow key={index} call={call} open={open} live={live} />
            ))}
          </div>
        </details>
      );
    }
  }
}

/** Сводка хода одной строкой: модель, реплики, вызовы, расход шага. */
export interface TranscriptFacts {
  readonly model?: string | undefined;
  readonly tokens?: number | null | undefined;
  readonly costUsd?: number | null | undefined;
  readonly costSource?: string | undefined;
}

/** Усечение на стороне демона: файл крупнее потолка отдан с конца, и об этом сказано словами. */
function TruncatedNote({ stream }: { readonly stream: RawStream }): JSX.Element | null {
  if (stream.truncatedFrom === undefined) return null;
  return (
    <div className="truncated">
      Output truncated — showing the last 1 MB of {fmtBytes(stream.bytes)}; the beginning is cut off.
    </div>
  );
}

/**
 * Ход агентского шага по репликам: реплика модели Markdown-ом, вызовы
 * инструментов строками, подряд идущие вызовы одного инструмента — группой,
 * размышления свёрнуты. Показывается хвост, расширяемый назад кусками;
 * слежение за концом то же, что у потока: у конца вид идёт за новыми
 * записями, выше — стоит на месте.
 */
export function Transcript({
  entries,
  stream = EMPTY_RAW,
  live,
  facts,
}: {
  readonly entries: readonly TranscriptEntry[];
  /** Поток, из которого разобран ход, — ради отметки об усечении. */
  readonly stream?: RawStream;
  readonly live: boolean;
  readonly facts?: TranscriptFacts | undefined;
}): JSX.Element {
  const [extra, setExtra] = useState(0);
  const [pinned, setPinned] = useState(true);
  const [density, setDensity] = useState<TranscriptDensity>(storedDensity);
  const scroller = useRef<HTMLDivElement | null>(null);

  const view = useMemo(() => trajectory(entries), [entries]);
  const start = transcriptStart(view.turns.length, extra);
  const sessionModel = view.session?.data.model;
  const model = facts?.model ?? (typeof sessionModel === 'string' ? sessionModel : undefined);

  useLayoutEffect(() => {
    const element = scroller.current;
    if (element !== null && pinned) element.scrollTop = element.scrollHeight;
  }, [entries, pinned, density]);

  const onScroll = (): void => {
    const element = scroller.current;
    if (element === null) return;
    setPinned(element.scrollHeight - element.scrollTop - element.clientHeight <= 12);
  };

  const choose = (value: TranscriptDensity): void => {
    setDensity(value);
    storeDensity(value);
  };

  const figures = [
    model,
    `${view.turns.length} ${view.turns.length === 1 ? 'turn' : 'turns'}`,
    `${view.toolCalls} tool ${view.toolCalls === 1 ? 'call' : 'calls'}`,
    facts?.tokens === null || facts?.tokens === undefined || facts.tokens === 0 ? undefined : `${fmtTokens(facts.tokens)} tokens`,
    facts?.costUsd === null || facts?.costUsd === undefined ? undefined : fmtCost(facts.costUsd, facts.costSource),
  ].filter((value): value is string => value !== undefined);

  return (
    <div className="transcript-view">
      <div className="tr-head">
        <span className="tr-facts">{figures.join(' · ')}</span>
        <div className="tr-density" role="group" aria-label="Transcript detail">
          {TRANSCRIPT_DENSITIES.map((value) => (
            <button
              key={value}
              type="button"
              className="tr-density-option"
              aria-pressed={value === density}
              onClick={() => choose(value)}
            >
              {DENSITY_LABEL[value]}
            </button>
          ))}
        </div>
      </div>
      <div className="log-frame">
        <div
          ref={scroller}
          className="transcript"
          role="log"
          aria-label="Agent transcript"
          aria-live="off"
          tabIndex={0}
          onScroll={onScroll}
          onKeyDown={(event) => {
            if (event.key !== 'End') return;
            event.preventDefault();
            setPinned(true);
          }}
        >
          <TruncatedNote stream={stream} />
          {density === 'everything' && view.session !== undefined ? (
            <div className="tr-session">
              Session started{model === undefined ? '' : ` · ${model}`}
            </div>
          ) : null}
          {start === 0 ? null : (
            <div className="log-earlier">
              <Button size="sm" variant="link" onClick={() => setExtra((value) => value + 1)}>
                Show {Math.min(TRANSCRIPT_CHUNK, start)} earlier turns
              </Button>{' '}
              <span className="small dim">({start} above)</span>
            </div>
          )}
          {view.turns.slice(start).map((turn) => {
            const items = turn.items.filter((item) => turnItemVisible(item, density));
            // Ход из одних скрытых записей не оставляет пустой строки с номером.
            if (items.length === 0) return null;
            return (
              <section key={turn.key} className="tr-turn" aria-label={`Turn ${turn.number}`}>
                <span className="tr-turn-number" aria-hidden="true">
                  {turn.number}
                </span>
                <div className="tr-turn-body">
                  {items.map((item) => (
                    <TurnItemView key={item.key} item={item} density={density} live={live} />
                  ))}
                </div>
              </section>
            );
          })}
          {view.result?.text === undefined || view.result.text.trim() === '' || resultRepeatsLastReply(view) ? null : (
            <section className="tr-result" aria-label="Result">
              <div className="tr-label">Result</div>
              <Markdown text={view.result.text} />
            </section>
          )}
          {live ? <div className="transcript-live small dim">Waiting for the agent’s next message…</div> : null}
        </div>
        {pinned ? null : (
          <Button size="sm" variant="primary" className="log-jump" onClick={() => setPinned(true)}>
            Jump to latest
          </Button>
        )}
      </div>
    </div>
  );
}

/** Два потока командного шага — вкладками: виден один, у упавшего шага первым `stderr`. */
function Streams({
  stdout,
  stderr,
  failed,
  live,
  stepId,
}: {
  readonly stdout: RawStream;
  readonly stderr: RawStream;
  readonly failed: boolean;
  readonly live: boolean;
  readonly stepId: string;
}): JSX.Element {
  // undefined — читатель поток не выбирал, и первым показан тот, где причина.
  const [picked, setPicked] = useState<'stdout' | 'stderr' | undefined>(undefined);
  const shown = picked ?? initialStream(failed, stderr.log.lines.length > 0, stdout.log.lines.length > 0);
  const stream = shown === 'stdout' ? stdout : stderr;

  return (
    <div className="stream-block">
      <div className="stream-tabs" role="tablist" aria-label="Output stream">
        {(['stdout', 'stderr'] as const).map((name) => {
          const lines = (name === 'stdout' ? stdout : stderr).log.lines.length;
          return (
            <button
              key={name}
              type="button"
              role="tab"
              className={name === shown ? 'stream-tab active' : 'stream-tab'}
              aria-selected={name === shown}
              onClick={() => setPicked(name)}
            >
              {name} <span className="dim">{lines === 0 ? 'empty' : lines.toLocaleString('en-US')}</span>
            </button>
          );
        })}
      </div>
      <TruncatedNote stream={stream} />
      {!stream.exists ? (
        <p className="stream-empty">No {shown} file.</p>
      ) : stream.log.lines.length === 0 ? (
        <p className="stream-empty">{shown} is empty.</p>
      ) : (
        <LogViewer key={shown} buffer={stream.log} label={`${shown} of step ${stepId}`} live={live} />
      )}
    </div>
  );
}

export function StepOutput({
  address,
  jobId,
  stepId,
  kind,
  pass,
  participant,
  round,
  thread,
  defaultOpen = false,
  open: controlledOpen,
  onOpenChange,
  failed = false,
  initialAttempt,
  onAttemptChange,
  toggle = true,
  facts,
}: {
  readonly address: string;
  readonly jobId: string;
  readonly stepId: string;
  /**
   * Проход цикла участника. Не задан — читается последний, как у работы вне
   * цикла: RunDetail не передаёт его, пока выбран последний проход.
   */
  readonly pass?: number;
  /**
   * Вид шага: разбор ленты агента против сырого текста. Шаг плагинного вида
   * читается как командный — исполнитель вклада пишет `stdout.log` попытки
   * тем же именем, что и процесс командного шага.
   */
  readonly kind: 'agent' | 'run' | 'script' | 'plugin' | 'review' | 'discuss';
  /**
   * Вызов участника шага `review` (`review-defend`): его ход разбирается тем
   * же представлением, что и агентский шаг; `round` — ответ этого раунда,
   * `thread` с `round` — ход защитника в ветке ревьюера.
   */
  readonly participant?: string;
  readonly round?: number;
  readonly thread?: string;
  /** Раскрыть сразу — ход участника открывают выбором, второй щелчок лишний. */
  readonly defaultOpen?: boolean;
  /**
   * Раскрытость, которой управляет страница: выбранный шаг раскрыт без
   * щелчка, и слежение за идущим шагом переносит раскрытие вместе с выбором.
   * Не задана — окно помнит своё состояние само.
   */
  readonly open?: boolean;
  readonly onOpenChange?: (open: boolean) => void;
  /** Шаг упал: у командного шага первым показан `stderr`. */
  readonly failed?: boolean;
  /** Попытка, названная адресом страницы; без неё показана последняя. */
  readonly initialAttempt?: number;
  /** Читатель переключил попытку: страница кладёт её в адрес. `undefined` — последняя. */
  readonly onAttemptChange?: (attempt: number | undefined) => void;
  /**
   * Кнопка «Output» над выводом. Страница прогона показывает вывод выбранного
   * шага всегда и кнопку прячет; ленты ревью и обсуждения раскрывают ход
   * участника по щелчку.
   */
  readonly toggle?: boolean;
  /** Модель и расход шага — строка сводки над ходом агента. */
  readonly facts?: TranscriptFacts;
}): JSX.Element {
  const [ownOpen, setOwnOpen] = useState(defaultOpen);
  const open = controlledOpen ?? ownOpen;
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const [attempts, setAttempts] = useState<readonly number[]>([]);
  const [attempt, setAttempt] = useState<number | undefined>(initialAttempt);
  const [done, setDone] = useState(false);

  const [entries, setEntries] = useState<readonly TranscriptEntry[]>([]);
  const [stdout, setStdout] = useState<RawStream>(EMPTY_RAW);
  const [stderr, setStderr] = useState<RawStream>(EMPTY_RAW);

  // Недописанная строка и смещения живут в ref, а не в состоянии: их читает
  // только следующий опрос, и перерисовка ради них не нужна.
  const carryRef = useRef('');
  const offsetsRef = useRef({ stdout: 0, stderr: 0 });
  // Читал ли опрос уже хоть раз — чтобы первый опрос раскрытого окна ушёл
  // сразу, а не через секунду.
  const loadedRef = useRef(false);

  // Поколение запроса: переключение попытки обесценивает всё, что уже ушло в
  // сеть. Без этой отметки ответ прежней попытки, пришедший после сброса,
  // дописал бы её текст к новой и увёл смещение вперёд — начало новой попытки
  // потерялось бы до перезагрузки страницы.
  const generationRef = useRef(0);

  const resetStreams = (): void => {
    generationRef.current += 1;
    carryRef.current = '';
    offsetsRef.current = { stdout: 0, stderr: 0 };
    loadedRef.current = false;
    setLoaded(false);
    setDone(false);
    setEntries([]);
    setStdout(EMPTY_RAW);
    setStderr(EMPTY_RAW);
  };

  const poll = async (targetAttempt: number | undefined): Promise<void> => {
    const generation = generationRef.current;
    try {
      const result = await fetchStepOutput({
        address,
        jobId,
        stepId,
        ...(targetAttempt === undefined ? {} : { attempt: targetAttempt }),
        ...(pass === undefined ? {} : { pass }),
        ...(participant === undefined ? {} : { participant }),
        ...(round === undefined ? {} : { round }),
        ...(thread === undefined ? {} : { thread }),
        stdoutOffset: offsetsRef.current.stdout,
        ...(kind !== 'agent' ? { stderrOffset: offsetsRef.current.stderr } : {}),
      });
      if (generationRef.current !== generation) return;

      setError(undefined);
      loadedRef.current = true;
      setLoaded(true);
      setAttempts(result.attempts);
      setDone(result.done);
      if (result.attempt !== undefined) setAttempt(result.attempt);

      if (result.stdout !== undefined) {
        offsetsRef.current.stdout = result.stdout.offset;
        setStdout((prev) => appendRaw(prev, result.stdout));
        if (kind === 'agent') {
          const restarted = result.stdout.restarted;
          const source = (restarted ? '' : carryRef.current) + result.stdout.content;
          const { entries: fresh, carry } = parseTranscript(source);
          carryRef.current = carry;
          setEntries((prev) => mergeToolOutcomes([...(restarted ? [] : prev), ...fresh]));
        }
      }
      if (kind !== 'agent' && result.stderr !== undefined) {
        offsetsRef.current.stderr = result.stderr.offset;
        setStderr((prev) => appendRaw(prev, result.stderr));
      }
    } catch (failure) {
      if (generationRef.current !== generation) return;
      setError((failure as Error).message);
    }
  };

  const flip = (): void => {
    if (controlledOpen === undefined) setOwnOpen(!open);
    onOpenChange?.(!open);
  };

  const switchAttempt = (next: number): void => {
    resetStreams();
    setAttempt(next);
    onAttemptChange?.(next === attempts.at(-1) ? undefined : next);
  };

  // Другой проход — другие файлы: накопленное, смещения и выбранная попытка
  // прежнего прохода к нему не относятся (номер попытки в другом проходе
  // означает другую попытку). Первый показ сбросом не считается.
  const shownPass = useRef(pass);
  useEffect(() => {
    if (shownPass.current === pass) return;
    shownPass.current = pass;
    resetStreams();
    setAttempts([]);
    setAttempt(undefined);
    setError(undefined);
  }, [pass]);

  // Попытка в адресе сменилась не щелчком здесь, а историей браузера: показ
  // идёт за адресом. Собственное переключение сюда приходит уже совпавшим.
  const shownInitial = useRef(initialAttempt);
  useEffect(() => {
    if (shownInitial.current === initialAttempt) return;
    shownInitial.current = initialAttempt;
    if (initialAttempt === attempt || (initialAttempt === undefined && attempt === attempts.at(-1))) return;
    resetStreams();
    setAttempt(initialAttempt);
  }, [initialAttempt]);

  // Опрос идёт, пока окно раскрыто и демон не назвал вывод завершённым;
  // сворачивание, размонтирование и признак завершённости снимают его.
  // Таймер перевзводит себя сам — тот же приём, что `follow()` в
  // `journal/reader.ts`, — а не `setInterval`: следующий опрос не должен
  // стартовать раньше, чем получен ответ на предыдущий. Первый опрос уходит
  // сразу; вкладка, которую не видно, не опрашивает вовсе — вывод никуда не
  // денется, а фоновая вкладка с десятком раскрытых шагов иначе стучалась бы
  // в демон раз в секунду на каждый.
  useEffect(() => {
    if (!open || done) return undefined;
    let alive = true;
    let timer: ReturnType<typeof setTimeout>;
    const tick = (): void => {
      if (typeof document !== 'undefined' && document.hidden) {
        timer = setTimeout(tick, POLL_MS);
        return;
      }
      void poll(attempt).finally(() => {
        if (alive) timer = setTimeout(tick, POLL_MS);
      });
    };
    timer = setTimeout(tick, loadedRef.current ? POLL_MS : 0);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [open, done, attempt, address, jobId, stepId, kind, pass, participant, round, thread]);

  const latest = attempts.at(-1);

  return (
    <div className="step-output">
      {toggle ? (
        <Button variant="ghost" size="sm" className="step-output-toggle" aria-expanded={open} onClick={flip}>
          <Icon name={open ? 'chevron-down' : 'chevron-right'} size={14} />
          Output
        </Button>
      ) : null}
      {!open ? null : (
        <div className="step-output-body">
          {attempts.length > 1 ? (
            <div className="attempts" role="group" aria-label="Attempt">
              <span className="attempts-label">Attempt</span>
              {attempts.map((value) => (
                <button
                  key={value}
                  type="button"
                  className="segment"
                  aria-pressed={value === attempt}
                  onClick={() => (value === attempt ? undefined : switchAttempt(value))}
                >
                  {value}
                </button>
              ))}
              {/* Прошлая попытка не должна читаться как итог шага. */}
              {attempt === undefined || latest === undefined || attempt === latest ? null : (
                <span className="small attempt-note">
                  Viewing attempt {attempt} of {attempts.length} — a newer attempt exists.{' '}
                  <Button variant="link" size="sm" onClick={() => switchAttempt(latest)}>
                    Go to latest
                  </Button>
                </span>
              )}
            </div>
          ) : null}

          {error !== undefined ? (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
          {error === undefined && !loaded ? <EmptyState title="Loading…" /> : null}
          {/*
            Пустой перечень попыток — каталога шага ещё нет. Но `stdout.log`
            заводится в первый же миг шага, и у только что стартовавшего
            агентского шага попытка уже есть, а разобранных записей ещё нет:
            без второго условия раскрытое окно показывало бы пустоту без
            единого слова — самый частый вид «шага, ещё ничего не написавшего».
          */}
          {error === undefined &&
          loaded &&
          (attempts.length === 0 || (kind === 'agent' && entries.length === 0)) ? (
            <EmptyState title="No output yet" description="The step has not written anything so far." />
          ) : null}

          {loaded && entries.length > 0 && kind === 'agent' ? (
            <Transcript entries={entries} stream={stdout} live={!done} facts={facts} />
          ) : null}

          {loaded && attempts.length > 0 && kind !== 'agent' ? (
            <Streams stdout={stdout} stderr={stderr} failed={failed} live={!done} stepId={stepId} />
          ) : null}
        </div>
      )}
    </div>
  );
}
