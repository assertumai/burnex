// Сверка файлов локализации с базовым языком: недостающие и лишние ключи,
// пустые значения и расхождение подстановок (`{name}`, `{{name}}`). Чистый
// Node без зависимостей; логика отделена от `main.mjs` ради тестов.

import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { basename, extname, join } from 'node:path';

/** Плоская карта «ключ через точку → строка»: вложенные объекты разворачиваются. */
export function flatten(value, prefix = '', out = new Map()) {
  if (value !== null && typeof value === 'object' && !Array.isArray(value)) {
    for (const [key, child] of Object.entries(value)) flatten(child, prefix === '' ? key : `${prefix}.${key}`, out);
  } else if (Array.isArray(value)) {
    value.forEach((child, index) => flatten(child, `${prefix}[${index}]`, out));
  } else {
    out.set(prefix, value === null || value === undefined ? '' : String(value));
  }
  return out;
}

/** Имена подстановок строки: `{name}`, `{{name}}`, `{0}` — множеством, без порядка. */
export function placeholders(text) {
  const names = new Set();
  for (const match of text.matchAll(/\{\{?\s*([A-Za-z0-9_.-]+)\s*\}?\}/g)) names.add(match[1]);
  return [...names].sort();
}

function parseLangs(value) {
  if (value === undefined) return undefined;
  const list = Array.isArray(value) ? value : String(value).split(',');
  const cleaned = list.map((item) => String(item).trim()).filter((item) => item !== '');
  return cleaned.length === 0 ? undefined : cleaned;
}

function readLocale(path) {
  try {
    return { map: flatten(JSON.parse(readFileSync(path, 'utf8'))) };
  } catch (error) {
    return { error: error instanceof Error ? error.message : String(error) };
  }
}

/**
 * Сверить каталог `<dir>/<язык>.json` с базовым языком. Ошибки — недостающий
 * файл или ключ, пустое значение, расхождение подстановок, неразбираемый
 * файл; лишние ключи — замечание: они не ломают показ, но выдают дрейф.
 */
export function checkParity(options) {
  const dir = options.dir;
  const base = options.base ?? 'en';
  const expected = parseLangs(options.langs);
  const locales = [];
  let failures = 0;
  let warnings = 0;

  const found = existsSync(dir)
    ? readdirSync(dir)
        .filter((name) => extname(name) === '.json')
        .map((name) => basename(name, '.json'))
        .sort()
    : [];
  const langs = [...new Set([base, ...(expected ?? found)])];

  const baseFile = readLocale(join(dir, `${base}.json`));
  if (!existsSync(join(dir, `${base}.json`))) {
    return {
      dir,
      base,
      langs,
      keys: 0,
      failures: 1,
      warnings: 0,
      locales: [{ lang: base, error: `нет файла базового языка ${base}.json` }],
    };
  }
  if (baseFile.error !== undefined) {
    return { dir, base, langs, keys: 0, failures: 1, warnings: 0, locales: [{ lang: base, error: baseFile.error }] };
  }
  const baseMap = baseFile.map;

  for (const lang of langs) {
    const path = join(dir, `${lang}.json`);
    if (!existsSync(path)) {
      failures += 1;
      locales.push({ lang, error: `нет файла ${lang}.json` });
      continue;
    }
    const file = lang === base ? baseFile : readLocale(path);
    if (file.error !== undefined) {
      failures += 1;
      locales.push({ lang, error: file.error });
      continue;
    }
    const map = file.map;
    const missing = [...baseMap.keys()].filter((key) => !map.has(key));
    const extra = [...map.keys()].filter((key) => !baseMap.has(key));
    const empty = [...map.entries()].filter(([, text]) => text.trim() === '').map(([key]) => key);
    const mismatched = [];
    for (const [key, text] of map) {
      if (!baseMap.has(key)) continue;
      const want = placeholders(baseMap.get(key));
      const got = placeholders(text);
      if (want.join(',') !== got.join(',')) mismatched.push({ key, base: want, locale: got });
    }
    failures += missing.length + empty.length + mismatched.length;
    warnings += extra.length;
    locales.push({ lang, keys: map.size, missing, extra, empty, placeholders: mismatched });
  }

  return { dir, base, langs, keys: baseMap.size, failures, warnings, locales };
}
