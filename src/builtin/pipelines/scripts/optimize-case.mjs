// Подготовка случая для `burnex:optimize-implement`: находит агентский шаг
// завершённого прогона этого проекта и копирует его сессию в `<прогон>/case`.
//
// Прогоны читает движок из того же пакета: в снимке движка `dist/` и
// `src/builtin/` лежат рядом, как и в самом пакете.
import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, isAbsolute, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { parse, stringify } from 'yaml';

import { projectKey, runPaths } from '../../../../dist/src/parts/pipeline/run/journal/paths.js';
import { findStepDir, isRunAlive, listRunsByKey } from '../../../../dist/src/parts/pipeline/run/journal/reader.js';
import { mergeToolOutcomes, parseTranscript } from '../../../../dist/src/parts/ui/transcript.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const REFERENCES = join(HERE, '../../skills/burnex/references');
const ENGINE = join(HERE, '../../../../dist/src/bin.js');
/** Предел переходов по `reused_from`: цикл — порча журнала. */
const REUSE_DEPTH = 20;

const readJson = (path) => JSON.parse(readFileSync(path, 'utf8'));
const fail = (message) => {
  console.error(message);
  process.exit(1);
};

const input = readJson(process.env.BURNEX_INPUT);
const ownRun = process.env.BURNEX_RUN_DIR;
const projectRoot = readJson(join(ownRun, 'run.json')).project_root;
const runsRoot = dirname(dirname(ownRun));
const key = projectKey(projectRoot);

const separator = input.step.indexOf('/');
if (separator < 1) fail(`Шаг адресуется как <работа>/<шаг>, получено «${input.step}»`);
const job = input.step.slice(0, separator);
const step = input.step.slice(separator + 1);

function definitionOf(paths) {
  try {
    const lock = parse(readFileSync(paths.lock, 'utf8'), { maxAliasCount: -1 });
    const owner = lock.jobs.find((item) => item.id === job);
    return { lock, owner, step: owner?.steps?.find((item) => item.id === step) };
  } catch {
    return {};
  }
}

/** Каталог шага с потоком сессии; переиспользованный шаг читается из прогона, где он исполнялся. */
function sessionOf(start) {
  let paths = start;
  for (let depth = 0; depth < REUSE_DEPTH; depth += 1) {
    const dir = findStepDir(paths, job, step);
    if (dir === undefined) return undefined;
    if (existsSync(join(dir, 'stdout.log'))) return { paths, dir };
    const record = join(dir, 'step.json');
    const source = existsSync(record) ? readJson(record).reused_from : undefined;
    if (typeof source !== 'string') return undefined;
    paths = runPaths(runsRoot, key, source);
  }
  return undefined;
}

function findSource() {
  const runs = listRunsByKey(runsRoot, key).filter((id) => id !== basename(ownRun));
  if (input.run === 'latest') {
    for (const id of runs) {
      const paths = runPaths(runsRoot, key, id);
      if (isRunAlive(paths) || typeof definitionOf(paths).step?.agent !== 'string') continue;
      const session = sessionOf(paths);
      if (session !== undefined && !isRunAlive(session.paths)) return session;
    }
    return fail(`В завершённых прогонах проекта нет сессии агентского шага ${input.step}`);
  }
  const matched = runs.filter((id) => id === input.run || id.endsWith(`-${input.run}`));
  if (matched.length !== 1) return fail(`Прогон ${input.run} ${matched.length === 0 ? 'не найден' : 'назван неоднозначно'} среди прогонов ${projectRoot}`);
  const paths = runPaths(runsRoot, key, matched[0]);
  if (isRunAlive(paths)) return fail(`Прогон ${matched[0]} ещё идёт: сессия шага неполна`);
  if (typeof definitionOf(paths).step?.agent !== 'string') return fail(`${input.step} — не агентский шаг прогона ${matched[0]}`);
  const session = sessionOf(paths);
  if (session === undefined) return fail(`У шага ${input.step} прогона ${matched[0]} нет журнала сессии`);
  if (isRunAlive(session.paths)) return fail(`Прогон-источник ${session.paths.runId} ещё идёт`);
  return session;
}

const source = findSource();
const { lock, owner, step: definition } = definitionOf(source.paths);
const manifest = readJson(source.paths.manifest);

/** Файл определения от корня проекта; вне проекта править нечего. */
function projectFile(path) {
  const file = relative(realpathSync(projectRoot), existsSync(path) ? realpathSync(path) : path);
  if (file.startsWith('..') || isAbsolute(file)) fail(`Определение шага лежит вне проекта: ${path}`);
  return file;
}

const caseDir = join(ownRun, 'case');
mkdirSync(join(caseDir, 'materials'), { recursive: true, mode: 0o700 });
for (const file of readdirSync(source.dir)) {
  if (file === 'prompt.txt' || /^stdout(\.\d+)?\.log$/.test(file)) copyFileSync(join(source.dir, file), join(caseDir, file));
}

/** Вызовы сессии с объёмом результата в символах: с ним сверяется то, что правка добавит на вход. */
const calls = readdirSync(caseDir)
  .filter((file) => file.startsWith('stdout'))
  .flatMap((file) => mergeToolOutcomes(parseTranscript(`${readFileSync(join(caseDir, file), 'utf8')}\n`).entries))
  .filter((entry) => entry.kind === 'tool_call')
  .map(({ callId, name, outcome }) => {
    const content = outcome?.content ?? '';
    return { id: callId, name, chars: (typeof content === 'string' ? content : JSON.stringify(content)).length };
  });
writeFileSync(join(caseDir, 'calls.json'), `${JSON.stringify(calls, null, 2)}\n`, { mode: 0o600 });
writeFileSync(join(caseDir, 'step.yml'), stringify(definition), { mode: 0o600 });
for (const file of ['format.md', 'patterns.md']) copyFileSync(join(REFERENCES, file), join(caseDir, file));

for (const [index, item] of String(input.materials ?? '').split(',').map((path) => path.trim()).filter(Boolean).entries()) {
  const path = resolve(projectRoot, item);
  if (!existsSync(path) || !statSync(path).isFile()) fail(`Файла материала нет: ${item}`);
  copyFileSync(path, join(caseDir, 'materials', `${index + 1}-${basename(path)}`));
}

const info = {
  run: source.paths.runId,
  step: input.step,
  inputs: manifest.inputs ?? {},
  pipeline_file: projectFile(lock.file),
  job_file: projectFile(owner.source ?? lock.file),
};
for (const file of [info.pipeline_file, info.job_file]) {
  if (!existsSync(file)) fail(`${file} нет в рабочем дереве: файл не закоммичен, править нечего`);
}
// Пайплайн, не проходивший lint в чистом дереве и до правки, правкой не испорчен.
const lintInputs = Object.entries(info.inputs).flatMap(([name, value]) => ['--input', `${name}=${value}`]);
info.lint_before = spawnSync(process.execPath, [ENGINE, 'lint', info.pipeline_file, ...lintInputs], { stdio: 'ignore' }).status === 0;
writeFileSync(join(caseDir, 'case.json'), `${JSON.stringify(info, null, 2)}\n`, { mode: 0o600 });
console.log(`${input.step} из прогона ${info.run}`);
