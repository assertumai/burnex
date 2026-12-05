import { extname } from 'node:path';

/**
 * Типы содержимого, которые витрина соглашается отдавать как есть
 * (`GET /api/run/raw`): картинки, разметка, текст, HTML и JSON. Одна таблица
 * на движок и демон — движок пишет тип материала ожидания решения в журнал,
 * демон по ней же решает, отдавать ли файл и с каким заголовком. Расширение,
 * которого здесь нет, витрина не отдаёт вовсе: угадывать тип по содержимому —
 * ровно то, от чего защищает `X-Content-Type-Options: nosniff`.
 */
const MEDIA_TYPES: Readonly<Record<string, string>> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.gif': 'image/gif',
  '.svg': 'image/svg+xml',
  '.md': 'text/markdown',
  '.markdown': 'text/markdown',
  '.txt': 'text/plain',
  '.log': 'text/plain',
  '.diff': 'text/plain',
  '.patch': 'text/plain',
  '.html': 'text/html',
  '.htm': 'text/html',
  '.json': 'application/json',
};

/** Тип содержимого по расширению файла; `undefined` — тип не из разрешённых. */
export function mediaTypeOf(path: string): string | undefined {
  return MEDIA_TYPES[extname(path).toLowerCase()];
}

/** Тип — текстовый: отдаётся с `charset=utf-8`. */
export function isTextMediaType(type: string): boolean {
  return type.startsWith('text/') || type === 'application/json';
}
