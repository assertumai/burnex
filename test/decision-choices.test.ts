import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { ExitCode } from '../src/kernel/errors.js';
import { builtinRegistry } from '../src/parts/builtin.js';
import { runDecideCommand } from '../src/parts/pipeline/commands/decide.js';
import type { StepKindDecisionRequest, StepKindInput } from '../src/parts/pipeline/contract.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { lintPipeline } from '../src/parts/pipeline/domain/lint.js';
import { validateDecision } from '../src/parts/pipeline/run/decision.js';
import { projectKey, runPaths, type RunPaths } from '../src/parts/pipeline/run/journal/paths.js';
import { readEvents, readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import type { AwaitingDecision } from '../src/parts/pipeline/run/journal/schema.js';
import { writeDecisionRecord } from '../src/parts/pipeline/run/journal/writer.js';
import { runPipeline, type RunResult } from '../src/parts/pipeline/run/runner.js';
import { lintDecisionFields, resolveChoices } from '../src/parts/pipeline/steps/decision/fields.js';
import { stepDecisionContribution } from '../src/parts/pipeline/steps/decision/index.js';
import { makeProject, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

const SITE = { file: 'burnex.yml', at: 'jobs.pick.steps.0.decision', cwd: '/tmp' };

async function waitUntil(predicate: () => boolean, timeoutMs = 30_000): Promise<void> {
  const started = Date.now();
  while (!predicate()) {
    if (Date.now() - started > timeoutMs) throw new Error('условие не выполнилось вовремя');
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

/** Концепции выше по графу: командный шаг со схемой выхода печатает список объектов. */
const CONCEPTS_SCHEMA = JSON.stringify({
  type: 'object',
  properties: {
    concepts: {
      type: 'array',
      items: {
        type: 'object',
        properties: { id: { type: 'string' }, label: { type: 'string' }, pitch: { type: 'string' } },
        required: ['id'],
      },
    },
    title: { type: 'string' },
  },
  required: ['concepts'],
});

const CONCEPTS = JSON.stringify({
  concepts: [
    { id: 'neon', label: 'Neon Drift', description: 'гонки в неоне', pitch: 'быстро и ярко' },
    { id: 'moss', label: 'Moss Garden', pitch: 'тихо и медленно' },
  ],
  title: 'концепции',
});

function upstreamPipeline(choices = '${jobs.ideas.output.concepts}'): string {
  return `
version: 1
kind: pipeline
name: выбор-варианта
jobs:
  ideas:
    output: { from: draft }
    steps:
      - id: draft
        run: [printf, '%s', '${CONCEPTS}']
        output_schema: ./concepts.json
  pick:
    needs: [ideas]
    output: { from: ask }
    steps:
      - id: ask
        decision:
          prompt: Какую концепцию строим?
          choices: ${choices}
          outcomes:
            build: continue
            stop: { effect: reject }
  build:
    needs: [pick]
    steps:
      - id: check
        run: [test, '\${jobs.pick.output.choice}:\${jobs.pick.output.choice_item.pitch}', '=', 'moss:тихо и медленно']
        expect: [{ exit_code: 0 }]
`;
}

async function startRun(project: Project, runsRoot: string): Promise<{ promise: Promise<RunResult>; paths: RunPaths }> {
  const registry = builtinRegistry();
  const promise = runPipeline({
    expanded: expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config, registry }),
    config: { ...project.config, runs: { ...project.config.runs, root: runsRoot } },
    projectRoot: project.root,
    cwd: project.root,
    registry,
    decisionPollIntervalMs: 20,
  });
  const key = projectKey(project.root);
  await waitUntil(() => {
    try {
      return readdirSync(join(runsRoot, key)).some((name) => name !== 'latest');
    } catch {
      return false;
    }
  });
  const runId = readdirSync(join(runsRoot, key)).find((name) => name !== 'latest') as string;
  const paths = runPaths(runsRoot, key, runId);
  await waitUntil(() => (readStatus(paths).awaiting?.length ?? 0) > 0);
  return { promise, paths };
}

const AWAITING: AwaitingDecision = {
  wait_id: 'w1',
  job: 'pick',
  step: 'ask',
  outcomes: { build: { effect: 'continue' }, stop: { effect: 'reject' }, redo: { effect: 'restart' } },
  since: '2026-08-01T00:00:00.000Z',
  choices: [{ id: 'neon', label: 'Neon Drift' }, { id: 'moss' }],
};

describe('decision.choices: приведение перечня', () => {
  it('строка — это id; у объекта id строкой или целым, прочие поля остаются в элементе', () => {
    const resolved = resolveChoices(['a', { id: 2, label: 'Два', description: 'второй', extra: true }]);
    assert.deepEqual(resolved.problems, []);
    assert.deepEqual(resolved.choices, [{ id: 'a' }, { id: '2', label: 'Два', description: 'второй' }]);
    assert.deepEqual(resolved.items.get('2'), { id: '2', label: 'Два', description: 'второй', extra: true });
    assert.deepEqual(resolved.items.get('a'), { id: 'a' });
  });

  it('пустой перечень, повтор id, элемент без id и не объект — названы по одному', () => {
    assert.deepEqual(resolveChoices([]).problems, ['перечень вариантов пуст']);
    assert.deepEqual(resolveChoices(['a', { id: 'a' }]).problems, ['id a повторяется']);
    assert.deepEqual(resolveChoices([{ label: 'без id' }, 3]).problems, [
      'у варианта 1 нет id',
      'вариант 2 — не строка и не объект',
    ]);
  });
});

describe('decision.choices: линт полей', () => {
  const lint = (fields: Record<string, unknown>) =>
    lintDecisionFields({ prompt: 'что строим?', outcomes: { build: 'continue', stop: 'reject' }, ...fields }, SITE);

  it('годный перечень и ссылка не дают замечаний', () => {
    assert.deepEqual(lint({ choices: ['a', 'b'] }), []);
    assert.deepEqual(lint({ choices: '${jobs.ideas.output.concepts}' }), []);
  });

  it('пустой перечень и повтор id — ошибки', () => {
    assert.match(lint({ choices: [] })[0]?.message ?? '', /перечень вариантов пуст/);
    assert.match(lint({ choices: ['a', 'a'] })[0]?.message ?? '', /id a повторяется/);
  });

  it('default_choice без choices и вне перечня — ошибки', () => {
    assert.match(lint({ default_choice: 'a' })[0]?.message ?? '', /default_choice .* без choices/);
    assert.match(lint({ choices: ['a'], default_choice: 'z' })[0]?.message ?? '', /вариант «z», которого нет в choices/);
  });

  it('срок с исходом continue без default_choice — ошибка; с ним или с reject — нет', () => {
    const errors = lint({ choices: ['a'], deadline: '4h', on_expire: 'build' });
    assert.equal(errors.length, 1);
    assert.match(errors[0]?.message ?? '', /continue без варианта/);
    assert.deepEqual(lint({ choices: ['a'], deadline: '4h', on_expire: 'build', default_choice: 'a' }), []);
    assert.deepEqual(lint({ choices: ['a'], deadline: '4h', on_expire: 'stop' }), []);
  });

  it('choices без исхода continue — предупреждение', () => {
    const diagnostics = lintDecisionFields(
      { prompt: '?', outcomes: { stop: 'reject' }, choices: ['a'] },
      SITE,
    );
    assert.equal(diagnostics[0]?.severity, 'warning');
  });

  it('пайплайн: ссылка на поле, которое схема выхода объявляет не списком, — ошибка линта', () => {
    const project = makeProject({
      'concepts.json': CONCEPTS_SCHEMA,
      'burnex.yml': upstreamPipeline('${jobs.ideas.output.title}'),
    });
    const registry = builtinRegistry();
    const expanded = expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config, registry });
    const errors = lintPipeline(expanded, { config: project.config, cwd: project.root, registry }).filter(
      (item) => item.severity === 'error',
    );
    const found = errors.find((item) => /ссылается на \$\{jobs\.ideas\.output\.title\}/.test(item.message));
    assert.ok(found, JSON.stringify(errors));
    assert.equal(found.at, 'jobs.pick.steps.0.decision.choices');

    project.write('burnex.yml', upstreamPipeline());
    const clean = lintPipeline(
      expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config, registry }),
      { config: project.config, cwd: project.root, registry },
    ).filter((item) => item.severity === 'error');
    assert.deepEqual(clean, []);
  });

  it('пайплайн: перечень не по форме отвергается схемой при разборе', () => {
    const project = makeProject({
      'concepts.json': CONCEPTS_SCHEMA,
      'burnex.yml': upstreamPipeline('"не ссылка и не список"'),
    });
    assert.throws(
      () => expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config, registry: builtinRegistry() }),
      /choices/,
    );
  });
});

