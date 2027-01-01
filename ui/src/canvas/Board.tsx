import { useEffect, useRef, useState, useSyncExternalStore, type JSX } from 'react';

import { Alert, AlertDescription, AlertTitle, Button, Dialog, DialogContent, DialogHeader, DialogTitle, EmptyState, Icon, Input } from '@burnex/ui';
import { eventsUrl, exportUrl, fetchLayout, renameBoard, type Address } from './api';
import type { Tool } from './edit';
import { withContents } from './geometry';
import type { Shape } from './model';
import { StylePanel, ToolBar } from './Panels';
import { useDark } from './palette';
import { Stage, type StageHandle } from './Stage';
import { BoardSync } from './sync';

/** Одна доска: поток правок, заголовок и панели вокруг холста. */

const SHORTCUTS: readonly (readonly [string, string])[] = [
  ['V H S T D R C F P', 'select, hand, sticky, text, document, shape, connector, frame, draw'],
  ['Scroll · ⌘ scroll', 'pan · zoom'],
  ['Space + drag', 'pan'],
  ['⇧1 · ⇧2', 'fit everything · fit the selection'],
  ['⌘+ ⌘− ⌘0', 'zoom in, out, 100%'],
  ['Double click · Enter', 'edit text; on empty space — new sticky'],
  ['Esc · ⌘Enter', 'finish editing'],
  ['⌘Z · ⇧⌘Z', 'undo, redo your own changes'],
  ['⌘C ⌘X ⌘V ⌘D', 'copy, cut, paste, duplicate'],
  ['⌘A · ⇧ click', 'select everything · add to the selection'],
  ['Arrows · ⇧ arrows', 'move by 1 · by 10'],
  ['] · [', 'bring to front · send to back'],
  ['⌥ while dragging', 'without snapping'],
];

/**
 * Поток доски живёт, пока вкладка видна: браузер держит к серверу не больше
 * шести соединений, и забытые вкладки заняли бы их все. Вернувшаяся вкладка
 * получает свежий снимок.
 */
function useBoard(address: Address): BoardSync {
  const [sync] = useState(() => new BoardSync(address));
  useEffect(() => {
    let source: EventSource | undefined;
    let again: ReturnType<typeof setTimeout> | undefined;
    const close = (): void => {
      clearTimeout(again);
      source?.close();
      source = undefined;
    };
    const open = (): void => {
      if (source !== undefined) return;
      const opened = new EventSource(eventsUrl(address));
      source = opened;
      const on = (name: string, take: (data: never) => void): void => opened.addEventListener(name, (event) => take(JSON.parse((event as MessageEvent<string>).data) as never));
      on('state', (data) => sync.state(data));
      on('change', (data) => sync.change(data));
      on('broken', ({ error }: { error: string }) => sync.broken(error));
      on('deleted', () => sync.deleted());
      opened.onerror = () => {
        sync.online(false);
        if (opened.readyState !== EventSource.CLOSED) return;
        // Отказ с кодом браузер сам не повторяет. Причину называет обычный запрос.
        close();
        void fetch(eventsUrl(address), { headers: { accept: 'text/event-stream' } }).then(async (response) => {
          if (response.ok) return response.body?.cancel();
          const { error } = (await response.json().catch(() => ({}))) as { error?: string };
          if (response.status === 404 && sync.get().objects === undefined) sync.broken(error ?? 'Canvases are served by the Rust server: open the dashboard through `burnex serve`.');
        }).catch(() => undefined);
        again = setTimeout(visible, 3000);
      };
    };
    const visible = (): void => (document.hidden ? close() : open());
    document.addEventListener('visibilitychange', visible);
    visible();
    return () => {
      document.removeEventListener('visibilitychange', visible);
      close();
    };
  }, [address, sync]);
  return sync;
}

function Title({ title, onRename }: { readonly title: string; readonly onRename: (title: string) => void }): JSX.Element {
  const [editing, setEditing] = useState(false);
  if (!editing) return <h1><button type="button" title="Rename" onClick={() => setEditing(true)}>{title}</button></h1>;
  const finish = (next: string): void => {
    setEditing(false);
    if (next.trim() !== '' && next.trim() !== title) onRename(next.trim());
  };
  return (
    <Input
      autoFocus
      aria-label="Canvas title"
      defaultValue={title}
      maxLength={200}
      style={{ maxWidth: '20rem' }}
      onBlur={(event) => finish(event.currentTarget.value)}
      onKeyDown={(event) => {
        if (event.key === 'Enter') event.currentTarget.blur();
        if (event.key === 'Escape') setEditing(false);
      }}
    />
  );
}

