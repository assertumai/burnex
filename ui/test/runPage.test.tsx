import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import type { Context } from 'cordis';

import type { GraphNode, RunSnapshot } from '../src/api';
import { JobGraph, neighbourNode } from '../src/components/JobGraph';
import { Transcript, transcriptStart, TRANSCRIPT_CHUNK } from '../src/components/StepOutput';
import { RunTimeline } from '../src/components/RunTimeline';
import { mergeToolOutcomes, parseTranscript } from '../src/transcript';
import { LogViewer } from '../src/components/LogViewer';
import { appendLog, EMPTY_LOG } from '../src/logView';
import { RunDetail } from '../src/pages/RunDetail';
import { bindRouterKernel } from '../src/router';
import { AWAITING, job, snapshot, step } from './support/run';

const TABLE = [
  { id: 'r-runs', path: '/runs', target: { kind: 'screen', id: 'screen-runs' } },
  { id: 'r-run', path: '/runs/:projectKey/:runId', target: { kind: 'screen', id: 'screen-run' } },
];
bindRouterKernel({ routes: { get: () => ({ table: TABLE }) } } as unknown as Context);

/**
 * Страница прогона (`ui-dashboard`): хлебные крошки, шапка со сводкой и
 * шкалами бюджета, полоса отказа, карточка решения на месте, выбранный шаг с
 * раскрытым выводом. Щелчков у витрины в тестах нет — проверяется первое
 * состояние статическим рендером; решения выбора — в `runView.test.tsx`.
 */

const NOW = Date.parse('2026-01-01T00:10:00.000Z');

function render(current: RunSnapshot): string {
  return renderToStaticMarkup(
    <RunDetail projectKey="proj" runId={current.runId} snapshot={current} navigate={() => undefined} now={NOW} />,
  );
}

function node(id: string, column: number, row: number, status?: GraphNode['status']): GraphNode {
  return { id, column, row, needs: [], on: 'success', conditional: false, blockedBy: [], ...(status === undefined ? {} : { status }) };
}

describe('страница прогона: навигация', () => {
  it('хлебные крошки ведут на список прогонов, а не на главную, и называют пайплайн и прогон', () => {
    const html = render(snapshot());
    assert.match(html, /<nav[^>]*aria-label="Breadcrumb"/);
    assert.match(html, /<a[^>]*href="\/runs"[^>]*>Runs<\/a>/);
    // Имя пайплайна — с полным текстом в подсказке: длинное сокращается многоточием.
    assert.match(html, /<li class="run-crumb-pipeline" title="demo"><span>demo<\/span><\/li>/);
    assert.match(html, /<li aria-current="page"[^>]*>ab12cd<\/li>/);
    assert.doesNotMatch(html, /Back to runs/);
    assert.doesNotMatch(html, /href="\/"/);
  });

  it('пока снимка нет, крошки уже на месте', () => {
    const html = renderToStaticMarkup(
      <RunDetail projectKey="proj" runId="20260101-000000-ab12cd" snapshot={undefined} navigate={() => undefined} />,
    );
    assert.match(html, /aria-label="Breadcrumb"/);
    assert.match(html, /Loading…/);
  });
});

