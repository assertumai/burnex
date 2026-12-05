import { useMemo, useState, type JSX } from 'react';

import type { BacklogFailure, BacklogItemView, BacklogLockView, BacklogOverview } from '../api';
import { BacklogLockNotice } from '../components/BacklogLockNotice';
import { BacklogOwner } from '../components/BacklogOwner';
import { BacklogStatusBadge, NewItemDialog, backlogStatusLabel } from '../components/BacklogNewItem';
import { RelativeTime } from '../components/RelativeTime';
import {
  viewBacklog,
  DEFAULT_ORDER,
  EMPTY_BACKLOG_FILTERS,
  type BacklogFilters,
  type BacklogOrderDirection,
  type BacklogSectionView,
} from '../../../src/parts/ui/backlogView';
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Button,
  EmptyState,
  Icon,
  LoadingState,
  Page,
  PageHeader,
  Section,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Truncate,
} from '@burnex/ui';
import './backlog.css';

/**
 * Экран очереди улучшений: раздел на проект, внутри — пункты в порядке
 * файла, с полосой фильтров по статусу и проекту и выбираемым направлением
 * планового порядка (design.md изменения ui-backlog-filters-sort). Данные
 * приходят живым потоком (`live.ts`, событие `backlog`) — отдельного запроса
 * экран не делает: первый кадр потока и есть первая загрузка.
 *
 * Отбор, нумерация и порядок считает чистый модуль `src/parts/ui/backlogView.ts` —
 * здесь только состояние экрана (что выбрано) и отрисовка, тем же разделением,
 * что у списка прогонов (`Runs.tsx`).
 */

/**
 * Значение «все» у меню Radix: пустая строка там запрещена (она значит
 * «ничего не выбрано»), поэтому «все статусы» и «все проекты» несут своё
 * служебное значение, которое обратно превращается в снятый фильтр.
 */
const ALL = '__all__';

/** Блокировка раздела, которого в кадре нет: нечего предупреждать. */
const FREE: BacklogLockView = { state: 'free' };

/** Последний сегмент пути проекта — короткое имя для меню и заголовка; полный путь остаётся подсказкой. */
export function projectName(path: string): string {
  const segments = path.split('/').filter((segment) => segment !== '');
  return segments[segments.length - 1] ?? path;
}

/**
 * Отказы разбора раздела — по одному на не разобравшийся файл: текст, файл и
 * место, тем же приёмом, каким показана карточка неразбираемого пайплайна
 * (`src/parts/ui/pipelines.ts`, `PipelineError`). Подсказки в этом составе нет: ядро
 * очереди её не заполняет (`src/parts/ui/backlog.ts`).
 */
function BacklogFailures({ failures }: { readonly failures: readonly BacklogFailure[] }): JSX.Element {
  return (
    <>
      {failures.map((failure) => (
        <Alert variant="destructive" key={failure.sourceFile}>
          <AlertTitle>{failure.sourceFile} does not parse</AlertTitle>
          <AlertDescription>
            {failure.error}
            {failure.errorAt === undefined ? null : (
              <>
                {' · at '}
                <span className="mono">{failure.errorAt}</span>
              </>
            )}
          </AlertDescription>
        </Alert>
      ))}
    </>
  );
}

/**
 * Заголовок и слаг — первая ячейка; `why` и `done_when` — сворачиваемая
 * подробность под заголовком: абзацы текста, которые список из многих пунктов
 * сделали бы нечитаемым, будь они колонкой (design.md изменения
 * ui-backlog-view, Решение 3).
 */
function TitleCell({ item }: { readonly item: BacklogItemView }): JSX.Element {
  return (
    <details className="backlog-title">
      <summary>
        <Icon name="chevron-right" size={14} className="backlog-chevron" />
        <span className="backlog-title-text">{item.title}</span>
      </summary>
      <dl className="backlog-title-body">
        <dt>Why</dt>
        <dd>{item.why}</dd>
        <dt>Done when</dt>
        <dd>{item.doneWhen}</dd>
      </dl>
    </details>
  );
}

/** Момент взятия и владелец у идущего пункта, причина отказа у отказавшего — остальным сказать нечего. */
function OutcomeCell({
  item,
  projectKey,
  navigate,
}: {
  readonly item: BacklogItemView;
  readonly projectKey: string;
  readonly navigate: (href: string) => void;
}): JSX.Element | null {
  if (item.status === 'in_progress' && item.startedAt !== undefined) {
    return (
      <span className="backlog-outcome">
        <span>
          picked up <RelativeTime value={item.startedAt} />
        </span>
        <BacklogOwner projectKey={projectKey} claimedBy={item.claimedBy} ownerRunId={item.ownerRunId} navigate={navigate} />
      </span>
    );
  }
  if (item.status === 'failed' && item.reason !== undefined) {
    return <span className="backlog-outcome backlog-reason">{item.reason}</span>;
  }
  return null;
}

