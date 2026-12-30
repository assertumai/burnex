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

import { isSatisfiable, parseCron } from '../dist/src/parts/pipeline/domain/trigger/cron.js';
import { matchesAnyGlob, matchesGlob } from '../dist/src/parts/pipeline/domain/context/glob.js';
import { compileNameGlob } from '../dist/src/parts/pipeline/domain/lint.js';
import { needsVarName, parseJobOutputs } from '../dist/src/parts/pipeline/run/jobOutputs.js';

import { describeSource, flatten, matchesKeyPattern, mergeLayers, unflatten } from '../dist/src/parts/pipeline/config/merge.js';

import { z } from 'zod';
import { parse as parseYaml } from 'yaml';
import { readdirSync } from 'node:fs';
import { RawConfigSchema } from '../dist/src/parts/pipeline/config/schema.js';
import { BUILTIN_CONFIG } from '../dist/src/parts/pipeline/config/defaults.js';
import { JobDocumentSchema, PipelineDocumentSchema } from '../dist/src/parts/pipeline/document/schema.js';

import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { GLOBAL_ONLY_KEYS, PROJECT_ONLY_KEYS, REPLACE_WHOLE_KEYS, TIGHTEN_ONLY_KEYS, UNION_LIST_KEYS } from '../dist/src/parts/pipeline/config/schema.js';
import { resolveWithPlugins } from '../dist/src/parts/resolve.js';
import { BUNDLED_BACKENDS } from '../dist/src/parts/backends/bundled.js';
import { packagedWrapperNames } from '../dist/src/parts/pipeline/domain/package-schema.js';

import { describeSchemaFailure } from '../dist/src/kernel/schema-failure.js';
import { rejectProposalsKeyInPipeline, rejectSecretMisuse, rejectWiringKeys, validateDocument } from '../dist/src/parts/pipeline/document/load.js';

import { resolveParams } from '../dist/src/parts/pipeline/document/params.js';

import { buildGraph, executionOrder, loopEntryPoints, loopExit, loopMembersInOrder, loopOf } from '../dist/src/parts/pipeline/domain/graph.js';

