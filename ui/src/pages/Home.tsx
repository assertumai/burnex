import { useEffect, useState, type JSX, type ReactNode } from 'react';

import { declaration as decisionsDeclaration } from '../../../src/parts/ui/screens/decisions/declaration.ts';
import { declaration as proposalsDeclaration } from '../../../src/parts/ui/screens/proposals/declaration.ts';
import { declaration as runsDeclaration } from '../../../src/parts/ui/screens/runs/declaration.ts';
import { declaration as usageDeclaration } from '../../../src/parts/ui/screens/usage/declaration.ts';
import type { RouteTarget } from '../../../src/parts/ui/routes.ts';
import { lastPathSegment, runDuration } from '../../../src/parts/ui/runsView';
import type { Overview, ProposalsStreamEvent, RunOverview } from '../api';
import { pendingProposals, waitingDecisions, type WaitingDecision } from '../attention';
import { RunLaunchDialog } from '../components/RunLaunchDialog';
import { fmtDuration, fmtMoney, fmtRelative, fmtTime } from '../format';
import { missingRouteReason, TargetLink } from '../routeLink';
import { hrefForTarget } from '../router';
import { RUN_TARGET } from '../screens/run';
import { useNow } from '../useNow';
import { Button, EmptyState, Icon, PageHeader, StatusIcon, statusKind, statusLabel } from '@burnex/ui';
import { runListFailureText } from '../failureCause';
import './home.css';

/**
 * Экран «Home» (`ui-dashboard`, «Корень витрины — обзор происходящего»).
 * Отвечает на вопросы человека, открывшего корень, в порядке срочности: что
 * ждёт меня, что идёт сейчас, что сломалось, сколько потрачено за сегодня.
 * Тому, у кого прогонов ещё нет, вместо пустых плиток показан первый шаг —
 * три команды, которые можно скопировать.
 *
 * Данных сверх тех, что каркас и так раздаёт экранам (`overview`,
 * `proposals`), не запрашивает; свёртка — чистые функции ради проверки без
 * DOM. Ссылки — цели маршрутов: отключённый маршрут называет причину на месте.
 */

export interface HomeStats {
  readonly projects: number;
  readonly running: number;
  readonly awaiting: number;
  readonly pendingProposals: number;
  readonly runsToday: number;
  readonly costToday: number;
}

function isToday(iso: string | undefined, now: Date): boolean {
  if (iso === undefined) return false;
  const at = new Date(iso);
  return at.getFullYear() === now.getFullYear() && at.getMonth() === now.getMonth() && at.getDate() === now.getDate();
}

/** Свёртка обзора и очереди предложений в числа полосы состояния — чистая функция ради проверки без DOM. */
export function homeStats(
  overview: Overview | undefined,
  proposals: ProposalsStreamEvent | undefined,
  now: Date = new Date(),
): HomeStats {
  let running = 0;
  let awaiting = 0;
  let runsToday = 0;
  let costToday = 0;
  for (const project of overview?.projects ?? []) {
    for (const run of project.runs) {
      if (run.running) running += 1;
      awaiting += run.awaiting?.length ?? 0;
      if (isToday(run.startedAt, now)) {
        runsToday += 1;
        costToday += run.usage?.costUsd ?? 0;
      }
    }
  }
  return {
    projects: overview?.projects.length ?? 0,
    running,
    awaiting,
    pendingProposals: pendingProposals(proposals),
    runsToday,
    costToday,
  };
}

/** Прогон вместе с проектом, которому он принадлежит. */
export interface HomeRun {
  readonly projectKey: string;
  readonly projectName: string;
  readonly run: RunOverview;
}

/** Сколько недавних отказов показывает обзор и за какой срок они ещё «недавние». */
export const RECENT_FAILURES_LIMIT = 5;
export const RECENT_FAILURES_WINDOW_MS = 7 * 24 * 60 * 60 * 1000;
/** Сколько последних прогонов показывает спокойная главная — когда ничто не требует внимания. */
export const RECENT_RUNS_LIMIT = 5;

