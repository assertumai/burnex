import { BurnexError, ExitCode, type ExitCodeValue } from '../../../kernel/errors.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import type { CommandSpec, ParsedArgs } from '../../../kernel/cli/args.js';
import type { PipelineCommandEnv } from '../../pipeline/contract.js';

/**
 * `burnex completion bash|zsh` — сценарий автодополнения оболочки. Строится из
 * той же таблицы команд, по которой разбираются аргументы и печатается
 * справка, включая команды плагинов действующего состава: отдельного перечня
 * имён у дополнения нет, и отстать от команд оно не может.
 */

type Commands = Readonly<Record<string, CommandSpec>>;

export const COMPLETION_SHELLS = ['bash', 'zsh'] as const;
export type CompletionShell = (typeof COMPLETION_SHELLS)[number];

/** Слова, которые диспетчер разбирает сам, раньше таблицы команд. */
const DISPATCHER_WORDS = ['help', 'version'] as const;

function flagWords(spec: CommandSpec): string[] {
  return [...Object.keys(spec.flags ?? {}).map((flag) => `--${flag}`), '--help'];
}

export function bashCompletion(commands: Commands): string {
  const names = [...Object.keys(commands), ...DISPATCHER_WORDS];
  const cases = Object.entries(commands)
    .map(([name, spec]) => `      ${name}) flags="${flagWords(spec).join(' ')}" ;;`)
    .join('\n');
  return `# Автодополнение burnex для bash. Подключить: source <(burnex completion bash)
_burnex() {
  local cur="\${COMP_WORDS[COMP_CWORD]}"
  local commands="${names.join(' ')}"
  local flags=""
  COMPREPLY=()
  if [ "$COMP_CWORD" -eq 1 ]; then
    COMPREPLY=( $(compgen -W "$commands --help --version" -- "$cur") )
    return 0
  fi
  case "\${COMP_WORDS[1]}" in
    help)
      COMPREPLY=( $(compgen -W "$commands --all" -- "$cur") )
      return 0
      ;;
${cases}
  esac
  case "$cur" in
    -*) COMPREPLY=( $(compgen -W "$flags" -- "$cur") ) ;;
  esac
  return 0
}
complete -o default -F _burnex burnex
`;
}

/** Текст для одинарных кавычек zsh с экранированием знаков, значимых для `_describe` и `_arguments`. */
function zshText(text: string): string {
  return text.replace(/\\/g, '\\\\').replace(/'/g, "'\\''").replace(/:/g, '\\:').replace(/\[/g, '\\[').replace(/\]/g, '\\]');
}

function zshFlag(flag: string, spec: NonNullable<CommandSpec['flags']>[string]): string {
  const described = `--${flag}[${zshText(spec.description)}]`;
  // Флаг пары повторяется, флаг со значением ждёт слова, логический — нет.
  const repeat = spec.kind === 'keyValue' ? '*' : '';
  return `'${repeat}${described}${spec.kind === 'boolean' ? '' : ':значение:'}'`;
}

export function zshCompletion(commands: Commands): string {
  const described = [
    ...Object.entries(commands).map(([name, spec]) => `    '${name}:${zshText(spec.summary ?? spec.description)}'`),
    "    'help:справка: обзор команд или справка одной команды'",
    "    'version:версия движка'",
  ].join('\n');
  const cases = Object.entries(commands)
    .map(([name, spec]) => {
      const flags = Object.entries(spec.flags ?? {}).map(([flag, flagSpec]) => zshFlag(flag, flagSpec));
      return `    ${name}) _arguments ${[...flags, "'--help[справка команды]'", "'*:файл:_files'"].join(' ')} ;;`;
    })
    .join('\n');
  return `#compdef burnex
# Автодополнение burnex для zsh. Подключить: source <(burnex completion zsh)
_burnex() {
  local -a commands
  commands=(
${described}
  )
  if (( CURRENT == 2 )); then
    _describe -t commands 'команда burnex' commands
    return
  fi
  case "\${words[2]}" in
    help) _describe -t commands 'команда burnex' commands ;;
${cases}
    *) _files ;;
  esac
}
if [ "\${funcstack[1]}" = "_burnex" ]; then
  _burnex "$@"
else
  compdef _burnex burnex
fi
`;
}

export function runCompletionCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  commands: Commands,
): ExitCodeValue {
  const shell = args.positional[0];
  if (shell !== 'bash' && shell !== 'zsh') {
    throw new BurnexError(
      shell === undefined ? 'Не указана оболочка: burnex completion bash|zsh' : `Неизвестная оболочка: ${shell}`,
      { hint: `Оболочки: ${COMPLETION_SHELLS.join(', ')}. Подключить: source <(burnex completion zsh)` },
    );
  }
  const script = shell === 'bash' ? bashCompletion(commands) : zshCompletion(commands);
  for (const line of script.replace(/\n$/, '').split('\n')) write(line);
  return ExitCode.ok;
}

export const row = commandRow<PipelineCommandEnv>({
  name: 'completion',
  spec: {
    description: 'напечатать сценарий автодополнения оболочки (bash или zsh) по действующей таблице команд',
    summary: 'сценарий автодополнения для bash или zsh',
    positional: ['shell'],
    group: 'project',
    order: 11,
    examples: ['source <(burnex completion zsh)', 'burnex completion bash > ~/.local/share/bash-completion/completions/burnex'],
  },
  run: (args, io, env) => {
    const commands: Record<string, CommandSpec> = {};
    for (const [name, contribution] of env.registry.commands) commands[name] = contribution.spec;
    return runCompletionCommand(args, io.out, commands);
  },
});
