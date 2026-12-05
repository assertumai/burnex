import { join } from 'node:path';

import { formatDuration, formatMoney, formatTokens } from '../../../kernel/units.js';
import type { Config } from '../config/resolve.js';
import type { NotifyEvent } from '../config/schema.js';
import { projectKey } from '../run/journal/paths.js';
import type { Event } from '../run/journal/schema.js';
import { dispatchNotification, wantsNotification, type NotifyPayload } from './dispatch.js';

/**
 * Уведомления о событиях прогона — со стороны процесса движка.
 *
 * Владелец события один, иначе уведомления двоились бы: о своём прогоне
 * (`decision_waiting`, `run_failed`, `run_finished`, `budget_exceeded`)
 * сообщает процесс, который его исполняет, — он видит событие в миг записи,
 * в том числе когда демон не поднят. Демон сообщает только о том, что знает
 * он один, — `schedule_skipped` (`src/parts/ui/triggers/service.ts`).
 */

/** Файл журнала доставки — рядом с домашним конфигом. */
export function notifyLogFile(config: Config): string {
  return join(config.globalConfigDir, 'notify.log');
}

/** Страница прогона в витрине — тот же адрес, что у маршрута `screen-run`. */
export function runDashboardUrl(port: number, key: string, runId: string): string {
  return `http://127.0.0.1:${port}/runs/${encodeURIComponent(key)}/${encodeURIComponent(runId)}`;
}

function firstLine(text: string | undefined, limit = 160): string | undefined {
  const line = text?.split('\n').find((candidate) => candidate.trim() !== '')?.trim();
  if (line === undefined) return undefined;
  return line.length > limit ? `${line.slice(0, limit - 1)}…` : line;
}

function budgetAmount(dimension: string | undefined, value: number): string {
  if (dimension === 'cost') return formatMoney(value);
  if (dimension === 'tokens') return formatTokens(value);
  if (dimension === 'wallclock') return formatDuration(value);
  return String(value);
}

export interface RunNotifier {
  /** Наблюдатель событий журнала — для `runPipeline({ onEvent })`. */
  readonly onEvent: (event: Event) => void;
  /** Дождаться начатых доставок: каждая ограничена `notify.timeout`. */
  settle(): Promise<void>;
}

export interface RunNotifierOptions {
  readonly config: Config;
  readonly projectRoot: string;
  /** Куда сказать о недоставленном уведомлении, кроме `notify.log` (stderr команды). */
  readonly report?: (line: string) => void;
}

/**
 * Наблюдатель прогона, превращающий события журнала в уведомления. Без
 * объявленного канала — `undefined`: прогон без `notify` не платит за
 * наблюдение ничем.
 *
 * Цепочка перезапуска (`restart`) — несколько прогонов в одном процессе:
 * состояние наблюдателя сбрасывается на каждом `run.started`.
 */
export function createRunNotifier(options: RunNotifierOptions): RunNotifier | undefined {
  const channel = options.config.notify;
  if (channel.command === undefined && channel.webhook === undefined) return undefined;

  const key = projectKey(options.projectRoot);
  const pending = new Set<Promise<void>>();
  let run: { id: string; pipeline: string } | undefined;
  let lastFailure: { job: string; step: string; reason?: string } | undefined;
  let budgetNotified = false;

  const send = (event: NotifyEvent, ts: string, fields: Omit<NotifyPayload, 'event' | 'ts' | 'project'>): void => {
    if (!wantsNotification(channel, event)) return;
    const payload: NotifyPayload = {
      event,
      ts,
      project: options.projectRoot,
      ...(run === undefined
        ? {}
        : { pipeline: run.pipeline, run_id: run.id, url: runDashboardUrl(options.config.ui.port, key, run.id) }),
      ...fields,
    };
    const delivery = dispatchNotification(channel, payload, {
      logFile: notifyLogFile(options.config),
      ...(options.report === undefined ? {} : { report: options.report }),
    }).finally(() => pending.delete(delivery));
    pending.add(delivery);
  };

  const onEvent = (event: Event): void => {
    const name = run?.pipeline ?? 'прогон';
    switch (event.kind) {
      case 'run.started':
        run = { id: event.run_id, pipeline: event.pipeline };
        lastFailure = undefined;
        budgetNotified = false;
        return;
      case 'step.finished':
        if (event.status === 'failed') {
          lastFailure = { job: event.job, step: event.step, ...(event.reason === undefined ? {} : { reason: event.reason }) };
        }
        return;
      case 'decision.awaiting': {
        const prompt = firstLine(event.prompt);
        send('decision_waiting', event.ts, {
          job: event.job,
          step: event.step,
          message: `${name}: нужно решение — ${event.job}/${event.step}${prompt === undefined ? '' : `: ${prompt}`}`,
        });
        return;
      }
      case 'budget.exceeded': {
        // Один на прогон: потолок шага, работы и прогона часто срабатывают
        // друг за другом по одной причине, и три уведомления о ней — шум.
        if (budgetNotified) return;
        budgetNotified = true;
        const what = event.dimension ?? 'budget';
        send('budget_exceeded', event.ts, {
          ...(event.job === undefined ? {} : { job: event.job }),
          ...(event.step === undefined ? {} : { step: event.step }),
          message: `${name}: превышен потолок ${what} (${event.scope}): ${budgetAmount(event.dimension, event.used)} из ${budgetAmount(event.dimension, event.limit)}`,
        });
        return;
      }
      case 'run.finished': {
        if (event.status === 'budget_exceeded') {
          // Причина уже названа уведомлением `budget_exceeded`; без него
          // (событие в `events` не выбрано или потолок без события) — оно же.
          if (!budgetNotified) {
            send('budget_exceeded', event.ts, { status: event.status, message: `${name}: прогон остановлен потолком расхода` });
          }
          return;
        }
        if (event.status === 'failed') {
          const where = lastFailure === undefined ? '' : ` — ${lastFailure.job}/${lastFailure.step}`;
          const reason = firstLine(lastFailure?.reason);
          send('run_failed', event.ts, {
            status: event.status,
            ...(lastFailure === undefined ? {} : { job: lastFailure.job, step: lastFailure.step }),
            message: `${name}: прогон завершился отказом${where}${reason === undefined ? '' : `: ${reason}`}`,
          });
          return;
        }
        send('run_finished', event.ts, {
          status: event.status,
          message: event.status === 'success' ? `${name}: прогон завершён успешно` : `${name}: прогон завершён (${event.status})`,
        });
        return;
      }
      default:
        return;
    }
  };

  return {
    onEvent,
    settle: async () => {
      while (pending.size > 0) await Promise.all([...pending]);
    },
  };
}

/** Сложить наблюдателей: ленту хода прогона и уведомления. */
export function combineObservers<A extends unknown[]>(
  ...observers: ReadonlyArray<((...args: A) => void) | undefined>
): ((...args: A) => void) | undefined {
  const present = observers.filter((observer): observer is (...args: A) => void => observer !== undefined);
  if (present.length === 0) return undefined;
  if (present.length === 1) return present[0];
  return (...args) => {
    for (const observer of present) observer(...args);
  };
}
