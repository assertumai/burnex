import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';

import { type RunPaths } from '../pipeline/run/journal/paths.js';

/**
 * Сервисы работы (`services:`) на странице прогона: что поднято, по какому
 * адресу, живо ли и где его вывод. Движок не держит состояния сервисов в
 * `status.json` — только события `service.started` / `service.ready` /
 * `service.exited` в журнале событий, — и сводка собирается из них.
 *
 * Журнал событий читается целиком, но только у прогона, у которого хоть одна
 * работа завела каталог сервисов: событие запуска сервиса лежит в начале
 * работы, и хвост журнала длинного прогона его бы не застал. Строки читаются
 * без схемы и с дешёвым отсевом по виду: это подсказка странице, а не отчёт.
 */

/**
 * Состояние сервиса словами витрины: `starting` — запущен, готовности ещё нет;
 * `ready` — отвечает; `stopped` — снят движком в конце работы (или прогон
 * мёртв, и снимать было некому); `exited` — вышел сам посреди работы.
 */
export type ServiceState = 'starting' | 'ready' | 'stopped' | 'exited';

export interface ServiceLogRef {
  readonly name: string;
  /** Путь относительно каталога прогона — тот же вид, что у файлов шага. */
  readonly path: string;
  readonly bytes: number;
}

export interface ServiceSnapshot {
  readonly name: string;
  readonly state: ServiceState;
  readonly url?: string;
  readonly port?: number;
  readonly startedAt: string;
  readonly readyAt?: string;
  readonly exitedAt?: string;
  readonly exitCode?: number | null;
  readonly signal?: string | null;
  /** Слова движка о выходе сервиса, если он их записал. */
  readonly detail?: string;
  readonly logs: readonly ServiceLogRef[];
}

interface Entry {
  name: string;
  state: ServiceState;
  url?: string;
  port?: number;
  startedAt: string;
  readyAt?: string;
  exitedAt?: string;
  exitCode?: number | null;
  signal?: string | null;
  detail?: string;
  log?: string;
}

/** Хоть одна работа завела каталог сервисов — без него журнал событий не читается вовсе. */
function hasServiceDirs(paths: RunPaths): boolean {
  try {
    return readdirSync(paths.jobs).some((job) => existsSync(join(paths.jobs, job, 'services')));
  } catch {
    return false;
  }
}

function logRefs(paths: RunPaths, log: string | undefined): readonly ServiceLogRef[] {
  if (log === undefined) return [];
  const refs: ServiceLogRef[] = [];
  for (const name of ['stdout.log', 'stderr.log']) {
    const absolute = join(paths.dir, log, name);
    try {
      const stat = statSync(absolute);
      if (stat.isFile()) refs.push({ name, path: relative(paths.dir, absolute), bytes: stat.size });
    } catch {
      // Файла нет — сервис не успел ничего написать в этот поток.
    }
  }
  return refs;
}

/**
 * Сервисы прогона по работам. Повторный запуск того же сервиса (новый проход
 * цикла) заменяет прежнюю запись: страница показывает последний. `alive` —
 * жив ли процесс прогона: у мёртвого прогона сервис без записи о выходе снят
 * вместе с ним, и его адрес больше не ответит.
 */
export function readJobServices(paths: RunPaths, alive: boolean): ReadonlyMap<string, readonly ServiceSnapshot[]> {
  const byJob = new Map<string, Map<string, Entry>>();
  if (!hasServiceDirs(paths)) return new Map();
  let text: string;
  try {
    text = readFileSync(paths.events, 'utf8');
  } catch {
    return new Map();
  }

  for (const line of text.split('\n')) {
    if (!line.includes('"service.')) continue;
    let event: Record<string, unknown>;
    try {
      const value = JSON.parse(line) as unknown;
      if (typeof value !== 'object' || value === null) continue;
      event = value as Record<string, unknown>;
    } catch {
      continue;
    }
    const { job, service, ts, kind } = event;
    if (typeof job !== 'string' || typeof service !== 'string' || typeof ts !== 'string') continue;
    let services = byJob.get(job);
    if (services === undefined) {
      services = new Map();
      byJob.set(job, services);
    }
    if (kind === 'service.started') {
      services.set(service, {
        name: service,
        state: 'starting',
        startedAt: ts,
        ...(typeof event.url === 'string' ? { url: event.url } : {}),
        ...(typeof event.port === 'number' ? { port: event.port } : {}),
        ...(typeof event.log === 'string' ? { log: event.log } : {}),
      });
      continue;
    }
    const entry = services.get(service);
    if (entry === undefined) continue;
    if (kind === 'service.ready') {
      entry.state = 'ready';
      entry.readyAt = ts;
    } else if (kind === 'service.exited') {
      entry.state = event.expected === true ? 'stopped' : 'exited';
      entry.exitedAt = ts;
      if (typeof event.exit_code === 'number' || event.exit_code === null) entry.exitCode = event.exit_code;
      if (typeof event.signal === 'string' || event.signal === null) entry.signal = event.signal;
      if (typeof event.detail === 'string') entry.detail = event.detail;
    }
  }

  const result = new Map<string, readonly ServiceSnapshot[]>();
  for (const [job, services] of byJob) {
    result.set(
      job,
      [...services.values()].map(({ log, ...entry }) => ({
        ...entry,
        // Прогон мёртв, а выхода никто не записал: сервис ушёл вместе с ним.
        state: !alive && (entry.state === 'starting' || entry.state === 'ready') ? 'stopped' : entry.state,
        logs: logRefs(paths, log),
      })),
    );
  }
  return result;
}
