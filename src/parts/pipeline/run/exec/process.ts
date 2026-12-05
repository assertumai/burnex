import { createWriteStream, renameSync, type WriteStream } from 'node:fs';
import { basename } from 'node:path';
import { StringDecoder } from 'node:string_decoder';
import { execa, type Subprocess } from 'execa';

import type { Masker } from '../journal/mask.js';
import { createScope } from '../scope.js';

/**
 * Запуск дочернего процесса под надзором.
 *
 * Встроенный таймаут библиотеки не подходит: нужен мягкий сигнал с отсрочкой,
 * нужно отдельно ловить молчание при живом процессе, и нужно убивать всё
 * дерево — агент запускает собственные подпроцессы, и убийство одного
 * родителя оставляет сирот.
 */

export const DEFAULT_GRACE_MS = 30_000;

/**
 * Сколько процессу даётся на SIGINT, прежде чем придёт SIGTERM (`interrupt`).
 * Меньше отсрочки добивания: вежливая ступень не должна удваивать время, за
 * которое зависший процесс всё-таки убирают.
 */
export const DEFAULT_INTERRUPT_MS = 5_000;

/** Как часто проверяется, опустела ли группа процессов после выхода потомка. */
const GROUP_POLL_MS = 50;

/**
 * Группы процессов вызовов, которые ещё не завершены. Процесс движка,
 * уходящий через `process.exit` посреди вызова (второй Ctrl-C), не дождётся
 * ступеней SIGTERM → SIGKILL: группа, пережившая первый сигнал, добивается
 * синхронно в слушателе `exit` — иначе шаг (агентский CLI, тратящий деньги)
 * жил бы дальше без владельца.
 */
const pendingGroups = new Set<number>();
let exitHooked = false;

function trackPendingGroup(pid: number): void {
  if (process.platform === 'win32') return;
  pendingGroups.add(pid);
  if (exitHooked) return;
  exitHooked = true;
  process.on('exit', () => {
    for (const group of pendingGroups) {
      try {
        process.kill(-group, 'SIGKILL');
      } catch {
        // Группа уже пуста.
      }
    }
    pendingGroups.clear();
  });
}

export interface ProcessOptions {
  /** Список argv исполняется без оболочки, строка — через оболочку платформы. */
  readonly command: readonly string[] | string;
  readonly cwd: string;
  readonly env: Readonly<Record<string, string>>;
  readonly timeoutMs: number;
  readonly stallTimeoutMs?: number;
  readonly graceMs?: number;
  readonly stdoutPath?: string;
  readonly stderrPath?: string;
  /**
   * Предел файла лога в байтах. Файл, переросший его, переименовывается в
   * `<имя>.1` (прежний `.1` заменяется), а запись продолжается в новый файл:
   * на диске остаётся не больше двух пределов — хвост вывода, а не его начало.
   * Без поля файл растёт без предела.
   */
  readonly maxFileBytes?: number;
  /** Текст, который уйдёт процессу на stdin. Без него stdin закрыт. */
  readonly stdin?: string;
  readonly onStdout?: (chunk: string) => void;
  readonly onStderr?: (chunk: string) => void;
  readonly onStall?: (silentMs: number) => void;
  /**
   * Что делать с процессом, промолчавшим `stallTimeoutMs`. `notify` (и
   * отсутствие поля) — только сообщить через `onStall` и ждать дальше; `kill`
   * — сообщить и завершить процесс тем же путём, что таймаут, с исходом
   * `stalled`.
   */
  readonly stallAction?: 'notify' | 'kill';
  /**
   * Первым сигналом завершения идёт SIGINT, и только через
   * `DEFAULT_INTERRUPT_MS` (но не дольше `graceMs`) — SIGTERM. Агентский CLI
   * по SIGINT заканчивает ход и сохраняет сессию, по SIGTERM — бросает её на
   * середине; для обычной команды ступень лишняя, и умолчание её не включает.
   */
  readonly interrupt?: boolean;
  readonly maxCapturedBytes?: number;
  readonly signal?: AbortSignal;
  /**
   * Маскировщик значений секретов (`journal.masker`): строка вывода,
   * попадающая в файл, в `onStdout`/`onStderr` и в накопленный текст,
   * проходит через него. Без поля или с пустым множеством значений вывод
   * идёт как есть.
   */
  readonly masker?: Masker;
  /**
   * Процесс запущен: его pid — он же номер группы процессов. Нужен тому, кто
   * держит процесс дольше одного вызова (сервис работы), чтобы добить группу
   * и тогда, когда ждать конца вызова уже некому.
   */
  readonly onSpawn?: (pid: number) => void;
}

