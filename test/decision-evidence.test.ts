import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { EVIDENCE_LIMITS, collectEvidence } from '../src/parts/pipeline/steps/decision/evidence.js';
import { lintDecisionFields } from '../src/parts/pipeline/steps/decision/fields.js';
import { stepDecisionContribution } from '../src/parts/pipeline/steps/decision/index.js';
import { toEvidenceRecords } from '../src/parts/pipeline/run/decision.js';
import type { StepKindDecisionRequest, StepKindInput } from '../src/parts/pipeline/contract.js';
import { tempDir } from './tmp.js';

/** Дерево работы и каталог шага внутри каталога прогона — как у настоящего прогона. */
function bed(): { tree: string; runDir: string; stepDir: string } {
  const base = tempDir('evidence-');
  const tree = join(base, 'tree');
  const runDir = join(base, 'run');
  const stepDir = join(runDir, 'jobs', 'review', 'ask', 'attempt-1');
  mkdirSync(join(tree, 'shots'), { recursive: true });
  mkdirSync(stepDir, { recursive: true });
  writeFileSync(join(tree, 'shots', 'b.png'), 'png-b');
  writeFileSync(join(tree, 'shots', 'a.png'), 'png-a');
  writeFileSync(join(tree, 'concept.md'), '# Концепция\n');
  writeFileSync(join(base, 'секрет.txt'), 'этого видеть нельзя');
  return { tree, runDir, stepDir };
}

const SITE = { file: 'p.yml', at: 'jobs.review.steps.0.decision', cwd: '/' };

describe('decision.show: разрешение материалов', () => {
  it('глоб раскрывается по порядку, файлы копируются в каталог шага, ссылка проходит как есть', () => {
    const { tree, stepDir } = bed();
    const items = collectEvidence(
      [{ image: 'shots/*.png' }, { file: 'concept.md', title: 'Концепция' }, { link: 'http://localhost:5173/', title: 'Сборка' }],
      tree,
      stepDir,
    );

    assert.deepEqual(
      items.map((item) => [item.kind, item.name ?? item.url, item.title]),
      [
        ['image', 'shots/a.png', undefined],
        ['image', 'shots/b.png', undefined],
        ['file', 'concept.md', 'Концепция'],
        ['link', 'http://localhost:5173/', 'Сборка'],
      ],
    );
    const first = items[0];
    assert.ok(first?.path !== undefined && first.path.startsWith(join(stepDir, 'evidence')));
    assert.equal(readFileSync(first.path, 'utf8'), 'png-a');
    assert.equal(first.bytes, 5);

    // Копия заморожена: правка дерева после открытия ожидания её не трогает.
    writeFileSync(join(tree, 'shots', 'a.png'), 'изменено');
    assert.equal(readFileSync(first.path, 'utf8'), 'png-a');
  });

  it('отсутствующий файл и пустой глоб — пометка not_found, а не отказ', () => {
    const { tree, stepDir } = bed();
    const items = collectEvidence([{ file: 'design/нет.md' }, { image: 'out/*.webp' }], tree, stepDir);
    assert.deepEqual(items, [
      { kind: 'file', name: 'design/нет.md', problem: 'not_found' },
      { kind: 'image', name: 'out/*.webp', problem: 'not_found' },
    ]);
  });

  it('путь за дерево и символическая ссылка наружу не копируются', () => {
    const { tree, stepDir } = bed();
    symlinkSync(join(tree, '..', 'секрет.txt'), join(tree, 'shots', 'leak.png'));
    const items = collectEvidence([{ file: '../секрет.txt' }, { image: 'shots/leak.png' }, { image: 'shots/*.png' }], tree, stepDir);
    assert.equal(items[0]?.problem, 'not_found');
    assert.equal(items[1]?.problem, 'not_found');
    assert.deepEqual(
      items.slice(2).map((item) => item.name),
      ['shots/a.png', 'shots/b.png'],
    );
  });

  it('сверх предела числа файлов — одна пометка over_limit со счётом пропущенных', () => {
    const { tree, stepDir } = bed();
    for (let index = 0; index < EVIDENCE_LIMITS.files + 3; index += 1) {
      writeFileSync(join(tree, 'shots', `many-${String(index).padStart(2, '0')}.gif`), 'g');
    }
    const items = collectEvidence([{ image: 'shots/many-*.gif' }], tree, stepDir);
    assert.equal(items.length, EVIDENCE_LIMITS.files + 1);
    assert.deepEqual(items.at(-1), { kind: 'image', name: 'shots/many-*.gif', problem: 'over_limit', skipped: 3 });
  });

  it('файл крупнее предела не копируется и помечен too_large', () => {
    const { tree, stepDir } = bed();
    writeFileSync(join(tree, 'huge.png'), Buffer.alloc(EVIDENCE_LIMITS.fileBytes + 1));
    const [item] = collectEvidence([{ image: 'huge.png' }], tree, stepDir);
    assert.equal(item?.problem, 'too_large');
    assert.equal(item?.path, undefined);
    assert.equal(existsSync(join(stepDir, 'evidence')), false);
  });

  it('diff: сводка изменений дерева относительно HEAD, с новыми файлами', () => {
    const { tree, stepDir } = bed();
    const git = (...args: string[]): void => {
      execFileSync('git', ['-C', tree, '-c', 'user.email=t@t', '-c', 'user.name=t', ...args], { stdio: 'ignore' });
    };
    git('init', '-q');
    git('add', '-A');
    git('commit', '-q', '-m', 'база');
    writeFileSync(join(tree, 'concept.md'), '# Концепция\nвторая строка\n');
    writeFileSync(join(tree, 'new.txt'), 'a\nb\nc\n');

    const [item] = collectEvidence([{ diff: true }], tree, stepDir);
    assert.equal(item?.kind, 'diff');
    assert.equal(item?.files, 2);
    assert.equal(item?.added, 4);
    assert.equal(item?.removed, 0);
    const text = readFileSync(item?.path ?? '', 'utf8');
    assert.match(text, /2 files changed, \+4 -0/);
    assert.match(text, /new\.txt {2}\(new\)/);
  });

  it('diff в дереве без git — пометка unavailable', () => {
    const { tree, stepDir } = bed();
    const [item] = collectEvidence([{ diff: true }], tree, stepDir);
    assert.deepEqual(item, { kind: 'diff', problem: 'unavailable' });
  });
});

