import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

import { mergeToolOutcomes, parseTranscript, type TranscriptEntry } from '../../ui/transcript.js';

/**
 * Трейс сессии агентского шага: нормализованный список вызовов инструментов,
 * собранный из `stdout.log` и `stdout.<n>.log` попыток (design.md изменения
 * `agent-session-optimize`, Решение 5).
 *
 * Источник — только поток шага: внутренние транскрипты бэкендов не читаются.
 * Формат потока определяется по содержимому строк, а не по имени бэкенда:
 * `fake` пишет строки формы Claude, а плагинный бэкенд может писать любые.
 */

export const TRACE_VERSION = 2;

export type TraceFormat = 'claude' | 'codex' | 'unsupported';

export interface TraceCall {
  /** Порядковый номер вызова в трейсе, с нуля, сквозной по попыткам. */
  readonly i: number;
  readonly attempt: number;
  /** Ход модели — порядковый номер сообщения API (`message.id`). У Codex — `null`. */
  readonly turn: number | null;
  readonly requestId: string | null;
  /** Вызов-родитель: непустой у вызова, сделанного субагентом. */
  readonly parent: string | null;
  readonly name: string;
  readonly inputDigest: string;
  readonly inputSummary: string;
  /**
   * Идентичность читаемого файла: дайджест полного нормализованного пути у
   * `Read` и `NotebookRead`, без окна строк (`offset`/`limit`). `null` — вызов
   * другого инструмента или вход без корректного пути. `inputSummary` для
   * сравнения не годится: он обрезан, и длинные пути с общим началом совпали бы.
   */
  readonly sourceDigest: string | null;
  /**
   * Полная команда вызова оболочки (`Bash`, `command_execution`) после
   * нормализации путей; у прочих вызовов — `null`. У `Bash` — как записана. У
   * Codex обёртка запуска снимается только строгим декодированием
   * (`decodeShellWrapper`); иначе команда остаётся сырой. Берётся из потока
   * шага, то есть уже маскированной: секрет в ней — `***`.
   */
  readonly command: string | null;
  /** Размер результата в байтах; `null` — вызов остался без результата. */
  readonly resultBytes: number | null;
  readonly isError: boolean | null;
  readonly at: string | null;
  readonly msSincePrev: number | null;
  /**
   * Команда Codex из группы нескольких `command_execution` между двумя
   * сообщениями модели: возможно, одна программа code mode, показанная
   * потоком по частям. В серию `chain` такие вызовы не идут (Решение 7).
   * Значение — номер группы в трейсе, с единицы.
   */
  readonly possibleProgram?: number;
}

/** Сообщение API Claude: `usage` учтён один раз на `message.id`. */
export interface TraceMessage {
  readonly attempt: number;
  readonly turn: number;
  readonly requestId: string | null;
  readonly parent: string | null;
  readonly at: string | null;
  readonly inputTokens: number;
  readonly cacheReadTokens: number;
  readonly cacheWriteTokens: number;
  readonly outputTokens: number;
}

export interface TraceCoverage {
  /** Строки, давшие записи хода: вызовы, исходы, реплики, начало и итог. */
  readonly recognized: number;
  /** Известные служебные строки: формат знаком, для разбора не нужны. */
  readonly service: number;
  /** Не-JSON и записи незнакомого вида. */
  readonly unrecognized: number;
  /** Доля нераспознанных среди всех непустых строк. */
  readonly unrecognizedShare: number;
}

export interface TraceUsage {
  readonly inputTokens: number;
  readonly cacheReadTokens: number;
  readonly cacheWriteTokens: number;
  readonly outputTokens: number;
}

export interface Trace {
  readonly version: typeof TRACE_VERSION;
  readonly format: TraceFormat;
  /** Версия CLI бэкенда, если поток её называет. */
  readonly cliVersion: string | null;
  /** Инструменты, объявленные сессии бэкендом (`init.tools`); `null` — поток не сообщил. */
  readonly tools: readonly string[] | null;
  readonly attempts: number;
  readonly coverage: TraceCoverage;
  readonly usage: TraceUsage;
  readonly calls: readonly TraceCall[];
  readonly messages: readonly TraceMessage[];
}

