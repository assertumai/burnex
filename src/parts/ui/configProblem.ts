import { isBurnexError } from '../../kernel/errors.js';
import { DocumentSchemaError } from '../pipeline/document/load.js';
import type { ConfigProblem } from './configProblemShape.js';

export type { ConfigProblem } from './configProblemShape.js';

/** Разбор отказа сборки: место и вид — из полей ошибки, а не из её текста. */
export function configProblemOf(error: unknown): ConfigProblem {
  const message = error instanceof Error ? error.message : String(error);
  if (!isBurnexError(error)) return { kind: 'other', message };
  const kind = error instanceof DocumentSchemaError ? 'schema' : isYamlError(error.cause) ? 'syntax' : 'other';
  return {
    kind,
    message,
    ...(error.file === undefined ? {} : { file: error.file }),
    ...(error.at === undefined ? {} : { at: error.at }),
    ...(error.hint === undefined ? {} : { hint: error.hint }),
  };
}

/** Ошибка разборщика YAML (`yaml`): `YAMLParseError` и родня несут имя с этим префиксом. */
function isYamlError(cause: unknown): boolean {
  return cause instanceof Error && cause.name.startsWith('YAML');
}
