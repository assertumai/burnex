import { useCallback, useEffect, useMemo, useState, type FormEvent, type JSX } from 'react';

import { Alert, AlertDescription, AlertTitle, Button, Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, EmptyState, Icon, Input, PageHeader } from '@burnex/ui';
import type { RouteTarget } from '../../../src/parts/ui/routes.ts';
import { declaration } from '../../../src/parts/ui/screens/canvas/declaration.ts';
import { createBoard, deleteBoard, fetchBoards, renameBoard, type Address, type BoardListing, type CanvasProject } from '../canvas/api';
import { Board } from '../canvas/Board';
import { hrefForTarget } from '../router';
import { TargetLink } from '../routeLink';
import '../canvas/canvas.css';

/**
 * Экран «Canvas»: доски проектов, а по адресу `/canvas/<проект>/<доска>` — одна
 * доска на весь экран.
 */

export const CANVAS_TARGET: RouteTarget = { kind: 'screen', id: declaration.id };
const DESCRIPTION = 'Infinite boards you and your agents edit together. Files live in the project, under .burnex/canvas.';
/** Список не в потоке событий: доски заводят редко, и хватает неспешного опроса. */
const REFRESH_MS = 3000;

type Navigate = (href: string) => void;

export function ProjectBoards({
  project,
  navigate,
  onCreate,
  onRename,
  onDelete,
}: {
  readonly project: CanvasProject;
  readonly navigate: Navigate;
  readonly onCreate: (title: string) => void;
  readonly onRename: (board: BoardListing) => void;
  readonly onDelete: (board: BoardListing) => void;
}): JSX.Element {
  const [title, setTitle] = useState('');
  const submit = (event: FormEvent): void => {
    event.preventDefault();
    onCreate(title.trim());
    setTitle('');
  };
  return (
    <section>
      <h2 className="project">{project.path}</h2>
      {project.boards.length === 0 ? null : (
        <div className="cv-boards">
          {project.boards.map((board) => (
            <div key={board.board} className="cv-board-card">
              <TargetLink target={CANVAS_TARGET} params={{ projectKey: project.key, board: board.board }} navigate={navigate}>{board.title}</TargetLink>
              {board.error === undefined ? (
                <span className="small dim">{board.objects === 1 ? '1 object' : `${board.objects ?? 0} objects`}{board.changed_ms == null ? '' : ` · ${new Date(board.changed_ms).toLocaleString()}`}</span>
              ) : (
                <span className="small" role="alert">{board.error}</span>
              )}
              <span className="mono small dim">{board.board}</span>
              <div className="cv-board-actions">
                {board.error === undefined ? <Button variant="outline" size="sm" onClick={() => onRename(board)}>Rename</Button> : null}
                <Button variant="outline" size="sm" onClick={() => onDelete(board)}>Delete</Button>
              </div>
            </div>
          ))}
        </div>
      )}
      <form className="cv-new" onSubmit={submit}>
        <Input aria-label="New canvas title" placeholder="New canvas" maxLength={200} value={title} onChange={(event) => setTitle(event.target.value)} />
        <Button type="submit" disabled={title.trim() === ''}>Create</Button>
      </form>
    </section>
  );
}

type Asked = { readonly kind: 'rename' | 'delete'; readonly address: Address; readonly listing: BoardListing };

function Boards({ navigate }: { readonly navigate: Navigate }): JSX.Element {
  const [projects, setProjects] = useState<readonly CanvasProject[] | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [asked, setAsked] = useState<Asked | undefined>(undefined);
  const [title, setTitle] = useState('');

  const load = useCallback(async (): Promise<void> => {
    try {
      setProjects(await fetchBoards());
      setError(undefined);
    } catch (failure) {
      setError((failure as Error).message);
    }
  }, []);
  useEffect(() => {
    void load();
    const timer = setInterval(() => {
      if (!document.hidden) void load();
    }, REFRESH_MS);
    return () => clearInterval(timer);
  }, [load]);

  const act = async (work: () => Promise<void>): Promise<void> => {
    try {
      await work();
      await load();
    } catch (failure) {
      setError((failure as Error).message);
    }
  };
  const create = (project: string, name: string): Promise<void> =>
    act(async () => {
      const { board } = await createBoard(project, name);
      const href = hrefForTarget(CANVAS_TARGET, { projectKey: project, board });
      if (href !== undefined) navigate(href);
    });
  const confirm = (): void => {
    if (asked === undefined) return;
    setAsked(undefined);
    void act(() => (asked.kind === 'delete' ? deleteBoard(asked.address) : renameBoard(asked.address, title.trim())));
  };

  return (
    <>
      <PageHeader title="Canvas" description={DESCRIPTION} />
      {error === undefined ? null : (
        <Alert variant="destructive">
          <AlertTitle>Canvases are not available</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      {projects?.length === 0 ? <EmptyState title="No projects" description="Add a project on the Projects screen, or start the dashboard from a project folder." /> : null}
      {projects?.map((project) => (
        <ProjectBoards
          key={project.key}
          project={project}
          navigate={navigate}
          onCreate={(name) => void create(project.key, name)}
          onRename={(listing) => {
            setTitle(listing.title);
            setAsked({ kind: 'rename', address: { project: project.key, board: listing.board }, listing });
          }}
          onDelete={(listing) => setAsked({ kind: 'delete', address: { project: project.key, board: listing.board }, listing })}
        />
      ))}
      <Dialog open={asked !== undefined} onOpenChange={(open) => (open ? undefined : setAsked(undefined))}>
        <DialogContent>
          <form
            onSubmit={(event) => {
              event.preventDefault();
              confirm();
            }}
          >
            <DialogHeader>
              <DialogTitle>{asked?.kind === 'delete' ? `Delete “${asked.listing.title}”?` : 'Rename canvas'}</DialogTitle>
              <DialogDescription>
                {asked?.kind === 'delete' ? 'The board file and its images are deleted from the project. This cannot be undone from here.' : 'The folder name stays the same, so links and agent commands keep working.'}
              </DialogDescription>
            </DialogHeader>
            {asked?.kind === 'rename' ? <Input autoFocus aria-label="Title" maxLength={200} value={title} onChange={(event) => setTitle(event.target.value)} /> : null}
            <DialogFooter>
              <Button variant="outline" onClick={() => setAsked(undefined)} type="button">Cancel</Button>
              <Button variant={asked?.kind === 'delete' ? 'destructive' : 'default'} type="submit" disabled={asked?.kind === 'rename' && title.trim() === ''}>{asked?.kind === 'delete' ? 'Delete' : 'Rename'}</Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </>
  );
}

function OneBoard({ project, board, navigate }: Address & { readonly navigate: Navigate }): JSX.Element {
  const address = useMemo(() => ({ project, board }), [project, board]);
  return <Board address={address} back={<TargetLink target={CANVAS_TARGET} navigate={navigate} className="cv-tool"><Icon name="arrow-left" />&nbsp;Canvases</TargetLink>} />;
}

export function Canvas({ params, navigate }: { readonly params: Readonly<Record<string, string>>; readonly navigate: Navigate }): JSX.Element {
  const { projectKey, board } = params;
  if (projectKey === undefined || board === undefined) return <Boards navigate={navigate} />;
  return <OneBoard key={`${projectKey}/${board}`} project={projectKey} board={board} navigate={navigate} />;
}
