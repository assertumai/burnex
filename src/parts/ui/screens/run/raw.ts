import { createReadStream, existsSync } from 'node:fs';
import type { IncomingMessage } from 'node:http';

import { isTextMediaType } from '../../../../kernel/fs/mediaType.js';
import { runPaths } from '../../../pipeline/run/journal/paths.js';
import { sendJson } from '../../daemon/http.js';
import { RawFileRefusal, resolveRawRunFile } from '../../file.js';
import { parseRunAddress } from '../../runAddress.js';
import type { ApiHandler } from '../registry.js';

/**
 * `GET /api/run/raw?run=<проект>/<прогон>&path=<путь>` — файл прогона как
 * есть, с настоящим типом содержимого: картинки, документы и HTML материалов
 * ожидания решения (`decision.show`), которые `GET /api/file` отдать не может
 * — тот читает текст UTF-8 в JSON.
 *
 * Что отдаётся, решает `resolveRawRunFile`: только файл внутри каталога
 * прогона (обход через `..` и символические ссылки отвергнут), только тип из
 * общей таблицы, не крупнее потолка. Заголовки держат содержимое прогона
 * вне источника витрины: `nosniff` запрещает браузеру угадывать тип,
 * `Content-Security-Policy: sandbox` даёт HTML и SVG непрозрачный источник —
 * скрипт сборки игры в нём исполняется, но ни прочитать API демона, ни
 * тронуть страницу витрины не может, — а `Cross-Origin-Resource-Policy`
 * не даёт чужой странице даже встроить файл картинкой.
 */

/** Имена петлевого хоста: другой `Host` — признак подмены DNS (rebinding), а не витрины. */
const LOOPBACK_HOSTS = new Set(['127.0.0.1', 'localhost', '[::1]']);

/** HTML материала исполняет свои скрипты, но в непрозрачном источнике. */
const HTML_POLICY = 'sandbox allow-scripts';

/** Всё прочее — без скриптов вовсе: SVG, открытый вкладкой, иначе исполнил бы свои. */
const STATIC_POLICY = "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; sandbox";

/**
 * Запрос пришёл со страницы витрины, вкладкой пользователя или не из
 * браузера. Чтение JSON-маршрутов демона от чужих страниц закрывает политика
 * одного источника браузера; файл же можно встроить картинкой или фреймом и
 * без чтения, поэтому здесь отвергается всякий межсайтовый запрос
 * (`Sec-Fetch-Site`) и чужое имя хоста.
 */
export function rawRequestAllowed(req: IncomingMessage): boolean {
  const host = req.headers.host;
  if (host !== undefined) {
    let hostname: string;
    try {
      hostname = new URL(`http://${host}`).hostname;
    } catch {
      return false;
    }
    if (!LOOPBACK_HOSTS.has(hostname)) return false;
  }
  const site = req.headers['sec-fetch-site'];
  return site === undefined || site === 'same-origin' || site === 'none';
}

export const handleRawFile: ApiHandler = (req, res, env) => {
  if (!rawRequestAllowed(req)) {
    sendJson(res, 403, { error: 'Run files are served only to the dashboard itself' });
    return;
  }

  const url = new URL(req.url ?? '/', 'http://internal');
  const parsed = parseRunAddress(url.searchParams.get('run'));
  const requested = url.searchParams.get('path');
  if (parsed === undefined || requested === null || requested === '') {
    sendJson(res, 400, { error: 'Parameters run=<project>/<run> and path are required' });
    return;
  }

  const paths = runPaths(env.runsRoot, parsed.key, parsed.runId);
  if (!existsSync(paths.dir)) {
    sendJson(res, 404, { error: `Run ${parsed.runId} not found` });
    return;
  }

  let file;
  try {
    file = resolveRawRunFile(paths.dir, requested);
  } catch (error) {
    if (error instanceof RawFileRefusal) {
      sendJson(res, error.status, { error: error.message });
      return;
    }
    sendJson(res, 404, { error: 'File cannot be read' });
    return;
  }

  res.writeHead(200, {
    'content-type': isTextMediaType(file.mediaType) ? `${file.mediaType}; charset=utf-8` : file.mediaType,
    'content-length': file.bytes,
    'cache-control': 'no-store',
    'x-content-type-options': 'nosniff',
    'cross-origin-resource-policy': 'same-origin',
    'referrer-policy': 'no-referrer',
    'content-security-policy': file.mediaType === 'text/html' ? HTML_POLICY : STATIC_POLICY,
  });
  const stream = createReadStream(file.path);
  stream.on('error', () => res.destroy());
  stream.pipe(res);
};
