import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import type { Context } from 'cordis';
import { renderToStaticMarkup } from 'react-dom/server';

import type { BackendView, ReviewStrategiesOverview, Settings, StrategyView } from '../src/api';
import {
  agentGroups,
  courseSteps,
  errorAt,
  ReviewStrategiesView,
  selectStrategy,
  StrategyEditor,
  strategyChanged,
  strategyDocumentOf,
  strategyDraftOf,
  strategyRemovalConfirmation,
  type ReviewStrategiesViewProps,
  type StrategyDraft,
} from '../src/pages/ReviewStrategies';
import { bindRouterKernel } from '../src/router';

/**
 * Экран «Review strategies» (`ui-review-strategies`, режим `defend` — `review-defend`). Как и прочие тесты
 * витрины, без щелчков: решения формы — чистые функции, показ — статический
 * рендер. Разбор и отказ приходят от демона; страница показывает его текст у
 * поля по пути ключа.
 */

// Ссылки использования (`TargetLink`) читают таблицу маршрутов ядра; без
// совпавшего маршрута ссылка рисует текст с причиной — для рендера этого хватает.
bindRouterKernel({ routes: { get: () => ({ table: [] }) } } as unknown as Context);

const backend = (name: string): BackendView => ({
  name, command: name, enabled: true, available: true, defaultModelSource: 'built-in default',
  modelTiers: {}, modelTierSources: {}, modelTierEffortSources: {},
});

const settings: Settings = {
  agent: { value: 'claude', source: 'built-in default' },
  model: { source: 'built-in default' },
  effort: { source: 'built-in default' },
  profiles: [{ name: 'reviewer-strict', profile: { backend: 'codex', model_tier: 'max' }, file: '/home/u/.burnex/config.yml' }],
  modelTiers: ['max', 'balance'],
  backends: [backend('claude'), backend('codex')],
  file: '/home/u/.burnex/config.yml',
};

const PANEL_DOCUMENT = {
  version: 1,
  kind: 'review-strategy',
  name: 'panel',
  profiles: { arch: { backend: 'claude', model_tier: 'max', context: [{ path: './rules.md' }] } },
  reviewers: [
    { id: 'security', agent: 'reviewer-strict', focus: 'Границы доверия' },
    { id: 'architecture', agent: 'arch', focus: 'file:./architecture-focus.md' },
  ],
  aggregator: { agent: 'claude', model_tier: 'max' },
  mode: 'independent',
};

const PANEL: StrategyView = {
  name: 'panel',
  layer: 'project',
  path: '/p/.burnex/review-strategies/panel.yml',
  text: 'version: 1\n',
  document: PANEL_DOCUMENT,
  usage: [{ pipeline: 'self-improve', file: '.burnex/pipelines/loop.yml', job: 'review', step: 'review-diff' }],
};

const DUO_HOME: StrategyView = {
  name: 'duo', layer: 'home', path: '/home/u/.burnex/review-strategies/duo.yml', text: '', usage: [],
  document: { version: 1, kind: 'review-strategy', name: 'duo', reviewers: [{ id: 'a' }], mode: 'independent' },
};

const PANEL_HOME: StrategyView = { ...PANEL, layer: 'home', path: '/home/u/.burnex/review-strategies/panel.yml', shadowed: true, usage: [] };

const BROKEN: StrategyView = {
  name: 'broken', layer: 'project', path: '/p/.burnex/review-strategies/broken.yml', text: 'reviewers: [}\n', usage: [],
  error: { message: 'документ не разбирается как YAML' },
};

const overview = (strategies: readonly StrategyView[]): ReviewStrategiesOverview => ({
  projectDir: '/p/.burnex/review-strategies',
  homeDir: '/home/u/.burnex/review-strategies',
  strategies,
  generatedAt: '2026-11-12T00:00:00.000Z',
});

function view(props: Partial<ReviewStrategiesViewProps>): string {
  const strategies = props.overview?.strategies ?? [PANEL];
  const selected = props.selected ?? strategies[0];
  const draft = props.draft ?? (selected?.document === undefined ? undefined : strategyDraftOf(selected.document));
  return renderToStaticMarkup(
    <ReviewStrategiesView
      overview={overview(strategies)}
      settings={settings}
      selected={selected}
      creating={undefined}
      draft={draft}
      problem={undefined}
      dirty={false}
      busy={false}
      navigate={() => undefined}
      onSelect={() => undefined}
      onCreate={() => undefined}
      onCreateLayer={() => undefined}
      onDraft={() => undefined}
      onSave={() => undefined}
      onDelete={() => undefined}
      {...props}
    />,
  );
}

