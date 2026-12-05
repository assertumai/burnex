import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { lintPipeline } from '../src/parts/pipeline/domain/lint.js';
import { makeProject } from './helpers.js';

function errors(condition: string, loopWhile?: string): string[] {
  const project = makeProject({
    'schemas/any.json': '{ "type": "object" }',
    'burnex.yml': `version: 1
kind: pipeline
name: expr
budget: { wallclock: 10m }
inputs:
  langs: { type: string, default: "en,ru" }
  count: { type: int, default: 2 }
  strict: { type: bool, default: false }
jobs:
  plan:
    output: { from: s }
    steps: [{ id: s, run: [echo, '{}'], output_schema: schemas/any.json }]
  build:
    needs: [plan]
    if: ${JSON.stringify(condition)}
    steps: [{ id: s, run: [echo, x] }]
${loopWhile === undefined ? '' : `loops:\n  qa:\n    jobs: [build]\n    max_iterations: 2\n    while: ${JSON.stringify(loopWhile)}\n`}`,
  });
  const expanded = expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config });
  return lintPipeline(expanded, { config: project.config })
    .filter((diagnostic) => diagnostic.severity === 'error')
    .map((diagnostic) => diagnostic.message);
}

describe('линт выражений: in, contains, len', () => {
  it('принимает принадлежность и длину строки, списка и выхода работы', () => {
    assert.deepEqual(errors("'ru' in inputs.langs"), []);
    assert.deepEqual(errors("contains(inputs.langs, 'ru') and len(inputs.langs) > 2"), []);
    assert.deepEqual(errors("'x' in jobs.plan.output.tags or len(jobs.plan.output.items) == 0"), []);
    assert.deepEqual(errors("jobs.plan.status in 'success,skipped'"), []);
  });

  it('называет длину и принадлежность числа и логического значения ошибкой', () => {
    assert.deepEqual(errors('len(inputs.count) > 1'), [
      'Условие работы build: len(inputs.count) — inputs.count — число, а нужна строка или список',
    ]);
    assert.deepEqual(errors("'x' in inputs.strict"), [
      "Условие работы build: 'x' in inputs.strict — inputs.strict — логическое значение, а нужна строка или список",
    ]);
    assert.deepEqual(errors('contains(len(inputs.langs), 1)'), [
      'Условие работы build: contains(len(inputs.langs), 1) — len(inputs.langs) — число, а нужна строка или список',
    ]);
  });

  it('проверяет и условие while цикла', () => {
    assert.deepEqual(errors("'ru' in inputs.langs", 'len(loop.iteration) < 2'), [
      'Условие while цикла qa: len(loop.iteration) — loop.iteration — число, а нужна строка или список',
    ]);
  });

  it('объясняет неизвестную функцию разбором', () => {
    const [message] = errors('size(inputs.langs) > 1');
    assert.match(message ?? '', /Неизвестная функция size: доступны len, contains/);
  });
});
