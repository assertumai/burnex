import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, realpathSync } from 'node:fs';
import { basename, join } from 'node:path';
import { parse as parseYaml } from 'yaml';

import { cabinetDir } from '../../kernel/dirs.js';
import { readPackageManifest } from './manifest.js';

/**
 * Состав пакетов по состоянию ядра на Rust: какие пакеты пользователь
 * отключил, на какие дал согласие и чего кому не хватает. Правило то же, что в
 * `rust/crates/burnex-kernel/src/registry.rs`; общие примеры обеих сторон —
 * `rust/vectors/packages-composition.json`.
 *
 * Состояние лежит в `<дом>/kernel/packages.json` и появляется, когда человек
 * впервые что-то включил или отключил через ядро. Без него действуют
 * умолчания: пакет с кодом WASM и чужой пакет с кодом вне песочницы выключены,
 * остальные работают.
 */

/** Версия контракта ядра: `KERNEL_CONTRACT` в `burnex-kernel`. */
const KERNEL_CONTRACT = '0.2.0';

/** Встроенные пакеты поставки: `rust/crates/burnex-manifest/shipped.json` (сверяет `test/packages-composition.test.ts`). */
export const SHIPPED_PACKAGES: Readonly<Record<string, string>> = {
  canvas: '0.1.0',
  cli: '0.1.0',
  interface: '0.1.0',
  marketplace: '0.1.0',
  pipelines: '0.1.0',
};

const NATIVE_DIRS = ['pipelines', 'plugins', 'scripts', 'steps'];

/** Отметка, которую ядро кладёт в папку пакета, поставленного из внешнего источника. */
const INSTALL_MARK_FILE = '.burnex-install.json';

/** Пакет поставлен из внешнего источника: его виджеты и экраны показываются только в изолированной рамке. */
export function isInstalledPackage(dir: string): boolean {
  return existsSync(join(dir, INSTALL_MARK_FILE));
}

export interface PackageComposition {
  /** Папки, добавленные командой `package add`. */
  readonly added: readonly string[];
  /** Почему пакет не работает; `undefined` — работает. */
  readonly inactive: (name: string) => string | undefined;
}

interface Candidate {
  readonly name: string;
  readonly dir: string;
  /** Ключ состояния: имя, у пакета проекта `<ключ проекта>/<имя>`. */
  readonly key: string;
  readonly version: string;
  readonly kernel?: string;
  /** Пакеты, без которых этот не работает, с диапазонами версий. */
  readonly dependencies: ReadonlyMap<string, string | undefined>;
  readonly needsConsent: boolean;
  readonly digest: string;
}

interface KernelState {
  readonly packages: Readonly<Record<string, { readonly enabled?: boolean; readonly consent?: { readonly digest?: string } }>>;
  readonly added: Readonly<Record<string, string>>;
}

function real(path: string): string {
  try {
    return realpathSync(path);
  } catch {
    return path;
  }
}

function readState(homeDir: string): KernelState {
  const file = join(homeDir, 'kernel', 'packages.json');
  if (!existsSync(file)) return { packages: {}, added: {} };
  const state = JSON.parse(readFileSync(file, 'utf8')) as Partial<KernelState> & { readonly version?: unknown };
  if (state.version !== 1) throw new Error(`${file}: версия ${String(state.version)} не поддерживается`);
  return { packages: state.packages ?? {}, added: state.added ?? {} };
}

/** Отметка установки из внешнего источника: код таких пакетов вне песочницы ждёт отдельного согласия. */
function readMark(dir: string): { readonly native: readonly string[]; readonly digest: string; readonly source?: string } | undefined {
  const file = join(dir, INSTALL_MARK_FILE);
  if (!existsSync(file)) return undefined;
  try {
    const mark = JSON.parse(readFileSync(file, 'utf8')) as { native?: unknown; digest?: unknown; source?: unknown };
    if (Array.isArray(mark.native) && mark.native.every((name) => typeof name === 'string') && typeof mark.digest === 'string' && ['string', 'undefined'].includes(typeof mark.source)) {
      return { native: mark.native, digest: mark.digest, ...(typeof mark.source === 'string' ? { source: mark.source } : {}) };
    }
  } catch {
    // Повреждённая отметка — ниже.
  }
  return { native: NATIVE_DIRS, digest: 'повреждена' };
}

