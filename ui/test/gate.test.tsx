import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import type { Context } from 'cordis';

import type { AwaitingDecision, EvidenceItem, Overview, RunOverview } from '../src/api';
import { Markdown } from '../src/components/Markdown';
import { parseMarkdown } from '../src/markdown';
import { GateCard } from '../src/components/GateCard';
import {
  EMPTY_GATE_DRAFT,
  deadlineView,
  decisionPayload,
  effectConsequence,
  gateBlocker,
  evidenceView,
  fitScale,
  gateRows,
  rawFileUrl,
  reasonLabel,
  safeLinkUrl,
  submitLabel,
  decidedText,
  roundText,
  waitingText,
} from '../src/gate';
import { Decisions } from '../src/pages/Decisions';
import { bindRouterKernel } from '../src/router';
import { AWAITING } from './support/run';

const TABLE = [{ id: 'r-run', path: '/runs/:projectKey/:runId', target: { kind: 'screen', id: 'screen-run' } }];
bindRouterKernel({ routes: { get: () => ({ table: TABLE }) } } as unknown as Context);

/**
 * Карточка ожидания решения (`user-decision-steps`): одна на страницу прогона
 * и на экран «Решения». Правила — чистыми функциями (`gate.ts`), вид первого
 * состояния — статическим рендером.
 */

const NOW = Date.parse('2026-01-01T00:06:00.000Z');

function run(overrides: Partial<RunOverview> = {}): RunOverview {
  return {
    runId: '20260101-000000-ab12cd',
    shortId: 'ab12cd',
    pipeline: 'demo',
    status: 'running',
    running: true,
    abandoned: false,
    swept: false,
    filesGone: false,
    unreadable: false,
    ...overrides,
  };
}

describe('user-decision-steps: очередь решений', () => {
  it('самое давнее ожидание первым, по всем проектам', () => {
    const overview: Overview = {
      generatedAt: '2026-01-01T00:00:00.000Z',
      projects: [
        { key: 'a', runs: [run({ runId: 'new', awaiting: [{ ...AWAITING, since: '2026-01-01T00:05:00.000Z' }] })] },
        {
          key: 'b',
          path: '/work/b',
          runs: [
            run({ runId: 'old', awaiting: [{ ...AWAITING, since: '2026-01-01T00:01:00.000Z' }] }),
            run({ runId: 'mid', awaiting: [{ ...AWAITING, since: '2026-01-01T00:03:00.000Z' }] }),
          ],
        },
      ],
    };
    const rows = gateRows(overview);
    assert.deepEqual(rows.map((row) => row.run.runId), ['old', 'mid', 'new']);
    assert.equal(rows[0]?.projectPath, '/work/b');
  });

  it('ожидания одного мига остаются в порядке обзора', () => {
    const overview: Overview = {
      generatedAt: '2026-01-01T00:00:00.000Z',
      projects: [{ key: 'a', runs: [run({ runId: 'x', awaiting: [AWAITING] }), run({ runId: 'y', awaiting: [AWAITING] })] }],
    };
    assert.deepEqual(gateRows(overview).map((row) => row.run.runId), ['x', 'y']);
  });

  it('сколько ожидание стоит — словами; будущее начало не даёт отрицательного', () => {
    assert.equal(waitingText('2026-01-01T00:00:00.000Z', NOW), 'waiting 6m');
    assert.equal(waitingText('2026-01-01T00:10:00.000Z', NOW), 'waiting 0s');
    assert.equal(waitingText('не дата', NOW), 'waiting');
  });
});

describe('user-decision-steps: срок ожидания', () => {
  it('без срока строки нет', () => {
    assert.equal(deadlineView(AWAITING, NOW), undefined);
  });

  it('называет исход, который движок применит сам, и сколько до этого осталось', () => {
    const view = deadlineView({ ...AWAITING, deadline: '2026-01-01T01:06:00.000Z', on_expire: 'deny' }, NOW);
    assert.equal(view?.urgent, false);
    assert.match(view?.text ?? '', /“Reject” applies automatically in 1h/);
  });

  it('близкий и прошедший срок помечены срочными', () => {
    const soon = deadlineView({ ...AWAITING, deadline: '2026-01-01T00:10:00.000Z', on_expire: 'deny' }, NOW);
    assert.equal(soon?.urgent, true);
    const passed = deadlineView({ ...AWAITING, deadline: '2026-01-01T00:01:00.000Z' }, NOW);
    assert.deepEqual(passed, { text: 'deadline passed — the engine decides', urgent: true });
  });
});

