import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { buildStepTrace, decodeShellWrapper, traceFromStreams, unwrapShell } from '../src/parts/pipeline/optimize/trace.js';
import { tempDir } from './tmp.js';

/**
 * Сценарии требования «Трейс из потоков агентских шагов» спеки
 * `session-optimize`. Фикстуры — записанные потоки настоящих CLI, вычищенные
 * от путей пользователя и содержимого файлов (`test/fixtures/optimize/`);
 * отдельные формы строк, которых в записи не встретилось, заданы здесь же.
 */

function fixture(name: string): string {
  return readFileSync(join(process.cwd(), 'test', 'fixtures', 'optimize', name), 'utf8');
}

function stream(lines: readonly unknown[]): string {
  return lines.map((line) => `${typeof line === 'string' ? line : JSON.stringify(line)}\n`).join('');
}

function assistant(options: {
  readonly id: string;
  readonly tools: readonly { readonly id: string; readonly name: string; readonly input: unknown }[];
  readonly usage?: Record<string, number>;
  readonly parent?: string;
  readonly at?: string;
}): unknown {
  return {
    type: 'assistant',
    message: {
      id: options.id,
      content: options.tools.map((tool) => ({ type: 'tool_use', ...tool })),
      usage: options.usage ?? { input_tokens: 1, cache_read_input_tokens: 10, cache_creation_input_tokens: 2, output_tokens: 3 },
    },
    parent_tool_use_id: options.parent ?? null,
    ...(options.at === undefined ? {} : { timestamp: options.at }),
    request_id: `req-${options.id}`,
  };
}

function toolResult(id: string, content: unknown, isError = false): unknown {
  return {
    type: 'user',
    message: { content: [{ type: 'tool_result', tool_use_id: id, content, is_error: isError }] },
    parent_tool_use_id: null,
  };
}

