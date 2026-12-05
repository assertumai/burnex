import { useCallback, useEffect, useState, type JSX, type ReactNode } from 'react';

import {
  fetchSchedule,
  launchRun,
  setScheduleEntryPaused,
  setScheduleService,
  type ProjectScheduleView,
  type ScheduleDecision,
  type ScheduleEntryView,
  type SchedulePipelineError,
  type ScheduleOverview,
  type SchedulePipelineView,
  type TriggerServiceView,
} from '../api';
import { RunLaunchDialog } from '../components/RunLaunchDialog';
import { failureDetails, failurePlace, groupFailures } from '../failureGroups';
import { fmtRelative, fmtTime } from '../format';
import { TargetLink } from '../routeLink';
import type { LaunchPrefill } from '../runLaunch';
import { RUN_TARGET } from '../screens/run';
import { runHref } from '../runTargets';
import { useNow } from '../useNow';
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Button,
  ConfirmDialog,
  EmptyState,
  ErrorState,
  PageHeader,
  StatusBadge,
  Switch,
  toast,
} from '@burnex/ui';
import './schedule.css';

/**
 * Экран «Schedule» (`ui-schedule-view`, `schedule-catchup-and-keep-awake`):
 * какие пайплайны стоят на расписании, когда ближайший момент, чем кончился
 * последний — и работает ли сервис, который их запускает.
 *
 * Фокус экрана — строка состояния сервиса: срабатывают ли расписания сейчас.
 * Ниже — записи; выражение и пояс приглушены под именем пайплайна, а не
 * вынесены в равноправные колонки. Выражение правится только в документе
 * пайплайна: экран меняет лишь состояние пользователя — общий выключатель и
 * паузу записи (`~/.burnex/triggers.json`), — и запускает пайплайн сейчас.
 */

const PAGE_TITLE = 'Schedule';
const PAGE_DESCRIPTION = 'Pipelines that start on a cron schedule declared in the pipeline file.';

/** Короткий хвост идентификатора прогона — как в списке прогонов. */
function shortRun(runId: string): string {
  return runId.slice(runId.lastIndexOf('-') + 1);
}

/**
 * Время с подсказкой точного момента: относительное — для взгляда, точное — по
 * наведению. Ближайший момент в пределах минуты — «in <1m», а не «just now».
 */
function When({ iso, now }: { readonly iso: string; readonly now: number }): JSX.Element {
  return (
    <time dateTime={iso} title={fmtTime(iso)}>
      {Date.parse(iso) > now && Date.parse(iso) - now < 45_000 ? 'in <1m' : fmtRelative(iso, now)}
    </time>
  );
}

const SKIP_REASON: Readonly<Record<NonNullable<ScheduleDecision['reason']>, string>> = {
  overlap: 'previous run still running',
  paused: 'entry paused',
  reset_window: 'usage limit not reset yet',
  missed: 'older than the catch-up window',
  launch_failed: 'could not start',
};

interface Handlers {
  readonly navigate: (href: string) => void;
  readonly onRun?: (projectKey: string, pipeline: SchedulePipelineView) => void;
  readonly onPause?: (entry: ScheduleEntryView, paused: boolean) => void;
}

function RunLink({ projectKey, runId, navigate }: { readonly projectKey: string; readonly runId: string; readonly navigate: (href: string) => void }): JSX.Element {
  return (
    <TargetLink target={RUN_TARGET} params={{ projectKey, runId }} navigate={navigate} className="mono">
      {shortRun(runId)}
    </TargetLink>
  );
}

