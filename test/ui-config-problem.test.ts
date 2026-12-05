import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { parse } from 'yaml';

import { BurnexError } from '../src/kernel/errors.js';
import { DocumentSchemaError, yamlSyntaxError } from '../src/parts/pipeline/document/load.js';
import { configProblemOf } from '../src/parts/ui/configProblem.js';

/** Настоящая ошибка разборщика YAML — чтобы вид определялся по ней, а не по подделке. */
function yamlFailure(): unknown {
  try {
    parse('a: [1, 2\nb: 3');
  } catch (error) {
    return error;
  }
  throw new Error('разборщик принял сломанный YAML');
}

describe('ui-daemon: разбор отказа сборки состава', () => {
  it('отказ разбора YAML — syntax с файлом и местом', () => {
    const problem = configProblemOf(yamlSyntaxError('Конфиг', '/p/burnex.config.yml', yamlFailure()));
    assert.equal(problem.kind, 'syntax');
    assert.equal(problem.file, '/p/burnex.config.yml');
    assert.match(problem.at ?? '', /^\d+:\d+$/);
  });

  it('несоответствие схеме — schema', () => {
    const error = new DocumentSchemaError('Конфиг', '/p/burnex.config.yml', [{ message: 'лишнее поле', at: '2:1' }], 'docs/config.md');
    const problem = configProblemOf(error);
    assert.equal(problem.kind, 'schema');
    assert.equal(problem.at, '2:1');
  });

  it('прочие отказы — other; не-BurnexError несёт только текст', () => {
    assert.equal(configProblemOf(new BurnexError('плагин не загрузился', { file: '/p/x.js' })).kind, 'other');
    assert.deepEqual(configProblemOf(new Error('сбой')), { kind: 'other', message: 'сбой' });
  });
});
