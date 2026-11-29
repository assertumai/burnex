import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import type { Witness } from '../src/parts/pipeline/optimize/history.js';
import { renderReport } from '../src/parts/pipeline/optimize/report.js';
import { deriveCandidates, shellProgram, type RuleInput } from '../src/parts/pipeline/optimize/rules.js';
import { traceFromStreams, type Trace } from '../src/parts/pipeline/optimize/trace.js';

/**
 * Сценарии требований «Свидетели из прошлых прогонов», «Кандидаты и вид
 * предложения» и «Отчёт без применения» спеки `session-optimize` — на
 * синтетических трейсах: правила — чистый код над трейсом и свидетелями.
 */

interface Call {
  readonly name: string;
  readonly input: unknown;
  readonly error?: boolean;
  readonly parent?: string;
}

interface Usage {
  readonly input: number;
  readonly read: number;
  readonly write: number;
}

/** Сессия Claude: одно сообщение API на вызов, исход у каждого вызова. */
function claude(calls: readonly Call[], usage: readonly Usage[] = [], tools: readonly string[] = ['Bash', 'Read', 'Grep']): Trace {
  const lines: unknown[] = [{ type: 'system', subtype: 'init', cwd: '/work', tools }];
  calls.forEach((call, index) => {
    const reported = usage[index] ?? { input: 10, read: 1000, write: 10 };
    lines.push({
      type: 'assistant',
      message: {
        id: `msg-${index}`,
        content: [{ type: 'tool_use', id: `call-${index}`, name: call.name, input: call.input }],
        usage: {
          input_tokens: reported.input,
          cache_read_input_tokens: reported.read,
          cache_creation_input_tokens: reported.write,
          output_tokens: 1,
        },
      },
      parent_tool_use_id: call.parent ?? null,
    });
    lines.push({
      type: 'user',
      message: { content: [{ type: 'tool_result', tool_use_id: `call-${index}`, content: 'x'.repeat(100), is_error: call.error === true }] },
    });
  });
  return traceFromStreams([{ attempt: 1, text: lines.map((line) => `${JSON.stringify(line)}\n`).join('') }]);
}

function codex(items: readonly ('message' | string)[]): Trace {
  const lines: unknown[] = [{ type: 'thread.started', thread_id: 't' }];
  items.forEach((item, index) => {
    lines.push(
      item === 'message'
        ? { type: 'item.completed', item: { id: `i${index}`, type: 'agent_message', text: 'дальше' } }
        : { type: 'item.completed', item: { id: `i${index}`, type: 'command_execution', command: item, aggregated_output: 'ок', exit_code: 0, status: 'completed' } },
    );
  });
  return traceFromStreams([{ attempt: 1, text: lines.map((line) => `${JSON.stringify(line)}\n`).join('') }]);
}

function bash(command: string): Call {
  return { name: 'Bash', input: { command } };
}

function read(path: string): Call {
  return { name: 'Read', input: { file_path: path } };
}

function rules(trace: Trace, overrides: Partial<RuleInput> = {}): ReturnType<typeof deriveCandidates> {
  return deriveCandidates({ runId: 'run-now', trace, witnesses: [], sessionShared: false, ...overrides });
}

function witness(runId: string, trace: Trace, sameDefinition = true): Witness {
  return { runId, trace, sameDefinition };
}

const FIVE_FILES = ['a.md', 'b.md', 'c.md', 'd.md', 'e.md'].map((name) => read(`/work/docs/${name}`));