/** Последнее срабатывание: решение сервиса, а без него — последний прогон, помеченный расписанием. */
function LastCell({
  entry,
  projectKey,
  now,
  navigate,
}: {
  readonly entry: ScheduleEntryView;
  readonly projectKey: string;
  readonly now: number;
  readonly navigate: (href: string) => void;
}): JSX.Element {
  const decision = entry.lastDecision;
  const run = entry.lastRun;

  if (decision !== undefined && decision.outcome !== 'fired') {
    const reason = decision.reason === undefined ? undefined : SKIP_REASON[decision.reason];
    return (
      <div className="schedule-last">
        <StatusBadge size="sm" kind={decision.outcome === 'failed' ? 'failed' : 'skipped'} label={decision.outcome === 'failed' ? 'Launch failed' : 'Skipped'} />
        <span className="schedule-meta">
          {reason}
          {decision.reason === 'overlap' && decision.runId !== undefined ? (
            <>
              {' '}
              (<RunLink projectKey={projectKey} runId={decision.runId} navigate={navigate} />)
            </>
          ) : null}{' '}
          · <When iso={decision.at} now={now} />
        </span>
      </div>
    );
  }

  const runId = decision?.runId ?? run?.runId;
  if (runId === undefined) {
    if (decision !== undefined) {
      return (
        <div className="schedule-last">
          <StatusBadge size="sm" kind="queued" label="Started" />
          <span className="schedule-meta">
            <When iso={decision.at} now={now} />
          </span>
        </div>
      );
    }
    return <span className="schedule-never">Never</span>;
  }

  const status = run !== undefined && run.runId === runId ? run.status : undefined;
  const catchup = decision?.catchup ?? (run?.runId === runId ? run.catchup : false);
  const at = decision?.at ?? run?.moment;
  return (
    <div className="schedule-last">
      <StatusBadge size="sm" status={status ?? 'running'} />
      <span className="schedule-meta">
        <RunLink projectKey={projectKey} runId={runId} navigate={navigate} />
        {at === undefined ? null : (
          <>
            {' '}
            · <When iso={at} now={now} />
          </>
        )}
        {catchup === true ? ' · catch-up' : null}
      </span>
    </div>
  );
}

function NextCell({ entry, now, enabled }: { readonly entry: ScheduleEntryView; readonly now: number; readonly enabled: boolean }): JSX.Element {
  if (entry.error !== undefined) return <span className="schedule-error">{entry.error}</span>;
  // Запись на паузе не сработает: ближайший момент был бы неправдой.
  if (entry.paused) return <span className="schedule-never">Paused</span>;
  if (entry.next === undefined) return <span className="schedule-never">—</span>;
  const off = !enabled;
  return (
    <div className={off ? 'schedule-next schedule-next--off' : 'schedule-next'}>
      <When iso={entry.next} now={now} />
      <span className="schedule-meta">{fmtTime(entry.next)}</span>
    </div>
  );
}

/** Последний сегмент пути проекта; корень и пустой путь — как есть. */
function projectBaseName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, '');
  const name = trimmed.slice(Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\')) + 1);
  return name === '' ? path : name;
}

/** Имя строки: `name:` документа, без него — имя файла. */
function pipelineTitle(pipeline: SchedulePipelineView): string {
  return pipeline.name ?? pipeline.pipeline.slice(pipeline.pipeline.lastIndexOf('/') + 1);
}

function EntryRow({
  project,
  pipeline,
  entry,
  now,
  enabled,
  handlers,
}: {
  readonly project: ProjectScheduleView;
  readonly pipeline: SchedulePipelineView;
  readonly entry: ScheduleEntryView;
  readonly now: number;
  readonly enabled: boolean;
  readonly handlers: Handlers;
}): JSX.Element {
  const { onRun, onPause, navigate } = handlers;
  const address = pipeline.pipeline;
  return (
    <tr className={entry.paused ? 'schedule-row schedule-row--paused' : 'schedule-row'}>
      <td className="schedule-cell schedule-cell--name" data-label="Pipeline">
        <div className="schedule-name">
          <span className="schedule-pipeline" title={address}>
            {pipelineTitle(pipeline)}
          </span>
        </div>
        <span className="schedule-meta mono">
          {entry.cron ?? '—'}
          {entry.timezone === undefined ? null : ` · ${entry.timezone}${entry.defaultTimezone ? ' (machine)' : ''}`}
        </span>
        <span className="schedule-meta schedule-file mono">{address}</span>
      </td>
      <td className="schedule-cell" data-label="Next">
        <NextCell entry={entry} now={now} enabled={enabled} />
      </td>
      <td className="schedule-cell" data-label="Last">
        <LastCell entry={entry} projectKey={project.projectKey} now={now} navigate={navigate} />
      </td>
      {onRun === undefined && onPause === undefined ? null : (
        <td className="schedule-cell schedule-actions">
          {onPause === undefined || entry.key === undefined ? null : (
            <Button
              size="sm"
              variant="ghost"
              aria-label={`${entry.paused ? 'Resume' : 'Pause'} ${address} entry ${entry.index}`}
              onClick={() => onPause(entry, !entry.paused)}
            >
              {entry.paused ? 'Resume' : 'Pause'}
            </Button>
          )}
          {onRun === undefined ? null : (
            // Пайплайн без обязательных входов запускается сразу; с ними —
            // формой запуска, и многоточие в подписи говорит, что будет вопрос.
            <Button size="sm" variant="secondary" aria-label={`Run ${address} now`} onClick={() => onRun(project.projectKey, pipeline)}>
              {pipeline.needsInputs === false ? 'Run now' : 'Run now…'}
            </Button>
          )}
        </td>
      )}
    </tr>
  );
}