describe('decision.show: запись в ожидание', () => {
  it('путь копии — относительно каталога прогона, тип — по расширению', () => {
    const { tree, runDir, stepDir } = bed();
    const records = toEvidenceRecords(collectEvidence([{ image: 'shots/a.png' }, { file: 'concept.md' }], tree, stepDir), runDir);
    assert.deepEqual(records, [
      { kind: 'image', name: 'shots/a.png', path: 'jobs/review/ask/attempt-1/evidence/01-a.png', bytes: 5, media_type: 'image/png' },
      {
        kind: 'file',
        name: 'concept.md',
        path: 'jobs/review/ask/attempt-1/evidence/02-concept.md',
        bytes: Buffer.byteLength('# Концепция\n'),
        media_type: 'text/markdown',
      },
    ]);
  });

  it('копия вне каталога прогона пути не получает', () => {
    const records = toEvidenceRecords([{ kind: 'image', name: 'x.png', path: '/etc/x.png', bytes: 1 }], '/runs/r');
    assert.deepEqual(records, [{ kind: 'image', name: 'x.png', bytes: 1, problem: 'not_found' }]);
  });
});

describe('decision.show: поля и исполнитель', () => {
  it('путь вне рабочего дерева отклонён линтом; подстановка не проверяется', () => {
    const diagnostics = lintDecisionFields(
      {
        prompt: 'q',
        outcomes: { ok: 'continue' },
        show: [{ image: '/abs/*.png' }, { file: '../x.md' }, { file: '${jobs.a.output.path}' }, { link: 'https://x' }],
      },
      SITE,
    );
    assert.deepEqual(
      diagnostics.map((item) => item.message),
      [
        'show[0] шага decision (jobs.review.steps.0.decision) называет путь вне рабочего дерева: /abs/*.png',
        'show[1] шага decision (jobs.review.steps.0.decision) называет путь вне рабочего дерева: ../x.md',
      ],
    );
  });

  it('исполнитель передаёт разрешённые материалы в decision.request', async () => {
    const { tree, stepDir } = bed();
    let seen: StepKindDecisionRequest | undefined;
    const input: StepKindInput = {
      fields: { prompt: 'Принять дизайн?', outcomes: { ok: 'continue' }, show: [{ image: 'shots/a.png' }, { diff: true }] },
      step: { id: 'ask', index: 1, timeoutMs: 60_000 },
      job: { id: 'review' },
      attempt: 1,
      env: {},
      cwd: tree,
      stepDir,
      signal: new AbortController().signal,
      log: { note: () => {}, file: () => join(stepDir, 'x') },
      ctx: {} as StepKindInput['ctx'],
      decision: {
        request: async (request) => {
          seen = request;
          return { outcome: 'ok', effect: 'continue', by: 'user' };
        },
      },
    };
    await stepDecisionContribution.execute(input);
    assert.deepEqual(
      seen?.evidence?.map((item) => [item.kind, item.name, item.problem]),
      [
        ['image', 'shots/a.png', undefined],
        ['diff', undefined, 'unavailable'],
      ],
    );
  });
});
