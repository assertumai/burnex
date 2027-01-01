import type { JSX } from 'react';

import { Icon, type IconName } from '@burnex/ui';
import type { StageHandle } from './Stage';
import type { Tool } from './edit';
import { ARROWS, change, LINES, SHAPES, SIZES, type CanvasObject, type Objects, type Op, type Shape } from './model';
import { PALETTE, tone, useDark } from './palette';

const TOOLS: readonly { readonly tool: Tool; readonly icon: IconName; readonly name: string; readonly key: string }[] = [
  { tool: 'select', icon: 'mouse-pointer-2', name: 'Select', key: 'V' },
  { tool: 'hand', icon: 'hand', name: 'Hand', key: 'H' },
  { tool: 'sticky', icon: 'sticky-note', name: 'Sticky note', key: 'S' },
  { tool: 'text', icon: 'type', name: 'Text', key: 'T' },
  { tool: 'doc', icon: 'file-text', name: 'Markdown document', key: 'D' },
  { tool: 'shape', icon: 'square', name: 'Shape', key: 'R' },
  { tool: 'connector', icon: 'move-up-right', name: 'Connector', key: 'C' },
  { tool: 'frame', icon: 'frame', name: 'Frame', key: 'F' },
  { tool: 'draw', icon: 'pencil', name: 'Draw', key: 'P' },
];

export function ToolBar({ tool, onTool, onImage }: { readonly tool: Tool; readonly onTool: (tool: Tool) => void; readonly onImage: () => void }): JSX.Element {
  return (
    <div className="cv-tools" role="toolbar" aria-label="Tools" aria-orientation="vertical">
      {TOOLS.map((entry) => (
        <button key={entry.tool} type="button" className="cv-tool" aria-pressed={tool === entry.tool} aria-label={entry.name} title={`${entry.name} (${entry.key})`} onClick={() => onTool(entry.tool)}>
          <Icon name={entry.icon} />
        </button>
      ))}
      <button type="button" className="cv-tool" aria-label="Image" title="Image (or paste, or drop a file)" onClick={onImage}>
        <Icon name="image" />
      </button>
    </div>
  );
}

function Choice<T extends string>({ name, value, options, onPick }: { readonly name: string; readonly value: T | undefined; readonly options: readonly T[]; readonly onPick: (value: T) => void }): JSX.Element {
  return (
    <select aria-label={name} title={name} value={value ?? ''} onChange={(event) => onPick(event.target.value as T)}>
      {value === undefined ? <option value="">{name}</option> : null}
      {options.map((option) => <option key={option} value={option}>{option}</option>)}
    </select>
  );
}

/** Значение, общее у всех; разные — `undefined`. */
function shared<T>(values: readonly T[]): T | undefined {
  return values.every((value) => value === values[0]) ? values[0] : undefined;
}

/** Вид выделенного. Инструмент «Shape» показывает здесь же выбор фигуры. */
export function StylePanel({
  objects,
  selection,
  tool,
  shape,
  stage,
  onShape,
  onCommit,
}: {
  readonly objects: Objects;
  readonly selection: ReadonlySet<string>;
  readonly tool: Tool;
  readonly shape: Shape;
  readonly stage: () => StageHandle | null;
  readonly onShape: (shape: Shape) => void;
  readonly onCommit: (ops: readonly (Op | undefined)[]) => void;
}): JSX.Element | null {
  const dark = useDark();
  if (tool === 'shape') {
    return (
      <div className="cv-panel" role="toolbar" aria-label="Shape">
        <Choice name="Shape" value={shape} options={SHAPES} onPick={onShape} />
      </div>
    );
  }
  const chosen = [...selection].flatMap((id): [string, CanvasObject][] => (objects[id] === undefined ? [] : [[id, objects[id]]]));
  if (chosen.length === 0) return null;

  const of = (...kinds: readonly CanvasObject['type'][]): [string, CanvasObject][] => chosen.filter(([, object]) => kinds.includes(object.type));
  const set = (targets: readonly [string, CanvasObject][], fields: Readonly<Record<string, unknown>>): void => onCommit(targets.map(([id, object]) => change(id, object, fields)));
  const [colored, sized, shapes, lines] = [chosen.filter(([, object]) => object.type !== 'image'), of('sticky', 'text', 'shape'), of('shape'), of('connector')];
  const color = shared(colored.map(([, object]) => object.color ?? (object.type === 'sticky' ? 'yellow' : 'none')));
  const authors = [...new Set(chosen.map(([, object]) => object.by ?? 'unknown'))];

  return (
    <div className="cv-panel" role="toolbar" aria-label="Style">
      {colored.length === 0 ? null : (
        <>
          <button type="button" className="cv-swatch" aria-label="No color" title="No color" aria-pressed={color === 'none'} style={{ background: 'var(--card)', borderColor: 'var(--muted-foreground)' }} onClick={() => set(colored, { color: null })} />
          {Object.keys(PALETTE).map((name) => {
            const { fill, line } = tone(name, dark);
            return <button key={name} type="button" className="cv-swatch" aria-label={name} title={name} aria-pressed={color === name} style={{ background: fill, borderColor: line }} onClick={() => set(colored, { color: name })} />;
          })}
          <span className="cv-split" />
        </>
      )}
      {shapes.length === 0 ? null : <Choice name="Shape" value={shared(shapes.map(([, object]) => object.shape))} options={SHAPES} onPick={(value) => set(shapes, { shape: value })} />}
      {sized.length === 0 ? null : <Choice name="Text size" value={shared(sized.map(([, object]) => object.size ?? 'm'))} options={SIZES} onPick={(value) => set(sized, { size: value })} />}
      {lines.length === 0 ? null : (
        <>
          <Choice name="Line" value={shared(lines.map(([, object]) => object.line ?? 'elbow'))} options={LINES} onPick={(value) => set(lines, { line: value })} />
          <Choice name="Arrow" value={shared(lines.map(([, object]) => object.arrow ?? 'end'))} options={ARROWS} onPick={(value) => set(lines, { arrow: value })} />
          <button type="button" className="cv-tool" aria-pressed={lines.every(([, object]) => object.dash === true)} onClick={() => set(lines, { dash: lines.every(([, object]) => object.dash === true) ? null : true })}>
            Dashed
          </button>
        </>
      )}
      <button type="button" className="cv-tool" title="Bring to front (])" onClick={() => stage()?.restack(true)}>Front</button>
      <button type="button" className="cv-tool" title="Send to back ([)" onClick={() => stage()?.restack(false)}>Back</button>
      <button type="button" className="cv-tool" title="Duplicate (⌘D)" onClick={() => stage()?.duplicate()}>Copy</button>
      <button type="button" className="cv-tool" aria-label="Delete" title="Delete (⌫)" onClick={() => stage()?.remove()}>
        <Icon name="trash-2" />
      </button>
      <span className="cv-by" title="Last changed by">by {authors.length > 2 ? `${authors.length} authors` : authors.join(', ')}</span>
    </div>
  );
}
