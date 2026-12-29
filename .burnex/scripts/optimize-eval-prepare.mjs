// Готовит случай: находит шаг завершённого прогона и копирует его сессию.
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { evalDir, readJson, sessionCalls, writeJson } from './optimize-eval-lib.mjs';

// Прогон и каталог шага ищет сам движок этого прогона.
const engine = (path) => import(pathToFileURL(join(dirname(process.env.BURNEX_BIN), path)).href);
const { resolveConfig } = await engine('parts/pipeline/config/resolve.js');
const { findProjectRoot } = await engine('parts/pipeline/run/journal/paths.js');
const { findStepDir, isRunAlive, resolveRun } = await engine('parts/pipeline/run/journal/reader.js');
const { parse, stringify } = createRequire(process.env.BURNEX_BIN)('yaml');

const { project, run, step } = readJson(process.env.BURNEX_INPUT);
const cwd = resolve(project);
const paths = resolveRun(resolveConfig({ cwd }).config.runs.root, findProjectRoot(cwd), run);
if (isRunAlive(paths)) throw new Error(`прогон ${paths.runId} ещё идёт`);

const [job, id] = step.split('/');
const definition = parse(readFileSync(paths.lock, 'utf8'), { maxAliasCount: -1 })
  .jobs.find((item) => item.id === job)?.steps.find((item) => item.id === id);
if (definition?.agent === undefined) throw new Error(`${step} — не агентский шаг прогона ${paths.runId}`);
const stepDir = findStepDir(paths, job, id);
if (stepDir === undefined || !existsSync(join(stepDir, 'stdout.log'))) throw new Error(`у шага ${step} нет журнала сессии`);
if (existsSync(join(stepDir, 'stdout.2.log'))) throw new Error('у шага несколько попыток — эвал берёт шаги с одной');

const calls = sessionCalls(readFileSync(join(stepDir, 'stdout.log'), 'utf8'));
if (calls.length === 0) throw new Error('в журнале нет вызовов инструментов: формат не распознан или снимать нечего');
const dir = join(evalDir(), 'session');
mkdirSync(dir, { recursive: true });
for (const file of ['stdout.log', 'prompt.txt']) copyFileSync(join(stepDir, file), join(dir, file));
writeFileSync(join(dir, 'step.yml'), stringify(definition), { mode: 0o600 });
writeJson(join(evalDir(), 'calls.json'), calls);
writeJson(join(evalDir(), 'case.json'), { run: paths.runId, step, calls: calls.length, turns_known: calls[0].turn !== null });
console.log(`${step}: вызовов ${calls.length}`);
