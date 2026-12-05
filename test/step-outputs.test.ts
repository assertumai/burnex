import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import { createAnchorer, detectAnchorKind, manifestStore } from '../src/parts/pipeline/domain/anchor/index.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { readsStepOutputs, resolveLate, resolveLateStep } from '../src/parts/pipeline/document/late.js';
import { lintPipeline, type Diagnostic } from '../src/parts/pipeline/domain/lint.js';
import { findStepDir, readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import {
  buildResumePlan,
  changedSince,
  finalAnchorOf,
  parseFrom,
  producedBy,
  readSourceRun,
} from '../src/parts/pipeline/run/resumePlan.js';
import { runPipeline, type RunResult } from '../src/parts/pipeline/run/runner.js';
import { BurnexError } from '../src/kernel/errors.js';
import { asRun, makeProject, testBaseEnv, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

const COUNT_SCHEMA = JSON.stringify({
  type: 'object',
  required: ['lang', 'words'],
  properties: { lang: { type: 'string' }, words: { type: 'integer' } },
  additionalProperties: false,
});

function project(steps: string): Project {
  return makeProject({
    'schemas/count.json': COUNT_SCHEMA,
    'burnex.yml': `version: 1
kind: pipeline
name: steps-out
budget: { wallclock: 10m }
defaults: { session: per_step }
jobs:
  g:
    steps:
${steps}`,
  });
}

function expand(p: Project) {
  return expandPipeline({ pipelinePath: p.path('burnex.yml'), config: p.config });
}

function lint(p: Project): Diagnostic[] {
  return lintPipeline(expand(p), { config: p.config });
}

const PRODUCER = `      - id: count
        run: [sh, -c, 'echo "{\\"lang\\":\\"ru\\",\\"words\\":3}"']
        output_schema: schemas/count.json`;

describe('steps.<шаг>.output: линт', () => {
  it('принимает ссылку на объявленное поле шага выше', () => {
    const p = project(`${PRODUCER}
      - id: report
        run: [echo, "\${steps.count.output.lang}", "\${steps.count.output.words}"]
`);
    assert.deepEqual(lint(p).filter((d) => d.severity === 'error'), []);
  });

  it('называет отсутствующий шаг, шаг ниже, шаг без выхода и необъявленное поле', () => {
    const p = project(`      - id: plain
        run: [echo, hi]
${PRODUCER}
      - id: report
        run:
          - echo
          - "\${steps.cuont.output.lang}"
          - "\${steps.later.output.x}"
          - "\${steps.plain.output.x}"
          - "\${steps.count.output.langg}"
          - "\${steps.count.status}"
      - id: later
        run: [echo, "\${steps.later.output.x}"]
        output_schema: schemas/count.json
`);
    const messages = lint(p)
      .filter((d) => d.severity === 'error')
      .map((d) => `${d.message} | ${d.hint ?? ''}`);
    const expected = [
      /шага cuont в работе g нет \| Возможно, имелось в виду «count»/,
      /steps\.later\.output\.x — шаг later идёт ниже/,
      /steps\.plain\.output\.x — шаг plain структурированного выхода не даёт \| Объявите шагу plain output_schema/,
      /схема выхода шага count не объявляет поле «langg» \| Возможно, имелось в виду «lang»/,
      /у шага доступен только выход/,
      /Шаг g\/later подставляет steps\.later\.output\.x — шаг later идёт этим же шагом/,
    ];
    for (const pattern of expected) {
      assert.ok(messages.some((message) => pattern.test(message)), `${pattern}\n${messages.join('\n')}`);
    }
    assert.equal(messages.length, expected.length, messages.join('\n'));
  });

  it('отклоняет выход шага вне полей шага и в строковой форме run', () => {
    const p = makeProject({
      'schemas/count.json': COUNT_SCHEMA,
      'burnex.yml': `version: 1
kind: pipeline
name: steps-out
budget: { wallclock: 10m }
jobs:
  g:
    env: { X: "\${steps.count.output.lang}" }
    steps:
${PRODUCER}
      - id: report
        run: echo \${steps.count.output.lang}
`,
    });
    const messages = lint(p)
      .filter((d) => d.severity === 'error')
      .map((d) => d.message);
    assert.ok(messages.some((m) => /Работа g подставляет steps\.count\.output\.lang вне шага/.test(m)), messages.join('\n'));
    assert.ok(messages.some((m) => /подставляет вывод шага в строковую форму run/.test(m)), messages.join('\n'));
  });
});

describe('steps.<шаг>.output: позднее раскрытие', () => {
  it('оставляет шаг, читающий выходы шагов, нераскрытым до его исполнения', () => {
    const p = project(`${PRODUCER}
      - id: report
        run: [echo, "\${run.id}", "\${steps.count.output.lang}", "$\${steps.count.output.lang}"]
      - id: escaped
        run: [echo, "$\${steps.count.output.lang}"]
`);
    const job = expand(p).pipeline.jobs[0]!;
    const scope = { jobs: {}, run: { id: 'r1', dir: '/d', workspace: '/w', scratch: '/s' }, env: {} };
    const late = resolveLate(job, scope);
    assert.equal(readsStepOutputs(job.steps[1]!), true);
    assert.equal(readsStepOutputs(job.steps[2]!), false, 'экранированная ссылка — литерал');
    assert.deepEqual(asRun(late.steps[1]!).command, ['echo', '${run.id}', '${steps.count.output.lang}', '$${steps.count.output.lang}']);
    assert.deepEqual(asRun(late.steps[2]!).command, ['echo', '${steps.count.output.lang}']);

    const step = resolveLateStep(job, job.steps[1]!, 1, { ...scope, steps: { count: { output: { lang: 'ru', words: 3 } } } });
    assert.deepEqual(asRun(step).command, ['echo', 'r1', 'ru', '${steps.count.output.lang}']);

    assert.throws(
      () => resolveLateStep(job, job.steps[1]!, 1, { ...scope, steps: {} }),
      (error: unknown) =>
        error instanceof BurnexError &&
        /steps\.count\.output\.lang не определена/.test(error.message) &&
        /Шаг count к этому моменту не дал структурированного выхода/.test(error.hint ?? ''),
    );
  });
});

describe('steps.<шаг>.output: исполнение и возобновление', () => {
  async function run(p: Project, runsRoot: string, resume?: { from: string; source: RunResult }): Promise<RunResult> {
    const expanded = expand(p);
    let plan;
    if (resume !== undefined) {
      const anchorKind = detectAnchorKind(p.root, undefined);
      const anchorer = createAnchorer({
        dir: p.root,
        stateDir: tempDir('plan-'),
        kind: anchorKind,
        scope: 'plan',
        readStores: [manifestStore(resume.source.journal.paths.anchors)],
      });
      const source = readSourceRun(resume.source.journal.paths);
      plan = buildResumePlan({
        expanded,
        config: p.config,
        source,
        changed: changedSince(anchorer, finalAnchorOf(source.status, anchorKind), anchorer.capture()),
        cwd: p.root,
        producedPaths: (step) => producedBy(anchorer, step),
        from: parseFrom(resume.from),
      });
      anchorer.dispose();
    }
    return runPipeline({
      expanded,
      config: { ...p.config, runs: { ...p.config.runs, root: runsRoot } },
      projectRoot: p.root,
      cwd: p.root,
      baseEnv: testBaseEnv(),
      ...(plan === undefined || resume === undefined
        ? {}
        : { resume: { plan, source: readSourceRun(resume.source.journal.paths) } }),
    });
  }

  function stdout(result: RunResult, step: string): string {
    const dir = findStepDir(result.journal.paths, 'g', step);
    assert.ok(dir !== undefined, `нет каталога шага ${step}`);
    return readFileSync(`${dir}/stdout.log`, 'utf8');
  }

  it('подставляет выход шага выше — и переиспользованного при возобновлении', async () => {
    const p = project(`${PRODUCER}
      - id: report
        run: [echo, "язык \${steps.count.output.lang}, слов \${steps.count.output.words}"]
`);
    const runsRoot = tempDir('runs-');
    const first = await run(p, runsRoot);
    assert.equal(first.status, 'success');
    assert.equal(stdout(first, 'report'), 'язык ru, слов 3\n');

    const resumed = await run(p, runsRoot, { from: 'g/report', source: first });
    assert.equal(resumed.status, 'success');
    const records = readStatus(resumed.journal.paths).jobs[0]!.steps;
    assert.equal(records[0]?.reused_from, first.journal.paths.runId, 'count переиспользован');
    assert.equal(records[1]?.reused_from, undefined, 'report исполнен заново');
    assert.equal(stdout(resumed, 'report'), 'язык ru, слов 3\n', 'выход перенесён из исходного прогона');
  });

  it('отказывает работой, когда шаг выше выхода не дал', async () => {
    const p = makeProject({
      'schemas/open.json': JSON.stringify({ type: 'object' }),
      'burnex.yml': `version: 1
kind: pipeline
name: steps-out
jobs:
  g:
    steps:
      - id: count
        run: [sh, -c, 'echo "{}"']
        output_schema: schemas/open.json
      - id: report
        run: [echo, "\${steps.count.output.lang}"]
`,
    });
    const result = await run(p, tempDir('runs-'));
    assert.equal(result.status, 'failed');
    const job = readStatus(result.journal.paths).jobs[0]!;
    assert.match(job.reason ?? '', /шаг report: подстановку раскрыть не удалось: Подстановка steps\.count\.output\.lang не определена/);
    assert.equal(job.steps.length, 1, 'шаг report не запускался');
  });
});
