import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { Ajv2020 } from 'ajv/dist/2020.js';

import { resolveConfig } from '../src/parts/pipeline/config/resolve.js';
import { describeSource, matchesKeyPattern } from '../src/parts/pipeline/config/merge.js';
import { RawSpecSchema, RelativeRepoPathSchema } from '../src/parts/pipeline/config/schema.js';
import { BurnexError } from '../src/kernel/errors.js';
import { renderConfigReport } from '../src/parts/pipeline/commands/config.js';
import { tempDir } from './tmp.js';

interface Sandbox {
  readonly home: string;
  readonly cwd: string;
  readonly globalPath: string;
  readonly projectPath: string;
}

function sandbox(files: { global?: string; project?: string }): Sandbox {
  const root = tempDir('config-');
  const home = join(root, 'home');
  const cwd = join(root, 'project');
  mkdirSync(join(home, '.burnex'), { recursive: true });
  mkdirSync(join(cwd, '.burnex'), { recursive: true });

  const globalPath = join(home, '.burnex', 'config.yml');
  const projectPath = join(cwd, '.burnex', 'config.yml');
  if (files.global !== undefined) writeFileSync(globalPath, files.global);
  if (files.project !== undefined) writeFileSync(projectPath, files.project);

  return { home, cwd, globalPath, projectPath };
}

function resolveIn(box: Sandbox, flags?: Record<string, unknown>) {
  return resolveConfig({
    cwd: box.cwd,
    home: box.home,
    globalPath: box.globalPath,
    projectPath: box.projectPath,
    ...(flags === undefined ? {} : { flags }),
  });
}