describe('session-optimize: классы chain и polling', () => {
  it('пять вызовов Bash с командой assertum подряд — кандидат chain с target cli и видом script', () => {
    const result = rules(
      claude([
        bash('assertum status'),
        bash('assertum screen create A'),
        bash('cd app && assertum action run --uid 1'),
        bash('assertum assert run --uid 2'),
        bash('assertum scenario save T'),
      ]),
    );

    const chain = result.candidates.find((candidate) => candidate.class === 'chain');
    assert.ok(chain, 'кандидат chain выдан');
    assert.equal(chain.target, 'cli');
    assert.equal(chain.proposal, 'script');
    assert.equal(chain.round_trips, 5);
    assert.equal(chain.observed_result_bytes, 500);
    assert.equal(chain.determinism, 'hypothesis');
    assert.equal(chain.measured_savings, null);
    assert.deepEqual(chain.evidence.runs, [{ run: 'run-now', calls: [0, 1, 2, 3, 4] }]);
  });

  it('ошибка между вызовами рвёт серию, и короткие остатки уходят в отклонённые с причиной', () => {
    const result = rules(
      claude([
        bash('assertum status'),
        bash('assertum tree get'),
        { ...bash('assertum assert run'), error: true },
        bash('assertum scenario view'),
        bash('assertum scenario save T'),
      ]),
    );

    assert.equal(result.candidates.filter((candidate) => candidate.class === 'chain').length, 0);
    const rejected = result.rejected_candidates.filter((candidate) => candidate.class === 'chain');
    assert.equal(rejected.length, 2);
    assert.match(rejected[0]?.reason ?? '', /серия короче порога/);
  });

  it('инструмент вызван четыре раза подряд с одинаковым входом — кандидат polling', () => {
    const status = { name: 'mcp__assertum__assertum_status', input: {} };
    const result = rules(claude([status, status, status, status]));

    const polling = result.candidates.find((candidate) => candidate.class === 'polling');
    assert.ok(polling, 'кандидат polling выдан');
    assert.equal(polling.round_trips, 4);
    // Повтор вызова MCP-инструмента без CLI-аналога предлагается видом context.
    assert.equal(polling.target, 'mcp');
    assert.equal(polling.proposal, 'context');
    assert.equal(result.candidates.filter((candidate) => candidate.class === 'chain').length, 0);
  });

  it('вызовы субагента в правилах основного контекста не участвуют', () => {
    const sub = (command: string): Call => ({ ...bash(command), parent: 'task-1' });
    const result = rules(claude([sub('assertum a'), sub('assertum b'), sub('assertum c'), sub('assertum d')]));

    assert.deepEqual(result.candidates, []);
    assert.deepEqual(result.rejected_candidates, []);
  });

  it('несколько command_execution одного хода Codex помечены possible_program и серией chain не считаются', () => {
    const trace = codex(['message', 'assertum a', 'assertum b', 'assertum c', 'assertum d', 'message']);
    const result = rules(trace);

    assert.equal(result.candidates.filter((candidate) => candidate.class === 'chain').length, 0);
    assert.deepEqual(result.possible_programs, [{ calls: [0, 1, 2, 3], observed_result_bytes: 16 }]);
  });

  it('кандидаты ранжируются по наблюдаемым обращениям к модели', () => {
    const result = rules(
      claude([
        bash('assertum a'),
        bash('assertum b'),
        bash('assertum c'),
        read('/work/x'),
        bash('gradle a'),
        bash('gradle b'),
        bash('gradle c'),
        bash('gradle d'),
      ]),
    );

    assert.deepEqual(
      result.candidates.filter((candidate) => candidate.class === 'chain').map((candidate) => [candidate.id, candidate.round_trips]),
      [
        ['chain-1', 4],
        ['chain-2', 3],
      ],
    );
  });

  it('программа команды — без cd и присваиваний окружения впереди', () => {
    assert.equal(shellProgram('cd genatest-studio && ./gradlew test'), 'gradlew');
    assert.equal(shellProgram('FOO=1 BAR=2 assertum status | head'), 'assertum');
    assert.equal(shellProgram('  '), undefined);
  });
});