function names(value: unknown, what: string): readonly string[] {
  if (value === undefined) return [];
  if (Array.isArray(value) && value.every((name) => typeof name === 'string')) return value;
  throw new Error(`${what}: нужен список имён`);
}

/** Права, появившиеся позже: в отпечаток входят, только если пакет их просит. Порядок ключей — как в ядре. */
function laterPermissions(raw: Readonly<Record<string, unknown>>): Record<string, unknown> {
  const files = raw.files ?? [];
  if (!Array.isArray(files) || !files.every((file: unknown) => typeof (file as { path?: unknown } | null)?.path === 'string')) {
    throw new Error('permissions.files: нужен список папок');
  }
  const asked = {
    events: names(raw.events, 'permissions.events'),
    files: (files as readonly { path: string; mode?: unknown }[]).map(({ path, mode }) => ({ path, mode: mode ?? 'read' })),
    programs: names(raw.programs, 'permissions.programs'),
    secrets: names(raw.secrets, 'permissions.secrets'),
  };
  return Object.fromEntries(Object.entries(asked).filter(([, list]) => list.length > 0));
}

function count(value: unknown, fallback: number, what: string): number {
  if (value === undefined) return fallback;
  if (typeof value === 'number' && Number.isInteger(value) && value > 0) return value;
  throw new Error(`${what}: нужно целое число`);
}

/** Разобрать поля манифеста, которые знает только ядро. Манифест уже прошёл общую схему. */
function readCandidate(dir: string, name: string, version: string, key: string): Candidate {
  const raw = parseYaml(readFileSync(join(dir, 'package.yml'), 'utf8')) as {
    readonly version: number;
    readonly kernel?: string;
    readonly wasm?: string;
    readonly requires?: { readonly packages?: Readonly<Record<string, string>> };
    readonly permissions?: Readonly<Record<string, unknown>>;
    readonly limits?: { readonly call_ms?: unknown; readonly memory_mb?: unknown };
  };
  const connections = names(raw.permissions?.connections, 'permissions.connections');
  const called = names(raw.permissions?.packages, 'permissions.packages');
  const mark = readMark(dir);
  const native = mark !== undefined && mark.native.length > 0 ? mark.digest : null;
  // Порядок ключей закреплён: отпечаток сравнивается с тем, что записало ядро.
  const request = {
    package: key,
    permissions: { connections, packages: called, ...laterPermissions(raw.permissions ?? {}) },
    limits: {
      call_ms: count(raw.limits?.call_ms, 30_000, 'limits.call_ms'),
      memory_mb: count(raw.limits?.memory_mb, 64, 'limits.memory_mb'),
    },
    native,
    // Согласие дано пакету из этого источника: одноимённому из другого оно не достаётся.
    ...(mark?.source === undefined ? {} : { source: mark.source }),
  };
  const dependencies = new Map<string, string | undefined>(Object.entries(raw.requires?.packages ?? {}));
  for (const other of called) if (!dependencies.has(other)) dependencies.set(other, undefined);
  return {
    name,
    dir,
    key,
    version,
    ...(raw.kernel === undefined ? {} : { kernel: raw.kernel }),
    dependencies,
    needsConsent: raw.wasm !== undefined || native !== null,
    digest: createHash('sha256').update(JSON.stringify(request)).digest('hex'),
  };
}

type Version = readonly [number, number, number];

/**
 * Диапазон версий по правилам `semver` из Rust: через запятую, без знака —
 * `^`. Предварительная версия подходит, только когда названа сама.
 */
