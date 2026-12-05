import assert from 'node:assert/strict';
import { chmodSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import type { CliIo } from '../src/kernel/cli/args.js';
import { palette } from '../src/kernel/cli/color.js';
import { BurnexError, ExitCode, type ExitCodeValue } from '../src/kernel/errors.js';
import {
  collectDoctorReport,
  nodeSatisfies,
  renderDoctorReport,
  runDoctorCommand,
  type DoctorCheck,
  type DoctorEnv,
  type DoctorHost,
  type DoctorReport,
} from '../src/parts/cli/commands/doctor.js';
import { run as runCli } from '../src/parts/cli/main.js';
import { makeProject, withHome, type Project } from './helpers.js';

/**
 * `burnex doctor`: диагностика окружения. Всё, что команда берёт у системы
 * (версия Node, `PATH`, пробы `--version`, живость демона), внедряется
 * `DoctorHost` — тест не зависит от того, какие агентские CLI стоят на машине,
 * и не запускает ни одного из них.
 */

interface HostOptions {
  readonly nodeVersion?: string;
  /** Команда → строка её `--version`; `null` — команда найдена, но проба не ответила. */
  readonly commands?: Readonly<Record<string, string | null>>;
  readonly alive?: boolean;
  readonly daemon?: { readonly version?: string; readonly root?: string };
}

const ENGINE_ROOT = '/opt/burnex';

function host(project: Project, options: HostOptions = {}): DoctorHost & { readonly probed: string[] } {
  const commands = options.commands ?? { git: 'git version 2.50.1', claude: '2.1.0 (Claude Code)' };
  const probed: string[] = [];
  return {
    probed,
    nodeVersion: options.nodeVersion ?? '22.14.0',
    nodeRange: '^22.13.0 || >=23.4.0',
    version: { version: '1.0.0', root: ENGINE_ROOT },
    home: project.home,
    pathEnv: '/fake/bin',
    findCommand: (command) => (Object.hasOwn(commands, command) ? `/fake/bin/${command}` : undefined),
    commandVersion: (path) => {
      probed.push(path);
      return commands[path.slice('/fake/bin/'.length)] ?? undefined;
    },
    isAlive: () => options.alive ?? false,
    daemonBuild: () => Promise.resolve(options.daemon),
  };
}

function env(project: Project, extra: Partial<DoctorEnv> = {}): DoctorEnv {
  return { cwd: project.root, config: project.config, backends: ['claude'], ...extra };
}

function check(report: DoctorReport, id: string): DoctorCheck {
  const found = report.checks.find((item) => item.id === id);
  assert.ok(found !== undefined, `в отчёте нет проверки ${id}: ${report.checks.map((item) => item.id).join(', ')}`);
  return found;
}

function io(): { io: CliIo; out: string[]; err: string[] } {
  const out: string[] = [];
  const err: string[] = [];
  return { io: { out: (line) => out.push(line), err: (line) => err.push(line), cwd: '.' }, out, err };
}

describe('cli-doctor: диагностика окружения', () => {
  it('nodeSatisfies разбирает диапазон engines: ^X.Y.Z, >=X.Y.Z и их альтернативы', () => {
    const range = '^22.13.0 || >=23.4.0';
    assert.equal(nodeSatisfies('22.13.0', range), true);
    assert.equal(nodeSatisfies('v22.20.1', range), true);
    assert.equal(nodeSatisfies('22.12.9', range), false);
    assert.equal(nodeSatisfies('23.3.0', range), false, 'между ветками диапазона');
    assert.equal(nodeSatisfies('23.4.0', range), true);
    assert.equal(nodeSatisfies('25.2.1', range), true);
    assert.equal(nodeSatisfies('20.11.0', range), false);
    assert.equal(nodeSatisfies('22.14.0', '~22.13'), undefined, 'незнакомая форма — «сверить не удалось», не отказ');
    assert.equal(nodeSatisfies('не версия', range), undefined);
  });

  it('исправное окружение: все обязательные проверки зелёные, код 0', async () => {
    const project = makeProject({ 'burnex.yml': 'version: 1\n' });
    const fake = host(project);
    const { io: cli, out } = io();

    const code = await runDoctorCommand({ command: 'doctor', positional: [], flags: {} }, cli, env(project), fake);

    assert.equal(code, ExitCode.ok);
    const text = out.join('\n');
    assert.match(text, /^Движок:\n {2}✓ burnex 1\.0\.0\n {2}✓ Node\.js 22\.14\.0 \(нужен \^22\.13\.0 \|\| >=23\.4\.0\)\n {2}✓ git version 2\.50\.1 \(\/fake\/bin\/git\)/);
    assert.match(text, /\nКонфигурация и проект:\n/);
    assert.match(text, /\n {2}✓ каталог прогонов: .+\n/);
    assert.match(text, /\n {2}✓ пайплайн по умолчанию: .+burnex\.yml\n/);
    assert.match(text, /\nАгенты:\n {2}✓ claude — 2\.1\.0 \(Claude Code\) \(\/fake\/bin\/claude\)\n/);
    assert.match(text, /\n {2}· codex — не установлен \(команда codex\)\n/);
    assert.match(text, /\nВитрина:\n {2}· демон витрины не запущен\n {6}Поднять: burnex up\n/);
    assert.equal(out.at(-1), 'итог: всё в порядке');
    assert.doesNotMatch(text, /\u001b/, 'без признака цвета отчёт — простой текст');
  });

  it('агентов проверяет только пробой --version: ни одной другой команды не запускает', async () => {
    const project = makeProject();
    const fake = host(project, { commands: { git: 'git version 2', claude: '2.1.0', codex: 'codex-cli 0.9' } });

    await collectDoctorReport(env(project), fake);

    assert.deepEqual(fake.probed.sort(), ['/fake/bin/claude', '/fake/bin/codex', '/fake/bin/git']);
  });

  it('неподходящий Node — обязательное условие: отказ и код 2', async () => {
    const project = makeProject();
    const { io: cli, out } = io();

    const code = await runDoctorCommand(
      { command: 'doctor', positional: [], flags: {} },
      cli,
      env(project),
      host(project, { nodeVersion: '20.11.0' }),
    );

    assert.equal(code, ExitCode.configError);
    const text = out.join('\n');
    assert.match(text, / {2}✗ Node\.js 20\.11\.0 не подходит: нужен \^22\.13\.0 \|\| >=23\.4\.0\n {6}Обновите Node\.js/);
    assert.equal(out.at(-1), 'итог: ошибок 1, предупреждений 0');
  });

  it('подключённый агент без команды в PATH — предупреждение, а не отказ', async () => {
    const project = makeProject();

    const report = await collectDoctorReport(env(project), host(project, { commands: { git: 'git version 2' } }));

    const claude = check(report, 'agent.claude');
    assert.equal(claude.status, 'warn');
    assert.equal(claude.text, 'claude — команда claude не найдена в PATH');
    assert.match(claude.hint ?? '', /backends\.claude\.command/);
    assert.equal(report.ok, true, 'пайплайны без агентских шагов работают и без CLI агента');
    assert.equal(report.warnings, 1);
  });

  it('установленный, но не подключённый бэкенд поставки: подсказка со строкой plugins', async () => {
    const project = makeProject();
    const fake = host(project, { commands: { git: 'git version 2', claude: '2.1.0', codex: 'codex-cli 0.9.1' } });

    const report = await collectDoctorReport(env(project), fake);

    const codex = check(report, 'agent.codex');
    assert.equal(codex.status, 'info');
    assert.equal(codex.text, 'codex — codex-cli 0.9.1 (/fake/bin/codex), не подключён');
    assert.equal(codex.hint, 'Подключить: строка «plugins: [burnex/backends/codex]» в .burnex/config.yml');
    assert.equal(report.warnings, 0);
  });

  it('найденная команда, не ответившая на --version, — предупреждение', async () => {
    const project = makeProject();

    const report = await collectDoctorReport(env(project), host(project, { commands: { git: 'git version 2', claude: null } }));

    const claude = check(report, 'agent.claude');
    assert.equal(claude.status, 'warn');
    assert.equal(claude.text, 'claude — версия не определена (/fake/bin/claude)');
  });

  it('нет git — предупреждение с перечнем того, что без него не работает', async () => {
    const project = makeProject();

    const report = await collectDoctorReport(env(project), host(project, { commands: { claude: '2.1.0' } }));

    const git = check(report, 'engine.git');
    assert.equal(git.status, 'warn');
    assert.match(git.hint ?? '', /worktree/);
    assert.equal(report.ok, true);
  });

  it('неразрешившаяся конфигурация: отказ с местом и подсказкой, остальные проверки выполнены', async () => {
    const project = makeProject();
    const failure = new BurnexError('Неизвестный ключ конфигурации', {
      file: join(project.root, '.burnex', 'config.yml'),
      at: 'runz',
      hint: 'Возможно, runs',
    });

    const report = await collectDoctorReport({ cwd: project.root, configError: failure }, host(project));

    const config = check(report, 'config');
    assert.equal(config.status, 'fail');
    assert.match(config.text, /^конфигурация не разрешается: Неизвестный ключ конфигурации \(.+config\.yml: runz\)$/);
    assert.equal(config.hint, 'Возможно, runs');
    assert.equal(report.ok, false);
    assert.equal(check(report, 'engine.node').status, 'ok');
    assert.equal(check(report, 'agent.claude').status, 'ok', 'агенты проверены и без конфигурации — командой умолчания');
    assert.equal(check(report, 'runs.root').status, 'ok');
  });

  it('каталог прогонов без права записи — отказ', async (t) => {
    if (process.getuid?.() === 0) {
      t.skip('суперпользователю запись разрешена всюду');
      return;
    }
    const project = makeProject();
    const locked = join(project.home, 'locked');
    mkdirSync(locked);
    chmodSync(locked, 0o555);
    t.after(() => chmodSync(locked, 0o755));
    const config = { ...project.config, runs: { ...project.config.runs, root: join(locked, 'runs') } };

    const report = await collectDoctorReport(env(project, { config }), host(project));

    const runs = check(report, 'runs.root');
    assert.equal(runs.status, 'fail');
    assert.match(runs.text, /^каталог прогонов недоступен для записи: /);
    assert.match(runs.hint ?? '', /runs\.root/);
    assert.equal(report.ok, false);
  });

  it('демон: осиротевшая запись — «не запущен», живой — адрес и сборка, чужая сборка — предупреждение', async () => {
    const project = makeProject();
    writeFileSync(join(project.home, '.burnex', 'ui.pid'), JSON.stringify({ pid: 4242, port: 7700, started_at: '2026-08-01T00:00:00Z' }));

    const dead = await collectDoctorReport(env(project), host(project, { alive: false }));
    assert.equal(check(dead, 'daemon').text, 'демон витрины не запущен');

    const same = await collectDoctorReport(env(project), host(project, { alive: true, daemon: { version: '1.0.0', root: ENGINE_ROOT } }));
    assert.deepEqual(check(same, 'daemon'), {
      id: 'daemon',
      section: 'daemon',
      status: 'ok',
      text: `демон витрины запущен: http://127.0.0.1:7700, процесс 4242, сборка 1.0.0 из ${ENGINE_ROOT}`,
    });

    const other = await collectDoctorReport(env(project), host(project, { alive: true, daemon: { version: '0.9.0', root: '/old/burnex' } }));
    assert.equal(check(other, 'daemon').status, 'warn');
    assert.match(check(other, 'daemon').text, /другой сборкой: сборка 0\.9\.0 из \/old\/burnex$/);
    assert.match(check(other, 'daemon').hint ?? '', /burnex down && burnex up/);

    const silent = await collectDoctorReport(env(project), host(project, { alive: true }));
    assert.equal(check(silent, 'daemon').status, 'warn');
    assert.match(check(silent, 'daemon').text, /не отвечает$/);
  });

  it('--json печатает отчёт объектом: ok, счётчики и проверки с устойчивыми идентификаторами', async () => {
    const project = makeProject();
    const { io: cli, out } = io();

    const code = await runDoctorCommand(
      { command: 'doctor', positional: [], flags: { json: true } },
      cli,
      env(project),
      host(project, { nodeVersion: '20.0.0' }),
    );

    assert.equal(code, ExitCode.configError);
    const report = JSON.parse(out.join('\n')) as DoctorReport;
    assert.deepEqual(Object.keys(report), ['ok', 'failed', 'warnings', 'checks']);
    assert.equal(report.ok, false);
    assert.equal(report.failed, 1);
    assert.deepEqual(
      report.checks.map((item) => item.id),
      [
        'engine.version', 'engine.node', 'engine.git', 'config.home', 'config.project', 'runs.root', 'project.pipeline',
        'agent.claude', 'agent.codex', 'agent.cursor-agent', 'agent.copilot', 'agent.antigravity', 'daemon',
      ],
    );
    assert.ok(report.checks.every((item) => ['ok', 'warn', 'fail', 'info'].includes(item.status)));
  });

  it('цветной отчёт красит только отметки и подсказки; текст проверок прежний', () => {
    const report: DoctorReport = {
      ok: false,
      failed: 1,
      warnings: 0,
      checks: [{ id: 'engine.node', section: 'engine', status: 'fail', text: 'Node.js плох', hint: 'обновите' }],
    };
    const plain = renderDoctorReport(report);
    assert.deepEqual(plain, ['Движок:', '  ✗ Node.js плох', '      обновите', '', 'итог: ошибок 1, предупреждений 0']);

    const painted = renderDoctorReport(report, palette(true));
    assert.equal(painted[1], '  \u001b[31m✗\u001b[39m Node.js плох');
    assert.deepEqual(
      painted.map((line) => line.replaceAll(/\u001b\[\d+m/g, '')),
      plain,
    );
  });
});

describe('cli-doctor: команда в диспетчере', () => {
  async function cli(project: Project, argv: readonly string[]): Promise<{ code: ExitCodeValue; stdout: string; stderr: string }> {
    const stdout: string[] = [];
    const stderr: string[] = [];
    const code = await withHome(project.home, () =>
      runCli(argv, { out: (line) => stdout.push(line), err: (line) => stderr.push(line), cwd: project.root }),
    );
    return { code, stdout: stdout.join('\n'), stderr: stderr.join('\n') };
  }

  it('burnex doctor печатает отчёт настоящего окружения и не трогает каталог прогонов', async () => {
    const project = makeProject();

    const outcome = await cli(project, ['doctor', '--json']);

    const report = JSON.parse(outcome.stdout) as DoctorReport;
    assert.equal(outcome.code, report.ok ? ExitCode.ok : ExitCode.configError);
    assert.equal(check(report, 'engine.node').status, 'ok', 'тесты гоняются на поддерживаемом Node');
    assert.match(check(report, 'runs.root').text, /будет создан первым прогоном$/);
    assert.equal(check(report, 'daemon').text, 'демон витрины не запущен');
    assert.equal(check(report, 'project.pipeline').hint, 'Создать заготовку: burnex init');
  });

  it('при сломанной конфигурации doctor не падает отказом диспетчера, а называет её в отчёте', async () => {
    const project = makeProject({ '.burnex/config.yml': 'нет_такого_ключа: 1\n' });

    const outcome = await cli(project, ['doctor']);

    assert.equal(outcome.code, ExitCode.configError);
    assert.equal(outcome.stderr, '');
    assert.match(outcome.stdout, / {2}✗ конфигурация не разрешается: /);
    assert.match(outcome.stdout, /^Движок:/);
    assert.match(outcome.stdout, /итог: ошибок 1, предупреждений \d+$/);
  });
});
