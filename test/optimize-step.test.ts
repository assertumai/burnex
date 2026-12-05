import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { parse as parseYaml } from 'yaml';

import { createAnchorer, detectAnchorKind, manifestStore } from '../src/parts/pipeline/domain/anchor/index.js';
import { createFakeBackend, initLine, resultLine } from '../src/parts/pipeline/backend/fake.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { jobLockHash, serializeLock } from '../src/parts/pipeline/document/lock.js';
import type { AgentStep, Job } from '../src/parts/pipeline/document/model.js';
import { optimizeStep } from '../src/parts/pipeline/optimize/analyze.js';
import { createSessionRegistry, executeAgentStep } from '../src/parts/pipeline/run/exec/agentStep.js';
import { runPaths } from '../src/parts/pipeline/run/journal/paths.js';
import { findStepDir, readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import { buildResumePlan, changedSince, finalAnchorOf, producedBy, readSourceRun } from '../src/parts/pipeline/run/resumePlan.js';
import { runPipeline, type RunResult } from '../src/parts/pipeline/run/runner.js';
import { computeStepKey } from '../src/parts/pipeline/run/stepKey.js';
import { BurnexError } from '../src/kernel/errors.js';
import { asAgent, makeProject, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * Сценарии требований «Настройка optimize» и «Разбор в конце шага не меняет
 * исход и ключ» спеки `session-optimize`: разбор поля, замок и ключ шага,
 * исполнение на бэкенде `fake`.
 */

function pipeline(body: string): string {
  return `version: 1\nkind: pipeline\nname: demo\n${body}`;
}

const INHERITED = pipeline(`
optimize: { history: 2 }
jobs:
  build:
    optimize: true
    steps:
      - id: generate
        agent: fake
        prompt: напиши
      - id: tidy
        agent: fake
        prompt: приберись
        optimize: false
      - id: narrow
        agent: fake
        prompt: сузь
        optimize: { when: success }
      - id: check
        run: [echo, ok]
  docs:
    steps:
      - id: describe
        agent: fake
        prompt: опиши
`);

function expand(project: Project): ReturnType<typeof expandPipeline> {
  return expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config });
}

function jobOf(project: Project, id: string): Job {
  const job = expand(project).pipeline.jobs.find((item) => item.id === id);
  assert.ok(job, `работа ${id} раскрыта`);
  return job;
}

function agentOf(job: Job, id: string): AgentStep {
  const step = job.steps.find((item) => item.id === id);
  assert.ok(step, `шаг ${id} раскрыт`);
  return asAgent(step);
}

function expandError(document: string): BurnexError {
  const project = makeProject({ 'burnex.yml': document });
  try {
    expand(project);
  } catch (error) {
    assert.ok(error instanceof BurnexError, 'отказ разбора — BurnexError');
    return error;
  }
  return assert.fail('документ принят, а должен быть отклонён');
}

describe('session-optimize: настройка optimize', () => {
  it('ближайшее объявление побеждает целиком, false снимает унаследованное, шаг run объявления не получает', () => {
    const project = makeProject({ 'burnex.yml': INHERITED });
    const build = jobOf(project, 'build');

    assert.deepEqual(agentOf(build, 'generate').optimize, { when: 'always', history: 5 });
    assert.equal(agentOf(build, 'tidy').optimize, undefined);
    assert.deepEqual(agentOf(build, 'narrow').optimize, { when: 'success', history: 5 });
    assert.ok(!('optimize' in (build.steps.find((step) => step.id === 'check') ?? {})));
    // Работа без своего объявления получает объявление корня документа.
    assert.deepEqual(agentOf(jobOf(project, 'docs'), 'describe').optimize, { when: 'always', history: 2 });
  });

  it('ключ optimize у шага run отклоняется разбором', () => {
    const error = expandError(
      pipeline(`
jobs:
  build:
    steps:
      - id: check
        run: [echo, ok]
        optimize: true
`),
    );

    assert.match(`${error.message} ${error.hint ?? ''}`, /optimize/);
  });

  it('опечатка в блоке отклоняется разбором и названа', () => {
    const error = expandError(
      pipeline(`
jobs:
  build:
    steps:
      - id: generate
        agent: fake
        prompt: напиши
        optimize: { histroy: 3 }
`),
    );

    assert.match(`${error.message} ${error.hint ?? ''}`, /histroy/);
  });

  it('значение when вне always и success и отрицательный history отклоняются', () => {
    for (const block of ['{ when: manual }', '{ history: -1 }', '{ history: 1.5 }']) {
      expandError(
        pipeline(`
jobs:
  build:
    steps:
      - id: generate
        agent: fake
        prompt: напиши
        optimize: ${block}
`),
      );
    }
  });
});

