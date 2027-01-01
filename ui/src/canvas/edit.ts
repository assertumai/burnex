import { bounds, extentOf, paintOrder, rectOf, type Rect } from './geometry';
import { change, newId, tenth, type CanvasObject, type Kind, type Objects, type Op, type Point, type Shape } from './model';

/** Правки доски как чистые функции: из вида «до» и жеста — операции пачки. */

/** Чем рисует указатель. */
export type Tool = 'select' | 'hand' | 'sticky' | 'text' | 'doc' | 'shape' | 'frame' | 'connector' | 'draw';

const MIN_SIDE = 8;

const SIDES: Partial<Record<Shape, readonly [number, number]>> = {
  browser: [640, 420],
  phone: [280, 560],
  button: [140, 40],
  input: [240, 40],
  diamond: [180, 120],
  placeholder: [240, 160],
};

/** Размер объекта, поставленного щелчком. */
export function defaultSize(kind: Kind, shape?: Shape): readonly [number, number] {
  if (kind === 'sticky') return [180, 180];
  if (kind === 'text') return [160, 30];
  if (kind === 'doc') return [420, 120];
  if (kind === 'frame') return [800, 500];
  return (shape === undefined ? undefined : SIDES[shape]) ?? [180, 80];
}

export function topZ(objects: Objects): number {
  return Math.max(0, ...Object.values(objects).map((object) => object.z ?? 0)) + 1;
}

/** Новый объект: протянутый прямоугольник либо место щелчка. */
export function created(tool: 'sticky' | 'text' | 'doc' | 'shape' | 'frame', shape: Shape, area: Rect, objects: Objects): CanvasObject {
  const [w, h] = defaultSize(tool, shape);
  const drawn = area.w >= MIN_SIDE && area.h >= MIN_SIDE;
  // Стикер и фигура встают серединой под указатель, остальное — углом.
  const middle = tool === 'sticky' || tool === 'shape';
  const place = drawn ? area : { x: area.x - (middle ? w / 2 : 0), y: area.y - (middle ? h / 2 : 0), w, h };
  return {
    type: tool,
    ...(tool === 'shape' ? { shape } : {}),
    x: tenth(place.x),
    y: tenth(place.y),
    w: tenth(place.w),
    h: tenth(place.h),
    ...(tool === 'frame' ? {} : { z: topZ(objects) }),
  };
}

/** Сдвинуть объекты. У соединителя едут только свободные концы. */
export function moved(before: Objects, ids: Iterable<string>, dx: number, dy: number): Op[] {
  return [...ids].flatMap((id) => {
    const object = before[id];
    if (object === undefined) return [];
    const shift = (end: CanvasObject['from']): unknown => (end === undefined || typeof end === 'string' ? end : [tenth(end[0] + dx), tenth(end[1] + dy)]);
    const op = object.type === 'connector' ? change(id, object, { from: shift(object.from), to: shift(object.to) }) : change(id, object, { x: tenth((object.x ?? 0) + dx), y: tenth((object.y ?? 0) + dy) });
    return op === undefined ? [] : [op];
  });
}

function scaledPoints(points: string, sx: number, sy: number): string {
  return points
    .split(' ')
    .map((pair) => {
      const [x = 0, y = 0] = pair.split(',').map(Number);
      return `${tenth(x * sx)},${tenth(y * sy)}`;
    })
    .join(' ');
}

/** Перенести объекты из прямоугольника `from` в `to` пропорционально. */
export function resized(before: Objects, ids: Iterable<string>, from: Rect, to: Rect): Op[] {
  const [sx, sy] = [to.w / (from.w || 1), to.h / (from.h || 1)];
  return [...ids].flatMap((id) => {
    const object = before[id];
    const rect = rectOf(object);
    if (object === undefined || rect === undefined) return [];
    const op = change(id, object, {
      x: tenth(to.x + (rect.x - from.x) * sx),
      y: tenth(to.y + (rect.y - from.y) * sy),
      w: Math.max(1, tenth(rect.w * sx)),
      h: Math.max(1, tenth(rect.h * sy)),
      ...(object.points === undefined ? {} : { points: scaledPoints(object.points, sx, sy) }),
    });
    return op === undefined ? [] : [op];
  });
}

