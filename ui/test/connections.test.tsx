import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import { ConnectionOfferCard, ConnectionsTable, tokenTitle } from '../src/pages/Connections';
import { enableKernelPackage } from '../src/api';
import { KernelPackagesTable, permissionsText } from '../src/pages/KernelPackages';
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
const limits = { call_ms: 30_000, memory_mb: 256 };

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

  it('пакет ядра с кодом показывает права рядом с кнопкой согласия, встроенный не удаляется', () => {
    const html = renderToStaticMarkup(
      <KernelPackagesTable
        packages={[
          { name: 'tool', version: '0.2.0', description: 'Example', scope: 'home', status: { state: 'needs-consent' }, code: true, permissions: { connections: ['github'] }, limits, native: [], digest: 'd1' },
          { name: 'foreign', version: '1.0.0', description: 'Foreign', scope: 'home', status: { state: 'disabled' }, code: false, permissions: {}, limits, native: ['scripts', 'widgets'], digest: 'd2' },
          { name: 'marketplace', version: '0.1.0', description: 'Install', scope: 'builtin', status: { state: 'active' }, code: false, permissions: {}, limits, native: [], digest: 'd3' },
        ]}
        busy={false}
        onEnable={noop}
        onRemove={noop}
      />,
    );
    assert.match(html, /network through connections: github/);
    assert.match(html, /up to 30 s and 256 MB per call/);
    assert.equal(html.match(/Allow and enable/g)?.length, 2);
    assert.equal(html.match(/>Remove</g)?.length, 2);
    // Код вне песочницы ждёт отдельной отметки: без неё кнопка недоступна.
    assert.match(html, /runs outside the sandbox with your rights: scripts, widgets/);
    assert.equal(html.match(/I trust this code/g)?.length, 1);
    assert.equal(html.match(/disabled=""[^>]*>Allow and enable/g)?.length, 1);
    assert.equal(permissionsText({}), 'nothing: no network, no files, no other packages');
    assert.equal(
      permissionsText({ events: ['pipelines/run-finished'], files: [{ path: './docs', mode: 'read' }, { path: '~/out', mode: 'write' }], secrets: ['key'], programs: ['git'] }),
      'events: pipelines/run-finished; reads files in ./docs; reads and writes files in ~/out; secret values: key; programs outside the sandbox with your rights: git',
    );
  });

  it('согласие уходит с отпечатком показанных прав', async (t) => {
    const sent: unknown[] = [];
    t.mock.method(globalThis, 'fetch', async (path: string, init?: RequestInit) => {
      if (init?.body !== undefined) sent.push([path, JSON.parse(String(init.body))]);
      return Response.json(path === '/api/kernel/session' ? { token: 't' } : {});
    });
    await enableKernelPackage(
      { name: 'tool', version: '0.2.0', description: 'Example', scope: 'home', status: { state: 'needs-consent' }, code: true, permissions: {}, limits, native: [], digest: 'seen' },
      false,
    );
    assert.deepEqual(sent, [['/api/kernel/packages/tool/enable', { grant: true, native: false, digest: 'seen' }]]);
  });
});
