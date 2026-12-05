import { spawn } from 'node:child_process';
import { appendFileSync, mkdirSync, statSync, truncateSync } from 'node:fs';
import { dirname } from 'node:path';

import type { Config } from '../config/resolve.js';
import type { NotifyEvent } from '../config/schema.js';

/**
 * Доставка уведомления (`docs/config.md`, «Уведомления»): команда оболочки
 * получает полезную нагрузку JSON на stdin, вебхук — тем же JSON телом POST.
 *
 * Хук никогда не роняет того, кто его позвал: прогон и демон заняты своим, а
 * недоставленное уведомление — строка в `notify.log`, а не отказ прогона.
 * Каждый вызов ограничен `notify.timeout`: зависший канал убивается, а не
 * держит процесс прогона живым после конца.
 */

export interface NotifyPayload {
  readonly event: NotifyEvent;
  /** Миг события, ISO в UTC. */
  readonly ts: string;
  /** Корень проекта. */
  readonly project: string;
  /** Имя пайплайна (`name` документа). */
  readonly pipeline?: string;
  readonly run_id?: string;
  readonly job?: string;
  readonly step?: string;
  /** Итог прогона у `run_failed` и `run_finished`. */
  readonly status?: string;
  /** Короткая фраза для человека — её и показывает уведомление рабочего стола. */
  readonly message: string;
  /** Страница прогона (или экрана расписаний) в витрине. */
  readonly url?: string;
  /** У `schedule_skipped`: запись расписания, момент и причина пропуска. */
  readonly schedule?: {
    readonly entry: number;
    readonly cron: string;
    readonly moment: string;
    readonly reason: string;
  };
}

export type NotifyChannel = Config['notify'];

/** Объявлен ли хоть один канал и доходит ли до него это событие. */
export function wantsNotification(channel: NotifyChannel, event: NotifyEvent): boolean {
  if (channel.command === undefined && channel.webhook === undefined) return false;
  return channel.events.includes(event);
}

/**
 * Адрес вебхука для вывода: секрет вебхука почти всегда живёт в пути или в
 * запросе (`hooks.slack.com/services/T…/B…/<токен>`, `?token=`), поэтому
 * печатаются только схема, хост и порт, остальное — `***`, той же заменой,
 * что у значений секретов в журнале.
 */
export function maskWebhookUrl(url: string): string {
  try {
    const parsed = new URL(url);
    const hidden = parsed.username !== '' || parsed.password !== '' || parsed.pathname !== '/' || parsed.search !== '' || parsed.hash !== '';
    return `${parsed.protocol}//${parsed.host}/${hidden ? '***' : ''}`;
  } catch {
    return '***';
  }
}

/** Предел `notify.log`: старше этого файл начинается заново — это журнал доставки, не архив. */
const LOG_LIMIT_BYTES = 1024 * 1024;

export interface DispatchOptions {
  /** Куда дописывается строка о доставке: `~/.burnex/notify.log`. */
  readonly logFile?: string;
  /** Куда ещё сказать о недоставленном уведомлении — лог демона, stderr прогона. */
  readonly report?: (line: string) => void;
  /** Подмена часов строки лога в проверках. */
  readonly now?: () => Date;
}

function writeLog(options: DispatchOptions, line: string, failed: boolean): void {
  const stamped = `${(options.now?.() ?? new Date()).toISOString()} ${line}`;
  if (failed) options.report?.(`уведомление не доставлено — ${line}`);
  if (options.logFile === undefined) return;
  try {
    mkdirSync(dirname(options.logFile), { recursive: true });
    try {
      if (statSync(options.logFile).size > LOG_LIMIT_BYTES) truncateSync(options.logFile, 0);
    } catch {
      // Файла ещё нет — его создаст запись ниже.
    }
    appendFileSync(options.logFile, `${stamped}\n`, { mode: 0o600 });
  } catch {
    // Лог доставки — подсказка, а не обязанность: отказ записи не роняет
    // ни прогон, ни демон.
  }
}

const STDERR_TAIL = 300;

