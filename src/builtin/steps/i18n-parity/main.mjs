// Встроенный переиспользуемый шаг i18n-parity: голый контракт файлов
// (`BURNEX_INPUT`/`BURNEX_OUTPUT`) — см. src/builtin/steps/README.md.

import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';

import { checkParity } from './parity.mjs';

const input = JSON.parse(readFileSync(process.env.BURNEX_INPUT, 'utf8'));
const output = { ...checkParity({ dir: resolve(input.dir), base: input.base, langs: input.langs }), dir: input.dir };

writeFileSync(process.env.BURNEX_OUTPUT, JSON.stringify(output));
if (typeof input.report === 'string' && input.report !== '') {
  mkdirSync(dirname(resolve(input.report)), { recursive: true });
  writeFileSync(resolve(input.report), `${JSON.stringify(output, null, 2)}\n`);
}

for (const locale of output.locales) {
  if (locale.error !== undefined) {
    console.log(`ошибка [${locale.lang}] ${locale.error}`);
    continue;
  }
  const parts = [
    ['нет ключей', locale.missing],
    ['пустые', locale.empty],
    ['подстановки расходятся', locale.placeholders.map((item) => item.key)],
    ['лишние', locale.extra],
  ].filter(([, list]) => list.length > 0);
  for (const [label, list] of parts) {
    console.log(`[${locale.lang}] ${label}: ${list.slice(0, 10).join(', ')}${list.length > 10 ? ` и ещё ${list.length - 10}` : ''}`);
  }
}
console.log(`i18n-parity: база ${output.base}, ключей ${output.keys}, языков ${output.langs.length} — ошибок ${output.failures}, замечаний ${output.warnings}`);

if (output.failures > 0 && input.fail_on_findings !== false) process.exitCode = 1;
