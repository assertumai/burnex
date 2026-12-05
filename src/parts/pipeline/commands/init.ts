import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parse as parseYaml } from 'yaml';
import { z } from 'zod';

import { BurnexError, ExitCode, type ExitCodeValue } from '../../../kernel/errors.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';
import { suggest } from '../../../kernel/cli/suggest.js';
import { cabinetDir } from '../../../kernel/dirs.js';
import { findPackageRoot } from '../../../kernel/packageRoot.js';

/**
 * Шаблоны инициализации — каталоги `src/builtin/templates/<имя>/`: манифест
 * `template.yml` (описание, главный пайплайн, следующие шаги, строки
 * `.gitignore`) и дерево `files/`, копируемое в проект как есть. Файлы, а не
 * строковые литералы: шаблон `web-product` — десятки промптов, схем и
 * скриптов, которые читаются и правятся как обычные файлы проекта.
 *
 * Шаблон по умолчанию — `minimal`: прежняя заготовка нарочно без агентского
 * бэкенда, чтобы `burnex init && burnex run burnex.yml` работало сразу после
 * установки, без Claude Code и без сетевого доступа.
 */
const DEFAULT_TEMPLATE = 'minimal';

const TemplateManifestSchema = z
  .object({
    name: z.string(),
    description: z.string(),
    pipeline: z.string(),
    next: z.array(z.string()),
    ignore: z.array(z.string()).optional(),
  })
  .strict();

type TemplateManifest = z.infer<typeof TemplateManifestSchema>;

/** Каталог шаблонов поставки — от расположения движка, как `src/builtin/steps`. */
export function templatesDir(): string {
  return join(findPackageRoot(fileURLToPath(new URL('.', import.meta.url))), 'src', 'builtin', 'templates');
}

/** Имена поставляемых шаблонов: каталоги с `template.yml`, по алфавиту. */
export function templateNames(root: string = templatesDir()): string[] {
  return readdirSync(root, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && existsSync(join(root, entry.name, 'template.yml')))
    .map((entry) => entry.name)
    .sort();
}

function readTemplate(root: string, name: string): TemplateManifest {
  const path = join(root, name, 'template.yml');
  const parsed = TemplateManifestSchema.safeParse(parseYaml(readFileSync(path, 'utf8')));
  if (!parsed.success || parsed.data.name !== name) {
    throw new BurnexError(`Манифест шаблона ${name} повреждён`, { file: path });
  }
  return parsed.data;
}

/**
 * Файлы шаблона в порядке записи: главный пайплайн первым, остальные по
 * алфавиту. Порядок — часть вывода `init`, который читает человек: сперва
 * то, что запускать, потом то, из чего оно собрано.
 */
function templateFiles(root: string, manifest: TemplateManifest): string[] {
  const filesRoot = join(root, manifest.name, 'files');
  const out: string[] = [];
  const walk = (dir: string): void => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile()) out.push(relative(filesRoot, full).split(sep).join('/'));
    }
  };
  walk(filesRoot);
  const rest = out.filter((path) => path !== manifest.pipeline).sort();
  return out.includes(manifest.pipeline) ? [manifest.pipeline, ...rest] : rest;
}

function unknownTemplate(name: string, known: readonly string[]): BurnexError {
  const near = suggest(name, known);
  return new BurnexError(`Неизвестный шаблон: ${name}`, {
    hint: [
      ...(near.length === 0 ? [] : [`Возможно, вы имели в виду: ${near.join(', ')}`]),
      'Перечень шаблонов: burnex init --list-templates',
    ].join('\n'),
  });
}

/**
 * Строка `.gitignore` каталога очереди предложений (`ui-proposals`, Решение
 * 14): первое же предложение кладёт в проект неотслеживаемый файл, а петля
 * саморазвития отказывается стартовать на грязном дереве. Заведённый раньше
 * проект называет ту же строку `docs/proposals.md`.
 */
const PROPOSALS_GITIGNORE_LINE = '.burnex/proposals/';

/** Путь созданного файла от каталога запуска: абсолютный длинен и повторяет то, что читатель и так знает. */
function shown(cwd: string, path: string): string {
  return relative(cwd, path) || path;
}

/**
 * Внести строки в `.gitignore` проекта, не дублируя их при повторном вызове и
 * не трогая остальное содержимое файла: `.gitignore` почти всегда уже
 * существует и несёт чужие правила, которые дописывание не вправе стереть.
 * Первой всегда идёт строка каталога очереди предложений.
 */
function ensureIgnored(cwd: string, lines: readonly string[], write: (line: string) => void): void {
  const path = join(cwd, '.gitignore');
  const existing = existsSync(path) ? readFileSync(path, 'utf8') : undefined;
  const present = new Set((existing ?? '').split('\n').map((line) => line.trim()));
  const missing = [...new Set(lines)].filter((line) => !present.has(line));
  if (missing.length === 0) return;
  const prefix = existing === undefined || existing === '' || existing.endsWith('\n') ? existing ?? '' : `${existing}\n`;
  writeFileSync(path, `${prefix}${missing.map((line) => `${line}\n`).join('')}`);
  write(`${existing === undefined ? 'создан' : 'дополнен'} ${shown(cwd, path)}`);
}

