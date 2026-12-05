import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

import { builtinRegistry } from '../src/parts/builtin.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { lintPipeline, type Diagnostic } from '../src/parts/pipeline/domain/lint.js';
import { readEvents, readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import { runPaths, type RunPaths } from '../src/parts/pipeline/run/journal/paths.js';
import type { RunStatus } from '../src/parts/pipeline/run/journal/schema.js';
import { runPipeline, type RunResult } from '../src/parts/pipeline/run/runner.js';
import { gitCommit, gitInit, makeProject, testBaseEnv, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * Шаг `merge_trees`: слияние деревьев работ внутри прогона — исполнение на
 * настоящем git, отказ на конфликте с откатом, возобновление после него,
 * `burnex apply` без двойного наложения и статические проверки линта.
 */

const bin = fileURLToPath(new URL('../src/bin.js', import.meta.url));

function pipeline(jobs: string, head = 'workspace: { mode: worktree }\nconcurrency: 3'): string {
  return `version: 1
kind: pipeline
name: fan
budget: { wallclock: 10m }
${head}
jobs:
${jobs}`;
}

/** Основа: setup пишет общий файл, матрица — по файлу на язык в своём дереве, collect сливает. */
function fanout(write: string, extra = '', head?: string): string {
  return pipeline(`
  setup:
    steps:
      - id: base
        run: [sh, -c, 'mkdir -p locales && echo hello > locales/en.txt']
  translate:
    matrix: { lang: [ru, de, fr] }
    needs: [setup]
    workspace: { tree: own }
    steps:
      - id: write
        run: [sh, -c, '${write}']
  collect:
    needs: [translate]
    steps:
      - id: merge
        merge_trees: { from: [translate] }
      - id: check
        run: [sh, -c, 'ls locales > seen.txt']
${extra}`, head);
}

const OWN_FILES = 'echo ${matrix.lang} > locales/${matrix.lang}.txt';

function gitProject(document: string): Project {
  const project = makeProject({ 'burnex.yml': document });
  gitInit(project.root);
  gitCommit(project.root, 'init');
  return project;
}

function expand(project: Project) {
  return expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config, registry: builtinRegistry() });
}

function run(project: Project): Promise<RunResult> {
  const registry = builtinRegistry();
  return runPipeline({
    expanded: expand(project),
    config: { ...project.config, runs: { ...project.config.runs, root: tempDir('runs-') } },
    projectRoot: project.root,
    cwd: project.root,
    registry,
    baseEnv: testBaseEnv(),
  });
}

function treeOf(status: RunStatus, job: string): string {
  const path = status.jobs.find((entry) => entry.id === job)?.workspace?.path;
  assert.ok(path !== undefined, `дерево работы ${job}`);
  return path;
}

function summary(status: RunStatus): string {
  return JSON.stringify(status.jobs.map((job) => [job.id, job.status, job.steps.map((step) => [step.id, step.status, step.reason])]));
}

/** CLI отдельным процессом с HOME проекта: run, resume, status, apply — как у пользователя. */
function burnex(project: Project, argv: readonly string[]): { status: number | null; out: string } {
  const result = spawnSync(process.execPath, [bin, ...argv], {
    cwd: project.root,
    encoding: 'utf8',
    env: { ...process.env, HOME: project.home, NODE_OPTIONS: '', NO_COLOR: '1' },
  });
  return { status: result.status, out: `${result.stdout}${result.stderr}` };
}

function latestRun(project: Project): RunPaths {
  const runsRoot = join(project.home, '.burnex', 'runs');
  const key = readdirSync(runsRoot).find((name) => existsSync(join(runsRoot, name, 'latest')));
  assert.ok(key !== undefined, 'каталог прогонов проекта');
  const ids = readdirSync(join(runsRoot, key)).filter((name) => name !== 'latest').sort();
  return runPaths(runsRoot, key, ids.at(-1) as string);
}

