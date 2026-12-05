import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import type { CliIo } from '../src/kernel/cli/args.js';
import { BurnexError, ExitCode, type ExitCodeValue } from '../src/kernel/errors.js';
import { BUNDLED_BACKENDS } from '../src/parts/backends/bundled.js';
import { builtinRegistry } from '../src/parts/builtin.js';
import { run as runCli } from '../src/parts/cli/main.js';
import { renderConfigReport } from '../src/parts/pipeline/commands/config.js';
import { BUNDLED_BACKEND_PLUGINS, describeBundledBackend } from '../src/parts/pipeline/config/agentProfiles.js';
import { resolveConfig } from '../src/parts/pipeline/config/resolve.js';
import { docsUrl } from '../src/parts/pipeline/document/docs.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { DocumentSchemaError } from '../src/parts/pipeline/document/load.js';
import { locateAt, locateInFile } from '../src/parts/pipeline/document/position.js';
import { closestName, didYouMean } from '../src/parts/pipeline/document/suggest.js';
import { lintPipeline, type Diagnostic } from '../src/parts/pipeline/domain/lint.js';
import { readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import { runPaths, type RunPaths } from '../src/parts/pipeline/run/journal/paths.js';
import { writeDecisionRecord } from '../src/parts/pipeline/run/journal/writer.js';
import { runPipeline } from '../src/parts/pipeline/run/runner.js';
import { makeProject, withHome, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

const HEAD = `version: 1
kind: pipeline
name: t
budget: { wallclock: 10m }
`;

const STEP = `steps: [{ id: c, run: [echo, ok], timeout: 1m, expect: [{ exit_code: 0 }] }]`;

/** Схема выхода с закрытым либо открытым составом полей. */
function outputSchema(closed: boolean): string {
  return JSON.stringify({
    type: 'object',
    properties: { slug: { type: 'string' }, title: { type: 'string' }, tests: { type: 'object', properties: { failed: { type: 'number' } } } },
    required: ['slug'],
    ...(closed ? { additionalProperties: false } : {}),
  });
}

function lint(project: Project): Diagnostic[] {
  const expanded = expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config });
  return lintPipeline(expanded, { config: project.config });
}

function lintText(text: string, files: Readonly<Record<string, string>> = {}): Diagnostic[] {
  return lint(makeProject({ 'burnex.yml': text, ...files }));
}

function refusal(text: string, files: Readonly<Record<string, string>> = {}): BurnexError {
  const project = makeProject({ 'burnex.yml': text, ...files });
  try {
    expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config });
  } catch (error) {
    assert.ok(error instanceof BurnexError);
    return error;
  }
  throw new Error('пайплайн разобрался, хотя не должен был');
}

async function cli(project: Project, argv: readonly string[]): Promise<{ code: ExitCodeValue; out: string }> {
  const lines: string[] = [];
  const io: CliIo = { out: (line) => lines.push(line), err: (line) => lines.push(line), cwd: project.root };
  const code = await withHome(project.home, () => runCli(argv, io));
  return { code, out: lines.join('\n') };
}

function only(diagnostics: readonly Diagnostic[], pattern: RegExp): Diagnostic {
  const found = diagnostics.filter((item) => pattern.test(item.message));
  assert.equal(found.length, 1, JSON.stringify(diagnostics, null, 2));
  return found[0] as Diagnostic;
}

function none(diagnostics: readonly Diagnostic[], pattern: RegExp): void {
  assert.deepEqual(
    diagnostics.filter((item) => pattern.test(item.message)),
    [],
  );
}

describe('lint-diagnostics: подсказка «возможно, имелось в виду»', () => {
  it('называет ближайшее имя при опечатке', () => {
    assert.equal(closestName('timout', ['id', 'timeout', 'expect']), 'timeout');
    assert.equal(closestName('neds', ['needs', 'steps']), 'needs');
    assert.equal(closestName('exit_cod', ['exit_code', 'matches']), 'exit_code');
  });

  it('не различает регистр и разделители', () => {
    assert.equal(closestName('Max-Iterations', ['max_iterations', 'check']), 'max_iterations');
  });

  it('молчит, когда похожего имени нет, и не предлагает само имя', () => {
    assert.equal(closestName('matrix', ['needs', 'steps', 'if']), undefined);
    assert.equal(closestName('needs', ['needs']), undefined);
    assert.equal(didYouMean('services', ['needs', 'steps']), undefined);
    assert.equal(didYouMean('promt', ['prompt']), 'Возможно, имелось в виду «prompt»');
  });
});

