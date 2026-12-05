import { BurnexError } from '../../../kernel/errors.js';
import { interpolate, placeholderNamespaces, type Scope } from './interpolate.js';
import type { JobMatrix, Substitution } from './model.js';

/**
 * Статическая матрица работы: `matrix: { lang: [en, ru] }` размножает работу
 * при разборе документа — по экземпляру на каждое сочетание значений осей
 * (декартово произведение в порядке объявления осей). Дальше экземпляр —
 * обычная работа: планировщик, деревья, замок и возобновление о матрице не
 * знают, и поэтому ничего в них не меняется.
 *
 * Идентификатор экземпляра — имя работы и значения осей через дефис
 * (`translate-en`, `build-ru-375`): он виден в `needs`, `status`, `--from` и
 * в каталоге журнала, поэтому значения обязаны быть слагами, а совпадение с
 * другой работой — отказ разбора, а не тихая перезапись.
 */

/** Предел экземпляров одной матрицы: дальше — почти наверняка опечатка в осях, а не замысел. */
export const MATRIX_MAX_INSTANCES = 64;

const AXIS_NAME = /^[a-z][a-z0-9_]*$/;
const VALUE_SLUG = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

/** Значение `matrix` в документе: оси в списки значений либо в строку через запятую. */
export type RawMatrix = Readonly<Record<string, readonly (string | number | boolean)[] | string>>;

export interface JobInstance<Entry> {
  /** Идентификатор работы в раскрытом пайплайне. */
  readonly id: string;
  /** Ключ работы в `jobs:` документа — у экземпляра это имя матрицы. */
  readonly key: string;
  readonly entry: Entry;
  readonly matrix?: JobMatrix;
}

export interface MatrixExpansion<Entry> {
  readonly instances: readonly JobInstance<Entry>[];
  /** Имя матрицы → идентификаторы её экземпляров в порядке произведения. */
  readonly groups: ReadonlyMap<string, readonly string[]>;
  readonly substitutions: ReadonlyMap<string, readonly Substitution[]>;
}

/**
 * Значения одной оси. Строка — подстановка входа пайплайна (`${inputs.langs}`)
 * либо литерал: после раскрытия она делится по запятым. Раскрытие здесь —
 * этап разбора, поэтому отложенные пространства (`jobs`, `run`, `env`,
 * `steps`) в оси недопустимы: число экземпляров обязано быть известно до
 * запуска, иначе замок и граф не описывали бы то, что будет исполнено.
 */
function axisValues(
  raw: readonly (string | number | boolean)[] | string,
  scope: Scope,
  file: string,
  at: string,
  substitutions: Map<string, readonly Substitution[]>,
): readonly string[] {
  if (typeof raw !== 'string') return raw.map(String);

  const deferred = placeholderNamespaces(raw).filter((namespace) => scope.deferred.has(namespace));
  if (deferred.length > 0) {
    throw new BurnexError(`Ось матрицы ссылается на пространство ${deferred.join(', ')}, известное только в прогоне`, {
      file,
      at,
      hint: 'Матрица раскрывается при разборе документа: значения осей — список в документе либо вход пайплайна (${inputs.<имя>}) строкой через запятую. Список, вычисленный работой, матрицей не размножается',
    });
  }
  const result = interpolate(raw, scope, at);
  if (result.substitutions.length > 0) substitutions.set(at, result.substitutions);
  const values = result.value
    .split(',')
    .map((value) => value.trim())
    .filter((value) => value !== '');
  if (values.length === 0) {
    throw new BurnexError(`Ось матрицы пуста: «${result.value}» не даёт ни одного значения`, {
      file,
      at,
      hint: 'Значения строки разделяются запятыми; пустая ось дала бы работу без единого экземпляра',
    });
  }
  return values;
}

/** Декартово произведение осей в порядке объявления: последняя ось меняется быстрее всех. */
function product(axes: readonly (readonly [string, readonly string[]])[]): Record<string, string>[] {
  let rows: Record<string, string>[] = [{}];
  for (const [axis, values] of axes) {
    rows = rows.flatMap((row) => values.map((value) => ({ ...row, [axis]: value })));
  }
  return rows;
}

/**
 * Развернуть работы с `matrix` в экземпляры. Работы без матрицы проходят как
 * есть, сохраняя порядок объявления; экземпляры встают на место своей работы.
 */
