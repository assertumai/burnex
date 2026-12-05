import { randomUUID } from 'node:crypto';
import { join } from 'node:path';

import type { BackendAdapter, BackendRefusal } from '../../backend/types.js';
import type { BackendSlots } from '../../backend/slots.js';
import {
  BACKEND_REFUSAL_PREDICATE,
  BACKEND_UNAVAILABLE_PREDICATE,
  describeRefusal,
  describeSpawnFailure,
  emptyUsage,
  mergeUsage,
  messagePrefix,
  structuredOutputMode,
  withCallCost,
} from '../../backend/types.js';
import { structuredFromText, withSchemaSection } from '../../backend/textSchema.js';
import { judgeVerdictSchemaPath, parseVerdict } from '../../expect/verdict.js';
import type { PredicateResult, Usage } from '../journal/schema.js';
import type { RunJournal } from '../journal/writer.js';
import type { Predicate } from '../../document/model.js';
import { priceUsage, type PriceCatalog } from '../budget/priceCatalog.js';
import { createLineBuffer } from './lines.js';
import { canceledBeforeStart, runProcess } from './process.js';

/**
 * Второй, асинхронный проход попытки.
 *
 * Синхронный проход (`expect/evaluate.ts`) вычисляет структурные предикаты и
 * оставляет судей заготовками «не вычислен» — он не знает про адаптеры,
 * сессии и журнал. Этот проход вызывает судей по объявленному порядку и
 * подставляет их вердикты на свои места, не трогая позиции остальных
 * предикатов: читающему важен порядок, который он написал.
 *
 * Общий для командного и агентского шага — единственная разница между ними
 * снаружи этого модуля: что именно передано как `text`/`structured`.
 */

type JudgePredicate = Extract<Predicate, { kind: 'judge' }>;

export interface JudgePassOptions {
  readonly predicates: readonly Predicate[];
  /** Результат синхронного прохода — тот же порядок, судьи в нём — заготовки. */
  readonly firstPass: readonly PredicateResult[];
  /** Задание шага без блока контекста: `step.prompt` либо командная строка. */
  readonly task: string;
  readonly text: string;
  /**
   * Командный шаг без output_schema структурированного вывода не имеет — его
   * место занимает stdout.
   */
  readonly structured: unknown;
  readonly cwd: string;
  readonly stepDir: string;
  readonly attempt: number;
  readonly timeoutMs: number;
  readonly stallTimeoutMs?: number;
  readonly signal?: AbortSignal;
  readonly onStall?: (silentMs: number) => void;
  /** Что делать с молчащим CLI судьи (`defaults.stall_action`) — как у агентского шага. */
  readonly stallAction?: 'notify' | 'kill';
  /**
   * Окружение шага — то же, что получает процесс самого шага (`buildStepEnv`).
   * Процесс запускается без наследования окружения (`extendEnv: false`), и без
   * этого поля судья шёл бы с одним `launch.env` бэкенда — то есть без `PATH`.
   * Бэкенд, чей бинарник лежит вне системного пути по умолчанию (`~/.local/bin`
   * у Codex, нестандартный префикс npm у Claude Code), не запускался бы вовсе:
   * «Процесс судьи не удалось запустить» при исправно отработавшем шаге.
   */
  readonly env?: Readonly<Record<string, string>>;
  readonly adapterFor: (name: string) => BackendAdapter;
  /** Учётные данные бэкенда по имени: судья получает их так же, как агентский шаг. */
  readonly credentialsFor?: (name: string) => Readonly<Record<string, string>> | undefined;
  readonly defaultAgent: string;
  /** Место бэкенда: судья занимает его на общих основаниях с агентским шагом. */
  readonly backendSlots?: BackendSlots;
  readonly journal: RunJournal;
  /** Сквозной номер вызова в пределах шага: растёт через попытки и предикаты. */
  readonly nextCallIndex: () => number;
  /** Действующий бюджет ещё не исчерпан — проверяется перед каждым вызовом. */
  readonly canCall: () => boolean;
  readonly onUsage: (usage: Usage) => void;
  /** Каталог цен: судья оценивается по своим бэкенду и модели до сложения с попыткой. */
  readonly priceCatalog?: PriceCatalog;
}

