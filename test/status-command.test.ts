import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import { runStatusCommand } from '../src/parts/pipeline/commands/status.js';
import { describeRefusal } from '../src/parts/pipeline/backend/types.js';
import { writeLaneMerge } from '../src/parts/pipeline/domain/lanes/mergeRecord.js';
import type { ParsedArgs } from '../src/kernel/cli/args.js';
import { makeJournalBed, seedRun, withHome } from './helpers.js';

function args(flags: ParsedArgs['flags'] = {}): ParsedArgs {
  return { command: 'status', positional: [], flags };
}

function capture(): { lines: string[]; write: (line: string) => void } {
  const lines: string[] = [];
  return { lines, write: (line) => lines.push(line) };
}

describe('CLI: burnex status — попытки работы', () => {
  it('называет число израсходованных попыток работы', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'failed',
      jobs: [{ id: 'impl', status: 'failed', reason: 'шаг write: проверка не пройдена', attempts: 3, steps: [] }],
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    assert.match(lines.join('\n'), /impl.*\(попыток работы: 3\)/);
  });
});

describe('CLI: burnex status', () => {
  // Спека stepcast-configuration: «Денежный расход и объявленный потолок»
  it('печатает потраченное и объявленный денежный потолок рядом с токенами', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      budget: {
        tokens_used: 1000,
        tokens_limit: 5000,
        cost_used_usd: 2.5,
        cost_limit_usd: 10,
        wallclock_ms: 60_000,
      },
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /\$2\.50 из \$10\.00/);
  });

  it('без объявленного потолка печатает прочерк вместо величины', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      budget: { tokens_used: 0, wallclock_ms: 0 },
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /\$0\.0000 из —/);
  });

  it('называет число попыток без сообщённой цены', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      budget: {
        tokens_used: 100,
        wallclock_ms: 1000,
        cost_used_usd: 0,
        cost_limit_usd: 5,
        cost_unreported_attempts: 3,
      },
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /3 попыток без сообщённой цены/);
  });

  // Requirement «Неустранимый отказ бэкенда виден без чтения лога шага»
  // (pipeline-execution/spec.md): причина остановки и сообщение бэкенда
  // видны в выводе команды напрямую, без отсылки к stdout.log.
  it('называет отказ аутентификации бэкенда и способ починки, не отсылая к stdout.log', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const message = 'Failed to authenticate: OAuth session expired and could not be refreshed';
    // Причина берётся тем же кодом, что пишет её движок: выдуманный текст
    // проверял бы вывод по данным, которых на диске не бывает.
    const reason = describeRefusal({ class: 'unauthenticated', message });
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'failed',
      jobs: [
        {
          id: 'build',
          status: 'failed',
          cause: 'backend_unauthenticated',
          reason,
          steps: [
            {
              id: 'plan',
              index: 1,
              kind: 'agent',
              key: 'k',
              status: 'failed',
              reason,
              attempts: [
                {
                  attempt: 1,
                  status: 'failed',
                  reason,
                  started_at: '2026-08-01T00:00:00.000Z',
                  finished_at: '2026-08-01T00:00:01.000Z',
                },
              ],
            },
          ],
        },
      ],
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /отказ аутентификации бэкенда/);
    assert.match(text, /Failed to authenticate: OAuth session expired/);
    assert.match(text, /возобновите прогон командой burnex resume/);
    assert.doesNotMatch(text, /stdout\.log/);
  });
});