function editor(draft: StrategyDraft, problem?: { message: string; at?: string }): string {
  return renderToStaticMarkup(
    <StrategyEditor draft={draft} settings={settings} strategy={PANEL} problem={problem} readOnly={false}
      navigate={() => undefined} onChange={() => undefined} />,
  );
}

describe('ui-review-strategies: черновик и документ', () => {
  it('нетронутая стратегия даёт тот же документ: запись не тронет файл', () => {
    assert.deepEqual(strategyDocumentOf(strategyDraftOf(PANEL_DOCUMENT), PANEL_DOCUMENT), PANEL_DOCUMENT);
  });

  it('нетронутая стратегия не изменена при любом порядке ключей в файле; правка — изменена', () => {
    const shuffled = {
      ...PANEL_DOCUMENT,
      reviewers: PANEL_DOCUMENT.reviewers.map(({ id, agent, focus }) => ({ id, focus, agent })),
      aggregator: { model_tier: 'max', agent: 'claude' },
    };
    assert.equal(strategyChanged(strategyDraftOf(shuffled), shuffled), false);
    const draft = strategyDraftOf(shuffled);
    assert.equal(strategyChanged({ ...draft, description: 'новое' }, shuffled), true);
    assert.equal(strategyChanged(draft, undefined), true);
  });

  it('режим defend пишет mode, раунды и защитника; независимый снимает оба блока', () => {
    const draft = strategyDraftOf(PANEL_DOCUMENT);
    assert.equal(draft.rounds, 2, 'раунды по умолчанию');
    // Переключение без правок: только mode — умолчание раундов в файл не дописывается.
    const plain = strategyDocumentOf({ ...draft, mode: 'defend' }, PANEL_DOCUMENT);
    assert.equal(plain.mode, 'defend');
    assert.equal('defend' in plain, false);
    assert.equal('defender' in plain, false);

    const defend = strategyDocumentOf(
      { ...draft, mode: 'defend', rounds: 3, defender: { ...draft.defender, agent: 'claude', tier: 'max', prompt: 'Защищай по коду' } },
      PANEL_DOCUMENT,
    );
    assert.deepEqual(defend.defend, { rounds: 3 });
    assert.deepEqual(defend.defender, { agent: 'claude', model_tier: 'max', prompt: 'Защищай по коду' });

    const back = strategyDraftOf(defend);
    assert.equal(back.mode, 'defend');
    assert.equal(back.rounds, 3);
    assert.equal(back.defender.prompt, 'Защищай по коду');
    assert.deepEqual(strategyDocumentOf(back, defend), defend);
    assert.equal(strategyChanged(back, defend), false);

    const independent = strategyDocumentOf({ ...back, mode: 'independent' }, defend);
    assert.equal(independent.mode, 'independent');
    assert.equal('defend' in independent, false);
    assert.equal('defender' in independent, false);
  });

  it('стратегия с mode: defend без блока раундов нетронута, раунды по умолчанию', () => {
    const document = { ...PANEL_DOCUMENT, mode: 'defend' };
    const draft = strategyDraftOf(document);
    assert.equal(draft.rounds, 2);
    assert.equal(strategyChanged(draft, document), false);
    assert.deepEqual(strategyDocumentOf({ ...draft, rounds: 4 }, document).defend, { rounds: 4 });
  });

  it('правка focus меняет только этого ревьюера; file: остаётся ссылкой', () => {
    const draft = strategyDraftOf(PANEL_DOCUMENT);
    const edited = { ...draft, reviewers: [{ ...draft.reviewers[0]!, focus: 'Секреты в логах' }, draft.reviewers[1]!] };
    const document = strategyDocumentOf(edited, PANEL_DOCUMENT);
    assert.deepEqual(document.reviewers, [
      { id: 'security', agent: 'reviewer-strict', focus: 'Секреты в логах' },
      PANEL_DOCUMENT.reviewers[1],
    ]);
    assert.deepEqual(document.profiles, PANEL_DOCUMENT.profiles);
  });

  it('выбор агента делится на профили стратегии, профили настроек и бэкенды', () => {
    assert.deepEqual(agentGroups(strategyDraftOf(PANEL_DOCUMENT), settings), {
      strategy: ['arch'],
      settings: ['default', 'reviewer-strict'],
      backends: ['claude', 'codex'],
    });
    const html = editor(strategyDraftOf(PANEL_DOCUMENT));
    assert.match(html, /<optgroup label="Strategy profiles"><option value="arch">arch<\/option><\/optgroup>/);
    assert.match(html, /<optgroup label="Settings profiles"><option value="default">default<\/option><option value="reviewer-strict">/);
    assert.match(html, /<optgroup label="Backends"><option value="claude">claude<\/option><option value="codex">codex<\/option>/);
  });
});