export interface HomeView {
  /** Ожидания решения, дольше всех ждущие первыми. */
  readonly waiting: readonly WaitingDecision[];
  /** Идущие и не ждущие человека прогоны, недавно начатые первыми. Оборванные сюда не входят. */
  readonly running: readonly HomeRun[];
  /** Последние отказы за неделю, свежие первыми. Отказ, уже продолжённый возобновлением, сюда не входит. */
  readonly failures: readonly HomeRun[];
  /** Последние завершённые прогоны, свежие первыми, — то, что показать, когда внимания ничто не требует. */
  readonly recent: readonly HomeRun[];
  readonly today: {
    readonly runs: number;
    readonly costUsd: number;
    /** В сумме есть оценка по прейскуранту — сумма печатается с `≈`. */
    readonly estimated: boolean;
    /** Прогонов за сегодня, чья цена ни разу не сообщена: сумма без них неполна. */
    readonly unpriced: number;
  };
  /**
   * Расход идущих прогонов против их объявленных потолков — сумма по тем
   * идущим, у которых потолок есть. Общего потолка расхода у burnex нет:
   * потолок объявляет пайплайн на свой прогон.
   */
  readonly cap: { readonly usedUsd: number; readonly limitUsd: number; readonly runs: number } | undefined;
}

export function homeView(overview: Overview | undefined, now: Date = new Date()): HomeView {
  const running: HomeRun[] = [];
  const failures: HomeRun[] = [];
  const finished: HomeRun[] = [];
  let runs = 0;
  let costUsd = 0;
  let estimated = false;
  let unpriced = 0;
  let capUsed = 0;
  let capLimit = 0;
  let capRuns = 0;

  for (const project of overview?.projects ?? []) {
    const projectName = project.path === undefined ? project.key : lastPathSegment(project.path);
    for (const run of project.runs) {
      const entry: HomeRun = { projectKey: project.key, projectName, run };
      const alive = run.running && !run.abandoned;
      if (alive && (run.awaiting?.length ?? 0) === 0) running.push(entry);
      if (alive && run.costLimitUsd !== undefined) {
        capUsed += run.usage?.costUsd ?? 0;
        capLimit += run.costLimitUsd;
        capRuns += 1;
      }
      if (!run.running && !run.filesGone) finished.push(entry);
      // Отказ, продолженный возобновлением, человека уже не ждёт: его судьбу решает продолжение.
      if ((run.status === 'failed' || run.status === 'budget_exceeded') && run.continuedIn === undefined) {
        const at = new Date(run.finishedAt ?? run.startedAt ?? '').getTime();
        if (!Number.isNaN(at) && now.getTime() - at <= RECENT_FAILURES_WINDOW_MS) failures.push(entry);
      }
      if (isToday(run.startedAt, now)) {
        runs += 1;
        if (run.usage === undefined || run.usage.costUsd === null) unpriced += 1;
        else {
          costUsd += run.usage.costUsd;
          if (run.usage.costSource !== undefined && run.usage.costSource !== 'reported') estimated = true;
        }
      }
    }
  }

  const newest = (a: HomeRun, b: HomeRun): number =>
    (b.run.finishedAt ?? b.run.startedAt ?? '').localeCompare(a.run.finishedAt ?? a.run.startedAt ?? '');
  running.sort((a, b) => (b.run.startedAt ?? '').localeCompare(a.run.startedAt ?? ''));
  failures.sort(newest);
  finished.sort(newest);

  return {
    waiting: waitingDecisions(overview),
    running,
    failures: failures.slice(0, RECENT_FAILURES_LIMIT),
    recent: finished.slice(0, RECENT_RUNS_LIMIT),
    today: { runs, costUsd, estimated, unpriced },
    cap: capRuns === 0 ? undefined : { usedUsd: capUsed, limitUsd: capLimit, runs: capRuns },
  };
}

const screenTarget = (id: string): RouteTarget => ({ kind: 'screen', id });

const RUNS_TARGET = screenTarget(runsDeclaration.id);
const DECISIONS_TARGET = screenTarget(decisionsDeclaration.id);
const PROPOSALS_TARGET = screenTarget(proposalsDeclaration.id);
const USAGE_TARGET = screenTarget(usageDeclaration.id);

/** Адрес документации — единственная внешняя ссылка витрины. */
export const DOCS_URL = 'https://assertumai.github.io/burnex/';

