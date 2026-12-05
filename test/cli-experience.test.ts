import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, realpathSync, utimesSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import type { CliIo, CommandSpec, ParsedArgs } from '../src/kernel/cli/args.js';
import { colorEnabled, paintStatus, palette, visibleLength } from '../src/kernel/cli/color.js';
import { renderCommandHelp, renderOverview } from '../src/kernel/cli/help.js';
import { diagnosticLines, formatColumns, reportError } from '../src/kernel/cli/output.js';
import { editDistance, suggest } from '../src/kernel/cli/suggest.js';
import { BurnexError, ExitCode, type ExitCodeValue } from '../src/kernel/errors.js';
import { bashCompletion, zshCompletion } from '../src/parts/cli/commands/completion.js';
import { run as runCli } from '../src/parts/cli/main.js';
import { COMMAND_ROWS } from '../src/parts/cli/rows.js';
import { formatVersion, readVersionInfo } from '../src/parts/cli/version.js';
import { runInitCommand } from '../src/parts/pipeline/commands/init.js';
import { runLintCommand, type LintReport } from '../src/parts/pipeline/commands/lint.js';
import { renderProgressLine } from '../src/parts/pipeline/commands/progress.js';
import { runRunCommand } from '../src/parts/pipeline/commands/run.js';
import { formatSpan, formatStarted, runRunsCommand, type RunList } from '../src/parts/pipeline/commands/runs.js';
import { runStatusCommand, type StatusReport } from '../src/parts/pipeline/commands/status.js';
import { shortRunId } from '../src/parts/pipeline/run/journal/paths.js';
import { buildOverview } from '../src/parts/ui/overview.js';
import { makeProject, seedRun, withHome, type Project } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * Опыт командной строки: подсказки следующего шага, сводка отказа, перечень
 * прогонов, машинный вывод, цвет только на терминале, автодополнение и версия.
 * Справка и отказы разбора аргументов — в `cli-help-baseline.test.ts`,
 * диагностика окружения — в `cli-doctor.test.ts`.
 */

const ESC = String.fromCharCode(0x1b);

interface Outcome {
  readonly code: ExitCodeValue;
  readonly stdout: string;
  readonly stderr: string;
}

async function cli(project: Project, argv: readonly string[], color?: CliIo['color']): Promise<Outcome> {
  const stdout: string[] = [];
  const stderr: string[] = [];
  const io: CliIo = {
    out: (line) => stdout.push(line),
    err: (line) => stderr.push(line),
    cwd: project.root,
    ...(color === undefined ? {} : { color }),
  };
  const code = await withHome(project.home, () => runCli(argv, io));
  return { code, stdout: stdout.join('\n'), stderr: stderr.join('\n') };
}

function args(command: string, positional: string[] = [], flags: ParsedArgs['flags'] = {}): ParsedArgs {
  return { command, positional, flags };
}

function capture(): { lines: string[]; write: (line: string) => void } {
  const lines: string[] = [];
  return { lines, write: (line) => lines.push(line) };
}

const OK_PIPELINE = `
version: 1
kind: pipeline
name: зелёный
budget:
  wallclock: 5m
jobs:
  build:
    steps:
      - id: compile
        run: [echo, собрано]
        expect: [{ exit_code: 0 }]
`;

const FAILING_PIPELINE = `
version: 1
kind: pipeline
name: красный
budget:
  wallclock: 5m
jobs:
  build:
    steps:
      - id: boom
        run: [sh, -c, "echo компилирую; echo 'src/a.ts(3,1): error TS1005' >&2; exit 3"]
        expect: [{ exit_code: 0 }]
  after:
    needs: [build]
    steps:
      - id: never
        run: [echo, никогда]
        expect: [{ exit_code: 0 }]
`;

const STDOUT_ONLY_FAILING_PIPELINE = `
version: 1
kind: pipeline
name: красный-в-stdout
budget:
  wallclock: 5m
jobs:
  test:
    steps:
      - id: unit
        run: [sh, -c, "for i in 1 2 3 4 5 6 7 8 9 10 11 12; do echo строка-$i; done; exit 1"]
        expect: [{ exit_code: 0 }]
`;

describe('cli-suggest: «возможно, вы имели в виду»', () => {
  it('расстояние считает перестановку соседних букв одной правкой', () => {
    assert.equal(editDistance('lnit', 'lint'), 1);
    assert.equal(editDistance('lnit', 'init'), 1);
    assert.equal(editDistance('status', 'status'), 0);
    assert.equal(editDistance('', 'run'), 3);
    assert.equal(editDistance('stauts', 'status'), 1);
  });

  it('предлагает ближайшие имена, ближайшие первыми, не больше трёх', () => {
    const names = COMMAND_ROWS.map((row) => row.command.name);
    assert.deepEqual(suggest('lnit', names), ['init', 'lint']);
    assert.deepEqual(suggest('stauts', names), ['status']);
    assert.deepEqual(suggest('rnu', names), ['run']);
    assert.deepEqual(suggest('stat', names), ['status'], 'начало имени — тоже близко');
    assert.deepEqual(suggest('frobnicate', names), []);
    assert.deepEqual(suggest('', names), []);
    assert.ok(suggest('a', ['aa', 'ab', 'ac', 'ad']).length <= 3);
  });
});

