import { statusKind, statusLabel, type StatusKind } from '@burnex/ui';
import type { JobSnapshot, RunActivity, RunBudgetSnapshot, RunOverview, RunSnapshot, StatusValue, StepSnapshot } from './api';
import type { LaunchPrefill } from './runLaunch';
import { fmtDuration, fmtMoney, fmtTokens } from './format';

/**
 * Решения страницы прогона без отрисовки: что выбрать при открытии, как выбор
 * живёт в адресе, что показать в шапке и на шкалах бюджета, какой командой
 * возобновить. Компонент только держит состояние — правила здесь, где их
 * проверяет тест (у витрины нет интерактивных проверок, см. `ui/test`).
 */

/** Выбор читателя: работа, шаг и попытка шага. Пустой — страница выбирает сама. */
export interface RunSelection {
  readonly job?: string;
  readonly step?: string;
  readonly attempt?: number;
}

/** На что страница смотрит: работа и, если есть, её шаг. */
export interface RunFocus {
  readonly job: string;
  readonly step?: string;
}

const SELECTION_KEYS = ['job', 'step', 'attempt'] as const;

/** Выбор из строки запроса адреса (`?job=&step=&attempt=`). Мусор в `attempt` — не попытка. */
export function parseSelection(search: string): RunSelection {
  const params = new URLSearchParams(search);
  const job = params.get('job') ?? undefined;
  const step = params.get('step') ?? undefined;
  const attempt = Number(params.get('attempt'));
  return {
    ...(job === undefined || job === '' ? {} : { job }),
    ...(job === undefined || step === undefined || step === '' ? {} : { step }),
    ...(job === undefined || step === undefined || !Number.isInteger(attempt) || attempt < 1 ? {} : { attempt }),
  };
}

/**
 * Строка запроса с новым выбором. Чужие параметры адреса остаются как были:
 * страница правит только свои три ключа. Пустой выбор снимает их — адрес без
 * них и значит «страница выбирает сама».
 */
export function selectionSearch(search: string, selection: RunSelection): string {
  const params = new URLSearchParams(search);
  for (const key of SELECTION_KEYS) params.delete(key);
  if (selection.job !== undefined) {
    params.set('job', selection.job);
    if (selection.step !== undefined) {
      params.set('step', selection.step);
      if (selection.attempt !== undefined) params.set('attempt', String(selection.attempt));
    }
  }
  const text = params.toString();
  return text === '' ? '' : `?${text}`;
}

/** Вид карты работ на странице прогона: граф связей либо шкала времени. */
export type MapView = 'graph' | 'timeline';

/** Вид карты из адреса (`?view=`); без ключа или с чужим значением — `undefined`. */
export function parseMapView(search: string): MapView | undefined {
  const view = new URLSearchParams(search).get('view');
  return view === 'graph' || view === 'timeline' ? view : undefined;
}

/**
 * Строка запроса с выбранным видом карты. Вид пишется явно в обе стороны:
 * «назад» обязан вернуть прежний, даже когда он совпадает с запомненным.
 * Прочие параметры адреса (выбор работы и шага) остаются как были.
 */
export function mapViewSearch(search: string, view: MapView): string {
  const params = new URLSearchParams(search);
  params.set('view', view);
  return `?${params.toString()}`;
}

function isFailed(status: StatusValue | undefined): boolean {
  return status === 'failed' || status === 'budget_exceeded';
}

/**
 * Шаг работы, на котором она сейчас стоит. Запись шага появляется в состоянии
 * только по его завершении, поэтому у идущей работы «идущий шаг» — первый,
 * у которого записи ещё нет; ждущий решения называет себя сам.
 */
export function activeStep(job: JobSnapshot): StepSnapshot | undefined {
  const awaiting = job.steps.find((step) => step.awaiting !== undefined);
  if (awaiting !== undefined) return awaiting;
  if (job.status !== 'running') return undefined;
  return job.steps.find((step) => step.status === 'running') ?? job.steps.find((step) => step.status === undefined || step.status === 'pending');
}