export async function runJudgePass(
  options: JudgePassOptions,
): Promise<readonly PredicateResult[]> {
  // Попытка уже отклонена жёстким предиктом, вычисленным без обращения к
  // агенту, — платить токенами и минутами за суждение о ней незачем.
  const hardStructuralFailure = options.firstPass.some(
    (result, index) =>
      options.predicates[index]?.kind !== 'judge' && result.hard && !result.passed,
  );
  if (hardStructuralFailure) return options.firstPass;

  const results = [...options.firstPass];

  for (const [index, predicate] of options.predicates.entries()) {
    if (predicate.kind !== 'judge') continue;

    if (!options.canCall()) {
      results[index] = unevaluated(predicate, 'действующий бюджет уже исчерпан');
      continue;
    }

    const otherResults = results.filter((_, otherIndex) => otherIndex !== index);
    const call = await callJudge({
      predicate,
      task: options.task,
      text: options.text,
      structured: options.structured,
      otherResults,
      cwd: options.cwd,
      stepDir: options.stepDir,
      attempt: options.attempt,
      timeoutMs: options.timeoutMs,
      ...(options.stallTimeoutMs === undefined ? {} : { stallTimeoutMs: options.stallTimeoutMs }),
      ...(options.signal === undefined ? {} : { signal: options.signal }),
      ...(options.onStall === undefined ? {} : { onStall: options.onStall }),
      ...(options.stallAction === undefined ? {} : { stallAction: options.stallAction }),
      ...(options.env === undefined ? {} : { env: options.env }),
      adapter: options.adapterFor(predicate.agent ?? options.defaultAgent),
      ...(options.credentialsFor === undefined
        ? {}
        : { credentials: options.credentialsFor(predicate.agent ?? options.defaultAgent) }),
      ...(options.backendSlots === undefined ? {} : { backendSlots: options.backendSlots }),
      journal: options.journal,
      callIndex: options.nextCallIndex(),
      ...(options.priceCatalog === undefined ? {} : { priceCatalog: options.priceCatalog }),
    });

    options.onUsage(call.usage);
    results[index] = call.result;
    // Отказ бэкенда на судье — не вердикт: дальнейших судей звать незачем,
    // они уперлись бы в тот же отказ. То же — CLI судьи, который не запустился.
    if (
      call.result.predicate === BACKEND_REFUSAL_PREDICATE ||
      call.result.predicate === BACKEND_UNAVAILABLE_PREDICATE
    ) {
      break;
    }
  }

  return results;
}

function unevaluated(predicate: JudgePredicate, reason: string): PredicateResult {
  return {
    predicate: 'judge',
    passed: true,
    hard: false,
    expected: predicate.claim,
    detail: `не вычислен: ${reason}`,
  };
}

interface CallJudgeOptions {
  readonly predicate: JudgePredicate;
  readonly task: string;
  readonly text: string;
  readonly structured: unknown;
  readonly otherResults: readonly PredicateResult[];
  readonly cwd: string;
  readonly stepDir: string;
  readonly attempt: number;
  readonly timeoutMs: number;
  readonly stallTimeoutMs?: number;
  readonly signal?: AbortSignal;
  readonly onStall?: (silentMs: number) => void;
  readonly stallAction?: 'notify' | 'kill';
  readonly env?: Readonly<Record<string, string>>;
  readonly adapter: BackendAdapter;
  readonly credentials?: Readonly<Record<string, string>> | undefined;
  readonly backendSlots?: BackendSlots;
  readonly journal: RunJournal;
  readonly callIndex: number;
  readonly priceCatalog?: PriceCatalog;
}

interface CallJudgeResult {
  readonly result: PredicateResult;
  readonly usage: Usage;
}

