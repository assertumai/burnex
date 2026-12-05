import { readFileSync, statSync } from 'node:fs';

import { isAlias, isMap, isScalar, isSeq, LineCounter, parseDocument, type Document, type Node } from 'yaml';

/**
 * Место диагностики в исходном тексте: строка и колонка узла YAML по пути
 * внутри документа.
 *
 * Документ разбирается в значения без позиций (`readYamlDocument`), и всякая
 * диагностика называет место путём — `jobs.build.steps.0.timeout`. Путь точен,
 * но по нему не перейти из терминала и редактора; строку и колонку даёт
 * повторный разбор того же файла с сохранением узлов. Разбор ленивый и только
 * на пути отказа: документ без замечаний второго прохода не стоит.
 */

export interface SourcePosition {
  /** Номер строки, с единицы. */
  readonly line: number;
  /** Номер колонки, с единицы. */
  readonly column: number;
}

interface ParsedSource {
  readonly mtimeMs: number;
  readonly document: Document.Parsed;
  readonly lines: LineCounter;
}

/**
 * Разобранные файлы по пути. Диагностик на файл бывает десятки, а файл один;
 * время изменения в ключе делает запись безопасной и в долгоживущем процессе.
 */
const sources = new Map<string, ParsedSource | undefined>();

function parsedSource(file: string): ParsedSource | undefined {
  let mtimeMs: number;
  try {
    mtimeMs = statSync(file).mtimeMs;
  } catch {
    return undefined;
  }
  const cached = sources.get(file);
  if (cached !== undefined && cached.mtimeMs === mtimeMs) return cached;

  let parsed: ParsedSource | undefined;
  try {
    const lines = new LineCounter();
    const document = parseDocument(readFileSync(file, 'utf8'), { lineCounter: lines });
    parsed = document.errors.length > 0 ? undefined : { mtimeMs, document, lines };
  } catch {
    parsed = undefined;
  }
  sources.set(file, parsed);
  return parsed;
}

function resolved(node: unknown, document: Document.Parsed): unknown {
  return isAlias(node) ? node.resolve(document) : node;
}

function startOf(node: unknown): number | undefined {
  const range = (node as Node | null | undefined)?.range;
  return range === undefined || range === null ? undefined : range[0];
}

function keyName(key: unknown): string {
  return isScalar(key) ? String(key.value) : String(key);
}

/**
 * Спуститься по пути и вернуть смещение самого глубокого найденного узла.
 * У записи словаря местом считается её ключ — строка, на которой автор его
 * написал; у элемента списка — начало элемента. Сегмент, которого в тексте
 * нет (диагностика об отсутствующем ключе), обрывает спуск, и местом остаётся
 * словарь, где ключу следовало быть.
 */
function descend(source: ParsedSource, path: readonly (string | number)[], key: string | undefined): number | undefined {
  let node = resolved(source.document.contents, source.document);
  let offset: number | undefined;

  const step = (segment: string | number): boolean => {
    if (isMap(node)) {
      const pair = node.items.find((item) => keyName(item.key) === String(segment));
      if (pair === undefined) return false;
      offset = startOf(pair.key) ?? offset;
      node = resolved(pair.value, source.document);
      return true;
    }
    if (isSeq(node)) {
      const item = node.items[Number(segment)];
      if (item === undefined || !Number.isInteger(Number(segment))) return false;
      offset = startOf(item) ?? offset;
      node = resolved(item, source.document);
      return true;
    }
    return false;
  };

  for (const segment of path) {
    if (!step(segment)) break;
  }
  if (key !== undefined) step(key);
  return offset;
}

/**
 * Позиция узла по пути сегментами. `key` — ключ словаря, лежащего по этому
 * пути: так называется лишний ключ, у которого собственного пути нет.
 *
 * Путь диагностики о работе всегда начинается с `jobs.<id>`, даже когда тело
 * работы пришло из подключённого файла (`uses`), где шаги лежат в корне.
 * Поэтому путь, не нашедший в корне `jobs`, пробуется ещё раз без этих двух
 * сегментов.
 */
export function locateInFile(
  file: string,
  path: readonly (string | number)[],
  key?: string,
): SourcePosition | undefined {
  const source = parsedSource(file);
  if (source === undefined) return undefined;

  const root = resolved(source.document.contents, source.document);
  const rooted =
    path[0] === 'jobs' && path.length >= 2 && isMap(root) && !root.items.some((item) => keyName(item.key) === 'jobs')
      ? path.slice(2)
      : path;

  const offset = descend(source, matrixSource(root, rooted, source.document), key);
  if (offset === undefined) return undefined;
  const position = source.lines.linePos(offset);
  return { line: position.line, column: position.col };
}

/**
 * Экземпляр матрицы (`translate-en`) в тексте не записан — записана работа
 * `translate` с ключом `matrix`. Путь экземпляра указывает на неё: самое
 * длинное имя работы с матрицей, которым идентификатор начинается.
 */
function matrixSource(root: unknown, path: readonly (string | number)[], document: Document.Parsed): readonly (string | number)[] {
  if (path[0] !== 'jobs' || path.length < 2 || !isMap(root)) return path;
  const jobs = resolved(root.items.find((item) => keyName(item.key) === 'jobs')?.value, document);
  if (!isMap(jobs)) return path;
  const id = String(path[1]);
  if (jobs.items.some((item) => keyName(item.key) === id)) return path;
  const source = jobs.items
    .filter((item) => {
      const entry = resolved(item.value, document);
      return id.startsWith(`${keyName(item.key)}-`) && isMap(entry) && entry.items.some((field) => keyName(field.key) === 'matrix');
    })
    .map((item) => keyName(item.key))
    .sort((left, right) => right.length - left.length)[0];
  return source === undefined ? path : ['jobs', source, ...path.slice(2)];
}

/** Позиция по строке пути, как её несут диагностики: сегменты через точку. */
export function locateAt(file: string, at: string): SourcePosition | undefined {
  // Место внутри текстового файла (промпт) диагностика уже называет позицией.
  const literal = /^(\d+):(\d+)$/.exec(at);
  if (literal !== null) return { line: Number(literal[1]), column: Number(literal[2]) };
  return locateInFile(file, at.split('.'));
}
