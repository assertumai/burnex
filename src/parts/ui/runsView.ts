/**
 * Отбор, фильтры и порядок списка прогонов на первом экране витрины.
 *
 * Живёт рядом с `grouping.ts` и по той же причине: что показывается и в каком
 * порядке — смысл экрана, а не оформление, и проверяться должно обычным
 * тестом, а не глазами в браузере. Модуль чист: ни React, ни `window`, ни
 * чтения диска — витрина импортирует его относительным путём из `ui/`, тест —
 * как любой модуль `src/`.
 *
 * Типы описаны здесь структурно, а не импортированы из `overview.ts`: между
 * витриной и демоном лежит JSON (см. `ui/src/api.ts`), и модулю нужны от
 * обзора лишь те поля, по которым он фильтрует и сортирует.
 */

import type { FilterOption } from './filters.js';
export type { FilterOption } from './filters.js';

/** Последний сегмент пути проекта — заголовок и подпись колонки; полный путь остаётся в `title`. */
export function lastPathSegment(path: string): string {
  const trimmed = path.replace(/\/+$/, '');
  const idx = trimmed.lastIndexOf('/');
  return idx === -1 ? trimmed : trimmed.slice(idx + 1);
}

/** Подпись проекта, чей путь обзору неизвестен: ключ и пометка, одна на всю витрину. */
export function unknownPathLabel(projectKey: string): string {
  return `${projectKey} (path unknown)`;
}

/** Прогон обзора — в объёме, нужном отбору и порядку. */
export interface RunLike {
  readonly runId: string;
  readonly pipeline: string;
  readonly pipelineFile?: string;
  readonly status?: string;
  readonly running: boolean;
  readonly startedAt?: string;
  readonly durationMs?: number;
  readonly usage?: {
    readonly costUsd: number | null;
    readonly billableTokens: number;
  };
  /** Короткий идентификатор, описание и ожидания решения — то, по чему прогон ищут и что требует человека. */
  readonly shortId?: string;
  readonly description?: string;
  readonly abandoned?: boolean;
  /** Оборванный прогон, чьё терминальное состояние записала сверка. */
  readonly interrupted?: true;
  /** Успех, не исполнивший ни одной работы: все пропущены условиями. */
  readonly allSkipped?: true;
  readonly awaiting?: readonly unknown[];
  /** Прогон уже продолжен возобновлением: его отказ закрыт новым прогоном. */
  readonly continuedIn?: string;
}

/**
 * Кем продолжен каждый прогон проекта: прогон → самый новый прогон,
 * возобновлённый прямо из него (`resumed_from` манифеста). Идентификаторы
 * прогонов начинаются моментом запуска, поэтому «новее» — больше строкой.
 * Прогон без продолжения в карту не попадает.
 */
export function continuations(
  runs: readonly { readonly runId: string; readonly resumedFrom?: string }[],
): ReadonlyMap<string, string> {
  const out = new Map<string, string>();
  for (const run of runs) {
    if (run.resumedFrom === undefined || run.resumedFrom === run.runId) continue;
    const known = out.get(run.resumedFrom);
    if (known === undefined || run.runId > known) out.set(run.resumedFrom, run.runId);
  }
  return out;
}

/** Проект обзора со своими прогонами — в объёме, нужном отбору. */
export interface ProjectLike<R extends RunLike> {
  readonly key: string;
  readonly path?: string;
  readonly runs: readonly R[];
}

/** Прогон, адресованный парой «проект / прогон», с проектом рядом для колонки и фильтра. */
export interface AddressedRun<R extends RunLike> {
  readonly address: string;
  readonly projectKey: string;
  readonly projectPath?: string;
  readonly run: R;
}

/**
 * Значение фильтра пайплайна опознаётся файлом, которым запущен прогон, а не
 * именем: то же правило, по которому прогон находит свой пайплайн в
 * `grouping.ts`, и по той же причине — два файла проекта могут объявить одно
 * имя, а у неразбираемого файла имени нет вовсе. Прогон без файла отбирается
 * по имени; прогон без файла и без имени — значением «без имени», отдельным
 * от любого настоящего имени.
 */
function pipelineFilterKey(run: RunLike): string {
  if (run.pipelineFile !== undefined) return `file:${run.pipelineFile}`;
  if (run.pipeline !== '') return `name:${run.pipeline}`;
  return 'unnamed';
}