function runCommand(command: string, payload: NotifyPayload, timeoutMs: number): Promise<string | undefined> {
  return new Promise((resolve) => {
    let stderr = '';
    let settled = false;
    const finish = (problem: string | undefined): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(problem);
    };

    // Своя группа процессов: по сроку убивается и оболочка, и то, что она
    // породила (`osascript`, `curl`), а не одна оболочка с осиротевшим внуком.
    const child = spawn('/bin/sh', ['-c', command], {
      stdio: ['pipe', 'ignore', 'pipe'],
      detached: true,
      env: {
        ...process.env,
        BURNEX_NOTIFY_EVENT: payload.event,
        BURNEX_NOTIFY_MESSAGE: payload.message,
        BURNEX_NOTIFY_URL: payload.url ?? '',
      },
    });
    const timer = setTimeout(() => {
      try {
        if (child.pid !== undefined) process.kill(-child.pid, 'SIGKILL');
      } catch {
        // Процесс уже вышел.
      }
      finish(`команда не уложилась в ${timeoutMs} мс и остановлена`);
    }, timeoutMs);

    child.on('error', (error) => finish(`команда не запустилась: ${error.message}`));
    child.stderr?.on('data', (chunk: Buffer) => {
      stderr = `${stderr}${chunk.toString('utf8')}`.slice(-STDERR_TAIL);
    });
    child.on('exit', (code, signal) => {
      if (code === 0) {
        finish(undefined);
        return;
      }
      const tail = stderr.trim().split('\n').at(-1) ?? '';
      finish(`команда завершилась ${code === null ? `сигналом ${signal}` : `с кодом ${code}`}${tail === '' ? '' : `: ${tail}`}`);
    });
    // Команда вправе не читать stdin вовсе (`osascript` с аргументами): закрытый
    // ею канал — не отказ хука.
    child.stdin?.on('error', () => undefined);
    child.stdin?.end(`${JSON.stringify(payload)}\n`);
  });
}

async function postWebhook(url: string, payload: NotifyPayload, timeoutMs: number): Promise<string | undefined> {
  const masked = maskWebhookUrl(url);
  // `fetch` не принимает адрес с учётными данными: они уходят заголовком
  // Basic-авторизации, как их понял бы curl.
  const target = new URL(url);
  const headers: Record<string, string> = { 'content-type': 'application/json', 'user-agent': 'burnex-notify' };
  if (target.username !== '' || target.password !== '') {
    const credentials = `${decodeURIComponent(target.username)}:${decodeURIComponent(target.password)}`;
    headers.authorization = `Basic ${Buffer.from(credentials).toString('base64')}`;
    target.username = '';
    target.password = '';
  }
  try {
    const response = await fetch(target, {
      method: 'POST',
      headers,
      body: JSON.stringify(payload),
      signal: AbortSignal.timeout(timeoutMs),
    });
    // Тело ответа не нужно, но непрочитанное держит соединение открытым.
    await response.arrayBuffer().catch(() => undefined);
    return response.ok ? undefined : `вебхук ${masked} ответил HTTP ${response.status}`;
  } catch (error) {
    const cause = (error as { cause?: { message?: string } }).cause?.message;
    const reason = (error as Error).name === 'TimeoutError' ? `не ответил за ${timeoutMs} мс` : (cause ?? (error as Error).message);
    // Сообщение отказа `fetch` может нести адрес целиком — секрет пути не
    // должен доехать до лога даже так.
    return `вебхук ${masked} не доставлен: ${reason.replaceAll(url, masked).replaceAll(target.href, masked)}`;
  }
}

/**
 * Отправить уведомление во все объявленные каналы. Промис выполняется всегда,
 * отказ канала — строка лога. Событие, не входящее в `notify.events`, и
 * конфигурация без каналов — пустой проход.
 */
export async function dispatchNotification(
  channel: NotifyChannel,
  payload: NotifyPayload,
  options: DispatchOptions = {},
): Promise<void> {
  if (!wantsNotification(channel, payload.event)) return;

  const deliveries: Promise<void>[] = [];
  if (channel.command !== undefined) {
    deliveries.push(
      runCommand(channel.command, payload, channel.timeoutMs).then((problem) =>
        writeLog(options, `${payload.event}: команда — ${problem ?? 'доставлено'}`, problem !== undefined),
      ),
    );
  }
  if (channel.webhook !== undefined) {
    const url = channel.webhook;
    deliveries.push(
      postWebhook(url, payload, channel.timeoutMs).then((problem) =>
        writeLog(options, `${payload.event}: ${problem ?? `вебхук ${maskWebhookUrl(url)} — доставлено`}`, problem !== undefined),
      ),
    );
  }
  await Promise.all(deliveries);
}