/** Первые шаги: команды в порядке исполнения и что каждая делает. */
export const FIRST_STEPS: readonly { readonly title: string; readonly command: string; readonly detail: string }[] = [
  {
    title: 'Create a pipeline',
    command: 'burnex init',
    detail: 'Run it in your project folder. It writes burnex.yml with a sample job you can edit.',
  },
  {
    title: 'Check it',
    command: 'burnex lint burnex.yml',
    detail: 'Validates the file without running anything, so mistakes surface before they cost tokens.',
  },
  {
    title: 'Run it',
    command: 'burnex run burnex.yml',
    detail: 'The run appears on this page as it goes: jobs, steps, cost, and anything that needs your decision.',
  },
];

/** Команда с кнопкой «скопировать»: набирать её с экрана незачем. */
function CopyCommand({ command }: { readonly command: string }): JSX.Element {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return undefined;
    const timer = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(timer);
  }, [copied]);

  return (
    <div className="home-command">
      <code>{command}</code>
      <Button
        variant="ghost"
        size="sm"
        aria-label={`Copy command: ${command}`}
        onClick={() => {
          void navigator.clipboard?.writeText(command).then(() => setCopied(true));
        }}
      >
        <Icon name={copied ? 'check' : 'copy'} size={14} />
        {copied ? 'Copied' : 'Copy'}
      </Button>
      {/* Исход копирования — и программе чтения: смена подписи кнопки ей не объявляется. */}
      <span className="sr-only" role="status">
        {copied ? 'Copied to clipboard' : ''}
      </span>
    </div>
  );
}

function Onboarding({ actions }: { readonly actions: ReactNode }): JSX.Element {
  return (
    <section className="home-onboarding" aria-labelledby="home-onboarding-title">
      <h2 className="home-onboarding-title" id="home-onboarding-title">
        Run your first pipeline
      </h2>
      <p className="home-onboarding-lead">
        burnex runs pipelines you declare in a YAML file: jobs, their order, and the checks each result must pass. An
        AI agent is one kind of step inside a job. Every run is journaled, and this dashboard shows it live.
      </p>
      <ol className="home-steps">
        {FIRST_STEPS.map((step, index) => (
          <li className="home-step" key={step.command}>
            <span className="home-step-number" aria-hidden="true">
              {index + 1}
            </span>
            <div className="home-step-body">
              <h3 className="home-step-title">{step.title}</h3>
              <CopyCommand command={step.command} />
              <p className="home-step-detail">{step.detail}</p>
            </div>
          </li>
        ))}
      </ol>
      <div className="home-onboarding-actions">
        {actions}
        <a className="home-docs-link" href={DOCS_URL} target="_blank" rel="noreferrer">
          Read the docs
          <Icon name="external-link" size={14} />
          <span className="sr-only">(opens in a new tab)</span>
        </a>
      </div>
    </section>
  );
}

/** Плитка сводки: число и подпись, целиком ссылка туда, где это число раскрыто. */
function Tile({
  value,
  label,
  note,
  target,
  query,
  navigate,
  tone,
}: {
  readonly value: ReactNode;
  readonly label: string;
  readonly note?: ReactNode;
  readonly target: RouteTarget;
  /** Строка запроса адреса цели — вид списка, который откроет плитка. */
  readonly query?: string;
  readonly navigate: (href: string) => void;
  /** `attention` — число ждёт человека; `danger` — число отказов. Без тона плитка нейтральна. */
  readonly tone?: 'attention' | 'danger';
}): JSX.Element {
  const base = hrefForTarget(target);
  const content = (
    <>
      <span className="home-tile-label">{label}</span>
      <span className="home-tile-value">{value}</span>
      {note === undefined ? null : <span className="home-tile-note">{note}</span>}
    </>
  );
  const className = tone === undefined ? 'home-tile' : `home-tile home-tile--${tone}`;
  if (base === undefined) {
    const reason = missingRouteReason(target);
    return (
      <span className={`${className} missing-link`}>
        {content}
        <span className="missing-link-reason">{reason}</span>
      </span>
    );
  }
  const href = query === undefined ? base : `${base}?${query}`;
  return (
    <a
      className={className}
      href={href}
      onClick={(event) => {
        if (event.metaKey || event.ctrlKey || event.button !== 0) return;
        event.preventDefault();
        navigate(href);
      }}
    >
      {content}
    </a>
  );
}