describe('cli-color: цвет только на терминале', () => {
  it('включается только на терминале и только если окружение не запрещает', () => {
    assert.equal(colorEnabled({ isTTY: true }, {}), true);
    assert.equal(colorEnabled({ isTTY: false }, {}), false);
    assert.equal(colorEnabled({}, {}), false);
    assert.equal(colorEnabled({ isTTY: true }, { NO_COLOR: '1' }), false);
    assert.equal(colorEnabled({ isTTY: true }, { NO_COLOR: '' }), true, 'пустой NO_COLOR — не запрет (no-color.org)');
    assert.equal(colorEnabled({ isTTY: true }, { FORCE_COLOR: '0' }), false);
    assert.equal(colorEnabled({ isTTY: true }, { FORCE_COLOR: '1' }), true);
    assert.equal(colorEnabled({ isTTY: false }, { FORCE_COLOR: '1' }), false, 'конвейер остаётся простым текстом');
    assert.equal(colorEnabled({ isTTY: true }, { TERM: 'dumb' }), false);
  });

  it('выключенная палитра — тождество: строка проходит байт в байт', () => {
    const plain = palette(false);
    for (const paint of [plain.red, plain.green, plain.yellow, plain.cyan, plain.dim, plain.bold]) {
      assert.equal(paint('успех'), 'успех');
    }
    assert.equal(palette(undefined).red('x'), 'x');
    assert.equal(paintStatus(plain, 'failed'), 'failed');
  });

  it('включённая палитра красит слова состояния и не сдвигает колонки', () => {
    const colors = palette(true);
    assert.equal(colors.red('отказ'), `${ESC}[31mотказ${ESC}[39m`);
    assert.equal(paintStatus(colors, 'success', 'успех'), `${ESC}[32mуспех${ESC}[39m`);
    assert.equal(paintStatus(colors, 'неведомое'), 'неведомое');
    assert.equal(visibleLength(colors.green('успех')), 5);

    const rows = formatColumns([
      ['a', colors.green('успех'), 'x'],
      ['bb', colors.red('отказ!!'), 'y'],
    ]);
    assert.equal(rows[0]?.replaceAll(/\u001b\[\d+m/g, ''), 'a   успех    x');
    assert.equal(rows[1]?.replaceAll(/\u001b\[\d+m/g, ''), 'bb  отказ!!  y');
  });

  it('лента хода без палитры не несёт управляющих последовательностей, с палитрой — только цвет', () => {
    const event = { ts: '2026-08-27T10:00:00.000Z', seq: 1, kind: 'job.finished', job: 'build', status: 'failed' } as const;
    const usage = { tokens: 0, elapsedMs: 0, costUnreportedAttempts: 0 };
    const plain = renderProgressLine(event, usage, 1000) ?? '';
    assert.equal(plain, '+0:00:01  build: работа failed');
    const painted = renderProgressLine(event, usage, 1000, new Map(), palette(true)) ?? '';
    assert.notEqual(painted, plain);
    assert.equal(painted.replaceAll(/\u001b\[\d+m/g, ''), plain);
    assert.doesNotMatch(painted, /\r/);
  });

  it('отказ диспетчера красит метку только при цветном stderr', async () => {
    const plain = await cli(makeProject({}), ['lnit']);
    assert.doesNotMatch(plain.stderr, new RegExp(ESC));
    const painted = await cli(makeProject({}), ['lnit'], { out: false, err: true });
    assert.ok(painted.stderr.startsWith(`${ESC}[31mошибка${ESC}[39m: Неизвестная команда: lnit`));
  });

  it('команды без признака цвета печатают простой текст: status, runs, lint', async () => {
    const project = makeProject({ 'burnex.yml': OK_PIPELINE });
    await withHome(project.home, () => runRunCommand(args('run'), () => undefined, project.root));
    for (const argv of [['status'], ['runs'], ['lint']]) {
      const outcome = await cli(project, argv);
      assert.equal(outcome.code, ExitCode.ok);
      assert.doesNotMatch(outcome.stdout, new RegExp(ESC), `burnex ${argv.join(' ')} обязан быть простым текстом`);
    }
    const painted = await cli(project, ['status'], { out: true, err: true });
    assert.match(painted.stdout, new RegExp(`${ESC}\\[32mуспех${ESC}\\[39m`));
  });
});

describe('cli-output: диагностика', () => {
  it('подсказка из нескольких строк получает отступ на каждой', () => {
    const lines = diagnosticLines({ severity: 'error', message: 'беда', location: 'файл: поле', hint: 'первое\nвторое' });
    assert.deepEqual(lines, ['ошибка: беда', '  где: файл: поле', '  первое', '  второе']);
  });

  it('reportError печатает отказ движка и возвращает его код', () => {
    const lines: string[] = [];
    const code = reportError(new BurnexError('беда', { hint: 'исправьте' }), (line) => lines.push(line));
    assert.equal(code, ExitCode.configError);
    assert.deepEqual(lines, ['ошибка: беда', '  исправьте']);
  });
});

describe('cli-help: рендеринг из таблицы команд', () => {
  const commands: Record<string, CommandSpec> = {
    второй: { description: 'вторая команда', group: 'start', order: 2 },
    первый: { description: 'длинное описание первой команды', summary: 'первая', group: 'start', order: 1 },
    без_места: { description: 'без места в разделе', group: 'start' },
    служебная: { description: 'служебная', group: 'plumbing' },
    чужая: { description: 'команда плагина' },
  };

  it('обзор: разделы по порядку, внутри раздела — по order, затем порядком таблицы; summary вместо описания', () => {
    const lines = renderOverview(commands);
    const start = lines.indexOf('Начало работы:');
    assert.deepEqual(lines.slice(start + 1, start + 4), [
      '  первый     первая',
      '  второй     вторая команда',
      '  без_места  без места в разделе',
    ]);
    assert.ok(lines.includes('Прочие команды:'));
    assert.ok(lines.includes('  чужая  команда плагина'));
    assert.ok(lines.includes('  служебная'), 'служебные команды — одной строкой имён');
  });

  it('справка команды: вызов, описание, флаги с видом значения, примеры', () => {
    const lines = renderCommandHelp('demo', {
      description: 'показать пример',
      positional: ['цель', 'ещё'],
      requiredPositional: 1,
      flags: {
        count: { kind: 'number', description: 'сколько' },
        input: { kind: 'keyValue', description: 'пара' },
        name: { kind: 'string', description: 'имя' },
        quiet: { kind: 'boolean', description: 'тихо' },
      },
      examples: ['burnex demo x --count 2'],
    });
    assert.deepEqual(lines, [
      'Использование: burnex demo <цель> [ещё] [флаги]',
      '',
      '  показать пример',
      '',
      'Флаги:',
      '  --count <число>          сколько',
      '  --input <ключ=значение>  пара',
      '  --name <значение>        имя',
      '  --quiet                  тихо',
      '',
      'Примеры:',
      '  burnex demo x --count 2',
    ]);
  });
});

describe('cli-version: версия и сборка', () => {
  it('управляемая установка называет релиз и ссылку из паспорта', () => {
    const home = tempDir('version-home-');
    const releases = join(home, '.burnex', 'releases');
    const root = join(releases, 'main-0d30a91');
    mkdirSync(root, { recursive: true });
    writeFileSync(join(root, 'package.json'), JSON.stringify({ name: 'burnex', version: '0.3.0' }));
    writeFileSync(
      join(home, '.burnex', 'install.json'),
      JSON.stringify({ method: 'managed', repo: 'r', ref: 'main', version: '0.3.0', releases_dir: releases }),
    );

    const info = readVersionInfo({ engineRoot: root, env: {}, home, gitCommit: () => undefined });
    assert.equal(formatVersion(info), 'burnex 0.3.0 (релиз main-0d30a91, ссылка main)');
  });

  it('чекаут называет каталог и коммит; паспорт чужой установки к нему не приписывается', () => {
    const home = tempDir('version-home-');
    const releases = join(home, '.burnex', 'releases');
    mkdirSync(releases, { recursive: true });
    writeFileSync(
      join(home, '.burnex', 'install.json'),
      JSON.stringify({ method: 'managed', repo: 'r', ref: 'main', version: '0.3.0', releases_dir: releases }),
    );
    const root = tempDir('version-checkout-');
    writeFileSync(join(root, 'package.json'), JSON.stringify({ name: 'burnex', version: '0.4.0' }));

    const info = readVersionInfo({ engineRoot: root, env: {}, home, gitCommit: () => 'abc1234' });
    assert.equal(formatVersion(info), `burnex 0.4.0 (чекаут ${root}, коммит abc1234)`);
  });

  it('без паспорта и без git остаётся одна версия пакета', () => {
    const root = tempDir('version-bare-');
    writeFileSync(join(root, 'package.json'), JSON.stringify({ name: 'burnex', version: '1.2.3' }));
    const info = readVersionInfo({ engineRoot: root, env: {}, home: tempDir('version-home-'), gitCommit: () => undefined });
    assert.equal(formatVersion(info), 'burnex 1.2.3');
  });
});

describe('cli-init: заготовка и следующий шаг', () => {
  it('печатает созданные файлы относительными путями и команды следующего шага', () => {
    const project = makeProject();
    const { lines, write } = capture();

    assert.equal(runInitCommand(args('init'), write, project.root), ExitCode.ok);

    assert.deepEqual(lines.slice(0, 3), ['создан burnex.yml', `создан ${join('.burnex', 'jobs', 'example.yml')}`, 'создан .gitignore']);
    const text = lines.join('\n');
    assert.match(text, /дальше:/);
    for (const command of ['burnex lint', 'burnex run', 'burnex doctor']) assert.ok(text.includes(command), command);
  });

  it('заготовка проходит burnex lint без единой диагностики', () => {
    const project = makeProject();
    runInitCommand(args('init'), () => undefined, project.root);
    const { lines, write } = capture();

    const code = withHome(project.home, () => runLintCommand(args('lint'), write, project.root));

    assert.equal(code, ExitCode.ok);
    assert.deepEqual(lines, ['ok: burnex.yml'], 'ни ошибок, ни предупреждений — включая «нет бюджета»');
  });

  it('заготовка исполняется, и прогон заканчивается подсказкой следующего шага', async () => {
    const project = makeProject();
    runInitCommand(args('init'), () => undefined, project.root);
    const { lines, write } = capture();

    const code = await withHome(project.home, () => runRunCommand(args('run'), write, project.root));

    assert.equal(code, ExitCode.ok);
    const summary = lines.findIndex((line) => /^прогон [0-9a-f]+: success$/.test(line));
    const runId = /^прогон ([0-9a-f]+): success$/.exec(lines[summary] ?? '')?.[1] ?? '';
    const tail = lines.slice(summary + 2);
    assert.equal(tail[0], 'дальше:');
    assert.match(tail[1] ?? '', new RegExp(`^  burnex status ${runId}\\s+состояние работ и расход$`));
    assert.match(tail[2] ?? '', new RegExp(`^  burnex logs ${runId} example/hello\\s+вывод шага$`));
    assert.match(tail[3] ?? '', /^ {2}burnex up\s+витрина: прогоны в браузере$/);
  });
});

describe('cli-run: итог прогона', () => {
  it('--quiet подавляет подсказку следующего шага вместе с лентой', async () => {
    const project = makeProject({ 'burnex.yml': OK_PIPELINE });
    const { lines, write } = capture();

    await withHome(project.home, () => runRunCommand(args('run', [], { quiet: true }), write, project.root));

    assert.equal(lines.includes('дальше:'), false);
    assert.ok(lines.some((line) => /^прогон .+: success$/.test(line)));
  });

  it('отказ: сводка называет шаг, хвост stderr, команду логов и команду возобновления — в поток ошибок', async () => {
    const project = makeProject({ 'burnex.yml': FAILING_PIPELINE });
    const out = capture();
    const err = capture();

    const code = await withHome(project.home, () =>
      runRunCommand(args('run'), out.write, project.root, undefined, undefined, { err: err.write }),
    );

    assert.equal(code, ExitCode.jobFailed);
    const runId = /^прогон ([0-9a-f]+): failed$/m.exec(out.lines.join('\n'))?.[1] ?? '';
    assert.notEqual(runId, '');
    assert.deepEqual(err.lines, [
      'отказ: build/boom, попытка 1 — код возврата 3 вместо 0',
      '  последние строки stderr.log:',
      '    src/a.ts(3,1): error TS1005',
      `  логи шага: burnex logs ${runId} build/boom`,
      `продолжить: burnex resume ${runId} --from build`,
    ]);
    assert.equal(out.lines.includes('дальше:'), false, 'после отказа подсказки успеха нет');
    assert.equal(out.lines.some((line) => line.startsWith('отказ:')), false, 'сводка отказа — не в стандартном выводе');
  });

  it('отказ шага, писавшего только в stdout: сводка печатает последние десять строк stdout.log', async () => {
    const project = makeProject({ 'burnex.yml': STDOUT_ONLY_FAILING_PIPELINE });
    const err = capture();

    await withHome(project.home, () =>
      runRunCommand(args('run', [], { quiet: true }), () => undefined, project.root, undefined, undefined, { err: err.write }),
    );

    const at = err.lines.indexOf('  последние строки stdout.log:');
    assert.notEqual(at, -1, err.lines.join('\n'));
    assert.deepEqual(
      err.lines.slice(at + 1, at + 11),
      [3, 4, 5, 6, 7, 8, 9, 10, 11, 12].map((n) => `    строка-${n}`),
    );
  });

  it('без потока ошибок (прямой вызов) сводка идёт в основной вывод', async () => {
    const project = makeProject({ 'burnex.yml': FAILING_PIPELINE });
    const { lines, write } = capture();

    await withHome(project.home, () => runRunCommand(args('run'), write, project.root));

    assert.ok(lines.some((line) => line.startsWith('отказ: build/boom')));
    assert.ok(lines.some((line) => line.startsWith('продолжить: burnex resume ')));
  });

  it('диагностика линта перед запуском идёт в поток ошибок, стандартный вывод пуст', async () => {
    const project = makeProject({
      'burnex.yml': 'version: 1\nkind: pipeline\nname: кривой\njobs:\n  a:\n    needs: [нет-такой]\n    steps:\n      - id: s\n        run: [echo, x]\n        expect: [{ exit_code: 0 }]\n',
    });

    const outcome = await cli(project, ['run']);

    assert.equal(outcome.code, ExitCode.configError);
    assert.equal(outcome.stdout, '');
    assert.match(outcome.stderr, /^ошибка: /m);
  });
});

describe('cli-runs: перечень прогонов', () => {
  it('без прогонов — не отказ: подсказка, как запустить', () => {
    const project = makeProject();
    const { lines, write } = capture();

    const code = withHome(project.home, () => runRunsCommand(args('runs'), write, project.root));

    assert.equal(code, ExitCode.ok);
    assert.deepEqual(lines, ['прогонов ещё не было', 'запустить пайплайн: burnex run']);
  });

  it('печатает прогоны новейшими первыми: идентификатор, пайплайн, состояние, начало, длительность, цена', () => {
    const project = makeProject();
    const runsRoot = join(project.home, '.burnex', 'runs');
    seedRun(runsRoot, project.root, {
      runId: '2026-08-01T00-00-00Z-aaaaaa',
      manifest: { pipeline: 'зелёный' },
      budget: { tokens_used: 1200, wallclock_ms: 300_000, cost_used_usd: 0.25, cost_source: 'reported' },
    });
    seedRun(runsRoot, project.root, {
      runId: '2026-08-02T00-00-00Z-bbbbbb',
      status: 'failed',
      manifest: { pipeline: 'красный', started_at: '2026-08-02T00:00:00.000Z', finished_at: '2026-08-02T00:00:42.000Z' },
    });
    const { lines, write } = capture();

    const code = withHome(project.home, () => runRunsCommand(args('runs'), write, project.root));

    assert.equal(code, ExitCode.ok);
    assert.match(lines[0] ?? '', /^прогон\s+пайплайн\s+состояние\s+начат\s+длительность\s+цена$/);
    assert.match(lines[1] ?? '', /^bbbbbb\s+красный\s+отказ\s+\d{4}-\d\d-\d\d \d\d:\d\d\s+42s\s+—$/);
    assert.match(lines[2] ?? '', /^aaaaaa\s+зелёный\s+успех\s+\d{4}-\d\d-\d\d \d\d:\d\d\s+5m\s+\$0\.2500$/);
    assert.equal(lines.at(-1), 'подробности прогона: burnex status <прогон>');
    assert.equal(lines.length, 4);
  });

  it('--limit урезает перечень и называет, сколько прогонов всего', async () => {
    const project = makeProject({ 'burnex.yml': OK_PIPELINE });
    for (let index = 0; index < 3; index += 1) {
      await withHome(project.home, () => runRunCommand(args('run', [], { quiet: true }), () => undefined, project.root));
    }
    const { lines, write } = capture();

    withHome(project.home, () => runRunsCommand(args('runs', [], { limit: 2 }), write, project.root));

    assert.equal(lines.filter((line) => /^[0-9a-f]{6}\s/.test(line)).length, 2);
    assert.ok(lines.includes('показано 2 из 3 — весь перечень: burnex runs --limit 3'));
    assert.throws(
      () => withHome(project.home, () => runRunsCommand(args('runs', [], { limit: 0 }), write, project.root)),
      /--limit требует целого положительного числа/,
    );
  });

  it('--json печатает устойчивую форму; нечитаемый прогон остаётся записью с null', async () => {
    const project = makeProject({ 'burnex.yml': OK_PIPELINE });
    await withHome(project.home, () => runRunCommand(args('run', [], { quiet: true }), () => undefined, project.root));
    const { lines, write } = capture();
    withHome(project.home, () => runRunsCommand(args('runs', [], { json: true }), write, project.root));

    const list = JSON.parse(lines.join('\n')) as RunList;
    assert.equal(list.project, realpathSync(project.root));
    assert.equal(list.total, 1);
    const [entry] = list.runs;
    assert.ok(entry !== undefined);
    assert.deepEqual(Object.keys(entry), [
      'id', 'short_id', 'pipeline', 'status', 'alive', 'interrupted', 'started_at', 'finished_at', 'duration_ms',
      'cost_usd', 'cost_source', 'tokens', 'all_skipped', 'awaiting', 'resume', 'dir',
    ]);
    assert.equal(entry.pipeline, 'зелёный');
    assert.equal(entry.status, 'success');
    assert.equal(entry.alive, null);
    assert.equal(entry.id.endsWith(`-${entry.short_id}`), true);
    assert.equal(typeof entry.duration_ms, 'number');
    assert.ok(existsSync(entry.dir));

    // Испорченный манифест: строка перечня остаётся, поля — null, команда не отказывает.
    writeFileSync(join(entry.dir, 'run.json'), '{ не json');
    writeFileSync(join(entry.dir, 'status.json'), '{ не json');
    const broken = capture();
    const code = withHome(project.home, () => runRunsCommand(args('runs', [], { json: true }), broken.write, project.root));
    assert.equal(code, ExitCode.ok);
    const [damaged] = (JSON.parse(broken.lines.join('\n')) as RunList).runs;
    assert.equal(damaged?.status, null);
    assert.equal(damaged?.pipeline, null);
    const text = capture();
    withHome(project.home, () => runRunsCommand(args('runs'), text.write, project.root));
    assert.match(text.lines[1] ?? '', /не читается/);
  });

  it('идущий прогон без живого процесса назван оборванным и предложен к продолжению', () => {
    const project = makeProject();
    const runsRoot = join(project.home, '.burnex', 'runs');
    // Мёртвый владелец: pid, которого нет ни у одного процесса.
    const journal = seedRun(runsRoot, project.root, {
      status: 'running',
      manifest: { started_at: new Date().toISOString(), pid: 999_999_999 },
      jobs: [{ id: 'build', status: 'running', started_at: '2026-08-01T00:00:00.000Z', steps: [] }],
    });
    const { lines, write } = capture();

    withHome(project.home, () => runRunsCommand(args('runs'), write, project.root));

    assert.match(lines[1] ?? '', /\sоборван\s/);
    const short = shortRunId(journal.paths.runId);
    assert.ok(lines.includes(`продолжить оборванный ${short}: burnex resume ${short} --from build`), lines.join('\n'));

    const json = capture();
    withHome(project.home, () => runRunsCommand(args('runs', [], { json: true }), json.write, project.root));
    const [entry] = (JSON.parse(json.lines.join('\n')) as RunList).runs;
    assert.equal(entry?.status, 'failed');
    assert.equal(entry?.interrupted, true);
    assert.equal(entry?.resume, `burnex resume ${short} --from build`);
  });

  it('длительность оборванного прогона — до последней отметки жизни, а не до последнего события', () => {
    const project = makeProject();
    const runsRoot = join(project.home, '.burnex', 'runs');
    const started = Date.now() - 60_000;
    // Шаг молчал: события кончились на старте, а процесс отмечал жизнь
    // временем изменения состояния ещё 12 секунд, пока его не убили.
    const journal = seedRun(runsRoot, project.root, {
      status: 'running',
      manifest: { started_at: new Date(started).toISOString(), pid: 999_999_999 },
      jobs: [{ id: 'build', status: 'running', started_at: new Date(started).toISOString(), steps: [] }],
    });
    const manifestFile = journal.paths.manifest;
    const { finished_at: _seeded, ...unfinished } = JSON.parse(readFileSync(manifestFile, 'utf8')) as Record<string, unknown>;
    writeFileSync(manifestFile, `${JSON.stringify(unfinished, null, 2)}\n`);
    const heartbeat = new Date(started + 12_000);
    utimesSync(journal.paths.status, heartbeat, heartbeat);

    const json = capture();
    withHome(project.home, () => runRunsCommand(args('runs', [], { json: true }), json.write, project.root));
    const [entry] = (JSON.parse(json.lines.join('\n')) as RunList).runs;
    assert.equal(entry?.interrupted, true);
    assert.equal(entry?.finished_at, heartbeat.toISOString());
    assert.equal(entry?.duration_ms, 12_000);

    // Витрина берёт конец из того же манифеста: CLI и экран говорят одно.
    const overview = buildOverview(runsRoot);
    const run = overview.projects.flatMap((candidate) => candidate.runs).find((candidate) => candidate.runId === journal.paths.runId);
    assert.equal(run?.durationMs, 12_000);
  });

  it('прогон, стоящий на вопросе к человеку, назван ждущим решения, а не идущим', () => {
    const project = makeProject();
    const runsRoot = join(project.home, '.burnex', 'runs');
    const journal = seedRun(runsRoot, project.root, {
      status: 'running',
      awaiting: [
        {
          wait_id: 'w1',
          job: 'release',
          step: 'approve',
          outcomes: { approve: { effect: 'continue' }, reject: { effect: 'reject' } },
          since: new Date().toISOString(),
        },
      ],
    });
    const { lines, write } = capture();

    withHome(project.home, () => runRunsCommand(args('runs'), write, project.root));

    assert.match(lines[1] ?? '', /\sждёт решения\s/);
    const short = shortRunId(journal.paths.runId);
    assert.ok(lines.includes(`ответить на вопрос ${short}: burnex decide ${short}`), lines.join('\n'));

    const json = capture();
    withHome(project.home, () => runRunsCommand(args('runs', [], { json: true }), json.write, project.root));
    const [entry] = (JSON.parse(json.lines.join('\n')) as RunList).runs;
    assert.equal(entry?.status, 'running');
    assert.equal(entry?.awaiting, 1);
  });

  it('длительность печатается двумя старшими единицами, а не числом секунд', () => {
    assert.equal(formatSpan(3_747_000), '1h 2m');
    assert.equal(formatSpan(187_400), '3m 7s');
    assert.equal(formatSpan(300_000), '5m');
    assert.equal(formatSpan(42_000), '42s');
    assert.equal(formatSpan(3_599_600), '1h');
    assert.equal(formatSpan(26 * 3_600_000), '1d 2h');
  });

  it('formatStarted печатает местное время до минуты и прочерк на нечитаемом', () => {
    const date = new Date(2026, 11, 4, 9, 5, 30);
    assert.equal(formatStarted(date.toISOString()), '2026-12-04 09:05');
    assert.equal(formatStarted(null), '—');
    assert.equal(formatStarted('не дата'), '—');
  });
});

describe('cli-json: машинный вывод status и lint', () => {
  it('status --json печатает выжимку состояния и хранит код возврата', async () => {
    const project = makeProject({ 'burnex.yml': FAILING_PIPELINE });
    await withHome(project.home, () => runRunCommand(args('run', [], { quiet: true }), () => undefined, project.root));
    const { lines, write } = capture();

    const code = withHome(project.home, () => runStatusCommand(args('status', [], { json: true }), write, project.root));

    assert.equal(code, ExitCode.jobFailed);
    const report = JSON.parse(lines.join('\n')) as StatusReport;
    assert.deepEqual(Object.keys(report), [
      'run_id', 'short_id', 'pipeline', 'status', 'dir', 'wake_at', 'awaiting', 'jobs', 'budget', 'resume',
      'all_skipped',
    ]);
    assert.equal(report.pipeline, 'красный');
    assert.equal(report.status, 'failed');
    assert.deepEqual(report.jobs[0], {
      id: 'build',
      status: 'failed',
      detail: 'шаг boom, попытка 1: код возврата 3 вместо 0',
      failed_step: { id: 'boom', attempt: 1, reason: 'код возврата 3 вместо 0' },
    });
    assert.equal(report.jobs[1]?.status, 'skipped');
    assert.equal(report.jobs[1]?.failed_step, null);
    assert.equal(report.resume, `burnex resume ${report.short_id} --from build`);
    assert.equal(report.wake_at, null);
  });

  it('status принимает прогон позиционным аргументом наравне с --run', async () => {
    const project = makeProject({ 'burnex.yml': OK_PIPELINE });
    await withHome(project.home, () => runRunCommand(args('run', [], { quiet: true }), () => undefined, project.root));
    const byFlag = capture();
    const byPosition = capture();

    withHome(project.home, () => runStatusCommand(args('status', [], { run: 'latest' }), byFlag.write, project.root));
    withHome(project.home, () => runStatusCommand(args('status', ['latest']), byPosition.write, project.root));

    assert.deepEqual(byPosition.lines, byFlag.lines);
    assert.throws(
      () => withHome(project.home, () => runStatusCommand(args('status', ['a'], { run: 'b' }), () => undefined, project.root)),
      /Прогон назван дважды/,
    );
  });

  it('lint --json печатает диагностики объектом; ошибка даёт ok: false и код 2', () => {
    const project = makeProject({
      'burnex.yml': OK_PIPELINE,
      'bad.yml': 'version: 1\nkind: pipeline\nname: кривой\njobs:\n  a:\n    needs: [нет-такой]\n    steps:\n      - id: s\n        run: [echo, x]\n        expect: [{ exit_code: 0 }]\n',
    });
    const good = capture();
    const bad = capture();
    const missing = capture();

    const goodCode = withHome(project.home, () => runLintCommand(args('lint', [], { json: true }), good.write, project.root));
    const badCode = withHome(project.home, () => runLintCommand(args('lint', ['bad.yml'], { json: true }), bad.write, project.root));
    const missingCode = withHome(project.home, () =>
      runLintCommand(args('lint', ['нет.yml'], { json: true }), missing.write, project.root),
    );

    assert.equal(goodCode, ExitCode.ok);
    assert.deepEqual(JSON.parse(good.lines.join('\n')), { pipeline: 'burnex.yml', ok: true, errors: 0, warnings: 0, diagnostics: [] });

    assert.equal(badCode, ExitCode.configError);
    const report = JSON.parse(bad.lines.join('\n')) as LintReport;
    assert.equal(report.ok, false);
    assert.equal(report.pipeline, 'bad.yml');
    assert.ok(report.errors >= 1);
    assert.equal(report.diagnostics.length, report.errors + report.warnings);
    assert.ok(report.diagnostics.every((item) => item.severity === 'error' || item.severity === 'warning'));
    assert.ok(report.diagnostics.some((item) => item.at === 'jobs.a.needs'));

    assert.equal(missingCode, ExitCode.configError);
    const failure = JSON.parse(missing.lines.join('\n')) as LintReport;
    assert.equal(failure.ok, false);
    assert.match(failure.diagnostics[0]?.message ?? '', /Файл не найден/);
  });
});

describe('cli-json: отказ команды с --json остаётся JSON', () => {
  it('status, runs, lint и doctor печатают { error } в stdout с кодом отказа, текст — в stderr', async () => {
    const project = makeProject({ 'burnex.yml': OK_PIPELINE });
    const cases: { argv: string[]; message: RegExp }[] = [
      { argv: ['status', 'нет-такого', '--json'], message: /Прогон нет-такого не найден/ },
      { argv: ['runs', '--json', '--limit', 'abc'], message: /--limit требует числа/ },
      { argv: ['lint', '--json', '--bogus'], message: /Неизвестный флаг --bogus у команды lint/ },
      { argv: ['doctor', '--json', '--bogus'], message: /Неизвестный флаг --bogus у команды doctor/ },
    ];
    for (const { argv, message } of cases) {
      const outcome = await cli(project, argv);
      assert.equal(outcome.code, ExitCode.configError, argv.join(' '));
      const parsed = JSON.parse(outcome.stdout) as { error: { message: string; hint?: string } };
      assert.match(parsed.error.message, message, argv.join(' '));
      assert.match(outcome.stderr, /^ошибка: /, 'человеческий текст остаётся в stderr');
    }
    const status = JSON.parse((await cli(project, ['status', 'нет-такого', '--json'])).stdout) as { error: { hint?: string } };
    assert.equal(typeof status.error.hint, 'string');
    // Без --json stdout отказа пуст, как прежде.
    assert.equal((await cli(project, ['status', 'нет-такого'])).stdout, '');
  });
});

describe('cli-completion: сценарий автодополнения из таблицы команд', () => {
  const specs: Record<string, CommandSpec> = {};
  for (const row of COMMAND_ROWS) specs[row.command.name] = row.command.spec;

  it('bash: называет каждую команду и её флаги, сценарий синтаксически верен и дополняет', () => {
    const script = bashCompletion(specs);
    for (const row of COMMAND_ROWS) {
      assert.match(script, new RegExp(`^      ${row.command.name}\\) flags="`, 'm'), row.command.name);
    }
    assert.match(script, /run\) flags="--input --inputs --env --dry-run --shadow --agent --scheduled --schedule-entry --catchup --quiet --help"/);
    assert.match(script, /complete -o default -F _burnex burnex/);

    const check = spawnSync('bash', ['-n'], { input: script, encoding: 'utf8' });
    assert.equal(check.status, 0, check.stderr);

    const probe = (words: string, index: number): string[] => {
      const result = spawnSync(
        'bash',
        ['-c', `${script}\nCOMP_WORDS=(${words}); COMP_CWORD=${index}; _burnex; printf '%s\\n' "\${COMPREPLY[@]}"`],
        { encoding: 'utf8' },
      );
      assert.equal(result.status, 0, result.stderr);
      return result.stdout.split('\n').filter((line) => line !== '');
    };
    assert.deepEqual(probe('burnex sta', 1), ['status']);
    assert.deepEqual(probe('burnex run --dr', 2), ['--dry-run']);
    assert.deepEqual(probe('burnex help doc', 2), ['doctor']);
  });

  it('zsh: описывает команды и флаги, сценарий синтаксически верен', (t) => {
    const script = zshCompletion(specs);
    assert.ok(script.startsWith('#compdef burnex\n'));
    for (const row of COMMAND_ROWS) {
      assert.match(script, new RegExp(`^    '${row.command.name}:`, 'm'), row.command.name);
      assert.match(script, new RegExp(`^    ${row.command.name}\\) _arguments `, 'm'), row.command.name);
    }
    assert.match(script, /'--dry-run\[только проверить, не запуская работы\]'/);
    assert.match(script, /'\*--input\[значение входа пайплайна\\: --input имя=значение\]:значение:'/);

    const zsh = spawnSync('zsh', ['-n'], { input: script, encoding: 'utf8' });
    if (zsh.error !== undefined) {
      t.skip('zsh не установлен');
      return;
    }
    assert.equal(zsh.status, 0, zsh.stderr);
  });

  it('burnex completion печатает сценарий, а без оболочки отказывает подсказкой', async () => {
    const project = makeProject({});
    const bash = await cli(project, ['completion', 'bash']);
    assert.equal(bash.code, ExitCode.ok);
    assert.equal(bash.stdout, bashCompletion(specs).replace(/\n$/, ''));

    const none = await cli(project, ['completion']);
    assert.equal(none.code, ExitCode.configError);
    assert.match(none.stderr, /Не указана оболочка: burnex completion bash\|zsh/);
    const fish = await cli(project, ['completion', 'fish']);
    assert.match(fish.stderr, /Неизвестная оболочка: fish/);
  });
});

describe('cli-startup: процесс не печатает предупреждений Node', () => {
  const bin = fileURLToPath(new URL('../src/bin.js', import.meta.url));

  function burnex(project: Project, argv: readonly string[]): { status: number | null; stdout: string; stderr: string } {
    const result = spawnSync(process.execPath, [bin, ...argv], {
      cwd: project.root,
      encoding: 'utf8',
      env: { ...process.env, HOME: project.home, NODE_OPTIONS: '' },
    });
    return { status: result.status, stdout: result.stdout, stderr: result.stderr };
  }

  it('ни команда без хранилища расхода, ни прогон, который в него пишет, не печатают ExperimentalWarning', () => {
    const project = makeProject({ 'burnex.yml': OK_PIPELINE });

    const version = burnex(project, ['--version']);
    assert.equal(version.status, 0);
    assert.equal(version.stderr, '');

    // Прогон открывает хранилище расхода (`node:sqlite`) — ровно там, где
    // предупреждение печаталось бы при ленивой загрузке без подавления.
    const run = burnex(project, ['run', '--quiet']);
    assert.equal(run.status, 0, run.stderr);
    assert.equal(run.stderr, '');
    assert.ok(existsSync(join(project.home, '.burnex', 'runs', 'usage.sqlite')), 'прогон обязан был открыть хранилище');

    // Вывод в конвейер — без цвета: stdout здесь не терминал.
    assert.doesNotMatch(run.stdout, new RegExp(ESC));
  });

  it('закрытый читателем конвейер не роняет команду трассировкой EPIPE', async () => {
    const project = makeProject({});
    // Читающий конец закрыт раньше, чем процесс успевает что-либо напечатать:
    // первая же запись в stdout получает EPIPE.
    const child = spawn(process.execPath, [bin, 'help', '--all'], {
      cwd: project.root,
      env: { ...process.env, HOME: project.home, NODE_OPTIONS: '' },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    child.stdout.destroy();
    let stderr = '';
    child.stderr.setEncoding('utf8');
    child.stderr.on('data', (chunk: string) => (stderr += chunk));
    const status = await new Promise<number | null>((resolvePromise) => child.on('close', resolvePromise));
    assert.equal(stderr, '');
    assert.equal(status, 0);
  });

  it('справка отдельным процессом: обзор в stdout, stderr пуст, код 0', () => {
    const project = makeProject({});
    const help = burnex(project, ['help']);
    assert.equal(help.status, 0);
    assert.equal(help.stderr, '');
    assert.match(help.stdout, /^burnex — движок пайплайнов/);
  });
});
