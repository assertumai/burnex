import type { ErrorObject } from 'ajv/dist/2020.js';

import { closestName } from './suggest.js';

/**
 * Замечания JSON Schema вклада (поля плагинного вида шага, значение плагинного
 * предиката) словами формата и с оглядкой на отложенные подстановки.
 *
 * Поле с `${jobs.*}`, `${run.*}` или `${env.*}` при разборе ещё не раскрыто,
 * и его значение схеме предъявлять рано. Но остальной документ статичен:
 * лишний ключ, недостающий обязательный, неверное соседнее значение от
 * отложенного поля не зависят. Поэтому при отложенных значениях проверка не
 * снимается целиком, а из её замечаний убираются те, что названы самим
 * отложенным значением либо ветвью `oneOf`/`anyOf`, которую оно выбирает.
 */

/** Ключевые слова, чьи ветви не разрешить, пока значение внутри неизвестно. */
const COMBINATORS = new Set(['oneOf', 'anyOf', 'not', 'if']);

function within(ancestor: string, pointer: string): boolean {
  return pointer === ancestor || pointer.startsWith(`${ancestor}/`);
}

function escapeSegment(segment: string): string {
  return segment.replace(/~/g, '~0').replace(/\//g, '~1');
}

/** JSON-указатели строк дерева, для которых `isDeferred` истинно. */
export function deferredPointers(value: unknown, isDeferred: (text: string) => boolean, base = ''): string[] {
  if (typeof value === 'string') return isDeferred(value) ? [base] : [];
  if (Array.isArray(value)) {
    return value.flatMap((item, index) => deferredPointers(item, isDeferred, `${base}/${index}`));
  }
  if (value !== null && typeof value === 'object') {
    return Object.entries(value as Record<string, unknown>).flatMap(([key, item]) =>
      deferredPointers(item, isDeferred, `${base}/${escapeSegment(key)}`),
    );
  }
  return [];
}

/** Замечания, верные при любом значении отложенных полей. */
export function staticSchemaErrors(errors: readonly ErrorObject[], deferred: readonly string[]): ErrorObject[] {
  if (deferred.length === 0) return [...errors];
  const undecided = errors
    .filter((error) => COMBINATORS.has(error.keyword) && deferred.some((pointer) => within(error.instancePath, pointer)))
    .map((error) => error.schemaPath);
  return errors.filter(
    (error) =>
      !deferred.some((pointer) => within(pointer, error.instancePath)) &&
      !undecided.some((schemaPath) => within(schemaPath, error.schemaPath)),
  );
}

function schemaAt(schema: unknown, schemaPath: string): unknown {
  let current = schema;
  for (const segment of schemaPath.replace(/^#\/?/, '').split('/').filter((part) => part !== '')) {
    if (typeof current !== 'object' || current === null) return undefined;
    current = (current as Record<string, unknown>)[decodeURIComponent(segment).replace(/~1/g, '/').replace(/~0/g, '~')];
  }
  return current;
}

function describeOne(error: ErrorObject, schema: unknown): string {
  const params = error.params as Record<string, unknown>;
  switch (error.keyword) {
    case 'additionalProperties': {
      const key = String(params.additionalProperty);
      const owner = schemaAt(schema, error.schemaPath.replace(/\/additionalProperties$/, ''));
      const properties = (owner as { properties?: Record<string, unknown> } | undefined)?.properties ?? {};
      const closest = closestName(key, Object.keys(properties));
      return `неизвестный ключ ${key}${closest === undefined ? '' : ` (возможно, имелось в виду «${closest}»)`}`;
    }
    case 'required':
      return `нет обязательного ключа ${String(params.missingProperty)}`;
    case 'type':
      return `ожидается тип ${Array.isArray(params.type) ? params.type.join(' | ') : String(params.type)}`;
    case 'enum':
      return `допустимые значения: ${(params.allowedValues as readonly unknown[]).map((item) => String(item)).join(', ')}`;
    default:
      return error.message ?? 'значение не проходит схему';
  }
}

/** Замечания одной строкой: у каждого — указатель поля (у корня — «значение») и причина. */
export function describeSchemaErrors(errors: readonly ErrorObject[], schema: unknown): string {
  return errors
    .map((error) => `${error.instancePath === '' ? 'значение' : error.instancePath}: ${describeOne(error, schema)}`)
    .join('; ');
}