/** Подпись значения фильтра пайплайна: имя с путём файла рядом, когда файл известен. */
function pipelineFilterLabel(run: RunLike): string {
  if (run.pipelineFile !== undefined) return `${run.pipeline || run.pipelineFile} — ${run.pipelineFile}`;
  if (run.pipeline !== '') return run.pipeline;
  return 'unnamed';
}

/**
 * Подпись значения фильтра пайплайна, которого уже нет среди текущих
 * (выбранный пайплайн ушёл из обзора, Решение 6): разбирает то же
 * кодирование, что и `pipelineFilterKey`, не имея под рукой прогона.
 */
export function describePipelineFilterValue(value: string): string {
  if (value === 'unnamed') return 'unnamed';
  const sep = value.indexOf(':');
  return sep === -1 ? value : value.slice(sep + 1);
}

export interface RunFilterValues {
  readonly projects: readonly FilterOption[];
  readonly pipelines: readonly FilterOption[];
  readonly statuses: readonly FilterOption[];
}

/**
 * Значения фильтров, собранные из прогонов обзора: значение, которому не
 * отвечает ни один прогон, в списке не появляется вовсе (Решение 6) — его
 * держит на экране состояние фильтра, а не этот список.
 */
export function collectFilterValues<R extends RunLike>(
  projects: readonly ProjectLike<R>[],
): RunFilterValues {
  const projectOptions = new Map<string, string>();
  const pipelineOptions = new Map<string, string>();
  const statuses = new Set<string>();

  for (const project of projects) {
    if (!projectOptions.has(project.key)) {
      projectOptions.set(project.key, project.path ?? unknownPathLabel(project.key));
    }
    for (const run of project.runs) {
      const key = pipelineFilterKey(run);
      if (!pipelineOptions.has(key)) pipelineOptions.set(key, pipelineFilterLabel(run));
      if (run.status !== undefined) statuses.add(run.status);
    }
  }

  return {
    projects: [...projectOptions].map(([value, label]) => ({ value, label })),
    pipelines: [...pipelineOptions].map(([value, label]) => ({ value, label })),
    statuses: [...statuses].sort().map((value) => ({ value, label: value })),
  };
}

/**
 * Прогон ждёт человека: в нём идёт ожидание решения. Статус журнала у такого
 * прогона — `running`, и отличить «работает» от «стоит и ждёт тебя» можно
 * только по этому признаку.
 */
export function needsYou(run: RunLike): boolean {
  return (run.awaiting?.length ?? 0) > 0;
}

/**
 * Состояние прогона, каким его показывает витрина, — слово для `StatusBadge`
 * (`ui/src/ui/status.tsx`). Журнал знает только свой статус; два состояния
 * поверх него выводятся здесь: `waiting` — идёт ожидание решения,
 * `interrupted` — статус остался `running`, а процесса нет, `all_skipped` —
 * успех, при котором не исполнилось ни одной работы.
 */
export function runState(run: RunLike): string | undefined {
  if (run.abandoned === true || run.interrupted === true) return 'interrupted';
  if (needsYou(run)) return 'waiting';
  if (run.allSkipped === true) return 'all_skipped';
  return run.status;
}

/** Быстрый вид списка: готовый отбор по тому, о чём спрашивают чаще всего. */
export type RunQuickView = 'needs-you' | 'running' | 'failed';

export const RUN_QUICK_VIEWS: readonly RunQuickView[] = ['needs-you', 'running', 'failed'];

function matchesQuickView(run: RunLike, view: RunQuickView): boolean {
  switch (view) {
    case 'needs-you':
      return needsYou(run);
    case 'running':
      // Оборванный прогон не идёт, ждущий — не работает: у обоих свои виды.
      return run.running && run.abandoned !== true && !needsYou(run);
    case 'failed':
      return run.status === 'failed' || run.status === 'budget_exceeded';
  }
}

/** Сколько прогонов попадает в каждый быстрый вид — числа на кнопках видов. */
export function countQuickViews<R extends RunLike>(
  projects: readonly ProjectLike<R>[],
): Readonly<Record<RunQuickView, number>> {
  const counts: Record<RunQuickView, number> = { 'needs-you': 0, running: 0, failed: 0 };
  for (const project of projects) {
    for (const run of project.runs) {
      for (const view of RUN_QUICK_VIEWS) if (matchesQuickView(run, view)) counts[view] += 1;
    }
  }
  return counts;
}

