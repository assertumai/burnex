import type { Overview, ProposalsStreamEvent, RunOverview } from './api';
import { lastPathSegment } from '../../src/parts/ui/runsView.ts';

/**
 * «Тебя ждут» — что на витрине требует человека прямо сейчас и о чём стоит
 * сказать за пределами страницы (`ui-dashboard`, «Сигналы внимания»): счётчик
 * в заголовке вкладки и на значке, уведомления рабочего стола.
 *
 * Модуль чистый: считает по тем же данным потока, что каркас и так раздаёт
 * экранам, и не знает ни одного экрана — только прогоны обзора и очередь
 * предложений. DOM и Notification API — в `attentionEffects.ts`.
 */

/** Одно ожидание решения человека вместе с прогоном, который оно держит. */
export interface WaitingDecision {
  readonly projectKey: string;
  /** Имя проекта для подписи — последний сегмент пути, а без пути ключ. */
  readonly projectName: string;
  readonly runId: string;
  readonly shortId: string;
  readonly pipeline: string;
  readonly waitId: string;
  readonly job: string;
  readonly step: string;
  readonly prompt?: string;
  readonly since: string;
  readonly deadline?: string;
}

function projectName(path: string | undefined, key: string): string {
  return path === undefined ? key : lastPathSegment(path);
}

/** Ожидания решения всех прогонов обзора — дольше всех ждущие первыми. */
export function waitingDecisions(overview: Overview | undefined): readonly WaitingDecision[] {
  const found: WaitingDecision[] = [];
  for (const project of overview?.projects ?? []) {
    for (const run of project.runs) {
      for (const wait of run.awaiting ?? []) {
        found.push({
          projectKey: project.key,
          projectName: projectName(project.path, project.key),
          runId: run.runId,
          shortId: run.shortId,
          pipeline: run.pipeline,
          waitId: wait.wait_id,
          job: wait.job,
          step: wait.step,
          ...(wait.prompt === undefined ? {} : { prompt: wait.prompt }),
          since: wait.since,
          ...(wait.deadline === undefined ? {} : { deadline: wait.deadline }),
        });
      }
    }
  }
  return found.sort((a, b) => a.since.localeCompare(b.since));
}

/** Предложений, ждущих решения, во всех проектах. */
export function pendingProposals(proposals: ProposalsStreamEvent | undefined): number {
  let count = 0;
  for (const project of proposals?.projects ?? []) {
    count += project.records.filter((record) => record.state === 'pending').length;
  }
  return count;
}

export interface AttentionSummary {
  /** Прогоны стоят и ждут ответа: это и есть «тебя ждут». */
  readonly decisions: number;
  /** Предложения в очереди: ждут, но ничего не держат. */
  readonly proposals: number;
}

export function attentionSummary(
  overview: Overview | undefined,
  proposals: ProposalsStreamEvent | undefined,
): AttentionSummary {
  return { decisions: waitingDecisions(overview).length, proposals: pendingProposals(proposals) };
}

export const APP_NAME = 'burnex';

/**
 * Заголовок вкладки: `(2) Needs input — Runs — burnex`. Счётчик стоит первым,
 * потому что вкладку в ряду других обрезают справа; считаются только
 * ожидания решения — они держат прогон, а предложения подождут.
 */
export function documentTitle(screen: string | undefined, decisions: number): string {
  const parts = [
    ...(decisions > 0 ? [`(${decisions}) Needs input`] : []),
    ...(screen === undefined || screen === '' || screen === APP_NAME ? [] : [screen]),
    APP_NAME,
  ];
  return parts.join(' — ');
}

/** Текст метки на значке вкладки; пусто — метки нет. */
export function faviconBadge(decisions: number): string {
  if (decisions <= 0) return '';
  return decisions > 9 ? '9+' : String(decisions);
}

export type AttentionEventKind = 'decision' | 'failed' | 'finished';

/** Событие, о котором стоит сказать человеку, пока он не смотрит на страницу. */
export interface AttentionEvent {
  readonly kind: AttentionEventKind;
  /**
   * Ключ события — он же `tag` уведомления: одно событие одного прогона
   * сообщается один раз, сколько бы вкладок витрины ни было открыто.
   */
  readonly key: string;
  readonly projectKey: string;
  readonly runId: string;
  readonly title: string;
  readonly body: string;
}

function runLabel(run: RunOverview, project: string): string {
  const name = run.pipeline === '' ? run.shortId : run.pipeline;
  return `${name} · ${project}`;
}

function index(overview: Overview): Map<string, RunOverview> {
  const runs = new Map<string, RunOverview>();
  for (const project of overview.projects) {
    for (const run of project.runs) runs.set(`${project.key}/${run.runId}`, run);
  }
  return runs;
}

/**
 * Что случилось между двумя обзорами. Первый обзор событий не даёт: открытая
 * страница не должна пересказывать всё, что произошло до неё. Прогон, которого
 * в прежнем обзоре не было, считается начавшимся только что — его ожидание
 * решения событие, а его отказ событие лишь тогда, когда прежний обзор видел
 * его идущим.
 */
export function attentionEvents(previous: Overview | undefined, next: Overview | undefined): readonly AttentionEvent[] {
  if (previous === undefined || next === undefined) return [];
  const before = index(previous);
  const events: AttentionEvent[] = [];

  for (const project of next.projects) {
    const name = projectName(project.path, project.key);
    for (const run of project.runs) {
      const address = `${project.key}/${run.runId}`;
      const was = before.get(address);
      const label = runLabel(run, name);

      const known = new Set((was?.awaiting ?? []).map((wait) => wait.wait_id));
      for (const wait of run.awaiting ?? []) {
        if (known.has(wait.wait_id)) continue;
        events.push({
          kind: 'decision',
          key: `decision:${address}:${wait.wait_id}`,
          projectKey: project.key,
          runId: run.runId,
          title: 'Needs your input',
          body: wait.prompt === undefined || wait.prompt === '' ? `${label} is waiting at ${wait.step}` : `${label}: ${wait.prompt}`,
        });
      }

      if (was?.running !== true || run.running) continue;
      if (run.status === 'failed' || run.status === 'budget_exceeded') {
        const where = run.failure === undefined ? '' : ` at ${run.failure.step ?? run.failure.job}`;
        events.push({
          kind: 'failed',
          key: `failed:${address}`,
          projectKey: project.key,
          runId: run.runId,
          title: run.status === 'budget_exceeded' ? 'Run stopped: budget exceeded' : 'Run failed',
          body: `${label}${where}`,
        });
      } else if (run.status === 'success') {
        events.push({
          kind: 'finished',
          key: `finished:${address}`,
          projectKey: project.key,
          runId: run.runId,
          title: 'Run finished',
          body: label,
        });
      }
    }
  }
  return events;
}

/**
 * Память о сказанном: событие с тем же ключом второй раз не проходит. Обзор
 * приходит на каждый такт наблюдателя, а поток после обрыва начинается заново,
 * так что одно и то же событие сервис увидел бы не раз.
 */
export function createAttentionLedger(): { fresh(events: readonly AttentionEvent[]): readonly AttentionEvent[] } {
  const told = new Set<string>();
  return {
    fresh(events) {
      const unseen = events.filter((event) => !told.has(event.key));
      for (const event of unseen) told.add(event.key);
      return unseen;
    },
  };
}
