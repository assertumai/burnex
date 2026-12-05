import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { runOptimizeCommand } from '../src/parts/pipeline/commands/optimize.js';
import { stepDir } from '../src/parts/pipeline/run/journal/paths.js';
import type { RunJournal } from '../src/parts/pipeline/run/journal/writer.js';
import { BurnexError, ExitCode } from '../src/kernel/errors.js';
import { makeJournalBed, seedRun, withHome, type JournalBed } from './helpers.js';

/**
 * Сценарии требования «Команда burnex optimize» и «Свидетели из прошлых
 * прогонов» спеки `session-optimize` — на журнале поддельных прогонов:
 * команда читает то, что движок оставил на диске, и пишет только `optimize/`
 * разбираемого шага.
 */

const LOCK = `version: 1
kind: pipeline.lock
name: demo
jobs:
  - id: generate
    steps:
      - id: prepare
        index: 1
        run: [echo, ok]
      - id: write
        index: 2
        agent: claude
        session: default
        prompt: Напиши тест
        permissions:
          allow: [Bash, Read, Edit]
`;

interface Call {
  readonly name: string;
  readonly input: unknown;
}

/** Расход сообщения, подходящего под порог `cache_rewrite`: кеш записан, а не прочитан. */
const REWRITE_USAGE = { input_tokens: 5, cache_read_input_tokens: 0, cache_creation_input_tokens: 5000, output_tokens: 1 };

function claudeStream(cwd: string, calls: readonly Call[], usage?: Record<string, number>): string {
  const lines: unknown[] = [{ type: 'system', subtype: 'init', cwd, tools: ['Bash', 'Read', 'Edit'], claude_code_version: '2.1.0' }];
  calls.forEach((call, index) => {
    lines.push({
      type: 'assistant',
      message: {
        id: `msg-${index}`,
        content: [{ type: 'tool_use', id: `call-${index}`, name: call.name, input: call.input }],
        usage: usage ?? { input_tokens: 5, cache_read_input_tokens: 500, cache_creation_input_tokens: 5, output_tokens: 1 },
      },
      parent_tool_use_id: null,
    });
    lines.push({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: `call-${index}`, content: 'ок' }] } });
  });
  lines.push({ type: 'result', subtype: 'success', result: 'готово' });
  return lines.map((line) => `${JSON.stringify(line)}\n`).join('');
}

function reads(root: string): Call[] {
  return ['a.md', 'b.md', 'c.md', 'd.md', 'e.md'].map((name) => ({ name: 'Read', input: { file_path: `${root}/docs/${name}` } }));
}

interface SeedOptions {
  readonly runId: string;
  /** Поток шага `write`; `undefined` — шаг переиспользован из `reusedFrom`. */
  readonly stream?: (cwd: string) => string;
  readonly reusedFrom?: string;
  readonly pipeline?: string;
  readonly lock?: string;
  /** Прогон ещё исполняется: статус `running` и живой процесс в манифесте. */
  readonly alive?: boolean;
  /** Прогон оборван: статус `running`, а процесса нет. */
  readonly orphaned?: boolean;
  /** Шаг продолжил сессию оборванного шага этого прогона. */
  readonly continuedFrom?: string;
}

function seed(bed: JournalBed, options: SeedOptions): RunJournal {
  const journal = seedRun(bed.runsRoot, bed.projectRoot, {
    runId: options.runId,
    lock: options.lock ?? LOCK,
    ...(options.alive === true || options.orphaned === true ? { status: 'running' as const } : {}),
    manifest: {
      ...(options.pipeline === undefined ? {} : { pipeline: options.pipeline }),
      ...(options.alive === true ? { pid: process.pid, started_at: new Date().toISOString() } : {}),
    },
    jobs: [
      {
        id: 'generate',
        status: 'success',
        steps: [
          { id: 'prepare', index: 1, kind: 'run', key: 'k1', status: 'success', attempts: [] },
          {
            id: 'write',
            index: 2,
            kind: 'agent',
            key: 'k2',
            status: 'success',
            attempts: [],
            ...(options.reusedFrom === undefined ? {} : { reused_from: options.reusedFrom }),
          },
        ],
      },
    ],
  });

  const dir = stepDir(journal.paths, 'generate', 2, 'write');
  mkdirSync(dir, { recursive: true });
  writeFileSync(
    join(dir, 'step.json'),
    JSON.stringify({
      id: 'write',
      index: 2,
      kind: 'agent',
      key: 'k2',
      status: 'success',
      attempts: [],
      ...(options.reusedFrom === undefined ? {} : { reused_from: options.reusedFrom }),
      ...(options.continuedFrom === undefined ? {} : { continued_from: options.continuedFrom }),
    }),
  );
  // Рабочее дерево каждого прогона своё — как при `workspace: worktree`.
  if (options.stream !== undefined) {
    writeFileSync(join(dir, 'stdout.log'), options.stream(join(journal.paths.workspace, 'jobs', 'generate')));
  }
  const prepare = stepDir(journal.paths, 'generate', 1, 'prepare');
  mkdirSync(prepare, { recursive: true });
  writeFileSync(join(prepare, 'stdout.log'), 'ok\n');
  return journal;
}

