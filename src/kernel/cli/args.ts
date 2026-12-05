import { BurnexError } from '../errors.js';
import { usageLine } from './help.js';
import { suggest } from './suggest.js';
import type { CommandSpec, ParsedArgs } from './types.js';

/**
 * Разбор аргументов командной строки. Внешний разборщик не заводится
 * сознательно: набор форм у burnex закрытый, а лишняя зависимость в пакете,
 * который должен ставиться одной командой, стоит дороже сотни строк здесь.
 *
 * Отказ разбора короток: что не так, ближайшее похожее имя и куда смотреть
 * за перечнем, — а не вся справка: строка об ошибке, после которой идёт
 * сотня строк, уезжает за край экрана.
 */

// Типы описания команды живут в ядре: ими пользуется контракт плагина, а
// ядру запрещено зависеть от поверхности. Здесь они реэкспортируются, чтобы
// потребители внутри `src/cli` импортировали их привычным путём.
export type { CliIo, CommandGroup, CommandSpec, FlagKind, FlagSpec, ParsedArgs } from './types.js';
export { usage } from './help.js';

/** Формы запроса справки на месте команды или среди её аргументов. */
const HELP_TOKENS: ReadonlySet<string> = new Set(['--help', '-h', '-help']);

export function isHelpToken(token: string | undefined): boolean {
  return token !== undefined && HELP_TOKENS.has(token);
}

/** Отказ на неизвестном имени команды — с ближайшими именами таблицы и указанием на обзор. */
export function unknownCommandError(command: string, commands: Readonly<Record<string, CommandSpec>>): BurnexError {
  const near = suggest(command, Object.keys(commands));
  return new BurnexError(`Неизвестная команда: ${command}`, {
    hint: [
      ...(near.length === 0 ? [] : [`Возможно, вы имели в виду: ${near.join(', ')}`]),
      'Перечень команд: burnex help',
    ].join('\n'),
  });
}

function normalizeFlagName(token: string): string {
  return token.replace(/^--?/, '');
}

export function parseArgs(
  argv: readonly string[],
  commands: Readonly<Record<string, CommandSpec>>,
): ParsedArgs {
  const [command, ...rest] = argv;

  if (command === undefined) {
    throw new BurnexError('Не указана команда', { hint: 'Перечень команд: burnex help' });
  }

  const spec = commands[command];
  if (spec === undefined) throw unknownCommandError(command, commands);

  const positional: string[] = [];
  const flags: Record<string, string | number | boolean | Record<string, string>> = {};

  for (let index = 0; index < rest.length; index += 1) {
    const token = rest[index] as string;

    if (!token.startsWith('-')) {
      positional.push(token);
      continue;
    }

    const equalsAt = token.indexOf('=');
    const name = normalizeFlagName(equalsAt === -1 ? token : token.slice(0, equalsAt));
    const inlineValue = equalsAt === -1 ? undefined : token.slice(equalsAt + 1);

    const flagSpec = spec.flags?.[name];
    if (flagSpec === undefined) {
      const known = Object.keys(spec.flags ?? {});
      const near = suggest(name, known);
      throw new BurnexError(`Неизвестный флаг --${name} у команды ${command}`, {
        hint: [
          near.length > 0
            ? `Возможно, вы имели в виду: ${near.map((flag) => `--${flag}`).join(', ')}`
            : known.length === 0
              ? `У команды ${command} нет флагов`
              : `Флаги команды: ${known.map((flag) => `--${flag}`).join(', ')}`,
          `Справка: burnex help ${command}`,
        ].join('\n'),
      });
    }

    if (flagSpec.kind === 'boolean') {
      if (inlineValue !== undefined && inlineValue !== 'true' && inlineValue !== 'false') {
        throw new BurnexError(`Флаг --${name} логический и не принимает значение ${inlineValue}`);
      }
      flags[name] = inlineValue !== 'false';
      continue;
    }

    let value = inlineValue;
    if (value === undefined) {
      const next = rest[index + 1];
      if (next === undefined || next.startsWith('-')) {
        throw new BurnexError(`Флаг --${name} требует значения`);
      }
      value = next;
      index += 1;
    }

    if (flagSpec.kind === 'number') {
      const parsed = Number(value);
      if (!Number.isFinite(parsed)) {
        throw new BurnexError(`Флаг --${name} требует числа, получено ${value}`);
      }
      flags[name] = parsed;
      continue;
    }

    if (flagSpec.kind === 'keyValue') {
      const separatorAt = value.indexOf('=');
      if (separatorAt === -1) {
        throw new BurnexError(`Флаг --${name} требует пары вида ключ=значение, получено ${value}`);
      }
      const existing = (flags[name] as Record<string, string> | undefined) ?? {};
      existing[value.slice(0, separatorAt)] = value.slice(separatorAt + 1);
      flags[name] = existing;
      continue;
    }

    flags[name] = value;
  }

  const expected = spec.positional ?? [];
  if (positional.length > expected.length) {
    throw new BurnexError(
      `Команда ${command} принимает не больше ${expected.length} позиционных аргументов, получено ${positional.length}`,
      { hint: [`Использование: ${usageLine(command, spec)}`, `Справка: burnex help ${command}`].join('\n') },
    );
  }

  return { command, positional, flags };
}