describe('decision.choices: проверка решения', () => {
  it('continue без варианта и с чужим вариантом отвергается, с предложенным — принят', () => {
    assert.throws(() => validateDecision(AWAITING, { outcome: 'build' }), /Исход build требует выбрать вариант/);
    assert.throws(() => validateDecision(AWAITING, { outcome: 'build', choice: 'zzz' }), /Варианта zzz нет среди предложенных/);
    assert.equal(validateDecision(AWAITING, { outcome: 'build', choice: 'moss' }).choice, 'moss');
  });

  it('reject и restart не требуют варианта', () => {
    assert.equal(validateDecision(AWAITING, { outcome: 'stop', reason: 'не то' }).choice, undefined);
    assert.equal(validateDecision(AWAITING, { outcome: 'redo', restartFrom: 'ideas' }).restartFrom, 'ideas');
  });

  it('вариант у ожидания без вариантов отвергается', () => {
    const { choices: _choices, ...plain } = AWAITING;
    assert.throws(() => validateDecision(plain, { outcome: 'build', choice: 'moss' }), /не предлагает вариантов/);
  });
});

describe('decision.choices: исполнитель шага', () => {
  function input(fields: unknown, seen: StepKindDecisionRequest[]): StepKindInput {
    return {
      fields,
      step: { id: 'ask', index: 1, timeoutMs: 60_000 },
      job: { id: 'pick' },
      attempt: 1,
      env: {},
      cwd: '/tmp',
      stepDir: '/tmp/step',
      signal: new AbortController().signal,
      log: { note: () => {}, file: () => '/tmp/step/x' },
      ctx: {} as StepKindInput['ctx'],
      decision: {
        request: async (request) => {
          seen.push(request);
          return { outcome: 'build', effect: 'continue', by: 'user', choice: 'b' };
        },
      },
    };
  }

  it('предлагает приведённые варианты и отдаёт выбранный в выход вместе с элементом', async () => {
    const seen: StepKindDecisionRequest[] = [];
    const outcome = await stepDecisionContribution.execute(
      input({ prompt: '?', outcomes: { build: 'continue' }, choices: ['a', { id: 'b', label: 'Бэ', size: 3 }] }, seen),
    );
    assert.deepEqual(seen[0]?.choices, [{ id: 'a' }, { id: 'b', label: 'Бэ' }]);
    assert.deepEqual(outcome.structured, {
      outcome: 'build',
      effect: 'continue',
      by: 'user',
      choice: 'b',
      choice_item: { id: 'b', label: 'Бэ', size: 3 },
    });
  });

  it('список, раскрывшийся негодным, и default_choice вне него отказывают шаг до вопроса', async () => {
    const seen: StepKindDecisionRequest[] = [];
    await assert.rejects(
      async () => stepDecisionContribution.execute(input({ prompt: '?', outcomes: { build: 'continue' }, choices: [] }, seen)),
      /перечень вариантов пуст/,
    );
    await assert.rejects(
      async () => stepDecisionContribution.execute(
        input({ prompt: '?', outcomes: { build: 'continue' }, choices: ['a'], default_choice: 'z' }, seen),
      ),
      /default_choice «z»/,
    );
    assert.equal(seen.length, 0);
  });
});