export interface TraceStream {
  readonly attempt: number;
  readonly text: string;
}

export interface TraceOptions {
  /**
   * Корни, относительно которых нормализуются пути во входах: рабочий каталог
   * шага и корень проекта. При `workspace: worktree` дерево лежит внутри
   * каталога прогона, и без нормализации одни и те же файлы разных прогонов
   * не совпали бы. Рабочий каталог, названный самим потоком (`init.cwd`),
   * добавляется к ним сам.
   */
  readonly roots?: readonly string[];
  /** Каталог прогона: пути внутри него, не попавшие под корни, получают `<run>`. */
  readonly runDir?: string;
}

/**
 * Известные служебные подвиды `system` потока Claude. Список здесь, а не в
 * `transcript.ts`: там они намеренно остаются сырыми строками витрины.
 */
const CLAUDE_SERVICE_SUBTYPES = new Set([
  'thinking_tokens',
  'post_turn_summary',
  'permission_denied',
  'background_tasks_changed',
  'api_retry',
  'hook_started',
  'hook_progress',
  'hook_response',
  'status',
  'compact_boundary',
]);

/** Известные служебные типы записей Claude вне `system`. */
const CLAUDE_SERVICE_TYPES = new Set(['tool_progress', 'rate_limit_event', 'stream_event']);

const CLAUDE_TYPES = new Set(['system', 'assistant', 'user', 'result', ...CLAUDE_SERVICE_TYPES]);

/** Служебные записи Codex: начало хода, промежуточные состояния, отказ хода. */
const CODEX_SERVICE_TYPES = new Set(['turn.started', 'turn.failed', 'item.updated', 'error']);

/** Типы записей `item.*` Codex, которые не вызов и не реплика. */
const CODEX_SERVICE_ITEMS = new Set(['todo_list', 'error']);

const SUMMARY_LIMIT = 200;

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function parseJson(line: string): Record<string, unknown> | undefined {
  try {
    return asRecord(JSON.parse(line));
  } catch {
    return undefined;
  }
}

function formatOf(records: readonly (Record<string, unknown> | undefined)[]): TraceFormat {
  for (const record of records) {
    const type = record?.type;
    if (typeof type !== 'string') continue;
    if (CLAUDE_TYPES.has(type)) return 'claude';
    if (/^(thread|turn|item)\./.test(type)) return 'codex';
  }
  return 'unsupported';
}

