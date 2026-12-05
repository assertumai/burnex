import assert from 'node:assert/strict';
import { request } from 'node:http';
import { appendFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { projectKey } from '../src/parts/pipeline/run/journal/paths.js';
import { readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import type { RunStatus } from '../src/parts/pipeline/run/journal/schema.js';
import { createUiServer, LOOPBACK, type UiServer } from '../src/parts/ui/daemon/server.js';
import { locateFailure } from '../src/parts/ui/runFailure.js';
import type { LaunchResumeOptions, LaunchRunOptions, SpawnedRunner } from '../src/parts/ui/runLaunch.js';
import { awaitLaunchedRun, exitedMessage, knownRuns } from '../src/parts/ui/runLaunch/launched.js';
import { readActivity } from '../src/parts/ui/activity.js';
import { buildSnapshot } from '../src/parts/ui/snapshot.js';
import { readStepTail } from '../src/parts/ui/stepOutput.js';
import { makeJournalBed, seedRun } from './helpers.js';

/**
 * Путь оператора в витрине со стороны демона (`ui-daemon`, `ui-dashboard`):
 * ответ запуска называет начатый прогон, снимок прогона несёт бюджет, указатель
 * отказа с хвостом вывода и данные для «запустить снова».
 */

/** Runner, который никогда не выходит сам: исход решает только каталог прогонов. */
function runner(pid: number | undefined, exited: Promise<number | null> = new Promise(() => undefined)): SpawnedRunner {
  return { pid, exited };
}

function postJson(server: UiServer, path: string, body: unknown): Promise<{ code: number; json: Record<string, unknown> }> {
  return new Promise((resolve, reject) => {
    const text = JSON.stringify(body);
    const req = request(
      {
        host: LOOPBACK,
        port: server.port,
        path,
        method: 'POST',
        headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text) },
      },
      (res) => {
        let received = '';
        res.setEncoding('utf8');
        res.on('data', (chunk: string) => (received += chunk));
        res.on('end', () =>
          resolve({ code: res.statusCode ?? 0, json: JSON.parse(received === '' ? '{}' : received) as Record<string, unknown> }),
        );
      },
    );
    req.on('error', reject);
    req.end(text);
  });
}

const PIPELINE_YAML =
  'version: 1\nkind: pipeline\nname: minimal\njobs:\n  build:\n    steps:\n      - id: compile\n        run: [echo, ok]\n        expect: [{ exit_code: 0 }]\n';