describe('decision.choices: прогон', () => {
  it('варианты из списка выше по графу записаны в ожидание; выбор доезжает до работ ниже', async () => {
    const runsRoot = tempDir('runs-');
    const project = makeProject({ 'concepts.json': CONCEPTS_SCHEMA, 'burnex.yml': upstreamPipeline() });
    const { promise, paths } = await startRun(project, runsRoot);

    const entry = readStatus(paths).awaiting?.[0];
    assert.ok(entry !== undefined);
    assert.deepEqual(entry.choices, [
      { id: 'neon', label: 'Neon Drift', description: 'гонки в неоне' },
      { id: 'moss', label: 'Moss Garden' },
    ]);

    // Решение без варианта отвергается событием, ожидание остаётся открытым.
    writeDecisionRecord(paths, entry.wait_id, { outcome: 'build' });
    await waitUntil(() => readEvents(paths).some((event) => event.kind === 'decision.refused'));
    assert.equal(readStatus(paths).awaiting?.length, 1);

    writeDecisionRecord(paths, entry.wait_id, { outcome: 'build', choice: 'moss' });
    const result = await promise;
    assert.equal(result.status, 'success');

    const status = readStatus(paths);
    const gate = status.jobs.find((job) => job.id === 'pick')?.steps[0];
    assert.deepEqual(gate?.decision, { outcome: 'build', effect: 'continue', by: 'user', choice: 'moss' });
    const applied = readEvents(paths).find((event) => event.kind === 'decision.applied');
    assert.equal(applied?.kind === 'decision.applied' ? applied.choice : undefined, 'moss');
    // Шаг ниже проверил `${jobs.pick.output.choice}` и поле элемента своим кодом выхода.
    assert.equal(status.jobs.find((job) => job.id === 'build')?.status, 'success');
  });

  it('истёкший срок применяет on_expire вместе с default_choice', async () => {
    const runsRoot = tempDir('runs-');
    const project = makeProject({
      'burnex.yml': `
version: 1
kind: pipeline
name: выбор-по-сроку
jobs:
  pick:
    steps:
      - id: ask
        decision:
          prompt: Какой фон?
          choices: [day, { id: night, label: Ночь }]
          default_choice: night
          outcomes:
            go: continue
          deadline: 1s
          on_expire: go
`,
    });
    const { promise, paths } = await startRun(project, runsRoot);
    assert.equal(readStatus(paths).awaiting?.[0]?.default_choice, 'night');
    const result = await promise;
    assert.equal(result.status, 'success');
    assert.deepEqual(readStatus(paths).jobs[0]?.steps[0]?.decision, {
      outcome: 'go',
      effect: 'continue',
      by: 'deadline',
      choice: 'night',
    });
  });

  it('burnex decide: показывает варианты, требует --choice и записывает выбор', async () => {
    const runsRoot = tempDir('runs-');
    const project = makeProject({ 'concepts.json': CONCEPTS_SCHEMA, 'burnex.yml': upstreamPipeline() });
    const { promise, paths } = await startRun(project, runsRoot);
    const config = { ...project.config, runs: { ...project.config.runs, root: runsRoot } };
    const run = paths.runId;

    const shown: string[] = [];
    assert.equal(
      await runDecideCommand({ command: 'decide', positional: [run], flags: {} }, (line) => shown.push(line), project.root, undefined, config),
      ExitCode.ok,
    );
    const text = shown.join('\n');
    assert.match(text, /варианты \(--choice, обязателен для исхода с эффектом continue\):/);
    assert.match(text, /^ {4}neon «Neon Drift» — гонки в неоне$/m);
    assert.match(text, /^ {4}moss «Moss Garden»$/m);
    assert.match(text, /ответить: burnex decide \S+ <исход> --choice <id> --step pick\/ask/);

    const refused: string[] = [];
    const code = await runDecideCommand(
      { command: 'decide', positional: [run, 'build'], flags: {} },
      (line) => refused.push(line),
      project.root,
      undefined,
      config,
    );
    assert.notEqual(code, ExitCode.ok);
    assert.match(refused.join('\n'), /Исход build требует выбрать вариант/);
    assert.match(refused.join('\n'), /Варианты: neon, moss/);

    const written: string[] = [];
    assert.equal(
      await runDecideCommand(
        { command: 'decide', positional: [run, 'build'], flags: { choice: 'moss' } },
        (line) => written.push(line),
        project.root,
        undefined,
        config,
      ),
      ExitCode.ok,
    );
    assert.match(written.join('\n'), /решение записано: pick\/ask → build \(continue\), вариант moss/);
    assert.equal((await promise).status, 'success');
  });
});