describe('lint-diagnostics: адрес справочника', () => {
  it('ведёт на страницу сайта, а не на файл репозитория', () => {
    assert.equal(docsUrl('pipeline-format'), 'https://assertumai.github.io/burnex/ru/reference/pipeline-format/');
    assert.match(docsUrl('config'), /\/ru\/reference\/config\/$/);
  });
});

describe('lint-diagnostics: место в исходном тексте', () => {
  const TEXT = `${HEAD}jobs:
  build:
    needs: []
    steps:
      - id: one
        run: [echo, ok]
`;

  it('называет строку и колонку ключа по пути', () => {
    const project = makeProject({ 'burnex.yml': TEXT });
    assert.deepEqual(locateAt(project.path('burnex.yml'), 'jobs.build.steps.0.run'), { line: 10, column: 9 });
    assert.deepEqual(locateAt(project.path('burnex.yml'), 'jobs.build'), { line: 6, column: 3 });
  });

  it('лишний ключ словаря находит по имени, отсутствующий — по словарю, где ему быть', () => {
    const project = makeProject({ 'burnex.yml': TEXT });
    assert.deepEqual(locateInFile(project.path('burnex.yml'), ['jobs', 'build'], 'steps'), { line: 8, column: 5 });
    assert.deepEqual(locateAt(project.path('burnex.yml'), 'jobs.build.steps.0.timeout'), { line: 9, column: 9 });
  });

  it('путь работы из подключённого файла находит шаги в корне этого файла', () => {
    const project = makeProject({ 'job.yml': 'kind: job\nsteps:\n  - id: one\n    run: [echo, ok]\n' });
    assert.deepEqual(locateAt(project.path('job.yml'), 'jobs.build.steps.0.run'), { line: 4, column: 5 });
  });

  it('позицию внутри текстового файла принимает как есть, а без файла молчит', () => {
    assert.deepEqual(locateAt('/nowhere/prompt.md', '12:5'), { line: 12, column: 5 });
    assert.equal(locateAt('/nowhere/burnex.yml', 'jobs.build'), undefined);
  });
});

