import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { BurnexError, ExitCode } from '../src/kernel/errors.js';
import type { ParsedArgs } from '../src/kernel/cli/types.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { readInputDeclarations, readInputFiles } from '../src/parts/pipeline/document/inputFiles.js';
import { ParamsError, exampleRunCommand, inputsTable, resolveParams } from '../src/parts/pipeline/document/params.js';
import { ParamSchema, type RawParam } from '../src/parts/pipeline/document/schema.js';
import { runRunCommand } from '../src/parts/pipeline/commands/run.js';
import { inputErrors, inputFieldsOf } from '../src/parts/ui/runLaunch/inputCheck.js';
import { displayInputs } from '../src/parts/pipeline/document/displayInputs.js';
import type { Step } from '../src/parts/pipeline/document/model.js';
import { makeProject, withHome } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * Входы пайплайна для человека (`pipeline-definition`, «Входы пайплайна»):
 * описание, пример, перечень, многострочный текст и границы целого; все
 * претензии к переданным значениям разом; таблица входов и готовая команда в
 * отказе `burnex run` и по `burnex run --inputs`; `--input имя=@файл`.
 */

const GAME = `
version: 1
kind: pipeline
name: game
inputs:
  prompt:
    type: text
    required: true
    description: О чём игра
    example: уютная головоломка
  languages: { type: string, enum: [en, ru, de], default: en, description: Язык интерфейса }
  levels: { type: int, min: 1, max: 20, default: 5 }
  skip_review: { type: bool, default: false }
  owner: { type: string, required: true }
jobs:
  build:
    steps:
      - id: dump
        run: [sh, -c, 'printf "%s" "\${inputs.prompt}" > seen.txt']
`;

function asRunCommand(step: Step | undefined): unknown {
  return step?.kind === 'run' ? step.command : undefined;
}

function declared(yaml: Record<string, unknown>): Record<string, RawParam> {
  return Object.fromEntries(Object.entries(yaml).map(([name, spec]) => [name, ParamSchema.parse(spec)]));
}

const DECLARED = declared({
  prompt: { type: 'text', required: true, description: 'О чём игра', example: 'уютная головоломка' },
  languages: { type: 'string', enum: ['en', 'ru', 'de'], default: 'en', description: 'Язык интерфейса' },
  levels: { type: 'int', min: 1, max: 20, default: 5 },
  skip_review: { type: 'bool', default: false },
  owner: { type: 'string', required: true },
});

function problemsOf(run: () => unknown): ParamsError {
  try {
    run();
  } catch (error) {
    assert.ok(error instanceof ParamsError, String(error));
    return error;
  }
  assert.fail('ожидался отказ входов');
}

