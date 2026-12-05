/**
 * Тема витрины — выбор человека за этим браузером (`ui-dashboard`, «Тема
 * выбирается человеком»): системная, светлая или тёмная. Хранится в
 * `localStorage`, как и остальные привычки меню, а не в файлах проекта.
 *
 * Цвета обеих схем объявлены в `styles.css` через `light-dark()`; выбор лишь
 * ставит `data-theme` на `<html>`, а тот — `color-scheme`. Системная тема —
 * отсутствие атрибута: страница следует `prefers-color-scheme`.
 */

export type ThemePreference = 'system' | 'light' | 'dark';

export const THEME_PREFERENCES: readonly ThemePreference[] = ['system', 'light', 'dark'];

/** Ключ хранилища — тот же читает скрипт в `index.html`, ставящий тему до первой отрисовки. */
export const THEME_STORAGE_KEY = 'burnex.theme';

/** Значение хранилища → выбор; всё незнакомое читается как системная тема. */
export function parseThemePreference(stored: string | null | undefined): ThemePreference {
  return stored === 'light' || stored === 'dark' ? stored : 'system';
}

export function readThemePreference(): ThemePreference {
  try {
    return parseThemePreference(globalThis.localStorage?.getItem(THEME_STORAGE_KEY));
  } catch {
    return 'system';
  }
}

/** Поставить тему на страницу и запомнить выбор. Без хранилища выбор живёт до перезагрузки. */
export function applyThemePreference(preference: ThemePreference): void {
  if (typeof document !== 'undefined') {
    if (preference === 'system') delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = preference;
  }
  try {
    if (preference === 'system') globalThis.localStorage?.removeItem(THEME_STORAGE_KEY);
    else globalThis.localStorage?.setItem(THEME_STORAGE_KEY, preference);
  } catch {
    // Нет хранилища — нет памяти; тема всё равно применена.
  }
}

/**
 * Схема, которой страница показана сейчас: явный выбор либо системная
 * настройка. Нужна тем, кто рисует не стилями, а скриптом (Mermaid).
 */
export function resolvedColorScheme(): 'light' | 'dark' {
  if (typeof document !== 'undefined') {
    const explicit = document.documentElement.dataset.theme;
    if (explicit === 'light' || explicit === 'dark') return explicit;
  }
  if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
    return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
  }
  return 'dark';
}
