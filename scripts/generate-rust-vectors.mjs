// Общие векторы чистых функций: входы заданы здесь, ожидаемые ответы считает
// реализация TypeScript. Файлы rust/vectors/*.json исполняют тесты Rust
// (crates/burnex-base, crates/burnex-document), а тест `rust-vectors` в
// `npm run check` сверяет их с TypeScript: разойтись молча реализации не могут.
// Запись: `npm run vectors:rust`. Сверка без записи: флаг `--check`.
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import * as units from '../dist/src/kernel/units.js';
import { evaluate, parseExpression, references } from '../dist/src/parts/pipeline/domain/expr/parse.js';
import {
  hasPlaceholder,
  interpolate,
  interpolateTree,
  interpolateTypedTree,
  placeholderNamespaces,
} from '../dist/src/parts/pipeline/document/interpolate.js';

/** Ответ функции либо её отказ: сообщение, место и подсказка — часть контракта. */
function outcome(call) {
  try {
    return { ok: call() };
  } catch (error) {
    return {
      error: {
        message: error.message,
        ...(error.at === undefined ? {} : { at: error.at }),
        ...(error.hint === undefined ? {} : { hint: error.hint }),
        ...(error.file === undefined ? {} : { file: error.file }),
      },
    };
  }
}

const unitCases = [
  ...[0, 999, 1000, 1150, 1250, 1500, 26950, 999950, 1_000_000, 2_500_000, 12.5].map((value) => ['formatTokens', [value]]),
  ...[0, 1, 12_345, 999_999, 1_000_000, 1_234_567, 1_005_000, -2_500_000].map((value) => ['formatMoney', [value]]),
  ...[0, 499, 500, 1000, 61_500, 120_000, 3_600_000, 5_400_000, 86_400_000, 90_000_000].map((value) => ['formatDuration', [value]]),
  ...[0, 1023, 1024, 1536, 1_048_576, 5_000_000_000, 2_000_000_000_000].map((value) => ['formatBytes', [value]]),
  ...['500k', '1.5M', '200000', ' 12 ', '0.4', '1.5m', '1K', '2x', 'k', '', '-1', 250.6, -1, 1e21].map((value) => ['parseTokens', [value]]),
  ['parseTokens', ['12q', 'budget.tokens']],
  ...['30s', '5m', '2h', '30d', '1.5h', '45', '0.0005s', '5M', '5w', 'm', 2.5, -3].map((value) => ['parseDuration', [value]]),
  ['parseDuration', ['x', 'timeout']],
  ...['12', '12.5', '$12.50', '$ 3', ' 7 ', '12 $', '€5', '1,5', 0.1, 3, -1].map((value) => ['parseMoney', [value]]),
  ...['1', '20', ' 4 ', '0', '1.5', '5k', 'abc', '-2', 3, 0, 2.5].map((value) => ['parseCount', [value]]),
  ['parseCount', ['x', 'attempts', 'конфигурации']],
  ...['0', '50', '87.5', '100', '100.1', '-1', 'half', 42, 101].map((value) => ['parsePercent', [value]]),
  ...['0', '1', '-1', ' 3 ', '1.5', 'x', '+1', 7, 1.5].map((value) => ['parseExitCode', [value]]),
];

const exprScope = {
  inputs: { skip_review: false, mode: 'fast', count: 3, empty: '', tags: ['a', 'b'], none: [], nothing: null, nested: { on: true } },
  jobs: { build: { status: 'success', data: { size: 10, items: ['a', 'b'], same: ['a', 'b'] } } },
  zero: 0,
};
const exprSources = [
  'true', 'false', 'not true', 'not not false', 'inputs.skip_review', 'not inputs.skip_review', 'inputs.mode', 'inputs.empty',
  'inputs.tags', 'inputs.none', 'inputs.nothing', 'inputs.nested', 'inputs.absent', 'inputs.absent.deeper', 'zero', 'inputs.count',
  'inputs.mode == "fast"', "inputs.mode == 'slow'", 'inputs.mode != "fast"', 'inputs.count == 3', 'inputs.count == 3.0',
  'inputs.count == "3"', 'inputs.count > 2', 'inputs.count >= 3', 'inputs.count < 3', 'inputs.count <= 3', 'inputs.mode < 5',
  '"a" < "b"', '1 < 2', '2.5 > 2', 'inputs.absent == inputs.missing', 'inputs.nothing == inputs.absent', 'inputs.nothing == inputs.nothing',
  'inputs.tags == jobs.build.data.items', 'inputs.tags == inputs.none', 'inputs.nested == inputs.nested', 'inputs.nested == jobs.build',
  'jobs.build.data.items == jobs.build.data.same', 'jobs.build.status == "success" and inputs.count > 1',
  'inputs.skip_review or inputs.mode == "fast"', 'false or false or true', 'true and false or true', 'true or false and false',
  'not (inputs.skip_review or inputs.empty)', '(inputs.count > 1) and (inputs.count < 10)', 'not inputs.count == 3', 'not_a_keyword',
  'andy or true', 'inputs.tags.0', 'inputs.tags.length', 'inputs.mode.length', 'true == true', 'true == 1', '"" == false', '   true   ',
  'jobs.build.data.size == 10 and not inputs.none', "inputs.mode == 'fa\"st'",
  '', '(', '(true', 'true)', 'true true', '==', 'inputs.mode ==', 'a = b', '!a', 'a ! b', '"unclosed', 'a && b', 'a | b', '1.2.3', '3x',
  'inputs.mode == "fast" == true', 'not', 'a <', 'привет',
];

