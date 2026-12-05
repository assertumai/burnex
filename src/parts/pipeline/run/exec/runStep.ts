import { join } from 'node:path';

import { extractRefusal, hasBackendUnavailable } from '../../backend/types.js';
import type { Predicate, RunStep, ScriptStep } from '../../document/model.js';
import type { Masker } from '../journal/mask.js';
import type { AttemptRecord, PredicateResult, StatusValue } from '../journal/schema.js';
import { planAttempt, runAttempts, type AttemptPlan } from './attempts.js';
import { runProcess, type ProcessResult } from './process.js';

/**
 * Исполнение шага командной строки.
 *
 * Полная проверка результата приходит отдельной группой задач; здесь
 * вычисляется только `exit_code`, а остальные предикаты подключаются через
 * `evaluate`. Разделение оставляет слои независимыми: цикл попыток не знает,
 * чем именно проверяется результат.
 *
 * Обобщён до «шаг, у которого есть argv» (design.md, решение 1): `RunStep`
 * отдаёт сюда своё `command`, `ScriptStep` — argv, собранный на раскрытии
 * (`step.resolved.argv`). Второго цикла попыток и второго вызова
 * `runProcess` в движке не заводится — вид шага задаёт только источник argv.
 */

/**
 * Шаг с готовым к исполнению argv: `run` либо `script`. Вызывающий обязан
 * передавать `script` только разрешённым (`step.resolved` определён) —
 * неразрешённый шаг движок отказывает раньше, не доходя до исполнителя
 * (`runner.ts`, `unresolvedScriptOutcome`).
 */
export type CommandStep = RunStep | ScriptStep;

export interface StepAttemptContext {
  readonly plan: AttemptPlan;
  readonly env: Readonly<Record<string, string>>;
  readonly stepDir: string;
}

export interface RunStepOptions {
  readonly step: CommandStep;
  readonly cwd: string;
  readonly stepDir: string;
  /** Окружение на попытку: BURNEX_ATTEMPT меняется от попытки к попытке. */
  readonly env: (plan: AttemptPlan) => Readonly<Record<string, string>>;
  readonly stallTimeoutMs?: number;
  readonly graceMs?: number;
  readonly signal?: AbortSignal;
  readonly onStall?: (silentMs: number) => void;
  readonly onAttemptStart?: (plan: AttemptPlan) => void;
  readonly onExpectFailed?: (plan: AttemptPlan, result: PredicateResult) => void;
  /** Маскировщик значений секретов журнала прогона: проходит строки `stdout.log` и `stderr.log`. */
  readonly masker?: Masker;
  /**
   * Оценка результата попытки. Умолчание проверяет только код возврата.
   * Может возвращать промис: судья внутри неё — асинхронный агентский вызов.
   */
  readonly evaluate?: (
    step: CommandStep,
    result: ProcessResult,
    plan: AttemptPlan,
  ) => readonly PredicateResult[] | Promise<readonly PredicateResult[]>;
  readonly canContinue?: (attempt: number) => boolean;
}

export interface RunStepResult {
  readonly status: StatusValue;
  readonly reason?: string;
  readonly attempts: readonly AttemptRecord[];
  readonly results: readonly (readonly PredicateResult[])[];
  readonly last: ProcessResult | undefined;
}

/**
 * Что запускать. Строка `run` с объявленной `shell` идёт как
 * `[...shell, command]`: оболочка получает команду последним аргументом, как
 * `sh -c` получает её сама. Без `shell` строка остаётся строкой — `runProcess`
 * запустит её прежним путём; списочная форма `shell` не затрагивает.
 */
function commandOf(step: CommandStep): readonly string[] | string {
  // Неразрешённый script сюда не доходит: движок отказывает ему раньше
  // (см. комментарий у CommandStep).
  if (step.kind === 'script') return step.resolved!.argv;
  if (typeof step.command === 'string' && step.shell !== undefined && step.shell.length > 0) {
    return [...step.shell, step.command];
  }
  return step.command;
}

