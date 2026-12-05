import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

import { BurnexError } from '../../../kernel/errors.js';
import { readYamlDocument } from './load.js';
import { ParamSchema, type RawParam } from './schema.js';

/**
 * Объявления входов пайплайна без раскрытия: таблица `burnex run --inputs`,
 * чтение `@файла` до раскрытия и проверка формы витрины.
 *
 * `undefined` — «сказать нельзя»: документ не читается или объявление входа
 * негодно. Такой документ разберёт раскрытие и отдаст свою диагностику, а
 * пустой перечень здесь выдал бы каждый переданный вход за необъявленный.
 */
export function readInputDeclarations(pipelinePath: string): Record<string, RawParam> | undefined {
  let raw: unknown;
  try {
    raw = readYamlDocument(pipelinePath);
  } catch {
    return undefined;
  }
  if (raw === null || typeof raw !== 'object') return undefined;
  const declared = (raw as { inputs?: unknown }).inputs;
  if (declared === undefined) return {};
  if (declared === null || typeof declared !== 'object') return undefined;

  const out: Record<string, RawParam> = {};
  for (const [name, spec] of Object.entries(declared as Record<string, unknown>)) {
    const parsed = ParamSchema.safeParse(spec);
    if (!parsed.success) return undefined;
    out[name] = parsed.data;
  }
  return out;
}

/**
 * `--input имя=@путь` у входа `type: text` читает значение из файла (путь — от
 * каталога запуска): многострочный текст в командной строке неудобен и
 * хрупок. Удвоенный `@@` в начале — литеральный `@`. У входов прочих типов
 * ведущий `@` ничего не значит: `--input owner=@alice` остаётся строкой, и
 * прежние запуски не меняют смысла.
 */
export function readInputFiles(
  declared: Readonly<Record<string, RawParam>>,
  provided: Readonly<Record<string, string>>,
  cwd: string,
): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [name, value] of Object.entries(provided)) {
    if (declared[name]?.type !== 'text' || !value.startsWith('@')) {
      out[name] = value;
      continue;
    }
    if (value.startsWith('@@')) {
      out[name] = value.slice(1);
      continue;
    }
    const path = resolve(cwd, value.slice(1));
    try {
      out[name] = readFileSync(path, 'utf8');
    } catch (error) {
      throw new BurnexError(`Не удалось прочитать файл входа ${name}: ${path}`, {
        at: `inputs.${name}`,
        hint: 'Значение вида @путь у входа type: text читается из файла; литеральный @ в начале пишется как @@',
        cause: error,
      });
    }
  }
  return out;
}
