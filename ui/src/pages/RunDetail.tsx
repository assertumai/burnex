import { useEffect, useRef, useState, type JSX, type ReactNode } from 'react';

import {
  Alert,
  AlertDescription,
  AlertTitle,
  Badge,
  Button,
  EmptyState,
  Icon,
  StatusBadge,
  StatusIcon,
  statusKind,
  statusLabel,
  Tooltip,
  toast,
  type StatusKind,
} from '@burnex/ui';
import { fetchRun, resumeRun, type GraphNode, type JobLoop, type JobSnapshot, type JournalProblem, type RunSnapshot, type ServiceSnapshot, type StepSnapshot } from '../api';
import { costTitle, fmtCost, fmtDuration, fmtMoney, fmtRelative, fmtSpan, fmtTime, fmtTokens } from '../format';
import { CancelRunButton } from '../components/CancelRun';
import { Cost } from '../components/Cost';
import { FileView } from '../components/FileView';
import { GateCard } from '../components/GateCard';
import { decidedText } from '../gate';
import { JobGraph } from '../components/JobGraph';
import { RunLaunchDialog } from '../components/RunLaunchDialog';
import { RunTimeline } from '../components/RunTimeline';
import { StepOutput } from '../components/StepOutput';
import { DiscussFeedPanel } from '../components/DiscussFeed';
import { ReviewFeedPanel } from '../components/ReviewFeed';
import { ShadowBadge } from '../components/ShadowBadge';
import { isEngineProse, runFailureWords, stepFailureWords } from '../failureCause';
import { EngineMessage } from '../components/EngineMessage';
import { stripAnsi } from '../logView';
import { TargetLink } from '../routeLink';
import { RUNS_SCREEN, runHref, runsHref } from '../runTargets';
import {
  activityLine,
  awaitingSteps,
  budgetMeters,
  failureWhere,
  interruptedStep,
  jobStateIn,
  mapViewSearch,
  parseMapView,
  outputOpenByDefault,
  parseSelection,
  pickFocus,
  relaunchPrefill,
  resolveFocus,
  resumeCommand,
  resumeJob,
  runElapsedMs,
  runState,
  selectionSearch,
  shortRunId,
  stepGroups,
  stepStateIn,
  type BudgetMeter,
  type MapView,
  type RunFocus,
  type RunSelection,
} from '../runView';
import { useNow } from '../useNow';
import './runDetail.css';

/**
 * Страница прогона в три уровня (P03 «three-region run page»):
 *
 * 1. Шапка — что это за прогон и в каком он состоянии: имя, слово состояния,
 *    длительность и стоимость крупно, остальное приглушённой строкой.
 * 2. Одна вещь, важная сейчас, — визуально главная: полоса отказа, карточка
 *    решения или строка текущей работы живого прогона.
 * 3. Подробности работы и шага — тише: граф (или шкала времени) как карта,
 *    под ним компактный список шагов выбранной работы и один выбранный шаг.
 *
 * Внутренности движка (файлы шага, разрез контекста, поля вида шага, вход и
 * выход работы) спрятаны за «Details»: по умолчанию глаз не разбегается.
 */

/**
 * Сколько ждать снимка из живого потока, прежде чем спросить его запросом.
 *
 * Демон присылает событие `run` сразу при подписке (`src/parts/ui/server.ts`), так
 * что в обычной жизни этот срок не истекает и лишнего круга по сети не
 * возникает вовсе. Он нужен на случаи, когда события не будет: прогона нет,
 * поток не установился, демон занят, — там читателю нужен внятный ответ, а не
 * вечное «Loading…».
 */
const FALLBACK_DELAY_MS = 400;

/** Длинная команда шага сворачивается до двух строк — дальше по щелчку. */
const COMMAND_CLAMP_CHARS = 160;

/**
 * Расхождение объявленной и исполнявшейся моделей — либо `undefined`, когда
 * его называть незачем: сводки нет, или все попытки прошли объявленной
 * моделью (design.md, Решение 5).
 *
 * Попытка без названной модели входит в сравнение как отдельное значение, а
 * не как объявленная: движок не подменяет одно другим, и карточка не должна
 * подменять их тоже (ui-dashboard: «Модель попытки не назначалась»).
 *
 * Схлопываются только подряд идущие повторы, а не значение целиком: экран
 * показывает факт по порядку попыток, и возврат к прежней модели (opus →
 * sonnet → opus) — это событие, а не дубль. Множество на его месте показало бы
 * «opus → sonnet», то есть эскалацию, которой не было.
 */
function attemptModelsNote(step: StepSnapshot): string | undefined {
  if (step.attemptModels.length === 0) return undefined;
  const NO_MODEL = 'model not named';
  const executed: string[] = [];
  for (const attempt of step.attemptModels) {
    const label = attempt.model ?? NO_MODEL;
    if (executed[executed.length - 1] !== label) executed.push(label);
  }
  if (executed.length === 1 && executed[0] === step.model) return undefined;

  const executedLabel = executed.join(' → ');
  return step.model === undefined
    ? `executed with: ${executedLabel} (no model declared)`
    : `declared ${step.model} · executed with: ${executedLabel}`;
}

/**
 * Проход, который показывает карточка работы. `picked` пуст, пока читатель не
 * выбирал прошлый проход: тогда карточка идёт за последним, и новый проход,
 * пришедший живым потоком, переключает показ на себя. Выбранный проход, чей
 * каталог исчез, тоже уступает последнему.
 */
export function shownPass(loop: JobLoop, picked: number | undefined): number | undefined {
  const last = loop.passes.at(-1);
  return picked !== undefined && loop.passes.includes(picked) ? picked : last;
}

/**
 * Проход для запроса вывода шага. Для последнего он не передаётся вовсе:
 * демон и так отдаёт последний, и поведение идущего прохода остаётся прежним.
 */
export function stepPass(loop: JobLoop | undefined, picked: number | undefined): number | undefined {
  if (loop === undefined) return undefined;
  const shown = shownPass(loop, picked);
  return shown === loop.passes.at(-1) ? undefined : shown;
}

/**
 * Ключ вывода шага: меняется вместе с показанным проходом, включая последний.
 * Одного `stepPass` для сброса мало: когда последний проход сменяется новым,
 * он остаётся пустым, и накопленный вывод и смещения прежнего прохода
 * дописывались бы файлом нового, а дочитанный опрос не перезапустился бы.
 */
export function stepOutputKey(loop: JobLoop | undefined, picked: number | undefined): string {
  const shown = loop === undefined ? undefined : shownPass(loop, picked);
  return shown === undefined ? 'last' : `pass-${shown}`;
}

/**
 * Объяснение беды чтения журнала — вместо пустого имени пайплайна и пустого
 * списка работ. Три беды называются тремя разными словами: у расхождения
 * версий лекарство есть, у журнала прежней формы и у порчи файла — нет, и
 * предлагать перезапуск там, где он не поможет, значит врать подсказкой.
 */
function ProblemNotice({ problem }: { readonly problem: JournalProblem }): JSX.Element {
  const at = problem.at === undefined ? '' : `, ${problem.at}`;
  const place = `${problem.file}${at}: ${problem.detail}`;

  if (problem.kind === 'version-skew') {
    const journal =
      problem.journalFormat === undefined ? 'a newer journal format than known' : `journal format ${problem.journalFormat}`;
    return (
      <Alert variant="warning" className="notice">
        <AlertTitle>Reader is out of date</AlertTitle>
        <AlertDescription>
          This run was written with {journal}, but this dashboard only knows format {problem.readerFormat} (
          {place}). Restart the daemon with <code>burnex down && burnex up</code>.
        </AlertDescription>
      </Alert>
    );
  }

  if (problem.kind === 'legacy-journal') {
    return (
      <Alert variant="warning" className="notice">
        <AlertTitle>Legacy journal</AlertTitle>
        <AlertDescription>
          This run was written with journal format {problem.journalFormat}, but this dashboard knows format{' '}
          {problem.readerFormat}: that record no longer exists in the current schemas ({place}). The run was
          written by an older build — restarting the daemon will not make it readable.
        </AlertDescription>
      </Alert>
    );
  }

  return (
    <Alert variant="destructive">
      <AlertTitle>{problem.kind === 'missing' ? 'File not found' : 'File is corrupted'}</AlertTitle>
      <AlertDescription>{place}</AlertDescription>
    </Alert>
  );
}

