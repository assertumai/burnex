import { createHash } from 'node:crypto';

import type { Witness } from './history.js';
import type { Trace, TraceCall } from './trace.js';

/**
 * Правила кандидатов: чистый код над трейсом и свидетелями, без модели
 * (design.md изменения `agent-session-optimize`, Решение 7). Правило
 * выдвигает гипотезу, а не решение: частая пара не равна алгоритму, поэтому
 * каждый кандидат несёт свидетельства и пометку гипотезы, а не прошедшее
 * порог уходит в отклонённые с причиной. Ничего не применяется.
 */

export const CANDIDATES_VERSION = 2;

export type CandidateClass = 'chain' | 'polling' | 'prefetch' | 'tool_scope' | 'cache_rewrite';
export type CandidateTarget = 'cli' | 'mcp' | 'file';
/** Вид предложения: вынести в код, получить до старта, сузить инструменты, стабилизировать префикс. */
export type Proposal = 'script' | 'context' | 'scope' | 'isolation';

export interface EvidenceRun {
  readonly run: string;
  /** Номера вызовов (`i`) в трейсе этого прогона. */
  readonly calls: readonly number[];
}

export interface Candidate {
  readonly id: string;
  readonly class: CandidateClass;
  readonly proposal: Proposal;
  readonly target: CandidateTarget;
  readonly summary: string;
  /** Что именно повторяется: команды, файлы, инструменты. */
  readonly items?: readonly string[];
  /** Ход модели — у `cache_rewrite`. */
  readonly turn?: number;
  readonly evidence: { readonly runs: readonly EvidenceRun[] };
  /** Число вызовов в свидетельствах текущего прогона; вызовы свидетелей не суммируются. */
  readonly calls: number;
  /**
   * Наблюдаемое число обращений к модели, которые занял повтор. `null` — поток
   * не размечает ходы (Codex): хотя бы у одного вызова `turn` неизвестен, и
   * число вызовов за число обращений не выдаётся.
   */
  readonly round_trips: number | null;
  /** Наблюдаемый размер результатов, прошедших через контекст. Байты в токены не переводятся. */
  readonly observed_result_bytes: number;
  /** Детерминированность повтора — гипотеза до проверки человеком. */
  readonly determinism: 'hypothesis';
  /** Пусто до замера (Решение 10). */
  readonly measured_savings: null;
}

export interface RejectedCandidate {
  readonly class: CandidateClass;
  readonly reason: string;
  readonly summary: string;
  readonly evidence: { readonly runs: readonly EvidenceRun[] };
}

export interface PossibleProgram {
  /** Номера вызовов одной группы `command_execution` между сообщениями модели. */
  readonly calls: readonly number[];
  readonly observed_result_bytes: number;
}

export interface RuleResult {
  readonly candidates: readonly Candidate[];
  readonly rejected_candidates: readonly RejectedCandidate[];
  readonly possible_programs: readonly PossibleProgram[];
}

export interface RuleInput {
  readonly runId: string;
  readonly trace: Trace;
  readonly witnesses: readonly Witness[];
  /** Запись шага в замке: объявленные `permissions.allow` и `mcp`. */
  readonly lockEntry?: Record<string, unknown> | undefined;
  /** Шаг продолжает общую или чужую сессию: его первое сообщение — не первое сообщение сессии. */
  readonly sessionShared: boolean;
}

/**
 * Пороги правил. Подобраны по первым живым разборам и названы в одном месте:
 * design.md оставляет их открытым вопросом до замера на эталоне.
 */
export const THRESHOLDS = {
  /** Минимальная длина серии `chain`. */
  chain: 3,
  /** Минимальное число повторов подряд для `polling`. */
  polling: 3,
  /** Минимум прогонов с тем же определением шага (текущий включён) для `prefetch` и `tool_scope`. */
  runs: 3,
  /** Доля прогонов, в которых повтор обязан встретиться. */
  prefetchShare: 0.8,
  /** Минимум чтений оболочкой при доступных Read/Grep. */
  shellReads: 3,
  /** `cache_rewrite`: доля входа, записанная в кеш, и потолок доли, прочитанной из него. */
  cacheWriteShare: 0.5,
  cacheReadShare: 0.1,
} as const;

export const NOT_ENOUGH_WITNESSES = 'недостаточно свидетелей';