describe('session-optimize: замок и ключ шага', () => {
  const plain = INHERITED.replace('optimize: { history: 2 }\n', '')
    .replace('    optimize: true\n', '')
    .replace('        optimize: false\n', '')
    .replace('        optimize: { when: success }\n', '');

  it('действующее значение записано только в записи агентского шага; объявлений работы и корня в замке нет', () => {
    const project = makeProject({ 'burnex.yml': INHERITED });
    const lock = parseYaml(serializeLock(expand(project).pipeline)) as {
      optimize?: unknown;
      jobs: { id: string; optimize?: unknown; steps: { id: string; optimize?: unknown }[] }[];
    };

    assert.equal(lock.optimize, undefined);
    const build = lock.jobs.find((job) => job.id === 'build');
    assert.equal(build?.optimize, undefined);
    assert.deepEqual(
      build?.steps.map((step) => [step.id, step.optimize]),
      [
        ['generate', { when: 'always', history: 5 }],
        ['tidy', undefined],
        ['narrow', { when: 'success', history: 5 }],
        ['check', undefined],
      ],
    );
  });

  it('включение optimize не меняет хеш работы и ключи шагов', () => {
    assert.ok(!plain.includes('optimize'));
    // Один проект на оба раскрытия: пути файлов входят в определение работы.
    const project = makeProject({ 'burnex.yml': plain });
    const off = expand(project).pipeline;
    project.write('burnex.yml', INHERITED);
    const on = expand(project).pipeline;

    for (const id of ['build', 'docs']) {
      const jobOn = on.jobs.find((job) => job.id === id) as Job;
      const jobOff = off.jobs.find((job) => job.id === id) as Job;
      assert.equal(jobLockHash(on, jobOn), jobLockHash(off, jobOff), `хеш работы ${id}`);
      jobOn.steps.forEach((step, index) => {
        const key = (pipelineOf: typeof on, job: Job, target: typeof step): string =>
          computeStepKey({
            lockHash: jobLockHash(pipelineOf, job),
            jobId: job.id,
            step: target,
            inputsFingerprint: 'входы',
            backendCommand: 'fake',
            upstream: [],
          });
        assert.equal(key(on, jobOn, step), key(off, jobOff, jobOff.steps[index] as typeof step), `ключ шага ${id}/${step.id}`);
      });
    }
  });
});

interface Bed {
  readonly project: Project;
  readonly runsRoot: string;
}

function bed(document: string): Bed {
  return { project: makeProject({ 'burnex.yml': document }), runsRoot: tempDir('runs-') };
}

function readLine(id: string, path: string): string {
  return JSON.stringify({
    type: 'assistant',
    message: { id: `msg-${id}`, content: [{ type: 'tool_use', id, name: 'Read', input: { file_path: path } }] },
  });
}

const SESSION_LINES = [
  initLine({ cwd: '/work' }),
  readLine('a', '/work/a.md'),
  readLine('b', '/work/a.md'),
  resultLine({ text: 'готово' }),
];