/**
 * Возобновление с этой работы. Предстартовую проверку делает демон, поэтому
 * отказ приходит ответом и остаётся рядом с кнопкой целой фразой; принятый
 * запрос называет новый прогон, и страница ведёт на него.
 */
export interface ResumeNote {
  readonly text: string;
  readonly failed: boolean;
  /** Новый прогон, если демон успел его назвать. */
  readonly runId?: string;
}

/** Нажатие кнопки как данные: отказ демона становится заметкой, а не исключением. */
export async function requestResume(
  address: string,
  jobId: string,
  resume: typeof resumeRun = resumeRun,
): Promise<ResumeNote> {
  try {
    const accepted = await resume({ run: address, from: jobId });
    return {
      text: `Started a new run resumed from ${jobId}.`,
      failed: false,
      ...(accepted.runId === undefined ? {} : { runId: accepted.runId }),
    };
  } catch (cause) {
    return { text: cause instanceof Error ? cause.message : String(cause), failed: true };
  }
}

/** Хлебные крошки: список прогонов, пайплайн, этот прогон. */
function Breadcrumb({
  pipeline,
  shortId,
  navigate,
}: {
  readonly pipeline: string | undefined;
  readonly shortId: string;
  readonly navigate: (href: string) => void;
}): JSX.Element {
  return (
    <nav className="run-crumbs" aria-label="Breadcrumb">
      <ol>
        <li>
          <TargetLink target={RUNS_SCREEN} navigate={navigate}>
            Runs
          </TargetLink>
        </li>
        {pipeline === undefined || pipeline === '' ? null : (
          <li className="run-crumb-pipeline" title={pipeline}>
            <span>{pipeline}</span>
          </li>
        )}
        <li aria-current="page" className="mono">
          {shortId}
        </li>
      </ol>
    </nav>
  );
}

/** Подсказка к оценке стоимости — по-английски, как всё на экране. */
function costTitleEn(source: string | undefined, asOf: string | undefined): string | undefined {
  if (costTitle(source, asOf) === undefined) return undefined;
  const what = source === 'catalog' ? 'estimated from the price catalog' : 'partly reported, partly estimated from the price catalog';
  return asOf === undefined ? what : `${what} as of ${asOf}`;
}

/**
 * Выбор читателя в адресе страницы (`?job=&step=&attempt=`): ссылка ведёт на
 * тот же шаг, перезагрузка его не теряет, «назад» возвращает прежний.
 * Маршрутизатор витрины смотрит только на путь, и строка запроса — целиком
 * дело страницы.
 */
function useSelection(): readonly [RunSelection, (next: RunSelection, mode?: 'push' | 'replace') => void] {
  const [selection, setSelection] = useState<RunSelection>(() =>
    typeof window === 'undefined' ? {} : parseSelection(window.location.search),
  );

  useEffect(() => {
    const onPop = (): void => setSelection(parseSelection(window.location.search));
    window.addEventListener('popstate', onPop);
    return () => window.removeEventListener('popstate', onPop);
  }, []);

  const update = (next: RunSelection, mode: 'push' | 'replace' = 'push'): void => {
    const url = `${window.location.pathname}${selectionSearch(window.location.search, next)}${window.location.hash}`;
    if (mode === 'push') window.history.pushState(null, '', url);
    else window.history.replaceState(null, '', url);
    setSelection(next);
  };

  return [selection, update];
}

/** Скопировать текст и сказать об этом всплывающим сообщением — без строки «Copied» рядом с кнопкой. */
function copyText(text: string, what: string): void {
  const failed = (): void => {
    toast({ id: 'run-copy', title: 'Could not copy', description: 'Select the text and copy it by hand.', variant: 'error' });
  };
  if (typeof navigator === 'undefined' || navigator.clipboard === undefined) {
    failed();
    return;
  }
  navigator.clipboard.writeText(text).then(
    () => toast({ id: 'run-copy', title: `Copied ${what}`, description: text, variant: 'success' }),
    failed,
  );
}

/**
 * Кнопка возобновления: в полосе отказа (главное действие) и в шапке работы
 * (тихое). Новый прогон открывается сразу; отказ демона и запуск без имени
 * сообщаются всплывающим сообщением.
 */
function ResumeButton({
  projectKey,
  address,
  jobId,
  label,
  variant = 'outline',
  navigate,
}: {
  readonly projectKey: string;
  readonly address: string;
  readonly jobId: string;
  readonly label: string;
  readonly variant?: 'primary' | 'outline' | 'ghost';
  readonly navigate: (href: string) => void;
}): JSX.Element {
  const [busy, setBusy] = useState(false);

  const resume = (): void => {
    setBusy(true);
    void requestResume(address, jobId).then((result) => {
      setBusy(false);
      const href = result.runId === undefined ? undefined : runHref(projectKey, result.runId);
      if (href !== undefined) {
        navigate(href);
        return;
      }
      if (result.failed) {
        toast({ id: 'run-resume', title: 'Could not resume', description: result.text, variant: 'error', duration: 10_000 });
        return;
      }
      // Демон не успел назвать прогон: он появится в списке, и туда ведёт действие.
      toast({
        id: 'run-resume',
        title: result.text,
        variant: 'success',
        ...(runsHref() === undefined ? {} : { action: { label: 'See it in Runs', onClick: () => navigate(runsHref() ?? '') } }),
      });
    });
  };

  return (
    <Button size="sm" variant={variant} disabled={busy} aria-busy={busy} onClick={resume}>
      {variant === 'ghost' ? null : <Icon name="rotate-ccw" />}
      {busy ? 'Starting…' : label}
    </Button>
  );
}

/** Тонкая шкала объявленного потолка: подпись, полоса, число. */
function Meter({ meter }: { readonly meter: BudgetMeter }): JSX.Element {
  const text = `${meter.used} of ${meter.limit}`;
  return (
    <div className={`budget-meter state-${meter.state}`}>
      <span className="budget-meter-label">{meter.label}</span>
      <div
        className="budget-meter-track"
        role="meter"
        aria-label={`${meter.label} budget`}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.min(100, meter.percent)}
        aria-valuetext={meter.stateWord === undefined ? `${text} (${meter.percent}%)` : `${text}, ${meter.stateWord}`}
      >
        <div className="budget-meter-fill" style={{ width: `${Math.min(100, Math.max(0, meter.ratio * 100))}%` }} />
      </div>
      <span className="budget-meter-value">
        {text}
        {/* Состояние у потолка названо словом, а не одним цветом полосы. */}
        {meter.stateWord === undefined ? null : <b> · {meter.stateWord}</b>}
      </span>
    </div>
  );
}

/**
 * Числа прогона одной тихой строкой: начало, длительность, стоимость, токены —
 * подпись приглушена, значение обычным шрифтом. Точка внимания страницы —
 * полоса отказа или карточка решения под шапкой, а не цифры. Шкала
 * объявленного потолка заменяет своё число в строке: «$0.04» рядом с
 * «$0.04 of $2.00» было бы повтором.
 */