const SHELL_TOOLS = new Set(['Bash', 'command_execution']);
const READ_TOOLS = new Set(['Read', 'Grep', 'Glob', 'NotebookRead']);
/** Команды оболочки, которые только читают: их серия — чтение, а не алгоритм. */
const SHELL_READERS = new Set(['cat', 'grep', 'rg', 'sed', 'head', 'tail', 'nl', 'ls', 'find', 'wc']);
/** То, для чего у Claude Code есть Read и Grep. */
const SHELL_READ_DUPLICATES = new Set(['cat', 'grep', 'sed', 'head', 'tail']);

/** Программа команды оболочки: без `cd <каталог> &&` и присваиваний окружения впереди. */
export function shellProgram(command: string): string | undefined {
  let rest = command.trim();
  for (;;) {
    const prefix = /^(?:cd\s+\S+\s*(?:&&|;)\s*|[A-Za-z_][A-Za-z0-9_]*=\S*\s+)/.exec(rest);
    if (prefix === null) break;
    rest = rest.slice(prefix[0].length);
  }
  const word = /^[^\s;|&]+/.exec(rest)?.[0];
  return word === undefined ? undefined : word.split('/').pop();
}

/**
 * Распознаватель простого чтения оболочкой — для правила `prefetch`
 * (design.md, Решение 7). Консервативный: принимает узкий язык и отказывает
 * всему, чего не узнал. Гарантия условная: команда только читает, если её
 * синтаксис распознан и утилиты ведут себя стандартно (подмена `cat` в `PATH`
 * или алиас вне ведения разбора).
 *
 * Лексика. Слова разделяют пробел и таб. Одинарные кавычки — литерал; двойные
 * — только без `$`, `` ` `` и `\` внутри. Вне кавычек любой управляющий знак
 * оболочки, перевод строки или незакрытая кавычка — отказ. Единственный
 * оператор — `&&` после `cd <слово>` в начале.
 */
type ShellToken = { readonly word: string } | { readonly and: true };

const SHELL_SPECIAL = new Set([...';&|<>()$`\\*?[]{}!~#']);

