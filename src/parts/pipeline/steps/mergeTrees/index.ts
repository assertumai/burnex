import { basename, dirname } from 'node:path';

import { isBurnexError } from '../../../../kernel/errors.js';
import { defineStepKind } from '../../surface.js';
import type { StepKindOutcome } from '../../surface.js';
import { runPaths } from '../../run/journal/paths.js';
import { mergeJobTrees, type TreeMergeEntry } from '../../run/treeMerge.js';
import { MERGE_TREES, MERGE_TREES_FIELDS_SCHEMA, MERGE_TREES_OUTPUT_SCHEMA, type MergeTreesFields } from './fields.js';

/**
 * Вид шага `merge_trees`: сливает в дерево своей работы файлы работ,
 * исполнявшихся в своих деревьях (экземпляры матрицы с `tree: own` и
 * подобные). Само слияние — `run/treeMerge.ts`; здесь — чтение полей, строки
 * журнала и выход шага.
 */

function describe(entry: TreeMergeEntry): string {
  switch (entry.outcome) {
    case 'merged':
      return `слита ${entry.job}: ${entry.files.length} ${plural(entry.files.length)} — ${entry.files.join(', ')}`;
    case 'unchanged':
      return `не слита ${entry.job}: дерево не изменилось`;
    case 'skipped':
      return `не слита ${entry.job}: работа не завершилась успехом (${entry.status ?? 'нет исхода'})`;
  }
}

function plural(count: number): string {
  const tail = count % 100;
  if (tail >= 11 && tail <= 14) return 'файлов';
  if (count % 10 === 1) return 'файл';
  if (count % 10 >= 2 && count % 10 <= 4) return 'файла';
  return 'файлов';
}

export const stepMergeTreesContribution = defineStepKind<MergeTreesFields>({
  name: MERGE_TREES,
  title: 'Слияние деревьев',
  fields: MERGE_TREES_FIELDS_SCHEMA,
  output: MERGE_TREES_OUTPUT_SCHEMA,
  execute(input): StepKindOutcome {
    const runDir = input.env.BURNEX_RUN_DIR;
    if (runDir === undefined) throw new Error('Движок не передал шагу каталог прогона (BURNEX_RUN_DIR)');
    const runsKey = dirname(runDir);
    const paths = runPaths(dirname(runsKey), basename(runsKey), basename(runDir));

    let entries: TreeMergeEntry[];
    try {
      entries = mergeJobTrees({ paths, cwd: input.cwd, into: input.job.id, from: input.fields.from });
    } catch (error) {
      // Причину отказа движок запишет сообщением исключения; подсказка —
      // что делать дальше — иначе пропала бы, поэтому она уходит в журнал.
      if (isBurnexError(error) && error.hint !== undefined) input.log.note(error.hint);
      throw error;
    }
    const lines = entries.map(describe);
    for (const line of lines) input.log.note(line);

    const pick = (outcome: TreeMergeEntry['outcome']): string[] =>
      entries.filter((entry) => entry.outcome === outcome).map((entry) => entry.job);
    const merged = pick('merged');
    const files = new Set(entries.flatMap((entry) => entry.files)).size;
    lines.push(`итог: слито ${merged.length} из ${entries.length}, файлов: ${files}`);

    return {
      text: `${lines.join('\n')}\n`,
      structured: { merged, unchanged: pick('unchanged'), skipped: pick('skipped'), files },
    };
  },
});