function RunVitals({ run, now }: { readonly run: RunSnapshot; readonly now: number }): JSX.Element | null {
  const budget = run.budget;
  const total = run.total;
  const elapsed = runElapsedMs(run, now);
  const tokens = budget?.tokensUsed ?? total?.billableTokens ?? undefined;
  const cost = budget === undefined ? (total?.costUsd ?? undefined) : budget.costUsedUsd;
  const costSource = budget?.costSource ?? total?.costSource;
  const estimate = costSource === 'catalog' || costSource === 'mixed';
  const meters = budgetMeters(budget, now);
  const metered = new Set(meters.map((meter) => meter.key));
  // Прогон из одних команд ничего не стоит: «$0.0000» — шум.
  const showCost = !metered.has('cost') && cost !== undefined && cost !== null && cost > 0;
  const showTokens = !metered.has('tokens') && tokens !== undefined && tokens !== null && tokens > 0;
  if (elapsed === undefined && tokens === undefined && run.startedAt === undefined) return null;

  return (
    <section className="run-vitals" aria-label="Run summary">
      <dl className="run-facts">
        {run.startedAt === undefined ? null : (
          <div>
            <dt>Started</dt>
            <dd title={fmtTime(run.startedAt)}>{fmtRelative(run.startedAt, now)}</dd>
          </div>
        )}
        <div>
          <dt>{run.alive === true ? 'Elapsed' : 'Duration'}</dt>
          <dd>{elapsed === undefined ? '—' : fmtDuration(elapsed)}</dd>
        </div>
        {showCost ? (
          <div>
            <dt>Cost</dt>
            <dd title={estimate ? costTitleEn(costSource, run.costCatalogAsOf) : undefined}>
              {fmtCost(cost, costSource)}
              {/* Оценка названа словом: знак «≈» один читается как опечатка. */}
              {estimate ? <span className="run-fact-note"> estimate</span> : null}
            </dd>
          </div>
        ) : null}
        {showTokens ? (
          <div>
            <dt>Tokens</dt>
            <dd>{fmtTokens(tokens)}</dd>
          </div>
        ) : null}
        {run.resumedFrom === undefined ? null : (
          <div>
            <dt>Resumed from</dt>
            <dd className="mono">{shortRunId(run.resumedFrom)}</dd>
          </div>
        )}
      </dl>
      {meters.length === 0 ? null : (
        <div className="budget-meters" role="group" aria-label="Budget">
          {meters.map((meter) => (
            <Meter key={meter.key} meter={meter} />
          ))}
          {budget?.costUnreportedAttempts === undefined ? null : (
            <p className="budget-note">
              {budget.costUnreportedAttempts} {budget.costUnreportedAttempts === 1 ? 'attempt' : 'attempts'} reported no
              price — the cost limit may not have applied to them.
            </p>
          )}
        </div>
      )}
    </section>
  );
}

/**
 * Полоса отказа: что остановило прогон — английским заголовком, — где, и
 * одно главное действие. Текст движка, хвост вывода и команда CLI — тише.
 */
function FailureBanner({
  run,
  address,
  navigate,
  onOpenStep,
}: {
  readonly run: RunSnapshot;
  readonly address: string;
  readonly navigate: (href: string) => void;
  readonly onOpenStep: () => void;
}): JSX.Element | null {
  const failure = run.failure;
  const words = runFailureWords(run);
  if (failure === undefined || words === undefined) return null;

  const where = failureWhere(run);
  const command = resumeCommand(run, shortRunId(run.runId));
  const from = resumeJob(run);
  // Прогон уже продолжен возобновлением: второе возобновление того же отказа
  // породило бы параллельную ветку — страница ведёт к продолжению.
  const continuedIn = run.continuedIn;
  const canResume = continuedIn === undefined && run.alive !== true && !run.filesGone && !run.swept && from !== undefined;
  const kind = failure.kind === 'interrupted' || failure.kind === 'canceled' ? 'canceled' : 'failed';

  return (
    <section className={`run-failure tone-${kind}`} role="alert" aria-labelledby="run-failure-title">
      <div className="run-failure-head">
        <StatusIcon kind={kind} size={20} />
        <div className="run-failure-text">
          <h2 id="run-failure-title" className="run-failure-title">
            {words.headline}
            {failure.attempts === undefined || failure.attempts < 2 ? null : (
              <span className="run-failure-attempts"> after {failure.attempts} attempts</span>
            )}
          </h2>
          {where === undefined ? null : (
            <p className="run-failure-where">
              in{' '}
              <button type="button" className="run-failure-link mono" onClick={onOpenStep}>
                {where}
              </button>
            </p>
          )}
        </div>
      </div>
      {words.detail === undefined ? null : <p className="run-failure-detail">{words.detail}</p>}
      {failure.tail === undefined ? null : (
        <figure className="run-failure-tail">
          <figcaption>
            Last {failure.tail.lines.length} {failure.tail.lines.length === 1 ? 'line' : 'lines'} of{' '}
            {failure.tail.stream === 'transcript' ? 'the agent’s last message' : failure.tail.stream}
          </figcaption>
          <pre tabIndex={0}>{failure.tail.lines.map((line) => stripAnsi(line)).join('\n')}</pre>
        </figure>
      )}
      {words.engine === undefined ? null : <EngineMessage text={words.engine} className="run-failure-engine" />}
      <div className="run-failure-actions">
        {canResume && from !== undefined ? (
          <ResumeButton
            projectKey={run.projectKey}
            address={address}
            jobId={from}
            label={`Resume from ${from}`}
            variant="primary"
            navigate={navigate}
          />
        ) : null}
        {continuedIn === undefined ? null : (
          <p className="run-failure-continued">
            Continued in{' '}
            <a
              className="mono"
              href={runHref(run.projectKey, continuedIn) ?? '#'}
              onClick={(event) => {
                const href = runHref(run.projectKey, continuedIn);
                if (href === undefined || event.metaKey || event.ctrlKey || event.button !== 0) return;
                event.preventDefault();
                navigate(href);
              }}
            >
              {shortRunId(continuedIn)}
            </a>
          </p>
        )}
        {command === undefined || continuedIn !== undefined ? null : (
          <Tooltip content={<code>{command}</code>}>
            <Button size="sm" variant="ghost" onClick={() => copyText(command, 'resume command')}>
              <Icon name="terminal" />
              Copy CLI command
            </Button>
          </Tooltip>
        )}
      </div>
    </section>
  );
}

/** Обратный отсчёт паузы: «0:42». */
function fmtCountdown(ms: number): string {
  const seconds = Math.ceil(ms / 1000);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
}

/**
 * Строка текущей работы живого прогона: что идёт, сколько, расход, молчание
 * и пауза перед повтором. Одна строка — без ленты событий.
 */
function LiveActivity({
  run,
  now,
  onOpen,
}: {
  readonly run: RunSnapshot;
  readonly now: number;
  readonly onOpen: (jobId: string, stepId: string) => void;
}): JSX.Element | null {
  const line = activityLine(run, now);
  if (line === undefined) return null;
  const waiting = line.waiting;
  return (
    <section className={waiting === undefined ? 'run-activity' : 'run-activity paused'} aria-label="Current activity">
      <StatusIcon kind={waiting === undefined ? 'running' : 'waiting'} size={16} />
      <button type="button" className="run-activity-where mono" onClick={() => onOpen(line.job, line.step)}>
        {line.job} › {line.step}
      </button>
      <span className="run-activity-facts">
        {line.attempt > 1 ? <span>attempt {line.attempt}</span> : null}
        <span className="tabular">{fmtDuration(line.elapsedMs)}</span>
        {line.tokens === undefined ? null : <span>{fmtTokens(line.tokens)} tokens</span>}
        {line.others === 0 ? null : <span>+{line.others} more running</span>}
      </span>
      {waiting === undefined ? null : (
        <span className="run-activity-note">
          {waiting.reason === 'rate_limit' ? 'Rate limited' : 'Backend unavailable'} — retrying in{' '}
          <span className="tabular">{fmtCountdown(waiting.remainingMs)}</span> (retry {waiting.retry} of {waiting.maxRetries})
        </span>
      )}
      {line.silentMs === undefined ? null : (
        <span className="run-activity-note">No output for {fmtDuration(line.silentMs)}</span>
      )}
    </section>
  );
}

