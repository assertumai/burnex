// Предикат проверки (until.check, expect): проходит, только если каждая
// сводка из QA_REPORTS (пути через запятую от рабочего дерева) существует и
// несёт failures: 0. Непрошедший называет находки — их движок отдаёт агенту
// следующим заходом. Сводки пишут шаги web-static-check, i18n-parity и
// browser-check параметром report.
import { existsSync, readFileSync, writeFileSync } from 'node:fs';

const paths = (process.env.QA_REPORTS ?? '').split(',').map((path) => path.trim()).filter(Boolean);
const lines = [];
if (paths.length === 0) lines.push('QA_REPORTS не назван: проверять нечего — это ошибка пайплайна');

for (const path of paths) {
  if (!existsSync(path)) {
    lines.push(`${path}: сводки нет — проверка не запускалась`);
    continue;
  }
  const report = JSON.parse(readFileSync(path, 'utf8'));
  if (report.failures === 0) continue;
  lines.push(`${path}: ошибок ${report.failures}`);
  for (const problem of (report.problems ?? []).filter((item) => item.level !== 'warning').slice(0, 15)) {
    const where = [problem.viewport, problem.lang, problem.file].filter(Boolean).join(' ');
    lines.push(`  - [${problem.check}]${where === '' ? '' : ` ${where}:`} ${problem.message}`);
  }
  for (const locale of report.locales ?? []) {
    if (locale.error !== undefined) lines.push(`  - [${locale.lang}] ${locale.error}`);
    for (const key of [...(locale.missing ?? []), ...(locale.empty ?? [])].slice(0, 15)) lines.push(`  - [${locale.lang}] ${key}`);
    for (const item of (locale.placeholders ?? []).slice(0, 15)) lines.push(`  - [${locale.lang}] подстановки ${item.key}`);
  }
}

if (lines.length > 0) {
  console.log(lines.join('\n'));
  writeFileSync(process.env.BURNEX_OUTPUT, JSON.stringify({ reason: lines.join('\n') }));
  process.exitCode = 1;
}