/** Каталог знания и файл правил встроенного источника — умолчания разворачивания. */
const KNOWLEDGE_DIR = 'knowledge';
const KNOWLEDGE_RULES = join('.burnex', 'prompts', 'knowledge-rules.md');

const KNOWLEDGE_CONFIG_TEMPLATE = `version: 1
kind: config

project:
  knowledge:
    provider: fs
    dir: ${KNOWLEDGE_DIR}
    rules: ${KNOWLEDGE_RULES.split('\\').join('/')}
`;

const KNOWLEDGE_RULES_TEMPLATE = `Единица знания заводится тогда, и только тогда, когда утверждение
**невыводимо из кода**: ограничение платформы, причина отвергнутого решения,
поведение, которое выглядит ошибкой и ею не является, замеренная цифра.
Всё, что читается из самого кода, из его тестов или из спеки, единицей знания
не становится — оно уже есть, и второй его экземпляр будет стареть отдельно.

Шапка обязательна и состоит из \`id\`, \`title\`, \`scope\`, \`status\` и — почти
всегда — \`anchors\`.

- \`scope\` — пути, при правке которых единица понадобится. По ним её находит
  отбор.
- \`anchors\` — пути, по которым обнаружится её устаревание. Закрепление —
  дайджест содержимого пути — подставляет движок: объявлять себя вечно
  свежим пишущий не вправе.
- \`status: superseded\` — отменённое. Оно выпадает из оглавления и отбора, но
  остаётся в дереве и в истории. Удалять вместо этого не надо.

Записи единиц знания в оглавлении ограничены \`project.knowledge.index_max_tokens\`
— место в нём вынуждает единицы сливать вместо разрастания. Тело самой
единицы ограничено отдельно, \`project.knowledge.unit_max_tokens\`: за него
платит каждый отбор по области. Прежде чем заводить новую единицу, посмотрите,
нет ли уже утверждающей то же: обновить существующую лучше, чем завести
вторую.
`;

const KNOWLEDGE_SAMPLE_TEMPLATE = `---
id: knowledge-index-is-derived
title: Оглавление памяти собирается из шапок и файлом не хранится
scope:
  - ${KNOWLEDGE_DIR}/**
status: active
---

Файла оглавления в дереве нет: \`burnex knowledge index\` собирает его из
шапок единиц знания при каждом вызове. Поэтому оглавление не может разойтись
с содержимым каталога, и следить за их согласием не нужно.

Предел \`index_max_tokens\` кладётся на записи единиц знания в оглавлении: он и
есть механизм против разрастания памяти — новая единица обязана отвоевать
строку в конечном оглавлении. Объём самого знания предел не обходит: тело
единицы ограничено отдельным ключом, \`unit_max_tokens\`.

Эту единицу можно удалить: она оставлена образцом формы.
`;

export function runInitCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
): ExitCodeValue {
  const force = args.flags.force === true;
  const knowledge = args.flags.knowledge;

  if (knowledge !== undefined) {
    if (args.flags.template !== undefined || args.flags['list-templates'] === true) {
      throw new BurnexError('--knowledge не сочетается с --template и --list-templates', {
        hint: 'Практика памяти разворачивается отдельным вызовом: burnex init --knowledge fs',
      });
    }
    if (knowledge !== 'fs') {
      throw new BurnexError(`Неизвестный источник знания: ${String(knowledge)}`, {
        hint: 'Разворачивается только встроенный источник: --knowledge fs. Свой объявляется вручную — provider: cmd',
      });
    }
    return initKnowledge(cwd, force, write);
  }

  const root = templatesDir();
  const known = templateNames(root);
  if (args.flags['list-templates'] === true) {
    const width = Math.max(...known.map((name) => name.length));
    for (const name of known) {
      const manifest = readTemplate(root, name);
      write(`${name.padEnd(width)}  ${manifest.description}${name === DEFAULT_TEMPLATE ? ' (по умолчанию)' : ''}`);
    }
    write('');
    write('развернуть: burnex init --template <имя>');
    return ExitCode.ok;
  }

  const requested = args.flags.template;
  const name = requested === undefined ? DEFAULT_TEMPLATE : String(requested);
  if (!known.includes(name)) throw unknownTemplate(name, known);
  const manifest = readTemplate(root, name);
  const files = templateFiles(root, manifest);

  // Существующий файл не перезаписывается без --force — ни один, а не только
  // главный пайплайн: промпт или схема, которые автор уже поправил под себя,
  // стоят не меньше. Проверка идёт до первой записи, так что отказ ничего не
  // оставляет наполовину развёрнутым.
  const occupied = files.map((file) => join(cwd, file)).filter((path) => existsSync(path));
  if (occupied.length > 0 && !force) {
    const [first] = occupied as [string, ...string[]];
    throw new BurnexError(
      occupied.length === 1 ? `${first} уже существует` : `Файлы шаблона ${name} уже существуют: ${occupied.map((path) => shown(cwd, path)).join(', ')}`,
      { file: first, hint: 'Передайте --force, чтобы перезаписать' },
    );
  }

  for (const file of files) {
    const target = join(cwd, file);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, readFileSync(join(root, name, 'files', file)));
    write(`создан ${shown(cwd, target)}`);
  }
  ensureIgnored(cwd, [PROPOSALS_GITIGNORE_LINE, ...(manifest.ignore ?? [])], write);
  write('');
  write('дальше:');
  for (const line of manifest.next) write(`  ${line}`);
  return ExitCode.ok;
}

