import assert from 'node:assert/strict';
import { cpSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

import type { CliIo } from '../src/kernel/cli/args.js';
import { run as runCli } from '../src/parts/cli/main.js';
import { ExitCode, type ExitCodeValue } from '../src/kernel/errors.js';
import { makeProject, withHome, type Project } from './helpers.js';

/**
 * Каждый пайплайн каталога `examples/` проходит `burnex lint` на свежей
 * установке — как есть либо под условием, которое называет
 * `examples/README.md`. Таблица ниже повторяет таблицу README: пример, которого
 * в ней нет, роняет тест, и пример не может молча отстать от формата, а README —
 * от примера.
 */

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const EXAMPLES = join(ROOT, 'examples');

interface Condition {
  /** Значения `--input`. */
  readonly inputs?: readonly string[];
  /** Строки `plugins:` домашней конфигурации. */
  readonly plugins?: readonly string[];
  /** Файлы целевого репозитория, которых пример ждёт в корне проекта. */
  readonly files?: readonly string[];
  /** Пример ставится пакетом и линтуется по адресу, а не по пути. */
  readonly packaged?: { readonly name: string; readonly address: string };
  /** Слова README, которыми условие названо читателю. */
  readonly readme: readonly string[];
}

const CODEX = { plugins: ['burnex/backends/codex'], readme: ['плагин Codex'] } as const;

const CONDITIONS: Readonly<Record<string, Condition>> = {
  'minimal/burnex.yml': { inputs: ['topic=сессии'], readme: ['--input topic='] },
  'acceptance/burnex.yml': { readme: [] },
  'decision/burnex.yml': { readme: [] },
  'decision/choices.yml': { readme: [] },
  'preview/burnex.yml': { readme: [] },
  'fanout/matrix.yml': { readme: [] },
  'fanout/merge.yml': { readme: [] },
  'fanout/step-outputs.yml': { readme: [] },
  'fanout/expressions.yml': { readme: [] },
  'loops/burnex.yml': { readme: [] },
  'home/burnex.yml': CODEX,
  'home/burnex.en.yml': CODEX,
  'review/burnex.yml': CODEX,
  'review/burnex-defend.yml': CODEX,
  'discuss/burnex.yml': CODEX,
  'codex/burnex.yml': CODEX,
  'copilot/burnex.yml': { plugins: ['burnex/backends/copilot'], readme: ['плагин Copilot'] },
  'packages/hello/pipelines/greet.yml': {
    packaged: { name: 'hello', address: 'hello:greet' },
    readme: ['hello:greet'],
  },
  'target-state/openspec-change.yml': {
    inputs: ['change=add-login'],
    files: ['AGENTS.md'],
    readme: ['--input change=', 'AGENTS.md'],
  },
};

/** Файлы `*.yml` каталога, объявляющие `kind: pipeline`, путями от `examples/`. */
function pipelineFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) return entry.name === 'node_modules' ? [] : pipelineFiles(full);
    if (!entry.name.endsWith('.yml') || !/^kind:\s*pipeline\s*$/m.test(readFileSync(full, 'utf8'))) return [];
    return [relative(EXAMPLES, full)];
  });
}

async function lint(project: Project, argv: readonly string[]): Promise<{ code: ExitCodeValue; stdout: string }> {
  const stdout: string[] = [];
  const io: CliIo = { out: (line) => stdout.push(line), err: (line) => stdout.push(line), cwd: project.root };
  const code = await withHome(project.home, () => runCli(['lint', ...argv], io));
  return { code, stdout: stdout.join('\n') };
}

/** Проект с копией примера и условием из таблицы; возвращает, что линтовать. */
function install(file: string, condition: Condition, options: { readonly plugins: boolean }): { project: Project; target: string } {
  const project = makeProject();
  const [top] = file.split('/') as [string];
  if (condition.packaged === undefined) {
    cpSync(join(EXAMPLES, top), project.root, { recursive: true });
  } else {
    const source = join(EXAMPLES, dirname(dirname(file)));
    cpSync(source, join(project.root, '.burnex', 'packages', condition.packaged.name), { recursive: true });
  }
  for (const name of condition.files ?? []) project.write(name, '# правила проекта\n');
  if (options.plugins && condition.plugins !== undefined) {
    writeFileSync(
      join(project.home, '.burnex', 'config.yml'),
      `plugins:\n${condition.plugins.map((plugin) => `  - ${plugin}\n`).join('')}`,
    );
  }
  return { project, target: condition.packaged?.address ?? file.split('/').slice(1).join('/') };
}

describe('examples: каждый пайплайн проходит burnex lint под условием из README', () => {
  it('таблица условий называет ровно те пайплайны, что лежат в examples/', () => {
    assert.deepEqual(pipelineFiles(EXAMPLES).sort(), Object.keys(CONDITIONS).sort());
  });

  for (const [file, condition] of Object.entries(CONDITIONS)) {
    it(`${file}: lint проходит без ошибок и предупреждений`, async () => {
      const { project, target } = install(file, condition, { plugins: true });
      const inputs = (condition.inputs ?? []).flatMap((value) => ['--input', value]);
      const outcome = await lint(project, [target, ...inputs]);

      assert.equal(outcome.code, ExitCode.ok, outcome.stdout);
      assert.equal(outcome.stdout.trim(), `ok: ${target}`);
    });
  }

  for (const [file, condition] of Object.entries(CONDITIONS)) {
    if (condition.plugins === undefined) continue;
    it(`${file}: без плагина lint отказывает и называет строку, которую нужно добавить`, async () => {
      const { project, target } = install(file, condition, { plugins: false });
      const outcome = await lint(project, [target]);

      assert.equal(outcome.code, ExitCode.configError, outcome.stdout);
      for (const plugin of condition.plugins ?? []) {
        assert.ok(outcome.stdout.includes(`plugins: [${plugin}]`), outcome.stdout);
        assert.match(outcome.stdout, /\.burnex\/config\.yml/);
      }
    });
  }

  it('README называет каждый пример и его условие', () => {
    const readme = readFileSync(join(EXAMPLES, 'README.md'), 'utf8');
    for (const [file, condition] of Object.entries(CONDITIONS)) {
      const row = readme.split('\n').find((line) => line.startsWith('|') && line.includes(`\`${file}\``));
      assert.ok(row !== undefined, `в таблице README нет строки примера ${file}`);
      for (const words of condition.readme) assert.ok(row.includes(words), `строка README о ${file} не называет условие «${words}»`);
    }
  });
});