describe('user-decision-steps: допуск отправки и тело запроса', () => {
  it('без выбранного исхода отправить нельзя', () => {
    assert.equal(gateBlocker(AWAITING, EMPTY_GATE_DRAFT), 'Choose an outcome');
    assert.equal(decisionPayload('proj/run', AWAITING, EMPTY_GATE_DRAFT), undefined);
  });

  it('продолжение отправляется без причины; комментарий необязателен и уходит, когда набран', () => {
    assert.equal(gateBlocker(AWAITING, { outcome: 'approve', reason: '', from: '' }), undefined);
    assert.deepEqual(decisionPayload('proj/run', AWAITING, { outcome: 'approve', reason: '  ', from: '' }), {
      run: 'proj/run',
      outcome: 'approve',
      step: 'gate/ask',
    });
    assert.deepEqual(decisionPayload('proj/run', AWAITING, { outcome: 'approve', reason: ' looks fine ', from: '' }), {
      run: 'proj/run',
      outcome: 'approve',
      step: 'gate/ask',
      reason: 'looks fine',
    });
  });

  it('отклонение требует причину', () => {
    assert.equal(gateBlocker(AWAITING, { outcome: 'deny', reason: '  ', from: '' }), 'A reason is required to reject');
    assert.deepEqual(decisionPayload('proj/run', AWAITING, { outcome: 'deny', reason: 'not ready', from: '' }), {
      run: 'proj/run',
      outcome: 'deny',
      step: 'gate/ask',
      reason: 'not ready',
    });
  });

  it('перезапуск требует шаг; чужому исходу точка перезапуска не уходит', () => {
    assert.equal(gateBlocker(AWAITING, { outcome: 'redo', reason: '', from: '' }), 'Choose the step to restart from');
    assert.deepEqual(decisionPayload('proj/run', AWAITING, { outcome: 'redo', reason: '', from: 'prep/build' }), {
      run: 'proj/run',
      outcome: 'redo',
      step: 'gate/ask',
      from: 'prep/build',
    });
    assert.equal(decisionPayload('proj/run', AWAITING, { outcome: 'approve', reason: '', from: 'prep/build' })?.from, undefined);
  });

  it('подписи называют исход и то, обязательна ли причина', () => {
    assert.equal(submitLabel(AWAITING, EMPTY_GATE_DRAFT), 'Submit decision');
    assert.equal(submitLabel(AWAITING, { outcome: 'deny', reason: '', from: '' }), 'Submit: Reject');
    assert.equal(reasonLabel('reject'), 'Why reject? (required)');
    assert.equal(reasonLabel('restart'), 'What should change? (optional)');
    assert.equal(reasonLabel('continue'), 'Note (optional)');
    assert.match(effectConsequence('reject'), /canceled/);
  });
});

