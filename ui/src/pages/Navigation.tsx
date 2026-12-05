import { useEffect, useMemo, useState, type ChangeEvent, type JSX, type ReactNode } from 'react';
import {
  DndContext,
  DragOverlay,
  KeyboardSensor,
  PointerSensor,
  closestCorners,
  useDroppable,
  useSensor,
  useSensors,
  type DragEndEvent,
  type DragOverEvent,
  type DragStartEvent,
} from '@dnd-kit/core';
import {
  SortableContext,
  arrayMove,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';

import type { RouteDefinition } from '../../../src/parts/ui/routes.ts';
import {
  UNGROUPED,
  draftFromMenu,
  isEmptyPatch,
  navPatch,
  type DraftGroup,
  type DraftItem,
  type NavDraft,
} from '../navDraft';
import { useRoutes, useScreens } from '../router';
import {
  Alert,
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Field,
  ICON_NAMES,
  Icon,
  IconValue,
  Input,
  Page,
  PageHeader,
  SaveBar,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  TEXT_ICON_PREFIX,
  Tooltip,
  Truncate,
  iconGlyphs,
  toast,
} from '@burnex/ui';
import './navigation.css';

/**
 * Экран «Navigation»: настройка бокового меню — группы, порядок и группа
 * пунктов перетаскиванием, названия, значки, скрытие. Меню остаётся
 * содержимым `routes.yml` (docs/routes.md): экран правит черновик и по Save
 * пишет в файл выбранного слоя только разницу с действующим меню.
 */

const PAGE_TITLE = 'Navigation';
const PAGE_DESCRIPTION = 'Drag items between groups, rename them, pick icons, hide what you do not use. Hidden screens still open by address.';

type Layer = 'home' | 'project';

const LAYER_FILE: Record<Layer, string> = {
  home: '~/.burnex/routes.yml',
  project: '.burnex/routes.yml',
};

async function post(url: string, body: unknown): Promise<void> {
  const response = await fetch(url, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  const data = (await response.json().catch(() => ({}))) as { error?: string };
  if (!response.ok) throw new Error(data.error ?? `Daemon responded ${response.status}`);
}

/** Сторона картинки-значка: вдвое больше показа в меню, чтобы не мылилась на плотном экране. */
const ICON_IMAGE_SIDE = 64;

/** Картинка пользователя → квадратный PNG `data:` небольшого размера: значок лежит строкой в `routes.yml`. */
async function imageToIcon(file: File): Promise<string> {
  const bitmap = await createImageBitmap(file);
  const canvas = document.createElement('canvas');
  canvas.width = ICON_IMAGE_SIDE;
  canvas.height = ICON_IMAGE_SIDE;
  const context = canvas.getContext('2d');
  if (context === null) throw new Error('This browser cannot draw the image');
  const scale = Math.min(ICON_IMAGE_SIDE / bitmap.width, ICON_IMAGE_SIDE / bitmap.height);
  const width = bitmap.width * scale;
  const height = bitmap.height * scale;
  context.drawImage(bitmap, (ICON_IMAGE_SIDE - width) / 2, (ICON_IMAGE_SIDE - height) / 2, width, height);
  return canvas.toDataURL('image/png');
}

function IconPicker({
  item,
  onPick,
  onClose,
}: {
  readonly item: DraftItem;
  readonly onPick: (icon: string | undefined) => void;
  readonly onClose: () => void;
}): JSX.Element {
  const [text, setText] = useState(
    item.icon?.startsWith(TEXT_ICON_PREFIX) === true ? item.icon.slice(TEXT_ICON_PREFIX.length) : '',
  );
  const [error, setError] = useState<string | undefined>(undefined);
  const label = item.title === '' ? item.inheritedTitle : item.title;

  const onFile = (event: ChangeEvent<HTMLInputElement>): void => {
    const file = event.target.files?.[0];
    if (file === undefined) return;
    imageToIcon(file).then(onPick, (reason: Error) => setError(`The image cannot be read: ${reason.message}`));
  };

  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent className="nav-icon-dialog">
        <DialogHeader>
          <DialogTitle>Icon for “{label}”</DialogTitle>
          <DialogDescription>Pick one from the set, or use your own emoji, letters or image.</DialogDescription>
        </DialogHeader>
        <div className="nav-icon-grid" role="listbox" aria-label="Icon set">
          {ICON_NAMES.map((name) => (
            <Button
              key={name}
              variant="ghost"
              size="icon"
              role="option"
              aria-selected={item.icon === name}
              className={item.icon === name ? 'nav-icon-option selected' : 'nav-icon-option'}
              aria-label={name}
              onClick={() => onPick(name)}
            >
              <Icon name={name} size={18} />
            </Button>
          ))}
        </div>
        <div className="nav-icon-custom">
          <Field label="Emoji or letters" htmlFor="nav-icon-text" help="The first two characters are used.">
            <div className="nav-icon-row">
              <Input
                id="nav-icon-text"
                value={text}
                placeholder="🔥"
                onChange={(event) => setText(event.target.value)}
              />
              <Button
                variant="secondary"
                disabled={iconGlyphs(text) === ''}
                onClick={() => onPick(`${TEXT_ICON_PREFIX}${iconGlyphs(text)}`)}
              >
                Use
              </Button>
            </div>
          </Field>
          <Field label="Image" error={error} help="Scaled down to a small square and kept in the routes file.">
            <Input type="file" accept="image/*" className="nav-icon-file" onChange={onFile} />
          </Field>
        </div>
        <DialogFooter>
          <Button variant="ghost" onClick={() => onPick(undefined)}>
            <Icon name="x" />
            No icon
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

interface ItemRowProps {
  readonly item: DraftItem;
  readonly groupKey: string;
  readonly groups: readonly DraftGroup[];
  readonly onChange: (item: DraftItem) => void;
  readonly onMove: (groupKey: string) => void;
  readonly onPickIcon: () => void;
}

function ItemRowBody({
  item,
  groupKey,
  groups,
  onChange,
  onMove,
  onPickIcon,
  handle,
}: ItemRowProps & { readonly handle: JSX.Element }): JSX.Element {
  const label = item.title === '' ? item.inheritedTitle : item.title;
  return (
    <>
      {handle}
      <Tooltip content="Change icon" decorative>
        <Button variant="ghost" size="icon" className="nav-edit-icon" aria-label={`Icon of ${label}`} onClick={onPickIcon}>
          <IconValue value={item.icon} label={label} />
        </Button>
      </Tooltip>
      <Input
        className="nav-edit-title"
        aria-label={`Menu title of ${item.inheritedTitle}`}
        value={item.title}
        placeholder={item.inheritedTitle}
        onChange={(event) => onChange({ ...item, title: event.target.value })}
      />
      <Truncate text={item.path} mono className="nav-edit-path" />
      {item.hidden ? <Badge variant="secondary">Hidden</Badge> : null}
      {/* Выбор группы — путь без перетаскивания: с клавиатуры и на сенсорном экране. */}
      <Select value={groupKey} onValueChange={onMove}>
        <SelectTrigger className="nav-edit-group" aria-label={`Group of ${label}`}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {groups.map((group) => (
            <SelectItem key={group.id} value={group.id}>
              {group.title}
            </SelectItem>
          ))}
          <SelectItem value={UNGROUPED}>No group</SelectItem>
        </SelectContent>
      </Select>
      <Tooltip content={item.hidden ? 'Show in the menu' : 'Hide from the menu'} side="left" decorative>
        <Button
          variant="ghost"
          size="icon"
          className="nav-edit-action"
          aria-label={item.hidden ? `Show ${label} in the menu` : `Hide ${label} from the menu`}
          aria-pressed={item.hidden}
          onClick={() => onChange({ ...item, hidden: !item.hidden })}
        >
          <Icon name={item.hidden ? 'eye-off' : 'eye'} size={16} />
        </Button>
      </Tooltip>
    </>
  );
}

function SortableItemRow(props: ItemRowProps): JSX.Element {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id: props.item.id });
  return (
    <li
      ref={setNodeRef}
      className={props.item.hidden ? 'nav-edit-item is-hidden' : 'nav-edit-item'}
      style={{ transform: CSS.Translate.toString(transform), transition, opacity: isDragging ? 0.35 : 1 }}
    >
      <ItemRowBody
        {...props}
        handle={
          <Button
            variant="ghost"
            size="icon"
            className="nav-edit-handle"
            aria-label={`Drag ${props.item.title === '' ? props.item.inheritedTitle : props.item.title} to reorder`}
            {...attributes}
            {...listeners}
          >
            <Icon name="grip-vertical" size={16} />
          </Button>
        }
      />
    </li>
  );
}

function GroupItems({
  groupKey,
  ids,
  children,
}: {
  readonly groupKey: string;
  readonly ids: readonly string[];
  readonly children: ReactNode;
}): JSX.Element {
  // Группа — сама цель сброса: в пустую группу иначе нечем было бы попасть.
  const { setNodeRef, isOver } = useDroppable({ id: `group:${groupKey}` });
  return (
    <SortableContext items={[...ids]} strategy={verticalListSortingStrategy}>
      <ul ref={setNodeRef} className={isOver ? 'nav-edit-items is-over' : 'nav-edit-items'}>
        {ids.length === 0 ? <li className="nav-edit-empty">Drop an item here, or pick this group in an item’s menu.</li> : children}
      </ul>
    </SortableContext>
  );
}

function containerOf(draft: NavDraft, id: string): string | undefined {
  if (id.startsWith('group:')) return id.slice('group:'.length);
  return Object.keys(draft.layout).find((key) => draft.layout[key]?.includes(id));
}

function moveItem(draft: NavDraft, id: string, to: string, index?: number): NavDraft {
  const from = containerOf(draft, id);
  if (from === undefined) return draft;
  const source = (draft.layout[from] ?? []).filter((candidate) => candidate !== id);
  const target = from === to ? source : [...(draft.layout[to] ?? [])];
  target.splice(index ?? target.length, 0, id);
  return { ...draft, layout: { ...draft.layout, [from]: source, [to]: target } };
}

export function Navigation(): JSX.Element {
  const { table, navGroups } = useRoutes();
  const { table: screens } = useScreens();

  const base = useMemo(
    () =>
      draftFromMenu(table, navGroups, (route: RouteDefinition) =>
        route.target.kind === 'screen' ? (screens.get(route.target.id)?.title ?? route.target.id) : route.target.id,
      ),
    [table, navGroups, screens],
  );

  // Черновик заведён только после первой правки: до неё экран показывает
  // действующее меню и следует за ним вживую.
  const [edited, setEdited] = useState<NavDraft | undefined>(undefined);
  const [layer, setLayer] = useState<Layer>('home');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const [confirmReset, setConfirmReset] = useState(false);
  const [dragging, setDragging] = useState<string | undefined>(undefined);
  const [iconFor, setIconFor] = useState<string | undefined>(undefined);
  /** Таблица, с которой ушло сохранение: черновик снимается, когда придёт следующая. */
  const [savedFrom, setSavedFrom] = useState<unknown>(undefined);

  useEffect(() => {
    if (savedFrom !== undefined && savedFrom !== table) {
      setEdited(undefined);
      setSavedFrom(undefined);
    }
  }, [savedFrom, table]);

  const draft = edited ?? base;
  const patch = useMemo(() => navPatch(table, navGroups, draft), [table, navGroups, draft]);
  const dirty = edited !== undefined && !isEmptyPatch(patch);
  const update = (change: (current: NavDraft) => NavDraft): void => setEdited((current) => change(current ?? base));

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const onDragStart = (event: DragStartEvent): void => setDragging(String(event.active.id));

  // Пункт переезжает в чужую группу, едва оказавшись над ней, — так
  // сортировка группы-цели сразу раздвигает строки под него.
  const onDragOver = (event: DragOverEvent): void => {
    if (event.over === null) return;
    const activeId = String(event.active.id);
    const overId = String(event.over.id);
    update((current) => {
      const from = containerOf(current, activeId);
      const to = containerOf(current, overId);
      if (from === undefined || to === undefined || from === to) return current;
      const index = overId.startsWith('group:') ? undefined : current.layout[to]?.indexOf(overId);
      return moveItem(current, activeId, to, index === -1 ? undefined : index);
    });
  };

  const onDragEnd = (event: DragEndEvent): void => {
    setDragging(undefined);
    if (event.over === null) return;
    const activeId = String(event.active.id);
    const overId = String(event.over.id);
    update((current) => {
      const key = containerOf(current, activeId);
      if (key === undefined || key !== containerOf(current, overId) || overId.startsWith('group:')) return current;
      const ids = current.layout[key] ?? [];
      const from = ids.indexOf(activeId);
      const to = ids.indexOf(overId);
      if (from === to) return current;
      return { ...current, layout: { ...current.layout, [key]: arrayMove([...ids], from, to) } };
    });
  };

  const changeItem = (item: DraftItem): void =>
    update((current) => ({ ...current, items: { ...current.items, [item.id]: item } }));

  const addGroup = (): void =>
    update((current) => {
      let n = 1;
      while (current.layout[`new-group-${n}`] !== undefined) n += 1;
      const id = `new-group-${n}`;
      return {
        ...current,
        groups: [...current.groups, { id, title: 'New group', builtin: false, isNew: true }],
        layout: { ...current.layout, [id]: [] },
      };
    });

  const changeGroup = (id: string, title: string): void =>
    update((current) => ({
      ...current,
      groups: current.groups.map((group) => (group.id === id ? { ...group, title } : group)),
    }));

  const shiftGroup = (id: string, by: -1 | 1): void =>
    update((current) => {
      const from = current.groups.findIndex((group) => group.id === id);
      const to = from + by;
      if (from === -1 || to < 0 || to >= current.groups.length) return current;
      return { ...current, groups: arrayMove([...current.groups], from, to) };
    });

  // Удаление группы не удаляет её пункты: они уходят в «без группы».
  const removeGroup = (id: string): void =>
    update((current) => {
      const { [id]: orphans = [], ...layout } = current.layout;
      return {
        ...current,
        groups: current.groups.filter((group) => group.id !== id),
        layout: { ...layout, [UNGROUPED]: [...(layout[UNGROUPED] ?? []), ...orphans] },
      };
    });

  const run = (action: () => Promise<void>, done: string, failed: string): void => {
    setBusy(true);
    setError(undefined);
    action()
      .then(() => toast({ title: done, description: `Written to ${LAYER_FILE[layer]}.`, variant: 'success' }))
      .catch((reason: Error) => {
        setError(reason.message);
        toast({ title: failed, description: reason.message, variant: 'error' });
      })
      .finally(() => setBusy(false));
  };

  const save = (): void =>
    run(
      async () => {
        await post('/api/nav', { layer, patch });
        setSavedFrom(table);
      },
      'Menu saved',
      'Could not save the menu',
    );

  const reset = (): void =>
    run(
      async () => {
        await post('/api/nav/reset', { layer });
        setConfirmReset(false);
        setEdited(undefined);
      },
      'Menu settings reset',
      'Could not reset the menu',
    );

  const renderItems = (key: string): JSX.Element => {
    const ids = draft.layout[key] ?? [];
    return (
      <GroupItems groupKey={key} ids={ids}>
        {ids.map((id) => {
          const item = draft.items[id];
          if (item === undefined) return null;
          return (
            <SortableItemRow
              key={id}
              item={item}
              groupKey={key}
              groups={draft.groups}
              onChange={changeItem}
              onMove={(to) => update((current) => moveItem(current, id, to))}
              onPickIcon={() => setIconFor(id)}
            />
          );
        })}
      </GroupItems>
    );
  };

  const draggedItem = dragging === undefined ? undefined : draft.items[dragging];
  const iconItem = iconFor === undefined ? undefined : draft.items[iconFor];

  return (
    <Page width="narrow" className="nav-edit">
      <PageHeader
        title={PAGE_TITLE}
        description={PAGE_DESCRIPTION}
        actions={
          <>
            <Button variant="ghost" disabled={busy} onClick={() => setConfirmReset(true)}>
              <Icon name="rotate-ccw" />
              Reset layer
            </Button>
            <Button variant="secondary" onClick={addGroup}>
              <Icon name="plus" />
              New group
            </Button>
          </>
        }
      />

      <div className="nav-edit-layer">
        <Field
          label="Save to"
          htmlFor="nav-edit-layer"
          help="Home applies to every project on this machine; Project is committed with the repository."
        >
          <Select value={layer} onValueChange={(value) => setLayer(value as Layer)}>
            <SelectTrigger id="nav-edit-layer">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="home">Home — {LAYER_FILE.home}</SelectItem>
              <SelectItem value="project">Project — {LAYER_FILE.project}</SelectItem>
            </SelectContent>
          </Select>
        </Field>
      </div>

      <DndContext
        sensors={sensors}
        collisionDetection={closestCorners}
        onDragStart={onDragStart}
        onDragOver={onDragOver}
        onDragEnd={onDragEnd}
        onDragCancel={() => setDragging(undefined)}
      >
        <div className="nav-edit-groups">
          {draft.groups.map((group, index) => (
            <section className="nav-edit-group-card" key={group.id} aria-label={`Group ${group.title}`}>
              <header className="nav-edit-group-head">
                <Input
                  className="nav-edit-group-title"
                  aria-label={`Name of group ${group.title}`}
                  value={group.title}
                  onChange={(event) => changeGroup(group.id, event.target.value)}
                />
                {group.isNew ? <Badge variant="secondary">New</Badge> : null}
                <span className="nav-edit-group-actions">
                  <Tooltip content="Move group up" decorative>
                    <Button
                      variant="ghost"
                      size="icon"
                      aria-label={`Move group ${group.title} up`}
                      disabled={index === 0}
                      onClick={() => shiftGroup(group.id, -1)}
                    >
                      <Icon name="chevron-up" size={16} />
                    </Button>
                  </Tooltip>
                  <Tooltip content="Move group down" side="left" decorative>
                    <Button
                      variant="ghost"
                      size="icon"
                      aria-label={`Move group ${group.title} down`}
                      disabled={index === draft.groups.length - 1}
                      onClick={() => shiftGroup(group.id, 1)}
                    >
                      <Icon name="chevron-down" size={16} />
                    </Button>
                  </Tooltip>
                  {group.builtin ? null : (
                    <Tooltip content="Delete group; its items move to “No group”" side="left" decorative>
                      <Button
                        variant="ghost"
                        size="icon"
                        aria-label={`Delete group ${group.title}; its items move to No group`}
                        onClick={() => removeGroup(group.id)}
                      >
                        <Icon name="trash-2" size={16} />
                      </Button>
                    </Tooltip>
                  )}
                </span>
              </header>
              {renderItems(group.id)}
            </section>
          ))}

          <section className="nav-edit-group-card" aria-label="Items without a group">
            <header className="nav-edit-group-head">
              <span className="nav-edit-group-static">No group</span>
              <span className="nav-edit-group-note">Shown after the groups, without a heading</span>
            </header>
            {renderItems(UNGROUPED)}
          </section>
        </div>
        <DragOverlay>
          {draggedItem === undefined ? null : (
            <div className="nav-edit-item nav-edit-overlay">
              <Icon name="grip-vertical" size={16} />
              <IconValue value={draggedItem.icon} label={draggedItem.inheritedTitle} />
              <span>{draggedItem.title === '' ? draggedItem.inheritedTitle : draggedItem.title}</span>
            </div>
          )}
        </DragOverlay>
      </DndContext>

      {error === undefined ? null : (
        <Alert variant="destructive" className="nav-edit-error">
          {error}
        </Alert>
      )}

      <SaveBar
        dirty={dirty}
        busy={busy}
        onSave={save}
        onDiscard={() => setEdited(undefined)}
        saveLabel="Save menu"
        note={
          <>
            Changes are written to <code>{LAYER_FILE[layer]}</code>
          </>
        }
      />

      <ConfirmDialog
        open={confirmReset}
        onOpenChange={setConfirmReset}
        title="Reset menu settings?"
        description={`Removes every menu title, order, group, icon and hidden mark from ${LAYER_FILE[layer]}. Paths and targets stay; the menu returns to what lower layers declare.`}
        confirmLabel="Reset layer"
        variant="danger"
        busy={busy}
        onConfirm={reset}
      />

      {iconItem === undefined ? null : (
        <IconPicker
          item={iconItem}
          onClose={() => setIconFor(undefined)}
          onPick={(icon) => {
            changeItem({ ...iconItem, icon });
            setIconFor(undefined);
          }}
        />
      )}
    </Page>
  );
}
