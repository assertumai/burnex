import assert from 'node:assert/strict';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { runGcCommand } from '../src/parts/pipeline/commands/gc.js';
import type { ParsedArgs } from '../src/kernel/cli/args.js';
import { ExitCode, isBurnexError } from '../src/kernel/errors.js';
import { projectKey } from '../src/parts/pipeline/run/journal/paths.js';
import { readStatus } from '../src/parts/pipeline/run/journal/reader.js';
import { readUsageStore } from '../src/parts/pipeline/run/journal/usageStore.js';
import { RunJournal } from '../src/parts/pipeline/run/journal/writer.js';
import type { RunManifest, RunStatus } from '../src/parts/pipeline/run/journal/schema.js';
import { tempDir } from './tmp.js';

function args(flags: ParsedArgs['flags'] = {}): ParsedArgs {
  return { command: 'gc', positional: [], flags };
}

interface Bed {
  readonly runsRoot: string;
  readonly projectRoot: string;
  readonly home: string;
}

/** `resolveConfig` внутри команды читает `runs.root` только из глобального
 * конфига (это GLOBAL_ONLY-ключ), поэтому изоляция теста идёт через
 * подменённый HOME, а не через .burnex/config.yml в проекте. */
function bed(): Bed {
  const base = tempDir('gc-');
  const runsRoot = join(base, 'runs');
  const projectRoot = join(base, 'project');
  const home = join(base, 'home');
  mkdirSync(runsRoot, { recursive: true });
  mkdirSync(projectRoot, { recursive: true });
  mkdirSync(join(home, '.burnex'), { recursive: true });
  writeFileSync(join(home, '.burnex', 'config.yml'), `runs:\n  root: ${runsRoot}\n`);
  return { runsRoot, projectRoot, home };
}

function withHome<T>(home: string, fn: () => T): T {
  const original = process.env.HOME;
  process.env.HOME = home;
  try {
    return fn();
  } finally {
    if (original === undefined) delete process.env.HOME;
    else process.env.HOME = original;
  }
}

function makeRun(
  runsRoot: string,
  projectRoot: string,
  runId: string,
  overrides: Partial<RunManifest> = {},
  status: RunStatus['status'] = 'success',
): RunJournal {
  const journal = RunJournal.create({ runsRoot, projectRoot, runId });
  journal.writeManifest({
    run_id: journal.paths.runId,
    pipeline: 'demo',
    pipeline_file: '/tmp/burnex.yml',
    lock_hash: 'abc',
    project_root: projectRoot,
    workspace: { mode: 'cwd' },
    inputs: {},
    git: {},
    backends: {},
    started_at: '2026-08-01T00:00:00.000Z',
    finished_at: '2026-08-01T00:05:00.000Z',
    ...overrides,
  });
  journal.writeStatus({
    run_id: journal.paths.runId,
    pipeline: 'demo',
    lock_hash: 'abc',
    status,
    workspace: { mode: 'cwd' },
    inputs: {},
    jobs: [],
    budget: { tokens_used: 0, wallclock_ms: 0 },
    updated_at: '2026-08-01T00:05:00.000Z',
  });
  journal.writeUsage({
    run_id: journal.paths.runId,
    total: { tokens_in: 0, tokens_out: 0, cache_read: 0, cache_write: 0, billable_tokens: 0, wallclock_ms: 0 },
    unreported: [],
    jobs: {},
  });
  journal.writeArtifact('build', { ok: true });
  journal.writeLock('version: 1\n');
  return journal;
}