export function matchesRange(range: string, version: string): boolean {
  const [core = '', ...pre] = (version.split('+')[0] ?? '').split('-');
  const actual = core.split('.').map(Number) as unknown as Version;
  const prerelease = pre.join('-');
  const compare = (left: Version, right: Version): number => left[0] - right[0] || left[1] - right[1] || left[2] - right[2];
  return range.split(',').every((part) => {
    const text = part.trim();
    if (text === '*' || text === '') return prerelease === '';
    const match = /^(>=|<=|>|<|=|~|\^)?\s*(\d+)(?:\.(\d+|[*xX]))?(?:\.(\d+|[*xX]))?(?:-([0-9A-Za-z.-]+))?(?:\+\S*)?$/.exec(text);
    if (match === null) return false;
    const [, sign, major = '0', minor, patch, wantedPre = ''] = match;
    const number = (value: string | undefined): number | undefined => (value === undefined || /^[*xX]$/.test(value) ? undefined : Number(value));
    const [x, y, z] = [Number(major), number(minor), number(patch)];
    const low: Version = [x, y ?? 0, z ?? 0];
    // Первая версия за пределами названной части: `1.2` закрывает `1.2.*`.
    const after: Version = y === undefined ? [x + 1, 0, 0] : z === undefined ? [x, y + 1, 0] : [x, y, z + 1];
    if (prerelease !== '' || wantedPre !== '') return wantedPre === prerelease && compare(actual, low) === 0 && sign !== '>' && sign !== '<';
    const wildcard = (minor !== undefined && y === undefined) || (patch !== undefined && z === undefined);
    switch (sign ?? (wildcard ? '=' : '^')) {
      case '=':
        return compare(actual, low) >= 0 && compare(actual, after) < 0;
      case '>':
        return compare(actual, after) >= 0;
      case '>=':
        return compare(actual, low) >= 0;
      case '<':
        return compare(actual, low) < 0;
      case '<=':
        return compare(actual, after) < 0;
      case '~':
        return compare(actual, low) >= 0 && compare(actual, y === undefined ? [x + 1, 0, 0] : [x, y + 1, 0]) < 0;
      default: {
        const next: Version = x > 0 || y === undefined ? [x + 1, 0, 0] : y > 0 || z === undefined ? [0, y + 1, 0] : [0, 0, z + 1];
        return compare(actual, low) >= 0 && compare(actual, next) < 0;
      }
    }
  });
}

function cycleThrough(packages: ReadonlyMap<string, Candidate>, start: string): readonly string[] | undefined {
  const path = [start];
  const seen = new Set<string>();
  const walk = (current: string): boolean => {
    for (const dependency of packages.get(current)?.dependencies.keys() ?? []) {
      if (dependency === start) return true;
      if (seen.has(dependency)) continue;
      seen.add(dependency);
      path.push(dependency);
      if (walk(dependency)) return true;
      path.pop();
    }
    return false;
  };
  return walk(start) ? [...path, start] : undefined;
}

type Status = { readonly kind: 'active' | 'disabled' | 'consent' } | { readonly kind: 'blocked'; readonly reason: string };

function statusOf(packages: ReadonlyMap<string, Candidate>, state: KernelState): ReadonlyMap<string, Status> {
  const statuses = new Map<string, Status>();
  for (const [name, version] of Object.entries(SHIPPED_PACKAGES)) {
    if (version !== '') statuses.set(name, { kind: state.packages[name]?.enabled === false ? 'disabled' : 'active' });
  }
  for (const [name, pack] of packages) {
    const saved = state.packages[pack.key];
    const cycle = cycleThrough(packages, name);
    statuses.set(
      name,
      !(saved?.enabled ?? !pack.needsConsent)
        ? { kind: 'disabled' }
        : pack.needsConsent && saved?.consent?.digest !== pack.digest
          ? { kind: 'consent' }
          : pack.kernel !== undefined && !matchesRange(pack.kernel, KERNEL_CONTRACT)
            ? { kind: 'blocked', reason: `нужен контракт ядра ${pack.kernel}, у ядра ${KERNEL_CONTRACT}` }
            : cycle !== undefined
              ? { kind: 'blocked', reason: `цикл зависимостей: ${cycle.join(' → ')}` }
              : { kind: 'active' },
    );
  }
  // Пакет работает, только если работают все, от кого он зависит. Повторяем, пока есть изменения.
  const problemOf = (pack: Candidate): string | undefined => {
    for (const [dependency, range] of pack.dependencies) {
      const version = packages.get(dependency)?.version ?? SHIPPED_PACKAGES[dependency];
      if (version === undefined) return `нет пакета «${dependency}»`;
      if (range !== undefined && !matchesRange(range, version)) return `нужен пакет «${dependency}» версии ${range}, установлена ${version}`;
      const other = statuses.get(dependency)?.kind;
      if (other === 'disabled') return `пакет «${dependency}» отключён`;
      if (other !== 'active') return `пакет «${dependency}» не работает`;
    }
    return undefined;
  };
  for (let changed = true; changed; ) {
    changed = false;
    for (const [name, pack] of packages) {
      if (statuses.get(name)?.kind !== 'active') continue;
      const reason = problemOf(pack);
      if (reason === undefined) continue;
      statuses.set(name, { kind: 'blocked', reason });
      changed = true;
    }
  }
  return statuses;
}

