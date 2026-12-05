import type { JSX, ReactNode } from 'react';

import { Button } from './button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from './dialog';

export interface ConfirmDialogProps {
  readonly open: boolean;
  /** Закрытие любым путём — «Cancel», Esc, щелчок мимо, крестик. */
  readonly onOpenChange: (open: boolean) => void;
  /** Вопрос одной строкой: «Delete 3 runs?». */
  readonly title: ReactNode;
  /** Последствие словами: что произойдёт и можно ли это вернуть. */
  readonly description?: ReactNode;
  /** Подробности под описанием — перечень затронутого, отказ запроса. */
  readonly children?: ReactNode;
  /** Подпись подтверждения называет действие: «Delete», а не «OK». */
  readonly confirmLabel?: string;
  readonly cancelLabel?: string;
  /** `danger` — действие необратимо: кнопка подтверждения залита цветом опасности, фокус стоит на отмене. */
  readonly variant?: 'default' | 'danger';
  /** Запрос идёт: обе кнопки заняты, окно не закрывается. */
  readonly busy?: boolean;
  readonly onConfirm: () => void;
}

/**
 * Подтверждение действия окном поверх страницы (`ui-components`) — на месте
 * `window.confirm` и строчных «yes / no». Построено на `Dialog`: фокус заперт
 * внутри, Esc закрывает, по закрытии фокус возвращается к вызвавшей кнопке.
 *
 * Закрытие — дело вызывающего: `onConfirm` не закрывает окно сам, чтобы
 * отказ запроса показался в нём же (`children`), а не потерялся вместе с ним.
 */
export function ConfirmDialog({
  open,
  onOpenChange,
  title,
  description,
  children,
  confirmLabel = 'Confirm',
  cancelLabel = 'Cancel',
  variant = 'default',
  busy = false,
  onConfirm,
}: ConfirmDialogProps): JSX.Element {
  return (
    <Dialog open={open} onOpenChange={(next) => (busy ? undefined : onOpenChange(next))}>
      <DialogContent
        className="sc-confirm"
        {...(description === undefined ? { 'aria-describedby': undefined } : {})}
        // Необратимое действие не должно срабатывать от случайного Enter: первой в фокусе стоит отмена.
        onOpenAutoFocus={(event) => {
          if (variant !== 'danger') return;
          event.preventDefault();
          (event.currentTarget as HTMLElement).querySelector<HTMLElement>('[data-confirm-cancel]')?.focus();
        }}
      >
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          {description === undefined ? null : <DialogDescription>{description}</DialogDescription>}
        </DialogHeader>
        {children}
        <DialogFooter>
          <Button variant="secondary" data-confirm-cancel="" disabled={busy} onClick={() => onOpenChange(false)}>
            {cancelLabel}
          </Button>
          <Button variant={variant === 'danger' ? 'danger' : 'primary'} disabled={busy} onClick={onConfirm}>
            {confirmLabel}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