function Section({
  id,
  title,
  count,
  more,
  children,
}: {
  readonly id: string;
  readonly title: string;
  readonly count?: number;
  readonly more?: ReactNode;
  readonly children: ReactNode;
}): JSX.Element {
  return (
    <section className="home-section" aria-labelledby={id}>
      <div className="home-section-head">
        <h2 className="home-section-title" id={id}>
          {title}
          {count === undefined || count === 0 ? null : <span className="home-section-count">{count}</span>}
        </h2>
        {more}
      </div>
      {children}
    </section>
  );
}

function RunLink({
  entry,
  navigate,
  children,
}: {
  readonly entry: { readonly projectKey: string; readonly runId: string };
  readonly navigate: (href: string) => void;
  readonly children: ReactNode;
}): JSX.Element {
  return (
    <TargetLink
      target={RUN_TARGET}
      params={{ projectKey: entry.projectKey, runId: entry.runId }}
      navigate={navigate}
      className="home-row-link"
    >
      {children}
    </TargetLink>
  );
}

function When({ iso, now }: { readonly iso: string | undefined; readonly now: number }): JSX.Element | null {
  if (iso === undefined) return null;
  return (
    <time dateTime={iso} title={fmtTime(iso)}>
      {fmtRelative(iso, now)}
    </time>
  );
}

function pointerText(pointer: RunOverview['current']): string | undefined {
  if (pointer === undefined) return undefined;
  return pointer.step === undefined ? pointer.job : `${pointer.job} › ${pointer.step}`;
}

function money(usd: number, estimated: boolean): string {
  return `${estimated ? '≈' : ''}${usd === 0 ? '$0.00' : fmtMoney(usd)}`;
}

