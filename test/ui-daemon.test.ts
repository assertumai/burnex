import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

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
    assert.equal(stopDaemon(paths, 'burnex down'), 'not-running');

    writeRecord(paths, { pid: DEAD_PID, port: 7717, started_at: '' });
    assert.equal(stopDaemon(paths, 'burnex down'), 'not-running');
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
    assert.equal(stopDaemon(paths, 'burnex down'), 'stopped');

    await exited;
    assert.equal(existsSync(paths.pidFile), false);
    // Своя остановка отмечена в логе: без строки SIGTERM считался бы посторонним.
    assert.match(
      readFileSync(paths.logFile, 'utf8'),
      new RegExp(`демон \\(процесс ${child.pid}\\) останавливается командой burnex down, процесс ${process.pid}\n$`),
    );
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
    assert.deepEqual(daemon.registry.plugins.map((plugin) => plugin.name), []);
    assert.ok(
      !daemon.outcomes.some((outcome) => outcome.row.id === 'clock'),
      'каталог плагина домашнего слоя во встроенный состав не входит',
    );
  });
});
