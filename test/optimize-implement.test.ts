import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { createClaudeAdapter } from '../src/parts/backends/claude/adapter.js';
import { resultLine } from '../src/parts/pipeline/backend/fake.js';
import type { AgentInvocation, BackendAdapter, LaunchSpec } from '../src/parts/pipeline/backend/types.js';
import { packagedPipelinePath } from '../src/parts/pipeline/domain/package-schema.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import type { RunPaths } from '../src/parts/pipeline/run/journal/paths.js';
import { findStepDir, readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import { runPipeline } from '../src/parts/pipeline/run/runner.js';
import { gitCommit, gitInit, makeProject, withHome, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * `optimize-implement`: пайплайн поставки целиком на подставном бэкенде.
 * Исходный прогон — настоящий прогон движка, а не собранный руками каталог:
 * подготовка случая читает журнал, и подделка разошлась бы с ним молча.
 */

const PIPELINE = '.burnex/pipelines/report.yml';
const SOURCE = `version: 1
kind: pipeline
name: report
jobs:
  report:
    steps:
      - id: write
        agent: claude
        prompt: file:../prompts/report.md
      - id: plain
        run: 'true'
`;
const PROMPT = '.burnex/prompts/report.md';
const CALL = JSON.stringify({
  type: 'assistant',
  message: { id: 'm1', content: [{ type: 'tool_use', id: 'toolu_1', name: 'Bash', input: { command: 'git log' } }] },
});
const RESULT = JSON.stringify({
  type: 'user',
  message: { content: [{ type: 'tool_result', tool_use_id: 'toolu_1', content: 'x'.repeat(100) }] },
});

type Act = (invocation: AgentInvocation) => string;

/** Бэкенд, исполняющий код вместо агента; `act` возвращает тело этого кода. */
function adapter(act: Act): BackendAdapter {
  const parser = createClaudeAdapter({
    command: 'фиктивный',
    enabled: true,
    defaultModel: undefined,
    concurrency: 1,
    cacheReadWeight: 0.1,
    sessions: true,
    structuredOutput: true,
    strictPermissions: true,
    mcp: true,
    permissions: undefined,
    env: {},
  });
  return {
    name: 'fake',
    capabilities: { sessions: true, structuredOutput: true, strictPermissions: true, mcp: true, sessionIdSource: 'engine' },
    launch: (invocation): LaunchSpec => ({
      command: [process.execPath, '-e', act(invocation)],
      stdin: invocation.prompt,
    }),
    parseLine: (line) => parser.parseLine(line),
  };
}

const say = (...lines: string[]): string => `process.stdout.write(${JSON.stringify(`${lines.join('\n')}\n`)});`;

interface Edit {
  readonly id: string;
  readonly files: readonly string[];
  readonly status?: string;
  readonly calls?: readonly string[];
  readonly adds_chars?: number;
}

const answer = (...edits: readonly Edit[]): string =>
  say(
    resultLine({
      text: 'готово',
      structured: {
        edits: edits.map((edit) => ({ kind: 'prompt', status: 'implemented', verified: null, calls: ['toolu_1'], adds_chars: 0, reason: 'причина', ...edit })),
      },
    }),
  );

const write = (file: string, content: string): string =>
  `require('fs').mkdirSync(require('path').dirname(${JSON.stringify(file)}), { recursive: true });` +
  `require('fs').writeFileSync(${JSON.stringify(file)}, ${JSON.stringify(content)});`;

interface Bed {
  readonly project: Project;
  readonly runsRoot: string;
  run(pipelinePath: string, act: Act, inputs?: Record<string, string>): Promise<{ readonly paths: RunPaths; readonly status: string }>;
  optimize(act: Act, inputs?: Record<string, string>): Promise<{ readonly paths: RunPaths; readonly status: string }>;
}

/** Проект с одним завершённым прогоном `report`. */
async function bed(): Promise<Bed> {
  const project = makeProject({ [PIPELINE]: SOURCE, [PROMPT]: 'Напиши отчёт.\n' });
  gitInit(project.root);
  gitCommit(project.root, 'начало');
  const runsRoot = tempDir('optimize-runs-');
  const config = { ...project.config, runs: { ...project.config.runs, root: runsRoot } };
  const run: Bed['run'] = async (pipelinePath, act, inputs = {}) => {
    const fake = adapter(act);
    const result = await withHome(project.home, () =>
      runPipeline({
        expanded: expandPipeline({ pipelinePath, config, inputs, projectRoot: project.root }),
        config,
        projectRoot: project.root,
        cwd: project.root,
        adapterFor: () => fake,
      }),
    );
    return { paths: result.journal.paths, status: result.status };
  };
  const source = await run(project.path(PIPELINE), () => say(CALL, RESULT, resultLine({ text: 'отчёт' })));
  assert.equal(source.status, 'success');
  return {
    project,
    runsRoot,
    run,
    optimize: (act, inputs = {}) => run(packagedPipelinePath('optimize-implement'), act, { step: 'report/write', ...inputs }),
  };
}

const summaryOf = (paths: RunPaths): string => readFileSync(join(paths.artifacts, 'optimize-implement.md'), 'utf8');

function logOf(paths: RunPaths, job: string, step: string, file = 'stderr.log'): string {
  const dir = findStepDir(paths, job, step);
  assert.ok(dir !== undefined, `каталог шага ${job}/${step}`);
  return readFileSync(join(dir, file), 'utf8');
}

const never: Act = () => {
  throw new Error('агент не должен запускаться');
};

describe('burnex:optimize-implement', () => {
  it('правка остаётся дифом в дереве прогона, случай и сводка записаны, каталог запуска не тронут', async () => {
    const b = await bed();
    let prompt = '';
    const { paths, status } = await b.optimize((invocation) => {
      prompt = invocation.prompt;
      return write(PROMPT, 'Напиши отчёт. Не зови git log.\n') + answer({ id: 'e1', files: [PROMPT] });
    });

    assert.equal(status, 'success', JSON.stringify(readStatus(paths).jobs, null, 2));
    assert.equal(readFileSync(b.project.path(PROMPT), 'utf8'), 'Напиши отчёт.\n');

    const caseDir = join(paths.dir, 'case');
    assert.match(readFileSync(join(caseDir, 'stdout.log'), 'utf8'), /toolu_1/);
    assert.match(readFileSync(join(caseDir, 'step.yml'), 'utf8'), /id: write/);
    const info = JSON.parse(readFileSync(join(caseDir, 'case.json'), 'utf8')) as Record<string, unknown>;
    assert.equal(info.pipeline_file, PIPELINE);
    assert.equal(info.lint_before, true);

    // Журнал уходит путём: в промпте его содержимого нет.
    assert.ok(prompt.includes(caseDir));
    assert.doesNotMatch(prompt, /toolu_1/);
    assert.doesNotMatch(prompt, /\$\{(?:params|run\.dir)/);
    // Экранированная подстановка доходит до агента образцом записи контекста.
    assert.ok(prompt.includes('${run.scratch}/<файл>'));

    const summary = summaryOf(paths);
    assert.match(summary, /### e1 \(prompt\)/);
    assert.match(summary, /burnex lint: проходит/);
    assert.ok(summary.includes(`burnex apply ${paths.runId}`));
  });

  it('новый шаг .burnex/steps виден линту в дереве прогона, хотя в каталоге запуска его нет', async () => {
    const b = await bed();
    const manifest = '.burnex/steps/collect/step.yml';
    const main = '.burnex/steps/collect/main.mjs';
    const { paths, status } = await b.optimize(
      () =>
        write(PIPELINE, SOURCE.replace('      - id: write', '      - id: collect\n        uses: collect\n      - id: write')) +
        write(manifest, 'version: 1\nkind: step\nname: collect\ndescription: Сбор\nfile: ./main.mjs\n') +
        write(main, "console.log('готово');\n") +
        answer({ id: 'e1', files: [PIPELINE, manifest, main] }),
    );
    assert.equal(status, 'success', summaryOf(paths));
    assert.equal(existsSync(b.project.path(manifest)), false);
  });

  it('снимать нечего: пустой ответ — успех без изменений', async () => {
    const b = await bed();
    const { paths, status } = await b.optimize(() => answer());
    assert.equal(status, 'success');
    assert.match(summaryOf(paths), /Правок нет/);
  });

  it('битая правка пайплайна роняет проверку, причина — в сводке', async () => {
    const b = await bed();
    const { paths, status } = await b.optimize(() => write(PIPELINE, `${SOURCE}лишнее: 1\n`) + answer({ id: 'e1', files: [PIPELINE] }));
    assert.equal(status, 'failed');
    assert.match(summaryOf(paths), /burnex lint .* не проходит/);
  });

  it('изменённый и не названный файл роняет проверку, как и названный без изменений', async () => {
    const b = await bed();
    const { paths, status } = await b.optimize(() => write('чужой.txt', 'x') + answer({ id: 'e1', files: [PROMPT] }));
    assert.equal(status, 'failed');
    assert.match(summaryOf(paths), /изменён, но не назван ни одной правкой: чужой\.txt/);
    assert.match(summaryOf(paths), /назван правкой, но не изменён: \.burnex\/prompts\/report\.md/);
  });

  it('правка, дающая шагу больше данных, чем вернули снятые вызовы, роняет проверку', async () => {
    const b = await bed();
    const edit = (adds_chars: number): Act => () => write(PROMPT, 'Данные уже в контексте.\n') + answer({ id: 'e1', files: [PROMPT], adds_chars });
    const within = await b.optimize(edit(100));
    assert.equal(within.status, 'success', summaryOf(within.paths));
    assert.match(summaryOf(within.paths), /было 100 символов результатов, станет 100/);
    const over = await b.optimize(edit(101));
    assert.equal(over.status, 'failed');
    assert.match(summaryOf(over.paths), /e1 удорожает шаг: добавляет на вход 101 символов, а снятые вызовы вернули 100/);
  });

  it('снятый вызов, которого в сессии нет, роняет проверку', async () => {
    const b = await bed();
    const { paths, status } = await b.optimize(() => write(PROMPT, 'x\n') + answer({ id: 'e1', files: [PROMPT], calls: ['toolu_9'] }));
    assert.equal(status, 'failed');
    assert.match(summaryOf(paths), /вызов, которого в сессии нет: toolu_9/);
  });

  it('latest пропускает прогоны без этого шага, а собственный прогон источником не берёт', async () => {
    const b = await bed();
    b.project.write('.burnex/pipelines/other.yml', "version: 1\nkind: pipeline\nname: other\njobs:\n  a:\n    steps:\n      - id: b\n        run: 'true'\n");
    assert.equal((await b.run(b.project.path('.burnex/pipelines/other.yml'), never)).status, 'success');
    const { paths, status } = await b.optimize(() => answer());
    assert.equal(status, 'success');
    const info = JSON.parse(readFileSync(join(paths.dir, 'case', 'case.json'), 'utf8')) as { run: string };
    assert.notEqual(info.run, paths.runId);
  });

  it('материал копируется в случай и доходит до агента содержимым', async () => {
    const b = await bed();
    b.project.write('api-map.yml', 'tools: { mcp__jira__get_issue: { reads: true } }\n');
    let prompt = '';
    const { paths, status } = await b.optimize(
      (invocation) => {
        prompt = invocation.prompt;
        return answer();
      },
      { materials: 'api-map.yml' },
    );
    assert.equal(status, 'success');
    assert.ok(existsSync(join(paths.dir, 'case', 'materials', '1-api-map.yml')));
    assert.match(prompt, /mcp__jira__get_issue/);
  });

  const refusals: readonly (readonly [string, Record<string, string>, RegExp])[] = [
    ['шаг не агентский', { step: 'report/plain', run: 'SOURCE' }, /не агентский шаг/],
    ['шага нет ни в одном прогоне', { step: 'report/нет' }, /нет сессии агентского шага/],
    ['прогон не найден', { run: 'abcdef' }, /не найден/],
    ['адрес без работы', { step: 'write' }, /<работа>\/<шаг>/],
    ['нет файла материала', { materials: 'нет.yml' }, /Файла материала нет: нет\.yml/],
  ];
  for (const [name, inputs, message] of refusals) {
    it(`отказ до агента: ${name}`, async () => {
      const b = await bed();
      const resolved = { ...inputs };
      if (resolved.run === 'SOURCE') {
        const source = await b.run(b.project.path(PIPELINE), () => say(CALL, resultLine({ text: 'отчёт' })));
        resolved.run = source.paths.runId;
      }
      const { paths, status } = await b.optimize(never, resolved);
      assert.equal(status, 'failed');
      assert.match(logOf(paths, 'implement', 'case'), message);
    });
  }

  it('отказ до агента: исходный прогон ещё идёт', async () => {
    const b = await bed();
    const source = await b.run(b.project.path(PIPELINE), () => say(CALL, resultLine({ text: 'отчёт' })));
    const status = JSON.parse(readFileSync(source.paths.status, 'utf8')) as Record<string, unknown>;
    // Живой прогон: статус running, процесс есть — им служит сам тест.
    const { finished_at: _finished, ...rest } = status;
    writeFileSync(source.paths.status, JSON.stringify({ ...rest, status: 'running', updated_at: new Date().toISOString() }));
    const { paths, status: outcome } = await b.optimize(never, { run: source.paths.runId });
    assert.equal(outcome, 'failed');
    assert.match(logOf(paths, 'implement', 'case'), /ещё идёт/);
  });

  it('отказ до агента: определение шага не закоммичено', async () => {
    const b = await bed();
    b.project.write('.burnex/pipelines/draft.yml', SOURCE);
    const draft = await b.run(b.project.path('.burnex/pipelines/draft.yml'), () => say(CALL, resultLine({ text: 'отчёт' })));
    assert.equal(draft.status, 'success');
    const { paths, status } = await b.optimize(never, { run: draft.paths.runId });
    assert.equal(status, 'failed');
    assert.match(logOf(paths, 'implement', 'case'), /не закоммичен/);
  });
});
