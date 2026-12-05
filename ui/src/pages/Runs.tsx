import { useEffect, useMemo, useRef, useState, type JSX, type MouseEvent } from 'react';

import {
  Alert,
  AlertDescription,
  AlertTitle,
  Badge,
  Button,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
  ConfirmDialog,
  EmptyState,
  Icon,
  Input,
  PageHeader,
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
  StatusBadge,
  StatusIcon,
  statusKind as statusKindOf,
  statusLabel,
  toast,
} from '@burnex/ui';
import {
  deleteRun,
  deleteRuns,
  selectRunsByAddresses,
  type Overview,
  type RemovalSummary,
  type RunOverview,
  type RunSelection,
} from '../api';
import { fmtBytes, fmtDuration, fmtRelative, fmtTime, fmtTokens, pluralRuns } from '../format';
import { CancelRunButton } from '../components/CancelRun';
import { Cost } from '../components/Cost';
import { TargetLink } from '../routeLink';
import { hrefForTarget } from '../router';
import { useNow } from '../useNow';
import { RUN_TARGET } from '../screens/run';
import { withCurrentOption } from '../../../src/parts/ui/filters';
import {
  collectFilterValues,
  countQuickViews,
  describePipelineFilterValue,
  formatRunsQuery,
  lastPathSegment,
  parseRunsQuery,
  runDuration,
  runState,
  unknownPathLabel,
  viewRuns,
  DEFAULT_SORT,
  EMPTY_FILTERS,
  type RunFilters,
  type RunQuickView,
  type RunsViewState,
  type SortMetric,
  type SortOrder,
} from '../../../src/parts/ui/runsView';
import { SortHeader } from '../SortHeader';
import { RunLaunchDialog } from '../components/RunLaunchDialog';
import { ShadowBadge } from '../components/ShadowBadge';
import { RunPublication } from '../components/RunPublication';
import { RunColumns, useRunColumns } from '../components/RunColumns';
import './runs.css';

/**
 * Прогоны таблицей — всех проектов разом.
 *
 * Колонки — то, по чему заходы сравнивают между собой: проект, имя, статус,
 * начало, продолжительность, деньги, токены. Расход стоит рядом с исходом
 * намеренно: вопрос «во что обошёлся неудачный заход» задаётся о той же
 * строке. Проект — колонка, а не заголовок секции: секции и общая сортировка
 * несовместимы (design.md изменения ui-runs-list-controls, Решение 1).
 *
 * Отбор, порядок и состав значений фильтров считает чистый модуль
 * `src/parts/ui/runsView.ts` — здесь только состояние экрана (что выбрано) и
 * отрисовка.
 *
 * Настоящая `<table>`, а не сетка из блоков: у таблицы есть шапка, которую
 * читает и глаз, и программа чтения с экрана, а колонки здесь именно колонки
 * данных, а не приём вёрстки. На ширине телефона строка складывается в
 * карточку стилями (`runs.css`), разметка остаётся той же.
 *
 * Список — рабочая поверхность, а не архив (`ui-dashboard`, «Список прогонов —
 * рабочая поверхность»): прогон, который ждёт человека, назван своим
 * состоянием и стоит первым; быстрые виды и поиск сужают список в одно
 * действие; отбор и порядок записаны в адресе и переживают перезагрузку и
 * ссылку коллеге; строка открывается нажатием в любом её месте.
 */

interface VersionSkewSummary {
  readonly count: number;
  readonly journalFormat?: number;
  readonly readerFormat: number;
}

/**
 * Расхождение версий — состояние витрины, а не отдельного прогона: шесть
 * прогонов об одной беде складываются в одну полосу с одним числом и одной
 * командой, а не повторяют объяснение в каждой строке. Считает по всему
 * обзору, а не по показанному списку: включённый фильтр не должен превращать
 * «шесть прогонов» в «два» (Решение 12).
 */
function versionSkewSummary(overview: Overview): VersionSkewSummary | undefined {
  let count = 0;
  let journalFormat: number | undefined;
  let readerFormat: number | undefined;
  for (const project of overview.projects) {
    for (const run of project.runs) {
      if (run.problem?.kind !== 'version-skew') continue;
      count += 1;
      readerFormat ??= run.problem.readerFormat;
      if (run.problem.journalFormat !== undefined) {
        journalFormat = Math.max(journalFormat ?? 0, run.problem.journalFormat);
      }
    }
  }
  if (count === 0 || readerFormat === undefined) return undefined;
  return { count, readerFormat, ...(journalFormat === undefined ? {} : { journalFormat }) };
}

/**
 * «1 run was written», «2 runs were written». Число — общий с подтверждением
 * группового удаления `pluralRuns`; форма сказуемого нужна только этой полосе
 * и остаётся здесь (design.md изменения ui-runs-list-controls, Решение 13).
 */
function affectedRuns(count: number): string {
  return `${pluralRuns(count)} ${count === 1 ? 'was' : 'were'} written`;
}