describe('pipeline-definition: сведение входов', () => {
  it('все претензии разом: недостающие, неизвестный с подсказкой, перечень, границы', () => {
    const error = problemsOf(() =>
      resolveParams(DECLARED, { promt: 'x', languages: 'fr', levels: '50' }, { file: 'p.yml', what: 'inputs' }),
    );
    assert.deepEqual(
      error.problems.map((problem) => [problem.name, problem.kind]),
      [
        ['promt', 'unknown'],
        ['prompt', 'missing'],
        ['languages', 'invalid'],
        ['levels', 'invalid'],
        ['owner', 'missing'],
      ],
    );
    assert.match(error.message, /Входы пайплайна не подходят \(5\)/);
    assert.match(error.hint ?? '', /Вход promt не объявлен \(возможно, имелся в виду: prompt\)/);
    assert.match(error.hint ?? '', /значение fr не из перечня: en, ru, de/);
    assert.match(error.hint ?? '', /не больше 20, получено 50/);
    assert.match(error.hint ?? '', /Входы пайплайна:/);
  });

  it('только недостающие — одной строкой с именами', () => {
    const error = problemsOf(() => resolveParams(DECLARED, {}, { file: 'p.yml', what: 'inputs' }));
    assert.equal(error.message, 'Не переданы обязательные входы: prompt, owner');
  });

  it('один недостающий — прежняя форма с местом и подсказкой', () => {
    const one = declared({ change: { type: 'string', required: true } });
    const error = problemsOf(() => resolveParams(one, {}, { file: 'p.yml', what: 'inputs' }));
    assert.equal(error.message, 'Не передан обязательный вход change');
    assert.equal(error.at, 'inputs.change');
    assert.match(error.hint ?? '', /--input change=<значение>/);
  });

  it('годные значения приводятся: text — строкой, int — числом, умолчания подставлены', () => {
    const out = resolveParams(DECLARED, { prompt: 'a\nb', owner: 'ann', levels: '7' }, { file: 'p.yml', what: 'inputs' });
    assert.deepEqual(out, { prompt: 'a\nb', languages: 'en', levels: 7, skip_review: false, owner: 'ann' });
  });

  it('параметры работы говорят «параметр» и перечисляют объявленные', () => {
    const error = problemsOf(() =>
      resolveParams(declared({ target: { type: 'string', required: true } }), { tagret: 'x' }, { file: 'j.yml', what: 'with', owner: 'jobs.build' }),
    );
    assert.match(error.hint ?? '', /Параметр tagret не объявлен \(возможно, имелся в виду: target\)/);
    assert.match(error.hint ?? '', /Объявлены: target/);
  });
});

describe('pipeline-definition: проверка объявления входа', () => {
  const expand = (inputs: string, values: Record<string, string> = {}): unknown => {
    const project = makeProject({
      'burnex.yml': `version: 1\nkind: pipeline\ninputs:\n${inputs}\njobs:\n  a:\n    steps: [{ id: s, run: [node, -v] }]\n`,
    });
    return expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config, inputs: values });
  };
  const refusal = (inputs: string): string => {
    try {
      expand(inputs);
    } catch (error) {
      assert.ok(error instanceof BurnexError);
      return `${error.message} @ ${error.location() ?? ''}`;
    }
    assert.fail('ожидался отказ объявления');
  };

  it('умолчание вне перечня отклонено с местом ключа', () => {
    assert.match(refusal('  lang: { type: string, enum: [en, ru], default: fr }'), /умолчание не подходит объявлению.*inputs\.lang\.default/s);
  });

  it('enum — только у string, min/max — только у int, min не больше max', () => {
    assert.match(refusal('  n: { type: int, enum: [a] }'), /enum допустим только у входа типа string/);
    assert.match(refusal('  t: { type: text, min: 1 }'), /min допустим только у входа типа int/);
    assert.match(refusal('  n: { type: int, min: 5, max: 2 }'), /min 5 больше max 2/);
    assert.match(refusal('  n: { type: int, min: 1, default: 0 }'), /не меньше 1/);
  });

  it('опечатка в ключе объявления получает подсказку', () => {
    assert.match(refusal('  t: { type: text, descripton: x }'), /неизвестный ключ descripton/);
  });

  it('прежние объявления разбираются как раньше', () => {
    assert.doesNotThrow(() => expand('  change: { type: string, required: true }\n  skip: { type: bool, default: false }\n  n: { type: int, default: 3 }', { change: 'x' }));
  });
});