export function Board({ address, back }: { readonly address: Address; readonly back: JSX.Element }): JSX.Element {
  const sync = useBoard(address);
  const view = useSyncExternalStore(sync.subscribe, sync.get);
  const dark = useDark();
  const stage = useRef<StageHandle>(null);
  const file = useRef<HTMLInputElement>(null);
  const [selection, setSelection] = useState<ReadonlySet<string>>(new Set());
  const [tool, setTool] = useState<Tool>('select');
  const [shape, setShape] = useState<Shape>('rounded');
  const [zoom, setZoom] = useState(1);
  const [help, setHelp] = useState(false);

  // Правка уходит за доли секунды, но закрыть вкладку успевают и за них.
  useEffect(() => {
    const leave = (event: BeforeUnloadEvent): void => {
      if (sync.get().saving) event.preventDefault();
    };
    window.addEventListener('beforeunload', leave);
    return () => window.removeEventListener('beforeunload', leave);
  }, [sync]);

  useEffect(() => {
    if (view.notice === undefined) return undefined;
    const timer = setTimeout(() => sync.notify(undefined), 10_000);
    return () => clearTimeout(timer);
  }, [view.notice, sync]);

  const { objects } = view;
  if (objects === undefined) {
    return (
      <div className="cv-page">
        <header className="cv-header">{back}</header>
        <div style={{ padding: '1.5rem' }}>
          {view.deleted ? (
            <EmptyState title="This canvas was deleted" description="Its file is gone from the project." />
          ) : view.broken !== undefined ? (
            <Alert variant="destructive">
              <AlertTitle>The canvas cannot be opened</AlertTitle>
              <AlertDescription>{view.broken}</AlertDescription>
            </Alert>
          ) : (
            <p className="dim">{view.online ? 'Loading…' : 'The server does not answer. Trying again…'}</p>
          )}
        </div>
      </div>
    );
  }

  // Выделенное мог удалить агент.
  const alive: ReadonlySet<string> = [...selection].every((id) => objects[id] !== undefined) ? selection : new Set([...selection].filter((id) => objects[id] !== undefined));
  const fail = (error: unknown): void => sync.notify((error as Error).message);

  const arrange = async (down: boolean): Promise<void> => {
    const only = alive.size > 1 || [...alive].some((id) => objects[id]?.type === 'frame') ? [...withContents(objects, alive)] : undefined;
    try {
      const ops = await fetchLayout(address, only, down);
      if (ops.length === 0) sync.notify('Nothing to arrange: connect objects with arrows or select several.');
      sync.commit(ops);
    } catch (error) {
      fail(error);
    }
  };

  const link = (format: 'png' | 'svg', ids: readonly string[]): JSX.Element => (
    <a href={exportUrl(address, format, dark ? 'dark' : 'light', ids)} download>
      {ids.length === 0 ? 'Everything' : 'Selection'} as {format.toUpperCase()}
    </a>
  );
  const chosen = [...withContents(objects, alive)];

  return (
    <div
      className="cv-page"
      onPointerDown={(event) => {
        // Щелчок мимо открытого меню закрывает его.
        for (const menu of event.currentTarget.querySelectorAll('details[open]')) if (!menu.contains(event.target as Node)) menu.removeAttribute('open');
      }}
    >
      <header className="cv-header">
        {back}
        <Title title={view.title} onRename={(title) => void renameBoard(address, title).catch(fail)} />
        <span className="cv-status" role="status" data-state={view.online ? undefined : 'offline'}>{!view.online ? (view.saving ? 'Offline: changes wait' : 'Offline') : view.saving ? 'Saving…' : 'Saved'}</span>
        <span className="cv-space" />
        {view.activity === undefined ? null : (
          <Button variant="ghost" size="sm" title="Show what changed" onClick={() => stage.current?.fit(view.activity?.ids.filter((id) => objects[id] !== undefined))}>
            {view.activity.by} changed {view.activity.ids.length === 1 ? '1 object' : `${view.activity.ids.length} objects`}
          </Button>
        )}
        <button type="button" className="cv-tool" aria-label="Undo" title="Undo (⌘Z)" disabled={!view.canUndo} onClick={() => sync.undo()}><Icon name="undo-2" /></button>
        <button type="button" className="cv-tool" aria-label="Redo" title="Redo (⇧⌘Z)" disabled={!view.canRedo} onClick={() => sync.redo()}><Icon name="redo-2" /></button>
        <details className="cv-menu" name="cv-menu" onClick={(event) => (event.target as Element).closest('summary') === null && event.currentTarget.removeAttribute('open')}>
          <summary>Arrange</summary>
          <div>
            <button type="button" disabled={view.saving} onClick={() => void arrange(false)}>Left to right</button>
            <button type="button" disabled={view.saving} onClick={() => void arrange(true)}>Top to bottom</button>
          </div>
        </details>
        <details className="cv-menu" name="cv-menu" onClick={(event) => (event.target as Element).closest('summary') === null && event.currentTarget.removeAttribute('open')}>
          <summary>Export</summary>
          <div>
            {link('png', [])}
            {link('svg', [])}
            {chosen.length === 0 ? null : link('png', chosen)}
            {chosen.length === 0 ? null : link('svg', chosen)}
          </div>
        </details>
        <button type="button" className="cv-tool" aria-label="Shortcuts" title="Shortcuts" onClick={() => setHelp(true)}>?</button>
      </header>
      <div style={{ position: 'relative', flex: 1, minHeight: 0, display: 'flex' }}>
        <Stage
          ref={stage}
          address={address}
          objects={objects}
          selection={alive}
          tool={tool}
          shape={shape}
          activity={view.activity}
          onSelect={setSelection}
          onTool={setTool}
          onCommit={(ops) => sync.commit(ops)}
          onUndo={() => sync.undo()}
          onRedo={() => sync.redo()}
          onZoom={setZoom}
          onNotice={(text) => sync.notify(text)}
        />
        {Object.keys(objects).length > 0 ? null : (
          <div className="cv-hint">
            <p>Double-click to add a sticky note, or pick a tool on the left.</p>
            <p className="small">Agents join with <code>burnex canvas read {address.board}</code></p>
          </div>
        )}
        <ToolBar
          tool={tool}
          onTool={(next) => {
            setTool(next);
            stage.current?.focus();
          }}
          onImage={() => file.current?.click()}
        />
        <StylePanel
          objects={objects}
          selection={alive}
          tool={tool}
          shape={shape}
          stage={() => stage.current}
          onShape={setShape}
          onCommit={(ops) => sync.commit(ops)}
        />
        <div className="cv-zoom" role="toolbar" aria-label="Zoom">
          <button type="button" className="cv-tool" aria-label="Zoom out" onClick={() => stage.current?.zoom(0.8)}><Icon name="minus" /></button>
          <button type="button" className="cv-tool" title="Back to 100%" onClick={() => stage.current?.zoom(1 / zoom)}>{Math.round(zoom * 100)}%</button>
          <button type="button" className="cv-tool" aria-label="Zoom in" onClick={() => stage.current?.zoom(1.25)}><Icon name="plus" /></button>
          <button type="button" className="cv-tool" aria-label="Fit everything" title="Fit everything (⇧1)" onClick={() => stage.current?.fit()}><Icon name="maximize" /></button>
        </div>
        {view.notice === undefined ? null : (
          <div className="cv-notice" role="alert">
            <span>{view.notice}</span>
            <button type="button" className="cv-tool" aria-label="Dismiss" onClick={() => sync.notify(undefined)}><Icon name="x" /></button>
          </div>
        )}
      </div>
      <input
        ref={file}
        type="file"
        accept="image/png,image/jpeg,image/gif,image/webp"
        hidden
        onChange={(event) => {
          const picked = event.currentTarget.files?.[0];
          event.currentTarget.value = '';
          if (picked !== undefined) stage.current?.addImage(picked);
        }}
      />
      <Dialog open={help} onOpenChange={setHelp}>
        <DialogContent aria-describedby={undefined}>
          <DialogHeader><DialogTitle>Shortcuts</DialogTitle></DialogHeader>
          <dl className="cv-keys">
            {SHORTCUTS.flatMap(([keys, what]) => [<dt key={keys}>{keys}</dt>, <dd key={what}>{what}</dd>])}
          </dl>
        </DialogContent>
      </Dialog>
    </div>
  );
}
