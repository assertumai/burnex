// Статическая проверка веб-сборки без браузера и без зависимостей: входная
// страница, мета viewport, локальные ссылки на ресурсы, абсолютные адреса
// машины разработчика, разбираемость JSON и бюджет размера. Логика отделена
// от `main.mjs`, чтобы тесты звали её напрямую, а шаг оставался голым
// контрактом файлов (src/builtin/steps/README.md).

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, extname, join, normalize, relative, sep } from 'node:path';

/** Атрибуты, в которых страница ссылается на свои ресурсы. */
const REFERENCE_PATTERNS = [
  { tag: 'script', attr: 'src' },
  { tag: 'link', attr: 'href' },
  { tag: 'img', attr: 'src' },
  { tag: 'audio', attr: 'src' },
  { tag: 'video', attr: 'src' },
  { tag: 'video', attr: 'poster' },
  { tag: 'source', attr: 'src' },
  { tag: 'track', attr: 'src' },
  { tag: 'iframe', attr: 'src' },
  { tag: 'object', attr: 'data' },
  { tag: 'embed', attr: 'src' },
];

const NON_RESOURCE_LINK = /\b(?:canonical|alternate|preconnect|dns-prefetch|author|license|help|next|prev|search|me)\b/i;

/** Текстовые файлы, в которых ищутся адреса машины разработчика. */
const TEXT_EXTENSIONS = new Set(['.html', '.htm', '.css', '.js', '.mjs', '.json', '.webmanifest', '.svg', '.txt']);