describe('pipeline-definition: необязательный вход без умолчания', () => {
  const OPTIONAL = `
version: 1
kind: pipeline
name: notes
inputs:
  task: { type: string, required: true }
  notes: { type: text, description: Заметки для агента }
jobs:
  build:
    steps:
      - id: dump
        run: [sh, -c, 'printf "[%s]" "\${inputs.notes}" > seen.txt']
  extra:
    if: inputs.notes
    steps:
      - id: mark
        run: [sh, -c, 'echo есть > extra.txt']
`;

  it('строка без значения раскрывается пустой строкой, а условие if: на ней ложно', async () => {
    const project = makeProject({ 'burnex.yml': OPTIONAL });
    const expanded = expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config, inputs: { task: 'x' } });
    assert.equal(expanded.pipeline.inputs.notes, '');
    assert.deepEqual(asRunCommand(expanded.pipeline.jobs[0]?.steps[0]), ['sh', '-c', 'printf "[%s]" "" > seen.txt']);

    const lines: string[] = [];
    const code = await withHome(project.home, () =>
      runRunCommand(
        { command: 'run', positional: ['burnex.yml'], flags: { input: { task: 'x' }, quiet: true } },
        (line) => lines.push(line),
        project.root,
      ),
    );
    assert.equal(code, ExitCode.ok, lines.join('\n'));
    assert.equal(readFileSync(project.path('seen.txt'), 'utf8'), '[]');
    assert.equal(existsSync(project.path('extra.txt')), false, 'работа с if: на пустом входе пропущена');
  });

  it('витрина раскрывает такой пайплайн без единого входа — заглушки только у обязательных', () => {
    const project = makeProject({ 'burnex.yml': OPTIONAL });
    const inputs = displayInputs(project.path('burnex.yml'));
    assert.deepEqual(inputs, { task: '<task>' });
    assert.doesNotThrow(() => expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config, inputs }));
  });

  it('необязательный bool без умолчания — ложь, int остаётся неопределённым; объявление не отвергается', () => {
    const project = makeProject({
      'burnex.yml':
        'version: 1\nkind: pipeline\ninputs:\n  flag: { type: bool }\n  n: { type: int }\njobs:\n' +
        '  a:\n    if: "not inputs.flag"\n    steps: [{ id: s, run: [node, -v] }]\n',
    });
    const expanded = expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config });
    assert.equal(expanded.pipeline.inputs.flag, false);
    assert.equal('n' in expanded.pipeline.inputs, false);
  });
});

describe('pipeline-definition: значение входа из файла', () => {
  it('@путь у text читается от каталога запуска, @@ — литерал, у string @ — просто символ', () => {
    const dir = tempDir('inputs-');
    writeFileSync(join(dir, 'prompt.md'), 'строка 1\nстрока 2\n');
    const out = readInputFiles(DECLARED, { prompt: '@prompt.md', owner: '@alice' }, dir);
    assert.deepEqual(out, { prompt: 'строка 1\nстрока 2\n', owner: '@alice' });
    assert.deepEqual(readInputFiles(DECLARED, { prompt: '@@handle' }, dir), { prompt: '@handle' });
  });

  it('файла нет — отказ называет вход и путь', () => {
    assert.throws(() => readInputFiles(DECLARED, { prompt: '@нет.md' }, tempDir('inputs-')), /файл входа prompt: .*нет\.md/);
  });

  it('объявления читаются без раскрытия; негодное объявление — «сказать нельзя»', () => {
    const project = makeProject({ 'burnex.yml': GAME, 'bad.yml': 'inputs:\n  x: { type: nope }\n' });
    assert.deepEqual(Object.keys(readInputDeclarations(project.path('burnex.yml')) ?? {}), [
      'prompt',
      'languages',
      'levels',
      'skip_review',
      'owner',
    ]);
    assert.equal(readInputDeclarations(project.path('bad.yml')), undefined);
  });
});