function focusOf(job: JobSnapshot, step: StepSnapshot | undefined): RunFocus {
  return { job: job.id, ...(step === undefined ? {} : { step: step.id }) };
}

/** То, что требует внимания прямо сейчас: отказ, ожидание решения, идущий шаг. */
function attentionFocus(run: RunSnapshot): RunFocus | undefined {
  if (run.failure !== undefined && run.jobs.some((job) => job.id === run.failure?.job)) {
    return { job: run.failure.job, ...(run.failure.step === undefined ? {} : { step: run.failure.step }) };
  }

  const waiting = run.jobs.find((job) => job.steps.some((step) => step.awaiting !== undefined));
  if (waiting !== undefined) return focusOf(waiting, activeStep(waiting));

  // Из параллельно идущих — та, что началась позже: за ней и следят.
  const running = run.jobs
    .filter((job) => job.status === 'running')
    .sort((a, b) => (b.startedAt ?? '').localeCompare(a.startedAt ?? ''))[0];
  if (running !== undefined) return focusOf(running, activeStep(running));

  // Отказ работы в прогоне, который ещё не остановлен (или остановлен без
  // указателя): последний упавший шаг первой упавшей работы.
  const failed = run.jobs.find((job) => isFailed(job.status));
  if (failed !== undefined) return focusOf(failed, failed.steps.findLast((step) => isFailed(step.status)));

  return undefined;
}

/**
 * Что показать, когда читатель ничего не выбирал: отказ, иначе ожидание
 * решения, иначе идущий шаг, иначе первую работу. `previous` — прежний
 * собственный выбор страницы: когда внимания ничто не требует (прогон
 * закончился успехом), страница остаётся на последнем шаге, за которым
 * следила, а не прыгает в начало.
 */
export function pickFocus(run: RunSnapshot, previous?: RunFocus): RunFocus | undefined {
  const attention = attentionFocus(run);
  if (attention !== undefined) return attention;
  if (previous !== undefined && run.jobs.some((job) => job.id === previous.job)) return previous;
  const first = run.jobs[0];
  return first === undefined ? undefined : focusOf(first, first.steps[0]);
}

/**
 * Показанные работа и шаг. Выбор читателя сильнее собственного выбора
 * страницы, но только пока он указывает на существующее: ссылка на работу,
 * которой в прогоне нет, уступает автоматическому выбору, а не пустой странице.
 */
export function resolveFocus(
  run: RunSnapshot,
  manual: RunSelection,
  auto: RunFocus | undefined,
): { readonly job: JobSnapshot | undefined; readonly step: string | undefined } {
  const picked = manual.job === undefined ? undefined : run.jobs.find((job) => job.id === manual.job);
  if (picked !== undefined) {
    const step = picked.steps.find((item) => item.id === manual.step) ?? activeStep(picked) ?? picked.steps[0];
    return { job: picked, step: step?.id };
  }
  const job = run.jobs.find((item) => item.id === auto?.job) ?? run.jobs[0];
  const step = job?.steps.find((item) => item.id === auto?.step) ?? job?.steps[0];
  return { job, step: step?.id };
}

/**
 * Раскрыт ли вывод выбранного шага без щелчка. Раскрывается то, где есть что
 * читать: исполнявшийся шаг и идущий. Шаг, который не начинался (пропущен,
 * отменён до старта, ещё впереди) или ждёт решения человека, вывода не имеет —
 * пустая панель «вывода пока нет» только отодвинула бы остальное.
 */
export function outputOpenByDefault(job: JobSnapshot, step: StepSnapshot): boolean {
  if (step.awaiting !== undefined) return false;
  if (step.status === undefined) return activeStep(job)?.id === step.id;
  return step.status !== 'pending' && step.status !== 'skipped';
}