/**
 * `stalled` бывает только у вызова с `stallAction: 'kill'`: процесс молчал
 * дольше `stallTimeoutMs` и был завершён движком.
 */
export type ProcessOutcome = 'exited' | 'timeout' | 'canceled' | 'spawn_failed' | 'stalled';

export interface ProcessResult {
  readonly outcome: ProcessOutcome;
  readonly exitCode: number | null;
  readonly signal: string | null;
  readonly stdout: string;
  readonly stderr: string;
  readonly wallclockMs: number;
  /** Пришлось ли добивать процесс после отсрочки. */
  readonly forceKilled: boolean;
  /**
   * Почему процесс не удалось запустить — сообщение и код ошибки `spawn`
   * (`ENOENT`, `EACCES`, `E2BIG`). Есть только у исхода `spawn_failed`.
   */
  readonly spawnError?: { readonly message: string; readonly code?: string };
}

const DEFAULT_CAPTURE_BYTES = 1_000_000;

/**
 * Хвост вывода, который остаётся в памяти сверх предела: причина отказа CLI
 * почти всегда в последних строках, и обрезка «с конца» прятала бы ровно её.
 */
const CAPTURE_TAIL_CHARS = 65_536;

/**
 * Исход вызова, отменённого до запуска процесса: процесса не было, поэтому
 * нет ни кода, ни сигнала, ни вывода.
 */
export function canceledBeforeStart(): ProcessResult {
  return {
    outcome: 'canceled',
    exitCode: null,
    signal: null,
    stdout: '',
    stderr: '',
    wallclockMs: 0,
    forceKilled: false,
  };
}

