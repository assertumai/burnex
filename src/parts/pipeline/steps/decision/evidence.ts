import { execFileSync } from 'node:child_process';
import { copyFileSync, globSync, mkdirSync, readFileSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { basename, isAbsolute, join, relative, resolve as resolvePath, sep } from 'node:path';

import type { StepKindEvidence } from '../../surface.js';

/**
 * Материалы ожидания решения (`decision.show`): что человек видит до того,
 * как выбрать исход, — картинки, документ, ссылка на сборку, сводка изменений
 * дерева.
 *
 * Разрешаются в момент открытия ожидания, а не при разборе пайплайна: глоб
 * раскрывается по дереву, каким его оставили работы выше, а файлы
 * **копируются** в каталог шага (`evidence/`). Копия — не прихоть: человек
 * одобряет ровно то, что видел, даже если соседняя работа тем временем
 * перепишет файл в дереве; копия переживает уборку рабочего дерева и остаётся
 * в истории прогона; и витрина отдаёт файлы только из каталога прогона, не
 * из произвольного места диска.
 *
 * Отсутствующий файл — пометка `not_found` в перечне, а не отказ шага:
 * спросить человека можно и без картинки, а молча убрать пункт значило бы
 * спрятать, что сборка её не произвела.
 */

/** Одна запись `show` в документе. */
export type ShowItem =
  | { readonly image: string; readonly title?: string }
  | { readonly file: string; readonly title?: string }
  | { readonly link: string; readonly title?: string }
  | { readonly diff: true; readonly title?: string };

/**
 * Пределы материалов — в одном месте (docs/decisions.md, «Материалы для
 * решения»). Перечень пишется в состояние прогона, которое переписывается на
 * каждом шаге, а копии ложатся в каталог прогона: оба растут не дальше этих
 * чисел.
 */
export const EVIDENCE_LIMITS = {
  /** Записей в `show` — проверяется линтом. */
  items: 12,
  /** Файлов после раскрытия глобов — на всё ожидание. */
  files: 24,
  /** Один файл. Крупнее — пометка `too_large`, без копии. */
  fileBytes: 10 * 1024 * 1024,
  /** Все копии ожидания вместе. Сверх — пометка `over_limit`. */
  totalBytes: 32 * 1024 * 1024,
} as const;

/** Каталог копий внутри каталога шага. */
export const EVIDENCE_DIR = 'evidence';

/** Путь записи выходит за рабочее дерево: абсолютный либо через `..`. */
export function escapesTree(path: string): boolean {
  if (isAbsolute(path)) return true;
  return path.split(/[\\/]/).includes('..');
}

const GLOB_CHARS = /[*?[]/;

interface Budget {
  files: number;
  bytes: number;
  serial: number;
}

/** Разрешить `show` по рабочему дереву `cwd`, скопировав файлы в `<stepDir>/evidence/`. */
export function collectEvidence(show: readonly ShowItem[], cwd: string, stepDir: string): StepKindEvidence[] {
  const out: StepKindEvidence[] = [];
  const budget: Budget = { files: 0, bytes: 0, serial: 0 };
  const target = join(stepDir, EVIDENCE_DIR);
  const root = realRoot(cwd);

  for (const item of show) {
    const title = item.title === undefined ? {} : { title: item.title };
    if ('link' in item) {
      out.push({ kind: 'link', url: item.link, ...title });
      continue;
    }
    if ('diff' in item) {
      out.push({ kind: 'diff', ...title, ...diffSummary(cwd, target, budget) });
      continue;
    }
    const kind = 'image' in item ? 'image' : 'file';
    const pattern = 'image' in item ? item.image : item.file;
    const found = matchFiles(pattern, cwd, root);
    if (found.length === 0) {
      out.push({ kind, name: pattern, problem: 'not_found', ...title });
      continue;
    }
    for (const [index, path] of found.entries()) {
      if (budget.files >= EVIDENCE_LIMITS.files) {
        out.push({ kind, name: pattern, problem: 'over_limit', skipped: found.length - index, ...title });
        break;
      }
      out.push({ kind, ...title, ...copyOne(path, cwd, target, budget) });
    }
  }

  return out;
}

/** Файлы по записи: глоб раскрывается, обычный путь проверяется; всё — внутри дерева. */
function matchFiles(pattern: string, cwd: string, root: string | undefined): string[] {
  if (pattern.trim() === '' || escapesTree(pattern) || root === undefined) return [];
  const candidates = GLOB_CHARS.test(pattern)
    ? (globSync(pattern, { cwd }) as string[]).map((match) => resolvePath(cwd, match))
    : [resolvePath(cwd, pattern)];
  return candidates.filter((path) => insideTree(path, root)).sort();
}

/**
 * Файл лежит в дереве и после разрешения символических ссылок: ссылка из
 * дерева на `~/.ssh/id_rsa` иначе скопировалась бы в каталог прогона и стала
 * бы доступна витрине.
 */
function insideTree(path: string, root: string): boolean {
  try {
    const real = realpathSync(path);
    if (real !== root && !real.startsWith(root + sep)) return false;
    return statSync(real).isFile();
  } catch {
    return false;
  }
}

function realRoot(cwd: string): string | undefined {
  try {
    return realpathSync(cwd);
  } catch {
    return undefined;
  }
}

function copyOne(path: string, cwd: string, target: string, budget: Budget): Omit<StepKindEvidence, 'kind'> {
  const name = relative(cwd, path).split(sep).join('/');
  const bytes = statSync(path).size;
  if (bytes > EVIDENCE_LIMITS.fileBytes) return { name, bytes, problem: 'too_large' };
  if (budget.bytes + bytes > EVIDENCE_LIMITS.totalBytes) return { name, bytes, problem: 'over_limit' };
  budget.files += 1;
  budget.bytes += bytes;
  const copy = join(target, nextName(budget, basename(path)));
  mkdirSync(target, { recursive: true });
  copyFileSync(path, copy);
  return { name, path: copy, bytes };
}

/** Имя копии с порядковым номером: одноимённые файлы из разных каталогов не затирают друг друга. */
function nextName(budget: Budget, base: string): string {
  budget.serial += 1;
  return `${String(budget.serial).padStart(2, '0')}-${base}`;
}

/** Потолок вывода git для сводки: сводка — пути и числа, не содержимое. */
const GIT_MAX_BUFFER = 8 * 1024 * 1024;

/** Сколько байт неотслеживаемого файла читать ради подсчёта строк. */
const UNTRACKED_COUNT_BYTES = 1024 * 1024;

interface DiffLine {
  readonly path: string;
  readonly added?: number;
  readonly removed?: number;
  readonly untracked?: true;
}

/**
 * Сводка изменений дерева относительно `HEAD`: файлы и строки `+/-`, в том
 * числе новые неотслеживаемые файлы. Дёшево — `git diff --numstat` и
 * `ls-files`, без содержимого; дерево без git (`workspace.mode: copy`) даёт
 * пометку `unavailable`, а не отказ шага. Сама сводка ложится текстовым
 * файлом рядом с прочими копиями: витрина читает её тем же маршрутом.
 */
function diffSummary(cwd: string, target: string, budget: Budget): Omit<StepKindEvidence, 'kind'> {
  let lines: DiffLine[];
  try {
    lines = [...trackedChanges(cwd), ...untrackedFiles(cwd)];
  } catch {
    return { problem: 'unavailable' };
  }

  const added = lines.reduce((sum, line) => sum + (line.added ?? 0), 0);
  const removed = lines.reduce((sum, line) => sum + (line.removed ?? 0), 0);
  const text = lines
    .map((line) => {
      const plus = line.added === undefined ? '-' : `+${line.added}`;
      const minus = line.removed === undefined ? '-' : `-${line.removed}`;
      return `${plus.padStart(7)} ${minus.padStart(7)}  ${line.path}${line.untracked === true ? '  (new)' : ''}`;
    })
    .join('\n');

  const body = `${lines.length} files changed, +${added} -${removed}\n\n${text}\n`;
  const bytes = Buffer.byteLength(body);
  mkdirSync(target, { recursive: true });
  const copy = join(target, nextName(budget, 'changes.txt'));
  writeFileSync(copy, body);
  return { name: 'changes.txt', path: copy, bytes, files: lines.length, added, removed };
}

function git(cwd: string, args: readonly string[]): string {
  return execFileSync('git', ['-C', cwd, '-c', 'core.quotePath=false', ...args], {
    encoding: 'utf8',
    maxBuffer: GIT_MAX_BUFFER,
    stdio: ['ignore', 'pipe', 'ignore'],
  });
}

function trackedChanges(cwd: string): DiffLine[] {
  const out: DiffLine[] = [];
  for (const row of git(cwd, ['diff', '--numstat', 'HEAD']).split('\n')) {
    const [plus, minus, ...rest] = row.split('\t');
    if (plus === undefined || minus === undefined || rest.length === 0) continue;
    out.push({
      path: rest.join('\t'),
      ...(plus === '-' ? {} : { added: Number(plus) }),
      ...(minus === '-' ? {} : { removed: Number(minus) }),
    });
  }
  return out;
}

function untrackedFiles(cwd: string): DiffLine[] {
  return git(cwd, ['ls-files', '--others', '--exclude-standard', '-z'])
    .split('\0')
    .filter((path) => path !== '')
    .map((path) => {
      const lines = countLines(join(cwd, path));
      return { path, untracked: true as const, ...(lines === undefined ? {} : { added: lines, removed: 0 }) };
    });
}

/** Строк в текстовом файле; двоичный или крупный файл — `undefined`, как `-` у `--numstat`. */
function countLines(path: string): number | undefined {
  try {
    if (statSync(path).size > UNTRACKED_COUNT_BYTES) return undefined;
    const buffer = readFileSync(path);
    if (buffer.includes(0)) return undefined;
    if (buffer.length === 0) return 0;
    let count = 0;
    for (const byte of buffer) if (byte === 0x0a) count += 1;
    return buffer[buffer.length - 1] === 0x0a ? count : count + 1;
  } catch {
    return undefined;
  }
}