function subfolders(root: string): readonly string[] {
  try {
    return readdirSync(root)
      .filter((name) => !name.startsWith('.') && existsSync(join(root, name, 'package.yml')))
      .sort()
      .map((name) => join(root, name));
  } catch {
    return [];
  }
}

/**
 * Почему встроенный пакет не работает; `undefined` — работает. Состояние не
 * читается — не работает ни один: то же правило, что у `require_builtin` в ядре.
 */
export function shippedInactive(name: string, homeDir: string): string | undefined {
  try {
    return readState(homeDir).packages[name]?.enabled === false
      ? `пакет «${name}» отключён, включить: burnex package enable ${name}`
      : undefined;
  } catch (error) {
    return `состояние пакетов не читается: ${(error as Error).message}`;
  }
}

/** Экраны поставки, которые уходят вместе со своим встроенным пакетом. */
const SCREEN_PACKAGES: Readonly<Record<string, string>> = { 'screen-canvas': 'canvas' };

/** Работает ли экран поставки: его встроенный пакет не отключён. */
export function screenWorks(id: string, homeDir: string): boolean {
  const owner = SCREEN_PACKAGES[id];
  return owner === undefined || shippedInactive(owner, homeDir) === undefined;
}

/** Прочитать состав. Состояние не читается — не работает ни один пакет: молча вернуть умолчания значило бы включить отключённое. */
export function readComposition(projectRoot: string | undefined, homeDir: string): PackageComposition {
  let state: KernelState;
  try {
    state = readState(homeDir);
  } catch (error) {
    const reason = `состояние пакетов не читается: ${(error as Error).message}`;
    return { added: [], inactive: () => reason };
  }

  const project = projectRoot !== undefined && real(cabinetDir(projectRoot)) !== real(homeDir) ? projectRoot : undefined;
  const projectKey = project === undefined ? '' : createHash('sha256').update(real(project)).digest('hex').slice(0, 12);
  const folders = [
    ...subfolders(join(homeDir, 'packages')).map((dir) => ({ dir, own: false })),
    ...Object.values(state.added).map((dir) => ({ dir, own: false })),
    ...(project === undefined ? [] : subfolders(join(cabinetDir(project), 'packages')).map((dir) => ({ dir, own: true }))),
  ];
  const packages = new Map<string, Candidate>();
  const broken = new Map<string, string>();
  for (const { dir, own } of folders) {
    const name = basename(dir);
    const manifest = readPackageManifest(dir);
    if (!manifest.ok) continue;
    if (SHIPPED_PACKAGES[name] !== undefined) {
      broken.set(name, 'не работает: имя занято встроенным пакетом');
      continue;
    }
    try {
      packages.set(name, readCandidate(dir, name, manifest.manifest.version, own ? `${projectKey}/${name}` : name));
    } catch (error) {
      broken.set(name, `не работает: ${(error as Error).message}`);
    }
  }

  const statuses = statusOf(packages, state);
  const added = Object.values(state.added).filter((dir) => packages.get(basename(dir))?.dir === dir);
  return {
    added,
    inactive: (name) => {
      const status = packages.has(name) ? statuses.get(name) : undefined;
      switch (status?.kind) {
        case undefined:
          return broken.get(name);
        case 'active':
          return undefined;
        case 'disabled':
          return `отключён, включить: burnex package enable ${name}`;
        case 'consent':
          return `ждёт согласия, дать: burnex package enable ${name}`;
        case 'blocked':
          return `не работает: ${(status as { readonly reason: string }).reason}`;
      }
    },
  };
}
