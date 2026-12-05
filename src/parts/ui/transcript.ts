/**
 * Разбор потока `stream-json` бэкенда Claude Code в записи хода агентского шага.
 *
 * Модуль общий с демоном не потому, что демон его зовёт, а потому, что правило
 * здесь — чистая функция от текста, и только так её достаёт обычный тест
 * (`test/ui-transcript.test.ts`): браузерного окружения в проекте нет. Тот же
 * приём, что уже применён к `routes.ts`, `grouping.ts` и `format.ts` — ни
 * одного импорта `node:*`.
 *
 * Второе, независимое чтение того же потока, что уже разбирает
 * `adapter.parseLine` (`src/parts/backends/claude/adapter.ts`) — не переиспользование:
 * адаптер живёт в Node и отвечает на вопросы движка (расход, отказ, входы
 * читающих инструментов), а здесь нужен ответ на вопрос читателя — что модель
 * говорила и чем ответил инструмент. Цена названа в design.md (Decision 3):
 * форма потока известна в двух местах, и расхождение с бэкендом должно быть
 * видно как сырые строки на экране, а не как отказ разбора или потерянная
 * строка — отсюда правило «незнакомое не отбрасывается» ниже.
 */

export interface ToolOutcome {
  readonly content: unknown;
  readonly isError: boolean;
}

/** Начало сессии: конверт `system`/`init` целиком — записи не решают, что в нём важно. */
export interface SessionEntry {
  readonly kind: 'session';
  readonly data: Readonly<Record<string, unknown>>;
}

/** Реплика модели: текстовый блок или блок размышления, помеченный отдельно. */
export interface ReplyEntry {
  readonly kind: 'reply';
  readonly text: string;
  readonly thinking: boolean;
}

/**
 * Вызов инструмента. `outcome` появляется у записи, сведённой со своим
 * результатом (Решение 7 в design.md); вызов, оставшийся без результата в
 * пределах разобранного текста, эту запись не получает вовсе — это
 * наблюдаемый факт, а не пробел разбора.
 */
export interface ToolCallEntry {
  readonly kind: 'tool_call';
  readonly callId: string;
  readonly name: string;
  readonly input: unknown;
  readonly outcome?: ToolOutcome;
}

/** Результат вызова, оставшийся без пары: вызов был за краем разобранного окна. */
export interface ToolResultEntry {
  readonly kind: 'tool_result';
  readonly callId: string;
  readonly outcome: ToolOutcome;
}

/** Итоговый ответ шага — конверт `result`. */
export interface ResultEntry {
  readonly kind: 'result';
  readonly text?: string;
}

/**
 * Строка, которую не удалось узнать: не-JSON, JSON незнакомого вида, обрубок
 * на краю окна усечённого вывода. Хранится как есть — Решение 6 в design.md
 * требует не терять её, а не подбирать для неё представление.
 */
export interface RawEntry {
  readonly kind: 'raw';
  readonly line: string;
  /**
   * Служебная запись потока: разобранный JSON с `type`, который не реплика, не
   * вызов и не итог (`system` кроме `init`, `rate_limit_event` и подобные —
   * настоящий CLI шлёт их на каждом ходу). Она не потеряна, но в ходе видна
   * только на полной плотности: читателю реплик она — шум.
   */
  readonly service?: true;
}

export type TranscriptEntry =
  | SessionEntry
  | ReplyEntry
  | ToolCallEntry
  | ToolResultEntry
  | ResultEntry
  | RawEntry;

export interface ParsedTranscript {
  readonly entries: readonly TranscriptEntry[];
  /**
   * Незавершённая последняя строка текста — без строки не разобрать, JSON она
   * или нет. Вызывающая сторона дописывает её следующим куском и разбирает
   * заново, тем же приёмом, что `follow()` в `journal/reader.ts` и `consume`
   * в `agentStep.ts`.
   */
  readonly carry: string;
}

/**
 * Разобрать текст (кусок потока или поток целиком) в записи хода.
 *
 * Деление построчное; последняя строка без завершающего `\n` не разбирается,
 * а возвращается остатком — она могла оборваться на середине записи, если
 * бэкенд ещё пишет.
 */
export function parseTranscript(text: string): ParsedTranscript {
  const lines = text.split('\n');
  const carry = lines.pop() ?? '';

  const entries: TranscriptEntry[] = [];
  for (const line of lines) entries.push(...parseLine(line));

  return { entries, carry };
}

