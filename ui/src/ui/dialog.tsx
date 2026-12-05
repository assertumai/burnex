import { forwardRef, useRef, type ComponentPropsWithoutRef, type HTMLAttributes, type JSX } from 'react';
import * as DialogPrimitive from '@radix-ui/react-dialog';

import { rememberFocusReturn, restoreFocusReturn } from './focusReturn';
import { Icon } from './icon';
import { cn } from './utils';
import './dialog.css';

export const Dialog = DialogPrimitive.Root;
export const DialogTrigger = DialogPrimitive.Trigger;

/**
 * Куда вернуть фокус, когда диалог закрыт. Radix возвращает его только на
 * `DialogTrigger`, а витрина открывает диалоги состоянием — без него фокус
 * падал на `body`, и человек с клавиатуры терял место на странице. Элемент,
 * державший фокус в момент открытия, запоминается и получает фокус обратно,
 * если он ещё в документе; правила — в `focusReturn.ts`.
 */
export const DialogContent = forwardRef<HTMLDivElement, ComponentPropsWithoutRef<typeof DialogPrimitive.Content>>(
  function DialogContent({ className, children, onOpenAutoFocus, onCloseAutoFocus, ...props }, ref) {
    const owner = useRef<object | null>(null);
    return (
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="sc-dialog-overlay" />
        <DialogPrimitive.Content
          ref={ref}
          className={cn('sc-dialog-content', className)}
          onOpenAutoFocus={(event) => {
            // Фокус ещё на том, что открыло диалог: Radix переносит его после этого события.
            owner.current = event.currentTarget ?? null;
            if (owner.current !== null) rememberFocusReturn(owner.current, document.activeElement, document.body);
            onOpenAutoFocus?.(event);
          }}
          onCloseAutoFocus={(event) => {
            onCloseAutoFocus?.(event);
            const dialog = owner.current;
            owner.current = null;
            if (event.defaultPrevented || dialog === null) return;
            if (restoreFocusReturn(dialog)) event.preventDefault();
          }}
          {...props}
        >
          {children}
          <DialogPrimitive.Close className="sc-dialog-close" aria-label="Close">
            <Icon name="x" size={16} />
          </DialogPrimitive.Close>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    );
  },
);

export function DialogHeader({ className, ...props }: HTMLAttributes<HTMLDivElement>): JSX.Element {
  return <div className={cn('sc-dialog-header', className)} {...props} />;
}

export function DialogFooter({ className, ...props }: HTMLAttributes<HTMLDivElement>): JSX.Element {
  return <div className={cn('sc-dialog-footer', className)} {...props} />;
}

export const DialogTitle = forwardRef<HTMLHeadingElement, ComponentPropsWithoutRef<typeof DialogPrimitive.Title>>(
  function DialogTitle({ className, ...props }, ref) {
    return <DialogPrimitive.Title ref={ref} className={cn('sc-dialog-title', className)} {...props} />;
  },
);

export const DialogDescription = forwardRef<
  HTMLParagraphElement,
  ComponentPropsWithoutRef<typeof DialogPrimitive.Description>
>(function DialogDescription({ className, ...props }, ref) {
  return <DialogPrimitive.Description ref={ref} className={cn('sc-dialog-description', className)} {...props} />;
});
