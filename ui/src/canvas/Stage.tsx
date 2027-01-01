import { useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type ClipboardEvent, type CSSProperties, type JSX, type KeyboardEvent, type PointerEvent, type Ref } from 'react';

import { uploadImage, type Address } from './api';
import { boxOf, copies, created, drawn, dragHandle, moved, removed, resized, restacked, topZ, type Tool } from './edit';
import { between, center, connectorRoute, extentOf, holds, isContainer, labelPoint, meets, paintOrder, rectOf, snap, withContents, type Rect, type Snap } from './geometry';
import { applyOps, change, newId, tenth, type CanvasObject, type End, type Objects, type Op, type Point, type Shape } from './model';
import { fitted, FONT, labelBox, ObjectView } from './ObjectView';
import { useDark } from './palette';
import type { Activity } from './sync';

/**
 * Холст: камера, жесты, клавиатура и буфер обмена. Жест показывает свои правки
 * местно и отдаёт пачку по окончании. Прежние значения он запоминает в начале:
 * если за это время объект изменил агент, сервер увидит конфликт, а не молча
 * сотрёт чужую правку.
 */

export interface Camera {
  readonly x: number;
  readonly y: number;
  readonly z: number;
}

/** Правка текста. У ещё не поставленного объекта есть `draft`: на доску он попадёт вместе с текстом. */
interface Editing {
  readonly id: string;
  readonly before: CanvasObject;
  readonly draft: boolean;
}

type Gesture =
  | { readonly kind: 'pan'; readonly from: Point; readonly camera: Camera }
  | { readonly kind: 'marquee'; readonly from: Point; readonly base: ReadonlySet<string>; readonly clicked?: string }
  | { readonly kind: 'move'; readonly from: Point; readonly before: Objects; readonly ids: ReadonlySet<string>; readonly box: Rect | undefined; readonly others: readonly Rect[]; readonly clicked?: string }
  | { readonly kind: 'resize'; readonly from: Point; readonly before: Objects; readonly ids: ReadonlySet<string>; readonly box: Rect; readonly handle: string }
  | { readonly kind: 'create'; readonly from: Point }
  | { readonly kind: 'connect'; readonly start: End; readonly edit?: { readonly id: string; readonly side: 'from' | 'to'; readonly before: CanvasObject } }
  | { readonly kind: 'draw'; readonly points: Point[] };

/** Что делают с холстом кнопки вокруг него. */
export interface StageHandle {
  readonly fit: (ids?: Iterable<string>) => void;
  readonly zoom: (factor: number) => void;
  readonly focus: () => void;
  readonly remove: () => void;
  readonly duplicate: () => void;
  readonly restack: (up: boolean) => void;
  /** Положить изображение в середину видимой части. */
  readonly addImage: (file: File) => void;
}

export interface StageProps {
  readonly ref?: Ref<StageHandle>;
  readonly address: Address;
  readonly objects: Objects;
  readonly selection: ReadonlySet<string>;
  readonly tool: Tool;
  readonly shape: Shape;
  readonly activity: Activity | undefined;
  readonly onSelect: (ids: ReadonlySet<string>) => void;
  readonly onTool: (tool: Tool) => void;
  readonly onCommit: (ops: readonly (Op | undefined)[]) => void;
  readonly onUndo: () => void;
  readonly onRedo: () => void;
  readonly onZoom: (zoom: number) => void;
  readonly onNotice: (text: string) => void;
}

const MIN_ZOOM = 0.05;
const MAX_ZOOM = 6;
/** Сдвиг в точках экрана, после которого нажатие — уже перетаскивание. */
const SLOP = 3;
const SNAP = 6;
const HANDLES = ['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'];
const KEYS: Readonly<Record<string, Tool>> = { v: 'select', h: 'hand', s: 'sticky', t: 'text', d: 'doc', r: 'shape', f: 'frame', c: 'connector', l: 'connector', p: 'draw' };
const CLIP = 'burnex-canvas';

function clampZoom(zoom: number): number {
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, zoom));
}

