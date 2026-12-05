import assert from 'node:assert/strict';
import { mkdirSync, symlinkSync, writeFileSync } from 'node:fs';
import { request } from 'node:http';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { projectKey } from '../src/parts/pipeline/run/journal/paths.js';
import { createUiServer, LOOPBACK, type UiServer } from '../src/parts/ui/daemon/server.js';
import { MAX_RAW_BYTES, RawFileRefusal, readJournalFile, resolveRawRunFile } from '../src/parts/ui/file.js';
import { makeJournalBed, seedRun } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * Файл прогона как есть (`GET /api/run/raw`): материалы ожидания решения —
 * картинки, документы, HTML. Отдаётся только файл внутри каталога прогона,
 * только известного типа, не крупнее потолка, с заголовками, держащими
 * содержимое вне источника витрины.
 */

function runBed(): { runDir: string; outside: string } {
  const base = tempDir('raw-');
  const runDir = join(base, 'run');
  mkdirSync(join(runDir, 'jobs', 'evidence'), { recursive: true });
  writeFileSync(join(runDir, 'jobs', 'evidence', '01-a.png'), Buffer.from([0x89, 0x50, 0x4e, 0x47]));
  writeFileSync(join(runDir, 'jobs', 'evidence', 'page.html'), '<script>1</script>');
  writeFileSync(join(runDir, 'jobs', 'evidence', 'tool.exe'), 'MZ');
  const outside = join(base, 'секрет.md');
  writeFileSync(outside, 'этого видеть нельзя');
  return { runDir, outside };
}

function refusal(action: () => unknown): number {
  try {
    action();
  } catch (error) {
    if (error instanceof RawFileRefusal) return error.status;
    throw error;
  }
  throw new Error('отказа не было');
}

describe('ui-raw-file: что отдаётся как есть', () => {
  it('картинка внутри каталога прогона — с типом по расширению', () => {
    const { runDir } = runBed();
    const file = resolveRawRunFile(runDir, 'jobs/evidence/01-a.png');
    assert.equal(file.mediaType, 'image/png');
    assert.equal(file.bytes, 4);
  });

  it('обход через .. и абсолютный путь отвергнуты кодом 400', () => {
    const { runDir } = runBed();
    assert.equal(refusal(() => resolveRawRunFile(runDir, '../секрет.md')), 400);
    assert.equal(refusal(() => resolveRawRunFile(runDir, 'jobs/../../секрет.md')), 400);
    assert.equal(refusal(() => resolveRawRunFile(runDir, '/etc/hosts')), 400);
  });

  it('символическая ссылка из каталога прогона наружу отвергнута — и в чтении журнала тоже', () => {
    const { runDir, outside } = runBed();
    symlinkSync(outside, join(runDir, 'jobs', 'evidence', 'leak.md'));
    assert.equal(refusal(() => resolveRawRunFile(runDir, 'jobs/evidence/leak.md')), 400);
    assert.throws(() => readJournalFile(runDir, 'jobs/evidence/leak.md'), /outside the run directory/);
  });

  it('неизвестный тип — 415, отсутствующий файл и каталог — 404', () => {
    const { runDir } = runBed();
    assert.equal(refusal(() => resolveRawRunFile(runDir, 'jobs/evidence/tool.exe')), 415);
    assert.equal(refusal(() => resolveRawRunFile(runDir, 'jobs/evidence/нет.png')), 404);
    assert.equal(refusal(() => resolveRawRunFile(runDir, 'jobs/evidence')), 404);
  });

  it('файл крупнее потолка — 413', () => {
    const { runDir } = runBed();
    writeFileSync(join(runDir, 'big.png'), Buffer.alloc(MAX_RAW_BYTES + 1));
    assert.equal(refusal(() => resolveRawRunFile(runDir, 'big.png')), 413);
  });
});

interface Answer {
  readonly code: number;
  readonly headers: Record<string, string | string[] | undefined>;
  readonly body: Buffer;
}

