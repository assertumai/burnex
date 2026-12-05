import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { describe, it } from 'node:test';

/**
 * Сайт документации собирает свою тему из токенов витрины
 * (`website/scripts/sync-brand.mjs` читает `ui/src/styles.css`). Сборка сайта
 * в общий гейт не входит, поэтому смена формы токенов ломала её молча: этот
 * тест исполняет чтение токенов тем же скриптом и без зависимостей сайта.
 */

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const SCRIPT = pathToFileURL(join(ROOT, 'website', 'scripts', 'sync-brand.mjs')).href;

describe('website: тема сайта читается из токенов витрины', () => {
  it('обе темы несут все токены, на которые опирается сайт, и значения разведены по темам', () => {
    const program = `
      const { readTokens, required } = await import(${JSON.stringify(SCRIPT)});
      const { light, dark } = readTokens();
      const missing = required.filter((name) => !light.has(name) || !dark.has(name));
      const unsplit = [...light, ...dark].filter(([, value]) => value.includes('light-dark('));
      console.log(JSON.stringify({ missing, unsplit, differs: light.get('background') !== dark.get('background') }));
    `;
    const result = spawnSync(process.execPath, ['--input-type=module', '-e', program], { encoding: 'utf8' });

    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(JSON.parse(result.stdout), { missing: [], unsplit: [], differs: true });
  });

  it('light-dark() с вложенными скобками делится по верхней запятой', async () => {
    const { lightDark } = (await import(SCRIPT)) as { lightDark(value: string): [string, string] | null };

    assert.deepEqual(lightDark('light-dark(#fff, #000)'), ['#fff', '#000']);
    assert.deepEqual(lightDark('light-dark(rgb(0 0 0 / 0.1), rgb(255, 255, 255))'), ['rgb(0 0 0 / 0.1)', 'rgb(255, 255, 255)']);
    assert.equal(lightDark('#c2561a'), null);
  });
});
