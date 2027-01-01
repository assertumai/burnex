import { useSyncExternalStore } from 'react';

/** Та же таблица, что в `rust/crates/burnex-canvas/src/palette.rs`; сверяет `rust/vectors/canvas.json`. */
export const PALETTE: Readonly<Record<string, readonly [lightFill: string, lightLine: string, darkFill: string, darkLine: string]>> = {
  gray: ['#ece6de', '#74685c', '#2f2a25', '#a69c90'],
  red: ['#f9dcd7', '#b03a2e', '#47241f', '#f28b82'],
  orange: ['#fde3cd', '#c2561a', '#4a2d17', '#ff8a3d'],
  yellow: ['#fdf0b8', '#a07a0a', '#453a14', '#e9c84a'],
  green: ['#dbf0d9', '#2a7249', '#1f3826', '#8fd3a6'],
  teal: ['#d3efea', '#2a7d73', '#17393a', '#7ccfc3'],
  blue: ['#d9e8fa', '#2f6db5', '#1c3350', '#7fb0ec'],
  violet: ['#eadff7', '#8a4fb0', '#382a4c', '#c49be0'],
  pink: ['#fadfeb', '#a83f6c', '#46243a', '#ec8fb6'],
};

export interface Tone {
  readonly fill: string;
  readonly line: string;
}

/** Цвет объекта; без цвета — карточка нынешней темы. */
export function tone(color: string | undefined, dark: boolean): Tone {
  const entry = color === undefined ? undefined : PALETTE[color];
  if (entry === undefined) return { fill: 'var(--card)', line: 'var(--muted-foreground)' };
  return dark ? { fill: entry[2], line: entry[3] } : { fill: entry[0], line: entry[1] };
}

const DARK = '(prefers-color-scheme: dark)';

/** Тёмная ли тема: витрина следует за системой. */
export function useDark(): boolean {
  return useSyncExternalStore(
    (notify) => {
      const query = window.matchMedia(DARK);
      query.addEventListener('change', notify);
      return () => query.removeEventListener('change', notify);
    },
    () => window.matchMedia(DARK).matches,
    () => false,
  );
}
