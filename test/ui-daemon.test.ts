import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  clearRecord,
  daemonPaths,
  describeDaemon,
  isAddressInUse,
  isAlive,
  portBusyError,
  readRecord,
  runningDaemon,
  stopDaemon,
  writeRecord,
} from '../src/parts/ui/daemon/daemon.js';
import { currentDaemonKernel } from '../src/parts/ui/daemon/kernel.js';
import { BurnexError } from '../src/kernel/errors.js';
import { findPackageRoot } from '../src/kernel/packageRoot.js';
import { collectDoctorReport, systemDoctorHost } from '../src/parts/cli/commands/doctor.js';
import { testBaseEnv, waitFor } from './helpers.js';
import { tempDir } from './tmp.js';

function bed(): ReturnType<typeof daemonPaths> {
  const home = tempDir('daemon-');
  mkdirSync(join(home, '.burnex'), { recursive: true });
  return daemonPaths(home);
}

/** Заведомо свободный pid: такого процесса в системе быть не может. */
const DEAD_PID = 0x7ffffff0;

describe('ui-daemon: жизненный цикл', () => {
  it('записывает и читает сведения о демоне', () => {
    const paths = bed();
    writeRecord(paths, { pid: 4242, port: 7717, started_at: '2026-08-01T00:00:00.000Z' });

    const record = readRecord(paths);
    assert.equal(record?.pid, 4242);
    assert.equal(record?.port, 7717);
    assert.equal(readFileSync(paths.pidFile, 'utf8').includes('7717'), true);
  });

  it('новая запись хранит каталог, в котором поднят демон', () => {
    const paths = bed();
    writeRecord(paths, { pid: 4242, port: 7717, started_at: '2026-08-01T00:00:00.000Z', cwd: '/work/proj' });

    assert.equal(readRecord(paths)?.cwd, '/work/proj');
  });

  it('запись прежней версии без cwd читается, и демон по ней считается поднятым', () => {
    const paths = bed();
    writeFileSync(
      paths.pidFile,
      JSON.stringify({ pid: process.pid, port: 7717, started_at: '2026-08-01T00:00:00.000Z' }),
    );

    const running = runningDaemon(paths);
    assert.equal(running?.pid, process.pid);
    assert.equal(running?.cwd, undefined);
  });

  it('не принимает cwd не строкой', () => {
    const paths = bed();
    writeFileSync(paths.pidFile, JSON.stringify({ pid: process.pid, port: 7717, cwd: 42 }));

    assert.equal(readRecord(paths)?.cwd, undefined);
  });

  it('считает текущий процесс живым, а несуществующий — мёртвым', () => {
    assert.equal(isAlive(process.pid), true);
    assert.equal(isAlive(DEAD_PID), false);
  });

  // Сценарий: «Осиротевший pid-файл»
  it('стирает осиротевший pid-файл и не считает демон работающим', () => {
    const paths = bed();
    writeRecord(paths, { pid: DEAD_PID, port: 7717, started_at: '2026-08-01T00:00:00.000Z' });

    assert.equal(runningDaemon(paths), undefined);
    assert.equal(existsSync(paths.pidFile), false, 'осиротевший файл не должен требовать уборки руками');
  });

  // Сценарий: «Демон уже поднят»
  it('распознаёт живого демона по pid-файлу', () => {
    const paths = bed();
    writeRecord(paths, { pid: process.pid, port: 7717, started_at: '2026-08-01T00:00:00.000Z' });

    const running = runningDaemon(paths);
    assert.equal(running?.pid, process.pid);
    assert.deepEqual(describeDaemon(running!), [
      'витрина: http://127.0.0.1:7717',
      `процесс: ${process.pid}, запущен 2026-08-01T00:00:00.000Z`,
    ]);
  });

  it('не спотыкается о повреждённый или отсутствующий pid-файл', () => {
    const paths = bed();
    assert.equal(readRecord(paths), undefined);

    writeFileSync(paths.pidFile, 'не json');
    assert.equal(readRecord(paths), undefined);
    assert.equal(runningDaemon(paths), undefined);

    writeFileSync(paths.pidFile, '{"port": 7717}');
    assert.equal(readRecord(paths), undefined, 'запись без pid бессмысленна');
  });

  // Сценарий: «Останавливать нечего»
  it('остановка без запущенного демона сообщает об этом', () => {
    const paths = bed();
    assert.equal(stopDaemon(paths), 'not-running');

    writeRecord(paths, { pid: DEAD_PID, port: 7717, started_at: '' });
    assert.equal(stopDaemon(paths), 'not-running');
    assert.equal(existsSync(paths.pidFile), false);
  });

  // Сценарий: «Остановка работающего демона»
  it('останавливает живой процесс и стирает pid-файл', async () => {
    const paths = bed();
    const { spawn } = await import('node:child_process');
    // Процесс, который сам не завершится: его должен снять stopDaemon.
    const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], {
      stdio: 'ignore',
    });
    const exited = new Promise<void>((done) => child.once('exit', () => done()));

    writeRecord(paths, { pid: child.pid!, port: 7717, started_at: '' });
    assert.equal(stopDaemon(paths), 'stopped');

    await exited;
    assert.equal(existsSync(paths.pidFile), false);
  });

  it('очистка записи безопасна, когда файла нет', () => {
    const paths = bed();
    clearRecord(paths);
    clearRecord(paths);
    assert.equal(existsSync(paths.pidFile), false);
  });

  // Сценарий: «Порт занят посторонним процессом»
  it('опознаёт занятый порт и объясняет, что делать', () => {
    assert.equal(isAddressInUse(Object.assign(new Error('busy'), { code: 'EADDRINUSE' })), true);
    assert.equal(isAddressInUse(new Error('другое')), false);

    const error = portBusyError(7717);
    assert.ok(error instanceof BurnexError);
    assert.match(error.message, /7717/);
    assert.match(error.hint ?? '', /ui\.port/);
  });
});