function optimize(bed: JournalBed, positional: string[]): { readonly exit: number; readonly lines: string[] } {
  const lines: string[] = [];
  const exit = withHome(bed.home, () =>
    runOptimizeCommand({ command: 'optimize', positional, flags: {} }, (line) => lines.push(line), bed.projectRoot),
  );
  return { exit, lines };
}

/** Отпечаток каталога: путь, размер и содержимое каждого файла. */
function fingerprint(dir: string): string {
  const hash = createHash('sha256');
  const walk = (current: string): void => {
    for (const name of readdirSync(current).sort()) {
      const full = join(current, name);
      if (statSync(full).isDirectory()) {
        walk(full);
      } else {
        hash.update(full).update(readFileSync(full));
      }
    }
  };
  walk(dir);
  return hash.digest('hex');
}

function readJson(path: string): Record<string, unknown> {
  return JSON.parse(readFileSync(path, 'utf8')) as Record<string, unknown>;
}

describe('burnex optimize', () => {
  it('ручной разбор прогона без настройки optimize пишет trace.json, candidates.json и report.md в каталог шага', () => {
    const bed = makeJournalBed();
    const journal = seed(bed, { runId: '2026-01-03T00-00-00Z-cccccc', stream: (cwd) => claudeStream(cwd, reads(cwd)) });

    const { exit, lines } = optimize(bed, ['cccccc', 'generate/write']);

    assert.equal(exit, ExitCode.ok);
    const dir = join(stepDir(journal.paths, 'generate', 2, 'write'), 'optimize');
    assert.deepEqual(readdirSync(dir).sort(), ['candidates.json', 'report.md', 'trace.json']);
    assert.equal(readJson(join(dir, 'trace.json')).version, 2);
    assert.equal(readJson(join(dir, 'candidates.json')).version, 2);
    assert.match(lines[0] ?? '', /^generate\/write: кандидатов \d+, отклонено \d+, свидетелей 0, нераспознанных строк 0\.0%$/);
    assert.equal(lines[1]?.trim(), join(dir, 'report.md'));

    // Первый прогон шага: повтор чтений отклонён — свидетелей нет.
    const rejected = readJson(join(dir, 'candidates.json')).rejected_candidates as { class: string; reason: string }[];
    assert.ok(rejected.some((item) => item.class === 'prefetch' && item.reason === 'недостаточно свидетелей'));
  });

  it('без job/step разбирается каждый агентский шаг, а повторный запуск заменяет прежний результат', () => {
    const bed = makeJournalBed();
    const journal = seed(bed, { runId: '2026-01-03T00-00-00Z-cccccc', stream: (cwd) => claudeStream(cwd, reads(cwd)) });
    const dir = join(stepDir(journal.paths, 'generate', 2, 'write'), 'optimize');
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'stale.txt'), 'прежний разбор');

    const { lines } = optimize(bed, []);

    assert.equal(lines.filter((line) => line.startsWith('generate/')).length, 1);
    assert.ok(!existsSync(join(dir, 'stale.txt')));
    assert.ok(!existsSync(join(stepDir(journal.paths, 'generate', 1, 'prepare'), 'optimize')));
  });

  it('адрес шага run даёт отказ с перечнем агентских шагов прогона', () => {
    const bed = makeJournalBed();
    seed(bed, { runId: '2026-01-03T00-00-00Z-cccccc', stream: (cwd) => claudeStream(cwd, []) });

    assert.throws(
      () => optimize(bed, ['latest', 'generate/prepare']),
      (error: unknown) =>
        error instanceof BurnexError &&
        /не агентский шаг/.test(error.message) &&
        /generate\/write/.test(error.hint ?? ''),
    );
  });

  it('у переиспользованного шага разбирается шаг прогона из reused_from, и вывод его называет', () => {
    const bed = makeJournalBed();
    const source = seed(bed, { runId: '2026-01-01T00-00-00Z-aaaaaa', stream: (cwd) => claudeStream(cwd, reads(cwd)) });
    const resumed = seed(bed, { runId: '2026-01-02T00-00-00Z-bbbbbb', reusedFrom: '2026-01-01T00-00-00Z-aaaaaa' });

    const { exit, lines } = optimize(bed, ['bbbbbb', 'generate/write']);

    assert.equal(exit, ExitCode.ok);
    assert.match(lines[0] ?? '', /переиспользован из прогона 2026-01-01T00-00-00Z-aaaaaa/);
    const sourceDir = join(stepDir(source.paths, 'generate', 2, 'write'), 'optimize');
    assert.match(readFileSync(join(sourceDir, 'report.md'), 'utf8'), /Прогон `2026-01-01T00-00-00Z-aaaaaa`/);
    assert.ok(!existsSync(join(stepDir(resumed.paths, 'generate', 2, 'write'), 'optimize')));
  });

  it('три прогона шага с тем же определением дают prefetch, а прошлые прогоны не меняются', () => {
    const bed = makeJournalBed();
    const stream = (cwd: string): string => claudeStream(cwd, reads(cwd));
    const first = seed(bed, { runId: '2026-01-01T00-00-00Z-aaaaaa', stream });
    const second = seed(bed, { runId: '2026-01-02T00-00-00Z-bbbbbb', stream });
    // Переиспользованный шаг пропускается и в history не засчитывается.
    seed(bed, { runId: '2026-01-02T12-00-00Z-dddddd', reusedFrom: '2026-01-02T00-00-00Z-bbbbbb' });
    // Другой пайплайн и другое определение шага — не свидетели для prefetch.
    seed(bed, { runId: '2026-01-02T13-00-00Z-eeeeee', stream, pipeline: 'другой' });
    const changed = seed(bed, {
      runId: '2026-01-02T14-00-00Z-ffffff',
      stream,
      lock: LOCK.replace('Напиши тест', 'Напиши два теста'),
    });
    const current = seed(bed, { runId: '2026-01-03T00-00-00Z-cccccc', stream });
    const before = [first, second, changed].map((journal) => fingerprint(journal.paths.dir));

    optimize(bed, ['cccccc', 'generate/write']);

    assert.deepEqual([first, second, changed].map((journal) => fingerprint(journal.paths.dir)), before);

    const file = readJson(join(stepDir(current.paths, 'generate', 2, 'write'), 'optimize', 'candidates.json'));
    assert.deepEqual(file.witnesses, [
      { run: '2026-01-02T14-00-00Z-ffffff', same_definition: false, calls: 5 },
      { run: '2026-01-02T00-00-00Z-bbbbbb', same_definition: true, calls: 5 },
      { run: '2026-01-01T00-00-00Z-aaaaaa', same_definition: true, calls: 5 },
    ]);
    const candidates = file.candidates as { class: string; proposal: string; items: string[]; evidence: { runs: { run: string }[] } }[];
    const prefetch = candidates.find((candidate) => candidate.class === 'prefetch');
    assert.equal(prefetch?.proposal, 'context');
    // Рабочее дерево у каждого прогона своё: пути совпали после нормализации.
    assert.deepEqual(prefetch?.items, ['docs/a.md', 'docs/b.md', 'docs/c.md', 'docs/d.md', 'docs/e.md']);
    assert.deepEqual(
      prefetch?.evidence.runs.map((run) => run.run),
      ['2026-01-03T00-00-00Z-cccccc', '2026-01-02T00-00-00Z-bbbbbb', '2026-01-01T00-00-00Z-aaaaaa'],
    );
    // Объявленный и ни разу не вызванный инструмент — кандидат на сужение.
    const scope = candidates.find((candidate) => candidate.class === 'tool_scope');
    assert.deepEqual(scope?.items, ['Bash', 'Edit']);
  });

  it('шаг-продолжение: второе сообщение подходит под порог cache_rewrite, а кандидата нет', () => {
    const stream = (cwd: string): string => claudeStream(cwd, reads(cwd).slice(0, 2), REWRITE_USAGE);
    const classes = (journal: RunJournal): string[] =>
      (readJson(join(stepDir(journal.paths, 'generate', 2, 'write'), 'optimize', 'candidates.json')).candidates as { class: string }[]).map(
        (candidate) => candidate.class,
      );

    // Тот же поток у обычного шага кандидата даёт: отсутствие ниже — заслуга записи о продолжении.
    const plainBed = makeJournalBed();
    const plain = seed(plainBed, { runId: '2026-01-03T00-00-00Z-cccccc', stream });
    optimize(plainBed, ['cccccc', 'generate/write']);
    assert.ok(classes(plain).includes('cache_rewrite'));

    const bed = makeJournalBed();
    const continued = seed(bed, { runId: '2026-01-03T00-00-00Z-cccccc', stream, continuedFrom: '2026-01-01T00-00-00Z-aaaaaa' });
    optimize(bed, ['cccccc', 'generate/write']);
    assert.ok(!classes(continued).includes('cache_rewrite'));
  });

  it('живой прогон не разбирается: отказ «прогон ещё идёт», в каталог шага ничего не пишется', () => {
    const bed = makeJournalBed();
    const journal = seed(bed, { runId: '2026-01-03T00-00-00Z-cccccc', stream: (cwd) => claudeStream(cwd, reads(cwd)), alive: true });

    assert.throws(
      () => optimize(bed, ['cccccc', 'generate/write']),
      (error: unknown) => error instanceof BurnexError && /прогон .* ещё идёт/i.test(error.message),
    );
    assert.ok(!existsSync(join(stepDir(journal.paths, 'generate', 2, 'write'), 'optimize')));
  });

  it('живой прогон-источник после перехода по reused_from — тоже отказ, и ни один шаг не разобран', () => {
    const bed = makeJournalBed();
    const source = seed(bed, { runId: '2026-01-01T00-00-00Z-aaaaaa', stream: (cwd) => claudeStream(cwd, reads(cwd)), alive: true });
    const resumed = seed(bed, { runId: '2026-01-02T00-00-00Z-bbbbbb', reusedFrom: '2026-01-01T00-00-00Z-aaaaaa' });

    assert.throws(
      () => optimize(bed, ['bbbbbb']),
      (error: unknown) => error instanceof BurnexError && /2026-01-01T00-00-00Z-aaaaaa ещё идёт/.test(error.message),
    );
    for (const journal of [source, resumed]) {
      assert.ok(!existsSync(join(stepDir(journal.paths, 'generate', 2, 'write'), 'optimize')));
    }
  });

  it('оборванный прогон — не живой и без конца — разбирается и идёт в свидетели', () => {
    const bed = makeJournalBed();
    const stream = (cwd: string): string => claudeStream(cwd, reads(cwd));
    seed(bed, { runId: '2026-01-01T00-00-00Z-aaaaaa', stream, orphaned: true });
    const current = seed(bed, { runId: '2026-01-03T00-00-00Z-cccccc', stream, orphaned: true });

    const { exit } = optimize(bed, ['cccccc', 'generate/write']);

    assert.equal(exit, ExitCode.ok);
    const file = readJson(join(stepDir(current.paths, 'generate', 2, 'write'), 'optimize', 'candidates.json'));
    assert.deepEqual((file.witnesses as { run: string }[]).map((item) => item.run), ['2026-01-01T00-00-00Z-aaaaaa']);
  });

  it('живой прошлый прогон в свидетели не берётся и в лимит не засчитывается', () => {
    const bed = makeJournalBed();
    const stream = (cwd: string): string => claudeStream(cwd, reads(cwd));
    const finished = [1, 2, 3, 4, 5].map((day) => seed(bed, { runId: `2026-01-0${day}T00-00-00Z-aaaaa${day}`, stream }).paths.runId);
    // Живой прогон новее всех пяти: займи он место в лимите, самый старый выпал бы.
    seed(bed, { runId: '2026-01-06T00-00-00Z-bbbbbb', stream, alive: true });
    const current = seed(bed, { runId: '2026-01-07T00-00-00Z-cccccc', stream });

    optimize(bed, ['cccccc', 'generate/write']);

    const file = readJson(join(stepDir(current.paths, 'generate', 2, 'write'), 'optimize', 'candidates.json'));
    assert.deepEqual((file.witnesses as { run: string }[]).map((item) => item.run), [...finished].reverse());
  });

  it('настройку history из замка прогона команда не берёт: свидетелей фиксированно до пяти', () => {
    const bed = makeJournalBed();
    const stream = (cwd: string): string => claudeStream(cwd, reads(cwd));
    const lock = `${LOCK}        optimize:\n          when: always\n          history: 1\n`;
    for (const day of [1, 2, 3]) seed(bed, { runId: `2026-01-0${day}T00-00-00Z-aaaaa${day}`, stream, lock });
    const current = seed(bed, { runId: '2026-01-07T00-00-00Z-cccccc', stream, lock });

    optimize(bed, ['cccccc', 'generate/write']);

    const file = readJson(join(stepDir(current.paths, 'generate', 2, 'write'), 'optimize', 'candidates.json'));
    assert.equal((file.witnesses as unknown[]).length, 3);
  });

  it('поток без распознанного формата — отчёт «формат не поддержан» без кандидатов', () => {
    const bed = makeJournalBed();
    const journal = seed(bed, { runId: '2026-01-03T00-00-00Z-cccccc', stream: () => 'обычный текст\nбез json\n' });

    const { exit, lines } = optimize(bed, []);

    assert.equal(exit, ExitCode.ok);
    assert.match(lines[0] ?? '', /формат потока не поддержан/);
    const dir = join(stepDir(journal.paths, 'generate', 2, 'write'), 'optimize');
    assert.match(readFileSync(join(dir, 'report.md'), 'utf8'), /## Формат не поддержан/);
    assert.deepEqual(readJson(join(dir, 'candidates.json')).candidates, []);
  });
});
