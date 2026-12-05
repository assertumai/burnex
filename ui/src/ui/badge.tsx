import { forwardRef, type HTMLAttributes, type JSX } from 'react';

import { cn } from './utils';
import './badge.css';

export type BadgeVariant = 'default' | 'secondary' | 'outline' | 'destructive' | 'success' | 'running' | 'warning';

export interface BadgeProps extends HTMLAttributes<HTMLSpanElement> {
  readonly variant?: BadgeVariant;
}

/**
 * Бейдж витрины — слой, тир, метка. Варианты `running`, `success`,
 * `destructive` и `warning` красятся шкалой токенов `--status-*`. Статус
 * прогона, работы и шага показывает не он, а `StatusBadge` (`status.tsx`):
 * там к цвету добавлены значок своей формы и слово из общего словаря.
 */
export const Badge = forwardRef<HTMLSpanElement, BadgeProps>(function Badge(
  { className, variant = 'outline', ...props },
  ref,
) {
  return <span ref={ref} className={cn('sc-badge', `sc-badge--${variant}`, className)} {...props} />;
});

/**
 * Вариант бейджа по статусу прогона или пункта очереди: идущее — цветом хода,
 * ждущее человека — янтарным, завершённое — успеха, отказавшее — отказа,
 * остальное — нейтральный контур. Новому коду статус показывает `StatusBadge`.
 */
export function statusBadgeVariant(status: string | undefined): BadgeVariant {
  switch (status) {
    case 'running':
    case 'in_progress':
      return 'running';
    case 'waiting':
      return 'warning';
    case 'success':
    case 'done':
    case 'accepted':
      return 'success';
    case 'failed':
    case 'budget_exceeded':
    case 'canceled':
    case 'rejected':
      return 'destructive';
    default:
      return 'outline';
  }
}

export interface CountBadgeProps {
  readonly count: number;
  /**
   * Что именно посчитано — словами для программы чтения: «2 decisions
   * waiting». Само число без слов ей ничего не говорит.
   */
  readonly label: string;
  /** `attention` — здесь ждут человека (янтарный); `quiet` — просто число. */
  readonly tone?: 'attention' | 'quiet';
  readonly className?: string;
}

/**
 * Счётчик на пункте меню, вкладке, кнопке. Ноль не рисуется вовсе: пустой
 * счётчик — шум, а не сведение. Больше 99 показывается как «99+».
 */
export function CountBadge({ count, label, tone = 'attention', className }: CountBadgeProps): JSX.Element | null {
  if (count <= 0) return null;
  return (
    <span className={cn('sc-count', `sc-count--${tone}`, className)}>
      {/* Число читается и глазами, и программой чтения; слова после него видит только она. */}
      {count > 99 ? '99+' : count}
      <span className="sc-count-label"> {label}</span>
    </span>
  );
}
