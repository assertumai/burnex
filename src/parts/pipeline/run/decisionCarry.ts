import { existsSync, readFileSync } from 'node:fs';
import { basename, dirname } from 'node:path';

import { decisionRecordPath, runPaths, type RunPaths } from './journal/paths.js';
import { readEvents, readManifestSoft } from './journal/reader.js';
import { DecisionRequestFileSchema, type DecisionRequestFile, type DecisionRound } from './journal/schema.js';

/**
 * Решения, записанные прогону, чей процесс их уже не применил (дельта
 * `run-resume`, требование «Решение, записанное мёртвому прогону, применяется
 * при возобновлении»).
 *
 * `burnex decide` пишет решение в каталог ИСХОДНОГО прогона и адресует его
 * ожиданию этого прогона; возобновление заводит новый каталог и новое
 * ожидание, а идентификатор ожидания несёт момент его начала (`decision.ts`,
 * `computeWaitId`) и совпасть не может даже при общем каталоге. Без переноса
 * возобновлённый прогон спросил бы человека второй раз — притом что команда
 * прямо сказала ему, что решение не потеряно.
 *
 * Перенос идёт по журналу исходного прогона, а не по его состоянию:
 * закончившийся прогон ничего не ждёт и перечень ожиданий в состоянии пуст
 * (дельта `step-execution`), а события помнят и объявленные ожидания, и
 * применённые решения. Решение считается неприменённым, если ожидание
 * объявлено, а события применения по нему нет.
 */

/** Решение исходного прогона, ждущее применения в новом. */
export interface CarriedDecision {
  readonly job: string;
  readonly step: string;
  /** Прогон, которому решение было записано. */
  readonly source: string;
  /** Ожидание исходного прогона, которому решение адресовано. */
  readonly waitId: string;
  readonly record: DecisionRequestFile;
}

/** Ключ переноса — работа и шаг: попытка и итерация у нового прогона свои. */
export function carriedKey(job: string, step: string): string {
  return `${job}/${step}`;
}

/**
 * Неприменённые решения исходного прогона. Помимо записей на диске переносятся
 * и решения, перенесённые в исходный прогон самого — иначе цепочка из двух
 * возобновлений теряла бы решение на втором звене.
 */
export function collectPendingDecisions(source: RunPaths, sourceRunId: string): CarriedDecision[] {
  /** Объявленные ожидания исходного прогона: идентификатор → работа и шаг. */
  const awaiting = new Map<string, { readonly job: string; readonly step: string }>();
  const pending = new Map<string, CarriedDecision>();

  for (const event of readEvents(source)) {
    if (event.kind === 'decision.awaiting') {
      awaiting.set(event.wait_id, { job: event.job, step: event.step });
      continue;
    }
    if (event.kind === 'decision.carried') {
      pending.set(carriedKey(event.job, event.step), {
        job: event.job,
        step: event.step,
        source: event.source,
        waitId: event.wait_id,
        record: {
          outcome: event.outcome,
          ...(event.reason === undefined ? {} : { reason: event.reason }),
          ...(event.restart_from === undefined ? {} : { restart_from: event.restart_from }),
          ...(event.choice === undefined ? {} : { choice: event.choice }),
        },
      });
      continue;
    }
    if (event.kind === 'decision.applied') {
      awaiting.delete(event.wait_id);
      pending.delete(carriedKey(event.job, event.step));
    }
  }

  // Запись на диске сильнее перенесённой: она свежее и адресована ожиданию
  // самого исходного прогона.
  for (const [waitId, identity] of awaiting) {
    const record = readDecisionRecord(source, waitId);
    if (record === undefined) continue;
    pending.set(carriedKey(identity.job, identity.step), {
      job: identity.job,
      step: identity.step,
      source: sourceRunId,
      waitId,
      record,
    });
  }

  return [...pending.values()];
}

/** Запись решения исходного прогона, если она есть и разбирается. */
function readDecisionRecord(paths: RunPaths, waitId: string): DecisionRequestFile | undefined {
  const path = decisionRecordPath(paths, waitId);
  if (!existsSync(path)) return undefined;
  try {
    const parsed = DecisionRequestFileSchema.safeParse(JSON.parse(readFileSync(path, 'utf8')));
    return parsed.success ? parsed.data : undefined;
  } catch {
    // Нечитаемая запись исходного прогона не отказывает возобновление: новый
    // прогон просто заведёт ожидание и спросит человека.
    return undefined;
  }
}

/** Решение прошлого круга шага, применённое в одном из прогонов цепочки возобновлений. */
export interface PastDecision {
  readonly job: string;
  readonly step: string;
  readonly round: DecisionRound;
}

/** Предел звеньев цепочки, которые просматривает история: цепочка длиннее — редкость, а не норма. */
const HISTORY_CHAIN_LIMIT = 50;

/**
 * Решения, применённые в исходном прогоне и в прогонах, из которых он сам
 * возобновлён (`resumed_from`), — старшие первыми. Возобновлённый прогон
 * открывает ожидание заново, и карточка обязана показать человеку, что он
 * отвечал раньше: без этого история кругов (`awaiting.history`) обрывалась
 * бы на каждом возобновлении.
 */
export function collectDecisionHistory(source: RunPaths): PastDecision[] {
  const chain: RunPaths[] = [];
  const seen = new Set<string>();
  let current: RunPaths | undefined = source;
  while (current !== undefined && chain.length < HISTORY_CHAIN_LIMIT && !seen.has(current.runId)) {
    seen.add(current.runId);
    chain.unshift(current);
    const previous: string | undefined = readManifestSoft(current).manifest?.resumed_from;
    current =
      previous === undefined ? undefined : runPaths(dirname(current.projectDir), basename(current.projectDir), previous);
  }

  const out: PastDecision[] = [];
  for (const paths of chain) {
    for (const event of readEvents(paths)) {
      if (event.kind !== 'decision.applied') continue;
      out.push({
        job: event.job,
        step: event.step,
        round: {
          outcome: event.outcome,
          effect: event.effect,
          by: event.by,
          ...(event.reason === undefined ? {} : { reason: event.reason }),
          ...(event.choice === undefined ? {} : { choice: event.choice }),
          at: event.ts,
        },
      });
    }
  }
  return out;
}

/**
 * Ожидания, объявленные прогоном и оставшиеся без решения: событие
 * `decision.awaiting` есть, `decision.applied` по нему нет. У прогона,
 * оборванного посреди ожидания, перечень `awaiting` состояния уже снят
 * сверкой, а журнал помнит, о чём спрашивали.
 */
export function unansweredWaits(paths: RunPaths): { readonly job: string; readonly step: string }[] {
  const open = new Map<string, { readonly job: string; readonly step: string }>();
  for (const event of readEvents(paths)) {
    if (event.kind === 'decision.awaiting') open.set(event.wait_id, { job: event.job, step: event.step });
    if (event.kind === 'decision.applied') open.delete(event.wait_id);
  }
  return [...open.values()];
}
