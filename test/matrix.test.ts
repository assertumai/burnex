import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { readLockJobs } from '../src/parts/pipeline/document/lockRead.js';
import { serializeLock } from '../src/parts/pipeline/document/lock.js';
import { MATRIX_MAX_INSTANCES } from '../src/parts/pipeline/document/matrix.js';
import { locateAt } from '../src/parts/pipeline/document/position.js';
import { lintPipeline, type Diagnostic } from '../src/parts/pipeline/domain/lint.js';
import { readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import { runPipeline, type RunResult } from '../src/parts/pipeline/run/runner.js';
import { BurnexError } from '../src/kernel/errors.js';
import { layoutJobs } from '../src/parts/ui/graph.js';
import { asAgent, asRun, gitCommit, gitInit, makeProject, testBaseEnv, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

function expand(project: Project, inputs?: Record<string, string>) {
  return expandPipeline({
    pipelinePath: project.path('burnex.yml'),
    config: project.config,
    ...(inputs === undefined ? {} : { inputs }),
  });
}

function lint(project: Project, inputs?: Record<string, string>): Diagnostic[] {
  return lintPipeline(expand(project, inputs), { config: project.config });
}

function expandError(project: Project, inputs?: Record<string, string>): BurnexError {
  try {
    expand(project, inputs);
  } catch (error) {
    assert.ok(error instanceof BurnexError, String(error));
    return error;
  }
  assert.fail('раскрытие должно было отказать');
}

function pipeline(jobs: string, head = ''): Project {
  return makeProject({
    'burnex.yml': `version: 1
kind: pipeline
name: fan
budget: { wallclock: 10m }
${head}
jobs:
${jobs}`,
  });
}

describe('matrix: раскрытие', () => {
  it('размножает работу по декартову произведению осей, экземпляры встают на её место', () => {
    const project = pipeline(`
  prepare:
    steps: [{ id: a, run: [echo, a] }]
  build:
    needs: [prepare]
    matrix:
      lang: [en, ru]
      size: [375, 768]
    steps:
      - id: b
        run: [echo, "\${matrix.lang}", "\${matrix.size}"]
  done:
    needs: [build]
    steps: [{ id: c, run: [echo, c] }]
`);
    const { pipeline: expanded } = expand(project);
    assert.deepEqual(
      expanded.jobs.map((job) => job.id),
      ['prepare', 'build-en-375', 'build-en-768', 'build-ru-375', 'build-ru-768', 'done'],
    );
    const instance = expanded.jobs[2];
    assert.deepEqual(instance?.matrix, { of: 'build', values: { lang: 'en', size: '768' } });
    assert.deepEqual(asRun(instance!.steps[0]!).command, ['echo', 'en', '768']);
    assert.deepEqual(instance?.needs, ['prepare']);
    assert.deepEqual(
      expanded.jobs.at(-1)?.needs,
      ['build-en-375', 'build-en-768', 'build-ru-375', 'build-ru-768'],
      'needs по имени матрицы — все её экземпляры',
    );
  });

  it('берёт значения оси из входа пайплайна строкой через запятую', () => {
    const project = pipeline(
      `
  translate:
    matrix: { lang: "\${inputs.langs}" }
    steps: [{ id: a, run: [echo, "\${matrix.lang}"] }]
`,
      'inputs:\n  langs: { type: string, default: "en, ru" }',
    );
    assert.deepEqual(expand(project).pipeline.jobs.map((job) => job.id), ['translate-en', 'translate-ru']);
    assert.deepEqual(
      expand(project, { langs: 'es,de,fr' }).pipeline.jobs.map((job) => job.id),
      ['translate-es', 'translate-de', 'translate-fr'],
      '--input меняет состав экземпляров',
    );
    const empty = expandError(project, { langs: ' , ' });
    assert.match(empty.message, /Ось матрицы пуста/);
  });

  it('подставляет оси в prompt, env, display, lane и needs экземпляра', () => {
    const project = pipeline(`
  write:
    matrix: { lang: [en, ru] }
    lane: \${matrix.lang}
    data: [title]
    display: { title: "\${jobs.write.data.title}" }
    env: { LANG_CODE: "\${matrix.lang}" }
    steps:
      - id: a
        agent: claude
        prompt: Переведи на \${matrix.lang}
  check:
    matrix: { lang: [en, ru] }
    needs: ["write-\${matrix.lang}"]
    steps: [{ id: c, run: [echo, "\${matrix.lang}"] }]
`);
    const jobs = new Map(expand(project).pipeline.jobs.map((job) => [job.id, job]));
    const ru = jobs.get('write-ru');
    assert.equal(ru?.lane, 'ru');
    assert.equal(ru?.env['LANG_CODE'], 'ru');
    assert.equal(asAgent(ru!.steps[0]!).prompt, 'Переведи на ru');
    assert.deepEqual(ru?.display, { title: '${jobs.write-ru.data.title}' }, 'самоссылка подписи — на сам экземпляр');
    assert.deepEqual(jobs.get('check-ru')?.needs, ['write-ru'], 'попарная связь экземпляров');
    assert.equal(lint(project).filter((d) => d.severity === 'error').length, 0);
  });

  it('передаёт оси файлу работы только через with', () => {
    const project = pipeline(`
  translate:
    uses: ./jobs/translate.yml
    matrix: { lang: [en, ru] }
    with: { lang: "\${matrix.lang}" }
`);
    project.write(
      'jobs/translate.yml',
      'version: 1\nkind: job\nparams:\n  lang: { type: string, required: true }\nsteps:\n  - id: a\n    run: [echo, "${params.lang}"]\n',
    );
    const jobs = expand(project).pipeline.jobs;
    assert.deepEqual(jobs.map((job) => asRun(job.steps[0]!).command), [['echo', 'en'], ['echo', 'ru']]);

    project.write(
      'jobs/translate.yml',
      'version: 1\nkind: job\nparams:\n  lang: { type: string, required: true }\nsteps:\n  - id: a\n    run: [echo, "${matrix.lang}"]\n',
    );
    const error = expandError(project);
    assert.match(error.message, /Неизвестное пространство подстановки: matrix/);
    assert.match(error.hint ?? '', /Файлу работы недоступны оси матрицы/);
  });

  it('называет оси при опечатке и отказывает matrix вне матрицы', () => {
    const typo = pipeline(`
  a:
    matrix: { lang: [en] }
    steps: [{ id: s, run: [echo, "\${matrix.langg}"] }]
`);
    assert.match(expandError(typo).hint ?? '', /объявляет оси: lang/);

    const outside = pipeline(`
  a:
    steps: [{ id: s, run: [echo, "\${matrix.lang}"] }]
`);
    assert.match(expandError(outside).hint ?? '', /только у работы, объявившей matrix/);
  });

  it('отказывает недопустимым значениям, повторам, совпадению идентификаторов и пределу', () => {
    const unsafe = expandError(pipeline(`
  a:
    matrix: { lang: [en-US] }
    steps: [{ id: s, run: [echo, x] }]
`));
    assert.match(unsafe.message, /Значение «en-US» оси lang работы a не годится в идентификатор/);
    assert.equal(unsafe.at, 'jobs.a.matrix.lang');

    assert.match(
      expandError(pipeline(`
  a:
    matrix: { lang: [en, en] }
    steps: [{ id: s, run: [echo, x] }]
`)).message,
      /повторяется/,
    );

    const collision = expandError(pipeline(`
  a-en:
    steps: [{ id: s, run: [echo, x] }]
  a:
    matrix: { lang: [en] }
    steps: [{ id: s, run: [echo, x] }]
`));
    assert.match(collision.message, /Экземпляр a-en матрицы a совпадает по идентификатору: работа a-en/);

    const values = Array.from({ length: MATRIX_MAX_INSTANCES + 1 }, (_, index) => `v${index}`).join(', ');
    const tooMany = expandError(pipeline(`
  a:
    matrix: { n: [${values}] }
    steps: [{ id: s, run: [echo, x] }]
`));
    assert.match(tooMany.message, new RegExp(`даёт ${MATRIX_MAX_INSTANCES + 1} экземпляров — больше предела ${MATRIX_MAX_INSTANCES}`));

    assert.match(
      expandError(pipeline(`
  a:
    matrix: { Lang: [en] }
    steps: [{ id: s, run: [echo, x] }]
`)).message,
      /Ось матрицы «Lang» работы a — недопустимое имя/,
    );
    assert.match(
      expandError(pipeline(`
  a:
    matrix: {}
    steps: [{ id: s, run: [echo, x] }]
`)).message,
      /пустую матрицу/,
    );
  });

  it('не размножает работу списком, известным только в прогоне', () => {
    const error = expandError(pipeline(`
  plan:
    steps: [{ id: s, run: [echo, x] }]
  a:
    needs: [plan]
    matrix: { lang: "\${jobs.plan.output.langs}" }
    steps: [{ id: s, run: [echo, x] }]
`));
    assert.match(error.message, /известное только в прогоне/);
  });

  it('отказывает session_group и inherit по имени матрицы; участники loops раскрываются', () => {
    assert.match(
      expandError(pipeline(`
  a:
    matrix: { lang: [en, ru] }
    session_group: g
    steps: [{ id: s, run: [echo, x] }]
`)).message,
      /matrix вместе с session_group/,
    );

    const inherit = expandError(
      pipeline(
        `
  a:
    matrix: { lang: [en, ru] }
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, x] }]
  b:
    needs: [a]
    workspace: { tree: own, inherit: a }
    steps: [{ id: s, run: [echo, x] }]
`,
        'workspace: { mode: worktree }',
      ),
    );
    assert.match(inherit.message, /наследует дерево матрицы a, а не одного экземпляра/);
    assert.match(inherit.hint ?? '', /a-en, a-ru/);

    const looped = pipeline(
      `
  check:
    matrix: { lang: [en, ru] }
    steps: [{ id: s, run: [echo, x] }]
  fix:
    needs: [check]
    on: failure
    steps: [{ id: s, run: [echo, x] }]
`,
      'loops:\n  qa:\n    jobs: [check, fix]\n    max_iterations: 2',
    );
    assert.deepEqual(expand(looped).pipeline.loops[0]?.jobs, ['check-en', 'check-ru', 'fix']);
  });

  it('несёт отметку экземпляра в замок, и замок её читает', () => {
    const project = pipeline(`
  a:
    matrix: { lang: [en, ru] }
    steps: [{ id: s, run: [echo, x] }]
`);
    const path = join(tempDir('lock-'), 'pipeline.lock.yml');
    writeFileSync(path, serializeLock(expand(project).pipeline));
    assert.match(readFileSync(path, 'utf8'), /matrix:\n\s+of: a\n\s+values:\n\s+lang: ru/);
    assert.deepEqual(
      readLockJobs(path).map((job) => job.matrix),
      [
        { of: 'a', values: { lang: 'en' } },
        { of: 'a', values: { lang: 'ru' } },
      ],
    );
  });

  it('указывает место экземпляра в файле — на работу с матрицей', () => {
    const project = pipeline(`
  build:
    steps: [{ id: s, run: [echo, x] }]
  build-x:
    matrix: { lang: [en] }
    steps: [{ id: s, run: [echo, x] }]
`);
    const file = project.path('burnex.yml');
    assert.deepEqual(locateAt(file, 'jobs.build-x-en.steps.0'), { line: 12, column: 13 });
    assert.deepEqual(locateAt(file, 'jobs.build.steps.0'), { line: 9, column: 13 });
  });
});

describe('matrix: линт', () => {
  it('объясняет ссылку на выход по имени матрицы', () => {
    const project = pipeline(`
  translate:
    matrix: { lang: [en, ru] }
    steps: [{ id: s, run: [echo, x] }]
  package:
    needs: [translate]
    if: "jobs.translate.status == 'success'"
    steps: [{ id: s, run: [echo, "\${jobs.translate.output.x}"] }]
`);
    const errors = lint(project).filter((d) => d.severity === 'error');
    assert.equal(errors.length, 2, JSON.stringify(errors, null, 2));
    for (const error of errors) {
      assert.match(error.hint ?? '', /translate — матрица: её выход, статус и данные есть только у экземпляров \(translate-en, translate-ru\)/);
    }
  });

  it('одно замечание на матрицу в общем дереве при concurrency > 1 и ни одного попарного', () => {
    const shared = pipeline(
      `
  a:
    matrix: { lang: [en, ru, es] }
    steps: [{ id: s, run: [echo, x] }]
`,
      'workspace: { mode: worktree }\nconcurrency: 3',
    );
    const warnings = lint(shared).filter((d) => d.severity === 'warning');
    const matrixWarnings = warnings.filter((d) => /матрицы a/.test(d.message));
    assert.equal(matrixWarnings.length, 1, JSON.stringify(warnings, null, 2));
    assert.match(matrixWarnings[0]!.message, /Экземпляры матрицы a \(3\) делят дерево main и исполняются по очереди, хотя concurrency: 3/);
    assert.match(matrixWarnings[0]!.hint ?? '', /tree: own/);
    assert.equal(matrixWarnings[0]!.at, 'jobs.a.matrix');
    assert.equal(warnings.filter((d) => /делят дерево main, но не связаны/.test(d.message)).length, 0);

    const own = pipeline(
      `
  a:
    matrix: { lang: [en, ru, es] }
    workspace: { tree: own }
    steps: [{ id: s, run: [echo, x] }]
`,
      'workspace: { mode: worktree }\nconcurrency: 3',
    );
    assert.equal(lint(own).filter((d) => /матриц/.test(d.message)).length, 0);

    const serial = pipeline(
      `
  a:
    matrix: { lang: [en, ru] }
    steps: [{ id: s, run: [echo, x] }]
`,
      'workspace: { mode: worktree }',
    );
    assert.equal(lint(serial).filter((d) => /матриц/.test(d.message)).length, 0, 'concurrency: 1 — очередь ожидаема');
  });

  it('подсказывает подстановку оси в условии if', () => {
    const project = pipeline(`
  a:
    matrix: { lang: [en, ru] }
    if: "matrix.lang != 'ru'"
    steps: [{ id: s, run: [echo, x] }]
`);
    const error = lint(project).find((d) => /Неизвестное пространство matrix/.test(d.message));
    assert.match(error?.hint ?? '', /'\$\{matrix\.lang\}' != 'ru'/);

    const fixed = pipeline(`
  a:
    matrix: { lang: [en, ru] }
    if: "'\${matrix.lang}' != 'ru'"
    steps: [{ id: s, run: [echo, x] }]
`);
    assert.deepEqual(
      expand(fixed).pipeline.jobs.map((job) => job.if),
      ["'en' != 'ru'", "'ru' != 'ru'"],
    );
    assert.equal(lint(fixed).filter((d) => d.severity === 'error').length, 0);
  });
});

describe('matrix: граф витрины', () => {
  it('переносит имя матрицы в узлы экземпляров', () => {
    const graph = layoutJobs([
      { id: 'a-en', needs: [], matrix: 'a' },
      { id: 'a-ru', needs: [], matrix: 'a' },
      { id: 'b', needs: ['a-en', 'a-ru'] },
    ]);
    assert.deepEqual(
      graph.nodes.map((node) => [node.id, node.column, node.row, node.matrix]),
      [
        ['a-en', 0, 0, 'a'],
        ['a-ru', 0, 1, 'a'],
        ['b', 1, 0, undefined],
      ],
    );
  });
});

describe('matrix: исполнение', () => {
  async function run(project: Project): Promise<RunResult> {
    return runPipeline({
      expanded: expand(project),
      config: { ...project.config, runs: { ...project.config.runs, root: tempDir('runs-') } },
      projectRoot: project.root,
      cwd: project.root,
      baseEnv: testBaseEnv(),
    });
  }

  it('исполняет экземпляры в своих деревьях параллельно, а needs ждёт их все', async () => {
    const marks = tempDir('marks-');
    const project = makeProject({
      'burnex.yml': `version: 1
kind: pipeline
name: fan
workspace: { mode: worktree }
concurrency: 3
jobs:
  translate:
    matrix: { lang: [en, ru, es] }
    workspace: { tree: own }
    steps:
      - id: write
        # Экземпляр ждёт, пока стартуют все три: без параллельности он не дождался бы.
        run: [sh, -c, 'touch "$0/started-$1"; for i in $(seq 1 200); do n=$(ls "$0" | grep -c started); [ "$n" -ge 3 ] && break; sleep 0.05; done; [ "$n" -ge 3 ] && echo "$1" > lang.txt', "${marks}", "\${matrix.lang}"]
        expect: [{ exit_code: 0 }]
  package:
    needs: [translate]
    steps:
      - id: zip
        run: [sh, -c, 'test "$0 $1 $2" = "success success success"', "\${jobs.translate-en.status}", "\${jobs.translate-ru.status}", "\${jobs.translate-es.status}"]
        expect: [{ exit_code: 0 }]
`,
    });
    gitInit(project.root);
    gitCommit(project.root, 'init');

    const result = await run(project);
    const status = readStatus(result.journal.paths);
    assert.equal(result.status, 'success', JSON.stringify(status.jobs.map((job) => [job.id, job.status, job.reason])));
    assert.deepEqual(
      status.jobs.map((job) => job.id),
      ['translate-en', 'translate-ru', 'translate-es', 'package'],
    );
    const trees = new Set(status.jobs.filter((job) => job.id !== 'package').map((job) => job.workspace?.path));
    assert.equal(trees.size, 3, 'у каждого экземпляра своё дерево');
  });
});