describe('CLI: burnex gc', () => {
  // Сценарий: «Нет прогонов»
  it('сообщает об отсутствии прогонов и завершается кодом 0', () => {
    const { projectRoot, home } = bed();
    const lines: string[] = [];

    const code = withHome(home, () => runGcCommand(args(), (line) => lines.push(line), projectRoot));

    assert.equal(code, ExitCode.ok);
    assert.match(lines.join('\n'), /убирать нечего/);
  });

  // Сценарий: «Отчёт без действия» и «Подсказка о флаге удаления»
  it('без --older-than только отчитывается и не удаляет файлы', () => {
    const { runsRoot, projectRoot, home } = bed();
    const journal = makeRun(runsRoot, projectRoot, 'run-a');
    const lines: string[] = [];

    const code = withHome(home, () => runGcCommand(args(), (line) => lines.push(line), projectRoot));

    assert.equal(code, ExitCode.ok);
    assert.ok(existsSync(journal.paths.jobs));
    assert.ok(existsSync(journal.paths.artifacts));
    assert.match(lines.join('\n'), /--older-than/);
    assert.match(lines.join('\n'), /итого/);
  });

  // Сценарий: «Удаление прогонов старше порога», «Прогоны младше порога не трогаются», «Отчёт об удалённом»
  it('с --older-than удаляет только прогоны старше порога', () => {
    const { runsRoot, projectRoot, home } = bed();

    const old = makeRun(runsRoot, projectRoot, 'old', {
      started_at: '2026-06-01T00:00:00.000Z',
      finished_at: '2026-06-01T00:05:00.000Z',
    });
    const recent = makeRun(runsRoot, projectRoot, 'recent', {
      started_at: new Date().toISOString(),
      finished_at: new Date().toISOString(),
    });

    const lines: string[] = [];
    const code = withHome(home, () =>
      runGcCommand(args({ 'older-than': '1d' }), (line) => lines.push(line), projectRoot),
    );

    assert.equal(code, ExitCode.ok);
    assert.ok(!existsSync(old.paths.jobs));
    assert.ok(existsSync(old.paths.manifest));
    assert.ok(existsSync(recent.paths.jobs));
    assert.match(lines.join('\n'), /освобождено/);
  });

  // Сценарии: «Идущий прогон старше срока», «Отчёт помечает идущий прогон»
  it('идущий прогон не убирается при любом сроке, а отчёт и итог его называют', () => {
    const { runsRoot, projectRoot, home } = bed();
    const live = makeRun(runsRoot, projectRoot, 'live', { started_at: new Date().toISOString(), pid: process.pid }, 'running');
    const done = makeRun(runsRoot, projectRoot, 'done');

    const report: string[] = [];
    withHome(home, () => runGcCommand(args(), (line) => report.push(line), projectRoot));
    assert.match(report.join('\n'), /live.*идёт — уборке не подлежит/);
    assert.doesNotMatch(report.join('\n'), /done.*идёт/);

    const lines: string[] = [];
    const code = withHome(home, () =>
      runGcCommand(args({ 'older-than': '0s' }), (line) => lines.push(line), projectRoot),
    );

    assert.equal(code, ExitCode.ok);
    assert.ok(existsSync(live.paths.jobs), 'каталог идущего прогона обязан остаться');
    assert.ok(existsSync(live.paths.artifacts));
    assert.ok(!existsSync(done.paths.jobs));
    assert.match(lines.join('\n'), /пропущен: live — прогон ещё идёт/);
    assert.match(lines.join('\n'), /пропущено идущих: 1/);
  });

  // Сценарий: «Владелец неизвестен»
  it('прогон в running без записи о процессе уборка считает идущим и исхода ему не дописывает', () => {
    const { runsRoot, projectRoot, home } = bed();
    const ownerless = makeRun(runsRoot, projectRoot, 'ownerless', { started_at: new Date().toISOString() }, 'running');

    const lines: string[] = [];
    withHome(home, () => runGcCommand(args({ 'older-than': '0s' }), (line) => lines.push(line), projectRoot));

    assert.ok(existsSync(ownerless.paths.jobs));
    assert.equal(readStatus(ownerless.paths).status, 'running');
    assert.match(lines.join('\n'), /пропущен: ownerless/);
  });

  // Сценарий: «Прогон убитого процесса»
  it('прогону мёртвого процесса дописывает исход и убирает его наравне с завершёнными', () => {
    const { runsRoot, projectRoot, home } = bed();
    const dead = makeRun(
      runsRoot,
      projectRoot,
      'dead',
      { started_at: '2026-06-01T00:00:00.000Z', pid: 999_999_999 },
      'running',
    );

    const lines: string[] = [];
    withHome(home, () => runGcCommand(args({ 'older-than': '1d' }), (line) => lines.push(line), projectRoot));

    const status = readStatus(dead.paths);
    assert.equal(status.status, 'failed');
    assert.ok(status.interrupted_at !== undefined);
    assert.ok(!existsSync(dead.paths.jobs), 'файлы оборванного прогона убраны');
    assert.doesNotMatch(lines.join('\n'), /пропущен/);
  });

  // run-cleanup: снятие записи не удалось — исход называет её, а прогон
  // всё равно уходит из-под --older-than.
  it('называет неснятую запись рабочего дерева, а прогон удаляет как обычно', () => {
    const { runsRoot, projectRoot, home } = bed();
    const journal = RunJournal.create({ runsRoot, projectRoot, runId: 'old' });
    const workDir = join(journal.paths.dir, 'workspace', 'build');
    // Репозиторий части не существует — снять её запись нечем.
    const missingPartRepo = join(tempDir('gc-missing-'), 'gone');

    journal.writeManifest({
      run_id: journal.paths.runId,
      pipeline: 'demo',
      pipeline_file: '/tmp/burnex.yml',
      lock_hash: 'abc',
      project_root: projectRoot,
      workspace: { mode: 'worktree' },
      inputs: {},
      git: {},
      backends: {},
      started_at: '2026-06-01T00:00:00.000Z',
      finished_at: '2026-06-01T00:05:00.000Z',
    });
    journal.writeStatus({
      run_id: journal.paths.runId,
      pipeline: 'demo',
      lock_hash: 'abc',
      status: 'success',
      workspace: { mode: 'worktree' },
      inputs: {},
      jobs: [
        {
          id: 'build',
          status: 'success',
          workspace: {
            mode: 'worktree',
            path: workDir,
            nested: [{ dir: 'public-site', repo: missingPartRepo }],
          },
          steps: [],
        },
      ],
      budget: { tokens_used: 0, wallclock_ms: 0 },
      updated_at: '2026-06-01T00:05:00.000Z',
    });
    journal.writeUsage({
      run_id: journal.paths.runId,
      total: { tokens_in: 0, tokens_out: 0, cache_read: 0, cache_write: 0, billable_tokens: 0, wallclock_ms: 0 },
      unreported: [],
      jobs: {},
    });

    const lines: string[] = [];
    const code = withHome(home, () =>
      runGcCommand(args({ 'older-than': '1d' }), (line) => lines.push(line), projectRoot),
    );

    assert.equal(code, ExitCode.ok);
    assert.ok(!existsSync(journal.paths.jobs), 'каталог прогона всё равно должен уйти');
    assert.match(lines.join('\n'), /не снята запись рабочего дерева/);
    assert.match(lines.join('\n'), /public-site/);
  });

  // run-cleanup: «Каталог сохранён ради продолжения» — сохранённый каталог и
  // прогон, который его перенял, названы в отчёте gc.
  it('называет каталог, сохранённый ради продолжения в другом прогоне', () => {
    const { runsRoot, projectRoot, home } = bed();
    const source = makeRun(runsRoot, projectRoot, 'old', {
      started_at: '2026-06-01T00:00:00.000Z',
      finished_at: '2026-06-01T00:05:00.000Z',
    });
    const workDir = join(source.paths.dir, 'workspace', 'работа');
    mkdirSync(workDir, { recursive: true });
    writeFileSync(join(workDir, 'недописанное.txt'), 'то, что успел прерванный вызов');
    source.writeStatus({
      run_id: source.paths.runId,
      pipeline: 'demo',
      lock_hash: 'abc',
      status: 'canceled',
      workspace: { mode: 'worktree' },
      inputs: {},
      jobs: [{ id: 'работа', status: 'canceled', workspace: { mode: 'worktree', path: workDir }, steps: [] }],
      budget: { tokens_used: 0, wallclock_ms: 0 },
      updated_at: '2026-06-01T00:05:00.000Z',
    });

    const adopter = RunJournal.create({ runsRoot, projectRoot, runId: 'new' });
    adopter.writeManifest({
      run_id: adopter.paths.runId,
      pipeline: 'demo',
      pipeline_file: '/tmp/burnex.yml',
      lock_hash: 'abc',
      project_root: projectRoot,
      workspace: { mode: 'worktree' },
      inputs: {},
      git: {},
      backends: {},
      // Перенявший прогон моложе срока уборки: убирается только источник, а
      // каталог остаётся тому, кто в нём продолжает диалог. Уйди под уборку
      // и перенявший — беречь каталог стало бы не для кого, и он снялся бы
      // вместе с ним (см. test/cleanup.test.ts).
      started_at: new Date().toISOString(),
    });
    adopter.writeStatus({
      run_id: adopter.paths.runId,
      pipeline: 'demo',
      lock_hash: 'abc',
      status: 'running',
      workspace: { mode: 'worktree' },
      inputs: {},
      jobs: [
        {
          id: 'работа',
          status: 'running',
          workspace: { mode: 'worktree', path: workDir, adopted_from: source.paths.runId },
          steps: [],
        },
      ],
      budget: { tokens_used: 0, wallclock_ms: 0 },
      updated_at: '2026-08-01T00:00:00.000Z',
    });

    const lines: string[] = [];
    const code = withHome(home, () =>
      runGcCommand(args({ 'older-than': '1d' }), (line) => lines.push(line), projectRoot),
    );

    assert.equal(code, ExitCode.ok);
    assert.ok(existsSync(workDir), 'перенятый каталог обязан остаться');
    assert.match(lines.join('\n'), /каталог сохранён ради продолжения/);
    assert.match(lines.join('\n'), /new/);
  });

  // Сценарий: «Без интерактивного ввода» — команда синхронна и не трогает stdin.
  it('работает без обращения к stdin', () => {
    const { runsRoot, projectRoot, home } = bed();
    makeRun(runsRoot, projectRoot, 'run-a', {
      started_at: '2020-01-01T00:00:00.000Z',
      finished_at: '2020-01-01T00:05:00.000Z',
    });

    const code = withHome(home, () => runGcCommand(args({ 'older-than': '0s' }), () => {}, projectRoot));
    assert.equal(code, ExitCode.ok);
  });
});

