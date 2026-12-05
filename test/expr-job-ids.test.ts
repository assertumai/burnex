import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { BurnexError } from '../src/kernel/errors.js';
import { evaluate, parseExpression, references } from '../src/parts/pipeline/domain/expr/parse.js';
import { hasErrors, lintPipeline } from '../src/parts/pipeline/domain/lint.js';
import { expandPipeline } from '../src/parts/pipeline/document/expand.js';
import { makeProject } from './helpers.js';

/**
 * Идентификатор работы с дефисом (`qa-fix`, экземпляр матрицы `translate-ru`)
 * в выражениях `if` и `while`: прежде лексер обрывал имя на дефисе, и такую
 * работу из условия назвать было нельзя вовсе.
 */
describe('язык выражений: идентификаторы работ с дефисом', () => {
  const scope = { jobs: { 'qa-fix': { status: 'success' }, 'translate-ru': { output: { words: 3 } } } };

  it('обращение к работе с дефисом разбирается и вычисляется', () => {
    assert.equal(evaluate(parseExpression("jobs.qa-fix.status == 'success'"), scope), true);
    assert.equal(evaluate(parseExpression('jobs.translate-ru.output.words > 2'), scope), true);
    assert.deepEqual(references(parseExpression('jobs.qa-fix.status')).map((path) => path.join('.')), ['jobs.qa-fix.status']);
  });

  it('минус вне имени по-прежнему не часть грамматики', () => {
    for (const source of ['jobs.a.output.n - 1', 'jobs.a.output.n -1', '-jobs.a.status', 'jobs.a- == 1']) {
      assert.throws(() => parseExpression(source), BurnexError, source);
    }
  });

  it('линт принимает условие и while по работе с дефисом', () => {
    const project = makeProject({
      'burnex.yml': `version: 1
kind: pipeline
name: p
budget: { wallclock: 5m }
loops:
  qa:
    jobs: [qa-check, qa-fix]
    while: "jobs.qa-fix.status == 'success'"
    max_iterations: 2
    cost: 1
jobs:
  qa-check:
    output: { from: s }
    steps:
      - id: s
        run: [sh, -c, 'echo "{\\"failures\\":0}"']
        output_schema: count.json
  qa-fix:
    needs: [qa-check]
    if: "jobs.qa-check.output.failures > 0"
    steps: [{ id: f, run: [echo, fix] }]
`,
      'count.json': '{"type":"object","properties":{"failures":{"type":"integer"}},"required":["failures"]}',
    });
    const expanded = expandPipeline({ pipelinePath: project.path('burnex.yml'), config: project.config });
    const diagnostics = lintPipeline(expanded, { config: project.config });
    assert.equal(hasErrors(diagnostics), false, JSON.stringify(diagnostics));
  });
});