async function callJudge(options: CallJudgeOptions): Promise<CallJudgeResult> {
  const { predicate, adapter } = options;
  // Бэкенд без нативной схемы, но с итоговым текстом: схему вердикта держит
  // движок (`backend-structured-output`, решение 2).
  const textMode = structuredOutputMode(adapter.capabilities) === 'text';
  const prompt = textMode ? withSchemaSection(buildPrompt(options), judgeVerdictSchemaPath()) : buildPrompt(options);

  const invocation = {
    prompt,
    cwd: options.cwd,
    ...(predicate.model === undefined ? {} : { model: predicate.model }),
    // Свежий разговор, продолжение выключено: судья не должен ни попасть в
    // сессию шага, ни начать общую с другим вызовом. Идентификатор для этого
    // заводится только там, где его принимает бэкенд: адаптеру, который
    // заводит нить сам (`sessionIdSource: 'backend'`), выдуманный
    // идентификатор передавать нельзя — у бэкенда такой нити нет, и запуск
    // либо отказал бы, либо продолжил бы чужую.
    ...(adapter.capabilities.sessionIdSource === 'engine' ? { sessionId: randomUUID() } : {}),
    resumeSession: false,
    ...(textMode ? {} : { outputSchemaPath: judgeVerdictSchemaPath() }),
  };
  const launch = adapter.launch(invocation);

  const dir = options.journal.prepareJudgeCall(options.stepDir, options.callIndex);
  options.journal.writeStepFile(dir, 'prompt.txt', prompt);

  let usage = emptyUsage(adapter.name, predicate.model, 0);
  let structured: unknown;
  let text: string | undefined;
  const pieces: string[] = [];
  let refusal: BackendRefusal | undefined;
  // Текст последней записи, которой бэкенд сообщил об ошибке, — как у шага.
  let failureMessage: string | undefined;

  const recordMessageUsage = (delta: Partial<Usage> | undefined): void => {
    if (delta === undefined) return;
    // Пик — величина этого сообщения; итоговая `result` ниже несёт
    // накопительный итог вызова, а не одно сообщение, и в пик не годится.
    const peak = messagePrefix(delta);
    usage = mergeUsage(usage, peak === undefined ? delta : { ...delta, peak_prefix_tokens: peak });
  };

  const handle = (line: string): void => {
    const event = adapter.parseLine(line, invocation);
    // Сообщение с вызовом инструмента адаптер отдаёт как `tool_use`, а не как
    // `usage`, хотя расход в нём тот же (см. `src/parts/backends/claude/adapter.ts`).
    // Пропустить его значило бы занижать пик тем сильнее, чем больше судья
    // звал инструментов, — и терять при этом самые поздние, самые большие
    // обращения.
    if (event.kind === 'usage' || event.kind === 'tool_use') {
      recordMessageUsage(event.usage);
    } else if (event.kind === 'result') {
      if (event.structured !== undefined) structured = event.structured;
      if (event.text !== undefined) text = event.text;
      // Судья всегда начинает новую сессию: до вызова она не стоила ничего.
      usage = mergeUsage(usage, event.usage === undefined ? undefined : withCallCost(event.usage, 0));
      if (event.refusal !== undefined) refusal = event.refusal;
      if (event.failed === true && event.text !== undefined) failureMessage = event.text;
    } else if (event.kind === 'text') {
      pieces.push(event.text);
    }
  };
  const lines = createLineBuffer(handle);

  // Место бэкенда занято вокруг самого процесса — на общих основаниях с
  // агентским шагом, см. `agentStep.ts`.
  const runBackendProcess = (): ReturnType<typeof runProcess> =>
    runProcess({
      command: launch.command,
      cwd: options.cwd,
      // Тем же порядком, что у агентского шага: окружение шага, поверх — бэкенда.
      env: { ...(options.env ?? {}), ...(launch.env ?? {}), ...(options.credentials ?? {}) },
      stdin: launch.stdin,
      timeoutMs: options.timeoutMs,
      ...(options.stallTimeoutMs === undefined ? {} : { stallTimeoutMs: options.stallTimeoutMs }),
      ...(options.stallAction === undefined ? {} : { stallAction: options.stallAction }),
      ...(options.signal === undefined ? {} : { signal: options.signal }),
      ...(options.onStall === undefined ? {} : { onStall: options.onStall }),
      interrupt: true,
      stdoutPath: join(dir, 'stdout.log'),
      stderrPath: join(dir, 'stderr.log'),
      onStdout: lines.push,
      masker: options.journal.masker,
    });
  const process_ = options.backendSlots === undefined
    ? await runBackendProcess()
    : await options.backendSlots.run(adapter.name, runBackendProcess, {
        signal: options.signal,
        canceled: canceledBeforeStart,
      });

  lines.flush();
  // Отказ, не оставивший класса в потоке, — тем же правилом, что у шага.
  if (refusal === undefined && process_.outcome === 'exited' && process_.exitCode !== 0) {
    refusal = adapter.classifyFailure?.({
      exitCode: process_.exitCode,
      stderr: process_.stderr,
      ...(failureMessage === undefined ? {} : { message: failureMessage }),
    });
  }
  if (textMode) {
    // Текст `result` главнее кусков текстового CLI — как у агентского шага.
    structured = structuredFromText(judgeVerdictSchemaPath(), text ?? (pieces.length === 0 ? undefined : pieces.join('\n'))).structured;
  }
  usage = priceUsage({ ...usage, wallclock_ms: process_.wallclockMs }, options.priceCatalog);

  const verdict = process_.outcome === 'exited' ? parseVerdict(structured) : undefined;

  // Отказ бэкенда проверяется раньше разбора вердикта: и лимит подписки, и
  // отказ аутентификации оставляют структурированный вывод пустым, и без этой
  // проверки они попали бы в «судья не вернул вердикт по схеме» — отказ
  // бэкенда, а не судьи.
  const result: PredicateResult =
    refusal !== undefined
      ? {
          predicate: BACKEND_REFUSAL_PREDICATE,
          passed: false,
          hard: true,
          detail: describeRefusal(refusal),
          actual: refusal,
        }
      : process_.outcome === 'spawn_failed'
        ? {
            // CLI судьи не запустился: это состояние окружения, а не вердикт,
            // и жёстким отказ делает не `hard` предиката, а сама причина.
            predicate: BACKEND_UNAVAILABLE_PREDICATE,
            passed: false,
            hard: true,
            detail: describeSpawnFailure(adapter.name, launch.command[0] ?? '', process_.spawnError),
            actual: { backend: adapter.name, binary: launch.command[0] ?? '' },
          }
        : verdict !== undefined
        ? {
            predicate: 'judge',
            passed: verdict.pass,
            hard: predicate.hard,
            expected: predicate.claim,
            detail: verdict.reason,
          }
        : {
            predicate: 'judge',
            passed: false,
            hard: predicate.hard,
            expected: predicate.claim,
            detail: describeFailure(process_.outcome, options.timeoutMs),
          };

  options.journal.writeStepJson(dir, 'verdict.json', {
    attempt: options.attempt,
    claim: predicate.claim,
    pass: verdict?.pass ?? null,
    reason: verdict?.reason ?? null,
  });
  options.journal.writeStepJson(dir, 'usage.json', usage);

  return { result, usage };
}

