import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { uptime } from 'node:os';

/**
 * Момент последней загрузки машины. `os.uptime()` округлён до секунд, поэтому
 * граница берётся с запасом в минуту: ошибиться в сторону «процесс жив»
 * безопаснее (планировщик пропустит момент, lock подождёт), чем в сторону
 * «мёртв» (два прогона одного пайплайна или два писателя очереди разом).
 */
function bootTimeMs(now: number): number {
  return now - uptime() * 1000 - 60_000;
}

/** Момент раньше последней загрузки машины: процесс, существовавший тогда, заведомо мёртв. */
export function isBeforeBoot(moment: number, now: number = Date.now()): boolean {
  return !Number.isNaN(moment) && moment < bootTimeMs(now);
}

/**
 * Момент запуска этого процесса по его собственным часам. Берётся при загрузке
 * модуля, то есть в первые миллисекунды жизни процесса: `process.uptime()`
 * считает монотонное время, и после сна машины разность уехала бы.
 */
const OWN_STARTED_AT = Math.round(Date.now() - process.uptime() * 1000);

/**
 * На сколько момент запуска, названный самим процессом, вправе расходиться с
 * тем, что о процессе говорит `ps`: `ps` округляет до секунды, а процесс
 * замечает свой старт чуть позже ядра. Посторонний процесс с тем же pid
 * уложился бы в этот зазор, только если бы счётчик pid обошёл круг за те же
 * секунды.
 */
const START_TOLERANCE_MS = 10_000;

/**
 * Сколько держится момент запуска, однажды спрошенный у `ps`. Вызов `ps`
 * стоит десятки миллисекунд (под нагрузкой — сотни), а живость спрашивают на
 * каждый такт витрины; подменить живой процесс другим с тем же pid за это
 * время нельзя.
 */
const STARTED_AT_TTL_MS = 30_000;

const startedAtCache = new Map<number, { readonly startedAt: number; readonly at: number }>();

/** Момент запуска процесса в тиках от загрузки — Linux, `/proc/<pid>/stat`. */
function readStartTicks(pid: number | 'self'): string | undefined {
  try {
    // Имя процесса стоит в скобках и само может нести пробелы и скобки,
    // поэтому поля считаются от последней закрывающей: момент запуска —
    // 22-е поле записи, то есть 20-е после имени.
    const stat = readFileSync(`/proc/${pid}/stat`, 'utf8');
    const ticks = stat.slice(stat.lastIndexOf(')') + 2).split(' ')[19];
    return ticks === undefined || ticks === '' ? undefined : ticks;
  } catch {
    return undefined;
  }
}

/** Момент запуска процесса по `ps` (мс от эпохи) — macOS и BSD. */
function readStartedAt(pid: number, now: number): number | undefined {
  const cached = startedAtCache.get(pid);
  if (cached !== undefined && now >= cached.at && now - cached.at < STARTED_AT_TTL_MS) return cached.startedAt;
  let startedAt = Number.NaN;
  try {
    const text = execFileSync('ps', ['-o', 'lstart=', '-p', String(pid)], {
      encoding: 'utf8',
      // Строка разбирается как дата: пояс и язык окружения не должны её менять.
      env: { ...process.env, LC_ALL: 'C', TZ: 'UTC' },
      stdio: ['ignore', 'pipe', 'ignore'],
      timeout: 5_000,
    }).trim();
    startedAt = Date.parse(`${text} UTC`);
  } catch {
    // Процесса нет либо `ps` не ответил — узнать нечем.
  }
  if (Number.isNaN(startedAt)) {
    startedAtCache.delete(pid);
    return undefined;
  }
  startedAtCache.set(pid, { startedAt, at: now });
  return startedAt;
}

let ownStart: string | undefined;

/**
 * Отметка запуска этого процесса — то, что процесс записывает о себе рядом со
 * своим pid, чтобы позже его можно было отличить от постороннего процесса,
 * которому ОС отдала тот же номер. Строка непрозрачна для всех, кроме
 * `isProcessAlive`:
 *
 * - Linux — `ticks:<N>`: момент запуска в тиках от загрузки машины, как его
 *   держит ядро (`/proc/self/stat`); сверяется на равенство;
 * - macOS и BSD — `at:<мс от эпохи>`: момент запуска по часам самого процесса;
 *   сверяется с тем, что называет `ps`, с зазором `START_TOLERANCE_MS`;
 * - Windows — отметки нет.
 *
 * Сама отметка получается без запуска посторонних программ: её пишет каждый
 * прогон на старте, и платить за это `ps` он не должен.
 */