describe('session-optimize: трейс потока Claude', () => {
  it('записанный поток Claude Code разбирается без нераспознанных строк и называет версию CLI', () => {
    const trace = traceFromStreams([{ attempt: 1, text: fixture('claude-stream.jsonl') }]);

    assert.equal(trace.version, 2);
    assert.equal(trace.format, 'claude');
    assert.equal(trace.cliVersion, '2.1.312');
    assert.equal(trace.coverage.unrecognized, 0);
    assert.equal(trace.coverage.unrecognizedShare, 0);
    assert.ok(trace.coverage.service > 0, 'служебные строки записи учтены своим классом');
    assert.equal(trace.calls.length, 29);
    assert.ok(trace.tools?.includes('Read'));

    const first = trace.calls[1];
    assert.equal(first?.name, 'mcp__assertum__assertum_sessions');
    assert.equal(first?.turn, 2);
    assert.equal(first?.parent, null);
    assert.match(first?.requestId ?? '', /^req_/);
    assert.equal(first?.isError, false);
    assert.equal(typeof first?.resultBytes, 'number');
    assert.equal(typeof first?.at, 'string');
    assert.equal(typeof first?.msSincePrev, 'number');
    assert.match(first?.inputDigest ?? '', /^[0-9a-f]{16}$/);
  });

  it('одно сообщение несколькими событиями — один ход, usage учтён один раз', () => {
    const usage = { input_tokens: 5, cache_read_input_tokens: 100, cache_creation_input_tokens: 20, output_tokens: 7 };
    const trace = traceFromStreams([
      {
        attempt: 1,
        text: stream([
          { type: 'system', subtype: 'init', cwd: '/work' },
          assistant({ id: 'msg-1', tools: [{ id: 'a', name: 'Read', input: { file_path: '/work/a.txt' } }], usage }),
          assistant({ id: 'msg-1', tools: [{ id: 'b', name: 'Read', input: { file_path: '/work/b.txt' } }], usage }),
          toolResult('a', 'aaa'),
          toolResult('b', 'bbbbb'),
          assistant({ id: 'msg-2', tools: [{ id: 'c', name: 'Bash', input: { command: 'ls' } }], usage }),
        ]),
      },
    ]);

    assert.deepEqual(trace.calls.map((call) => call.turn), [1, 1, 2]);
    assert.equal(trace.messages.length, 2);
    assert.deepEqual(trace.usage, { inputTokens: 10, cacheReadTokens: 200, cacheWriteTokens: 40, outputTokens: 14 });
    assert.deepEqual(trace.calls.map((call) => call.resultBytes), [3, 5, null]);
    assert.deepEqual(trace.calls.map((call) => call.isError), [false, false, null]);
  });

  it('служебные события — известные служебные, в долю нераспознанных не входят', () => {
    const trace = traceFromStreams([
      {
        attempt: 1,
        text: stream([
          { type: 'system', subtype: 'init' },
          { type: 'system', subtype: 'thinking_tokens', estimated_tokens: 50 },
          { type: 'system', subtype: 'task_started', task_id: 't' },
          { type: 'rate_limit_event', rate_limit_info: { status: 'allowed' } },
          { type: 'tool_progress', tool_use_id: 'x' },
          { type: 'result', subtype: 'success', result: 'готово' },
          { type: 'system', subtype: 'совсем_новое' },
          'не json',
        ]),
      },
    ]);

    assert.deepEqual(trace.coverage, { recognized: 2, service: 4, unrecognized: 2, unrecognizedShare: 0.25 });
  });

  it('вызовы субагента помечены parent', () => {
    const trace = traceFromStreams([
      {
        attempt: 1,
        text: stream([
          { type: 'system', subtype: 'init' },
          assistant({ id: 'msg-1', tools: [{ id: 'task', name: 'Task', input: { prompt: 'найди' } }] }),
          assistant({ id: 'msg-sub', parent: 'task', tools: [{ id: 's1', name: 'Grep', input: { pattern: 'x' } }] }),
        ]),
      },
    ]);

    assert.deepEqual(trace.calls.map((call) => call.parent), [null, 'task']);
    assert.equal(trace.messages[1]?.parent, 'task');
  });

  it('пути во входах нормализуются относительно рабочего каталога шага и каталога прогона', () => {
    const run = (runDir: string): ReturnType<typeof traceFromStreams> =>
      traceFromStreams(
        [
          {
            attempt: 1,
            text: stream([
              { type: 'system', subtype: 'init', cwd: `${runDir}/workspace/jobs/build` },
              assistant({
                id: 'm',
                tools: [
                  { id: 'a', name: 'Read', input: { file_path: `${runDir}/workspace/jobs/build/src/a.ts` } },
                  { id: 'b', name: 'Bash', input: { command: `cat ${runDir}/artifacts/x.md /project/README.md` } },
                ],
              }),
            ]),
          },
        ],
        { roots: ['/project'], runDir },
      );

    const first = run('/runs/key/2026-01-01T00-00-00Z-aaaaaa');
    const second = run('/runs/key/2026-02-02T00-00-00Z-bbbbbb');

    assert.equal(first.calls[0]?.inputSummary, 'src/a.ts');
    assert.equal(first.calls[1]?.inputSummary, 'cat <run>/artifacts/x.md README.md');
    assert.deepEqual(
      first.calls.map((call) => call.inputDigest),
      second.calls.map((call) => call.inputDigest),
    );
  });

  it('sourceDigest — идентичность файла у Read и NotebookRead: полный путь, без окна строк', () => {
    const prefix = `/work/${'каталог/'.repeat(40)}`;
    const trace = traceFromStreams([
      {
        attempt: 1,
        text: stream([
          { type: 'system', subtype: 'init', cwd: '/work' },
          assistant({
            id: 'm',
            tools: [
              { id: 'a', name: 'Read', input: { file_path: `${prefix}a.md` } },
              { id: 'b', name: 'Read', input: { file_path: `${prefix}b.md` } },
              { id: 'c', name: 'Read', input: { file_path: `${prefix}a.md`, offset: 100, limit: 20 } },
              { id: 'd', name: 'NotebookRead', input: { notebook_path: '/work/n.ipynb' } },
              { id: 'e', name: 'Read', input: { offset: 1 } },
              { id: 'f', name: 'Read', input: { file_path: 42 } },
              { id: 'g', name: 'Grep', input: { pattern: 'x', path: '/work/src' } },
              { id: 'h', name: 'Bash', input: { command: 'cat /work/a.md' } },
            ],
          }),
        ]),
      },
    ]);
    const [a, b, c, d, e, f, g, h] = trace.calls.map((call) => call.sourceDigest);

    // Краткое содержание обрезано, и по нему длинные пути не различить.
    assert.equal(trace.calls[0]?.inputSummary, trace.calls[1]?.inputSummary);
    assert.match(a ?? '', /^[0-9a-f]{16}$/);
    assert.notEqual(a, b);
    assert.equal(a, c);
    assert.match(d ?? '', /^[0-9a-f]{16}$/);
    assert.deepEqual([e, f, g, h], [null, null, null, null]);
  });

  it('command — полная команда оболочки после нормализации путей; маска секрета в ней сохраняется', () => {
    const long = `echo ${'x'.repeat(300)}`;
    const trace = traceFromStreams(
      [
        {
          attempt: 1,
          text: stream([
            { type: 'system', subtype: 'init', cwd: '/work' },
            assistant({
              id: 'm',
              tools: [
                { id: 'a', name: 'Bash', input: { command: `cd /work/app && ${long}`, description: 'шум' } },
                // Поток шага уже маскирован: значение секрета в нём — `***`.
                { id: 'b', name: 'Bash', input: { command: 'curl -H "Authorization: Bearer ***" https://example.test' } },
                { id: 'c', name: 'Read', input: { file_path: '/work/a.md' } },
                { id: 'd', name: 'Bash', input: {} },
              ],
            }),
          ]),
        },
      ],
      { roots: ['/work'] },
    );

    assert.equal(trace.calls[0]?.command, `cd app && ${long}`);
    assert.ok((trace.calls[0]?.inputSummary.length ?? 0) <= 200);
    assert.equal(trace.calls[1]?.command, 'curl -H "Authorization: Bearer ***" https://example.test');
    assert.deepEqual([trace.calls[2]?.command, trace.calls[3]?.command], [null, null]);
  });

  it('интервал между вызовами считается по отметкам времени событий', () => {
    const trace = traceFromStreams([
      {
        attempt: 1,
        text: stream([
          { type: 'system', subtype: 'init' },
          assistant({ id: 'm1', at: '2026-01-01T00:00:00.000Z', tools: [{ id: 'a', name: 'Bash', input: { command: 'a' } }] }),
          assistant({ id: 'm2', at: '2026-01-01T00:00:02.500Z', tools: [{ id: 'b', name: 'Bash', input: { command: 'b' } }] }),
        ]),
      },
    ]);

    assert.deepEqual(trace.calls.map((call) => call.msSincePrev), [null, 2500]);
  });
});

