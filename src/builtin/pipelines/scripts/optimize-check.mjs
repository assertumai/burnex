// Проверка результата `burnex:optimize-implement` без модели: изменены ровно
// названные файлы, правка не даёт шагу больше данных, чем он читал сам, пайплайн
// проходит lint; сводка — в артефактах прогона.
import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';

const ENGINE = join(dirname(fileURLToPath(import.meta.url)), '../../../../dist/src/bin.js');
const readJson = (path) => JSON.parse(readFileSync(path, 'utf8'));
const { edits } = readJson(process.env.BURNEX_INPUT);
const caseDir = join(process.env.BURNEX_RUN_DIR, 'case');
const info = readJson(join(caseDir, 'case.json'));
const charsOf = new Map(readJson(join(caseDir, 'calls.json')).map((call) => [call.id, call.chars]));
const removedChars = (edit) => edit.calls.reduce((sum, id) => sum + (charsOf.get(id) ?? 0), 0);

const changed = new Set(
  [['diff', '--name-only', '--no-renames', '-z', 'HEAD'], ['ls-files', '--others', '--exclude-standard', '-z']]
    .flatMap((args) => execFileSync('git', args, { encoding: 'utf8' }).split('\0'))
    .filter(Boolean),
);
const implemented = edits.filter((edit) => edit.status === 'implemented');
const named = new Set(implemented.flatMap((edit) => edit.files.map((file) => normalize(file))));
const problems = [];
for (const file of changed) if (!named.has(file)) problems.push(`изменён, но не назван ни одной правкой: ${file}`);
for (const file of named) if (!changed.has(file)) problems.push(`назван правкой, но не изменён: ${file}`);
for (const edit of implemented) if (edit.files.length === 0) problems.push(`правка ${edit.id} помечена сделанной, но файлов не называет`);
for (const edit of implemented) {
  for (const id of edit.calls) if (!charsOf.has(id)) problems.push(`правка ${edit.id} снимает вызов, которого в сессии нет: ${id}`);
  // Лишние данные оплачиваются в каждом запуске: ходов меньше, а сессия дороже.
  const removed = removedChars(edit);
  if (edit.adds_chars > removed) problems.push(`правка ${edit.id} удорожает шаг: добавляет на вход ${edit.adds_chars} символов, а снятые вызовы вернули ${removed}`);
}

let lint = 'не запускался: файлы не менялись';
if (changed.size > 0) {
  const inputs = Object.entries(info.inputs).flatMap(([name, value]) => ['--input', `${name}=${value}`]);
  const result = spawnSync(process.execPath, [ENGINE, 'lint', info.pipeline_file, ...inputs], { encoding: 'utf8' });
  const output = `${result.stdout}${result.stderr}`.trim();
  if (result.status === 0) lint = 'проходит';
  else if (info.lint_before) problems.push(`burnex lint ${info.pipeline_file} не проходит:\n${output}`);
  if (result.status !== 0) lint = info.lint_before ? 'НЕ проходит' : 'не проходит, как и до правки — проверьте вручную';
}

const VERIFIED = {
  replayed: 'вывод программы совпал с записанным в сессии',
  mismatch: 'ВЫВОД ПРОГРАММЫ ОТЛИЧАЕТСЯ от записанного в сессии',
  not_replayable: 'программа не исполнялась',
};
const section = (edit) => [
  `### ${edit.id} (${edit.kind})`,
  '',
  edit.reason,
  '',
  `- Снимает вызовов: ${edit.calls.length}${edit.calls.length > 0 ? ` — ${edit.calls.join(', ')}` : ''}`,
  ...(edit.status === 'implemented' ? [`- Объём данных на входе: было ${removedChars(edit)} символов результатов, станет ${edit.adds_chars}`, `- Файлы: ${edit.files.join(', ')}`, `- Проверка: ${VERIFIED[edit.verified] ?? 'только чтением дифа'}`] : []),
  '',
];
const skipped = edits.filter((edit) => edit.status === 'skipped');
const run = process.env.BURNEX_RUN_ID;
const summary = [
  `# Оптимизация шага ${info.step}`,
  '',
  `Сессия — прогон \`${info.run}\`. Правки не применены: прочитайте диф, затем \`burnex apply ${run}\`.`,
  `burnex lint: ${lint}.`,
  '',
  ...(problems.length > 0 ? ['## Проблемы', '', ...problems.map((problem) => `- ${problem}`), ''] : []),
  '## Сделано',
  '',
  ...(implemented.length > 0 ? implemented.flatMap(section) : ['Правок нет: снимать нечего.', '']),
  ...(skipped.length > 0 ? ['## Отвергнуто', '', ...skipped.flatMap(section)] : []),
].join('\n');
writeFileSync(join(process.env.BURNEX_ARTIFACTS, 'optimize-implement.md'), summary, { mode: 0o600 });
console.log(summary);
if (problems.length > 0) process.exit(1);