/**
 * Состояние прогона, работы или шага для `StatusBadge`: вид значка и слово из
 * общего словаря витрины (`statusLabel`). Слово обязательно, цвет и значок
 * его только сопровождают.
 */
export interface RunState {
  readonly kind: StatusKind;
  readonly label: string;
}

function stateOf(status: string | undefined): RunState {
  if (status === undefined) return { kind: 'queued', label: 'Not started' };
  return { kind: statusKind(status), label: statusLabel(status) };
}

const WAITING: RunState = { kind: 'waiting', label: statusLabel('waiting') };

/** Ждёт ли прогон решения человека: тогда «идёт» — неправда, он стоит. */
export function awaitingSteps(run: RunSnapshot): readonly { readonly job: JobSnapshot; readonly step: StepSnapshot }[] {
  return run.jobs.flatMap((job) =>
    job.steps.filter((step) => step.awaiting !== undefined).map((step) => ({ job, step })),
  );
}

/**
 * Состояние прогона для шапки. «Ждёт решения» и «оборван» из статуса не
 * следуют — у ждущего статус `running`, у оборванного `failed` либо всё ещё
 * `running`, — а человеку важны именно они.
 */
export function runState(run: RunSnapshot): RunState {
  if (run.abandoned === true || run.interrupted === true) return stateOf('interrupted');
  if (run.status === 'running' && awaitingSteps(run).length > 0) return WAITING;
  // Успех без единой исполненной работы — не зелёный: «ничего не исполнено».
  if (run.allSkipped === true) return stateOf('all_skipped');
  return stateOf(run.status);
}

/** Состояние работы: ждущая решения названа ждущей, хотя её статус в журнале — `running`. */
export function jobState(job: JobSnapshot): RunState {
  if (job.steps.some((step) => step.awaiting !== undefined)) return WAITING;
  return stateOf(job.status);
}

/** Состояние шага: идущий шаг записи ещё не имеет, и статус берётся из положения в работе. */
export function stepState(job: JobSnapshot, step: StepSnapshot): RunState {
  if (step.awaiting !== undefined) return WAITING;
  if (step.status === undefined && activeStep(job)?.id === step.id) return stateOf('running');
  // Шаг пропущенной работы не «ещё не начат»: он не начнётся — его пропустили вместе с работой.
  if ((step.status === undefined || step.status === 'pending') && job.status === 'skipped') return stateOf('skipped');
  return stateOf(step.status);
}

/**
 * Шаг, который шёл, когда процесс движка исчез: первый шаг без записи в
 * работе, на которой прогон оборвался. Записи у него нет — движок не успел её
 * сделать, — и без этой отметки он читался бы «не начатым».
 */
export function interruptedStep(run: RunSnapshot, job: JobSnapshot): StepSnapshot | undefined {
  if (run.failure?.kind !== 'interrupted' || run.failure.job !== job.id) return undefined;
  return job.steps.find((step) => step.status === 'running') ?? job.steps.find((step) => step.status === undefined || step.status === 'pending');
}

/** Состояние шага в прогоне: оборванный шаг назван оборванным, остальные — как `stepState`. */
export function stepStateIn(run: RunSnapshot, job: JobSnapshot, step: StepSnapshot): RunState {
  return interruptedStep(run, job)?.id === step.id ? stateOf('interrupted') : stepState(job, step);
}

/** Состояние работы в прогоне: работа, на которой прогон оборвался, — оборванная, а не упавшая. */
export function jobStateIn(run: RunSnapshot, job: JobSnapshot): RunState {
  return run.failure?.kind === 'interrupted' && run.failure.job === job.id ? stateOf('interrupted') : jobState(job);
}

/**
 * Группа списка шагов работы. Короткая работа показывается по порядку
 * пайплайна; в длинной то, что требует внимания (отказ, ожидание решения,
 * идущий шаг), стоит первым, а успешные и пропущенные свёрнуты в одну строку
 * со счётом — их читают реже всего.
 */