/** Фильтры объединяются по «и»; отсутствующее поле означает «все». */
export interface RunFilters {
  readonly project?: string;
  readonly pipeline?: string;
  readonly status?: string;
  /** Быстрый вид — поверх прочих фильтров, тем же «и». */
  readonly view?: RunQuickView;
  /** Текст поиска: каждое слово обязано найтись в пайплайне, идентификаторе, проекте или описании прогона. */
  readonly query?: string;
}

export const EMPTY_FILTERS: RunFilters = {};

/** Слова запроса — по пробелам, без регистра; пустой запрос слов не даёт. */
function queryWords(query: string | undefined): readonly string[] {
  return (query ?? '').toLowerCase().split(/\s+/).filter((word) => word !== '');
}

function searchText<R extends RunLike>(row: AddressedRun<R>): string {
  const run = row.run;
  return [
    run.pipeline,
    run.pipelineFile,
    run.runId,
    run.shortId,
    run.description,
    run.status,
    row.projectPath === undefined ? row.projectKey : lastPathSegment(row.projectPath),
    row.projectPath,
  ]
    .filter((part): part is string => part !== undefined)
    .join('\n')
    .toLowerCase();
}

function matchesFilters<R extends RunLike>(row: AddressedRun<R>, filters: RunFilters, words: readonly string[]): boolean {
  if (filters.project !== undefined && row.projectKey !== filters.project) return false;
  if (filters.pipeline !== undefined && pipelineFilterKey(row.run) !== filters.pipeline) return false;
  if (filters.status !== undefined && row.run.status !== filters.status) return false;
  if (filters.view !== undefined && !matchesQuickView(row.run, filters.view)) return false;
  if (words.length > 0) {
    const text = searchText(row);
    if (!words.every((word) => text.includes(word))) return false;
  }
  return true;
}

export type SortMetric = 'startedAt' | 'duration' | 'cost' | 'tokens';
export type SortDirection = 'asc' | 'desc';

export interface SortOrder {
  readonly metric: SortMetric;
  readonly direction: SortDirection;
}

/** Умолчание экрана: новейшими первыми (Решение 7). */
export const DEFAULT_SORT: SortOrder = { metric: 'startedAt', direction: 'desc' };

function startedAtValue(run: RunLike): number | undefined {
  if (run.startedAt === undefined) return undefined;
  const value = new Date(run.startedAt).getTime();
  return Number.isNaN(value) ? undefined : value;
}

/**
 * Длительность прогона для порядка — то же правило, что `durationOf` в
 * `Runs.tsx`: у идущего прогона считается от начала до `now`, у завершённого —
 * готовое значение обзора. Строка и порядок обязаны говорить одно (Решение 7).
 */
export function runDuration(run: RunLike, now: number): number | undefined {
  if (!run.running || run.startedAt === undefined) return run.durationMs;
  const started = new Date(run.startedAt).getTime();
  return Number.isNaN(started) ? run.durationMs : Math.max(0, now - started);
}

/** Величина прогона по выбранной колонке порядка; `undefined` — величины нет. */
function metricValue(run: RunLike, metric: SortMetric, now: number): number | undefined {
  switch (metric) {
    case 'startedAt':
      return startedAtValue(run);
    case 'duration':
      return runDuration(run, now);
    case 'cost':
      // `null` — цена ни разу не сообщена, то же самое «неизвестно», что и
      // отсутствие сводки вовсе (Решение 7): обе формы уходят в конец.
      return run.usage === undefined || run.usage.costUsd === null ? undefined : run.usage.costUsd;
    case 'tokens':
      return run.usage?.billableTokens;
  }
}

/** Вторичный порядок — новейшими первыми; прогон без старта уходит в конец и здесь. */
function newestFirstTieBreak<R extends RunLike>(a: AddressedRun<R>, b: AddressedRun<R>): number {
  const av = startedAtValue(a.run) ?? 0;
  const bv = startedAtValue(b.run) ?? 0;
  return bv - av;
}

/**
 * Порядок по выбранной величине. Прогон, у которого величины нет, уходит в
 * конец при обоих направлениях (Решение 7) — сравнение ведётся не разностью
 * `undefined`, а явным правилом «нет величины — в конец». Равные величины и
 * пара «оба без величины» разрешаются новейшими первыми, чтобы порядок не
 * переставлялся между обновлениями обзора с теми же значениями.
 */