describe('страница прогона: шапка', () => {
  it('состояние названо словом со значком, и смена состояния объявляется живой областью', () => {
    const html = render(snapshot({ status: 'success', startedAt: '2026-01-01T00:00:00.000Z', finishedAt: '2026-01-01T00:02:00.000Z' }));
    assert.match(html, /class="sc-status sc-status--success"[^>]*>.*?Succeeded</s);
    assert.match(html, /role="status"[^>]*>Run status: Succeeded</);
  });

  it('у идущего прогона время считается до «сейчас»; есть переключатель слежения', () => {
    const html = render(snapshot({ alive: true, startedAt: '2026-01-01T00:00:00.000Z' }));
    assert.match(html, /<dt>Elapsed<\/dt><dd>10m<\/dd>/);
    assert.match(html, /<button[^>]*aria-pressed="true"[^>]*>.*?Following<\/button>/s);
  });

  it('у завершённого прогона слежения нет, а время — длительность', () => {
    const html = render(snapshot({ status: 'success', startedAt: '2026-01-01T00:00:00.000Z', finishedAt: '2026-01-01T00:02:00.000Z' }));
    assert.match(html, /<dt>Duration<\/dt><dd>2m<\/dd>/);
    assert.doesNotMatch(html, /Following/);
  });

  it('расход берётся из бюджета; оценка стоимости названа словом', () => {
    const html = render(
      snapshot({
        startedAt: '2026-01-01T00:00:00.000Z',
        budget: { tokensUsed: 12_345, costUsedUsd: 1.5, costSource: 'catalog', wallclockMs: 1_000, asOf: '2026-01-01T00:09:00.000Z', ticking: false },
      }),
    );
    assert.match(html, /<dt>Cost<\/dt>/);
    assert.match(html, /<dt>Tokens<\/dt><dd>12\.3k<\/dd>/);
    assert.match(html, /estimate/);
  });

  it('прогон без расходов и без предела стоимости не показывает «$0.0000»', () => {
    const free = render(
      snapshot({
        startedAt: '2026-01-01T00:00:00.000Z',
        budget: { tokensUsed: 0, costUsedUsd: 0, wallclockMs: 1_000, asOf: '2026-01-01T00:09:00.000Z', ticking: false },
      }),
    );
    assert.doesNotMatch(free, /<dt>Cost<\/dt>/);
    const capped = render(
      snapshot({
        startedAt: '2026-01-01T00:00:00.000Z',
        budget: { tokensUsed: 0, costUsedUsd: 0, costLimitUsd: 1, wallclockMs: 1_000, asOf: '2026-01-01T00:09:00.000Z', ticking: false },
      }),
    );
    // Объявленный предел показан шкалой, и число строкой её не повторяет.
    assert.doesNotMatch(capped, /<dt>Cost<\/dt>/);
    assert.match(capped, /aria-label="Cost budget"/);
  });

  it('шкалы бюджета: числа, доля и слово состояния у потолка', () => {
    const html = render(
      snapshot({
        startedAt: '2026-01-01T00:00:00.000Z',
        budget: {
          tokensUsed: 90_000,
          tokensLimit: 100_000,
          wallclockMs: 60_000,
          wallclockLimitMs: 600_000,
          asOf: '2026-01-01T00:09:00.000Z',
          ticking: false,
        },
      }),
    );
    assert.equal((html.match(/role="meter"/g) ?? []).length, 2);
    assert.match(html, /aria-label="Tokens budget"[^>]*aria-valuenow="90"/);
    assert.match(html, /budget-meter state-near/);
    assert.match(html, /near limit/);
    assert.match(html, /aria-label="Time budget"[^>]*aria-valuenow="10"/);
  });

  it('без объявленного бюджета шкал нет — и лишней строки о них тоже', () => {
    const html = render(
      snapshot({
        startedAt: '2026-01-01T00:00:00.000Z',
        budget: { tokensUsed: 10, wallclockMs: 1_000, asOf: '2026-01-01T00:09:00.000Z', ticking: false },
      }),
    );
    assert.doesNotMatch(html, /role="meter"/);
    assert.doesNotMatch(html, /budget-meter/);
  });

  it('«запустить снова» есть у завершённого прогона с известным запуском и нет у идущего', () => {
    const launch = { pipeline: 'burnex.yml', inputs: { target: 'x' } };
    assert.match(render(snapshot({ status: 'success', launch })), /Run again/);
    assert.doesNotMatch(render(snapshot({ alive: true, launch })), /Run again/);
    assert.doesNotMatch(render(snapshot({ status: 'success' })), /Run again/);
  });

  it('одно главное действие на состояние: у успешного — «Run again», у упавшего — возобновление', () => {
    const launch = { pipeline: 'burnex.yml', inputs: { target: 'x' } };
    const primaries = (html: string): readonly string[] =>
      [...html.matchAll(/sc-button--primary[^>]*>(?:<svg.*?<\/svg>)?([^<]*)</gs)].map((match) => match[1] ?? '');
    assert.deepEqual(primaries(render(snapshot({ status: 'success', launch }))), ['Run again']);
    const failedRun = snapshot({
      status: 'failed',
      launch,
      failure: { kind: 'failed', job: 'build' },
      jobs: [job('build', { status: 'failed', steps: [step('test', { status: 'failed' })] })],
    });
    assert.deepEqual(primaries(render(failedRun)), ['Resume from build']);
  });
});