describe('ui-review-strategies: режим и схема хода', () => {
  it('переключатель Independent / Defend; в Defend — rounds со значением 2, блок защитника и схема хода', () => {
    const draft = strategyDraftOf(PANEL_DOCUMENT);
    const independent = editor(draft);
    assert.match(independent, /role="radio" aria-checked="true"[^>]*>Independent</);
    assert.match(independent, />Defend</);
    assert.doesNotMatch(independent, /Discussion|max messages/);
    assert.doesNotMatch(independent, /id="strategy-rounds"/);
    assert.doesNotMatch(independent, /strategy-defender/);
    assert.match(independent, /The aggregator consolidates the findings/);

    const defend = editor({ ...draft, mode: 'defend' });
    assert.match(defend, /role="radio" aria-checked="true"[^>]*>Defend</);
    assert.match(defend, /id="strategy-rounds"[^>]*min="1"[^>]*max="5"[^>]*value="2"/);
    assert.match(defend, /class="[^"]*strategy-defender[^"]*"/);
    assert.match(defend, /id="defender-agent"/);
    assert.match(defend, /id="defender-prompt"/);
    assert.match(defend, /that session defends itself/);
    assert.match(defend, /<li>Reviewers in parallel<\/li><li>Defend with implementer ≤ 2 rounds<\/li><li>Aggregator decides contested<\/li>/);
  });

  it('схема хода зависит только от режима и раундов', () => {
    assert.deepEqual(courseSteps('independent', 5), ['Reviewers work in parallel', 'The aggregator consolidates the findings', 'Verdict']);
    assert.deepEqual(courseSteps('defend', 3), ['Reviewers in parallel', 'Defend with implementer ≤ 3 rounds', 'Aggregator decides contested']);
  });

  it('агрегатор — отдельная карточка с подписью роли; focus из file: показан путём', () => {
    const html = editor(strategyDraftOf(PANEL_DOCUMENT));
    assert.match(html, /aggregator.*Consolidates the findings and gives the verdict; in Defend mode decides the contested ones/s);
    assert.match(html, /<span class="mono">\.\/architecture-focus\.md<\/span><\/span><div class="sc-field-help">Kept in a file next to the strategy — edit it there\.<\/div>/);
    assert.match(html, />Add reviewer</);
  });
});