export function sortRuns<R extends RunLike>(
  rows: readonly AddressedRun<R>[],
  order: SortOrder,
  now: number,
): AddressedRun<R>[] {
  const sign = order.direction === 'asc' ? 1 : -1;
  return [...rows].sort((a, b) => {
    const av = metricValue(a.run, order.metric, now);
    const bv = metricValue(b.run, order.metric, now);
    if (av === undefined && bv === undefined) return newestFirstTieBreak(a, b);
    if (av === undefined) return 1;
    if (bv === undefined) return -1;
    if (av === bv) return newestFirstTieBreak(a, b);
    return (av - bv) * sign;
  });
}

/** Прогоны обзора одним списком, адресованные своим проектом. */
export function flattenRuns<R extends RunLike>(projects: readonly ProjectLike<R>[]): AddressedRun<R>[] {
  const rows: AddressedRun<R>[] = [];
  for (const project of projects) {
    for (const run of project.runs) {
      rows.push({
        address: `${project.key}/${run.runId}`,
        projectKey: project.key,
        ...(project.path === undefined ? {} : { projectPath: project.path }),
        run,
      });
    }
  }
  return rows;
}

function isDefaultSort(order: SortOrder): boolean {
  return order.metric === DEFAULT_SORT.metric && order.direction === DEFAULT_SORT.direction;
}

/**
 * Прогоны обзора, отфильтрованные по «и» и упорядоченные по выбранной
 * величине. В порядке по умолчанию прогоны, ждущие человека, стоят первыми:
 * то, что без тебя не сдвинется, не должно тонуть под свежими заходами.
 * Выбранный человеком порядок этим не перебивается.
 */
export function viewRuns<R extends RunLike>(
  projects: readonly ProjectLike<R>[],
  filters: RunFilters,
  order: SortOrder,
  now: number = Date.now(),
): AddressedRun<R>[] {
  const words = queryWords(filters.query);
  const rows = flattenRuns(projects).filter((row) => matchesFilters(row, filters, words));
  const sorted = sortRuns(rows, order, now);
  if (!isDefaultSort(order)) return sorted;
  // Устойчивое разбиение: внутри обеих частей порядок прежний.
  return [...sorted.filter((row) => needsYou(row.run)), ...sorted.filter((row) => !needsYou(row.run))];
}

const SORT_METRICS: readonly SortMetric[] = ['startedAt', 'duration', 'cost', 'tokens'];

/** Вид списка, каким он записан в адресе: фильтры и порядок. */
export interface RunsViewState {
  readonly filters: RunFilters;
  readonly order: SortOrder;
}

/**
 * Вид списка из строки запроса адреса (`?q=…&view=failed&sort=cost`).
 * Незнакомое значение отбрасывается, а не ломает экран: адрес мог быть
 * набран рукой или остаться от прежней версии.
 */
export function parseRunsQuery(search: string): RunsViewState {
  const params = new URLSearchParams(search);
  const text = (name: string): string | undefined => {
    const value = params.get(name);
    return value === null || value === '' ? undefined : value;
  };
  const project = text('project');
  const pipeline = text('pipeline');
  const status = text('status');
  const query = text('q');
  const view = RUN_QUICK_VIEWS.find((candidate) => candidate === params.get('view'));
  const metric = SORT_METRICS.find((candidate) => candidate === params.get('sort'));
  const direction = params.get('dir') === 'asc' ? 'asc' : 'desc';
  return {
    filters: {
      ...(project === undefined ? {} : { project }),
      ...(pipeline === undefined ? {} : { pipeline }),
      ...(status === undefined ? {} : { status }),
      ...(view === undefined ? {} : { view }),
      ...(query === undefined ? {} : { query }),
    },
    order: metric === undefined ? DEFAULT_SORT : { metric, direction },
  };
}

/**
 * Строка запроса для вида списка — без ведущего `?`; пустая для вида по
 * умолчанию, чтобы адрес экрана без фильтров оставался чистым `/runs`.
 */
export function formatRunsQuery(state: RunsViewState): string {
  const params = new URLSearchParams();
  const { filters, order } = state;
  if (filters.query !== undefined && filters.query.trim() !== '') params.set('q', filters.query);
  if (filters.view !== undefined) params.set('view', filters.view);
  if (filters.project !== undefined) params.set('project', filters.project);
  if (filters.pipeline !== undefined) params.set('pipeline', filters.pipeline);
  if (filters.status !== undefined) params.set('status', filters.status);
  if (!isDefaultSort(order)) {
    params.set('sort', order.metric);
    if (order.direction === 'asc') params.set('dir', 'asc');
  }
  return params.toString();
}
