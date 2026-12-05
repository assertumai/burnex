import assert from 'node:assert/strict';
import { appendFileSync, cpSync, existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

import type { CliIo, ParsedArgs } from '../src/kernel/cli/types.js';
import { BurnexError, ExitCode, type ExitCodeValue } from '../src/kernel/errors.js';
import { builtinRegistry } from '../src/parts/builtin.js';
import { run as runCli } from '../src/parts/cli/main.js';
import { runInitCommand, templateNames } from '../src/parts/pipeline/commands/init.js';
import type { Config } from '../src/parts/pipeline/config/resolve.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import type { RunPaths } from '../src/parts/pipeline/run/journal/paths.js';
import { readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import type { AwaitingDecision, RunStatus } from '../src/parts/pipeline/run/journal/schema.js';
import { writeDecisionRecord } from '../src/parts/pipeline/run/journal/writer.js';
import { runPipeline, type RunResult } from '../src/parts/pipeline/run/runner.js';
import { gitCommit, gitInit, makeProject, testBaseEnv, withHome, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * Шаблоны `burnex init --template` (`project-init`): перечень, отказы, и
 * главное обещание — каждый шаблон сразу после `init` в пустом репозитории
 * проходит `burnex lint` без ошибок и предупреждений и `run --dry-run`.
 * Шаблон `web-product` вдобавок прогоняется целиком поддельным агентом и
 * поддельным Playwright — с автопилотом и через все гейты.
 */

const FIXTURES = fileURLToPath(new URL('../../test/fixtures/web-product/', import.meta.url));
const FAKE_AGENT = join(FIXTURES, 'fake-agent.mjs');

function args(flags: ParsedArgs['flags'] = {}): ParsedArgs {
  return { command: 'init', positional: [], flags };
}

interface Outcome {
  readonly code: ExitCodeValue;
  readonly stdout: string;
  readonly stderr: string;
}

async function cli(project: Project, argv: readonly string[]): Promise<Outcome> {
  const stdout: string[] = [];
  const stderr: string[] = [];
  const io: CliIo = { out: (line) => stdout.push(line), err: (line) => stderr.push(line), cwd: project.root };
  const code = await withHome(project.home, () => runCli(argv, io));
  return { code, stdout: stdout.join('\n'), stderr: stderr.join('\n') };
}

/** Главный пайплайн шаблона и входы, без которых он не раскрывается. */
const LAUNCH: Readonly<Record<string, { readonly pipeline: string; readonly inputs: readonly string[] }>> = {
  minimal: { pipeline: 'burnex.yml', inputs: [] },
  'fix-until-green': { pipeline: '.burnex/pipelines/fix-until-green.yml', inputs: ['--input', 'task=почини тесты'] },
  'implement-review-verify': {
    pipeline: '.burnex/pipelines/implement-review-verify.yml',
    inputs: ['--input', 'task=добавь экспорт в CSV'],
  },
  'web-product': {
    pipeline: '.burnex/pipelines/web-product.yml',
    inputs: ['--input', 'prompt=три в ряд про котиков', '--input', 'langs=en,ru'],
  },
};

describe('burnex init --template: перечень и отказы', () => {
  it('--list-templates называет каждый шаблон с описанием и ничего не создаёт', async () => {
    const project = makeProject();
    const outcome = await cli(project, ['init', '--list-templates']);
    assert.equal(outcome.code, ExitCode.ok);
    assert.deepEqual(templateNames(), ['fix-until-green', 'implement-review-verify', 'minimal', 'web-product']);
    for (const name of templateNames()) assert.match(outcome.stdout, new RegExp(`^${name} +\\S`, 'm'));
    assert.match(outcome.stdout, /^minimal .*\(по умолчанию\)$/m);
    assert.equal(readdirSync(project.root).length, 0);
  });

  it('неизвестный шаблон — короткий отказ с «возможно, вы имели в виду»', () => {
    const project = makeProject();
    assert.throws(
      () => runInitCommand(args({ template: 'web-prodct' }), () => {}, project.root),
      (error: unknown) =>
        error instanceof BurnexError &&
        error.message === 'Неизвестный шаблон: web-prodct' &&
        /Возможно, вы имели в виду: web-product/.test(error.hint ?? ''),
    );
    assert.equal(readdirSync(project.root).length, 0);
  });

  it('занятый файл шаблона: отказ до первой записи; --force перезаписывает', () => {
    const project = makeProject({ '.burnex/prompts/irv-review.md': 'моя правка\n' });
    assert.throws(
      () => runInitCommand(args({ template: 'implement-review-verify' }), () => {}, project.root),
      /irv-review\.md уже существует/,
    );
    assert.equal(existsSync(project.path('.burnex/pipelines/implement-review-verify.yml')), false);
    assert.equal(readFileSync(project.path('.burnex/prompts/irv-review.md'), 'utf8'), 'моя правка\n');

    runInitCommand(args({ template: 'implement-review-verify', force: true }), () => {}, project.root);
    assert.notEqual(readFileSync(project.path('.burnex/prompts/irv-review.md'), 'utf8'), 'моя правка\n');
  });

  it('--knowledge не сочетается с --template', () => {
    const project = makeProject();
    assert.throws(() => runInitCommand(args({ knowledge: 'fs', template: 'minimal' }), () => {}, project.root), /не сочетается/);
  });

  it('без флага — прежняя заготовка: те же файлы, то же содержимое, тот же вывод', () => {
    const project = makeProject();
    const lines: string[] = [];
    runInitCommand(args(), (line) => lines.push(line), project.root);
    assert.deepEqual(lines, [
      'создан burnex.yml',
      'создан .burnex/jobs/example.yml',
      'создан .gitignore',
      '',
      'дальше:',
      '  burnex lint      проверить пайплайн, ничего не запуская',
      '  burnex run       выполнить его — заготовка не требует агента и сети',
      '  burnex doctor    проверить окружение: какие агентские CLI доступны',
    ]);
    assert.match(readFileSync(project.path('burnex.yml'), 'utf8'), /^version: 1\nkind: pipeline\nname: example\n/);
    assert.equal(
      readFileSync(project.path('.burnex/jobs/example.yml'), 'utf8'),
      'version: 1\nkind: job\n\nsteps:\n  - id: hello\n    run: [echo, "привет из отдельного файла работы"]\n    expect:\n      - exit_code: 0\n',
    );
    assert.equal(readFileSync(project.path('.gitignore'), 'utf8'), '.burnex/proposals/\n');
  });

  it('web-product дописывает каталог сводок QA в .gitignore и называет коммит первым шагом', () => {
    const project = makeProject();
    project.write('.gitignore', 'node_modules/\n');
    const lines: string[] = [];
    runInitCommand(args({ template: 'web-product' }), (line) => lines.push(line), project.root);
    assert.equal(readFileSync(project.path('.gitignore'), 'utf8'), 'node_modules/\n.burnex/proposals/\n.burnex-qa/\n');
    assert.equal(lines[0], 'создан .burnex/pipelines/web-product.yml');
    const next = lines.slice(lines.indexOf('дальше:') + 1);
    assert.match(next[0] ?? '', /git commit/);
    assert.ok(next.some((line) => line.includes('burnex run  .burnex/pipelines/web-product.yml')));
  });
});

describe('burnex init --template: каждый шаблон проходит lint и run --dry-run в пустом репозитории', () => {
  for (const name of Object.keys(LAUNCH)) {
    it(name, async () => {
      const project = makeProject();
      gitInit(project.root);
      const launch = LAUNCH[name] as (typeof LAUNCH)[string];
      const init = await cli(project, ['init', ...(name === 'minimal' ? [] : ['--template', name])]);
      assert.equal(init.code, ExitCode.ok, init.stderr);
      gitCommit(project.root, 'init');

      const lint = await cli(project, ['lint', launch.pipeline, ...launch.inputs]);
      assert.equal(lint.code, ExitCode.ok, `${lint.stdout}\n${lint.stderr}`);
      assert.equal(lint.stdout.trim(), `ok: ${launch.pipeline}`, `ни ошибок, ни предупреждений:\n${lint.stdout}\n${lint.stderr}`);

      const dry = await cli(project, ['run', launch.pipeline, ...launch.inputs, '--dry-run']);
      assert.equal(dry.code, ExitCode.ok, `${dry.stdout}\n${dry.stderr}`);
    });
  }
});

/** Проект с развёрнутым web-product, поддельным Playwright в node_modules и первым коммитом. */
function webProductProject(): Project {
  const project = makeProject();
  runInitCommand(args({ template: 'web-product' }), () => {}, project.root);
  cpSync(join(FIXTURES, 'playwright'), project.path('node_modules/playwright'), { recursive: true });
  appendFileSync(project.path('.gitignore'), 'node_modules/\n');
  gitInit(project.root);
  gitCommit(project.root, 'init');
  return project;
}

/** Конфигурация прогона: свой корень прогонов и поддельный Claude Code вместо настоящего. */
function fakeAgentConfig(project: Project, runsRoot: string): Config {
  const claude = project.config.backends.claude;
  assert.ok(claude !== undefined);
  return {
    ...project.config,
    runs: { ...project.config.runs, root: runsRoot },
    backends: { ...project.config.backends, claude: { ...claude, command: FAKE_AGENT } },
  };
}

function startWebProduct(project: Project, runsRoot: string, inputs: Record<string, string | boolean | number>): Promise<RunResult> {
  return withHome(project.home, () => {
    const registry = builtinRegistry();
    return runPipeline({
      expanded: expandPipeline({
        pipelinePath: project.path('.burnex/pipelines/web-product.yml'),
        config: project.config,
        registry,
        inputs,
      }),
      config: fakeAgentConfig(project, runsRoot),
      projectRoot: project.root,
      cwd: project.root,
      registry,
      baseEnv: testBaseEnv(),
      decisionPollIntervalMs: 20,
    });
  });
}

function jobStatus(status: RunStatus, id: string): string | undefined {
  return status.jobs.find((job) => job.id === id)?.status;
}

function failureReport(status: RunStatus): string {
  return JSON.stringify(
    status.jobs.filter((job) => job.status === 'failed').map((job) => ({ id: job.id, reason: job.reason, steps: job.steps.map((step) => [step.id, step.status, step.reason]) })),
    null,
    2,
  );
}

/** Ждать условия, а не времени: предел — только страховка от зависшего прогона. */
async function waitFor<T>(probe: () => T | undefined, what: string, limitMs = 120_000): Promise<T> {
  const started = Date.now();
  for (;;) {
    const value = probe();
    if (value !== undefined) return value;
    if (Date.now() - started > limitMs) throw new Error(`не дождались: ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

async function runPathsIn(runsRoot: string): Promise<RunPaths> {
  const { runPaths } = await import('../src/parts/pipeline/run/journal/paths.js');
  return waitFor(() => {
    const projectKey = existsSync(runsRoot) ? readdirSync(runsRoot).find((name) => name !== 'projects.json') : undefined;
    if (projectKey === undefined) return undefined;
    const runId = readdirSync(join(runsRoot, projectKey)).find((name) => name !== 'latest');
    if (runId === undefined || !existsSync(join(runsRoot, projectKey, runId, 'status.json'))) return undefined;
    return runPaths(runsRoot, projectKey, runId);
  }, 'каталог прогона');
}

function safeStatus(paths: RunPaths): RunStatus | undefined {
  try {
    return readStatus(paths);
  } catch {
    return undefined;
  }
}

/** Следующее ожидание решения, отличное от уже отвеченных. */
function nextWait(paths: RunPaths, answered: ReadonlySet<string>): Promise<AwaitingDecision> {
  return waitFor(() => safeStatus(paths)?.awaiting?.find((entry) => !answered.has(entry.wait_id)), 'ожидание решения');
}

describe('web-product: от промпта до сборки поддельным агентом', () => {
  it('автопилот: все стадии, экземпляр локализации на язык в своём дереве, слияние, проверки движком, архив и отчёт', async () => {
    const project = webProductProject();
    const runsRoot = tempDir('runs-');
    const result = await startWebProduct(project, runsRoot, {
      prompt: 'три в ряд про котиков',
      langs: 'en,ru,de',
      autopilot: true,
      qa_rounds: 2,
    });
    const status = readStatus(result.journal.paths);
    assert.equal(result.status, 'success', failureReport(status));

    for (const [id, expected] of [
      ['concept', 'success'],
      ['concept-gate', 'skipped'],
      ['design', 'success'],
      ['content', 'success'],
      ['implement', 'success'],
      ['localize-en', 'skipped'],
      ['localize-ru', 'success'],
      ['localize-de', 'success'],
      ['i18n', 'success'],
      ['qa-check', 'success'],
      ['qa-review', 'success'],
      ['qa-fix', 'skipped'],
      ['acceptance', 'skipped'],
      ['package', 'success'],
      ['triage', 'skipped'],
    ] as const) {
      assert.equal(jobStatus(status, id), expected, `работа ${id}`);
    }

    const artifacts = result.journal.paths.artifacts;
    assert.ok(existsSync(join(artifacts, 'cat-match.tar.gz')), 'архив сборки');
    assert.match(readFileSync(join(artifacts, 'REPORT.md'), 'utf8'), /^# Cat Match/);

    const qa = JSON.parse(readFileSync(join(artifacts, 'qa-check.json'), 'utf8')) as {
      failures: number;
      browser_skipped: boolean;
      screenshots: string[];
    };
    assert.equal(qa.failures, 0);
    assert.equal(qa.browser_skipped, false, 'Playwright найден в node_modules проекта через checkout рабочего дерева');
    assert.equal(qa.screenshots.length, 12, 'четыре экрана × три языка');

    // Языки шли в своих деревьях и слиты в основное шагом merge_trees.
    const localized = ['localize-ru', 'localize-de'].map((id) => status.jobs.find((job) => job.id === id)?.workspace);
    assert.deepEqual(localized.map((workspace) => workspace?.tree), ['own', 'own']);
    const merged = JSON.parse(readFileSync(join(result.journal.paths.jobs, 'i18n/steps/01-merge/output.json'), 'utf8')) as unknown;
    assert.deepEqual(merged, { merged: ['localize-ru', 'localize-de'], unchanged: [], skipped: ['localize-en'], files: 2 });

    const tree = status.jobs.find((job) => job.id === 'package')?.workspace?.path;
    assert.ok(tree !== undefined);
    assert.deepEqual(Object.keys(JSON.parse(readFileSync(join(tree, 'product/locales/ru.json'), 'utf8'))).sort(), [
      'app.title',
      'hud.score',
      'menu.play',
    ]);
    assert.equal(JSON.parse(readFileSync(join(tree, 'product/locales/de.json'), 'utf8'))['menu.play'], 'Spielen');
    assert.match(readFileSync(join(tree, 'design/brief.md'), 'utf8'), /^# Cat Match/);
    assert.ok(existsSync(join(tree, 'design/design.md')));
    assert.ok(existsSync(join(tree, '.burnex-qa/shots/phone-landscape-ru.png')));
  });

  it('гейты: концепция на переделку с комментарием, приёмка с доработкой, затем отгрузка', async () => {
    const project = webProductProject();
    const runsRoot = tempDir('runs-');
    const running = startWebProduct(project, runsRoot, { prompt: 'лендинг кофейни', langs: 'en' });
    const paths = await runPathsIn(runsRoot);
    const answered = new Set<string>();
    const decide = (entry: AwaitingDecision, outcome: string, reason?: string): void => {
      answered.add(entry.wait_id);
      writeDecisionRecord(paths, entry.wait_id, { outcome, ...(reason === undefined ? {} : { reason }) });
    };

    const concept = await nextWait(paths, answered);
    assert.equal(concept.job, 'concept-gate');
    assert.deepEqual(concept.evidence?.map((item) => [item.kind, item.name]), [['file', 'design/brief.md']]);
    decide(concept, 'redo', 'больше котиков');

    const conceptAgain = await nextWait(paths, answered);
    assert.equal(conceptAgain.job, 'concept-gate');
    assert.deepEqual(conceptAgain.history?.map((round) => [round.outcome, round.reason]), [['redo', 'больше котиков']]);
    decide(conceptAgain, 'approve');

    const acceptance = await nextWait(paths, answered);
    assert.equal(acceptance.job, 'acceptance');
    const kinds = acceptance.evidence?.map((item) => item.kind) ?? [];
    assert.equal(kinds.filter((kind) => kind === 'image').length, 4, 'снимок на каждый экран');
    assert.ok(acceptance.evidence?.some((item) => item.kind === 'link' && /^http:\/\/127\.0\.0\.1:\d+$/.test(item.url ?? '')));
    assert.ok(acceptance.evidence?.some((item) => item.kind === 'file' && item.name === '.burnex-qa/summary.md'));
    assert.ok(kinds.includes('diff'));
    const preview = acceptance.evidence?.find((item) => item.kind === 'link')?.url as string;
    assert.equal((await fetch(`${preview}/`)).status, 200, 'превью живо, пока гейт ждёт');
    decide(acceptance, 'again', 'крупнее кнопка');

    const acceptanceAgain = await nextWait(paths, answered);
    assert.equal(acceptanceAgain.job, 'acceptance');
    assert.deepEqual(acceptanceAgain.history?.map((round) => round.reason), ['крупнее кнопка']);
    decide(acceptanceAgain, 'ship');

    const result = await running;
    const status = readStatus(result.journal.paths);
    assert.equal(result.status, 'success', failureReport(status));
    assert.equal(jobStatus(status, 'polish'), 'skipped', 'последний проход приёмки — отгрузка, доработки в нём нет');
    assert.equal(jobStatus(status, 'package'), 'success');

    const tree = status.jobs.find((job) => job.id === 'package')?.workspace?.path as string;
    const feedback = readFileSync(join(tree, 'design/feedback.md'), 'utf8');
    assert.match(feedback, /## concept, round 1: redo\n\nбольше котиков/);
    assert.match(feedback, /## acceptance, round 1: again\n\nкрупнее кнопка/);
    assert.match(readFileSync(join(tree, 'product/style.css'), 'utf8'), /polished/);
  });
});
