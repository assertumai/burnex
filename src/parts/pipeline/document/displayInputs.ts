import { readYamlDocument } from './load.js';
import type { ParamValue } from './params.js';

/**
 * Заглушки для обязательных входов без умолчания. Экран и `burnex config
 * --pipeline` показывают устройство пайплайна, а не запуск: значение такого
 * входа приходит только с `--input`, и без заглушки раскрытие отказало бы
 * файлу, который исправен. Заглушка видна там, куда вход подставлен
 * (`<item>`), а не выдаёт себя за настоящее значение. Документ, который не
 * читается, раскрытие разберёт само и отдаст свою диагностику — здесь его
 * ошибка глотается.
 *
 * Код общий для витрины и команды: две копии правила разошлись бы, и один и
 * тот же пайплайн раскрывался бы там и тут по-разному.
 */
export function displayInputs(pipelinePath: string): Record<string, ParamValue> {
  let raw: unknown;
  try {
    raw = readYamlDocument(pipelinePath);
  } catch {
    return {};
  }
  const declared = (raw as { inputs?: unknown } | null)?.inputs;
  if (declared === null || typeof declared !== 'object') return {};

  const out: Record<string, ParamValue> = {};
  for (const [name, spec] of Object.entries(declared as Record<string, unknown>)) {
    if (spec === null || typeof spec !== 'object') continue;
    const { required, default: fallback, type, enum: allowed, min, max } = spec as {
      required?: unknown;
      default?: unknown;
      type?: unknown;
      enum?: unknown;
      min?: unknown;
      max?: unknown;
    };
    if (required !== true || fallback !== undefined) continue;
    // Заглушка обязана пройти проверку объявления: перечень берёт первое
    // допустимое значение, целое с нижней границей — саму границу.
    if (Array.isArray(allowed) && typeof allowed[0] === 'string') out[name] = allowed[0];
    else if (type === 'int') out[name] = typeof min === 'number' && min > 0 ? min : typeof max === 'number' && max < 0 ? max : 0;
    else out[name] = type === 'bool' ? false : `<${name}>`;
  }
  return out;
}
