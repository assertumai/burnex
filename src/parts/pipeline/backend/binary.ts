import { accessSync, constants, statSync } from 'node:fs';
import { delimiter, resolve } from 'node:path';

/**
 * Найти исполняемый файл команды так, как его найдёт запуск процесса: путь с
 * разделителем берётся как есть (относительный — от `cwd`), голое имя ищется
 * по каталогам `PATH`. `undefined` — команда не найдена либо не исполняема.
 *
 * Проверка намеренно POSIX-ная, как и запуск шага: расширений `PATHEXT` она
 * не перебирает.
 */
export function findExecutable(command: string, pathEnv: string | undefined, cwd: string): string | undefined {
  if (command.includes('/')) {
    const file = resolve(cwd, command);
    return isExecutable(file) ? file : undefined;
  }
  if (pathEnv === undefined || pathEnv === '') return undefined;
  for (const dir of pathEnv.split(delimiter)) {
    // Пустой и относительный каталог `PATH` отсчитываются от рабочей
    // директории — так их читает и запуск процесса.
    const candidate = resolve(cwd, dir, command);
    if (isExecutable(candidate)) return candidate;
  }
  return undefined;
}

function isExecutable(file: string): boolean {
  try {
    if (!statSync(file).isFile()) return false;
    accessSync(file, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * Сообщение об отсутствующем CLI бэкенда — одно на предстартовую проверку и
 * на отказ запуска посреди прогона: что не найдено, для какого бэкенда и чем
 * это чинится.
 */
export function describeMissingBinary(backend: string, binary: string): { readonly message: string; readonly hint: string } {
  return {
    message: `CLI бэкенда ${backend} не запускается: команда ${binary} не найдена либо не исполняема`,
    hint: `Установите CLI бэкенда ${backend} и убедитесь, что ${binary} виден в PATH, либо укажите путь к нему ключом backends.${backend}.command. Проверить окружение целиком — burnex doctor`,
  };
}