export interface StepGroup {
  readonly key: 'attention' | 'ordered' | 'pending' | 'succeeded' | 'skipped';
  readonly label?: string;
  readonly steps: readonly StepSnapshot[];
  /** Группа свёрнута по умолчанию; выбранный шаг группу всегда раскрывает. */
  readonly collapsed: boolean;
}

/** С какого числа шагов список работы группируется по состоянию. */
export const GROUP_STEPS_FROM = 6;

export function stepGroups(job: JobSnapshot, selected: string | undefined): readonly StepGroup[] {
  if (job.steps.length < GROUP_STEPS_FROM) return [{ key: 'ordered', steps: job.steps, collapsed: false }];
  const attention: StepSnapshot[] = [];
  const pending: StepSnapshot[] = [];
  const succeeded: StepSnapshot[] = [];
  const skipped: StepSnapshot[] = [];
  for (const step of job.steps) {
    const kind = stepState(job, step).kind;
    if (kind === 'success') succeeded.push(step);
    else if (kind === 'skipped') skipped.push(step);
    else if (kind === 'queued') pending.push(step);
    else attention.push(step);
  }
  const holds = (steps: readonly StepSnapshot[]): boolean => steps.some((step) => step.id === selected);
  const groups: StepGroup[] = [];
  if (attention.length > 0) groups.push({ key: 'attention', label: 'Needs attention', steps: attention, collapsed: false });
  if (pending.length > 0) groups.push({ key: 'pending', label: 'Up next', steps: pending, collapsed: false });
  if (succeeded.length > 0) {
    groups.push({ key: 'succeeded', label: `Succeeded (${succeeded.length})`, steps: succeeded, collapsed: !holds(succeeded) });
  }
  if (skipped.length > 0) {
    groups.push({ key: 'skipped', label: `Skipped (${skipped.length})`, steps: skipped, collapsed: !holds(skipped) });
  }
  return groups;
}

/**
 * Сколько прогон идёт или шёл. У идущего конца нет, и время считается до
 * «сейчас»; у оборванного — до последней записи состояния: дальше процесса
 * уже не было.
 */
export function runElapsedMs(run: RunSnapshot, now: number): number | undefined {
  if (run.startedAt === undefined) return undefined;
  const start = Date.parse(run.startedAt);
  const end =
    run.finishedAt !== undefined
      ? Date.parse(run.finishedAt)
      : run.alive === true
        ? now
        : run.budget === undefined
          ? undefined
          : Date.parse(run.budget.asOf);
  if (end === undefined || Number.isNaN(start) || Number.isNaN(end)) return undefined;
  return Math.max(0, end - start);
}

/** Шкала потолка: сколько израсходовано, сколько объявлено и насколько это близко. */
export interface BudgetMeter {
  readonly key: 'tokens' | 'cost' | 'wallclock';
  readonly label: string;
  readonly used: string;
  readonly limit: string;
  /** Доля потолка, от 0; больше 1 — потолок перейдён. */
  readonly ratio: number;
  readonly percent: number;
  readonly state: 'ok' | 'near' | 'over';
  /** Слово состояния рядом с числом: шкала не должна говорить одним цветом. */
  readonly stateWord?: string;
}

/** Доля потолка, с которой шкала предупреждает. */
export const BUDGET_NEAR_RATIO = 0.8;

function meter(key: BudgetMeter['key'], label: string, used: number, limit: number, fmt: (value: number) => string): BudgetMeter {
  const ratio = limit <= 0 ? 1 : used / limit;
  const state = ratio >= 1 ? 'over' : ratio >= BUDGET_NEAR_RATIO ? 'near' : 'ok';
  return {
    key,
    label,
    used: fmt(used),
    limit: fmt(limit),
    ratio,
    percent: Math.round(ratio * 100),
    state,
    ...(state === 'ok' ? {} : { stateWord: state === 'over' ? 'limit reached' : 'near limit' }),
  };
}

