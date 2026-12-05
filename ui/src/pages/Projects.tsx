import { useState, type FormEvent, type JSX } from 'react';

import { addProjectPath, fetchProjects, pickProject, removeProject, type ProjectsOverview, type ProjectView } from '../api';
import {
  Badge,
  Button,
  ConfirmDialog,
  EmptyState,
  ErrorState,
  Icon,
  Input,
  LoadingState,
  Page,
  PageHeader,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tooltip,
  Truncate,
  toast,
} from '@burnex/ui';
import { RelativeTime } from '../components/RelativeTime';
import { useResource } from '../useResource';
import './projects.css';

/**
 * Экран «Projects»: реестр проектов, которые пользователь добавил сам, и
 * проекты, известные по прогонам. Пока реестр не заведён, остальные экраны
 * показывают все проекты с прогонами — экран показывает их же и даёт
 * закрепить нужные; после первого добавленного прочие известные остаются
 * тихим списком с «Add». Добавить можно выбором папки (диалог демона) или
 * вставленным путём — проверяет демон.
 */

const PAGE_TITLE = 'Projects';
const PAGE_DESCRIPTION = 'Which projects the dashboard shows: their pipelines, runs and settings.';

/** Последняя папка пути — имя проекта, каким его называют остальные экраны. */
export function projectFolder(path: string): string {
  const parts = path.split(/[\\/]+/).filter((part) => part.length > 0);
  return parts.at(-1) ?? path;
}

/**
 * Момент начала прогона из его идентификатора (`2026-12-04T21-53-23Z-066136`)
 * — ISO-строкой, чтобы показать «2h ago»; незнакомый вид — `undefined`.
 */
export function runIdStartedAt(runId: string | undefined): string | undefined {
  const match = runId?.match(/^(\d{4}-\d{2}-\d{2})T(\d{2})-(\d{2})-(\d{2})(?:\.\d+)?Z/);
  return match === null || match === undefined ? undefined : `${match[1]}T${match[2]}:${match[3]}:${match[4]}Z`;
}

/** Действие строки: снять добавленный проект либо добавить известный. */
type RowAction = { readonly kind: 'remove'; readonly run: () => void } | { readonly kind: 'add'; readonly run: () => void };

function ProjectRow({ project, busy, action }: { readonly project: ProjectView; readonly busy: boolean; readonly action: RowAction }): JSX.Element {
  const name = projectFolder(project.path);
  return (
    <TableRow>
      <TableCell className="projects-name-cell">
        <div className="projects-name">
          {name}
          {project.exists ? null : <Badge variant="destructive">Folder missing</Badge>}
        </div>
        <Truncate text={project.path} mono className="projects-path" />
      </TableCell>
      <TableCell numeric data-label="Runs">
        {project.runs}
      </TableCell>
      <TableCell data-label="Latest run">
        <RelativeTime value={runIdStartedAt(project.latestRun)} />
      </TableCell>
      <TableCell className="projects-action">
        {action.kind === 'remove' ? (
          <Tooltip content={`Remove ${name} from the dashboard`} decorative>
            <Button variant="ghost" size="icon" aria-label={`Remove ${name}`} disabled={busy} onClick={action.run}>
              <Icon name="trash-2" />
            </Button>
          </Tooltip>
        ) : (
          <Button variant="ghost" size="sm" aria-label={`Add ${name}`} disabled={busy || !project.exists} onClick={action.run}>
            <Icon name="plus" />
            Add
          </Button>
        )}
      </TableCell>
    </TableRow>
  );
}

export function ProjectTable({
  projects,
  busy,
  onRemove,
  onAdd,
}: {
  readonly projects: readonly ProjectView[];
  readonly busy: boolean;
  /** Добавленные: в строке — снятие. */
  readonly onRemove?: (project: ProjectView) => void;
  /** Известные: в строке — добавление. */
  readonly onAdd?: (project: ProjectView) => void;
}): JSX.Element {
  return (
    <Table sticky stack className="projects-table">
      <TableHeader>
        <TableRow>
          <TableHead>Project</TableHead>
          <TableHead numeric>Runs</TableHead>
          <TableHead>Latest run</TableHead>
          <TableHead>
            <span className="sr-only">Actions</span>
          </TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {projects.map((project) => (
          <ProjectRow
            key={project.key}
            project={project}
            busy={busy}
            action={
              onAdd !== undefined
                ? { kind: 'add', run: () => onAdd(project) }
                : { kind: 'remove', run: () => onRemove?.(project) }
            }
          />
        ))}
      </TableBody>
    </Table>
  );
}

/**
 * Добавить проект путём: вставленный или набранный абсолютный путь. Проверяет
 * демон (папка существует, путь абсолютный) — отказ называется у поля.
 */
export function AddByPath({
  busy,
  onAdd,
}: {
  readonly busy: boolean;
  readonly onAdd: (path: string) => Promise<string | undefined>;
}): JSX.Element {
  const [path, setPath] = useState('');
  const [error, setError] = useState<string | undefined>(undefined);
  const submit = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const value = path.trim();
    if (value === '') return;
    setError(undefined);
    void onAdd(value).then((failure) => {
      if (failure === undefined) setPath('');
      else setError(failure);
    });
  };
  return (
    <form className="projects-add" onSubmit={submit}>
      <label className="sr-only" htmlFor="projects-add-path">
        Project folder path
      </label>
      <Input
        id="projects-add-path"
        className="mono"
        placeholder="/path/to/your/project"
        autoComplete="off"
        spellCheck={false}
        value={path}
        aria-invalid={error === undefined ? undefined : true}
        aria-describedby={error === undefined ? undefined : 'projects-add-error'}
        onChange={(event) => {
          setPath(event.target.value);
          setError(undefined);
        }}
      />
      <Button type="submit" variant="secondary" disabled={busy || path.trim() === ''}>
        Add path
      </Button>
      {error === undefined ? null : (
        <p id="projects-add-error" className="projects-add-error" role="alert">
          {error}
        </p>
      )}
    </form>
  );
}