export async function runProcess(options: ProcessOptions): Promise<ProcessResult> {
  const started = Date.now();
  const grace = options.graceMs ?? DEFAULT_GRACE_MS;
  const capture = options.maxCapturedBytes ?? DEFAULT_CAPTURE_BYTES;

  const useShell = typeof options.command === 'string';
  const [file, ...args] = useShell
    ? [options.command as string]
    : (options.command as readonly string[]);

  if (file === undefined || file === '') {
    throw new Error('Пустая команда шага');
  }

  // Отмена, случившаяся до запуска: слушатель `abort` на уже взведённом
  // сигнале не сработает никогда, и процесс отработал бы до своего таймаута,
  // будто отмены не было.
  if (options.signal?.aborted === true) return canceledBeforeStart();

  const subprocess = execa(file, args, {
    cwd: options.cwd,
    env: options.env,
    extendEnv: false,
    // Отдельная группа процессов: только так убийство достаёт до внуков.
    detached: process.platform !== 'win32',
    reject: false,
    buffer: false,
    shell: useShell,
    stdin: options.stdin === undefined ? 'ignore' : 'pipe',
    stripFinalNewline: false,
  }) as Subprocess;

  if (subprocess.pid !== undefined) {
    trackPendingGroup(subprocess.pid);
    options.onSpawn?.(subprocess.pid);
  }

  if (options.stdin !== undefined && subprocess.stdin !== null) {
    subprocess.stdin.end(options.stdin);
  }

  const stdout = collect(subprocess.stdout, options.stdoutPath, capture, options.onStdout, options.masker, options.maxFileBytes);
  const stderr = collect(subprocess.stderr, options.stderrPath, capture, options.onStderr, options.masker, options.maxFileBytes);

  let outcome: ProcessOutcome = 'exited';
  let forceKilled = false;
  let killTimer: NodeJS.Timeout | undefined;

  const sendKill = (): void => {
    forceKilled = true;
    killGroup(subprocess, 'SIGKILL');
  };
  const sendTerm = (): void => {
    killGroup(subprocess, 'SIGTERM');
    killTimer = setTimeout(sendKill, grace);
    killTimer.unref();
  };

  // Функцией, а не сравнением по месту: исход переписывают таймеры и
  // слушатель отмены, и сужение типа по последнему присваиванию тут неверно.
  const terminating = (): boolean => outcome !== 'exited';

  const terminate = (reason: ProcessOutcome): void => {
    if (terminating()) return;
    outcome = reason;
    if (options.interrupt !== true) {
      sendTerm();
      return;
    }
    killGroup(subprocess, 'SIGINT');
    killTimer = setTimeout(sendTerm, Math.min(DEFAULT_INTERRUPT_MS, grace));
    killTimer.unref();
  };

  /**
   * Область запуска: таймеры и слушатель снимаются одним `finally` вокруг
   * ожидания процесса. Журнала здесь нет — и не нужно: `clearTimeout` и
   * `removeEventListener` не отказывают, а исключение из них означало бы
   * дефект, который обязан быть виден, а не проглочен.
   */
  const resources = createScope();

  const timeoutTimer = setTimeout(() => terminate('timeout'), options.timeoutMs);
  timeoutTimer.unref();
  resources.defer('снятие таймера предельного времени шага', () => {
    clearTimeout(timeoutTimer);
  });

  const onAbort = (): void => terminate('canceled');
  options.signal?.addEventListener('abort', onAbort, { once: true });
  resources.defer('снятие слушателя отмены процесса', () => {
    options.signal?.removeEventListener('abort', onAbort);
  });
  // Таймер добивания заводит `terminate` уже после этой регистрации, поэтому
  // операция читает переменную, а не её сегодняшнее значение.
  resources.defer('снятие таймера добивания процесса', () => {
    clearTimeout(killTimer);
  });

  // Молчание — не отказ: шаг может думать. Сообщаем и продолжаем ждать
  // таймаут, чтобы «непонятно, работает ли оно» стало наблюдаемым. Завершать
  // молчащий процесс движок берётся только по явной просьбе (`stallAction`).
  let stallTimer: NodeJS.Timeout | undefined;
  const killOnStall = options.stallAction === 'kill';
  const armStall = (): void => {
    if (options.stallTimeoutMs === undefined || (options.onStall === undefined && !killOnStall)) return;
    clearTimeout(stallTimer);
    // Завершаемый процесс молчанием больше не меряется: о нём уже всё сказано.
    if (terminating()) return;
    stallTimer = setTimeout(() => {
      options.onStall?.(options.stallTimeoutMs as number);
      if (killOnStall) {
        // Дальше молчание мерить незачем: процесс уже завершается.
        terminate('stalled');
        return;
      }
      armStall();
    }, options.stallTimeoutMs);
    stallTimer.unref();
  };
  stdout.onData(armStall);
  stderr.onData(armStall);
  // Таймер молчания перезаводится на каждом куске вывода: снимается тот, что
  // взведён к моменту снятия области.
  resources.defer('снятие таймера молчания шага', () => {
    clearTimeout(stallTimer);
  });
  armStall();

  let result: Awaited<Subprocess>;
  try {
    result = await subprocess;
  } finally {
    // Прямой потомок вышел, но его группа могла остаться: внук, переживший
    // мягкий сигнал и не держащий наших труб, иначе жил бы дальше — таймер
    // добивания снимается вместе с областью. Ступени сигналов при этом ведут
    // те же таймеры; здесь только ожидание, пока группа не опустеет либо не
    // будет добита. После обычного выхода группа не трогается: фоновый
    // процесс, оставленный шагом намеренно, — его право.
    if (terminating()) await groupGone(subprocess, () => forceKilled);
    if (subprocess.pid !== undefined) pendingGroups.delete(subprocess.pid);
    // Процесс, не сумевший стартовать, доходит сюда исключением: без снятия
    // области его таймеры остались бы взведёнными.
    await resources.dispose();
  }

  await Promise.all([stdout.done(), stderr.done()]);

  // Процесс, не сумевший стартовать, не имеет ни кода, ни сигнала. Отличать
  // это от обычного отказа нужно, чтобы причина остановки называла отсутствие
  // команды, а не непройденный предикат кода возврата.
  if (
    outcome === 'exited' &&
    result.failed === true &&
    typeof result.exitCode !== 'number' &&
    (result.signal ?? null) === null
  ) {
    outcome = 'spawn_failed';
  }
  const spawnError = outcome === 'spawn_failed' ? readSpawnError(result) : undefined;

  return {
    outcome,
    ...(spawnError === undefined ? {} : { spawnError }),
    exitCode: typeof result.exitCode === 'number' ? result.exitCode : null,
    signal: (result.signal as string | undefined) ?? null,
    stdout: stdout.text(),
    stderr: stderr.text(),
    wallclockMs: Date.now() - started,
    forceKilled,
  };
}

