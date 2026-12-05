import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync, realpathSync } from 'node:fs';
import { homedir } from 'node:os';
import { basename, join } from 'node:path';

import { readManifestQuietly } from '../install/entry.js';
import { isInsideDir } from '../install/infer.js';
import { installManifestPath } from '../install/manifest.js';
import { enginePackageRoot } from '../pipeline/document/packagePaths.js';

/**
 * Версия движка для `burnex --version`: версия пакета и, когда её можно
 * узнать без сети, сборка — имя релиза и ссылка установки `install.sh`
 * (`~/.burnex/install.json`) либо коммит чекаута. Версия пакета одна у всех
 * сборок ветки, и без второй половины «какая у вас версия» ответа не имеет.
 */

export interface VersionInfo {
  readonly version: string;
  /** Способ, которым поставлен исполняемый движок, если он узнаваем. */
  readonly method?: 'managed' | 'checkout' | 'npm';
  /** Имя релиза managed-установки: версия тега либо `<ссылка>-<коммит>`. */
  readonly release?: string;
  /** Ссылка git, с которой поставлен релиз. */
  readonly ref?: string;
  /** Короткий коммит чекаута. */
  readonly commit?: string;
  readonly root: string;
}

export interface VersionProbes {
  readonly engineRoot: string;
  readonly env: Readonly<Record<string, string | undefined>>;
  readonly home: string;
  /** Короткий коммит git-дерева каталога; `undefined` — не git-дерево или git недоступен. */
  readonly gitCommit: (dir: string) => string | undefined;
}

function real(path: string): string {
  try {
    return realpathSync(path);
  } catch {
    return path;
  }
}

function gitCommit(dir: string): string | undefined {
  if (!existsSync(join(dir, '.git'))) return undefined;
  const result = spawnSync('git', ['-C', dir, 'rev-parse', '--short', 'HEAD'], { encoding: 'utf8', timeout: 3000 });
  const commit = result.status === 0 ? result.stdout.trim() : '';
  return commit === '' ? undefined : commit;
}

export function systemVersionProbes(): VersionProbes {
  return { engineRoot: enginePackageRoot(), env: process.env, home: homedir(), gitCommit };
}

export function packageVersion(engineRoot: string): string {
  try {
    const version: unknown = (JSON.parse(readFileSync(join(engineRoot, 'package.json'), 'utf8')) as { version?: unknown })
      .version;
    return typeof version === 'string' ? version : 'неизвестна';
  } catch {
    return 'неизвестна';
  }
}

export function readVersionInfo(probes: VersionProbes = systemVersionProbes()): VersionInfo {
  const root = probes.engineRoot;
  const version = packageVersion(root);
  const manifest = readManifestQuietly(installManifestPath(probes.env, probes.home));

  // Паспорт описывает установку пользователя, а исполняться может и другой
  // движок (чекаут разработчика рядом с установленным релизом): релиз и ссылка
  // называются, только когда исполняемый корень лежит в каталоге релизов.
  if (manifest?.method === 'managed' && isInsideDir(real(manifest.releases_dir), real(root))) {
    return { version, method: 'managed', release: basename(real(root)), ref: manifest.ref, root };
  }
  if (root.split(/[\\/]/).includes('node_modules')) return { version, method: 'npm', root };

  const commit = probes.gitCommit(root);
  return commit === undefined ? { version, root } : { version, method: 'checkout', commit, root };
}

/** Одна строка: `burnex 0.3.0 (релиз main-0d30a91, ссылка main)`. Первые два слова — для сценариев. */
export function formatVersion(info: VersionInfo): string {
  const detail =
    info.method === 'managed'
      ? `релиз ${info.release ?? '?'}, ссылка ${info.ref ?? '?'}`
      : info.method === 'checkout'
        ? `чекаут ${info.root}, коммит ${info.commit ?? '?'}`
        : info.method === 'npm'
          ? 'пакет npm'
          : undefined;
  return `burnex ${info.version}${detail === undefined ? '' : ` (${detail})`}`;
}
