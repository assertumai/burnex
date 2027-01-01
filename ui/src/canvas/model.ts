import type { Conflict } from './api';

/**
 * Модель доски на экране: те же поля, что в `board.yml`
 * (`rust/crates/burnex-canvas/src/model.rs`). Проверяет правку сервер, здесь
 * живут только местное применение пачки, обратная пачка и отмена.
 */

export const SHAPES = ['rect', 'rounded', 'ellipse', 'diamond', 'hexagon', 'cylinder', 'browser', 'phone', 'button', 'input', 'placeholder'] as const;
export type Shape = (typeof SHAPES)[number];
export type Kind = 'sticky' | 'text' | 'doc' | 'shape' | 'frame' | 'image' | 'draw' | 'connector';
export const SIZES = ['s', 'm', 'l', 'xl'] as const;
export type Size = (typeof SIZES)[number];
export const LINES = ['elbow', 'straight', 'curve'] as const;
export type Line = (typeof LINES)[number];
export const ARROWS = ['end', 'start', 'both', 'none'] as const;
export type Arrow = (typeof ARROWS)[number];
export type Point = readonly [number, number];
/** Конец соединителя: объект или свободная точка. */
export type End = string | Point;

export interface CanvasObject {
  readonly type: Kind;
  readonly shape?: Shape;
  readonly from?: End;
  readonly to?: End;
  readonly x?: number;
  readonly y?: number;
  readonly w?: number;
  readonly h?: number;
  readonly text?: string;
  readonly src?: string;
  readonly points?: string;
  readonly stroke?: number;
  readonly line?: Line;
  readonly arrow?: Arrow;
  readonly dash?: boolean;
  readonly color?: string;
  readonly size?: Size;
  readonly z?: number;
  readonly by?: string;
}

export type Objects = Readonly<Record<string, CanvasObject>>;
/** Значения полей; `null` — поля нет. */
export type Fields = Readonly<Record<string, unknown>>;

export type Op =
  | { readonly op: 'add'; readonly object: CanvasObject & { readonly id: string } }
  | { readonly op: 'update'; readonly id: string; readonly was: Fields; readonly set: Fields }
  | { readonly op: 'delete'; readonly id: string; readonly was: Fields };

/** Сервер хранит десятые доли: местный вид обязан совпасть с тем, что вернётся. */
export function tenth(value: number): number {
  return Math.round(value * 10) / 10 + 0;
}

export function newId(kind: Kind): string {
  const random = crypto.getRandomValues(new Uint32Array(1))[0] ?? 0;
  return `${kind}-${random.toString(16).padStart(8, '0')}`;
}

/** Содержимое без подписи: её ставит сервер. */
export function content(object: CanvasObject): Fields {
  const { by: _by, ...fields } = object;
  return fields;
}

export function same(left: unknown, right: unknown): boolean {
  if (Array.isArray(left) && Array.isArray(right)) return left.length === right.length && left.every((value, index) => same(value, right[index]));
  return (left ?? null) === (right ?? null);
}

function sameObject(left: CanvasObject, right: Fields): boolean {
  const [a, b] = [content(left), right];
  return [...new Set([...Object.keys(a), ...Object.keys(b)])].filter((key) => key !== 'by' && key !== 'id' && key !== 'rev').every((key) => same(a[key], b[key]));
}

export function attached(objects: Objects, id: string): string[] {
  return Object.keys(objects).filter((other) => objects[other]?.from === id || objects[other]?.to === id);
}

/** Правка полей. Прежние значения берутся из `before` — того, что видел автор, начиная правку. */
export function change(id: string, before: CanvasObject, set: Fields): Op | undefined {
  const now = content(before);
  const keys = Object.keys(set).filter((key) => !same(now[key], set[key]));
  if (keys.length === 0) return undefined;
  const pick = (fields: Fields): Fields => Object.fromEntries(keys.map((key) => [key, fields[key] ?? null]));
  return { op: 'update', id, was: pick(now), set: pick(set) };
}