/** Время прогона по счёту движка, досчитанное до «сейчас», пока оно идёт. */
export function budgetWallclockMs(budget: RunBudgetSnapshot, now: number): number {
  if (!budget.ticking) return budget.wallclockMs;
  const since = Date.parse(budget.asOf);
  return budget.wallclockMs + (Number.isNaN(since) ? 0 : Math.max(0, now - since));
}

/** Шкалы только объявленных потолков: без потолка сравнивать не с чем. */
export function budgetMeters(budget: RunBudgetSnapshot | undefined, now: number): readonly BudgetMeter[] {
  if (budget === undefined) return [];
  const meters: BudgetMeter[] = [];
  if (budget.tokensLimit !== undefined) {
    meters.push(meter('tokens', 'Tokens', budget.tokensUsed, budget.tokensLimit, fmtTokens));
  }
  if (budget.costLimitUsd !== undefined) {
    meters.push(meter('cost', 'Cost', budget.costUsedUsd ?? 0, budget.costLimitUsd, fmtMoney));
  }
  if (budget.wallclockLimitMs !== undefined) {
    meters.push(meter('wallclock', 'Time', budgetWallclockMs(budget, now), budget.wallclockLimitMs, fmtDuration));
  }
  return meters;
}

/**
 * Команда возобновления для буфера обмена. Движок записывает её в состояние
 * сам; у оборванного прогона записи нет, и команда собирается тем же видом —
 * с работы, на которой прогон стоял.
 */
export function resumeCommand(run: RunSnapshot, shortId: string): string | undefined {
  if (run.resume !== undefined) return run.resume.command;
  if (run.failure === undefined) return undefined;
  return `burnex resume ${shortId} --from ${run.failure.job}`;
}

/** Работа, с которой возобновление имеет смысл: названная движком, иначе упавшая. */
export function resumeJob(run: RunSnapshot): string | undefined {
  return run.resume?.blockedBy ?? run.failure?.job;
}

/** Короткий идентификатор прогона — хвост полного, как в таблице прогонов и в CLI. */
export function shortRunId(runId: string): string {
  return runId.slice(runId.lastIndexOf('-') + 1);
}

/** Где прогон остановился: работа и шаг — `build › test`. */
export function failureWhere(run: RunSnapshot): string | undefined {
  const failure = run.failure;
  if (failure === undefined) return undefined;
  return failure.step === undefined ? failure.job : `${failure.job} › ${failure.step}`;
}

/** Чем прогон запущен — предзаполнение формы «запустить снова». */
export function relaunchPrefill(run: RunSnapshot): LaunchPrefill | undefined {
  if (run.launch === undefined) return undefined;
  return {
    projectKey: run.projectKey,
    pipeline: run.launch.pipeline,
    inputs: run.launch.inputs,
    ...(run.launch.env === undefined ? {} : { env: run.launch.env }),
    ...(run.launch.shadow === true ? { shadow: true } : {}),
    ...(run.launch.agent === undefined ? {} : { agent: run.launch.agent }),
  };
}

/** С какой тишины строка текущей работы говорит «нет вывода», а не просто «идёт». */
export const SILENCE_NOTICE_MS = 120_000;

/**
 * Строка «текущей работы» живого прогона: что идёт, сколько, сколько
 * израсходовано и не молчит ли оно. Заменяется, а не дописывается: один шаг —
 * одна строка, остальные идущие названы числом.
 */