describe('CLI: burnex status — движок прогона', () => {
  it('прогон со снимком называет корень исходного пакета, точку входа снимка и признак снимка', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      manifest: {
        engine: { root: '/opt/homebrew/lib/node_modules/stepcast', entry: '/tmp/run/engine/dist/src/bin.js', pinned: true },
      },
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /движок: \/opt\/homebrew\/lib\/node_modules\/stepcast → \/tmp\/run\/engine\/dist\/src\/bin\.js \(снимок\)/);
  });

  it('прогон на обычной установке называет её корень и точку входа, без пометки снимка', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      manifest: {
        engine: { root: '/opt/homebrew/lib/node_modules/stepcast', entry: '/opt/homebrew/lib/node_modules/stepcast/dist/src/bin.js', pinned: false },
      },
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /движок: \/opt\/homebrew\/lib\/node_modules\/stepcast → .+bin\.js$/m);
    assert.doesNotMatch(text, /\(снимок\)/);
  });

  /**
   * Строка о движке — необязательная деталь вывода, и её источник не вправе
   * отнимать у читателя весь ответ: остальное берётся из `status.json`.
   * Манифест, записанный движком новее (строгая схема отвергает незнакомый
   * ключ), до правки уронил бы команду целиком.
   */
  it('манифест новее читателя не роняет команду: остальное состояние показано', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {});
    const raw = JSON.parse(readFileSync(journal.paths.manifest, 'utf8')) as Record<string, unknown>;
    writeFileSync(
      journal.paths.manifest,
      JSON.stringify({ ...raw, format: 99, engine_pin_mode: 'что-то из будущего' }),
    );

    const { lines, write } = capture();
    const exitCode = withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    assert.equal(exitCode, 0);
    assert.ok(lines.some((line) => line.startsWith('каталог:')), 'каталог прогона остаётся в выводе');
    assert.equal(lines.some((line) => line.startsWith('движок:')), false);
  });

  it('манифест прежней версии, без поля engine, строки о движке не даёт', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {});

    const { lines, write } = capture();
    const exitCode = withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    assert.equal(lines.some((line) => line.startsWith('движок:')), false);
    assert.equal(exitCode, 0);
  });
});

describe('CLI: burnex status — перейдённый потолок', () => {
  // Спека run-journal: «Причина остановки читается из состояния»
  it('называет область, измерение и адрес шага, на которых потолок сработал впервые', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'budget_exceeded',
      budget: {
        tokens_used: 50,
        tokens_limit: 45,
        wallclock_ms: 1000,
        exceeded: {
          scope: 'пайплайн',
          dimension: 'tokens',
          used: 50,
          limit: 45,
          at: '2026-09-05T00:00:00.000Z',
          job: 'plan',
          step: 'p',
        },
      },
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /потолок перейдён: пайплайн: передано .* при потолке .* \(plan\/p\)/);
  });
});

describe('CLI: burnex status — исход сведения дорожек', () => {
  // Спека lane-merge: «Исход сведения дорожек читается из состояния прогона»
  // — различает по выводу прогон со сведённой дорожкой и прогон, где до
  // сведения дело не дошло, читая только каталог прогона, не git log.
  it('прогон budget_exceeded со сведённой дорожкой называет исход, слаг и коммиты', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'budget_exceeded',
      jobs: [
        {
          id: 'work-a',
          status: 'success',
          lane: 'a',
          steps: [],
        },
      ],
    });
    writeLaneMerge(journal.paths.dir, {
      lane: 'a',
      kind: 'merged',
      slug: 'a-item',
      repos: ['.'],
      commits: { '.': 'deadbeef' },
      at: '2026-09-05T00:00:00.000Z',
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /бюджет исчерпан/);
    assert.match(text, /дорожка a: сведена, пункт «a-item».*deadbeef/);
  });

  it('называет дорожку с записанным исходом, даже когда работ этой дорожки в состоянии нет', () => {
    // Запись пишет посторонний процесс (`merge-lanes`), и умолчать о
    // записанном исходе оттого, что состояние про дорожку не знает, значило бы
    // потерять ровно тот факт, ради которого запись заведена.
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'budget_exceeded',
      jobs: [{ id: 'work-a', status: 'success', lane: 'a', steps: [] }],
    });
    writeLaneMerge(journal.paths.dir, {
      lane: 'z',
      kind: 'not_reached',
      reason: 'обход прекращён на дорожке a',
      at: '2026-09-05T00:00:00.000Z',
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /дорожка a: сведение не выполнялось/);
    assert.match(text, /дорожка z: не сведена, не пробована/);
  });

  it('прогон budget_exceeded без записи сведения называет дорожку как несведённую, не читая git', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'budget_exceeded',
      jobs: [
        {
          id: 'work-b',
          status: 'budget_exceeded',
          lane: 'b',
          steps: [],
        },
      ],
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /бюджет исчерпан/);
    assert.match(text, /дорожка b: сведение не выполнялось/);
  });
});

