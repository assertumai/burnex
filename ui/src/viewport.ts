import { useSyncExternalStore } from 'react';

/**
 * Узкое окно — телефон и узкий планшет: та же граница, что у `@media
 * (max-width: 48rem)` в стилях. Каркас прячет меню за край, граф работ
 * становится списком, лог переносит строки.
 */
export const NARROW_VIEWPORT_QUERY = '(max-width: 48rem)';

/** Окно планшета и уже: граф работ, не помещающийся в ширину, здесь тоже становится списком. */
export const TABLET_VIEWPORT_QUERY = '(max-width: 64rem)';

/** Отвечает ли окно запросу; без `matchMedia` (статический рендер, тесты) — нет. */
export function useMediaQuery(query: string): boolean {
  return useSyncExternalStore(
    (listener) => {
      if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return () => undefined;
      const media = window.matchMedia(query);
      media.addEventListener('change', listener);
      return () => media.removeEventListener('change', listener);
    },
    () => typeof window.matchMedia === 'function' && window.matchMedia(query).matches,
    () => false,
  );
}

/** Окно уже границы `NARROW_VIEWPORT_QUERY`. */
export function useNarrowViewport(): boolean {
  return useMediaQuery(NARROW_VIEWPORT_QUERY);
}