function get(server: UiServer, path: string, headers: Record<string, string> = {}): Promise<Answer> {
  return new Promise((resolve, reject) => {
    const req = request({ host: LOOPBACK, port: server.port, path, method: 'GET', headers }, (res) => {
      const chunks: Buffer[] = [];
      res.on('data', (chunk: Buffer) => chunks.push(chunk));
      res.on('end', () => resolve({ code: res.statusCode ?? 0, headers: res.headers, body: Buffer.concat(chunks) }));
    });
    req.on('error', reject);
    req.end();
  });
}

describe('ui-raw-file: маршрут GET /api/run/raw', () => {
  async function serve(t: { after: (fn: () => Promise<void>) => void }): Promise<{ server: UiServer; url: (path: string) => string }> {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, { runId: 'r1' });
    mkdirSync(join(journal.paths.dir, 'evidence'), { recursive: true });
    writeFileSync(join(journal.paths.dir, 'evidence', 'a.png'), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0, 1, 2]));
    writeFileSync(join(journal.paths.dir, 'evidence', 'game.html'), '<!doctype html><script>document.title=1</script>');
    writeFileSync(join(journal.paths.dir, 'evidence', 'logo.svg'), '<svg xmlns="http://www.w3.org/2000/svg"/>');
    const server = await createUiServer({ runsRoot, port: 0 });
    t.after(() => server.close());
    const run = encodeURIComponent(`${projectKey(projectRoot)}/r1`);
    return { server, url: (path) => `/api/run/raw?run=${run}&path=${encodeURIComponent(path)}` };
  }

  it('картинка отдаётся байтами, с nosniff и запретом встраивания чужими страницами', async (t) => {
    const { server, url } = await serve(t);
    const answer = await get(server, url('evidence/a.png'), { 'sec-fetch-site': 'same-origin' });
    assert.equal(answer.code, 200);
    assert.equal(answer.headers['content-type'], 'image/png');
    assert.deepEqual([...answer.body], [0x89, 0x50, 0x4e, 0x47, 0, 1, 2]);
    assert.equal(answer.headers['x-content-type-options'], 'nosniff');
    assert.equal(answer.headers['cross-origin-resource-policy'], 'same-origin');
    assert.match(String(answer.headers['content-security-policy']), /sandbox/);
  });

  it('HTML — в песочнице: скрипты исполняются в непрозрачном источнике; SVG — без скриптов', async (t) => {
    const { server, url } = await serve(t);
    const html = await get(server, url('evidence/game.html'));
    assert.equal(html.headers['content-type'], 'text/html; charset=utf-8');
    assert.equal(html.headers['content-security-policy'], 'sandbox allow-scripts');
    const svg = await get(server, url('evidence/logo.svg'));
    assert.equal(svg.headers['content-type'], 'image/svg+xml');
    assert.match(String(svg.headers['content-security-policy']), /default-src 'none'.*sandbox$/);
    assert.doesNotMatch(String(svg.headers['content-security-policy']), /allow-scripts/);
  });

  it('межсайтовый запрос и чужое имя хоста (DNS rebinding) — 403', async (t) => {
    const { server, url } = await serve(t);
    assert.equal((await get(server, url('evidence/a.png'), { 'sec-fetch-site': 'cross-site' })).code, 403);
    assert.equal((await get(server, url('evidence/a.png'), { 'sec-fetch-site': 'same-site' })).code, 403);
    assert.equal((await get(server, url('evidence/a.png'), { host: `attacker.example:${server.port}` })).code, 403);
    assert.equal((await get(server, url('evidence/a.png'), { host: `localhost:${server.port}` })).code, 200);
  });

  it('обход, неизвестный прогон и отсутствие параметров — отказ без содержимого файла', async (t) => {
    const { server, url } = await serve(t);
    assert.equal((await get(server, url('../../../projects.json'))).code, 400);
    assert.equal((await get(server, url('evidence/нет.png'))).code, 404);
    assert.equal((await get(server, '/api/run/raw?run=x%2Fnope&path=a.png')).code, 404);
    assert.equal((await get(server, '/api/run/raw')).code, 400);
  });
});