function FailureDetails({ failure }: { readonly failure: Partial<SchedulePipelineError> }): JSX.Element {
  const { errorFile, errorAt, errorHint } = failure;
  return (
    <>
      {errorFile === undefined && errorAt === undefined ? null : (
        <AlertDescription>
          where: {errorFile === undefined ? null : <span className="mono">{errorFile}</span>}
          {errorFile === undefined || errorAt === undefined ? null : ' · '}
          {errorAt === undefined ? null : <span className="mono">{errorAt}</span>}
        </AlertDescription>
      )}
      {errorHint === undefined ? null : <AlertDescription>{errorHint}</AlertDescription>}
    </>
  );
}

function ProjectSection({
  project,
  now,
  enabled,
  handlers,
}: {
  readonly project: ProjectScheduleView;
  readonly now: number;
  readonly enabled: boolean;
  readonly handlers: Handlers;
}): JSX.Element {
  const actions = handlers.onRun !== undefined || handlers.onPause !== undefined;
  return (
    <section className="schedule-project">
      {/* Имя проекта — заголовком, полный путь — тихо рядом: длинный путь не спорит с таблицей. */}
      <h2 className="schedule-project-head" title={project.projectPath}>
        <span className="schedule-project-name">{projectBaseName(project.projectPath)}</span>
        <span className="schedule-project-path">{project.projectPath}</span>
      </h2>

      {project.pipelines.length === 0 ? null : (
        <table className="schedule-table">
          <thead>
            <tr>
              <th>Pipeline</th>
              <th>Next</th>
              <th>Last</th>
              {actions ? (
                <th>
                  <span className="schedule-sr">Actions</span>
                </th>
              ) : null}
            </tr>
          </thead>
          <tbody>
            {project.pipelines.flatMap((pipeline) =>
              pipeline.entries.map((entry) => (
                <EntryRow
                  key={`${pipeline.pipeline}:${entry.index}`}
                  project={project}
                  pipeline={pipeline}
                  entry={entry}
                  now={now}
                  enabled={enabled}
                  handlers={handlers}
                />
              )),
            )}
          </tbody>
        </table>
      )}

      {project.pipelineErrors.map((failure) => (
        <Alert key={failure.pipeline} variant="destructive" className="schedule-pipeline-error">
          <AlertTitle>
            <span className="mono">{failure.pipeline}</span> could not be read
          </AlertTitle>
          <AlertDescription>{failure.error}</AlertDescription>
          <FailureDetails failure={failure} />
        </Alert>
      ))}
    </section>
  );
}

/**
 * Строка сервиса — фокус экрана: срабатывают ли расписания прямо сейчас и
 * почему. Выключатель — здесь же, одним элементом; подробности (окно догона,
 * keep_awake) — приглушённой строкой под ним.
 */
function ServiceBar({
  service,
  now,
  onService,
}: {
  readonly service: TriggerServiceView;
  readonly now: number;
  readonly onService?: (enabled: boolean) => void;
}): JSX.Element {
  if (!service.present) {
    return (
      <Alert className="schedule-service">
        <AlertTitle>No trigger service</AlertTitle>
        <AlertDescription>Schedules are declared, but nothing fires them here.</AlertDescription>
      </Alert>
    );
  }

  let title: string;
  let detail: ReactNode;
  if (!service.running) {
    title = 'Schedules do not fire here';
    detail = 'This dashboard runs without the trigger service. Schedules fire only in the daemon started by burnex up.';
  } else if (!service.enabled) {
    title = 'Schedules are off';
    detail = 'Nothing starts on schedule. Turn them on to start pipelines at their next moment.';
  } else {
    title = 'Schedules are on';
    detail = (
      <>
        They fire only while the daemon is running — it is running since{' '}
        {service.since === undefined ? 'its start' : <When iso={service.since} now={now} />}.
      </>
    );
  }

  const fine =
    service.running && service.enabled
      ? `Moments missed while the daemon was down are caught up within ${service.maxCatchupHours} h.${service.keepAwake ? ' The Mac is kept awake during scheduled runs.' : ''}`
      : undefined;

  return (
    <section
      className={`schedule-service schedule-service--${service.running && service.enabled ? 'on' : 'off'}`}
      aria-label="Trigger service"
    >
      <div className="schedule-service-text">
        <h2 className="schedule-service-title">{title}</h2>
        <p className="schedule-service-detail">{detail}</p>
        {fine === undefined ? null : <p className="schedule-meta">{fine}</p>}
      </div>
      {onService === undefined || !service.running ? null : service.enabled ? (
        <label className="schedule-service-switch">
          <span>On</span>
          <Switch checked aria-label="Schedules on" onCheckedChange={() => onService(false)} />
        </label>
      ) : (
        <Button variant="primary" onClick={() => onService(true)}>
          Turn on schedules
        </Button>
      )}
    </section>
  );
}