describe('cli-experience: входы в burnex run', () => {
  it('таблица: обязательные первыми, перечень и границы видны в типе', () => {
    const lines = inputsTable(DECLARED);
    assert.match(lines[0] ?? '', /^prompt\s+text\s+обязательный\s+О чём игра$/);
    assert.match(lines[1] ?? '', /^owner\s+string\s+обязательный$/);
    assert.match(lines[2] ?? '', /^languages\s+en \| ru \| de\s+по умолчанию en\s+Язык интерфейса$/);
    assert.match(lines[3] ?? '', /^levels\s+int 1\.\.20\s+по умолчанию 5$/);
  });

  it('пример команды: переданное как есть, недостающее образцом, с кавычками оболочки', () => {
    assert.equal(
      exampleRunCommand('game.yml', DECLARED, { owner: 'Ann Lee' }),
      "burnex run game.yml --input 'prompt=уютная головоломка' --input 'owner=Ann Lee'",
    );
    const bare = declared({ brief: { type: 'text', required: true }, n: { type: 'int', required: true, min: 3 } });
    assert.equal(exampleRunCommand('p.yml', bare), 'burnex run p.yml --input brief=@brief.md --input n=3');
  });

  function bed(): { root: string; home: string; lines: string[]; write: (line: string) => void } {
    const project = makeProject({ 'burnex.yml': GAME });
    writeFileSync(join(project.home, '.burnex', 'config.yml'), `runs:\n  root: ${tempDir('runs-')}\n`);
    const lines: string[] = [];
    return { root: project.root, home: project.home, lines, write: (line) => lines.push(line) };
  }
  const args = (flags: ParsedArgs['flags']): ParsedArgs => ({ command: 'run', positional: ['burnex.yml'], flags });

  it('отказ входов: все претензии, таблица и готовая команда без отвергнутых значений', async () => {
    const b = bed();
    const code = await withHome(b.home, () =>
      runRunCommand(args({ input: { languages: 'fr', owner: 'ann' }, 'dry-run': true }), b.write, b.root),
    );
    assert.equal(code, ExitCode.configError);
    const text = b.lines.join('\n');
    assert.match(text, /ошибка: Входы пайплайна не подходят \(2\)/);
    assert.match(text, /- Не передан обязательный вход prompt/);
    assert.match(text, /- Вход languages: значение fr не из перечня/);
    assert.match(text, /Входы пайплайна:\n\s+prompt\s+text/);
    assert.match(text, /Пример: burnex run burnex\.yml --input 'prompt=уютная головоломка' --input owner=ann$/m);
  });

  it('run --inputs печатает входы и ничего не запускает', async () => {
    const b = bed();
    const code = await withHome(b.home, () => runRunCommand(args({ inputs: true }), b.write, b.root));
    assert.equal(code, ExitCode.ok);
    assert.equal(b.lines[0], 'Входы пайплайна:');
    assert.match(b.lines.at(-1) ?? '', /^Пример: burnex run burnex\.yml --input/);
  });

  it('--input prompt=@файл доезжает до шага многострочным текстом', async () => {
    const b = bed();
    writeFileSync(join(b.root, 'brief.md'), 'первая\nвторая');
    const code = await withHome(b.home, () =>
      runRunCommand(args({ input: { prompt: '@brief.md', owner: 'ann' }, quiet: true }), b.write, b.root),
    );
    assert.equal(code, ExitCode.ok, b.lines.join('\n'));
    assert.equal(readFileSync(join(b.root, 'seen.txt'), 'utf8'), 'первая\nвторая');
  });
});

describe('ui-run-launch-dialog: проверка входов формы', () => {
  const fields = inputFieldsOf(DECLARED);

  it('поля в порядке документа; обязательность — только без умолчания', () => {
    assert.deepEqual(
      fields.map((field) => [field.name, field.type, field.required]),
      [
        ['prompt', 'text', true],
        ['languages', 'string', false],
        ['levels', 'int', false],
        ['skip_review', 'bool', false],
        ['owner', 'string', true],
      ],
    );
    assert.deepEqual(fields[1]?.enum, ['en', 'ru', 'de']);
  });

  it('отказы английскими словами, по полям, теми же правилами, что CLI', () => {
    assert.deepEqual(inputErrors(fields, { languages: 'fr', levels: '0', skip_review: 'yes', owner: 'a\nb', ghost: 'x' }), {
      ghost: 'This pipeline does not declare this input',
      prompt: 'Required',
      languages: 'Choose one of: en, ru, de',
      levels: 'Must be at least 1',
      skip_review: 'Must be true or false',
      owner: 'Must fit on a single line',
    });
    assert.deepEqual(inputErrors(fields, { prompt: 'line 1\nline 2', owner: 'ann', levels: '20' }), {});
  });
});
