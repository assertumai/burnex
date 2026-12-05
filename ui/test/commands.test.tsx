import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import { buildCommands, filterCommands, groupCommands, RECENT_RUNS_LIMIT, runHref, type ScreenEntry } from '../src/commands';
import {
  assignGotoKeys,
  IDLE_SHORTCUTS,
  isEditableTarget,
  paletteShortcutLabel,
  SEQUENCE_TIMEOUT_MS,
  shortcutStep,
} from '../src/shortcuts';
import { ShortcutsDialog } from '../src/plugins/preferences';
import type { RouteTable } from '../../src/parts/ui/routes.ts';
import type { Overview, RunOverview, RunSnapshot } from '../src/api';

/**
 * Палитра команд и сочетания клавиш (`ui-dashboard`, «Палитра команд и
 * сочетания клавиш»): список команд собирается из маршрутов и обзора, клавиши
 * разбираются чистым автоматом — ни то, ни другое не знает экранов по имени.
 */

const TABLE = [
  { id: 'r-runs', path: '/runs', target: { kind: 'screen', id: 'screen-runs' } },
  { id: 'r-run', path: '/runs/:projectKey/:runId', target: { kind: 'screen', id: 'screen-run' } },
] as unknown as RouteTable;

const SCREENS: readonly ScreenEntry[] = [
  { id: 'r-home', title: 'Home', href: '/', group: 'Work', shortcut: 'h' },
  { id: 'r-runs', title: 'Runs', href: '/runs', group: 'Work', shortcut: 'r' },
  { id: 'r-decisions', title: 'Decisions', href: '/decisions', group: 'Review', shortcut: 'd' },
];

const BASE = { abandoned: false, swept: false, filesGone: false, unreadable: false } as const;

function run(fields: Partial<RunOverview> & Pick<RunOverview, 'runId'>): RunOverview {
  return { shortId: fields.runId.slice(0, 6), pipeline: 'deploy-site', running: false, ...BASE, ...fields };
}

function overview(): Overview {
  return {
    generatedAt: '2026-10-31T12:00:00Z',
    projects: [
      {
        key: 'k',
        path: '/work/shop',
        runs: [
          run({ runId: 'aaa111', status: 'success', startedAt: '2026-10-31T09:00:00Z' }),
          run({ runId: 'bbb222', pipeline: 'nightly-checks', status: 'failed', startedAt: '2026-10-31T10:00:00Z' }),
          run({
            runId: 'ccc333', pipeline: 'release-gate', running: true, startedAt: '2026-10-31T11:00:00Z',
            awaiting: [{ wait_id: 'w1', job: 'gate', step: 'approve', outcomes: {}, since: '2026-10-31T11:05:00Z', prompt: 'Apply the release plan?' }],
          }),
        ],
      },
    ],
  };
}

