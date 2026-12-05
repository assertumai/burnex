/**
 * Одинаковые отказы — одной записью (`ui-dashboard`, «беда конфигурации
 * называется один раз»): сломанный общий файл валит каждый проект и каждый
 * пайплайн одной и той же фразой, и экран, повторяющий её N раз, кричит
 * там, где нужно сказать один раз и назвать, кого это задело.
 */

/** Отказ в форме демона: фраза, файл, место и подсказка. */
export interface FailureFields {
  readonly error?: string;
  readonly errorFile?: string;
  readonly errorAt?: string;
  readonly errorHint?: string;
}

export interface FailureGroup<T> {
  readonly failure: FailureFields & { readonly error: string };
  readonly items: readonly T[];
}

/** Отказы, сгруппированные по фразе, файлу и месту, — в порядке первого появления. */
export function groupFailures<T>(items: readonly T[], pick: (item: T) => FailureFields): readonly FailureGroup<T>[] {
  const groups = new Map<string, { failure: FailureFields & { error: string }; items: T[] }>();
  for (const item of items) {
    const failure = pick(item);
    if (failure.error === undefined) continue;
    const key = [failure.error, failure.errorFile ?? '', failure.errorAt ?? ''].join('\u0000');
    const known = groups.get(key);
    if (known === undefined) groups.set(key, { failure: { ...failure, error: failure.error }, items: [item] });
    else known.items.push(item);
  }
  return [...groups.values()];
}

/** Файл и место отказа одной строкой: `путь:строка:колонка`. */
export function failurePlace(failure: FailureFields): string | undefined {
  if (failure.errorFile === undefined) return failure.errorAt;
  return failure.errorAt === undefined ? failure.errorFile : `${failure.errorFile}:${failure.errorAt}`;
}

/** Текст движка с подсказкой — для раскрытия «Details». */
export function failureDetails(failure: FailureFields): string {
  return [failure.error, failure.errorHint].filter((part) => part !== undefined && part !== '').join('\n');
}