/** Объект под точкой экрана. Захват указателя цель события подменяет, поэтому спрашивается страница. */
function hit(x: number, y: number, fits: (id: string) => boolean = () => true): string | undefined {
  for (const element of document.elementsFromPoint(x, y)) {
    const id = element.closest<HTMLElement>('.cv-layer [data-id]')?.dataset.id;
    if (id !== undefined && fits(id)) return id;
  }
  return undefined;
}

function Editor({ editing, objects, onDone }: { readonly editing: Editing; readonly objects: Objects; readonly onDone: (text: string) => void }): JSX.Element {
  const { before } = editing;
  const area = useRef<HTMLTextAreaElement>(null);
  const done = useRef(false);
  const finish = (): void => {
    if (done.current) return;
    done.current = true;
    onDone(area.current?.value ?? '');
  };
  useEffect(() => {
    area.current?.focus({ preventScroll: true });
    area.current?.select();
  }, []);

  let style: CSSProperties = { left: before.x, top: before.y, width: before.w, height: before.h };
  let padding: number | string = 13;
  if (before.type === 'connector') {
    const way = connectorRoute(objects, before);
    const [x, y] = way === undefined ? [0, 0] : labelPoint(way);
    style = { left: x - 90, top: y - 16, width: 180, height: 32 };
    padding = 5;
  } else if (before.type === 'frame') {
    style = { ...style, height: 38 };
    padding = '8px 13px';
  } else if (before.type === 'text') {
    style = { ...style, width: Math.max(before.w ?? 0, 260), height: Math.max(before.h ?? 0, (FONT[before.size ?? 'm'] * 1.35) * 2 + 8) };
    padding = 4;
  } else if (before.type === 'shape') {
    const box = labelBox(before);
    if (box.height !== undefined) style = { ...style, left: (before.x ?? 0) + Number(box.left), top: (before.y ?? 0) + Number(box.top), width: (before.w ?? 0) - Number(box.left) - Number(box.right), height: Number(box.height) + 4 };
    padding = (style.height as number) <= 44 ? '8px 10px' : 13;
  } else if (before.type === 'doc') {
    style = { ...style, height: Math.max(before.h ?? 0, 260) };
  }
  const size = before.type === 'doc' ? undefined : before.type === 'connector' ? 13 : before.type === 'frame' ? 15 : FONT[before.size ?? 'm'];
  return (
    <div className="cv-editor" style={style} {...(before.type === 'doc' ? { 'data-doc': '' } : {})}>
      <textarea
        ref={area}
        defaultValue={before.text ?? ''}
        aria-label="Text"
        placeholder={before.type === 'doc' ? 'Markdown' : undefined}
        style={{ padding, ...(size === undefined ? {} : { fontSize: size }), textAlign: before.type === 'sticky' || (before.type === 'shape' && before.shape !== 'input') || before.type === 'connector' ? 'center' : 'left' }}
        onBlur={finish}
        onKeyDown={(event) => {
          event.stopPropagation();
          const single = before.type === 'frame' || before.type === 'connector';
          if (event.key === 'Escape' || (event.key === 'Enter' && !event.nativeEvent.isComposing && (event.metaKey || event.ctrlKey || (single && !event.shiftKey)))) {
            event.preventDefault();
            finish();
          }
        }}
      />
    </div>
  );
}