/** Местное применение: чего на доске уже нет, то пропускается — решает сервер. */
export function applyOps(objects: Objects, ops: readonly Op[], by = 'human'): Objects {
  const next: Record<string, CanvasObject> = { ...objects };
  for (const op of ops) {
    if (op.op === 'add') {
      const { id, ...object } = op.object;
      next[id] = { ...object, by };
      continue;
    }
    const current = next[op.id];
    if (current === undefined) continue;
    if (op.op === 'delete') {
      for (const id of [...attached(next, op.id), op.id]) delete next[id];
      continue;
    }
    const fields: Record<string, unknown> = { ...current, by };
    for (const [key, value] of Object.entries(op.set)) {
      if (value === null) delete fields[key];
      else fields[key] = value;
    }
    next[op.id] = fields as unknown as CanvasObject;
  }
  return next;
}

/** Пачка, возвращающая доску к виду до `ops`. */
export function inverse(before: Objects, ops: readonly Op[]): Op[] {
  const back: Op[] = [];
  let now = before;
  for (const op of ops) {
    if (op.op === 'add') back.unshift({ op: 'delete', id: op.object.id, was: content(op.object) });
    else if (op.op === 'update') back.unshift({ op: 'update', id: op.id, was: op.set, set: op.was });
    else {
      // Сначала возвращается сам объект, за ним — соединители, которым он нужен.
      const gone = [op.id, ...attached(now, op.id)].filter((id) => now[id] !== undefined);
      back.unshift(...gone.map((id): Op => ({ op: 'add', object: { ...(content(now[id] as CanvasObject) as unknown as CanvasObject), id } })));
    }
    now = applyOps(now, [op]);
  }
  return back.map((op) => {
    if (op.op !== 'delete') return op;
    // `id` в прежнем содержимом — не поле объекта.
    const { id: _id, ...was } = op.was;
    return { ...op, was };
  });
}

/**
 * Что из отмены ещё применимо. Поле, которое после правки человека изменил
 * кто-то другой, остаётся как есть: отмена возвращает свою правку, а не чужую.
 */
export function rebase(now: Objects, ops: readonly Op[]): { readonly ops: Op[]; readonly kept: string[] } {
  const kept: string[] = [];
  const fits: Op[] = [];
  let state = now;
  for (const op of ops) {
    const next = ((): Op | undefined => {
      if (op.op === 'add') {
        const ends = [op.object.from, op.object.to].filter((end) => typeof end === 'string');
        return state[op.object.id] === undefined && ends.every((end) => state[end] !== undefined) ? op : undefined;
      }
      const current = state[op.id];
      if (current === undefined) return undefined;
      const fields = content(current);
      if (op.op === 'delete') return sameObject(current, op.was) ? op : undefined;
      const keys = Object.keys(op.set).filter((key) => same(fields[key], op.was[key]));
      if (keys.length < Object.keys(op.set).length) kept.push(op.id);
      const pick = (from: Fields): Fields => Object.fromEntries(keys.map((key) => [key, from[key] ?? null]));
      return keys.length === 0 ? undefined : { ...op, was: pick(op.was), set: pick(op.set) };
    })();
    if (next === undefined) {
      kept.push(op.op === 'add' ? op.object.id : op.id);
      continue;
    }
    fits.push(next);
    state = applyOps(state, [next]);
  }
  return { ops: fits, kept: [...new Set(kept)] };
}

/** Отказ на правку, которая уже на доске: ответ сервера потерялся, и пачка ушла второй раз. */
export function alreadyDone(op: Op, conflict: Conflict): boolean {
  const current = conflict.current;
  if (op.op === 'delete') return current === null;
  if (current === null) return false;
  if (op.op === 'add') return sameObject(current, op.object as unknown as Fields);
  return Object.entries(op.set).every(([key, value]) => same((current as unknown as Fields)[key], value));
}
