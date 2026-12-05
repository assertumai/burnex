/**
 * Имя и поля вида шага `merge_trees` — отдельным модулем без зависимостей:
 * их читает и исполнитель (`./index.ts`), и статическая проверка деревьев
 * (`run/trees.ts`), которой исполнитель с его git и журналом не нужен.
 */

export const MERGE_TREES = 'merge_trees';

export interface MergeTreesFields {
  /** Работы либо матрицы, чьи деревья сливаются, — в порядке слияния. */
  readonly from: readonly string[];
}

export const MERGE_TREES_FIELDS_SCHEMA: Readonly<Record<string, unknown>> = {
  type: 'object',
  properties: {
    from: {
      type: 'array',
      minItems: 1,
      items: { type: 'string', minLength: 1 },
      description:
        'Работы со своим деревом (tree: own либо другое именованное дерево) или имена матриц — все экземпляры; сливаются в дерево этой работы по порядку',
    },
  },
  required: ['from'],
  additionalProperties: false,
};

export const MERGE_TREES_OUTPUT_SCHEMA: Readonly<Record<string, unknown>> = {
  type: 'object',
  properties: {
    merged: { type: 'array', items: { type: 'string' }, description: 'Работы, чей вклад наложен' },
    unchanged: { type: 'array', items: { type: 'string' }, description: 'Работы, не изменившие своё дерево' },
    skipped: { type: 'array', items: { type: 'string' }, description: 'Работы, не завершившиеся успехом, — их дерево не сливалось' },
    files: { type: 'integer', minimum: 0, description: 'Сколько файлов принесло слияние' },
  },
  required: ['merged', 'unchanged', 'skipped', 'files'],
  additionalProperties: false,
};

/** Поля шага, если они записаны статически: `from` — перечень строк. */
export function mergeSourcesOf(fields: unknown): readonly string[] | undefined {
  if (typeof fields !== 'object' || fields === null) return undefined;
  const from = (fields as { from?: unknown }).from;
  return Array.isArray(from) && from.every((entry) => typeof entry === 'string') ? (from as string[]) : undefined;
}

/** Работа, как её видит разрешение имён `from`: идентификатор и матрица, если это экземпляр. */
export interface MergeCandidate {
  readonly id: string;
  readonly matrix?: { readonly of: string };
}

/**
 * Имена `from` в идентификаторы работ: имя работы — она сама, имя матрицы —
 * все её экземпляры в порядке перечня работ. Повтор не повторяется; имя, не
 * найденное ни так, ни так, отдаётся в `unknown`.
 */
export function resolveMergeNames(
  jobs: readonly MergeCandidate[],
  from: readonly string[],
): { readonly ids: readonly string[]; readonly unknown: readonly string[] } {
  const ids: string[] = [];
  const unknown: string[] = [];
  for (const name of from) {
    const instances = jobs.some((job) => job.id === name)
      ? [name]
      : jobs.filter((job) => job.matrix?.of === name).map((job) => job.id);
    if (instances.length === 0) unknown.push(name);
    for (const id of instances) if (!ids.includes(id)) ids.push(id);
  }
  return { ids, unknown };
}