describe('ui-daemon: какой прогон начал runner', () => {
  it('находит новый каталог по pid в манифесте и не путает его с прежними и чужими', async () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const key = projectKey(projectRoot);
    seedRun(runsRoot, projectRoot, { runId: 'before', manifest: { pid: 4242 } });
    const known = knownRuns(runsRoot, key);
    // Прогон, стартовавший рядом в тот же миг, подписан другим pid.
    seedRun(runsRoot, projectRoot, { runId: 'neighbour', manifest: { pid: 999 } });
    seedRun(runsRoot, projectRoot, { runId: 'mine', manifest: { pid: 4242 } });

    const launched = await awaitLaunchedRun({ runsRoot, projectKey: key, known, child: runner(4242), timeoutMs: 500, pollMs: 5 });
    assert.deepEqual(launched, { kind: 'run', runId: 'mine' });
  });

  it('дожидается манифеста, появившегося после порождения', async () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const key = projectKey(projectRoot);
    const known = knownRuns(runsRoot, key);
    setTimeout(() => seedRun(runsRoot, projectRoot, { runId: 'late', manifest: { pid: 77 } }), 40);

    const launched = await awaitLaunchedRun({ runsRoot, projectKey: key, known, child: runner(77), timeoutMs: 2_000, pollMs: 5 });
    assert.deepEqual(launched, { kind: 'run', runId: 'late' });
  });

  it('runner вышел с ошибкой, не начав прогона, — это отказ с его кодом', async () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const key = projectKey(projectRoot);
    const launched = await awaitLaunchedRun({
      runsRoot,
      projectKey: key,
      known: knownRuns(runsRoot, key),
      child: runner(55, Promise.resolve(2)),
      timeoutMs: 2_000,
      pollMs: 5,
    });
    assert.deepEqual(launched, { kind: 'exited', exitCode: 2 });
  });

  it('короткий прогон, успевший записать манифест и выйти, найден, а не объявлен несостоявшимся', async () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const key = projectKey(projectRoot);
    const known = knownRuns(runsRoot, key);
    seedRun(runsRoot, projectRoot, { runId: 'quick', status: 'failed', manifest: { pid: 61 } });

    const launched = await awaitLaunchedRun({ runsRoot, projectKey: key, known, child: runner(61, Promise.resolve(1)), pollMs: 5 });
    assert.deepEqual(launched, { kind: 'run', runId: 'quick' });
  });

  it('выход с кодом 0 без прогона и истёкший срок — не отказ: ответ уходит без идентификатора', async () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const key = projectKey(projectRoot);
    const known = knownRuns(runsRoot, key);

    assert.deepEqual(
      await awaitLaunchedRun({ runsRoot, projectKey: key, known, child: runner(62, Promise.resolve(0)), pollMs: 5 }),
      { kind: 'pending' },
    );
    assert.deepEqual(
      await awaitLaunchedRun({ runsRoot, projectKey: key, known, child: runner(63), timeoutMs: 30, pollMs: 5 }),
      { kind: 'pending' },
    );
  });

  it('процесс, который не удалось породить, — отказ', async () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const key = projectKey(projectRoot);
    const launched = await awaitLaunchedRun({
      runsRoot,
      projectKey: key,
      known: knownRuns(runsRoot, key),
      child: runner(undefined, Promise.resolve(null)),
    });
    assert.deepEqual(launched, { kind: 'exited', exitCode: null });
  });

  it('фраза отказа называет команду, код и где прочитать причину', () => {
    assert.match(exitedMessage('burnex run p.yml', 2), /^burnex run p\.yml exited with code 2 before a run was created\./);
    assert.match(exitedMessage('burnex run p.yml', null), /could not be started/);
  });
});

