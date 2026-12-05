import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { bookkeep, bookkeepAsync } from '../src/parts/pipeline/run/bookkeeping.js';
import { projectKey } from '../src/parts/pipeline/run/journal/paths.js';
import { readEvents, readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import {
  atomicWrite,
  isJournalTemporary,
  RunJournal,
  sweepStaleTemporaries,
} from '../src/parts/pipeline/run/journal/writer.js';
import { makeJournalBed, seedRun } from './helpers.js';
import { tempDir } from './tmp.js';

/** pid процесса, которого заведомо уже нет: дочерний завершён и собран. */
function deadPid(): number {
  const child = spawnSync(process.execPath, ['-e', '']);
  assert.ok(child.pid !== undefined);
  return child.pid;
}

describe('run-journal: атомарная запись', () => {
  it('заменяет документ целиком и не оставляет временного файла — со сбросом на диск и без', () => {
    const dir = tempDir('atomic-');
    const path = join(dir, 'status.json');

    atomicWrite(path, 'первое\n');
    atomicWrite(path, 'второе\n', { durable: true });

    assert.equal(readFileSync(path, 'utf8'), 'второе\n');
    assert.deepEqual(readdirSync(dir), ['status.json']);
  });

  it('отказ записи называет путь и не оставляет временного файла', () => {
    const dir = tempDir('atomic-');
    // На месте документа — непустой каталог: переименование поверх него откажет.
    const path = join(dir, 'status.json');
    mkdirSync(path);
    writeFileSync(join(path, 'занято'), 'x');

    assert.throws(() => atomicWrite(path, 'x', { durable: true }), /Не удалось записать .*status\.json/);
    assert.deepEqual(readdirSync(dir), ['status.json']);
  });

  it('состояние и манифест прогона читаются после записи со сбросом', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, { status: 'running' });
    journal.event({ kind: 'run.started', pipeline: 'demo', run_id: journal.paths.runId });
    journal.event({ kind: 'job.started', job: 'build' });
    journal.event({ kind: 'job.finished', job: 'build', status: 'success' });

    assert.equal(readStatus(journal.paths).status, 'running');
    assert.deepEqual(readEvents(journal.paths).map((event) => event.seq), [0, 1, 2]);
  });
});

describe('run-journal: временные файлы оборванной записи', () => {
  it('опознаёт имя временного файла атомарной записи', () => {
    assert.equal(isJournalTemporary('status.json.tmp-4242'), true);
    assert.equal(isJournalTemporary('status.json'), false);
    assert.equal(isJournalTemporary('notes.tmp-draft'), false);
  });

  it('снимает файлы умерших процессов и не трогает запись, идущую прямо сейчас', () => {
    const dir = tempDir('sweep-');
    const dead = deadPid();
    writeFileSync(join(dir, `status.json.tmp-${dead}`), 'обрывок');
    writeFileSync(join(dir, `run.json.tmp-${process.pid}`), 'пишется');
    writeFileSync(join(dir, 'status.json'), '{}');

    assert.equal(sweepStaleTemporaries(dir), 1);
    assert.deepEqual(readdirSync(dir).sort(), [`run.json.tmp-${process.pid}`, 'status.json']);
  });

  it('вглубь идёт только по просьбе и обходит названные каталоги', () => {
    const dir = tempDir('sweep-');
    const dead = deadPid();
    const stale = `step.json.tmp-${dead}`;
    mkdirSync(join(dir, 'jobs', 'build'), { recursive: true });
    mkdirSync(join(dir, 'workspace'), { recursive: true });
    writeFileSync(join(dir, 'jobs', 'build', stale), 'x');
    writeFileSync(join(dir, 'workspace', stale), 'файл рабочего дерева');

    assert.equal(sweepStaleTemporaries(dir), 0, 'без просьбы подкаталоги не обходятся');
    assert.equal(sweepStaleTemporaries(dir, { recursive: true, skip: new Set(['workspace']) }), 1);
    assert.ok(!existsSync(join(dir, 'jobs', 'build', stale)));
    assert.ok(existsSync(join(dir, 'workspace', stale)), 'чужой каталог уборке не принадлежит');
  });

  it('отсутствующий каталог — не отказ', () => {
    assert.equal(sweepStaleTemporaries(join(tempDir('sweep-'), 'нет')), 0);
  });

  it('новый прогон снимает обрывок указателя проектов, оставшийся от умершего процесса', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const stale = join(runsRoot, `projects.json.tmp-${deadPid()}`);
    writeFileSync(stale, '{"обрывок":');

    RunJournal.create({ runsRoot, projectRoot });

    assert.ok(!existsSync(stale));
    const index = JSON.parse(readFileSync(join(runsRoot, 'projects.json'), 'utf8')) as Record<string, { path: string }>;
    assert.equal(index[projectKey(projectRoot)]?.path, projectRoot);
  });
});