/**
 * Свести вызовы инструментов с их исходами по `tool_use_id` (Решение 7).
 *
 * Чистая функция над уже разобранным списком, а не частью `parseTranscript`:
 * вызов и его исход могут прийти в разных кусках потока (витрина дописывает
 * вывод по смещению), и свести их можно только над накопленным списком
 * записей, а не заново перечитывая текст с начала на каждый опрос.
 *
 * Непарные вызов и исход остаются отдельными записями на своих местах — это
 * наблюдаемые факты (шаг оборван на середине вызова; исход вызова, ушедшего
 * за край окна), и скрывать их нельзя.
 */
export function mergeToolOutcomes(entries: readonly TranscriptEntry[]): TranscriptEntry[] {
  const merged: TranscriptEntry[] = [];
  const callIndex = new Map<string, number>();

  for (const entry of entries) {
    if (entry.kind === 'tool_call') {
      callIndex.set(entry.callId, merged.length);
      merged.push(entry);
      continue;
    }

    if (entry.kind === 'tool_result') {
      const index = callIndex.get(entry.callId);
      const call = index === undefined ? undefined : merged[index];
      if (call?.kind === 'tool_call' && call.outcome === undefined) {
        merged[index as number] = { ...call, outcome: entry.outcome };
        continue;
      }
      merged.push(entry);
      continue;
    }

    merged.push(entry);
  }

  return merged;
}

function parseLine(rawLine: string): TranscriptEntry[] {
  const trimmed = rawLine.trim();
  if (trimmed === '') return [];

  let record: Record<string, unknown>;
  try {
    record = JSON.parse(trimmed) as Record<string, unknown>;
  } catch {
    return [{ kind: 'raw', line: rawLine }];
  }

  if (record.type === 'system' && record.subtype === 'init') {
    return [{ kind: 'session', data: record }];
  }

  if (record.type === 'assistant') {
    const entries = parseAssistantContent(record);
    return entries.length > 0 ? entries : [{ kind: 'raw', line: rawLine }];
  }

  if (record.type === 'user') {
    const entries = parseUserContent(record);
    return entries.length > 0 ? entries : [{ kind: 'raw', line: rawLine }];
  }

  if (record.type === 'result') {
    return [
      {
        kind: 'result',
        ...(typeof record.result === 'string' ? { text: record.result } : {}),
      },
    ];
  }

  // Служебные подвиды `system`, кроме `init`, и прочие записи с именем вида:
  // строка сохранена как есть (design.md, Решение 6), но помечена служебной —
  // ход показывает её лишь на полной плотности.
  if (typeof record.type === 'string') return [{ kind: 'raw', line: rawLine, service: true }];
  return [{ kind: 'raw', line: rawLine }];
}

function parseAssistantContent(record: Record<string, unknown>): TranscriptEntry[] {
  const message = record.message as Record<string, unknown> | undefined;
  const content = message?.content;
  if (!Array.isArray(content)) return [];

  const entries: TranscriptEntry[] = [];
  for (const block of content) {
    const item = block as Record<string, unknown>;
    if (item.type === 'text' && typeof item.text === 'string') {
      entries.push({ kind: 'reply', text: item.text, thinking: false });
    } else if (item.type === 'thinking' && typeof item.thinking === 'string') {
      entries.push({ kind: 'reply', text: item.thinking, thinking: true });
    } else if (item.type === 'tool_use' && typeof item.id === 'string' && typeof item.name === 'string') {
      entries.push({ kind: 'tool_call', callId: item.id, name: item.name, input: item.input });
    }
  }
  return entries;
}

function parseUserContent(record: Record<string, unknown>): TranscriptEntry[] {
  const message = record.message as Record<string, unknown> | undefined;
  const content = message?.content;
  if (!Array.isArray(content)) return [];

  const entries: TranscriptEntry[] = [];
  for (const block of content) {
    const item = block as Record<string, unknown>;
    if (item.type === 'tool_result' && typeof item.tool_use_id === 'string') {
      entries.push({
        kind: 'tool_result',
        callId: item.tool_use_id,
        outcome: { content: item.content, isError: item.is_error === true },
      });
    }
  }
  return entries;
}

/**
 * Ход агента по репликам (trajectory view): реплика — то, что модель сказала,
 * и вызовы инструментов, которые она сделала до следующей реплики. Подряд
 * идущие вызовы одного инструмента собраны в одну группу («Read × 4»):
 * длинный ход читается по смыслу, а не по записям.
 *
 * Ключ элемента — номер его первой записи в ходе: ход только дописывается, и
 * номер записи задним числом не меняется (исход вызова вливается в уже
 * стоящую запись, `mergeToolOutcomes`).
 */
