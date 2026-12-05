import { spawnSync } from 'node:child_process';
import { accessSync, constants, existsSync, readFileSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { delimiter, dirname, isAbsolute, join, resolve } from 'node:path';

import type { BurnexError } from '../../../kernel/errors.js';
import { ExitCode, type ExitCodeValue } from '../../../kernel/errors.js';
import { cabinetDir, defaultPipelineFile, homeRoot } from '../../../kernel/dirs.js';
import { isProcessAlive } from '../../../kernel/process.js';
import type { RowOutcome } from '../../../kernel/load.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { palette, type Palette } from '../../../kernel/cli/color.js';
import type { CliIo, ParsedArgs } from '../../../kernel/cli/args.js';
import { BUNDLED_BACKENDS } from '../../backends/bundled.js';
import { BUILTIN_CONFIG } from '../../pipeline/config/defaults.js';
import { globalConfigPath, type Config } from '../../pipeline/config/resolve.js';
import type { PipelineCommandEnv } from '../../pipeline/contract.js';
import { enginePackageRoot } from '../../pipeline/document/packagePaths.js';
import { daemonPaths, readRecord } from '../../ui/daemon/daemon.js';
import { formatVersion, readVersionInfo, type VersionInfo } from '../version.js';

/**
 * `burnex doctor` — диагностика окружения одним экраном: чем исполняется
 * движок, разбирается ли конфигурация, какие агентские CLI стоят, жив ли
 * демон витрины, куда пишутся прогоны.
 *
 * Команда ничего не запускает у агентов: единственная проба — `<команда>
 * --version`, она не открывает сессии и не тратит токенов. Имя команды
 * бэкенда берётся оттуда же, откуда его берёт адаптер, — из действующей
 * конфигурации (`backends.<имя>.command`), а у неподключённого бэкенда
 * поставки — из умолчаний его плагина.
 */

export type CheckStatus = 'ok' | 'warn' | 'fail' | 'info';

export interface DoctorCheck {
  /** Устойчивый идентификатор проверки — ключ для сценариев, читающих `--json`. */
  readonly id: string;
  readonly section: 'engine' | 'config' | 'agents' | 'daemon';
  readonly status: CheckStatus;
  readonly text: string;
  readonly hint?: string;
}

export interface DoctorReport {
  /** Ложно, если не выполнено хотя бы одно обязательное условие (`fail`). */
  readonly ok: boolean;
  readonly failed: number;
  readonly warnings: number;
  readonly checks: readonly DoctorCheck[];
}

/** Сведения демона о себе — в объёме, нужном диагностике (`GET /api/system`). */
export interface DaemonBuild {
  readonly version?: string;
  readonly root?: string;
}

/** Всё, что диагностика берёт у системы, внедряется: тест не зависит от того, что стоит на машине. */
export interface DoctorHost {
  readonly nodeVersion: string;
  /** Диапазон `engines.node` из `package.json` движка. */
  readonly nodeRange: string | undefined;
  readonly version: VersionInfo;
  readonly home: string;
  readonly pathEnv: string | undefined;
  /** Полный путь команды, как её найдёт `spawn`; `undefined` — не найдена. */
  readonly findCommand: (command: string, pathEnv: string | undefined) => string | undefined;
  /** Первая строка `<команда> --version`; `undefined` — проба не удалась. */
  readonly commandVersion: (path: string) => string | undefined;
  readonly isAlive: (pid: number) => boolean;
  readonly daemonBuild: (port: number) => Promise<DaemonBuild | undefined>;
}

export interface DoctorEnv {
  readonly cwd: string;
  /** Действующая конфигурация; нет — когда она не разрешилась (`configError`). */
  readonly config?: Config;
  /** Имена бэкендов действующего состава. */
  readonly backends?: readonly string[];
  readonly pluginOutcomes?: readonly RowOutcome[];
  readonly configError?: BurnexError;
}

const PROBE_TIMEOUT_MS = 5000;
const DAEMON_TIMEOUT_MS = 1500;

function findExecutable(command: string, pathEnv: string | undefined): string | undefined {
  const isExecutable = (file: string): boolean => {
    try {
      if (!statSync(file).isFile()) return false;
      accessSync(file, constants.X_OK);
      return true;
    } catch {
      return false;
    }
  };
  // Путь со `/` `spawn` берёт как есть, без обхода `PATH`.
  if (command.includes('/')) return isExecutable(resolve(command)) ? resolve(command) : undefined;
  for (const dir of (pathEnv ?? '').split(delimiter)) {
    if (dir === '' || !isAbsolute(dir)) continue;
    const candidate = join(dir, command);
    if (isExecutable(candidate)) return candidate;
  }
  return undefined;
}

function commandVersion(path: string): string | undefined {
  const result = spawnSync(path, ['--version'], {
    encoding: 'utf8',
    timeout: PROBE_TIMEOUT_MS,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  if (result.status !== 0) return undefined;
  const line = `${result.stdout}\n${result.stderr}`.split('\n').find((text) => text.trim() !== '');
  return line?.trim();
}

async function daemonBuild(port: number): Promise<DaemonBuild | undefined> {
  try {
    const response = await fetch(`http://127.0.0.1:${port}/api/system`, { signal: AbortSignal.timeout(DAEMON_TIMEOUT_MS) });
    if (!response.ok) return undefined;
    const body = (await response.json()) as { engine?: { version?: unknown; root?: unknown } };
    return {
      ...(typeof body.engine?.version === 'string' ? { version: body.engine.version } : {}),
      ...(typeof body.engine?.root === 'string' ? { root: body.engine.root } : {}),
    };
  } catch {
    return undefined;
  }
}

function readNodeRange(engineRoot: string): string | undefined {
  try {
    const engines = (JSON.parse(readFileSync(join(engineRoot, 'package.json'), 'utf8')) as { engines?: { node?: unknown } })
      .engines;
    return typeof engines?.node === 'string' ? engines.node : undefined;
  } catch {
    return undefined;
  }
}

export function systemDoctorHost(): DoctorHost {
  return {
    nodeVersion: process.versions.node,
    nodeRange: readNodeRange(enginePackageRoot()),
    version: readVersionInfo(),
    home: homedir(),
    pathEnv: process.env.PATH,
    findCommand: findExecutable,
    commandVersion,
    isAlive: isProcessAlive,
    daemonBuild,
  };
}

function parseVersion(text: string): [number, number, number] | undefined {
  const match = /^v?(\d+)(?:\.(\d+))?(?:\.(\d+))?/.exec(text.trim());
  if (match === null) return undefined;
  return [Number(match[1]), Number(match[2] ?? 0), Number(match[3] ?? 0)];
}

function compareVersions(a: readonly number[], b: readonly number[]): number {
  for (let index = 0; index < 3; index += 1) {
    const diff = (a[index] ?? 0) - (b[index] ?? 0);
    if (diff !== 0) return diff;
  }
  return 0;
}

/**
 * Подходит ли версия Node под диапазон `engines.node`. Разбираются формы,
 * которыми диапазон пишется в `package.json` движка: альтернативы через `||`,
 * каждая — `^X.Y.Z` либо `>=X.Y.Z`. Незнакомая форма даёт `undefined` —
 * «сверить не удалось», а не ложный отказ.
 */
export function nodeSatisfies(version: string, range: string): boolean | undefined {
  const actual = parseVersion(version);
  if (actual === undefined) return undefined;
  let known = true;
  const matched = range.split('||').some((part) => {
    const text = part.trim();
    const floor = parseVersion(text.replace(/^(\^|>=)\s*/, ''));
    if (floor === undefined || !/^(\^|>=)/.test(text)) {
      known = false;
      return false;
    }
    if (compareVersions(actual, floor) < 0) return false;
    return text.startsWith('^') ? actual[0] === floor[0] : true;
  });
  return matched ? true : known ? false : undefined;
}

/** Ближайший существующий предок каталога: туда ляжет `mkdir -p` при первом прогоне. */
function nearestExisting(dir: string): string {
  let current = dir;
  while (!existsSync(current)) {
    const parent = dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return current;
}

function isWritable(dir: string): boolean {
  try {
    accessSync(dir, constants.W_OK);
    return true;
  } catch {
    return false;
  }
}

interface AgentCandidate {
  readonly backend: string;
  readonly command: string;
  readonly connected: boolean;
  /** Строка `plugins:`, которой подключается бэкенд поставки. */
  readonly specifier?: string;
}

/** Агенты, о которых говорит диагностика: бэкенды действующего состава и бэкенды поставки. */
function agentCandidates(env: DoctorEnv): AgentCandidate[] {
  const candidates = new Map<string, AgentCandidate>();
  const configured = env.config?.backends ?? {};
  const connected = new Set(env.backends ?? Object.keys(configured));

  // Конфигурация не разрешилась — встроенный `claude` всё равно называется, с
  // командой умолчания: что стоит на машине, от разбора YAML не зависит.
  const builtin = BUILTIN_CONFIG.backends as Readonly<Record<string, { readonly command: string }>>;
  for (const [backend, defaults] of Object.entries(builtin)) {
    candidates.set(backend, {
      backend,
      command: configured[backend]?.command ?? defaults.command,
      connected: env.config === undefined ? true : connected.has(backend) && configured[backend]?.enabled !== false,
    });
  }
  for (const entry of BUNDLED_BACKENDS) {
    for (const [backend, contribution] of Object.entries(entry.plugin.backends ?? {})) {
      const fallback = (contribution.defaults as { readonly command?: unknown } | undefined)?.command;
      candidates.set(backend, {
        backend,
        command: configured[backend]?.command ?? (typeof fallback === 'string' ? fallback : backend),
        connected: connected.has(backend) && configured[backend]?.enabled !== false,
        specifier: entry.specifier,
      });
    }
  }
  // Бэкенд стороннего плагина: известен только действующей конфигурации.
  for (const [backend, config] of Object.entries(configured)) {
    if (candidates.has(backend)) continue;
    candidates.set(backend, { backend, command: config.command, connected: connected.has(backend) && config.enabled });
  }
  return [...candidates.values()];
}

function agentCheck(candidate: AgentCandidate, host: DoctorHost): DoctorCheck {
  const id = `agent.${candidate.backend}`;
  const path = host.findCommand(candidate.command, host.pathEnv);
  if (path === undefined) {
    return candidate.connected
      ? {
          id,
          section: 'agents',
          status: 'warn',
          text: `${candidate.backend} — команда ${candidate.command} не найдена в PATH`,
          hint: `Шаги с агентом ${candidate.backend} не запустятся: установите его CLI либо назовите путь в backends.${candidate.backend}.command`,
        }
      : { id, section: 'agents', status: 'info', text: `${candidate.backend} — не установлен (команда ${candidate.command})` };
  }

  const version = host.commandVersion(path);
  const described = `${candidate.backend} — ${version ?? 'версия не определена'} (${path})`;
  if (!candidate.connected) {
    return {
      id,
      section: 'agents',
      status: 'info',
      text: `${described}, не подключён`,
      ...(candidate.specifier === undefined
        ? {}
        : { hint: `Подключить: строка «plugins: [${candidate.specifier}]» в .burnex/config.yml` }),
    };
  }
  return version === undefined
    ? {
        id,
        section: 'agents',
        status: 'warn',
        text: described,
        hint: `Команда ${candidate.command} --version не ответила: проверьте установку CLI`,
      }
    : { id, section: 'agents', status: 'ok', text: described };
}

async function daemonCheck(env: DoctorEnv, host: DoctorHost): Promise<DoctorCheck> {
  // `readRecord`, а не `runningDaemon`: та стирает осиротевшую запись, а
  // диагностика ничего на диске не меняет.
  const record = readRecord(daemonPaths(host.home));
  if (record === undefined || !host.isAlive(record.pid)) {
    return { id: 'daemon', section: 'daemon', status: 'info', text: 'демон витрины не запущен', hint: 'Поднять: burnex up' };
  }
  const where = `http://127.0.0.1:${record.port}, процесс ${record.pid}`;
  const build = await host.daemonBuild(record.port);
  if (build === undefined) {
    return {
      id: 'daemon',
      section: 'daemon',
      status: 'warn',
      text: `демон витрины запущен (${where}), но не отвечает`,
      hint: 'Перезапустить: burnex down && burnex up',
    };
  }
  const serving = `сборка ${build.version ?? '?'}${build.root === undefined ? '' : ` из ${build.root}`}`;
  if (build.root !== undefined && resolve(build.root) !== resolve(host.version.root)) {
    return {
      id: 'daemon',
      section: 'daemon',
      status: 'warn',
      text: `демон витрины запущен (${where}) другой сборкой: ${serving}`,
      hint: `Эта команда исполняется из ${host.version.root}. Перезапустить демон: burnex down && burnex up`,
    };
  }
  return { id: 'daemon', section: 'daemon', status: 'ok', text: `демон витрины запущен: ${where}, ${serving}` };
}

function engineChecks(host: DoctorHost): DoctorCheck[] {
  const checks: DoctorCheck[] = [{ id: 'engine.version', section: 'engine', status: 'ok', text: formatVersion(host.version) }];

  const satisfied = host.nodeRange === undefined ? undefined : nodeSatisfies(host.nodeVersion, host.nodeRange);
  checks.push(
    satisfied === false
      ? {
          id: 'engine.node',
          section: 'engine',
          status: 'fail',
          text: `Node.js ${host.nodeVersion} не подходит: нужен ${host.nodeRange}`,
          hint: 'Обновите Node.js: https://nodejs.org',
        }
      : {
          id: 'engine.node',
          section: 'engine',
          status: 'ok',
          text: `Node.js ${host.nodeVersion}${host.nodeRange === undefined ? '' : ` (нужен ${host.nodeRange})`}`,
        },
  );

  const git = host.findCommand('git', host.pathEnv);
  const gitVersion = git === undefined ? undefined : host.commandVersion(git);
  checks.push(
    git === undefined
      ? {
          id: 'engine.git',
          section: 'engine',
          status: 'warn',
          text: 'git не найден в PATH',
          hint: 'Без git не работают изолированные рабочие деревья (workspace: worktree), предикат changed_only и burnex update',
        }
      : { id: 'engine.git', section: 'engine', status: 'ok', text: `${gitVersion ?? 'git'} (${git})` },
  );
  return checks;
}

function configChecks(env: DoctorEnv, host: DoctorHost): DoctorCheck[] {
  const checks: DoctorCheck[] = [];
  const homePath = globalConfigPath({ home: host.home });
  const projectPath = join(cabinetDir(env.cwd), 'config.yml');

  if (env.configError !== undefined) {
    const location = env.configError.location();
    checks.push({
      id: 'config',
      section: 'config',
      status: 'fail',
      text: `конфигурация не разрешается: ${env.configError.message}${location === undefined ? '' : ` (${location})`}`,
      ...(env.configError.hint === undefined ? {} : { hint: env.configError.hint }),
    });
  } else {
    const describe = (path: string): string => (existsSync(path) ? path : `${path} — файла нет, действуют умолчания`);
    checks.push({ id: 'config.home', section: 'config', status: 'ok', text: `конфигурация home: ${describe(homePath)}` });
    checks.push({ id: 'config.project', section: 'config', status: 'ok', text: `конфигурация проекта: ${describe(projectPath)}` });
  }

  for (const outcome of env.pluginOutcomes ?? []) {
    if (outcome.status !== 'failed') continue;
    checks.push({
      id: `plugin.${outcome.row.id}`,
      section: 'config',
      status: 'fail',
      text: `строка состава ${outcome.row.id} не загрузилась: ${outcome.error?.message ?? 'неизвестная причина'}`,
      hint: 'Состав целиком покажет burnex plugins',
    });
  }

  const runsRoot = env.config?.runs.root ?? join(homeRoot(host.home), 'runs');
  const anchor = nearestExisting(runsRoot);
  checks.push(
    isWritable(anchor)
      ? {
          id: 'runs.root',
          section: 'config',
          status: 'ok',
          text: `каталог прогонов: ${runsRoot}${anchor === runsRoot ? '' : ' — будет создан первым прогоном'}`,
        }
      : {
          id: 'runs.root',
          section: 'config',
          status: 'fail',
          text: `каталог прогонов недоступен для записи: ${runsRoot}`,
          hint: `Нет права записи в ${anchor}: исправьте права либо назовите другой каталог в runs.root конфигурации home`,
        },
  );

  const pipeline = defaultPipelineFile(env.cwd);
  checks.push(
    existsSync(pipeline)
      ? { id: 'project.pipeline', section: 'config', status: 'ok', text: `пайплайн по умолчанию: ${pipeline}` }
      : {
          id: 'project.pipeline',
          section: 'config',
          status: 'info',
          text: `в каталоге ${env.cwd} нет burnex.yml`,
          hint: 'Создать заготовку: burnex init',
        },
  );
  return checks;
}

export async function collectDoctorReport(env: DoctorEnv, host: DoctorHost = systemDoctorHost()): Promise<DoctorReport> {
  const checks: DoctorCheck[] = [
    ...engineChecks(host),
    ...configChecks(env, host),
    ...agentCandidates(env).map((candidate) => agentCheck(candidate, host)),
    await daemonCheck(env, host),
  ];
  const failed = checks.filter((check) => check.status === 'fail').length;
  const warnings = checks.filter((check) => check.status === 'warn').length;
  return { ok: failed === 0, failed, warnings, checks };
}

const SECTION_TITLES: readonly (readonly [DoctorCheck['section'], string])[] = [
  ['engine', 'Движок'],
  ['config', 'Конфигурация и проект'],
  ['agents', 'Агенты'],
  ['daemon', 'Витрина'],
];

function mark(status: CheckStatus, colors: Palette): string {
  switch (status) {
    case 'ok':
      return colors.green('✓');
    case 'fail':
      return colors.red('✗');
    case 'warn':
      return colors.yellow('!');
    case 'info':
      return colors.dim('·');
  }
}

export function renderDoctorReport(report: DoctorReport, colors: Palette = palette(false)): string[] {
  const lines: string[] = [];
  for (const [section, title] of SECTION_TITLES) {
    const checks = report.checks.filter((check) => check.section === section);
    if (checks.length === 0) continue;
    if (lines.length > 0) lines.push('');
    lines.push(`${title}:`);
    for (const check of checks) {
      lines.push(`  ${mark(check.status, colors)} ${check.text}`);
      if (check.hint !== undefined) lines.push(`      ${colors.dim(check.hint)}`);
    }
  }
  lines.push('');
  lines.push(
    report.failed === 0 && report.warnings === 0
      ? `итог: ${colors.green('всё в порядке')}`
      : `итог: ошибок ${report.failed}, предупреждений ${report.warnings}`,
  );
  return lines;
}

export async function runDoctorCommand(
  args: ParsedArgs,
  io: CliIo,
  env: DoctorEnv,
  host: DoctorHost = systemDoctorHost(),
): Promise<ExitCodeValue> {
  const report = await collectDoctorReport(env, host);
  if (args.flags.json === true) {
    io.out(JSON.stringify(report, null, 2));
  } else {
    for (const line of renderDoctorReport(report, palette(io.color?.out))) io.out(line);
  }
  return report.ok ? ExitCode.ok : ExitCode.configError;
}

/**
 * Ядерная команда без `inject`: обязана работать и тогда, когда строка
 * `pipeline` снята патчем. При отказе загрузки состава точка входа зовёт
 * `runDoctorCommand` сама — с отказом вместо конфигурации (`main.ts`).
 */
export const row = commandRow<PipelineCommandEnv>({
  name: 'doctor',
  spec: {
    description:
      'проверить окружение: версия Node, git, конфигурация, агентские CLI в PATH, демон витрины, каталог прогонов — без запуска агентов',
    summary: 'проверить окружение: Node, git, конфигурация, агентские CLI, демон',
    group: 'project',
    order: 1,
    flags: {
      json: { kind: 'boolean', description: 'печатать отчёт машинным JSON' },
    },
    examples: ['burnex doctor', 'burnex doctor --json'],
  },
  run: (args, io, env) =>
    runDoctorCommand(args, io, {
      cwd: env.cwd,
      config: env.config,
      backends: [...env.registry.backends.keys()],
      ...(env.pluginOutcomes === undefined ? {} : { pluginOutcomes: env.pluginOutcomes }),
    }),
});