const MAP_VIEW_KEY = 'burnex.run.map';

function storedMapView(): MapView {
  try {
    return typeof localStorage !== 'undefined' && localStorage.getItem(MAP_VIEW_KEY) === 'timeline' ? 'timeline' : 'graph';
  } catch {
    return 'graph';
  }
}

/** Карта прогона: граф связей либо шкала времени — переключатель над ней. */
function RunMap({
  run,
  now,
  selected,
  onSelect,
  waitingJobs,
}: {
  readonly run: RunSnapshot;
  readonly now: number;
  readonly selected: string | undefined;
  readonly onSelect: (jobId: string) => void;
  readonly waitingJobs: ReadonlySet<string>;
}): JSX.Element {
  // Вид — в адресе (`?view=`), как выбор работы и шага: «назад» возвращает
  // прежний. Без ключа в адресе — запомненный выбор этого браузера.
  const [view, setView] = useState<MapView>(() =>
    (typeof window === 'undefined' ? undefined : parseMapView(window.location.search)) ?? storedMapView(),
  );
  useEffect(() => {
    const onPop = (): void => setView(parseMapView(window.location.search) ?? storedMapView());
    window.addEventListener('popstate', onPop);
    return () => window.removeEventListener('popstate', onPop);
  }, []);
  const interruptedJob = run.failure?.kind === 'interrupted' ? run.failure.job : undefined;
  // Оборванная работа не упала: на графе она серая, как её бейдж, а не красная.
  const graph =
    interruptedJob === undefined
      ? run.graph
      : { ...run.graph, nodes: run.graph.nodes.map((node) => (node.id === interruptedJob ? { ...node, status: 'canceled' as const } : node)) };
  // Пропуск, унаследованный от пропущенных предшественников, — не отмена: узел говорит «skipped».
  const statusOf = new Map(graph.nodes.map((node) => [node.id, node.status]));
  const skippedCascade = (node: GraphNode): boolean => node.blockedBy.every((id) => statusOf.get(id) === 'skipped');
  const choose = (next: MapView): void => {
    if (next === view) return;
    setView(next);
    window.history.pushState(null, '', `${window.location.pathname}${mapViewSearch(window.location.search, next)}${window.location.hash}`);
    try {
      localStorage.setItem(MAP_VIEW_KEY, next);
    } catch {
      // Хранилище закрыто — выбор живёт до перезагрузки.
    }
  };

  return (
    <section className="run-map" aria-label="Jobs">
      <div className="run-map-head">
        <h2 className="run-section-title">Jobs</h2>
        <div className="segment" role="group" aria-label="Jobs view">
          {(['graph', 'timeline'] as const).map((value) => (
            <button
              key={value}
              type="button"
              className="segment-option"
              aria-pressed={view === value}
              onClick={() => choose(value)}
            >
              {value === 'graph' ? 'Graph' : 'Timeline'}
            </button>
          ))}
        </div>
      </div>
      {view === 'timeline' ? (
        <RunTimeline run={run} now={now} selected={selected} onSelect={onSelect} />
      ) : (
        <div className="run-graph-scroll">
          <JobGraph
            graph={graph}
            {...(selected === undefined ? {} : { selected })}
            onSelect={onSelect}
            subtitle={(node) =>
              node.id === interruptedJob
                ? 'interrupted'
                : node.blockedBy.length > 0 && !skippedCascade(node)
                ? `canceled: ${node.blockedBy.join(', ')}`
                : waitingJobs.has(node.id)
                  ? 'needs input'
                  : node.status === undefined
                    ? 'not started'
                    : statusLabel(node.status).toLowerCase()
            }
            tone={(node) =>
              node.id === interruptedJob
                ? 'canceled'
                : waitingJobs.has(node.id)
                  ? 'waiting'
                  : node.status === undefined
                    ? undefined
                    : statusKind(node.status)
            }
          />
        </div>
      )}
    </section>
  );
}

/**
 * Отрезок работы или шага: законченный — длительностью, идущий у живого
 * прогона — временем с начала. У неживого прогона незаконченный отрезок не
 * тикает: процесса нет, и «running 3h» было бы неправдой.
 */
function spanText(startedAt: string | undefined, finishedAt: string | undefined, live: boolean, now: number): string | undefined {
  if (finishedAt !== undefined) return fmtSpan(startedAt, finishedAt);
  if (!live || startedAt === undefined) return undefined;
  const start = Date.parse(startedAt);
  return Number.isNaN(start) ? undefined : fmtDuration(Math.max(0, now - start));
}

/** Длительность и расход одной строкой: «1m 4s · 12.3k tokens · $0.04». Пустое — не показывается. */
function UsageText({
  usage,
  startedAt,
  finishedAt,
  asOf,
  live,
  now,
}: {
  readonly usage: StepSnapshot['usage'];
  readonly startedAt: string | undefined;
  readonly finishedAt: string | undefined;
  readonly asOf: string | undefined;
  readonly live: boolean;
  readonly now: number;
}): JSX.Element | null {
  const span = spanText(startedAt, finishedAt, live, now);
  const tokens = usage.billableTokens ?? 0;
  const priced = usage.costUsd !== null && usage.costUsd !== undefined;
  if (span === undefined && tokens === 0 && !priced) return null;
  return (
    <span className="usage-text">
      {span === undefined ? null : <span>{span}</span>}
      {tokens === 0 ? null : <span>{fmtTokens(tokens)} tokens</span>}
      {priced ? <Cost usd={usage.costUsd} source={usage.costSource} asOf={asOf} /> : null}
    </span>
  );
}

/** Строка шага в списке работы: значок, имя, вид и длительность. Выбор живёт в адресе. */
function StepRow({
  run,
  job,
  step,
  selected,
  reveal,
  live,
  now,
  onSelect,
}: {
  readonly run: RunSnapshot;
  readonly job: JobSnapshot;
  readonly step: StepSnapshot;
  readonly selected: boolean;
  readonly reveal: RevealRequest;
  readonly live: boolean;
  readonly now: number;
  readonly onSelect: () => void;
}): JSX.Element {
  const head = useRef<HTMLButtonElement | null>(null);
  useEffect(() => {
    if (!selected || reveal.handled.current === reveal.count || head.current === null) return;
    reveal.handled.current = reveal.count;
    const calm = typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    head.current.scrollIntoView({ block: 'nearest', behavior: calm ? 'auto' : 'smooth' });
    head.current.focus({ preventScroll: true });
  }, [reveal.count, selected]);

  const state = stepStateIn(run, job, step);
  const span = spanText(step.startedAt, step.finishedAt, live, now);
  return (
    <li>
      <button
        ref={head}
        type="button"
        className={selected ? 'step-row selected' : 'step-row'}
        aria-current={selected ? 'step' : undefined}
        onClick={onSelect}
      >
        <StatusIcon kind={state.kind} size={14} label={state.label} />
        <span className="step-row-name">{step.id}</span>
        <span className="step-row-kind">{step.pluginKindName ?? step.kind}</span>
        <span className="step-row-time">{span ?? ''}</span>
      </button>
    </li>
  );
}

