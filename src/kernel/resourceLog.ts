import { appendFileSync, mkdirSync, renameSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';

import { homeRoot } from './dirs.js';

/**
 * Журнал потребления ресурсов: `~/.burnex/resources.log`.
 *
 * Раз в десять секунд процесс движка дописывает строку со своей памятью и
 * загрузкой процессора. Нужен он для смертей, которые сам процесс записать не
 * может (`SIGKILL`, нехватка памяти): последние строки перед обрывом
 * показывают, рос ли процесс. Пишется на диск, а не держится в памяти, — иначе
 * пропадал бы ровно в этих случаях.
 *
 * Замер — снимок памяти, счётчик процессорного времени и строка в сотню байт; таймер процесс не
 * держит, поэтому команда короче периода в журнал не попадает вовсе.
 */

export const RESOURCE_LOG_PERIOD_MS = 10_000;

/**
 * Предел файла. Переполненный переименовывается в `resources.log.1`, прежний
 * `.1` затирается: на диске не больше двух пределов — несколько суток истории
 * одного процесса.
 */
export const RESOURCE_LOG_MAX_BYTES = 2 * 1024 * 1024;

const MB = 1024 * 1024;

export interface ResourceSample {
  readonly rss: number;
  readonly heapUsed: number;
  /** Процессорное время (пользователь + система) за период, микросекунды. */
  readonly cpuMicros: number;
  readonly elapsedMs: number;
}

export function resourceLogPath(home?: string): string {
  return join(homeRoot(home), 'resources.log');
}

/** Загрузка — доля одного ядра: 100% значит, что процесс занял ядро целиком. */
export function formatSample(at: Date, pid: number, command: string, sample: ResourceSample): string {
  const cpu = sample.elapsedMs <= 0 ? 0 : (sample.cpuMicros / 1000 / sample.elapsedMs) * 100;
  return (
    `${at.toISOString()} процесс ${pid} (${command}): ` +
    `память ${Math.round(sample.rss / MB)} МБ, куча ${Math.round(sample.heapUsed / MB)} МБ, ЦПУ ${cpu.toFixed(1)}%`
  );
}

/** Дописать строку, сменив переполненный файл. Недоступный журнал не бросает. */
export function appendCapped(file: string, line: string, maxBytes: number = RESOURCE_LOG_MAX_BYTES): void {
  try {
    mkdirSync(dirname(file), { recursive: true });
    let size = 0;
    try {
      size = statSync(file).size;
    } catch {
      // Файла ещё нет.
    }
    if (size >= maxBytes) renameSync(file, `${file}.1`);
    appendFileSync(file, `${line}\n`, { mode: 0o600 });
  } catch {
    // Нет места или прав: замер справочный.
  }
}

/** Начать периодическую запись замеров текущего процесса. */
export function installResourceLog(file: string = resourceLogPath()): void {
  const command = process.argv[2] ?? '';
  let cpu = process.cpuUsage();
  let at = Date.now();
  setInterval(() => {
    const current = process.cpuUsage();
    const now = Date.now();
    const memory = process.memoryUsage();
    const line = formatSample(new Date(now), process.pid, command, {
      rss: memory.rss,
      heapUsed: memory.heapUsed,
      cpuMicros: current.user - cpu.user + (current.system - cpu.system),
      elapsedMs: now - at,
    });
    cpu = current;
    at = now;
    appendCapped(file, line);
  }, RESOURCE_LOG_PERIOD_MS).unref();
}