/** Тело экрана по состоянию реестра — отдельно от запросов, чтобы проверяться статическим рендером. */
export function ProjectsBody({
  overview,
  busy,
  onPick,
  onAddKnown,
  onRemove,
}: {
  readonly overview: ProjectsOverview;
  readonly busy: boolean;
  readonly onPick: () => void;
  readonly onAddKnown: (project: ProjectView) => void;
  readonly onRemove: (project: ProjectView) => void;
}): JSX.Element {
  const known = overview.known ?? [];
  if (overview.projects.length === 0 && known.length === 0) {
    return (
      <EmptyState
        icon="folder-git-2"
        title="No projects yet"
        description={
          <>
            Add a project folder to see its pipelines, runs and settings here. Running <code>burnex run</code> in a
            folder also makes it appear.
          </>
        }
        action={
          <Button variant="primary" disabled={busy} onClick={onPick}>
            <Icon name="folder-plus" />
            Choose folder…
          </Button>
        }
      />
    );
  }

  // Реестр не заведён: остальные экраны показывают все проекты с прогонами —
  // экран говорит это прямо и даёт закрепить нужные.
  if (!overview.registered) {
    return (
      <section className="projects-section" aria-labelledby="projects-watched">
        <h2 id="projects-watched" className="projects-section-title">
          Projects with runs
        </h2>
        <p className="projects-section-note">
          Every screen shows these until you add a project. Once you add one, only added projects are shown.
        </p>
        <ProjectTable projects={known} busy={busy} onAdd={onAddKnown} />
      </section>
    );
  }

  return (
    <>
      {overview.projects.length === 0 ? (
        <EmptyState size="compact" title="No added projects" description="Add one below or choose a folder." />
      ) : (
        <ProjectTable projects={overview.projects} busy={busy} onRemove={onRemove} />
      )}
      {known.length === 0 ? null : (
        <section className="projects-section projects-section--quiet" aria-labelledby="projects-known">
          <h2 id="projects-known" className="projects-section-title">
            Other projects with runs
          </h2>
          <p className="projects-section-note">Not shown on other screens until you add them.</p>
          <ProjectTable projects={known} busy={busy} onAdd={onAddKnown} />
        </section>
      )}
    </>
  );
}

export function Projects(): JSX.Element {
  const resource = useResource(fetchProjects);
  const [busy, setBusy] = useState(false);
  const [removing, setRemoving] = useState<ProjectView | undefined>(undefined);

  const added = (next: ProjectsOverview, before: number): void => {
    resource.replace(next);
    if (next.projects.length > before) toast({ title: 'Project added', variant: 'success' });
  };

  // Диалог выбора папки открывает демон на этой же машине: странице браузер
  // пути выбранной папки не отдаёт.
  const pick = (): void => {
    setBusy(true);
    const before = resource.data?.projects.length ?? 0;
    pickProject()
      .then((next) => added(next, before))
      .catch((failure: Error) => toast({ title: 'Could not add the project', description: failure.message, variant: 'error' }))
      .finally(() => setBusy(false));
  };

  /** Путём — набранным или известным; отказ демона возвращается полю, а не всплывает. */
  const addPath = (path: string): Promise<string | undefined> => {
    setBusy(true);
    const before = resource.data?.projects.length ?? 0;
    return addProjectPath(path)
      .then((next) => {
        added(next, before);
        return undefined;
      })
      .catch((failure: Error) => failure.message)
      .finally(() => setBusy(false));
  };

  const addKnown = (project: ProjectView): void => {
    void addPath(project.path).then((failure) => {
      if (failure !== undefined) toast({ title: 'Could not add the project', description: failure, variant: 'error' });
    });
  };

  const confirmRemove = (): void => {
    if (removing === undefined) return;
    const project = removing;
    setBusy(true);
    removeProject(project.key)
      .then((next) => {
        resource.replace(next);
        setRemoving(undefined);
        toast({ title: `Removed ${projectFolder(project.path)}`, description: 'Its files and runs are untouched.', variant: 'success' });
      })
      .catch((failure: Error) => toast({ title: 'Could not remove the project', description: failure.message, variant: 'error' }))
      .finally(() => setBusy(false));
  };

  const actions = (
    <Button variant="primary" disabled={busy} onClick={pick}>
      <Icon name="folder-plus" />
      Choose folder…
    </Button>
  );

  return (
    <Page>
      <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} actions={resource.data === undefined ? undefined : actions} />
      {resource.data !== undefined ? (
        <>
          <AddByPath busy={busy} onAdd={addPath} />
          <ProjectsBody overview={resource.data} busy={busy} onPick={pick} onAddKnown={addKnown} onRemove={setRemoving} />
        </>
      ) : resource.error !== undefined ? (
        <ErrorState title="Couldn't load projects" description={resource.error} onRetry={resource.reload} retrying={resource.reloading} />
      ) : (
        <LoadingState label="Loading projects…" />
      )}
      <ConfirmDialog
        open={removing !== undefined}
        onOpenChange={(open) => (open ? undefined : setRemoving(undefined))}
        title={`Remove ${removing === undefined ? 'project' : projectFolder(removing.path)}?`}
        description="The dashboard stops showing this project. Its folder, pipelines and runs stay on disk; add it again any time."
        confirmLabel="Remove"
        variant="danger"
        busy={busy}
        onConfirm={confirmRemove}
      />
    </Page>
  );
}