describe('ui-daemon: ответ запуска называет прогон', () => {
  it('POST /api/run отвечает идентификатором прогона, начатого порождённым процессом', async (t) => {
    const { runsRoot, projectRoot } = makeJournalBed();
    seedRun(runsRoot, projectRoot, { runId: 'seed' });
    writeFileSync(join(projectRoot, 'burnex.yml'), PIPELINE_YAML);
    const key = projectKey(projectRoot);
    const launchRun = (options: LaunchRunOptions): void => {
      seedRun(runsRoot, projectRoot, { runId: 'started', status: 'running', manifest: { pid: 31337 } });
      options.onSpawn?.(runner(31337));
    };
    const server = await createUiServer({ runsRoot, port: 0, launchRun });
    t.after(() => server.close());

    const answer = await postJson(server, '/api/run', { project: key, pipeline: 'burnex.yml' });
    assert.equal(answer.code, 202);
    assert.deepEqual(answer.json, { ok: true, runId: 'started' });
  });

  it('runner, вышедший до прогона, — 422 с фразой, а не молчаливое принятие', async (t) => {
    const { runsRoot, projectRoot } = makeJournalBed();
    seedRun(runsRoot, projectRoot, { runId: 'seed' });
    writeFileSync(join(projectRoot, 'burnex.yml'), PIPELINE_YAML);
    const key = projectKey(projectRoot);
    const launchRun = (options: LaunchRunOptions): void => options.onSpawn?.(runner(31338, Promise.resolve(1)));
    const server = await createUiServer({ runsRoot, port: 0, launchRun });
    t.after(() => server.close());

    const answer = await postJson(server, '/api/run', { project: key, pipeline: 'burnex.yml' });
    assert.equal(answer.code, 422);
    assert.match(String(answer.json['error']), /burnex run burnex\.yml exited with code 1 before a run was created/);
  });

  it('пуск, не сообщивший о процессе, принимается без идентификатора — как прежде', async (t) => {
    const { runsRoot, projectRoot } = makeJournalBed();
    seedRun(runsRoot, projectRoot, { runId: 'seed' });
    writeFileSync(join(projectRoot, 'burnex.yml'), PIPELINE_YAML);
    const key = projectKey(projectRoot);
    const server = await createUiServer({ runsRoot, port: 0, launchRun: () => undefined });
    t.after(() => server.close());

    const answer = await postJson(server, '/api/run', { project: key, pipeline: 'burnex.yml' });
    assert.equal(answer.code, 202);
    assert.deepEqual(answer.json, { ok: true });
  });

  it('POST /api/run/resume отвечает идентификатором нового прогона', async (t) => {
    const { runsRoot, projectRoot } = makeJournalBed();
    writeFileSync(join(projectRoot, 'burnex.yml'), PIPELINE_YAML);
    seedRun(runsRoot, projectRoot, { runId: 'seed', status: 'failed' });
    const key = projectKey(projectRoot);
    const launchResume = (options: LaunchResumeOptions): void => {
      seedRun(runsRoot, projectRoot, { runId: 'resumed', status: 'running', manifest: { pid: 31339, resumed_from: 'seed' } });
      options.onSpawn?.(runner(31339));
    };
    const server = await createUiServer({ runsRoot, port: 0, launchResume });
    t.after(() => server.close());

    const answer = await postJson(server, '/api/run/resume', { run: `${key}/seed`, from: 'build' });
    assert.equal(answer.code, 202);
    assert.deepEqual(answer.json, { ok: true, runId: 'resumed' });
  });

  it('возобновление, отказавшее до прогона, — 422 с командой в фразе', async (t) => {
    const { runsRoot, projectRoot } = makeJournalBed();
    writeFileSync(join(projectRoot, 'burnex.yml'), PIPELINE_YAML);
    seedRun(runsRoot, projectRoot, { runId: 'seed', status: 'failed' });
    const key = projectKey(projectRoot);
    const launchResume = (options: LaunchResumeOptions): void => options.onSpawn?.(runner(31340, Promise.resolve(1)));
    const server = await createUiServer({ runsRoot, port: 0, launchResume });
    t.after(() => server.close());

    const answer = await postJson(server, '/api/run/resume', { run: `${key}/seed`, from: 'build' });
    assert.equal(answer.code, 422);
    assert.match(String(answer.json['error']), /burnex resume seed --from build exited with code 1/);
  });
});

