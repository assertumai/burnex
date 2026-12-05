import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import {
  EMPTY_FORM,
  RoutesTable,
  fieldSourceSummary,
  validateRouteForm,
  type DisabledRouteRow,
  type RouteRow,
} from '../src/pages/RoutesEditor';
import { RoutesNotice } from '../src/pages/Routes';

/**
 * Экран «Маршруты» и перечень на неразобранном адресе (`ui-routes`, единая
 * анатомия экрана): источник поля назван поимённо только у полей из файлов
 * пользователя, отключённая строка — бейджем состояния, проверка формы — у
 * каждого поля своей причиной, неразобранный адрес — пустым состоянием.
 */

const BUILTIN = { layer: 'builtin', file: '/opt/burnex/routes.yml' } as const;
const HOME = { layer: 'home', file: '/home/me/.burnex/routes.yml' } as const;

const RUNS: RouteRow = {
  id: 'screen-runs',
  path: '/runs',
  target: { kind: 'screen', id: 'screen-runs' },
  nav: { order: 10, title: 'My runs', group: 'work' },
  sources: { path: BUILTIN, target: BUILTIN, navTitle: HOME, navOrder: BUILTIN },
};

const GONE: DisabledRouteRow = {
  id: 'screen-usage',
  path: '/usage',
  target: { kind: 'screen', id: 'screen-usage' },
  disabledBy: HOME,
};

describe('ui-routes: источники полей', () => {
  it('поле из файла пользователя названо поимённо, поля поставки сведены в одно слово', () => {
    const summary = fieldSourceSummary(RUNS.sources);
    assert.deepEqual(summary.custom, [{ field: 'menu title', source: 'home', file: HOME.file }]);
    assert.equal(summary.bundled, true);
  });

  it('строка целиком из поставки — одно «bundled», без перечня полей', () => {
    const summary = fieldSourceSummary({ path: BUILTIN, target: BUILTIN });
    assert.deepEqual(summary.custom, []);
    assert.equal(summary.bundled, true);
  });
});

describe('ui-routes: таблица маршрутов', () => {
  const markup = renderToStaticMarkup(
    <RoutesTable routes={[RUNS]} disabled={[GONE]} onEdit={() => {}} onEnable={() => {}} />,
  );

  it('таблица липкая и складывается на телефоне; путь — главное в строке', () => {
    assert.match(markup, /sc-table--sticky/);
    assert.match(markup, /sc-table--stack/);
    assert.match(markup, /class="routes-path">\/runs</);
    assert.match(markup, /data-label="Opens"/);
  });

  it('идентификатор маршрута, совпавший с целью, не повторяется под путём', () => {
    const same = renderToStaticMarkup(
      <RoutesTable routes={[{ ...RUNS, id: 'screen-x', target: { kind: 'screen', id: 'screen-x' } }]} disabled={[]} onEdit={() => {}} onEnable={() => {}} />,
    );
    assert.doesNotMatch(same, /class="routes-id"/);
    const other = renderToStaticMarkup(
      <RoutesTable routes={[{ ...RUNS, id: 'settings', target: { kind: 'screen', id: 'screen-agents' } }]} disabled={[]} onEdit={() => {}} onEnable={() => {}} />,
    );
    assert.match(other, /class="routes-id">settings</);
  });

  it('отключённая строка показана бейджем состояния и кнопкой включения', () => {
    assert.match(markup, /sc-status--skipped[^>]*>.*Disabled/);
    assert.match(markup, />Enable</);
    assert.match(markup, /disabled by/);
  });

  it('правка — кнопка-значок с именем, а не голое слово', () => {
    assert.match(markup, /aria-label="Edit screen-runs"/);
  });
});

describe('ui-routes: проверка формы', () => {
  it('пустая форма называет причину у каждого обязательного поля', () => {
    const errors = validateRouteForm(EMPTY_FORM);
    assert.ok(errors.id !== undefined);
    assert.ok(errors.path !== undefined);
    assert.ok(errors.targetId !== undefined);
  });

  it('путь без ведущей черты и нечисловой порядок отклонены', () => {
    const errors = validateRouteForm({ ...EMPTY_FORM, id: 'x', path: 'runs', targetId: 'screen-runs', navOrder: 'first' });
    assert.match(errors.path ?? '', /starts with/);
    assert.match(errors.navOrder ?? '', /number/);
  });

  it('заполненная форма проходит', () => {
    assert.deepEqual(validateRouteForm({ ...EMPTY_FORM, id: 'x', path: '/x', targetId: 'screen-runs', navOrder: '5' }), {});
  });
});

describe('ui-routes: неразобранный адрес', () => {
  const table = [{ id: 'screen-home', path: '/', target: { kind: 'screen', id: 'screen-home' } }];

  it('адрес без маршрута — пустое состояние «Page not found» с адресом и переходом домой', () => {
    const markup = renderToStaticMarkup(<RoutesNotice pathname="/nope" table={table} layerFile="~/.burnex/routes.yml" />);
    assert.match(markup, /Page not found/);
    assert.match(markup, /No route matches this address/);
    assert.match(markup, /<code>\/nope<\/code>/);
    assert.match(markup, /href="\/"[^>]*>.*Go to Home/);
  });

  it('без маршрута на корень перехода домой нет — причина названа', () => {
    const markup = renderToStaticMarkup(<RoutesNotice pathname="/" table={[]} layerFile="~/.burnex/routes.yml" />);
    assert.match(markup, /No start page/);
    assert.match(markup, /No active routes/);
    assert.doesNotMatch(markup, /Go to Home/);
  });
});
