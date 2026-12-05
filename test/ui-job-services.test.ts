import assert from 'node:assert/strict';
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { readJobServices } from '../src/parts/ui/jobServices.js';
import { buildSnapshot } from '../src/parts/ui/snapshot.js';
import { projectKey } from '../src/parts/pipeline/run/journal/paths.js';
import type { RunJournal } from '../src/parts/pipeline/run/journal/writer.js';
import { makeJournalBed, seedRun } from './helpers.js';

/** События сервиса — строками журнала событий, как их пишет движок. */
function event(journal: RunJournal, fields: Record<string, unknown>): void {
  appendFileSync(journal.paths.events, `${JSON.stringify({ ts: '2026-08-01T00:00:00.000Z', run_id: journal.paths.runId, ...fields })}\n`);
}

/** Каталог логов сервиса с выводом в stdout — как его заводит движок. */
function serviceLogs(journal: RunJournal, job: string, service: string): string {
  const dir = join('jobs', job, 'services', service);
  mkdirSync(join(journal.paths.dir, dir), { recursive: true });
  writeFileSync(join(journal.paths.dir, dir, 'stdout.log'), 'listening\n');
  return dir;
}

describe('ui-dashboard: сервисы работы в снимке прогона', () => {
  it('без каталога сервисов журнал событий не читается, и сервисов нет', () => {
    const bed = makeJournalBed();
    const journal = seedRun(bed.runsRoot, bed.projectRoot, { runId: 'plain' });
    event(journal, { kind: 'service.started', job: 'build', service: 'db', log: 'jobs/build/services/db' });
    assert.equal(readJobServices(journal.paths, false).size, 0);
    assert.equal('services' in (buildSnapshot(journal.paths, projectKey(bed.projectRoot)).jobs[0] ?? {}), false);
  });

  it('запуск, готовность и адрес; вывод — путями относительно прогона', () => {
    const bed = makeJournalBed();
    const journal = seedRun(bed.runsRoot, bed.projectRoot, { runId: 'svc' });
    const log = serviceLogs(journal, 'index', 'search');
    event(journal, { kind: 'service.started', job: 'index', service: 'search', port: 7900, url: 'http://127.0.0.1:7900', log });
    event(journal, { kind: 'service.ready', job: 'index', service: 'search', waited_ms: 120 });

    const [search] = readJobServices(journal.paths, true).get('index') ?? [];
    assert.equal(search?.state, 'ready');
    assert.equal(search?.url, 'http://127.0.0.1:7900');
    assert.deepEqual(search?.logs, [{ name: 'stdout.log', path: join(log, 'stdout.log'), bytes: 10 }]);

    // Прогон мёртв, а выхода никто не записал: адрес больше не ответит.
    assert.equal(readJobServices(journal.paths, false).get('index')?.[0]?.state, 'stopped');
  });

  it('снятие движком — «stopped», выход посреди работы — «exited» с кодом и словами движка', () => {
    const bed = makeJournalBed();
    const journal = seedRun(bed.runsRoot, bed.projectRoot, { runId: 'exit' });
    const db = serviceLogs(journal, 'build', 'db');
    const web = serviceLogs(journal, 'build', 'web');
    event(journal, { kind: 'service.started', job: 'build', service: 'db', log: db });
    event(journal, { kind: 'service.started', job: 'build', service: 'web', log: web });
    event(journal, { kind: 'service.exited', job: 'build', service: 'db', exit_code: 0, signal: null, expected: true });
    event(journal, { kind: 'service.exited', job: 'build', service: 'web', exit_code: 1, signal: null, expected: false, detail: 'сервис вышел' });

    const services = readJobServices(journal.paths, true).get('build') ?? [];
    assert.deepEqual(
      services.map((service) => [service.name, service.state, service.exitCode]),
      [
        ['db', 'stopped', 0],
        ['web', 'exited', 1],
      ],
    );
    assert.equal(services[1]?.detail, 'сервис вышел');
  });

  it('строка, испорченная посреди журнала, не роняет снимок', () => {
    const bed = makeJournalBed();
    const journal = seedRun(bed.runsRoot, bed.projectRoot, { runId: 'broken' });
    const log = serviceLogs(journal, 'build', 'db');
    appendFileSync(journal.paths.events, '{"kind":"service.started", обрыв\n');
    event(journal, { kind: 'service.started', job: 'build', service: 'db', log });
    assert.equal(readJobServices(journal.paths, true).get('build')?.length, 1);
  });
});

describe('ui-dashboard: прогон, в котором всё пропущено', () => {
  it('признак all_skipped состояния доходит до снимка; у обычного прогона его нет', () => {
    const bed = makeJournalBed();
    const key = projectKey(bed.projectRoot);
    const skipped = seedRun(bed.runsRoot, bed.projectRoot, { runId: 'skipped', jobs: [{ id: 'docs', status: 'skipped', steps: [] }] });
    const state = JSON.parse(readFileSync(skipped.paths.status, 'utf8')) as Record<string, unknown>;
    writeFileSync(skipped.paths.status, JSON.stringify({ ...state, all_skipped: true }));
    const plain = seedRun(bed.runsRoot, bed.projectRoot, { runId: 'plain' });

    assert.equal(buildSnapshot(skipped.paths, key).allSkipped, true);
    assert.equal('allSkipped' in buildSnapshot(plain.paths, key), false);
  });
});