describe('ui-dashboard: указатель отказа', () => {
  const ok = { id: 'lint', status: 'success' as const, attempts: 1 };

  it('идущий и успешный прогон указателя не имеют', () => {
    assert.equal(locateFailure('running', [{ id: 'a', status: 'running', steps: [] }], undefined, undefined), undefined);
    assert.equal(locateFailure('success', [{ id: 'a', status: 'success', steps: [ok] }], undefined, undefined), undefined);
  });

  it('отказ шага: последний упавший шаг первой упавшей работы, с причиной и числом попыток', () => {
    const pointer = locateFailure(
      'failed',
      [
        { id: 'prep', status: 'success', steps: [ok] },
        {
          id: 'build',
          status: 'failed',
          reason: 'job failed',
          steps: [ok, { id: 'test', status: 'failed', reason: 'exit code 2', attempts: 3 }],
        },
      ],
      undefined,
      undefined,
    );
    assert.deepEqual(pointer, { kind: 'failed', job: 'build', step: 'test', reason: 'exit code 2', attempts: 3 });
  });

  it('упавшая работа без упавшего шага называет причину работы', () => {
    assert.deepEqual(locateFailure('failed', [{ id: 'build', status: 'failed', reason: 'needs failed', steps: [] }], undefined, undefined), {
      kind: 'failed',
      job: 'build',
      reason: 'needs failed',
    });
  });

  it('превышение потолка: работа и шаг — из записи движка', () => {
    const exceeded = { scope: 'pipeline', dimension: 'tokens' as const, used: 120, limit: 100, at: '2026-08-01T00:01:00.000Z', job: 'build', step: 'test' };
    const pointer = locateFailure(
      'budget_exceeded',
      [{ id: 'build', status: 'budget_exceeded', steps: [{ id: 'test', status: 'budget_exceeded', attempts: 1 }] }],
      exceeded,
      undefined,
    );
    assert.deepEqual(pointer, { kind: 'budget', job: 'build', step: 'test', attempts: 1 });
  });

  it('отклонение человеком: шаг с решением reject и причина решения', () => {
    const pointer = locateFailure(
      'canceled',
      [
        {
          id: 'gate',
          status: 'canceled',
          steps: [{ id: 'ask', status: 'canceled', attempts: 1, decision: { outcome: 'deny', effect: 'reject', by: 'user', reason: 'not ready' } }],
        },
      ],
      undefined,
      undefined,
    );
    assert.deepEqual(pointer, { kind: 'rejected', job: 'gate', step: 'ask', reason: 'not ready' });
  });

  it('оборванный прогон указывает на работу, которая шла', () => {
    assert.deepEqual(
      locateFailure('running', [{ id: 'a', status: 'success', steps: [ok] }, { id: 'b', status: 'running', steps: [] }], undefined, {}),
      { kind: 'interrupted', job: 'b' },
    );
    // Обрыв, записанный сверкой: работа уже помечена отказом, и указатель
    // берёт её из записи возобновления, а не из первого упавшего.
    assert.deepEqual(
      locateFailure(
        'failed',
        [
          { id: 'a', status: 'failed', reason: 'exit 1', steps: [] },
          { id: 'b', status: 'failed', reason: 'процесс исчез', steps: [] },
        ],
        undefined,
        { blockedBy: 'b' },
      ),
      { kind: 'interrupted', job: 'b', reason: 'процесс исчез' },
    );
  });
});

describe('ui-dashboard: хвост вывода упавшего шага', () => {
  function bed() {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, { runId: 'run-tail', status: 'failed' });
    return { journal };
  }

  it('у командного шага — последние строки stderr, без хвостовых пустых', () => {
    const { journal } = bed();
    const dir = journal.prepareStep('build', 1, 'test', undefined, 1);
    journal.writeStepFile(dir, 'stdout.log', 'compiling\n');
    journal.writeStepFile(dir, 'stderr.log', 'one\ntwo\nthree\nfour\n\n');

    assert.deepEqual(readStepTail(journal.paths, 'build', 'test', 'run', 3), { stream: 'stderr', lines: ['two', 'three', 'four'] });
  });

  it('пустой stderr уступает stdout', () => {
    const { journal } = bed();
    const dir = journal.prepareStep('build', 1, 'test', undefined, 1);
    journal.writeStepFile(dir, 'stdout.log', 'FAIL test.js\n');
    journal.writeStepFile(dir, 'stderr.log', '');

    assert.deepEqual(readStepTail(journal.paths, 'build', 'test', 'run', 20), { stream: 'stdout', lines: ['FAIL test.js'] });
  });

  it('у агентского шага — текст последней реплики, а не лента записей бэкенда', () => {
    const { journal } = bed();
    const dir = journal.prepareStep('build', 1, 'code', undefined, 1);
    journal.writeStepFile(
      dir,
      'stdout.log',
      [
        JSON.stringify({ type: 'assistant', message: { content: [{ type: 'text', text: 'looking' }] } }),
        JSON.stringify({ type: 'result', subtype: 'error', is_error: true, result: 'I could not finish:\nthe tests fail' }),
      ].join('\n') + '\n',
    );

    assert.deepEqual(readStepTail(journal.paths, 'build', 'code', 'agent', 20), {
      stream: 'transcript',
      lines: ['I could not finish:', 'the tests fail'],
    });
  });

  it('нет каталога шага или вывода — хвоста нет, и это не ошибка', () => {
    const { journal } = bed();
    assert.equal(readStepTail(journal.paths, 'build', 'none', 'run', 20), undefined);
    const dir = journal.prepareStep('build', 1, 'quiet', undefined, 1);
    journal.writeStepFile(dir, 'stdout.log', '');
    assert.equal(readStepTail(journal.paths, 'build', 'quiet', 'run', 20), undefined);
    assert.equal(readStepTail(journal.paths, 'build', 'quiet', 'review', 20), undefined);
  });
});

