import assert from 'node:assert/strict';
import { existsSync, lstatSync, mkdirSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { removeFile } from '../src/kernel/fs/remove.js';
import { tempDir } from './tmp.js';

/** Запись каталога есть, куда бы она ни вела: `existsSync` идёт за ссылкой. */
function entryExists(path: string): boolean {
  try {
    lstatSync(path);
    return true;
  } catch {
    return false;
  }
}

describe('removeFile: снятие файла или ссылки', () => {
  it('снимает ссылку на каталог, не трогая сам каталог', () => {
    const dir = tempDir('remove-');
    mkdirSync(join(dir, 'target'));
    writeFileSync(join(dir, 'target', 'inside.txt'), 'x');
    symlinkSync('target', join(dir, 'link'));

    removeFile(join(dir, 'link'));

    assert.equal(entryExists(join(dir, 'link')), false);
    assert.ok(existsSync(join(dir, 'target', 'inside.txt')));
  });

  it('снимает висячую ссылку', () => {
    const dir = tempDir('remove-');
    symlinkSync('нет-такого', join(dir, 'link'));

    removeFile(join(dir, 'link'));

    assert.equal(entryExists(join(dir, 'link')), false);
  });

  it('снимает обычный файл и молчит об отсутствующем пути', () => {
    const dir = tempDir('remove-');
    writeFileSync(join(dir, 'file'), 'x');

    removeFile(join(dir, 'file'));
    removeFile(join(dir, 'file'));

    assert.equal(entryExists(join(dir, 'file')), false);
  });

  it('каталог не снимает и об этом не молчит', () => {
    const dir = tempDir('remove-');
    mkdirSync(join(dir, 'sub'));

    assert.throws(() => removeFile(join(dir, 'sub')));
    assert.ok(existsSync(join(dir, 'sub')));
  });
});
