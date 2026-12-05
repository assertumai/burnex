import { existsSync } from 'node:fs';
import { basename } from 'node:path';

import { defaultPipelineFile } from '../../../kernel/dirs.js';
import { BurnexError } from '../../../kernel/errors.js';

/**
 * Пайплайн по умолчанию для команды, вызванной без цели. Каталог без
 * `burnex.yml` — первое, на что натыкается новый пользователь, набравший
 * `burnex run` не там или раньше `burnex init`: отказ говорит не «файл не
 * найден», а что сделать.
 */
export function defaultPipelineTarget(cwd: string, command: string): string {
  const file = defaultPipelineFile(cwd);
  const name = basename(file);
  if (!existsSync(file)) {
    throw new BurnexError(`В каталоге нет ${name}`, {
      file: cwd,
      hint: `Создайте заготовку пайплайна: burnex init — либо назовите файл: burnex ${command} <pipeline>`,
    });
  }
  return name;
}