describe('user-decision-steps: карточка решения', () => {
  const card = (props: Partial<Parameters<typeof GateCard>[0]> = {}): string =>
    renderToStaticMarkup(<GateCard address="proj/run" awaiting={AWAITING} context="step gate/ask" now={NOW} {...props} />);

  it('показывает вопрос, сколько ожидание стоит и исходы с эффектом каждого', () => {
    const html = card();
    assert.match(html, /Apply the change\?/);
    assert.match(html, /waiting 6m/);
    assert.match(html, /role="radiogroup"/);
    assert.equal((html.match(/role="radio"/g) ?? []).length, 3);
    assert.match(html, />Approve</);
    assert.match(html, /the run goes on to the next step/);
    assert.match(html, /the run is canceled/);
    assert.match(html, /starts again from a step you pick/);
  });

  it('пока исход не выбран, отправка выключена и названа причина', () => {
    const html = card();
    assert.match(html, /<button[^>]*gate-submit[^>]*disabled/);
    assert.match(html, /Choose an outcome/);
  });

  it('выбранное отклонение требует причину и называет это в подписи поля', () => {
    const html = card({ initialDraft: { outcome: 'deny', reason: '', from: '' } });
    assert.match(html, /Why reject\? \(required\)/);
    assert.match(html, /aria-checked="true"/);
    assert.match(html, /<button[^>]*gate-submit[^>]*disabled/);
    assert.match(html, /Submit: Reject/);
  });

  it('выбранное продолжение отправляется без причины', () => {
    const html = card({ initialDraft: { outcome: 'approve', reason: '', from: '' } });
    assert.match(html, /Note \(optional\)/);
    assert.doesNotMatch(html, /<button[^>]*gate-submit[^>]*disabled/);
  });

  it('перезапуск предлагает точки демона с его подписями, без адресов и статусов движка', () => {
    const html = card({ initialDraft: { outcome: 'redo', reason: '', from: '' } });
    assert.match(html, /Restart from/);
    assert.match(html, /What should change\? \(optional\)/);
    assert.doesNotMatch(html, /\(success\)/);
  });

  it('без точек демона перезапуск не выбрать — карточка говорит это словами', () => {
    const { restart_targets: _targets, ...bare } = AWAITING;
    const html = renderToStaticMarkup(
      <GateCard address="proj/run" awaiting={bare} context="step gate/ask" now={NOW} initialDraft={{ outcome: 'redo', reason: '', from: '' }} />,
    );
    assert.match(html, /offers no step to restart from/);
    assert.match(html, /No step can be restarted from here/);
  });

  it('принятое решение — подписью исхода, без имён движка; имена — в подсказке', () => {
    const fields = { outcomes: { stop: { effect: 'reject', label: 'Stop' }, go: 'continue' } };
    const stop = decidedText({ outcome: 'stop', effect: 'reject', by: 'user' }, fields);
    assert.equal(stop.text, 'You chose Stop');
    assert.match(stop.details, /outcome: stop · effect: reject/);
    assert.equal(decidedText({ outcome: 'go_on', effect: 'continue', by: 'deadline' }, fields).text, 'Go on was applied when the deadline passed');
    assert.equal(
      decidedText({ outcome: 'redo', effect: 'restart', by: 'user', restart_from: 'build/render' }, undefined).text,
      'You chose Redo · restarted from build › render',
    );
  });

  it('оборванный прогон: карточка называет команду возобновления', () => {
    const html = card({ abandoned: { shortId: 'ab12cd' } });
    assert.match(html, /process is not responding/);
    assert.match(html, /burnex resume ab12cd --from gate\/ask/);
  });

  it('у карточки есть живая область для итога отправки', () => {
    assert.match(card(), /role="status"/);
  });
});

describe('decision.choices: варианты на карточке', () => {
  const CHOOSY: AwaitingDecision = {
    ...AWAITING,
    choices: [
      { id: 'neon', label: 'Neon Drift', description: 'Fast arcade racing in neon city lights' },
      { id: 'moss' },
    ],
  };
  const card = (draft = EMPTY_GATE_DRAFT, awaiting: AwaitingDecision = CHOOSY): string =>
    renderToStaticMarkup(
      <GateCard address="proj/run" awaiting={awaiting} context="step gate/ask" now={NOW} initialDraft={draft} />,
    );

  it('у ожидания без вариантов на карточке их нет вовсе', () => {
    assert.doesNotMatch(card(EMPTY_GATE_DRAFT, AWAITING), /gate-choice/);
    assert.doesNotMatch(card(EMPTY_GATE_DRAFT, AWAITING), /aria-label="Options"/);
  });

  it('варианты — радиогруппа над исходами: подпись, пояснение, id без подписи', () => {
    const html = card();
    const options = html.indexOf('aria-label="Options"');
    const outcomes = html.indexOf('aria-label="Outcome"');
    assert.ok(options !== -1 && options < outcomes, 'варианты стоят над исходами');
    assert.equal((html.match(/class="gate-choice[ "]/g) ?? []).length, 2);
    assert.match(html, />Neon Drift</);
    assert.match(html, /Fast arcade racing/);
    assert.match(html, />moss</);
  });

  it('продолжение без варианта не отправляется; с вариантом — отправляется и называет его', () => {
    const blocked = card({ outcome: 'approve', reason: '', from: '' });
    assert.match(blocked, /<button[^>]*gate-submit[^>]*disabled/);
    assert.match(blocked, /Pick one of the options/);

    const ready = card({ outcome: 'approve', reason: '', from: '', choice: 'neon' });
    assert.doesNotMatch(ready, /<button[^>]*gate-submit[^>]*disabled/);
    assert.match(ready, /Submit: Approve — Neon Drift/);
    assert.match(ready, /class="gate-choice checked"[^>]*aria-checked="true"|aria-checked="true"[^>]*class="gate-choice checked"/);
  });

  it('вариант уходит только с продолжением; отклонению он не нужен', () => {
    assert.equal(gateBlocker(CHOOSY, { outcome: 'deny', reason: 'no', from: '' }), undefined);
    assert.deepEqual(decisionPayload('proj/run', CHOOSY, { outcome: 'approve', reason: '', from: '', choice: 'moss' }), {
      run: 'proj/run',
      outcome: 'approve',
      step: 'gate/ask',
      choice: 'moss',
    });
    assert.equal(decisionPayload('proj/run', CHOOSY, { outcome: 'approve', reason: '', from: '', choice: 'zzz' }), undefined);
    assert.equal(
      decisionPayload('proj/run', CHOOSY, { outcome: 'deny', reason: 'no', from: '', choice: 'moss' })?.choice,
      undefined,
    );
  });

  it('срок называет вариант по умолчанию; принятое решение и прошлый круг — подписью варианта', () => {
    const timed: AwaitingDecision = {
      ...CHOOSY,
      deadline: '2026-01-01T01:00:00.000Z',
      on_expire: 'approve',
      default_choice: 'neon',
    };
    assert.match(deadlineView(timed, NOW)?.text ?? '', /“Approve” with “Neon Drift” applies automatically/);
    const fields = { outcomes: { go: 'continue' }, choices: [{ id: 'neon', label: 'Neon Drift' }] };
    const decided = decidedText({ outcome: 'go', effect: 'continue', by: 'user', choice: 'neon' }, fields);
    assert.equal(decided.text, 'You chose Go · Neon Drift');
    assert.match(decided.details, /choice: neon/);
    assert.equal(
      roundText(CHOOSY, { outcome: 'approve', effect: 'continue', by: 'user', choice: 'moss', at: '2026-01-01T00:00:00.000Z' }),
      'Approve · moss',
    );
  });
});