function VersionSkewBanner({ overview }: { readonly overview: Overview }): JSX.Element | null {
  const summary = versionSkewSummary(overview);
  if (summary === undefined) return null;

  const journal = summary.journalFormat === undefined ? 'a newer journal format' : `journal format ${summary.journalFormat}`;
  return (
    <Alert variant="warning" className="notice">
      <AlertTitle>Reader is out of date</AlertTitle>
      <AlertDescription>
        {affectedRuns(summary.count)} with {journal}, but this dashboard only knows format{' '}
        {summary.readerFormat}. Restart the daemon with <code>burnex down && burnex up</code>.
      </AlertDescription>
    </Alert>
  );
}

function TokenCell({ run }: { readonly run: RunOverview }): JSX.Element {
  const [open, setOpen] = useState(false);
  const usage = run.usage;

  if (usage === undefined) return <span className="dim">not reported</span>;

  const breakdown = usage.breakdown;
  // Разреза ещё нет (сводка не прочитана) — раскрывать нечего, и число стоит числом, а не кнопкой без дела.
  // Ноль — прогон без агента: тире тише, чем «0» с подчёркиванием раскрытия.
  if (usage.billableTokens === 0) return <span className="dim">—</span>;
  if (breakdown === undefined) return <span>{fmtTokens(usage.billableTokens)}</span>;
  return (
    <>
      <Button
        variant="ghost"
        size="sm"
        className="tokens"
        aria-expanded={open}
        aria-label={`${fmtTokens(usage.billableTokens)} tokens, ${open ? 'hide' : 'show'} breakdown`}
        onClick={() => setOpen(!open)}
      >
        {fmtTokens(usage.billableTokens)}
      </Button>
      {open ? (
        <div className="breakdown">
          input {fmtTokens(breakdown.tokensIn)}
          <br />
          output {fmtTokens(breakdown.tokensOut)}
          <br />
          cache read {fmtTokens(breakdown.cacheRead)}
          <br />
          cache write {fmtTokens(breakdown.cacheWrite)}
          {usage.unreported.length > 0 ? (
            <>
              <br />
              not reported: {usage.unreported.length}
            </>
          ) : null}
          {usage.partial ? (
            <>
              <br />
              accumulated so far — run in progress
            </>
          ) : null}
        </div>
      ) : null}
    </>
  );
}

/** Идущий живым процессом прогон: демон его не удалит (`409`) — тем же правилом судит и флажок. */
function isAliveRun(run: RunOverview): boolean {
  return run.running && !run.abandoned;
}

/** Прогон, который демон согласится удалить: не живой процесс и не потерявший файлы. */
function canRemove(run: RunOverview): boolean {
  return !isAliveRun(run) && !run.filesGone;
}

/**
 * Корзинка. Спрашивает до удаления, а не показывает содеянное после: прогон
 * стирается с диска целиком и обратно не собирается. Вопрос задаёт окно
 * подтверждения (`ConfirmDialog`): оно называет, что уйдёт и что останется, а
 * отказ запроса показывает в себе же, не теряя его вместе со строкой.
 *
 * Идущий прогон кнопки не получает вовсе: демон его удалить откажется
 * (`409`), и предлагать действие, заведомо кончающееся отказом, — врать
 * кнопкой. Оборванный при этом удаляется наравне с завершённым, и «идёт» тут
 * значит живой процесс, а не статус `running`.
 *
 * По той же причине её не получает и прогон без файлов: удалять у него нечего,
 * `DELETE /api/run` ответит `404`, а снять его из истории — значит снять его
 * запись хранилища, и делается это на вкладке «Уборка», где видно, что именно
 * уходит безвозвратно. О том, что файлов нет, строка уже говорит меткой.
 */