export type TurnItem =
  | { readonly kind: 'text'; readonly key: number; readonly text: string }
  | { readonly kind: 'thinking'; readonly key: number; readonly text: string }
  | {
      readonly kind: 'tools';
      readonly key: number;
      readonly name: string;
      readonly calls: readonly (ToolCallEntry | ToolResultEntry)[];
    }
  | { readonly kind: 'raw'; readonly key: number; readonly line: string; readonly service?: true };

export interface TranscriptTurn {
  /** Номер реплики с единицы. */
  readonly number: number;
  readonly key: number;
  readonly items: readonly TurnItem[];
}

export interface Trajectory {
  readonly session?: SessionEntry;
  readonly turns: readonly TranscriptTurn[];
  readonly result?: ResultEntry;
  readonly toolCalls: number;
}

/** Имя инструмента у записи вызова либо осиротевшего исхода. */
function toolName(entry: ToolCallEntry | ToolResultEntry): string {
  return entry.kind === 'tool_call' ? entry.name : 'tool result';
}

export function trajectory(entries: readonly TranscriptEntry[]): Trajectory {
  const turns: { number: number; key: number; items: TurnItem[] }[] = [];
  let session: SessionEntry | undefined;
  let result: ResultEntry | undefined;
  let toolCalls = 0;

  const current = (key: number): { number: number; key: number; items: TurnItem[] } => {
    const last = turns.at(-1);
    if (last !== undefined) return last;
    const turn = { number: 1, key, items: [] };
    turns.push(turn);
    return turn;
  };

  entries.forEach((entry, index) => {
    switch (entry.kind) {
      case 'session':
        session ??= entry;
        return;
      case 'result':
        result = entry;
        return;
      case 'reply': {
        // Новая реплика начинается там, где модель снова говорит после вызовов.
        const last = turns.at(-1);
        const afterTools = last?.items.some((item) => item.kind === 'tools') === true;
        const turn =
          last === undefined || afterTools ? { number: turns.length + 1, key: index, items: [] as TurnItem[] } : last;
        if (turn !== last) turns.push(turn);
        turn.items.push({ kind: entry.thinking ? 'thinking' : 'text', key: index, text: entry.text });
        return;
      }
      case 'tool_call':
      case 'tool_result': {
        if (entry.kind === 'tool_call') toolCalls += 1;
        const turn = current(index);
        const name = toolName(entry);
        const tail = turn.items.at(-1);
        if (tail?.kind === 'tools' && tail.name === name) {
          turn.items[turn.items.length - 1] = { ...tail, calls: [...tail.calls, entry] };
        } else {
          turn.items.push({ kind: 'tools', key: index, name, calls: [entry] });
        }
        return;
      }
      case 'raw':
        current(index).items.push({
          kind: 'raw',
          key: index,
          line: entry.line,
          ...(entry.service === true ? { service: true as const } : {}),
        });
        return;
    }
  });

  return {
    ...(session === undefined ? {} : { session }),
    turns,
    ...(result === undefined ? {} : { result }),
    toolCalls,
  };
}

/** Поля входа, которые лучше всего называют вызов, — по убыванию. */
const KEY_ARGUMENTS = ['file_path', 'path', 'command', 'pattern', 'url', 'query', 'description', 'prompt', 'notebook_path', 'skill'];

function firstLine(text: string): string {
  const line = text.split('\n').find((part) => part.trim() !== '') ?? '';
  return line.trim();
}

/**
 * Главный аргумент вызова одной строкой: путь у Read/Edit, команда у Bash,
 * шаблон у Grep… Незнакомый инструмент называется своим первым строковым
 * полем; вход без строк — пустой строкой.
 */
export function toolSummary(input: unknown): string {
  if (typeof input === 'string') return firstLine(input);
  if (typeof input !== 'object' || input === null || Array.isArray(input)) return '';
  const record = input as Record<string, unknown>;
  for (const name of KEY_ARGUMENTS) {
    const value = record[name];
    if (typeof value === 'string' && value.trim() !== '') return firstLine(value);
  }
  if (Array.isArray(record.todos)) return `${record.todos.length} items`;
  for (const value of Object.values(record)) {
    if (typeof value === 'string' && value.trim() !== '') return firstLine(value);
  }
  return '';
}
