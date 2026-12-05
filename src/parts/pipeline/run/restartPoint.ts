import type { Job, Pipeline } from '../document/model.js';
import { buildGraph, executionOrder, loopEntryPoints, loopOf, type Graph } from '../domain/graph.js';
import type { RestartTarget } from './journal/schema.js';

/**
 * Точка перезапуска: куда возобновление может встать на самом деле.
 *
 * Один источник правды для трёх дорог к перезапуску — `burnex resume --from`,
 * исход `restart` шага решения (команда `decide`, ждущий движок, демон) и
 * перечня точек, который ожидание предлагает человеку. Пока правило жило
 * только в `planResume`, решение человека принималось по одному составу
 * адресов, а возобновление отказывало по другому — уже после того, как прогон
 * был остановлен, и выбор человека оборачивался отменой прогона.
 */

/**
 * Почему шаги работы повторяются только вместе с работой:
 *
 * - `shared_session` — работа ведёт общий диалог агента (`session: shared` и
 *   хотя бы один шаг, говорящий с агентом): результат шага зависит от
 *   разговора, которого при частичном повторе нет;
 * - `attempts` — `attempts.max > 1`: шаги попытки опираются на дерево,
 *   собранное предыдущими шагами той же попытки;
 * - `loop` — работа состоит в цикле: цикл переисполняется с первого прохода,
 *   от своей точки входа.
 */
export type StepRestartBlocker = 'shared_session' | 'attempts' | 'loop';

/**
 * Ведёт ли работа общий диалог агента. `session: shared` — умолчание, и у
 * работы из одних команд и решений оно ничего не значит: разговора, который
 * частичный повтор потерял бы, у неё нет.
 */
export function holdsSharedConversation(job: Job): boolean {
  return (
    job.session === 'shared' &&
    job.steps.some((step) => step.kind === 'agent' || step.kind === 'review' || step.kind === 'discuss')
  );
}

/** Причина, по которой работа повторяется только целиком, — либо её нет. */
export function stepRestartBlocker(pipeline: Pipeline, job: Job): StepRestartBlocker | undefined {
  if (loopOf(pipeline.loops, job.id) !== undefined) return 'loop';
  if (holdsSharedConversation(job)) return 'shared_session';
  if (job.attempts.max > 1) return 'attempts';
  return undefined;
}

/** Точка, в которую разрешён запрошенный адрес. */
export interface ResolvedRestart {
  /** Действующий адрес: `job` либо `job/step`. */
  readonly from: string;
  /** Причина, по которой точка шире запрошенной; нет — точка та же. */
  readonly widened?: StepRestartBlocker;
}

/**
 * Разрешить запрошенный адрес в ближайшую надёжную точку: шаг работы с общим
 * диалогом или с попытками — в начало работы, участника цикла (или его шаг)
 * — в точку входа цикла. Неизвестный адрес — `undefined`.
 */
export function resolveRestartPoint(pipeline: Pipeline, graph: Graph, address: string): ResolvedRestart | undefined {
  const separator = address.indexOf('/');
  const jobId = separator === -1 ? address : address.slice(0, separator);
  const stepId = separator === -1 ? undefined : address.slice(separator + 1);
  const job = pipeline.jobs.find((item) => item.id === jobId);
  if (job === undefined) return undefined;
  if (stepId !== undefined && !job.steps.some((item) => item.id === stepId)) return undefined;

  const loop = loopOf(pipeline.loops, job.id);
  if (loop !== undefined) {
    const entry = loopEntryPoints(graph, loop)[0]?.id ?? job.id;
    return entry === job.id && stepId === undefined ? { from: job.id } : { from: entry, widened: 'loop' };
  }
  if (stepId === undefined) return { from: job.id };
  const blocker = stepRestartBlocker(pipeline, job);
  return blocker === undefined ? { from: address } : { from: job.id, widened: blocker };
}

/**
 * Все адреса пайплайна с их действующей точкой: `job` и `job/step` →
 * адрес, с которого возобновление начнётся на самом деле.
 */
