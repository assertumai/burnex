// Эталон для парных тестов: поднимает сервер интерфейса Node в этом же процессе
// на свободном порту и отдаёт ответы маршрутов. Время процесса закреплено, чтобы
// поля «сейчас» совпадали с тем, что считает Rust от того же момента.
//
// node reference.mjs <dist> <runsRoot> <home> <nowMs> <файл запросов> <файл ответов>
// Запросы — JSON-массив строк «путь?запрос»; ответы — массив { code, body }.
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const [dist, runsRoot, home, nowText, requestsFile, repliesFile] = process.argv.slice(2);
const now = Number(nowText);
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(now);
    else super(...args);
  }
  static now() {
    return now;
  }
};

const { createUiServer } = await import(pathToFileURL(join(dist, 'src/parts/ui/daemon/server.js')).href);
const ui = await createUiServer({ runsRoot, home, port: 0 });
const replies = [];
for (const request of JSON.parse(readFileSync(requestsFile, 'utf8'))) {
  const response = await fetch(`http://127.0.0.1:${ui.port}${request}`);
  const text = await response.text();
  let body;
  try {
    body = JSON.parse(text);
  } catch {
    body = { raw: text };
  }
  replies.push({ code: response.status, body });
}
writeFileSync(repliesFile, JSON.stringify(replies));
await ui.close();
process.exit(0);
