import type { JSX } from 'react';

import './statusGlyph.css';

/**
 * Тон значка. Страница прогона перешла на `StatusBadge`/`StatusIcon` из
 * `@burnex/ui`; этот значок остаётся у карточки решения (`GateCard`), пока
 * она не переведена на общий язык состояний.
 */
export type RunTone = 'running' | 'attention' | 'success' | 'failed' | 'neutral';

/**
 * Значок состояния: у каждого тона свой силуэт, чтобы состояние читалось и
 * без цвета — кольцо у идущего, восклицание у ждущего человека, галочка,
 * крест, пунктир у не начатого. Рядом всегда стоит слово; значок его
 * сопровождает и потому скрыт от вспомогательных технологий, пока ему не
 * дали собственное имя (`label`).
 */
export function StatusGlyph({
  tone,
  size = 16,
  label,
}: {
  readonly tone: RunTone;
  readonly size?: number;
  /** Имя значка там, где слова рядом нет (узел графа). */
  readonly label?: string;
}): JSX.Element {
  return (
    <svg
      className={`status-glyph tone-${tone}`}
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.8}
      strokeLinecap="round"
      strokeLinejoin="round"
      {...(label === undefined ? { 'aria-hidden': true } : { role: 'img', 'aria-label': label })}
    >
      <StatusShape tone={tone} />
    </svg>
  );
}

/** Силуэт тона в системе координат 16×16 — отдельно, чтобы узел графа рисовал его в своём `<svg>`. */
export function StatusShape({ tone }: { readonly tone: RunTone }): JSX.Element {
  switch (tone) {
    case 'running':
      return <path className="status-spin" d="M8 1.9a6.1 6.1 0 1 1-6.1 6.1" />;
    case 'attention':
      return (
        <>
          <circle cx="8" cy="8" r="6.6" fill="currentColor" stroke="none" />
          <path className="status-knockout" d="M8 4.4v4.2M8 11.3v.2" />
        </>
      );
    case 'success':
      return (
        <>
          <circle cx="8" cy="8" r="6.1" />
          <path d="m5.2 8.2 1.9 1.9 3.7-3.9" />
        </>
      );
    case 'failed':
      return (
        <>
          <circle cx="8" cy="8" r="6.1" />
          <path d="m5.8 5.8 4.4 4.4M10.2 5.8l-4.4 4.4" />
        </>
      );
    case 'neutral':
      return <circle cx="8" cy="8" r="6.1" strokeDasharray="2.4 2.6" />;
  }
}
