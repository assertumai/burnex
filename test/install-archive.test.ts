import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, existsSync, mkdirSync, readFileSync, readlinkSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

import { tempDir } from './tmp.js';

const INSTALL = fileURLToPath(new URL('../../scripts/install.sh', import.meta.url));

describe('install.sh --archive: готовая программа без git, Node и Rust', () => {
  /** Дом с кавычкой в пути и архив поставки, чья программа — скрипт оболочки. */
  function bed(program = '#!/bin/sh\necho burnex\n'): { home: string; archive: string; install: () => { status: number | null; stderr: string } } {
    const dir = tempDir('burnex-archive-');
    const release = join(dir, 'release');
    const home = join(dir, 'до"м');
    mkdirSync(join(release, 'bin'), { recursive: true });
    mkdirSync(home);
    writeFileSync(join(release, 'bin/burnex'), program);
    chmodSync(join(release, 'bin/burnex'), 0o755);
    writeFileSync(join(release, 'package.json'), '{\n  "name": "burnex",\n  "version": "1.2.3",\n  "dependencies": {}\n}\n');
    const archive = join(dir, 'burnex.tar.gz');
    execFileSync('tar', ['-czf', archive, '-C', release, '.']);
    writeFileSync(`${archive}.sha256`, `${createHash('sha256').update(readFileSync(archive)).digest('hex')}  burnex.tar.gz\n`);
    return {
      home,
      archive,
      install: () => {
        const run = spawnSync('/bin/bash', [INSTALL, '--archive', archive], { env: { HOME: home, PATH: '/usr/bin:/bin' }, encoding: 'utf8' });
        return { status: run.status, stderr: run.stderr };
      },
    };
  }

  it('раскладывает релиз, лаунчер ведёт на программу, паспорт читается', () => {
    const { home, install } = bed();
    assert.deepEqual(install(), { status: 0, stderr: '' });
    assert.equal(readlinkSync(join(home, '.local/bin/burnex')), join(home, '.burnex/releases/current/bin/burnex'));
    const passport = JSON.parse(readFileSync(join(home, '.burnex/install.json'), 'utf8')) as Record<string, string>;
    assert.equal(passport.method, 'managed');
    assert.equal(passport.version, '1.2.3');
    assert.equal(passport.releases_dir, join(home, '.burnex/releases'));
    // Повтор той же версии заменяет каталог и не оставляет временных.
    assert.equal(install().status, 0);
    assert.deepEqual(execFileSync('ls', [join(home, '.burnex/releases')], { encoding: 'utf8' }).trim().split('\n'), ['1.2.3', 'current']);
  });

  it('чужая сумма, её отсутствие и незапускаемая программа — отказ, релиза нет', () => {
    const changed = bed();
    writeFileSync(`${changed.archive}.sha256`, `${'0'.repeat(64)}  burnex.tar.gz\n`);
    const unsigned = bed();
    rmSync(`${unsigned.archive}.sha256`);
    const foreign = bed('#!/bin/sh\nexit 1\n');
    for (const [{ home, install }, reason] of [[changed, /не совпал/], [unsigned, /нет .*sha256/], [foreign, /не запускается/]] as const) {
      const run = install();
      assert.equal(run.status, 1);
      assert.match(run.stderr, reason);
      assert.equal(existsSync(join(home, '.burnex/releases/current')), false);
    }
  });
});