export function Stage(props: StageProps): JSX.Element {
  const { address, objects, selection, tool, shape, activity, onSelect, onTool, onCommit, onZoom, onNotice } = props;
  const dark = useDark();
  const root = useRef<HTMLDivElement>(null);
  const gesture = useRef<Gesture | undefined>(undefined);
  /** Последнее место указателя: туда ложится вставленное. */
  const pointer = useRef<Point | undefined>(undefined);
  const space = useRef(false);
  const [camera, setCamera] = useState<Camera>({ x: 0, y: 0, z: 1 });
  const [size, setSize] = useState<Point>([0, 0]);
  const [preview, setPreview] = useState<readonly Op[]>([]);
  const [marquee, setMarquee] = useState<Rect | undefined>(undefined);
  const [guides, setGuides] = useState<Snap['guides']>([]);
  const [editing, setEditing] = useState<Editing | undefined>(undefined);
  const [panning, setPanning] = useState(false);

  const shown = useMemo(() => (preview.length === 0 ? objects : applyOps(objects, preview)), [objects, preview]);
  const order = useMemo(() => paintOrder(shown), [shown]);

  // --- камера ------------------------------------------------------------------

  useLayoutEffect(() => {
    const element = root.current as HTMLDivElement;
    const observer = new ResizeObserver(() => setSize([element.clientWidth, element.clientHeight]));
    observer.observe(element);
    setSize([element.clientWidth, element.clientHeight]);
    return () => observer.disconnect();
  }, []);

  const local = useCallback((event: { readonly clientX: number; readonly clientY: number }): Point => {
    const box = (root.current as HTMLDivElement).getBoundingClientRect();
    return [event.clientX - box.left, event.clientY - box.top];
  }, []);
  const world = (event: { readonly clientX: number; readonly clientY: number }): Point => {
    const [x, y] = local(event);
    return [camera.x + x / camera.z, camera.y + y / camera.z];
  };

  const zoomAt = useCallback(([x, y]: Point, factor: number): void => {
    setCamera((now) => {
      const z = clampZoom(now.z * factor);
      return { x: now.x + x / now.z - x / z, y: now.y + y / now.z - y / z, z };
    });
  }, []);

  const fit = (ids?: Iterable<string>): void => {
    const box = boxOf(shown, ids ?? Object.keys(shown));
    const [w, h] = [root.current?.clientWidth ?? 0, root.current?.clientHeight ?? 0];
    if (box === undefined || w === 0 || h === 0) return setCamera({ x: -w / 2, y: -h / 2, z: 1 });
    const z = clampZoom(Math.min((w - 160) / Math.max(box.w, 1), (h - 120) / Math.max(box.h, 1), 1.25));
    const [cx, cy] = center(box);
    setCamera({ x: cx - w / 2 / z, y: cy - h / 2 / z, z });
  };

  // Доска открывается целиком.
  useLayoutEffect(() => {
    fit();
    root.current?.focus({ preventScroll: true });
  }, []);

  useEffect(() => onZoom(camera.z), [camera.z, onZoom]);

  // Слушатель колеса обязан отменять прокрутку страницы, а React вешает его пассивным.
  useEffect(() => {
    const element = root.current as HTMLDivElement;
    const wheel = (event: WheelEvent): void => {
      if ((event.target as Element).closest('textarea') !== null && !event.ctrlKey) return;
      event.preventDefault();
      const unit = event.deltaMode === 1 ? 16 : 1;
      if (event.ctrlKey || event.metaKey) {
        // Щипок трекпада шлёт мелкие шаги, колесо мыши — крупные: шаг ограничен.
        const step = Math.max(-40, Math.min(40, event.deltaY * unit));
        zoomAt(local(event), Math.exp(-step * 0.01));
        return;
      }
      const [dx, dy] = event.shiftKey && event.deltaX === 0 ? [event.deltaY, 0] : [event.deltaX, event.deltaY];
      setCamera((now) => ({ ...now, x: now.x + (dx * unit) / now.z, y: now.y + (dy * unit) / now.z }));
    };
    element.addEventListener('wheel', wheel, { passive: false });
    return () => element.removeEventListener('wheel', wheel);
  }, [local, zoomAt]);

  // --- видимая часть -----------------------------------------------------------

  // Окно отсечения крупнее экрана и меняется скачками: при сдвиге камеры элементы те же.
  const cell = Math.max(400, 2 ** Math.ceil(Math.log2(Math.max(size[0], size[1], 1) / camera.z)) / 2);
  const [cx, cy] = [Math.floor(camera.x / cell), Math.floor(camera.y / cell)];
  const [across, down] = [Math.ceil(size[0] / camera.z / cell) + 2, Math.ceil(size[1] / camera.z / cell) + 2];
  const layer = useMemo(() => {
    const window: Rect = { x: (cx - 1) * cell, y: (cy - 1) * cell, w: (across + 1) * cell, h: (down + 1) * cell };
    return order.map((id) => {
      const object = shown[id] as CanvasObject;
      const extent = extentOf(shown, id);
      if (extent === undefined || !meets(window, extent)) return null;
      const end = (value: End | undefined): CanvasObject | undefined => (typeof value === 'string' ? shown[value] : undefined);
      return <ObjectView key={id} id={id} object={object} dark={dark} address={address} editing={editing?.id === id} from={end(object.from)} to={end(object.to)} />;
    });
  }, [order, shown, dark, address, editing?.id, cx, cy, cell, across, down]);

  // --- текст -------------------------------------------------------------------

  const edit = (id: string): void => {
    const object = objects[id];
    if (object === undefined || object.type === 'image' || object.type === 'draw') return;
    onSelect(new Set([id]));
    setEditing({ id, before: object, draft: false });
  };

  const draft = (object: CanvasObject): void => {
    const id = newId(object.type);
    setPreview([{ op: 'add', object: { ...object, id } }]);
    setEditing({ id, before: object, draft: true });
    onTool('select');
  };

  const finishText = (text: string): void => {
    if (editing === undefined) return;
    const { id, before, draft: fresh } = editing;
    setEditing(undefined);
    setPreview([]);
    if (fresh) {
      if (before.type === 'text' && text.trim() === '') return root.current?.focus({ preventScroll: true });
      const object = text === '' ? before : fitted({ ...before, text });
      onCommit([{ op: 'add', object: { ...object, id } }]);
      onSelect(new Set([id]));
    } else if (text !== (before.text ?? '')) {
      if (before.type === 'text' && text.trim() === '') onCommit(removed({ [id]: before }, [id]));
      else {
        const next = fitted({ ...before, text }, before);
        // Размер правится, только если текст его изменил.
        onCommit([change(id, before, { text: text === '' ? null : text, w: next.w, h: next.h })]);
      }
    }
    root.current?.focus({ preventScroll: true });
  };

  // --- жесты -------------------------------------------------------------------

  const start = (event: PointerEvent<HTMLDivElement>): void => {
    const target = event.target as Element;
    if (target.closest('.cv-editor') !== null || gesture.current !== undefined) return;
    // Клик мимо поля ввода завершает правку потерей фокуса, фокус забирает холст.
    root.current?.focus({ preventScroll: true });
    const at = world(event);
    const begin = (next: Gesture): void => {
      gesture.current = next;
      root.current?.setPointerCapture(event.pointerId);
      event.preventDefault();
    };
    if (event.button === 1 || tool === 'hand' || (event.button === 0 && space.current)) {
      setPanning(true);
      return begin({ kind: 'pan', from: local(event), camera });
    }
    if (event.button !== 0 || editing !== undefined) return;

    const handle = target.closest<HTMLElement>('[data-handle]')?.dataset.handle;
    const only = selection.size === 1 ? [...selection][0] : undefined;
    if (handle !== undefined) {
      if ((handle === 'from' || handle === 'to') && only !== undefined) {
        const before = objects[only] as CanvasObject;
        return begin({ kind: 'connect', start: (handle === 'from' ? before.to : before.from) as End, edit: { id: only, side: handle, before } });
      }
      if (handle === 'link' && only !== undefined) return begin({ kind: 'connect', start: only });
      const box = boxOf(objects, selection);
      if (box !== undefined) return begin({ kind: 'resize', from: at, before: objects, ids: selection, box, handle });
      return;
    }

    if (tool === 'draw') return begin({ kind: 'draw', points: [at] });
    if (tool === 'connector') {
      const id = hit(event.clientX, event.clientY, (other) => objects[other]?.type !== 'connector');
      return begin({ kind: 'connect', start: id ?? [tenth(at[0]), tenth(at[1])] });
    }
    if (tool !== 'select') return begin({ kind: 'create', from: at });

    const id = target.closest<HTMLElement>('[data-id]')?.dataset.id;
    if (id === undefined) {
      if (!event.shiftKey) onSelect(new Set());
      return begin({ kind: 'marquee', from: at, base: event.shiftKey ? selection : new Set() });
    }
    const chosen = new Set(selection);
    if (event.shiftKey) {
      if (chosen.has(id)) chosen.delete(id);
      else chosen.add(id);
      return onSelect(chosen);
    }
    if (!chosen.has(id)) {
      chosen.clear();
      chosen.add(id);
      onSelect(chosen);
    }
    const ids = withContents(objects, chosen);
    const view: Rect = { x: camera.x, y: camera.y, w: size[0] / camera.z, h: size[1] / camera.z };
    const others = Object.keys(objects).flatMap((other) => {
      const rect = ids.has(other) ? undefined : rectOf(objects[other]);
      return rect !== undefined && meets(view, rect) ? [rect] : [];
    });
    begin({ kind: 'move', from: at, before: objects, ids, box: boxOf(objects, [...chosen].filter((other) => objects[other]?.type !== 'connector')), others, clicked: id });
  };

  /** Операции жеста при указателе в `at`. */
  const result = (now: Gesture, at: Point, event: PointerEvent<HTMLDivElement>): readonly Op[] => {
    switch (now.kind) {
      case 'move': {
        let [dx, dy] = [at[0] - now.from[0], at[1] - now.from[1]];
        if (Math.hypot(dx, dy) * camera.z < SLOP) return [];
        if (event.shiftKey) [dx, dy] = Math.abs(dx) > Math.abs(dy) ? [dx, 0] : [0, dy];
        const near = now.box === undefined || event.altKey || event.shiftKey ? undefined : snap({ ...now.box, x: now.box.x + dx, y: now.box.y + dy }, now.others, SNAP / camera.z);
        setGuides(near?.guides ?? []);
        return moved(now.before, now.ids, dx + (near?.dx ?? 0), dy + (near?.dy ?? 0));
      }
      case 'resize': {
        const picture = [...now.ids].some((id) => now.before[id]?.type === 'image');
        return resized(now.before, now.ids, now.box, dragHandle(now.box, now.handle, at[0] - now.from[0], at[1] - now.from[1], picture !== event.shiftKey));
      }
      case 'connect': {
        const under = hit(event.clientX, event.clientY, (id) => objects[id] !== undefined && objects[id]?.type !== 'connector' && id !== now.start);
        const end: End = under ?? [tenth(at[0]), tenth(at[1])];
        if (now.edit !== undefined) {
          const op = change(now.edit.id, now.edit.before, { [now.edit.side]: end });
          return op === undefined ? [] : [op];
        }
        return [{ op: 'add', object: { id: 'connector-new', type: 'connector', from: now.start, to: end, z: topZ(objects) } }];
      }
      case 'draw':
        return [{ op: 'add', object: { ...drawn(now.points, objects), id: 'draw-new' } }];
      case 'create':
        return tool === 'select' || tool === 'hand' || tool === 'connector' || tool === 'draw' ? [] : [{ op: 'add', object: { ...created(tool, shape, between(now.from, at), objects), id: 'object-new' } }];
      default:
        return [];
    }
  };

  const move = (event: PointerEvent<HTMLDivElement>): void => {
    const at = world(event);
    pointer.current = at;
    const now = gesture.current;
    if (now === undefined) return;
    if (now.kind === 'pan') {
      const [x, y] = local(event);
      setCamera({ ...now.camera, x: now.camera.x - (x - now.from[0]) / now.camera.z, y: now.camera.y - (y - now.from[1]) / now.camera.z });
    } else if (now.kind === 'marquee') {
      const area = between(now.from, at);
      setMarquee(area);
      // Рамка выделяется, только когда обведена целиком: обводят обычно то, что в ней.
      const inside = Object.keys(objects).filter((id) => {
        const extent = extentOf(objects, id);
        if (extent === undefined) return false;
        return isContainer(objects[id] as CanvasObject) ? holds(area, [extent.x, extent.y]) && holds(area, [extent.x + extent.w, extent.y + extent.h]) : meets(area, extent);
      });
      onSelect(new Set([...now.base, ...inside]));
    } else {
      if (now.kind === 'draw') {
        for (const each of event.nativeEvent.getCoalescedEvents?.() ?? []) now.points.push(world(each));
        now.points.push(at);
      }
      setPreview(result(now, at, event));
    }
  };

  const stop = (): void => {
    gesture.current = undefined;
    setPreview([]);
    setGuides([]);
    setMarquee(undefined);
    setPanning(false);
  };

  const end = (event: PointerEvent<HTMLDivElement>): void => {
    const now = gesture.current;
    if (now === undefined) return;
    const at = world(event);
    const ops = result(now, at, event);
    stop();
    if (now.kind === 'pan' || now.kind === 'marquee') return;
    if (now.kind === 'move' && ops.length === 0) {
      // Щелчок по одному из выделенных оставляет только его.
      if (selection.size > 1 && now.clicked !== undefined) onSelect(new Set([now.clicked]));
      return;
    }
    const added = ops[0]?.op === 'add' ? ops[0].object : undefined;
    if (added === undefined) return onCommit(ops);
    const { id: _id, ...object } = added;
    if (now.kind === 'create') return draft(object);
    if (now.kind === 'draw') return onCommit([{ op: 'add', object: { ...object, id: newId('draw') } }]);
    // Соединитель, который никуда не протянули, не нужен.
    const way = connectorRoute(applyOps(objects, ops), object);
    const [first, last] = [way?.points[0], way?.points[way.points.length - 1]];
    if (first === undefined || last === undefined || Math.hypot(first[0] - last[0], first[1] - last[1]) * camera.z < 12) return;
    const id = newId('connector');
    onCommit([{ op: 'add', object: { ...object, id } }]);
    onSelect(new Set([id]));
    onTool('select');
  };

  // --- клавиатура и буфер --------------------------------------------------------

  const remove = (): void => {
    onCommit(removed(objects, selection));
    onSelect(new Set());
  };
  const duplicate = (): void => {
    const source = Object.fromEntries([...withContents(objects, selection)].map((id) => [id, objects[id] as CanvasObject]));
    const { ops, ids } = copies(source, objects, [30, 30], true);
    onCommit(ops);
    onSelect(new Set(ids));
  };
  const restack = (up: boolean): void => onCommit(restacked(objects, selection, up));
  const middle = (): Point => [size[0] / 2, size[1] / 2];

  useImperativeHandle(props.ref, () => ({ fit, zoom: (factor) => zoomAt(middle(), factor), focus: () => root.current?.focus({ preventScroll: true }), remove, duplicate, restack, addImage: (file) => void addImages([file], viewCenter()) }));

  const keyDown = (event: KeyboardEvent<HTMLDivElement>): void => {
    if (editing !== undefined) return;
    const command = event.metaKey || event.ctrlKey;
    const key = event.key.toLowerCase();
    // Раскладка клавиатуры не важна: «я» на месте `z` — та же клавиша.
    const code = event.code.startsWith('Key') ? event.code.slice(3).toLowerCase() : key;
    const done = (): void => event.preventDefault();
    if (command) {
      if (code === 'z') {
        if (event.shiftKey) props.onRedo();
        else props.onUndo();
      } else if (code === 'y') props.onRedo();
      else if (code === 'a') onSelect(new Set(Object.keys(objects)));
      else if (code === 'd') duplicate();
      else if (key === '=' || key === '+') zoomAt(middle(), 1.25);
      else if (key === '-') zoomAt(middle(), 0.8);
      else if (key === '0') zoomAt(middle(), 1 / camera.z);
      else return;
      return done();
    }
    if (key === ' ') {
      space.current = true;
      setPanning(true);
      return done();
    }
    if (event.altKey) return;
    if (key.startsWith('arrow')) {
      const step = event.shiftKey ? 10 : 1;
      const [dx, dy] = key === 'arrowleft' ? [-step, 0] : key === 'arrowright' ? [step, 0] : key === 'arrowup' ? [0, -step] : [0, step];
      if (selection.size > 0) onCommit(moved(objects, withContents(objects, selection), dx, dy));
      else setCamera((now) => ({ ...now, x: now.x + (dx * (event.shiftKey ? 20 : 60)) / now.z, y: now.y + (dy * (event.shiftKey ? 20 : 60)) / now.z }));
      return done();
    }
    if (key === 'escape') {
      if (gesture.current !== undefined) stop();
      else if (tool !== 'select') onTool('select');
      else onSelect(new Set());
    } else if ((key === 'delete' || key === 'backspace') && selection.size > 0) remove();
    else if (key === 'enter' && selection.size === 1) edit([...selection][0] as string);
    else if (event.code === 'Digit1' && event.shiftKey) fit();
    else if (event.code === 'Digit2' && event.shiftKey && selection.size > 0) fit(selection);
    else if (event.code === 'BracketRight') restack(true);
    else if (event.code === 'BracketLeft') restack(false);
    else if (KEYS[code] !== undefined && !event.shiftKey) onTool(KEYS[code]);
    else return;
    done();
  };

  const copy = (event: ClipboardEvent<HTMLDivElement>, cut: boolean): void => {
    if (editing !== undefined || selection.size === 0) return;
    event.preventDefault();
    const chosen = Object.fromEntries([...withContents(objects, selection)].map((id) => [id, objects[id]]));
    event.clipboardData.setData('text/plain', JSON.stringify({ [CLIP]: address, objects: chosen }));
    if (cut) remove();
  };

  const viewCenter = (): Point => [camera.x + size[0] / 2 / camera.z, camera.y + size[1] / 2 / camera.z];
  const place = (): Point => pointer.current ?? viewCenter();

  const addImages = async (files: readonly File[], at: Point): Promise<void> => {
    let [x, y] = at;
    const ids: string[] = [];
    for (const file of files) {
      try {
        const bitmap = await createImageBitmap(file);
        const scale = Math.min(1, 480 / Math.max(bitmap.width, bitmap.height));
        const [w, h] = [Math.max(1, tenth(bitmap.width * scale)), Math.max(1, tenth(bitmap.height * scale))];
        bitmap.close();
        const src = await uploadImage(address, file);
        const id = newId('image');
        onCommit([{ op: 'add', object: { id, type: 'image', src, x: tenth(x), y: tenth(y), w, h, z: topZ(objects), ...(file.name === '' ? {} : { text: file.name }) } }]);
        ids.push(id);
        [x, y] = [x + 30, y + 30];
      } catch (error) {
        onNotice(`The image was not added: ${(error as Error).message}`);
      }
    }
    if (ids.length > 0) onSelect(new Set(ids));
  };

  const paste = (event: ClipboardEvent<HTMLDivElement>): void => {
    if (editing !== undefined) return;
    const files = [...event.clipboardData.files].filter((file) => file.type.startsWith('image/'));
    const text = event.clipboardData.getData('text/plain');
    event.preventDefault();
    if (files.length > 0) return void addImages(files, place());
    if (text.trim() === '') return;
    let clip: { [CLIP]?: Address; objects?: Objects } | undefined;
    try {
      clip = JSON.parse(text) as typeof clip;
    } catch {
      // Обычный текст.
    }
    const from = clip?.[CLIP];
    if (from !== undefined && clip?.objects !== undefined) {
      const here = from.project === address.project && from.board === address.board;
      // Файл изображения лежит рядом со своей доской: на другую он вместе с объектом не переходит.
      const source = Object.fromEntries(Object.entries(clip.objects).filter(([, object]) => here || object.type !== 'image'));
      if (Object.keys(source).length < Object.keys(clip.objects).length) onNotice('Images are not copied between canvases: paste them as files.');
      const box = boxOf(source, Object.keys(source));
      if (box === undefined) return;
      const [x, y] = place();
      const [mx, my] = center(box);
      const { ops, ids } = copies(source, objects, [x - mx, y - my], here);
      onCommit(ops);
      return onSelect(new Set(ids));
    }
    const [x, y] = place();
    const long = text.length > 240;
    const object = fitted({ ...created(long ? 'doc' : 'sticky', 'rect', { x, y, w: 0, h: 0 }, objects), text: text.replace(/\r\n?/g, '\n') });
    const id = newId(object.type);
    onCommit([{ op: 'add', object: { ...object, id } }]);
    onSelect(new Set([id]));
  };

  // --- поверх доски --------------------------------------------------------------

  const onScreen = ({ x, y, w, h }: Rect): CSSProperties => ({ left: (x - camera.x) * camera.z, top: (y - camera.y) * camera.z, width: w * camera.z, height: h * camera.z });
  const box = boxOf(shown, selection);
  const only = selection.size === 1 ? shown[[...selection][0] as string] : undefined;
  const [foreign, setForeign] = useState<Activity | undefined>(undefined);
  useEffect(() => {
    if (activity === undefined) return undefined;
    setForeign(activity);
    const timer = setTimeout(() => setForeign(undefined), 4000);
    return () => clearTimeout(timer);
  }, [activity]);

  const cursor = panning ? (gesture.current === undefined ? 'grab' : 'grabbing') : tool === 'hand' ? 'grab' : tool === 'select' ? 'default' : 'crosshair';
  let dots = 24 * camera.z;
  while (dots < 14) dots *= 4;

  return (
    <div
      ref={root}
      className="cv-stage"
      tabIndex={0}
      role="application"
      aria-label="Canvas. The ? button in the header lists shortcuts."
      data-cursor={cursor}
      style={{ backgroundSize: `${dots}px ${dots}px`, backgroundPosition: `${-camera.x * camera.z}px ${-camera.y * camera.z}px` }}
      onPointerDown={start}
      onPointerMove={move}
      onPointerUp={end}
      onPointerCancel={stop}
      onDoubleClick={(event) => {
        if (tool !== 'select' || editing !== undefined) return;
        const id = hit(event.clientX, event.clientY);
        if (id !== undefined) edit(id);
        else {
          const [x, y] = world(event);
          draft(created('sticky', shape, { x, y, w: 0, h: 0 }, objects));
        }
      }}
      onKeyDown={keyDown}
      onKeyUp={(event) => {
        if (event.key !== ' ') return;
        space.current = false;
        if (gesture.current === undefined) setPanning(false);
      }}
      onBlur={() => {
        space.current = false;
      }}
      onCopy={(event) => copy(event, false)}
      onCut={(event) => copy(event, true)}
      onPaste={paste}
      onDragOver={(event) => event.preventDefault()}
      onDrop={(event) => {
        event.preventDefault();
        void addImages([...event.dataTransfer.files].filter((file) => file.type.startsWith('image/')), world(event));
      }}
    >
      <div className="cv-layer" style={{ transform: `scale(${camera.z}) translate(${-camera.x}px, ${-camera.y}px)` }}>
        {layer}
        {editing === undefined ? null : <Editor key={editing.id} editing={editing} objects={shown} onDone={finishText} />}
      </div>
      <div className="cv-over">
        {foreign?.ids.map((id) => {
          const extent = extentOf(shown, id);
          return extent === undefined ? null : <div key={`${foreign.at}-${id}`} className="cv-foreign" style={onScreen(extent)}><span>{foreign.by}</span></div>;
        })}
        {selection.size > 1 ? [...selection].map((id) => {
          const extent = extentOf(shown, id);
          return extent === undefined ? null : <div key={id} className="cv-mark" style={onScreen(extent)} />;
        }) : null}
        {guides.map(({ axis, at }) => <div key={axis} className="cv-guide" style={axis === 'x' ? { left: (at - camera.x) * camera.z, top: 0, bottom: 0, width: 1 } : { top: (at - camera.y) * camera.z, left: 0, right: 0, height: 1 }} />)}
        {marquee === undefined ? null : <div className="cv-marquee" style={onScreen(marquee)} />}
        {box === undefined || editing !== undefined || only?.type === 'connector' ? null : (
          <div className="cv-box" style={onScreen(box)}>
            {HANDLES.map((handle) => (
              <div
                key={handle}
                className="cv-handle"
                data-handle={handle}
                style={{ left: handle.includes('w') ? 0 : handle.includes('e') ? '100%' : '50%', top: handle.includes('n') ? 0 : handle.includes('s') ? '100%' : '50%', cursor: `${handle}-resize` }}
              />
            ))}
            {only === undefined ? null : [[-22, '50%'], ['calc(100% + 22px)', '50%'], ['50%', -22], ['50%', 'calc(100% + 22px)']].map(([left, top], index) => (
              <div key={index} className="cv-handle" data-round="" data-handle="link" title="Drag to connect" style={{ left, top, cursor: 'crosshair' }} />
            ))}
          </div>
        )}
        {only?.type !== 'connector' || editing !== undefined ? null : (['from', 'to'] as const).map((side) => {
          const points = connectorRoute(shown, only)?.points;
          const point = side === 'from' ? points?.[0] : points?.[points.length - 1];
          return point === undefined ? null : <div key={side} className="cv-handle" data-round="" data-handle={side} style={{ left: (point[0] - camera.x) * camera.z, top: (point[1] - camera.y) * camera.z, cursor: 'move' }} />;
        })}
      </div>
    </div>
  );
}
