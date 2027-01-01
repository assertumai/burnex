// Общие векторы чистых функций: входы заданы здесь, ожидаемые ответы считает
// реализация TypeScript. Файлы rust/vectors/*.json исполняют тесты Rust
// (crates/burnex-base, crates/burnex-document), а тест `rust-vectors` в
// `npm run check` сверяет их с TypeScript: разойтись молча реализации не могут.
// Запись: `npm run vectors:rust`. Сверка без записи: флаг `--check`.
import { RunManifestSchema, RunStatusSchema } from '../dist/src/parts/pipeline/run/journal/schema.js';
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

import { isSatisfiable, nextOccurrence, parseCron } from '../dist/src/parts/pipeline/domain/trigger/cron.js';
import { matchesAnyGlob, matchesGlob } from '../dist/src/parts/pipeline/domain/context/glob.js';
import { compileNameGlob } from '../dist/src/parts/pipeline/domain/lint.js';
import { needsVarName, parseJobOutputs } from '../dist/src/parts/pipeline/run/jobOutputs.js';

import { describeSource, flatten, matchesKeyPattern, mergeLayers, unflatten } from '../dist/src/parts/pipeline/config/merge.js';

import { z } from 'zod';
import { parse as parseYaml } from 'yaml';
import { readdirSync } from 'node:fs';
import { RawConfigSchema } from '../dist/src/parts/pipeline/config/schema.js';
import { BUILTIN_CONFIG } from '../dist/src/parts/pipeline/config/defaults.js';
import { buildDocumentSchemas, StepManifestSchema } from '../dist/src/parts/pipeline/document/schema.js';
import { PackageManifestSchema } from '../dist/src/parts/packages/manifest.js';
import { ReviewStrategySchema } from '../dist/src/parts/pipeline/document/reviewStrategy.js';
import { DiscussionStrategySchema } from '../dist/src/parts/pipeline/document/discussionStrategy.js';
import { builtinRegistry } from '../dist/src/parts/builtin.js';
import { contributionOwner, nativePredicateNames, nativeStepKindNames, pluginPredicateNames, pluginStepKindDescriptors } from '../dist/src/kernel/registry.js';

import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { createHash } from 'node:crypto';
import { dirname, join } from 'node:path';
import { expandPipeline } from '../dist/src/parts/pipeline/document/expand.js';
import { jobLockHash, jobToPlain, pipelineLockHash, pipelineToPlain, serializeLock } from '../dist/src/parts/pipeline/document/lock.js';
import { readLock } from '../dist/src/parts/pipeline/document/lockRead.js';
import { forStepHash } from '../dist/src/parts/pipeline/document/model.js';
import { normalizePackagePaths, portableForm } from '../dist/src/parts/pipeline/document/packagePaths.js';
import { buildPublishedSchemas, pluginPredicateEntries, pluginStepKindEntries } from '../dist/src/parts/pipeline/document/published-schema.js';
import { lintPipeline } from '../dist/src/parts/pipeline/domain/lint.js';
import { displayInputs } from '../dist/src/parts/pipeline/document/displayInputs.js';
import { findProjectRoot } from '../dist/src/parts/pipeline/run/journal/paths.js';
import { GLOBAL_ONLY_KEYS, PROJECT_ONLY_KEYS, REPLACE_WHOLE_KEYS, TIGHTEN_ONLY_KEYS, UNION_LIST_KEYS } from '../dist/src/parts/pipeline/config/schema.js';
import { resolveWithPlugins } from '../dist/src/parts/resolve.js';
import { resolveConfig } from '../dist/src/parts/pipeline/config/resolve.js';
import { inspectPluginTree } from '../dist/src/parts/load.js';
import { BUNDLED_BACKENDS } from '../dist/src/parts/backends/bundled.js';
import { packagedWrapperNames } from '../dist/src/parts/pipeline/domain/package-schema.js';

import { describeSchemaFailure } from '../dist/src/kernel/schema-failure.js';
import { rejectProposalsKeyInPipeline, rejectSecretMisuse, rejectWiringKeys, validateDocument } from '../dist/src/parts/pipeline/document/load.js';

