/**
 * Возврат фокуса после закрытия диалога (`DialogContent`). Radix возвращает
 * фокус только на `DialogTrigger`, а витрина открывает диалоги состоянием, —
 * поэтому элемент, державший фокус в момент открытия, запоминается здесь и
 * получает фокус обратно при закрытии.
 *
 * Диалог, открытый из другого диалога, который при этом закрывается (палитра
 * команд → «New run»), наследует адрес возврата того: поле палитры, с которого
 * пришёл фокус, к закрытию второго диалога уже вне документа, и фокус упал бы
 * на `body`. Палитра уходит из документа в том же обновлении, в каком
 * открывается второй диалог, — тогда фокус в миг открытия уже на `body`, и
 * адрес берётся у диалога, который ещё не вернул фокус, но из документа ушёл.
 *
 * Модуль не трогает глобальный `document`: элементы приходят аргументами,
 * поэтому правила проверяются без браузера.
 */

/** Окно диалога, по которому ищется владелец фокуса, — класс `DialogContent`. */
export const DIALOG_CONTENT_SELECTOR = '.sc-dialog-content';

/** Минимум элемента, на который возвращается фокус. */
export interface FocusTarget {
  focus(options?: FocusOptions): void;
  readonly isConnected: boolean;
  closest?(selector: string): unknown;
}

const returnTargets = new WeakMap<object, FocusTarget>();
/** Открытые диалоги в порядке открытия — для наследования у закрывающегося. */
const opened: object[] = [];
const MAX_OPENED = 8;

function isDetached(dialog: object): boolean {
  return (dialog as { isConnected?: unknown }).isConnected === false;
}

function forget(dialog: object): void {
  returnTargets.delete(dialog);
  const index = opened.indexOf(dialog);
  if (index !== -1) opened.splice(index, 1);
}

function isFocusTarget(value: unknown): value is FocusTarget {
  return typeof value === 'object' && value !== null && typeof (value as FocusTarget).focus === 'function';
}

/**
 * Запоминает, куда вернуть фокус диалогу `dialog`. `active` — элемент в
 * фокусе в момент открытия, `body` — тело документа: фокус на нём значит «не
 * на чём», и возвращать его некуда.
 */
export function rememberFocusReturn(dialog: object, active: unknown, body: unknown): FocusTarget | undefined {
  forget(dialog);
  let target: FocusTarget | undefined;
  if (isFocusTarget(active) && active !== body) {
    const owner = active.closest?.(DIALOG_CONTENT_SELECTOR);
    target = (typeof owner === 'object' && owner !== null ? returnTargets.get(owner) : undefined) ?? active;
  } else {
    const closing = [...opened].reverse().find(isDetached);
    target = closing === undefined ? undefined : returnTargets.get(closing);
  }
  if (target === undefined) return undefined;
  returnTargets.set(dialog, target);
  opened.push(dialog);
  // Диалог, чьё закрытие так и не пришло, не держится вечно: вложенных окон бывает два-три.
  if (opened.length > MAX_OPENED) opened.shift();
  return target;
}

/**
 * Возвращает фокус, запомненный для `dialog`, если элемент ещё в документе.
 * `true` — фокус возвращён, и стандартное поведение Radix надо отменить.
 */
export function restoreFocusReturn(dialog: object): boolean {
  const target = returnTargets.get(dialog);
  forget(dialog);
  if (target === undefined || !target.isConnected) return false;
  target.focus({ preventScroll: true });
  return true;
}
