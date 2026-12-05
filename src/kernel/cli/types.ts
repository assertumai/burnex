/**
 * Форма описания команды и её ввода-вывода.
 *
 * Живёт в ядре, а не в `src/cli`, потому что этим описанием пользуется
 * контракт плагина: команда — такой же вклад, как бэкенд и предикат, и
 * ссылаться на поверхность из ядра запрещено границей репозитория. Сам разбор
 * аргументов остаётся в `src/kernel/cli/args.ts` — здесь только типы.
 */

export type FlagKind = 'string' | 'number' | 'boolean' | 'keyValue';

export interface FlagSpec {
  readonly kind: FlagKind;
  readonly description: string;
}

/**
 * Раздел обзорной справки (`burnex help`): команды группируются по тому, зачем
 * их набирают, а не по порядку регистрации. Команда без раздела — так
 * объявляется команда плагина, не знающего этого поля, — попадает в раздел
 * «Прочие команды»: молча потерять её в обзоре нельзя.
 */
export type CommandGroup = 'start' | 'observe' | 'continue' | 'project' | 'plumbing';

export interface CommandSpec {
  readonly description: string;
  readonly positional?: readonly string[];
  /**
   * Сколько первых позиционных аргументов обязательны; остальные справка
   * показывает в квадратных скобках. Умолчание — обязательны все: так справка
   * читала описание до появления поля.
   */
  readonly requiredPositional?: number;
  readonly flags?: Readonly<Record<string, FlagSpec>>;
  /** Раздел обзорной справки. */
  readonly group?: CommandGroup;
  /** Место внутри раздела: меньшее — выше. Без него — после названных, порядком перечня команд. */
  readonly order?: number;
  /** Строка обзорной справки, когда `description` для неё длинен. */
  readonly summary?: string;
  /** Примеры вызова для справки команды — полные строки, как их набирают. */
  readonly examples?: readonly string[];
}

export interface ParsedArgs {
  readonly command: string;
  readonly positional: readonly string[];
  readonly flags: Readonly<Record<string, string | number | boolean | Record<string, string>>>;
}

/** Ввод-вывод команды. */
export interface CliIo {
  readonly out: (line: string) => void;
  readonly err: (line: string) => void;
  readonly cwd: string;
  /**
   * Раскрашивать ли вывод: точка входа выставляет признак, только когда поток
   * — терминал, а окружение цвета не запрещает (`NO_COLOR`, `FORCE_COLOR=0`).
   * Без поля (тесты, конвейер, файл) вывод остаётся простым текстом байт в
   * байт.
   */
  readonly color?: { readonly out: boolean; readonly err: boolean };
  /**
   * Чтение стандартного ввода целиком. Единственный потребитель сегодня —
   * `project repos`, которая читает конвейером `backlog pick --lanes | …`;
   * необязательное поле, а не обязанность каждого `CliIo`, — большинству
   * команд стандартный ввод не нужен вовсе, и заставлять их фиктивную
   * реализацию тестов притворяться читателем нечем оправдать.
   */
  readonly readStdin?: () => Promise<string>;
}