describe('ui-review-strategies: ошибки разбора у полей', () => {
  it('повторный id показывается текстом разбора у поля id второго ревьюера', () => {
    const problem = { message: 'повторный id ревьюера security', at: 'reviewers.1.id' };
    assert.equal(errorAt(problem, 'reviewers.1.id'), problem.message);
    assert.equal(errorAt(problem, 'reviewers.0.id'), undefined);

    const html = editor(strategyDraftOf(PANEL_DOCUMENT), problem);
    assert.match(html, /id="reviewer-1-id"[^>]*>.*?<div id="reviewer-1-id-error" class="sc-field-error">повторный id ревьюера security<\/div>/s);
    assert.doesNotMatch(html.split('id="reviewer-1-id"')[0]!, /повторный id/);
  });

  it('отказ режима и раундов показывается у переключателя режима, отказ защитника — в его блоке', () => {
    assert.equal(errorAt({ message: 'вне диапазона', at: 'defend.rounds' }, 'mode', 'defend'), 'вне диапазона');
    const html = editor(strategyDraftOf(PANEL_DOCUMENT), { message: 'неизвестный режим', at: 'mode' });
    assert.match(html, /Review mode.*?<div class="sc-field-error strategy-field-error" role="alert">неизвестный режим<\/div>/s);
    const defender = editor({ ...strategyDraftOf(PANEL_DOCUMENT), mode: 'defend' }, { message: 'неизвестный агент', at: 'defender.agent' });
    assert.match(defender, /id="defender-agent".*?class="sc-field-error[^"]*"[^>]*>неизвестный агент<\/div>/s);
  });

  it('стратегия прежнего mode: discussion открывается ошибкой разбора у ключа mode', () => {
    const legacy: StrategyView = {
      name: 'old', layer: 'project', path: '/p/.burnex/review-strategies/old.yml', text: 'mode: discussion\n', usage: [],
      error: { message: 'неизвестный режим: известны independent, defend (discussion заменён режимом defend)', at: 'mode' },
    };
    const html = view({ overview: overview([legacy]), selected: legacy, draft: undefined });
    assert.match(html, /This file doesn&#x27;t parse at mode/);
    assert.match(html, /discussion заменён режимом defend/);
  });
});

describe('ui-review-strategies: список, перекрытие, удаление', () => {
  it('список показывает слой, число ревьюеров и режим; перекрытая — с пометкой', () => {
    const html = view({ overview: overview([PANEL, DUO_HOME, PANEL_HOME]) } as Partial<ReviewStrategiesViewProps>);
    assert.match(html, /panel<\/span><span[^>]*>project<\/span>/);
    assert.match(html, /duo<\/span><span[^>]*>mine<\/span>/);
    assert.match(html, /2 reviewer\(s\) · independent/);
    const defend = view({ overview: overview([{ ...PANEL, document: { ...PANEL_DOCUMENT, mode: 'defend' } }]) } as Partial<ReviewStrategiesViewProps>);
    assert.match(defend, /2 reviewer\(s\) · defend/);
    assert.match(html, /class="shadowed".*shadowed by the project/s);
  });

  it('адрес без имени открывает первую; имя с перекрытой — проектную, пока не выбран слой', () => {
    const strategies = [PANEL, DUO_HOME, PANEL_HOME];
    assert.equal(selectStrategy(strategies, undefined, undefined), PANEL);
    assert.equal(selectStrategy(strategies, 'panel', undefined), PANEL);
    assert.equal(selectStrategy(strategies, 'panel', 'home'), PANEL_HOME);
    assert.equal(selectStrategy([], undefined, undefined), undefined);
  });

  it('перекрытая стратегия открывается только для чтения: без Save и Delete', () => {
    const html = view({ overview: overview([PANEL, PANEL_HOME]), selected: PANEL_HOME } as Partial<ReviewStrategiesViewProps>);
    assert.match(html, /<fieldset class="strategy-editor" disabled="">/);
    assert.match(html, /Read-only: the project strategy of the same name wins/);
    assert.doesNotMatch(html, /sc-savebar|Save changes/);
    assert.doesNotMatch(html, /strategy-delete/);
  });

  it('сломанный файл открывается текстом с ошибкой разбора', () => {
    const html = view({ overview: overview([BROKEN]), selected: BROKEN } as Partial<ReviewStrategiesViewProps>);
    assert.match(html, /This file doesn&#x27;t parse/);
    assert.match(html, /документ не разбирается как YAML/);
    assert.match(html, /<pre class="strategy-text">reviewers: \[}/);
  });

  it('пустой список — пустое состояние с действием создания', () => {
    const html = view({ overview: overview([]), selected: undefined } as Partial<ReviewStrategiesViewProps>);
    assert.match(html, /No review strategies yet/);
    assert.match(html, />Create strategy</);
  });

  it('до ответа — заглушка загрузки, отказ загрузки — состояние ошибки с повтором', () => {
    const loading = view({ overview: undefined, selected: undefined } as Partial<ReviewStrategiesViewProps>);
    assert.match(loading, /sc-loading|aria-busy="true"/);
    assert.doesNotMatch(loading, />Create strategy</);
    const failed = view({ overview: undefined, selected: undefined, loadError: 'daemon down', onRetry: () => undefined } as Partial<ReviewStrategiesViewProps>);
    assert.match(failed, /Couldn&#x27;t load strategies/);
    assert.match(failed, /daemon down/);
    assert.match(failed, /Retry|Try again/);
  });

  it('несохранённые правки — полоса сохранения с действием записи', () => {
    const html = view({ dirty: true } as Partial<ReviewStrategiesViewProps>);
    assert.match(html, /Save changes/);
  });

  it('редактор называет путь файла и использование шагами', () => {
    const html = view({});
    assert.match(html, /\/p\/\.burnex\/review-strategies\/panel\.yml/);
    assert.match(html, /used in 1 step\(s\)/);
    assert.match(html, /self-improve \/ review \/ review-diff/);
  });

  it('удаление используемой стратегии просит подтверждения и называет шаги', () => {
    assert.match(strategyRemovalConfirmation(PANEL), /used by 1 step\(s\): self-improve \/ review \/ review-diff/);
    assert.equal(strategyRemovalConfirmation(DUO_HOME), `Delete strategy duo (${DUO_HOME.path})?`);
  });
});
