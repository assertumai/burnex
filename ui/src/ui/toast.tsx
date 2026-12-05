import { useEffect, useRef, useSyncExternalStore, type JSX, type ReactNode } from 'react';

import { Icon } from './icon';
import { cn } from './utils';
import './toast.css';

/**
 * Сообщение об исходе действия — всплывающей плашкой и живой областью
 * (`ui-components`): «прогон запущен», «файлы удалены», «не удалось сохранить».
 *
 * Хранилище — модуль, а не контекст React: `@burnex/ui` на странице один
 * (таблица общих модулей), и плагин, позвавший `toast()`, попадает в ту же
 * очередь, что и встроенный экран. Рисует её один `<Toaster />` каркаса.
 *
 * Плашка — для исхода, который иначе не виден. Отказ рядом с элементом
 * управления остаётся там же сообщением `Alert`: плашка уходит сама, и
 * единственным носителем причины отказа она быть не должна. Решение, которого
 * ждёт прогон, плашкой не сообщается вовсе — у него свой экран и счётчик меню.
 */

export type ToastVariant = 'default' | 'success' | 'error';

export interface ToastAction {
  readonly label: string;
  readonly onClick: () => void;
}

export interface ToastOptions {
  readonly title: ReactNode;
  readonly description?: ReactNode;
  readonly variant?: ToastVariant;
  /** Одно действие по следам сообщения: «View», «Undo». Нажатие закрывает плашку. */
  readonly action?: ToastAction;
  /**
   * Сколько плашка держится, мс. По умолчанию пять секунд, у отказа — десять;
   * `0` — не уходит сама, только крестиком.
   */
  readonly duration?: number;
  /** Свой ключ: повторное сообщение с тем же ключом заменяет прежнее, а не встаёт рядом. */
  readonly id?: string;
}

export interface ToastRecord extends Omit<ToastOptions, 'id' | 'variant' | 'duration'> {
  readonly id: string;
  readonly variant: ToastVariant;
  readonly duration: number;
}

/** Больше плашек разом на экране не стоит: старшие уступают место новым. */
export const TOAST_LIMIT = 4;

const DEFAULT_DURATION = 5000;
const ERROR_DURATION = 10000;

let records: readonly ToastRecord[] = [];
let counter = 0;
const listeners = new Set<() => void>();

function publish(next: readonly ToastRecord[]): void {
  records = next;
  for (const listener of listeners) listener();
}

/** Показать сообщение. Возвращает ключ плашки — им её можно закрыть раньше срока. */
export function toast(options: ToastOptions): string {
  const { id: requested, variant = 'default', duration, ...rest } = options;
  counter += 1;
  const id = requested ?? `toast-${counter}`;
  const record: ToastRecord = {
    ...rest,
    id,
    variant,
    duration: duration ?? (variant === 'error' ? ERROR_DURATION : DEFAULT_DURATION),
  };
  const others = records.filter((item) => item.id !== id);
  publish([...others, record].slice(-TOAST_LIMIT));
  return id;
}

/** Закрыть плашку по ключу; без ключа — все. */
export function dismissToast(id?: string): void {
  publish(id === undefined ? [] : records.filter((item) => item.id !== id));
}

/** Плашки на экране, старшие первыми. */
export function getToasts(): readonly ToastRecord[] {
  return records;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function ToastItem({ record }: { readonly record: ToastRecord }): JSX.Element {
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  const stop = (): void => {
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = undefined;
  };
  const start = (): void => {
    stop();
    if (record.duration > 0) timer.current = setTimeout(() => dismissToast(record.id), record.duration);
  };

  // Отсчёт перезапускается с каждой заменой плашки тем же ключом.
  useEffect(() => {
    start();
    return stop;
  }, [record]);

  return (
    <li
      className={cn('sc-toast', `sc-toast--${record.variant}`)}
      // Отказ читалка обязана назвать сразу; остальное — в свой черёд, через область `role="status"` вокруг.
      role={record.variant === 'error' ? 'alert' : undefined}
      // Пока человек читает или тянется к действию, плашка не уходит.
      onMouseEnter={stop}
      onMouseLeave={start}
      onFocus={stop}
      onBlur={start}
    >
      <div className="sc-toast-body">
        <div className="sc-toast-title">{record.title}</div>
        {record.description === undefined ? null : <div className="sc-toast-description">{record.description}</div>}
      </div>
      {record.action === undefined ? null : (
        <button
          type="button"
          className="sc-toast-action"
          onClick={() => {
            record.action?.onClick();
            dismissToast(record.id);
          }}
        >
          {record.action.label}
        </button>
      )}
      <button type="button" className="sc-toast-close" aria-label="Dismiss" onClick={() => dismissToast(record.id)}>
        <Icon name="x" size={14} />
      </button>
    </li>
  );
}

/**
 * Место плашек — одно на страницу, его ставит каркас. Область `role="status"`
 * отрисована всегда, а не появляется вместе с первой плашкой: читалка
 * объявляет только то, что добавлено в уже существующую живую область.
 */
export function Toaster(): JSX.Element {
  const items = useSyncExternalStore(subscribe, getToasts, getToasts);
  return (
    <div className="sc-toaster" role="status" aria-live="polite" aria-label="Notifications">
      <ol className="sc-toaster-list">
        {items.map((record) => (
          <ToastItem key={record.id} record={record} />
        ))}
      </ol>
    </div>
  );
}
