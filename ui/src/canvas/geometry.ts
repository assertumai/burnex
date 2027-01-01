import type { Arrow, CanvasObject, End, Line, Objects, Point, Shape } from './model';

/**
 * Геометрия доски. Линии соединителей считаются так же, как в выгрузке
 * (`rust/crates/burnex-canvas/src/geometry.rs`): обе стороны сверяют примеры
 * `rust/vectors/canvas.json`.
 */

export interface Rect {
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

export function rectOf(object: CanvasObject | undefined): Rect | undefined {
  if (object?.x === undefined || object.y === undefined || object.w === undefined || object.h === undefined) return undefined;
  return { x: object.x, y: object.y, w: object.w, h: object.h };
}

export function center({ x, y, w, h }: Rect): Point {
  return [x + w / 2, y + h / 2];
}

export function holds(rect: Rect, [x, y]: Point): boolean {
  return x >= rect.x && x <= rect.x + rect.w && y >= rect.y && y <= rect.y + rect.h;
}

export function meets(a: Rect, b: Rect): boolean {
  return a.x <= b.x + b.w && b.x <= a.x + a.w && a.y <= b.y + b.h && b.y <= a.y + a.h;
}

export function between([ax, ay]: Point, [bx, by]: Point): Rect {
  return { x: Math.min(ax, bx), y: Math.min(ay, by), w: Math.abs(ax - bx), h: Math.abs(ay - by) };
}

export function bounds(rects: readonly Rect[]): Rect | undefined {
  if (rects.length === 0) return undefined;
  const x = Math.min(...rects.map((rect) => rect.x));
  const y = Math.min(...rects.map((rect) => rect.y));
  return { x, y, w: Math.max(...rects.map((rect) => rect.x + rect.w)) - x, h: Math.max(...rects.map((rect) => rect.y + rect.h)) - y };
}

/** Ломаная либо, при `curve`, кубическая кривая по четырём точкам. */
export interface Route {
  readonly points: readonly Point[];
  readonly curve: boolean;
}

type Tied = Rect & { readonly shape?: Shape | null | undefined };

/** Где прямая из центра фигуры к точке выходит за её край. */
function edge(rect: Tied, to: Point): Point {
  const [cx, cy] = center(rect);
  const [dx, dy, hw, hh] = [to[0] - cx, to[1] - cy, rect.w / 2, rect.h / 2];
  if (hw === 0 || hh === 0 || (dx === 0 && dy === 0)) return [cx, cy];
  const [across, down] = [Math.abs(dx / hw), Math.abs(dy / hh)];
  const reach = Math.min(1, 1 / (rect.shape === 'ellipse' ? Math.hypot(across, down) : rect.shape === 'diamond' ? across + down : Math.max(across, down)));
  return [cx + dx * reach, cy + dy * reach];
}

export function route(from: Tied, to: Tied, line: Line = 'elbow'): Route {
  const [a, b] = [center(from), center(to)];
  if (line === 'straight') return { points: [edge(from, b), edge(to, a)], curve: false };
  const [dx, dy] = [b[0] - a[0], b[1] - a[1]];
  const sign = (value: number): number => (value < 0 ? -1 : 1);
  let start: Point;
  let end: Point;
  let middle: readonly [Point, Point];
  const sideways = Math.abs(dx) - (from.w + to.w) / 2 >= Math.abs(dy) - (from.h + to.h) / 2;
  if (sideways) {
    start = [a[0] + (sign(dx) * from.w) / 2, a[1]];
    end = [b[0] - (sign(dx) * to.w) / 2, b[1]];
    const x = (start[0] + end[0]) / 2;
    middle = [[x, start[1]], [x, end[1]]];
  } else {
    start = [a[0], a[1] + (sign(dy) * from.h) / 2];
    end = [b[0], b[1] - (sign(dy) * to.h) / 2];
    const y = (start[1] + end[1]) / 2;
    middle = [[start[0], y], [end[0], y]];
  }
  const level = sideways ? start[1] === end[1] : start[0] === end[0];
  return level ? { points: [start, end], curve: false } : { points: [start, ...middle, end], curve: line === 'curve' };
}

function tied(objects: Objects, end: End | undefined): Tied | undefined {
  if (end === undefined) return undefined;
  if (typeof end !== 'string') return { x: end[0], y: end[1], w: 0, h: 0 };
  const rect = rectOf(objects[end]);
  return rect === undefined ? undefined : { ...rect, shape: objects[end]?.shape };
}

/** `undefined` — конца соединителя на доске нет. */
export function connectorRoute(objects: Objects, connector: CanvasObject): Route | undefined {
  const [from, to] = [tied(objects, connector.from), tied(objects, connector.to)];
  return from === undefined || to === undefined ? undefined : route(from, to, connector.line);
}

export function routePath({ points, curve }: Route): string {
  const [first, ...rest] = points.map(([x, y]) => `${x} ${y}`);
  return curve ? `M${first}C${rest.join(' ')}` : `M${first}${rest.map((point) => `L${point}`).join('')}`;
}

export function labelPoint({ points }: Route): Point {
  const [first, last] = [points[0] as Point, points[points.length - 1] as Point];
  return [(first[0] + last[0]) / 2, (first[1] + last[1]) / 2];
}

/** Треугольники наконечников. */
export function arrowHeads({ points }: Route, arrow: Arrow = 'end'): (readonly Point[])[] {
  const head = (tip: Point, from: Point): readonly Point[] => {
    const [dx, dy] = [tip[0] - from[0], tip[1] - from[1]];
    const length = Math.hypot(dx, dy) || Number.MIN_VALUE;
    const [ux, uy] = [dx / length, dy / length];
    const base: Point = [tip[0] - ux * 11, tip[1] - uy * 11];
    return [tip, [base[0] - uy * 5, base[1] + ux * 5], [base[0] + uy * 5, base[1] - ux * 5]];
  };
  const last = points.length - 1;
  const at = (index: number): Point => points[index] as Point;
  return [...(arrow === 'start' || arrow === 'both' ? [head(at(0), at(1))] : []), ...(arrow === 'end' || arrow === 'both' ? [head(at(last), at(last - 1))] : [])];
}

/** Рамки снизу (вложенная поверх внешней), остальное по `z` и `id`. */
export function paintOrder(objects: Objects): string[] {
  const entries = Object.entries(objects).map(([id, object]) => ({ id, frame: object.type === 'frame', z: object.z ?? 0, area: object.type === 'frame' ? (object.w ?? 0) * (object.h ?? 0) : 0 }));
  entries.sort((a, b) => Number(b.frame) - Number(a.frame) || a.z - b.z || b.area - a.area || (a.id < b.id ? -1 : 1));
  return entries.map(({ id }) => id);
}

/** Объекты, в которых стоят другие: за рамкой и окном макета едет их содержимое. */
export function isContainer(object: CanvasObject): boolean {
  return object.type === 'frame' || object.shape === 'browser' || object.shape === 'phone';
}

/** Названные объекты вместе с содержимым рамок. */
export function withContents(objects: Objects, ids: Iterable<string>): Set<string> {
  const all = new Set(ids);
  const order = paintOrder(objects);
  for (const id of [...all]) {
    const object = objects[id];
    const area = rectOf(object);
    if (object === undefined || area === undefined || !isContainer(object)) continue;
    const from = order.indexOf(id);
    order.forEach((other, index) => {
      const rect = rectOf(objects[other]);
      if (index > from && rect !== undefined && rect.w * rect.h < area.w * area.h && holds(area, center(rect))) all.add(other);
    });
  }
  return all;
}

/** Прямоугольник объекта на доске; у соединителя — его линии. */
export function extentOf(objects: Objects, id: string): Rect | undefined {
  const object = objects[id];
  if (object?.type !== 'connector') return rectOf(object);
  const line = connectorRoute(objects, object);
  return line && bounds(line.points.map(([x, y]) => ({ x, y, w: 0, h: 0 })));
}

export interface Snap {
  readonly dx: number;
  readonly dy: number;
  readonly guides: readonly { readonly axis: 'x' | 'y'; readonly at: number }[];
}

/** Прилипание к краям и серединам соседей: поправка к сдвигу и направляющие. */
export function snap(moving: Rect, others: readonly Rect[], reach: number): Snap {
  const along = (start: number, size: number): number[] => [start, start + size / 2, start + size];
  const nearest = (own: number[], marks: number[]): { shift: number; at: number } | undefined => {
    let best: { shift: number; at: number } | undefined;
    for (const at of marks) {
      for (const value of own) {
        const shift = at - value;
        if (Math.abs(shift) <= reach && (best === undefined || Math.abs(shift) < Math.abs(best.shift))) best = { shift, at };
      }
    }
    return best;
  };
  const x = nearest(along(moving.x, moving.w), others.flatMap((rect) => along(rect.x, rect.w)));
  const y = nearest(along(moving.y, moving.h), others.flatMap((rect) => along(rect.y, rect.h)));
  return {
    dx: x?.shift ?? 0,
    dy: y?.shift ?? 0,
    guides: [...(x === undefined ? [] : [{ axis: 'x' as const, at: x.at }]), ...(y === undefined ? [] : [{ axis: 'y' as const, at: y.at }])],
  };
}