describe('session-optimize: трейс потока Codex', () => {
  it('каждая команда — вызов с исходом, а turn, at и msSincePrev равны null', () => {
    const trace = traceFromStreams([{ attempt: 1, text: fixture('codex-stream.jsonl') }]);

    assert.equal(trace.format, 'codex');
    assert.equal(trace.cliVersion, null);
    assert.equal(trace.coverage.unrecognized, 0);
    assert.equal(trace.calls.length, 14);
    for (const call of trace.calls) {
      assert.equal(call.turn, null);
      assert.equal(call.at, null);
      assert.equal(call.msSincePrev, null);
      assert.equal(call.requestId, null);
      assert.equal(typeof call.isError, 'boolean');
      assert.equal(typeof call.resultBytes, 'number');
    }
    const commands = trace.calls.filter((call) => call.name === 'command_execution');
    assert.equal(commands.length, 11);
    // Обёртка запуска `/bin/zsh -lc '…'` — не часть решения модели.
    assert.match(commands[0]?.inputSummary ?? '', /^cat /);
    assert.match(commands[0]?.command ?? '', /^cat /);
    assert.equal(trace.usage.outputTokens, 6891);
    assert.equal(trace.usage.cacheReadTokens, 417920);
  });

  it('несколько command_execution между двумя сообщениями модели помечены possible_program', () => {
    const command = (id: string, text: string, exit = 0): unknown[] => [
      { type: 'item.started', item: { id, type: 'command_execution', command: text, aggregated_output: '', exit_code: null, status: 'in_progress' } },
      { type: 'item.completed', item: { id, type: 'command_execution', command: text, aggregated_output: 'вывод', exit_code: exit, status: exit === 0 ? 'completed' : 'failed' } },
    ];
    const message = (id: string): unknown => ({ type: 'item.completed', item: { id, type: 'agent_message', text: 'дальше' } });
    const trace = traceFromStreams([
      {
        attempt: 1,
        text: stream([
          { type: 'thread.started', thread_id: 't' },
          { type: 'turn.started' },
          message('m0'),
          ...command('c1', "/bin/zsh -lc 'ls'"),
          ...command('c2', "/bin/zsh -lc 'cat a'", 1),
          message('m1'),
          ...command('c3', "/bin/zsh -lc 'pwd'"),
          message('m2'),
          { type: 'item.completed', item: { id: 'x1', type: 'mcp_tool_call', server: 'jira', tool: 'get_issue', arguments: { key: 'A-1' }, result: { content: [{ type: 'text', text: 'задача' }] }, status: 'completed' } },
          { type: 'turn.completed', usage: { input_tokens: 100, cached_input_tokens: 60, output_tokens: 5 } },
        ]),
      },
    ]);

    assert.deepEqual(trace.calls.map((call) => call.possibleProgram), [1, 1, undefined, undefined]);
    assert.deepEqual(trace.calls.map((call) => call.isError), [false, true, false, false]);
    assert.equal(trace.calls[3]?.name, 'mcp__jira__get_issue');
    assert.deepEqual(trace.usage, { inputTokens: 40, cacheReadTokens: 60, cacheWriteTokens: 0, outputTokens: 5 });
    assert.equal(trace.coverage.unrecognized, 0);
  });

  it('строгое декодирование обёртки: только одинарные кавычки с экранированием и без хвоста', () => {
    assert.equal(decodeShellWrapper(`/bin/zsh -lc 'echo '\\''a b'\\'''`), "echo 'a b'");
    assert.equal(decodeShellWrapper(`/bin/sh -c 'ls'`), 'ls');
    assert.equal(decodeShellWrapper(`bash -c 'ls'`), 'ls');
    assert.equal(decodeShellWrapper(`/opt/homebrew/bin/bash -c 'ls'`), 'ls');
    for (const refused of [
      `/bin/sh -c 'cat f'; touch 'marker'`,
      `/bin/sh -c "cat f"`,
      `/bin/sh -c 'cat f`,
      `/bin/sh -c 'cat f' x`,
      `/bin/sh -c 'a'b'`,
      `/bin/fish -c 'ls'`,
      `/bin/sh -x -c 'ls'`,
      'ls -la',
      `deploy;/bin/sh -c 'cat f'`,
      `deploy && /bin/sh -c 'cat f'`,
      `deploy&&/bin/sh -c 'cat f'`,
      `$(deploy)/bin/sh -c 'cat f'`,
      `x|/bin/sh -c 'cat f'`,
    ]) {
      assert.equal(decodeShellWrapper(refused), undefined, refused);
    }
  });

  it('обёртка оболочки снимается и при кавычках внутри команды', () => {
    assert.equal(unwrapShell(`/bin/zsh -lc 'echo '\\''a b'\\'''`), "echo 'a b'");
    assert.equal(unwrapShell('/bin/bash -lc "echo \\"x\\""'), 'echo "x"');
    assert.equal(unwrapShell('ls -la'), 'ls -la');
  });
});

