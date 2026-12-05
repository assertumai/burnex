import { forwardRef, type ButtonHTMLAttributes } from 'react';

import { cn } from './utils';
import './button.css';

/**
 * Иерархия действий (`ui-components`): `primary` — залитая кнопка главного
 * действия, одна на экран или диалог; `secondary` (и прежние `default`,
 * `outline`) — обычное действие с рамкой; `danger` — залитая кнопка
 * необратимого действия, место ей в подтверждении; `destructive` — прежняя
 * контурная кнопка опасного действия в строке; `ghost` и `link` — тихие.
 */
export type ButtonVariant = 'default' | 'primary' | 'secondary' | 'outline' | 'destructive' | 'danger' | 'ghost' | 'link';
export type ButtonSize = 'default' | 'sm' | 'icon';

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  readonly variant?: ButtonVariant;
  readonly size?: ButtonSize;
}

/**
 * Кнопка витрины и плагина — та же вёрстка, что и у встроенных экранов, без
 * своего CSS у плагина (`ui-components`, «Плагин рисует кнопку витрины»).
 * Кнопка из одного значка (`size="icon"`) обязана нести `aria-label`:
 * доступного имени у значка нет.
 */
export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  { className, variant = 'default', size = 'default', type = 'button', ...props },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      className={cn('sc-button', `sc-button--${variant}`, `sc-button--${size}`, className)}
      {...props}
    />
  );
});