const LOCAL_URL = /\b(?:file:\/\/[^\s"'<>)]*|https?:\/\/(?:localhost|127\.0\.0\.1|0\.0\.0\.0)(?::\d+)?[^\s"'<>)]*)/gi;

function attribute(tagText, name) {
  const match = new RegExp(`\\s${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i').exec(tagText);
  if (match === null) return undefined;
  return match[1] ?? match[2] ?? match[3];
}

function tags(html, tag) {
  return html.match(new RegExp(`<${tag}\\b[^>]*>`, 'gi')) ?? [];
}

/** Ссылка, которую проверка обязана найти на диске: не внешняя, не data:, не якорь. */
function isLocalReference(value) {
  const trimmed = value.trim();
  if (trimmed === '' || trimmed.startsWith('#') || trimmed.startsWith('//')) return false;
  if (/^[a-z][a-z0-9+.-]*:/i.test(trimmed)) return false;
  if (trimmed.includes('${') || trimmed.includes('{{')) return false;
  return true;
}

function stripQuery(value) {
  return value.split('#')[0].split('?')[0];
}

/**
 * Путь ссылки без процентного кодирования. Одиночный `%` (`100%.png`) —
 * не кодирование, и браузер берёт такой путь как есть: исключение здесь
 * обрушило бы всю проверку, не оставив сводки.
 */
function decodePath(value) {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function listFiles(root) {
  const out = [];
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile()) out.push(full);
    }
  };
  walk(root);
  return out.sort();
}

function shown(root, path) {
  return relative(root, path).split(sep).join('/');
}

/**
 * Проверить каталог сборки. Возвращает сводку: `failures` — число ошибок,
 * `warnings` — замечаний, `problems` — каждое со своим видом проверки.
 */
export function checkStaticSite(options) {
  const root = options.dir;
  const entryName = options.entry ?? 'index.html';
  const maxTotalBytes = Math.round((options.maxTotalKb ?? 5120) * 1024);
  const problems = [];
  const fail = (check, message, file) => problems.push({ level: 'error', check, message, ...(file === undefined ? {} : { file }) });
  const warn = (check, message, file) => problems.push({ level: 'warning', check, message, ...(file === undefined ? {} : { file }) });

  let referenceCount = 0;
  const summary = (files, totalBytes) => ({
    dir: options.dir,
    entry: entryName,
    files,
    total_bytes: totalBytes,
    references: referenceCount,
    failures: problems.filter((problem) => problem.level === 'error').length,
    warnings: problems.filter((problem) => problem.level === 'warning').length,
    problems,
  });

  if (!existsSync(root) || !statSync(root).isDirectory()) {
    fail('entry', `каталога сборки нет: ${root}`);
    return summary(0, 0);
  }

  const files = listFiles(root);
  const totalBytes = files.reduce((sum, file) => sum + statSync(file).size, 0);
  if (totalBytes > maxTotalBytes) {
    fail('size', `сборка весит ${Math.ceil(totalBytes / 1024)} КБ при бюджете ${Math.round(maxTotalBytes / 1024)} КБ`);
  }

  for (const file of files) {
    const ext = extname(file).toLowerCase();
    if (!TEXT_EXTENSIONS.has(ext)) continue;
    const text = readFileSync(file, 'utf8');
    const local = text.match(LOCAL_URL);
    if (local !== null) {
      fail('local-url', `адрес машины разработчика: ${[...new Set(local)].slice(0, 3).join(', ')}`, shown(root, file));
    }
    if (ext === '.json' || ext === '.webmanifest') {
      try {
        JSON.parse(text);
      } catch (error) {
        fail('json', `не разбирается как JSON: ${error instanceof Error ? error.message : String(error)}`, shown(root, file));
      }
    }
  }

  const entryPath = join(root, entryName);
  if (!existsSync(entryPath)) {
    fail('entry', `входной страницы нет: ${entryName}`);
    return summary(files.length, totalBytes);
  }

  const html = readFileSync(entryPath, 'utf8');
  if (!/<!doctype html/i.test(html)) warn('doctype', 'нет <!doctype html>: браузер включит режим совместимости', entryName);

  const viewport = tags(html, 'meta').find((tag) => (attribute(tag, 'name') ?? '').toLowerCase() === 'viewport');
  if (viewport === undefined) {
    fail('viewport', 'нет <meta name="viewport">: на телефоне страница откроется уменьшенной копией десктопа', entryName);
  } else if (!/width\s*=\s*device-width/i.test(attribute(viewport, 'content') ?? '')) {
    fail('viewport', 'meta viewport без width=device-width', entryName);
  }

  const htmlTag = tags(html, 'html')[0];
  const lang = htmlTag === undefined ? undefined : attribute(htmlTag, 'lang');
  if (lang === undefined || lang.trim() === '') {
    if (options.requireLang === true) fail('lang', 'у <html> нет атрибута lang', entryName);
    else warn('lang', 'у <html> нет атрибута lang', entryName);
  }

  if (tags(html, 'title').length === 0) warn('title', 'нет <title>', entryName);

  const references = [];
  for (const { tag, attr } of REFERENCE_PATTERNS) {
    for (const tagText of tags(html, tag)) {
      // Ссылки-метаданные (canonical, alternate, preconnect…) ресурсом страницы не являются.
      if (tag === 'link' && NON_RESOURCE_LINK.test(attribute(tagText, 'rel') ?? '')) continue;
      const value = attribute(tagText, attr);
      if (value !== undefined) references.push({ from: entryName, value });
      if (tag === 'img' || tag === 'source') {
        const srcset = attribute(tagText, 'srcset');
        if (srcset !== undefined) {
          for (const part of srcset.split(',')) {
            const candidate = part.trim().split(/\s+/)[0];
            if (candidate !== undefined && candidate !== '') references.push({ from: entryName, value: candidate });
          }
        }
      }
    }
  }

  // Ресурсы, на которые ссылаются локальные таблицы стилей и манифест, —
  // тот же класс поломки «на машине автора было, в сборке нет».
  for (const file of files) {
    const ext = extname(file).toLowerCase();
    const from = shown(root, file);
    if (ext === '.css') {
      for (const match of readFileSync(file, 'utf8').matchAll(/url\(\s*(['"]?)([^'")]+)\1\s*\)/gi)) {
        references.push({ from, value: match[2] });
      }
    }
    if (ext === '.webmanifest' || file.endsWith('manifest.json')) {
      try {
        const manifest = JSON.parse(readFileSync(file, 'utf8'));
        for (const icon of Array.isArray(manifest.icons) ? manifest.icons : []) {
          if (typeof icon?.src === 'string') references.push({ from, value: icon.src });
        }
      } catch {
        // Неразбираемый манифест уже назван проверкой json выше.
      }
    }
  }

  if (options.allowExternal === false) {
    const external = new Set();
    for (const reference of references) {
      const value = reference.value.trim();
      if (!/^(?:https?:)?\/\//i.test(value) || external.has(value)) continue;
      external.add(value);
      fail('external', `внешний ресурс — без сети сборка не откроется: ${value}`, reference.from);
    }
  }

  const missing = new Set();
  for (const reference of references) {
    if (!isLocalReference(reference.value)) continue;
    const clean = decodePath(stripQuery(reference.value.trim()));
    if (clean === '') continue;
    const base = clean.startsWith('/') ? root : dirname(join(root, reference.from));
    if (clean.startsWith('/')) {
      warn('root-path', `путь от корня сайта ломается при размещении не в корне: ${reference.value}`, reference.from);
    }
    const target = normalize(join(base, clean));
    if (!target.startsWith(normalize(root))) {
      fail('asset', `ссылка выходит за каталог сборки: ${reference.value}`, reference.from);
      continue;
    }
    if (!existsSync(target)) {
      const key = `${reference.from}→${clean}`;
      if (missing.has(key)) continue;
      missing.add(key);
      fail('asset', `ресурса нет: ${reference.value}`, reference.from);
    }
  }

  referenceCount = references.filter((reference) => isLocalReference(reference.value)).length;
  return summary(files.length, totalBytes);
}