describe('CLI: burnex gc --stats', () => {
  // Сценарий «Отчёт называет обе величины».
  it('отчёт без ключей называет и каталоги, и число записей хранилища, и способ снять каждое', () => {
    const { runsRoot, projectRoot, home } = bed();
    makeRun(runsRoot, projectRoot, 'run-a');
    const lines: string[] = [];

    const code = withHome(home, () => runGcCommand(args(), (line) => lines.push(line), projectRoot));

    assert.equal(code, ExitCode.ok);
    const text = lines.join('\n');
    assert.match(text, /итого/);
    assert.match(text, /записей хранилища расхода: 1/);
    assert.match(text, /--older-than/);
    assert.match(text, /--stats/);
  });

  // Сценарий «Снятие записей не трогает файлов».
  it('--stats --older-than снимает записи и не трогает файлов', () => {
    const { runsRoot, projectRoot, home } = bed();
    const journal = makeRun(runsRoot, projectRoot, 'old', {
      started_at: '2020-01-01T00:00:00.000Z',
      finished_at: '2020-01-01T00:05:00.000Z',
    });
    const lines: string[] = [];

    const code = withHome(home, () =>
      runGcCommand(args({ stats: true, 'older-than': '1d' }), (line) => lines.push(line), projectRoot),
    );

    assert.equal(code, ExitCode.ok);
    assert.ok(existsSync(journal.paths.dir), 'каталог прогона не должен трогаться');
    assert.ok(existsSync(journal.paths.jobs), 'снятие записей не снимает содержимого каталога');
    const key = projectKey(projectRoot);
    assert.equal(readUsageStore(runsRoot).records.has(`${key}/old`), false);
    assert.match(lines.join('\n'), /снято записей: 1/);
  });

  // Сценарий «Отказавшие старше срока» (cleanup-age-narrows-traits): срок
  // сужает исход по «и», а не добавляется к нему.
  it('--stats --failed --older-than снимает только записи отказавших старше срока', () => {
    const { runsRoot, projectRoot, home } = bed();
    const old = { started_at: '2020-01-01T00:00:00.000Z', finished_at: '2020-01-01T00:05:00.000Z' };
    const fresh = { started_at: new Date().toISOString(), finished_at: new Date().toISOString() };
    makeRun(runsRoot, projectRoot, 'old-failed', old, 'failed');
    makeRun(runsRoot, projectRoot, 'old-ok', old, 'success');
    makeRun(runsRoot, projectRoot, 'fresh-failed', fresh, 'failed');

    const code = withHome(home, () =>
      runGcCommand(args({ stats: true, failed: true, 'older-than': '2d' }), () => {}, projectRoot),
    );

    assert.equal(code, ExitCode.ok);
    const key = projectKey(projectRoot);
    const { records } = readUsageStore(runsRoot);
    assert.equal(records.has(`${key}/old-failed`), false, 'отказавший старше срока снят');
    assert.ok(records.has(`${key}/old-ok`), 'успешный старше срока остался');
    assert.ok(records.has(`${key}/fresh-failed`), 'свежий отказавший остался');
  });

  // Сценарий «Снятие записей без признаков ничего не снимает».
  it('--stats без единого признака перечисляет кандидатов и завершается кодом 0, не сняв ни одной', () => {
    const { runsRoot, projectRoot, home } = bed();
    makeRun(runsRoot, projectRoot, 'run-a');
    const lines: string[] = [];

    const code = withHome(home, () => runGcCommand(args({ stats: true }), (line) => lines.push(line), projectRoot));

    assert.equal(code, ExitCode.ok);
    const key = projectKey(projectRoot);
    assert.equal(readUsageStore(runsRoot).records.size, 1, 'запись остаётся — снятия не было');
    assert.match(lines.join('\n'), new RegExp(`${key}/a`));
  });

  /**
   * Найдено ревью: цель «файлы» ограничена проектом рабочего каталога
   * (`listCandidates`), а цель «записи» ходила по всему корню — команда,
   * набранная внутри одного проекта, снимала статистику всех остальных.
   */
  it('--stats не выходит за пределы проекта рабочего каталога', () => {
    const { runsRoot, projectRoot, home } = bed();
    const otherRoot = join(projectRoot, '..', 'другой-проект');
    mkdirSync(otherRoot, { recursive: true });
    const stale = {
      started_at: '2020-01-01T00:00:00.000Z',
      finished_at: '2020-01-01T00:05:00.000Z',
    };
    makeRun(runsRoot, projectRoot, 'свой', stale);
    makeRun(runsRoot, otherRoot, 'чужой', stale);

    const code = withHome(home, () =>
      runGcCommand(args({ stats: true, 'older-than': '1d' }), () => {}, projectRoot),
    );

    assert.equal(code, ExitCode.ok);
    const { records } = readUsageStore(runsRoot);
    assert.equal(records.has(`${projectKey(projectRoot)}/свой`), false, 'запись своего проекта снята');
    assert.ok(
      records.has(`${projectKey(otherRoot)}/чужой`),
      'запись чужого проекта не снимается вызовом, набранным в этом проекте',
    );
  });

  // Проект — такой же признак отбора, как срок и исход (спека run-cleanup:
  // «возраст, исход и проект»): названный явно, он снимает свою область
  // целиком, а не уходит в отчёт, подсказывающий этот же вызов.
  it('--stats --project снимает записи названного проекта и не трогает чужих', () => {
    const { runsRoot, projectRoot, home } = bed();
    const otherRoot = join(projectRoot, '..', 'другой-проект');
    mkdirSync(otherRoot, { recursive: true });
    makeRun(runsRoot, projectRoot, 'свой');
    makeRun(runsRoot, otherRoot, 'чужой');
    const otherKey = projectKey(otherRoot);
    const lines: string[] = [];

    const code = withHome(home, () =>
      runGcCommand(args({ stats: true, project: otherKey }), (line) => lines.push(line), projectRoot),
    );

    assert.equal(code, ExitCode.ok);
    assert.match(lines.join('\n'), /снято записей: 1/);
    const { records } = readUsageStore(runsRoot);
    assert.equal(records.has(`${otherKey}/чужой`), false);
    assert.ok(records.has(`${projectKey(projectRoot)}/свой`), 'записи своего проекта названный чужой не уносит');
  });

  // Сценарий «Две цели не совмещаются в одном вызове».
  it('--failed без --stats отклоняется с объяснением', () => {
    const { projectRoot, home } = bed();

    assert.throws(
      () => withHome(home, () => runGcCommand(args({ failed: true }), () => {}, projectRoot)),
      (error: unknown) => isBurnexError(error) && /--stats/.test(error.message),
    );
  });

  it('--project без --stats отклоняется с объяснением', () => {
    const { projectRoot, home } = bed();

    assert.throws(
      () => withHome(home, () => runGcCommand(args({ project: 'abc' }), () => {}, projectRoot)),
      (error: unknown) => isBurnexError(error) && /--stats/.test(error.message),
    );
  });
});