/** Каталог плагина пользователя в домашнем слое (`user-plugins`). */
function writeHomePlugin(home: string, id: string, manifest: Record<string, unknown>, files: Readonly<Record<string, string>>): void {
  const dir = join(home, '.burnex', 'plugins', id);
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'plugin.json'), JSON.stringify(manifest));
  for (const [name, content] of Object.entries(files)) writeFileSync(join(dir, name), content);
}

describe('ui-daemon: действующее ядро и каталожные плагины', () => {
  it('итоги строк доходят до ядра демона: каталожный плагин действует, сломанный сосед назван отказавшим', async () => {
    const home = tempDir('daemon-kernel-');
    mkdirSync(join(home, '.burnex'), { recursive: true });
    writeHomePlugin(home, 'clock', { server: 'server.mjs' }, {
      'server.mjs': 'export default { name: "clock" };\n',
    });
    // Каталог без манифеста — мягкий отказ строки: демон обязан подняться.
    mkdirSync(join(home, '.burnex', 'plugins', 'broken'), { recursive: true });

    const daemon = await currentDaemonKernel(undefined, home);

    assert.equal(daemon.fallback, false);
    assert.equal(daemon.buildError, undefined);
    assert.equal(daemon.outcomes.find((outcome) => outcome.row.id === 'clock')?.status, 'active');
    const broken = daemon.outcomes.find((outcome) => outcome.row.id === 'broken');
    assert.equal(broken?.status, 'failed');
    assert.match(broken?.error?.message ?? '', /манифест/i);
  });

  it('запасное встроенное ядро не берёт плагинов пользователя: домашний слой у него свой, подставной', async () => {
    const home = tempDir('daemon-kernel-');
    mkdirSync(join(home, '.burnex'), { recursive: true });
    writeHomePlugin(home, 'clock', { server: 'server.mjs' }, {
      'server.mjs': 'export default { name: "clock" };\n',
    });
    // Явная строка патча отказывает строго — основная сборка не удаётся вовсе,
    // и действующим становится запасное ядро (design.md `config-patch-layers`,
    // Решение 7): в нём не должно быть ни домашнего слоя, ни его каталогов.
    writeFileSync(
      join(home, '.burnex', 'plugins.patch.yml'),
      'version: 1\nkind: plugins-patch\nplugins:\n  - id: mine\n    use: ./нет-такого.mjs\n',
    );

    const daemon = await currentDaemonKernel(undefined, home);

    assert.equal(daemon.fallback, true);
    assert.match(daemon.buildError ?? '', /не загружается/);
    assert.equal(daemon.buildProblem?.kind, 'other');
    assert.deepEqual(daemon.registry.plugins.map((plugin) => plugin.name), []);
    assert.ok(
      !daemon.outcomes.some((outcome) => outcome.row.id === 'clock'),
      'каталог плагина домашнего слоя во встроенный состав не входит',
    );
  });

  it('сломанный YAML файла патча даёт разобранный отказ: вид syntax, файл и место', async () => {
    const home = tempDir('daemon-kernel-');
    mkdirSync(join(home, '.burnex'), { recursive: true });
    const patch = join(home, '.burnex', 'plugins.patch.yml');
    writeFileSync(patch, 'version: 1\nkind: plugins-patch\nplugins: [\n');

    const daemon = await currentDaemonKernel(undefined, home);

    assert.equal(daemon.fallback, true);
    assert.equal(daemon.buildProblem?.kind, 'syntax');
    assert.equal(daemon.buildProblem?.file, patch);
    assert.match(daemon.buildProblem?.at ?? '', /^\d+:\d+$/);
  });
});

