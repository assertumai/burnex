import type { BudgetState, DecisionRecord, StatusValue, StepRecord } from '../pipeline/run/journal/schema.js';

/** Причина остановки шага из закрытого перечня движка (`HaltCauseSchema`). */
export type HaltCause = NonNullable<StepRecord['cause']>;

/**
 * Где и почему остановился прогон — указатель для полосы отказа на странице
 * прогона. Чистая функция от уже собранных работ снимка: читатель полосы не
 * должен заново обходить граф, чтобы узнать то, что движок записал причиной.
 */

/** То, что указателю нужно знать о шаге и работе; снимок несёт больше. */
export interface FailureStepView {
  readonly id: string;
  readonly status?: StatusValue;
  readonly reason?: string;
  /** Причина неуспеха из закрытого перечня движка (`cause` записи шага). */
  readonly cause?: HaltCause;
  readonly attempts: number;
  readonly decision?: DecisionRecord;
}

export interface FailureJobView {
  readonly id: string;
  readonly status?: StatusValue;
  readonly reason?: string;
  readonly steps: readonly FailureStepView[];
}

export interface FailurePointer {
  /** Что остановило прогон: отказ шага, потолок бюджета, отклонение человеком, обрыв процесса. */
  readonly kind: 'failed' | 'budget' | 'rejected' | 'canceled' | 'interrupted';
  readonly job: string;
  readonly step?: string;
  /** Причина словами движка: `reason` шага, а без неё — работы. */
  readonly reason?: string;
  /**
   * Причина из закрытого перечня движка, если шаг её записал: по ней витрина
   * называет отказ своими словами, а `reason` остаётся подробностью.
   */
  readonly cause?: HaltCause;
  /** Сколько попыток шаг сделал, если он исполнялся. */
  readonly attempts?: number;
}

/**
 * Прогон оборван: его процесс исчез, не записав исхода. Это и прогон, чей обрыв
 * уже записала сверка (`interrupted_at`, статус `failed`), и прогон, оставшийся
 * `running` без живого владельца, — читателю они неотличимы: ничего не
 * исполняется, продолжить можно с работы, которая шла. `blockedBy` — эта
 * работа по записи сверки (`resume.blocked_by`), если запись есть.
 */
export interface Interruption {
  readonly blockedBy?: string;
}

const STOPPED: readonly StatusValue[] = ['failed', 'budget_exceeded', 'canceled'];

function isFailed(status: StatusValue | undefined): boolean {
  return status === 'failed' || status === 'budget_exceeded';
}

function causeOf(step: FailureStepView | undefined): { cause?: HaltCause } {
  return step?.cause === undefined ? {} : { cause: step.cause };
}

function attemptsOf(step: FailureStepView | undefined): { attempts?: number } {
  return step === undefined || step.attempts === 0 ? {} : { attempts: step.attempts };
}

/**
 * Указатель отказа. Порядок источников — от самого точного: обрыв процесса
 * указывает на работу, которая шла (названную сверкой, иначе идущую, иначе
 * первую упавшую); превышение потолка движок записывает с работой и шагом;
 * отказ шага виден его статусом; отклонение человеком — решением с эффектом
 * `reject`. Прогон, который идёт или закончился успехом, указателя не имеет.
 */
export function locateFailure(
  status: StatusValue | undefined,
  jobs: readonly FailureJobView[],
  exceeded: BudgetState['exceeded'],
  interruption: Interruption | undefined,
): FailurePointer | undefined {
  if (interruption !== undefined) {
    const job =
      jobs.find((item) => item.id === interruption.blockedBy) ??
      jobs.find((item) => item.status === 'running') ??
      jobs.find((item) => isFailed(item.status));
    if (job === undefined) return undefined;
    return { kind: 'interrupted', job: job.id, ...(job.reason === undefined ? {} : { reason: job.reason }) };
  }
  if (status === undefined || !STOPPED.includes(status)) return undefined;

  if (exceeded !== undefined) {
    const step = jobs.find((job) => job.id === exceeded.job)?.steps.find((item) => item.id === exceeded.step);
    return {
      kind: 'budget',
      job: exceeded.job,
      step: exceeded.step,
      ...(step?.reason === undefined ? {} : { reason: step.reason }),
      ...causeOf(step),
      ...attemptsOf(step),
    };
  }

  const failedJob = jobs.find((job) => isFailed(job.status));
  if (failedJob !== undefined) {
    const step = failedJob.steps.findLast((item) => isFailed(item.status));
    const reason = step?.reason ?? failedJob.reason;
    return {
      kind: failedJob.status === 'budget_exceeded' ? 'budget' : 'failed',
      job: failedJob.id,
      ...(step === undefined ? {} : { step: step.id }),
      ...(reason === undefined ? {} : { reason }),
      ...causeOf(step),
      ...attemptsOf(step),
    };
  }

  for (const job of jobs) {
    const step = job.steps.find((item) => item.decision?.effect === 'reject');
    if (step === undefined) continue;
    const reason = step.decision?.reason ?? step.reason ?? job.reason;
    return { kind: 'rejected', job: job.id, step: step.id, ...(reason === undefined ? {} : { reason }) };
  }

  const canceled = jobs.find((job) => job.status === 'canceled' && job.reason !== undefined) ?? jobs.find((job) => job.status === 'canceled');
  if (canceled === undefined) return undefined;
  return { kind: 'canceled', job: canceled.id, ...(canceled.reason === undefined ? {} : { reason: canceled.reason }) };
}