describe('merge_trees: исполнение', () => {
  it('сливает деревья экземпляров матрицы в дерево работы, следующий шаг видит все файлы', async () => {
    const project = gitProject(fanout(OWN_FILES));
    const result = await run(project);
    const status = readStatus(result.journal.paths);
    assert.equal(result.status, 'success', summary(status));

    const main = treeOf(status, 'collect');
    assert.equal(readFileSync(join(main, 'seen.txt'), 'utf8'), 'de.txt\nen.txt\nfr.txt\nru.txt\n');
    assert.equal(readFileSync(join(main, 'locales/ru.txt'), 'utf8'), 'ru\n');
    // Индекс рабочего дерева слияние не трогает: файлы прогона в нём не числятся.
    assert.equal(spawnSync('git', ['-C', main, 'diff', '--cached', '--name-only'], { encoding: 'utf8' }).stdout, '');

    const notes = readEvents(result.journal.paths)
      .filter((event) => event.kind === 'step_kind.logged')
      .map((event) => (event.kind === 'step_kind.logged' ? event.message : ''));
    assert.deepEqual(notes, [
      'слита translate-ru: 1 файл — locales/ru.txt',
      'слита translate-de: 1 файл — locales/de.txt',
      'слита translate-fr: 1 файл — locales/fr.txt',
    ]);
    const output = JSON.parse(readFileSync(join(result.journal.paths.jobs, 'collect/steps/01-merge/output.json'), 'utf8')) as unknown;
    assert.deepEqual(output, { merged: ['translate-ru', 'translate-de', 'translate-fr'], unchanged: [], skipped: [], files: 3 });
    assert.match(
      readFileSync(join(result.journal.paths.jobs, 'collect/steps/01-merge/stdout.log'), 'utf8'),
      /итог: слито 3 из 3, файлов: 3/,
    );
  });

  it('в режиме copy сливает через базу объектов проекта', async () => {
    const project = gitProject(fanout(OWN_FILES, '', 'workspace: { mode: copy }\nconcurrency: 3'));
    const result = await run(project);
    const status = readStatus(result.journal.paths);
    assert.equal(result.status, 'success', summary(status));
    assert.equal(readFileSync(join(treeOf(status, 'collect'), 'seen.txt'), 'utf8'), 'de.txt\nen.txt\nfr.txt\nru.txt\n');
  });

  it('пропущенный экземпляр и экземпляр без правок называются, слияние идёт дальше', async () => {
    const project = gitProject(
      fanout('[ "${matrix.lang}" = de ] || echo ${matrix.lang} > locales/${matrix.lang}.txt').replace(
        '    needs: [setup]\n',
        `    needs: [setup]\n    if: "'\${matrix.lang}' != 'fr'"\n`,
      ),
    );
    const result = await run(project);
    const status = readStatus(result.journal.paths);
    assert.equal(result.status, 'success', summary(status));
    const output = JSON.parse(readFileSync(join(result.journal.paths.jobs, 'collect/steps/01-merge/output.json'), 'utf8')) as unknown;
    assert.deepEqual(output, { merged: ['translate-ru'], unchanged: ['translate-de'], skipped: ['translate-fr'], files: 1 });
  });

  it('конфликт: шаг отказывает, называя файл и оба дерева, дерево работы возвращено в состояние до слияния', async () => {
    // fr пишет в файл de — ошибка автора, которую слияние обязано поймать.
    const project = gitProject(fanout('f=${matrix.lang}; [ "$f" = fr ] && f=de; echo ${matrix.lang} > locales/$f.txt'));
    const result = await run(project);
    const status = readStatus(result.journal.paths);
    assert.equal(result.status, 'failed');
    const merge = status.jobs.find((job) => job.id === 'collect')?.steps.find((step) => step.id === 'merge');
    assert.equal(merge?.status, 'failed');
    const reason = merge?.attempts.at(-1)?.reason ?? '';
    assert.match(reason, /Слияние деревьев не сошлось: дерево работы translate-fr не накладывается на дерево main \(работа collect\) в файлах locales\/de\.txt/);
    assert.match(reason, /их уже принесла слитая раньше translate-de/);
    assert.match(reason, /возвращено в состояние до слияния/);

    const main = treeOf(status, 'collect');
    assert.deepEqual(readdirSync(join(main, 'locales')).sort(), ['en.txt'], 'ни одного слитого файла, ни маркеров конфликта');
    assert.equal(existsSync(join(main, 'seen.txt')), false, 'следующий шаг не исполнялся');
  });
});

