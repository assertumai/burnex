// Сводка проверок прохода: читает сводки шагов-проверок (пути — input
// reports), пишет человекочитаемый Markdown для гейта и ревьюеров, копию в
// историю проходов и отдаёт числа выходом шага — по ним решают if и while.
// input { reports: { <имя>: путь }, markdown, history, clear: [пути] }.
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const input = JSON.parse(readFileSync(process.env.BURNEX_INPUT, 'utf8'));
for (const stale of input.clear ?? []) rmSync(stale, { force: true });

const output = { failures: 0, checks: {}, browser_skipped: false, screenshots: [] };
const lines = ['# QA summary', ''];
for (const [name, path] of Object.entries(input.reports ?? {})) {
  if (!existsSync(path)) {
    output.failures += 1;
    output.checks[name] = -1;
    lines.push(`- **${name}**: no report — the check did not run`);
    continue;
  }
  const report = JSON.parse(readFileSync(path, 'utf8'));
  output.failures += report.failures;
  output.checks[name] = report.failures;
  if (report.skipped === true) output.browser_skipped = true;
  if (Array.isArray(report.screenshots)) output.screenshots.push(...report.screenshots);
  const status = report.skipped === true ? 'SKIPPED explicitly' : report.failures === 0 ? 'pass' : `${report.failures} failure(s)`;
  lines.push(`- **${name}**: ${status}`);
  for (const problem of (report.problems ?? []).filter((item) => item.level === 'error').slice(0, 10)) {
    const where = [problem.viewport, problem.lang, problem.file].filter(Boolean).join(' ');
    lines.push(`  - [${problem.check}]${where === '' ? '' : ` ${where}:`} ${problem.message}`);
  }
}
lines.push('', `Total failures: ${output.failures}`, '');

mkdirSync(dirname(input.markdown), { recursive: true });
writeFileSync(input.markdown, lines.join('\n'));
if (input.history !== undefined) {
  const pass = process.env.BURNEX_LOOP_ITERATION ?? '1';
  mkdirSync(input.history, { recursive: true });
  copyFileSync(input.markdown, join(input.history, `${process.env.BURNEX_JOB ?? 'checks'}-pass-${pass}.md`));
}
console.log(lines.join('\n'));
writeFileSync(process.env.BURNEX_OUTPUT, JSON.stringify(output));