describe('run-journal: указатель проектов — учёт, а не условие прогона', () => {
  it('отказ записи указателя не мешает завести прогон', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    // На месте указателя — непустой каталог: записать его нельзя.
    mkdirSync(join(runsRoot, 'projects.json'));
    writeFileSync(join(runsRoot, 'projects.json', 'занято'), 'x');

    const journal = RunJournal.create({ runsRoot, projectRoot });

    assert.ok(existsSync(journal.paths.dir));
    assert.ok(existsSync(journal.paths.jobs));
  });
});

describe('bookkeeping: отказ учёта не останавливает исполнение', () => {
  /** Журнал, который не может записать событие: диск полон, каталог снят. */
  function brokenJournal(): RunJournal {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = RunJournal.create({ runsRoot, projectRoot });
    // На месте файла событий — каталог: дозапись в него откажет.
    mkdirSync(journal.paths.events);
    return journal;
  }

  /** Подменить поток ошибок на время вызова и вернуть написанное. */
  function captureStderr<T>(fn: () => T): { result: T; text: string } {
    const original = process.stderr.write.bind(process.stderr);
    let text = '';
    process.stderr.write = ((chunk: string | Uint8Array) => {
      text += typeof chunk === 'string' ? chunk : Buffer.from(chunk).toString('utf8');
      return true;
    }) as typeof process.stderr.write;
    try {
      return { result: fn(), text };
    } finally {
      process.stderr.write = original;
    }
  }

  it('отказ операции пишется событием и возвращается как отсутствие результата', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = RunJournal.create({ runsRoot, projectRoot });

    const result = bookkeep({ journal, job: 'build', step: 'compile' }, 'снятие якоря', () => {
      throw new Error('git недоступен');
    });

    assert.equal(result, undefined);
    const event = readEvents(journal.paths).at(-1);
    assert.ok(event !== undefined && event.kind === 'bookkeeping.failed');
    assert.equal(event.operation, 'снятие якоря');
    assert.equal(event.detail, 'git недоступен');
  });

  it('когда не пишется и сам журнал, отказ назван в потоке ошибок и наружу не идёт', () => {
    const journal = brokenJournal();

    const { result, text } = captureStderr(() =>
      bookkeep({ journal }, 'снятие якоря', () => {
        throw new Error('git недоступен');
      }),
    );

    assert.equal(result, undefined);
    assert.match(text, /отказ учёта «снятие якоря» не записан в журнал .*: git недоступен/);
  });

  it('то же для асинхронной операции', async () => {
    const journal = brokenJournal();
    const original = process.stderr.write.bind(process.stderr);
    let text = '';
    process.stderr.write = ((chunk: string | Uint8Array) => {
      text += typeof chunk === 'string' ? chunk : Buffer.from(chunk).toString('utf8');
      return true;
    }) as typeof process.stderr.write;
    try {
      const result = await bookkeepAsync({ journal }, 'вычисление диффа', async () => {
        throw new Error('дерево исчезло');
      });
      assert.equal(result, undefined);
    } finally {
      process.stderr.write = original;
    }
    assert.match(text, /отказ учёта «вычисление диффа»/);
  });
});
