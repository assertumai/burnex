import { useId, type JSX, type ReactNode } from 'react';

import { cn } from './utils';
import './page.css';

export type PageWidth = 'narrow' | 'default' | 'wide' | 'full';

export interface PageProps {
  /**
   * Предел ширины полосы содержимого: `narrow` — форма в одну колонку,
   * `default` — экран из разделов и карточек, `wide` — широкая таблица,
   * `full` — без предела.
   */
  readonly width?: PageWidth;
  readonly className?: string;
  readonly children: ReactNode;
}

/**
 * Полоса экрана — одна анатомия на всю витрину: шапка (`PageHeader`), под
 * ней разделы (`Section`) с одним шагом отступа. Ширина ограничена токеном,
 * чтобы строка формы и абзац не растягивались на весь широкий монитор.
 */
export function Page({ width = 'default', className, children }: PageProps): JSX.Element {
  return <div className={cn('sc-page', `sc-page--${width}`, className)}>{children}</div>;
}

export interface SectionProps {
  /** Заголовок раздела; без него раздел — просто группа с отступом. */
  readonly title?: ReactNode;
  /** Одна строка пояснения под заголовком, приглушённо. */
  readonly description?: ReactNode;
  /** Число рядом с заголовком: сколько записей в разделе. */
  readonly count?: number;
  /** Тихие действия справа от заголовка: ссылка «All…», кнопка раздела. */
  readonly actions?: ReactNode;
  readonly className?: string;
  readonly children?: ReactNode;
}

/**
 * Раздел экрана: заголовок второго уровня, число, тихие действия справа и
 * содержимое. Заголовок связан с разделом (`aria-labelledby`) — по нему
 * программа чтения называет область.
 */
export function Section({ title, description, count, actions, className, children }: SectionProps): JSX.Element {
  const id = useId();
  const hasHead = title !== undefined || actions !== undefined;
  return (
    <section className={cn('sc-section', className)} {...(title === undefined ? {} : { 'aria-labelledby': id })}>
      {hasHead ? (
        <div className="sc-section-head">
          <div className="sc-section-heading">
            {title === undefined ? null : (
              <h2 id={id} className="sc-section-title">
                {title}
                {count === undefined ? null : <span className="sc-section-count">{count}</span>}
              </h2>
            )}
            {description === undefined ? null : <p className="sc-section-description">{description}</p>}
          </div>
          {actions === undefined ? null : <div className="sc-section-actions">{actions}</div>}
        </div>
      ) : null}
      {children}
    </section>
  );
}

export interface DescriptionListProps {
  readonly items: readonly { readonly term: ReactNode; readonly description: ReactNode; readonly key?: string }[];
  readonly className?: string;
}

/** Пары «название — значение» сеткой: сведения о версии, пакете, демоне. Название приглушено, значение — основным цветом. */
export function DescriptionList({ items, className }: DescriptionListProps): JSX.Element {
  return (
    <dl className={cn('sc-dl', className)}>
      {items.map((item, index) => (
        <div key={item.key ?? index} className="sc-dl-row">
          <dt>{item.term}</dt>
          <dd>{item.description}</dd>
        </div>
      ))}
    </dl>
  );
}
