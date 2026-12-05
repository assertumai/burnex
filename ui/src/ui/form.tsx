import {
  cloneElement,
  forwardRef,
  isValidElement,
  useId,
  type InputHTMLAttributes,
  type JSX,
  type ReactElement,
  type ReactNode,
  type TextareaHTMLAttributes,
} from 'react';

import { Button } from './button';
import { cn } from './utils';
import './form.css';

interface FieldControlProps {
  readonly id?: string;
  readonly 'aria-describedby'?: string;
  readonly 'aria-invalid'?: boolean;
  readonly 'aria-required'?: boolean;
}

export interface FieldProps {
  /** Подпись над полем. */
  readonly label: ReactNode;
  /** Пояснение под полем приглушённым кеглем: что значит пустое, откуда умолчание. */
  readonly help?: ReactNode;
  /** Отказ проверки — у поля, а не плашкой; поле помечается `aria-invalid`. */
  readonly error?: ReactNode;
  /** Обязательное поле: слово «required» рядом с подписью, а не только звёздочка. */
  readonly required?: boolean;
  /** Тихое действие справа от подписи: «Reset», «Copy». */
  readonly labelAction?: ReactNode;
  /**
   * Своё `id` поля, если элемент управления не один или не первый ребёнок.
   * Иначе `Field` выдаёт `id` сам и ставит его единственному ребёнку.
   */
  readonly htmlFor?: string;
  readonly className?: string;
  /** Один элемент управления: `Input`, `Textarea`, `Combobox`, триггер `Select`. */
  readonly children: ReactNode;
}

/**
 * Поле формы — подпись над полем, пояснение под ним, отказ проверки рядом
 * (`ui-dashboard`, «Формы»). Подпись связана с полем (`for`/`id`), пояснение и
 * отказ — описанием (`aria-describedby`): программа чтения называет их вместе
 * с полем.
 */
export function Field({ label, help, error, required = false, labelAction, htmlFor, className, children }: FieldProps): JSX.Element {
  const generated = useId();
  const child = isValidElement<FieldControlProps>(children) ? (children as ReactElement<FieldControlProps>) : undefined;
  const id = htmlFor ?? child?.props.id ?? generated;
  const helpId = `${id}-help`;
  const errorId = `${id}-error`;
  const describedBy = [error === undefined || error === null || error === false ? undefined : errorId, help === undefined ? undefined : helpId]
    .filter((value): value is string => value !== undefined)
    .join(' ');
  const invalid = error !== undefined && error !== null && error !== false;
  const control =
    child === undefined || htmlFor !== undefined
      ? children
      : cloneElement(child, {
          id,
          ...(describedBy === '' ? {} : { 'aria-describedby': describedBy }),
          ...(invalid ? { 'aria-invalid': true } : {}),
          ...(required ? { 'aria-required': true } : {}),
        });
  return (
    <div className={cn('sc-field', invalid && 'sc-field--invalid', className)}>
      <div className="sc-field-label-row">
        <label className="sc-field-label" htmlFor={id}>
          {label}
          {required ? <span className="sc-field-required">required</span> : null}
        </label>
        {labelAction === undefined ? null : <span className="sc-field-label-action">{labelAction}</span>}
      </div>
      {control}
      {invalid ? (
        <div id={errorId} className="sc-field-error">
          {error}
        </div>
      ) : null}
      {help === undefined ? null : (
        <div id={helpId} className="sc-field-help">
          {help}
        </div>
      )}
    </div>
  );
}

/** Многострочное поле — тот же вид, что у `Input`. */
export const Textarea = forwardRef<HTMLTextAreaElement, TextareaHTMLAttributes<HTMLTextAreaElement>>(function Textarea(
  { className, ...props },
  ref,
) {
  return <textarea ref={ref} className={cn('sc-input', 'sc-textarea', className)} {...props} />;
});

export interface CheckboxProps extends Omit<InputHTMLAttributes<HTMLInputElement>, 'type'> {
  /** Подпись справа от флажка; без неё флажку нужен `aria-label`. */
  readonly label?: ReactNode;
  /** Пояснение под подписью приглушённо. */
  readonly description?: ReactNode;
}

/** Флажок с подписью: вся строка нажимается, флажок цветом акцента. */
export const Checkbox = forwardRef<HTMLInputElement, CheckboxProps>(function Checkbox(
  { label, description, className, ...props },
  ref,
) {
  const input = <input ref={ref} type="checkbox" className="sc-checkbox-input" {...props} />;
  if (label === undefined) return <span className={cn('sc-checkbox', className)}>{input}</span>;
  return (
    <label className={cn('sc-checkbox', props.disabled === true && 'sc-checkbox--disabled', className)}>
      {input}
      <span className="sc-checkbox-text">
        <span className="sc-checkbox-label">{label}</span>
        {description === undefined ? null : <span className="sc-checkbox-description">{description}</span>}
      </span>
    </label>
  );
});

export interface SaveBarProps {
  /** Есть несохранённые правки: строка говорит «Unsaved changes», «Save» доступна. */
  readonly dirty: boolean;
  /** Запрос сохранения идёт: кнопки заняты, подпись — «Saving…». */
  readonly busy?: boolean;
  readonly onSave: () => void;
  /** Вернуть сохранённое. Без него кнопки «Discard» нет. */
  readonly onDiscard?: () => void;
  readonly saveLabel?: string;
  /** Что запись затронет: «Written to ~/.burnex/config.yml». Показывается, когда правок нет. */
  readonly note?: ReactNode;
  /** Сохранить нельзя, пока поле не исправлено: «Save» недоступна, причина — словами. */
  readonly blocked?: ReactNode;
  readonly className?: string;
}

/**
 * Полоса сохранения формы: внизу экрана, прилипает к краю окна, пока форма
 * длиннее экрана. Слева — состояние словами («Unsaved changes» с отметкой,
 * иначе пояснение), справа — «Discard» и «Save». Одна полоса на форму:
 * кнопка сохранения не ищется глазами среди полей.
 */
export function SaveBar({
  dirty,
  busy = false,
  onSave,
  onDiscard,
  saveLabel = 'Save changes',
  note,
  blocked,
  className,
}: SaveBarProps): JSX.Element {
  const isBlocked = blocked !== undefined && blocked !== null && blocked !== false;
  return (
    <div className={cn('sc-savebar', dirty && 'sc-savebar--dirty', className)}>
      <div className="sc-savebar-status" role="status">
        {isBlocked && dirty ? (
          <span className="sc-savebar-blocked">{blocked}</span>
        ) : dirty ? (
          <>
            <span className="sc-savebar-dot" aria-hidden="true" />
            Unsaved changes
          </>
        ) : (
          <span className="sc-savebar-note">{note ?? 'All changes saved'}</span>
        )}
      </div>
      <div className="sc-savebar-actions">
        {onDiscard === undefined ? null : (
          <Button variant="ghost" disabled={!dirty || busy} onClick={onDiscard}>
            Discard
          </Button>
        )}
        <Button variant="primary" disabled={!dirty || busy || isBlocked} onClick={onSave}>
          {busy ? 'Saving…' : saveLabel}
        </Button>
      </div>
    </div>
  );
}
