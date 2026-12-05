import type { JSX, ReactNode } from 'react';

import { Button } from './button';
import { Icon } from './icon';
import type { IconName } from './iconData';
import { cn } from './utils';
import './emptyState.css';

export interface EmptyStateProps {
  /** Что здесь бывает — «No secrets yet», а не «Empty». */
  readonly title: ReactNode;
  /** Почему пусто и как это сюда попадает: одна-две строки, можно с командой в `<code>`. */
  readonly description?: ReactNode;
  /** Одно следующее действие — кнопка или ссылка. */
  readonly action?: ReactNode;
  /** Значок набора над заголовком. */
  readonly icon?: IconName;
  /** `compact` — пустой раздел внутри экрана: меньше воздуха, без рамки. */
  readonly size?: 'default' | 'compact';
  readonly className?: string;
}

/** Пустое состояние списка — что здесь бывает, почему пусто и одно следующее действие. */
export function EmptyState({ title, description, action, icon, size = 'default', className }: EmptyStateProps): JSX.Element {
  return (
    <div className={cn('sc-empty', size === 'compact' && 'sc-empty--compact', className)}>
      {icon === undefined ? null : (
        <span className="sc-empty-icon">
          <Icon name={icon} size={20} />
        </span>
      )}
      <div className="sc-empty-title">{title}</div>
      {description === undefined ? null : <div className="sc-empty-description">{description}</div>}
      {action === undefined ? null : <div className="sc-empty-action">{action}</div>}
    </div>
  );
}

export interface ErrorStateProps {
  /** Что не удалось: «Couldn't load secrets». */
  readonly title: ReactNode;
  /** Причина — текст отказа демона или сети. */
  readonly description?: ReactNode;
  /** Повторить запрос. Без него кнопки нет. */
  readonly onRetry?: () => void;
  readonly retryLabel?: string;
  /** Запрос повтора идёт: кнопка занята. */
  readonly retrying?: boolean;
  /** Технические подробности — под раскрытием, не на виду. */
  readonly details?: ReactNode;
  /** `compact` — отказ одного раздела, а не всего экрана. */
  readonly size?: 'default' | 'compact';
  readonly className?: string;
}

/**
 * Отказ загрузки — что не удалось, почему и «Retry» (`ui-dashboard`, «Единая
 * анатомия экрана»). `role="alert"`: состояние появляется в ответ на запрос, и
 * программа чтения обязана его назвать. Отказ действия пользователя (сохранить,
 * удалить) сюда не относится — он у поля или плашкой `toast`.
 */
export function ErrorState({
  title,
  description,
  onRetry,
  retryLabel = 'Retry',
  retrying = false,
  details,
  size = 'default',
  className,
}: ErrorStateProps): JSX.Element {
  return (
    <div role="alert" className={cn('sc-empty', 'sc-error-state', size === 'compact' && 'sc-empty--compact', className)}>
      <span className="sc-empty-icon">
        <Icon name="circle-alert" size={20} />
      </span>
      <div className="sc-empty-title">{title}</div>
      {description === undefined ? null : <div className="sc-empty-description">{description}</div>}
      {details === undefined ? null : (
        <details className="sc-error-details">
          <summary>Technical details</summary>
          <div>{details}</div>
        </details>
      )}
      {onRetry === undefined ? null : (
        <div className="sc-empty-action">
          <Button variant="secondary" size="sm" disabled={retrying} onClick={onRetry}>
            <Icon name="refresh-cw" size={14} />
            {retrying ? 'Retrying…' : retryLabel}
          </Button>
        </div>
      )}
    </div>
  );
}