/** Прямоугольник после перетаскивания ручки: `handle` — стороны света, `keep` — с прежними пропорциями. */
export function dragHandle(box: Rect, handle: string, dx: number, dy: number, keep: boolean): Rect {
  let [left, top, right, bottom] = [box.x, box.y, box.x + box.w, box.y + box.h];
  if (handle.includes('w')) left = Math.min(left + dx, right - MIN_SIDE);
  if (handle.includes('e')) right = Math.max(right + dx, left + MIN_SIDE);
  if (handle.includes('n')) top = Math.min(top + dy, bottom - MIN_SIDE);
  if (handle.includes('s')) bottom = Math.max(bottom + dy, top + MIN_SIDE);
  if (keep && handle.length === 2 && box.w > 0 && box.h > 0) {
    const scale = Math.max((right - left) / box.w, (bottom - top) / box.h);
    const [w, h] = [box.w * scale, box.h * scale];
    if (handle.includes('w')) left = right - w;
    else right = left + w;
    if (handle.includes('n')) top = bottom - h;
    else bottom = top + h;
  }
  return { x: left, y: top, w: right - left, h: bottom - top };
}

/** Рисунок по точкам доски. Точки ближе пикселя друг к другу ничего не добавляют. */
export function drawn(points: readonly Point[], objects: Objects): CanvasObject {
  const kept = points.filter((point, index) => index === 0 || Math.hypot(point[0] - (points[index - 1] as Point)[0], point[1] - (points[index - 1] as Point)[1]) >= 0.5);
  const box = bounds(kept.map(([x, y]) => ({ x, y, w: 0, h: 0 }))) as Rect;
  return {
    type: 'draw',
    x: tenth(box.x),
    y: tenth(box.y),
    w: Math.max(1, tenth(box.w)),
    h: Math.max(1, tenth(box.h)),
    points: kept.map(([x, y]) => `${tenth(x - box.x)},${tenth(y - box.y)}`).join(' '),
    z: topZ(objects),
  };
}

/** Удалить объекты. Соединители уходят за ними сами, но названные отдельно удаляются первыми. */
export function removed(objects: Objects, ids: Iterable<string>): Op[] {
  const named = [...ids].filter((id) => objects[id] !== undefined);
  named.sort((a, b) => Number(objects[b]?.type === 'connector') - Number(objects[a]?.type === 'connector'));
  return named.map((id) => {
    const { by: _by, ...was } = objects[id] as CanvasObject;
    return { op: 'delete', id, was };
  });
}

/** Копии объектов со сдвигом. Связи внутри набора ведут к копиям, наружу — остаются, если `outside`. */
export function copies(source: Objects, objects: Objects, shift: Point, outside: boolean): { readonly ops: Op[]; readonly ids: string[] } {
  const names = new Map(Object.keys(source).map((id) => [id, newId((source[id] as CanvasObject).type)]));
  const ops: Op[] = [];
  let z = topZ(objects);
  for (const connector of [false, true]) {
    for (const id of paintOrder(source)) {
      const { by: _by, ...object } = source[id] as CanvasObject;
      if ((object.type === 'connector') !== connector) continue;
      const end = (value: CanvasObject['from']): CanvasObject['from'] => {
        if (typeof value !== 'string') return value && [tenth(value[0] + shift[0]), tenth(value[1] + shift[1])];
        return names.get(value) ?? (outside && objects[value] !== undefined ? value : undefined);
      };
      const copy = connector ? { ...object, from: end(object.from), to: end(object.to) } : { ...object, x: tenth((object.x ?? 0) + shift[0]), y: tenth((object.y ?? 0) + shift[1]) };
      if (connector && (copy.from === undefined || copy.to === undefined)) continue;
      const placed = object.type === 'frame' ? {} : { z: z++ };
      ops.push({ op: 'add', object: { ...copy, ...placed, id: names.get(id) as string } as CanvasObject & { id: string } });
    }
  }
  return { ops, ids: ops.map((op) => (op.op === 'add' ? op.object.id : op.id)) };
}

/** Поднять над всеми или опустить под всех, сохранив порядок между собой. */
export function restacked(objects: Objects, ids: ReadonlySet<string>, up: boolean): Op[] {
  const order = paintOrder(objects).filter((id) => ids.has(id) && objects[id]?.type !== 'frame');
  const base = up ? topZ(objects) : Math.min(0, ...Object.values(objects).map((object) => object.z ?? 0)) - order.length;
  return order.flatMap((id, index) => change(id, objects[id] as CanvasObject, { z: base + index }) ?? []);
}

/** Прямоугольник вокруг выделенного. */
export function boxOf(objects: Objects, ids: Iterable<string>): Rect | undefined {
  return bounds([...ids].flatMap((id) => extentOf(objects, id) ?? []));
}