export function ownProcessStart(): string | undefined {
  if (process.platform === 'win32') return undefined;
  if (process.platform !== 'linux') return `at:${OWN_STARTED_AT}`;
  if (ownStart === undefined) {
    const ticks = readStartTicks('self');
    ownStart = ticks === undefined ? undefined : `ticks:${ticks}`;
  }
  return ownStart;
}

/**
 * Тот ли процесс носит `pid`, который записал отметку `startId`. `undefined` —
 * узнать не удалось (процесса нет, отметка чужой платформы или незнакомой
 * формы, `ps` не ответил): такой ответ ничего не доказывает.
 */
function startMatches(pid: number, startId: string, now: number): boolean | undefined {
  if (startId.startsWith('ticks:')) {
    if (process.platform !== 'linux') return undefined;
    const ticks = readStartTicks(pid);
    return ticks === undefined ? undefined : `ticks:${ticks}` === startId;
  }
  if (startId.startsWith('at:')) {
    const recorded = Number(startId.slice('at:'.length));
    if (Number.isNaN(recorded) || process.platform === 'linux' || process.platform === 'win32') return undefined;
    const startedAt = readStartedAt(pid, now);
    return startedAt === undefined ? undefined : Math.abs(startedAt - recorded) <= START_TOLERANCE_MS;
  }
  return undefined;
}

/**
 * Жив ли процесс. Сигнал 0 ничего не посылает, а только сообщает, есть ли
 * такой процесс и доступен ли он: `ESRCH` — нет такого процесса, `EPERM` —
 * процесс есть, но принадлежит другому пользователю, то есть жив.
 *
 * `since` — момент (мс от эпохи), с которого процесс заведомо должен
 * существовать. Если он раньше загрузки машины, идентификатор после
 * перезагрузки мог достаться постороннему процессу, и сигнал 0 соврал бы:
 * такой процесс считается мёртвым, не дожидаясь сигнала. Нечисловой `since`
 * (не разобранная дата) проверку загрузки пропускает.
 *
 * `startId` — отметка запуска (`ownProcessStart`), которую процесс записал о
 * себе. Внутри одной загрузки pid тоже переиспользуется: процесс с тем же pid,
 * но другим моментом запуска — посторонний, и искомый мёртв. Сверка, которую
 * провести не удалось, ничего не доказывает — процесс считается живым, как и
 * без отметки.
 */
export function isProcessAlive(
  pid: number,
  since?: number,
  now: number = Date.now(),
  startId?: string,
): boolean {
  if (since !== undefined && isBeforeBoot(since, now)) return false;
  try {
    process.kill(pid, 0);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'EPERM') {
      startedAtCache.delete(pid);
      return false;
    }
  }
  if (startId === undefined) return true;
  return startMatches(pid, startId, now) !== false;
}

/**
 * Отметка запуска дочернего процесса — та же непрозрачная строка, что пишет о
 * себе `ownProcessStart`, только про чужой pid. Зовётся сразу после запуска
 * потомка: на macOS и BSD отметкой служит момент вызова по часам движка — он
 * отстоит от настоящего старта на миллисекунды, а сверка `ps` допускает зазор
 * `START_TOLERANCE_MS`; на Linux берутся тики запуска из `/proc`. Windows —
 * отметки нет.
 */
export function childProcessStart(pid: number, spawnedAt: number = Date.now()): string | undefined {
  if (process.platform === 'win32') return undefined;
  if (process.platform !== 'linux') return `at:${Math.round(spawnedAt)}`;
  const ticks = readStartTicks(pid);
  return ticks === undefined ? undefined : `ticks:${ticks}`;
}

/**
 * Тот ли процесс носит `pid`, который записал отметку `startId`, — с ответом,
 * годным для решения послать сигнал: `same` — доказано; `gone` — процесса с
 * таким pid нет; `other` — pid носит посторонний процесс; `unknown` — сверка
 * не удалась. В отличие от `isProcessAlive`, сомнение здесь не равно «жив»:
 * убивать можно только `same`.
 */
export function processIdentity(pid: number, startId: string, now: number = Date.now()): 'same' | 'other' | 'gone' | 'unknown' {
  try {
    process.kill(pid, 0);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'EPERM') return 'gone';
  }
  startedAtCache.delete(pid);
  const matches = startMatches(pid, startId, now);
  return matches === undefined ? 'unknown' : matches ? 'same' : 'other';
}