/**
 * Разворачивание практики памяти. Отдельным флагом, а не частью обычной
 * инициализации: практика памяти — выбор репозитория, и создавать её за
 * автора, который о ней не просил, значило бы заводить каталог, за которым
 * никто не следит.
 *
 * Конфигурация не перезаписывается целиком, если уже существует: в ней лежит
 * `project.check`, границы правок и прочее, чего разворачивание не знает.
 */
function initKnowledge(cwd: string, force: boolean, write: (line: string) => void): ExitCodeValue {
  const configPath = join(cabinetDir(cwd), 'config.yml');
  const dirPath = join(cwd, KNOWLEDGE_DIR);
  const rulesPath = join(cwd, KNOWLEDGE_RULES);

  const occupied = [dirPath, rulesPath].filter((path) => existsSync(path));
  if (occupied.length > 0 && !force) {
    throw new BurnexError(`Практика памяти уже развёрнута: ${occupied.join(', ')}`, {
      file: occupied[0] as string,
      hint: 'Передайте --force, чтобы перезаписать',
    });
  }

  // Существующая конфигурация не переписывается **никогда**, в том числе под
  // `--force`. Флаг здесь означает «перезаписать развёрнутое разворачиванием»
  // — каталог знания и файл правил, — а не «заменить конфигурацию проекта
  // тремя строками шаблона»: в ней лежат команда проверки, границы правок и
  // бюджеты, о которых разворачивание не знает, и подсказка про `--force`,
  // адресованная занятому каталогу, стоила бы их все.
  //
  // Дописывать в чужой YAML движок тоже не берётся: правка, вставленная не в
  // ту секцию, ломает конфигурацию молча. Автору называется, что именно
  // дописать, — это дешевле неверной автоматической вставки.
  if (existsSync(configPath)) {
    const text = readFileSync(configPath, 'utf8');
    if (/^\s*knowledge:/m.test(text) && !force) {
      throw new BurnexError(`Секция project.knowledge уже объявлена: ${configPath}`, {
        file: configPath,
        hint: 'Передайте --force, чтобы перезаписать каталог знания; конфигурацию правьте руками',
      });
    }
    write(`конфигурация ${shown(cwd, configPath)} уже есть — допишите в неё:`);
    for (const line of KNOWLEDGE_CONFIG_TEMPLATE.split('\n').slice(2)) write(`  ${line}`);
  } else {
    mkdirSync(dirname(configPath), { recursive: true });
    writeFileSync(configPath, KNOWLEDGE_CONFIG_TEMPLATE);
    write(`создан ${shown(cwd, configPath)}`);
  }

  mkdirSync(dirPath, { recursive: true });
  mkdirSync(dirname(rulesPath), { recursive: true });
  writeFileSync(rulesPath, KNOWLEDGE_RULES_TEMPLATE);
  const samplePath = join(dirPath, 'knowledge-index-is-derived.md');
  writeFileSync(samplePath, KNOWLEDGE_SAMPLE_TEMPLATE);

  write(`создан ${shown(cwd, rulesPath)}`);
  write(`создан ${shown(cwd, samplePath)}`);
  write('');
  write('дальше:');
  write('  burnex knowledge check    проверить развёрнутую память');
  return ExitCode.ok;
}

/**
 * Независима от конфигурации (design.md изменения `cli-commands-as-rows`,
 * Решение 4): исполняется раньше, чем состав существует, и потребителем
 * того, чего ещё нет, быть не может, — доменна по содержанию (заготовка
 * пайплайна), но граница проводится по порядку, а не по домену.
 */
export const row = commandRow(
  {
    name: 'init',
    spec: {
      description: 'создать burnex.yml с примером работы или пайплайн по шаблону',
      flags: {
        force: { kind: 'boolean', description: 'перезаписать файлы заготовки или шаблона, если они уже есть' },
        template: {
          kind: 'string',
          description: 'развернуть шаблон вместо минимального: fix-until-green, implement-review-verify, web-product',
        },
        'list-templates': { kind: 'boolean', description: 'перечислить шаблоны с описаниями и ничего не создавать' },
        knowledge: {
          kind: 'string',
          description: 'развернуть практику памяти вместо пайплайна: fs — встроенный источник',
        },
      },
      group: 'start',
      order: 1,
      examples: [
        'burnex init',
        'burnex init --list-templates',
        'burnex init --template web-product',
        'burnex init --knowledge fs',
      ],
    },
    run: (args, io, env) => runInitCommand(args, io.out, env.cwd),
  },
  { independent: true },
);