const baseScope = {
  values: {
    inputs: { change: 'add-login', count: 3, ratio: 0.5, dry: true, off: false, tags: ['a', 'b'], empty: [], mixed: ['a', 1], nested: { name: 'x', deep: { leaf: 'лист' } }, nothing: null, blank: '' },
    project: { edit_paths: ['src/**', 'test/**'], spec: { dir: 'openspec' }, name: 'burnex' },
  },
  deferred: ['jobs', 'steps'],
};
const templates = [
  'plain text', '', '${inputs.change}', 'до ${inputs.change} после', '${ inputs.change }', '${inputs.count}/${inputs.ratio}/${inputs.dry}/${inputs.off}',
  '${inputs.nested.name}', '${inputs.nested.deep.leaf}', '${inputs.blank}|', '${inputs.tags.0}', '${inputs.tags.1}${inputs.tags.0}',
  '${jobs.build.data.sha}', 'a ${jobs.x} b ${steps.y.z} c', '${jobs}', '$${inputs.change}', '$${jobs.build}', '$${', 'цена $5 и ${inputs.count}',
  '$${ inputs.change }', '$$${inputs.change}', '${inputs.change', '$ {inputs.change}', '{inputs.change}', '}${inputs.change}{',
  'строка 1\nстрока 2 ${inputs.change}\n${jobs.a}', '😀 ${inputs.change} 😀 ${jobs.a}', '${inputs.absent}', '${inputs.nested.absent.more}',
  '${inputs.nothing}', '${inputs.nested}', '${inputs.tags}', '${inputs.empty}', '${inputs.mixed}', '${unknown.x}', '${}', '${   }', '${inputs}',
  '${project.spec.dir}/**', '${project.edit_paths}', '${inputs.change}${unknown.x}', '${a.b}${jobs.q}', '${inputs.count.digits}', '${inputs.change.length}',
];
const scopes = {
  expand: baseScope,
  late: { ...baseScope, mode: 'late' },
  hinted: { ...baseScope, hints: { unknown: 'Пространство unknown появится позже' }, origin: 'job:build', file: 'jobs/build.yml' },
};
const trees = [
  { prompt: 'Правка ${inputs.change}', run: ['sh', '-c', 'echo ${inputs.count}'], nested: { deep: ['${inputs.nested.name}', 7, true, null] } },
  { expect: [{ changed_only: ['${project.edit_paths}', '${project.spec.dir}/**'] }] },
  { paths: ['a', '${project.edit_paths}', 'b', '${inputs.tags}/x', '${jobs.late}'] },
  { paths: ['${project.edit_paths}${inputs.tags}'] },
  { paths: ['${inputs.empty}'] },
  { paths: ['prefix-${project.edit_paths}-suffix-${inputs.change}'] },
  { with: { count: '${inputs.count}', dry: '${inputs.dry}', tags: '${inputs.tags}', nested: '${inputs.nested}', text: 'n=${inputs.count}', late: '${jobs.a.b}', nothing: '${inputs.nothing}', padded: '${ inputs.ratio }' } },
  { with: { missing: '${inputs.absent}' } },
  { with: { unknown: '${unknown.x}' } },
  ['${inputs.change}', ['${inputs.tags}'], { k: '${inputs.off}' }],
  'просто ${inputs.change}',
  42,
];

const toScope = (scope) => ({ ...scope, deferred: new Set(scope.deferred) });
const mapEntries = (result) => ({ value: result.value, substitutions: [...result.substitutions.entries()] });

const files = {
  'units.json': unitCases.map(([fn, args]) => ({ fn, args, expected: outcome(() => units[fn](...args)) })),
  'expr.json': exprSources.map((source) => ({
    source,
    expected: outcome(() => {
      const expr = parseExpression(source, 'jobs.review.if');
      return { ast: expr, references: references(expr), value: evaluate(expr, exprScope) };
    }),
  })),
  'expr-scope.json': exprScope,
  'interpolate.json': {
    scopes,
    strings: Object.keys(scopes).flatMap((scope) =>
      templates.map((template) => ({
        scope,
        template,
        placeholder: hasPlaceholder(template),
        namespaces: placeholderNamespaces(template),
        expected: outcome(() => interpolate(template, toScope(scopes[scope]), 'jobs.build.steps.code.prompt')),
      })),
    ),
    trees: Object.keys(scopes).flatMap((scope) =>
      trees.flatMap((tree) => [
        { scope, kind: 'text', tree, expected: outcome(() => mapEntries(interpolateTree(tree, toScope(scopes[scope]), 'jobs.build'))) },
        { scope, kind: 'typed', tree, expected: outcome(() => mapEntries(interpolateTypedTree(tree, toScope(scopes[scope])))) },
      ]),
    ),
  },
};

let stale = false;
for (const [name, content] of Object.entries(files)) {
  const path = fileURLToPath(new URL(`../rust/vectors/${name}`, import.meta.url));
  const text = `${JSON.stringify(content, null, 1)}\n`;
  if (process.argv.includes('--check')) {
    let current;
    try {
      current = readFileSync(path, 'utf8');
    } catch {
      current = undefined;
    }
    if (current !== text) {
      console.error(`${path} отстал от TypeScript: запустите npm run vectors:rust и закоммитьте результат`);
      stale = true;
    }
  } else {
    writeFileSync(path, text);
    console.log(`записано: ${path}`);
  }
}
if (stale) process.exit(1);