describe('stepcast-configuration', () => {
  // Сценарий: «Проектный конфиг перекрывает глобальный»
  it('проектный конфиг перекрывает глобальный', () => {
    const box = sandbox({
      global: 'defaults:\n  model: sonnet\n',
      project: 'defaults:\n  model: opus\n',
    });
    const { config, provenance } = resolveIn(box);
    assert.equal(config.defaults.model, 'opus');
    assert.equal(describeSource(provenance.get('defaults.model')!), box.projectPath);
  });

  // Сценарий: «Флаг перекрывает оба файла»
  it('флаг перекрывает оба файла', () => {
    const box = sandbox({
      global: 'defaults:\n  model: sonnet\n',
      project: 'defaults:\n  model: opus\n',
    });
    const { config, provenance } = resolveIn(box, { 'defaults.model': 'haiku' });
    assert.equal(config.defaults.model, 'haiku');
    assert.equal(describeSource(provenance.get('defaults.model')!), '--model (флаг)');
  });

  it('defaults.effort разрешается независимо от модели', () => {
    const box = sandbox({
      global: 'defaults:\n  model: gpt-6-sol\n  effort: medium\n',
      project: 'defaults:\n  effort: high\n',
    });
    const { config, provenance } = resolveIn(box);
    assert.equal(config.defaults.model, 'gpt-6-sol');
    assert.equal(config.defaults.effort, 'high');
    assert.equal(describeSource(provenance.get('defaults.effort')!), box.projectPath);
  });

  // Сценарий: «Конфигов нет»
  it('работает на встроенных умолчаниях, когда конфигов нет', () => {
    const box = sandbox({});
    const { config, provenance } = resolveIn(box);
    assert.equal(config.defaults.agent, 'claude');
    assert.equal(config.defaults.workspace.mode, 'cwd');
    assert.equal(config.defaults.session, 'shared');
    assert.equal(config.defaults.concurrency, 1);
    assert.equal(config.defaults.stepTimeoutMs, 30 * 60_000);
    assert.equal(describeSource(provenance.get('defaults.agent')!), 'встроенное умолчание');
  });

  // Сценарий: «Пайплайн добавляет запрет» — на уровне конфигов проверяем то же
  // правило: список пополняется, а не заменяется.
  it('запреты складываются между уровнями', () => {
    const box = sandbox({
      global: 'env_deny: ["AWS_*"]\n',
      project: 'env_deny: ["FOO_*"]\n',
    });
    const { config } = resolveIn(box);
    assert.ok(config.envDeny.includes('AWS_*'));
    assert.ok(config.envDeny.includes('FOO_*'));
  });

  // Сценарий: «Пайплайн не может снять запрет»
  it('пустой список снизу не отменяет запреты сверху', () => {
    const box = sandbox({
      global: 'env_deny: ["AWS_*"]\n',
      project: 'env_deny: []\n',
    });
    const { config } = resolveIn(box);
    assert.ok(config.envDeny.includes('AWS_*'));
  });

  it('встроенные запреты не теряются при добавлении своих', () => {
    const box = sandbox({ project: 'env_deny: ["FOO_*"]\n' });
    const { config } = resolveIn(box);
    assert.ok(config.envDeny.includes('*_TOKEN'), 'встроенный шаблон должен сохраниться');
    assert.ok(config.envDeny.includes('FOO_*'));
  });

  it('потолки можно ужесточить снизу, но не ослабить', () => {
    const tightened = sandbox({
      global: 'limits:\n  tokens: 5M\n',
      project: 'limits:\n  tokens: 1M\n',
    });
    assert.equal(resolveIn(tightened).config.limits.tokens, 1_000_000);

    const loosened = sandbox({
      global: 'limits:\n  tokens: 5M\n',
      project: 'limits:\n  tokens: 9M\n',
    });
    assert.equal(resolveIn(loosened).config.limits.tokens, 5_000_000);
  });

  it('limits.cost по умолчанию $100 и участвует в слиянии как потолок', () => {
    const builtin = resolveIn(sandbox({}));
    assert.equal(builtin.config.limits.costMicroUsd, 100_000_000);

    const tightened = sandbox({
      global: 'limits:\n  cost: 20\n',
      project: 'limits:\n  cost: 5\n',
    });
    assert.equal(resolveIn(tightened).config.limits.costMicroUsd, 5_000_000);

    const loosened = sandbox({
      global: 'limits:\n  cost: 20\n',
      project: 'limits:\n  cost: 100\n',
    });
    assert.equal(resolveIn(loosened).config.limits.costMicroUsd, 20_000_000);

    const aboveBuiltin = sandbox({ project: 'limits:\n  cost: 120\n' });
    assert.equal(resolveIn(aboveBuiltin).config.limits.costMicroUsd, 100_000_000);
  });

  it('печатает limits.cost в отчёте burnex config', () => {
    const resolved = resolveIn(sandbox({}));
    const lines = renderConfigReport(resolved);
    assert.ok(lines.some((line) => line.includes('limits.cost') && line.includes('$100.00')));
  });

  it('предел ожидания разбирается как длительность и переопределяется слоем', () => {
    const builtin = resolveIn(sandbox({}));
    assert.equal(builtin.config.defaults.maxWaitMs, 6 * 60 * 60 * 1000);

    const overridden = resolveIn(sandbox({ project: 'defaults:\n  max_wait: 30m\n' }));
    assert.equal(overridden.config.defaults.maxWaitMs, 30 * 60 * 1000);
  });

  it('stall_action по умолчанию notify, переопределяется слоем и отклоняет незнакомое значение', () => {
    assert.equal(resolveIn(sandbox({})).config.defaults.stallAction, 'notify');
    assert.equal(
      resolveIn(sandbox({ project: 'defaults:\n  stall_action: kill\n' })).config.defaults.stallAction,
      'kill',
    );
    assert.throws(() => resolveIn(sandbox({ project: 'defaults:\n  stall_action: restart\n' })), BurnexError);
  });

  // Сценарий: «Путь к бэкенду в проектном конфиге»
  it('отклоняет backends.*.command в проектном конфиге', () => {
    const box = sandbox({ project: 'backends:\n  claude:\n    command: /opt/claude\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /backends\.claude\.command/);
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  it('отклоняет runs.root в проектном конфиге', () => {
    const box = sandbox({ project: 'runs:\n  root: /tmp/runs\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  it('принимает те же ключи в глобальном конфиге', () => {
    const box = sandbox({ global: 'runs:\n  root: /tmp/runs\n' });
    assert.equal(resolveIn(box).config.runs.root, '/tmp/runs');
  });

  it('отклоняет неизвестный ключ', () => {
    const box = sandbox({ project: 'defaults:\n  modle: opus\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  it('отклоняет неразбираемый YAML', () => {
    const box = sandbox({ project: 'defaults:\n  - : :\n   bad\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  it('разворачивает тильду в корне прогонов', () => {
    const box = sandbox({ global: 'runs:\n  root: ~/.burnex/runs\n' });
    assert.equal(resolveIn(box).config.runs.root, join(box.home, '.burnex', 'runs'));
  });

  // Сценарий: «Отчёт о конфигурации»
  it('печатает значение и источник для каждого ключа', () => {
    const box = sandbox({
      global: 'defaults:\n  model: sonnet\n',
      project: 'env_deny: ["FOO_*"]\n',
    });
    const lines = renderConfigReport(resolveIn(box));
    const text = lines.join('\n');

    assert.match(text, /defaults\.agent\s+claude\s+встроенное умолчание/);
    assert.match(text, new RegExp(`defaults\\.model\\s+sonnet\\s+${box.globalPath.replace(/[/\\]/g, '\\$&')}`));
    assert.match(text, /limits\.tokens\s+20M/);
    assert.match(text, /defaults\.step_timeout\s+30m/);
  });

  // Сценарий: предел выдержки о прошлой итерации виден наравне с остальными
  // ключами context.*
  it('показывает предел выдержки о прошлой итерации со значением и происхождением', () => {
    const box = sandbox({});
    const lines = renderConfigReport(resolveIn(box));
    const line = lines.find((item) => item.startsWith('context.note_max_tokens'));

    assert.ok(line !== undefined);
    assert.match(line, /встроенное умолчание/);
    assert.doesNotMatch(line, /\bundefined\b/);
  });

  it('в отчёте нет неразрешённых значений ни по одному ключу', () => {
    // Отчёт когда-то читал значения из типизированной конфигурации через
    // таблицу псевдонимов и печатал undefined там, где имена расходились.
    const box = sandbox({});
    for (const line of renderConfigReport(resolveIn(box))) {
      assert.doesNotMatch(line, /\bundefined\b/, `неразрешённое значение: ${line}`);
    }
  });

  it('в отчёте показывает вклад каждого источника в списки запретов', () => {
    const box = sandbox({ project: 'env_deny: ["FOO_*", "BAR_*"]\n' });
    const line = renderConfigReport(resolveIn(box)).find((item) => item.startsWith('env_deny'));
    assert.ok(line !== undefined);
    assert.match(line, /9 шаблонов/);
    assert.match(line, /встроенное умолчание \(7\)/);
    assert.match(line, new RegExp(`${box.projectPath.replace(/[/\\]/g, '\\$&')} \\(2\\)`));
  });

  // Сценарий: «Базовый режим бэкенда»
  it('permissions.enforce из проектного файла доезжает до BackendConfig', () => {
    const box = sandbox({
      project: 'backends:\n  claude:\n    permissions:\n      enforce: strict\n      allow: [Read]\n',
    });
    const { config } = resolveIn(box);
    assert.equal(config.backends.claude?.permissions?.enforce, 'strict');
    assert.deepEqual(config.backends.claude?.permissions?.allow, ['Read']);
  });

  // Встроенный бэкенд claude объявляет возможность применять жёсткий режим.
  it('claude объявляет strictPermissions по умолчанию', () => {
    const { config } = resolveIn(sandbox({}));
    assert.equal(config.backends.claude?.strictPermissions, true);
  });

  // Флаг возможности можно выключить конфигурацией — для CLI, ещё не понимающего флаг.
  it('strict_permissions можно выключить в проектном файле', () => {
    const box = sandbox({ project: 'backends:\n  claude:\n    strict_permissions: false\n' });
    const { config } = resolveIn(box);
    assert.equal(config.backends.claude?.strictPermissions, false);
  });

  // Флаг возможности работать с MCP — то же устройство, что у strict_permissions.
  it('claude объявляет mcp по умолчанию', () => {
    const { config } = resolveIn(sandbox({}));
    assert.equal(config.backends.claude?.mcp, true);
  });

  it('mcp разрешается в конфигурацию бэкенда без встроенного умолчания', () => {
    const box = sandbox({ project: 'backends:\n  other:\n    mcp: true\n' });
    const { config } = resolveIn(box);
    assert.equal(config.backends.other?.mcp, true);
  });

  it('бэкенд без объявленного флага несёт mcp выключенным', () => {
    const box = sandbox({ project: 'backends:\n  other:\n    enabled: true\n' });
    const { config } = resolveIn(box);
    assert.equal(config.backends.other?.mcp, false);
  });

  // Сценарий: «Происхождение режима наблюдаемо»
  it('источник permissions.enforce виден в разрешённой конфигурации', () => {
    const box = sandbox({ project: 'backends:\n  claude:\n    permissions:\n      enforce: strict\n' });
    const { provenance } = resolveIn(box);
    assert.equal(
      describeSource(provenance.get('backends.claude.permissions.enforce')!),
      box.projectPath,
    );
  });

  // Сценарий: «Команда объявлена в проектном конфиге»
  it('принимает project.check в проектном конфиге', () => {
    const box = sandbox({ project: 'project:\n  check: npm run check\n' });
    const { config, provenance } = resolveIn(box);
    assert.equal(config.project.check, 'npm run check');
    assert.equal(describeSource(provenance.get('project.check')!), box.projectPath);
  });

  // Сценарий: «Пустая команда»
  it('отклоняет пустую project.check', () => {
    const box = sandbox({ project: 'project:\n  check: "   "\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.check');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Сценарий: «Неизвестный ключ секции»
  it('отклоняет неизвестный ключ секции project', () => {
    const box = sandbox({ project: 'project:\n  chek: npm run check\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  // Сценарий: «Команда не объявлена»
  it('project.check отсутствует, если не объявлен ни одним слоем', () => {
    const box = sandbox({});
    const { config } = resolveIn(box);
    assert.equal(config.project.check, undefined);
  });

  // Сценарий: «Команда проверки в глобальном конфиге»
  it('отклоняет project.check в глобальном конфиге', () => {
    const box = sandbox({ global: 'project:\n  check: npm run check\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /project\.check/);
        assert.equal(error.file, box.globalPath);
        assert.match(error.hint ?? '', /\.burnex\/config\.yml/);
        return true;
      },
    );
  });

  // Сценарий: «Проектный конфиг не ограничен этим правилом»
  it('принимает project.check в проектном, даже если глобальный без секции project', () => {
    const box = sandbox({ project: 'project:\n  check: "./gradlew check"\n' });
    assert.doesNotThrow(() => resolveIn(box));
  });

  it('печатает project.check в отчёте burnex config с файлом-источником', () => {
    const box = sandbox({ project: 'project:\n  check: npm run check\n' });
    const lines = renderConfigReport(resolveIn(box));
    const line = lines.find((item) => item.startsWith('project.check'));
    assert.ok(line !== undefined);
    assert.match(line, /npm run check/);
    assert.match(line, new RegExp(box.projectPath.replace(/[/\\]/g, '\\$&')));
  });

  // Задача 1.3 / Сценарий: «Группа объявлена в проектном конфиге»
  it('принимает project.spec в проектном конфиге и печатает значения в отчёте', () => {
    const box = sandbox({
      project:
        'project:\n  spec:\n    dir: openspec/changes\n    rules: .burnex/prompts/spec-rules.md\n    tool: openspec\n',
    });
    const resolved = resolveIn(box);
    assert.equal(resolved.config.project.spec.dir, 'openspec/changes');
    assert.equal(resolved.config.project.spec.rules, '.burnex/prompts/spec-rules.md');
    assert.equal(resolved.config.project.spec.tool, 'openspec');
    assert.equal(describeSource(resolved.provenance.get('project.spec.dir')!), box.projectPath);

    const lines = renderConfigReport(resolved);
    const line = lines.find((item) => item.startsWith('project.spec.tool'));
    assert.ok(line !== undefined);
    assert.match(line, /openspec/);
  });

  // Задача 1.3 / Сценарий: «Часть группы»
  it('принимает часть группы project.spec', () => {
    const box = sandbox({ project: 'project:\n  spec:\n    dir: openspec/changes\n' });
    const { config } = resolveIn(box);
    assert.equal(config.project.spec.dir, 'openspec/changes');
    assert.equal(config.project.spec.rules, undefined);
    assert.equal(config.project.spec.tool, undefined);
  });

  // Задача 1.3 / Сценарий: «Группа не объявлена»
  it('project.spec отсутствует, если не объявлен ни одним слоем', () => {
    const box = sandbox({});
    const { config } = resolveIn(box);
    assert.equal(config.project.spec.dir, undefined);
    assert.equal(config.project.spec.rules, undefined);
    assert.equal(config.project.spec.tool, undefined);
  });

  // Задача 1.2 / Сценарий: «Неизвестный ключ группы»
  it('отклоняет неизвестный ключ группы project.spec', () => {
    const box = sandbox({ project: 'project:\n  spec:\n    folder: openspec/changes\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  // Задача 1.1 / Сценарий: «Пустой каталог документов»
  it('отклоняет пустой project.spec.dir', () => {
    const box = sandbox({ project: 'project:\n  spec:\n    dir: "   "\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.spec.dir');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Задача 1.1 / Сценарий: «Абсолютный путь»
  it('отклоняет абсолютный путь project.spec.dir', () => {
    const box = sandbox({ project: 'project:\n  spec:\n    dir: /tmp/changes\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.spec.dir');
        return true;
      },
    );
  });

  // Задача 1.1 / Сценарий: «Выход за корень репозитория»
  it('отклоняет project.spec.rules с сегментом ..', () => {
    const box = sandbox({ project: 'project:\n  spec:\n    rules: "../rules.md"\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.spec.rules');
        return true;
      },
    );
  });

  // Задача 1.5 / Сценарий: «Команда проверки практики объявлена в проектном конфиге»
  it('принимает project.spec.check в проектном конфиге', () => {
    const box = sandbox({ project: 'project:\n  spec:\n    check: openspec validate "$SPEC_CHANGE" --strict\n' });
    const { config, provenance } = resolveIn(box);
    assert.equal(config.project.spec.check, 'openspec validate "$SPEC_CHANGE" --strict');
    assert.equal(describeSource(provenance.get('project.spec.check')!), box.projectPath);
  });

  // Задача 1.5 / Сценарий: «Ключ не объявлен»
  it('project.spec.check отсутствует, если не объявлен ни одним слоем', () => {
    const box = sandbox({ project: 'project:\n  spec:\n    dir: openspec/changes\n' });
    const { config } = resolveIn(box);
    assert.equal(config.project.spec.check, undefined);
  });

  // Задача 1.5 / Сценарий: «Пустая команда проверки практики»
  it('отклоняет пустой project.spec.check', () => {
    const box = sandbox({ project: 'project:\n  spec:\n    check: "   "\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.spec.check');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Задача 1.6 / Сценарий: «Команда практики в глобальном конфиге»
  it('отклоняет project.spec.check в глобальном конфиге той же диагностикой, что project.check', () => {
    const box = sandbox({ global: 'project:\n  spec:\n    check: make spec-check\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /project\.spec\.check/);
        assert.equal(error.file, box.globalPath);
        assert.match(error.hint ?? '', /\.burnex\/config\.yml/);
        return true;
      },
    );
  });

  it('печатает project.spec.check в отчёте burnex config рядом с spec.tool', () => {
    const box = sandbox({
      project: 'project:\n  spec:\n    tool: openspec\n    check: openspec validate "$SPEC_CHANGE" --strict\n',
    });
    const lines = renderConfigReport(resolveIn(box));
    const line = lines.find((item) => item.startsWith('project.spec.check'));
    assert.ok(line !== undefined);
    assert.match(line, /openspec validate/);
  });

  // Задача 1.5 / Сценарий: «Инструменты объявлены в проектном конфиге»
  it('принимает project.tools в проектном конфиге в объявленном порядке', () => {
    const box = sandbox({ project: 'project:\n  tools: [npm, npx, node]\n' });
    const { config, provenance } = resolveIn(box);
    assert.deepEqual(config.project.tools, ['npm', 'npx', 'node']);
    assert.equal(describeSource(provenance.get('project.tools')!), box.projectPath);
  });

  // Задача 1.5 / Сценарий: «Инструменты не объявлены»
  it('project.tools отсутствует, если не объявлен ни одним слоем', () => {
    const box = sandbox({});
    const { config } = resolveIn(box);
    assert.equal(config.project.tools, undefined);
  });

  // Задача 1.5 / Сценарий: «Пустой список»
  it('отклоняет пустой project.tools', () => {
    const box = sandbox({ project: 'project:\n  tools: []\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.tools');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Задача 1.5 / Сценарий: «Элемент из одних пробелов»
  it('отклоняет project.tools с пустым элементом', () => {
    const box = sandbox({ project: 'project:\n  tools: ["   "]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.tools.0');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Задача 1.5 / Сценарий: «Пробел внутри значения допущен»
  it('принимает имена инструментов с пробелом внутри значения', () => {
    const box = sandbox({ project: 'project:\n  tools: ["./gradlew", "npm run"]\n' });
    const { config } = resolveIn(box);
    assert.deepEqual(config.project.tools, ['./gradlew', 'npm run']);
  });

  // Задача 1.6 / Сценарий: «Инструменты в глобальном конфиге»
  it('отклоняет project.tools в глобальном конфиге теми же средствами, что project.check', () => {
    const box = sandbox({ global: 'project:\n  tools: [npm]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /project\.tools/);
        assert.equal(error.file, box.globalPath);
        assert.match(error.hint ?? '', /\.burnex\/config\.yml/);
        return true;
      },
    );
  });

  // Задача 1.7 / Сценарий: «Верхний слой заменяет список целиком»
  it('верхний слой заменяет project.tools целиком, не подмешивая нижний', () => {
    const box = sandbox({ project: 'project:\n  check: npm run check\n  tools: [npm, npx]\n' });
    const { config } = resolveIn(box, { 'project.tools': ['make'] });
    assert.deepEqual(config.project.tools, ['make']);
  });

  // Задача 1.7 / Сценарий: «Соседний ключ секции не затирается»
  it('project.tools, объявленный флагом, не затирает project.check из файла', () => {
    const box = sandbox({ project: 'project:\n  check: npm run check\n  tools: [npm, npx]\n' });
    const { config } = resolveIn(box, { 'project.tools': ['make'] });
    assert.equal(config.project.check, 'npm run check');
    assert.deepEqual(config.project.tools, ['make']);
  });

  // Задача 1.8 / Сценарий: «Отчёт печатает имена, а не счётчик»
  it('печатает project.tools в отчёте burnex config именами инструментов', () => {
    const box = sandbox({ project: 'project:\n  tools: [npm, npx, node]\n' });
    const lines = renderConfigReport(resolveIn(box));
    const line = lines.find((item) => item.startsWith('project.tools'));
    assert.ok(line !== undefined);
    assert.match(line, /npm, npx, node/);
    assert.doesNotMatch(line, /шаблон/);
    assert.match(line, new RegExp(box.projectPath.replace(/[/\\]/g, '\\$&')));
  });

  // Задача 1.5 / Сценарий: «Границы правок объявлены в проектном конфиге»
  it('принимает project.edit_paths в проектном конфиге в объявленном порядке', () => {
    const box = sandbox({ project: 'project:\n  edit_paths: [src/**, test/**, package.json]\n' });
    const { config, provenance } = resolveIn(box);
    assert.deepEqual(config.project.editPaths, ['src/**', 'test/**', 'package.json']);
    assert.equal(describeSource(provenance.get('project.edit_paths')!), box.projectPath);
  });

  // Задача 1.5 / Сценарий: «Границы не объявлены»
  it('project.edit_paths отсутствует, если не объявлен ни одним слоем', () => {
    const box = sandbox({});
    const { config } = resolveIn(box);
    assert.equal(config.project.editPaths, undefined);
  });

  // Задача 1.5 / Сценарий: «Пустой список»
  it('отклоняет пустой project.edit_paths', () => {
    const box = sandbox({ project: 'project:\n  edit_paths: []\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.edit_paths');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Задача 1.5 / Сценарий: «Элемент из одних пробелов»
  it('отклоняет project.edit_paths с элементом из пробелов', () => {
    const box = sandbox({ project: 'project:\n  edit_paths: ["   "]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.edit_paths.0');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Задача 1.5 / Сценарий: «Абсолютный путь»
  it('отклоняет абсолютный путь в project.edit_paths', () => {
    const box = sandbox({ project: 'project:\n  edit_paths: ["/etc/**"]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.edit_paths.0');
        return true;
      },
    );
  });

  // Задача 1.5 / Сценарий: «Выход за корень репозитория»
  it('отклоняет project.edit_paths с сегментом ..', () => {
    const box = sandbox({ project: 'project:\n  edit_paths: ["../other/**"]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.edit_paths.0');
        return true;
      },
    );
  });

  // Задача 1.5 / Сценарий: «Шаблоны глоба и обычные пути допущены как есть»
  it('принимает project.edit_paths с шаблонами глоба и обычными путями', () => {
    const box = sandbox({ project: 'project:\n  edit_paths: ["cmd/**", "go.mod"]\n' });
    const { config } = resolveIn(box);
    assert.deepEqual(config.project.editPaths, ['cmd/**', 'go.mod']);
  });

  // Задача 1.6 / Сценарий: «Границы правок в глобальном конфиге»
  it('отклоняет project.edit_paths в глобальном конфиге теми же средствами, что project.check', () => {
    const box = sandbox({ global: 'project:\n  edit_paths: [src/**]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /project\.edit_paths/);
        assert.equal(error.file, box.globalPath);
        assert.match(error.hint ?? '', /\.burnex\/config\.yml/);
        return true;
      },
    );
  });

  // Задача 1.7 / Сценарий: «Верхний слой заменяет список целиком»
  it('верхний слой заменяет project.edit_paths целиком, не подмешивая нижний', () => {
    const box = sandbox({ project: 'project:\n  edit_paths: [src/**, test/**]\n' });
    const { config } = resolveIn(box, { 'project.edit_paths': ['cmd/**'] });
    assert.deepEqual(config.project.editPaths, ['cmd/**']);
  });

  // Задача 1.7 / Сценарий: «Соседний ключ секции, объявленный другим слоем, не затирается»
  it('project.check из конфигурации и project.edit_paths из другого слоя действуют оба', () => {
    const box = sandbox({ project: 'project:\n  check: npm run check\n' });
    const { config } = resolveIn(box, { 'project.edit_paths': ['src/**'] });
    assert.equal(config.project.check, 'npm run check');
    assert.deepEqual(config.project.editPaths, ['src/**']);
  });

  // Задача 1.8 / Сценарий: «Отчёт печатает пути, а не счётчик»
  it('печатает project.edit_paths в отчёте burnex config составом путей', () => {
    const box = sandbox({ project: 'project:\n  edit_paths: [src/**, test/**, package.json]\n' });
    const lines = renderConfigReport(resolveIn(box));
    const line = lines.find((item) => item.startsWith('project.edit_paths'));
    assert.ok(line !== undefined);
    assert.match(line, /src\/\*\*, test\/\*\*, package\.json/);
    assert.doesNotMatch(line, /шаблон/);
    assert.match(line, new RegExp(box.projectPath.replace(/[/\\]/g, '\\$&')));
  });

  // Задача 1.7 / Сценарий: «Объявление в проектном конфиге»
  it('принимает project.nested_repos в проектном конфиге в каноническом составе', () => {
    const box = sandbox({ project: 'project:\n  nested_repos: [public-site, vendor/sdk]\n' });
    const { config, provenance } = resolveIn(box);
    assert.deepEqual(config.project.nestedRepos, ['public-site', 'vendor/sdk']);
    assert.equal(describeSource(provenance.get('project.nested_repos')!), box.projectPath);
  });

  // Задача 1.3 / Сценарий: «Хвостовой разделитель нормализуется, порядок канонический»
  it('нормализует project.nested_repos: хвостовой разделитель и порядок', () => {
    const box = sandbox({
      project: 'project:\n  nested_repos: ["public-site/", "vendor/sdk"]\n',
    });
    const { config } = resolveIn(box);
    assert.deepEqual(config.project.nestedRepos, ['public-site', 'vendor/sdk']);
  });

  // Задача 2.1 / Сценарий: «Повтор каталога в составе» — теперь отказ, а не тихий дубликат
  it('отклоняет повтор каталога в project.nested_repos, называя каталог', () => {
    const box = sandbox({
      project: 'project:\n  nested_repos: ["public-site/", "public-site", "vendor/sdk"]\n',
    });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /public-site/);
        assert.equal(error.at, 'project.nested_repos');
        return true;
      },
    );
  });

  // Задача 1.7 / Сценарий: «Ключ не объявлен»
  it('project.nested_repos отсутствует, если не объявлен ни одним слоем', () => {
    const box = sandbox({});
    const { config } = resolveIn(box);
    assert.equal(config.project.nestedRepos, undefined);
  });

  // Задача 1.7 / Сценарий: «Пустой список»
  it('отклоняет пустой project.nested_repos', () => {
    const box = sandbox({ project: 'project:\n  nested_repos: []\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.nested_repos');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Задача 1.7 / Сценарий: «Элемент из одних пробелов»
  it('отклоняет project.nested_repos с элементом из пробелов', () => {
    const box = sandbox({ project: 'project:\n  nested_repos: ["  "]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.nested_repos.0');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Задача 1.7 / Сценарий: «Абсолютный путь»
  it('отклоняет абсолютный путь в project.nested_repos', () => {
    const box = sandbox({ project: 'project:\n  nested_repos: ["/srv/site"]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.nested_repos.0');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  // Задача 1.7 / Сценарий: «Выход за корень репозитория»
  it('отклоняет project.nested_repos с сегментом ..', () => {
    const box = sandbox({ project: 'project:\n  nested_repos: ["../site"]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.nested_repos.0');
        return true;
      },
    );
  });

  // Задача 1.7 / Сценарий: «Шаблон глоба отклонён»
  it('отклоняет project.nested_repos с символом шаблона глоба *', () => {
    const box = sandbox({ project: 'project:\n  nested_repos: ["site/*"]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.nested_repos.0');
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  it('отклоняет project.nested_repos с шаблоном глоба **', () => {
    const box = sandbox({ project: 'project:\n  nested_repos: ["site/**"]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.nested_repos.0');
        return true;
      },
    );
  });

  // Задача 1.8 / Сценарий: «Объявление в глобальном конфиге»
  it('отклоняет project.nested_repos в глобальном конфиге теми же средствами, что project.check', () => {
    const box = sandbox({ global: 'project:\n  nested_repos: [public-site]\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /project\.nested_repos/);
        assert.equal(error.file, box.globalPath);
        assert.match(error.hint ?? '', /\.burnex\/config\.yml/);
        return true;
      },
    );
  });

  // Задача 1.9 / Сценарий: «Отчёт печатает имена, а не счётчик»
  it('печатает project.nested_repos в отчёте burnex config именами каталогов', () => {
    const box = sandbox({ project: 'project:\n  nested_repos: [public-site, vendor/sdk]\n' });
    const lines = renderConfigReport(resolveIn(box));
    const line = lines.find((item) => item.startsWith('project.nested_repos'));
    assert.ok(line !== undefined);
    assert.match(line, /public-site, vendor\/sdk/);
    assert.doesNotMatch(line, /шаблон/);
    assert.match(line, new RegExp(box.projectPath.replace(/[/\\]/g, '\\$&')));
  });
});

describe('stepcast-configuration: объектная форма project.nested_repos', () => {
  const OBJECT_ITEM =
    'project:\n  nested_repos:\n    - dir: backend\n      check: "./gradlew check"\n      spec:\n        dir: docs/changes\n        rules: docs/spec-rules.md\n        tool: openspec\n        check: make spec-check\n';

  it('разбирается, а состав дерева содержит каталог наравне со строковой формой', () => {
    const box = sandbox({ project: OBJECT_ITEM });
    const { config } = resolveIn(box);
    assert.deepEqual(config.project.nestedRepos, ['backend']);
  });

  it('объявления доступны картой по каталогу', () => {
    const box = sandbox({ project: OBJECT_ITEM });
    const { config } = resolveIn(box);
    const declaration = config.project.nestedRepoDeclarations?.get('backend');
    assert.ok(declaration !== undefined);
    assert.equal(declaration.check, './gradlew check');
    assert.deepEqual(declaration.spec, {
      dir: 'docs/changes',
      rules: 'docs/spec-rules.md',
      tool: 'openspec',
      check: 'make spec-check',
    });
  });

  it('строковая форма не несёт объявлений: карта не содержит записи для неё', () => {
    const box = sandbox({ project: 'project:\n  nested_repos: [public-site]\n' });
    const { config } = resolveIn(box);
    assert.equal(config.project.nestedRepoDeclarations?.has('public-site'), false);
  });

  it('обе формы в одном составе — каждый читает своё', () => {
    const box = sandbox({
      project:
        'project:\n  nested_repos:\n    - public-site\n    - dir: backend\n      check: "./gradlew check"\n',
    });
    const { config } = resolveIn(box);
    assert.deepEqual(config.project.nestedRepos, ['backend', 'public-site']);
    assert.equal(config.project.nestedRepoDeclarations?.has('public-site'), false);
    assert.equal(config.project.nestedRepoDeclarations?.get('backend')?.check, './gradlew check');
  });

  // Сценарий: «Элемент без каталога»
  it('отклоняет объект без dir', () => {
    const box = sandbox({ project: 'project:\n  nested_repos:\n    - check: npm run check\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.at ?? '', /dir/);
        return true;
      },
    );
  });

  it('отклоняет объект с пустым dir', () => {
    const box = sandbox({ project: 'project:\n  nested_repos:\n    - dir: ""\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  // Сценарий: «Недопустимые значения объявлений» — та же диагностика, что у project.check/project.spec
  it('отклоняет пустой check той же диагностикой, что project.check', () => {
    const box = sandbox({ project: 'project:\n  nested_repos:\n    - dir: backend\n      check: "   "\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.at ?? '', /check/);
        assert.match(error.message, /длина строки должна быть не меньше 1/);
        return true;
      },
    );
  });

  it('отклоняет абсолютный путь practice.spec.dir той же диагностикой, что project.spec.dir', () => {
    const box = sandbox({
      project: 'project:\n  nested_repos:\n    - dir: backend\n      spec:\n        dir: /abs/path\n',
    });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.at ?? '', /spec\.dir/);
        assert.match(error.message, /относительный путь/);
        return true;
      },
    );
  });

  it('отклоняет символ шаблона глоба в dir объектной формы', () => {
    const box = sandbox({ project: 'project:\n  nested_repos:\n    - dir: "backend/*"\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  // Сценарий: «Повтор каталога в составе» — в любых формах
  it('отклоняет повтор каталога между строковой и объектной формами', () => {
    const box = sandbox({
      project: 'project:\n  nested_repos:\n    - backend\n    - dir: backend\n      check: npm run check\n',
    });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /backend/);
        return true;
      },
    );
  });

  it('печатает объявление вложенного репозитория в отчёте burnex config', () => {
    const box = sandbox({ project: OBJECT_ITEM });
    const lines = renderConfigReport(resolveIn(box));
    const line = lines.find((item) => item.startsWith('project.nested_repos'));
    assert.ok(line !== undefined);
    assert.match(line, /backend/);
    assert.match(line, /gradlew check/);
    assert.match(line, /docs\/changes/);
    assert.match(line, /spec\.check: make spec-check/);
  });
});

describe('stepcast-configuration: модель относительного пути репозитория', () => {
  // Задача 1.1
  it('принимает непустой относительный путь', () => {
    assert.equal(RelativeRepoPathSchema.safeParse('openspec/changes').success, true);
  });

  it('отклоняет пустую строку', () => {
    assert.equal(RelativeRepoPathSchema.safeParse('').success, false);
  });

  it('отклоняет строку из пробелов', () => {
    assert.equal(RelativeRepoPathSchema.safeParse('   ').success, false);
  });

  it('отклоняет абсолютный путь', () => {
    assert.equal(RelativeRepoPathSchema.safeParse('/tmp/changes').success, false);
  });

  it('отклоняет путь с сегментом ..', () => {
    assert.equal(RelativeRepoPathSchema.safeParse('../changes').success, false);
  });
});

describe('stepcast-configuration: RawSpecSchema', () => {
  // Задача 1.2
  it('принимает полную группу', () => {
    const result = RawSpecSchema.safeParse({
      dir: 'openspec/changes',
      rules: '.burnex/prompts/spec-rules.md',
      tool: 'openspec',
      check: 'openspec validate "$SPEC_CHANGE" --strict',
    });
    assert.equal(result.success, true);
  });

  it('принимает любую часть группы', () => {
    assert.equal(RawSpecSchema.safeParse({ dir: 'openspec/changes' }).success, true);
    assert.equal(RawSpecSchema.safeParse({}).success, true);
  });

  it('отклоняет неизвестный ключ группы', () => {
    assert.equal(RawSpecSchema.safeParse({ folder: 'openspec/changes' }).success, false);
  });
});

describe('stepcast-configuration: запрет глобального слоя на вложенных ключах', () => {
  // Задача 2.1
  it('project.** ловит ключ первого уровня и вложенный, не ловит соседнюю секцию', () => {
    assert.equal(matchesKeyPattern('project.check', 'project.**'), true);
    assert.equal(matchesKeyPattern('project.spec.dir', 'project.**'), true);
    assert.equal(matchesKeyPattern('project.spec.check', 'project.**'), true);
    assert.equal(matchesKeyPattern('defaults.model', 'project.**'), false);
  });

  it('отклоняет форму ** посередине шаблона', () => {
    assert.throws(() => matchesKeyPattern('project.spec.dir', 'project.**.dir'));
  });

  // Задача 2.2 / Сценарий: «Вложенный ключ в глобальном конфиге»
  it('отклоняет project.spec.dir в глобальном конфиге, называя ключ и .burnex/config.yml', () => {
    const box = sandbox({ global: 'project:\n  spec:\n    dir: openspec/changes\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /project\.spec\.dir/);
        assert.equal(error.file, box.globalPath);
        assert.match(error.hint ?? '', /\.burnex\/config\.yml/);
        return true;
      },
    );
  });

  // Задача 2.2 / Сценарий: «Ключ первого уровня по-прежнему отклоняется»
  it('по-прежнему отклоняет project.check в глобальном конфиге', () => {
    const box = sandbox({ global: 'project:\n  check: npm run check\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /project\.check/);
        return true;
      },
    );
  });

  // Задача 2.2 / Сценарий: «Проектный конфиг не ограничен запретом»
  it('принимает project.spec.dir в проектном конфиге', () => {
    const box = sandbox({ project: 'project:\n  spec:\n    dir: docs/changes\n' });
    assert.doesNotThrow(() => resolveIn(box));
  });

  // Задача 2.2 / Сценарий: «Соседняя секция не задета шаблоном»
  it('не задевает соседнюю секцию defaults в глобальном конфиге', () => {
    const box = sandbox({ global: 'defaults:\n  model: sonnet\n' });
    assert.doesNotThrow(() => resolveIn(box));
  });
});

describe('stepcast-configuration: project.proposals — режим доставки правки кабинета', () => {
  // Сценарий: «Проект объявил прямую запись»
  it('принимает project.proposals: direct в проектном конфиге', () => {
    const box = sandbox({ project: 'project:\n  proposals: direct\n' });
    const { config } = resolveIn(box);
    assert.equal(config.project.proposals, 'direct');
  });

  // Сценарий: «Умолчание»
  it('умолчание — queue, если ключ не объявлен ни одним слоем', () => {
    const box = sandbox({});
    const { config } = resolveIn(box);
    assert.equal(config.project.proposals, 'queue');
  });

  // Сценарий: «Ключ в машинном конфиге»
  it('отклоняет project.proposals в глобальном конфиге тем же правилом, что и project.check', () => {
    const box = sandbox({ global: 'project:\n  proposals: direct\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /project\.proposals/);
        assert.equal(error.file, box.globalPath);
        return true;
      },
    );
  });

  // Сценарий: «Негодное значение»
  it('отклоняет значение вне queue и direct, перечисляя допустимые', () => {
    const box = sandbox({ project: 'project:\n  proposals: sometimes\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /queue/);
        assert.match(error.message, /direct/);
        return true;
      },
    );
  });
});

describe('stepcast-configuration: практика памяти', () => {
  // Задача 1.5 / Сценарий: «Объявлен встроенный источник»
  it('разрешает provider, dir и rules из проектного конфига', () => {
    const box = sandbox({
      project:
        'project:\n  knowledge:\n    provider: fs\n    dir: knowledge\n    rules: .burnex/prompts/knowledge-rules.md\n',
    });
    const { config } = resolveIn(box);
    assert.equal(config.project.knowledge.provider, 'fs');
    assert.equal(config.project.knowledge.dir, 'knowledge');
    assert.equal(config.project.knowledge.rules, '.burnex/prompts/knowledge-rules.md');
  });

  // Задача 1.5: величины несут встроенные умолчания, в отличие от provider и dir.
  //
  // Задача 1.8 / Сценарий: «Умолчания пределов»
  it('даёт величинам встроенные умолчания, а провайдеру и каталогу — нет', () => {
    const { config } = resolveIn(sandbox({}));
    assert.equal(config.project.knowledge.provider, undefined);
    assert.equal(config.project.knowledge.dir, undefined);
    assert.equal(config.project.knowledge.indexMaxTokens, 2000);
    assert.equal(config.project.knowledge.specIndexMaxTokens, 2000);
    assert.equal(config.project.knowledge.unitMaxTokens, 1000);
    assert.equal(config.project.knowledge.staleAfterMs, 14 * 24 * 60 * 60 * 1000);
    assert.equal(config.project.knowledge.timeoutMs, 10_000);
  });

  // Задача 1.8 / Сценарий: «Объявлен только предел производной части»
  it('объявление spec_index_max_tokens не меняет действующее значение index_max_tokens', () => {
    const box = sandbox({
      project: 'project:\n  knowledge:\n    spec_index_max_tokens: 6k\n',
    });
    const { config } = resolveIn(box);
    assert.equal(config.project.knowledge.specIndexMaxTokens, 6000);
    assert.equal(config.project.knowledge.indexMaxTokens, 2000);
  });

  // Задача 1.8: пределы независимы друг от друга в обе стороны.
  it('объявление unit_max_tokens не меняет действующие значения двух других пределов', () => {
    const box = sandbox({
      project: 'project:\n  knowledge:\n    unit_max_tokens: 3k\n',
    });
    const { config } = resolveIn(box);
    assert.equal(config.project.knowledge.unitMaxTokens, 3000);
    assert.equal(config.project.knowledge.indexMaxTokens, 2000);
    assert.equal(config.project.knowledge.specIndexMaxTokens, 2000);
  });

  // Задача 1.5 / Сценарий: «Провайдер cmd без команды»
  it('отклоняет provider: cmd без команды', () => {
    const box = sandbox({ project: 'project:\n  knowledge:\n    provider: cmd\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /без команды/);
        assert.equal(error.at, 'project.knowledge.command');
        return true;
      },
    );
  });

  it('отклоняет provider: fs без каталога', () => {
    const box = sandbox({ project: 'project:\n  knowledge:\n    provider: fs\n' });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.equal(error.at, 'project.knowledge.dir');
        return true;
      },
    );
  });

  // Задача 1.5 / Сценарий: «Объявление в глобальном конфиге»
  it('отклоняет project.knowledge в глобальном конфиге', () => {
    const box = sandbox({
      global: 'project:\n  knowledge:\n    provider: fs\n    dir: knowledge\n',
    });
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /project\.knowledge/);
        assert.equal(error.file, box.globalPath);
        return true;
      },
    );
  });

  // Задача 1.5 / Сценарий: «Абсолютный путь отклонён»
  it('отклоняет абсолютный dir той же моделью, что project.spec.dir', () => {
    const box = sandbox({
      project: 'project:\n  knowledge:\n    provider: fs\n    dir: /var/knowledge\n',
    });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  it('отклоняет неизвестный ключ секции', () => {
    const box = sandbox({ project: 'project:\n  knowledge:\n    source: fs\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });
});

describe('stepcast-configuration: таблица раннеров', () => {
  // Сценарий: «Встроенная таблица есть без всякой конфигурации»
  it('встроенная таблица содержит node, node-ts, python3 и sh', () => {
    const box = sandbox({});
    const { config, provenance } = resolveIn(box);
    assert.deepEqual(config.runners.node, {
      command: ['node'],
      extensions: ['.js', '.mjs', '.cjs'],
      wrapper: 'burnex:step',
    });
    assert.deepEqual(config.runners['node-ts'], {
      command: ['node', '--experimental-strip-types'],
      extensions: ['.ts', '.mts'],
      wrapper: 'burnex:step',
    });
    assert.deepEqual(config.runners.python3, { command: ['python3'], extensions: ['.py'] });
    assert.deepEqual(config.runners.sh, { command: ['sh'], extensions: ['.sh'] });
    assert.equal(describeSource(provenance.get('runners.python3.command')!), 'встроенное умолчание');
  });

  // Сценарий: «Встроенные раннеры Node несут обёртку»
  it('python3 и sh обёртки не несут, node и node-ts несут burnex:step', () => {
    const box = sandbox({});
    const { config } = resolveIn(box);
    assert.equal(config.runners.node!.wrapper, 'burnex:step');
    assert.equal(config.runners['node-ts']!.wrapper, 'burnex:step');
    assert.equal(config.runners.python3!.wrapper, undefined);
    assert.equal(config.runners.sh!.wrapper, undefined);
  });

  // Сценарий: «Обёртка снимается значением none»
  it('wrapper: none снимает унаследованную обёртку у переопределённого node', () => {
    const box = sandbox({
      project: 'runners:\n  node:\n    command: [bun]\n    wrapper: none\n',
    });
    const { config } = resolveIn(box);
    assert.deepEqual(config.runners.node, { command: ['bun'], extensions: ['.js', '.mjs', '.cjs'] });
  });

  // Сценарий: «Своя обёртка у своего раннера» — форма пути принимается без
  // разбора здесь: полное разрешение (слои script) — дело `expand.ts`.
  it('путь у wrapper принимается разбором конфигурации как есть', () => {
    const box = sandbox({
      project: 'runners:\n  deno:\n    command: [deno, run]\n    wrapper: ./tools/deno-step.ts\n',
    });
    const { config } = resolveIn(box);
    assert.equal(config.runners.deno!.wrapper, './tools/deno-step.ts');
  });

  // Сценарий: «Неизвестная поставляемая обёртка»
  it('неизвестное имя burnex:<имя> у wrapper — отказ с перечнем поставляемых', () => {
    const box = sandbox({
      project: 'runners:\n  deno:\n    command: [deno, run]\n    wrapper: "burnex:нет-такой"\n',
    });
    assert.throws(() => resolveIn(box), (error: unknown) => {
      assert.ok(error instanceof BurnexError);
      assert.match(error.message, /burnex:нет-такой/);
      assert.match(error.message, /пакетом burnex/);
      assert.equal(error.at, 'runners.deno.wrapper');
      return true;
    });
  });

  it('burnex config печатает действующий wrapper значением', () => {
    const box = sandbox({});
    const lines = renderConfigReport(resolveIn(box));
    const wrapper = lines.find((line) => line.startsWith('runners.node.wrapper'));
    assert.match(wrapper ?? '', /burnex:step/);
    assert.equal(
      lines.find((line) => line.startsWith('runners.python3.wrapper')),
      undefined,
    );
  });

  // Сценарий: «Проект пополняет таблицу»
  it('проектный конфиг пополняет таблицу своей записью', () => {
    const box = sandbox({
      project: 'runners:\n  uv:\n    command: [uv, run, --script]\n    extensions: [".py"]\n',
    });
    const { config, provenance } = resolveIn(box);
    assert.deepEqual(config.runners.uv, { command: ['uv', 'run', '--script'], extensions: ['.py'] });
    assert.ok('python3' in config.runners);
    assert.equal(describeSource(provenance.get('runners.uv.command')!), box.projectPath);
  });

  // Сценарий: «Слияние по листьям»
  it('домашняя запись, назвавшая только command, сохраняет встроенные extensions', () => {
    const box = sandbox({ global: 'runners:\n  python3:\n    command: [python3.12]\n' });
    const { config } = resolveIn(box);
    assert.deepEqual(config.runners.python3, { command: ['python3.12'], extensions: ['.py'] });
  });

  // Сценарий: «Слияние по листьям» — то же в обратную сторону
  it('домашняя запись, назвавшая только extensions, сохраняет встроенную command', () => {
    const box = sandbox({ global: 'runners:\n  python3:\n    extensions: [".py", ".py3"]\n' });
    const { config, provenance } = resolveIn(box);
    assert.deepEqual(config.runners.python3, { command: ['python3'], extensions: ['.py', '.py3'] });
    assert.equal(config.runnersByExtension.get('.py3'), 'python3');
    assert.equal(describeSource(provenance.get('runners.python3.command')!), 'встроенное умолчание');
  });

  // Сценарий: «Запись без команды»
  it('раннер, ни в одном слое не назвавший command, — отказ разбора с его именем', () => {
    const box = sandbox({ project: 'runners:\n  uv:\n    extensions: [".uv"]\n' });
    assert.throws(() => resolveIn(box), (error: unknown) => {
      assert.ok(error instanceof BurnexError);
      assert.match(error.message, /uv/);
      assert.equal(error.at, 'runners.uv.command');
      return true;
    });
  });

  // Та же проверка — единственное, что стоит между неполной записью из
  // умолчаний плагина (схему файлов они не проходят) и запуском файла напрямую.
  it('неполная запись из умолчаний плагина отказывает так же', () => {
    const box = sandbox({});
    assert.throws(
      () =>
        resolveConfig({
          cwd: box.cwd,
          home: box.home,
          globalPath: box.globalPath,
          projectPath: box.projectPath,
          pluginDefaults: [{ plugin: 'p', values: { runners: { bun: { extensions: ['.bun'] } } } }],
        }),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /bun/);
        return true;
      },
    );
  });

  // Сценарий: «Форма записи проверяется»
  it('отклоняет command строкой', () => {
    const box = sandbox({ project: 'runners:\n  uv:\n    command: "uv run"\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  it('отклоняет расширение без точки', () => {
    const box = sandbox({ project: 'runners:\n  uv:\n    command: [uv]\n    extensions: ["py"]\n' });
    assert.throws(() => resolveIn(box), BurnexError);
  });

  // Сценарий: «Встроенная таблица есть без всякой конфигурации» — отчёт
  // называет действующую команду и расширения, а не их количество: иначе
  // единственная команда, отвечающая на вопрос «чем исполнится .py», ответа
  // не даёт, и происхождение перехваченного расширения не с чем сверить.
  it('burnex config печатает команду раннера и его расширения значениями', () => {
    const box = sandbox({
      project: 'runners:\n  uv:\n    command: [uv, run, --script]\n    extensions: [".py"]\n',
    });
    const lines = renderConfigReport(resolveIn(box));

    const command = lines.find((line) => line.startsWith('runners.node-ts.command'));
    assert.match(command ?? '', /node --experimental-strip-types/);
    assert.match(command ?? '', /встроенное умолчание/);

    const extensions = lines.find((line) => line.startsWith('runners.node.extensions'));
    assert.match(extensions ?? '', /\.js, \.mjs, \.cjs/);

    const overridden = lines.find((line) => line.startsWith('runners.uv.extensions'));
    assert.match(overridden ?? '', /\.py/);
    assert.match(overridden ?? '', new RegExp(box.projectPath.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')));

    assert.deepEqual(lines.filter((line) => line.startsWith('runners.') && /шаблонов/.test(line)), []);
  });

  // Сценарий: «Проект перехватывает расширение»
  it('расширение, названное проектным конфигом, перехватывает его у встроенной записи', () => {
    const box = sandbox({
      project: 'runners:\n  uv:\n    command: [uv, run, --script]\n    extensions: [".py"]\n',
    });
    const { config } = resolveIn(box);
    assert.equal(config.runnersByExtension.get('.py'), 'uv');
  });

  // Сценарий: «Спор внутри одного слоя»
  it('два раннера одного слоя с одним расширением — отказ с обоими именами', () => {
    const box = sandbox({
      project:
        'runners:\n' +
        '  uv:\n    command: [uv, run, --script]\n    extensions: [".py"]\n' +
        '  rye:\n    command: [rye, run]\n    extensions: [".py"]\n',
    });
    assert.throws(() => resolveIn(box), (error: unknown) => {
      assert.ok(error instanceof BurnexError);
      assert.match(error.message, /rye/);
      assert.match(error.message, /uv/);
      return true;
    });
  });
});

describe('backends.<id>.credentials', () => {
  const KEYCHAIN = `      OPENAI_API_KEY:
        provider: keychain
        service: api.openai.com
        account: alice
`;

  it('глобальный слой: запись разбирается в провайдера и параметры, каталог конфига сохранён', () => {
    const box = sandbox({ global: `backends:\n  codex:\n    credentials:\n${KEYCHAIN}` });
    const { config } = resolveIn(box);

    assert.deepEqual(config.backends.codex?.credentials, {
      OPENAI_API_KEY: { provider: 'keychain', params: { service: 'api.openai.com', account: 'alice' } },
    });
    assert.equal(config.globalConfigDir, join(box.home, '.burnex'));
  });

  it('проектный конфиг отклоняет credentials: путь ключа и файл', () => {
    const box = sandbox({ project: `backends:\n  claude:\n    credentials:\n${KEYCHAIN}` });

    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /допустим только в глобальной конфигурации/);
        assert.match(error.message, /backends\.claude\.credentials\.OPENAI_API_KEY/);
        assert.equal(error.file, box.projectPath);
        return true;
      },
    );
  });

  it('умолчания плагина отклоняют credentials с путём ключа и именем плагина', () => {
    const box = sandbox({});

    assert.throws(
      () =>
        resolveConfig({
          cwd: box.cwd,
          home: box.home,
          globalPath: box.globalPath,
          projectPath: box.projectPath,
          pluginDefaults: [
            {
              plugin: 'вендор',
              file: '/модули/вендор.js',
              values: {
                backends: {
                  codex: { credentials: { OPENAI_API_KEY: { provider: 'keychain', service: 's', account: 'a' } } },
                },
              },
            },
          ],
        }),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /вендор/);
        assert.equal(error.file, '/модули/вендор.js');
        assert.match(error.message, /backends\.codex\.credentials\.OPENAI_API_KEY/);
        return true;
      },
    );
  });

  it('одно имя в credentials и в env бэкенда: отказ с именем переменной', () => {
    const box = sandbox({
      global: `backends:\n  codex:\n    env:\n      OPENAI_API_KEY: литерал\n    credentials:\n${KEYCHAIN}`,
    });

    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /OPENAI_API_KEY/);
        assert.equal(error.at, 'backends.codex.credentials.OPENAI_API_KEY');
        return true;
      },
    );
  });

  for (const [name, variable] of [
    ['строчные буквы', 'openai_key'],
    ['цифра первой', '1KEY'],
    ['префикс BURNEX_', 'BURNEX_TOKEN'],
    ['прежний префикс STEPCAST_', 'STEPCAST_TOKEN'],
  ] as const) {
    it(`недопустимое имя переменной (${name}) отклоняется разбором`, () => {
      const box = sandbox({
        global: `backends:\n  codex:\n    credentials:\n      ${variable}:\n        provider: keychain\n`,
      });
      assert.throws(
        () => resolveIn(box),
        (error: unknown) => {
          assert.ok(error instanceof BurnexError);
          assert.match(error.message, /схеме/);
          assert.match(error.at ?? '', /^backends\.codex\.credentials/);
          return true;
        },
      );
    });
  }

  it('опубликованная схема отклоняет те же имена, что и разбор', () => {
    const schema = JSON.parse(
      readFileSync(fileURLToPath(new URL('../../schema/config.schema.json', import.meta.url)), 'utf8'),
    ) as object;
    const validate = new Ajv2020({ strict: false }).compile(schema);
    const document = (variable: string) => ({
      backends: { codex: { credentials: { [variable]: { provider: 'keychain' } } } },
    });

    assert.equal(validate(document('OPENAI_API_KEY')), true, JSON.stringify(validate.errors));
    for (const variable of ['openai_key', '1KEY', 'BURNEX_TOKEN', 'STEPCAST_TOKEN']) {
      assert.equal(validate(document(variable)), false, variable);
    }
  });

  it('запись без provider отклоняется разбором', () => {
    const box = sandbox({
      global: `backends:\n  codex:\n    credentials:\n      OPENAI_API_KEY:\n        service: s\n`,
    });
    assert.throws(() => resolveIn(box), BurnexError);
  });
});

describe('stepcast-configuration: pipeline_agents, step_agents и agent_policy', () => {
  const rejects = (box: Sandbox, at: RegExp) =>
    assert.throws(
      () => resolveIn(box),
      (error: unknown) => {
        assert.ok(error instanceof BurnexError);
        assert.match(error.message, /схеме/);
        assert.match(error.at ?? '', at);
        assert.ok(error.file !== undefined);
        return true;
      },
    );

  it('запись пайплайна принимается, отчёт называет файл источником листа', () => {
    const box = sandbox({
      global: 'pipeline_agents:\n  self-improve: { agent: codex, model_tier: deep }\n',
    });
    const { config, provenance } = resolveIn(box);
    assert.deepEqual(config.pipelineAgents['self-improve'], {
      agent: { value: 'codex', file: box.globalPath },
      modelTier: { value: 'deep', file: box.globalPath },
    });
    assert.equal(describeSource(provenance.get('pipeline_agents.self-improve.agent')!), box.globalPath);

    const report = renderConfigReport(resolveIn(box)).join('\n');
    assert.match(report, new RegExp(`pipeline_agents\\.self-improve\\.agent\\s+codex\\s+${box.globalPath}`));
  });

  it('запись шага разбирается в три уровня', () => {
    const box = sandbox({
      global: 'step_agents:\n  p:\n    implement:\n      code: { model: sonnet, effort: high }\n',
    });
    const { config } = resolveIn(box);
    assert.equal(config.stepAgents.p?.implement?.code?.model?.value, 'sonnet');
    assert.equal(config.stepAgents.p?.implement?.code?.effort?.value, 'high');
  });

  it('model вместе с model_tier отклоняется с путём записи', () => {
    rejects(
      sandbox({ global: 'step_agents:\n  p:\n    implement:\n      code: { model: sonnet, model_tier: fast }\n' }),
      /^step_agents\.p\.implement\.code/,
    );
  });

  it('пустая запись отклоняется', () => {
    rejects(sandbox({ project: 'pipeline_agents:\n  p: {}\n' }), /^pipeline_agents\.p/);
  });

  it('неизвестное поле записи отклоняется', () => {
    rejects(sandbox({ project: 'pipeline_agents:\n  p: { agnet: codex }\n' }), /^pipeline_agents\.p/);
  });

  it('ключ записи с точкой отклоняется: слияние идёт по точечным путям', () => {
    rejects(sandbox({ project: 'pipeline_agents:\n  "a.b": { agent: codex }\n' }), /^pipeline_agents/);
  });

  it('agent_policy по умолчанию force, источник — встроенное умолчание', () => {
    const { config, provenance } = resolveIn(sandbox({}));
    assert.equal(config.agentPolicy, 'force');
    assert.equal(describeSource(provenance.get('agent_policy')!), 'встроенное умолчание');
  });

  it('agent_policy: always отклоняется с ключом', () => {
    rejects(sandbox({ global: 'agent_policy: always\n' }), /^agent_policy/);
  });

  it('проектный файл перекрывает agent_policy глобального', () => {
    const box = sandbox({ global: 'agent_policy: fallback\n', project: 'agent_policy: force\n' });
    assert.equal(resolveIn(box).config.agentPolicy, 'force');
    assert.equal(resolveIn(sandbox({ global: 'agent_policy: fallback\n' })).config.agentPolicy, 'fallback');
  });

  it('слои сливаются по листьям, у каждого листа свой файл', () => {
    const box = sandbox({
      global: 'pipeline_agents:\n  p: { agent: codex, effort: high }\n',
      project: 'pipeline_agents:\n  p: { agent: claude }\n',
    });
    assert.deepEqual(resolveIn(box).config.pipelineAgents.p, {
      agent: { value: 'claude', file: box.projectPath },
      effort: { value: 'high', file: box.globalPath },
    });
  });

  it('выбор модели ближнего слоя снимает выбор дальнего: слой берётся целиком', () => {
    const box = sandbox({
      global: 'pipeline_agents:\n  p: { model_tier: deep }\n',
      project: 'pipeline_agents:\n  p: { model: sonnet }\n',
    });
    const entry = resolveIn(box).config.pipelineAgents.p;
    assert.equal(entry?.model?.value, 'sonnet');
    assert.equal(entry?.modelTier, undefined);

    const reverse = sandbox({
      global: 'pipeline_agents:\n  p: { model: sonnet }\n',
      project: 'pipeline_agents:\n  p: { model_tier: deep }\n',
    });
    const other = resolveIn(reverse).config.pipelineAgents.p;
    assert.equal(other?.modelTier?.value, 'deep');
    assert.equal(other?.model, undefined);
  });

  describe('опубликованная схема', () => {
    const schema = JSON.parse(
      readFileSync(fileURLToPath(new URL('../../schema/config.schema.json', import.meta.url)), 'utf8'),
    ) as object;
    const validate = new Ajv2020({ strict: false }).compile(schema);

    it('принимает допустимые записи и политику', () => {
      const pipeline = { agent_policy: 'fallback', pipeline_agents: { p: { agent: 'codex', model_tier: 'deep' } } };
      const step = { step_agents: { p: { implement: { code: { model: 'sonnet', effort: 'high' } } } } };
      assert.equal(validate(pipeline), true, JSON.stringify(validate.errors));
      assert.equal(validate(step), true, JSON.stringify(validate.errors));
    });

    it('model вместе с model_tier, пустая запись и чужая политика отклоняются', () => {
      assert.equal(validate({ pipeline_agents: { p: { model: 'sonnet', model_tier: 'fast' } } }), false);
      assert.equal(validate({ step_agents: { p: { j: { s: { model: 'sonnet', model_tier: 'fast' } } } } }), false);
      assert.equal(validate({ pipeline_agents: { p: {} } }), false);
      assert.equal(validate({ agent_policy: 'always' }), false);
    });
  });
});