const CLI_BIN = join(findPackageRoot(fileURLToPath(new URL('.', import.meta.url))), 'dist', 'src', 'bin.js');

/** Свободный порт: занять нулевой и отпустить. */
function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      server.close(() => resolve(typeof address === 'object' && address !== null ? address.port : 0));
    });
  });
}

describe('ui-daemon: демон без отсоединения', () => {
  it('up --foreground пишет ui.pid о себе: doctor его видит, второй up отказывает, выход снимает запись', async (t) => {
    const home = tempDir('fg-home-');
    const cwd = tempDir('fg-cwd-');
    const port = await freePort();
    mkdirSync(join(home, '.burnex'), { recursive: true });
    writeFileSync(join(home, '.burnex', 'config.yml'), `runs:\n  root: ${join(home, 'runs')}\nui:\n  port: ${port}\n`);
    const env = { ...testBaseEnv(), HOME: home };

    const child = spawn(process.execPath, [CLI_BIN, 'up', '--foreground'], { cwd, env, stdio: 'ignore' });
    const exited = new Promise<void>((resolve) => child.once('exit', () => resolve()));
    t.after(() => {
      if (child.exitCode === null) child.kill('SIGKILL');
    });
    const paths = daemonPaths(home);
    const record = await waitFor(() => (readRecord(paths)?.pid === child.pid ? readRecord(paths) : undefined), 'демон записал ui.pid');
    assert.equal(record.port, port);

    const report = await collectDoctorReport({ cwd }, { ...systemDoctorHost(), home, findCommand: () => undefined });
    const daemon = report.checks.find((check) => check.id === 'daemon');
    assert.match(daemon?.text ?? '', new RegExp(`демон витрины запущен.*процесс ${child.pid}`));

    const second = spawnSync(process.execPath, [CLI_BIN, 'up', '--foreground'], { cwd, env, encoding: 'utf8' });
    assert.notEqual(second.status, 0);
    assert.match(second.stderr, new RegExp(`Витрина уже поднята: процесс ${child.pid}, http://127\\.0\\.0\\.1:${port}`));
    assert.equal(readRecord(paths)?.pid, child.pid, 'отказ чужую запись не трогает');

    child.kill('SIGTERM');
    await exited;
    assert.equal(existsSync(paths.pidFile), false, 'выход демона снимает его запись');
  });
  it('сломанный plugins.patch.yml не мешает up: строка предупреждения, витрина поднята, прочие команды отказывают', async (t) => {
    const home = tempDir('fg-patch-');
    const cwd = tempDir('fg-patch-cwd-');
    const port = await freePort();
    mkdirSync(join(home, '.burnex'), { recursive: true });
    writeFileSync(join(home, '.burnex', 'config.yml'), `runs:\n  root: ${join(home, 'runs')}\nui:\n  port: ${port}\n`);
    const patch = join(home, '.burnex', 'plugins.patch.yml');
    writeFileSync(patch, 'plugins:\n  - name: [broken\n');
    const env = { ...testBaseEnv(), HOME: home };

    const child = spawn(process.execPath, [CLI_BIN, 'up', '--foreground'], { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    child.stdout.on('data', (chunk: Buffer) => (out += chunk.toString('utf8')));
    const exited = new Promise<void>((resolve) => child.once('exit', () => resolve()));
    t.after(() => {
      if (child.exitCode === null) child.kill('SIGKILL');
    });
    await waitFor(() => out.includes(`витрина: http://127.0.0.1:${port}`), 'витрина поднялась');
    assert.ok(
      out.includes(`предупреждение: Патч плагинов не разбирается как YAML (${patch}) — витрина поднимается без плагинов из этого патча`),
      out,
    );
    child.kill('SIGTERM');
    await exited;

    const runs = spawnSync(process.execPath, [CLI_BIN, 'runs'], { cwd, env, encoding: 'utf8' });
    assert.notEqual(runs.status, 0, 'прочие команды на сломанном патче по-прежнему отказывают');
    assert.match(runs.stderr, /Патч плагинов не разбирается как YAML/);
  });
});