describe('user-decision-steps: экран «Решения» — карточки', () => {
  it('карточка называет проект, пайплайн, прогон и шаг и ведёт на страницу прогона к этому шагу', () => {
    const overview: Overview = {
      generatedAt: '2026-01-01T00:00:00.000Z',
      projects: [{ key: 'proj', path: '/work/shop', runs: [run({ awaiting: [AWAITING] })] }],
    };
    const html = renderToStaticMarkup(<Decisions overview={overview} navigate={() => {}} now={NOW} />);
    assert.match(html, /shop/);
    assert.match(html, /demo/);
    assert.match(html, /ab12cd/);
    assert.match(html, /gate\/ask/);
    assert.match(html, /href="\/runs\/proj\/20260101-000000-ab12cd\?job=gate&amp;step=ask"/);
    assert.match(html, /1 decision is waiting/);
  });
});

const EVIDENCE: readonly EvidenceItem[] = [
  { kind: 'image', name: 'shots/a.png', path: 'jobs/review/ask/evidence/01-a.png', media_type: 'image/png', bytes: 10 },
  { kind: 'image', name: 'shots/b.png', path: 'jobs/review/ask/evidence/02-b.png', media_type: 'image/png', bytes: 10 },
  { kind: 'file', name: 'build/index.html', title: 'Build', path: 'e/03-index.html', media_type: 'text/html', bytes: 50 },
  { kind: 'file', name: 'concept.md', path: 'e/04-concept.md', media_type: 'text/markdown', bytes: 20 },
  { kind: 'diff', name: 'changes.txt', path: 'e/05-changes.txt', media_type: 'text/plain', files: 6, added: 120, removed: 14 },
  { kind: 'link', url: 'http://localhost:5173/', title: 'Open the build' },
  { kind: 'link', url: 'javascript:alert(1)', title: 'Sneaky' },
  { kind: 'file', name: 'design/missing.md', problem: 'not_found' },
];