const failure = (error) => ({
  error: {
    message: error.message,
    ...(error.at === undefined ? {} : { at: error.at }),
    ...(error.hint === undefined ? {} : { hint: error.hint }),
    ...(error.file === undefined ? {} : { file: error.file }),
  },
});
/** Ответ функции либо её отказ: сообщение, место и подсказка — часть контракта. */
function outcome(call) {
  try {
    return { ok: call() };
  } catch (error) {
    return failure(error);
  }
}
async function outcomeAsync(call) {
  try {
    return { ok: await call() };
  } catch (error) {
    return failure(error);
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

const cronSources = [
  '* * * * *', '0 0 * * *', '*/15 * * * *', '0 9-17 * * 1-5', '5,35 0 1,15 * *', '0 0 30 2 *', '0 0 31 4,6 *', '0 0 31 4,5 *', '0 0 30 2 1',
  '  0   12  *  *  0  ', '0 0 1-31/10 * *', '10-50/20 * * * *', '0 0 * * 6', '59 23 31 12 6', '0 0 29 2 *',
  '@daily', '* * * *', '* * * * * *', '', '60 * * * *', '* 24 * * *', '* * 0 * *', '* * * 13 *', '* * * * 7', '5-1 * * * *', '*/0 * * * *',
  '5/2 * * * *', '1,,2 * * * *', ', * * * *', 'a * * * *', '* * * JAN *', '* * * * MON', '* * ? * *', '* * L * *', '* * * * 1#2', '1-2-3 * * * *',
  '-1 * * * *', '1.5 * * * *', '*/x * * * *', '*/2/3 * * * *', '99999999999999999999 * * * *', '0-99999999999999999999 * * * *', '٣ * * * *',
];
const cronMask = (mask) => ({
  ...Object.fromEntries(['minute', 'hour', 'dayOfMonth', 'month', 'dayOfWeek'].map((field) => [field, [...mask[field]].sort((a, b) => a - b)])),
  dayOfMonthRestricted: mask.dayOfMonthRestricted,
  dayOfWeekRestricted: mask.dayOfWeekRestricted,
});

const globCases = [
  ['src/**', ['src/a.ts', 'src/a/b/c.ts', 'src', 'src/', 'xsrc/a', 'test/a.ts', './src/a.ts', 'src\\a.ts']],
  ['**/*.ts', ['a.ts', 'src/a.ts', 'src/a/b.ts', 'a.tsx', '.ts', 'src/.ts']],
  ['src/**/test/*.md', ['src/test/a.md', 'src/a/test/a.md', 'src/a/b/test/a.md', 'src/test/a/b.md', 'src/xtest/a.md']],
  ['*.md', ['a.md', 'dir/a.md', '.md', 'a.md.bak']],
  ['docs/?.md', ['docs/a.md', 'docs/ab.md', 'docs/.md', 'docs//.md', 'docs/😀.md']],
  ['a**b', ['ab', 'a/x/b', 'axb', 'a\nb']],
  ['file.(1)+[x]{y}^$|', ['file.(1)+[x]{y}^$|', 'fileX(1)+[x]{y}^$|']],
  ['**', ['', 'a', 'a/b', 'a\nb']],
  ['a/*/c', ['a/b/c', 'a//c', 'a/b/d/c', 'a/b\nx/c']],
  ['', ['', 'a']],
];
const nameGlobCases = [
  ['*_TOKEN', ['GITHUB_TOKEN', '_TOKEN', 'TOKEN', 'GITHUB_TOKEN_2', 'github_token']],
  ['AWS_*', ['AWS_', 'AWS_SECRET', 'XAWS_SECRET', 'AWS']],
  ['*', ['', 'ANY', 'A\nB']],
  ['A.B', ['A.B', 'AxB']],
  ['A?B+C', ['A?B+C', 'AB+C', 'AxB+C']],
  ['NEEDS_*_key', ['NEEDS_BUILD_key', 'NEEDS__key', 'NEEDS_key']],
  ['EXACT', ['EXACT', 'EXACTLY', 'exact']],
];
const outputPolicy = { envDeny: ['*_TOKEN', '*SECRET*'], secretEnvs: ['NEEDS_BUILD_declared', 'DEPLOY_*'] };
const outputTexts = [
  '', 'sha=abc', 'sha=abc\n', 'sha=abc\nbranch=main\n', 'sha=abc\r\nbranch=main\r\n', 'a=1\n\n\nb=2', 'a=first\na=second\nb=x', 'a=', 'a==b=c', 'a= пробелы и "кавычки" ',
  '=value', 'no separator', 'a=1\nbroken\nb=2', '1a=x', 'a-b=x', 'a b=x', `${'k'.repeat(64)}=x`, `${'k'.repeat(65)}=x`, 'api_TOKEN=x', 'MY_SECRET_1=x', 'declared=x',
  `big=${'я'.repeat(2048)}`, `big=${'я'.repeat(2049)}`, `big=${'x'.repeat(4096)}`, `big=${'x'.repeat(4097)}`,
  Array.from({ length: 32 }, (_, index) => `k${index}=v`).join('\n'), Array.from({ length: 33 }, (_, index) => `k${index}=v`).join('\n'),
  `${Array.from({ length: 32 }, (_, index) => `k${index}=v`).join('\n')}\nk0=again`, '__proto__=x\na=1', 'constructor=x', 'a=1\r', 'a=1\r\r', '\r',
];
const jobIds = ['build', 'deploy-prod', 'сборка.x', 'A_b9'];

const sources = {
  builtin: { kind: 'builtin' },
  plugin: { kind: 'plugin', name: 'jira' },
  home: { kind: 'file', path: '/home/u/.burnex/config.yml' },
  project: { kind: 'file', path: '/work/.burnex/config.yml' },
  flag: { kind: 'flag', name: '--agent' },
};
const mergeOptions = {
  unionLists: ['env_deny', 'context.deny'],
  tightenOnly: ['limits.tokens', 'limits.cost', 'limits.wallclock'],
  replaceWhole: ['backends.*.permissions', 'model_tiers.*', 'runners.**'],
};
const mergeCases = [
  [
    { source: 'builtin', values: { runs: { root: '~/.burnex/runs', keep: '30d' }, defaults: { agent: 'claude', step_timeout: '30m' }, env_deny: ['*_TOKEN'], limits: { tokens: '2M' } } },
    { source: 'home', values: { runs: { keep: '7d' }, env_deny: ['AWS_*', '*_TOKEN'], limits: { tokens: '5M', cost: 10 } } },
    { source: 'project', values: { defaults: { agent: 'codex' }, env_deny: [], limits: { tokens: '500k', cost: '$20', wallclock: '2h' }, context: { deny: ['secrets/**'], max_tokens: '100k' } } },
    { source: 'flag', values: { defaults: { agent: 'cursor' } } },
  ],
  [
    { source: 'builtin', values: { backends: { claude: { command: 'claude', permissions: { mode: 'auto', allow: ['Read'] } } }, model_tiers: { deep: { claude: 'opus', codex: 'gpt' } } } },
    { source: 'home', values: { backends: { claude: { permissions: { enforce: 'strict' } }, codex: { command: 'codex' } }, model_tiers: { deep: { claude: 'fable' } } } },
  ],
  [
    { source: 'builtin', values: { runners: { node: { command: ['node'], extensions: ['.js', '.mjs'] }, python: { command: ['python3'] } } } },
    { source: 'plugin', values: { runners: { deno: { command: ['deno', 'run'] } } } },
    { source: 'project', values: { project: { tools: ['git', 'npm'], nothing: null, empty: {}, deep: { a: { b: { c: 1 } } } } } },
  ],
  [
    { source: 'home', values: { limits: { wallclock: '1h' } } },
    { source: 'project', values: { limits: { wallclock: '1h' } } },
    { source: 'flag', values: { limits: { wallclock: '59m', tokens: null } } },
  ],
  [{ source: 'home', values: { limits: { tokens: '5 штук' } } }],
  [{ source: 'home', values: { runs: { keep: '5w' } } }],
  [{ source: 'home', values: { limits: { cost: '€5' } } }],
  [{ source: 'home', values: { a: 1 } }, { source: 'project', values: { a: { b: 2 } } }, { source: 'flag', values: { a: { b: { c: 3 } } } }],
  [],
];
const keyPatterns = [
  ['runs.root', 'runs.root'], ['runs.keep', 'runs.root'], ['backends.claude.command', 'backends.*.command'], ['backends.claude.env', 'backends.*.command'],
  ['backends.claude', 'backends.*.command'], ['backends.claude.credentials.token.env', 'backends.*.credentials.**'], ['backends.claude.credentials', 'backends.*.credentials.**'],
  ['backends.claude', 'backends.*.credentials.**'], ['a.b.c', '**'], ['a', '**'], ['a.b', '*'], ['a', '*'], ['a.b.c', 'a.**.c'], ['a.b', '**.b'], ['', ''], ['a..b', 'a.*.b'],
];

const REPO = new URL('../', import.meta.url);
const documentSchemas = { config: RawConfigSchema, pipeline: PipelineDocumentSchema, job: JobDocumentSchema };

/**
 * Схема документа для Rust: JSON Schema плюс то, что zod делает кодом.
 * `x-trim` — строка обрезается до проверки и в таком виде идёт дальше;
 * `x-rules` — проверки `refine` над строкой, каждая названа и перенесена в
 * Rust под тем же именем. Проверку, которую здесь не удалось опознать,
 * генератор не пропускает: новый `refine` обязан получить имя и перенос.
 */
function rustSchema(schema) {
  const fails = (zodSchema, value) => !zodSchema.safeParse(value).success;
  const weight = { 'relative-path': 2, 'no-glob': 1, 'not-engine-variable': 1, 'step-name': 1 };
  const json = z.toJSONSchema(schema, {
    io: 'input',
    unrepresentable: 'any',
    // Схему с цепочкой `.refine()` обход посещает по звену за раз: пометки
    // копятся на узле, а сходятся ли они с числом проверок, решается после обхода.
    override: (ctx) => {
      const def = ctx.zodSchema._zod.def;
      const checks = (def.checks ?? []).map((check) => check._zod.def);
      const custom = checks.filter((check) => check.check === 'custom').length;
      const node = ctx.jsonSchema;
      for (const check of checks.filter((candidate) => candidate.check === 'overwrite')) {
        if (check.tx('  Aa ') !== 'Aa') throw new Error('Преобразование строки, отличное от trim, в Rust не перенесено');
        node['x-trim'] = true;
      }
      // Свой текст отказа у шаблона: в JSON Schema его нет, а отказ должен звучать так же.
      for (const check of checks.filter((candidate) => candidate.check === 'string_format' && candidate.format === 'regex')) {
        const probe = ['', ' ', '!', 'A a', '1', '.'].find((candidate) => !check.pattern.test(candidate));
        const issue = probe === undefined ? undefined : ctx.zodSchema.safeParse(probe).error?.issues.find((entry) => entry.code === 'invalid_format' && entry.pattern === String(check.pattern));
        if (issue !== undefined && !issue.message.startsWith('Invalid string: must match pattern')) {
          node['x-messages'] = { ...node['x-messages'], [check.pattern.source]: issue.message };
        }
      }
      if (custom === 0) return;
      node['x-custom'] = Math.max(node['x-custom'] ?? 0, custom);
      if (def.type === 'object') return;
      const rules = new Set(node['x-rules'] ?? []);
      if (fails(ctx.zodSchema, '/abs') && fails(ctx.zodSchema, 'a/../b') && !fails(ctx.zodSchema, 'a/b')) rules.add('relative-path');
      if (fails(ctx.zodSchema, 'a*b') && fails(ctx.zodSchema, 'a?b') && !fails(ctx.zodSchema, 'a/b')) rules.add('no-glob');
      if (fails(ctx.zodSchema, './a') && fails(ctx.zodSchema, 'a/b') && fails(ctx.zodSchema, 'A') && !fails(ctx.zodSchema, 'a-b1')) rules.add('step-name');
      if (fails(ctx.zodSchema, 'BURNEX_X') && fails(ctx.zodSchema, 'STEPCAST_X') && !fails(ctx.zodSchema, 'OTHER_X')) rules.add('not-engine-variable');
      node['x-rules'] = [...rules];
    },
  });
  (function settle(node) {
    if (Array.isArray(node)) return node.forEach(settle);
    if (typeof node !== 'object' || node === null) return;
    // Несколько шаблонов одной строки выгружаются ветвями allOf: текст отказа кладётся рядом со своим шаблоном.
    for (const branch of node['x-messages'] === undefined ? [] : (node.allOf ?? [])) {
      const message = node['x-messages'][branch.pattern];
      if (message !== undefined) branch['x-messages'] = { [branch.pattern]: message };
    }
    const custom = node['x-custom'];
    delete node['x-custom'];
    if (custom !== undefined && node.type === 'object') {
      // Проверка объекта кодом перенесена, когда автор схемы продублировал её в `.meta`.
      if (node.not === undefined && node.minProperties === undefined) {
        throw new Error(`Проверка объекта кодом без записи в .meta: ${JSON.stringify(node).slice(0, 300)}`);
      }
    } else if (custom !== undefined) {
      const explained = (node['x-rules'] ?? []).reduce((sum, rule) => sum + weight[rule], 0);
      if (explained !== custom) throw new Error(`Проверка строки кодом не опознана: ${JSON.stringify(node)}`);
    }
    Object.values(node).forEach(settle);
  })(json);
  return json;
}

/** Вердикт zod: принят ли документ, а если нет — каким отказом. */
function verdict(schema, document) {
  const result = documentSchemas[schema].safeParse(document);
  if (result.success) return { valid: true };
  const failure = describeSchemaFailure(result.error);
  return { valid: false, failure: { message: failure.message, at: failure.at ?? null } };
}

/** Файлы YAML репозитория, на которых сверяются разбор и схема. */
function yamlFiles(dir, schema) {
  let names;
  try {
    names = readdirSync(new URL(dir, REPO)).filter((name) => name.endsWith('.yml')).sort();
  } catch {
    return [];
  }
  return names.map((name) => ({ schema, file: `${dir}${name}` }));
}
const schemaFiles = [
  ...yamlFiles('.burnex/pipelines/', 'pipeline'),
  ...yamlFiles('.burnex/jobs/', 'job'),
  ...yamlFiles('src/builtin/pipelines/', 'pipeline'),
  ...yamlFiles('src/builtin/pipelines/jobs/', 'job'),
  ...['linear', 'failure', 'outputs', 'inputs', 'agent'].map((name) => ({ schema: 'pipeline', file: `rust/pairs/scenarios/${name}/pipeline.yml` })),
];

const basePipeline = {
  version: 1,
  kind: 'pipeline',
  name: 'demo',
  inputs: { change: { type: 'string', required: true } },
  jobs: {
    build: { steps: [{ id: 'code', prompt: 'Сделай ${inputs.change}' }, { id: 'test', run: 'npm test', expect: [{ exit_code: 0 }] }] },
    ship: { needs: ['build'], if: 'not inputs.skip', steps: [{ id: 'push', run: ['git', 'push'] }] },
  },
};
/** Копия документа с правкой по пути: так получаются испорченные варианты. */
function mutated(base, path, value) {
  const copy = structuredClone(base);
  let cursor = copy;
  for (const segment of path.slice(0, -1)) cursor = cursor[segment];
  const last = path.at(-1);
  if (value === undefined) delete cursor[last];
  else cursor[last] = value;
  return copy;
}
const pipelineDocs = [
  basePipeline,
  ...[
    [['unknown'], 1], [['jobs'], undefined], [['jobs'], {}], [['jobs'], []], [['version'], 2], [['version'], '1'], [['kind'], 'job'], [['kind'], undefined], [['name'], ''], [['name'], 5],
    [['name'], 'Имя с пробелом'], [['inputs', 'change', 'type'], 'text'], [['inputs', 'change', 'extra'], 1], [['inputs', 'x'], { type: 'bool', default: false }],
    [['inputs', 'x'], { type: 'number', default: 3 }], [['jobs', 'build', 'steps'], []], [['jobs', 'build', 'steps'], undefined], [['jobs', 'build', 'steps', 0, 'id'], undefined],
    [['jobs', 'build', 'steps', 0, 'id'], 'Плохой id'], [['jobs', 'build', 'steps', 0, 'run'], 'echo'], [['jobs', 'build', 'steps', 0, 'prompt'], undefined],
    [['jobs', 'build', 'steps', 0, 'unknown'], true], [['jobs', 'build', 'steps', 1, 'expect'], [{ exit_code: 'zero' }]], [['jobs', 'build', 'steps', 1, 'expect'], [{ nothing: 1 }]],
    [['jobs', 'build', 'steps', 1, 'expect'], [{ changed_only: ['src/**'] }]], [['jobs', 'build', 'steps', 1, 'run'], []], [['jobs', 'build', 'steps', 1, 'run'], ['']],
    [['jobs', 'build', 'steps', 1, 'run'], 5], [['jobs', 'build', 'steps', 1, 'timeout'], '5m'], [['jobs', 'build', 'steps', 1, 'timeout'], 300], [['jobs', 'build', 'steps', 1, 'attempts'], 0],
    [['jobs', 'build', 'steps', 1, 'attempts'], 3], [['jobs', 'ship', 'needs'], 'build'], [['jobs', 'ship', 'needs'], 'all'], [['jobs', 'ship', 'needs'], []], [['jobs', 'ship', 'needs'], [1]],
    [['jobs', 'ship', 'if'], true], [['jobs', 'ship', 'if'], ''], [['jobs', 'ship', 'outputs'], ['sha', 'branch']], [['jobs', 'ship', 'outputs'], ['1bad']], [['jobs', 'ship', 'lane'], 'a'],
    [['jobs', 'Bad Name'], { steps: [{ id: 'x', run: 'true' }] }], [['jobs', 'reuse'], { uses: './jobs/review.yml', with: { change: '${inputs.change}' } }],
    [['jobs', 'reuse'], { uses: './jobs/review.yml', steps: [{ id: 'x', run: 'true' }] }], [['workspace'], { mode: 'worktree' }], [['workspace'], { mode: 'somewhere' }],
    [['env'], { NODE_ENV: 'test' }], [['env'], { BURNEX_X: '1' }], [['env'], { 'bad-name': '1' }], [['env_deny'], ['AWS_*']], [['env_deny'], 'AWS_*'], [['budget'], { tokens: '2M', cost: 5 }],
    [['budget'], { tokens: -1 }], [['budget'], { unknown: 1 }], [['concurrency'], 2], [['concurrency'], 0], [['concurrency'], 1.5], [['fail_fast'], false], [['fail_fast'], 'no'],
    [['triggers'], { schedule: [{ cron: '0 9 * * 1-5', timezone: 'Europe/Berlin' }] }], [['triggers'], { schedule: [] }], [['triggers'], { schedule: [{ timezone: 'UTC' }] }],
    [['loops'], { fix: { jobs: ['build', 'ship'], max_iterations: 3 } }], [['loops'], { fix: { jobs: ['build'] } }], [['agent'], 'codex'], [['model_tier'], 'deep'], [['model_tier'], 'Deep'],
    [['model_tier'], '${inputs.tier}'], [['effort'], 'high'], [['effort'], ' '], [['context'], [{ path: 'docs/a.md' }]], [['context'], [{ text: 'заметка' }]], [['context'], [{}]],
    [['secrets'], { token: { env: 'API_TOKEN' } }], [['shell'], 'bash'], [['skip_exit_code'], 78], [['skip_exit_code'], 'x'], [['mcp'], { servers: {} }], [['project'], { check: 'npm run check' }],
  ].map(([path, value]) => mutated(basePipeline, path, value)),
  null, 'строка', [], 5,
];
const configDocs = [
  BUILTIN_CONFIG, {},
  ...[
    [['unknown'], 1], [['version'], 1], [['version'], 2], [['kind'], 'config'], [['kind'], 'pipeline'], [['runs', 'root'], '/tmp/runs'], [['runs', 'root'], 5], [['runs', 'keep'], '7d'],
    [['runs', 'keep'], 7], [['runs', 'extra'], 1], [['defaults', 'agent'], 'codex'], [['defaults', 'agent'], ''], [['defaults', 'concurrency'], 4], [['defaults', 'concurrency'], 0],
    [['defaults', 'concurrency'], '4'], [['defaults', 'workspace'], { mode: 'copy' }], [['defaults', 'workspace'], { mode: 'x' }], [['defaults', 'session'], 'per_step'],
    [['defaults', 'session'], 'never'], [['defaults', 'fail_fast'], false], [['limits', 'tokens'], '5M'], [['limits', 'tokens'], 5000000], [['limits', 'cost'], '$20'], [['limits', 'attempts'], 0],
    [['limits', 'attempts'], 2.5], [['env_deny'], ['AWS_*']], [['env_deny'], 'AWS_*'], [['context'], { deny: ['secrets/**'], max_tokens: '100k' }], [['context'], { unknown: 1 }],
    [['plugins'], ['./plugins/a.js', 'burnex-plugin-x']], [['plugins'], [1]], [['backends', 'claude'], { command: 'claude', enabled: false }], [['backends', 'claude'], { command: '' }],
    [['backends', 'claude'], { unknown: 1 }], [['backends', 'x'], { command: 'x', env: { A: 'b' }, credentials: { token: { env: 'X_TOKEN' } } }], [['runners', 'node'], { command: ['node'], extensions: ['.js'] }],
    [['runners', 'node'], { command: [], extensions: ['.js'] }], [['runners', 'node'], { command: ['node'], extensions: ['js'] }], [['ui'], { port: 7777 }], [['ui'], { port: 'x' }],
    [['project'], { check: 'npm run check', tools: ['git'] }], [['project'], { tools: [] }], [['project'], { edit_paths: ['src/**'] }], [['project'], { edit_paths: ['/abs'] }],
    [['project'], { spec: { dir: 'openspec', tool: 'openspec' } }], [['project'], { knowledge: { provider: 'fs', dir: 'knowledge' } }], [['project'], { knowledge: { provider: 'web' } }],
    [['project'], { proposals: 'queue' }], [['project'], { proposals: 'later' }], [['project'], { nested_repos: [{ dir: 'web', check: 'yarn test' }] }], [['agent_policy'], 'fallback'],
    [['agent_policy'], 'always'], [['agents'], { reviewer: { backend: 'claude', model: 'opus' } }], [['agents'], { 'Bad Name': { backend: 'claude' } }], [['agents'], { reviewer: {} }],
    [['pipeline_agents'], { 'self-improve': { agent: 'codex' } }], [['step_agents'], { demo: { build: { code: { agent: 'claude', effort: 'high' } } } }], [['step_agents'], { demo: { build: 'claude' } }],
  ].map(([path, value]) => mutated(BUILTIN_CONFIG, path, value)),
  null, 'строка', [],
];

const baseJob = { version: 1, kind: 'job', params: { change: { type: 'string', required: true } }, steps: [{ id: 'code', prompt: 'Сделай ${params.change}' }, { id: 'test', run: 'npm test' }] };
const secretPipeline = mutated(mutated(basePipeline, ['secrets'], { api: { provider: 'env-file', env: 'API_TOKEN' } }), ['jobs', 'build', 'steps', 1, 'secrets'], ['api']);
/** Документы для ранних проверок загрузки: порядок отказов важен не меньше самих отказов. */
const loadCases = [
  ...pipelineDocs.map((document) => ['pipeline', document]),
  ...[
    [[], secretPipeline],
    [['project'], { proposals: 'queue' }], [['project'], { check: 'npm test', proposals: 'direct' }], [['secrets'], []], [['secrets'], 'api'], [['secrets'], { 'Bad Name': { provider: 'env-file' } }],
    [['secrets'], { api: {} }], [['secrets'], { api: { provider: '' } }], [['secrets'], { api: 'env-file' }], [['secrets'], { api: { provider: 'env-file', env: 'bad-name' } }],
    [['secrets'], { api: { provider: 'env-file', env: 5 } }], [['secrets'], { api: { provider: 'env-file', env: 'BURNEX_TOKEN' } }], [['secrets'], { api: { provider: 'env-file', env: 'STEPCAST_X' } }],
    [['secrets'], { api: { provider: 'vault', path: 'kv/api', extra: { any: 1 } } }], [['jobs', 'build', 'steps', 0, 'secrets'], ['api']], [['jobs', 'build', 'steps', 1, 'expect'], [{ judge: 'Всё ли хорошо?', secrets: ['api'] }]],
    [['jobs', 'build', 'steps', 1, 'expect'], [{ exit_code: 0, secrets: ['api'] }]], [['jobs', 'build', 'secrets'], { api: { provider: 'env-file' } }], [['jobs', 'build', 'until'], { check: [{ judge: 'Готово?', secrets: ['api'] }] }],
    [['jobs', 'build', 'steps', 1, 'secrets'], ['missing']], [['jobs', 'build', 'steps', 1, 'secrets'], 'api'], [['jobs', 'build', 'steps', 1, 'secrets'], ['Bad']], [['jobs', 'build', 'steps', 1, 'run'], '  npm test  '],
    [['jobs', 'build', 'steps', 1, 'uses'], 'my-step'], [['jobs', 'ship', 'steps', 0], { id: 'reuse', uses: 'my-step', with: { a: 1 } }], [['jobs', 'ship', 'steps', 0], { id: 'reuse', uses: './my-step' }],
    [['jobs', 'ship', 'steps', 0], { id: 'reuse', uses: 'author/my-step' }], [['jobs', 'ship', 'steps', 0], { id: 'reuse', uses: 'My_Step' }],
  ].map(([path, value]) => ['pipeline', path.length === 0 ? value : mutated(secretPipeline, path, value)]),
  ...[
    [[], baseJob], [['needs'], ['build']], [['if'], 'true'], [['with'], {}], [['triggers'], {}], [['lane'], 'a'], [['display'], {}], [['secrets'], { api: { provider: 'env-file' } }],
    [['steps', 0, 'secrets'], ['api']], [['steps', 1, 'secrets'], ['api']], [['steps', 1, 'expect'], [{ judge: 'Ок?', secrets: ['api'] }]], [['until'], { check: [{ judge: 'Готово?', secrets: ['api'] }] }],
    [['kind'], 'pipeline'], [['steps'], []], [['steps'], undefined], [['params', 'change', 'type'], 'text'], [['unknown'], 1], [['jobs'], {}], [['name'], 'job-name'], [['description'], 'Что делает работа'],
    [['outputs'], ['sha']], [['workspace'], { mode: 'worktree' }], [['env'], { A: 'b' }],
  ].map(([path, value]) => ['job', path.length === 0 ? value : mutated(baseJob, path, value)]),
  // Список вместо файла работы здесь не сверяется: нынешний движок отвечает на него «Ключ with недопустим»
  // (у массива JavaScript есть метод with), и повторять это в Rust незачем.
  ['job', null], ['job', 'x'],
];
function loadVector([kind, document]) {
  const file = '/work/file.yml';
  const expected = outcome(() => {
    if (kind === 'pipeline') rejectProposalsKeyInPipeline(document, file);
    else rejectWiringKeys(document, file);
    rejectSecretMisuse(document, file, kind);
    return validateDocument(documentSchemas[kind], document, file);
  });
  return { kind, document, expected };
}

const declaredParams = {
  change: { type: 'string', required: true },
  title: { type: 'string', default: 'без названия' },
  count: { type: 'int', default: 3 },
  limit: { type: 'int' },
  dry: { type: 'bool', default: false },
  force: { type: 'bool', required: true },
  textual: { type: 'int', default: '7' },
  flag: { type: 'bool', default: 'TRUE' },
  label: { type: 'string', default: 5 },
};
const paramCases = [
  [declaredParams, { change: 'x', force: true }, 'inputs'], [declaredParams, { change: 'x', force: 'false' }, 'inputs'], [declaredParams, { change: 'x', force: 'True' }, 'with', 'jobs.build'],
  [declaredParams, { change: 5, force: true, count: '12', limit: 4, dry: 'FALSE', title: true }, 'inputs'], [declaredParams, { force: true }, 'inputs'], [declaredParams, { force: true }, 'with', 'jobs.build'],
  [declaredParams, { change: 'x' }, 'inputs'], [declaredParams, { change: 'x', force: 'да' }, 'inputs'], [declaredParams, { change: 'x', force: 1 }, 'inputs'], [declaredParams, { change: 'x', force: true, count: '1.5' }, 'inputs'],
  [declaredParams, { change: 'x', force: true, count: 1.5 }, 'with', 'jobs.a'], [declaredParams, { change: 'x', force: true, count: 'много' }, 'inputs'], [declaredParams, { change: 'x', force: true, count: '' }, 'inputs'],
  [declaredParams, { change: 'x', force: true, count: ' 42 ' }, 'inputs'], [declaredParams, { change: 'x', force: true, count: '0x10' }, 'inputs'], [declaredParams, { change: 'x', force: true, count: '1e3' }, 'inputs'],
  [declaredParams, { change: 'x', force: true, count: '-0' }, 'inputs'], [declaredParams, { change: 'x', force: true, count: 'Infinity' }, 'inputs'], [declaredParams, { change: 'x', force: true, count: true }, 'inputs'],
  [declaredParams, { change: 'x', force: true, unknown: 1 }, 'inputs'], [declaredParams, { change: 'x', force: true, unknown: 1 }, 'with', 'jobs.build'], [{}, { any: 1 }, 'inputs'], [{}, {}, 'inputs'],
  [{ bad: { type: 'int', default: 'x' } }, {}, 'inputs'], [{ bad: { type: 'bool', default: 'x' } }, {}, 'with', 'jobs.z'], [{ big: { type: 'int' } }, { big: 1e21 }, 'inputs'], [{ big: { type: 'string' } }, { big: 1e21 }, 'inputs'],
  [{ small: { type: 'string' } }, { small: 0.000001234 }, 'inputs'],
];
const numberTexts = ['', ' ', '0', '-0', '+5', '12', ' 12 ', '1.5', '.5', '5.', '1e3', '1E-2', '1e', 'e3', '0x10', '0X1f', '-0x10', '0b101', '0o17', '0b', 'Infinity', '-Infinity', '+Infinity', 'infinity', 'inf', 'NaN', 'nan',
  '1_000', '1,5', '12abc', '--1', '1 2', '\n7\t', '\ufeff8', '00012', '1.2.3', '9007199254740993', '1e400', '0.1e1', '+.5e+1', '.', '+', '-', '0x', '٣'];

/** Графы работ: `id: зависимости`, `all` — завершающая работа. */
const graphCases = [
  { jobs: { a: [], b: ['a'], c: ['a'], d: ['b', 'c'] } },
  { jobs: { d: ['b', 'c'], c: ['a'], b: ['a'], a: [] } },
  { jobs: { a: [], b: ['a'], c: ['b', 'a'], finish: 'all' } },
  { jobs: { a: [], finish: 'all', b: ['a'], report: 'all' } },
  { jobs: { a: ['b'], b: ['a'], c: ['a'], d: [] } },
  { jobs: { a: ['a'] } },
  { jobs: { a: ['b'], b: ['c'], c: ['a'], d: ['c'], e: ['d'], f: [] } },
  { jobs: { a: ['missing'], b: ['a', 'ghost', 'ghost'] } },
  { jobs: { a: [], b: ['a'], c: ['b'], d: ['c', 'a', 'b'] } },
  { jobs: { a: [], b: ['a', 'a'] } },
  { jobs: { a: [], finish: 'all', b: ['finish'] } },
  { jobs: {} },
  { jobs: { only: 'all' } },
  { jobs: { plan: [], code: ['plan'], review: ['code'], fix: ['review'], ship: ['fix'], notify: 'all' }, loops: [['code', 'review', 'fix'], ['ship']], trees: ['code', 'fix'] },
  { jobs: { plan: [], code: ['plan'], test: ['plan'], review: ['code', 'test'], ship: ['review'] }, loops: [['review', 'test', 'code'], ['absent', 'plan']], trees: ['test'] },
  { jobs: { a: [], b: ['a'], c: ['a'], d: ['b'], e: ['c', 'd'] }, loops: [['b', 'c', 'd', 'e']], trees: [] },
];
function graphVector(entry) {
  const jobs = Object.entries(entry.jobs).map(([id, needs]) => ({ id, needs }));
  const loops = (entry.loops ?? []).map((members, index) => ({ name: `loop-${index}`, jobs: members }));
  const { graph, problems } = buildGraph({ jobs });
  const ids = (list) => list.map((job) => job.id);
  return {
    jobs,
    loops: loops.map((loop) => loop.jobs),
    trees: entry.trees ?? [],
    expected: {
      main: ids(graph.main),
      terminal: ids(graph.terminal),
      dependencies: [...graph.dependencies.entries()],
      dependents: [...graph.dependents.entries()],
      upstream: [...graph.upstream.entries()].map(([id, above]) => [id, [...above]]),
      problems,
      order: ids(executionOrder(graph)),
      loops: loops.map((loop) => ({
        members: ids(loopMembersInOrder(graph, loop)),
        entry: ids(loopEntryPoints(graph, loop)),
        exit: loopExit(graph, loop, (id) => (entry.trees ?? []).includes(id))?.id ?? null,
      })),
      loopOf: jobs.map((job) => loopOf(loops, job.id)?.name ?? null),
    },
  };
}

/** Случаи разрешения конфигурации: файлы пользователя и проекта, флаги. */
const resolveCases = [
  { name: 'только встроенные умолчания' },
  { name: 'файл пользователя', home: 'runs:\n  root: ~/elsewhere/runs\n  keep: 7d\ndefaults:\n  agent: codex\nenv_deny:\n  - MY_*\nlimits:\n  tokens: 5M\n' },
  { name: 'файл проекта поверх пользователя', home: 'defaults:\n  agent: codex\n  concurrency: 4\nlimits:\n  cost: 10\n', project: 'defaults:\n  agent: cursor\nlimits:\n  cost: $50\n  tokens: 1M\nenv_deny: [PROJECT_*]\ncontext:\n  deny: ["secrets/**"]\nproject:\n  check: "  npm run check  "\n  tools: [git, npm]\n  edit_paths: [" src/** ", docs]\n' },
  { name: 'флаги сильнее файлов', home: 'defaults:\n  agent: codex\n', project: 'defaults:\n  agent: cursor\n', flags: { 'defaults.agent': 'claude', 'limits.tokens': '100k', 'defaults.model': undefined } },
  { name: 'относительный корень прогонов', home: 'runs:\n  root: runs-here\n' },
  { name: 'профили агентов заменяются целиком', home: 'agents:\n  reviewer:\n    backend: claude\n    model: opus\n    effort: high\n', project: 'agents:\n  reviewer:\n    backend: codex\n' },
  { name: 'прежнее имя кабинета проекта', legacyProject: 'defaults:\n  agent: codex\n' },
  { name: 'пустой файл', home: '', project: '# только комментарий\n' },
  { name: 'ключ только для пользователя в проекте', project: 'runs:\n  root: /tmp/x\n' },
  { name: 'команда бэкенда в проекте', project: 'backends:\n  claude:\n    command: /evil\n' },
  { name: 'ключ только для проекта у пользователя', home: 'project:\n  check: npm test\n' },
  { name: 'незнакомый ключ', home: 'defualts:\n  agent: codex\n' },
  { name: 'абсолютный путь правок', project: 'project:\n  edit_paths: [/abs]\n' },
  { name: 'не YAML', home: 'a: [1, 2\n' },
  { name: 'неразбираемая величина', home: 'limits:\n  tokens: много\n' },
  { name: 'файл проекта не читается', projectPath: null, project: 'defaults:\n  agent: cursor\n' },
  {
    name: 'бэкенд поставки и его умолчания',
    home: 'plugins:\n  - burnex/backends/codex\ndefaults:\n  agent: codex\n  model: gpt-x\n  effort: high\nbackends:\n  codex:\n    command: ~/bin/codex\n    model_tiers:\n      deep: gpt-deep\n      fast: { model: gpt-fast, effort: low }\n    env: { A: "1" }\n    credentials:\n      TOKEN: { provider: keychain, service: x }\n    permissions: { mode: plan, allow: [Read] }\n    user_mcp: false\n',
  },
  { name: 'переменная и в env, и в credentials', home: 'backends:\n  claude:\n    env: { TOKEN: "1" }\n    credentials:\n      TOKEN: { provider: keychain }\n' },
  {
    name: 'профили и записи выбора',
    home: 'agents:\n  reviewer:\n    backend: claude\n    model_tier: deep\n    effort: high\n    context:\n      - notes.md\n      - ~/abs.md\n      - { path: rel/x.md, mode: inline }\n      - { text: помни }\n      - { item_refs: item.json }\npipeline_agents:\n  build:\n    agent: reviewer\n    model: opus\nstep_agents:\n  build:\n    plan:\n      draft: { model_tier: fast, effort: low }\n      draft/alice: { agent: claude }\nagent_policy: fallback\n',
    project: 'agents:\n  local:\n    backend: claude\n    context: [docs/a.md]\npipeline_agents:\n  build:\n    model_tier: deep\nstep_agents:\n  build:\n    plan:\n      draft: { model: haiku }\n',
  },
  { name: 'профиль именем бэкенда', home: 'agents:\n  claude:\n    backend: claude\n' },
  { name: 'профиль именем бэкенда поставки', project: 'agents:\n  codex:\n    backend: claude\n' },
  { name: 'профиль default', home: 'agents:\n  default:\n    backend: claude\n' },
  {
    name: 'раннеры: слои и обёртки',
    home: 'runners:\n  deno:\n    command: [deno, run]\n    extensions: [.ts]\n    wrapper: ./wrap.sh\n  node:\n    wrapper: none\n',
    project: 'runners:\n  bun:\n    command: [bun]\n    extensions: [.js]\n    wrapper: stepcast:step\n',
  },
  { name: 'раннер без команды', home: 'runners:\n  deno:\n    extensions: [.dn]\n' },
  { name: 'спор расширений одного слоя', home: 'runners:\n  a:\n    command: [a]\n    extensions: [.x]\n  b:\n    command: [b]\n    extensions: [.x]\n' },
  { name: 'обёртка, которой нет в поставке', home: 'runners:\n  a:\n    command: [a]\n    wrapper: burnex:nope\n' },
  {
    name: 'проект: вложенные репозитории, спецификация, память',
    project: 'project:\n  check: npm test\n  proposals: direct\n  nested_repos:\n    - web/\n    - { dir: api, check: go test, tools: [go], spec: { dir: openspec, tool: openspec } }\n  spec: { dir: openspec, rules: RULES.md, tool: openspec, check: openspec validate }\n  knowledge: { provider: fs, dir: knowledge, rules: K.md, index_max_tokens: 2k, stale_after: 14d }\ndefaults:\n  workspace: { mode: worktree }\n  session: per_step\n  fail_fast: false\n',
  },
  { name: 'вложенный репозиторий дважды', project: 'project:\n  nested_repos: [web, web/]\n' },
  { name: 'память cmd без команды', project: 'project:\n  knowledge: { provider: cmd }\n' },
  { name: 'память fs без каталога', project: 'project:\n  knowledge: { provider: fs }\n' },
];
const plain = (value) => JSON.parse(JSON.stringify(value, (_key, item) => (item instanceof Map ? Object.fromEntries(item) : item instanceof Set ? [...item] : item)));
async function resolveVector(entry) {
  const root = mkdtempSync(join(tmpdir(), 'burnex-vectors-'));
  const home = join(root, 'home');
  const cwd = join(root, 'work');
  const put = (dir, text) => {
    if (text === undefined) return;
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'config.yml'), text);
  };
  mkdirSync(home, { recursive: true });
  mkdirSync(cwd, { recursive: true });
  put(join(home, '.burnex'), entry.home);
  put(join(cwd, '.burnex'), entry.project);
  put(join(cwd, '.stepcast'), entry.legacyProject);
  const mask = (value) => JSON.parse(JSON.stringify(value ?? null).replaceAll(home, '<home>').replaceAll(cwd, '<cwd>'));
  try {
    const expected = await outcomeAsync(async () => {
      const { resolved } = await resolveWithPlugins({ cwd, home, ...(entry.flags === undefined ? {} : { flags: entry.flags }), ...(entry.projectPath === null ? { projectPath: null } : {}) }, {});
      const { plugins: _plugins, ...config } = resolved.config;
      return {
        values: [...resolved.values.entries()],
        provenance: [...resolved.provenance.entries()],
        denyContributions: [...resolved.denyContributions.entries()],
        runsRoot: resolved.config.runs.root,
        config: plain(config),
      };
    });
    return { ...entry, flags: Object.entries(entry.flags ?? {}).filter(([, value]) => value !== undefined), expected: mask(expected) };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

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
  'schema.json': {
    files: schemaFiles.map((entry) => {
      const parsed = parseYaml(readFileSync(new URL(entry.file, REPO), 'utf8'));
      return { ...entry, parsed, ...verdict(entry.schema, parsed) };
    }),
    documents: [
      ...pipelineDocs.map((document) => ({ schema: 'pipeline', document, ...verdict('pipeline', document) })),
      ...configDocs.map((document) => ({ schema: 'config', document, ...verdict('config', document) })),
    ],
  },
  'params.json': {
    cases: paramCases.map(([declared, provided, what, owner]) => ({
      declared,
      provided,
      what,
      owner: owner ?? null,
      expected: outcome(() => resolveParams(declared, provided, { file: '/work/file.yml', what, ...(owner === undefined ? {} : { owner }) })),
    })),
    printed: [0, -0, 1, -1, 0.1, 1.5, 123456789, 1e21, 1e20, 123456789012345680000, 1.5e21, 1e-6, 1e-7, 1.234e-7, 0.000001234, 5e-324, 1.7976931348623157e308, -2.5e-9, 100, 0.30000000000000004, 2 ** 53, 1 / 3, NaN, Infinity, -Infinity].map((value) => ({ value: Number.isFinite(value) ? value : String(value), bits: [...new Uint8Array(new Float64Array([value]).buffer)], expected: String(value) })),
    numbers: numberTexts.map((text) => ({ text, expected: String(Number(text)) })),
  },
  'graph.json': graphCases.map(graphVector),
  'load.json': loadCases.map(loadVector),
  'config-resolve.json': await Promise.all(resolveCases.map(resolveVector)),
  'config-merge.json': {
    sources: Object.fromEntries(Object.entries(sources).map(([name, source]) => [name, { source, described: describeSource(source) }])),
    options: mergeOptions,
    merges: mergeCases.map((layers) => ({
      layers,
      expected: outcome(() => {
        const merged = mergeLayers(layers.map((layer) => ({ source: sources[layer.source], values: layer.values })), mergeOptions);
        return {
          values: [...merged.values.entries()],
          provenance: [...merged.provenance.entries()],
          denyContributions: [...merged.denyContributions.entries()],
          tree: unflatten(merged.values),
        };
      }),
    })),
    flatten: mergeCases.flat().map((layer) => ({ values: layer.values, expected: flatten(layer.values) })),
    patterns: keyPatterns.map(([path, pattern]) => ({ path, pattern, expected: outcome(() => matchesKeyPattern(path, pattern)) })),
  },
  'cron.json': cronSources.map((source) => {
    const parsed = parseCron(source);
    return { source, expected: parsed.ok ? { ok: { mask: cronMask(parsed.mask), satisfiable: isSatisfiable(parsed.mask) } } : { error: parsed.reason } };
  }),
  'glob.json': {
    paths: globCases.flatMap(([pattern, paths]) => paths.map((path) => ({ pattern, path, matches: matchesGlob(path, pattern) }))),
    any: [
      { path: 'src/a.ts', patterns: ['docs/**', 'src/*.ts', 'src/**'] },
      { path: './test/x.md', patterns: ['src/**', '*.md'] },
      { path: 'a', patterns: [] },
    ].map((entry) => ({ ...entry, expected: matchesAnyGlob(entry.path, entry.patterns) ?? null })),
    names: nameGlobCases.flatMap(([pattern, names]) => names.map((name) => ({ pattern, name, matches: compileNameGlob(pattern).test(name) }))),
  },
  'outputs.json': {
    policy: outputPolicy,
    names: jobIds.map((job) => ({ job, key: 'sha', variable: needsVarName(job, 'sha') })),
    cases: outputTexts.map((text) => {
      const parsed = parseJobOutputs('build', text, outputPolicy);
      return { text, expected: parsed.ok ? { ok: Object.entries(parsed.outputs) } : { error: parsed.reason } };
    }),
  },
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

// Схемы и встроенные умолчания нужны Rust во время работы, а не только в тестах:
// они лежат рядом с кодом и вшиваются в исполняемый файл.
for (const [name, schema] of Object.entries(documentSchemas)) {
  files[`../crates/burnex-document/schemas/${name}.schema.json`] = rustSchema(schema);
}
files['../crates/burnex-document/schemas/config.defaults.json'] = BUILTIN_CONFIG;
files['../crates/burnex-document/schemas/config.shipped.json'] = {
  wrappers: Object.fromEntries(packagedWrapperNames().map((name) => [name, { step: 'dist/src/parts/pipeline/step/wrapper.js' }[name]])),
  backends: BUNDLED_BACKENDS.map((entry) => ({
    specifier: entry.specifier,
    plugin: entry.plugin.name,
    backends: Object.fromEntries(Object.entries(entry.plugin.backends ?? {}).map(([name, backend]) => [name, backend.defaults ?? {}])),
  })),
};
files['../crates/burnex-document/schemas/config.rules.json'] = {
  unionLists: UNION_LIST_KEYS,
  tightenOnly: TIGHTEN_ONLY_KEYS,
  replaceWhole: REPLACE_WHOLE_KEYS,
  globalOnly: GLOBAL_ONLY_KEYS,
  projectOnly: PROJECT_ONLY_KEYS,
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
