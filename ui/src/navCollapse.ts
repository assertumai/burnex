/**
 * Свёрнутость групп бокового меню (`ui-dashboard`, «Меню — содержимое
 * routes.yml»). Группа свёрнута по объявлению файла маршрутов
 * (`nav_groups[].collapsed`), пока человек сам её не раскрыл или не свернул:
 * его выбор — привычка за этим браузером, а не состав меню, и живёт в
 * `localStorage` явным «свёрнута / раскрыта» по `id` группы. Модуль не знает
 * ни одной группы по имени — только то, что объявил файл и что выбрал человек.
 */

/** Явный выбор человека: `true` — свёрнута, `false` — раскрыта. Нет ключа — как объявил файл. */
export type NavGroupChoices = Readonly<Record<string, boolean>>;

/** Ключ выбора; прежний ключ хранил только перечень свёрнутых и читается как их явный выбор. */
export const NAV_GROUPS_KEY = 'burnex.nav.groups';
export const LEGACY_COLLAPSED_KEY = 'burnex.nav.collapsed';

/** Разобрать сохранённый выбор: новый ключ, иначе прежний перечень, иначе ничего. */
export function parseNavGroupChoices(stored: string | undefined, legacy: string | undefined): NavGroupChoices {
  try {
    if (stored !== undefined) {
      const parsed: unknown = JSON.parse(stored);
      if (parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)) {
        return Object.fromEntries(
          Object.entries(parsed).filter((entry): entry is [string, boolean] => typeof entry[1] === 'boolean'),
        );
      }
    }
    if (legacy !== undefined) {
      const parsed: unknown = JSON.parse(legacy);
      if (Array.isArray(parsed)) {
        return Object.fromEntries(parsed.filter((id): id is string => typeof id === 'string').map((id) => [id, true]));
      }
    }
  } catch {
    // Испорченная запись — то же, что её отсутствие: меню как объявлено.
  }
  return {};
}

/**
 * Свёрнута ли группа сейчас. `openedFor` — группа текущего экрана, раскрытая
 * переходом на него: она видна, пока человек на этом экране, но выбор не
 * записывается — уйдя с редкого экрана, меню снова становится коротким.
 */
export function isNavGroupCollapsed(
  group: { readonly id: string; readonly collapsed: boolean },
  choices: NavGroupChoices,
  openedFor: string | undefined,
): boolean {
  if (group.id === openedFor) return false;
  return choices[group.id] ?? group.collapsed;
}
