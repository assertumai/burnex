import { dirname } from 'node:path';

import { globalConfigPath, isPluginsPatchError, resolveConfig, type ResolveOptions } from '../pipeline/config/resolve.js';
import { ExitCode, isBurnexError, BurnexError, type ExitCodeValue } from '../../kernel/errors.js';
import { isHelpToken, parseArgs, unknownCommandError, usage, type CliIo, type CommandSpec } from '../../kernel/cli/args.js';
import { palette } from '../../kernel/cli/color.js';
import { renderCommandHelp, renderOverview } from '../../kernel/cli/help.js';
import type { RowOutcome } from '../../kernel/load.js';
import type { PipelineCommandEnv } from '../pipeline/contract.js';
import { BUILTIN_USE_PREFIX } from '../../kernel/tree/tree.js';
import { resolveWithPlugins } from '../resolve.js';
import { jsonError, reportError } from '../../kernel/cli/output.js';
import { row as pluginsRow, runPluginsCommandAfterLoadFailure } from './commands/plugins.js';
import { row as packageRow, runPackageCommand } from '../packages/commands/package.js';
import type { CommandRow } from '../../kernel/cli/commandRow.js';
import { COMMAND_ROW_IDS, COMMAND_ROWS } from './rows.js';
import { row as doctorRow, runDoctorCommand } from './commands/doctor.js';
import { formatVersion, readVersionInfo } from './version.js';
import { row as upRow, runUpCommand } from '../ui/commands/up.js';

export type { CliIo } from '../../kernel/cli/args.js';

/**
 * Строки независимых команд (design.md изменения `cli-commands-as-rows`,
 * Решение 5): `data`, `down`, `init` исполняются раньше, чем состав
 * существует, — точка входа берёт их вклад прямо из объявления строки, минуя
 * дерево целиком. Единственный источник состава: второго перечня имён рядом
 * с `COMMAND_ROWS` не заводится — расхождение между ними было бы видно
 * позже всего.
 */
const INDEPENDENT_COMMAND_ROWS: readonly CommandRow[] = COMMAND_ROWS.filter((row) => row.independent);

/** Id строк независимых команд — то, чем `resolveConfig` защищает их от подмены составом (design.md, Решение 6). */
const INDEPENDENT_COMMAND_ROW_IDS: readonly string[] = INDEPENDENT_COMMAND_ROWS.map((row) => row.id);

/** Строка команды по имени вклада — среди объявлений перечня, без обращения к реестру плагинов. */
function findCommandRow(name: string): CommandRow | undefined {
  return COMMAND_ROWS.find((row) => row.command.name === name);
}

/**
 * `PipelineCommandEnv` ранней ветки: настоящих `config` и `registry` в ней
 * нет, потому что она их не разрешает. Чтение любого из двух свойств —
 * признак того, что перечень независимых команд назвал команду неверно, и это
 * BurnexError с объяснением, а не встроенные умолчания: подставленное
 * умолчание превратило бы ошибку разметки в тихое неверное поведение.
 */
export function buildIndependentCommandEnv(name: string, cwd: string): PipelineCommandEnv {
  function readForbidden(): never {
    throw new BurnexError(
      `Команда ${name} объявлена независимой от конфигурации и не вправе читать её`,
    );
  }
  return {
    cwd,
    get config() {
      return readForbidden();
    },
    get registry() {
      return readForbidden();
    },
    get ctx() {
      return readForbidden();
    },
    get pluginTree() {
      return readForbidden();
    },
    get pluginOutcomes() {
      return readForbidden();
    },
  };
}

/**
 * Состояние строки команды текстом — для отказа об отсутствующей команде
 * (design.md, Решение 10). Строка, снятая каскадом вместе со своим
 * поставщиком (`pipeline`) или отказавшая при незакрытом внедрении, сюда не
 * доходит вовсе: такой отказ рождается раньше, внутри самой загрузки
 * (`resolveWithPlugins`), и называет причину не менее внятно — своим текстом.
 * Здесь остаются два случая, при которых загрузка завершилась успехом, а
 * команды всё равно нет в реестре: строка отключена патчем либо заменена
 * чужим модулем, не принёсшим одноимённой команды.
 */
