/**
 * Проверка одного значения входа против объявления — без зависимостей, чтобы
 * одно правило служило и движку (`params.ts`, сообщения CLI по-русски), и
 * форме запуска витрины (`ui/runLaunch/inputCheck.ts`, по-английски): две
 * реализации «что считается целым» разошлись бы на первой правке.
 */

export type ParamValue = string | number | boolean;

/** То, что проверка знает об объявлении. */
export interface ParamSpec {
  readonly type: 'string' | 'text' | 'bool' | 'int';
  readonly enum?: readonly string[] | undefined;
  readonly min?: number | undefined;
  readonly max?: number | undefined;
}

/** Почему значение не подошло — словами решает тот, кто показывает. */
export type ParamIssue =
  | { readonly code: 'enum'; readonly allowed: readonly string[] }
  | { readonly code: 'bool' }
  | { readonly code: 'int' }
  | { readonly code: 'min'; readonly limit: number }
  | { readonly code: 'max'; readonly limit: number };

export function checkParamValue(
  spec: ParamSpec,
  value: ParamValue,
): { readonly value: ParamValue } | { readonly issue: ParamIssue } {
  switch (spec.type) {
    case 'string':
    case 'text': {
      const text = String(value);
      if (spec.enum !== undefined && !spec.enum.includes(text)) return { issue: { code: 'enum', allowed: spec.enum } };
      return { value: text };
    }

    case 'bool': {
      if (typeof value === 'boolean') return { value };
      const text = String(value).toLowerCase();
      if (text === 'true') return { value: true };
      if (text === 'false') return { value: false };
      return { issue: { code: 'bool' } };
    }

    case 'int': {
      const parsed = typeof value === 'number' ? value : String(value).trim() === '' ? Number.NaN : Number(String(value));
      if (!Number.isInteger(parsed)) return { issue: { code: 'int' } };
      if (spec.min !== undefined && parsed < spec.min) return { issue: { code: 'min', limit: spec.min } };
      if (spec.max !== undefined && parsed > spec.max) return { issue: { code: 'max', limit: spec.max } };
      return { value: parsed };
    }
  }
}