describe('session-optimize: свидетели и prefetch', () => {
  it('первый прогон шага: чтение файла трижды отклонено с причиной «недостаточно свидетелей»', () => {
    const result = rules(claude([read('/work/a.md'), bash('make'), read('/work/a.md'), bash('make test'), read('/work/a.md')]));

    assert.equal(result.candidates.filter((candidate) => candidate.class === 'prefetch').length, 0);
    const rejected = result.rejected_candidates.find((candidate) => candidate.class === 'prefetch');
    assert.equal(rejected?.reason, 'недостаточно свидетелей');
  });

  it('те же пять файлов в трёх прогонах шага — кандидат prefetch вида context с этими прогонами в evidence', () => {
    const result = rules(claude([...FIVE_FILES, bash('make')]), {
      witnesses: [witness('run-1', claude(FIVE_FILES)), witness('run-2', claude([bash('ls'), ...FIVE_FILES]))],
    });

    const prefetch = result.candidates.find((candidate) => candidate.class === 'prefetch');
    assert.ok(prefetch, 'кандидат prefetch выдан');
    assert.equal(prefetch.proposal, 'context');
    assert.equal(prefetch.target, 'file');
    assert.deepEqual(prefetch.items, ['docs/a.md', 'docs/b.md', 'docs/c.md', 'docs/d.md', 'docs/e.md']);
    assert.deepEqual(prefetch.evidence.runs, [
      { run: 'run-now', calls: [0, 1, 2, 3, 4] },
      { run: 'run-1', calls: [0, 1, 2, 3, 4] },
      { run: 'run-2', calls: [1, 2, 3, 4, 5] },
    ]);
  });

  it('один и тот же MCP-инструмент с тем же входом в трёх прогонах — prefetch с target mcp и видом context', () => {
    const issue = { name: 'mcp__jira__get_issue', input: { key: 'APP-1' } };
    const session = (): Trace => claude([issue, bash('make')]);
    const result = rules(session(), { witnesses: [witness('run-1', session()), witness('run-2', session())] });

    const prefetch = result.candidates.find((candidate) => candidate.class === 'prefetch' && candidate.target === 'mcp');
    assert.ok(prefetch, 'кандидат prefetch по MCP выдан');
    assert.equal(prefetch.proposal, 'context');
    assert.deepEqual(prefetch.items, ['mcp__jira__get_issue: {"key":"APP-1"}']);
  });

  it('прогон с другим определением шага правилами prefetch и tool_scope не учитывается', () => {
    const result = rules(claude(FIVE_FILES), {
      witnesses: [witness('run-1', claude(FIVE_FILES)), witness('run-2', claude(FIVE_FILES), false)],
      lockEntry: { permissions: { allow: ['Read', 'Edit'] } },
    });

    assert.deepEqual(result.candidates.filter((candidate) => candidate.class !== 'chain'), []);
    assert.deepEqual(
      result.rejected_candidates.filter((candidate) => candidate.class !== 'chain').map((candidate) => [candidate.class, candidate.reason]),
      [
        ['prefetch', 'недостаточно свидетелей'],
        ['tool_scope', 'недостаточно свидетелей'],
      ],
    );
  });

  it('чтение, встретившееся не во всех прогонах, отклонено как неустойчивое', () => {
    const result = rules(claude([read('/work/a.md')]), {
      witnesses: [witness('run-1', claude([read('/work/b.md')])), witness('run-2', claude([read('/work/c.md')]))],
    });

    assert.equal(result.candidates.length, 0);
    assert.match(result.rejected_candidates[0]?.reason ?? '', /повтор не устойчив/);
  });
});

