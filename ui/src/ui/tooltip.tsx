import { cloneElement, useId, useRef, type JSX, type ReactElement, type ReactNode } from 'react';

import { cn } from './utils';
import './tooltip.css';

export interface TooltipProps {
  /** Текст подсказки. Пояснение, а не имя: имя элементу даёт его подпись или `aria-label`. */
  readonly content: ReactNode;
  /** С какой стороны от элемента показать подсказку. */
  readonly side?: 'top' | 'bottom' | 'left' | 'right';
  /** Один элемент управления или подпись, которую подсказка поясняет. */
  readonly children: ReactElement<{ 'aria-describedby'?: string }>;
  /**
   * Подсказка повторяет имя элемента зрячему — подпись кнопки-значка, у
   * которой имя уже есть в `aria-label`. Программе чтения она тогда не
   * сообщается: одно и то же дважды ей ни к чему.
   */
  readonly decorative?: boolean;
  readonly className?: string;
}

/**
 * Подсказка к элементу — на месте атрибута `title` (`ui-components`): `title`
 * не виден с клавиатуры и на сенсорном экране, а эта показывается и по
 * наведению, и по фокусу, и связана с элементом через `aria-describedby`.
 *
 * Без примитива Radix: подсказка стоит у выбранной стороны элемента
 * средствами CSS, а у края окна сдвигается внутрь (`fitBubble`) — пузырь,
 * вылезший за правый край, растянул бы страницу вбок. Внутри прокручиваемой
 * области её всё равно обрежет край — там пояснение пишут видимым текстом.
 */
export function Tooltip({ content, side = 'top', children, decorative = false, className }: TooltipProps): JSX.Element {
  const id = useId();
  const ref = useRef<HTMLSpanElement>(null);
  const fit = (): void => {
    const bubble = ref.current?.querySelector<HTMLElement>(':scope > .sc-tooltip-bubble');
    if (bubble !== null && bubble !== undefined) fitBubble(bubble, side);
  };
  return (
    <span ref={ref} className={cn('sc-tooltip', `sc-tooltip--${side}`, className)} onMouseEnter={fit} onFocus={fit}>
      {decorative ? children : cloneElement(children, { 'aria-describedby': id })}
      {decorative ? (
        <span aria-hidden="true" className="sc-tooltip-bubble">
          {content}
        </span>
      ) : (
        <span role="tooltip" id={id} className="sc-tooltip-bubble">
          {content}
        </span>
      )}
    </span>
  );
}

/** Поле от края окна, которое пузырь не переходит. */
const VIEWPORT_MARGIN = 8;

/**
 * Удержать пузырь в окне: сдвиг по горизонтали — переменной `--sc-tooltip-shift`,
 * которую учитывает `transform` стороны; боковой пузырь, которому места нет,
 * уходит вниз (`data-flip`). Меряется уже показанный пузырь: стили `:hover` и
 * `:focus-within` применяются раньше обработчика, и в кадре он уже разложен.
 */
export function fitBubble(bubble: HTMLElement, side: NonNullable<TooltipProps['side']>): void {
  bubble.style.removeProperty('--sc-tooltip-shift');
  delete bubble.dataset.flip;
  const view = bubble.ownerDocument.documentElement.clientWidth;
  let rect = bubble.getBoundingClientRect();
  if (rect.width === 0) return;
  if ((side === 'left' && rect.left < VIEWPORT_MARGIN) || (side === 'right' && rect.right > view - VIEWPORT_MARGIN)) {
    bubble.dataset.flip = 'bottom';
    rect = bubble.getBoundingClientRect();
  }
  const shift =
    rect.right > view - VIEWPORT_MARGIN ? view - VIEWPORT_MARGIN - rect.right : rect.left < VIEWPORT_MARGIN ? VIEWPORT_MARGIN - rect.left : 0;
  if (shift !== 0) bubble.style.setProperty('--sc-tooltip-shift', `${Math.round(shift)}px`);
}

export interface KbdProps {
  readonly children: ReactNode;
  readonly className?: string;
}

/** Клавиша или сочетание в тексте: `<Kbd>⌘K</Kbd>`. */
export function Kbd({ children, className }: KbdProps): JSX.Element {
  return <kbd className={cn('sc-kbd', className)}>{children}</kbd>;
}

export interface TruncateProps {
  /** Полный текст: виден с многоточием, целиком — в подсказке и программе чтения. */
  readonly text: string;
  /** Предел ширины; по умолчанию — ширина родителя. */
  readonly maxWidth?: string;
  readonly mono?: boolean;
  readonly className?: string;
}

/**
 * Длинная строка — путь, идентификатор, заголовок — в одну линию с
 * многоточием; целиком — подсказкой по наведению. Текст в разметке полный:
 * программа чтения и поиск по странице видят его весь.
 */
export function Truncate({ text, maxWidth, mono = false, className }: TruncateProps): JSX.Element {
  return (
    <Tooltip content={text} decorative>
      <span className={cn('sc-truncate', mono && 'sc-mono', className)} style={maxWidth === undefined ? undefined : { maxWidth }}>
        {text}
      </span>
    </Tooltip>
  );
}