describe('session-optimize: попытки и неизвестный формат', () => {
  it('поток без распознанного формата даёт пустой трейс формата unsupported', () => {
    const trace = traceFromStreams([{ attempt: 1, text: 'просто текст\nещё строка\n{"kind":"чужое"}\n' }]);

    assert.equal(trace.format, 'unsupported');
    assert.equal(trace.calls.length, 0);
    assert.deepEqual(trace.coverage, { recognized: 0, service: 0, unrecognized: 3, unrecognizedShare: 1 });
  });

  it('трейс собирается из stdout.log и stdout.<n>.log каждой попытки', () => {
    const dir = join(tempDir('optimize-trace-'), '01-write');
    mkdirSync(dir, { recursive: true });
    const attempt = (id: string, command: string): string =>
      stream([{ type: 'system', subtype: 'init' }, assistant({ id, tools: [{ id: `call-${id}`, name: 'Bash', input: { command } }] })]);
    writeFileSync(join(dir, 'stdout.log'), attempt('m1', 'первая'));
    writeFileSync(join(dir, 'stdout.2.log'), attempt('m2', 'вторая'));
    writeFileSync(join(dir, 'stderr.log'), 'шум');

    const trace = buildStepTrace(dir);

    assert.equal(trace.attempts, 2);
    assert.deepEqual(trace.calls.map((call) => [call.i, call.attempt, call.turn, call.inputSummary]), [
      [0, 1, 1, 'первая'],
      [1, 2, 2, 'вторая'],
    ]);
  });
});