function describeCommandRowState(id: string, outcomes: readonly RowOutcome[]): string {
  const outcome = outcomes.find((entry) => entry.row.id === id);
  if (outcome === undefined) return 'не значится в действующем составе';
  if (outcome.status === 'disabled') return 'отключена патчем состава';
  if (outcome.status === 'failed') return `отказала: ${outcome.error?.message ?? 'неизвестная причина'}`;
  if (outcome.status === 'not-attempted') return 'не загружалась';
  if (outcome.row.use !== `${BUILTIN_USE_PREFIX}${id}`) return 'заменена патчем состава, не принёсшим этой команды';
  return 'действует, но не приносит эту команду';
}

/** Отказ на имени команды, объявленной строкой, которой в действующем составе нет (design.md, Решение 10). */
function namedAbsenceError(row: CommandRow, outcomes: readonly RowOutcome[]): BurnexError {
  return new BurnexError(
    `Команда ${row.command.name} объявлена строкой ${row.id}, которой в действующем составе нет — ${describeCommandRowState(row.id, outcomes)}`,
    { at: 'plugins', hint: 'Действующий состав покажет burnex plugins' },
  );
}

/** Формы запроса версии: отвечают раньше конфигурации, как и положено вопросу «что у меня стоит». */
const VERSION_TOKENS: ReadonlySet<string> = new Set(['--version', '-V', '-version', 'version']);

/**
 * Запрос справки в аргументах: `burnex`, `burnex help [команда] [--all]`,
 * `burnex --help`, `burnex -h` и `burnex <команда> --help|-h`. `explicit` —
 * справку просили словом `help` или первым аргументом: тогда она печатается,
 * даже если команда сама объявила флаг `--help`.
 */
interface HelpRequest {
  readonly target?: string;
  readonly all: boolean;
  readonly explicit: boolean;
}

function helpRequest(argv: readonly string[]): HelpRequest | undefined {
  const [first, ...rest] = argv;
  if (first === undefined) return { all: false, explicit: true };
  if (first === 'help' || isHelpToken(first)) {
    const target = rest.find((token) => !token.startsWith('-'));
    return { ...(target === undefined ? {} : { target }), all: rest.includes('--all'), explicit: true };
  }
  return rest.some(isHelpToken) ? { target: first, all: false, explicit: false } : undefined;
}

/** Команда, объявившая собственный флаг `--help` или `-h`, разбирает его сама. */
function declaresHelpFlag(spec: CommandSpec): boolean {
  return spec.flags?.help !== undefined || spec.flags?.h !== undefined;
}

function print(lines: readonly string[], write: (line: string) => void): ExitCodeValue {
  for (const line of lines) write(line);
  return ExitCode.ok;
}

