/**
 * Адреса документации в подсказках диагностики.
 *
 * Подсказка обязана вести туда, где документ есть у всякого пользователя:
 * путь `docs/…md` существует только в исходниках репозитория, установленный
 * пакет каталога `docs/` не несёт. Справочник сайта — те же файлы `docs/`,
 * выложенные как есть (`website/pages.mjs`, `reference`).
 */
const REFERENCE = 'https://assertumai.github.io/burnex/ru/reference';

/** Страницы справочника: имя файла в `docs/` без расширения. */
export type ReferencePage = 'pipeline-format' | 'config' | 'plugins' | 'decisions' | 'run-layout' | 'packages';

/**
 * Адрес страницы справочника; `heading` — заголовок раздела как он написан в
 * документе: якорь из него строится тем же правилом, что и на сайте (строчные
 * буквы, пробелы дефисами, знаки препинания выброшены).
 */
export function docsUrl(page: ReferencePage, heading?: string): string {
  const url = `${REFERENCE}/${page}/`;
  if (heading === undefined) return url;
  const anchor = heading
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, '')
    .trim()
    .replace(/\s/g, '-');
  return `${url}#${anchor}`;
}