/** Просьба подвести вид и фокус к выбранному шагу — см. `StepRow`. */
interface RevealRequest {
  readonly count: number;
  readonly handled: { current: number };
}

/** Список шагов работы: короткий по порядку, длинный — группами по состоянию. */
function StepList({
  run,
  job,
  selected,
  reveal,
  live,
  now,
  onSelect,
}: {
  readonly run: RunSnapshot;
  readonly job: JobSnapshot;
  readonly selected: string | undefined;
  readonly reveal: RevealRequest;
  readonly live: boolean;
  readonly now: number;
  readonly onSelect: (stepId: string) => void;
}): JSX.Element {
  const rows = (steps: readonly StepSnapshot[]): JSX.Element => (
    <ol className="step-list">
      {steps.map((step) => (
        <StepRow
          key={step.id}
          run={run}
          job={job}
          step={step}
          selected={step.id === selected}
          reveal={reveal}
          live={live}
          now={now}
          onSelect={() => onSelect(step.id)}
        />
      ))}
    </ol>
  );
  return (
    <nav className="step-nav" aria-label={`Steps of ${job.id}`}>
      {stepGroups(job, selected).map((group) =>
        group.label === undefined ? (
          <div key={group.key}>{rows(group.steps)}</div>
        ) : (
          <details key={group.key} className="step-group" open={!group.collapsed}>
            <summary>
              <Icon name="chevron-right" className="step-group-chevron" />
              {group.label}
            </summary>
            {rows(group.steps)}
          </details>
        ),
      )}
    </nav>
  );
}

