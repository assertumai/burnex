import { useEffect, useMemo, useRef, useState, type JSX, type KeyboardEvent } from 'react';

import { filterCommands, groupCommands, type Command, type CommandAction } from '../commands';
import { Dialog, DialogContent, DialogTitle, Icon, IconValue, Kbd, StatusIcon, statusKind } from '@burnex/ui';

/**
 * Палитра команд (`ui-dashboard`, «Палитра команд и сочетания клавиш»): одно
 * поле, из которого открывается экран, недавний прогон или ждущее решение.
 * Окно — тот же `Dialog`, что и у остальных окон витрины: фокус заперт внутри,
 * Esc закрывает, фокус возвращается туда, откуда палитру позвали.
 *
 * Список — образец «combobox со списком» (WAI-ARIA): фокус остаётся в поле, а
 * выбранная строка названа ему через `aria-activedescendant`.
 */

export interface CommandPaletteProps {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly commands: readonly Command[];
  readonly navigate: (href: string) => void;
  /** Исполнить команду-действие (запуск, тема, отмена); без него такие команды ничего не делают. */
  readonly onAction?: (action: CommandAction) => void;
}

const LIST_ID = 'command-palette-list';
const optionId = (index: number): string => `command-palette-option-${index}`;

export function CommandPalette({ open, onOpenChange, commands, navigate, onAction }: CommandPaletteProps): JSX.Element {
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const listRef = useRef<HTMLDivElement | null>(null);

  const shown = useMemo(() => filterCommands(commands, query), [commands, query]);
  const groups = useMemo(() => groupCommands(shown), [shown]);
  // Порядок строк на экране — по группам; номер строки считается в нём же.
  const ordered = useMemo(() => groups.flatMap((group) => group.items), [groups]);

  // Каждое открытие начинается с чистого поля: вчерашний запрос человеку не нужен.
  useEffect(() => {
    if (!open) return;
    setQuery('');
    setActive(0);
  }, [open]);

  // Живые данные и ввод меняют список под выбранной строкой — выбор остаётся в его пределах.
  const current = Math.min(active, Math.max(ordered.length - 1, 0));

  useEffect(() => {
    listRef.current?.querySelector(`#${optionId(current)}`)?.scrollIntoView({ block: 'nearest' });
  }, [current, ordered]);

  const run = (command: Command | undefined): void => {
    if (command === undefined) return;
    onOpenChange(false);
    if (command.href !== undefined) navigate(command.href);
    else if (command.action !== undefined) onAction?.(command.action);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>): void => {
    if (ordered.length === 0) return;
    switch (event.key) {
      case 'ArrowDown':
        event.preventDefault();
        setActive((current + 1) % ordered.length);
        break;
      case 'ArrowUp':
        event.preventDefault();
        setActive((current - 1 + ordered.length) % ordered.length);
        break;
      case 'Home':
        event.preventDefault();
        setActive(0);
        break;
      case 'End':
        event.preventDefault();
        setActive(ordered.length - 1);
        break;
      case 'Enter':
        event.preventDefault();
        run(ordered[current]);
        break;
      default:
    }
  };

  let index = -1;
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="palette" aria-describedby={undefined}>
        <DialogTitle className="sr-only">Search and commands</DialogTitle>
        <div className="palette-search">
          <Icon name="search" size={16} />
          <input
            className="palette-input"
            type="text"
            role="combobox"
            aria-label="Search screens, runs, pipelines and actions"
            aria-expanded="true"
            aria-controls={LIST_ID}
            aria-autocomplete="list"
            aria-activedescendant={ordered.length === 0 ? undefined : optionId(current)}
            placeholder="Search screens, runs, pipelines, actions…"
            autoComplete="off"
            spellCheck={false}
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setActive(0);
            }}
            onKeyDown={onKeyDown}
          />
        </div>
        <div className="palette-list" id={LIST_ID} role="listbox" aria-label="Results" ref={listRef}>
          {ordered.length === 0 ? (
            <div className="palette-empty" role="status">
              Nothing matches “{query.trim()}”.
            </div>
          ) : (
            groups.map((group) => (
              <div className="palette-group" role="group" aria-label={group.group} key={group.group}>
                <div className="palette-group-title" aria-hidden="true">
                  {group.group}
                </div>
                {group.items.map((command) => {
                  index += 1;
                  const position = index;
                  const selected = position === current;
                  return (
                    <div
                      key={command.id}
                      id={optionId(position)}
                      role="option"
                      aria-selected={selected}
                      className={selected ? 'palette-option selected' : 'palette-option'}
                      // Мышь выбирает строку движением, а не наведением: список, прокрученный клавишами под неподвижным курсором, выбор не теряет.
                      onMouseMove={() => setActive(position)}
                      onClick={() => run(command)}
                    >
                      <span className="palette-option-icon">
                        {command.status !== undefined ? (
                          <StatusIcon kind={statusKind(command.status)} size={16} />
                        ) : (
                          <IconValue value={command.icon} label={command.title} size={16} />
                        )}
                      </span>
                      <span className="palette-option-title">{command.title}</span>
                      {command.hint === undefined ? null : <span className="palette-option-hint">{command.hint}</span>}
                      {command.shortcut === undefined ? null : (
                        <span className="palette-option-keys" aria-hidden="true">
                          <Kbd>g</Kbd>
                          <Kbd>{command.shortcut}</Kbd>
                        </span>
                      )}
                    </div>
                  );
                })}
              </div>
            ))
          )}
        </div>
        <div className="palette-footer" aria-hidden="true">
          <span>
            <Kbd>↑</Kbd>
            <Kbd>↓</Kbd> to move
          </span>
          <span>
            <Kbd>↵</Kbd> to open
          </span>
          <span>
            <Kbd>esc</Kbd> to close
          </span>
        </div>
      </DialogContent>
    </Dialog>
  );
}