export function Home({
  overview,
  proposals,
  navigate,
}: {
  readonly overview: Overview | undefined;
  readonly proposals: ProposalsStreamEvent | undefined;
  readonly navigate: (href: string) => void;
}): JSX.Element {
  const [launching, setLaunching] = useState(false);
  const view = homeView(overview);
  const proposalsWaiting = pendingProposals(proposals);
  // Идущие длительности тикают сами; без идущего обзор перерисовывается только приходом данных.
  const now = useNow(1000, view.running.length + view.waiting.length > 0);

  const newRun = (
    <Button variant="primary" onClick={() => setLaunching(true)}>
      <Icon name="plus" size={15} />
      New run
    </Button>
  );
  const launchDialog = <RunLaunchDialog open={launching} onClose={() => setLaunching(false)} />;

  if (overview === undefined) {
    return (
      <div className="home">
        <PageHeader title="Home" description="What needs you, what is running, and what it costs." />
        <EmptyState title="Loading…" />
      </div>
    );
  }

  // Обзор показывает только проекты с прогонами: пустой обзор — человек здесь впервые.
  if (overview.projects.length === 0) {
    return (
      <div className="home">
        <PageHeader title="Welcome to burnex" description="A pipeline engine for development with AI agents." />
        {launchDialog}
        <Onboarding actions={newRun} />
      </div>
    );
  }

  const needsCount = view.waiting.length + proposalsWaiting;
  const failuresToday = view.failures.filter((entry) => isToday(entry.run.finishedAt ?? entry.run.startedAt, new Date(now))).length;

  return (
    <div className="home">
      <PageHeader
        title="Home"
        description="What needs you, what is running, and what it costs — across every project the daemon watches."
        actions={newRun}
      />
      {launchDialog}

      <div className="home-tiles">
        <Tile
          label="Needs you"
          value={view.waiting.length}
          note={view.waiting.length === 0 ? 'No run is waiting' : view.waiting.length === 1 ? 'run is waiting' : 'runs are waiting'}
          target={DECISIONS_TARGET}
          navigate={navigate}
          {...(view.waiting.length > 0 ? { tone: 'attention' as const } : {})}
        />
        <Tile label="Running" value={view.running.length} note="right now" target={RUNS_TARGET} query="view=running" navigate={navigate} />
        <Tile
          label="Failed"
          value={view.failures.length}
          note={failuresToday === 0 ? 'in the last 7 days' : `${failuresToday} today`}
          target={RUNS_TARGET}
          query="view=failed"
          navigate={navigate}
          {...(failuresToday > 0 ? { tone: 'danger' as const } : {})}
        />
        <Tile
          label="Spent today (est.)"
          value={money(view.today.costUsd, view.today.estimated)}
          note={
            <>
              {view.today.runs === 1 ? '1 run' : `${view.today.runs} runs`}
              {view.today.unpriced === 0 ? '' : ` · ${view.today.unpriced} without a price`}
            </>
          }
          target={USAGE_TARGET}
          navigate={navigate}
        />
      </div>

      <Section
        id="home-needs-you"
        title="Needs you"
        count={needsCount}
        more={
          view.waiting.length === 0 ? undefined : (
            <TargetLink target={DECISIONS_TARGET} navigate={navigate} className="home-more">
              All decisions
              <Icon name="arrow-right" size={13} />
            </TargetLink>
          )
        }
      >
        {needsCount === 0 ? (
          <p className="home-quiet">
            <StatusIcon kind="success" size={16} />
            Nothing is waiting for you.
          </p>
        ) : (
          <ul className="home-list">
            {view.waiting.map((wait) => (
              <li className="home-row home-row--attention" key={`${wait.projectKey}/${wait.runId}/${wait.waitId}`}>
                <StatusIcon kind="waiting" size={18} />
                <div className="home-row-main">
                  <RunLink entry={wait} navigate={navigate}>
                    {wait.prompt === undefined || wait.prompt === '' ? `Decision at ${wait.step}` : wait.prompt}
                  </RunLink>
                  <div className="home-row-meta">
                    <span>{wait.pipeline || 'unnamed'}</span>
                    <span>{wait.projectName}</span>
                    <span>
                      waiting since <When iso={wait.since} now={now} />
                    </span>
                    {wait.deadline === undefined ? null : (
                      <span>
                        deadline <When iso={wait.deadline} now={now} />
                      </span>
                    )}
                  </div>
                </div>
                <TargetLink target={DECISIONS_TARGET} navigate={navigate} className="sc-button sc-button--primary sc-button--sm home-row-action">
                  Decide
                </TargetLink>
              </li>
            ))}
            {proposalsWaiting === 0 ? null : (
              <li className="home-row">
                <Icon name="inbox" size={18} className="home-row-icon" />
                <div className="home-row-main">
                  <TargetLink target={PROPOSALS_TARGET} navigate={navigate} className="home-row-link">
                    {proposalsWaiting === 1 ? '1 proposal to review' : `${proposalsWaiting} proposals to review`}
                  </TargetLink>
                  <div className="home-row-meta">
                    <span>Changes an agent proposed to a project’s .burnex/ files</span>
                  </div>
                </div>
                <TargetLink target={PROPOSALS_TARGET} navigate={navigate} className="sc-button sc-button--secondary sc-button--sm home-row-action">
                  Review
                </TargetLink>
              </li>
            )}
          </ul>
        )}
      </Section>

      <Section
        id="home-running"
        title="Running now"
        count={view.running.length}
        more={
          view.cap === undefined ? undefined : (
            <span className="home-cap">
              {money(view.cap.usedUsd, false)} of {fmtMoney(view.cap.limitUsd)} budget
              <span className="home-cap-bar" aria-hidden="true">
                <span style={{ width: `${Math.min(100, (view.cap.usedUsd / view.cap.limitUsd) * 100)}%` }} />
              </span>
            </span>
          )
        }
      >
        {view.running.length === 0 ? (
          <p className="home-quiet">No run is in progress.</p>
        ) : (
          <ul className="home-list">
            {view.running.map((entry) => {
              const run = entry.run;
              const where = pointerText(run.current);
              return (
                <li className="home-row" key={`${entry.projectKey}/${run.runId}`}>
                  <StatusIcon kind="running" size={18} />
                  <div className="home-row-main">
                    <RunLink entry={{ projectKey: entry.projectKey, runId: run.runId }} navigate={navigate}>
                      {run.pipeline || 'unnamed'}
                    </RunLink>
                    <div className="home-row-meta">
                      <span>{entry.projectName}</span>
                      {where === undefined ? null : <span className="mono">{where}</span>}
                      {run.wakeAt === undefined ? null : <span>sleeping until {fmtTime(run.wakeAt)}</span>}
                    </div>
                  </div>
                  <div className="home-row-figures">
                    <span className="home-figure" aria-label={`Elapsed ${fmtDuration(runDuration(run, now))}`}>
                      {fmtDuration(runDuration(run, now))}
                    </span>
                    {/* Нулевой расход без потолка — шум: у прогона из одних скриптов цены нет вовсе. */}
                    {run.usage?.costUsd === undefined ||
                    run.usage.costUsd === null ||
                    (run.usage.costUsd === 0 && run.costLimitUsd === undefined) ? null : (
                      <span className="home-figure dim">
                        {money(run.usage.costUsd, false)}
                        {run.costLimitUsd === undefined ? '' : ` of ${fmtMoney(run.costLimitUsd)}`}
                      </span>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </Section>

      <Section
        id="home-failures"
        title="Recent failures"
        count={view.failures.length}
        more={
          view.failures.length === 0 ? undefined : (
            <a
              className="home-more"
              href={`${hrefForTarget(RUNS_TARGET) ?? ''}?view=failed`}
              onClick={(event) => {
                const base = hrefForTarget(RUNS_TARGET);
                if (base === undefined || event.metaKey || event.ctrlKey || event.button !== 0) return;
                event.preventDefault();
                navigate(`${base}?view=failed`);
              }}
            >
              All failed runs
              <Icon name="arrow-right" size={13} />
            </a>
          )
        }
      >
        {view.failures.length === 0 ? (
          <p className="home-quiet">No run failed in the last 7 days.</p>
        ) : (
          <ul className="home-list">
            {view.failures.map((entry) => {
              const run = entry.run;
              const where = pointerText(run.failure);
              const interrupted = run.interrupted === true || run.abandoned;
              const text = runListFailureText(run);
              return (
                <li className="home-row" key={`${entry.projectKey}/${run.runId}`}>
                  <StatusIcon kind={interrupted ? 'canceled' : 'failed'} size={18} label={interrupted ? 'Interrupted' : 'Failed'} />
                  <div className="home-row-main">
                    <RunLink entry={{ projectKey: entry.projectKey, runId: run.runId }} navigate={navigate}>
                      {run.pipeline || 'unnamed'}
                    </RunLink>
                    <div className="home-row-meta">
                      <span>{entry.projectName}</span>
                      {where === undefined ? null : <span className="mono">{where}</span>}
                      {text === undefined ? null : <span className="home-reason">{text}</span>}
                    </div>
                  </div>
                  <div className="home-row-figures">
                    <span className="home-figure dim">
                      <When iso={run.finishedAt ?? run.startedAt} now={now} />
                    </span>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </Section>

      {/*
        Спокойная главная — не пустая: когда ничто не ждёт, не идёт и не
        сломалось, последние прогоны показывают, что burnex работал.
      */}
      {needsCount > 0 || view.running.length > 0 || view.failures.length > 0 || view.recent.length === 0 ? null : (
        <Section
          id="home-recent"
          title="Recent runs"
          count={view.recent.length}
          more={
            <TargetLink target={RUNS_TARGET} navigate={navigate} className="home-more">
              All runs
              <Icon name="arrow-right" size={13} />
            </TargetLink>
          }
        >
          <ul className="home-list">
            {view.recent.map((entry) => {
              const run = entry.run;
              const kind = run.allSkipped === true ? 'skipped' : statusKind(run.status);
              const word = run.allSkipped === true ? 'Nothing ran' : statusLabel(run.status ?? 'unknown');
              return (
                <li className="home-row" key={`${entry.projectKey}/${run.runId}`}>
                  <StatusIcon kind={kind} size={18} label={word} />
                  <div className="home-row-main">
                    <RunLink entry={{ projectKey: entry.projectKey, runId: run.runId }} navigate={navigate}>
                      {run.pipeline || 'unnamed'}
                    </RunLink>
                    <div className="home-row-meta">
                      <span>{entry.projectName}</span>
                      <span>{word.toLowerCase()}</span>
                      {run.durationMs === undefined ? null : <span>{fmtDuration(run.durationMs)}</span>}
                    </div>
                  </div>
                  <div className="home-row-figures">
                    <span className="home-figure dim">
                      <When iso={run.finishedAt ?? run.startedAt} now={now} />
                    </span>
                  </div>
                </li>
              );
            })}
          </ul>
        </Section>
      )}
    </div>
  );
}
