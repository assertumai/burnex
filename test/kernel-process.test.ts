import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import { findPackageRoot } from '../src/kernel/packageRoot.js';
import { isBeforeBoot, isProcessAlive, ownProcessStart } from '../src/kernel/process.js';

const PACKAGE_ROOT = findPackageRoot(fileURLToPath(new URL('.', import.meta.url)));

describe('isProcessAlive', () => {
  it('живой процесс — true', () => {
    assert.equal(isProcessAlive(process.pid), true);
  });

  it('pid завершившегося процесса — false', () => {
    // Дочерний процесс завершён и собран `spawnSync`, поэтому его pid свободен.
    const child = spawnSync(process.execPath, ['-e', '']);
    assert.ok(child.pid !== undefined);
    assert.equal(isProcessAlive(child.pid), false);
  });

  it('since раньше загрузки системы — false даже для живого pid', () => {
    assert.equal(isProcessAlive(process.pid, 0), false);
  });

  it('since после загрузки или нечисловой не мешает живому pid', () => {
    assert.equal(isProcessAlive(process.pid, Date.now()), true);
    assert.equal(isProcessAlive(process.pid, Number.NaN), true);
  });
});

describe('ownProcessStart: отметка запуска процесса', { skip: process.platform === 'win32' }, () => {
  it('отметка есть, не меняется от вызова к вызову и названа в известной форме', () => {
    const first = ownProcessStart();
    assert.ok(first !== undefined);
    assert.match(first, process.platform === 'linux' ? /^ticks:\d+$/ : /^at:\d+$/);
    assert.equal(ownProcessStart(), first);
  });

  it('отметка другого процесса — его собственная: дочерний называет не ту же, что родитель', () => {
    const script = "import('./dist/src/kernel/process.js').then((m) => process.stdout.write(String(m.ownProcessStart())))";
    const child = spawnSync(process.execPath, ['-e', script], { cwd: PACKAGE_ROOT, encoding: 'utf8' });
    assert.match(child.stdout, /^(ticks|at):\d+$/);
    assert.notEqual(child.stdout, ownProcessStart());
  });
});

describe('isProcessAlive: сверка с отметкой запуска', { skip: process.platform === 'win32' }, () => {
  /** Отметка той же формы, что у этого процесса, но о запуске часом раньше. */
  function foreignStart(): string {
    const own = ownProcessStart() as string;
    const [kind, value] = own.split(':') as [string, string];
    return `${kind}:${Number(value) - (kind === 'at' ? 3_600_000 : 360_000)}`;
  }

  it('тот же pid со своей отметкой жив', () => {
    assert.equal(isProcessAlive(process.pid, undefined, Date.now(), ownProcessStart()), true);
  });

  it('тот же pid с отметкой другого момента запуска — посторонний процесс, искомый мёртв', () => {
    assert.equal(isProcessAlive(process.pid, undefined, Date.now(), foreignStart()), false);
  });

  it('живой дочерний процесс опознаётся по отметке, которую назвал сам', async () => {
    const script =
      "import('./dist/src/kernel/process.js').then((m) => { process.stdout.write(String(m.ownProcessStart()) + '\\n'); setTimeout(() => {}, 30000); })";
    const child = spawn(process.execPath, ['-e', script], { cwd: PACKAGE_ROOT, stdio: ['ignore', 'pipe', 'ignore'] });
    try {
      const mark = await new Promise<string>((resolve) => {
        let text = '';
        child.stdout.on('data', (chunk: Buffer) => {
          text += chunk.toString('utf8');
          if (text.includes('\n')) resolve(text.trim());
        });
      });
      assert.ok(child.pid !== undefined);
      assert.equal(isProcessAlive(child.pid, undefined, Date.now(), mark), true);
      // Отметка этого процесса дочернему не подходит, только если они начаты
      // в разное время; дочерний начат заведомо позже часа назад.
      assert.equal(isProcessAlive(child.pid, undefined, Date.now(), foreignStart()), false);
    } finally {
      child.kill('SIGKILL');
    }
  });

  it('несуществующий pid мёртв независимо от отметки', () => {
    const child = spawnSync(process.execPath, ['-e', '']);
    assert.ok(child.pid !== undefined);
    assert.equal(isProcessAlive(child.pid, undefined, Date.now(), ownProcessStart()), false);
  });

  it('отметка незнакомой формы ничего не доказывает: процесс считается живым', () => {
    assert.equal(isProcessAlive(process.pid, undefined, Date.now(), 'отметка будущей версии'), true);
  });
});

describe('isBeforeBoot', () => {
  it('момент до загрузки машины — да, нынешний и неразобранный — нет', () => {
    assert.equal(isBeforeBoot(0), true);
    assert.equal(isBeforeBoot(Date.now()), false);
    assert.equal(isBeforeBoot(Number.NaN), false);
  });
});
