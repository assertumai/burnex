import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

// Общие векторы чистых функций исполняют и тесты Rust. Ожидаемые ответы в них
// посчитала реализация TypeScript: правка её поведения без перезаписи векторов
// оставила бы Rust сверенным со вчерашним поведением.
describe('rust-vectors: общие векторы соответствуют реализации TypeScript', () => {
  it('rust/vectors/*.json совпадают с выводом генератора', () => {
    const script = fileURLToPath(new URL('../../scripts/generate-rust-vectors.mjs', import.meta.url));
    const result = spawnSync(process.execPath, [script, '--check'], { encoding: 'utf8' });
    assert.equal(result.status, 0, result.stderr);
  });
});