/** Заголовок планового номера: щелчок переворачивает порядок; направление — значком и `aria-sort`. */
function PlanHeader({ order, onSort }: { readonly order: BacklogOrderDirection; readonly onSort: () => void }): JSX.Element {
  return (
    <TableHead numeric className="backlog-plan" aria-sort={order === 'asc' ? 'ascending' : 'descending'}>
      <button type="button" className="backlog-sort" onClick={onSort} aria-label="Plan order, click to reverse">
        #
        <Icon name={order === 'asc' ? 'arrow-up' : 'arrow-down'} size={12} />
      </button>
    </TableHead>
  );
}

function ProjectSection({
  section,
  lock,
  order,
  onSort,
  navigate,
  onNewItem,
}: {
  readonly section: BacklogSectionView<BacklogItemView, BacklogFailure>;
  readonly lock: BacklogLockView;
  readonly navigate: (href: string) => void;
  readonly order: BacklogOrderDirection;
  readonly onSort: () => void;
  readonly onNewItem: () => void;
}): JSX.Element {
  // Колонка файла нужна, только когда в разделе есть пункты архива: иначе
  // она повторяла бы `backlog.md` в каждой строке.
  const showFile = section.items.some(({ item }) => item.sourceFile === 'archived.md');
  return (
    <Section
      className="backlog-section"
      title={projectName(section.projectPath)}
      count={section.items.length}
      description={<Truncate text={section.projectPath} mono className="backlog-section-path" />}
    >
      <BacklogLockNotice lock={lock} />

      {section.failures.length > 0 ? <BacklogFailures failures={section.failures} /> : null}

      {section.items.length === 0 ? (
        // Файл(ы) очереди есть, но пунктов в них нет — например, все разобраны
        // в архив. Раздел с отказом уже объяснил себя выше и второго сообщения
        // не получает — «пусто» верно только когда ни один файл не отказал.
        section.failures.length === 0 ? (
          <EmptyState
            size="compact"
            icon="list-todo"
            title="The queue is empty"
            description="Every item is done or archived."
            action={
              <Button variant="secondary" size="sm" onClick={onNewItem}>
                <Icon name="plus" size={14} />
                New item
              </Button>
            }
          />
        ) : null
      ) : (
        <Table sticky stack className="backlog-table">
          <TableHeader>
            <TableRow>
              <PlanHeader order={order} onSort={onSort} />
              <TableHead>Item</TableHead>
              <TableHead>Status</TableHead>
              <TableHead>Group · track</TableHead>
              {showFile ? <TableHead>File</TableHead> : null}
              <TableHead>Progress</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {section.items.map(({ planNumber, item }) => (
              <TableRow key={`${item.sourceFile}:${item.slug}`}>
                <TableCell numeric className="backlog-plan" data-label="#">
                  {planNumber}
                </TableCell>
                <TableCell className="backlog-item-cell">
                  <TitleCell item={item} />
                  <span className="backlog-slug">{item.slug}</span>
                </TableCell>
                <TableCell data-label="Status">
                  <BacklogStatusBadge status={item.status} size="sm" />
                </TableCell>
                <TableCell className="backlog-quiet" data-label="Group">
                  {item.group === item.slug ? null : <span>{item.group}</span>}
                  {item.track === '' ? null : <span className="backlog-track">{item.track}</span>}
                </TableCell>
                {showFile ? (
                  <TableCell className="backlog-quiet mono" data-label="File">
                    {item.sourceFile}
                  </TableCell>
                ) : null}
                <TableCell className="backlog-quiet" data-label="Progress">
                  <OutcomeCell item={item} projectKey={section.projectKey} navigate={navigate} />
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </Section>
  );
}

// Поле фильтра не пишет `undefined` явно (`exactOptionalPropertyTypes`):
// пустой выбор убирает ключ через деструктуризацию, а не обнуляет значение.
function setStatusFilter(filters: BacklogFilters, value: string): BacklogFilters {
  if (value === ALL) {
    const { status: _status, ...rest } = filters;
    return rest;
  }
  return { ...filters, status: value };
}

function setProjectFilter(filters: BacklogFilters, value: string): BacklogFilters {
  if (value === ALL) {
    const { project: _project, ...rest } = filters;
    return rest;
  }
  return { ...filters, project: value };
}

const TITLE = 'Backlog';
const DESCRIPTION = 'Improvement queue of every project, in plan order.';

export function Backlog({
  backlog,
  navigate,
}: {
  readonly backlog: BacklogOverview | undefined;
  readonly navigate: (href: string) => void;
}): JSX.Element {
  const [filters, setFilters] = useState<BacklogFilters>(EMPTY_BACKLOG_FILTERS);
  const [order, setOrder] = useState<BacklogOrderDirection>(DEFAULT_ORDER);
  const [creating, setCreating] = useState<string | undefined>(undefined);
  const [dialogOpen, setDialogOpen] = useState(false);

  const projects = backlog?.projects ?? [];
  const view = useMemo(() => viewBacklog(projects, filters, order), [projects, filters, order]);
  const projectChoices = projects.map((project) => ({ key: project.projectKey, name: projectName(project.projectPath) }));

  const openNewItem = (projectKey?: string): void => {
    setCreating(projectKey ?? filters.project ?? projects[0]?.projectKey);
    setDialogOpen(true);
  };

  const newItemButton = (
    <Button variant="primary" onClick={() => openNewItem()}>
      <Icon name="plus" />
      New item
    </Button>
  );

  const dialog = (
    <NewItemDialog open={dialogOpen} projects={projectChoices} defaultProject={creating} onClose={() => setDialogOpen(false)} />
  );

  if (backlog === undefined) {
    return (
      <Page width="wide">
        <PageHeader title={TITLE} description={DESCRIPTION} />
        <LoadingState label="Loading…" />
      </Page>
    );
  }

  if (backlog.projects.length === 0) {
    return (
      <Page width="wide">
        <PageHeader title={TITLE} description={DESCRIPTION} />
        <EmptyState
          icon="list-todo"
          title="No backlog yet"
          description={
            <>
              The daemon reads <code>backlog.md</code> in the root of every project. Start one with{' '}
              <code>burnex backlog add &lt;slug&gt; --title … --why … --done-when …</code>
            </>
          }
        />
      </Page>
    );
  }

  // Умолчание экрана — все статусы, все проекты, порядок файла (design.md,
  // Решение 6): тем же правилом, что у списка прогонов, сброс возвращает все
  // три сразу.
  const isDefaultView = filters.status === undefined && filters.project === undefined && order === DEFAULT_ORDER;
  const resetView = (): void => {
    setFilters(EMPTY_BACKLOG_FILTERS);
    setOrder(DEFAULT_ORDER);
  };
  const onSort = (): void => setOrder((current) => (current === 'asc' ? 'desc' : 'asc'));

  return (
    <Page width="wide">
      <PageHeader title={TITLE} description={DESCRIPTION} actions={newItemButton} />

      <div className="backlog-toolbar" role="group" aria-label="Filters">
        <Select value={filters.status ?? ALL} onValueChange={(value) => setFilters((current) => setStatusFilter(current, value))}>
          <SelectTrigger aria-label="Status" className="backlog-filter">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>All statuses</SelectItem>
            {view.statusCounts.map((entry) => (
              <SelectItem key={entry.status} value={entry.status}>
                {backlogStatusLabel(entry.status)} ({entry.count})
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {view.projectOptions.length > 1 || filters.project !== undefined ? (
          <Select value={filters.project ?? ALL} onValueChange={(value) => setFilters((current) => setProjectFilter(current, value))}>
            <SelectTrigger aria-label="Project" className="backlog-filter">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>All projects</SelectItem>
              {view.projectOptions.map((option) => (
                <SelectItem key={option.value} value={option.value}>
                  {projectName(option.label)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}
        {isDefaultView ? null : (
          <span className="backlog-toolbar-summary">
            {/* Сброс стоит, пока вид не умолчание; числа — пока список и вправду
                сужен: «показано 73 из 73» при одном лишь обратном порядке не
                сообщает ничего (design.md, Решение 6). */}
            {view.shown === view.total ? null : (
              <span role="status">
                Showing {view.shown} of {view.total}
              </span>
            )}
            <Button variant="ghost" size="sm" onClick={resetView}>
              <Icon name="rotate-ccw" size={14} />
              Reset view
            </Button>
          </span>
        )}
      </div>

      {view.sections.length === 0 ? (
        <EmptyState
          icon="search"
          title="No items match these filters"
          description="Clear the filters to see the whole queue."
          action={
            <Button variant="secondary" size="sm" onClick={resetView}>
              Clear filters
            </Button>
          }
        />
      ) : (
        view.sections.map((section) => (
          <ProjectSection
            key={section.projectKey}
            section={section}
            lock={projects.find((project) => project.projectKey === section.projectKey)?.lock ?? FREE}
            order={order}
            onSort={onSort}
            navigate={navigate}
            onNewItem={() => openNewItem(section.projectKey)}
          />
        ))
      )}
      {dialog}
    </Page>
  );
}