/** Сообщение и код ошибки запуска из результата, который библиотека отдала вместо исключения. */
function readSpawnError(result: unknown): { readonly message: string; readonly code?: string } {
  const error = result as { readonly originalMessage?: unknown; readonly shortMessage?: unknown; readonly code?: unknown };
  const message =
    typeof error.originalMessage === 'string' && error.originalMessage !== ''
      ? error.originalMessage
      : typeof error.shortMessage === 'string'
        ? error.shortMessage
        : 'процесс не запустился';
  return { message, ...(typeof error.code === 'string' ? { code: error.code } : {}) };
}

/** Убить всю группу процессов, а не только прямого потомка. */
function killGroup(subprocess: Subprocess, signal: NodeJS.Signals): void {
  const pid = subprocess.pid;
  if (pid === undefined) return;

  try {
    if (process.platform === 'win32') {
      subprocess.kill(signal);
      return;
    }
    process.kill(-pid, signal);
  } catch {
    // Процесс уже завершился — гонка между таймером и выходом обычна.
    try {
      subprocess.kill(signal);
    } catch {
      // И этого уже нет.
    }
  }
}

/**
 * Дождаться, пока в группе процессов никого не останется либо пока её не
 * добьют (`killed`). Сигнал 0 группе ничего не посылает и только отвечает,
 * есть ли в ней хоть один процесс. Вне POSIX группы нет — ждать нечего.
 */
async function groupGone(subprocess: Subprocess, killed: () => boolean): Promise<void> {
  const pid = subprocess.pid;
  if (pid === undefined || process.platform === 'win32') return;

  const alive = (): boolean => {
    try {
      process.kill(-pid, 0);
      return true;
    } catch {
      return false;
    }
  };
  while (!killed() && alive()) {
    await new Promise((resolve) => setTimeout(resolve, GROUP_POLL_MS));
  }
}

interface Collector {
  readonly onData: (listener: () => void) => void;
  readonly text: () => string;
  readonly done: () => Promise<void>;
}

/**
 * Копить вывод в память с ограничением и одновременно писать в файл.
 * Ограничение нужно, чтобы бесконечно болтливый шаг не съел память процесса;
 * файл при этом получает всё. Сверх предела в памяти остаётся ещё хвост
 * вывода (`CAPTURE_TAIL_CHARS`): выпадает середина, а не конец.
 */
