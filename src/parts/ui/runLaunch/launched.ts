import { listRunsByKey, readManifestSoft } from '../../pipeline/run/journal/reader.js';
import { runPaths } from '../../pipeline/run/journal/paths.js';
import type { SpawnedRunner } from '../runLaunch.js';

/**
 * Какой прогон начал порождённый runner (`ui-daemon`, «Ответ запуска называет
 * прогон»). Идентификатор прогона выбирает сам `burnex run`, уже после ответа
 * `spawn`, поэтому маршрут ждёт его недолго: runner подписывает манифест своим
 * pid, и по pid новый каталог отличим от прогона, стартовавшего рядом в тот
 * же миг, — та же связь, какой демон находит журнал оборвавшегося runner
 * (`journal/recover.ts`).
 *
 * Три исхода, и все три честные: прогон назван; runner вышел, не начав
 * прогона (предстартовая проверка отказала — раньше это было молчаливое
 * «ничего не произошло»); ждать дальше незачем — ответ уходит без
 * идентификатора, а прогон появится в обзоре обычным тактом.
 */
export type LaunchedRun =
  | { readonly kind: 'run'; readonly runId: string }
  | { readonly kind: 'exited'; readonly exitCode: number | null }
  | { readonly kind: 'pending' };

/** Сколько маршрут ждёт манифест нового прогона, прежде чем ответить без него. */
export const LAUNCH_WAIT_MS = 8_000;
const LAUNCH_POLL_MS = 100;

export interface AwaitLaunchedOptions {
  readonly runsRoot: string;
  readonly projectKey: string;
  /** Прогоны проекта, бывшие до порождения: их манифесты не перечитываются. */
  readonly known: ReadonlySet<string>;
  readonly child: SpawnedRunner;
  readonly timeoutMs?: number;
  readonly pollMs?: number;
}

/** Прогоны проекта к этому мигу — снимается до порождения runner. */
export function knownRuns(runsRoot: string, projectKey: string): ReadonlySet<string> {
  return new Set(listRunsByKey(runsRoot, projectKey));
}

function findByPid(options: AwaitLaunchedOptions, pid: number): string | undefined {
  for (const runId of listRunsByKey(options.runsRoot, options.projectKey)) {
    if (options.known.has(runId)) continue;
    const manifest = readManifestSoft(runPaths(options.runsRoot, options.projectKey, runId)).manifest;
    if (manifest?.pid === pid) return runId;
  }
  return undefined;
}

export async function awaitLaunchedRun(options: AwaitLaunchedOptions): Promise<LaunchedRun> {
  const pid = options.child.pid;
  if (pid === undefined) return { kind: 'exited', exitCode: await options.child.exited };

  let exited: { readonly exitCode: number | null } | undefined;
  void options.child.exited.then((exitCode) => {
    exited = { exitCode };
  });

  const deadline = Date.now() + (options.timeoutMs ?? LAUNCH_WAIT_MS);
  for (;;) {
    // Выход замечается до чтения каталога: короткий прогон успевает и
    // записать манифест, и выйти между двумя заходами, и тогда он найден, а
    // не объявлен несостоявшимся.
    const gone = exited;
    const runId = findByPid(options, pid);
    if (runId !== undefined) return { kind: 'run', runId };
    if (gone !== undefined) {
      // Код 0 без прогона — не отказ: runner сделал, что хотел, и говорить
      // «не запустился» было бы неправдой.
      return gone.exitCode === 0 ? { kind: 'pending' } : { kind: 'exited', exitCode: gone.exitCode };
    }
    if (Date.now() >= deadline) return { kind: 'pending' };
    await new Promise((resolve) => setTimeout(resolve, options.pollMs ?? LAUNCH_POLL_MS));
  }
}

/** Фраза отказа для ответа маршрута: что случилось и где прочитать причину. */
export function exitedMessage(command: string, exitCode: number | null): string {
  const how = exitCode === null ? 'could not be started' : `exited with code ${exitCode}`;
  return `${command} ${how} before a run was created. Run it in the project directory to see the reason.`;
}
