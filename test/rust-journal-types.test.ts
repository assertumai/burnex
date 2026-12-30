import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

// Типы журнала для Rust получаются из схем zod и лежат в git. Правка схемы без
// перегенерации оставила бы читатель на Rust со вчерашним форматом.
describe('rust-journal-types: типы Rust соответствуют схемам журнала', () => {
  it('rust/crates/burnex-journal/src/schema.rs совпадает с выводом генератора', () => {
    const script = fileURLToPath(new URL('../../scripts/generate-rust-journal.mjs', import.meta.url));
    const result = spawnSync(process.execPath, [script, '--check'], { encoding: 'utf8' });
    assert.equal(result.status, 0, result.stderr);
  });
});