describe('CLI: burnex status — источник цены', () => {
  function render(budget: Record<string, unknown>): string {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      budget: { tokens_used: 1000, wallclock_ms: 60_000, cost_limit_usd: 10, ...budget },
    });
    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));
    return lines.join('\n');
  }

  it('помечает оценённый и смешанный расход ≈ и называет дату прейскуранта', () => {
    for (const cost_source of ['catalog', 'mixed']) {
      const text = render({ cost_used_usd: 2.5, cost_source, cost_catalog_as_of: '2026-10-01' });
      assert.match(text, /≈\$2\.50 из \$10\.00/);
      assert.match(text, /≈ — оценка по каталогу цен от 2026-10-01/);
    }
  });

  it('сообщённый расход и состояние прежней формы выводятся без метки', () => {
    assert.equal(render({ cost_used_usd: 2.5, cost_source: 'reported' }).includes('≈'), false);
    assert.equal(render({ cost_used_usd: 2.5 }).includes('≈'), false);
  });
});

describe('CLI: burnex status — циклы по группам работ', () => {
  it('называет проход, вердикт и причину цикла; без циклов строк цикла нет', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'failed',
      jobs: [{ id: 'check', status: 'failed', steps: [] }],
      loops: [
        {
          id: 'fix-loop',
          jobs: ['check', 'fix'],
          iterations: 3,
          max_iterations: 3,
          verdict: 'exhausted',
          status: 'failed',
          reason: 'предел проходов исчерпан (3)',
          cause: 'loop_exhausted',
        },
      ],
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));
    assert.match(lines.join('\n'), /цикл fix-loop: exhausted, проход 3 из 3, .*\[loop_exhausted\] — предел проходов исчерпан/);

    const plain = seedRun(runsRoot, projectRoot, { runId: 'plain-run' });
    const other = capture();
    withHome(home, () => runStatusCommand(args({ run: plain.paths.runId }), other.write, projectRoot));
    assert.doesNotMatch(other.lines.join('\n'), /цикл /);
  });
});

describe('CLI: burnex status — прогон без живого процесса', () => {
  // Сценарий: «Процесс убит»
  it('прогон мёртвого процесса показан оборванным, и исход записан в журнал', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'running',
      manifest: { started_at: new Date().toISOString(), pid: 999_999_999 },
      jobs: [{ id: 'build', status: 'running', steps: [] }],
    });

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    const text = lines.join('\n');
    assert.match(text, /оборван/);
    assert.match(text, /процесс прогона завершился, не записав исхода/);
    assert.match(text, /build.*runner завершился без терминальной записи журнала/s);
    const status = JSON.parse(readFileSync(journal.paths.status, 'utf8')) as { status: string; interrupted_at?: string };
    assert.equal(status.status, 'failed');
    assert.ok(status.interrupted_at !== undefined);
  });

  // Сценарий: «Живой прогон не дописывается»
  it('прогон живого процесса показан идущим и не тронут', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, { status: 'running' });
    const before = readFileSync(journal.paths.status, 'utf8');

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    assert.doesNotMatch(lines.join('\n'), /оборван|процесс прогона неизвестен/);
    assert.equal(readFileSync(journal.paths.status, 'utf8'), before);
  });

  // Сценарий: «Владелец неизвестен»
  it('прогон без записи о процессе остаётся идущим, а команда называет, что проверить владельца нечем', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, {
      status: 'running',
      manifest: { started_at: new Date().toISOString() },
    });
    const before = readFileSync(journal.paths.status, 'utf8');

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    assert.match(lines.join('\n'), /процесс прогона неизвестен: манифест не называет pid/);
    assert.equal(readFileSync(journal.paths.status, 'utf8'), before);
  });

  it('ошибка движка названа строкой состояния', () => {
    const { runsRoot, projectRoot, home } = makeJournalBed();
    const journal = seedRun(runsRoot, projectRoot, { status: 'failed' });
    const status = JSON.parse(readFileSync(journal.paths.status, 'utf8')) as Record<string, unknown>;
    writeFileSync(journal.paths.status, JSON.stringify({ ...status, error: 'планировщик споткнулся' }));

    const { lines, write } = capture();
    withHome(home, () => runStatusCommand(args({ run: journal.paths.runId }), write, projectRoot));

    assert.match(lines.join('\n'), /ошибка движка: планировщик споткнулся/);
  });
});