describe('lint-diagnostics: отказ схемы документа', () => {
  const TYPOS = `${HEAD}jobs:
  a:
    steps:
      - id: s
        run: [echo, hi]
        timout: 1m
        expect: [{ exit_cod: 0 }]
  b:
    neds: [a]
    for_each: { os: [linux] }
    ${STEP}
`;

  it('собирает все лишние ключи за один проход, каждый со своим местом и подсказкой', () => {
    const error = refusal(TYPOS);
    assert.ok(error instanceof DocumentSchemaError);
    assert.deepEqual(
      error.problems.map((problem) => [problem.message, problem.at, problem.line, problem.column]),
      [
        ['Документ не соответствует схеме: неизвестный ключ timout', 'jobs.a.steps.0', 10, 9],
        ['Документ не соответствует схеме: неизвестный ключ exit_cod', 'jobs.a.steps.0.expect.0', 11, 20],
        ['Документ не соответствует схеме: неизвестный ключ neds', 'jobs.b', 13, 5],
        ['Документ не соответствует схеме: неизвестный ключ for_each', 'jobs.b', 14, 5],
      ],
    );
    assert.match(error.problems[0]?.hint ?? '', /«timeout»/);
    assert.match(error.problems[1]?.hint ?? '', /«exit_code»/);
    assert.match(error.problems[2]?.hint ?? '', /«needs»/);
    // Ключу, ни на что не похожему, подсказка об опечатке не выдумывается.
    assert.doesNotMatch(error.problems[3]?.hint ?? '', /имелось в виду/);
  });

  it('первое замечание остаётся самой ошибкой, остальные названы в подсказке', () => {
    const error = refusal(TYPOS);
    assert.match(error.message, /неизвестный ключ timout/);
    assert.equal(error.at, 'jobs.a.steps.0');
    assert.match(error.hint ?? '', /Ещё замечаний: 3/);
    assert.match(error.hint ?? '', /assertumai\.github\.io\/burnex\/ru\/reference\/pipeline-format\//);
  });

  it('burnex lint печатает каждое замечание с файлом, строкой и колонкой и подводит итог', async () => {
    const project = makeProject({ 'burnex.yml': TYPOS });
    const result = await cli(project, ['lint', 'burnex.yml']);

    assert.equal(result.code, ExitCode.configError);
    const file = project.path('burnex.yml');
    for (const where of [`${file}:10:9: jobs.a.steps.0`, `${file}:11:20: jobs.a.steps.0.expect.0`, `${file}:13:5: jobs.b`]) {
      assert.ok(result.out.includes(`где: ${where}`), result.out);
    }
    assert.match(result.out, /ошибок 4, предупреждений 0/);
    assert.doesNotMatch(result.out, /docs\/pipeline-format\.md/);
  });

  it('говорит словами формата, а не словами библиотеки', () => {
    const cases: readonly (readonly [string, RegExp])[] = [
      [`${HEAD}inputs:\n  langs: { type: list }\njobs:\n  a:\n    ${STEP}\n`, /ожидается одно из: string, text, bool, int/],
      [`${HEAD}jobs:\n  a:\n    description: [раз, два]\n    ${STEP}\n`, /ожидается строка, получено: список/],
      [`${HEAD}jobs:\n  a:\n    steps: []\n`, /число элементов должно быть не меньше 1/],
      [`${HEAD}jobs:\n  a:\n`, /получено: пустое значение/],
    ];
    for (const [text, expected] of cases) {
      const error = refusal(text);
      assert.match(error.message, expected);
      assert.doesNotMatch(error.message, /Invalid|expected|received|Too small|Unrecognized/);
    }
  });

  it('ошибку синтаксиса YAML называет позицией, а текст разборщика уносит в подсказку', async () => {
    const project = makeProject({ 'burnex.yml': `${HEAD}jobs:\n  a:\n    steps: [{ id: s, run: [a, b }\n` });
    const result = await cli(project, ['lint', 'burnex.yml']);

    assert.equal(result.code, ExitCode.configError);
    assert.match(result.out, /ошибка: Документ не разбирается как YAML\n/);
    assert.ok(result.out.includes(`где: ${project.path('burnex.yml')}:7:`), result.out);
    assert.match(result.out, /Разборщик YAML: /);
  });

  it('тем же разбором отвечает файл конфигурации', () => {
    const project = makeProject({ '.burnex/config.yml': 'defaults:\n  modle: opus\n  efort: high\n' });
    assert.throws(
      () =>
        resolveConfig({
          cwd: project.root,
          home: project.home,
          globalPath: join(project.home, '.burnex', 'config.yml'),
          projectPath: project.path('.burnex/config.yml'),
        }),
      (error: unknown) => {
        assert.ok(error instanceof DocumentSchemaError);
        assert.match(error.message, /^Конфигурация не соответствует схеме: неизвестный ключ modle/);
        assert.deepEqual(
          error.problems.map((problem) => [problem.message, problem.line]),
          [
            ['Конфигурация не соответствует схеме: неизвестный ключ modle', 2],
            ['Конфигурация не соответствует схеме: неизвестный ключ efort', 3],
          ],
        );
        assert.match(error.problems[0]?.hint ?? '', /«model»/);
        assert.match(error.problems[1]?.hint ?? '', /«effort»/);
        assert.match(error.hint ?? '', /\/ru\/reference\/config\//);
        return true;
      },
    );
  });
});

describe('lint-diagnostics: вид шага', () => {
  it('агентский шаг без prompt не объявляется «неизвестным видом agent»', () => {
    const error = refusal(`${HEAD}jobs:\n  a:\n    steps:\n      - id: s\n        agent: claude\n        timeout: 1m\n`);
    assert.match(error.message, /Шаг не называет свой вид: ключ agent — поля вида agent/);
    assert.match(error.hint ?? '', /нужен prompt/);
    assert.doesNotMatch(`${error.message} ${error.hint ?? ''}`, /неизвестен|Доступны/);
  });

  it('опечатка в имени вида получает подсказку и перечень видов', () => {
    const error = refusal(
      `${HEAD}jobs:\n  a:\n    steps:\n      - id: s\n        decison:\n          prompt: ок?\n          outcomes: { yes: continue }\n`,
    );
    assert.match(error.message, /Вид шага decison неизвестен/);
    assert.match(error.hint ?? '', /Возможно, имелось в виду «decision»\. Доступны: /);
  });

  it('лишний ключ вида шага ловится и рядом с отложенной подстановкой', () => {
    const decision = (extra: string): string =>
      `${HEAD}jobs:\n  g:\n    steps:\n      - id: a\n        decision:\n          prompt: ок?\n${extra}          outcomes: { yes: continue }\n`;

    for (const extra of ['          artifacts: ["x.png"]\n', '          artifacts: ["${run.dir}/x.png"]\n']) {
      const error = refusal(decision(extra));
      assert.match(error.message, /Поля вида шага decision не соответствуют его схеме: .*неизвестный ключ artifacts/);
      assert.equal(error.at, 'jobs.g.steps.0.decision');
    }
  });

  it('отложенная подстановка в объявленном поле вида шага отказом не считается', () => {
    const diagnostics = lintText(
      `${HEAD}jobs:\n  g:\n    steps:\n      - id: a\n        decision:\n          prompt: "прогон \${run.id}: продолжить?"\n          outcomes: { yes: continue }\n`,
    );
    assert.deepEqual(
      diagnostics.filter((item) => item.severity === 'error'),
      [],
    );
  });

  it('uses работы, указывающий на пайплайн, называет причину, а не лишний ключ', () => {
    const error = refusal(`${HEAD}jobs:\n  g:\n    uses: ./other.yml\n`, { 'other.yml': `${HEAD}jobs:\n  a:\n    ${STEP}\n` });
    assert.match(error.message, /Работа g подключает ключом uses пайплайн, а не файл работы/);
    assert.match(error.hint ?? '', /kind: job/);
  });
});

describe('lint-diagnostics: поля выхода работы', () => {
  const producer = (closed: boolean): Readonly<Record<string, string>> => ({ 'concept.json': outputSchema(closed) });
  const pipeline = (consumer: string, tail = ''): string => `${HEAD}jobs:
  concept:
    output: { from: think }
    steps:
      - id: think
        agent: claude
        prompt: придумай
        output_schema: ./concept.json
        timeout: 1m
        permissions: { mode: plan }
  build:
    needs: [concept]
${consumer}
${tail}`;

  it('поле вне закрытой схемы в подстановке — ошибка с подсказкой и перечнем объявленных', () => {
    const diagnostics = lintText(pipeline('    steps: [{ id: c, run: [echo, "${jobs.concept.output.slugg}"], timeout: 1m }]'), producer(true));
    const found = only(diagnostics, /не объявляет поле «slugg»/);
    assert.equal(found.severity, 'error');
    assert.match(found.message, /Работа build подставляет jobs\.concept\.output\.slugg/);
    assert.match(found.hint ?? '', /Возможно, имелось в виду «slug»/);
    assert.match(found.hint ?? '', /Объявлены: slug, title, tests/);
    assert.match(found.hint ?? '', /additionalProperties: false/);
    assert.equal(found.at, 'jobs.build.steps.0.run.1');
  });

  it('то же поле при открытой схеме — предупреждение', () => {
    const diagnostics = lintText(pipeline('    steps: [{ id: c, run: [echo, "${jobs.concept.output.slugg}"], timeout: 1m }]'), producer(false));
    assert.equal(only(diagnostics, /не объявляет поле «slugg»/).severity, 'warning');
  });

  it('условие if и вложенное поле проверяются той же схемой', () => {
    const diagnostics = lintText(
      pipeline(`    if: "jobs.concept.output.titel == 'x' or jobs.concept.output.tests.faild > 0"\n    ${STEP}`),
      producer(true),
    );
    assert.equal(only(diagnostics, /«titel»/).at, 'jobs.build.if');
    assert.match(only(diagnostics, /«titel»/).message, /Условие работы build читает/);
    assert.match(only(diagnostics, /«faild»/).hint ?? '', /«failed»/);
  });

  it('объявленные поля, включая вложенные, замечаний не дают', () => {
    const diagnostics = lintText(
      pipeline(`    if: "jobs.concept.output.tests.failed > 0"\n    steps: [{ id: c, run: [echo, "\${jobs.concept.output.slug}"], timeout: 1m }]`),
      producer(true),
    );
    none(diagnostics, /не объявляет поле|выхода не объявляет/);
  });

  it('ссылка на выход работы без output — ошибка: выхода не будет ни при каком ходе прогона', () => {
    const diagnostics = lintText(
      `${HEAD}jobs:\n  plan:\n    ${STEP}\n  ship:\n    needs: [plan]\n    steps: [{ id: c, run: [echo, "\${jobs.plan.output.target}"], timeout: 1m }]\n`,
    );
    const found = only(diagnostics, /работа plan выхода не объявляет/);
    assert.equal(found.severity, 'error');
    assert.match(found.hint ?? '', /output: \{ from: <шаг> \}/);
  });

  it('условие while цикла читает выход по той же схеме, что и работы', () => {
    const diagnostics = lintText(
      `${HEAD}loops:
  rounds: { jobs: [gate, polish], while: "jobs.gate.output.outcom == 'again'", max_iterations: 3, cost: 5 }
jobs:
  gate:
    output: { from: ask }
    steps:
      - id: ask
        decision:
          prompt: ещё раз?
          outcomes: { again: continue, ship: continue }
  polish:
    needs: [gate]
    if: "jobs.gate.output.outcome == 'again'"
    ${STEP}
`,
    );
    const found = only(diagnostics, /«outcom»/);
    assert.match(found.message, /Условие while цикла rounds читает jobs\.gate\.output\.outcom/);
    assert.match(found.hint ?? '', /«outcome»/);
    assert.match(found.hint ?? '', /вид шага decision/);
    assert.equal(found.at, 'loops.rounds.while');
  });

  it('ссылка работы на собственный выход этой проверкой не разбирается', () => {
    const diagnostics = lintText(
      `${HEAD}jobs:\n  probe:\n    steps: [{ id: c, run: [echo, "\${jobs.probe.output.slug}"], timeout: 1m }]\n`,
    );
    none(diagnostics, /выхода не объявляет/);
  });
});

describe('lint-diagnostics: каскад пропуска и транзитивные зависимости', () => {
  const GATED = `${HEAD}inputs:
  skip_gate: { type: bool, default: false }
jobs:
  plan:
    ${STEP}
  gate:
    needs: [plan]
    if: "not inputs.skip_gate"
    ${STEP}
  build:
    needs: [gate]
    ${STEP}
  ship:
    needs: [build]
    ${STEP}
`;

  it('условная работа, за которой пропускается всё остальное, даёт предупреждение на первой жертве', () => {
    const found = only(lintText(GATED), /прогон завершится успехом, не исполнив ничего ниже неё/);
    assert.equal(found.severity, 'warning');
    assert.match(found.message, /условие if работы gate ложно.*работа build и ещё 1 за ней будет молча пропущена/);
    assert.equal(found.at, 'jobs.build.needs');
    assert.match(found.hint ?? '', /needs: \[plan, gate\]/);
    assert.match(found.hint ?? '', /on: always/);
  });

  it('запись needs из подсказки снимает предупреждение и не считается лишней транзитивной', () => {
    const diagnostics = lintText(GATED.replace('needs: [gate]', 'needs: [plan, gate]'));
    none(diagnostics, /прогон завершится успехом, не исполнив/);
    none(diagnostics, /транзитивн/);
  });

  it('молчит, когда ниже условия остаётся исполняемая работа или пропуск записан явно', () => {
    const joined = GATED.replace('  ship:\n    needs: [build]', '  ship:\n    needs: [build]\n    on: always');
    none(lintText(joined), /прогон завершится успехом, не исполнив/);

    // То же условие у первой работы ниже — автор записал пропуск сам, и за
    // остальной цепочкой замечание уже не гонится.
    const explicit = GATED.replace('  build:\n    needs: [gate]', '  build:\n    needs: [gate]\n    if: "not inputs.skip_gate"');
    none(lintText(explicit), /прогон завершится успехом, не исполнив/);
  });

  it('другое условие ниже по цепочке — уже своя развилка, и о ней сказано отдельно', () => {
    const second = GATED.replace('  build:\n    needs: [gate]', '  build:\n    needs: [gate]\n    if: "inputs.skip_gate"');
    const found = only(lintText(second), /прогон завершится успехом, не исполнив/);
    assert.match(found.message, /условие if работы build ложно.*работа ship будет молча пропущена/);
  });

  it('транзитивная зависимость через безусловную работу по-прежнему названа лишней', () => {
    const diagnostics = lintText(
      `${HEAD}jobs:\n  a:\n    ${STEP}\n  b:\n    needs: [a]\n    ${STEP}\n  c:\n    needs: [a, b]\n    ${STEP}\n`,
    );
    const found = only(diagnostics, /транзитивн/);
    assert.equal(found.severity, 'warning');
    assert.match(found.hint ?? '', /когда прямая может быть пропущена/);
  });
});

describe('lint-diagnostics: объявленное, но не исполняемое', () => {
  it('on_fail.analyze принимается с предупреждением', () => {
    const diagnostics = lintText(
      `${HEAD}jobs:\n  a:\n    steps:\n      - id: s\n        run: [npm, test]\n        timeout: 1m\n        on_fail: { analyze: claude, prompt: почему упало }\n`,
    );
    const found = only(diagnostics, /on_fail\.analyze/);
    assert.equal(found.severity, 'warning');
    assert.match(found.message, /Шаг a\/s объявляет on_fail\.analyze, но эта версия движка разбор сбоя не исполняет/);
    assert.equal(found.at, 'jobs.a.steps.0.on_fail');
    assert.match(found.hint ?? '', /on: failure/);
  });

  it('triggers.schedule принимается с предупреждением', () => {
    const diagnostics = lintText(`${HEAD}triggers:\n  schedule:\n    - cron: "0 3 * * *"\njobs:\n  a:\n    ${STEP}\n`);
    const found = only(diagnostics, /triggers\.schedule объявлено/);
    assert.equal(found.severity, 'warning');
    assert.equal(found.at, 'triggers.schedule');
    assert.match(found.hint ?? '', /--scheduled/);
  });

  it('пайплайн без обоих ключей этих предупреждений не получает', () => {
    none(lintText(`${HEAD}jobs:\n  a:\n    ${STEP}\n`), /on_fail|triggers\.schedule/);
  });
});

describe('lint-diagnostics: бэкенд из пакета, не включённый плагином', () => {
  it('перечень конфигурации совпадает с каталогом поставляемых адаптеров', () => {
    const catalogue = Object.fromEntries(
      BUNDLED_BACKENDS.flatMap((entry) => Object.keys(entry.plugin.backends ?? {}).map((name) => [name, entry.specifier])),
    );
    assert.deepEqual(BUNDLED_BACKEND_PLUGINS, catalogue);
  });

  it('подсказка называет строку и оба файла, куда её дописать', () => {
    const diagnostics = lintText(
      `${HEAD}jobs:\n  a:\n    steps:\n      - id: s\n        agent: codex\n        prompt: привет\n        timeout: 1m\n        permissions: { mode: plan }\n`,
    );
    const found = only(diagnostics, /Неизвестный бэкенд codex/);
    assert.equal(found.severity, 'error');
    assert.match(found.hint ?? '', /добавьте строку «plugins: \[burnex\/backends\/codex\]»/);
    assert.match(found.hint ?? '', /\.burnex\/config\.yml проекта либо в ~\/\.burnex\/config\.yml/);
  });

  it('имени вне каталога включение плагина не обещается', () => {
    assert.equal(describeBundledBackend('gemini'), undefined);
  });
});

describe('lint-diagnostics: потолки, которые поднимает домашний конфиг', () => {
  interface Box {
    readonly home: string;
    readonly cwd: string;
    readonly globalPath: string;
    readonly projectPath: string;
  }

  function box(files: { readonly global?: string; readonly project?: string }): Box {
    const root = tempDir('ceilings-');
    const home = join(root, 'home');
    const cwd = join(root, 'project');
    mkdirSync(join(home, '.burnex'), { recursive: true });
    mkdirSync(join(cwd, '.burnex'), { recursive: true });
    const globalPath = join(home, '.burnex', 'config.yml');
    const projectPath = join(cwd, '.burnex', 'config.yml');
    if (files.global !== undefined) writeFileSync(globalPath, files.global);
    if (files.project !== undefined) writeFileSync(projectPath, files.project);
    return { home, cwd, globalPath, projectPath };
  }

  function resolveIn(place: Box, flags?: Record<string, unknown>): ReturnType<typeof resolveConfig> {
    return resolveConfig({ ...place, ...(flags === undefined ? {} : { flags }) });
  }

  const HOUR = 60 * 60 * 1000;

  it('домашний конфиг поднимает limits.wallclock, limits.cost и limits.tokens над встроенными', () => {
    const { config } = resolveIn(box({ global: 'limits:\n  wallclock: 12h\n  cost: 500\n  tokens: 400M\n' }));
    assert.equal(config.limits.wallclockMs, 12 * HOUR);
    assert.equal(config.limits.costMicroUsd, 500_000_000);
    assert.equal(config.limits.tokens, 400_000_000);
  });

  it('проектный конфиг и флаг поднять потолок не могут, но ужесточают поднятый', () => {
    const builtin = resolveIn(box({})).config.limits;

    const project = resolveIn(box({ project: 'limits:\n  wallclock: 12h\n  cost: 500\n' })).config.limits;
    assert.equal(project.wallclockMs, builtin.wallclockMs);
    assert.equal(project.costMicroUsd, builtin.costMicroUsd);

    const flag = resolveIn(box({}), { 'limits.wallclock': '12h' }).config.limits;
    assert.equal(flag.wallclockMs, builtin.wallclockMs);

    const tightened = resolveIn(box({ global: 'limits:\n  wallclock: 12h\n', project: 'limits:\n  wallclock: 6h\n' }));
    assert.equal(tightened.config.limits.wallclockMs, 6 * HOUR);
  });

  it('прочие потолки домашний конфиг не поднимает', () => {
    const builtin = resolveIn(box({})).config.limits;
    const raised = resolveIn(box({ global: `limits:\n  iterations: ${builtin.iterations + 5}\n` })).config.limits;
    assert.equal(raised.iterations, builtin.iterations);
  });

  it('burnex config называет поднятый потолок и слой, чья просьба не действует', () => {
    const raised = box({ global: 'limits:\n  wallclock: 12h\n', project: 'limits:\n  cost: 500\n' });
    const lines = renderConfigReport(resolveIn(raised));

    const wallclock = lines.find((line) => line.includes('limits.wallclock'));
    assert.ok(wallclock !== undefined);
    assert.match(wallclock, /12h/);
    assert.ok(wallclock.includes(raised.globalPath), wallclock);
    assert.match(wallclock, /— поднят над 4h \(встроенное умолчание\)/);

    const cost = lines.find((line) => line.includes('limits.cost'));
    assert.ok(cost !== undefined);
    assert.match(cost, /\$100\.00/);
    assert.ok(cost.includes(`${raised.projectPath} просит $500.00 — не действует: потолок поднимает только домашний конфиг`), cost);
  });

  it('отказ линта на превышении потолка говорит, где его поднять', () => {
    const diagnostics = lintText(`${HEAD.replace('10m', '30h')}jobs:\n  a:\n    ${STEP}\n`);
    const found = only(diagnostics, /budget\.wallclock 30h превышает потолок limits\.wallclock/);
    assert.equal(found.severity, 'error');
    assert.match(found.hint ?? '', /limits\.wallclock: 30h в ~\/\.burnex\/config\.yml/);
    assert.match(found.hint ?? '', /burnex config/);
  });

  it('пайплайн под поднятым потолком проходит линт', () => {
    const project = makeProject({ 'burnex.yml': `${HEAD.replace('10m', '30h')}jobs:\n  a:\n    ${STEP}\n` });
    writeFileSync(join(project.home, '.burnex', 'config.yml'), 'limits:\n  wallclock: 48h\n');
    const { config } = resolveConfig({
      cwd: project.root,
      home: project.home,
      globalPath: join(project.home, '.burnex', 'config.yml'),
      projectPath: project.path('.burnex/config.yml'),
    });
    const expanded = expandPipeline({ pipelinePath: project.path('burnex.yml'), config });
    none(lintPipeline(expanded, { config }), /превышает потолок/);
  });
});

describe('lint-diagnostics: правки не привязаны к одной только changed_only', () => {
  const agentJob = (tail: string): string => `${HEAD}jobs:
  fix:
${tail}    steps:
      - id: apply
        agent: claude
        prompt: почини
        timeout: 5m
        permissions: { mode: acceptEdits }
        expect:
          - changed_only: ["src/**"]
`;

  it('шаг, чьи правки проверяет только changed_only, получает предупреждение', () => {
    const diagnostics = lintText(agentJob(''));
    assert.equal(diagnostics.filter((item) => /changed_only/.test(item.message) && item.severity === 'warning').length, 1);
  });

  it('проверка цикла until по существу снимает его', () => {
    const diagnostics = lintText(agentJob('    until:\n      max_iterations: 2\n      check:\n        - cmd: npm test\n'));
    assert.deepEqual(
      diagnostics.filter((item) => /changed_only/.test(item.message)),
      [],
    );
  });
});

/**
 * Рецепт «петля обратной связи с человеком» (`docs/decisions.md`, навык):
 * шаг decision — точка входа цикла, исход с эффектом `continue` и причиной
 * решения (`burnex decide … --reason`) задаёт работу следующей работе, а
 * `while` по исходу решает, нужен ли ещё проход.
 */
describe('lint-diagnostics: петля обратной связи с человеком', () => {
  const FEEDBACK = `${HEAD}workspace:
  mode: cwd
loops:
  rounds:
    jobs: [review, polish]
    while: "jobs.review.output.outcome == 'again'"
    max_iterations: 3
    cost: 5
jobs:
  review:
    output: { from: ask }
    steps:
      - id: ask
        decision:
          prompt: Принять сборку или вернуть на доработку?
          outcomes:
            ship: continue
            again: { effect: continue, label: Доработать }
  polish:
    needs: [review]
    if: "jobs.review.output.outcome == 'again'"
    steps:
      - id: apply
        run: [sh, -c, 'printf "%s\\n" "$1" >> feedback.txt', note, "\${jobs.review.output.reason}"]
        timeout: 1m
        expect: [{ exit_code: 0 }]
  publish:
    needs: [review, polish]
    ${STEP}
`;

  async function waitUntil(predicate: () => boolean, timeoutMs = 10_000): Promise<void> {
    const started = Date.now();
    while (!predicate()) {
      if (Date.now() - started > timeoutMs) throw new Error('условие не выполнилось вовремя');
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
  }

  async function findRunPaths(runsRoot: string): Promise<RunPaths> {
    const { readdirSync } = await import('node:fs');
    await waitUntil(() => readdirSync(runsRoot).some((name) => name !== 'projects.json'));
    const projectKey = readdirSync(runsRoot).find((name) => name !== 'projects.json') as string;
    const projectDir = join(runsRoot, projectKey);
    await waitUntil(() => readdirSync(projectDir).some((name) => name !== 'latest'));
    const runId = readdirSync(projectDir).find((name) => name !== 'latest') as string;
    return runPaths(runsRoot, projectKey, runId);
  }

  it('рецепт проходит линт без замечаний', () => {
    assert.deepEqual(lintText(FEEDBACK), []);
  });

  it('причина решения доходит до следующей работы, а исход ship закрывает цикл', async () => {
    const runsRoot = tempDir('runs-');
    const project = makeProject({ 'burnex.yml': FEEDBACK });
    const registry = builtinRegistry();
    const promise = runPipeline({
      expanded: expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config, registry }),
      config: { ...project.config, runs: { ...project.config.runs, root: runsRoot } },
      projectRoot: project.root,
      cwd: project.root,
      registry,
      decisionPollIntervalMs: 20,
    });

    const paths = await findRunPaths(runsRoot);
    const awaiting = (): string | undefined => readStatus(paths).awaiting?.[0]?.wait_id;

    await waitUntil(() => awaiting() !== undefined);
    const first = awaiting() as string;
    writeDecisionRecord(paths, first, { outcome: 'again', reason: 'кнопка «Старт» слишком мелкая' });

    await waitUntil(() => awaiting() !== undefined && awaiting() !== first);
    writeDecisionRecord(paths, awaiting() as string, { outcome: 'ship' });

    const result = await promise;
    assert.equal(result.status, 'success');
    assert.equal(readFileSync(project.path('feedback.txt'), 'utf8'), 'кнопка «Старт» слишком мелкая\n');
    const status = readStatus(paths);
    const outcome = (id: string): string | undefined => status.jobs.find((job) => job.id === id)?.status;
    assert.equal(outcome('publish'), 'success');
    // Второй проход: человек принял сборку, доработка пропущена своим условием.
    assert.equal(outcome('polish'), 'skipped');
  });
});