describe('merge_trees: CLI, возобновление и apply', () => {
  it('возобновление заводит личное дерево заново от источника, а не перенимает сброшенный каталог', () => {
    const project = gitProject(pipeline(`
  setup:
    steps:
      - id: base
        run: [sh, -c, 'mkdir -p locales && echo hello > locales/en.txt']
  child:
    needs: [setup]
    workspace: { tree: own }
    steps:
      - id: c
        run: [sh, -c, 'cat locales/en.txt && test -f done.txt']
`));
    assert.equal(burnex(project, ['run', 'burnex.yml']).status, 1);
    const failedRun = latestRun(project);
    writeFileSync(project.path('done.txt'), 'да\n');
    gitCommit(project.root, 'маркер');
    const resumed = burnex(project, ['resume', failedRun.runId, '--from', 'setup']);
    assert.equal(resumed.status, 0, resumed.out);
    const status = readStatus(latestRun(project));
    assert.equal(status.jobs.find((job) => job.id === 'child')?.workspace?.adopted_from, undefined);
    assert.equal(readFileSync(join(treeOf(status, 'child'), 'locales/en.txt'), 'utf8'), 'hello\n');
  });

  it('отказ на конфликте возобновляется после правки, status и apply называют слитое', () => {
    const project = gitProject(fanout('f=${matrix.lang}; [ "$f" = fr ] && f=de; echo ${matrix.lang} > locales/$f.txt'));
    const failed = burnex(project, ['run', 'burnex.yml']);
    assert.equal(failed.status, 1, failed.out);
    assert.match(failed.out, /collect\/merge: шаг failed/);
    const failedRun = latestRun(project);

    writeFileSync(project.path('burnex.yml'), fanout(OWN_FILES));
    gitCommit(project.root, 'свой файл на язык');
    const resumed = burnex(project, ['resume', failedRun.runId]);
    assert.equal(resumed.status, 0, resumed.out);

    const paths = latestRun(project);
    const status = readStatus(paths);
    assert.equal(readFileSync(join(treeOf(status, 'collect'), 'seen.txt'), 'utf8'), 'de.txt\nen.txt\nfr.txt\nru.txt\n');

    const shown = burnex(project, ['status', paths.runId]);
    assert.match(shown.out, /слияние деревьев в collect: translate-ru, translate-de, translate-fr \(файлов: 3\)/);

    // Слитые деревья не накладываются второй раз: их вклад едет в диффе collect.
    const applied = burnex(project, ['apply', paths.runId]);
    assert.equal(applied.status, 0, applied.out);
    assert.match(applied.out, /наложено: setup, collect/);
    assert.deepEqual(readdirSync(project.path('locales')).sort(), ['de.txt', 'en.txt', 'fr.txt', 'ru.txt']);
  });
});

function lint(document: string): Diagnostic[] {
  const project = makeProject({ 'burnex.yml': document });
  return lintPipeline(expand(project), { config: project.config, registry: builtinRegistry() });
}

function messages(diagnostics: readonly Diagnostic[], severity: Diagnostic['severity']): string[] {
  return diagnostics.filter((d) => d.severity === severity).map((d) => d.message);
}