export interface ActivityLine {
  readonly job: string;
  readonly step: string;
  readonly attempt: number;
  readonly elapsedMs: number;
  /** Токены шага к этому мигу — из сводки расхода; нет — бэкенд ещё не сообщал. */
  readonly tokens?: number;
  /** Сколько шаг молчит — только когда тишина дольше `SILENCE_NOTICE_MS`. */
  readonly silentMs?: number;
  /** Пауза перед повтором после отказа бэкенда: сколько осталось и почему. */
  readonly waiting?: {
    readonly reason: 'rate_limit' | 'transient';
    readonly remainingMs: number;
    readonly retry: number;
    readonly maxRetries: number;
  };
  /** Сколько ещё шагов идёт параллельно. */
  readonly others: number;
}

function elapsedSince(iso: string | undefined, now: number): number | undefined {
  if (iso === undefined) return undefined;
  const at = Date.parse(iso);
  return Number.isNaN(at) ? undefined : Math.max(0, now - at);
}

export function activityLine(run: RunSnapshot, now: number): ActivityLine | undefined {
  if (run.alive !== true) return undefined;
  const activity: RunActivity | undefined = run.activity?.[0];
  if (activity === undefined) return undefined;
  const elapsed = elapsedSince(activity.startedAt, now) ?? 0;
  const silent = elapsedSince(activity.lastOutputAt ?? activity.startedAt, now) ?? 0;
  const usage = run.jobs.find((job) => job.id === activity.job)?.steps.find((step) => step.id === activity.step)?.usage;
  const waiting = activity.waiting;
  const remaining = waiting === undefined ? undefined : elapsedSince(waiting.until, now);
  return {
    job: activity.job,
    step: activity.step,
    attempt: activity.attempt,
    elapsedMs: elapsed,
    ...(usage?.billableTokens === null || usage?.billableTokens === undefined || usage.billableTokens === 0
      ? {}
      : { tokens: usage.billableTokens }),
    // Пауза перед повтором — не тишина: шаг молчит потому, что ждёт.
    ...(waiting === undefined && silent >= SILENCE_NOTICE_MS ? { silentMs: silent } : {}),
    ...(waiting === undefined
      ? {}
      : {
          waiting: {
            reason: waiting.reason,
            // `elapsedSince` до будущего мига — ноль; оставшееся считается обратным ходом.
            remainingMs: remaining === undefined ? 0 : Math.max(0, Date.parse(waiting.until) - now),
            retry: waiting.retry,
            maxRetries: waiting.maxRetries,
          },
        }),
    others: Math.max(0, (run.activity?.length ?? 1) - 1),
  };
}

/** Отрезок полосы работы на шкале времени: исполнение шага либо ожидание человека. */
export interface TimelineSegment {
  readonly step: string;
  readonly kind: 'work' | 'human';
  readonly start: number;
  readonly end: number;
  /** Повторных попыток у шага: больше нуля — шаг повторялся. */
  readonly retries: number;
  readonly state: RunState;
}

export interface TimelineRow {
  readonly job: string;
  readonly state: RunState;
  readonly start: number;
  readonly end: number;
  readonly segments: readonly TimelineSegment[];
  /** Работа ещё идёт: правый край полосы — «сейчас». */
  readonly open: boolean;
}

export interface RunTimeline {
  readonly start: number;
  readonly end: number;
  readonly rows: readonly TimelineRow[];
  /** Работы, которые не начинались: на шкале им места нет, они названы числом. */
  readonly notStarted: number;
}

function at(iso: string | undefined): number | undefined {
  if (iso === undefined) return undefined;
  const value = Date.parse(iso);
  return Number.isNaN(value) ? undefined : value;
}

/** Шаг, на котором ждали человека: ожидание решения, идущее или уже отвеченное. */
function humanStep(step: StepSnapshot): boolean {
  return step.awaiting !== undefined || step.decision !== undefined;
}

/**
 * Шкала времени прогона: строка на работу, полоса от её начала до конца
 * (у идущей — до «сейчас»), внутри — отрезки шагов. Ожидание человека —
 * отдельным видом отрезка: его время — не время агента. Работы без начала
 * на шкалу не попадают.
 */