import { renderDesignHtml } from '../dist/src/parts/pipeline/render/designDoc.js';
import { COMMAND_ROW_IDS, COMMAND_ROWS } from '../dist/src/parts/cli/rows.js';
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
// Следующее срабатывание: выражение, пояс, момент, после которого ищем.
const cronNextCases = [
  ['0 9 * * 1-5', 'Europe/Moscow', '2026-03-06T07:00:00.000Z'],
  ['0 9 * * 1-5', 'UTC', '2026-03-06T09:00:00.000Z'],
  ['*/15 * * * *', 'Asia/Kolkata', '2026-01-01T00:07:30.500Z'],
  // Переход на летнее время: минуты 02:30 в этот день в поясе нет.
  ['30 2 * * *', 'America/New_York', '2026-03-08T05:00:00.000Z'],
  ['30 2 * * *', 'Europe/Berlin', '2026-03-28T12:00:00.000Z'],
  // Переход на зимнее время: минута 01:30 настаёт дважды.
  ['30 1 * * *', 'America/New_York', '2026-11-01T04:00:00.000Z'],
  ['30 1 * * *', 'America/New_York', '2026-11-01T05:30:00.000Z'],
  ['30 2 * * *', 'Europe/Berlin', '2026-10-25T00:00:00.000Z'],
  ['0 0 29 2 *', 'UTC', '2026-01-01T00:00:00.000Z'],
  ['0 0 13 * 5', 'Europe/London', '2026-02-12T23:59:59.999Z'],
  ['59 23 31 12 *', 'Pacific/Auckland', '2026-12-31T10:58:00.000Z'],
  ['0 12 * * 0', 'america/new_york', '2026-06-01T00:00:00.000Z'],
  ['0 0 * * *', 'Australia/Lord_Howe', '2026-04-04T12:00:00.000Z'],
  ['0 0 30 2 1', 'UTC', '2026-01-01T00:00:00.000Z'],
  ['0 9 * * *', 'Mars/Olympus', '2026-01-01T00:00:00.000Z'],
  ['0 0 31 2 *', 'UTC', '2026-01-01T00:00:00.000Z'],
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
// Схемы документа — под встроенный состав: в него входит вид шага decision,
// которого в готовых константах модуля нет.
const registry = builtinRegistry();
const composed = buildDocumentSchemas(pluginPredicateNames(registry), pluginStepKindDescriptors(registry), nativeStepKindNames(registry), nativePredicateNames(registry));
const documentSchemas = { config: RawConfigSchema, pipeline: composed.PipelineDocumentSchema, job: composed.JobDocumentSchema };

/**
 * Схема документа для Rust: JSON Schema плюс то, что zod делает кодом.
 * `x-trim` — строка обрезается до проверки и в таком виде идёт дальше;
 * `x-rules` — проверки `refine` над строкой, каждая названа и перенесена в
 * Rust под тем же именем. Проверку, которую здесь не удалось опознать,
 * генератор не пропускает: новый `refine` обязан получить имя и перенос.
 */
function rustSchema(schema, handPorted = false) {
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
    if (handPorted) {
      // Проверки кодом у этих схем перенесены в Rust руками, по имени документа;
      // условные ветви и запрет повторов их дублируют, а проверяющий Rust их не знает.
      for (const key of ['if', 'then', 'else', 'uniqueItems']) delete node[key];
      if (node.not?.required !== undefined || node.not?.anyOf !== undefined) delete node.not;
    } else if (custom !== undefined && node.type === 'object') {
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


// Раскрытие пайплайна: каждый случай — маленький проект из файлов. `work/` —
// каталог проекта, `home/` — дом пользователя. Пути в ответе обезличены.
const P = (body) => `version: 1\nkind: pipeline\n${body}`;
const RUN = `jobs:\n  build:\n    steps:\n      - id: go\n        run: make\n`;
const STEP_MANIFEST = (name, extra = '') => `version: 1\nkind: step\nname: ${name}\ndescription: Шаг ${name}\nfile: main.sh\n${extra}`;
const REVIEW_STRATEGY = (name, extra = '') => `version: 1\nkind: review-strategy\nname: ${name}\nreviewers:\n  - id: logic\n    focus: Логика\n  - id: style\n    agent: codex\n${extra}`;
const SCHEMA = JSON.stringify({ type: 'object', properties: { verdict: { type: 'string' } } });
const REVIEW_JOB = (ref, extra = '') => P(`name: rv\njobs:\n  work:\n    steps:\n      - id: impl\n        prompt: Сделай\n      - id: rv\n        review: ${ref}\n        prompt: Проверь\n        output_schema: ./out.schema.json\n${extra}`);
const CODEX = `plugins:\n  - burnex/backends/codex\n`;
const S = (id, rest = 'run: [make]') => `      - id: ${id}\n        ${rest}\n`;
const J = (id, head = '', steps = S('go')) => `  ${id}:\n${head}    steps:\n${steps}`;
const lintCases = [
  { name: 'lint: граф — неизвестная, цикл, недостижимая, лишняя зависимость', body: `jobs:\n${J('a', '    needs: [nope]\n')}${J('b', '    needs: [c]\n')}${J('c', '    needs: [b]\n')}${J('d', '    needs: [c]\n')}${J('e')}${J('f', '    needs: [e]\n')}${J('g', '    needs: [e, f]\n')}` },
  {
    name: 'lint: секреты — провайдер, параметры, неиспользуемый, общая переменная, столкновение с env, подстановка',
    body: `env:\n  TOKEN: x\n  OTHER: \${env.TOKEN}\nsecrets:\n  ghost: { provider: vault, env: GHOST }\n  bad: { provider: keychain, env: BAD }\n  one: { provider: env-file, env: TOKEN, path: ./secrets.env, key: A }\n  two: { provider: env-file, env: TOKEN, path: ./secrets.env, key: B }\njobs:\n${J('a', '    env: { TOKEN: y }\n', S('go', 'run: [make]\n        env: { TOKEN: z }\n        secrets: [one]'))}`,
  },
  {
    name: 'lint: учётные данные бэкенда и судья без адаптера',
    files: { 'home/.burnex/config.yml': 'backends:\n  claude:\n    credentials:\n      KEY: { provider: vault }\n      OTHER: { provider: keychain }\n  local: { command: local-llm }\n  plain: { command: plain, structured_output: false }\n' },
    body: `jobs:\n${J('a', '', S('ask', 'prompt: Сделай\n        expect:\n          - judge: Хорошо ли?\n            agent: local\n          - judge: А так?\n            agent: plain\n          - judge: Точно?\n            agent: nobody'))}`,
  },
  { name: 'lint: подстановка несуществующей работы в поле пайплайна', body: `env:\n  A: \${jobs.ghost.output}\n  B: \${jobs.ghost.status}\n  C: \${jobs.build-x.output}\njobs:\n${J('build-a')}${J('build-b')}` },
  {
    name: 'lint: группы сессий — until, попытки, порядок, деревья, режимы',
    body: `workspace: { mode: worktree, trees: [main, side] }\njobs:\n${J('a', '    session_group: g\n    until: { check: [{ cmd: "true" }], max_iterations: 2 }\n    attempts: { max: 3 }\n', S('p', 'prompt: Раз'))}${J('b', '    session_group: g\n    workspace: { tree: side }\n', S('p', 'prompt: Два'))}${J('c', '    session_group: g\n    needs: [a]\n    workspace: { mode: cwd }\n', S('p', 'prompt: Три'))}${J('d', '    session_group: g\n    needs: [c]\n    workspace: { tree: own }\n', S('p', 'prompt: Четыре'))}`,
  },
  { name: 'lint: группа сессий при scope: job', body: `workspace: { mode: copy, scope: job }\njobs:\n${J('a', '    session_group: g\n', S('p', 'prompt: Раз'))}${J('b', '    session_group: g\n    needs: [a]\n', S('p', 'prompt: Два'))}` },
  {
    name: 'lint: циклы — участники, пересечение, needs all, путь, входы, while',
    body: `jobs:\n${J('a')}${J('b', '    needs: [a]\n    if: inputs.x\n')}${J('mid', '    needs: [a]\n')}${J('c', '    needs: [mid]\n')}${J('x')}${J('y')}${J('last', '    needs: all\n')}\ninputs:\n  x: { type: bool, default: true }\nloops:\n  first:\n    jobs: [a, b, c, ghost, a]\n    max_iterations: 3\n    while: jobs.b.output == 'again' and jobs.x.status == 'done' and loop.turn > 1 and inputs.x and jobs.a.data.k == 1 and loop.iteration < 2\n  second:\n    jobs: [c, x, y, last]\n    max_iterations: 2\n    cost: 100\n    wallclock: 100h\n    while: 'jobs.x.output =='\n`,
  },
  {
    name: 'lint: дорожки и условия работ',
    body: `inputs:\n  flag: { type: bool, default: false }\nconcurrency: 1\njobs:\n${J('a', '    lane: Bad_Lane\n    data: [k]\n')}${J('b', '    lane: all\n    needs: [a]\n    context_upstream: [a]\n    env: { V: "\${jobs.a.output}", W: "\${jobs.c.data.left}" }\n    if: jobs.a.status == \'done\' and jobs.c.data.left == 1\n')}${J('c', '    lane: left\n    if: inputs.nope and jobs.ghost.status == \'done\' and jobs.a.data.zz == 1 and jobs.d.output == 1 and secrets.x and run.id and (jobs.a.data.k\n')}${J('d', '    if: inputs.flag and jobs.a.data.k == 2\n')}`,
  },
  { name: 'lint: условие ссылается мимо зависимостей при concurrency > 1', body: `concurrency: 2\nbudget: { tokens: 1000 }\njobs:\n${J('a')}${J('b', "    if: jobs.a.status == 'done'\n    on: always\n")}${J('c', '    on: failure\n    budget_exempt: true\n', S('p', 'prompt: Почини'))}${J('d', '    budget_exempt: true\n')}` },
  {
    name: 'lint: подстановки работы — чужие, свои данные, ключи данных, display',
    body: `jobs:\n${J('a', '    data: [url]\n    display: { title: "\${jobs.a.data.url} \${jobs.a.data.none} \${jobs.ghost.data.x} \${jobs.a.output} \${run.id}" }\n    env: { SELF: "\${jobs.a.data.url}", ALSO: "\${jobs.a.data.url}" }\n')}${J('b', '    needs: [a]\n    env: { A: "\${jobs.a.data.url}", B: "\${jobs.a.data.miss}", C: "\${jobs.ghost.output}", D: "\${jobs.c.output}", E: "\${jobs.build-x.output}" }\n')}${J('c')}${J('build-y')}`,
  },
  {
    name: 'lint: выходы работ и ссылки NEEDS',
    body: `env_deny: ["*_SECRET"]\nsecrets:\n  s: { provider: env-file, env: API_KEY, path: ./s.env, key: K }\njobs:\n${J('up-a', '    outputs: [dir, dir, MY_SECRET, API_KEY]\n')}${J('up_a', '    outputs: [dir]\n')}${J('far', '    outputs: [v]\n')}${J('mid', '    needs: [far]\n')}${J('use', '    needs: [up-a, up_a, mid]\n    until: { check: [{ cmd: "test $NEEDS_FAR_V" }], max_iterations: 2 }\n', S('one', 'run: echo $NEEDS_UP_A_DIR $${NEEDS_UP_A_NONE} $NEEDS_MID_X $NEEDS_ZZZ_Y\n        secrets: [s]') + S('two', 'run: [echo, $NEEDS_MID_Q]\n        expect: [{ cmd: "test $NEEDS_NOBODY_K" }]'))}`,
  },
  { name: 'lint: больше 32 выходов', body: `jobs:\n${J('a', `    outputs: [${Array.from({ length: 33 }, (_, i) => `k${i}`).join(', ')}]\n`)}` },
  {
    name: 'lint: env под запретом, код пропуска, оболочка, вывод работы в строке run',
    body: `env_deny: ["AWS_*", "*TOKEN*"]\nskip_exit_code: 3\njobs:\n${J('a')}${J('b', '    needs: [a]\n    env: { AWS_KEY: x, FINE: y }\n', S('one', 'run: echo ${jobs.a.output}\n        env: { MY_TOKEN_X: z }\n        shell: []\n        expect: [{ exit_code: 3 }]') + S('two', 'run: [echo, "${jobs.a.output}"]\n        skip_exit_code: 5\n        expect: [{ exit_code: 5 }, { exit_code: 0 }]'))}`,
  },
  {
    name: 'lint: права strict, MCP и структурированный вывод по бэкендам',
    files: {
      'work/.burnex/config.yml': 'plugins: [burnex/backends/codex, burnex/backends/copilot]\n',
      'home/.burnex/config.yml': 'backends:\n  claude: { permissions: { enforce: strict, allow: [Read] } }\n  codex: { structured_output: false }\n  copilot: { mcp: true, strict_permissions: true }\n  raw: { command: raw, structured_output: false, mcp: false, strict_permissions: false }\n  off: { command: off, enabled: false }\n',
      'work/o.json': SCHEMA,
    },
    body: `mcp:\n  docs: { command: [npx, docs] }\njobs:\n${J('a', '    permissions: { mode: acceptEdits, enforce: strict, allow: [Read, mcp__docs] }\n    mcp:\n      own: { command: [npx, own] }\n', S('claude', 'prompt: Раз\n        output_schema: ./o.json') + S('own', 'prompt: Два\n        permissions: { mode: bypassPermissions, enforce: strict }\n        mcp:\n          third: { command: [npx, third] }') + S('copilot', 'prompt: Три\n        agent: copilot') + S('raw', 'prompt: Четыре\n        agent: raw\n        output_schema: ./o.json') + S('codex', 'prompt: Пять\n        agent: codex\n        output_schema: ./o.json') + S('off', 'prompt: Шесть\n        agent: off') + S('ghost', 'prompt: Семь\n        agent: ghost'))}${J('b', '', S('default', 'prompt: Восемь') + S('copilot', 'prompt: Девять\n        agent: copilot\n        output_schema: ./o.json\n        permissions: { enforce: strict }') + S('raw', 'prompt: Десять\n        agent: raw\n        permissions: { enforce: strict, mode: auto }'))}`,
  },
  {
    name: 'lint: шаг decision — исходы, срок, истечение, timeout и попытки',
    body: `jobs:\n${J('a', '', S('empty', 'decision: { prompt: Что делать?, outcomes: {} }') + S('late', 'decision:\n          prompt: Решай\n          outcomes: { ok: continue, again: { effect: restart }, no: reject }\n          deadline: 4h\n          on_expire: again\n        timeout: 10m\n        attempts: { max: 2 }') + S('lost', 'decision:\n          prompt: Решай\n          outcomes: { ok: continue }\n          deadline: скоро\n          on_expire: ghost') + S('open', 'decision:\n          prompt: Решай\n          outcomes: { ok: continue }\n          deadline: 2d'))}`,
  },
  {
    name: 'lint: потолки и расписания',
    files: { 'home/.burnex/config.yml': 'limits: { tokens: 1000, cost: 1, wallclock: 1h, concurrency: 2 }\n' },
    body: `concurrency: 4\nworkspace: { mode: cwd }\nbudget: { tokens: 5000, cost: 5, wallclock: 2h }\ntriggers:\n  schedule:\n    - cron: "0 9 * * 1-5"\n      timezone: Europe/Moscow\n    - cron: "0 9 * *"\n    - cron: "0 9 * * *"\n      timezone: Mars/Olympus\n    - cron: "0 0 31 2 *"\n    - cron: "0 9 * * *"\n      timezone: UTC\n    - cron: "0 9 * * *"\n      timezone: america/new_york\njobs:\n${J('a', '    budget: { tokens: 2000, cost: 2, wallclock: 90m }\n', S('p', 'prompt: Раз\n        budget: { cost: 3 }'))}${J('b', '    needs: [a]\n')}\nloops:\n  l:\n    jobs: [a, b]\n    max_iterations: 2\n    cost: 9\n    wallclock: 3h\n`,
  },
  {
    name: 'lint: деревья — голова, наследование, общий каталог без порядка, имплементатор из другого дерева',
    files: { 'work/.burnex/review-strategies/team.yml': REVIEW_STRATEGY('team', 'mode: defend\n'), 'work/out.schema.json': SCHEMA },
    body: `workspace: { mode: worktree, trees: [main, side, third] }\njobs:\n${J('root', '', S('do', 'prompt: Сделай'))}${J('s1', '    needs: [root]\n    workspace: { tree: side }\n')}${J('s2', '    needs: [root]\n    workspace: { tree: side, inherit: root }\n')}${J('t1', '    needs: [root, s1]\n    workspace: { tree: third }\n')}${J('t2', '    needs: [t1]\n    workspace: { tree: third, inherit: t1 }\n')}${J('own1', '    needs: [root]\n    workspace: { tree: own, inherit: ghost }\n')}${J('own2', '    needs: [root]\n    workspace: { tree: own, inherit: s1 }\n')}${J('own3', '    workspace: { tree: own, inherit: root }\n')}${J('own4', '    needs: [root]\n    workspace: { tree: own, inherit: none }\n', S('rv', 'review: team\n        prompt: Проверь\n        output_schema: ./out.schema.json\n        implementer: root.do'))}${J('cw', '    needs: [root]\n    workspace: { mode: cwd, inherit: root }\n')}${J('main2')}`,
  },
  {
    name: 'lint: вложенные репозитории при режиме copy и путь копии',
    files: { 'work/.burnex/config.yml': 'project:\n  nested_repos: [parts/a]\n' },
    body: `workspace: { mode: copy }\njobs:\n${J('a')}${J('b', '    workspace: { mode: cwd }\n')}`,
  },
  {
    name: 'lint: контекст без агентских шагов, предикаты без структуры, until с попытками',
    files: { 'work/a.md': 'текст', 'work/judge.schema.json': SCHEMA },
    body: `jobs:\n${J('a', '    context: [./a.md, ./docs/*.md, ./none.md]\n    attempts: { max: 2 }\n    until:\n      max_iterations: 3\n      check:\n        - schema: ./none.schema.json\n        - script: ./none.sh\n', S('one', 'run: [make]\n        attempts: { max: 2 }') + S('two', 'run: [make]'))}${J('b', '', S('p', 'prompt: Раз\n        expect:\n          - judge: Хорошо?\n          - schema: ./judge.schema.json'))}${J('c', '', S('p', 'prompt: Два\n        expect:\n          - judge: Хорошо?'))}`,
  },
].map((entry) => ({ name: entry.name, files: { ...entry.files, 'work/pipeline.yml': P(entry.body) } }));

const expandCases = [
  ...lintCases,
  { name: 'простой run', files: { 'work/pipeline.yml': P(RUN) } },
  {
    name: 'общие объекты замка и строки, требующие кавычек',
    files: {
      'work/pipeline.yml': P(`name: shared
context_upstream: [a]
mcp:
  docs: { command: [npx, docs] }
env:
  EMPTY: ""
  NUM: "42"
  BOOL: "true"
  COLON: "a: b"
  HASH: "a #b"
  DASH: "- x"
  QUOTE: "say \\"hi\\""
  APOS: "it's"
  BOTH: "it's \\"x\\""
  TAB: "a\\tb"
  BELL: "a\\u0007b"
  TRAIL: "x "
  LEAD: " x"
  STAR: "*x"
  TILDE: "~"
  FLOAT: "1.5e3"
  HEX: "0x1F"
  "odd key: 1": v
  "": empty-key
  "123": numeric-key
jobs:
  a:
    permissions: { mode: plan, allow: [Read] }
    steps:
      - id: one
        prompt: |
          Первая строка
            с отступом

          третья
      - id: two
        prompt: "хвост\\n\\n"
        permissions: { mode: plan, allow: [Read] }
      - id: three
        prompt: "  ведущие пробелы\\nи строка"
      - id: four
        prompt: "строка\\n  "
      - id: five
        prompt: "короткая\\n "
      - id: six
        prompt: "\\nначало с пустой\\nстроки"
      - id: seven
        prompt: "--- маркер"
  b:
    needs: [a]
    mcp: {}
    context_upstream: [a]
    steps:
      - id: one
        prompt: "ключ: значение\\nвторая # не комментарий\\n"
      - id: two
        run: "echo 'одинарные' && echo \\"двойные\\""
  c:
    needs: [a]
    steps:
      - id: one
        prompt: Раз
      - id: two
        prompt: Два
        mcp:
          own: { url: http://x }
`),
    },
  },
  { name: 'без имени и с командой списком', files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    steps:\n      - id: s\n        run: [echo, hi]\n        shell: [bash, -c]\n`) } },
  {
    name: 'входы, подстановки, окружение, бюджеты',
    inputs: { target: 'web', tries: 3 },
    files: {
      'work/pipeline.yml': P(`name: full
inputs:
  target: { type: string, required: true }
  tries: { type: int, default: 2 }
  flag: { type: bool, default: true }
env:
  TARGET: \${inputs.target}
  LATER: \${env.HOME}
env_files: [.env]
env_deny: [SECRET_*]
budget: { tokens: 2M, cost: 5, wallclock: 2h, rate_limit_pct: 80, on_exceed: wait }
concurrency: \${inputs.tries}
fail_fast: true
skip_exit_code: 78
shell: [bash, -lc]
context:
  - README.md
  - { path: docs/a.md, mode: inline, required: false }
  - { text: "Цель \${inputs.target}" }
  - { item_refs: backlog.md, mode: reference }
  - { knowledge: index }
  - { knowledge: { scope: [api, ui], budget: 4k } }
  - { knowledge: { id: one } }
context_upstream: none
triggers:
  schedule:
    - { cron: "0 9 * * 1-5", timezone: Europe/Moscow }
secrets:
  api-token: { provider: env, name: API }
  db: { provider: env, env: DATABASE_URL, name: DB }
mcp:
  docs: { command: [npx, docs-mcp], env: { A: b } }
  web: { url: https://example.com/mcp, headers: { X: y } }
loops:
  fix: { jobs: [build, check], while: jobs.check.status == 'failed', max_iterations: 3, cost: 2, wallclock: 30m }
jobs:
  build:
    description: Сборка \${inputs.target}
    env: { MODE: fast }
    data: [report]
    outputs: [version]
    inputs: [x]
    attempts: { max: "\${inputs.tries}" }
    budget: { tokens: 500k }
    context: [src/**]
    context_upstream: [check]
    permissions: { mode: default, allow: [Read], deny: [Bash], enforce: strict }
    mcp:
      own: { command: [srv] }
    output: { from: go, schema: burnex:review-findings }
    until:
      max_iterations: 2
      check:
        - cmd: test -f ok
    steps:
      - id: go
        run: make \${inputs.target}
        env: { STEP: "1" }
        timeout: 5m
        context_max_tokens: 10k
        context_inherit: false
        context_exclude: [secret/**]
        context: [a.md]
        budget: { cost: 0.5 }
        secrets: [db, api-token, db]
        skip_exit_code: 3
        on_fail: { analyze: agent, prompt: "Разберись с \${inputs.target}" }
        output_schema: ./out.schema.json
        attempts:
          max: 2
          escalation:
            - { include_failure: true }
            - { model: opus }
        expect:
          - exit_code: 0
          - file_exists: dist/app
          - schema: burnex:review-findings
          - schema: ./out.schema.json
          - matches: ok
          - not_matches: error
          - changed_only: [src/**, docs/**]
          - knowledge_valid: true
          - cmd: test -d dist
          - judge: Сборка завершена
            hard: true
            agent: claude
            model: haiku
          - judge: Мягкая проверка
      - id: say
        prompt: Опиши \${inputs.target} и \${jobs.build.outputs.version}
  check:
    needs: [build]
    on: always
    if: jobs.build.status == 'success'
    session_group: g
    budget_exempt: true
    display: { title: "Проверка \${inputs.target}" }
    session: per_step
    steps:
      - id: verify
        prompt: Проверь
        session: named
      - id: tail
        prompt: Итог
  wrap:
    needs: all
    steps:
      - id: done
        run: echo done
`),
    },
  },
  {
    name: 'промпт из файла и агент по слоям документа',
    inputs: { who: 'мир' },
    files: {
      'work/pipeline.yml': P(`name: agents
inputs:
  who: { type: string }
agent: claude
model: opus
effort: high
defaults: { session: per_step }
jobs:
  a:
    model_tier: fast
    steps:
      - id: one
        prompt: file:prompts/one.md
      - id: two
        prompt: Привет
        model: haiku
        effort: low
        permissions: { mode: plan }
        mcp:
          m: { url: http://x }
      - id: three
        prompt: Уровень
        model_tier: deep
  b:
    agent: claude
    effort: low
    steps:
      - id: one
        prompt: Раз
        output_schema: burnex:judge-verdict
`),
      'work/prompts/one.md': 'Привет, ${inputs.who}!\nПозже: ${jobs.a.status}\n',
    },
  },
  {
    name: 'умолчания в блоке defaults',
    files: { 'work/pipeline.yml': P(`name: d\ndefaults: { agent: claude, model: sonnet, model_tier: fast, effort: medium, session: shared }\njobs:\n  a:\n    steps:\n      - id: s\n        prompt: Раз\n`) },
  },
  {
    name: 'уровни моделей бэкенда и уровень шага',
    files: {
      'work/.burnex/config.yml': `backends:\n  claude:\n    model_tiers:\n      fast: haiku\n      deep: { model: opus, effort: high }\n`,
      'work/pipeline.yml': P(`name: tiers\njobs:\n  a:\n    steps:\n      - id: fast\n        prompt: Раз\n        model_tier: fast\n      - id: deep\n        prompt: Два\n        model_tier: deep\n      - id: deep-own\n        prompt: Три\n        model_tier: deep\n        effort: low\n      - id: missing\n        prompt: Четыре\n        model_tier: mini\n      - id: plain\n        prompt: Пять\n`),
    },
  },
  ...['force', 'fallback'].map((policy) => ({
    name: `записи выбора пользователя, политика ${policy}`,
    files: {
      'home/.burnex/config.yml': `${CODEX}agent_policy: ${policy}\nagents:\n  smart: { backend: claude, model: opus, effort: high }\n  cheap: { backend: codex, model_tier: fast }\npipeline_agents:\n  sel: { agent: smart }\nstep_agents:\n  sel:\n    a:\n      one: { model: haiku }\n      two: { agent: cheap, effort: low }\n      ghost: { model: x }\n    nojob:\n      s: { agent: claude }\n    b:\n      run: { model: y }\n`,
      'work/pipeline.yml': P(`name: sel\njobs:\n  a:\n    steps:\n      - id: one\n        prompt: Раз\n      - id: two\n        prompt: Два\n        model: sonnet\n      - id: three\n        prompt: Три\n        agent: claude\n        effort: medium\n  b:\n    agent: claude\n    steps:\n      - id: run\n        run: make\n      - id: ask\n        prompt: Спроси\n`),
    },
  })),
  ...['force', 'fallback'].map((policy) => ({
    name: `агент пользователя отбрасывает чужую модель, политика ${policy}`,
    files: {
      'home/.burnex/config.yml': `${CODEX}agent_policy: ${policy}\ndefaults: { agent: codex }\nbackends:\n  codex:\n    model_tiers:\n      fast: gpt-mini\n`,
      'work/pipeline.yml': P(`name: drop\nmodel: claude-opus-4-8\njobs:\n  a:\n    steps:\n      - id: one\n        prompt: Раз\n      - id: two\n        prompt: Два\n        model_tier: fast\n      - id: three\n        prompt: Три\n        model: неизвестная\n      - id: four\n        prompt: Четыре\n        agent: claude\n`),
    },
  })),
  {
    name: 'профиль по умолчанию и effort из настроек',
    files: {
      'home/.burnex/config.yml': `defaults: { agent: claude, model: opus, effort: high }\npipeline_agents:\n  p: { model_tier: fast, effort: low }\n`,
      'work/pipeline.yml': P(`name: p\njobs:\n  a:\n    steps:\n      - id: one\n        prompt: Раз\n      - id: two\n        prompt: Два\n        agent: default\n`),
    },
  },
  {
    name: 'профиль с контекстом на шаге',
    files: {
      'work/.burnex/config.yml': `agents:\n  doc: { backend: claude, model: opus, context: [notes.md, { text: Памятка }, { path: more/*.md, mode: inline }] }\n`,
      'work/.burnex/notes.md': 'заметки\n',
      'work/.burnex/more/a.md': 'a\n',
      'work/.burnex/more/b.md': 'b\n',
      'work/pipeline.yml': P(`name: ctx\njobs:\n  a:\n    steps:\n      - id: one\n        prompt: Раз\n        agent: doc\n`),
    },
  },
  {
    name: 'запись выбора называет неизвестного агента',
    files: { 'work/.burnex/config.yml': `step_agents:\n  bad:\n    a:\n      one: { agent: nobody }\n`, 'work/pipeline.yml': P(`name: bad\n${RUN}`) },
  },
  {
    name: 'профиль называет неизвестный бэкенд',
    files: { 'work/.burnex/config.yml': `agents:\n  odd: { backend: nowhere }\n`, 'work/pipeline.yml': P(`name: odd\njobs:\n  a:\n    steps:\n      - id: s\n        prompt: Раз\n        agent: odd\n`) },
  },
  {
    name: 'работа из файла с параметрами и переопределениями',
    inputs: { area: 'ui' },
    files: {
      'work/pipeline.yml': P(`name: uses
inputs:
  area: { type: string }
jobs:
  impl-ui:
    uses: ./jobs/impl.yml
    lane: ui
    with: { area: "\${inputs.area}", count: 2 }
    agent: claude
    model: opus
    effort: low
    description: Реализация \${job.lane}
    session: per_step
    env: { EXTRA: "\${inputs.area}" }
    context: [extra.md]
    context_upstream: none
    budget: { tokens: 1M }
    skip_exit_code: 9
    shell: [zsh, -c]
    workspace: { mode: copy }
  plain:
    uses: jobs/impl.yml
    needs: [impl-ui]
    with: { area: api }
`),
      'work/jobs/impl.yml': `version: 1
kind: job
params:
  area: { type: string, required: true }
  count: { type: int, default: 1 }
description: Работа над \${params.area}
env: { AREA: "\${params.area}", N: "\${params.count}" }
steps:
  - id: do
    prompt: file:../prompts/do.md
  - id: run
    run: make \${params.area} \${job.lane}
  - id: sc
    script: ./tool.sh
    args: ["\${params.area}"]
    input: { n: "\${params.count}", later: "\${jobs.x.outputs.v}", list: ["\${params.area}"] }
`,
      'work/jobs/tool.sh': '#!/bin/sh\necho ok\n',
      'work/prompts/do.md': 'Сделай ${params.area} в ${project.check}\n',
      'work/.burnex/config.yml': `project:\n  check: npm test\n`,
    },
  },
  { name: 'работа без lane ссылается на job.lane', files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    steps:\n      - id: s\n        run: echo \${job.lane}\n`) } },
  { name: 'файл работы просит inputs', files: { 'work/pipeline.yml': P(`inputs:\n  a: { type: string, default: x }\njobs:\n  a:\n    uses: ./j.yml\n`), 'work/j.yml': `version: 1\nkind: job\nsteps:\n  - id: s\n    run: echo \${inputs.a}\n` } },
  { name: 'файл работы с ключом связывания', files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    uses: ./j.yml\n`), 'work/j.yml': `version: 1\nkind: job\nneeds: [b]\nsteps:\n  - id: s\n    run: x\n` } },
  { name: 'файл работы с неизвестным видом шага', files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    uses: ./j.yml\n`), 'work/j.yml': `version: 1\nkind: job\nsteps:\n  - id: s\n    teleport: x\n` } },
  { name: 'неизвестный project в подстановке', files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    steps:\n      - id: s\n        run: \${project.check}\n`) } },
  { name: 'незнакомое имя project', files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    steps:\n      - id: s\n        run: \${project.nope}\n`) } },
  {
    name: 'значения project из пайплайна и настроек',
    files: {
      'work/.burnex/config.yml': `project:\n  check: npm test\n  tools: [node, git]\n  spec: { dir: openspec }\n`,
      'work/pipeline.yml': P(`project:\n  spec: { tool: openspec }\n  knowledge: { dir: kb, index_max_tokens: 3k, stale_after: 2d }\njobs:\n  a:\n    steps:\n      - id: s\n        run: \${project.check} && \${project.spec.tool} \${project.spec.dir} \${project.knowledge.dir}\n        context: ["\${project.tools}"]\n`),
    },
  },
  { name: 'источник знания cmd без команды', files: { 'work/pipeline.yml': P(`project:\n  knowledge: { provider: cmd }\n${RUN}`) } },
  {
    name: 'скрипты: слои, раннеры, отказы поиска',
    files: {
      'work/.burnex/scripts/proj.sh': 'echo proj\n',
      'work/.burnex/scripts/tool.py': 'print(1)\n',
      'work/.burnex/scripts/noext': '#!/usr/bin/env -S python3 -u\nprint(1)\n',
      'work/.burnex/scripts/bash-only': '#!/bin/bash\necho\n',
      'work/.burnex/scripts/plain': 'echo\n',
      'work/.burnex/scripts/wrapped.mjs': 'export default 1\n',
      'home/.burnex/scripts/homey.sh': 'echo home\n',
      'work/local/run.sh': 'echo local\n',
      'work/pipeline.yml': P(`jobs:
  a:
    output: {}
    steps:
      - id: proj
        script: proj.sh
        args: [a, b]
      - id: py
        script: tool.py
        output_schema: ./o.json
        expect:
          - script: proj.sh
          - script: missing.sh
      - id: shebang
        script: noext
      - id: undetermined
        script: bash-only
      - id: declared
        script: plain
        runner: sh
      - id: unknown-runner
        script: plain
        runner: ruby
      - id: wrapped
        script: wrapped.mjs
      - id: home
        script: homey.sh
      - id: explicit
        script: ./local/run.sh
      - id: explicit-missing
        script: ./local/none.sh
      - id: missing
        script: nowhere.sh
`),
    },
  },
  { name: 'путь скрипта с отложенной ссылкой', files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    steps:\n      - id: s\n        script: \${env.TOOL}\n`) } },
  {
    name: 'пакеты: скрипт из пакета, спор, сломанный пакет',
    files: {
      'work/.burnex/packages/alpha/package.yml': `version: 1\nkind: package\nname: alpha\ndescription: Альфа\npackage_version: 1.0.0\nneeds: { backends: [claude] }\n`,
      'work/.burnex/packages/alpha/scripts/shared.sh': 'echo a\n',
      'work/.burnex/packages/alpha/scripts/only-a.sh': 'echo a\n',
      'work/.burnex/packages/alpha/steps/pk/step.yml': STEP_MANIFEST('pk'),
      'work/.burnex/packages/alpha/steps/pk/main.sh': 'echo pk\n',
      'work/.burnex/packages/beta/package.yml': `version: 2\nkind: package\nname: beta\ndescription: Бета\npackage_version: 0.2.0-rc.1+b5\nrequires: { packages: { alpha: "^1" } }\n`,
      'work/.burnex/packages/beta/scripts/shared.sh': 'echo b\n',
      'work/.burnex/packages/broken/package.yml': `version: 1\nkind: package\nname: other\ndescription: Чужое имя\npackage_version: 1.0.0\n`,
      'work/.burnex/packages/badver/package.yml': `version: 1\nkind: package\nname: badver\ndescription: Версия\npackage_version: one\n`,
      'work/.burnex/packages/nomanifest/readme.md': 'пусто\n',
      'home/.burnex/packages/alpha/package.yml': `version: 1\nkind: package\nname: alpha\ndescription: Перекрыт\npackage_version: 1.0.0\n`,
      'home/.burnex/packages/gamma/package.yml': `version: 1\nkind: package\nname: gamma\ndescription: Гамма\npackage_version: 1.0.0\n`,
      'home/.burnex/packages/gamma/scripts/from-home.sh': 'echo g\n',
      'work/pipeline.yml': P(`jobs:\n  a:\n    steps:\n      - id: only\n        script: only-a.sh\n      - id: conflict\n        script: shared.sh\n      - id: home\n        script: from-home.sh\n      - id: miss\n        script: nope.sh\n      - id: step\n        uses: pk\n      - id: nostep\n        uses: absent\n`),
    },
  },
  {
    name: 'шаги uses: манифест, параметры, отказы',
    inputs: { n: 5 },
    files: {
      'work/.burnex/steps/ok/step.yml': STEP_MANIFEST('ok', `output_schema: out.json\nrunner: sh\nparams:\n  type: object\n  properties:\n    path: { type: string }\n    depth: { type: integer, default: 2, minimum: 1 }\n    mode: { type: string, enum: [fast, slow], default: fast }\n    tags: { type: array, items: { type: string }, minItems: 1 }\n  required: [path]\n  additionalProperties: false\n`),
      'work/.burnex/steps/ok/main.sh': 'echo ok\n',
      'work/.burnex/steps/noparams/step.yml': STEP_MANIFEST('noparams', `output_schema: burnex:judge-verdict\n`),
      'work/.burnex/steps/noparams/main.sh': 'echo\n',
      'work/.burnex/steps/renamed/step.yml': STEP_MANIFEST('other'),
      'work/.burnex/steps/nofile/step.yml': STEP_MANIFEST('nofile'),
      'work/.burnex/steps/escape/step.yml': `version: 1\nkind: step\nname: escape\ndescription: Наружу\nfile: ../ok/main.sh\n`,
      'work/.burnex/steps/badschema/step.yml': STEP_MANIFEST('badschema', `output_schema: ../x.json\n`),
      'work/.burnex/steps/badschema/main.sh': 'echo\n',
      'work/.burnex/steps/secret/step.yml': STEP_MANIFEST('secret', `secrets: [a]\n`),
      'work/.burnex/steps/extra/step.yml': STEP_MANIFEST('extra', `surprise: 1\n`),
      'work/.burnex/steps/flat/step.yml': STEP_MANIFEST('flat', `params: { type: string }\n`),
      'work/.burnex/steps/norunner/step.yml': `version: 1\nkind: step\nname: norunner\ndescription: Без раннера\nfile: main\n`,
      'work/.burnex/steps/norunner/main': 'echo\n',
      'work/.burnex/steps/badrunner/step.yml': STEP_MANIFEST('badrunner', `runner: ruby\n`),
      'work/.burnex/steps/badrunner/main.sh': 'echo\n',
      'work/pipeline.yml': P(`inputs:
  n: { type: int }
jobs:
  a:
    steps:
      - id: ok
        uses: ok
        with: { path: src, depth: "\${inputs.n}", tags: [a] }
        on_fail: { analyze: agent, prompt: Почини }
        skip_exit_code: 4
      - id: defaults
        uses: ok
        with: { path: src }
      - id: deferred
        uses: ok
        with: { path: "\${jobs.b.outputs.dir}", depth: "\${env.DEPTH}" }
      - id: missing-required
        uses: ok
        with: { depth: 3 }
      - id: undeclared
        uses: ok
        with: { path: a, colour: red }
      - id: wrong-type
        uses: ok
        with: { path: 5, depth: 0, mode: turbo, tags: [] }
      - id: noparams
        uses: noparams
      - id: noparams-given
        uses: noparams
        with: { a: 1 }
      - id: builtin
        uses: changed-files
      - id: renamed
        uses: renamed
      - id: nofile
        uses: nofile
      - id: escape
        uses: escape
      - id: badschema
        uses: badschema
      - id: secret
        uses: secret
      - id: extra
        uses: extra
      - id: flat
        uses: flat
      - id: norunner
        uses: norunner
      - id: badrunner
        uses: badrunner
      - id: absent
        uses: absent
`),
    },
  },
  {
    name: 'ревью: стратегия проекта, профили, файл фокуса, имплементатор',
    files: {
      'home/.burnex/config.yml': `${CODEX}step_agents:\n  rv:\n    work:\n      rv: { model: opus }\n      rv/logic: { effort: high }\n      rv/defender: { model: haiku }\n      rv/ghost: { model: x }\n      impl/x: { model: y }\n`,
      'work/.burnex/review-strategies/team.yml': `version: 1\nkind: review-strategy\nname: team\ndescription: Команда\nmode: defend\ndefend: { rounds: 3 }\nprofiles:\n  deep: { backend: claude, model: opus, effort: high, context: [guide.md] }\nreviewers:\n  - id: logic\n    agent: deep\n    focus: file:focus/logic.md\n  - id: style\n    agent: codex\n    model_tier: fast\n    focus: Стиль\naggregator: { agent: claude, prompt: Сведи }\ndefender: { prompt: file:focus/defend.md }\n`,
      'work/.burnex/review-strategies/guide.md': 'гайд\n',
      'work/.burnex/review-strategies/focus/logic.md': 'логика\n',
      'work/.burnex/review-strategies/focus/defend.md': 'защита\n',
      'work/out.schema.json': SCHEMA,
      'work/pipeline.yml': REVIEW_JOB('team', `        implementer: impl\n        permissions: { mode: plan }\n`),
    },
  },
  { name: 'ревью: стратегия по пути, режим independent', files: { 'work/strategies/solo.yml': REVIEW_STRATEGY('другое-имя'.replace(/[^a-z]/g, '') || 'solo'), 'work/out.schema.json': SCHEMA, 'work/pipeline.yml': REVIEW_JOB('./strategies/solo.yml') } },
  { name: 'ревью: стратегия из домашнего слоя', files: { 'home/.burnex/review-strategies/homey.yml': REVIEW_STRATEGY('homey'), 'work/out.schema.json': SCHEMA, 'work/pipeline.yml': REVIEW_JOB('homey') } },
  { name: 'ревью: стратегия не найдена', files: { 'work/out.schema.json': SCHEMA, 'work/pipeline.yml': REVIEW_JOB('nowhere') } },
  { name: 'ревью: стратегия по пути не найдена', files: { 'work/out.schema.json': SCHEMA, 'work/pipeline.yml': REVIEW_JOB('./none.yml') } },
  { name: 'ревью: имя стратегии расходится с файлом', files: { 'work/.burnex/review-strategies/team.yml': REVIEW_STRATEGY('other'), 'work/out.schema.json': SCHEMA, 'work/pipeline.yml': REVIEW_JOB('team') } },
  ...Object.entries({
    'режим discussion': REVIEW_STRATEGY('team', 'mode: discussion\n'),
    'блок defend без режима': REVIEW_STRATEGY('team', 'defend: { rounds: 2 }\n'),
    'защитник без режима': REVIEW_STRATEGY('team', 'defender: { agent: claude }\n'),
    'rounds вне диапазона': REVIEW_STRATEGY('team', 'mode: defend\ndefend: { rounds: 9 }\n'),
    'rounds дробное': REVIEW_STRATEGY('team', 'mode: defend\ndefend: { rounds: 1.5 }\n'),
    'rounds строкой': REVIEW_STRATEGY('team', 'mode: defend\ndefend: { rounds: много }\n'),
    'лишний ключ': REVIEW_STRATEGY('team', 'surprise: 1\n'),
    'нет ревьюеров': `version: 1\nkind: review-strategy\nname: team\nreviewers: []\n`,
    'повтор id': `version: 1\nkind: review-strategy\nname: team\nreviewers:\n  - id: a\n  - id: a\n`,
    'id агрегатора': `version: 1\nkind: review-strategy\nname: team\nreviewers:\n  - id: aggregator\n`,
    'id защитника': `version: 1\nkind: review-strategy\nname: team\nreviewers:\n  - id: defender\n  - id: defender\n`,
    'плохой id': `version: 1\nkind: review-strategy\nname: team\nreviewers:\n  - id: Bad\n`,
    'model и model_tier': `version: 1\nkind: review-strategy\nname: team\nreviewers:\n  - id: a\n    model: x\n    model_tier: fast\n`,
    'model и model_tier у агрегатора': REVIEW_STRATEGY('team', 'aggregator: { model: x, model_tier: fast }\n'),
    'имя профиля — имя бэкенда': REVIEW_STRATEGY('team', 'profiles:\n  claude: { backend: claude }\n'),
    'имя профиля default': REVIEW_STRATEGY('team', 'profiles:\n  default: { backend: claude }\n'),
    'нет файла фокуса': `version: 1\nkind: review-strategy\nname: team\nreviewers:\n  - id: a\n    focus: file:none.md\n`,
    'не YAML-объект': `- a\n- b\n`,
    'не тот kind': `version: 1\nkind: discussion-strategy\nname: team\nreviewers:\n  - id: a\n`,
  }).map(([what, text]) => ({ name: `ревью: негодная стратегия — ${what}`, files: { 'work/.burnex/review-strategies/team.yml': text, 'work/out.schema.json': SCHEMA, 'work/pipeline.yml': REVIEW_JOB('team') } })),
  ...Object.entries({
    'такого шага нет': 'ghost',
    'шаг другой работы без зависимости': 'other.do',
    'не агентский шаг': 'other.cmd',
    'объявлен позже': 'late',
  }).map(([what, ref]) => ({
    name: `ревью: имплементатор — ${what}`,
    files: {
      'work/.burnex/review-strategies/team.yml': REVIEW_STRATEGY('team'),
      'work/out.schema.json': SCHEMA,
      'work/pipeline.yml': REVIEW_JOB('team', `        implementer: ${ref}\n      - id: late\n        prompt: Позже\n  other:\n    steps:\n      - id: do\n        prompt: Делай\n      - id: cmd\n        run: make\n`),
    },
  })),
  {
    name: 'ревью: имплементатор в работе выше по графу',
    files: {
      'work/.burnex/review-strategies/team.yml': REVIEW_STRATEGY('team'),
      'work/out.schema.json': SCHEMA,
      'work/pipeline.yml': P(`name: rv\njobs:\n  build:\n    steps:\n      - id: do\n        prompt: Делай\n  mid:\n    needs: [build]\n    steps:\n      - id: x\n        run: make\n  work:\n    needs: [mid]\n    steps:\n      - id: rv\n        review: team\n        prompt: Проверь\n        output_schema: ./out.schema.json\n        implementer: build.do\n`),
    },
  },
  {
    name: 'обсуждение: стратегия и участники',
    files: {
      'home/.burnex/config.yml': `${CODEX}step_agents:\n  ds:\n    talk:\n      d: { effort: high }\n      d/author: { model: opus }\n      d/a: { agent: codex }\n      d/nobody: { model: z }\n`,
      'work/.burnex/discussion-strategies/panel.yml': `version: 1\nkind: discussion-strategy\nname: panel\nrounds: 2\nprofiles:\n  wise: { backend: claude, model: opus }\nparticipants:\n  - id: a\n    agent: wise\n    focus: Риски\n  - id: b\n    model: haiku\nauthor: { agent: claude, prompt: Автор }\naggregator: { prompt: file:agg.md }\n`,
      'work/.burnex/discussion-strategies/agg.md': 'сведи\n',
      'work/out.schema.json': SCHEMA,
      'work/pipeline.yml': P(`name: ds\njobs:\n  talk:\n    steps:\n      - id: d\n        discuss: panel\n        prompt: Обсудите\n        output_schema: ./out.schema.json\n`),
    },
  },
  { name: 'обсуждение: стратегия не найдена', files: { 'work/out.schema.json': SCHEMA, 'work/pipeline.yml': P(`jobs:\n  talk:\n    steps:\n      - id: d\n        discuss: panel\n        prompt: Обсудите\n        output_schema: ./out.schema.json\n`) } },
  ...Object.entries({
    'нет участников': `version: 1\nkind: discussion-strategy\nname: panel\nparticipants: []\n`,
    'id автора': `version: 1\nkind: discussion-strategy\nname: panel\nparticipants:\n  - id: author\n`,
    'повтор id': `version: 1\nkind: discussion-strategy\nname: panel\nparticipants:\n  - id: a\n  - id: a\n`,
    'rounds вне диапазона': `version: 1\nkind: discussion-strategy\nname: panel\nrounds: 0\nparticipants:\n  - id: a\n`,
  }).map(([what, text]) => ({
    name: `обсуждение: негодная стратегия — ${what}`,
    files: { 'work/.burnex/discussion-strategies/panel.yml': text, 'work/out.schema.json': SCHEMA, 'work/pipeline.yml': P(`jobs:\n  talk:\n    steps:\n      - id: d\n        discuss: panel\n        prompt: Обсудите\n        output_schema: ./out.schema.json\n`) },
  })),
  ...Object.entries({
    'схема объявляет поле движка': JSON.stringify({ type: 'object', properties: { agreed: { type: 'boolean' } } }),
    'корень схемы не объект': JSON.stringify({ type: 'array' }),
    'схема не JSON-объект': '[1]',
  }).map(([what, schema]) => ({
    name: `обсуждение: ${what}`,
    files: { 'work/out.schema.json': schema, 'work/pipeline.yml': P(`jobs:\n  talk:\n    steps:\n      - id: d\n        discuss: panel\n        prompt: Обсудите\n        output_schema: ./out.schema.json\n`) },
  })),
  {
    name: 'шаг decision',
    inputs: { q: 'Выпускать?' },
    files: { 'work/pipeline.yml': P(`inputs:\n  q: { type: string }\njobs:\n  a:\n    steps:\n      - id: ask\n        decision:\n          prompt: \${inputs.q}\n          outcomes: { yes: continue, no: { effect: reject, label: Нет }, again: restart }\n          deadline: 4h\n          on_expire: no\n      - id: later\n        decision:\n          prompt: \${jobs.a.outputs.q}\n          outcomes: { ok: continue }\n`) },
  },
  ...Object.entries({
    'нет outcomes': `prompt: Вопрос\n`,
    'негодный эффект': `prompt: Вопрос\n          outcomes: { yes: maybe }\n`,
    'лишнее поле': `prompt: Вопрос\n          outcomes: { yes: continue }\n          colour: red\n`,
    'prompt числом': `prompt: 5\n          outcomes: { yes: { effect: continue, extra: 1 } }\n`,
  }).map(([what, body]) => ({ name: `шаг decision: ${what}`, files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    steps:\n      - id: ask\n        decision:\n          ${body}`) } })),
  {
    name: 'деревья рабочего каталога',
    files: { 'work/pipeline.yml': P(`workspace: { mode: worktree, scope: run, trees: [main, docs], path: wt }\njobs:\n  a:\n    steps: [{ id: s, run: x }]\n  b:\n    workspace: { tree: docs }\n    steps: [{ id: s, run: x }]\n  c:\n    workspace: { tree: own, inherit: a }\n    steps: [{ id: s, run: x }]\n  d:\n    workspace: { mode: copy, path: elsewhere }\n    steps: [{ id: s, run: x }]\n  e:\n    workspace: { mode: cwd }\n    steps: [{ id: s, run: x }]\n`) },
  },
  { name: 'деревья: scope job', files: { 'work/pipeline.yml': P(`workspace: { mode: copy, scope: job }\njobs:\n  a:\n    steps: [{ id: s, run: x }]\n`) } },
  { name: 'режим cwd по умолчанию', files: { 'work/.burnex/config.yml': `defaults:\n  workspace: { mode: cwd }\n`, 'work/pipeline.yml': P(`jobs:\n  a:\n    steps: [{ id: s, run: x }]\n  b:\n    workspace: { mode: worktree }\n    steps: [{ id: s, run: x }]\n`) } },
  {
    name: 'публикация и живые файлы',
    files: { 'work/pipeline.yml': P(`workspace:\n  mode: worktree\n  source: commit\n  preserve_local_changes: true\n  live_files:\n    - { path: ./backlog.md, writeback: always, commit_on_success: true }\n    - { path: docs//notes.md, writeback: always, commit_on_success: false }\n${RUN}`) },
  },
  ...Object.entries({
    'trees при cwd': `workspace: { mode: cwd, trees: [a] }\n${RUN}`,
    'scope при cwd': `workspace: { mode: cwd, scope: run }\n${RUN}`,
    'trees при scope job': `workspace: { mode: worktree, scope: job, trees: [a] }\n${RUN}`,
    'дерево own в списке': `workspace: { mode: worktree, trees: [main, own] }\n${RUN}`,
    'дерево дважды': `workspace: { mode: worktree, trees: [a, a] }\n${RUN}`,
    'tree при cwd': `workspace: { mode: cwd }\njobs:\n  a:\n    workspace: { tree: main }\n    steps: [{ id: s, run: x }]\n`,
    'tree при смене режима': `workspace: { mode: worktree }\njobs:\n  a:\n    workspace: { mode: copy, tree: main }\n    steps: [{ id: s, run: x }]\n`,
    'tree при scope job': `workspace: { mode: worktree, scope: job }\njobs:\n  a:\n    workspace: { tree: main }\n    steps: [{ id: s, run: x }]\n`,
    'необъявленное дерево': `workspace: { mode: worktree, trees: [main] }\njobs:\n  a:\n    workspace: { tree: docs }\n    steps: [{ id: s, run: x }]\n`,
    'живой файл вне проекта': `workspace: { mode: worktree, live_files: [{ path: ../x, writeback: always, commit_on_success: true }] }\n${RUN}`,
    'живой файл дважды': `workspace: { mode: worktree, preserve_local_changes: true, live_files: [{ path: a.md, writeback: always, commit_on_success: true }, { path: ./a.md, writeback: always, commit_on_success: true }] }\n${RUN}`,
    'живые файлы без сохранения правок': `workspace: { mode: worktree, live_files: [{ path: a.md, writeback: always, commit_on_success: true }] }\n${RUN}`,
    'source commit без worktree': `workspace: { mode: copy, source: commit }\n${RUN}`,
    'работа меняет режим при source commit': `workspace: { mode: worktree, source: commit }\njobs:\n  a:\n    workspace: { mode: copy }\n    steps: [{ id: s, run: x }]\n`,
    'until без max_iterations': `jobs:\n  a:\n    until: { check: [{ cmd: x }] }\n    steps: [{ id: s, run: x }]\n`,
    'until с пустым check': `jobs:\n  a:\n    until: { max_iterations: 2, check: [] }\n    steps: [{ id: s, run: x }]\n`,
    'attempts шага выше потолка': `jobs:\n  a:\n    steps: [{ id: s, run: x, attempts: { max: 99 } }]\n`,
    'attempts работы выше потолка': `jobs:\n  a:\n    attempts: { max: 99 }\n    steps: [{ id: s, run: x }]\n`,
    'числовое поле с отложенной ссылкой': `jobs:\n  a:\n    steps: [{ id: s, run: x, attempts: { max: "\${run.id}" } }]\n`,
    'число из входа не годится': `inputs:\n  n: { type: string, default: много }\nconcurrency: \${inputs.n}\n${RUN}`,
    'skip_exit_code вне диапазона': `jobs:\n  a:\n    steps: [{ id: s, run: x, skip_exit_code: 0 }]\n`,
    'skip_exit_code пайплайна вне диапазона': `skip_exit_code: 300\n${RUN}`,
    'knowledge_valid false': `jobs:\n  a:\n    steps: [{ id: s, run: x, expect: [{ knowledge_valid: false }] }]\n`,
    'knowledge со scope и id': `jobs:\n  a:\n    steps: [{ id: s, run: x, context: [{ knowledge: { scope: a, id: b } }] }]\n`,
    'knowledge без scope и id': `context: [{ knowledge: { budget: 1k } }]\n${RUN}`,
    'output без способных шагов': `jobs:\n  a:\n    output: {}\n    steps: [{ id: s, run: x }]\n`,
    'негодное имя данных': `jobs:\n  a:\n    data: [a.b]\n    steps: [{ id: s, run: x }]\n`,
    'негодное имя выхода': `jobs:\n  a:\n    outputs: [1x]\n    steps: [{ id: s, run: x }]\n`,
    'необъявленный секрет': `secrets:\n  a: { provider: env, name: A }\njobs:\n  a:\n    steps: [{ id: s, run: x, secrets: [b] }]\n`,
    'секрет без объявлений': `jobs:\n  a:\n    steps: [{ id: s, run: x, secrets: [b] }]\n`,
    'цикл без max_iterations': `loops:\n  l: { jobs: [build] }\n${RUN}`,
    'цикл выше потолка': `loops:\n  l: { jobs: [build], max_iterations: 999 }\n${RUN}`,
    'неизвестный вид шага': `jobs:\n  a:\n    steps: [{ id: s, teleport: now, warp: 1 }]\n`,
    'шаг без вида': `jobs:\n  a:\n    steps: [{ id: s, env: { A: b } }]\n`,
    'схема поставки не существует': `jobs:\n  a:\n    steps: [{ id: s, run: x, output_schema: burnex:no-such }]\n`,
    'имя схемы поставки не слаг': `jobs:\n  a:\n    steps: [{ id: s, run: x, expect: [{ schema: "burnex:../x" }] }]\n`,
    'нет файла промпта': `jobs:\n  a:\n    steps: [{ id: s, prompt: "file:none.md" }]\n`,
    'негодный уровень после подстановки': `inputs:\n  t: { type: string, default: "Не Уровень" }\njobs:\n  a:\n    steps: [{ id: s, prompt: x, model_tier: "\${inputs.t}" }]\n`,
    'необъявленный вход': `jobs:\n  a:\n    steps: [{ id: s, run: "\${inputs.x}" }]\n`,
  }).map(([what, body]) => ({ name: `отказ: ${what}`, files: { 'work/pipeline.yml': P(body) } })),
  { name: 'отказ: нет файла пайплайна', files: {} },
  { name: 'отказ: нет файла работы', files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    uses: ./none.yml\n`) } },
  { name: 'отказ: лишний параметр with', files: { 'work/pipeline.yml': P(`jobs:\n  a:\n    uses: ./j.yml\n    with: { x: 1 }\n`), 'work/j.yml': `version: 1\nkind: job\nsteps:\n  - id: s\n    run: x\n` } },
];


/**
 * Замок раскрытого пайплайна: текст YAML и, по работам, текст, от которого
 * берётся хеш определения работы. Сам хеш зависит от места на диске, поэтому
 * сверяется текст; здесь же проверено, что он даёт тот самый хеш.
 */
function lockOf(pipeline) {
  const { jobs: _jobs, loops: _loops, ...plainPipeline } = pipelineToPlain(pipeline);
  const { scope: _scope, trees: _trees, ...workspace } = plainPipeline.workspace;
  const shared = { ...plainPipeline, workspace };
  const materials = {};
  for (const job of pipeline.jobs) {
    const { tree: _tree, ...jobWorkspace } = job.workspace;
    const loop = pipeline.loops.find((candidate) => candidate.jobs.includes(job.id));
    const forHash = { ...jobToPlain(job), workspace: jobWorkspace, steps: jobToPlain({ ...job, steps: job.steps.map(forStepHash) }).steps };
    const material = JSON.stringify(normalizePackagePaths({ shared, job: forHash, ...(loop === undefined ? {} : { loop: pipelineToPlain(pipeline).loops.find((entry) => entry.id === loop.id) }) }, portableForm()));
    const hash = createHash('sha256').update(material).digest('hex').slice(0, 16);
    if (hash !== jobLockHash(pipeline, job)) throw new Error(`хеш работы ${job.id} считается иначе, чем в генераторе векторов`);
    materials[job.id] = material;
  }
  const yaml = serializeLock(pipeline);
  if (createHash('sha256').update(yaml).digest('hex').slice(0, 16) !== pipelineLockHash(pipeline)) throw new Error('хеш пайплайна считается иначе, чем в генераторе векторов');
  // Отпечаток контекста профиля берётся от абсолютных путей и зависит от места на диске.
  const steady = (text) => text.replace(/(profile_context_fingerprint"?: ?"?sha256:)[0-9a-f]{64}/g, '$1<отпечаток>');
  const dir = mkdtempSync(join(tmpdir(), 'burnex-lock-'));
  let read;
  try {
    writeFileSync(join(dir, 'pipeline.lock.yml'), yaml);
    read = readLock(join(dir, 'pipeline.lock.yml'));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  return { yaml: steady(yaml), read, materials: Object.fromEntries(Object.entries(materials).map(([job, material]) => [job, steady(material)])) };
}

/** Раскрыть проект случая настоящим движком; пути в ответе обезличены. */
async function expandVector(entry) {
  const root = mkdtempSync(join(tmpdir(), 'burnex-expand-'));
  const home = join(root, 'home');
  const work = join(root, 'work');
  const engine = fileURLToPath(REPO).replace(/\/$/, '');
  mkdirSync(home, { recursive: true });
  mkdirSync(work, { recursive: true });
  for (const [path, text] of Object.entries(entry.files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  }
  const mask = (value) =>
    JSON.parse(
      JSON.stringify(value ?? null, (key, inner) => (key === 'profileContextFingerprint' ? '<отпечаток>' : inner))
        .replaceAll(root, '<root>')
        .replaceAll(engine, '<engine>'),
    );
  let lock;
  let lint;
  try {
    const expected = await outcomeAsync(async () => {
      const { resolved, registry } = await resolveWithPlugins({ cwd: work, home }, {});
      const expanded = expandPipeline({
        pipelinePath: join(work, 'pipeline.yml'),
        config: resolved.config,
        registry,
        inputs: entry.inputs ?? {},
        scriptRoots: { project: work, home, builtin: join(engine, 'src', 'builtin', 'scripts') },
      });
      lock = lockOf(expanded.pipeline);
      lint = lintPipeline(expanded, { config: resolved.config, cwd: work, registry });
      return plain(expanded);
    });
    return { ...entry, expected: mask(expected), ...(lock === undefined ? {} : { lock: mask(lock), lint: mask(lint) }) };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}


// Настоящие пайплайны репозитория: поставляемый, свои и примеры. Каждый
// раскрывается из своего места с входами для показа; дом пользователя пуст.
const repoPipelines = [
  '.burnex/pipelines/self-improve-memory.yml',
  '.burnex/pipelines/self-improve.yml',
  'examples/acceptance/burnex.yml',
  'examples/codex/burnex.yml',
  'examples/copilot/burnex.yml',
  'examples/decision/burnex.yml',
  'examples/discuss/burnex.yml',
  'examples/home/burnex.en.yml',
  'examples/home/burnex.yml',
  'examples/minimal/burnex.yml',
  'examples/packages/hello/pipelines/greet.yml',
  'examples/review/burnex-defend.yml',
  'examples/review/burnex.yml',
  'examples/target-state/openspec-change.yml',
  'src/builtin/pipelines/migrate-widgets.yml',
];

async function repoVector(path) {
  const engine = fileURLToPath(REPO).replace(/\/$/, '');
  const home = mkdtempSync(join(tmpdir(), 'burnex-home-'));
  const pipelinePath = join(engine, path);
  const cwd = findProjectRoot(dirname(pipelinePath));
  const inputs = displayInputs(pipelinePath);
  // В связанном рабочем дереве корнем проекта считается главный репозиторий: для сверки это то же место.
  const main = findProjectRoot(engine);
  const mask = (value) =>
    JSON.parse(
      JSON.stringify(value ?? null, (key, inner) => (key === 'profileContextFingerprint' ? '<отпечаток>' : inner))
        .replaceAll(home, '<home>')
        .replaceAll(engine, '<engine>')
        .replaceAll(main, '<engine>'),
    );
  let lock;
  let lint;
  try {
    const expected = await outcomeAsync(async () => {
      const { resolved, registry } = await resolveWithPlugins({ cwd, home }, {});
      const expanded = expandPipeline({ pipelinePath, config: resolved.config, registry, inputs, scriptRoots: { project: cwd, home, builtin: join(engine, 'src', 'builtin', 'scripts') } });
      lock = lockOf(expanded.pipeline);
      lint = lintPipeline(expanded, { config: resolved.config, cwd, registry });
      return plain(expanded);
    });
    return { path, cwd: mask(cwd), inputs, expected: mask(expected), lock: mask(lock), lint: mask(lint) };
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
}

const toScope = (scope) => ({ ...scope, deferred: new Set(scope.deferred) });
const mapEntries = (result) => ({ value: result.value, substitutions: [...result.substitutions.entries()] });

const files = {
  'expand.json': await Promise.all(expandCases.map(expandVector)),
  'expand-repo.json': await Promise.all(repoPipelines.map(repoVector)),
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
  'cron-next.json': cronNextCases.map(([source, timezone, after]) => {
    const parsed = parseCron(source);
    const found = nextOccurrence(parsed.mask, timezone, Date.parse(after));
    return { source, timezone, after, expected: found.ok ? { at: new Date(found.at).toISOString() } : { error: found.reason } };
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

// Слова отказа `JSON.parse`: их несёт диагностика команд.
files['json-errors.json'] = ['','  ','{','[','{"a"','{"a":','{"a":1','{"a":1,','{"a":1,}','{a:1}','{,}','[1,]','[1 2]','[1 "a"]','tru','trux','nul','NaN','undefined','Infinity','"abc','"a\\x"','"a\\u12g4"','"a\\u12','"a\nb"','-','-a','01','1.','1.a','1e','1e+','1 2','{} x','{"a":1}\n\n}','{\n "a": 1\n "b": 2}','{"a" 1}','abcdefghijklmnopqrstuvwxyz','[1,2,3,4,5,6,7,8,9,10,x,11,12,13,14]','[1,2,3,4,5,6,7,8,9,10,11,12,x]','{"x": привет всем людям на свете}','<html><body></body></html>','[1,2,3,4,x','{"a":1,2}','{"a":1,b:2}','{1:2}','\r\n\r\nx','{"a":tru}','[01]','[-]','"\\','[1,"a" 5]','[x12345678901234567]','[x1234567890123456789]','😀','["a", 😀😀]','{"a":"b",\n"c":}','[nulx]','-"a"','{"a":5"b"}','not json','{broken','[fals','{"a": "unterminated','[,1]','["a":1]'].map((text) => {
  try {
    JSON.parse(text);
    return { text, error: null };
  } catch (error) {
    return { text, error: error.message.toWellFormed() };
  }
});

// Схемы и встроенные умолчания нужны Rust во время работы, а не только в тестах:
// они лежат рядом с кодом и вшиваются в исполняемый файл.
for (const [name, schema] of Object.entries(documentSchemas)) {
  files[`../crates/burnex-document/schemas/${name}.schema.json`] = rustSchema(schema);
}
// Документы рядом с пайплайном: манифесты шага и пакета, стратегии. Их проверки кодом
// (повторы, занятые имена, блоки режима) Rust несёт сам.
for (const [name, schema] of Object.entries({
  'step-manifest': StepManifestSchema,
  'package-manifest': PackageManifestSchema,
  'review-strategy': ReviewStrategySchema,
  'discussion-strategy': DiscussionStrategySchema,
})) {
  files[`../crates/burnex-document/schemas/${name}.schema.json`] = rustSchema(schema, true);
}
// Документы журнала: отказ чтения называет то же место и теми же словами.
for (const [name, schema] of Object.entries({ 'run-manifest': RunManifestSchema, 'run-status': RunStatusSchema })) {
  files[`../crates/burnex-document/schemas/${name}.schema.json`] = rustSchema(schema, true);
}
files['../crates/burnex-document/schemas/config.defaults.json'] = BUILTIN_CONFIG;
// Виды шага, которые встроенный состав вносит вкладом, а не внутренней формой.
files['../crates/burnex-document/schemas/step-kinds.json'] = pluginStepKindDescriptors(registry).map((descriptor) => {
  const kind = registry.steps.get(descriptor.name);
  return { name: descriptor.name, title: kind.title, keys: descriptor.keys, fields: kind.fields, external: kind.external ?? null, owner: contributionOwner(registry, 'steps', descriptor.name) ?? 'неизвестный' };
});
files['../crates/burnex-document/schemas/config.shipped.json'] = {
  wrappers: Object.fromEntries(packagedWrapperNames().map((name) => [name, { step: 'dist/src/parts/pipeline/step/wrapper.js' }[name]])),
  backends: BUNDLED_BACKENDS.map((entry) => ({
    specifier: entry.specifier,
    plugin: entry.plugin.name,
    backends: Object.fromEntries(Object.entries(entry.plugin.backends ?? {}).map(([name, backend]) => [name, backend.defaults ?? {}])),
  })),
};
// Состав реестра, от которого зависят проверки lint: что умеет адаптер каждого
// бэкенда при включённых флагах конфигурации, схемы провайдеров секретов и
// публикуемые схемы документа.
{
  const root = mkdtempSync(join(tmpdir(), 'burnex-registry-'));
  try {
    const names = BUNDLED_BACKENDS.flatMap((entry) => Object.keys(entry.plugin.backends ?? {}));
    mkdirSync(join(root, '.burnex'), { recursive: true });
    writeFileSync(
      join(root, '.burnex', 'config.yml'),
      `plugins:\n${BUNDLED_BACKENDS.map((entry) => `  - ${entry.specifier}\n`).join('')}backends:\n${['claude', ...names].map((name) => `  ${name}: { structured_output: true, strict_permissions: true, mcp: true }\n`).join('')}`,
    );
    const { resolved, registry } = await resolveWithPlugins({ cwd: root, home: root }, {});
    // Осмотр дерева плагинов (`burnex plugins`): строки поставки и по строке на каждый поставляемый модуль.
    const { introspection } = await inspectPluginTree(
      resolveConfig({ cwd: root, home: root, builtinRows: COMMAND_ROW_IDS, independentRowIds: COMMAND_ROWS.filter((row) => row.independent).map((row) => row.id) }),
      { projectRoot: root, builtinRows: COMMAND_ROWS },
    );
    files['../crates/burnex/schemas/plugins.json'] = {
      ...introspection,
      rows: introspection.rows.map((row) => (row.layer.kind === 'file' ? { ...row, layer: { ...row.layer, path: '' } } : row)),
    };
    const builtin = builtinRegistry();
    files['../crates/burnex-document/schemas/lint-registry.json'] = {
      backends: Object.fromEntries(
        [...registry.backends.entries()].map(([name, contribution]) => {
          const capabilities = contribution.create(resolved.config.backends[name]).capabilities;
          return [name, { structuredOutput: capabilities.structuredOutput, strictPermissions: capabilities.strictPermissions, mcp: capabilities.mcp, schemaFromText: capabilities.schemaFromText === true }];
        }),
      ),
      builtinBackends: [...builtin.backends.keys()],
      secretProviders: Object.fromEntries([...builtin.secretProviders.entries()].map(([name, provider]) => [name, provider.schema])),
      published: buildPublishedSchemas(pluginPredicateEntries(builtin), pluginStepKindEntries(builtin), nativeStepKindNames(builtin), nativePredicateNames(builtin)),
    };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
files['../crates/burnex-document/schemas/config.rules.json'] = {
  unionLists: UNION_LIST_KEYS,
  tightenOnly: TIGHTEN_ONLY_KEYS,
  replaceWhole: REPLACE_WHOLE_KEYS,
  globalOnly: GLOBAL_ONLY_KEYS,
  projectOnly: PROJECT_ONLY_KEYS,
};
// Доводы и справка команд: разбор и отказы у обоих движков одни.
mkdirSync(fileURLToPath(new URL('../rust/crates/burnex/schemas/', import.meta.url)), { recursive: true });
mkdirSync(fileURLToPath(new URL('../rust/crates/burnex-base/schemas/', import.meta.url)), { recursive: true });
files['../crates/burnex-base/schemas/commands.json'] = Object.fromEntries(
  COMMAND_ROWS.map(({ command }) => [command.name, { description: command.spec.description, positional: command.spec.positional ?? [], flags: command.spec.flags ?? {} }]),
);
// Сценарий страницы с диаграммами: второй тег `script` страницы, где бандл Mermaid пуст.
{
  const diagram = { id: 'G', title: '', kind: 'mermaid', source: '', decisions: [] };
  const page = renderDesignHtml({ title: '', summary: '', decisions: [], diagrams: [diagram], risks: [], open_questions: [] }, '');
  files['../crates/burnex-runcmd/src/mermaid-boot.js'] = page.split('<script></script><script>')[1].split('</script>')[0];
}

let stale = false;
for (const [name, content] of Object.entries(files)) {
  const path = fileURLToPath(new URL(`../rust/vectors/${name}`, import.meta.url));
  const text = typeof content === 'string' ? content : `${JSON.stringify(content, null, 1)}\n`;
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
