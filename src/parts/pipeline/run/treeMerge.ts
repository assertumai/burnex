import { execFileSync } from 'node:child_process';
import { readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

import { createAnchorer, sharesRepository } from '../domain/anchor/index.js';
import { BurnexError } from '../../../kernel/errors.js';
import { withTempDir } from '../../../kernel/fs/tempDir.js';
import { readLockJobs } from '../document/lockRead.js';
import { conflictingPaths, jobAnchorRange } from './apply.js';
import { findStepDir, readManifest, readStatus } from './journal/reader.js';
import type { RunPaths } from './journal/paths.js';
import type { JobRecord, RunStatus } from './journal/schema.js';
import { MERGE_TREES, resolveMergeNames } from '../steps/mergeTrees/fields.js';

/**
 * Слияние деревьев внутри прогона (шаг `merge_trees`): вклад каждой
 * названной работы, исполнявшейся в своём дереве, накладывается на дерево
 * работы-приёмника — тем же диффом между якорями, что накладывает
 * `burnex apply --job`, и тем же `git apply --3way`.
 *
 * Отличие от `apply` одно, и оно принципиально: приёмник — дерево прогона, а
 * не checkout. Его файлы, написанные работами выше, в индексе рабочего дерева
 * не числятся, поэтому наложение идёт через отдельный индекс, снятый с
 * текущего состояния каталога (`capture` якоря), — индекс worktree не
 * трогается. Наложение всё-или-ничего: на первом конфликте каталог
 * возвращается в состояние до слияния, и шаг отказывает, называя файлы.
 */

export interface TreeMergeOptions {
  readonly paths: RunPaths;
  /** Каталог работы-приёмника — дерево, в которое сливаются вклады. */
  readonly cwd: string;
  /** Работа-приёмник — для сообщений и проверки «то же дерево». */
  readonly into: string;
  /** Имена работ либо матриц, в порядке слияния. Имя матрицы — все её экземпляры. */
  readonly from: readonly string[];
}

export interface TreeMergeEntry {
  readonly job: string;
  /** `merged` — вклад наложен; `unchanged` — работа дерево не изменила; `skipped` — работа не завершилась успехом. */
  readonly outcome: 'merged' | 'unchanged' | 'skipped';
  /** Файлы вклада — у `merged`. */
  readonly files: readonly string[];
  /** Статус работы — у `skipped`. */
  readonly status?: string;
}

/**
 * Репозиторий для каталога, который сам рабочим деревом git не является
 * (режим `copy`): объекты и якоря прогона живут в базе проекта — так же их
 * берёт якорь (`anchor/git.ts`).
 */
interface External {
  readonly gitDir: string;
}

function git(dir: string, args: readonly string[], indexFile?: string, external?: External): string {
  return execFileSync('git', ['-C', dir, '-c', 'core.quotePath=false', ...args], {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: {
      ...process.env,
      ...(indexFile === undefined ? {} : { GIT_INDEX_FILE: indexFile }),
      ...(external === undefined ? {} : { GIT_DIR: external.gitDir, GIT_WORK_TREE: dir }),
    },
  });
}

/**
 * Имена из `from` в идентификаторы работ: имя матрицы — её экземпляры в
 * порядке произведения осей, как в замке прогона. Повтор не сливается
 * дважды.
 */
export function resolveMergeSources(paths: RunPaths, from: readonly string[]): readonly string[] {
  const jobs = readLockJobs(paths.lock);
  const { ids, unknown } = resolveMergeNames(jobs, from);
  if (unknown.length > 0) {
    throw new BurnexError(`merge_trees называет ${unknown.join(', ')}: такой работы или матрицы в прогоне нет`, {
      hint: `Работы прогона: ${jobs.map((job) => job.id).join(', ')}`,
    });
  }
  return ids;
}

function sameDir(left: string, right: string): boolean {
  try {
    return realpathSync(left) === realpathSync(right);
  } catch {
    return left === right;
  }
}

/** Как назвать дерево работы в сообщении: личное — по работе, общее — по имени. */
function treeLabel(record: JobRecord | undefined, id: string): string {
  const tree = record?.workspace?.tree;
  return tree === undefined || tree === 'own' ? `дерево работы ${id}` : `дерево ${tree} (работа ${id})`;
}

export function mergeJobTrees(options: TreeMergeOptions): TreeMergeEntry[] {
  const { paths, cwd, into } = options;
  const manifest = readManifest(paths);
  if (manifest.anchor_kind !== 'git') {
    throw new BurnexError(`Слияние деревьев требует якорей git, а прогон снят способом ${manifest.anchor_kind}`, {
      hint: 'merge_trees работает в режимах worktree и copy проекта под git без project.nested_repos',
    });
  }

  const status = readStatus(paths);
  const records = new Map(status.jobs.map((job) => [job.id, job]));
  const intoLabel = treeLabel(records.get(into), into);

  const plan: { readonly id: string; readonly record: JobRecord }[] = [];
  const entries: TreeMergeEntry[] = [];
  const order = resolveMergeSources(paths, options.from);
  for (const id of order) {
    const record = records.get(id);
    if (record === undefined) throw new BurnexError(`Работы ${id} нет в состоянии прогона`);
    if (record.status !== 'success') {
      entries.push({ job: id, outcome: 'skipped', files: [], status: record.status });
      continue;
    }
    const workspace = record.workspace;
    if (workspace === undefined || workspace.mode === 'cwd') {
      throw new BurnexError(`Работа ${id} исполнялась в каталоге запуска: отдельного дерева, которое можно слить, у неё нет`);
    }
    if (sameDir(workspace.path, cwd)) {
      throw new BurnexError(`Работа ${id} исполнялась в том же дереве, что и ${into}: её файлы уже здесь`, {
        hint: 'Сливаются только работы со своим деревом — workspace: { tree: own } или другое именованное дерево',
      });
    }
    plan.push({ id, record });
  }

  if (plan.length === 0) return entries;

  const repoDir = manifest.project_root;
  // Приёмник внутри чужого репозитория (корень прогонов под git) — та же
  // рабочая копия вне репозитория прогона: база объектов — его.
  const external = sharesRepository(cwd, repoDir)
    ? undefined
    : { gitDir: git(repoDir, ['rev-parse', '--absolute-git-dir']).trim() };

  return withTempDir('burnex-merge-', (stateDir) => {
    const anchorer = createAnchorer({ dir: cwd, stateDir, kind: 'git', scope: 'merge', repoDir });
    // Снятие состояния — и откат на конфликте, и индекс, против которого
    // `git apply --3way` сверяет каталог: он совпадает с файлами приёмника.
    const before = anchorer.capture();
    const index = join(stateDir, 'merge.index');
    const merged: TreeMergeEntry[] = [];

    try {
      for (const { id, record } of plan) {
        const range = jobAnchorRange(record);
        if (range === undefined) {
          throw new BurnexError(`У работы ${id} нет якорей состояния: что она изменила, неизвестно`, {
            hint: 'Фиксация её шагов не удалась — см. events.ndjson',
          });
        }
        const files =
          range.from === range.to
            ? []
            : git(cwd, ['diff', '--name-only', range.from, range.to], undefined, external)
                .split('\n')
                .filter((line) => line !== '');
        if (files.length === 0) {
          entries.push({ job: id, outcome: 'unchanged', files: [] });
          continue;
        }

        const patchFile = join(stateDir, `${id}.patch`);
        writeFileSync(patchFile, git(cwd, ['diff', '--binary', range.from, range.to], undefined, external));
        try {
          git(cwd, ['apply', '--3way', patchFile], index, external);
        } catch (error) {
          const conflicts = conflictingPaths(String((error as { stderr?: string }).stderr ?? ''));
          const earlier = merged.filter((entry) => entry.files.some((file) => conflicts.includes(file))).map((entry) => entry.job);
          const where = conflicts.length === 0 ? '' : ` в файлах ${conflicts.join(', ')}`;
          const why =
            earlier.length === 0
              ? `${into} изменила их после того, как ${id} отпочковалась`
              : `их уже принесла слитая раньше ${earlier.join(', ')}`;
          throw new BurnexError(
            `Слияние деревьев не сошлось: ${treeLabel(record, id)} не накладывается на ${intoLabel}${where} — ${why}; ${intoLabel} возвращено в состояние до слияния`,
            {
              hint: 'Разведите правки по разным файлам (например, свой файл на экземпляр матрицы) и продолжите прогон: burnex resume',
              cause: error,
            },
          );
        }
        const entry: TreeMergeEntry = { job: id, outcome: 'merged', files };
        merged.push(entry);
        entries.push(entry);
      }
    } catch (error) {
      anchorer.restore(before);
      throw error;
    } finally {
      anchorer.dispose();
    }

    // Порядок записей — порядок `from`, а не порядок исходов.
    return [...entries].sort((left, right) => order.indexOf(left.job) - order.indexOf(right.job));
  });
}

/**
 * Строки `burnex status` о слияниях прогона: по одной на успешный шаг
 * `merge_trees` — что слито и сколько файлов. Читается выход шага
 * (`output.json`); шаг без читаемого выхода (перенесённый возобновлением из
 * прогона, чей каталог убран) строки не даёт.
 */
export function describeRunMerges(paths: RunPaths, status: RunStatus): string[] {
  const lines: string[] = [];
  for (const job of status.jobs) {
    for (const step of job.steps) {
      if (step.plugin_step?.name !== MERGE_TREES || step.status !== 'success') continue;
      const dir = findStepDir(paths, job.id, step.id);
      let output: { merged?: unknown; files?: unknown };
      try {
        output = JSON.parse(readFileSync(join(dir ?? '', 'output.json'), 'utf8')) as typeof output;
      } catch {
        continue;
      }
      const merged = Array.isArray(output.merged) ? output.merged.join(', ') : '';
      lines.push(`слияние деревьев в ${job.id}: ${merged === '' ? 'нечего сливать' : `${merged} (файлов: ${String(output.files)})`}`);
    }
  }
  return lines;
}
