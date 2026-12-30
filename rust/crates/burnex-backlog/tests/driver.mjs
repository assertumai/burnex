// Эталон для моделей экранов очереди: зовёт собранный движок Node (`dist/`)
// теми же функциями, что его демон. Запуск: node driver.mjs <dist> <действие> [довод];
// вход — JSON на stdin, выход — JSON на stdout.
import { PassThrough } from 'node:stream';
import { pathToFileURL } from 'node:url';
import { join } from 'node:path';

const [dist, action, argument] = process.argv.slice(2);
const load = (path) => import(pathToFileURL(join(dist, 'src/parts/ui', path)).href);

let input = '';
process.stdin.setEncoding('utf8');
for await (const chunk of process.stdin) input += chunk;

/** Обработчики маршрутов экрана «Доска»: строка регистрирует их в подставном ядре. */
async function scrumHandlers() {
  const { row, boardLockWait } = await load('screens/scrum/server.js');
  const handlers = {};
  const ctx = { fiber: {}, screens: { register() {} }, api: { register: (_method, path, handler) => (handlers[path] = handler) } };
  await row.apply({
    ctx: {
      plugin: ({ apply }) => {
        apply(ctx);
        return Promise.resolve({});
      },
    },
  });
  return { handlers, boardLockWait };
}

async function route(path, request) {
  const { handlers, boardLockWait } = await scrumHandlers();
  if (request.lockTimeoutMs !== undefined) boardLockWait.current = { timeoutMs: request.lockTimeoutMs };
  const req = new PassThrough();
  req.end(request.body);
  let status = 0;
  let text = '';
  const res = { writeHead: (code) => (status = code), end: (body) => (text = body) };
  await handlers[path](req, res, { runsRoot: request.runsRoot });
  return { status, body: JSON.parse(text) };
}

const request = input === '' ? {} : JSON.parse(input);
let result;
switch (action) {
  case 'route':
    result = await route(argument, request);
    break;
  case 'overview':
    result = (await load('backlog.js')).buildBacklog(request);
    break;
  case 'viewBacklog':
    result = (await load('backlogView.js')).viewBacklog(request.sections, request.filters, request.order);
    break;
  case 'viewBoard':
    result = (await load('scrumView.js')).viewBoard(request.projects, request.selected);
    break;
  case 'insertionBefore':
    result = { before: (await load('scrumView.js')).insertionBefore(request.fileOrder, request.columnSlugs, request.index) ?? null };
    break;
  case 'withColumn':
    result = { next: (await load('scrumView.js')).withColumn(request.columns, request.column, request.index) };
    break;
  case 'shownProjects':
    result = (await load('projects.js')).shownProjects(request.runsRoot);
    break;
  case 'readBoard':
    try {
      result = { columns: (await load('boardFile.js')).readBoardColumns(request.project) };
    } catch (error) {
      result = { error: error.message, at: error.at ?? null };
    }
    break;
  default:
    throw new Error(`нет действия ${action}`);
}
process.stdout.write(`${JSON.stringify(result)}\n`);