describe('ui-dashboard: снимок прогона для шапки и полосы отказа', () => {
  const FAILED_JOBS: RunStatus['jobs'] = [
    {
      id: 'build',
      status: 'failed',
      started_at: '2026-08-01T00:00:00.000Z',
      finished_at: '2026-08-01T00:01:00.000Z',
      steps: [
        {
          id: 'test',
          index: 1,
          kind: 'run',
          key: 'k1',
          status: 'failed',
          reason: 'exit code 2',
          attempts: [
            { attempt: 1, status: 'failed', started_at: '2026-08-01T00:00:00.000Z', finished_at: '2026-08-01T00:01:00.000Z' },
          ],
        },
      ],
    },
  ];

  it('несёт объявленный бюджет рядом с расходом, начало и конец прогона', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      runId: 'run-budget',
      budget: {
        tokens_used: 1_500,
        tokens_limit: 2_000,
        cost_used_usd: 0.5,
        cost_limit_usd: 2,
        cost_source: 'catalog',
        wallclock_ms: 60_000,
        wallclock_limit_ms: 600_000,
      },
    });

    const snapshot = buildSnapshot(journal.paths, projectKey(projectRoot));
    assert.deepEqual(snapshot.budget, {
      tokensUsed: 1_500,
      tokensLimit: 2_000,
      costUsedUsd: 0.5,
      costLimitUsd: 2,
      costSource: 'catalog',
      wallclockMs: 60_000,
      wallclockLimitMs: 600_000,
      asOf: '2026-08-01T00:05:00.000Z',
      ticking: false,
    });
    assert.equal(snapshot.startedAt, '2026-08-01T00:00:00.000Z');
    assert.equal(snapshot.finishedAt, '2026-08-01T00:05:00.000Z');
  });

  it('потолка, которого пайплайн не объявил, в снимке нет', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, { runId: 'run-plain' });
    const budget = buildSnapshot(journal.paths, projectKey(projectRoot)).budget;
    assert.equal(budget?.tokensUsed, 0);
    assert.equal('tokensLimit' in (budget ?? {}), false);
    assert.equal('costLimitUsd' in (budget ?? {}), false);
    assert.equal('wallclockLimitMs' in (budget ?? {}), false);
  });

  it('время бюджета идёт только у живого прогона, который не ждёт решения', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const key = projectKey(projectRoot);
    const alive = { started_at: new Date().toISOString(), pid: process.pid, finished_at: undefined } as never;
    const running = seedRun(runsRoot, projectRoot, { runId: 'run-live', status: 'running', manifest: alive });
    const waiting = seedRun(runsRoot, projectRoot, {
      runId: 'run-wait',
      status: 'running',
      manifest: alive,
      awaiting: [{ wait_id: 'w', job: 'gate', step: 'ask', outcomes: { ok: { effect: 'continue' } }, since: '2026-08-01T00:00:02.000Z' }],
    });

    assert.equal(buildSnapshot(running.paths, key).budget?.ticking, true);
    assert.equal(buildSnapshot(waiting.paths, key).budget?.ticking, false);
  });

  it('упавший прогон: указатель отказа с хвостом вывода и команда возобновления движка', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, { runId: 'run-failed', status: 'failed', jobs: FAILED_JOBS });
    const dir = journal.prepareStep('build', 1, 'test', undefined, 1);
    journal.writeStepFile(dir, 'stderr.log', 'AssertionError: expected 1\n');
    const status = readStatus(journal.paths);
    journal.writeStatus({ ...status, resume: { command: 'burnex resume failed --from build', blocked_by: 'build' } });

    const snapshot = buildSnapshot(journal.paths, projectKey(projectRoot));
    assert.deepEqual(snapshot.failure, {
      kind: 'failed',
      job: 'build',
      step: 'test',
      reason: 'exit code 2',
      attempts: 1,
      tail: { stream: 'stderr', lines: ['AssertionError: expected 1'] },
    });
    assert.deepEqual(snapshot.resume, { command: 'burnex resume failed --from build', blockedBy: 'build' });
    assert.equal('abandoned' in snapshot, false);
  });

  it('состояние running без живого процесса — оборванный прогон с указателем на шедшую работу', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      runId: 'run-lost',
      status: 'running',
      // Мёртвый владелец: pid, которого нет ни у одного процесса.
      manifest: { started_at: new Date().toISOString(), pid: 999_999_999 },
      jobs: [{ id: 'build', status: 'running', started_at: '2026-08-01T00:00:00.000Z', steps: [] }],
    });

    const snapshot = buildSnapshot(journal.paths, projectKey(projectRoot));
    // Снимок сам сверяет прогон: обрыв записан, статус — отказ, а указатель
    // называет работу, которая шла, и предлагает продолжить с неё.
    assert.equal(snapshot.status, 'failed');
    assert.equal(snapshot.interrupted, true);
    assert.equal('abandoned' in snapshot, false);
    assert.equal(snapshot.failure?.kind, 'interrupted');
    assert.equal(snapshot.failure?.job, 'build');
    assert.deepEqual(snapshot.resume, { command: 'burnex resume lost --from build', blockedBy: 'build' });
    assert.equal(snapshot.budget?.ticking, false);
  });

  it('несёт то, чем прогон запущен: файл пайплайна относительно проекта, входы, env, режим и агента', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      runId: 'run-launch',
      manifest: {
        pipeline_file: join(projectRoot, '.burnex', 'pipelines', 'nightly.yml'),
        inputs: { target: 'release', retries: 3 },
        env_overrides: { MODE: 'ci' },
        mode: 'shadow',
        agent_override: 'codex',
        resumed_from: 'run-before',
      },
    });

    const snapshot = buildSnapshot(journal.paths, projectKey(projectRoot));
    assert.deepEqual(snapshot.launch, {
      pipeline: '.burnex/pipelines/nightly.yml',
      inputs: { target: 'release', retries: '3' },
      env: { MODE: 'ci' },
      shadow: true,
      agent: 'codex',
    });
    assert.equal(snapshot.resumedFrom, 'run-before');
  });

  it('пайплайн поставки назван своим адресом, а не путём в установке', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      runId: 'run-packaged',
      manifest: { pipeline_file: '/opt/burnex/pipelines/review.yml', pipeline_address: 'burnex:review' },
    });
    assert.equal(buildSnapshot(journal.paths, projectKey(projectRoot)).launch?.pipeline, 'burnex:review');
  });
});

