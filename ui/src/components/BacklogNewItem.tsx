import { useEffect, useState, type JSX } from 'react';

import { BacklogItemError, createBacklogItem } from '../api';
import {
  Alert,
  AlertDescription,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Field,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  StatusBadge,
  Textarea,
  toast,
  type StatusKind,
} from '@burnex/ui';

/**
 * Статус пункта очереди бейджем состояния: слова очереди («To do»,
 * «Postponed») точнее общих слов состояния, а значок и цвет — те же, что у
 * прогонов. Незнакомый статус проекта — нейтральным бейджем со своим словом.
 */
const BACKLOG_STATUS: Readonly<Record<string, { readonly kind: StatusKind; readonly label: string }>> = {
  todo: { kind: 'queued', label: 'To do' },
  in_progress: { kind: 'running', label: 'In progress' },
  done: { kind: 'success', label: 'Done' },
  failed: { kind: 'failed', label: 'Failed' },
  postponed: { kind: 'skipped', label: 'Postponed' },
};

export function backlogStatusLabel(status: string): string {
  return BACKLOG_STATUS[status]?.label ?? status;
}

export function BacklogStatusBadge({ status, size }: { readonly status: string; readonly size?: 'default' | 'sm' }): JSX.Element {
  const known = BACKLOG_STATUS[status];
  return (
    <StatusBadge
      {...(known === undefined ? { kind: 'unknown' as const, label: status } : { kind: known.kind, label: known.label })}
      {...(size === undefined ? {} : { size })}
    />
  );
}

/**
 * Слаг из заголовка: латиница и цифры, слова через дефис, не длиннее пяти
 * слов — так же, как слаги пишут руками (`add-login-page`). Заголовок без
 * латиницы даёт пустой слаг: придумывать транслитерацию за человека незачем,
 * поле остаётся ему.
 */
export function slugFromTitle(title: string): string {
  return title
    .toLowerCase()
    .replace(/[^a-z0-9]+/gu, ' ')
    .trim()
    .split(' ')
    .filter((word) => word !== '')
    .slice(0, 5)
    .join('-');
}

const SLUG = /^[a-z0-9]+(?:-[a-z0-9]+)*$/u;

export interface NewItemDraft {
  title: string;
  slug: string;
  why: string;
  done_when: string;
  group: string;
  track: string;
  status: 'todo' | 'postponed';
}

const EMPTY: NewItemDraft = { title: '', slug: '', why: '', done_when: '', group: '', track: '', status: 'todo' };

/** Отказы проверки до отправки — по полю; пустой объект — форма годна. */
export function draftErrors(draft: NewItemDraft): Partial<Record<keyof NewItemDraft, string>> {
  const errors: Partial<Record<keyof NewItemDraft, string>> = {};
  if (draft.title.trim() === '') errors.title = 'Give the item a title.';
  if (draft.slug.trim() === '') errors.slug = 'A slug is required.';
  else if (!SLUG.test(draft.slug.trim())) errors.slug = 'Use lowercase latin letters, digits and dashes: add-login-page.';
  if (draft.why.trim() === '') errors.why = 'Say why the item is needed.';
  if (draft.done_when.trim() === '') errors.done_when = 'Say how to tell it is done.';
  if (draft.track.trim() !== '' && !SLUG.test(draft.track.trim())) errors.track = 'A track is one word: express.';
  return errors;
}

const oneLine = (value: string): string => value.replace(/\s+/gu, ' ').trim();

/**
 * Диалог «New item»: пункт дописывается в конец `backlog.md` проекта тем же
 * путём, что `burnex backlog add` (`POST /api/backlog/items`). Слаг выводится
 * из заголовка, пока человек не поправил его сам. Отказ демона, названный по
 * полю (занятый слаг), встаёт у поля; прочие — полосой над кнопками.
 */
