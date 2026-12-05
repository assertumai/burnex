import { unlinkSync } from 'node:fs';

/**
 * Снять файл или символическую ссылку — саму запись каталога, а не то, на что
 * она указывает. Отсутствие пути ошибкой не считается.
 *
 * `rmSync(path, { force: true })` для ссылок не годится: начиная с Node 25 он
 * идёт за ссылкой — на ссылке, ведущей в каталог, бросает `ERR_FS_EISDIR`, а
 * висячую ссылку молча оставляет на месте (`force` гасит `ENOENT` её цели).
 * `unlink` на всех поддерживаемых версиях снимает ровно названную запись.
 * Каталог этим вызовом не снимается: он отказывает так же, как отказывал
 * `rmSync` без `recursive`.
 */
export function removeFile(path: string): void {
  try {
    unlinkSync(path);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
  }
}