function shellTokens(command: string): ShellToken[] | undefined {
  const tokens: ShellToken[] = [];
  let word: string | undefined;
  const flush = (): void => {
    if (word !== undefined) tokens.push({ word });
    word = undefined;
  };

  for (let i = 0; i < command.length; i += 1) {
    const char = command[i] as string;
    if (char === '\n' || char === '\r') return undefined;
    if (char === ' ' || char === '\t') {
      flush();
    } else if (char === "'") {
      const end = command.indexOf("'", i + 1);
      if (end === -1) return undefined;
      const inner = command.slice(i + 1, end);
      if (/[\n\r]/.test(inner)) return undefined;
      word = (word ?? '') + inner;
      i = end;
    } else if (char === '"') {
      const end = command.indexOf('"', i + 1);
      if (end === -1) return undefined;
      const inner = command.slice(i + 1, end);
      if (/[$`\\\n\r]/.test(inner)) return undefined;
      word = (word ?? '') + inner;
      i = end;
    } else if (char === '&' && command[i + 1] === '&') {
      flush();
      tokens.push({ and: true });
      i += 1;
    } else if (SHELL_SPECIAL.has(char)) {
      return undefined;
    } else {
      word = (word ?? '') + char;
    }
  }
  flush();
  return tokens;
}

interface ReaderOptions {
  /** Опции без значения, записанные целиком: `-n`, `--hidden`. */
  readonly flags?: readonly string[];
  /** Опции со значением следующим словом; значение — целое число. */
  readonly counts?: readonly string[];
  /** Опции со значением следующим словом; значение — любое статическое слово. */
  readonly values?: readonly string[];
  /** Буквы, из которых складывается кластер коротких опций (`-la`). */
  readonly cluster?: string;
  /** Опции, записанные одним словом особого вида: `-n50`, `-50`. */
  readonly inline?: RegExp;
}

const HEAD_OPTIONS: ReaderOptions = { counts: ['-n', '-c'], inline: /^-n?\d+$/ };

/**
 * `Map`, а не объект: имя программы приходит из команды, и у объекта
 * `constructor`, `toString` и `__proto__` нашлись бы в прототипе.
 * `cluster` — буквы коротких опций без значения, которые можно писать слитно
 * (`grep -rn`); опции со значением (`-A`, `-g`) в кластер не входят.
 */
const READERS: ReadonlyMap<string, ReaderOptions> = new Map<string, ReaderOptions>([
  ['cat', { flags: ['-n'], cluster: 'n' }],
  ['head', HEAD_OPTIONS],
  ['tail', HEAD_OPTIONS],
  ['nl', {}],
  ['wc', { flags: ['-l', '-c', '-w', '-m'], cluster: 'lcwm' }],
  ['ls', { cluster: 'laA1hRtrSdF' }],
  [
    'grep',
    {
      flags: ['-n', '-i', '-l', '-L', '-c', '-w', '-x', '-F', '-E', '-r', '-R', '-H', '-h', '-o', '-v', '-s', '-q'],
      cluster: 'nilLcwxFErRHhovsq',
      counts: ['-A', '-B', '-C'],
      values: ['-e'],
    },
  ],
  [
    'rg',
    {
      flags: ['-n', '-i', '-l', '-c', '-w', '-F', '-H', '-o', '-v', '-S', '--no-heading', '--hidden'],
      cluster: 'nilcwFHovS',
      counts: ['-A', '-B', '-C'],
      values: ['-g', '-t', '-e'],
    },
  ],
]);

/** Скрипт `sed -n`: только печать диапазонов строк — `1,200p`, `5p;10,20p`. */
const SED_PRINT = /^\d+(,\d+)?p(;\d+(,\d+)?p)*$/;

function plainReaderArgs(program: string, args: readonly string[]): boolean {
  if (program === 'sed') {
    // Ровно `-n`, один скрипт печати, дальше файлы: у `sed` пишут и опции
    // (`-i`), и команды скрипта (`w файл`), поэтому свободы здесь нет.
    const [flag, script, ...files] = args;
    return flag === '-n' && script !== undefined && SED_PRINT.test(script) && files.every((file) => !file.startsWith('-'));
  }

  const options = READERS.get(program);
  if (options === undefined) return false;
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i] as string;
    // `--` завершает опции: дальше только операнды.
    if (arg === '--') return true;
    // Слово на `-` — опция; неизвестная — отказ.
    if (!arg.startsWith('-')) continue;
    if (options.flags?.includes(arg) === true) continue;
    if (options.inline?.test(arg) === true) continue;
    if (options.cluster !== undefined && arg.length > 1 && [...arg.slice(1)].every((letter) => options.cluster?.includes(letter))) continue;
    const value = args[i + 1];
    if (options.counts?.includes(arg) === true && value !== undefined && /^\d+$/.test(value)) {
      i += 1;
      continue;
    }
    if (options.values?.includes(arg) === true && value !== undefined) {
      i += 1;
      continue;
    }
    return false;
  }
  return true;
}

/**
 * Только ли читает команда оболочки — по ПОЛНОЙ команде, а не по первому
 * слову: `sed -n 'w out' in` и `rg --pre=./x p f` начинаются как чтение.
 * Префикс — только `cd <статическое слово> &&`, ноль и больше раз;
 * присваивания окружения, конвейеры, перенаправления и подстановки — отказ.
 */
export function isPlainRead(command: string): boolean {
  const tokens = shellTokens(command);
  if (tokens === undefined) return false;

  let start = 0;
  for (;;) {
    const [cd, dir, and] = tokens.slice(start, start + 3);
    if (cd === undefined || !('word' in cd) || cd.word !== 'cd') break;
    if (dir === undefined || !('word' in dir) || dir.word.startsWith('-')) return false;
    if (and === undefined || !('and' in and)) return false;
    start += 3;
  }

  const words: string[] = [];
  for (const token of tokens.slice(start)) {
    if (!('word' in token)) return false;
    words.push(token.word);
  }
  const [program, ...args] = words;
  return program !== undefined && plainReaderArgs(program, args);
}

function programOf(call: TraceCall): string | undefined {
  return SHELL_TOOLS.has(call.name) ? shellProgram(call.inputSummary) : undefined;
}

function mcpServerOf(name: string): string | undefined {
  return /^mcp__(.+?)__/.exec(name)?.[1];
}

function targetOf(call: TraceCall): CandidateTarget {
  if (call.name.startsWith('mcp__')) return 'mcp';
  if (READ_TOOLS.has(call.name)) return 'file';
  const program = programOf(call);
  return program !== undefined && SHELL_READERS.has(program) ? 'file' : 'cli';
}

/**
 * Ключ серии: программа у оболочки, сервер у MCP, общее «чтение» у читающих
 * инструментов. Вызов без ключа (правка файла, поиск инструмента, субагент)
 * серию прерывает и сам в неё не входит.
 */
function chainKey(call: TraceCall): string | undefined {
  const server = mcpServerOf(call.name);
  if (server !== undefined) return `mcp:${server}`;
  if (READ_TOOLS.has(call.name)) return 'file:read';
  const program = programOf(call);
  if (program === undefined) return undefined;
  return SHELL_READERS.has(program) ? 'file:read' : `cli:${program}`;
}

/**
 * Повтор вызова MCP-инструмента предлагается видом `context`: моста от
 * `script` к MCP-серверам шага нет. Чтение файлов — тоже `context`.
 */
function proposalFor(target: CandidateTarget): Proposal {
  return target === 'cli' ? 'script' : 'context';
}

function roundTrips(calls: readonly TraceCall[]): number | null {
  // Несколько вызовов одного сообщения модели — одно обращение к ней. Вызов
  // без хода (Codex) делает величину неизвестной: считать его отдельным
  // обращением значило бы выдать число вызовов за число обращений.
  const turns = new Set<number>();
  for (const call of calls) {
    if (call.turn === null) return null;
    turns.add(call.turn);
  }
  return turns.size;
}

function resultBytes(calls: readonly TraceCall[]): number {
  return calls.reduce((sum, call) => sum + (call.resultBytes ?? 0), 0);
}

function evidenceOf(run: string, calls: readonly TraceCall[]): { runs: EvidenceRun[] } {
  return { runs: [{ run, calls: calls.map((call) => call.i) }] };
}

function unique(values: readonly string[]): string[] {
  return [...new Set(values)];
}

/** Вызовы основного контекста: вызовы субагентов в правилах не считаются. */
function mainCalls(trace: Trace): TraceCall[] {
  return trace.calls.filter((call) => call.parent === null);
}

/**
 * Разбить на максимальные серии подряд идущих вызовов с одним ключом. Граница
 * попытки серию рвёт: следующая попытка — новый запуск бэкенда, и её первый
 * вызов не продолжает то, что делала предыдущая.
 */
function runsBy(calls: readonly TraceCall[], keyOf: (call: TraceCall) => string | undefined): TraceCall[][] {
  const runs: TraceCall[][] = [];
  let current: TraceCall[] = [];
  let currentKey: string | undefined;
  for (const call of calls) {
    const key = keyOf(call);
    if (key !== undefined && key === currentKey && call.attempt === current[0]?.attempt) {
      current.push(call);
      continue;
    }
    if (current.length > 0) runs.push(current);
    current = key === undefined ? [] : [call];
    currentKey = key;
  }
  if (current.length > 0) runs.push(current);
  return runs;
}

type Draft = Omit<Candidate, 'id' | 'calls' | 'determinism' | 'measured_savings'>;

interface Findings {
  readonly drafts: Draft[];
  readonly rejected: RejectedCandidate[];
}

function findPolling(input: RuleInput, out: Findings): void {
  const series = runsBy(mainCalls(input.trace), (call) => `${call.name}\0${call.inputDigest}`);
  for (const calls of series) {
    if (calls.length < 2) continue;
    const first = calls[0] as TraceCall;
    const summary = `${first.name} с одним и тем же входом подряд, вызовов: ${calls.length} — ${first.inputSummary}`;
    if (calls.length < THRESHOLDS.polling) {
      out.rejected.push({
        class: 'polling',
        reason: `повторов подряд меньше порога (${calls.length} < ${THRESHOLDS.polling})`,
        summary,
        evidence: evidenceOf(input.runId, calls),
      });
      continue;
    }
    const target = targetOf(first);
    out.drafts.push({
      class: 'polling',
      proposal: proposalFor(target),
      target,
      summary,
      items: [`${first.name}: ${first.inputSummary}`],
      evidence: evidenceOf(input.runId, calls),
      round_trips: roundTrips(calls),
      observed_result_bytes: resultBytes(calls),
    });
  }
}

function findChains(input: RuleInput, out: Findings): void {
  // Ошибка и возможная программа Codex серию прерывают: первая — потому что
  // после неё модель решает заново, вторая — потому что без захвата трафика
  // не отличить несколько ходов от одной программы.
  const series = runsBy(mainCalls(input.trace), (call) =>
    call.isError === true || call.possibleProgram !== undefined ? undefined : chainKey(call),
  );
  for (const calls of series) {
    if (calls.length < 2) continue;
    // Один и тот же вход подряд — это опрос, а не цепочка.
    if (new Set(calls.map((call) => `${call.name}\0${call.inputDigest}`)).size < 2) continue;

    const key = chainKey(calls[0] as TraceCall) as string;
    const subject = key.slice(key.indexOf(':') + 1);
    const target = key.slice(0, key.indexOf(':')) as CandidateTarget;
    const summary =
      target === 'file'
        ? `чтения подряд, вызовов: ${calls.length}`
        : `вызовы ${subject} подряд без ошибок между ними: ${calls.length}`;
    if (calls.length < THRESHOLDS.chain) {
      out.rejected.push({
        class: 'chain',
        reason: `серия короче порога (${calls.length} < ${THRESHOLDS.chain})`,
        summary,
        evidence: evidenceOf(input.runId, calls),
      });
      continue;
    }
    out.drafts.push({
      class: 'chain',
      proposal: proposalFor(target),
      target,
      summary,
      items: calls.map((call) => (SHELL_TOOLS.has(call.name) ? call.inputSummary : `${call.name}: ${call.inputSummary}`)),
      evidence: evidenceOf(input.runId, calls),
      round_trips: roundTrips(calls),
      observed_result_bytes: resultBytes(calls),
    });
  }
}

/**
 * Ключ запроса к источнику: один и тот же в разных прогонах после
 * нормализации путей.
 *
 * - `Read`/`NotebookRead` — полный путь файла без окна строк: читать тот же
 *   файл другим окном — то же чтение. Вход без корректного пути ключа не даёт.
 * - Оболочка — только простое чтение (`isPlainRead` по полной команде): ключ —
 *   дайджест полной нормализованной команды вместе с префиксами `cd … &&`.
 *   Команда, которую распознаватель не признал чтением, источником не считается.
 * - Вызов с ошибкой не источник вовсе: получать до старта то, что не удалось, незачем.
 */
function sourceKey(call: TraceCall): string | undefined {
  if (call.isError === true) return undefined;
  if (call.name === 'Read' || call.name === 'NotebookRead') {
    return call.sourceDigest === null ? undefined : `${call.name}\0${call.sourceDigest}`;
  }
  if (SHELL_TOOLS.has(call.name)) {
    if (call.command === null || !isPlainRead(call.command)) return undefined;
    return `shell\0${createHash('sha256').update(call.command).digest('hex').slice(0, 16)}`;
  }
  if (READ_TOOLS.has(call.name) || call.name.startsWith('mcp__')) return `${call.name}\0${call.inputDigest}`;
  return undefined;
}

function sameDefinition(input: RuleInput): Witness[] {
  // Правила `prefetch` и `tool_scope` считают только прогоны с тем же
  // определением шага: другой промпт или права — другой шаг.
  return input.witnesses.filter((witness) => witness.sameDefinition && witness.trace.format !== 'unsupported');
}

function findPrefetch(input: RuleInput, out: Findings): void {
  const byKey = new Map<string, TraceCall[]>();
  for (const call of mainCalls(input.trace)) {
    const key = sourceKey(call);
    if (key === undefined) continue;
    byKey.set(key, [...(byKey.get(key) ?? []), call]);
  }
  if (byKey.size === 0) return;

  const witnesses = sameDefinition(input);
  const total = witnesses.length + 1;
  if (total < THRESHOLDS.runs) {
    const calls = [...byKey.values()].flat();
    out.rejected.push({
      class: 'prefetch',
      reason: NOT_ENOUGH_WITNESSES,
      summary: `чтения и запросы к источникам этой сессии, разных: ${byKey.size}; прогонов шага с тем же определением ${total} из ${THRESHOLDS.runs}`,
      evidence: evidenceOf(input.runId, calls),
    });
    return;
  }

  const witnessKeys = witnesses.map((witness) => {
    const keys = new Map<string, number[]>();
    for (const call of mainCalls(witness.trace)) {
      const key = sourceKey(call);
      if (key !== undefined) keys.set(key, [...(keys.get(key) ?? []), call.i]);
    }
    return { run: witness.runId, keys };
  });

  const stable = new Map<CandidateTarget, { calls: TraceCall[]; runs: Map<string, number[]> }>();
  const unstable: TraceCall[] = [];
  for (const [key, calls] of byKey) {
    const seen = witnessKeys.filter((witness) => witness.keys.has(key));
    if (seen.length + 1 < THRESHOLDS.runs || (seen.length + 1) / total < THRESHOLDS.prefetchShare) {
      unstable.push(...calls);
      continue;
    }
    const target = targetOf(calls[0] as TraceCall);
    const group = stable.get(target) ?? { calls: [], runs: new Map<string, number[]>() };
    group.calls.push(...calls);
    for (const witness of seen) {
      group.runs.set(witness.run, [...(group.runs.get(witness.run) ?? []), ...(witness.keys.get(key) as number[])]);
    }
    stable.set(target, group);
  }

  for (const [target, group] of stable) {
    const items = unique(
      group.calls.map((call) => (call.name === 'Read' || SHELL_TOOLS.has(call.name) ? call.inputSummary : `${call.name}: ${call.inputSummary}`)),
    );
    const what = target === 'file' ? 'чтения файлов' : target === 'mcp' ? 'запросы через MCP' : 'команды';
    out.drafts.push({
      class: 'prefetch',
      // Данные, одинаковые от прогона к прогону, можно получить до старта агента.
      proposal: 'context',
      target,
      summary: `одинаковые ${what}: ${items.length}; прогонов шага, где они встречаются: ${group.runs.size + 1}`,
      items,
      evidence: {
        runs: [
          { run: input.runId, calls: group.calls.map((call) => call.i).sort((a, b) => a - b) },
          ...[...group.runs].map(([run, calls]) => ({ run, calls: [...calls].sort((a, b) => a - b) })),
        ],
      },
      round_trips: roundTrips(group.calls),
      observed_result_bytes: resultBytes(group.calls),
    });
  }

  if (unstable.length > 0) {
    out.rejected.push({
      class: 'prefetch',
      reason: `повтор не устойчив: встречается меньше чем в ${Math.round(THRESHOLDS.prefetchShare * 100)}% из ${total} прогонов`,
      summary: `чтения и запросы этой сессии, разных: ${unique(unstable.map((call) => sourceKey(call) as string)).length}`,
      evidence: evidenceOf(input.runId, unstable),
    });
  }
}

function declaredTools(entry: Record<string, unknown> | undefined, format: Trace['format']): string[] {
  const permissions = entry?.permissions as { allow?: unknown } | undefined;
  // Имена `allow` — в записи Claude Code; поток другого бэкенда называет те же
  // инструменты иначе (`command_execution`), и «не вызван» по имени там ложно.
  // Имена серверов MCP у обоих потоков сводятся к `mcp__<сервер>__…`.
  const allow = format === 'claude' && Array.isArray(permissions?.allow) ? permissions.allow : [];
  const servers = typeof entry?.mcp === 'object' && entry.mcp !== null ? Object.keys(entry.mcp) : [];
  return unique([
    // `Bash(assertum:*)` объявляет инструмент `Bash`; `mcp__x` — весь сервер.
    ...allow
      .filter((item): item is string => typeof item === 'string')
      .map((item) => item.replace(/\(.*$/, '')),
    ...servers.map((server) => `mcp__${server}`),
  ]);
}

function findToolScope(input: RuleInput, out: Findings): void {
  const witnesses = sameDefinition(input);
  const total = witnesses.length + 1;

  const declared = declaredTools(input.lockEntry, input.trace.format);
  if (declared.length > 0) {
    // Вызов субагента — тоже использование инструмента.
    const used = new Set([input.trace, ...witnesses.map((witness) => witness.trace)].flatMap((trace) => trace.calls.map((call) => call.name)));
    const unused = declared.filter(
      (tool) => ![...used].some((name) => name === tool || name.startsWith(`${tool}__`)),
    );
    if (unused.length > 0) {
      const summary = `объявлены, но не вызваны: ${unused.join(', ')}`;
      const evidence = {
        runs: [{ run: input.runId, calls: [] }, ...witnesses.map((witness) => ({ run: witness.runId, calls: [] }))],
      };
      if (total < THRESHOLDS.runs) {
        out.rejected.push({ class: 'tool_scope', reason: NOT_ENOUGH_WITNESSES, summary, evidence });
      } else {
        out.drafts.push({
          class: 'tool_scope',
          proposal: 'scope',
          target: unused.some((tool) => tool.startsWith('mcp__')) ? 'mcp' : 'cli',
          summary: `${summary} — ни в одном из ${total} прогонов шага`,
          items: unused,
          evidence,
          round_trips: 0,
          observed_result_bytes: 0,
        });
      }
    }
  }

  const tools = input.trace.tools;
  if (tools === null || !(tools.includes('Read') || tools.includes('Grep'))) return;
  const shellReads = mainCalls(input.trace).filter((call) => {
    const program = call.name === 'Bash' ? programOf(call) : undefined;
    return program !== undefined && SHELL_READ_DUPLICATES.has(program);
  });
  if (shellReads.length === 0) return;
  const summary = `чтения через Bash (cat/grep/sed) при доступных Read и Grep: ${shellReads.length}`;
  if (shellReads.length < THRESHOLDS.shellReads) {
    out.rejected.push({
      class: 'tool_scope',
      reason: `чтений оболочкой меньше порога (${shellReads.length} < ${THRESHOLDS.shellReads})`,
      summary,
      evidence: evidenceOf(input.runId, shellReads),
    });
    return;
  }
  out.drafts.push({
    class: 'tool_scope',
    proposal: 'scope',
    target: 'cli',
    summary,
    items: unique(shellReads.map((call) => call.inputSummary)),
    evidence: evidenceOf(input.runId, shellReads),
    round_trips: roundTrips(shellReads),
    observed_result_bytes: resultBytes(shellReads),
  });
}

function findCacheRewrites(input: RuleInput, out: Findings): void {
  // У шага, продолжающего общую или чужую сессию, первое сообщение — не
  // первое сообщение сессии, и отличить законную запись от перезаписи нечем.
  if (input.sessionShared) return;
  const messages = input.trace.messages.filter((message) => message.parent === null);
  messages.forEach((message, index) => {
    // Первое сообщение сессии пишет кеш по построению.
    if (index === 0) return;
    const prefix = message.inputTokens + message.cacheReadTokens + message.cacheWriteTokens;
    if (prefix === 0) return;
    if (message.cacheWriteTokens / prefix < THRESHOLDS.cacheWriteShare) return;
    if (message.cacheReadTokens / prefix >= THRESHOLDS.cacheReadShare) return;
    const calls = input.trace.calls.filter((call) => call.turn === message.turn);
    out.drafts.push({
      class: 'cache_rewrite',
      proposal: 'isolation',
      // Префикс переписывает то, что стоит в его начале: состав инструментов и серверов.
      target: 'mcp',
      summary: `ход ${message.turn}: в кеш записано ${message.cacheWriteTokens} токенов из ${prefix} входа, прочитано ${message.cacheReadTokens}`,
      turn: message.turn,
      evidence: evidenceOf(input.runId, calls),
      round_trips: 1,
      observed_result_bytes: 0,
    });
  });
}

function possiblePrograms(trace: Trace): PossibleProgram[] {
  const groups = new Map<number, TraceCall[]>();
  for (const call of trace.calls) {
    if (call.possibleProgram === undefined) continue;
    groups.set(call.possibleProgram, [...(groups.get(call.possibleProgram) ?? []), call]);
  }
  return [...groups.values()].map((calls) => ({
    calls: calls.map((call) => call.i),
    observed_result_bytes: resultBytes(calls),
  }));
}

export function deriveCandidates(input: RuleInput): RuleResult {
  const out: Findings = { drafts: [], rejected: [] };
  findChains(input, out);
  findPolling(input, out);
  findPrefetch(input, out);
  findToolScope(input, out);
  findCacheRewrites(input, out);

  // Рейтинг — только по наблюдаемому: обращения к модели, затем байты
  // результатов. Где поток ходов не размечает (Codex), обращения неизвестны,
  // и кандидат ранжируется по числу вызовов — верхней границе обращений.
  const counted = out.drafts.map((draft) => ({ ...draft, calls: draft.evidence.runs[0]?.calls.length ?? 0 }));
  const weight = (draft: (typeof counted)[number]): number => draft.round_trips ?? draft.calls;
  const ranked = counted.sort((a, b) => weight(b) - weight(a) || b.observed_result_bytes - a.observed_result_bytes);
  const counters = new Map<CandidateClass, number>();
  const candidates = ranked.map((draft): Candidate => {
    const n = (counters.get(draft.class) ?? 0) + 1;
    counters.set(draft.class, n);
    const { calls, ...rest } = draft;
    return { id: `${draft.class}-${n}`, ...rest, calls, determinism: 'hypothesis', measured_savings: null };
  });

  return {
    candidates,
    rejected_candidates: out.rejected,
    possible_programs: possiblePrograms(input.trace),
  };
}