export function NewItemDialog({
  open,
  projects,
  defaultProject,
  onClose,
}: {
  readonly open: boolean;
  /** Проекты, в очередь которых можно завести пункт: ключ и короткое имя. */
  readonly projects: readonly { readonly key: string; readonly name: string }[];
  /** Проект, выбранный на экране: отбор «Backlog» либо проект доски. */
  readonly defaultProject: string | undefined;
  readonly onClose: () => void;
}): JSX.Element {
  const [draft, setDraft] = useState<NewItemDraft>(EMPTY);
  const [projectKey, setProjectKey] = useState<string | undefined>(defaultProject);
  const projectName = projects.find((entry) => entry.key === projectKey)?.name;
  const [slugEdited, setSlugEdited] = useState(false);
  const [submitted, setSubmitted] = useState(false);
  const [serverError, setServerError] = useState<{ readonly field: string | undefined; readonly message: string } | undefined>(undefined);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!open) return;
    setProjectKey(defaultProject ?? projects[0]?.key);
    setDraft(EMPTY);
    setSlugEdited(false);
    setSubmitted(false);
    setServerError(undefined);
  }, [open]);

  const set = (name: keyof NewItemDraft, value: string): void => {
    setDraft((current) => {
      const next = { ...current, [name]: value } as NewItemDraft;
      if (name === 'title' && !slugEdited) next.slug = slugFromTitle(value);
      return next;
    });
    if (name === 'slug') setSlugEdited(true);
    if (serverError?.field === name) setServerError(undefined);
  };

  const errors = submitted ? draftErrors(draft) : {};
  const errorOf = (name: keyof NewItemDraft): string | undefined =>
    errors[name] ?? (serverError?.field === name ? serverError.message : undefined);

  const submit = async (): Promise<void> => {
    setSubmitted(true);
    if (projectKey === undefined || Object.keys(draftErrors(draft)).length > 0) return;
    setBusy(true);
    setServerError(undefined);
    try {
      const slug = draft.slug.trim();
      await createBacklogItem({
        project: projectKey,
        slug,
        status: draft.status,
        fields: {
          title: oneLine(draft.title),
          why: oneLine(draft.why),
          done_when: oneLine(draft.done_when),
          ...(draft.group.trim() === '' ? {} : { group: draft.group.trim() }),
          ...(draft.track.trim() === '' ? {} : { track: draft.track.trim() }),
        },
      });
      toast({ title: 'Item added', description: `${slug} is at the end of the queue.`, variant: 'success' });
      onClose();
    } catch (cause) {
      const field = cause instanceof BacklogItemError ? cause.field : undefined;
      setServerError({ field, message: (cause as Error).message });
    } finally {
      setBusy(false);
    }
  };

  const generalError = serverError !== undefined && serverError.field === undefined ? serverError.message : undefined;

  return (
    <Dialog open={open} onOpenChange={(next) => (next || busy ? undefined : onClose())}>
      <DialogContent className="backlog-new-item">
        <DialogHeader>
          <DialogTitle>New item</DialogTitle>
          <DialogDescription>
            Added to the end of <span className="mono">backlog.md</span>
            {projectName === undefined ? null : <> in {projectName}</>}.
          </DialogDescription>
        </DialogHeader>
        <form
          className="backlog-new-item-form"
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          {projects.length > 1 ? (
            <Field label="Project" htmlFor="backlog-new-item-project">
              <Select value={projectKey ?? ''} onValueChange={setProjectKey}>
                <SelectTrigger id="backlog-new-item-project">
                  <SelectValue placeholder="Choose a project" />
                </SelectTrigger>
                <SelectContent>
                  {projects.map((entry) => (
                    <SelectItem key={entry.key} value={entry.key}>
                      {entry.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
          ) : null}
          <Field label="Title" required error={errorOf('title')}>
            <Input value={draft.title} autoFocus onChange={(event) => set('title', event.target.value)} />
          </Field>
          <Field label="Slug" required error={errorOf('slug')} help="The item’s name in the file and in commands.">
            <Input className="mono" value={draft.slug} onChange={(event) => set('slug', event.target.value)} />
          </Field>
          <Field label="Why" required error={errorOf('why')}>
            <Textarea rows={3} value={draft.why} onChange={(event) => set('why', event.target.value)} />
          </Field>
          <Field label="Done when" required error={errorOf('done_when')}>
            <Textarea rows={3} value={draft.done_when} onChange={(event) => set('done_when', event.target.value)} />
          </Field>
          <div className="backlog-new-item-row">
            <Field label="Group" help="Items of one group are not picked in parallel." error={errorOf('group')}>
              <Input value={draft.group} onChange={(event) => set('group', event.target.value)} />
            </Field>
            <Field label="Track" help="A weight label, e.g. express." error={errorOf('track')}>
              <Input value={draft.track} onChange={(event) => set('track', event.target.value)} />
            </Field>
          </div>
          <Field label="Status" htmlFor="backlog-new-item-status">
            <Select value={draft.status} onValueChange={(value) => set('status', value)}>
              <SelectTrigger id="backlog-new-item-status">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="todo">To do</SelectItem>
                <SelectItem value="postponed">Postponed</SelectItem>
              </SelectContent>
            </Select>
          </Field>
          {generalError === undefined ? null : (
            <Alert variant="destructive">
              <AlertDescription>{generalError}</AlertDescription>
            </Alert>
          )}
          <DialogFooter>
            <Button variant="secondary" disabled={busy} onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" variant="primary" disabled={busy || projectKey === undefined}>
              {busy ? 'Adding…' : 'Add item'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
