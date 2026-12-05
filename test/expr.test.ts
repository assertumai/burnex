import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { evaluate, parseExpression, references } from '../src/parts/pipeline/domain/expr/parse.js';
import { BurnexError } from '../src/kernel/errors.js';

const scope = {
  inputs: { skip_review: false, count: 3, name: 'foo' },
  jobs: {
    plan: { status: 'success', output: { findings: [], target: 'desktop' } },
    build: { status: 'failed' },
  },
};

function check(source: string): boolean {
  return evaluate(parseExpression(source), scope);
}

describe('язык выражений', () => {
  it('вычисляет обращения к полям и отрицание', () => {
    assert.equal(check('inputs.skip_review'), false);
    assert.equal(check('not inputs.skip_review'), true);
    assert.equal(check('not not inputs.skip_review'), false);
  });

  it('сравнивает строки и числа', () => {
    assert.equal(check('jobs.plan.status == "success"'), true);
    assert.equal(check("jobs.build.status != 'success'"), true);
    assert.equal(check('inputs.count > 2'), true);
    assert.equal(check('inputs.count >= 4'), false);
    assert.equal(check('inputs.count <= 3'), true);
  });

  it('соединяет условия and, or и скобками', () => {
    assert.equal(check('inputs.count > 2 and jobs.plan.status == "success"'), true);
    assert.equal(check('inputs.skip_review or inputs.count == 3'), true);
    assert.equal(check('(inputs.skip_review or false) and true'), false);
  });

  it('трактует пустоту списка через истинность, а не через литерал', () => {
    // Литерала списка в грамматике нет намеренно: «есть ли находки» выражается
    // самой ссылкой, и второй способ сказать то же самое не нужен.
    assert.throws(() => parseExpression('jobs.plan.output.findings == []'), BurnexError);
    assert.equal(check('not jobs.plan.output.findings'), true, 'пустой список ложен');
    assert.equal(
      evaluate(parseExpression('jobs.r.output.findings'), {
        jobs: { r: { output: { findings: [{ severity: 'high' }] } } },
      }),
      true,
      'непустой список истинен',
    );
  });

  // Правило из спеки: выход упавшей работы неопределён и делает условие ложным.
  it('неопределённое значение ложно, а сравнение с ним не выполняется', () => {
    assert.equal(check('jobs.build.output.anything'), false);
    assert.equal(check('jobs.build.output.anything == "x"'), false);
    assert.equal(check('jobs.build.output.anything != "x"'), true);
    assert.equal(check('jobs.missing.status == "success"'), false);
    assert.equal(check('jobs.build.output.count > 0'), false, 'сравнение чисел с неопределённым ложно');
  });

  it('собирает все обращения к полям', () => {
    const paths = references(parseExpression('inputs.a and jobs.b.status == "x" or not inputs.c'));
    assert.deepEqual(
      paths.map((path) => path.join('.')).sort(),
      ['inputs.a', 'inputs.c', 'jobs.b.status'],
    );
  });

  it('отклоняет то, чего нет в грамматике', () => {
    assert.throws(() => parseExpression('inputs.count + 1'), BurnexError);
    assert.throws(() => parseExpression('size(inputs.name)'), /Неизвестная функция size: доступны len, contains/);
    assert.throws(() => parseExpression('len(inputs.a, inputs.b)'), /Функция len принимает один аргумент, передано 2/);
    assert.throws(() => parseExpression('contains(inputs.a)'), /Функция contains принимает 2 аргумента, передано 1/);
    assert.throws(() => parseExpression('len(inputs.a'), BurnexError);
    assert.throws(() => parseExpression('inputs.count === 3'), BurnexError);
    assert.throws(() => parseExpression('(inputs.a'), BurnexError);
    assert.throws(() => parseExpression('inputs.a inputs.b'), BurnexError);
    assert.throws(() => parseExpression('"незакрытая'), BurnexError);
  });

  it('in и contains: элемент списка и подстрока строки', () => {
    const langs = { inputs: { langs: 'en,ru', list: ['en', 'ru'], n: 3 } };
    const yes = (source: string, extra: Record<string, unknown> = langs): boolean => evaluate(parseExpression(source), extra);
    assert.equal(yes("'ru' in inputs.langs"), true);
    assert.equal(yes("'de' in inputs.langs"), false);
    assert.equal(yes("'ru' in inputs.list"), true);
    assert.equal(yes("'r' in inputs.list"), false, 'в списке — элемент целиком, не подстрока');
    assert.equal(yes("contains(inputs.list, 'en')"), true);
    assert.equal(yes("contains(inputs.langs, 'de')"), false);
    assert.equal(yes("'x' in inputs.n"), false, 'у числа принадлежности нет');
    assert.equal(yes("'x' in inputs.missing"), false);
    assert.equal(yes("not ('ru' in inputs.langs)"), false);
    assert.equal(yes("'ru' in inputs.langs and len(inputs.list) == 2"), true);
  });

  it('len: длина строки, списка и объекта; у прочего длины нет', () => {
    const scope = { inputs: { name: 'foo', list: [1, 2, 3], n: 3 }, jobs: { plan: { output: { a: 1, b: 2 } } } };
    const yes = (source: string): boolean => evaluate(parseExpression(source), scope);
    assert.equal(yes('len(inputs.name) == 3'), true);
    assert.equal(yes('len(inputs.list) > 2'), true);
    assert.equal(yes('len(jobs.plan.output) == 2'), true);
    assert.equal(yes('len(inputs.n) == 0'), false, 'длина числа неопределена, сравнение не выполняется');
    assert.equal(yes('len(inputs.missing) >= 0'), false);
  });

  it('собирает обращения к полям внутри вызовов и in', () => {
    const paths = references(parseExpression("contains(jobs.a.output.tags, 'x') or inputs.b in jobs.c.output.list or len(inputs.d) > 0"));
    assert.deepEqual(
      paths.map((path) => path.join('.')).sort(),
      ['inputs.b', 'inputs.d', 'jobs.a.output.tags', 'jobs.c.output.list'],
    );
  });
});