function decisionText(decision: ScheduleDecision): string {
  if (decision.outcome === 'fired') return decision.catchup === true ? 'Started (catch-up)' : 'Started';
  if (decision.outcome === 'failed') return `Launch failed${decision.detail === undefined ? '' : `: ${decision.detail}`}`;
  return `Skipped: ${decision.reason === undefined ? 'unknown reason' : SKIP_REASON[decision.reason]}`;
}

/** Журнал решений — свёрнут: он нужен, когда спрашивают «почему ночью ничего не было». */
function Activity({
  recent,
  now,
  navigate,
}: {
  readonly recent: readonly ScheduleDecision[];
  readonly now: number;
  readonly navigate: (href: string) => void;
}): JSX.Element | null {
  if (recent.length === 0) return null;
  return (
    <details className="schedule-activity">
      <summary>Recent activity ({recent.length})</summary>
      <ul>
        {recent.map((decision, index) => (
          <li key={`${decision.at}:${decision.key}:${index}`}>
            <When iso={decision.at} now={now} />
            <span className="schedule-activity-pipeline mono">{decision.pipeline.slice(decision.pipeline.lastIndexOf('/') + 1)}</span>
            <span>{decisionText(decision)}</span>
            {decision.runId === undefined ? null : <RunLink projectKey={decision.projectKey} runId={decision.runId} navigate={navigate} />}
          </li>
        ))}
      </ul>
    </details>
  );
}

/** Разметка по готовому ответу — отдельно от загрузки, чтобы проверяться статическим рендером. */
export function ScheduleList({
  overview,
  navigate = () => undefined,
  onRun,
  onPause,
  onService,
  now = Date.parse(overview.generatedAt) || Date.now(),
}: {
  readonly overview: ScheduleOverview;
  readonly navigate?: (href: string) => void;
  /** Запуск пайплайна строки сейчас; без него кнопки нет. */
  readonly onRun?: (projectKey: string, pipeline: SchedulePipelineView) => void;
  /** Пауза записи; без него кнопки нет. */
  readonly onPause?: (entry: ScheduleEntryView, paused: boolean) => void;
  /** Общий выключатель; без него экран только показывает состояние. */
  readonly onService?: (enabled: boolean) => void;
  readonly now?: number;
}): JSX.Element {
  const service = overview.service;
  const enabled = service.present && service.enabled && service.running;
  const handlers: Handlers = {
    navigate,
    ...(onRun === undefined ? {} : { onRun }),
    ...(onPause === undefined ? {} : { onPause }),
  };
  // Проект, чья конфигурация не читается, — одной записью на одинаковую беду:
  // сломанный общий файл иначе повторил бы одну и ту же фразу у каждого проекта.
  const broken = groupFailures(
    overview.projects.filter((project) => project.error !== undefined),
    (project) => project,
  );
  const scheduled = overview.projects.filter(
    (project) => project.error === undefined && (project.pipelines.length > 0 || project.pipelineErrors.length > 0),
  );
  const quiet = overview.projects.filter(
    (project) => project.error === undefined && project.pipelines.length === 0 && project.pipelineErrors.length === 0,
  ).length;
  return (
    <>
      <ServiceBar service={service} now={now} {...(onService === undefined ? {} : { onService })} />
      {broken.map((group) => {
        const place = failurePlace(group.failure);
        return (
          <ErrorState
            key={`${group.failure.error}:${place ?? ''}`}
            size="compact"
            className="schedule-broken"
            title={
              group.items.length === 1
                ? `Schedules of ${projectBaseName(group.items[0]?.projectPath ?? '')} can’t be read`
                : `Schedules of ${group.items.length} projects can’t be read`
            }
            description={
              <>
                The configuration does not load
                {place === undefined ? '.' : <>: <span className="mono">{place}</span></>}
              </>
            }
            details={<pre className="schedule-broken-details">{failureDetails(group.failure)}</pre>}
          />
        );
      })}
      {scheduled.length === 0 && broken.length === 0 ? (
        <EmptyState
          title="No schedules yet"
          description="Declare triggers.schedule in a pipeline file; the daemon lists schedules of the projects whose runs it can see."
        />
      ) : (
        <>
          {scheduled.map((project) => (
            <ProjectSection key={project.projectKey} project={project} now={now} enabled={enabled} handlers={handlers} />
          ))}
          {quiet === 0 ? null : (
            <p className="schedule-quiet">
              {quiet === 1 ? '1 project has no schedules.' : `${quiet} projects have no schedules.`}
            </p>
          )}
        </>
      )}
      <Activity recent={overview.recent ?? []} now={now} navigate={navigate} />
    </>
  );
}

