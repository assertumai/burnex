import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import type { Witness } from '../src/parts/pipeline/optimize/history.js';
import { renderReport } from '../src/parts/pipeline/optimize/report.js';
import { deriveCandidates, isPlainRead, shellProgram, type RuleInput } from '../src/parts/pipeline/optimize/rules.js';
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

/** Поток одной попытки Claude: одно сообщение API на вызов, исход у каждого вызова. */
function claudeText(calls: readonly Call[], usage: readonly Usage[] = [], tools: readonly string[] = ['Bash', 'Read', 'Grep']): string {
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
  return lines.map((line) => `${JSON.stringify(line)}\n`).join('');
}

function claude(calls: readonly Call[], usage: readonly Usage[] = [], tools: readonly string[] = ['Bash', 'Read', 'Grep']): Trace {
  return traceFromStreams([{ attempt: 1, text: claudeText(calls, usage, tools) }]);
}

/** Сессия из нескольких попыток шага: у каждой свой поток. */
function claudeAttempts(attempts: readonly (readonly Call[])[]): Trace {
  return traceFromStreams(attempts.map((calls, index) => ({ attempt: index + 1, text: claudeText(calls) })));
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
    assert.equal(chain.calls, 5);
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

  it('граница попытки рвёт серию chain: два вызова в первой попытке и один во второй — кандидата нет', () => {
    const result = rules(claudeAttempts([[bash('assertum a'), bash('assertum b')], [bash('assertum c')]]));

    assert.equal(result.candidates.filter((candidate) => candidate.class === 'chain').length, 0);
    const rejected = result.rejected_candidates.filter((candidate) => candidate.class === 'chain');
    assert.deepEqual(rejected.map((item) => item.evidence.runs[0]?.calls), [[0, 1]]);
    assert.match(rejected[0]?.reason ?? '', /серия короче порога \(2 < 3\)/);

    // Те же три вызова одной попыткой — серия.
    const single = rules(claude([bash('assertum a'), bash('assertum b'), bash('assertum c')]));
    assert.equal(single.candidates.filter((candidate) => candidate.class === 'chain').length, 1);
  });

  it('граница попытки рвёт серию polling: два повтора в первой попытке и один во второй — кандидата нет', () => {
    const status = { name: 'mcp__assertum__assertum_status', input: {} };
    const result = rules(claudeAttempts([[status, status], [status]]));

    assert.equal(result.candidates.filter((candidate) => candidate.class === 'polling').length, 0);
    const rejected = result.rejected_candidates.filter((candidate) => candidate.class === 'polling');
    assert.deepEqual(rejected.map((item) => item.evidence.runs[0]?.calls), [[0, 1]]);

    const single = rules(claude([status, status, status]));
    assert.equal(single.candidates.filter((candidate) => candidate.class === 'polling').length, 1);
  });

  it('поток без ходов (Codex): round_trips неизвестен, calls — число вызовов, рейтинг по вызовам', () => {
    const trace = codex([
      'assertum a', 'message', 'assertum b', 'message', 'assertum c', 'message',
      'gradle a', 'message', 'gradle b', 'message', 'gradle c', 'message', 'gradle d',
    ]);
    const result = rules(trace);

    assert.deepEqual(
      result.candidates.filter((candidate) => candidate.class === 'chain').map((candidate) => [candidate.id, candidate.items?.[0], candidate.round_trips, candidate.calls]),
      [
        ['chain-1', 'gradle a', null, 4],
        ['chain-2', 'assertum a', null, 3],
      ],
    );

    const report = renderReport({ runId: 'run-now', jobId: 'build', stepId: 'write', trace, result, witnesses: [] });
    assert.match(report, /обращений к модели — неизвестно \(поток не размечает ходы\), вызовов 4, байт/);
  });

  it('calls считает вызовы текущего прогона и свидетелей не суммирует', () => {
    const result = rules(claude(FIVE_FILES), {
      witnesses: [witness('run-1', claude(FIVE_FILES)), witness('run-2', claude(FIVE_FILES))],
    });

    const prefetch = result.candidates.find((candidate) => candidate.class === 'prefetch');
    assert.equal(prefetch?.calls, 5);
    assert.equal(prefetch?.round_trips, 5);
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

describe('session-optimize: идентичность источника в prefetch', () => {
  const three = (current: Trace, past: () => Trace): ReturnType<typeof deriveCandidates> =>
    rules(current, { witnesses: [witness('run-1', past()), witness('run-2', past())] });
  const prefetchOf = (result: ReturnType<typeof deriveCandidates>): ReturnType<typeof deriveCandidates>['candidates'] =>
    result.candidates.filter((candidate) => candidate.class === 'prefetch');

  it('разные пути длиннее 200 символов с общим началом — разные источники', () => {
    const prefix = `/work/${'каталог/'.repeat(40)}`;
    assert.ok(prefix.length > 200);
    const result = three(claude([read(`${prefix}a.md`)]), () => claude([read(`${prefix}b.md`)]));

    assert.deepEqual(prefetchOf(result), []);
    assert.match(result.rejected_candidates.find((item) => item.class === 'prefetch')?.reason ?? '', /повтор не устойчив/);

    // Тот же длинный путь во всех прогонах — источник один.
    assert.equal(prefetchOf(three(claude([read(`${prefix}a.md`)]), () => claude([read(`${prefix}a.md`)]))).length, 1);
  });

  it('один путь с разными окнами строк — один источник', () => {
    const window = (offset: number, limit: number): Call => ({ name: 'Read', input: { file_path: '/work/docs/a.md', offset, limit } });
    const result = three(claude([window(1, 100)]), () => claude([window(200, 50)]));

    assert.deepEqual(prefetchOf(result).map((candidate) => candidate.items), [['docs/a.md']]);
  });

  it('Read без корректного пути ключа источника не даёт', () => {
    const broken = (): Trace => claude([{ name: 'Read', input: { offset: 1 } }, { name: 'Read', input: { file_path: '' } }]);
    const result = three(broken(), broken);

    assert.deepEqual(prefetchOf(result), []);
    assert.deepEqual(result.rejected_candidates.filter((item) => item.class === 'prefetch'), []);
  });

  it('вызов с ошибкой в prefetch не участвует', () => {
    const failed = (): Trace => claude([{ ...read('/work/docs/a.md'), error: true }, read('/work/docs/b.md')]);
    const result = three(failed(), failed);

    assert.deepEqual(prefetchOf(result).map((candidate) => candidate.items), [['docs/b.md']]);
    // И ошибка у свидетеля повтор не подтверждает.
    const witnessed = three(claude([read('/work/docs/a.md')]), () => claude([{ ...read('/work/docs/a.md'), error: true }]));
    assert.deepEqual(prefetchOf(witnessed), []);
  });

  it('Bash — источник prefetch только при простом чтении по полной команде', () => {
    const session = (description: string): Trace =>
      claude([
        { name: 'Bash', input: { command: "cd /work/app && sed -n '1,200p' SKILL.md", description } },
        bash('make build'),
        bash("sed -n 'w output.txt' input.txt"),
        bash('cat README.md && deploy'),
      ]);
    const result = rules(session('первый'), { witnesses: [witness('run-1', session('второй')), witness('run-2', session('третий'))] });

    // Описание вызова от прогона к прогону разное — источник определяет команда.
    assert.deepEqual(prefetchOf(result).map((candidate) => [candidate.target, candidate.items, candidate.calls]), [
      ['file', ["cd app && sed -n '1,200p' SKILL.md"], 1],
    ]);
    assert.deepEqual(result.rejected_candidates.filter((item) => item.class === 'prefetch'), []);
  });

  // Обёртка запуска снимается только строгим декодированием: приблизительное
  // снятие превращало запрещённое в «чтение».
  const WRAPPER_BYPASSES = [
    `/bin/sh -c 'cat f'; touch 'marker'`,
    `/bin/sh -c "cat '$(touch marker)'"`,
    `/bin/sh -c 'cat f`,
    `deploy;/bin/sh -c 'cat f'`,
    `deploy&&/bin/sh -c 'cat f'`,
  ];
  for (const command of WRAPPER_BYPASSES) {
    it(`обёртка оболочки не делает чтением: ${command}`, () => {
      const viaBash = three(claude([bash(command)]), () => claude([bash(command)]));
      assert.deepEqual(prefetchOf(viaBash), []);

      const viaCodex = three(codex([command]), () => codex([command]));
      assert.deepEqual(prefetchOf(viaCodex), []);
      assert.equal(codex([command]).calls[0]?.command, command);
    });
  }

  it('Bash: обёртка не снимается вовсе — команда остаётся как записана', () => {
    const command = `/bin/zsh -lc 'cat f'`;
    assert.equal(claude([bash(command)]).calls[0]?.command, command);
    assert.deepEqual(prefetchOf(three(claude([bash(command)]), () => claude([bash(command)]))), []);
  });

  it('Codex: строго декодированная обёртка с простым чтением в трёх прогонах — prefetch', () => {
    const command = `/bin/zsh -lc 'sed -n '\\''1,200p'\\'' SKILL.md'`;
    const session = (): Trace => codex([command]);
    assert.equal(session().calls[0]?.command, "sed -n '1,200p' SKILL.md");

    const result = three(session(), session);
    assert.deepEqual(prefetchOf(result).map((candidate) => [candidate.target, candidate.items, candidate.round_trips, candidate.calls]), [
      ['file', ["sed -n '1,200p' SKILL.md"], null, 1],
    ]);
  });

  it('префикс cd входит в идентичность команды', () => {
    const result = three(claude([bash('cd a && cat notes.md')]), () => claude([bash('cd b && cat notes.md')]));

    assert.deepEqual(prefetchOf(result), []);
  });

  it('у кандидата с target mcp отчёт предупреждает проверить, что вызов только читает', () => {
    const issue = { name: 'mcp__jira__get_issue', input: { key: 'APP-1' } };
    const session = (): Trace => claude([issue, read('/work/a.md')]);
    const witnesses = [witness('run-1', session()), witness('run-2', session())];
    const trace = session();
    const report = renderReport({ runId: 'run-now', jobId: 'build', stepId: 'write', trace, result: rules(trace, { witnesses }), witnesses });

    assert.equal(report.match(/проверьте, что вызов только читает/g)?.length, 1);
  });
});

describe('session-optimize: распознаватель простого чтения', () => {
  const accepted = [
    'cat a.md',
    'cat -n a.md b.md',
    "sed -n '1,200p' SKILL.md",
    "sed -n '5p;10,20p' f",
    'sed -n "1,5p" a.md b.md',
    'cd x && rg -n foo src',
    'cd x && cd y && cat f',
    'cd x&&cat f',
    'head -n 50 f',
    'head -n50 f',
    'head -50 f',
    'tail -c 100 f',
    'nl f',
    'wc -l -c f',
    'wc -lc f',
    'cat -nn f',
    'grep -rn foo src',
    'grep -rniE -A 2 foo src',
    'rg -ni foo',
    'rg -nS --hidden foo src',
    'cat -- -',
    'ls',
    'ls -laR src',
    'ls -1 -- -странное-имя',
    "grep -n -i -A 3 -e '-x' -- file",
    'grep -r -F "a b" src',
    "rg -n -S --no-heading --hidden -g '*.ts' -t ts -C 2 -e 'foo|bar' src",
    "cat 'имя с пробелом.md'",
    '\tcat  a.md ',
  ];
  const refused = [
    '',
    '   ',
    "sed -n 'w output.txt' input.txt",
    'sed -i s/a/b/ f',
    "sed -n -i '1p' f",
    "sed '1,5p' f",
    "sed -n '1,5p;w out' f",
    "sed -n '1p' -i f",
    'rg --pre=./mutator p f',
    'rg --pre ./mutator p f',
    'rg -z p f',
    'cat "$(touch marker)"',
    'cat `touch marker`',
    'cat $HOME/f',
    'cat file\ndeploy',
    'cat file\r\ndeploy',
    "cat 'a\nb'",
    'X=$(touch m) cat file',
    'X=1 cat file',
    'cd x && X=1 cat file',
    'cat > f',
    'cat f > g',
    'cat < f',
    'cat f | tee g',
    'cat f && deploy',
    'cat f; deploy',
    'cat f & deploy',
    'cat f || deploy',
    'find . -delete',
    'find . -name x',
    'cat *.md',
    'cat a?.md',
    'cat ~/f',
    'cat {a,b}',
    'cat a\\ b',
    'cat "a\\"b"',
    "cat 'незакрыто",
    'cat "незакрыто',
    'cat f # комментарий',
    'cat !$',
    'cat ***',
    'cat -',
    'cat -v f',
    'cat --number f',
    'grep -nA 3 p f',
    'grep -An 3 p f',
    'grep -rnz p f',
    'grep -ne p f',
    'rg -ng x p',
    'rg -nz p f',
    'wc -lL f',
    'head -nc 5 f',
    'tail -fn 5 f',
    'nl -n f',
    'constructor f',
    'toString',
    '__proto__ f',
    'hasOwnProperty f',
    'valueOf',
    'head -n x f',
    'head -n',
    'tail -f log',
    'tail -n +5 f',
    'nl -ba f',
    'wc --files0-from=x',
    'ls --color',
    'ls -lZ',
    'grep -f patterns f',
    'grep --include=x p f',
    'grep -A x p f',
    'grep -e',
    'rg --files',
    'cd',
    'cd x',
    'cd x && cd y',
    'cd - && cat f',
    'cd x && deploy',
    'cd x ; cat f',
    '&& cat f',
    '/bin/cat f',
    './cat f',
    'make',
    'deploy cat f',
  ];

  for (const command of accepted) {
    it(`принято: ${JSON.stringify(command)}`, () => {
      assert.equal(isPlainRead(command), true);
    });
  }
  for (const command of refused) {
    it(`отказ: ${JSON.stringify(command)}`, () => {
      assert.equal(isPlainRead(command), false);
    });
  }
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
    // Перезапись — одно обращение к модели, сколько бы вызовов ни сделал ход.
    assert.equal(rewrites[0]?.round_trips, 1);
    assert.equal(rewrites[0]?.calls, 1);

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
