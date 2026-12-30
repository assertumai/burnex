import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import { ConnectionOfferCard, ConnectionsTable, tokenTitle } from '../src/pages/Connections';
import { BUILTIN_SCREENS } from '../src/screens/index';
import type { ConnectionView } from '../src/api';

/** Разметка экрана «Connections» по фикстуре ответа `GET /api/kernel/connections`. */

const github: ConnectionView = {
  name: 'github',
  hosts: ['api.github.com'],
  token: { kind: 'keychain', service: 'burnex-github' },
  packages: ['github'],
  check: true,
};

const noop = (): void => undefined;

describe('экран Connections', () => {
  it('зарегистрирован среди встроенных экранов', () => {
    assert.equal(typeof BUILTIN_SCREENS['screen-connections'], 'function');
  });

  it('показывает адреса, место хранения токена и итог проверки', () => {
    const html = renderToStaticMarkup(
      <ConnectionsTable connections={[github]} checks={{ github: { ok: false, error: 'сервис ответил 401' } }} busy={false} onCheck={noop} onRemove={noop} />,
    );
    assert.match(html, /api\.github\.com/);
    assert.match(html, /system keychain · burnex-github/);
    assert.match(html, /failed/);
    assert.match(html, /сервис ответил 401/);
    assert.match(html, /<button[^>]*>Check<\/button>/);
  });

  it('без адреса проверки кнопки проверки нет', () => {
    const html = renderToStaticMarkup(
      <ConnectionsTable connections={[{ ...github, check: false, token: { kind: 'env', variable: 'GH_TOKEN' } }]} checks={{}} busy={false} onCheck={noop} onRemove={noop} />,
    );
    assert.doesNotMatch(html, /<button[^>]*>Check<\/button>/);
    assert.match(html, /environment variable GH_TOKEN/);
    assert.equal(tokenTitle({ kind: 'none' }), 'no token');
  });

  it('предложение подключения называет каждый адрес и прячет ввод токена', () => {
    const html = renderToStaticMarkup(
      <ConnectionOfferCard offer={{ package: 'github', service: 'github', hosts: ['api.github.com', 'uploads.github.com'], check: true }} busy={false} onConnect={noop} />,
    );
    assert.match(html, /<li>api\.github\.com<\/li><li>uploads\.github\.com<\/li>/);
    assert.match(html, /type="password"/);
    assert.match(html, /autoComplete="off"|autocomplete="off"/);
    // Пустой токен не отправляется.
    assert.match(html, /disabled=""[^>]*>Approve hosts and connect/);
  });
});