function numberOf(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

/** Нормализация путей во входе вызова: корни убираются, каталог прогона получает имя. */
function createNormalizer(roots: readonly string[], runDir: string | undefined): (value: unknown) => unknown {
  const ordered = [...new Set(roots.filter((root) => root.length > 1))].sort((a, b) => b.length - a.length);

  const text = (value: string): string => {
    let result = value;
    for (const root of ordered) {
      result = result.split(`${root}/`).join('').split(root).join('.');
    }
    if (runDir !== undefined && runDir.length > 1) result = result.split(runDir).join('<run>');
    return result;
  };

  const walk = (value: unknown): unknown => {
    if (typeof value === 'string') return text(value);
    if (Array.isArray(value)) return value.map(walk);
    const record = asRecord(value);
    if (record === undefined) return value;
    // Ключи сортируются: дайджест входа не должен зависеть от порядка полей.
    return Object.fromEntries(
      Object.keys(record)
        .sort()
        .map((key) => [key, walk(record[key])]),
    );
  };
  return walk;
}

function clip(text: string): string {
  const flat = text.replace(/\s+/g, ' ').trim();
  return flat.length <= SUMMARY_LIMIT ? flat : `${flat.slice(0, SUMMARY_LIMIT - 1)}…`;
}

/**
 * Команда оболочки без обёртки Codex: `/bin/zsh -lc '<команда>'` — это способ
 * запуска, а не то, что решила модель.
 */
export function unwrapShell(command: string): string {
  const match = /^\S*\/(?:zsh|bash|sh) -l?c (['"])/.exec(command);
  if (match === null) return command;
  const quote = match[1] as string;
  const rest = command.slice(match[0].length);
  // Закрывающей кавычки может не быть: команду обрезал сам поток.
  const inner = rest.endsWith(quote) ? rest.slice(0, -1) : rest;
  return quote === "'" ? inner.split(`'\\''`).join("'") : inner.replace(/\\(["$`\\])/g, '$1');
}

function summarize(input: unknown): string {
  if (typeof input === 'string') return clip(input);
  const record = asRecord(input);
  if (record === undefined) return clip(JSON.stringify(input ?? null));

  if (typeof record.command === 'string') return clip(unwrapShell(record.command));
  for (const key of ['file_path', 'notebook_path']) {
    if (typeof record[key] === 'string') return clip(record[key]);
  }
  if (typeof record.pattern === 'string') {
    return clip(typeof record.path === 'string' ? `${record.pattern} in ${record.path}` : record.pattern);
  }
  if (typeof record.path === 'string') return clip(record.path);
  if (Array.isArray(record.changes)) {
    const paths = record.changes.map((change) => asRecord(change)?.path).filter((path) => typeof path === 'string');
    if (paths.length > 0) return clip(paths.join(', '));
  }
  return clip(JSON.stringify(record));
}

function digest(text: string): string {
  return createHash('sha256').update(text).digest('hex').slice(0, 16);
}

/** Инструменты чтения файла и поле входа, в котором лежит путь. */
const FILE_PATH_KEYS: Readonly<Record<string, string>> = { Read: 'file_path', NotebookRead: 'notebook_path' };

/** Вызовы оболочки: `Bash` у Claude, `command_execution` у Codex. */
const SHELL_CALLS = new Set(['Bash', 'command_execution']);

function sourceDigestOf(name: string, input: unknown): string | null {
  const key = FILE_PATH_KEYS[name];
  if (key === undefined) return null;
  const path = asRecord(input)?.[key];
  return typeof path === 'string' && path.trim() !== '' ? digest(path) : null;
}

/**
 * Строгое снятие обёртки запуска Codex: всё выражение — ровно
 * `<путь к sh|bash|zsh> -c|-lc '<тело>'`, тело в одинарных кавычках только с
 * экранированием `'\''`, после закрывающей кавычки ничего. Двойные кавычки,
 * хвост, незакрытая кавычка и каталог оболочки не из статических сегментов
 * `[A-Za-z0-9._-]` не декодируются (`undefined`): в отличие от
 * `unwrapShell`, который нужен лишь для показа, по этой команде решают,
 * чтение ли она, и приблизительное снятие превратило бы
 * `sh -c 'cat f'; touch 'm'` в «чтение».
 */
export function decodeShellWrapper(command: string): string | undefined {
  // Каталог — только статический путь: `deploy;/bin/sh -c '…'` не обёртка.
  const match = /^(?:\/?(?:[A-Za-z0-9._-]+\/)*)?(?:sh|bash|zsh) -l?c '((?:[^']|'\\'')*)'$/.exec(command);
  return match === null ? undefined : (match[1] as string).split(`'\\''`).join("'");
}

function commandOf(name: string, input: unknown): string | null {
  if (!SHELL_CALLS.has(name)) return null;
  const command = asRecord(input)?.command;
  if (typeof command !== 'string') return null;
  // `Bash` у Claude обёртки не имеет: команда — как решила модель, без догадок.
  return name === 'command_execution' ? (decodeShellWrapper(command) ?? command) : command;
}

function bytesOf(content: unknown): number {
  if (content === undefined || content === null) return 0;
  if (typeof content === 'string') return Buffer.byteLength(content);
  if (Array.isArray(content)) {
    return content.reduce<number>((sum, block) => {
      const text = asRecord(block)?.text;
      return sum + (typeof text === 'string' ? Buffer.byteLength(text) : Buffer.byteLength(JSON.stringify(block)));
    }, 0);
  }
  return Buffer.byteLength(JSON.stringify(content));
}

interface CallOrigin {
  readonly turn: number | null;
}

/**
 * Собрать трейс из потоков попыток.
 *
 * Чистая функция от текста: файловая часть — `buildStepTrace` ниже.
 */
export function traceFromStreams(streams: readonly TraceStream[], options: TraceOptions = {}): Trace {
  let format: TraceFormat = 'unsupported';
  let cliVersion: string | null = null;
  let tools: readonly string[] | null = null;
  let recognized = 0;
  let service = 0;
  let unrecognized = 0;
  const usage = { inputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: 0 };
  const calls: TraceCall[] = [];
  const messages: TraceMessage[] = [];
  let turnCount = 0;
  let programCount = 0;

  for (const stream of [...streams].sort((a, b) => a.attempt - b.attempt)) {
    const lines = stream.text.split('\n').filter((line) => line.trim() !== '');
    const records = lines.map(parseJson);
    const streamFormat = formatOf(records);
    if (streamFormat === 'unsupported') {
      unrecognized += lines.length;
      continue;
    }
    if (format === 'unsupported') format = streamFormat;

    const roots = [...(options.roots ?? [])];
    for (const record of records) {
      if (record?.type === 'system' && record.subtype === 'init' && typeof record.cwd === 'string') {
        roots.push(record.cwd);
      }
    }
    const normalize = createNormalizer(roots, options.runDir);

    const entries: TranscriptEntry[] = [];
    const origins = new Map<string, CallOrigin>();
    /** Ход по `message.id`: одно сообщение API приходит несколькими событиями. */
    const turns = new Map<string, number>();

    lines.forEach((line, index) => {
      const record = records[index];
      const type = record?.type;
      if (record === undefined || typeof type !== 'string') {
        unrecognized += 1;
        return;
      }

      const parsed = parseTranscript(`${line}\n`).entries.filter((entry) => entry.kind !== 'raw');

      if (streamFormat === 'claude') {
        if (type === 'system' && record.subtype === 'init') {
          if (typeof record.claude_code_version === 'string') cliVersion = record.claude_code_version;
          if (Array.isArray(record.tools)) tools = record.tools.filter((tool) => typeof tool === 'string');
        }

        if (type === 'assistant') {
          const message = asRecord(record.message);
          const id = typeof message?.id === 'string' ? message.id : undefined;
          let turn = id === undefined ? undefined : turns.get(id);
          if (turn === undefined) {
            turnCount += 1;
            turn = turnCount;
            if (id !== undefined) turns.set(id, turn);
            const reported = asRecord(message?.usage);
            if (reported !== undefined) {
              const item: TraceMessage = {
                attempt: stream.attempt,
                turn,
                requestId: typeof record.request_id === 'string' ? record.request_id : null,
                parent:
                  typeof record.parent_tool_use_id === 'string' && record.parent_tool_use_id !== ''
                    ? record.parent_tool_use_id
                    : null,
                at: typeof record.timestamp === 'string' ? record.timestamp : null,
                inputTokens: numberOf(reported.input_tokens),
                cacheReadTokens: numberOf(reported.cache_read_input_tokens),
                cacheWriteTokens: numberOf(reported.cache_creation_input_tokens),
                outputTokens: numberOf(reported.output_tokens),
              };
              messages.push(item);
              usage.inputTokens += item.inputTokens;
              usage.cacheReadTokens += item.cacheReadTokens;
              usage.cacheWriteTokens += item.cacheWriteTokens;
              usage.outputTokens += item.outputTokens;
            }
          }
          for (const entry of parsed) {
            if (entry.kind === 'tool_call') origins.set(entry.callId, { turn });
          }
        }

        if (parsed.length > 0) {
          recognized += 1;
        } else if (
          CLAUDE_SERVICE_TYPES.has(type) ||
          // Запись `user` без исхода инструмента — текст, поданный сессии
          // (промпт субагента): формат знаком, вызовов в ней нет.
          type === 'user' ||
          (type === 'system' &&
            typeof record.subtype === 'string' &&
            (CLAUDE_SERVICE_SUBTYPES.has(record.subtype) || record.subtype.startsWith('task_')))
        ) {
          service += 1;
        } else {
          unrecognized += 1;
        }
      } else {
        const itemType = asRecord(record.item)?.type;
        if (type === 'turn.completed') {
          // Расход Codex сообщает только итогом хода; вход включает кешированное.
          const reported = asRecord(record.usage);
          const cached = numberOf(reported?.cached_input_tokens);
          usage.inputTokens += Math.max(0, numberOf(reported?.input_tokens) - cached);
          usage.cacheReadTokens += cached;
          usage.cacheWriteTokens += numberOf(reported?.cache_write_input_tokens);
          usage.outputTokens += numberOf(reported?.output_tokens);
          recognized += 1;
        } else if (type === 'item.completed' && parsed.length > 0) {
          recognized += 1;
        } else if (type === 'thread.started') {
          recognized += 1;
        } else if (
          CODEX_SERVICE_TYPES.has(type) ||
          // Начало записи повторяется её завершением — отдельного факта в нём нет.
          (type === 'item.started' && (parsed.length > 0 || itemType === 'agent_message' || itemType === 'reasoning')) ||
          (typeof itemType === 'string' && CODEX_SERVICE_ITEMS.has(itemType))
        ) {
          service += 1;
        } else {
          unrecognized += 1;
        }
      }

      entries.push(...parsed);
    });

    let previousAt: number | undefined;
    /** Команды Codex с последнего сообщения модели — кандидаты в одну программу. */
    let segment: number[] = [];
    const closeSegment = (): void => {
      if (segment.length > 1) {
        programCount += 1;
        for (const index of segment) calls[index] = { ...(calls[index] as TraceCall), possibleProgram: programCount };
      }
      segment = [];
    };

    for (const entry of mergeToolOutcomes(entries)) {
      if (entry.kind === 'reply' && !entry.thinking) closeSegment();
      if (entry.kind !== 'tool_call') continue;

      const input = normalize(entry.input);
      const atMs = entry.at === undefined ? Number.NaN : Date.parse(entry.at);
      const call: TraceCall = {
        i: calls.length,
        attempt: stream.attempt,
        turn: origins.get(entry.callId)?.turn ?? null,
        requestId: entry.requestId ?? null,
        parent: entry.parent ?? null,
        name: entry.name,
        inputDigest: digest(JSON.stringify(input ?? null)),
        inputSummary: summarize(input),
        sourceDigest: sourceDigestOf(entry.name, input),
        command: commandOf(entry.name, input),
        resultBytes: entry.outcome === undefined ? null : bytesOf(entry.outcome.content),
        isError: entry.outcome === undefined ? null : entry.outcome.isError,
        at: entry.at ?? null,
        msSincePrev: Number.isNaN(atMs) || previousAt === undefined ? null : atMs - previousAt,
      };
      if (!Number.isNaN(atMs)) previousAt = atMs;
      if (streamFormat === 'codex' && entry.name === 'command_execution') segment.push(calls.length);
      calls.push(call);
    }
    closeSegment();
  }

  const total = recognized + service + unrecognized;
  return {
    version: TRACE_VERSION,
    format,
    cliVersion,
    tools,
    attempts: streams.length,
    coverage: {
      recognized,
      service,
      unrecognized,
      unrecognizedShare: total === 0 ? 0 : Math.round((unrecognized / total) * 10_000) / 10_000,
    },
    usage,
    calls,
    messages,
  };
}

/** Потоки попыток шага: `stdout.log` — первая, `stdout.<n>.log` — следующие. */
export function readStepStreams(stepDir: string): TraceStream[] {
  if (!existsSync(stepDir)) return [];
  return readdirSync(stepDir)
    .flatMap((name) => {
      const match = /^stdout(?:\.(\d+))?\.log$/.exec(name);
      if (match === null) return [];
      return [{ attempt: match[1] === undefined ? 1 : Number(match[1]), name }];
    })
    .sort((a, b) => a.attempt - b.attempt)
    .map(({ attempt, name }) => ({ attempt, text: readFileSync(join(stepDir, name), 'utf8') }));
}

export function buildStepTrace(stepDir: string, options: TraceOptions = {}): Trace {
  return traceFromStreams(readStepStreams(stepDir), options);
}
