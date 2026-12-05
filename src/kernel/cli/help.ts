import type { CommandGroup, CommandSpec, FlagSpec } from './types.js';

/**
 * Справка CLI. Все три вида — обзор, справка одной команды и полный перечень
 * — строятся из одной таблицы описаний команд (`CommandSpec`), той же, по
 * которой разбираются аргументы: разойтись со справкой таблица не может.
 */

type Commands = Readonly<Record<string, CommandSpec>>;

/** Разделы обзора по порядку печати. `plumbing` печатается одной строкой имён. */
const GROUP_TITLES: readonly (readonly [CommandGroup, string])[] = [
  ['start', 'Начало работы'],
  ['observe', 'Наблюдение'],
  ['continue', 'Продолжение прогона'],
  ['project', 'Проект и окружение'],
];

const PLUMBING_TITLE = 'Служебные (их вызывают шаги пайплайнов и сценарии)';
const OTHER_TITLE = 'Прочие команды';

/** Позиционные аргументы строкой: обязательные — `<имя>`, остальные — `[имя]`. */
export function positionalUsage(spec: CommandSpec): string {
  const names = spec.positional ?? [];
  const required = spec.requiredPositional ?? names.length;
  return names.map((name, index) => (index < required ? `<${name}>` : `[${name}]`)).join(' ');
}

/** Строка вызова команды: `burnex run [pipeline] [флаги]`. */
export function usageLine(name: string, spec: CommandSpec): string {
  const parts = ['burnex', name];
  const positional = positionalUsage(spec);
  if (positional !== '') parts.push(positional);
  if (Object.keys(spec.flags ?? {}).length > 0) parts.push('[флаги]');
  return parts.join(' ');
}

function padColumn(rows: readonly (readonly [string, string])[], indent: string): string[] {
  const width = rows.reduce((max, [left]) => Math.max(max, left.length), 0);
  return rows.map(([left, right]) => `${indent}${left.padEnd(width)}  ${right}`.trimEnd());
}

/** Команды раздела: сначала с объявленным местом, затем прочие порядком таблицы. */
function inGroup(commands: Commands, group: CommandGroup | undefined): [string, CommandSpec][] {
  return Object.entries(commands)
    .filter(([, spec]) => spec.group === group)
    .map((entry, index) => ({ entry, index }))
    .sort((a, b) => (a.entry[1].order ?? Infinity) - (b.entry[1].order ?? Infinity) || a.index - b.index)
    .map(({ entry }) => entry);
}

/**
 * Обзор: команды по разделам, одна строка на команду, без флагов. Первое, что
 * видит новый пользователь, — поэтому короткий и с указанием, куда идти
 * дальше.
 */
export function renderOverview(commands: Commands): string[] {
  const lines = [
    'burnex — движок пайплайнов для разработки с ИИ-агентами',
    '',
    'Использование: burnex <команда> [аргументы] [флаги]',
  ];

  const section = (title: string, entries: readonly [string, CommandSpec][]): void => {
    if (entries.length === 0) return;
    lines.push('', `${title}:`);
    lines.push(...padColumn(entries.map(([name, spec]) => [name, spec.summary ?? spec.description]), '  '));
  };

  for (const [group, title] of GROUP_TITLES) section(title, inGroup(commands, group));
  section(OTHER_TITLE, inGroup(commands, undefined));

  const plumbing = inGroup(commands, 'plumbing').map(([name]) => name);
  if (plumbing.length > 0) lines.push('', `${PLUMBING_TITLE}:`, `  ${plumbing.join(', ')}`);

  lines.push(
    '',
    'Справка по команде:  burnex help <команда>   или   burnex <команда> --help',
    'Все команды и флаги: burnex help --all',
    'Версия:              burnex --version',
  );
  return lines;
}

function flagPlaceholder(flag: FlagSpec): string {
  switch (flag.kind) {
    case 'boolean':
      return '';
    case 'number':
      return ' <число>';
    case 'keyValue':
      return ' <ключ=значение>';
    case 'string':
      return ' <значение>';
  }
}

/** Справка одной команды: вызов, описание, флаги, примеры. */
export function renderCommandHelp(name: string, spec: CommandSpec): string[] {
  const lines = [`Использование: ${usageLine(name, spec)}`, '', `  ${spec.description}`];

  const flags = Object.entries(spec.flags ?? {});
  if (flags.length > 0) {
    lines.push('', 'Флаги:');
    lines.push(...padColumn(flags.map(([flag, flagSpec]) => [`--${flag}${flagPlaceholder(flagSpec)}`, flagSpec.description]), '  '));
  }

  if (spec.examples !== undefined && spec.examples.length > 0) {
    lines.push('', 'Примеры:');
    for (const example of spec.examples) lines.push(`  ${example}`);
  }
  return lines;
}

/**
 * Полный перечень: каждая команда со всеми флагами, порядком таблицы. Печатает
 * его `burnex help --all`; `only` сужает перечень до одной команды.
 */
export function usage(commands: Commands, only?: string): string {
  const lines: string[] = [];
  for (const [name, spec] of Object.entries(commands)) {
    if (only !== undefined && only !== name) continue;
    const args = positionalUsage(spec);
    lines.push(`burnex ${name}${args === '' ? '' : ` ${args}`} — ${spec.description}`);
    for (const [flag, flagSpec] of Object.entries(spec.flags ?? {})) {
      lines.push(`    --${flag} — ${flagSpec.description}`);
    }
  }
  return lines.join('\n');
}
