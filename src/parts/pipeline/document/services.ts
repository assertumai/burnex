import { BurnexError } from '../../../kernel/errors.js';
import { parseCount, parseDuration } from '../../../kernel/units.js';
import type { Service, ServiceReady } from './model.js';
import type { RawServices } from './schema.js';

/**
 * Сервисы работы (`services:`): разбор объявления в модель.
 *
 * Подстановки к этому моменту уже раскрыты обходом тела работы; отложенные
 * `${service.*}` и `${services.*}` остаются текстом до прогона — порт
 * известен только там.
 */

/** Сколько ждать готовности сервиса без объявленного `ready.timeout`. */
export const DEFAULT_SERVICE_READY_TIMEOUT_MS = 60_000;

const PROBES = ['http', 'tcp', 'log', 'delay'] as const;

export function toServices(
  raw: RawServices | undefined,
  shell: readonly string[] | undefined,
  file: string,
  at: string,
): readonly Service[] | undefined {
  if (raw === undefined) return undefined;
  return Object.entries(raw).map(([name, entry]) => {
    const where = `${at}.services.${name}`;
    return {
      name,
      command: entry.run,
      ...(typeof entry.run === 'string' && shell !== undefined && shell.length > 0 ? { shell } : {}),
      ...(entry.port === undefined ? {} : { port: toPort(entry.port, file, `${where}.port`) }),
      ready: toReady(entry.ready, name, file, `${where}.ready`),
      env: entry.env ?? {},
      ...(entry.cwd === undefined ? {} : { cwd: entry.cwd }),
      ...(entry.optional === true ? { optional: true as const } : {}),
    };
  });
}

function toPort(raw: string | number, file: string, at: string): number | 'auto' {
  if (raw === 'auto') return 'auto';
  const port = located(file, () => parseCount(raw, at));
  if (port > 65_535) {
    throw new BurnexError(`Порт сервиса вне диапазона: ${port}`, {
      file,
      at,
      hint: 'Порт — число от 1 до 65535 либо auto: движок выделит свободный',
    });
  }
  return port;
}

type RawReady = NonNullable<RawServices[string]['ready']>;

function toReady(raw: RawReady | undefined, name: string, file: string, at: string): ServiceReady {
  const declared = raw === undefined ? [] : PROBES.filter((probe) => raw[probe] !== undefined);
  if (raw === undefined || declared.length !== 1) {
    throw new BurnexError(
      declared.length === 0
        ? `Сервис ${name} не объявляет готовность`
        : `Сервис ${name} объявляет несколько проб готовности: ${declared.join(', ')}`,
      {
        file,
        at,
        hint: 'Объявите ровно одну пробу: ready.http (адрес), ready.tcp (порт), ready.log (образец строки вывода) либо ready.delay (пауза)',
      },
    );
  }
  const kind = declared[0] as ServiceReady['kind'];
  const timeoutMs =
    raw.timeout === undefined
      ? DEFAULT_SERVICE_READY_TIMEOUT_MS
      : located(file, () => parseDuration(raw.timeout as string | number, `${at}.timeout`));
  if (kind === 'delay') {
    return { kind, delayMs: located(file, () => parseDuration(raw.delay as string | number, `${at}.delay`)), timeoutMs };
  }
  if (kind === 'log') {
    try {
      new RegExp(raw.log as string);
    } catch (error) {
      throw new BurnexError(`Образец ready.log сервиса ${name} не разбирается как регулярное выражение`, {
        file,
        at: `${at}.log`,
        hint: error instanceof Error ? error.message : String(error),
      });
    }
  }
  return { kind, target: String(raw[kind]), timeoutMs };
}

/** Отказ разбора величины получает файл: `kernel/units` знает только путь ключа. */
function located<T>(file: string, parse: () => T): T {
  try {
    return parse();
  } catch (error) {
    if (error instanceof BurnexError && error.file === undefined) {
      throw new BurnexError(error.message, {
        file,
        ...(error.at === undefined ? {} : { at: error.at }),
        ...(error.hint === undefined ? {} : { hint: error.hint }),
      });
    }
    throw error;
  }
}

/**
 * Имя переменной окружения сервиса: `BURNEX_SERVICE_<ИМЯ>_<ПОЛЕ>`. Имя —
 * слаг, поэтому верхний регистр и замена дефиса подчёркиванием не сводят два
 * разных сервиса к одной переменной.
 */
export function serviceEnvName(name: string, field: 'URL' | 'PORT'): string {
  return `BURNEX_SERVICE_${name.toUpperCase().replaceAll('-', '_')}_${field}`;
}