export function restartAddressIndex(pipeline: Pipeline): ReadonlyMap<string, string> {
  const graph = buildGraph(pipeline).graph;
  const index = new Map<string, string>();
  for (const job of pipeline.jobs) {
    for (const address of [job.id, ...job.steps.map((step) => `${job.id}/${step.id}`)]) {
      const resolved = resolveRestartPoint(pipeline, graph, address);
      if (resolved !== undefined) index.set(address, resolved.from);
    }
  }
  return index;
}

const WHOLE_JOB_LABEL: Readonly<Record<StepRestartBlocker, string>> = {
  shared_session: 'whole job — its steps share one agent session',
  attempts: 'whole job — retried as a unit',
  loop: 'loop, from its first pass',
};

/**
 * Точки перезапуска, которые ожидание предлагает человеку (`awaiting.restart_targets`):
 * только те, с которых возобновление действительно встанет, с честной
 * подписью. Предлагается то, что уже было исполнено или могло быть: работы,
 * не лежащие ниже ожидающей по графу, а в самой ожидающей работе — шаги до
 * ожидающего включительно. Порядок — порядок исполнения.
 *
 * Подпись адресована витрине и потому английская; команда `decide --show`
 * строит свою, русскую, из тех же `from` и `scope`.
 */
export function restartTargets(pipeline: Pipeline, waiting: { readonly job: string; readonly step: string }): RestartTarget[] {
  const graph = buildGraph(pipeline).graph;
  const out: RestartTarget[] = [];
  const seen = new Set<string>();
  const push = (target: RestartTarget): void => {
    if (seen.has(target.from)) return;
    seen.add(target.from);
    out.push(target);
  };

  for (const job of executionOrder(graph)) {
    const below = job.id !== waiting.job && (graph.upstream.get(job.id)?.has(waiting.job) ?? false);
    const terminalAfter = job.id !== waiting.job && job.needs === 'all';
    if (below || terminalAfter) continue;

    const loop = loopOf(pipeline.loops, job.id);
    if (loop !== undefined) {
      const entry = loopEntryPoints(graph, loop)[0]?.id ?? job.id;
      push({ from: entry, scope: 'loop', label: `${entry} (${WHOLE_JOB_LABEL.loop})` });
      continue;
    }

    const blocker = stepRestartBlocker(pipeline, job);
    if (blocker !== undefined) {
      push({ from: job.id, scope: 'job', label: `${job.id} (${WHOLE_JOB_LABEL[blocker]})`, why: blocker });
      continue;
    }

    push({ from: job.id, scope: 'job', label: `${job.id} (whole job)` });
    for (const step of job.steps) {
      push({ from: `${job.id}/${step.id}`, scope: 'step', label: `${job.id} › ${step.id}` });
      if (job.id === waiting.job && step.id === waiting.step) break;
    }
  }
  return out;
}

/**
 * Разрешить адрес по перечню, уже предложенному ожиданием, — без пайплайна
 * (так проверяет демон). Точное совпадение — сама точка; шаг работы,
 * предложенной только целиком, — её начало. Прочее — `undefined`.
 */
export function resolveOfferedRestart(
  targets: readonly RestartTarget[],
  address: string,
): RestartTarget | undefined {
  const exact = targets.find((target) => target.from === address);
  if (exact !== undefined) return exact;
  const separator = address.indexOf('/');
  if (separator === -1) return undefined;
  const jobId = address.slice(0, separator);
  const whole = targets.find((target) => target.from === jobId && target.scope === 'job');
  if (whole === undefined || targets.some((target) => target.from.startsWith(`${jobId}/`))) return undefined;
  return whole;
}

/** Причина расширения точки — словами для журнала и терминала. */
export function describeWidening(blocker: StepRestartBlocker, from: string): string {
  switch (blocker) {
    case 'shared_session':
      return `работа ${from} ведёт общий диалог агента (session: shared) — повтор начинается с начала работы`;
    case 'attempts':
      return `работа ${from} объявляет attempts.max > 1 — повтор начинается с начала работы`;
    case 'loop':
      return `цикл повторяется с первого прохода — с работы ${from}`;
  }
}
