import { closeSync, existsSync, openSync, readdirSync, readSync, statSync } from 'node:fs';
import { join } from 'node:path';

import { findStepDir } from '../pipeline/run/journal/reader.js';
import { type RunPaths } from '../pipeline/run/journal/paths.js';

/**
 * Что живой прогон делает прямо сейчас — одна строка «текущей работы» на
 * странице прогона (`ui-dashboard`): шаг, с какого мига он идёт, когда в
 * последний раз писал вывод и не стоит ли он в паузе перед повтором после
 * отказа бэкенда (`backend.waiting`).
 *
 * Читается хвост `events.jsonl`, а не весь журнал событий: снимок живого
 * прогона пересобирается на каждую запись, и полный разбор длинного журнала
 * на каждое событие стоил бы дороже самой страницы. Строки хвоста читаются без
 * схемы — нужны четыре вида событий и их поля, а строка, которой здесь нет
 * места, просто не учитывается: это подсказка, а не отчёт.
 */

/** Сколько байт с конца журнала событий читается ради текущей работы. */
const EVENTS_TAIL_BYTES = 256 * 1024;

export interface RunActivityWait {
  /** Когда шаг будет переисполнен — ISO-время. */
  readonly until: string;
  /** Класс отказа бэкенда: упор в лимит либо временный сбой. */
  readonly reason: 'rate_limit' | 'transient';
  readonly retry: number;
  readonly maxRetries: number;
}

export interface RunActivity {
  readonly job: string;
  readonly step: string;
  readonly attempt: number;
  /** Начало идущей попытки шага (`step.started`). */
  readonly startedAt: string;
  /** Последняя запись вывода попытки — время изменения её файлов `stdout*` и `stderr*`. */
  readonly lastOutputAt?: string;
  /** Пауза перед повтором шага после отказа бэкенда, если она идёт сейчас. */
  readonly waiting?: RunActivityWait;
}

interface TailEvent {
  readonly ts?: unknown;
  readonly kind?: unknown;
  readonly job?: unknown;
  readonly step?: unknown;
  readonly attempt?: unknown;
  readonly class?: unknown;
  readonly retry?: unknown;
  readonly max_retries?: unknown;
  readonly until?: unknown;
}

function readTail(path: string): string {
  if (!existsSync(path)) return '';
  const bytes = statSync(path).size;
  const length = Math.min(bytes, EVENTS_TAIL_BYTES);
  if (length === 0) return '';
  const buffer = Buffer.alloc(length);
  const fd = openSync(path, 'r');
  try {
    readSync(fd, buffer, 0, length, bytes - length);
  } finally {
    closeSync(fd);
  }
  const text = buffer.toString('utf8');
  // Окно с середины файла начинается с обрубка строки — он отбрасывается.
  return length < bytes ? text.slice(text.indexOf('\n') + 1) : text;
}

function parseEvents(text: string): TailEvent[] {
  const events: TailEvent[] = [];
  for (const line of text.split('\n')) {
    if (line.trim() === '') continue;
    try {
      const value = JSON.parse(line) as unknown;
      if (typeof value === 'object' && value !== null) events.push(value as TailEvent);
    } catch {
      // Недописанная последняя строка или испорченная запись: подсказке она не нужна.
    }
  }
  return events;
}

function key(job: unknown, step: unknown): string {
  return `${String(job)}\u0000${String(step)}`;
}

/** Последнее изменение файлов вывода попытки; нет каталога или файлов — неизвестно. */
function lastOutput(paths: RunPaths, job: string, step: string): string | undefined {
  let dir: string | undefined;
  try {
    dir = findStepDir(paths, job, step);
  } catch {
    return undefined;
  }
  if (dir === undefined || !existsSync(dir)) return undefined;
  let latest = 0;
  for (const name of readdirSync(dir)) {
    if (!name.startsWith('stdout') && !name.startsWith('stderr')) continue;
    try {
      const stat = statSync(join(dir, name));
      if (stat.size > 0) latest = Math.max(latest, stat.mtimeMs);
    } catch {
      // Файл исчез между перечнем и чтением — его время ничего не скажет.
    }
  }
  return latest === 0 ? undefined : new Date(latest).toISOString();
}

/**
 * Идущие шаги прогона, новейшие первыми: шаг идёт, если его последний
 * `step.started` не закрыт `step.finished` той же попытки. Пусто — прогон
 * между шагами либо хвост журнала не дотянулся до начала шага.
 */
export function readActivity(paths: RunPaths, now: number = Date.now()): readonly RunActivity[] {
  let events: TailEvent[];
  try {
    events = parseEvents(readTail(paths.events));
  } catch {
    return [];
  }

  const open = new Map<string, { job: string; step: string; attempt: number; startedAt: string; waiting?: RunActivityWait }>();
  for (const event of events) {
    if (typeof event.job !== 'string' || typeof event.step !== 'string') continue;
    const id = key(event.job, event.step);
    if (event.kind === 'step.started' && typeof event.ts === 'string' && typeof event.attempt === 'number') {
      open.delete(id);
      open.set(id, { job: event.job, step: event.step, attempt: event.attempt, startedAt: event.ts });
    } else if (event.kind === 'step.finished') {
      open.delete(id);
    } else if (event.kind === 'backend.waiting') {
      const entry = open.get(id);
      if (entry === undefined || typeof event.until !== 'number') continue;
      entry.waiting = {
        until: new Date(event.until).toISOString(),
        reason: event.class === 'rate_limit' ? 'rate_limit' : 'transient',
        retry: typeof event.retry === 'number' ? event.retry : 1,
        maxRetries: typeof event.max_retries === 'number' ? event.max_retries : 1,
      };
    } else if (event.kind === 'backend.resumed') {
      const entry = open.get(id);
      if (entry !== undefined) delete entry.waiting;
    }
  }

  return [...open.values()]
    .reverse()
    .map((entry) => {
      const output = lastOutput(paths, entry.job, entry.step);
      // Пауза, срок которой уже прошёл, — не пауза: повтор начался, а
      // `backend.resumed` ещё не дописан.
      const waiting = entry.waiting !== undefined && Date.parse(entry.waiting.until) > now ? entry.waiting : undefined;
      return {
        job: entry.job,
        step: entry.step,
        attempt: entry.attempt,
        startedAt: entry.startedAt,
        ...(output === undefined ? {} : { lastOutputAt: output }),
        ...(waiting === undefined ? {} : { waiting }),
      };
    });
}