export async function executeRunStep(options: RunStepOptions): Promise<RunStepResult> {
  const { step } = options;
  const evaluate = options.evaluate ?? evaluateExitCode;
  const records: AttemptRecord[] = [];
  const allResults: Array<readonly PredicateResult[]> = [];
  let last: ProcessResult | undefined;

  const loop = await runAttempts<AttemptRecord>({
    attempts: step.attempts,
    ...(options.canContinue === undefined ? {} : { canContinue: options.canContinue }),
    run: async (plan) => {
      options.onAttemptStart?.(plan);
      const startedAt = new Date().toISOString();

      const suffix = plan.attempt === 1 ? '' : `.${plan.attempt}`;
      const result = await runProcess({
        command: commandOf(step),
        cwd: options.cwd,
        env: options.env(plan),
        timeoutMs: step.timeoutMs,
        ...(options.stallTimeoutMs === undefined ? {} : { stallTimeoutMs: options.stallTimeoutMs }),
        ...(options.graceMs === undefined ? {} : { graceMs: options.graceMs }),
        ...(options.signal === undefined ? {} : { signal: options.signal }),
        ...(options.onStall === undefined ? {} : { onStall: options.onStall }),
        stdoutPath: join(options.stepDir, `stdout${suffix}.log`),
        stderrPath: join(options.stepDir, `stderr${suffix}.log`),
        ...(options.masker === undefined ? {} : { masker: options.masker }),
      });

      last = result;

      // Код пропуска проверяется до `evaluate`: разбор stdout по
      // `output_schema`, чтение файла выхода `script`, предикаты и судьи — всё
      // это живёт в `evaluate`, а шаг, сказавший «делать нечего», выхода не
      // пишет, и промах контракта не должен стать причиной. Пропуск терминален:
      // повтор вернул бы тот же ответ, а `attempts` рассчитаны на неудачи.
      if (
        result.outcome === 'exited' &&
        step.skipExitCode !== undefined &&
        result.exitCode === step.skipExitCode
      ) {
        allResults.push([
          {
            predicate: 'skip_exit_code',
            passed: true,
            hard: true,
            expected: step.skipExitCode,
            actual: result.exitCode,
          },
        ]);
        const skipped: AttemptRecord = {
          attempt: plan.attempt,
          status: 'skipped',
          reason: `шаг объявил пропуск: код ${step.skipExitCode}`,
          started_at: startedAt,
          finished_at: new Date().toISOString(),
          exit_code: result.exitCode,
        };
        records.push(skipped);
        return { passed: false, value: skipped, terminal: true };
      }

      const results =
        result.outcome === 'exited'
          ? await evaluate(step, result, plan)
          : [
              {
                predicate: result.outcome,
                passed: false,
                hard: true,
                detail: describeOutcome(result.outcome, step, result.forceKilled),
              } satisfies PredicateResult,
            ];

      allResults.push(results);
      for (const item of results) {
        if (!item.passed && item.hard) options.onExpectFailed?.(plan, item);
      }

      const passed = results.every((item) => item.passed || !item.hard);
      const status: StatusValue =
        result.outcome === 'canceled' ? 'canceled' : passed ? 'success' : 'failed';
      const reason = passed ? undefined : firstFailureReason(results);

      const record: AttemptRecord = {
        attempt: plan.attempt,
        status,
        ...(reason === undefined ? {} : { reason }),
        started_at: startedAt,
        finished_at: new Date().toISOString(),
        exit_code: result.exitCode,
      };
      records.push(record);

      // Командный шаг сам бэкенд не зовёт: отказ добирается сюда только через
      // судью, вызванного из `evaluate`, — тем же именем предиката, что и у
      // отказа агентского шага. Несостоявшийся запуск раннера шага `script`
      // терминален тоже: интерпретатор, которого нет на машине, за оставшиеся
      // попытки не появится (design.md, решение 7). `run` от этого правила не
      // затронут — его сегодняшнее поведение не меняется.
      const terminal =
        extractRefusal(results) !== undefined ||
        // CLI судьи, который не запустился, не запустится и на повторе шага.
        hasBackendUnavailable(results) ||
        (step.kind === 'script' && result.outcome === 'spawn_failed');

      return { passed: passed && result.outcome === 'exited', value: record, terminal };
    },
  });

  const lastStatus = records.at(-1)?.status;
  const status: StatusValue =
    lastStatus === 'canceled' ? 'canceled' : lastStatus === 'skipped' ? 'skipped' : loop.passed ? 'success' : 'failed';

  return {
    status,
    ...(status === 'success' ? {} : { reason: records.at(-1)?.reason ?? 'попытки исчерпаны' }),
    attempts: records,
    results: allResults,
    last,
  };
}

/**
 * Исход процесса, не дошедшего до собственного кода возврата.
 *
 * `spawn_failed` шага `script` называет раннер по имени, его команду и
 * подсказку (design.md, решение 7): интерпретатор, которого нет на машине, —
 * это не «код возврата 127», а именованный отказ, который отличим от отказа
 * самого скрипта.
 */
function describeOutcome(
  outcome: Exclude<ProcessResult['outcome'], 'exited'>,
  step: CommandStep,
  forceKilled: boolean,
): string {
  switch (outcome) {
    case 'timeout':
      return `Шаг не завершился за ${step.timeoutMs} мс${forceKilled ? ' и был добит' : ''}`;
    case 'canceled':
      return 'Прогон отменён';
    case 'stalled':
      // Командному шагу завершение за молчание не заказывается (`stallAction`
      // здесь не передаётся): ветка стоит ради полноты перечня исходов.
      return 'Шаг молчал и был остановлен';
    case 'spawn_failed':
      if (step.kind === 'script' && step.resolved !== undefined) {
        const resolved = step.resolved;
        const command = resolved.argv[0] ?? resolved.runner;
        return (
          `Раннер ${resolved.runner} не удалось запустить: команда «${command}» недоступна. ` +
          `Установите ${resolved.runner} либо объявите runners.${resolved.runner}.command`
        );
      }
      return 'Процесс шага не удалось запустить: проверьте команду и её доступность';
  }
}

function firstFailureReason(results: readonly PredicateResult[]): string | undefined {
  const failed = results.find((item) => !item.passed && item.hard);
  if (failed === undefined) return undefined;
  return failed.detail ?? failed.predicate;
}

/**
 * Умолчание: шаг без объявленных предикатов считается пройденным при нулевом
 * коде возврата. Остальные предикаты подключит группа проверки результата.
 */
export function evaluateExitCode(step: CommandStep, result: ProcessResult): PredicateResult[] {
  const declared = step.expect.filter(
    (predicate): predicate is Extract<Predicate, { kind: 'exit_code' }> =>
      predicate.kind === 'exit_code',
  );

  const expected = declared[0]?.value ?? 0;
  const passed = result.exitCode === expected;

  return [
    {
      predicate: 'exit_code',
      passed,
      hard: true,
      expected,
      actual: result.exitCode,
      ...(passed ? {} : { detail: `код возврата ${result.exitCode ?? 'нет'} вместо ${expected}` }),
    },
  ];
}

export { planAttempt };