describe('merge_trees: линт', () => {
  it('слияние матрицы по имени проходит без ошибок и без замечания о несливаемом дереве', () => {
    const diagnostics = lint(fanout(OWN_FILES));
    assert.deepEqual(messages(diagnostics, 'error'), []);
    assert.deepEqual(messages(diagnostics, 'warning').filter((m) => /никто не сливает/.test(m)), []);
  });

  it('отказывает режиму без деревьев, неизвестному имени, работе не выше по графу и тому же дереву', () => {
    const cwd = lint(pipeline(`
  a:
    steps: [{ id: s, run: [echo, a] }]
  b:
    needs: [a]
    steps: [{ id: m, merge_trees: { from: [a] } }]
`, ''));
    assert.ok(messages(cwd, 'error').some((m) => /Шаг merge_trees работы b требует отдельных деревьев, а работа идёт в режиме cwd/.test(m)), JSON.stringify(cwd));

    const wrong = lint(pipeline(`
  a:
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, a] }]
  c:
    steps: [{ id: s, run: [echo, c] }]
  b:
    needs: [a, c]
    steps: [{ id: m, merge_trees: { from: [a, nope, c, late] } }]
  late:
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, late] }]
`));
    const errors = messages(wrong, 'error');
    assert.ok(errors.some((m) => /называет nope: такой работы или матрицы нет/.test(m)), errors.join('\n'));
    assert.ok(errors.some((m) => /сливает c, а c идёт в том же дереве/.test(m)), errors.join('\n'));
    assert.ok(errors.some((m) => /сливает дерево late, а late не предшествует b по графу/.test(m)), errors.join('\n'));
    assert.ok(!errors.some((m) => /сливает дерево a|сливает a,/.test(m)), errors.join('\n'));
  });

  it('предупреждает о личном дереве, от которого зависят, но которое никто не сливает', () => {
    const unmerged = lint(pipeline(`
  translate:
    matrix: { lang: [ru, de] }
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, x] }]
  visual:
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, v] }]
  implement:
    needs: [translate, visual]
    steps: [{ id: s, run: [echo, i] }]
`));
    const warnings = unmerged.filter((d) => /никто не сливает/.test(d.message));
    assert.deepEqual(
      warnings.map((d) => [d.message, d.at]),
      [
        ['Личное дерево экземпляров матрицы translate никто не сливает: зависящие implement его файлов не увидят', 'jobs.translate.workspace.tree'],
        ['Личное дерево работы visual никто не сливает: зависящие implement его файлов не увидят', 'jobs.visual.workspace.tree'],
      ],
    );
    assert.match(warnings[0]?.hint ?? '', /merge_trees: \{ from: \[translate\] \}/);
  });

  it('не предупреждает о конечной работе, об отпочковавшейся зависящей и о сведении командой', () => {
    const quiet = (document: string): string[] =>
      lint(document).filter((d) => /никто не сливает/.test(d.message)).map((d) => d.message);

    assert.deepEqual(quiet(pipeline(`
  a:
    steps: [{ id: s, run: [echo, a] }]
  b:
    needs: [a]
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, b] }]
`)), [], 'конечная работа: её дерево — итог для burnex apply');

    assert.deepEqual(quiet(pipeline(`
  a:
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, a] }]
  b:
    needs: [a]
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, b] }]
`)), [], 'b отпочковывает своё дерево от a и видит его файлы');

    assert.deepEqual(quiet(pipeline(`
  a:
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, a] }]
  b:
    needs: [a]
    steps: [{ id: s, run: [sh, -c, 'node "$BURNEX_BIN" apply "$BURNEX_RUN_ID" --job a'] }]
`)), [], 'автор сводит дерево сам');

    assert.deepEqual(quiet(pipeline(`
  a:
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, a] }]
  report:
    needs: [a]
    workspace: { mode: cwd }
    steps: [{ id: s, run: [echo, done] }]
`)), [], 'зависящая работа в режиме cwd только отчитывается');
  });
});
