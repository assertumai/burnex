import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { request } from 'node:http';
import { hostname } from 'node:os';
import { join } from 'node:path';
import { describe, it, type TestContext } from 'node:test';

import { backlogLockPath, parseBacklogFile } from '../src/parts/pipeline/domain/backlog/index.js';
import { createUiServer, LOOPBACK, type UiServer } from '../src/parts/ui/daemon/server.js';
import { boardLockWait } from '../src/parts/ui/screens/scrum/server.js';
import { projectKey } from '../src/parts/pipeline/run/journal/paths.js';
import { makeJournalBed, seedRun } from './helpers.js';

/**
 * `POST /api/backlog/items` — новый пункт очереди с витрины (`ui-dashboard`,
 * «Пункт очереди заводится из витрины»): тем же путём, что `burnex backlog
 * add`, — под lock'ом очереди, с разбором итогового файла до записи.
 */

async function startServer(t: TestContext, runsRoot: string): Promise<UiServer> {
  const server = await createUiServer({ runsRoot, port: 0 });
  t.after(() => server.close());
  return server;
}

function post(server: UiServer, body: unknown): Promise<{ code: number; json: Record<string, unknown> }> {
  const text = JSON.stringify(body);
  return new Promise((resolve, reject) => {
    const req = request(
      {
        host: LOOPBACK,
        port: server.port,
        path: '/api/backlog/items',
        method: 'POST',
        headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text) },
      },
      (res) => {
        let data = '';
        res.setEncoding('utf8');
        res.on('data', (chunk: string) => (data += chunk));
        res.on('end', () =>
          resolve({ code: res.statusCode ?? 0, json: JSON.parse(data === '' ? '{}' : data) as Record<string, unknown> }),
        );
      },
    );
    req.on('error', reject);
    req.end(text);
  });
}

const ITEM = (slug: string): string => `## ${slug}\n\nstatus: todo\ntitle: т\nwhy: з\ndone_when: к\n`;

function bed(queue?: string): { runsRoot: string; project: string; tasks: string; root: string } {
  const { runsRoot, projectRoot } = makeJournalBed();
  seedRun(runsRoot, projectRoot, { runId: 'a' });
  const tasks = join(projectRoot, 'backlog.md');
  if (queue !== undefined) writeFileSync(tasks, queue);
  return { runsRoot, project: projectKey(projectRoot), tasks, root: projectRoot };
}

describe('screen-scrum: новый пункт очереди с витрины', () => {
  it('дописывает пункт в конец очереди тем же видом, что и backlog add', async (t) => {
    const { runsRoot, project, tasks } = bed(`# Очередь\n\n${ITEM('one')}`);
    const server = await startServer(t, runsRoot);

    const created = await post(server, {
      project,
      slug: 'add-login',
      fields: { title: ' Add login page ', why: 'Users sign in', done_when: 'Login works', group: 'auth', track: '' },
    });

    assert.equal(created.code, 201);
    assert.equal(created.json['slug'], 'add-login');
    const entries = parseBacklogFile(tasks, readFileSync(tasks, 'utf8'));
    assert.deepEqual(
      entries.map((entry) => entry.slug),
      ['one', 'add-login'],
    );
    const text = readFileSync(tasks, 'utf8');
    assert.match(text, /## add-login\n\nstatus: todo\ntitle: Add login page\ngroup: auth\nwhy: Users sign in\ndone_when: Login works\n$/u);
    assert.doesNotMatch(text, /track:/u, 'пустое необязательное поле не пишется');
  });

  it('заводит очередь, когда файла ещё нет, и принимает статус postponed', async (t) => {
    const { runsRoot, project, tasks } = bed();
    const server = await startServer(t, runsRoot);

    const created = await post(server, {
      project,
      slug: 'later',
      status: 'postponed',
      fields: { title: 'Later', why: 'w', done_when: 'd' },
    });

    assert.equal(created.code, 201);
    const [entry] = parseBacklogFile(tasks, readFileSync(tasks, 'utf8'));
    assert.equal(entry?.slug, 'later');
    assert.match(readFileSync(tasks, 'utf8'), /status: postponed/u);
  });

  it('занятый слаг в очереди или в архиве — 409 с указанием поля, файлы не тронуты', async (t) => {
    const { runsRoot, project, tasks, root } = bed(`# Очередь\n\n${ITEM('one')}`);
    writeFileSync(join(root, 'archived.md'), `# Архив\n\n${ITEM('old')}`);
    const before = readFileSync(tasks, 'utf8');
    const server = await startServer(t, runsRoot);

    for (const slug of ['one', 'old']) {
      const refused = await post(server, { project, slug, fields: { title: 't', why: 'w', done_when: 'd' } });
      assert.equal(refused.code, 409, slug);
      assert.equal(refused.json['field'], 'slug');
      assert.match(String(refused.json['error']), new RegExp(slug, 'u'));
    }
    assert.equal(readFileSync(tasks, 'utf8'), before);
  });

  it('негодный слаг, пустое обязательное поле и незнакомый статус — 400 до записи', async (t) => {
    const { runsRoot, project, tasks } = bed(`# Очередь\n\n${ITEM('one')}`);
    const before = readFileSync(tasks, 'utf8');
    const server = await startServer(t, runsRoot);

    const badSlug = await post(server, { project, slug: 'Not A Slug', fields: { title: 't', why: 'w', done_when: 'd' } });
    assert.equal(badSlug.code, 400);
    assert.match(String(badSlug.json['error']), /slug/u);

    const empty = await post(server, { project, slug: 'x', fields: { title: '  ', why: 'w', done_when: 'd' } });
    assert.equal(empty.code, 400);
    assert.equal(empty.json['field'], 'title');

    const status = await post(server, { project, slug: 'x', status: 'done', fields: { title: 't', why: 'w', done_when: 'd' } });
    assert.equal(status.code, 400);

    const track = await post(server, { project, slug: 'x', fields: { title: 't', why: 'w', done_when: 'd', track: 'Not slug' } });
    assert.equal(track.code, 400, 'негодный track отвергнут разбором до записи');

    assert.equal(readFileSync(tasks, 'utf8'), before);
  });

  it('незнакомый проект — 400', async (t) => {
    const { runsRoot } = bed(`# Очередь\n\n${ITEM('one')}`);
    const server = await startServer(t, runsRoot);
    const refused = await post(server, { project: 'nope', slug: 'x', fields: { title: 't', why: 'w', done_when: 'd' } });
    assert.equal(refused.code, 400);
  });

  it('по пределу ожидания очереди — 409 с владельцем lock-файла, файл не тронут', async (t) => {
    const { runsRoot, project, tasks } = bed(`# Очередь\n\n${ITEM('one')}`);
    const before = readFileSync(tasks, 'utf8');
    const server = await startServer(t, runsRoot);
    writeFileSync(
      backlogLockPath(tasks),
      JSON.stringify({ pid: process.pid, host: hostname(), command: 'backlog pick', acquired_at: new Date().toISOString() }),
    );
    boardLockWait.current = { intervalMs: 10, timeoutMs: 300 };
    t.after(() => {
      boardLockWait.current = {};
    });

    const refused = await post(server, { project, slug: 'x', fields: { title: 't', why: 'w', done_when: 'd' } });

    assert.equal(refused.code, 409);
    assert.match(String(refused.json['error']), /backlog pick/u);
    assert.equal(readFileSync(tasks, 'utf8'), before);
  });
});