describe('ui-dashboard: причина отказа шага и текущая работа', () => {
  it('упавший шаг несёт причину из перечня движка и первую непройденную жёсткую проверку', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      runId: 'run-check',
      status: 'failed',
      jobs: [
        {
          id: 'build',
          status: 'failed',
          steps: [
            {
              id: 'test',
              index: 1,
              kind: 'run',
              key: 'k1',
              status: 'failed',
              reason: 'код возврата 2',
              cause: 'expect_failed',
              attempts: [{ attempt: 1, status: 'failed', started_at: '2026-08-01T00:00:00.000Z', finished_at: '2026-08-01T00:01:00.000Z' }],
            },
          ],
        },
      ],
    });
    const dir = journal.prepareStep('build', 1, 'test', undefined, 1);
    journal.writeStepFile(
      dir,
      'expect.json',
      JSON.stringify([
        {
          attempt: 1,
          results: [
            { predicate: 'file_exists', passed: false, hard: false },
            { predicate: 'exit_code', passed: false, hard: true, expected: 0, actual: 2 },
          ],
        },
      ]),
    );

    const snapshot = buildSnapshot(journal.paths, projectKey(projectRoot));
    assert.equal(snapshot.jobs[0]?.steps[0]?.cause, 'expect_failed');
    assert.equal(snapshot.failure?.cause, 'expect_failed');
    assert.deepEqual(snapshot.failure?.check, { predicate: 'exit_code', expected: 0, actual: 2 });
  });

  it('текущая работа — незакрытый step.started; пауза бэкенда — пока её срок не прошёл', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, { runId: 'run-activity', status: 'running' });
    const now = Date.parse('2026-08-01T00:10:00.000Z');
    const lines = [
      { ts: '2026-08-01T00:01:00.000Z', kind: 'step.started', job: 'prep', step: 'lint', attempt: 1 },
      { ts: '2026-08-01T00:02:00.000Z', kind: 'step.finished', job: 'prep', step: 'lint', attempt: 1 },
      { ts: '2026-08-01T00:03:00.000Z', kind: 'step.started', job: 'build', step: 'code', attempt: 2 },
      { ts: '2026-08-01T00:09:00.000Z', kind: 'backend.waiting', job: 'build', step: 'code', class: 'rate_limit', retry: 2, max_retries: 5, wait_ms: 120_000, until: now + 60_000 },
    ];
    appendFileSync(journal.paths.events, lines.map((line) => `${JSON.stringify(line)}\n`).join(''));

    assert.deepEqual(readActivity(journal.paths, now), [
      {
        job: 'build',
        step: 'code',
        attempt: 2,
        startedAt: '2026-08-01T00:03:00.000Z',
        waiting: { until: new Date(now + 60_000).toISOString(), reason: 'rate_limit', retry: 2, maxRetries: 5 },
      },
    ]);
    // Срок паузы прошёл, а `backend.resumed` ещё не дописан: шаг уже не ждёт.
    assert.equal(readActivity(journal.paths, now + 120_000)[0]?.waiting, undefined);

    appendFileSync(journal.paths.events, `${JSON.stringify({ ts: '2026-08-01T00:11:00.000Z', kind: 'step.finished', job: 'build', step: 'code', attempt: 2 })}\n`);
    assert.deepEqual(readActivity(journal.paths, now), []);
  });

  it('снимок живого прогона несёт текущую работу, законченного — нет', () => {
    const { runsRoot, projectRoot } = makeJournalBed();
    const live = seedRun(runsRoot, projectRoot, { runId: 'run-live-activity', status: 'running' });
    appendFileSync(live.paths.events, `${JSON.stringify({ ts: '2026-08-01T00:03:00.000Z', kind: 'step.started', job: 'build', step: 'code', attempt: 1 })}\n`);
    assert.equal(buildSnapshot(live.paths, projectKey(projectRoot)).activity?.[0]?.step, 'code');

    const done = seedRun(runsRoot, projectRoot, { runId: 'run-done-activity', status: 'success' });
    appendFileSync(done.paths.events, `${JSON.stringify({ ts: '2026-08-01T00:03:00.000Z', kind: 'step.started', job: 'build', step: 'code', attempt: 1 })}\n`);
    assert.equal(buildSnapshot(done.paths, projectKey(projectRoot)).activity, undefined);
  });
});