function describeFailure(outcome: string, timeoutMs: number): string {
  switch (outcome) {
    case 'timeout':
      return `Судья не завершился за ${timeoutMs} мс`;
    case 'canceled':
      return 'Прогон отменён';
    case 'stalled':
      return 'Судья молчал дольше допустимого и остановлен (stall_action: kill)';
    case 'spawn_failed':
      return 'Процесс судьи не удалось запустить';
    default:
      return 'Судья не вернул вердикт по схеме';
  }
}

function buildPrompt(options: {
  readonly predicate: JudgePredicate;
  readonly task: string;
  readonly text: string;
  readonly structured: unknown;
  readonly otherResults: readonly PredicateResult[];
}): string {
  const parts = [
    `# Утверждение для проверки\n\n${options.predicate.claim}`,
    `# Задание шага\n\n${options.task}`,
    `# Текстовый результат шага\n\n${options.text === '' ? '(пусто)' : options.text}`,
    `# Структурированный вывод шага\n\n${
      options.structured === undefined ? '(отсутствует)' : JSON.stringify(options.structured, null, 2)
    }`,
  ];

  if (options.otherResults.length > 0) {
    const lines = options.otherResults.map(
      (result) =>
        `- ${result.predicate}: ${result.passed ? 'пройдена' : 'не пройдена'}${
          result.detail === undefined ? '' : ` — ${result.detail}`
        }`,
    );
    parts.push(`# Результаты остальных проверок\n\n${lines.join('\n')}`);
  }

  parts.push('Верни вердикт строго структурой { pass: boolean, reason: string } по переданной схеме.');
  return parts.join('\n\n');
}