export function Schedule({ navigate }: { readonly navigate: (href: string) => void }): JSX.Element {
  const [overview, setOverview] = useState<ScheduleOverview | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [launch, setLaunch] = useState<LaunchPrefill | undefined>(undefined);
  const [confirmOff, setConfirmOff] = useState(false);
  const [busy, setBusy] = useState(false);
  const now = useNow(30_000, overview !== undefined);

  const load = useCallback(() => {
    fetchSchedule()
      .then((data) => {
        setOverview(data);
        setError(undefined);
      })
      .catch((failure: Error) => setError(failure.message));
  }, []);

  // Решения сервиса приходят раз в минуту: экран перечитывается в том же ритме.
  useEffect(() => {
    load();
    const timer = setInterval(load, 60_000);
    return () => clearInterval(timer);
  }, [load]);

  const changeService = (enabled: boolean): void => {
    setBusy(true);
    setScheduleService(enabled)
      .then(() => {
        toast({ title: enabled ? 'Schedules are on' : 'Schedules are off', variant: 'success' });
        load();
      })
      .catch((failure: Error) => toast({ title: 'Could not change schedules', description: failure.message, variant: 'error' }))
      .finally(() => {
        setBusy(false);
        setConfirmOff(false);
      });
  };

  /**
   * «Run now»: пайплайн без обязательных входов запускается сразу и страница
   * ведёт на новый прогон; с ними — открывается форма запуска с ним.
   */
  const runNow = (projectKey: string, pipeline: SchedulePipelineView): void => {
    if (pipeline.needsInputs !== false) {
      setLaunch({ projectKey, pipeline: pipeline.pipeline });
      return;
    }
    const name = pipeline.name ?? pipeline.pipeline;
    launchRun({ project: projectKey, pipeline: pipeline.pipeline })
      .then((accepted) => {
        const href = accepted.runId === undefined ? undefined : runHref(projectKey, accepted.runId);
        if (href !== undefined) {
          navigate(href);
          return;
        }
        toast({ title: `Started ${name}`, variant: 'success' });
        load();
      })
      .catch((failure: Error) => toast({ title: `Could not start ${name}`, description: failure.message, variant: 'error' }));
  };

  const pause = (entry: ScheduleEntryView, paused: boolean): void => {
    if (entry.key === undefined) return;
    setScheduleEntryPaused(entry.key, paused)
      .then(() => {
        toast({ title: paused ? 'Entry paused' : 'Entry resumed', variant: 'success' });
        load();
      })
      .catch((failure: Error) => toast({ title: 'Could not change the entry', description: failure.message, variant: 'error' }));
  };

  return (
    <>
      <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} />
      {error !== undefined ? (
        <Alert variant="destructive">
          <AlertTitle>Could not load schedule</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      ) : null}
      {overview === undefined ? (
        error === undefined ? <EmptyState title="Loading…" /> : null
      ) : (
        <ScheduleList
          overview={overview}
          navigate={navigate}
          now={now}
          onRun={runNow}
          onPause={pause}
          onService={(enabled) => (enabled ? changeService(true) : setConfirmOff(true))}
        />
      )}
      <ConfirmDialog
        open={confirmOff}
        onOpenChange={setConfirmOff}
        title="Turn schedules off?"
        description="No pipeline starts on schedule until you turn them back on. Moments that pass meanwhile are not caught up."
        confirmLabel="Turn off"
        busy={busy}
        onConfirm={() => changeService(false)}
      />
      <RunLaunchDialog
        open={launch !== undefined}
        {...(launch === undefined ? {} : { preselect: launch })}
        onClose={() => setLaunch(undefined)}
        navigate={navigate}
      />
    </>
  );
}