describe('decision.show: материалы на карточке', () => {
  it('материалы раскладываются по виду показа; негодная ссылка не становится ссылкой', () => {
    const view = evidenceView(EVIDENCE);
    assert.equal(view.images.length, 2);
    assert.deepEqual(view.pages.map((item) => item.name), ['build/index.html']);
    assert.deepEqual(view.documents.map((item) => item.name), ['concept.md']);
    assert.equal(view.diffs.length, 1);
    assert.equal(view.links.length, 2);
    assert.deepEqual(view.missing.map((item) => item.name), ['design/missing.md']);
    assert.equal(safeLinkUrl('javascript:alert(1)'), undefined);
    assert.equal(safeLinkUrl('https://x.test/a'), 'https://x.test/a');
  });

  it('адрес файла кодирует прогон и путь', () => {
    assert.equal(rawFileUrl('p/r 1', 'a b/c.png'), '/api/run/raw?run=p%2Fr%201&path=a%20b%2Fc.png');
  });

  it('фрейм вписывается в место масштабом, не крупнее натуральной величины', () => {
    assert.equal(fitScale(390, 844, 1000, 560), 560 / 844);
    assert.equal(fitScale(390, 400, 1000, 560), 1);
    assert.equal(fitScale(820, 500, 410, 560), 0.5);
  });

  it('материалы стоят над исходами: галерея, изолированный предпросмотр, свёрнутые изменения, ссылки', () => {
    const awaiting: AwaitingDecision = { ...AWAITING, evidence: EVIDENCE };
    const html = renderToStaticMarkup(<GateCard address="proj/run" awaiting={awaiting} context="step gate/ask" now={NOW} />);
    assert.ok(html.indexOf('aria-label="Evidence"') < html.indexOf('role="radiogroup" aria-label="Outcome"'));
    assert.equal((html.match(/class="gate-thumb"/g) ?? []).length, 2);
    assert.match(html, /src="\/api\/run\/raw\?run=proj%2Frun&amp;path=jobs%2Freview%2Fask%2Fevidence%2F01-a\.png"/);
    assert.match(html, /<iframe[^>]*sandbox="allow-scripts"/);
    assert.doesNotMatch(html, /allow-same-origin/);
    assert.match(html, /aria-label="Viewport"/);
    assert.match(html, /390 × 844/);
    assert.match(html, /<details class="gate-diff"/);
    assert.match(html, /6 files, \+120 −14/);
    assert.match(html, /href="http:\/\/localhost:5173\/" target="_blank" rel="noopener noreferrer"/);
    assert.doesNotMatch(html, /href="javascript:/);
    assert.match(html, /design\/missing\.md<\/span> — not found/);
  });

  it('прошлые круги видны под вопросом: исход и комментарий, старые — за раскрытием', () => {
    const awaiting: AwaitingDecision = {
      ...AWAITING,
      history: [
        { outcome: 'approve', effect: 'continue', by: 'user', reason: 'first', at: '2026-01-01T00:00:00.000Z' },
        { outcome: 'redo', effect: 'restart', by: 'user', at: '2026-01-01T00:01:00.000Z' },
        { outcome: 'approve', effect: 'continue', by: 'user', reason: 'кнопка мелкая', at: '2026-01-01T00:02:00.000Z' },
      ],
    };
    const html = renderToStaticMarkup(<GateCard address="proj/run" awaiting={awaiting} context="step gate/ask" now={NOW} />);
    assert.doesNotMatch(html, /Round 1/);
    assert.match(html, /Round 2: <b>Redo<\/b>/);
    assert.match(html, /Round 3: <b>Approve<\/b> — <q>кнопка мелкая<\/q>/);
    assert.match(html, /Show all 3 rounds/);
  });
});

describe('decision.show: разметка документа', () => {
  it('блоки: заголовок, список, код, цитата, абзац', () => {
    const blocks = parseMarkdown('# Title\n\n- one\n- two\n\n```\ncode\n```\n\n> quote\n\ntext\nmore');
    assert.deepEqual(
      blocks.map((block) => block.kind),
      ['heading', 'list', 'code', 'quote', 'paragraph'],
    );
  });

  it('ссылки только http(s), в новой вкладке; HTML документа остаётся текстом', () => {
    const html = renderToStaticMarkup(
      <Markdown text={'see [docs](https://x.test) and [bad](javascript:alert(1)) <img src=x onerror=alert(1)> **b** `c` ![shot](https://x.test/a.png)'} />,
    );
    assert.match(html, /<a href="https:\/\/x\.test" target="_blank" rel="noopener noreferrer">docs<\/a>/);
    assert.match(html, /<a href="https:\/\/x\.test\/a\.png" target="_blank" rel="noopener noreferrer">image: shot<\/a>/);
    assert.doesNotMatch(html, /<img/);
    assert.doesNotMatch(html, /href="javascript/);
    assert.match(html, /&lt;img src=x onerror=alert\(1\)&gt;/);
    assert.match(html, /<strong>b<\/strong>/);
    assert.match(html, /<code>c<\/code>/);
  });
});