export async function run(argv: readonly string[], io: CliIo): Promise<ExitCodeValue> {
  try {
    const commandName = argv[0];
    if (commandName !== undefined && VERSION_TOKENS.has(commandName)) {
      return print([formatVersion(readVersionInfo())], io.out);
    }

    // Справка — ответ, а не отказ: в stdout и с кодом 0. Справка независимой
    // команды не ждёт конфигурации, как не ждёт её сама команда; обзор и
    // справка остальных строятся после загрузки плагинов — перечень, собранный
    // без них, умолчал бы о командах, объявленных конфигурацией.
    const help = helpRequest(argv);
    const subject = help === undefined ? commandName : help.target;
    const independentRow =
      subject === undefined ? undefined : INDEPENDENT_COMMAND_ROWS.find((row) => row.command.name === subject);
    if (independentRow !== undefined) {
      const { name, spec } = independentRow.command;
      if (help !== undefined && (help.explicit || !declaresHelpFlag(spec))) {
        return print(renderCommandHelp(name, spec), io.out);
      }
      const args = parseArgs(argv, { [name]: spec });
      return await independentRow.command.run(args, io, buildIndependentCommandEnv(name, io.cwd));
    }

    // Плагины загружаются до разбора аргументов: команда плагина обязана
    // попасть в перечень раньше, чем разбор объявит её неизвестной. Точка
    // входа подаёт `COMMAND_ROW_IDS` разрешению конфигурации и `COMMAND_ROWS`
    // загрузчику — тем же механизмом, каким `burnex up` подаёт `UI_ROWS`
    // (`src/parts/ui/daemon/kernel.ts`): дерево команд CLI = перечень движка
    // (`src/parts/rows.ts`) плюс перечень команд, и ни строки витрины, ни её
    // команд в нём нет.
    const resolveOptions: ResolveOptions = { cwd: io.cwd, builtinRows: COMMAND_ROW_IDS, independentRowIds: INDEPENDENT_COMMAND_ROW_IDS };
    let resolution: Awaited<ReturnType<typeof resolveWithPlugins>>;
    try {
      resolution = await resolveWithPlugins(
        resolveOptions,
        { builtinRows: COMMAND_ROWS },
      );
    } catch (error) {
      // Отказ загрузки одной из строк не заслоняет команду осмотра дерева
      // (design.md, Решение 8): для неё дерево печатается всё равно, а
      // строка-виновница несёт причину. Не заслоняет он и перечень пакетов
      // (`packages-directory-layer`, Решение 9): без него сломанный пакет не
      // увидеть, а реестр бэкендов `needs` сверяется лишь когда состав собран.
      // Для прочих команд поведение прежнее — отказ прекращает команду до
      // диспетчеризации.
      // Справка при сломанной конфигурации остаётся отказом разбора.
      if (help !== undefined) throw error;
      // Диагностика окружения нужнее всего именно тогда, когда состав не
      // собрался: отказ становится одной из её строк, а не концом команды.
      if (commandName === 'doctor' && isBurnexError(error)) {
        return await runDoctorCommand(parseArgs(argv, { doctor: doctorRow.command.spec }), io, {
          cwd: io.cwd,
          configError: error,
        });
      }
      // Витрина нужнее всего тогда, когда сломан патч плагинов: она называет
      // причину на экране. `up` поднимается без этого патча (ядро демона
      // собирается само и отказ видит тоже), предупредив в терминале.
      if (commandName === 'up' && isPluginsPatchError(error)) {
        return await runUpCommand(parseArgs(argv, { up: upRow.command.spec }), io.out, io.cwd);
      }
      if (commandName === 'package' && isBurnexError(error)) {
        // Пакеты home — рядом с тем же глобальным конфигом, что читало
        // неудавшееся разрешение, а не рядом с собственным умолчанием команды.
        return runPackageCommand(parseArgs(argv, { package: packageRow.command.spec }), io, {
          cwd: io.cwd,
          globalConfigDir: dirname(globalConfigPath(resolveOptions)),
        });
      }
      if (commandName !== 'plugins' || !isBurnexError(error)) throw error;
      // Повторный разбор конфигурации без загрузки: если он тоже кинет, это
      // отказ разбора (а не загрузки), и команда обязана прекратиться как
      // прежде — исключение не перехватывается здесь второй раз.
      const resolved = resolveConfig({
        cwd: io.cwd,
        builtinRows: COMMAND_ROW_IDS,
        independentRowIds: INDEPENDENT_COMMAND_ROW_IDS,
      });
      const failureArgs = parseArgs(argv, { plugins: pluginsRow.command.spec }); // тот же разбор флагов, что и на обычном пути — неизвестный флаг отказывает так же.
      return await runPluginsCommandAfterLoadFailure(failureArgs, io, resolved, {
        projectRoot: io.cwd,
        builtinRows: COMMAND_ROWS,
      });
    }
    const { resolved, registry, ctx, outcomes } = resolution;

    // Имя, объявленное строкой перечня, которой в действующем составе нет
    // (design.md, Решение 10): отказ называет команду, её строку и её
    // состояние — до разбора аргументов и без печати общей справки. Имя, не
    // объявленное ни одной строкой и не внесённое плагином, идёт дальше,
    // прежним путём «Неизвестная команда: …».
    if (subject !== undefined) {
      const declaredRow = findCommandRow(subject);
      if (declaredRow !== undefined && registry.commands.get(subject) === undefined) {
        // `outcomes` пуст только на пути с готовым реестром (`resolveWithPlugins`,
        // вариант `registry`), которым CLI не пользуется: здесь он всегда
        // собран этим же вызовом.
        throw namedAbsenceError(declaredRow, outcomes ?? []);
      }
    }

    const specs: Record<string, CommandSpec> = {};
    for (const [name, contribution] of registry.commands) specs[name] = contribution.spec;

    if (help !== undefined) {
      if (help.target === undefined) {
        return print(help.all ? usage(specs).split('\n') : renderOverview(specs), io.out);
      }
      const spec = specs[help.target];
      if (spec === undefined) throw unknownCommandError(help.target, specs);
      if (help.explicit || !declaresHelpFlag(spec)) return print(renderCommandHelp(help.target, spec), io.out);
    }

    const args = parseArgs(argv, specs);
    const contribution = registry.commands.get(args.command);
    if (contribution === undefined) return ExitCode.configError;

    // Отказ до вызова тела команды (design.md изменения `pipeline-owns-services`,
    // Решение 9): состав без строки-поставщика — законное состояние ядра, и
    // команда, объявившая `inject`, обязана сказать об этом внятно, а не
    // упасть на первом обращении к отсутствующему сервису реестра или
    // напечатать пустой перечень, будто пайплайнов не существует вовсе.
    // Встроенные команды это поле больше не объявляют (`cli-commands-as-rows`,
    // Решение 9) — их `inject` несёт строка, и проверка ниже касается только
    // команды плагина.
    //
    // Имена проверяются по действующему контексту (`ctx.get`), а не по
    // перечню недостающих сервисов реестра (`Registry.missingServices`):
    // реестр знает лишь свои четыре доменных имени, и команда плагина,
    // объявившая зависимость от сервиса другого плагина, осталась бы без
    // проверки вовсе — падая в собственном теле там, где обещан названный
    // отказ (находка ревью).
    const missingInject = (contribution.inject ?? []).filter((name) => ctx.get(name) === undefined);
    if (missingInject.length > 0) {
      throw new BurnexError(
        `Команда ${args.command} ждёт сервис ${missingInject.join(', ')}: в действующем составе его не заводит ни одна строка`,
        { at: 'plugins', hint: 'Действующий состав покажет burnex plugins — строку-поставщика отключил патч либо она снята из перечня' },
      );
    }

    // Типизирован явно `PipelineCommandEnv`, а не отдан литералом: `contribution`
    // хранится ядерным `CommandContribution` (реестр общий на оба вида
    // команд — design.md, «Risks»), и его `run` ждёт параметром ядерный
    // `CommandEnv`. Именованная переменная того же значения, что подходит и
    // под доменное, и под ядерное окружение структурно, проходит проверку
    // избыточных полей литерала один раз здесь, а не отдельно на каждой из
    // двадцати пяти команд.
    const env: PipelineCommandEnv = {
      cwd: io.cwd,
      config: resolved.config,
      registry,
      ctx,
      pluginTree: resolved.pluginTree,
      pluginOutcomes: outcomes,
    };
    return await contribution.run(args, io, env);
  } catch (error) {
    // Вызывающий с `--json` разбирает stdout: отказ обязан остаться JSON и
    // там, а человеческий текст уходит в stderr, как и без флага.
    if (wantsJson(argv)) io.out(jsonError(error));
    return reportError(error, io.err, palette(io.color?.err));
  }
}

/** Просил ли вызов машинный вывод: флаг `--json` до разделителя `--`. */
function wantsJson(argv: readonly string[]): boolean {
  const end = argv.indexOf('--');
  return (end === -1 ? argv : argv.slice(0, end)).some((token) => token === '--json' || token.startsWith('--json='));
}