describe('session-optimize: классы tool_scope и cache_rewrite', () => {
  it('объявленные инструменты, не вызванные ни в одном свидетеле, — кандидат scope', () => {
    const session = (): Trace => claude([bash('make'), read('/work/a.md')]);
    const result = rules(session(), {
      witnesses: [witness('run-1', session()), witness('run-2', session())],
      lockEntry: { permissions: { allow: ['Bash(make:*)', 'Read', 'Edit', 'mcp__jira'] }, mcp: { jira: {}, wiki: {} } },
    });

    const scope = result.candidates.find((candidate) => candidate.class === 'tool_scope');
    assert.ok(scope, 'кандидат tool_scope выдан');
    assert.equal(scope.proposal, 'scope');
    assert.deepEqual(scope.items, ['Edit', 'mcp__jira', 'mcp__wiki']);
    assert.deepEqual(scope.evidence.runs.map((run) => run.run), ['run-now', 'run-1', 'run-2']);
  });

  it('cat, grep и sed через Bash при доступных Read и Grep — кандидат scope', () => {
    const result = rules(claude([bash('cat a.md'), bash('make'), bash('grep -n x a.md'), bash('make'), bash('sed -n 1,5p a.md')]));

    const scope = result.candidates.find((candidate) => candidate.class === 'tool_scope');
    assert.equal(scope?.target, 'cli');
    assert.deepEqual(scope?.items, ['cat a.md', 'grep -n x a.md', 'sed -n 1,5p a.md']);
  });

  it('не первое сообщение сессии, записавшее в кеш половину входа и прочитавшее меньше 10%, — cache_rewrite вида isolation с номером хода', () => {
    const calls = [bash('make a'), read('/work/a.md'), bash('make b')];
    const usage = [
      { input: 10, read: 0, write: 5000 },
      { input: 10, read: 5000, write: 100 },
      { input: 10, read: 200, write: 5200 },
    ];
    const result = rules(claude(calls, usage));

    const rewrites = result.candidates.filter((candidate) => candidate.class === 'cache_rewrite');
    assert.equal(rewrites.length, 1);
    assert.equal(rewrites[0]?.proposal, 'isolation');
    assert.equal(rewrites[0]?.turn, 3);

    // У шага, продолжающего общую или чужую сессию, кандидат не выдвигается.
    const shared = rules(claude(calls, usage), { sessionShared: true });
    assert.equal(shared.candidates.filter((candidate) => candidate.class === 'cache_rewrite').length, 0);
  });
});

describe('session-optimize: отчёт', () => {
  it('пустой отчёт говорит, что кандидатов нет, и перечисляет отклонённых с причинами', () => {
    const trace = claude([read('/work/a.md'), read('/work/a.md')]);
    const result = rules(trace);
    assert.equal(result.candidates.length, 0);

    const report = renderReport({ runId: 'run-now', jobId: 'build', stepId: 'write', trace, result, witnesses: [] });

    assert.match(report, /Правила не нашли ни одного кандидата/);
    assert.match(report, /`prefetch` — .*Причина: недостаточно свидетелей/);
    assert.match(report, /`polling` — .*Причина: повторов подряд меньше порога/);
    assert.match(report, /нераспознанных 0 \(0\.0%\)/);
    assert.match(report, /Прошлых прогонов этого шага в свидетелях нет/);
  });

  it('отчёт называет кандидатов по рейтингу с видом предложения, свидетелей и ошибки разбора', () => {
    const trace = claude([...FIVE_FILES, bash('make')]);
    const witnesses = [witness('run-1', claude(FIVE_FILES)), witness('run-2', claude(FIVE_FILES)), witness('run-0', claude([]), false)];
    const report = renderReport({
      runId: 'run-now',
      jobId: 'build',
      stepId: 'write',
      trace,
      result: rules(trace, { witnesses }),
      witnesses,
      errors: ['что-то пошло не так'],
    });

    assert.match(report, /### 1\. `chain-1`/);
    assert.match(report, /Предложение: \*\*context\*\*/);
    assert.match(report, /вызовы 0–4 этого прогона; те же в прогонах `run-1`, `run-2`/);
    assert.match(report, /`run-0` — вызовов 0; определение шага отличается/);
    assert.match(report, /## Ошибки разбора\n\n- что-то пошло не так/);
  });

  it('поток без распознанного формата — отчёт «формат не поддержан» без кандидатов', () => {
    const trace = traceFromStreams([{ attempt: 1, text: 'текст\n' }]);
    const report = renderReport({ runId: 'r', jobId: 'j', stepId: 's', trace });

    assert.match(report, /## Формат не поддержан/);
    assert.doesNotMatch(report, /## Кандидаты/);
  });
});