describe('commands: список палитры', () => {
  it('адрес прогона берётся из маршрута с параметрами прогона, а не из знания об экране', () => {
    assert.equal(runHref(TABLE, 'k', 'aaa111'), '/runs/k/aaa111');
    assert.equal(runHref(TABLE.slice(0, 1), 'k', 'aaa111'), undefined);
  });

  it('сначала то, что ждёт человека, затем действия, экраны и прогоны — свежие первыми', () => {
    const commands = filterCommands(buildCommands(SCREENS, overview(), TABLE), '');
    assert.deepEqual(groupCommands(commands).map((group) => [group.group, group.items.map((item) => item.title)]), [
      ['Needs you', ['Apply the release plan?']],
      ['Actions', ['New run']],
      ['Go to', ['Home', 'Runs', 'Decisions']],
      ['Recent runs', ['release-gate', 'nightly-checks', 'deploy-site']],
    ]);
    const decision = commands[0];
    assert.equal(decision?.href, '/runs/k/ccc333');
    assert.equal(decision?.status, 'waiting');
    assert.equal(decision?.hint, 'release-gate · shop');
    assert.equal(commands.find((command) => command.title === 'Runs')?.shortcut, 'r');
  });

  it('без маршрута прогона прогоны и решения в палитру не попадают — вести их некуда', () => {
    const commands = buildCommands(SCREENS, overview(), TABLE.slice(0, 1));
    assert.deepEqual(
      filterCommands(commands, '').map((command) => command.group),
      ['Actions', 'Go to', 'Go to', 'Go to'],
    );
  });

  it('пустой запрос ограничивает недавние прогоны, но не экраны', () => {
    const many: Overview = {
      generatedAt: '',
      projects: [{ key: 'k', runs: Array.from({ length: RECENT_RUNS_LIMIT + 5 }, (_, index) => run({ runId: `run-${index}` })) }],
    };
    const shown = filterCommands(buildCommands(SCREENS, many, TABLE), '');
    assert.equal(shown.filter((command) => command.group === 'Recent runs').length, RECENT_RUNS_LIMIT);
    assert.equal(shown.filter((command) => command.group === 'Go to').length, SCREENS.length);
  });

  it('запрос ищет по каждому слову в названии, подписи и ключевых словах; начало названия — выше', () => {
    const commands = buildCommands(SCREENS, overview(), TABLE);
    assert.deepEqual(filterCommands(commands, 'dep').map((command) => command.title), ['deploy-site']);
    assert.deepEqual(filterCommands(commands, 'failed').map((command) => command.title), ['nightly-checks']);
    assert.deepEqual(filterCommands(commands, 'shop bbb').map((command) => command.title), ['nightly-checks']);
    // «de» есть и в Decisions, и в deploy-site, и в ключевых словах решения; названия, начинающиеся с запроса, идут первыми.
    assert.deepEqual(filterCommands(commands, 'de').slice(0, 2).map((command) => command.title), ['Decisions', 'deploy-site']);
    assert.deepEqual(filterCommands(commands, 'нет такого'), []);
  });

  it('прогон находится по словам состояния, которыми его показывает витрина: оборванный — и по «fail»', () => {
    const states: Overview = {
      generatedAt: '2026-10-31T12:00:00Z',
      projects: [
        {
          key: 'k',
          path: '/work/shop',
          runs: [
            run({ runId: 'int111', pipeline: 'nightly-index', status: 'failed', interrupted: true, startedAt: '2026-10-31T09:00:00Z' }),
            run({ runId: 'aba222', pipeline: 'crawl', status: 'running', running: true, abandoned: true, startedAt: '2026-10-31T09:30:00Z' }),
            run({ runId: 'bud333', pipeline: 'expensive', status: 'budget_exceeded', startedAt: '2026-10-31T10:00:00Z' }),
            run({ runId: 'liv444', pipeline: 'live-one', status: 'running', running: true, startedAt: '2026-10-31T10:30:00Z' }),
            run({
              runId: 'wai555', pipeline: 'release-gate', status: 'running', running: true, startedAt: '2026-10-31T11:00:00Z',
              awaiting: [{ wait_id: 'w1', job: 'gate', step: 'approve', outcomes: {}, since: '2026-10-31T11:05:00Z' }],
            }),
            run({ runId: 'ok6666', pipeline: 'green', status: 'success', startedAt: '2026-10-31T11:30:00Z' }),
          ],
        },
      ],
    };
    const runs = (query: string): string[] =>
      filterCommands(buildCommands([], states, TABLE), query)
        .filter((command) => command.group === 'Recent runs')
        .map((command) => command.title)
        .sort();
    assert.deepEqual(runs('fail'), ['crawl', 'expensive', 'nightly-index']);
    assert.deepEqual(runs('interrupted'), ['crawl', 'nightly-index']);
    assert.deepEqual(runs('running'), ['live-one']);
    assert.deepEqual(runs('waiting'), ['release-gate']);
    assert.deepEqual(runs('needs you'), ['release-gate']);
    assert.deepEqual(runs('succeeded'), ['green']);
  });
});