export function expandMatrices<Entry extends { readonly matrix?: RawMatrix }>(
  jobs: Readonly<Record<string, Entry>>,
  scope: Scope,
  file: string,
): MatrixExpansion<Entry> {
  const substitutions = new Map<string, readonly Substitution[]>();
  const groups = new Map<string, readonly string[]>();
  const instances: JobInstance<Entry>[] = [];
  /** Идентификатор → кто его занял: ключ документа либо экземпляр матрицы. */
  const taken = new Map<string, string>(Object.keys(jobs).map((key) => [key, `работа ${key}`]));

  for (const [key, entry] of Object.entries(jobs)) {
    const raw = entry.matrix;
    if (raw === undefined) {
      instances.push({ id: key, key, entry });
      continue;
    }

    const at = `jobs.${key}.matrix`;
    const axes = Object.entries(raw);
    if (axes.length === 0) {
      throw new BurnexError(`Работа ${key} объявляет пустую матрицу`, {
        file,
        at,
        hint: 'Объявите хотя бы одну ось: matrix: { lang: [en, ru] }',
      });
    }

    const resolved = axes.map(([axis, values]): readonly [string, readonly string[]] => {
      const axisAt = `${at}.${axis}`;
      if (!AXIS_NAME.test(axis)) {
        throw new BurnexError(`Ось матрицы «${axis}» работы ${key} — недопустимое имя`, {
          file,
          at: axisAt,
          hint: 'Имя оси — строчные латинские буквы, цифры и подчёркивание, с буквы: оно читается подстановкой ${matrix.<ось>}',
        });
      }
      const list = axisValues(values, scope, file, axisAt, substitutions);
      for (const [index, value] of list.entries()) {
        if (!VALUE_SLUG.test(value)) {
          throw new BurnexError(`Значение «${value}» оси ${axis} работы ${key} не годится в идентификатор экземпляра`, {
            file,
            at: axisAt,
            hint: `Значение входит в идентификатор экземпляра (${key}-<значение>) и потому должно быть слагом: строчные латинские буквы, цифры и дефис. Если нужен другой текст — держите в оси короткий ключ, а текст выбирайте по нему в шаге`,
          });
        }
        if (list.indexOf(value) !== index) {
          throw new BurnexError(`Значение «${value}» оси ${axis} работы ${key} повторяется`, {
            file,
            at: axisAt,
            hint: 'Два одинаковых значения дали бы два экземпляра с одним идентификатором',
          });
        }
      }
      return [axis, list];
    });

    const count = resolved.reduce((total, [, values]) => total * values.length, 1);
    if (count > MATRIX_MAX_INSTANCES) {
      throw new BurnexError(
        `Матрица работы ${key} даёт ${count} экземпляров — больше предела ${MATRIX_MAX_INSTANCES}`,
        {
          file,
          at,
          hint: `Оси: ${resolved.map(([axis, values]) => `${axis} × ${values.length}`).join(', ')}. Каждый экземпляр — отдельная работа со своим расходом; сократите оси или разбейте матрицу на несколько работ`,
        },
      );
    }

    const ids: string[] = [];
    for (const values of product(resolved)) {
      const id = [key, ...Object.values(values)].join('-');
      const owner = taken.get(id);
      if (owner !== undefined) {
        throw new BurnexError(`Экземпляр ${id} матрицы ${key} совпадает по идентификатору: ${owner}`, {
          file,
          at,
          hint: 'Идентификатор экземпляра — имя работы и значения осей через дефис; переименуйте работу или значение',
        });
      }
      taken.set(id, `экземпляр матрицы ${key}`);
      ids.push(id);
      instances.push({ id, key, entry, matrix: { of: key, values } });
    }
    groups.set(key, ids);
  }

  return { instances, groups, substitutions };
}

/**
 * Ссылки на работы (`needs`, участники `loops`, `context_upstream`): имя
 * матрицы означает все её экземпляры. Экземпляр, уже названный раньше, не
 * повторяется; повтор обычного имени сохраняется — его называет линт.
 */
export function expandJobRefs(ids: readonly string[], groups: ReadonlyMap<string, readonly string[]>): string[] {
  const out: string[] = [];
  for (const id of ids) {
    const group = groups.get(id);
    // Имя, не являющееся матрицей, остаётся как есть — повтор в нём ловит линт.
    if (group === undefined) out.push(id);
    else for (const expanded of group) if (!out.includes(expanded)) out.push(expanded);
  }
  return out;
}