function collect(
  stream: NodeJS.ReadableStream | null,
  path: string | undefined,
  limit: number,
  onChunk?: (chunk: string) => void,
  masker?: Masker,
  maxFileBytes?: number,
): Collector {
  const listeners: Array<() => void> = [];
  const chunks: string[] = [];
  let size = 0;
  let truncated = false;
  let tail = '';

  const closing: Promise<void>[] = [];
  const open = (target: string): WriteStream => {
    const stream = createWriteStream(target, { mode: 0o600 });
    closing.push(new Promise<void>((resolve) => stream.on('close', () => resolve())));
    return stream;
  };
  let file = path === undefined ? undefined : open(path);
  let written = 0;
  const finished = (): Promise<void> => Promise.all(closing).then(() => undefined);

  const write = (whole: string): void => {
    if (file === undefined || path === undefined) return;
    let text = whole;
    let bytes = Buffer.byteLength(text);
    if (maxFileBytes !== undefined && bytes > maxFileBytes) {
      // Кусок больше самого предела: от него остаётся только хвост.
      text = Buffer.from(text).subarray(bytes - Math.floor(maxFileBytes / 2)).toString('utf8');
      bytes = Buffer.byteLength(text);
    }
    if (maxFileBytes !== undefined && written > 0 && written + bytes > maxFileBytes) {
      // Недописанное старым потоком уйдёт в тот же файл уже под новым
      // именем: переименование открытого файла запись не прерывает.
      file.end();
      try {
        renameSync(path, `${path}.1`);
      } catch {
        // Не переименовался — пишем дальше в новый файл с тем же именем:
        // предел важнее начала лога.
      }
      file = open(path);
      written = 0;
      const note = `[burnex: лог перерос ${maxFileBytes} байт, предыдущая часть — ${basename(path)}.1]\n`;
      file.write(note);
      written += Buffer.byteLength(note);
    }
    file.write(text);
    written += bytes;
  };

  const accept = (text: string): void => {
    write(text);
    onChunk?.(text);

    const room = Math.max(limit - size, 0);
    if (room > 0) {
      chunks.push(text.length > room ? text.slice(0, room) : text);
      size += Math.min(text.length, room);
    }
    if (text.length > room) {
      truncated = true;
      tail = (tail + text.slice(room)).slice(-CAPTURE_TAIL_CHARS);
    }
  };

  // Маскирование применяется к собранной строке, а не к сырому куску: значение
  // на стыке двух чанков иначе прошло бы невредимым. Хвост без перевода строки
  // ждёт продолжения; без маскировщика вывод идёт кусок в кусок, как раньше.
  const mask = masker?.active === true ? masker : undefined;
  let pending = '';
  // Предел хвоста без перевода строки: бесконечно длинная строка не должна
  // копиться в памяти. Маскируется весь хвост целиком, и только потом
  // сбрасывается всё, кроме последних `maxLength - 1` символов: полное
  // значение, пересекающее точку среза, к этому моменту уже заменено, а
  // начало значения, которому не хватает продолжения, целиком лежит в
  // остатке и ждёт следующего куска.
  const PENDING_LIMIT = 65_536;
  // Байты многобайтового символа, разрезанного границей куска, ждут
  // продолжения в декодере: раздельное декодирование превратило бы их в
  // U+FFFD, и не-ASCII значение секрета перестало бы совпадать с маскируемым.
  const decoder = new StringDecoder('utf8');

  const take = (text: string): void => {
    if (text === '') return;
    if (mask === undefined) {
      accept(text);
      return;
    }
    pending += text;
    const cut = pending.lastIndexOf('\n');
    if (cut >= 0) {
      accept(mask.mask(pending.slice(0, cut + 1)));
      pending = pending.slice(cut + 1);
    }
    if (pending.length > PENDING_LIMIT) {
      const masked = mask.mask(pending);
      const keep = Math.min(Math.max(mask.maxLength - 1, 0), masked.length);
      accept(masked.slice(0, masked.length - keep));
      pending = masked.slice(masked.length - keep);
    }
  };

  const flushPending = (): void => {
    take(decoder.end());
    if (mask === undefined || pending === '') return;
    accept(mask.mask(pending));
    pending = '';
  };

  if (stream !== null) {
    stream.on('data', (chunk: Buffer | string) => {
      take(typeof chunk === 'string' ? chunk : decoder.write(chunk));
      for (const listener of listeners) listener();
    });
    stream.on('end', () => {
      flushPending();
      file?.end();
    });
    stream.on('error', () => {
      flushPending();
      file?.end();
    });
  } else {
    file?.end();
  }

  return {
    onData: (listener) => listeners.push(listener),
    text: () => chunks.join('') + (truncated ? `\n[вывод обрезан]\n${tail}` : ''),
    done: finished,
  };
}
