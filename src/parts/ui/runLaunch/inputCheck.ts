import { checkParamValue } from '../../pipeline/document/paramValue.js';

/**
 * Вход пайплайна глазами формы запуска (`ui-run-launch-dialog`): объявление
 * целиком, в порядке документа. Модуль без зависимостей от узла: его
 * импортируют и маршрут `POST /api/run` (проверка до порождения `burnex run`),
 * и браузерная форма (проверка у поля до отправки) — отказ звучит одинаково.
 * Строки — английские: их показывает браузер.
 */
export interface InputFieldView {
  readonly name: string;
  readonly type: 'string' | 'text' | 'bool' | 'int';
  readonly required: boolean;
  readonly default?: string | number | boolean;
  readonly description?: string;
  readonly example?: string;
  readonly enum?: readonly string[];
  readonly min?: number;
  readonly max?: number;
}

/** Объявления документа — полями формы: только то, что форме нужно. */
export function inputFieldsOf(
  declared: Readonly<
    Record<
      string,
      {
        readonly type: InputFieldView['type'];
        readonly required?: boolean | undefined;
        readonly default?: string | number | boolean | undefined;
        readonly description?: string | undefined;
        readonly example?: string | undefined;
        readonly enum?: readonly string[] | undefined;
        readonly min?: number | undefined;
        readonly max?: number | undefined;
      }
    >
  >,
): InputFieldView[] {
  return Object.entries(declared).map(([name, spec]) => ({
    name,
    type: spec.type,
    required: spec.required === true && spec.default === undefined,
    ...(spec.default === undefined ? {} : { default: spec.default }),
    ...(spec.description === undefined ? {} : { description: spec.description }),
    ...(spec.example === undefined ? {} : { example: spec.example }),
    ...(spec.enum === undefined ? {} : { enum: spec.enum }),
    ...(spec.min === undefined ? {} : { min: spec.min }),
    ...(spec.max === undefined ? {} : { max: spec.max }),
  }));
}

/**
 * Отказ одного поля словами формы; `undefined` — значение годно. Пустое
 * значение — «не передано»: форма не шлёт пустых полей, и умолчание
 * пайплайна остаётся в силе.
 */
export function inputFieldError(field: InputFieldView, value: string | undefined): string | undefined {
  if (value === undefined || value === '') return field.required ? 'Required' : undefined;
  if (field.type !== 'text' && /[\n\r]/.test(value)) return 'Must fit on a single line';
  const checked = checkParamValue(field, value);
  if ('value' in checked) return undefined;
  const issue = checked.issue;
  switch (issue.code) {
    case 'enum':
      return `Choose one of: ${issue.allowed.join(', ')}`;
    case 'bool':
      return 'Must be true or false';
    case 'int':
      return 'Must be a whole number';
    case 'min':
      return `Must be at least ${issue.limit}`;
    case 'max':
      return `Must be at most ${issue.limit}`;
  }
}

/** Отказы всех полей разом, ключ — имя входа; необъявленный вход — тоже отказ. */
export function inputErrors(
  fields: readonly InputFieldView[],
  values: Readonly<Record<string, string>>,
): Record<string, string> {
  const errors: Record<string, string> = {};
  for (const name of Object.keys(values)) {
    if (!fields.some((field) => field.name === name)) errors[name] = 'This pipeline does not declare this input';
  }
  for (const field of fields) {
    const error = inputFieldError(field, values[field.name]);
    if (error !== undefined) errors[field.name] = error;
  }
  return errors;
}
