import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { SHIPPED_PACKAGES, matchesRange } from '../src/parts/packages/composition.js';
import { activePackages, buildPackageIndex, findPackage } from '../src/parts/packages/index.js';
import { resolvePipelineTarget } from '../src/parts/pipeline/domain/package-schema.js';
import { homeRoot } from '../src/kernel/dirs.js';
import { findPackageRoot } from '../src/kernel/packageRoot.js';
import { tempDir } from './tmp.js';

type Folders = Readonly<Record<string, Readonly<Record<string, string>>>>;

interface Example {
  readonly name: string;
  readonly home?: Folders;
  readonly added?: Folders;
  readonly project?: Folders;
  readonly state?: { readonly version?: number; readonly packages?: unknown };
  readonly expected: Readonly<Record<string, string | null>>;
  readonly versions?: Readonly<Record<string, string>>;
}

const RUST = join(findPackageRoot(import.meta.dirname), 'rust');
const examples = JSON.parse(readFileSync(join(RUST, 'vectors', 'packages-composition.json'), 'utf8')) as readonly Example[];

function place(root: string, folders: Folders = {}): void {
  for (const [name, files] of Object.entries(folders)) {
    mkdirSync(join(root, name), { recursive: true });
    for (const [file, text] of Object.entries(files)) writeFileSync(join(root, name, file), text);
  }
}

describe('packages-composition: состав пакетов по состоянию ядра', () => {
  for (const example of examples) {
    it(`общий с ядром пример: ${example.name}`, () => {
      const root = tempDir('packages-composition-');
      const [home, project, elsewhere] = [join(root, 'home'), join(root, 'project'), join(root, 'added')];
      place(join(home, 'packages'), example.home);
      place(elsewhere, example.added);
      place(join(project, '.burnex', 'packages'), example.project);
      mkdirSync(join(home, 'kernel'), { recursive: true });
      const added = Object.fromEntries(Object.keys(example.added ?? {}).map((name) => [name, join(elsewhere, name)]));
      writeFileSync(join(home, 'kernel', 'packages.json'), JSON.stringify({ version: 1, ...example.state, added }));

      const index = buildPackageIndex({ projectRoot: project, globalPath: join(home, 'config.yml') });
      assert.equal(index.packages.filter((entry) => entry.shadowedBy === undefined).length, Object.keys(example.expected).length);
      for (const [name, reason] of Object.entries(example.expected)) {
        const entry = index.packages.find((candidate) => candidate.name === name && candidate.shadowedBy === undefined);
        assert.ok(entry !== undefined, name);
        if (reason === null) assert.equal(entry.inactive, undefined, name);
        else assert.ok(entry.inactive?.startsWith(reason), `${name}: ${entry.inactive}`);
        assert.equal(activePackages(index, entry.layer).includes(entry), reason === null, name);
        const version = example.versions?.[name];
        if (version !== undefined) assert.equal(entry.manifest?.version, version);
      }
    });
  }

  it('пайплайн отключённого пакета по адресу не находится и называет причину', () => {
    const home = join(tempDir('packages-composition-'), 'home');
    place(join(home, 'packages'), { tool: { 'package.yml': 'version: 1\nkind: package\nname: tool\ndescription: Пример\npackage_version: 1.0.0\n' } });
    mkdirSync(join(home, 'packages', 'tool', 'pipelines'));
    writeFileSync(join(home, 'packages', 'tool', 'pipelines', 'go.yml'), 'jobs: {}\n');
    const cwd = tempDir('packages-composition-cwd-');
    assert.match(resolvePipelineTarget(cwd, 'tool:go', { globalConfigDir: home }).pipelinePath, /go\.yml$/);
    mkdirSync(join(home, 'kernel'));
    writeFileSync(join(home, 'kernel', 'packages.json'), JSON.stringify({ version: 1, packages: { tool: { enabled: false } } }));
    assert.throws(() => resolvePipelineTarget(cwd, 'tool:go', { globalConfigDir: home }), /Пакет tool отключён/);
    const index = buildPackageIndex({ globalPath: join(home, 'config.yml') });
    assert.ok('inactive' in findPackage(index, 'tool')!);
  });

  it('перечень встроенных пакетов тот же, что у ядра', () => {
    const shipped = JSON.parse(readFileSync(join(RUST, 'crates', 'burnex-manifest', 'shipped.json'), 'utf8')) as readonly { name: string; package_version: string }[];
    assert.deepEqual(SHIPPED_PACKAGES, Object.fromEntries(shipped.map((pack) => [pack.name, pack.package_version])));
  });

  it('диапазоны версий читаются по правилам Rust: без знака — это ^', () => {
    const fits: readonly (readonly [string, string, boolean])[] = [
      ['1.0', '1.9.0', true], ['1.0', '2.0.0', false], ['^0.1', '0.1.9', true], ['^0.1', '0.2.0', false], ['0.0.3', '0.0.4', false],
      ['~1.2', '1.2.9', true], ['~1.2', '1.3.0', false], ['=1.2', '1.2.7', true], ['>1.2', '1.2.7', false], ['>1.2', '1.3.0', true],
      ['>=1.0, <2', '1.5.0', true], ['>=1.0, <2', '2.0.0', false], ['1.*', '1.7.0', true], ['*', '3.0.0', true], ['*', '3.0.0-rc.1', false], ['^0', '0.9.0', true],
      ['<=1.2', '1.2.9', true], ['мусор', '1.0.0', false],
    ];
    for (const [range, version, expected] of fits) assert.equal(matchesRange(range, version), expected, `${version} в ${range}`);
  });

  it('BURNEX_HOME называет домашний каталог самого пользователя, но не подставной дом', () => {
    const saved = { HOME: process.env.HOME, BURNEX_HOME: process.env.BURNEX_HOME };
    const own = tempDir('packages-composition-user-');
    try {
      process.env.HOME = own;
      process.env.BURNEX_HOME = join(own, 'elsewhere');
      assert.equal(homeRoot(own), join(own, 'elsewhere'));
      assert.equal(homeRoot('/нет/такого'), join('/нет/такого', '.burnex'));
      process.env.BURNEX_HOME = '';
      assert.equal(homeRoot(own), join(own, '.burnex'));
    } finally {
      for (const [name, value] of Object.entries(saved)) {
        if (value === undefined) delete process.env[name];
        else process.env[name] = value;
      }
    }
  });
});