describe('страница прогона: полоса отказа', () => {
  const failed = snapshot({
    status: 'failed',
    failure: {
      kind: 'failed',
      job: 'build',
      step: 'test',
      reason: 'код возврата 2',
      cause: 'expect_failed',
      check: { predicate: 'exit_code', actual: 2, expected: 0 },
      attempts: 3,
      tail: { stream: 'stderr', lines: ['\u001b[31mAssertionError\u001b[0m: expected 1', 'at test.js:4'] },
    },
    resume: { command: 'burnex resume ab12cd --from build', blockedBy: 'build' },
    jobs: [
      job('prep', { status: 'success', steps: [step('lint', { status: 'success' })] }),
      job('build', { status: 'failed', steps: [step('compile', { status: 'success' }), step('test', { status: 'failed', reason: 'код возврата 2', cause: 'expect_failed' })] }),
    ],
  });

  it('называет причину по-английски, место, текст движка и хвост вывода без управляющих последовательностей', () => {
    const html = render(failed);
    assert.match(html, /role="alert"/);
    assert.match(html, /id="run-failure-title"[^>]*>Exited with code 2/);
    assert.match(html, />build › test<\/button>/);
    assert.match(html, /after 3 attempts/);
    assert.match(html, /код возврата 2/);
    assert.match(html, /Last 2 lines of stderr/);
    assert.match(html, /AssertionError: expected 1\nat test\.js:4/);
    assert.doesNotMatch(html, /\u001b/);
  });

  it('главное действие — возобновить; команда CLI копируется тихой кнопкой', () => {
    const html = render(failed);
    assert.match(html, /sc-button--primary[^>]*>.*?Resume from build</s);
    assert.match(html, /Copy CLI command/);
    assert.match(html, /burnex resume ab12cd --from build/);
  });

  it('упавший шаг выбран сам, и его вывод раскрыт без щелчка', () => {
    const html = render(failed);
    assert.match(html, /aria-current="step"[^>]*>.*?<span class="step-row-name">test<\/span>/s);
    assert.equal((html.match(/aria-current="step"/g) ?? []).length, 1);
    assert.match(html, /class="step-output/);
    assert.match(html, /class="step-failure-headline">Exited with code 2</);
  });

  it('у прогона без отказа полосы нет', () => {
    assert.doesNotMatch(render(snapshot({ status: 'success' })), /run-failure/);
  });

  it('оборванный прогон: полоса говорит, что процесса нет, и собирает команду сама', () => {
    const html = render(
      snapshot({
        abandoned: true,
        failure: { kind: 'interrupted', job: 'build' },
        jobs: [job('build', { status: 'running', steps: [step('test')] })],
      }),
    );
    assert.match(html, /Interrupted — the engine process stopped/);
    assert.match(html, /while build was running/);
    // Шаг, который шёл, назван оборванным, и его вывод — тот, что успел записаться.
    assert.match(html, /The engine process stopped while this step was running/);
    assert.match(html, /class="step-output"/);
    assert.match(html, /burnex resume ab12cd --from build/);
    assert.match(html, />Interrupted</);
  });

  it('оборванная работа на графе серая, как отменённая, а не красная', () => {
    const html = render(
      snapshot({
        abandoned: true,
        failure: { kind: 'interrupted', job: 'build' },
        graph: { nodes: [node('build', 0, 0, 'failed')], edges: [], columns: 1 },
        jobs: [job('build', { status: 'running', steps: [step('test')] })],
      }),
    );
    assert.match(html, /class="node status-canceled/);
    assert.doesNotMatch(html, /class="node status-failed/);
  });
});

describe('страница прогона: отказ не повторяется, пропуск и сервисы', () => {
  it('упавший шаг ссылается на полосу отказа и не повторяет текст движка', () => {
    const html = render(
      snapshot({
        status: 'failed',
        failure: { kind: 'failed', job: 'build', step: 'test', reason: 'код возврата 2', cause: 'expect_failed', check: { predicate: 'exit_code', actual: 2, expected: 0 } },
        jobs: [job('build', { status: 'failed', steps: [step('test', { status: 'failed', reason: 'код возврата 2', cause: 'expect_failed' })] })],
      }),
    );
    assert.match(html, /see the failure summary above/);
    // Текст движка — один раз, в полосе, под раскрытием «Engine message».
    assert.equal((html.match(/код возврата 2/g) ?? []).length, 1);
    assert.match(html, /<details class="engine-message run-failure-engine"/);
  });

  it('прогон, где всё пропущено условиями, назван «Nothing ran», а не успехом', () => {
    const html = render(
      snapshot({
        status: 'success',
        allSkipped: true,
        finishedAt: '2026-01-01T00:00:01.000Z',
        jobs: [job('docs', { status: 'skipped', reason: 'if: inputs.docs', steps: [step('build')] })],
      }),
    );
    assert.match(html, /Nothing ran — every job was skipped by its conditions/);
    assert.match(html, /class="sc-status sc-status--skipped"/);
    assert.doesNotMatch(html, />Succeeded</);
  });

  it('сервисы работы — тихой строкой: адрес ссылкой, пока сервис отвечает, и вывод', () => {
    const service = {
      name: 'search',
      state: 'ready' as const,
      url: 'http://127.0.0.1:7900',
      port: 7900,
      startedAt: '2026-01-01T00:00:00.000Z',
      readyAt: '2026-01-01T00:00:02.000Z',
      logs: [{ name: 'stdout.log', path: 'jobs/index/services/search/stdout.log', bytes: 12 }],
    };
    const live = render(snapshot({ alive: true, jobs: [job('index', { status: 'running', services: [service], steps: [step('crawl')] })] }));
    assert.match(live, /<details class="run-job-services">/);
    assert.match(live, /<a class="run-job-service-url mono" href="http:\/\/127\.0\.0\.1:7900"/);
    assert.match(live, /stdout\.log/);

    const done = render(
      snapshot({
        status: 'failed',
        jobs: [job('index', { status: 'failed', services: [{ ...service, state: 'exited', exitCode: 1, signal: null }], steps: [step('crawl')] })],
      }),
    );
    // Сервис, вышедший сам, раскрывает раздел; ссылки на мёртвый адрес нет.
    assert.match(done, /<details class="run-job-services" open="">/);
    assert.match(done, /exit code 1/);
    assert.doesNotMatch(done, /<a class="run-job-service-url/);
  });
});

describe('страница прогона: решение на месте', () => {
  const waiting = snapshot({
    alive: true,
    jobs: [
      job('prep', { status: 'success', steps: [step('lint', { status: 'success' })] }),
      job('gate', { status: 'running', steps: [step('ask', { kind: 'plugin', pluginKindName: 'decision', awaiting: AWAITING })] }),
    ],
  });

  it('карточка решения стоит на странице прогона — с вопросом и объявленными исходами', () => {
    const html = render(waiting);
    assert.match(html, /id="run-gate"/);
    assert.match(html, /Apply the change\?/);
    assert.equal((html.match(/role="radio"/g) ?? []).length, 3);
    assert.match(html, />Needs input</);
    assert.doesNotMatch(html, /Go to decisions/);
  });

  it('ждущий шаг выбран сам и ссылается на карточку', () => {
    const html = render(waiting);
    assert.match(html, /aria-current="step"[^>]*>.*?<span class="step-row-name">ask<\/span>/s);
    assert.match(html, /href="#run-gate"/);
  });

  it('у завершённого прогона карточки нет, даже если запись ожидания осталась в журнале', () => {
    const { alive: _alive, ...finished } = waiting;
    assert.doesNotMatch(render({ ...finished, status: 'canceled' }), /id="run-gate"/);
  });
});

describe('страница прогона: идущий шаг', () => {
  it('выбран первый шаг без записи, он назван идущим', () => {
    const html = render(
      snapshot({
        alive: true,
        jobs: [job('build', { status: 'running', steps: [step('compile', { status: 'success' }), step('test'), step('pack')] })],
      }),
    );
    assert.match(html, /aria-current="step"[^>]*>.*?<span class="step-row-name">test<\/span>/s);
    assert.match(html, /aria-label="Running"/);
  });
});

describe('граф работ: клавиатура', () => {
  const nodes = [node('a', 0, 0, 'success'), node('b', 1, 0, 'failed'), node('c', 1, 1), node('d', 2, 0)];
  const graph = { nodes, edges: [], columns: 3 };

  it('узлы фокусируемы, названы и сообщают выбор', () => {
    const html = renderToStaticMarkup(
      <JobGraph graph={graph} selected="b" onSelect={() => undefined} subtitle={(item) => item.status ?? 'not started'} />,
    );
    assert.equal((html.match(/role="button"/g) ?? []).length, 4);
    assert.equal((html.match(/tabindex="0"/g) ?? []).length, 4);
    assert.match(html, /aria-pressed="true" aria-label="Job b, failed"/);
    assert.match(html, /aria-pressed="false" aria-label="Job a, success"/);
  });

  it('граф без выбора — не набор кнопок', () => {
    const html = renderToStaticMarkup(<JobGraph graph={graph} />);
    assert.doesNotMatch(html, /role="button"/);
  });

  it('стрелки ведут к соседней работе по колонкам и рядам', () => {
    assert.equal(neighbourNode(nodes, nodes[0]!, 'ArrowRight')?.id, 'b');
    assert.equal(neighbourNode(nodes, nodes[1]!, 'ArrowDown')?.id, 'c');
    assert.equal(neighbourNode(nodes, nodes[2]!, 'ArrowUp')?.id, 'b');
    assert.equal(neighbourNode(nodes, nodes[2]!, 'ArrowRight')?.id, 'd');
    assert.equal(neighbourNode(nodes, nodes[3]!, 'ArrowLeft')?.id, 'b');
    assert.equal(neighbourNode(nodes, nodes[0]!, 'ArrowLeft'), undefined);
    assert.equal(neighbourNode(nodes, nodes[0]!, 'Tab'), undefined);
  });

  it('состояние работы в графе несёт значок, а не один цвет', () => {
    const html = renderToStaticMarkup(
      <JobGraph graph={graph} onSelect={() => undefined} tone={(item) => (item.status === 'failed' ? 'failed' : undefined)} />,
    );
    assert.match(html, /tone-failed/);
  });
});

describe('вывод шага: вид', () => {
  it('просмотрщик показывает номера строк, счёт строк, поиск, перенос и копирование', () => {
    const buffer = appendLog(EMPTY_LOG, 'first\n\u001b[32msecond\u001b[0m\n');
    const html = renderToStaticMarkup(<LogViewer buffer={buffer} label="stdout" live={false} />);
    assert.match(html, /role="log"/);
    assert.match(html, /aria-label="stdout"/);
    assert.match(html, /2 lines/);
    assert.match(html, /type="search"/);
    assert.match(html, /aria-pressed="(true|false)"[^>]*>Wrap</);
    assert.match(html, /aria-label="Copy"/);
    assert.match(html, /class="log-n"[^>]*>1</);
    assert.match(html, /class="ansi-2"[^>]*>second</);
  });

  it('отброшенное начало названо словами', () => {
    const html = renderToStaticMarkup(<LogViewer buffer={{ lines: ['x'], partial: false, first: 41 }} label="stdout" live={false} />);
    assert.match(html, /Output truncated — showing the last 1 lines; the first 40 were dropped/);
  });

  it('длинный ход показан хвостом, расширяемым кусками', () => {
    assert.equal(transcriptStart(50, 0), 0);
    assert.equal(transcriptStart(1_000, 0), 1_000 - TRANSCRIPT_CHUNK);
    assert.equal(transcriptStart(1_000, 2), 1_000 - 3 * TRANSCRIPT_CHUNK);
  });
});

describe('ход агента: реплики и вызовы', () => {
  const lines = [
    { type: 'system', subtype: 'init', model: 'claude-sonnet' },
    { type: 'assistant', message: { content: [{ type: 'thinking', thinking: 'plan' }, { type: 'text', text: 'Reading **files**' }] } },
    { type: 'assistant', message: { content: [{ type: 'tool_use', id: 't1', name: 'Read', input: { file_path: 'a.ts' } }] } },
    { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 't1', content: 'x' }] } },
    { type: 'assistant', message: { content: [{ type: 'tool_use', id: 't2', name: 'Read', input: { file_path: 'b.ts' } }] } },
    { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 't2', content: 'y' }] } },
    { type: 'assistant', message: { content: [{ type: 'text', text: 'Done' }] } },
    { type: 'result', subtype: 'success', result: 'All good' },
  ];
  const entries = mergeToolOutcomes(parseTranscript(lines.map((line) => JSON.stringify(line)).join('\n') + '\n').entries);

  it('реплика — Markdown, размышление свёрнуто, подряд идущие вызовы — группой, ход — по репликам', () => {
    const html = renderToStaticMarkup(<Transcript entries={entries} live={false} facts={{ tokens: 1500, costUsd: 0.02 }} />);
    assert.match(html, /claude-sonnet · 2 turns · 2 tool calls · 1\.5k tokens/);
    assert.match(html, /<strong>files<\/strong>/);
    assert.match(html, /<details class="tr-thinking"><summary>Thinking<\/summary>/);
    assert.match(html, /class="tr-tool-name">Read<\/span><span class="tr-count">× 2<\/span><span class="tr-tool-arg">a\.ts, b\.ts</);
    assert.equal((html.match(/class="tr-turn"/g) ?? []).length, 2);
    assert.match(html, /aria-label="Result"/);
    assert.match(html, /aria-pressed="true"[^>]*>Normal</);
  });

  it('служебные записи потока на обычной плотности скрыты, а итог, повторяющий последнюю реплику, не дублируется', () => {
    const real = [
      { type: 'system', subtype: 'init', model: 'haiku' },
      { type: 'system', subtype: 'thinking_tokens', estimated_tokens: 50 },
      { type: 'assistant', message: { content: [{ type: 'text', text: 'Two facts.' }] } },
      { type: 'rate_limit_event', rate_limit_info: { status: 'allowed' } },
      { type: 'system', subtype: 'post_turn_summary', status_category: 'completed' },
      { type: 'result', subtype: 'success', result: 'Two facts.' },
    ];
    const parsed = parseTranscript(real.map((line) => JSON.stringify(line)).join('\n') + '\n').entries;
    const html = renderToStaticMarkup(<Transcript entries={parsed} live={false} />);
    assert.match(html, /Two facts\./);
    assert.doesNotMatch(html, /rate_limit_event|thinking_tokens|post_turn_summary/);
    assert.doesNotMatch(html, /aria-label="Result"/);
    assert.equal((html.match(/class="tr-turn"/g) ?? []).length, 1);
  });
});

describe('шкала времени прогона', () => {
  it('строка на работу с длительностью; не начатые названы числом', () => {
    const html = renderToStaticMarkup(
      <RunTimeline
        run={snapshot({
          startedAt: '2026-01-01T00:00:00.000Z',
          jobs: [
            job('build', {
              status: 'success',
              startedAt: '2026-01-01T00:00:00.000Z',
              finishedAt: '2026-01-01T00:02:00.000Z',
              steps: [step('compile', { status: 'success', startedAt: '2026-01-01T00:00:00.000Z', finishedAt: '2026-01-01T00:02:00.000Z' })],
            }),
            job('deploy'),
          ],
        })}
        now={NOW}
        selected="build"
      />,
    );
    assert.match(html, /class="timeline-job-name">build</);
    assert.match(html, /class="timeline-job-time">2m</);
    assert.match(html, /title="compile · 2m · succeeded"/);
    assert.match(html, /1 job has not started/);
  });
});