describe('shortcuts: разбор клавиш', () => {
  const press = (key: string, extra: Record<string, unknown> = {}) => ({ key, ...extra });

  it('⌘K и Ctrl+K открывают палитру — и из поля ввода тоже', () => {
    assert.deepEqual(shortcutStep(IDLE_SHORTCUTS, press('k', { metaKey: true }), 0).action, { kind: 'palette' });
    assert.deepEqual(shortcutStep(IDLE_SHORTCUTS, press('K', { ctrlKey: true, target: { tagName: 'INPUT' } }), 0).action, { kind: 'palette' });
  });

  it('g, затем буква — переход; вторая клавиша всегда заканчивает последовательность', () => {
    const first = shortcutStep(IDLE_SHORTCUTS, press('g'), 1000);
    assert.equal(first.action, undefined);
    assert.equal(first.state.pendingAt, 1000);

    const second = shortcutStep(first.state, press('r'), 1400);
    assert.deepEqual(second.action, { kind: 'goto', key: 'r' });
    assert.deepEqual(second.state, IDLE_SHORTCUTS);

    assert.equal(shortcutStep(first.state, press('Enter'), 1400).action, undefined);
    assert.deepEqual(shortcutStep(first.state, press('Enter'), 1400).state, IDLE_SHORTCUTS);
  });

  it('пауза дольше предела обрывает последовательность: буква после неё — просто буква', () => {
    const first = shortcutStep(IDLE_SHORTCUTS, press('g'), 1000);
    assert.equal(shortcutStep(first.state, press('r'), 1000 + SEQUENCE_TIMEOUT_MS + 1).action, undefined);
  });

  it('? открывает справку', () => {
    assert.deepEqual(shortcutStep(IDLE_SHORTCUTS, press('?'), 0).action, { kind: 'help' });
  });

  it('одиночные клавиши молчат, пока человек печатает', () => {
    const editable = [
      { tagName: 'INPUT' },
      { tagName: 'textarea' },
      { tagName: 'SELECT' },
      { tagName: 'DIV', isContentEditable: true },
      { tagName: 'DIV', getAttribute: (name: string) => (name === 'role' ? 'combobox' : null) },
    ];
    for (const target of editable) {
      assert.equal(isEditableTarget(target), true);
      assert.equal(shortcutStep(IDLE_SHORTCUTS, press('?', { target }), 0).action, undefined);
      assert.equal(shortcutStep(IDLE_SHORTCUTS, press('g', { target }), 0).state.pendingAt, undefined);
      // Начатая вне поля последовательность в поле не заканчивается переходом.
      assert.equal(shortcutStep({ pendingAt: 0 }, press('r', { target }), 100).action, undefined);
    }
    assert.equal(isEditableTarget({ tagName: 'BUTTON' }), false);
    assert.equal(isEditableTarget(null), false);
  });

  it('сочетания с модификаторами, кроме палитры, — дело браузера', () => {
    assert.equal(shortcutStep(IDLE_SHORTCUTS, press('g', { ctrlKey: true }), 0).state.pendingAt, undefined);
    assert.equal(shortcutStep({ pendingAt: 0 }, press('r', { metaKey: true }), 100).action, undefined);
    assert.equal(shortcutStep(IDLE_SHORTCUTS, press('k', { metaKey: true, altKey: true }), 0).action, undefined);
  });

  it('буква перехода — первая свободная буква названия: Runs — r, Decisions — d, Routes — o', () => {
    const bindings = assignGotoKeys([
      { id: 'a', title: 'Runs', href: '/runs' },
      { id: 'b', title: 'Decisions', href: '/decisions' },
      { id: 'c', title: 'Routes', href: '/routes' },
      { id: 'd', title: '…', href: '/x' },
    ]);
    assert.deepEqual(bindings.map((binding) => [binding.title, binding.key]), [['Runs', 'r'], ['Decisions', 'd'], ['Routes', 'o']]);
  });

  it('начальная буква названия важнее буквы из середины чужого: Agents — a, а не g; сама g не назначается', () => {
    const bindings = assignGotoKeys(
      ['Home', 'Runs', 'Pipelines', 'Schedule', 'Backlog', 'Board', 'Decisions', 'Proposals', 'Agents', 'Review strategies', 'Discussion strategies', 'Gauges'].map(
        (title) => ({ id: title, title, href: `/${title}` }),
      ),
    );
    const keyOf = new Map(bindings.map((binding) => [binding.title, binding.key]));
    assert.equal(keyOf.get('Agents'), 'a');
    assert.equal(keyOf.get('Backlog'), 'b');
    assert.equal(keyOf.get('Review strategies'), 'e');
    assert.equal(keyOf.get('Gauges'), 'u');
    assert.equal(bindings.some((binding) => binding.key === 'g'), false);
    assert.equal(new Set(bindings.map((binding) => binding.key)).size, bindings.length);
  });

  it('подпись сочетания палитры — по платформе', () => {
    assert.equal(paletteShortcutLabel('MacIntel'), '⌘K');
    assert.equal(paletteShortcutLabel('Win32'), 'Ctrl K');
    assert.equal(paletteShortcutLabel(undefined), 'Ctrl K');
  });

  it('закрытая справка по клавишам не оставляет разметки', () => {
    assert.equal(renderToStaticMarkup(<ShortcutsDialog open={false} onOpenChange={() => {}} paletteKeys="⌘K" bindings={[]} />), '');
  });
});