export function runTimeline(run: RunSnapshot, now: number): RunTimeline | undefined {
  const live = run.alive === true;
  const rows: TimelineRow[] = [];
  let notStarted = 0;
  for (const job of run.jobs) {
    const start = at(job.startedAt);
    if (start === undefined) {
      notStarted += 1;
      continue;
    }
    const segments: TimelineSegment[] = [];
    for (const step of job.steps) {
      const stepStart = at(step.startedAt) ?? (step.awaiting === undefined ? undefined : at(step.awaiting.since));
      if (stepStart === undefined) continue;
      const stepEnd = at(step.finishedAt) ?? (live ? now : stepStart);
      segments.push({
        step: step.id,
        kind: humanStep(step) ? 'human' : 'work',
        start: stepStart,
        end: Math.max(stepStart, stepEnd),
        retries: Math.max(0, step.attempts - 1),
        state: stepState(job, step),
      });
    }
    const finished = at(job.finishedAt);
    const open = finished === undefined && live && job.status === 'running';
    const end = finished ?? (open ? now : Math.max(start, ...segments.map((segment) => segment.end)));
    rows.push({ job: job.id, state: jobState(job), start, end: Math.max(start, end), segments, open });
  }
  if (rows.length === 0) return undefined;
  const runStart = Math.min(...rows.map((row) => row.start), at(run.startedAt) ?? Number.POSITIVE_INFINITY);
  const runEnd = Math.max(...rows.map((row) => row.end), at(run.finishedAt) ?? 0, live ? now : 0);
  return { start: runStart, end: Math.max(runStart + 1, runEnd), rows, notStarted };
}

/**
 * Обычный прогон пайплайна по его истории: медиана длительности и стоимости
 * успешных прогонов и объявленный денежный потолок последнего. Медиана, а не
 * среднее: один зависший прогон не должен делать «обычным» час.
 */
export interface TypicalRun {
  /** Сколько успешных прогонов легло в медиану. */
  readonly samples: number;
  readonly durationMs?: number;
  readonly costUsd?: number;
  readonly costLimitUsd?: number;
}

function median(values: readonly number[]): number | undefined {
  if (values.length === 0) return undefined;
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[middle] : ((sorted[middle - 1] ?? 0) + (sorted[middle] ?? 0)) / 2;
}

export function typicalRun(runs: readonly RunOverview[]): TypicalRun | undefined {
  const done = runs.filter((run) => run.status === 'success' && !run.running);
  const duration = median(done.flatMap((run) => (run.durationMs === undefined ? [] : [run.durationMs])));
  const cost = median(done.flatMap((run) => (run.usage?.costUsd === null || run.usage?.costUsd === undefined ? [] : [run.usage.costUsd])));
  const limit = runs.find((run) => run.costLimitUsd !== undefined)?.costLimitUsd;
  if (duration === undefined && cost === undefined && limit === undefined) return undefined;
  return {
    samples: done.length,
    ...(duration === undefined ? {} : { durationMs: duration }),
    ...(cost === undefined ? {} : { costUsd: cost }),
    ...(limit === undefined ? {} : { costLimitUsd: limit }),
  };
}

/** «Usually 2m · $0.04 · budget $1.00» — пусто, когда сказать нечего. */
export function typicalRunText(typical: TypicalRun | undefined): string | undefined {
  if (typical === undefined) return undefined;
  const usual = [
    typical.durationMs === undefined ? undefined : fmtDuration(typical.durationMs),
    typical.costUsd === undefined ? undefined : fmtMoney(typical.costUsd),
  ].filter((part): part is string => part !== undefined);
  const parts = [
    usual.length === 0 ? undefined : `usually ${usual.join(' · ')}`,
    typical.costLimitUsd === undefined ? undefined : `budget ${fmtMoney(typical.costLimitUsd)}`,
  ].filter((part): part is string => part !== undefined);
  return parts.length === 0 ? undefined : parts.join(' · ');
}
