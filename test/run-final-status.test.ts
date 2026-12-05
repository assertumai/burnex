import assert from 'node:assert/strict';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { createFakeBackend, initLine, resultLine } from '../src/parts/pipeline/backend/fake.js';
import type { BackendAdapter } from '../src/parts/pipeline/backend/types.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { readEvents, readManifest, readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import { runPaths } from '../src/parts/pipeline/run/journal/paths.js';
import { runPipeline } from '../src/parts/pipeline/run/runner.js';
import { runStatusCommand } from '../src/parts/pipeline/commands/status.js';
import { readRunList } from '../src/parts/pipeline/commands/runs.js';
import { BurnexError, ExitCode } from '../src/kernel/errors.js';
import type { ParsedArgs } from '../src/kernel/cli/args.js';
import { makeJournalBed, makeProject, seedRun, testBaseEnv, withHome, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

function run(project: Project, runsRoot: string, adapter?: BackendAdapter) {
  return runPipeline({
    expanded: expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config }),
    config: { ...project.config, runs: { ...project.config.runs, root: runsRoot } },
    projectRoot: project.root,
    cwd: project.root,
    baseEnv: testBaseEnv(),
    ...(adapter === undefined ? {} : { adapterFor: () => adapter }),
  });
}

function args(flags: ParsedArgs['flags']): ParsedArgs {
  return { command: 'status', positional: [], flags };
}

const SKIPPED = `
version: 1
kind: pipeline
name: пропуск
inputs:
  go: { type: bool, default: false }
jobs:
  build:
    if: "inputs.go"
    steps: [{ id: b, run: [node, -v] }]
  test:
    needs: [build]
    steps: [{ id: t, run: [node, -v] }]
`;

describe('run-journal: успех без единой исполненной работы', () => {
  it('прогон, все работы которого пропущены условиями, помечен all_skipped; код выхода — успех', async () => {
    const project = makeProject({ 'burnex.yml': SKIPPED });
    const runsRoot = tempDir('runs-');
    const result = await run(project, runsRoot);
    assert.equal(result.status, 'success');
    assert.equal(result.exitCode, ExitCode.ok);
    assert.equal(readStatus(result.journal.paths).all_skipped, true);

    const list = readRunList(runsRoot, project.root, 10);
    assert.equal(list.runs[0]?.all_skipped, true);
  });

  it('burnex status говорит «ничего не исполнено» текстом и отдаёт all_skipped в --json', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'success',
      jobs: [{ id: 'build', status: 'skipped', reason: 'if: inputs.go', steps: [] }],
    });
    const status = JSON.parse(readFileSync(journal.paths.status, 'utf8')) as Record<string, unknown>;
    writeFileSync(journal.paths.status, JSON.stringify({ ...status, all_skipped: true }));

    const text: string[] = [];
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), (line) => text.push(line), projectRoot));
    assert.ok(text.some((line) => /^ничего не исполнено: все работы пропущены условиями/.test(line)), text.join('\n'));

    const json: string[] = [];
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId, json: true }), (line) => json.push(line), projectRoot));
    assert.equal((JSON.parse(json.join('\n')) as { all_skipped: boolean }).all_skipped, true);
  });

  it('прогон, исполнивший работу, поля не несёт', async () => {
    const project = makeProject({ 'burnex.yml': SKIPPED.replace('default: false', 'default: true') });
    const result = await run(project, tempDir('runs-'));
    assert.equal(result.status, 'success');
    assert.equal(readStatus(result.journal.paths).all_skipped, undefined);
  });
});

describe('run-journal: отказ предстартовой проверки после заведения прогона', () => {
  it('каталог прогона получает терминальное состояние с причиной, а не остаётся сиротой', async () => {
    const project = makeProject({
      'burnex.yml': `
version: 1
kind: pipeline
name: предстарт
jobs:
  build:
    steps: [{ id: plan, agent: fake, prompt: план }]
`,
    });
    const runsRoot = tempDir('runs-');
    const fake = createFakeBackend({ lines: [initLine(), resultLine({ text: 'готово' })] });
    const adapter: BackendAdapter = { ...fake.adapter, binary: 'burnex-test-no-such-cli' };

    await assert.rejects(run(project, runsRoot, adapter), (error: unknown) => error instanceof BurnexError);

    const key = readdirSync(runsRoot).find((name) => name !== 'projects.json') as string;
    const runId = readdirSync(join(runsRoot, key)).find((name) => name !== 'latest') as string;
    const paths = runPaths(runsRoot, key, runId);
    const status = readStatus(paths);
    assert.equal(status.status, 'failed');
    assert.match(status.error ?? '', /CLI бэкенда fake не запускается/);
    assert.equal(readManifest(paths).status, 'failed');
    assert.ok(readManifest(paths).finished_at !== undefined);
    const kinds = readEvents(paths).map((event) => event.kind);
    assert.deepEqual(kinds.slice(-2), ['run.errored', 'run.finished']);
  });
});

