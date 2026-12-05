import type { z } from 'zod';

import { describeSchemaFailures, type SchemaFailure } from '../../../kernel/schema-failure.js';
import { closestName } from './suggest.js';

/**
 * Отказ схемы документа словами формата, а не словами библиотеки.
 *
 * Схемы — zod, и без своей карты сообщений автор пайплайна читал бы
 * `Invalid input: expected object, received null`. Карта передаётся в сам
 * разбор (`safeParse(…, { error })`), а не ставится глобально: тем же zod
 * разбираются и документы кабинета, чьи отказы показывает браузер — по-английски.
 *
 * Здесь же собирается то, чего замечание zod не несёт: перечень допустимых
 * ключей словаря, в котором нашёлся лишний. Он известен только схеме
 * (`inst`), а замечание её теряет, поэтому карта запоминает его по самому
 * словарю документа — и подсказка «возможно, имелось в виду» берётся из него.
 */

/** Замечание схемы с подсказкой о ближайшем допустимом ключе. */
export interface SchemaProblem extends SchemaFailure {
  /** Ближайший допустимый ключ того же словаря, если лишний ключ на него похож. */
  readonly suggestion?: string;
}

type RawIssue = z.core.$ZodRawIssue;

const TYPE_NAMES: Readonly<Record<string, string>> = {
  string: 'строка',
  number: 'число',
  int: 'целое число',
  boolean: 'true или false',
  array: 'список',
  object: 'словарь',
  record: 'словарь',
  null: 'null',
};

function typeName(type: string): string {
  return TYPE_NAMES[type] ?? type;
}

function receivedName(input: unknown): string {
  if (input === null) return 'пустое значение';
  if (Array.isArray(input)) return 'список';
  if (typeof input === 'object') return 'словарь';
  return typeName(typeof input);
}

function show(value: unknown): string {
  return typeof value === 'string' ? value : JSON.stringify(value);
}

const COMPARISONS: Readonly<Record<string, readonly [string, string]>> = {
  too_small: ['не меньше', 'больше'],
  too_big: ['не больше', 'меньше'],
};

function describeSize(issue: RawIssue): string {
  const [inclusive, exclusive] = COMPARISONS[issue.code as string] as readonly [string, string];
  const bound = `${issue.inclusive === false ? exclusive : inclusive} ${show(issue.minimum ?? issue.maximum)}`;
  switch (issue.origin) {
    case 'string':
      return `длина строки должна быть ${bound}`;
    case 'array':
    case 'set':
      return `число элементов должно быть ${bound}`;
    default:
      return `значение должно быть ${bound}`;
  }
}

/** Текст замечания по-русски; `undefined` — у замечания есть свой текст либо код незнаком. */
function describe(issue: RawIssue): string | undefined {
  switch (issue.code) {
    case 'invalid_type': {
      if (issue.input === undefined) return 'обязательный ключ не задан';
      return `ожидается ${typeName(String(issue.expected))}, получено: ${receivedName(issue.input)}`;
    }
    case 'invalid_value': {
      const values = (issue.values as readonly unknown[] | undefined) ?? [];
      return values.length === 1
        ? `ожидается ${show(values[0])}`
        : `ожидается одно из: ${values.map(show).join(', ')}`;
    }
    case 'too_small':
    case 'too_big':
      return describeSize(issue);
    case 'invalid_format':
      return issue.format === 'regex'
        ? `строка не соответствует шаблону ${show(issue.pattern)}`
        : `строка не соответствует формату ${show(issue.format)}`;
    case 'not_multiple_of':
      return `число должно быть кратно ${show(issue.divisor)}`;
    case 'invalid_union':
      return 'значение не подходит ни под одну допустимую форму';
    case 'invalid_key':
      return 'недопустимый ключ словаря';
    case 'invalid_element':
      return 'недопустимый элемент';
    case 'custom':
      return 'недопустимое значение';
    default:
      return undefined;
  }
}

function sameKeys(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((key, index) => key === right[index]);
}

function valueAt(document: unknown, path: readonly (string | number)[]): unknown {
  let current = document;
  for (const segment of path) {
    if (typeof current !== 'object' || current === null) return undefined;
    current = (current as Record<string | number, unknown>)[segment];
  }
  return current;
}

export type SchemaCheck<T> =
  | { readonly success: true; readonly data: T }
  | { readonly success: false; readonly problems: readonly SchemaProblem[] };

/**
 * Проверить документ схемой и вернуть все замечания разом: каждый лишний
 * ключ — отдельным замечанием с ближайшим допустимым именем, всё остальное —
 * одним, самым содержательным (`describeSchemaFailures`).
 */
export function checkSchema<T extends z.ZodType>(schema: T, document: unknown): SchemaCheck<z.infer<T>> {
  // Один и тот же словарь проверяют все ветви объединения, и у каждой свой
  // перечень: допустимые ключи запоминаются вместе с тем, что ветвь отвергла.
  const allowed = new WeakMap<object, { readonly rejected: readonly string[]; readonly shape: readonly string[] }[]>();

  const parsed = schema.safeParse(document, {
    error: (issue) => {
      if (issue.code === 'unrecognized_keys' && typeof issue.input === 'object' && issue.input !== null) {
        const shape = (issue.inst as { _zod?: { def?: { shape?: Record<string, unknown> } } } | undefined)?._zod?.def
          ?.shape;
        if (shape !== undefined) {
          const known = allowed.get(issue.input) ?? [];
          known.push({ rejected: issue.keys as readonly string[], shape: Object.keys(shape) });
          allowed.set(issue.input, known);
        }
      }
      return describe(issue);
    },
  });
  if (parsed.success) return { success: true, data: parsed.data };

  const failures = describeSchemaFailures(parsed.error);
  // Соседние лишние ключи одного словаря приходят одним замечанием zod, а
  // здесь уже разложены по одному: перечень ветви ищется по словарю и по
  // тому, что именно она отвергла вместе с этим ключом.
  const problems = failures.map((failure): SchemaProblem => {
    if (failure.key === undefined || failure.path === undefined) return failure;
    const holder = valueAt(document, failure.path);
    if (typeof holder !== 'object' || holder === null) return failure;
    const siblings = failures
      .filter((other) => other.key !== undefined && other.at === failure.at)
      .map((other) => other.key as string);
    const entries = allowed.get(holder) ?? [];
    const exact = entries.filter((entry) => sameKeys(entry.rejected, siblings));
    const shape = (exact.length > 0 ? exact : entries).flatMap((entry) => entry.shape);
    const suggestion = closestName(failure.key, shape);
    return suggestion === undefined ? failure : { ...failure, suggestion };
  });
  return { success: false, problems };
}