/** Пары «ключ — значение» построчно — в «Details». */
function Pairs({ pairs }: { readonly pairs: Readonly<Record<string, string>> }): JSX.Element {
  return (
    <dl className="detail-pairs">
      {Object.entries(pairs).map(([key, value]) => (
        <div key={key}>
          <dt className="mono">{key}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Значение поля шага строкой: короткое — как есть, составное — разметкой JSON. */
function fieldText(value: unknown): string {
  return typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean'
    ? String(value)
    : JSON.stringify(value);
}

function asPairs(value: unknown): Readonly<Record<string, string>> | undefined {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return undefined;
  return Object.fromEntries(Object.entries(value as Record<string, unknown>).map(([key, item]) => [key, fieldText(item)]));
}

/**
 * Внутренности шага и работы за одним «Details»: файлы, разрез контекста, поля
 * вида и вызова, вход и выход работы. Пустые строки не показываются вовсе.
 */
function StepInternals({
  address,
  job,
  step,
  pass,
}: {
  readonly address: string;
  readonly job: JobSnapshot;
  readonly step: StepSnapshot;
  readonly pass: number | undefined;
}): JSX.Element | null {
  const rows: { readonly label: string; readonly value: ReactNode }[] = [];
  const models = attemptModelsNote(step);
  if (step.agent !== undefined) rows.push({ label: 'Agent', value: `${step.agent}${step.model === undefined ? '' : ` · ${step.model}`}` });
  if (models !== undefined) rows.push({ label: 'Models', value: models });
  if (step.scriptPath !== undefined) rows.push({ label: 'Script', value: <span className="mono">{step.scriptPath}</span> });
  if (step.scriptRunner !== undefined) rows.push({ label: 'Runner', value: step.scriptRunner });
  if (step.hasScriptInput === true) rows.push({ label: 'Input', value: 'declared' });
  if (step.scriptOutputSchemaPath !== undefined) {
    rows.push({ label: 'Output schema', value: <span className="mono">{step.scriptOutputSchemaPath}</span> });
  }
  if (step.usesName !== undefined) {
    rows.push({ label: 'Uses', value: `${step.usesName}${step.usesLayer === undefined ? '' : ` · ${step.usesLayer}`}` });
  }
  if (step.usesParams !== undefined && Object.keys(step.usesParams).length > 0) {
    rows.push({ label: 'With', value: <Pairs pairs={asPairs(step.usesParams) ?? {}} /> });
  }
  if (step.pluginPlugin !== undefined) rows.push({ label: 'Plugin', value: step.pluginPlugin });
  if (step.pluginFields !== undefined) {
    const pairs = asPairs(step.pluginFields);
    rows.push({
      label: 'Fields',
      value: pairs === undefined ? <pre className="detail-pre">{JSON.stringify(step.pluginFields, null, 2)}</pre> : <Pairs pairs={pairs} />,
    });
  }
  if (step.contextBreakdown !== undefined) {
    const levels = step.contextBreakdown.levels;
    rows.push({
      label: 'Context',
      value: (
        <span>
          {levels.profile === undefined ? null : <>profile {levels.profile} · </>}upstream {levels.upstream} · pipeline{' '}
          {levels.pipeline} · job {levels.job} · step {levels.step} · <b>{step.contextBreakdown.total} tokens</b>
        </span>
      ),
    });
  }
  if (step.files.length > 0) {
    rows.push({
      label: `Files (${step.files.length})`,
      value: (
        <div className="detail-files">
          {/* Список файлов в снимке — от последнего прохода, а вывод — от выбранного. */}
          {pass === undefined ? null : <span className="detail-dim">from the last pass</span>}
          {step.files.map((file) => (
            <FileView key={file.path} address={address} file={file} />
          ))}
        </div>
      ),
    });
  }
  if (job.needs.length > 0) rows.push({ label: 'Needs', value: job.needs.join(', ') });
  if (job.on !== 'success') rows.push({ label: 'Runs on', value: job.on });
  if (job.if !== undefined) rows.push({ label: 'If', value: <span className="mono">{job.if}</span> });
  if (job.lane !== undefined) rows.push({ label: 'Lane', value: job.lane });
  if (job.sessionGroup !== undefined) rows.push({ label: 'Session group', value: job.sessionGroup });
  if (job.inputs.length > 0) {
    rows.push({
      label: 'Job input',
      value: (
        <div className="detail-files">
          {job.inputs.map((file) => (
            <FileView key={file.path} address={address} file={file} />
          ))}
        </div>
      ),
    });
  }
  if (job.output !== undefined) rows.push({ label: 'Job output', value: <FileView address={address} file={job.output} /> });
  else if (job.outputDeclared) rows.push({ label: 'Job output', value: 'declared, not published yet' });
  if (job.display !== undefined) rows.push({ label: 'Display', value: <Pairs pairs={job.display} /> });
  if (job.data !== undefined) rows.push({ label: 'Data', value: <Pairs pairs={job.data} /> });

  if (rows.length === 0) return null;
  return (
    <details className="step-internals">
      <summary>
        <Icon name="chevron-right" className="step-group-chevron" />
        Details
      </summary>
      <dl className="detail-rows">
        {rows.map((row) => (
          <div key={row.label}>
            <dt>{row.label}</dt>
            <dd>{row.value}</dd>
          </div>
        ))}
      </dl>
      {step.pluginNote === undefined ? null : <p className="detail-dim">{step.pluginNote}</p>}
    </details>
  );
}

/** Команда шага: длинная сворачивается до двух строк, раскрывается щелчком. */
function StepCommand({ command }: { readonly command: string }): JSX.Element {
  const [open, setOpen] = useState(false);
  const long = command.length > COMMAND_CLAMP_CHARS || command.split('\n').length > 2;
  return (
    <div className={open || !long ? 'step-command' : 'step-command clamped'}>
      <code>$ {command}</code>
      {long ? (
        <Button size="sm" variant="link" className="step-command-more" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? 'Show less' : 'Show all'}
        </Button>
      ) : null}
    </div>
  );
}

/** Выбранный шаг: состояние, отказ словами, команда, вывод и «Details». */
function StepDetail({
  address,
  run,
  job,
  step,
  pass,
  outputKey,
  navigate,
  attempt,
  onAttemptChange,
  now,
}: {
  readonly address: string;
  readonly run: RunSnapshot;
  readonly job: JobSnapshot;
  readonly step: StepSnapshot;
  readonly pass: number | undefined;
  readonly outputKey: string;
  readonly navigate: (href: string) => void;
  readonly attempt: number | undefined;
  readonly onAttemptChange: (attempt: number | undefined) => void;
  readonly now: number;
}): JSX.Element {
  const state = stepStateIn(run, job, step);
  const interrupted = interruptedStep(run, job)?.id === step.id;
  const failed = step.status === 'failed' || step.status === 'budget_exceeded';
  const check = run.failure?.job === job.id && run.failure.step === step.id ? run.failure.check : undefined;
  const words = stepFailureWords(step, check);
  const isBannerStep = run.failure?.job === job.id && run.failure.step === step.id;
  const decided = step.decision === undefined ? undefined : decidedText(step.decision, step.pluginFields);
  const asOf = run.costCatalogAsOf;
  // Вывод есть у исполнявшегося шага — даже если запись состояния ещё не пришла.
  const showOutput = step.awaiting === undefined && (outputOpenByDefault(job, step) || step.attempts > 0 || interrupted);

  return (
    <article className="step-detail" aria-labelledby="step-detail-title">
      <header className="step-detail-head">
        <h3 id="step-detail-title" className="step-detail-title">
          {step.id}
        </h3>
        <StatusBadge kind={state.kind} label={state.label} size="sm" />
        {step.attempts > 1 ? <span className="step-detail-meta">{step.attempts} attempts</span> : null}
        <span className="step-detail-meta">
          <UsageText
            usage={step.usage}
            startedAt={step.startedAt}
            finishedAt={step.finishedAt}
            asOf={asOf}
            live={run.alive === true}
            now={now}
          />
        </span>
      </header>

      {/*
        Отказ, который уже назвала полоса прогона, здесь не повторяется
        крупно: полоса — точка внимания страницы, шаг лишь отсылает к ней.
        Отказ, полосой не названный (ранний шаг с on: failure, повтор), —
        одна строка заголовка, текст движка — под раскрытием.
      */}
      {words === undefined ? null : (
        <div className="step-failure">
          <p className="step-failure-headline">
            {words.headline}
            {isBannerStep ? <span className="step-failure-ref"> — see the failure summary above</span> : null}
          </p>
          {words.detail === undefined || isBannerStep ? null : <p className="step-failure-detail">{words.detail}</p>}
          {words.engine === undefined || isBannerStep ? null : <EngineMessage text={words.engine} />}
        </div>
      )}
      {interrupted ? <p className="step-note">The engine process stopped while this step was running.</p> : null}
      {/* Причина не-отказа (пропуск, отмена) — тихой строкой; слова движка — под раскрытием. */}
      {words !== undefined || step.reason === undefined ? null : isEngineProse(step.reason) ? (
        <EngineMessage text={step.reason} />
      ) : (
        <p className="step-note">{step.reason}</p>
      )}

      {step.awaiting === undefined ? null : (
        <p className="step-note">
          Waiting for a decision: {step.awaiting.prompt ?? Object.keys(step.awaiting.outcomes).join(', ')}
          {step.awaiting.deadline === undefined ? '' : ` · deadline ${fmtTime(step.awaiting.deadline)}`} —{' '}
          <a href="#run-gate">decide above</a>
        </p>
      )}
      {decided === undefined ? null : (
        <p className="step-note" title={decided.details}>
          <b>{decided.text}</b>
          {step.decision?.reason === undefined ? '' : <> — <q>{step.decision.reason}</q></>}
        </p>
      )}

      {step.command === undefined ? null : <StepCommand command={step.command} />}

      {/*
        Шаг `review` — лентой ревью (`review-defend`), шаг `discuss` —
        документом и лентой обсуждения (`render-design`): своего вывода у них нет.
      */}
      {step.kind === 'review' ? (
        <ReviewFeedPanel
          key={outputKey}
          address={address}
          jobId={job.id}
          stepId={step.id}
          pass={pass}
          stepUsage={step.usage}
          asOf={asOf}
          navigate={navigate}
        />
      ) : step.kind === 'discuss' ? (
        <DiscussFeedPanel
          key={outputKey}
          address={address}
          jobId={job.id}
          stepId={step.id}
          pass={pass}
          stepUsage={step.usage}
          asOf={asOf}
          navigate={navigate}
        />
      ) : showOutput ? (
        <StepOutput
          key={`${outputKey}:${step.id}`}
          address={address}
          jobId={job.id}
          stepId={step.id}
          kind={step.kind}
          open
          toggle={false}
          failed={failed}
          // Расход шага уже в его шапке: строка хода называет модель и счёт реплик.
          facts={step.model === undefined ? {} : { model: step.model }}
          onAttemptChange={onAttemptChange}
          {...(attempt === undefined ? {} : { initialAttempt: attempt })}
          {...(pass === undefined ? {} : { pass })}
        />
      ) : step.awaiting !== undefined ? null : (
        <p className="step-note">
          {step.status === 'skipped' ? 'Skipped — no output.' : job.status === 'skipped' ? 'Skipped with its job — never started.' : 'Not started yet.'}
        </p>
      )}

      <StepInternals address={address} job={job} step={step} pass={pass} />
    </article>
  );
}

/**
 * Причина работы английской строкой: условие пропуска — словами витрины,
 * незнакомый текст движка — под раскрытием, английский — как есть.
 */
function JobReason({ job, reason }: { readonly job: JobSnapshot; readonly reason: string }): JSX.Element {
  if (job.status === 'skipped' && reason.startsWith('if: ')) {
    return (
      <p className="run-job-desc">
        Skipped — the condition <code className="mono">{reason.slice(4)}</code> was false
      </p>
    );
  }
  if (!isEngineProse(reason)) return <p className="run-job-desc">{reason}</p>;
  return (
    <div className="run-job-desc">
      {job.status === 'skipped' ? <p className="run-job-reason">Skipped by its conditions</p> : null}
      <EngineMessage text={reason} />
    </div>
  );
}

const SERVICE_STATE: Readonly<Record<ServiceSnapshot['state'], { readonly kind: StatusKind; readonly label: string }>> = {
  starting: { kind: 'running', label: 'Starting' },
  ready: { kind: 'success', label: 'Ready' },
  stopped: { kind: 'skipped', label: 'Stopped' },
  exited: { kind: 'failed', label: 'Exited' },
};

/**
 * Сервисы работы — тихой строкой под описанием: имя, состояние, адрес
 * (ссылкой, пока сервис отвечает) и вывод по щелчку. Точка внимания
 * страницы — шаг, а не сервис; громким сервис становится, только выйдя сам.
 */
function JobServices({
  address,
  services,
  live,
}: {
  readonly address: string;
  readonly services: readonly ServiceSnapshot[];
  readonly live: boolean;
}): JSX.Element {
  return (
    <details className="run-job-services" open={services.some((service) => service.state === 'exited')}>
      <summary>
        <Icon name="chevron-right" size={13} className="run-job-services-chevron" />
        <span>Services</span>
        {services.map((service) => {
          const state = SERVICE_STATE[service.state];
          const reachable = live && service.state === 'ready' && service.url !== undefined;
          return (
            <span key={service.name} className="run-job-service-chip">
              <StatusIcon kind={state.kind} size={12} label={`${service.name}: ${state.label}`} />
              {service.name}
              {reachable ? (
                <a
                  className="run-job-service-url mono"
                  href={service.url}
                  target="_blank"
                  rel="noreferrer"
                  onClick={(event) => event.stopPropagation()}
                >
                  {service.url}
                </a>
              ) : null}
            </span>
          );
        })}
      </summary>
      <ul className="run-job-service-list">
        {services.map((service) => {
          const state = SERVICE_STATE[service.state];
          return (
            <li key={service.name}>
              <div className="run-job-service-head">
                <StatusBadge kind={state.kind} label={state.label} size="sm" />
                <span className="run-job-service-name">{service.name}</span>
                {service.url === undefined ? null : <span className="mono dim">{service.url}</span>}
                {service.state !== 'exited' || service.exitCode === undefined ? null : (
                  <span className="dim">
                    {service.exitCode === null ? `signal ${service.signal ?? 'unknown'}` : `exit code ${service.exitCode}`}
                  </span>
                )}
              </div>
              {service.detail === undefined ? null : isEngineProse(service.detail) ? (
                <EngineMessage text={service.detail} />
              ) : (
                <p className="step-note">{service.detail}</p>
              )}
              {service.logs.length === 0 ? (
                <p className="step-note">No output yet.</p>
              ) : (
                <div className="run-job-service-logs">
                  {service.logs.map((file) => (
                    <FileView key={file.path} address={address} file={file} />
                  ))}
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </details>
  );
}

function loopSummary(loop: JobLoop): string {
  const where =
    loop.current !== undefined
      ? `pass ${loop.current} of ${loop.maxIterations}`
      : `${loop.iterations} of ${loop.maxIterations} passes`;
  return `Loop ${loop.id}: ${where}${loop.verdict === undefined ? '' : `, ${loop.verdict}`}`;
}

/** Выбранная работа: шапка, цикл, список шагов слева и выбранный шаг справа. */
function JobPanel({
  projectKey,
  address,
  run,
  job,
  navigate,
  selectedStep,
  attempt,
  reveal,
  onSelectStep,
  onAttemptChange,
  now,
}: {
  readonly projectKey: string;
  readonly address: string;
  readonly run: RunSnapshot;
  readonly job: JobSnapshot;
  readonly navigate: (href: string) => void;
  readonly selectedStep: string | undefined;
  readonly attempt: number | undefined;
  readonly reveal: RevealRequest;
  readonly onSelectStep: (stepId: string) => void;
  readonly onAttemptChange: (stepId: string, attempt: number | undefined) => void;
  readonly now: number;
}): JSX.Element {
  // undefined — карточка идёт за последним проходом; см. `shownPass`.
  const [picked, setPicked] = useState<number | undefined>(undefined);
  const loop = job.loop;
  const shown = loop === undefined ? undefined : shownPass(loop, picked);
  const pass = stepPass(loop, picked);
  const outputKey = stepOutputKey(loop, picked);
  const state = jobStateIn(run, job);
  const step = job.steps.find((item) => item.id === selectedStep);
  // Причина работы — повтор, когда её уже назвал шаг или полоса обрыва.
  const reasonShown = job.steps.some((item) => item.reason !== undefined) || state.label === 'Interrupted';

  return (
    <section className="run-job" aria-labelledby="run-job-title">
      <header className="run-job-head">
        <h2 id="run-job-title" className="run-job-title">
          {job.id}
        </h2>
        {job.status === undefined && state.kind === 'queued' ? null : (
          <StatusBadge kind={state.kind} label={state.label} size="sm" />
        )}
        <span className="run-job-meta">
          <UsageText
            usage={job.usage}
            startedAt={job.startedAt}
            finishedAt={job.finishedAt}
            asOf={run.costCatalogAsOf}
            live={run.alive === true}
            now={now}
          />
        </span>
        {/* Возобновлять нечего, если ничего не исполнялось: действие прогона — «Run again».
            Продолженный прогон уже возобновлён — его продолжение названо полосой отказа. */}
        {run.alive === true || run.filesGone || run.allSkipped === true || run.continuedIn !== undefined ? null : (
          <span className="run-job-actions">
            <ResumeButton projectKey={projectKey} address={address} jobId={job.id} label="Resume from this job" variant="ghost" navigate={navigate} />
          </span>
        )}
      </header>
      {job.description === undefined ? null : <p className="run-job-desc">{job.description}</p>}
      {/* Причина работы — только когда ни один шаг её не назвал: иначе она повтор. */}
      {job.reason === undefined || reasonShown ? null : <JobReason job={job} reason={job.reason} />}
      {job.services === undefined || job.services.length === 0 ? null : (
        <JobServices address={address} services={job.services} live={run.alive === true} />
      )}

      {loop === undefined ? null : (
        <div className="run-job-loop">
          <span className={loop.verdict === 'exhausted' ? 'loop-failed' : undefined}>{loopSummary(loop)}</span>
          {/* Переключатель предлагает только проходы с каталогом: прочитать можно лишь их. */}
          {loop.passes.length < 2 ? null : (
            <div className="segment passes" role="group" aria-label="Loop pass">
              {loop.passes.map((value) => (
                <button
                  key={value}
                  type="button"
                  className="segment-option"
                  aria-pressed={value === shown}
                  onClick={() => setPicked(value === loop.passes.at(-1) ? undefined : value)}
                >
                  pass {value}
                </button>
              ))}
            </div>
          )}
        </div>
      )}

      {job.steps.length === 0 ? (
        <p className="step-note">This job has no steps.</p>
      ) : (
        <div className="run-job-body">
          <StepList run={run} job={job} selected={selectedStep} reveal={reveal} live={run.alive === true} now={now} onSelect={onSelectStep} />
          {step === undefined ? null : (
            <StepDetail
              key={step.id}
              address={address}
              run={run}
              job={job}
              step={step}
              pass={pass}
              outputKey={outputKey}
              navigate={navigate}
              attempt={attempt}
              onAttemptChange={(value) => onAttemptChange(step.id, value)}
              now={now}
            />
          )}
        </div>
      )}
    </section>
  );
}

export function RunDetail({
  projectKey,
  runId,
  snapshot,
  navigate,
  now: fixedNow,
}: {
  readonly projectKey: string;
  readonly runId: string;
  /** Снимок из живого потока (`live.ts`), подписанного на `?run=<адрес>`. */
  readonly snapshot: RunSnapshot | undefined;
  readonly navigate: (href: string) => void;
  /** «Сейчас» для проверок; без него страница тикает сама. */
  readonly now?: number;
}): JSX.Element {
  const address = `${projectKey}/${runId}`;
  const shortId = shortRunId(runId);
  // Запасная загрузка — только когда поток снимка не дал. Снимок прогона
  // приходит событием `run` того же потока, что и обзор, и спрашивать его
  // ещё и запросом значило бы держать ровно тот перезапрос, ради снятия
  // которого страница и переводилась на поток.
  const [fallback, setFallback] = useState<RunSnapshot | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [selection, select] = useSelection();
  const [revealCount, setReveal] = useState(0);
  const revealHandled = useRef(0);
  const [relaunch, setRelaunch] = useState(false);
  // Собственный выбор страницы на прошлом снимке: когда внимания ничто не
  // требует, страница остаётся там, где была (см. `pickFocus`).
  const lastAuto = useRef<RunFocus | undefined>(undefined);

  const live = snapshot !== undefined;
  const current = snapshot ?? fallback;
  const ticking = useNow(1000, fixedNow === undefined && current?.alive === true);
  const now = fixedNow ?? ticking;

  useEffect(() => {
    // Пришедший снимок обрывает ожидание: эффект перезапускается с `live`,
    // и таймер снимается, не дойдя до запроса.
    if (live) return undefined;

    let alive = true;
    const timer = setTimeout(() => {
      fetchRun(address)
        .then((data) => {
          if (alive) setFallback(data);
        })
        .catch((failure: Error) => {
          if (alive) setError(failure.message);
        });
    }, FALLBACK_DELAY_MS);

    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [address, live]);

  if (current === undefined) {
    return (
      <div className="run-page">
        <Breadcrumb pipeline={undefined} shortId={shortId} navigate={navigate} />
        <h1 className="run-title">Run</h1>
        {error === undefined ? (
          <EmptyState title="Loading…" />
        ) : (
          <Alert variant="destructive">
            <AlertTitle>Could not load the run</AlertTitle>
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
      </div>
    );
  }

  // Без выбора в адресе страница следит сама: отказ, ожидание решения, идущий
  // шаг. Выбор читателя слежение снимает; кнопка «Follow» возвращает его.
  const following = selection.job === undefined;
  const auto = pickFocus(current, lastAuto.current);
  if (following) lastAuto.current = auto;
  const focus = resolveFocus(current, selection, auto);
  const job = focus.job;
  const state = runState(current);
  const gates = current.alive === true || current.abandoned === true ? awaitingSteps(current) : [];
  const prefill = relaunchPrefill(current);
  // Работа, ждущая решения, в графе названа ждущей: её статус в журнале — `running`.
  const waitingJobs = new Set(gates.map(({ job: gateJob }) => gateJob.id));
  // Одно главное действие на состояние: возобновить упавший (в полосе отказа),
  // ответить на решение (в карточке), иначе — запустить законченный снова.
  const resumable =
    current.failure !== undefined && current.alive !== true && !current.filesGone && !current.swept && resumeJob(current) !== undefined;
  // У продолженного отказа главного действия здесь нет: оно — на странице продолжения.
  const runAgainPrimary = current.alive !== true && gates.length === 0 && !resumable && current.continuedIn === undefined;

  const selectJob = (jobId: string): void => select({ job: jobId });
  const openStep = (jobId: string, stepId: string | undefined): void => {
    select({ job: jobId, ...(stepId === undefined ? {} : { step: stepId }) });
    setReveal((value) => value + 1);
  };
  const openFailure = (): void => {
    const failure = current.failure;
    if (failure !== undefined) openStep(failure.job, failure.step);
  };
  const toggleFollow = (): void => {
    if (following) {
      // Остановить слежение — остаться там, где страница сейчас.
      if (job !== undefined) select({ job: job.id, ...(focus.step === undefined ? {} : { step: focus.step }) });
      return;
    }
    select({});
  };

  return (
    <div className="run-page">
      <Breadcrumb pipeline={current.pipeline} shortId={shortId} navigate={navigate} />
      <header className="run-head">
        <div className="run-head-title">
          <h1 className="run-title">
            {current.pipeline || 'run'} <span className="run-id">{shortId}</span>
          </h1>
          <StatusBadge kind={state.kind} label={state.label} />
          <ShadowBadge mode={current.mode} />
          {current.agentOverride === undefined ? null : (
            <Badge title="agent chosen for this run with --agent">agent: {current.agentOverride}</Badge>
          )}
        </div>
        <div className="run-head-actions">
          {current.alive !== true ? null : (
            <Tooltip content="Keep the page on the step that is running or waiting for input" side="left">
              <Button size="sm" variant="ghost" className="run-follow" aria-pressed={following} onClick={toggleFollow}>
                <Icon name={following ? 'eye' : 'eye-off'} />
                {following ? 'Following' : 'Follow'}
              </Button>
            </Tooltip>
          )}
          {current.alive !== true || current.abandoned === true ? null : <CancelRunButton address={address} />}
          {current.alive === true || prefill === undefined ? null : (
            <Button size="sm" variant={runAgainPrimary ? 'primary' : 'outline'} onClick={() => setRelaunch(true)}>
              <Icon name="play" />
              Run again
            </Button>
          )}
        </div>
        <RunVitals run={current} now={now} />
      </header>
      {/* Смена состояния прогона объявляется один раз, словом — а не каждым тиком. */}
      <p className="visually-hidden" role="status" aria-live="polite">
        Run status: {state.label}
      </p>

      {current.swept ? (
        <Alert className="run-note">
          <AlertTitle>Run was swept</AlertTitle>
          <AlertDescription>Only the manifest, state and usage remain — there are no further details.</AlertDescription>
        </Alert>
      ) : null}

      {current.filesGone ? (
        <Alert className="run-note">
          <AlertTitle>Run files were deleted</AlertTitle>
          <AlertDescription>
            Logs, prompts and diffs cannot be recovered; the usage summary kept in the store is shown above.
            {current.models === undefined || current.models.length === 0 ? null : (
              <>
                {' '}
                By model:{' '}
                {current.models
                  .map((slice) => `${slice.model} ${fmtTokens(slice.billableTokens)} · ${fmtMoney(slice.costUsd)}`)
                  .join('; ')}
                .
              </>
            )}
          </AlertDescription>
        </Alert>
      ) : null}

      {current.problem === undefined ? null : <ProblemNotice problem={current.problem} />}

      <FailureBanner run={current} address={address} navigate={navigate} onOpenStep={openFailure} />
      {current.allSkipped === true ? (
        <section className="run-failure tone-canceled" role="status" aria-labelledby="run-skipped-title">
          <div className="run-failure-head">
            <StatusIcon kind="skipped" size={20} />
            <div className="run-failure-text">
              <h2 id="run-skipped-title" className="run-failure-title">
                Nothing ran — every job was skipped by its conditions
              </h2>
              <p className="run-failure-where">The run finished without doing any work. Check the inputs and each job’s <span className="mono">if</span>.</p>
            </div>
          </div>
        </section>
      ) : null}

      {/*
        Решение принимается здесь же, где видно, о чём вопрос: та же карточка,
        что на экране «Решения», — диалог один, мест два.
      */}
      {gates.length === 0 ? null : (
        <div id="run-gate" className="run-gates">
          {gates.map(({ job: gateJob, step }) =>
            step.awaiting === undefined ? null : (
              <GateCard
                key={step.awaiting.wait_id}
                address={address}
                awaiting={step.awaiting}
                {...(fixedNow === undefined ? {} : { now: fixedNow })}
                {...(current.abandoned === true ? { abandoned: { shortId } } : {})}
                context={
                  <>
                    step{' '}
                    <span className="mono">
                      {gateJob.id}/{step.id}
                    </span>
                    {gateJob.description === undefined ? '' : ` · ${gateJob.description}`}
                    {step.awaiting.deadline === undefined ? null : <> · deadline {fmtTime(step.awaiting.deadline)}</>}
                  </>
                }
              />
            ),
          )}
        </div>
      )}

      {gates.length === 0 ? <LiveActivity run={current} now={now} onOpen={openStep} /> : null}

      <RunMap run={current} now={now} selected={job?.id} onSelect={selectJob} waitingJobs={waitingJobs} />

      {job === undefined ? (
        <EmptyState title="No jobs recorded" description="This run has no jobs in its journal." />
      ) : (
        <JobPanel
          key={job.id}
          projectKey={projectKey}
          address={address}
          run={current}
          job={job}
          navigate={navigate}
          selectedStep={focus.step}
          attempt={selection.job === job.id && selection.step === focus.step ? selection.attempt : undefined}
          reveal={{ count: revealCount, handled: revealHandled }}
          onSelectStep={(stepId) => select({ job: job.id, step: stepId })}
          onAttemptChange={(stepId, value) =>
            select({ job: job.id, step: stepId, ...(value === undefined ? {} : { attempt: value }) }, 'replace')
          }
          now={now}
        />
      )}

      {prefill === undefined ? null : (
        <RunLaunchDialog open={relaunch} preselect={prefill} onClose={() => setRelaunch(false)} navigate={navigate} />
      )}
    </div>
  );
}
