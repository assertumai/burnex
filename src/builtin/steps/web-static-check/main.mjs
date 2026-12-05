// Встроенный переиспользуемый шаг web-static-check: голый контракт файлов
// (`BURNEX_INPUT`/`BURNEX_OUTPUT`), без `burnex/step` и без расчёта на
// обёртку раннера — см. src/builtin/steps/README.md.
//
// Находки — не сбой шага: сводка уходит в output.json (и, если назван
// `report`, файлом в рабочее дерево — для until.check и гейта), а код
// возврата ненулевой только при `fail_on_findings: true` (умолчание).

import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';

import { checkStaticSite } from './check.mjs';

const input = JSON.parse(readFileSync(process.env.BURNEX_INPUT, 'utf8'));
const result = checkStaticSite({
  dir: resolve(input.dir),
  entry: input.entry,
  maxTotalKb: input.max_total_kb,
  requireLang: input.require_lang,
  allowExternal: input.allow_external,
});
const output = { ...result, dir: input.dir };

writeFileSync(process.env.BURNEX_OUTPUT, JSON.stringify(output));
if (typeof input.report === 'string' && input.report !== '') {
  mkdirSync(dirname(resolve(input.report)), { recursive: true });
  writeFileSync(resolve(input.report), `${JSON.stringify(output, null, 2)}\n`);
}

for (const problem of output.problems) {
  const where = problem.file === undefined ? '' : `${problem.file}: `;
  console.log(`${problem.level === 'error' ? 'ошибка' : 'замечание'} [${problem.check}] ${where}${problem.message}`);
}
console.log(`web-static-check: ${output.dir} — ошибок ${output.failures}, замечаний ${output.warnings}, файлов ${output.files}`);

if (output.failures > 0 && input.fail_on_findings !== false) process.exitCode = 1;
