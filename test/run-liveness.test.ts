import assert from 'node:assert/strict';
import { spawn, type ChildProcess } from 'node:child_process';
import { request } from 'node:http';
import { existsSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

import type { ParsedArgs } from '../src/kernel/cli/args.js';
import { findPackageRoot } from '../src/kernel/packageRoot.js';
import { childProcessStart, ownProcessStart } from '../src/kernel/process.js';
import { cancelExitCode, runCancelCommand } from '../src/parts/pipeline/commands/cancel.js';
import { cancelRun } from '../src/parts/pipeline/run/cancel.js';
import { runGcCommand } from '../src/parts/pipeline/commands/gc.js';
import { runDecideCommand } from '../src/parts/pipeline/commands/decide.js';
import { runResumeCommand } from '../src/parts/pipeline/commands/resume.js';
import { runStatusCommand } from '../src/parts/pipeline/commands/status.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { selectCandidates } from '../src/parts/pipeline/run/cleanup.js';
import { projectKey, runPaths, shortRunId, type RunPaths } from '../src/parts/pipeline/run/journal/paths.js';
import {
  isRunAlive,
  listRuns,
  readEvents,
  readManifest,
  readStatus,
  runLiveness,
} from '../src/parts/pipeline/run/journal/reader.js';
import { reconcileRun, settleOrphanServices } from '../src/parts/pipeline/run/journal/recover.js';
import { runPipeline } from '../src/parts/pipeline/run/runner.js';
import { writeDecisionRecord } from '../src/parts/pipeline/run/journal/writer.js';
import { createUiServer, LOOPBACK, type UiServer } from '../src/parts/ui/daemon/server.js';
import { createWatcher } from '../src/parts/ui/daemon/watcher.js';
import { buildOverview } from '../src/parts/ui/overview.js';
import { makeJournalBed, makeProject, seedRun, testBaseEnv, waitFor as waitForValue, withHome, type JournalBed } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * Живость прогона на настоящих процессах: прогон ведёт собранный CLI
 * отдельным процессом, а проверка убивает его так, как это случается на
 * деле, — `SIGKILL`, повторным сигналом, неперехваченным исключением — и
 * смотрит, что видят `status`, обзор витрины, `resume` и `gc`.
 */

const PACKAGE_ROOT = findPackageRoot(fileURLToPath(new URL('.', import.meta.url)));
const CLI_BIN = join(PACKAGE_ROOT, 'dist', 'src', 'bin.js');

function args(command: string, flags: ParsedArgs['flags'] = {}, positional: string[] = []): ParsedArgs {
  return { command, positional, flags };
}

function capture(): { lines: string[]; write: (line: string) => void } {
  const lines: string[] = [];
  return { lines, write: (line) => lines.push(line) };
}

/**
 * Срок с запасом на машину под нагрузкой: старт процесса движка, которому в
 * покое хватает секунды, рядом с десятком параллельных сборок занимает десятки.
 */
async function waitFor(predicate: () => boolean, what: string, timeoutMs = 90_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() >= deadline) throw new Error(`истёк срок ожидания: ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

function exited(child: ChildProcess): Promise<{ code: number | null; signal: NodeJS.Signals | null }> {
  return new Promise((resolve) => {
    child.once('exit', (code, signal) => resolve({ code, signal }));
  });
}

function killQuietly(pid: number): void {
  try {
    process.kill(pid, 'SIGKILL');
  } catch {
    // Процесса уже нет — снимать нечего.
  }
}

interface OwnedRun {
  readonly bed: JournalBed;
  readonly child: ChildProcess;
  readonly paths: RunPaths;
  /** Процесс шага: живёт в своей группе и переживает убитый движок. */
  readonly stepPid: number;
}

/**
 * Запустить `burnex run` отдельным процессом и дождаться, пока его
 * единственный шаг начнёт исполняться. Шаг пишет свой pid в файл и ждёт:
 * прогон остаётся `running`, пока его не остановят. `stubborn` — шаг не
 * слушает `SIGTERM`, так что отмена прогона не заканчивается сама.
 */
async function startOwnedRun(t: TestContext, options: { readonly stubborn?: boolean } = {}): Promise<OwnedRun> {
  const bed = makeJournalBed();
  const pidFile = join(bed.projectRoot, 'step.pid');
  const script = [
    options.stubborn === true ? "process.on('SIGTERM', () => {});" : '',
    `require('node:fs').writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));`,
    'setTimeout(() => {}, 120000);',
  ].join(' ');
  writeFileSync(
    join(bed.projectRoot, 'burnex.yml'),
    [
      'version: 1',
      'kind: pipeline',
      'name: sleeper',
      'jobs:',
      '  hold:',
      '    steps:',
      '      - id: wait',
      `        run: ${JSON.stringify([process.execPath, '-e', script])}`,
      '        timeout: 5m',
      '',
    ].join('\n'),
  );

  const child = spawn(process.execPath, [CLI_BIN, 'run', 'burnex.yml', '--quiet'], {
    cwd: bed.projectRoot,
    env: { ...testBaseEnv(), HOME: bed.home },
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  // Прогон, не доживший до шага, — отказ проверки с названной причиной, а не
  // молчаливое ожидание до истечения срока.
  let stderr = '';
  let ended: string | undefined;
  child.stderr.on('data', (chunk: Buffer) => (stderr += chunk.toString('utf8')));
  child.once('exit', (code, signal) => (ended = `код ${String(code)}, сигнал ${String(signal)}`));
  const started = (): boolean => {
    if (existsSync(pidFile) && readFileSync(pidFile, 'utf8') !== '') return true;
    if (ended !== undefined) throw new Error(`прогон завершился до своего шага (${ended}): ${stderr}`);
    return false;
  };
  t.after(() => {
    if (child.pid !== undefined) killQuietly(child.pid);
    if (existsSync(pidFile)) killQuietly(Number(readFileSync(pidFile, 'utf8')));
  });

  await waitFor(started, 'шаг прогона начал исполняться');
  const [runId] = listRuns(bed.runsRoot, bed.projectRoot);
  assert.ok(runId !== undefined, 'прогон обязан появиться в корне прогонов');
  const paths = runPaths(bed.runsRoot, projectKey(bed.projectRoot), runId);
  await waitFor(() => {
    try {
      return readStatus(paths).jobs.some((job) => job.status === 'running');
    } catch {
      return false;
    }
  }, 'состояние прогона называет идущую работу');
  return { bed, child, paths, stepPid: Number(readFileSync(pidFile, 'utf8')) };
}

async function sigkill(run: OwnedRun): Promise<void> {
  const gone = exited(run.child);
  run.child.kill('SIGKILL');
  await gone;
  killQuietly(run.stepPid);
}

describe('run-liveness: запись о владельце прогона', () => {
  it('манифест идущего прогона называет pid и отметку запуска процесса-владельца', async (t) => {
    const run = await startOwnedRun(t);

    const manifest = readManifest(run.paths);
    assert.equal(manifest.pid, run.child.pid);
    if (process.platform !== 'win32') {
      // Отметку процесс прогона называет сам; чужая (этого теста) с ней не совпадает.
      assert.match(manifest.process_start ?? '', /^(ticks|at):\d+$/);
      assert.notEqual(manifest.process_start, ownProcessStart());
    }
    assert.equal(runLiveness(run.paths), 'alive');
    assert.equal(isRunAlive(run.paths), true);
  });

  it('pid, доставшийся постороннему процессу, владельцем не считается', { skip: process.platform === 'win32' }, () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const startedAt = new Date().toISOString();
    // Процесс теста жив, но отметка запуска в манифесте — не его: так выглядит
    // прогон, чей pid ОС отдала другому процессу.
    const reused = seedRun(runsRoot, projectRoot, {
      runId: 'reused',
      status: 'running',
      manifest: {
        started_at: startedAt,
        pid: process.pid,
        process_start: process.platform === 'linux' ? 'ticks:1' : 'at:1',
      },
    });
    const own = seedRun(runsRoot, projectRoot, {
      runId: 'own',
      status: 'running',
      manifest: {
        started_at: startedAt,
        pid: process.pid,
        process_start: ownProcessStart() as string,
      },
    });

    assert.equal(runLiveness(reused.paths), 'dead');
    assert.equal(runLiveness(own.paths), 'alive');
  });

  it('манифест прежней формы: pid без отметки судится по одному pid, без pid — владелец неизвестен', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const startedAt = new Date().toISOString();
    const withPid = seedRun(runsRoot, projectRoot, {
      runId: 'with-pid',
      status: 'running',
      manifest: { started_at: startedAt, pid: process.pid },
    });
    const noPid = seedRun(runsRoot, projectRoot, {
      runId: 'no-pid',
      status: 'running',
      manifest: { started_at: startedAt },
    });
    const beforeBoot = seedRun(runsRoot, projectRoot, {
      runId: 'before-boot',
      status: 'running',
      manifest: { started_at: '2001-01-01T00:00:00.000Z' },
    });

    assert.equal(runLiveness(withPid.paths), 'alive');
    assert.equal(runLiveness(noPid.paths), 'unknown');
    assert.equal(isRunAlive(noPid.paths), false);
    // Смерть владельца не доказана — сверка прогон не трогает.
    assert.equal(reconcileRun(noPid.paths), false);
    assert.equal(readStatus(noPid.paths).status, 'running');

    // Прогон, начатый до загрузки машины, мёртв заведомо: запись обрыва
    // обходится без pid, которого манифест не нёс.
    assert.equal(runLiveness(beforeBoot.paths), 'dead');
    assert.equal(reconcileRun(beforeBoot.paths), true);
    assert.equal(readStatus(beforeBoot.paths).status, 'failed');
    const interrupted = readEvents(beforeBoot.paths).find((event) => event.kind === 'run.interrupted');
    assert.ok(interrupted !== undefined && interrupted.kind === 'run.interrupted');
    assert.equal(interrupted.pid, undefined);
  });
});

describe('run-liveness: живой прогон под защитой', () => {
  it('gc не убирает идущий прогон, resume отказывается его возобновлять', async (t) => {
    const run = await startOwnedRun(t);
    const { bed, paths } = run;

    const gc = capture();
    const gcCode = withHome(bed.home, () => runGcCommand(args('gc', { 'older-than': '0s' }), gc.write, bed.projectRoot));
    assert.equal(gcCode, 0);
    assert.match(gc.lines.join('\n'), /пропущен: .+ — прогон ещё идёт/);
    assert.match(gc.lines.join('\n'), /прогонов 0, пропущено идущих: 1/);
    assert.ok(existsSync(paths.jobs), 'каталог работ идущего прогона обязан остаться');
    assert.ok(existsSync(paths.events));

    const report = capture();
    withHome(bed.home, () => runGcCommand(args('gc'), report.write, bed.projectRoot));
    assert.match(report.lines.join('\n'), /идёт — уборке не подлежит/);

    const resume = capture();
    const resumeCode = await withHome(bed.home, () =>
      runResumeCommand(args('resume', {}, [paths.runId]), resume.write, bed.projectRoot),
    );
    assert.notEqual(resumeCode, 0);
    assert.match(resume.lines.join('\n'), new RegExp(`ещё исполняется \\(процесс ${run.child.pid}\\)`));
    assert.equal(listRuns(bed.runsRoot, bed.projectRoot).length, 1, 'нового прогона отказ не заводит');
    assert.equal(readStatus(paths).status, 'running');
  });
});

describe('run-liveness: прогон убитого процесса получает исход', () => {
  it('status называет прогон оборванным и записывает это в журнал', async (t) => {
    const run = await startOwnedRun(t);
    const { bed, paths } = run;
    const pid = run.child.pid as number;
    await sigkill(run);

    assert.equal(readStatus(paths).status, 'running', 'убитый процесс записать исход не мог');
    assert.equal(runLiveness(paths), 'dead');

    const out = capture();
    const code = withHome(bed.home, () => runStatusCommand(args('status', { run: paths.runId }), out.write, bed.projectRoot));
    const text = out.lines.join('\n');
    assert.match(text, /sleeper {2}оборван/);
    assert.doesNotMatch(text, /идёт/);
    assert.match(text, new RegExp(`hold +отказ +.*pid ${pid}, процесс исчез`));
    assert.match(text, /продолжить: burnex resume .+ --from hold/);
    assert.equal(code, 1);

    const status = readStatus(paths);
    assert.equal(status.status, 'failed');
    assert.ok(status.interrupted_at !== undefined);
    assert.equal(status.jobs[0]?.status, 'failed');
    const manifest = readManifest(paths);
    assert.equal(manifest.status, 'failed');
    assert.ok(manifest.finished_at !== undefined);
    // Концом прогона назван последний след его жизни, а не момент сверки.
    assert.ok(Date.parse(manifest.finished_at) <= Date.parse(status.interrupted_at));
    const events = readEvents(paths);
    assert.deepEqual(
      events.filter((event) => event.kind === 'run.interrupted').map((event) => (event.kind === 'run.interrupted' ? event.pid : 0)),
      [pid],
    );
    assert.equal(events.at(-1)?.kind, 'run.finished');
    assert.equal(runLiveness(paths), 'none');

    // Повторный взгляд журнал не меняет.
    withHome(bed.home, () => runStatusCommand(args('status', { run: paths.runId }), capture().write, bed.projectRoot));
    assert.equal(readEvents(paths).length, events.length);
  });

  it('конец прогона, убитого посреди молчащего шага, — последняя отметка жизни, а не начало шага', async (t) => {
    const run = await startOwnedRun(t);
    const { paths } = run;
    const lastEvent = Date.parse(readEvents(paths).at(-1)?.ts ?? '');
    // Шаг молчит: событий больше нет, а процесс прогона отмечает жизнь
    // временем изменения состояния.
    const heartbeat = await waitForValue(() => {
      const mtime = statSync(paths.status).mtimeMs;
      return mtime > lastEvent + 1_000 ? mtime : undefined;
    }, 'процесс прогона отметил жизнь после последнего события');
    await sigkill(run);

    assert.equal(reconcileRun(paths), true);
    const finished = Date.parse(readManifest(paths).finished_at ?? '');
    assert.ok(finished >= Math.floor(heartbeat), `конец ${finished} раньше отметки ${heartbeat}`);
    assert.ok(finished > lastEvent + 1_000, 'конец не обрывается на последнем событии');
  });

  it('обзор витрины показывает оборванный прогон отказом с признаком обрыва, а не идущим', async (t) => {
    const run = await startOwnedRun(t);
    const { bed, paths } = run;
    const watcher = createWatcher({ runsRoot: bed.runsRoot, home: bed.home, intervalMs: 60_000, log: () => {} });
    t.after(() => watcher.dispose());

    const alive = watcher.current().projects[0]?.runs[0];
    assert.equal(alive?.running, true);
    assert.equal(alive?.abandoned, false);

    await sigkill(run);
    // Смерть процесса ни одного файла не трогает: заметить её обязан сам такт.
    watcher.poll();

    const dead = watcher.current().projects[0]?.runs[0];
    assert.equal(dead?.status, 'failed');
    assert.equal(dead?.running, false);
    assert.equal(dead?.interrupted, true);
    assert.equal(readStatus(paths).status, 'failed');

    // Отбор «оборванные» по-прежнему находит прогон, уже получивший запись обрыва.
    const { selected } = selectCandidates(bed.runsRoot, { abandoned: true });
    assert.deepEqual(selected.map((item) => item.runId), [paths.runId]);
  });

  it('обзор, собранный без наблюдателя, сверяет прогон сам', async (t) => {
    const run = await startOwnedRun(t);
    await sigkill(run);

    const row = buildOverview(run.bed.runsRoot).projects[0]?.runs[0];
    assert.equal(row?.status, 'failed');
    assert.equal(row?.interrupted, true);
    assert.equal(row?.abandoned, false);
  });

  it('gc записывает обрыв и убирает прогон, resume строит план по оборванному', async (t) => {
    const run = await startOwnedRun(t);
    const { bed, paths } = run;
    await sigkill(run);

    const plan = capture();
    const planCode = await withHome(bed.home, () =>
      runResumeCommand(args('resume', { 'dry-run': true }, [paths.runId]), plan.write, bed.projectRoot),
    );
    assert.equal(planCode, 0);
    assert.equal(readStatus(paths).status, 'failed', 'resume обязан свериться раньше плана');

    const gc = capture();
    withHome(bed.home, () => runGcCommand(args('gc', { 'older-than': '0s' }), gc.write, bed.projectRoot));
    assert.match(gc.lines.join('\n'), /удалён: /);
    assert.ok(!existsSync(paths.jobs));
    assert.equal(readStatus(paths).interrupted_at !== undefined, true);
  });
});

describe('run-liveness: процесс прогона записывает исход сам, пока может', () => {
  it('первый SIGTERM отменяет прогон, и он заканчивается исходом canceled', async (t) => {
    const run = await startOwnedRun(t);
    const gone = exited(run.child);
    run.child.kill('SIGTERM');
    const exit = await gone;

    assert.equal(exit.code, 130);
    const status = readStatus(run.paths);
    assert.equal(status.status, 'canceled');
    assert.equal(status.interrupted_at, undefined);
  });

  it('SIGHUP отменяет прогон так же, а не убивает процесс молча', async (t) => {
    const run = await startOwnedRun(t);
    const gone = exited(run.child);
    run.child.kill('SIGHUP');
    const exit = await gone;

    assert.equal(exit.code, 130);
    assert.equal(readStatus(run.paths).status, 'canceled');
  });

  it('повторный сигнал не ждёт отмены: журналу записан обрыв с названным сигналом', async (t) => {
    const run = await startOwnedRun(t, { stubborn: true });
    const gone = exited(run.child);
    run.child.kill('SIGTERM');
    // Шаг `SIGTERM` не слушает, и отмена сама не заканчивается: прогон обязан
    // оставаться идущим, пока не придёт второй сигнал.
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.equal(readStatus(run.paths).status, 'running');
    run.child.kill('SIGTERM');
    const exit = await gone;
    killQuietly(run.stepPid);

    assert.equal(exit.code, 143);
    const status = readStatus(run.paths);
    assert.equal(status.status, 'failed');
    assert.ok(status.interrupted_at !== undefined);
    const interrupted = readEvents(run.paths).find((event) => event.kind === 'run.interrupted');
    assert.ok(interrupted !== undefined && interrupted.kind === 'run.interrupted');
    assert.equal(interrupted.signal, 'SIGTERM');
    assert.equal(interrupted.pid, run.child.pid);
  });

  it('повторный сигнал добивает группу шага, не дождавшегося отмены: шаг не переживает движок', async (t) => {
    const run = await startOwnedRun(t, { stubborn: true });
    const gone = exited(run.child);
    // Сигналы разных видов: два одинаковых, посланных подряд, ядро вправе
    // слить в один, и тогда второго сигнала не было бы вовсе.
    run.child.kill('SIGINT');
    run.child.kill('SIGTERM');
    const exit = await gone;
    assert.ok(exit.code === 130 || exit.code === 143, `движок вышел по повторному сигналу, а не дождался отмены: ${String(exit.code)}`);

    const alive = (): boolean => {
      try {
        process.kill(run.stepPid, 0);
        return true;
      } catch {
        return false;
      }
    };
    await waitFor(() => !alive(), 'процесс шага снят вместе с движком', 10_000);
  });

  it('неперехваченное исключение в процессе прогона записывает обрыв на выходе', async (t) => {
    const project = makeProject({
      'burnex.yml': [
        'version: 1',
        'kind: pipeline',
        'name: doomed',
        'jobs:',
        '  hold:',
        '    steps:',
        '      - id: wait',
        `        run: ${JSON.stringify([process.execPath, '-e', 'setTimeout(() => {}, 120000)'])}`,
        '',
      ].join('\n'),
    });
    const runsRoot = tempDir('runs-');
    const module = (relative: string): string => pathToFileURL(join(PACKAGE_ROOT, 'dist', 'src', relative)).href;
    const script = join(project.root, 'crash.mjs');
    writeFileSync(
      script,
      [
        `import { expandPipeline } from ${JSON.stringify(module('parts/pipeline/document/expand.js'))};`,
        `import { resolveConfig } from ${JSON.stringify(module('parts/pipeline/config/resolve.js'))};`,
        `import { runPipeline } from ${JSON.stringify(module('parts/pipeline/run/runner.js'))};`,
        `const root = ${JSON.stringify(project.root)};`,
        `const home = ${JSON.stringify(project.home)};`,
        "const { config } = resolveConfig({ cwd: root, home, globalPath: home + '/.burnex/config.yml', projectPath: root + '/.burnex/config.yml' });",
        'void runPipeline({',
        "  expanded: expandPipeline({ pipelinePath: root + '/burnex.yml', config }),",
        `  config: { ...config, runs: { ...config.runs, root: ${JSON.stringify(runsRoot)} } },`,
        '  projectRoot: root,',
        '  cwd: root,',
        "  onEvent: (event) => { if (event.kind === 'step.started') setTimeout(() => { throw new Error('движок упал'); }, 50); },",
        '});',
        '',
      ].join('\n'),
    );

    const child = spawn(process.execPath, [script], { cwd: project.root, env: testBaseEnv(), stdio: 'ignore' });
    t.after(() => {
      if (child.pid !== undefined) killQuietly(child.pid);
    });
    const exit = await exited(child);
    assert.equal(exit.code, 1);

    const [runId] = listRuns(runsRoot, project.root);
    assert.ok(runId !== undefined);
    const paths = runPaths(runsRoot, projectKey(project.root), runId);
    const status = readStatus(paths);
    assert.equal(status.status, 'failed');
    assert.ok(status.interrupted_at !== undefined);
    const interrupted = readEvents(paths).find((event) => event.kind === 'run.interrupted');
    assert.ok(interrupted !== undefined && interrupted.kind === 'run.interrupted');
    assert.equal(interrupted.exit_code, 1);
    assert.equal(interrupted.pid, child.pid);
  });

  it('исключение движка вне работы завершает прогон отказом с названной причиной', async () => {
    const project = makeProject({
      'burnex.yml': [
        'version: 1',
        'kind: pipeline',
        'name: broken',
        'jobs:',
        '  build:',
        '    steps:',
        '      - id: compile',
        '        run: [echo, ok]',
        '',
      ].join('\n'),
    });
    const runsRoot = tempDir('runs-');

    await assert.rejects(
      runPipeline({
        expanded: expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config }),
        config: { ...project.config, runs: { ...project.config.runs, root: runsRoot } },
        projectRoot: project.root,
        cwd: project.root,
        engineLocator: () => {
          throw new Error('движок не найден');
        },
      }),
      /движок не найден/,
    );

    const [runId] = listRuns(runsRoot, project.root);
    assert.ok(runId !== undefined, 'каталог прогона к моменту отказа уже заведён');
    const paths = runPaths(runsRoot, projectKey(project.root), runId);
    const status = readStatus(paths);
    assert.equal(status.status, 'failed');
    assert.equal(status.error, 'движок не найден');
    assert.equal(status.interrupted_at, undefined);
    const manifest = readManifest(paths);
    assert.equal(manifest.status, 'failed');
    assert.ok(manifest.finished_at !== undefined);
    const kinds = readEvents(paths).map((event) => event.kind);
    assert.deepEqual(kinds.slice(-2), ['run.errored', 'run.finished']);
    // Процесс теста жив, а прогон уже не идёт: живым он не считается.
    assert.equal(runLiveness(paths), 'none');
  });
});

/** Есть ли в группе процессов хоть один процесс. */
function groupAlive(pid: number): boolean {
  try {
    process.kill(-pid, 0);
    return true;
  } catch {
    return false;
  }
}

function killGroupQuietly(pid: number): void {
  try {
    process.kill(-pid, 'SIGKILL');
  } catch {
    // Группы уже нет.
  }
}

describe('run-liveness: сервисы убитого прогона', { skip: process.platform === 'win32' }, () => {
  it('status снимает сервис, переживший убитый runner, и называет его', async (t) => {
    const bed = makeJournalBed();
    const pidFile = join(bed.projectRoot, 'step.pid');
    const server =
      "require('node:http').createServer((q, r) => r.end('ok')).listen(Number(process.env.PORT), '127.0.0.1', () => console.log('listening'))";
    const step = `require('node:fs').writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setTimeout(() => {}, 120000);`;
    writeFileSync(
      join(bed.projectRoot, 'burnex.yml'),
      [
        'version: 1',
        'kind: pipeline',
        'name: preview',
        'jobs:',
        '  hold:',
        '    services:',
        '      web:',
        `        run: ${JSON.stringify([process.execPath, '-e', server])}`,
        '        port: auto',
        '        env: { PORT: "${service.port}" }',
        '        ready: { log: listening }',
        '    steps:',
        '      - id: wait',
        `        run: ${JSON.stringify([process.execPath, '-e', step])}`,
        '        timeout: 5m',
        '',
      ].join('\n'),
    );
    const child = spawn(process.execPath, [CLI_BIN, 'run', 'burnex.yml', '--quiet'], {
      cwd: bed.projectRoot,
      env: { ...testBaseEnv(), HOME: bed.home },
      stdio: 'ignore',
    });
    const owned: { service?: number } = {};
    t.after(() => {
      if (child.pid !== undefined) killQuietly(child.pid);
      if (existsSync(pidFile)) killQuietly(Number(readFileSync(pidFile, 'utf8')));
      if (owned.service !== undefined) killGroupQuietly(owned.service);
    });

    await waitFor(() => existsSync(pidFile) && readFileSync(pidFile, 'utf8') !== '', 'шаг прогона начал исполняться');
    const [runId] = listRuns(bed.runsRoot, bed.projectRoot);
    assert.ok(runId !== undefined);
    const paths = runPaths(bed.runsRoot, projectKey(bed.projectRoot), runId);
    const started = readEvents(paths).find((event) => event.kind === 'service.started');
    assert.ok(started?.kind === 'service.started' && started.pid !== undefined, 'service.started с pid');
    assert.ok(started.process_start !== undefined, 'service.started несёт отметку запуска');
    const servicePid = started.pid;
    owned.service = servicePid;

    const gone = exited(child);
    child.kill('SIGKILL');
    await gone;
    killQuietly(Number(readFileSync(pidFile, 'utf8')));
    assert.equal(groupAlive(servicePid), true, 'убитый runner сервис снять не успел');

    const out = capture();
    const notices = capture();
    const code = withHome(bed.home, () =>
      runStatusCommand(args('status', { run: paths.runId }), out.write, bed.projectRoot, undefined, notices.write),
    );
    assert.equal(code, 1);
    assert.deepEqual(notices.lines, [`остановлен осиротевший сервис web (pid ${servicePid})`]);
    await settleOrphanServices();
    await waitForValue(() => !groupAlive(servicePid), 'группа сервиса снята');
    const exitedEvent = readEvents(paths).find((event) => event.kind === 'service.exited');
    assert.ok(exitedEvent?.kind === 'service.exited');
    assert.equal(exitedEvent.expected, true);
    assert.match(exitedEvent.detail ?? '', /осиротевший сервис web/);

    // Повторная сверка сервис уже не ищет.
    const again = capture();
    withHome(bed.home, () => runStatusCommand(args('status', { run: paths.runId }), capture().write, bed.projectRoot, undefined, again.write));
    assert.deepEqual(again.lines, []);
  });

  it('pid сервиса с чужой отметкой запуска или без отметки не получает сигнала', async (t) => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const sleepers = [0, 1, 2].map(() => spawn('sleep', ['300'], { detached: true, stdio: 'ignore' }));
    t.after(() => {
      for (const sleeper of sleepers) if (sleeper.pid !== undefined) killGroupQuietly(sleeper.pid);
    });
    const [foreign, unmarked, own] = sleepers.map((sleeper) => sleeper.pid as number) as [number, number, number];
    // Владелец мёртв: pid процесса теста с чужой отметкой запуска.
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'running',
      manifest: { started_at: new Date().toISOString(), pid: process.pid, process_start: process.platform === 'linux' ? 'ticks:1' : 'at:1' },
    });
    const log = 'jobs/a/services/x';
    journal.event({ kind: 'service.started', job: 'a', service: 'foreign', pid: foreign, process_start: process.platform === 'linux' ? 'ticks:1' : 'at:1', log });
    journal.event({ kind: 'service.started', job: 'a', service: 'unmarked', pid: unmarked, log });
    journal.event({ kind: 'service.started', job: 'a', service: 'own', pid: own, process_start: childProcessStart(own) as string, log });

    const notices: string[] = [];
    reconcileRun(journal.paths, Date.now(), (line) => notices.push(line));
    await settleOrphanServices();

    assert.deepEqual(notices, [`остановлен осиротевший сервис own (pid ${own})`]);
    await waitForValue(() => !groupAlive(own), 'группа своего сервиса снята');
    assert.equal(groupAlive(foreign), true, 'посторонний процесс с тем же pid не тронут');
    assert.equal(groupAlive(unmarked), true, 'сервис без отметки запуска не тронут');
    const closed = readEvents(journal.paths)
      .filter((event) => event.kind === 'service.exited')
      .map((event) => (event.kind === 'service.exited' ? event.service : ''));
    assert.deepEqual(closed.sort(), ['foreign', 'own']);
  });
});

describe('run-liveness: прогон, оборванный посреди ожидания решения', () => {
  it('decide объясняет обрыв и зовёт resume; resume открывает тот же гейт с материалами и историей', async (t) => {
    const bed = makeJournalBed();
    writeFileSync(
      join(bed.projectRoot, 'burnex.yml'),
      [
        'version: 1',
        'kind: pipeline',
        'name: design',
        'jobs:',
        '  design:',
        '    until: { max_iterations: 5, check: [{ cmd: "test -f approved" }] }',
        '    steps:',
        '      - id: draft',
        '        run: [sh, -c, "echo draft >> draft.txt"]',
        '      - id: look',
        '        decision:',
        '          prompt: Принять черновик?',
        '          show: [{ file: draft.txt }]',
        '          outcomes:',
        '            again: continue',
        '            stop: { effect: reject }',
        '',
      ].join('\n'),
    );
    const child = spawn(process.execPath, [CLI_BIN, 'run', 'burnex.yml', '--quiet'], {
      cwd: bed.projectRoot,
      env: { ...testBaseEnv(), HOME: bed.home },
      stdio: 'ignore',
    });
    t.after(() => {
      if (child.pid !== undefined) killQuietly(child.pid);
    });
    const runId = await waitForValue(() => listRuns(bed.runsRoot, bed.projectRoot)[0], 'прогон заведён');
    const paths = runPaths(bed.runsRoot, projectKey(bed.projectRoot), runId);
    const awaitingOf = (target: RunPaths) => {
      try {
        return readStatus(target).awaiting?.[0];
      } catch {
        return undefined;
      }
    };

    // Первый круг: человек просит доработать; второй круг ждёт с историей.
    const first = await waitForValue(() => awaitingOf(paths), 'первый круг ждёт решения');
    writeDecisionRecord(paths, first.wait_id, { outcome: 'again', reason: 'мало деталей' });
    const second = await waitForValue(() => {
      const entry = awaitingOf(paths);
      return entry !== undefined && entry.wait_id !== first.wait_id ? entry : undefined;
    }, 'второй круг ждёт решения');
    assert.equal(second.history?.length, 1);

    const gone = exited(child);
    child.kill('SIGKILL');
    await gone;
    const short = shortRunId(runId);

    const status = capture();
    const statusCode = withHome(bed.home, () => runStatusCommand(args('status', { run: runId }), status.write, bed.projectRoot));
    assert.equal(statusCode, 1);
    const statusText = status.lines.join('\n');
    assert.match(statusText, /ждал решения на шаге look/);
    assert.match(statusText, new RegExp(`продолжить: burnex resume ${short}$`, 'm'), statusText);

    const decided = capture();
    const decideCode = await withHome(bed.home, () => runDecideCommand(args('decide', {}, [runId, 'again']), decided.write, bed.projectRoot));
    assert.equal(decideCode, 1);
    const decideText = decided.lines.join('\n');
    assert.match(decideText, new RegExp(`Прогон ${short} оборван, пока ждал решения на шаге design/look`));
    assert.match(decideText, new RegExp(`burnex resume ${short} — гейт откроется заново`));

    const resumed = capture();
    const resuming = withHome(bed.home, () => runResumeCommand(args('resume', {}, [runId]), resumed.write, bed.projectRoot));
    const next = await waitForValue(() => {
      const id = listRuns(bed.runsRoot, bed.projectRoot).find((candidate) => candidate !== runId);
      if (id === undefined) return undefined;
      const target = runPaths(bed.runsRoot, projectKey(bed.projectRoot), id);
      const entry = awaitingOf(target);
      return entry === undefined ? undefined : { target, entry };
    }, 'возобновлённый прогон открыл гейт');
    // Отказ на гейте завершает возобновлённый прогон и тогда, когда проверка
    // ниже не прошла: иначе тест ждал бы его вечно.
    try {
      assert.equal(next.entry.job, 'design');
      assert.equal(next.entry.step, 'look');
      assert.equal(next.entry.evidence?.[0]?.kind, 'file', 'материалы гейта на месте');
      assert.deepEqual(
        next.entry.history?.map((round) => [round.outcome, round.reason]),
        [['again', 'мало деталей']],
        'история кругов пережила обрыв и возобновление',
      );
    } finally {
      writeDecisionRecord(next.target, next.entry.wait_id, { outcome: 'stop', reason: 'конец проверки' });
    }
    assert.equal(await resuming, 130, 'отказ на гейте отменяет прогон');
  });
});

describe('run-liveness: burnex cancel останавливает прогон из другого терминала', { skip: process.platform === 'win32' }, () => {
  function alive(pid: number): boolean {
    try {
      process.kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  }

  it('идущий прогон с сервисом: шаги и сервис сняты, исход canceled, код 0', async (t) => {
    const bed = makeJournalBed();
    const servicePidFile = join(bed.projectRoot, 'service.pid');
    const stepPidFile = join(bed.projectRoot, 'step.pid');
    const server = [
      `require('node:fs').writeFileSync(${JSON.stringify(servicePidFile)}, String(process.pid));`,
      "require('node:http').createServer((q, r) => r.end('ok')).listen(Number(process.env.PORT), '127.0.0.1');",
    ].join(' ');
    const step = `require('node:fs').writeFileSync(${JSON.stringify(stepPidFile)}, String(process.pid)); setTimeout(() => {}, 120000);`;
    writeFileSync(
      join(bed.projectRoot, 'burnex.yml'),
      [
        'version: 1',
        'kind: pipeline',
        'name: cancel-me',
        'jobs:',
        '  hold:',
        '    services:',
        '      web:',
        `        run: ${JSON.stringify([process.execPath, '-e', server])}`,
        '        port: auto',
        '        env: { PORT: "${service.port}" }',
        '        ready: { http: "${service.url}/", timeout: 60s }',
        '    steps:',
        '      - id: wait',
        `        run: ${JSON.stringify([process.execPath, '-e', step])}`,
        '        timeout: 5m',
        '',
      ].join('\n'),
    );
    const child = spawn(process.execPath, [CLI_BIN, 'run', 'burnex.yml', '--quiet'], {
      cwd: bed.projectRoot,
      env: { ...testBaseEnv(), HOME: bed.home },
      stdio: 'ignore',
    });
    t.after(() => {
      if (child.pid !== undefined) killQuietly(child.pid);
      for (const file of [servicePidFile, stepPidFile]) if (existsSync(file)) killQuietly(Number(readFileSync(file, 'utf8')));
    });
    await waitFor(() => existsSync(stepPidFile) && readFileSync(stepPidFile, 'utf8') !== '', 'шаг прогона начал исполняться');
    const stepPid = Number(readFileSync(stepPidFile, 'utf8'));
    const servicePid = Number(readFileSync(servicePidFile, 'utf8'));
    const [runId] = listRuns(bed.runsRoot, bed.projectRoot);
    const paths = runPaths(bed.runsRoot, projectKey(bed.projectRoot), runId as string);

    const gone = exited(child);
    const out = capture();
    const code = await withHome(bed.home, () =>
      runCancelCommand(args('cancel', {}, [shortRunId(runId as string)]), out.write, bed.projectRoot),
    );
    assert.equal(code, 0, out.lines.join('\n'));
    assert.match(out.lines.join('\n'), /canceled — шаги и сервисы остановлены/);
    assert.equal((await gone).code, 130);

    const status = readStatus(paths);
    assert.equal(status.status, 'canceled');
    assert.equal(status.interrupted_at, undefined);
    await waitFor(() => !alive(stepPid), 'процесс шага снят');
    await waitFor(() => !alive(servicePid), 'сервис снят');
    assert.ok(readEvents(paths).some((event) => event.kind === 'service.exited'));
  });

  it('прогон, ждущий решения, отменяется так же; --json называет итог', async (t) => {
    const bed = makeJournalBed();
    writeFileSync(
      join(bed.projectRoot, 'burnex.yml'),
      [
        'version: 1',
        'kind: pipeline',
        'name: gate',
        'jobs:',
        '  review:',
        '    steps:',
        '      - id: look',
        '        decision:',
        '          prompt: Принять?',
        '          outcomes:',
        '            ship: continue',
        '',
      ].join('\n'),
    );
    const child = spawn(process.execPath, [CLI_BIN, 'run', 'burnex.yml', '--quiet'], {
      cwd: bed.projectRoot,
      env: { ...testBaseEnv(), HOME: bed.home },
      stdio: 'ignore',
    });
    t.after(() => {
      if (child.pid !== undefined) killQuietly(child.pid);
    });
    const runId = await waitForValue(() => listRuns(bed.runsRoot, bed.projectRoot)[0], 'прогон заведён');
    const paths = runPaths(bed.runsRoot, projectKey(bed.projectRoot), runId);
    await waitForValue(() => {
      try {
        return readStatus(paths).awaiting?.[0];
      } catch {
        return undefined;
      }
    }, 'прогон ждёт решения');

    const out = capture();
    const code = await withHome(bed.home, () => runCancelCommand(args('cancel', { json: true }, ['latest']), out.write, bed.projectRoot));
    assert.equal(code, 0);
    const report = JSON.parse(out.lines.join('\n')) as { result: string; status: string; pid: number };
    assert.equal(report.result, 'canceled');
    assert.equal(report.status, 'canceled');
    assert.equal(report.pid, child.pid);
    assert.equal(readStatus(paths).awaiting, undefined, 'отменённый прогон ничего не ждёт');
  });

  it('закончившийся прогон: отменять нечего, код 1; маршрут демона отвечает 409 по-английски', async (t) => {
    const bed = makeJournalBed();
    seedRun(bed.runsRoot, bed.projectRoot, { runId: 'done', status: 'success' });
    const out = capture();
    const code = await withHome(bed.home, () => runCancelCommand(args('cancel', {}, ['done']), out.write, bed.projectRoot));
    assert.equal(code, 1);
    assert.match(out.lines.join('\n'), /уже закончен \(success\) — отменять нечего/);

    const server = await createUiServer({ runsRoot: bed.runsRoot, port: 0 });
    t.after(() => server.close());
    const key = projectKey(bed.projectRoot);
    const answer = await postCancel(server, { run: `${key}/done` });
    assert.equal(answer.code, 409);
    assert.equal(answer.json.error, 'The run has already finished (success)');
    assert.equal((await postCancel(server, { run: `${key}/nope` })).code, 404);
    assert.equal((await postCancel(server, { nope: true })).code, 400);
  });

  it('владелец без отметки запуска сигнала не получает: сигнал мог бы достаться постороннему', async (t) => {
    const bed = makeJournalBed();
    // Владелец — процесс самого теста, записанный без `process_start`, как у
    // манифеста прежней формы: сигнал по одному pid попал бы в тест.
    seedRun(bed.runsRoot, bed.projectRoot, { runId: 'legacy', status: 'running' });
    const out = capture();
    const code = await withHome(bed.home, () => runCancelCommand(args('cancel', {}, ['legacy']), out.write, bed.projectRoot));
    assert.equal(code, 2);
    assert.match(out.lines.join('\n'), /владелец не подтверждён/);

    const server = await createUiServer({ runsRoot: bed.runsRoot, port: 0 });
    t.after(() => server.close());
    const answer = await postCancel(server, { run: `${projectKey(bed.projectRoot)}/legacy` });
    assert.equal(answer.code, 409);
    assert.match(String(answer.json.error), /cannot be verified/);
  });

  it('на Windows отмена снаружи честно не поддерживается: сигнал не посылается', async () => {
    const bed = makeJournalBed();
    const journal = seedRun(bed.runsRoot, bed.projectRoot, {
      runId: 'win',
      status: 'running',
      manifest: { started_at: new Date().toISOString(), pid: process.pid, process_start: ownProcessStart() as string },
    });
    const sent: string[] = [];
    const result = await cancelRun(journal.paths, { platform: 'win32', kill: (_pid, signal) => sent.push(signal) });
    assert.deepEqual(result, { kind: 'unsupported', pid: process.pid });
    assert.deepEqual(sent, [], 'Node на Windows не доставил бы SIGINT, а убил бы процесс');
    assert.equal(cancelExitCode(result), 2);
    assert.equal(readStatus(journal.paths).status, 'running', 'прогон не тронут');
  });

  it('маршрут демона останавливает живой прогон тем же кодом, что команда', async (t) => {
    const run = await startOwnedRun(t);
    const server = await createUiServer({ runsRoot: run.bed.runsRoot, port: 0 });
    t.after(() => server.close());
    const gone = exited(run.child);
    const answer = await postCancel(server, { run: `${projectKey(run.bed.projectRoot)}/${run.paths.runId}` });
    assert.equal(answer.code, 200, JSON.stringify(answer.json));
    assert.deepEqual(answer.json, { ok: true, result: 'canceled', status: 'canceled' });
    assert.equal((await gone).code, 130);
  });

  it('--force не ждёт упрямого шага: прогон записан оборванным', async (t) => {
    const run = await startOwnedRun(t, { stubborn: true });
    const gone = exited(run.child);
    const out = capture();
    const code = await withHome(run.bed.home, () =>
      runCancelCommand(args('cancel', { force: true }, [run.paths.runId]), out.write, run.bed.projectRoot),
    );
    await gone;
    assert.equal(code, 0, out.lines.join('\n'));
    const status = readStatus(run.paths);
    assert.equal(status.status, 'failed');
    assert.ok(status.interrupted_at !== undefined);
    await waitFor(() => !alive(run.stepPid), 'процесс шага снят вместе с движком', 30_000);
  });
});

function postCancel(server: UiServer, body: unknown): Promise<{ code: number; json: Record<string, unknown> }> {
  return new Promise((resolve, reject) => {
    const text = JSON.stringify(body);
    const req = request(
      {
        host: LOOPBACK,
        port: server.port,
        path: '/api/run/cancel',
        method: 'POST',
        headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text) },
      },
      (res) => {
        let received = '';
        res.setEncoding('utf8');
        res.on('data', (chunk: string) => (received += chunk));
        res.on('end', () => resolve({ code: res.statusCode ?? 0, json: JSON.parse(received) as Record<string, unknown> }));
      },
    );
    req.on('error', reject);
    req.end(text);
  });
}

describe('run-liveness: звено цепочки перезапуска слушает сигналы до конца команды', { skip: process.platform === 'win32' }, () => {
  it('burnex cancel на звене, ждущем решения, записывает canceled, а не убивает процесс', async (t) => {
    const bed = makeJournalBed();
    writeFileSync(
      join(bed.projectRoot, 'burnex.yml'),
      [
        'version: 1',
        'kind: pipeline',
        'name: chain',
        'jobs:',
        '  build:',
        '    steps:',
        '      - id: render',
        '        run: ["true"]',
        '      - id: look',
        '        decision:',
        '          prompt: Так?',
        '          outcomes:',
        '            approve: continue',
        '            rebuild: { effect: restart }',
        '',
      ].join('\n'),
    );
    const child = spawn(process.execPath, [CLI_BIN, 'run', 'burnex.yml', '--quiet'], {
      cwd: bed.projectRoot,
      env: { ...testBaseEnv(), HOME: bed.home },
      stdio: 'ignore',
    });
    t.after(() => {
      if (child.pid !== undefined) killQuietly(child.pid);
    });
    const awaitingOf = (target: RunPaths) => {
      try {
        return readStatus(target).awaiting?.[0];
      } catch {
        return undefined;
      }
    };
    const firstId = await waitForValue(() => listRuns(bed.runsRoot, bed.projectRoot)[0], 'прогон заведён');
    const first = runPaths(bed.runsRoot, projectKey(bed.projectRoot), firstId);
    const gate = await waitForValue(() => awaitingOf(first), 'первое звено ждёт решения');
    writeDecisionRecord(first, gate.wait_id, { outcome: 'rebuild', restart_from: 'build/render' });

    const second = await waitForValue(() => {
      const id = listRuns(bed.runsRoot, bed.projectRoot).find((candidate) => candidate !== firstId);
      if (id === undefined) return undefined;
      const target = runPaths(bed.runsRoot, projectKey(bed.projectRoot), id);
      return awaitingOf(target) === undefined ? undefined : target;
    }, 'второе звено ждёт решения');

    const gone = exited(child);
    const out = capture();
    const code = await withHome(bed.home, () => runCancelCommand(args('cancel', {}, ['latest']), out.write, bed.projectRoot));
    assert.equal(code, 0, out.lines.join('\n'));
    assert.equal((await gone).code, 130, 'процесс вышел кодом отмены, а не убит сигналом');
    assert.equal(readStatus(second).status, 'canceled');
    assert.equal(readStatus(second).interrupted_at, undefined);
  });
});
