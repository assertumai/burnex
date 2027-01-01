import { memo, type CSSProperties, type JSX, type ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import { flushSync } from 'react-dom';

import { imageUrl, type Address } from './api';
import { arrowHeads, connectorRoute, labelPoint, routePath } from './geometry';
import { Markdown } from './markdown';
import type { CanvasObject, Size } from './model';
import { tone } from './palette';

/** Отрисовка объектов. Размеры шрифта и отступы — как в выгрузке (`export.rs`). */

export const FONT: Readonly<Record<Size, number>> = { s: 13, m: 16, l: 24, xl: 40 };
const PADDING = 14;

function font(object: CanvasObject): number {
  return FONT[object.size ?? 'm'];
}

/** Контур фигуры. Толщина линии не зависит от размера: фигура рисуется в своих точках. */
function outline(object: CanvasObject, w: number, h: number, fill: string, line: string): ReactNode {
  const paint = { fill, stroke: line, strokeWidth: 1.5 };
  const polygon = (points: readonly (readonly [number, number])[]): JSX.Element => <polygon points={points.map((point) => point.join(',')).join(' ')} {...paint} />;
  switch (object.type === 'image' ? 'placeholder' : object.shape) {
    case 'ellipse':
      return <ellipse cx={w / 2} cy={h / 2} rx={w / 2} ry={h / 2} {...paint} />;
    case 'diamond':
      return polygon([[w / 2, 0], [w, h / 2], [w / 2, h], [0, h / 2]]);
    case 'hexagon': {
      const cut = Math.min(w / 5, h / 2);
      return polygon([[cut, 0], [w - cut, 0], [w, h / 2], [w - cut, h], [cut, h], [0, h / 2]]);
    }
    case 'cylinder': {
      const [rx, ry] = [w / 2, Math.min(h / 8, 14)];
      return (
        <>
          <path d={`M0 ${ry}V${h - ry}A${rx} ${ry} 0 0 0 ${w} ${h - ry}V${ry}`} {...paint} />
          <ellipse cx={rx} cy={ry} rx={rx} ry={ry} {...paint} />
        </>
      );
    }
    case 'browser':
      return (
        <>
          <rect width={w} height={h} rx={8} {...paint} />
          <path d={`M0 30H${w}`} stroke={line} strokeWidth={1.5} />
          {[16, 30, 44].map((x) => <circle key={x} cx={x} cy={15} r={4} fill={line} />)}
        </>
      );
    case 'phone':
      return (
        <>
          <rect width={w} height={h} rx={28} {...paint} />
          <path d={`M${w / 2 - 24} 14H${w / 2 + 24}`} stroke={line} strokeWidth={4} strokeLinecap="round" />
        </>
      );
    case 'button':
      return <rect width={w} height={h} rx={8} fill={line} />;
    case 'input':
      return <rect width={w} height={h} rx={6} fill="var(--card)" stroke={line} strokeWidth={1.5} />;
    case 'placeholder':
      return (
        <>
          <rect width={w} height={h} rx={3} {...paint} />
          <path d={`M0 0L${w} ${h}M${w} 0L0 ${h}`} stroke={line} strokeOpacity={0.4} />
        </>
      );
    default:
      return <rect width={w} height={h} rx={object.shape === 'rounded' ? 14 : 3} {...paint} />;
  }
}

/** Место подписи внутри фигуры. */
export function labelBox(object: CanvasObject): CSSProperties {
  const h = object.h ?? 0;
  switch (object.shape) {
    case 'browser':
      return { left: 50, right: 10, top: 0, height: 30 };
    case 'phone':
      return { left: 0, right: 0, top: 22, height: 26 };
    case 'cylinder':
      return { inset: `${Math.min(h / 8, 14) * 2}px 0 0` };
    default:
      return { inset: 0 };
  }
}

/** Текст объекта — то, чем меряется его высота. */
export function ObjectText({ object, dark }: { readonly object: CanvasObject; readonly dark: boolean }): JSX.Element {
  const text = object.text ?? '';
  if (object.type === 'doc') return <Markdown text={text} />;
  const color = object.type === 'text' && object.color !== undefined ? tone(object.color, dark).line : object.shape === 'button' ? 'var(--card)' : object.shape === 'input' ? 'var(--muted-foreground)' : undefined;
  return <div className="cv-text" style={{ fontSize: font(object), ...(color === undefined ? {} : { color }) }}>{text}</div>;
}

/** Размер текста объекта на экране. Без ширины — сколько текст занимает сам, но не шире 600. */
export function measure(object: CanvasObject, width: number | undefined): { readonly w: number; readonly h: number } {
  const host = document.createElement('div');
  host.className = 'cv-measure';
  host.style.width = width === undefined ? 'max-content' : `${width}px`;
  if (width === undefined) host.style.maxWidth = '592px';
  document.body.append(host);
  const root = createRoot(host);
  flushSync(() => root.render(<ObjectText object={object} dark={false} />));
  const size = { w: Math.ceil(host.getBoundingClientRect().width), h: Math.ceil(host.getBoundingClientRect().height) };
  root.unmount();
  host.remove();
  return size;
}

/**
 * Размер после правки текста: текст всегда помещается. Надпись облегает текст,
 * пока её ширину не задали рукой.
 */
export function fitted(object: CanvasObject, before?: CanvasObject): CanvasObject {
  const w = object.w ?? 180;
  if (object.type === 'text') {
    const loose = before === undefined || measure(before, undefined).w + 9 === before.w;
    const width = loose ? Math.max(40, measure(object, undefined).w + 9) : w;
    return { ...object, w: width, h: measure(object, width - 8).h + 8 };
  }
  const grows = object.type === 'sticky' || object.type === 'doc' || (object.type === 'shape' && !['browser', 'phone', 'button', 'input', 'placeholder'].includes(object.shape ?? ''));
  return grows ? { ...object, h: Math.max(object.h ?? 0, measure(object, w - PADDING * 2).h + PADDING * 2) } : object;
}

function shell(object: CanvasObject, extra: CSSProperties = {}): CSSProperties {
  return { left: object.x, top: object.y, width: object.w, height: object.h, ...extra };
}

interface ObjectViewProps {
  readonly id: string;
  readonly object: CanvasObject;
  readonly dark: boolean;
  readonly address: Address;
  /** Текст сейчас правится: его рисует поле ввода. */
  readonly editing: boolean;
  /** Концы соединителя: при их сдвиге линия перерисовывается. */
  readonly from?: CanvasObject | undefined;
  readonly to?: CanvasObject | undefined;
}

export const ObjectView = memo(function ObjectView({ id, object, dark, address, editing, from, to }: ObjectViewProps): JSX.Element | null {
  const { fill, line } = tone(object.type === 'sticky' ? (object.color ?? 'yellow') : object.color, dark);
  const [w, h] = [object.w ?? 0, object.h ?? 0];
  const text = editing ? null : <ObjectText object={object} dark={dark} />;
  const name = `${object.shape ?? object.type}${object.text === undefined ? '' : `: ${object.text.slice(0, 80)}`}`;

  switch (object.type) {
    case 'connector': {
      const ends = { ...(typeof object.from === 'string' && from !== undefined ? { [object.from]: from } : {}), ...(typeof object.to === 'string' && to !== undefined ? { [object.to]: to } : {}) };
      const way = connectorRoute(ends, object);
      if (way === undefined) return null;
      const path = routePath(way);
      const [x, y] = labelPoint(way);
      return (
        <div data-id={id} className="cv-connector" role="img" aria-label={name}>
          <svg aria-hidden="true">
            <path d={path} className="cv-hit" />
            <path d={path} fill="none" stroke={line} strokeWidth={2} strokeLinejoin="round" strokeDasharray={object.dash === true ? '7 6' : undefined} />
            {arrowHeads(way, object.arrow).map((head, index) => <polygon key={index} points={head.map((point) => point.join(',')).join(' ')} fill={line} />)}
          </svg>
          {editing || object.text === undefined || object.text === '' ? null : <div className="cv-label" style={{ left: x, top: y }}>{object.text}</div>}
        </div>
      );
    }
    case 'frame':
      return (
        <div data-id={id} className="cv-object cv-frame" style={shell(object)} role="group" aria-label={name}>
          <svg aria-hidden="true">
            <rect width={w} height={h} rx={10} fill={fill} fillOpacity={0.45} stroke={line} strokeOpacity={0.6} strokeWidth={1.5} />
            <rect width={w} height={h} rx={10} className="cv-hit" />
          </svg>
          {editing ? null : <div className="cv-frame-title" style={{ color: line }}>{object.text === undefined || object.text === '' ? 'Frame' : object.text}</div>}
        </div>
      );
    case 'sticky':
      return (
        <div data-id={id} className="cv-object cv-sticky cv-centered" style={shell(object, { background: fill, borderColor: `color-mix(in srgb, ${line} 35%, transparent)` })} role="note" aria-label={name}>
          {text}
        </div>
      );
    case 'text':
      return <div data-id={id} className="cv-object cv-plain" style={shell(object)}>{text}</div>;
    case 'doc':
      return <div data-id={id} className="cv-object cv-doc" style={shell(object, object.color === undefined ? {} : { borderColor: line })}>{text}</div>;
    case 'draw': {
      const points = (object.points ?? '').split(' ').map((pair) => pair.replace(',', ' '));
      const path = `M${points.join('L')}${points.length === 1 ? 'h0.01' : ''}`;
      return (
        <div data-id={id} className="cv-draw" style={shell(object)} role="img" aria-label="Drawing">
          <svg aria-hidden="true">
            <path d={path} className="cv-hit" />
            <path d={path} fill="none" stroke={object.color === undefined ? 'var(--foreground)' : line} strokeWidth={object.stroke ?? 3} strokeLinecap="round" strokeLinejoin="round" />
          </svg>
        </div>
      );
    }
    case 'image':
      return (
        <div data-id={id} className="cv-object" style={shell(object)}>
          <img src={imageUrl(address, object.src ?? '')} alt={object.text ?? ''} draggable={false} />
        </div>
      );
    case 'shape':
      return (
        <div data-id={id} className="cv-object" style={shell(object)} role="img" aria-label={name}>
          <svg aria-hidden="true">{outline(object, w, h, fill, line)}</svg>
          <div className={object.shape === 'input' ? 'cv-shape-text cv-input-text' : 'cv-shape-text cv-centered'} style={labelBox(object)}>{text}</div>
        </div>
      );
  }
});