function DeleteCell({
  address,
  run,
}: {
  readonly address: string;
  readonly run: RunOverview;
}): JSX.Element | null {
  const [asking, setAsking] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);

  if (!canRemove(run)) return null;

  const name = run.pipeline || 'unnamed';
  const remove = (): void => {
    setBusy(true);
    setError(undefined);
    // Строка не убирается своей рукой: демон пересобирает обзор сразу после
    // удаления, и прогон уходит с экрана живым потоком — тем же путём, каким
    // появился.
    deleteRun(address)
      .then(() => {
        setAsking(false);
        toast({ variant: 'success', title: 'Run files deleted', description: `${name} · ${run.shortId}` });
      })
      .catch((failure: Error) => setError(failure.message))
      .finally(() => setBusy(false));
  };

  return (
    <>
      <Button
        variant="ghost"
        size="sm"
        className="runs-delete"
        aria-label={`Delete files of run ${run.shortId}`}
        onClick={() => {
          setError(undefined);
          setAsking(true);
        }}
      >
        <Icon name="trash-2" size={15} />
      </Button>
      <ConfirmDialog
        open={asking}
        onOpenChange={setAsking}
        variant="danger"
        busy={busy}
        title="Delete this run’s files?"
        description={
          <>
            The journal, logs and artifacts of <strong>{name}</strong> ({run.shortId}) are removed from disk. This
            cannot be undone. Its usage statistics stay in history — remove them on the Cleanup screen.
          </>
        }
        confirmLabel={busy ? 'Deleting…' : 'Delete files'}
        onConfirm={remove}
      >
        {error === undefined ? null : (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
      </ConfirmDialog>
    </>
  );
}

// Поле фильтра не пишет `undefined` явно (`exactOptionalPropertyTypes`):
// пустой выбор убирает ключ через деструктуризацию, а не обнуляет значение.
function setProjectFilter(filters: RunFilters, value: string): RunFilters {
  if (value === '') {
    const { project: _project, ...rest } = filters;
    return rest;
  }
  return { ...filters, project: value };
}

function setPipelineFilter(filters: RunFilters, value: string): RunFilters {
  if (value === '') {
    const { pipeline: _pipeline, ...rest } = filters;
    return rest;
  }
  return { ...filters, pipeline: value };
}

function setStatusFilter(filters: RunFilters, value: string): RunFilters {
  if (value === '') {
    const { status: _status, ...rest } = filters;
    return rest;
  }
  return { ...filters, status: value };
}

function setViewFilter(filters: RunFilters, value: RunQuickView | undefined): RunFilters {
  if (value === undefined) {
    const { view: _view, ...rest } = filters;
    return rest;
  }
  return { ...filters, view: value };
}

function setQueryFilter(filters: RunFilters, value: string): RunFilters {
  if (value === '') {
    const { query: _query, ...rest } = filters;
    return rest;
  }
  return { ...filters, query: value };
}

/**
 * Значение пункта «все» в выпадающем списке: Radix не принимает пустую строку
 * значением пункта, и «все» кодируется своим словом, а в состояние фильтра
 * переводится обратно в пустую строку — ключом ниже.
 */
const ALL = '__all__';

function fromSelectValue(value: string): string {
  return value === ALL ? '' : value;
}

const OUTCOME_TITLE: Readonly<Record<string, string>> = {
  removed: 'removed',
  skipped_missing: 'already gone',
  skipped_alive: 'running — untouched',
  failed: 'failed',
};

/** Прогон в адресе `<проект>/<прогон>` — короткий вид для строки исхода. */
function runIdOf(address: string): string {
  return address.slice(address.indexOf('/') + 1);
}

/**
 * Исход группового удаления — состояние экрана, а не полосы отметки: удаление
 * кончается снятием отметки, полоса при этом уходит с экрана, и сводка,
 * жившая внутри неё, не показалась бы никогда. Поэтому её держит `Runs`, а
 * закрывает человек, прочитав.
 *
 * Сводка появляется только при отказах и перечисляет только их: удачное
 * удаление целиком сказано всплывающим сообщением (с тем, что статистика
 * осталась, — Решение 11), и таблица из одних «removed» лишь отвлекала бы.
 */
function RemovalOutcomes({
  summary,
  onClose,
}: {
  readonly summary: RemovalSummary;
  readonly onClose: () => void;
}): JSX.Element | null {
  const failures = failedRemovals(summary);
  if (failures.length === 0) return null;
  return (
    <Card className="selected-bar">
      <CardHeader>
        <CardTitle>
          Could not delete {pluralRuns(failures.length)}
        </CardTitle>
        <Button variant="ghost" size="sm" onClick={onClose}>
          Dismiss
        </Button>
      </CardHeader>
      <CardContent>
        <Table className="outcomes">
          <TableHeader>
            <TableRow>
              <TableHead>Run</TableHead>
              <TableHead>Outcome</TableHead>
              <TableHead>Reason</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {failures.map((item) => (
              <TableRow key={item.address} title={item.address}>
                <TableCell className="run-id">{runIdOf(item.address)}</TableCell>
                <TableCell>
                  <Badge variant="outline">{OUTCOME_TITLE[item.outcome] ?? item.outcome}</Badge>
                </TableCell>
                <TableCell className="small dim">{item.reason ?? ''}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </CardContent>
    </Card>
  );
}

/** Исходы, о которых стоит сказать: всё, кроме удалённого. Удачное удаление сообщает всплывающее сообщение. */
export function failedRemovals(summary: RemovalSummary): RemovalSummary['outcomes'] {
  return summary.outcomes.filter((item) => item.outcome !== 'removed');
}

/**
 * Полоса отмеченного: появляется только при непустой отметке (Решение 8).
 * Объём меряется отдельным запросом по нажатию — тем же ходом, что на экране
 * уборки: отбор по явным адресам, подтверждение с числом и объёмом, удаление
 * одним запросом без снятия статистики (Решения 9, 11). Подтверждение — окном
 * `ConfirmDialog`: вопрос называет число и объём, а не «yes / no» в строке.
 */
function SelectedBar({
  addresses,
  onDeleted,
  onClear,
}: {
  readonly addresses: readonly string[];
  readonly onDeleted: (summary: RemovalSummary) => void;
  readonly onClear: () => void;
}): JSX.Element {
  const [selection, setSelection] = useState<RunSelection | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);

  // Замер стареет вместе с отметкой: снятый флажок или прогон, ушедший из
  // обзора живым потоком, меняют список адресов — и открытый вопрос «удалить
  // три прогона» перестаёт быть правдой. Подтверждение при этом снимается, а
  // не переписывается молча: удалять по нажатию надо ровно то, что названо
  // рядом с ним.
  const key = addresses.join('\n');
  useEffect(() => {
    setSelection(undefined);
    setError(undefined);
  }, [key]);

  const askVolume = (): void => {
    setBusy(true);
    setError(undefined);
    selectRunsByAddresses(addresses)
      .then(setSelection)
      .catch((failure: Error) => setError(failure.message))
      .finally(() => setBusy(false));
  };

  const confirmDelete = (): void => {
    if (selection === undefined) return;
    setBusy(true);
    setError(undefined);
    // Удаляется весь отмеченный список, а не измеренный демоном: прогон,
    // исчезнувший между замером и подтверждением, в отбор уже не попал (его
    // каталога нет), и, отправляя только измеренное, экран умолчал бы о нём
    // вовсе. Названный явно, он возвращается исходом «уже исчез».
    deleteRuns(addresses)
      .then((result) => {
        setSelection(undefined);
        const removed = result.outcomes.filter((item) => item.outcome === 'removed').length;
        toast({
          variant: removed === result.outcomes.length ? 'success' : 'default',
          title:
            removed === result.outcomes.length
              ? `Deleted ${pluralRuns(removed)}`
              : `Deleted ${removed} of ${pluralRuns(result.outcomes.length)}`,
          description: `Freed ${fmtBytes(result.freedBytes)}. Usage statistics were kept.`,
        });
        onDeleted(result);
      })
      .catch((failure: Error) => setError(failure.message))
      .finally(() => setBusy(false));
  };

  return (
    <div className="selected-bar" role="region" aria-label="Selected runs">
      <span className="selected-count">{pluralRuns(addresses.length)} selected</span>
      <Button variant="destructive" size="sm" disabled={busy} onClick={askVolume}>
        <Icon name="trash-2" size={14} />
        {busy && selection === undefined ? 'Measuring…' : 'Delete files…'}
      </Button>
      <Button variant="ghost" size="sm" disabled={busy} onClick={onClear}>
        Clear selection
      </Button>
      {error === undefined || selection !== undefined ? null : (
        <Alert variant="destructive" className="small">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      <ConfirmDialog
        open={selection !== undefined}
        onOpenChange={(open) => {
          if (!open) setSelection(undefined);
        }}
        variant="danger"
        busy={busy}
        title={selection === undefined ? 'Delete run files?' : `Delete the files of ${pluralRuns(selection.count)}?`}
        description={
          selection === undefined ? undefined : (
            <>
              This frees {fmtBytes(selection.totalBytes)} and cannot be undone. Usage statistics of these runs stay in
              history — remove them on the Cleanup screen.
            </>
          )
        }
        confirmLabel={busy ? 'Deleting…' : 'Delete files'}
        onConfirm={confirmDelete}
      >
        {error === undefined ? null : (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
      </ConfirmDialog>
    </div>
  );
}

const PAGE_TITLE = 'Runs';
const PAGE_DESCRIPTION = 'Every run across all projects. Runs that need your input come first.';

/** Быстрые виды: подпись кнопки и состояние, чьим значком она помечена. */
const QUICK_VIEWS: readonly { readonly view: RunQuickView; readonly label: string; readonly status: string }[] = [
  { view: 'needs-you', label: 'Needs you', status: 'waiting' },
  { view: 'running', label: 'Running', status: 'running' },
  { view: 'failed', label: 'Failed', status: 'failed' },
];

const SORT_LABEL: Readonly<Record<SortMetric, string>> = {
  startedAt: 'Started',
  duration: 'Duration',
  cost: 'Est. cost',
  tokens: 'Tokens',
};

/** Направление порядка словами величины: у времени — «newest», у денег — «highest». */
function sortDirectionLabel(metric: SortMetric, direction: 'asc' | 'desc'): string {
  if (metric === 'startedAt') return direction === 'desc' ? 'newest first' : 'oldest first';
  if (metric === 'duration') return direction === 'desc' ? 'longest first' : 'shortest first';
  return direction === 'desc' ? 'highest first' : 'lowest first';
}

/** Вид списка из адреса страницы; вне браузера (тесты) — вид по умолчанию. */
function initialView(): RunsViewState {
  const search = typeof window === 'undefined' ? '' : ((window.location as Location | undefined)?.search ?? '');
  return parseRunsQuery(search);
}

/** Нажатие пришлось на собственный элемент управления строки — строка его не перехватывает. */
function isInteractive(target: EventTarget): boolean {
  return target instanceof Element && target.closest('a, button, input, label, select, summary, [role="button"]') !== null;
}

/** Ячейка публикации прогона; пустая помечена — в карточке ширины телефона прочерк места не занимает. */
function wideCell(text: string | undefined): string {
  return text === undefined || text.trim() === '' ? 'wide-cell empty' : 'wide-cell';
}

/** Где прогон сейчас: шаг, на котором ждёт, идёт или отказал, — одной строкой под состоянием. */
function whereabouts(run: RunOverview): string | undefined {
  if (run.abandoned) return undefined;
  const waiting = run.awaiting?.[0];
  if (waiting !== undefined) return `at ${waiting.step}`;
  const pointer = run.current ?? run.failure;
  if (pointer === undefined) return undefined;
  return pointer.step === undefined ? pointer.job : `${pointer.job} › ${pointer.step}`;
}

/**
 * Метка прогона, запущенного по расписанию: `schedule` вовремя, `catch-up` —
 * догон пропущенного момента. Момент расписания — в подсказке. У ручного
 * прогона метки нет.
 */
export function TriggerBadge({ trigger }: { readonly trigger: RunOverview['trigger'] }): JSX.Element | null {
  if (trigger === undefined) return null;
  return (
    <Badge title={`scheduled for ${fmtTime(trigger.moment)}`}>{trigger.catchup ? 'catch-up' : 'schedule'}</Badge>
  );
}

export function Runs({
  overview,
  navigate,
}: {
  readonly overview: Overview | undefined;
  readonly navigate: (href: string) => void;
}): JSX.Element {
  const { hidden, setHidden, visible } = useRunColumns();
  // Отбор и порядок начинаются с того, что записано в адресе: ссылка на «отказавшие за сегодня» открывает именно их.
  const [{ filters, order }, setView] = useState<RunsViewState>(initialView);
  const setFilters = (update: (current: RunFilters) => RunFilters): void =>
    setView((current) => ({ ...current, filters: update(current.filters) }));
  const setOrder = (update: (current: SortOrder) => SortOrder): void =>
    setView((current) => ({ ...current, order: update(current.order) }));
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  // Сводка исходов переживает снятие отметки: см. `RemovalOutcomes`.
  const [summary, setSummary] = useState<RemovalSummary | undefined>(undefined);
  const headerCheckboxRef = useRef<HTMLInputElement>(null);
  const [launching, setLaunching] = useState(false);

  // Адрес следует за видом списка: без записи в историю — «назад» ведёт на прежний экран, а не на прежний фильтр.
  // Эффект без зависимостей: адрес мог сменить и не этот экран (повторный переход на «Runs» из меню стирает запрос).
  const queryString = formatRunsQuery({ filters, order });
  useEffect(() => {
    const wanted = queryString === '' ? '' : `?${queryString}`;
    if (window.location.search === wanted) return;
    window.history.replaceState(window.history.state, '', `${window.location.pathname}${wanted}`);
  });

  const projects = overview?.projects ?? [];
  const total = useMemo(() => projects.reduce((sum, project) => sum + project.runs.length, 0), [projects]);
  const filterValues = useMemo(() => collectFilterValues(projects), [projects]);
  const counts = useMemo(() => countQuickViews(projects), [projects]);
  // Идущие длительности и «5m ago» тикают сами; без идущих прогонов таймер нужен лишь изредка — ради относительного времени.
  const now = useNow(counts.running + counts['needs-you'] > 0 ? 1000 : 30_000, true);
  const rows = useMemo(() => viewRuns(projects, filters, order, now), [projects, filters, order, now]);
  // Колонка публикаций, пустая во всех показанных строках, — столбец тире: она
  // появляется сама, как только хоть один прогон что-то опубликует.
  const showDescription = visible('description') && rows.some((row) => (row.run.description ?? '') !== '');
  const showResult = visible('result') && rows.some((row) => (row.run.result ?? '') !== '');
  // Путь проекта по ключу — для подписи пункта фильтра: заголовком последний
  // сегмент, полный путь подсказкой (тот же вид, что у колонки).
  const projectPaths = useMemo(
    () => new Map(projects.map((project) => [project.key, project.path] as const)),
    [projects],
  );

  // Прогон, ушедший из обзора или из-под фильтров, выпадает из отметки
  // (Решение 10): удалить можно только то, что человек видит сейчас.
  useEffect(() => {
    const visible = new Set(rows.map((row) => row.address));
    setSelected((current) => {
      let changed = false;
      const next = new Set<string>();
      for (const address of current) {
        if (visible.has(address)) next.add(address);
        else changed = true;
      }
      return changed ? next : current;
    });
  }, [rows]);

  const selectableAddresses = useMemo(
    () => rows.filter((row) => canRemove(row.run)).map((row) => row.address),
    [rows],
  );
  const allSelected = selectableAddresses.length > 0 && selectableAddresses.every((address) => selected.has(address));
  const someSelected = selectableAddresses.some((address) => selected.has(address));

  useEffect(() => {
    if (headerCheckboxRef.current !== null) headerCheckboxRef.current.indeterminate = someSelected && !allSelected;
  }, [someSelected, allSelected]);

  if (overview === undefined) {
    return (
      <>
        <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} />
        <EmptyState title="Loading…" />
      </>
    );
  }
  const newRun = (
    <Button variant="primary" onClick={() => setLaunching(true)}>
      <Icon name="plus" size={15} />
      New run
    </Button>
  );
  const launchDialog = <RunLaunchDialog open={launching} onClose={() => setLaunching(false)} />;

  if (total === 0) {
    return (
      <>
        <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} actions={newRun} />
        {launchDialog}
        <EmptyState
          title="No runs yet"
          description={
            <>
              Start one here with <strong>New run</strong>, or from a project folder with{' '}
              <code>burnex run &lt;pipeline.yml&gt;</code> — it appears in this list as soon as the daemon sees it.
            </>
          }
        />
      </>
    );
  }

  // Умолчание экрана — это и пустые фильтры, и порядок новейшими первыми:
  // выбранный порядок по стоимости так же уводит список от того, что человек
  // увидел, открыв вкладку, и вернуться к умолчанию он должен одним действием,
  // а не угадыванием, какой заголовок нажать.
  const isDefaultView = queryString === '';
  const resetView = (): void => setView({ filters: EMPTY_FILTERS, order: DEFAULT_SORT });

  // Вся строка открывает прогон: целиться в название незачем. Свои элементы
  // управления строки нажатие не перехватывает, выделение текста — тоже.
  const openRow = (event: MouseEvent<HTMLTableRowElement>, href: string | undefined): void => {
    if (href === undefined || event.defaultPrevented || event.button !== 0 || isInteractive(event.target)) return;
    if ((window.getSelection()?.toString() ?? '') !== '') return;
    if (event.metaKey || event.ctrlKey) window.open(href, '_blank', 'noopener');
    else navigate(href);
  };

  const toggleOne = (address: string): void => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(address)) next.delete(address);
      else next.add(address);
      return next;
    });
  };

  const toggleAll = (): void => {
    setSelected((current) => {
      if (allSelected) {
        const next = new Set(current);
        for (const address of selectableAddresses) next.delete(address);
        return next;
      }
      return new Set([...current, ...selectableAddresses]);
    });
  };

  // `SortHeader` знает величину лишь строкой (она общая с колонкой планового
  // номера очереди); здесь она всегда одно из четырёх значений `SortMetric`.
  const onSort = (metric: string): void => {
    const next = metric as SortMetric;
    setOrder((current) =>
      current.metric === next
        ? { metric: next, direction: current.direction === 'desc' ? 'asc' : 'desc' }
        : { metric: next, direction: 'desc' },
    );
  };

  const projectOptions = withCurrentOption(filterValues.projects, filters.project, (value) => value);
  const pipelineOptions = withCurrentOption(filterValues.pipelines, filters.pipeline, describePipelineFilterValue);
  const statusOptions = withCurrentOption(filterValues.statuses, filters.status, (value) => value);

  return (
    <>
      <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} actions={newRun} />
      {launchDialog}
      <VersionSkewBanner overview={overview} />

      <div className="runs-views" role="group" aria-label="Quick views">
        <button
          type="button"
          className={filters.view === undefined ? 'runs-view selected' : 'runs-view'}
          aria-pressed={filters.view === undefined}
          onClick={() => setFilters((current) => setViewFilter(current, undefined))}
        >
          All
          <span className="runs-view-count">{total}</span>
        </button>
        {QUICK_VIEWS.map(({ view, label, status }) => (
          <button
            key={view}
            type="button"
            className={[
              'runs-view',
              filters.view === view ? 'selected' : '',
              view === 'needs-you' && counts[view] > 0 ? 'attention' : '',
            ]
              .filter((name) => name !== '')
              .join(' ')}
            aria-pressed={filters.view === view}
            onClick={() => setFilters((current) => setViewFilter(current, current.view === view ? undefined : view))}
          >
            <StatusIcon kind={statusKindOf(status)} size={14} />
            {label}
            <span className="runs-view-count">{counts[view]}</span>
          </button>
        ))}
      </div>

      <div className="filters">
        <div className="runs-search">
          <Icon name="search" size={14} />
          <Input
            type="search"
            aria-label="Search runs"
            placeholder="Search pipeline, run id, project…"
            value={filters.query ?? ''}
            onChange={(event) => {
              const value = event.target.value;
              setFilters((current) => setQueryFilter(current, value));
            }}
          />
        </div>
        <Select
          value={filters.project ?? ALL}
          onValueChange={(value) => setFilters((current) => setProjectFilter(current, fromSelectValue(value)))}
        >
          <SelectTrigger aria-label="Project">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>All projects</SelectItem>
            {projectOptions.map((option) => {
              const path = projectPaths.get(option.value);
              return (
                <SelectItem key={option.value} value={option.value} title={path ?? option.label}>
                  {path === undefined ? option.label : lastPathSegment(path)}
                </SelectItem>
              );
            })}
          </SelectContent>
        </Select>
        <Select
          value={filters.pipeline ?? ALL}
          onValueChange={(value) => setFilters((current) => setPipelineFilter(current, fromSelectValue(value)))}
        >
          <SelectTrigger aria-label="Pipeline">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>All pipelines</SelectItem>
            {pipelineOptions.map((option) => (
              <SelectItem key={option.value} value={option.value}>
                {option.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select
          value={filters.status ?? ALL}
          onValueChange={(value) => setFilters((current) => setStatusFilter(current, fromSelectValue(value)))}
        >
          <SelectTrigger aria-label="Status">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>All statuses</SelectItem>
            {statusOptions.map((option) => (
              <SelectItem key={option.value} value={option.value}>
                {statusLabel(option.value)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {/* Порядок списком — для ширины телефона, где шапки таблицы с её кнопками нет. */}
        <Select
          value={`${order.metric}:${order.direction}`}
          onValueChange={(value) => {
            const [metric, direction] = value.split(':');
            setOrder(() => ({ metric: metric as SortMetric, direction: direction === 'asc' ? 'asc' : 'desc' }));
          }}
        >
          <SelectTrigger aria-label="Sort by" className="runs-sort">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {(Object.keys(SORT_LABEL) as SortMetric[]).flatMap((metric) =>
              (['desc', 'asc'] as const).map((direction) => (
                <SelectItem key={`${metric}:${direction}`} value={`${metric}:${direction}`}>
                  {SORT_LABEL[metric]}, {sortDirectionLabel(metric, direction)}
                </SelectItem>
              )),
            )}
          </SelectContent>
        </Select>
        <RunColumns hidden={hidden} setHidden={setHidden} />
        {isDefaultView ? null : (
          <span className="filters-summary">
            {/* Число показанных — про сужение: при одном лишь ином порядке
                состав списка тот же, и «12 of 12» ничего не сообщает. */}
            {rows.length === total ? null : (
              <span className="small dim" role="status">
                {rows.length} of {total}
              </span>
            )}
            <Button variant="ghost" size="sm" onClick={resetView}>
              Reset
            </Button>
          </span>
        )}
      </div>

      {summary === undefined ? null : (
        <RemovalOutcomes summary={summary} onClose={() => setSummary(undefined)} />
      )}

      {selected.size === 0 ? null : (
        <SelectedBar
          addresses={[...selected]}
          onDeleted={(result) => {
            // Таблица — только об отказах: удачное удаление целиком сказано всплывающим сообщением.
            setSummary(failedRemovals(result).length === 0 ? undefined : result);
            setSelected(new Set());
          }}
          onClear={() => setSelected(new Set())}
        />
      )}

      {rows.length === 0 ? (
        <EmptyState
          title={filters.view === 'needs-you' && queryString === 'view=needs-you' ? 'Nothing needs you right now' : 'No runs match'}
          description={
            filters.view === 'needs-you' && queryString === 'view=needs-you'
              ? 'Runs that stop to wait for your decision show up here.'
              : 'Try a different search or clear the filters.'
          }
          action={
            <Button variant="secondary" size="sm" onClick={resetView}>
              Show all runs
            </Button>
          }
        />
      ) : (
        <Table className="runs">
          <TableHeader>
            <TableRow>
              <TableHead className="check-cell">
                <input
                  ref={headerCheckboxRef}
                  type="checkbox"
                  checked={allSelected}
                  disabled={selectableAddresses.length === 0}
                  onChange={toggleAll}
                  aria-label="Select all visible runs"
                />
              </TableHead>
              <TableHead hidden={!visible('project')}>Project</TableHead>
              <TableHead hidden={!visible('name')}>Name</TableHead>
              <TableHead hidden={!visible('status')}>Status</TableHead>
              <TableHead hidden={!showDescription}>Description</TableHead>
              <TableHead hidden={!showResult}>Result</TableHead>
              {visible('startedAt') && <SortHeader label="Started" metric="startedAt" order={order} onSort={onSort} />}
              {visible('duration') && <SortHeader label="Duration" metric="duration" order={order} onSort={onSort} className="num" />}
              {visible('cost') && <SortHeader label="Est. cost" metric="cost" order={order} onSort={onSort} className="num" />}
              {visible('tokens') && <SortHeader label="Tokens" metric="tokens" order={order} onSort={onSort} className="num" />}
              <TableHead>
                <span className="sr-only">Actions</span>
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((row) => {
              const run = row.run;
              const state = runState(run);
              const href = hrefForTarget(RUN_TARGET, { projectKey: row.projectKey, runId: run.runId });
              const where = whereabouts(run);
              const rowClass = [
                href === undefined ? '' : 'clickable',
                state === 'waiting' ? 'needs-you' : '',
                selected.has(row.address) ? 'selected' : '',
              ]
                .filter((name) => name !== '')
                .join(' ');
              return (
                <TableRow key={row.address} className={rowClass} onClick={(event) => openRow(event, href)}>
                  <TableCell className="check-cell">
                    {canRemove(run) ? (
                      <input
                        type="checkbox"
                        checked={selected.has(row.address)}
                        onChange={() => toggleOne(row.address)}
                        aria-label={`Select run ${run.shortId}`}
                      />
                    ) : null}
                  </TableCell>
                  <TableCell
                    hidden={!visible('project')}
                    className={row.projectPath === undefined ? 'project unknown-path' : 'project'}
                    title={row.projectPath ?? unknownPathLabel(row.projectKey)}
                  >
                    {/* Сокращение живёт на блоке внутри ячейки, а не на самой
                        ячейке: ширину колонки таблица считает по содержимому,
                        и `max-width` на `td` она не соблюдает — длинная
                        подпись растянула бы колонку вместо многоточия. */}
                    <span className="clip">
                      {row.projectPath === undefined
                        ? unknownPathLabel(row.projectKey)
                        : lastPathSegment(row.projectPath)}
                    </span>
                  </TableCell>
                  <TableCell hidden={!visible('name')} className="name-cell">
                    {/* Маршрут страницы прогона отключён — строка остаётся
                        на месте не-ссылкой с названной причиной, общим видом
                        витрины (`ui-routes`, Решение 8). */}
                    <TargetLink
                      target={RUN_TARGET}
                      params={{ projectKey: row.projectKey, runId: run.runId }}
                      navigate={navigate}
                    >
                      <div className="run-name">{run.pipeline || 'unnamed'}</div>
                      {run.problem === undefined ? null : (
                        <div className="run-problem">
                          {run.problem.file}
                          {run.problem.at === undefined ? '' : `, ${run.problem.at}`}: {run.problem.detail}
                        </div>
                      )}
                      <div className="run-id">{run.shortId}</div>
                    </TargetLink>
                  </TableCell>
                  <TableCell hidden={!visible('status')} className="status-cell">
                    <div className="marks">
                      <StatusBadge status={state} />
                      {run.swept ? <Badge>swept</Badge> : null}
                      {run.filesGone ? <Badge>files gone</Badge> : null}
                      <TriggerBadge trigger={run.trigger} />
                      <ShadowBadge mode={run.mode} />
                      {run.problem?.kind === 'version-skew' ? (
                        <Badge>reader out of date</Badge>
                      ) : run.problem?.kind === 'legacy-journal' ? (
                        <Badge>legacy journal</Badge>
                      ) : run.unreadable ? (
                        <Badge>unreadable</Badge>
                      ) : null}
                      {run.wakeAt === undefined ? null : (
                        <Badge>sleeping until {fmtTime(run.wakeAt)}</Badge>
                      )}
                    </div>
                    {where === undefined ? null : <div className="run-where">{where}</div>}
                    {/* Отказ уже продолжен возобновлением — тихой строкой, а не вторым бейджем. */}
                    {run.continuedIn === undefined ? null : (
                      <div className="run-where" title={run.continuedIn}>
                        continued in <span className="mono">{run.continuedIn.slice(run.continuedIn.lastIndexOf('-') + 1)}</span>
                      </div>
                    )}
                  </TableCell>
                  <TableCell hidden={!showDescription} className={wideCell(run.description)}><RunPublication text={run.description} /></TableCell>
                  <TableCell hidden={!showResult} className={wideCell(run.result)}><RunPublication text={run.result} /></TableCell>
                  <TableCell hidden={!visible('startedAt')} className="meta-cell" data-label="Started">
                    {run.startedAt === undefined ? (
                      fmtRelative(undefined, now)
                    ) : (
                      // Относительное время читается быстрее; точный момент — в подсказке и в `datetime`.
                      <time dateTime={run.startedAt} title={fmtTime(run.startedAt)}>
                        {fmtRelative(run.startedAt, now)}
                      </time>
                    )}
                  </TableCell>
                  <TableCell hidden={!visible('duration')} className="num meta-cell" data-label="Duration">{fmtDuration(runDuration(run, now))}</TableCell>
                  <TableCell hidden={!visible('cost')} className="num meta-cell" data-label="Est. cost">{run.usage?.costUsd === 0 || run.usage?.costUsd === null || run.usage?.costUsd === undefined ? <span className="dim">—</span> : <Cost usd={run.usage?.costUsd ?? null} source={run.usage?.costSource} asOf={run.usage?.costCatalogAsOf} />}</TableCell>
                  <TableCell hidden={!visible('tokens')} className="num meta-cell" data-label="Tokens">
                    <TokenCell run={run} />
                  </TableCell>
                  <TableCell className="num actions-cell">
                    {isAliveRun(run) ? (
                      <CancelRunButton address={row.address} compact shortId={run.shortId} />
                    ) : (
                      <DeleteCell address={row.address} run={run} />
                    )}
                  </TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      )}
    </>
  );
}
