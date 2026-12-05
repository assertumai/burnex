import type { CSSProperties, JSX } from 'react';

import { cn } from './utils';
import './skeleton.css';

export interface SkeletonProps {
  /** Ширина: число — пиксели, строка — любая длина CSS. По умолчанию во всю ширину. */
  readonly width?: number | string;
  /** Высота строки: по умолчанию высота строки текста. */
  readonly height?: number | string;
  readonly className?: string;
}

/** Заглушка одного элемента на время загрузки: серый брусок той же формы, что придёт. Для программы чтения не существует. */
export function Skeleton({ width, height, className }: SkeletonProps): JSX.Element {
  const style: CSSProperties = {};
  if (width !== undefined) style.width = width;
  if (height !== undefined) style.height = height;
  return <span aria-hidden="true" className={cn('sc-skeleton', className)} style={style} />;
}

export interface LoadingStateProps {
  /** Что грузится — для программы чтения: «Loading secrets…». */
  readonly label?: string;
  /** Вид заглушки: строки таблицы, карточки сеткой или поля формы. */
  readonly variant?: 'list' | 'cards' | 'form';
  /** Сколько строк, карточек или полей. */
  readonly rows?: number;
  readonly className?: string;
}

const WIDTHS = ['62%', '48%', '71%', '55%', '66%', '40%'];

/**
 * Загрузка экрана или раздела — заглушки формы будущего содержимого, а не
 * слово «Loading…» в рамке (`ui-dashboard`, «Единая анатомия экрана»).
 * Появляется с задержкой: быстрый локальный ответ не мелькает заглушкой.
 * Область `role="status"` называет загрузку программе чтения.
 */
export function LoadingState({ label = 'Loading…', variant = 'list', rows = 4, className }: LoadingStateProps): JSX.Element {
  const items = Array.from({ length: rows }, (_, index) => index);
  return (
    <div role="status" aria-busy="true" className={cn('sc-loading', `sc-loading--${variant}`, className)}>
      <span className="sc-loading-label">{label}</span>
      {variant === 'cards'
        ? items.map((index) => (
            <div key={index} className="sc-loading-card">
              <Skeleton width="40%" height="1rem" />
              <Skeleton width={WIDTHS[index % WIDTHS.length] ?? '50%'} />
              <Skeleton width="30%" />
            </div>
          ))
        : variant === 'form'
          ? items.map((index) => (
              <div key={index} className="sc-loading-field">
                <Skeleton width="8rem" height=".8rem" />
                <Skeleton height="var(--control-height)" />
              </div>
            ))
          : items.map((index) => (
              <div key={index} className="sc-loading-row">
                <Skeleton width="1rem" height="1rem" />
                <Skeleton width={WIDTHS[index % WIDTHS.length] ?? '50%'} />
                <Skeleton width="5rem" />
              </div>
            ))}
    </div>
  );
}