async function run(b: Bed, options: { exitCode?: number; resume?: Parameters<typeof runPipeline>[0]['resume'] } = {}): Promise<RunResult> {
  const backend = createFakeBackend({ lines: SESSION_LINES, exitCode: options.exitCode ?? 0 });
  return runPipeline({
    expanded: expand(b.project),
    config: { ...b.project.config, runs: { ...b.project.config.runs, root: b.runsRoot } },
    projectRoot: b.project.root,
    cwd: b.project.root,
    adapterFor: () => backend.adapter,
    ...(options.resume === undefined ? {} : { resume: options.resume }),
  });
}

function optimizeDir(result: RunResult, job: string, step: string): string {
  const dir = findStepDir(result.journal.paths, job, step);
  assert.ok(dir, `каталог шага ${job}/${step} найден`);
  return join(dir, 'optimize');
}

const ONE_STEP = (optimize: string): string =>
  pipeline(`
jobs:
  build:
    inputs: [burnex.yml]
    steps:
      - id: generate
        agent: fake
        prompt: напиши
${optimize}
`);

describe('session-optimize: разбор в конце шага', () => {
  it('шаг с optimize разобран после последней попытки: в каталоге шага trace.json, candidates.json и report.md', async () => {
    const result = await run(bed(ONE_STEP('        optimize: true')));

    assert.equal(result.status, 'success');
    const dir = optimizeDir(result, 'build', 'generate');
    assert.deepEqual(readdirSync(dir).sort(), ['candidates.json', 'report.md', 'trace.json']);
    const trace = JSON.parse(readFileSync(join(dir, 'trace.json'), 'utf8')) as { format: string; calls: unknown[] };
    assert.equal(trace.format, 'claude');
    assert.equal(trace.calls.length, 2);
  });

  it('шаг без настройки не разбирается', async () => {
    const result = await run(bed(ONE_STEP('')));

    assert.equal(result.status, 'success');
    assert.ok(!existsSync(optimizeDir(result, 'build', 'generate')));
  });

  it('when: success при отказе шага — каталога optimize у шага нет, а при always он есть', async () => {
    const onSuccess = await run(bed(ONE_STEP('        optimize: { when: success }')), { exitCode: 1 });
    assert.equal(onSuccess.status, 'failed');
    assert.ok(!existsSync(optimizeDir(onSuccess, 'build', 'generate')));

    const always = await run(bed(ONE_STEP('        optimize: true')), { exitCode: 1 });
    assert.equal(always.status, 'failed');
    assert.ok(existsSync(join(optimizeDir(always, 'build', 'generate'), 'report.md')));
  });

  it('включение на готовом пайплайне: шаги переиспользуются по ключу и не разбираются', async () => {
    const b = bed(ONE_STEP(''));
    const first = await run(b);
    assert.equal(first.status, 'success');

    b.project.write('burnex.yml', ONE_STEP('        optimize: true').replace('jobs:', 'optimize: true\njobs:'));
    const expanded = expand(b.project);
    const anchorKind = detectAnchorKind(b.project.root, undefined);
    const anchorer = createAnchorer({
      dir: b.project.root,
      stateDir: tempDir('plan-'),
      kind: anchorKind,
      scope: 'plan',
      readStores: [manifestStore(first.journal.paths.anchors)],
    });
    const source = readSourceRun(first.journal.paths);
    const plan = buildResumePlan({
      expanded,
      config: b.project.config,
      source,
      changed: changedSince(anchorer, finalAnchorOf(source.status, anchorKind), anchorer.capture()),
      cwd: b.project.root,
      producedPaths: (step) => producedBy(anchorer, step),
    });
    anchorer.dispose();

    const second = await run(b, { resume: { plan, source } });

    assert.equal(second.status, 'success');
    const step = readStatus(second.journal.paths).jobs[0]?.steps[0];
    assert.equal(step?.reused_from, first.journal.paths.runId);
    assert.ok(!existsSync(optimizeDir(second, 'build', 'generate')));
    assert.ok(!existsSync(optimizeDir(first, 'build', 'generate')));
  });

  it('шаг-продолжение (признак от исполнения): cache_rewrite не выдвигается, хотя записи шага на диске ещё нет', () => {
    const message = (id: string, write: number, read: number): string =>
      JSON.stringify({
        type: 'assistant',
        message: {
          id: `msg-${id}`,
          content: [{ type: 'tool_use', id, name: 'Read', input: { file_path: `/work/${id}.md` } }],
          usage: { input_tokens: 10, cache_read_input_tokens: read, cache_creation_input_tokens: write, output_tokens: 1 },
        },
      });
    const classes = (continued: boolean | undefined): string[] => {
      const stepDir = join(tempDir('optimize-continued-'), 'jobs', 'build', 'steps', '01-generate');
      mkdirSync(stepDir, { recursive: true });
      // Второе сообщение записало в кеш почти весь вход и ничего не прочитало.
      writeFileSync(
        join(stepDir, 'stdout.log'),
        [initLine({ cwd: '/work' }), message('a', 5000, 0), message('b', 5200, 0), resultLine({ text: 'готово' })].map((line) => `${line}\n`).join(''),
      );
      const outcome = optimizeStep({
        paths: runPaths(tempDir('runs-'), 'key', '2026-01-01T00-00-00Z-aaaaaa'),
        jobId: 'build',
        stepId: 'generate',
        stepDir,
        history: 0,
        sessionId: 'сессия',
        ...(continued === undefined ? {} : { continued }),
      });
      assert.equal(outcome.error, undefined);
      const file = JSON.parse(readFileSync(join(stepDir, 'optimize', 'candidates.json'), 'utf8')) as { candidates: { class: string }[] };
      return file.candidates.map((candidate) => candidate.class);
    };

    assert.ok(classes(undefined).includes('cache_rewrite'));
    assert.ok(classes(false).includes('cache_rewrite'));
    assert.ok(!classes(true).includes('cache_rewrite'));
  });

  it('отказ разбора: шаг остаётся success, а причина записана в optimize/report.md', async () => {
    // Сам разбор не бросает: на месте потока каталог — чтение отказывает.
    const stepDir = join(tempDir('optimize-broken-'), 'jobs', 'build', 'steps', '01-generate');
    mkdirSync(join(stepDir, 'stdout.log'), { recursive: true });
    const outcome = optimizeStep({
      paths: runPaths(tempDir('runs-'), 'key', '2026-01-01T00-00-00Z-aaaaaa'),
      jobId: 'build',
      stepId: 'generate',
      stepDir,
      history: 5,
    });

    assert.match(outcome.error ?? '', /EISDIR/);
    assert.match(readFileSync(join(stepDir, 'optimize', 'report.md'), 'utf8'), /## Ошибки разбора\n\n- Разбор не завершён: .*EISDIR/);

    // И что бы ни случилось сверх того, исход шага от разбора не зависит.
    const dir = tempDir('optimize-throw-');
    const backend = createFakeBackend({ lines: [resultLine({ text: 'готово' })] });
    let called = 0;
    const result = await executeAgentStep({
      step: {
        kind: 'agent',
        id: 'generate',
        index: 1,
        env: {},
        context: [],
        contextInherit: true,
        contextExclude: [],
        timeoutMs: 5_000,
        expect: [],
        attempts: { max: 1, escalation: [] },
        agent: 'fake',
        session: 'default',
        prompt: 'напиши',
        optimize: { when: 'always', history: 5 },
      } as AgentStep,
      adapter: backend.adapter,
      cwd: dir,
      stepDir: dir,
      sessions: createSessionRegistry(),
      buildPrompt: () => 'промпт',
      env: () => ({ PATH: process.env.PATH ?? '' }),
      optimize: () => {
        called += 1;
        throw new Error('разбор упал');
      },
    });

    assert.equal(called, 1);
    assert.equal(result.status, 'success');
  });
});