describe('commands: действия палитры', () => {
  const PIPELINES = [{ projectKey: 'k', projectName: 'shop', file: '.burnex/pipelines/nightly.yml', name: 'nightly-checks' }];

  function current(overrides: Partial<RunSnapshot>): RunSnapshot {
    return {
      runId: 'r1',
      projectKey: 'k',
      pipeline: 'deploy-site',
      jobs: [],
      graph: { nodes: [], edges: [], columns: 0 },
      swept: false,
      filesGone: false,
      ...overrides,
    };
  }

  it('пайплайны и тема находятся запросом, но не загромождают пустую палитру', () => {
    const commands = buildCommands(SCREENS, overview(), TABLE, { pipelines: PIPELINES, theme: 'dark' });
    const empty = filterCommands(commands, '');
    assert.equal(empty.some((command) => command.group === 'Pipelines'), false);
    assert.equal(empty.some((command) => command.title.startsWith('Theme')), false);
    const run = filterCommands(commands, 'nightly').find((command) => command.group === 'Pipelines');
    assert.deepEqual(run?.action, { kind: 'launch', projectKey: 'k', pipeline: '.burnex/pipelines/nightly.yml' });
    assert.equal(run?.title, 'Run nightly-checks');
    assert.deepEqual(
      filterCommands(commands, 'theme').map((command) => command.title),
      ['Theme: System', 'Theme: Light'],
      'текущая тема не предлагается',
    );
  });

  it('«New run» — действие запуска без предвыбора', () => {
    const commands = buildCommands(SCREENS, undefined, TABLE);
    assert.deepEqual(commands.find((command) => command.title === 'New run')?.action, { kind: 'launch' });
  });

  it('живой прогон открытой страницы — «Cancel run»; упавший — «Resume run», продолженный — ничего', () => {
    const alive = buildCommands(SCREENS, undefined, TABLE, { current: current({ status: 'running', alive: true }) });
    assert.deepEqual(alive.find((command) => command.title === 'Cancel run')?.action, { kind: 'cancel-run', address: 'k/r1' });

    const failed = current({ status: 'failed', failure: { kind: 'failed', job: 'build' } });
    const resume = buildCommands(SCREENS, undefined, TABLE, { current: failed }).find((command) => command.id.startsWith('resume:'));
    assert.equal(resume?.title, 'Resume run from build');
    assert.equal(
      buildCommands(SCREENS, undefined, TABLE, { current: { ...failed, continuedIn: 'r2' } }).some((command) => command.id.startsWith('resume:')),
      false,
    );
  });
});
