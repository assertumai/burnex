import { closeSync, mkdirSync, openSync, readFileSync, renameSync, rmSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { z } from 'zod';

import { homeRoot } from '../../../kernel/dirs.js';
import { atomicWrite } from '../../pipeline/run/journal/writer.js';

/**
 * Состояние сервиса триггеров (`schedule-catchup-and-keep-awake`, «Состояние
 * сервиса: последний рассмотренный момент, вне журнала»).
 *
 * Файл `~/.burnex/triggers.json` лежит рядом с `ui.pid`: это состояние
 * пользователя, а не репозитория. В нём — общий выключатель, пауза записей,
 * последний рассмотренный момент каждой записи и короткий журнал решений.
 * Пишут его демон (обороты) и экран с `burnex schedule` (выключатель и пауза):
 * каждый пишущий перечитывает файл под блокировкой непосредственно перед
 * записью и меняет только своё, а запись атомарна — временный файл и
 * переименование.
 *
 * Отсутствующий файл — «истории нет»: сервис выключен, пауз нет, и ни один
 * момент не догоняется (отсчёт начинается с текущего времени). Нечитаемый —
 * то же, но с отметкой `corrupt`: прежний файл отложен, а не потерян молча.
 */

/** Сколько решений хранит журнал сервиса: экран показывает последние, а не архив. */
export const DECISION_LOG_LIMIT = 200;

export const DecisionSchema = z
  .object({
    /** Миг решения, ISO. */
    at: z.string(),
    /** Ключ записи (`scheduleEntryKey`). */
    key: z.string(),
    projectKey: z.string(),
    project: z.string(),
    /** Адрес пайплайна, как на экранах Pipelines и Schedule. */
    pipeline: z.string(),
    entry: z.number().int().min(0),
    cron: z.string(),
    /** Момент расписания, о котором решение, ISO. */
    moment: z.string(),
    outcome: z.enum(['fired', 'skipped', 'failed']),
    /**
     * Почему не запущено: `overlap` — идёт прогон того же пайплайна;
     * `paused` — запись на паузе; `reset_window` — прошлый прогон упёрся в
     * окно лимита подписки, и оно ещё не сброшено; `missed` — момент старше
     * окна догона; `launch_failed` — `burnex run` вышел, не начав прогона.
     */
    reason: z.enum(['overlap', 'paused', 'reset_window', 'missed', 'launch_failed']).optional(),
    /** Прогон: запущенный (`fired`) или мешающий (`overlap`). */
    runId: z.string().optional(),
    /** Момент наступил раньше текущей минуты — прогон запущен догоном. */
    catchup: z.boolean().optional(),
    /** Более ранние пропущенные моменты поглощены этим решением без запуска; самый ранний из них. */
    absorbedSince: z.string().optional(),
    /** Подробность для человека: код выхода, момент сброса окна. */
    detail: z.string().optional(),
  })
  .strict();

export type TriggerDecision = z.infer<typeof DecisionSchema>;

const EntryStateSchema = z
  .object({
    /** Последний рассмотренный момент, ISO: моменты не позже него больше не рассматриваются. */
    considered: z.string().optional(),
    paused: z.boolean().optional(),
  })
  .strict();

export type EntryState = z.infer<typeof EntryStateSchema>;

const TriggerStateSchema = z
  .object({
    version: z.literal(1),
    enabled: z.boolean(),
    /** Миг последнего включения: моменты раньше него не догоняются. */
    enabledAt: z.string().optional(),
    entries: z.record(z.string(), EntryStateSchema),
    log: z.array(DecisionSchema),
    /**
     * Процесс, в котором сервис сейчас обходит расписания, и с какого мига.
     * Нужен `burnex schedule`: демон прежней версии, поднятый `up
     * --foreground` (агент launchd), записи `ui.pid` не писал, а срабатывал всё равно.
     */
    host: z.object({ pid: z.number().int(), startedAt: z.string() }).strict().optional(),
    /**
     * Прежний файл не читался и отложен в сторону: куда и когда. Отметка
     * держится, пока человек снова не переключит сервис (`burnex schedule
     * enable|disable`, экран): нечитаемое состояние сделало сервис выключенным,
     * и молчать об этом значило бы выдать потерю за решение человека.
     */
    corrupt: z.object({ file: z.string(), at: z.string() }).strict().optional(),
  })
  .strict();

export type TriggerState = z.infer<typeof TriggerStateSchema>;

export function emptyTriggerState(): TriggerState {
  return { version: 1, enabled: false, entries: {}, log: [] };
}

export function triggerStatePath(home: string): string {
  return join(homeRoot(home), 'triggers.json');
}

/** Разобрать текст файла; `undefined` — файл не читается как состояние. */
function parseState(text: string): TriggerState | undefined {
  try {
    const parsed = TriggerStateSchema.safeParse(JSON.parse(text));
    return parsed.success ? parsed.data : undefined;
  } catch {
    return undefined;
  }
}

function readText(file: string): string | undefined {
  try {
    return readFileSync(file, 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined;
    throw error;
  }
}

/**
 * Состояние сервиса. Нет файла — «истории нет». Файл, который не читается как
 * состояние, не становится молча «выключено»: он откладывается рядом
 * (`triggers.json.corrupt-<миг>`), а на его месте пишется пустое состояние с
 * отметкой `corrupt` — её покажут `burnex schedule`, экран и журнал демона.
 */
export function readTriggerState(file: string): TriggerState {
  const text = readText(file);
  if (text === undefined) return emptyTriggerState();
  return parseState(text) ?? withTriggerLock(file, () => quarantine(file));
}

/** Под блокировкой: файл мог уже отложить и заменить другой процесс. */
function quarantine(file: string, now: Date = new Date()): TriggerState {
  const text = readText(file);
  if (text === undefined) return emptyTriggerState();
  const current = parseState(text);
  if (current !== undefined) return current;
  const aside = `${file}.corrupt-${now.toISOString().replace(/[:.]/g, '-')}`;
  renameSync(file, aside);
  const state: TriggerState = { ...emptyTriggerState(), corrupt: { file: aside, at: now.toISOString() } };
  atomicWrite(file, `${JSON.stringify(state, null, 2)}\n`);
  return state;
}

/**
 * Прочитать, изменить и записать — под блокировкой файла `triggers.json.lock`:
 * пишут и демон (обороты), и `burnex schedule`, и экран, и без блокировки
 * запись одного могла бы затереть изменение другого, сделанное между чтением
 * и записью. Запись атомарна — временный файл и переименование.
 */
export function updateTriggerState(file: string, mutate: (state: TriggerState) => TriggerState): TriggerState {
  mkdirSync(dirname(file), { recursive: true });
  return withTriggerLock(file, () => {
    const text = readText(file);
    const current = text === undefined ? emptyTriggerState() : (parseState(text) ?? quarantine(file));
    const next = mutate(current);
    const bounded = next.log.length > DECISION_LOG_LIMIT ? { ...next, log: next.log.slice(-DECISION_LOG_LIMIT) } : next;
    atomicWrite(file, `${JSON.stringify(bounded, null, 2)}\n`);
    return bounded;
  });
}

/**
 * Блокировка держится миллисекунды одного синхронного вызова. Старше этого
 * срока — след процесса, умершего посреди записи: она снимается.
 */
const LOCK_STALE_MS = 5_000;
const LOCK_RETRY_MS = 10;

/** Исполнить `action`, держа межпроцессную блокировку файла состояния. */
export function withTriggerLock<T>(file: string, action: () => T): T {
  const lock = `${file}.lock`;
  mkdirSync(dirname(file), { recursive: true });
  const pause = new Int32Array(new SharedArrayBuffer(4));
  for (;;) {
    try {
      closeSync(openSync(lock, 'wx', 0o600));
      break;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error;
      try {
        if (Date.now() - statSync(lock).mtimeMs > LOCK_STALE_MS) rmSync(lock, { force: true });
      } catch {
        // Блокировку сняли между попыткой и проверкой — следующая попытка её возьмёт.
      }
      Atomics.wait(pause, 0, 0, LOCK_RETRY_MS);
    }
  }
  try {
    return action();
  } finally {
    rmSync(lock, { force: true });
  }
}

/**
 * Ключ записи расписания: проект, пайплайн, выражение и пояс. Правка любого
 * из них — новое расписание без истории (оно не догоняется и не наследует
 * паузу), а перестановка записей в документе ключа не меняет: номер записи
 * в ключ не входит.
 */
export function scheduleEntryKey(projectKey: string, pipeline: string, cron: string, timezone: string | undefined): string {
  return `${projectKey}:${pipeline}#${cron}@${timezone ?? ''}`;
}

/** Переключение сервиса человеком снимает и отметку об отложенном файле: о ней уже сказано. */
export function setServiceEnabled(file: string, enabled: boolean, now: Date = new Date()): TriggerState {
  return updateTriggerState(file, (current) => {
    const { corrupt: _seen, ...state } = current;
    return state.enabled === enabled ? state : { ...state, enabled, ...(enabled ? { enabledAt: now.toISOString() } : {}) };
  });
}

/** Отметить процесс сервиса (`pid`) или снять отметку своего процесса (`undefined`). */
export function setServiceHost(file: string, host: { pid: number; startedAt: string } | undefined, own: number = process.pid): TriggerState {
  return updateTriggerState(file, (state) => {
    if (host !== undefined) return { ...state, host };
    if (state.host?.pid !== own) return state;
    const { host: _previous, ...rest } = state;
    return rest;
  });
}

export function setEntryPaused(file: string, key: string, paused: boolean): TriggerState {
  return updateTriggerState(file, (state) => {
    const current = state.entries[key] ?? {};
    const { paused: _previous, ...rest } = current;
    return { ...state, entries: { ...state.entries, [key]: paused ? { ...rest, paused: true } : rest } };
  });
}

/** Последнее решение по записи — для экрана и `burnex schedule`. */
export function lastDecisionFor(state: TriggerState, key: string): TriggerDecision | undefined {
  return state.log.findLast((decision) => decision.key === key);
}
