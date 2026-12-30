// Эталон для того, что не видно через команды: отбор знания для контекста шага,
// решение по записи очереди и модель экрана «Предложения». Зовёт собранный
// движок Node (`dist/`) его же функциями.
// Запуск: node driver.mjs <dist> <действие>; вход — JSON на stdin, выход — JSON на stdout.
import { PassThrough } from 'node:stream';
import { pathToFileURL } from 'node:url';
import { join } from 'node:path';

const [dist, action] = process.argv.slice(2);
const load = (path) => import(pathToFileURL(join(dist, 'src/parts', path)).href);

let input = '';
process.stdin.setEncoding('utf8');
for await (const chunk of process.stdin) input += chunk;
const request = JSON.parse(input);

/** Обработчики маршрутов экрана: строка регистрирует их в подставном ядре. */
async function handlers() {
  const { row } = await load('ui/screens/proposals/server.js');
  const found = {};
  const ctx = { fiber: {}, screens: { register() {} }, api: { register: (method, _path, handler) => (found[method] = handler) } };
  await row.apply({
    ctx: {
      plugin: ({ apply }) => {
        apply(ctx);
        return Promise.resolve({});
      },
    },
  });
  return found;
}

/** Отказ движка — сообщением, место и подсказка рядом. */
function refusal(error) {
  return { error: { message: error.message, file: error.file, at: error.at, hint: error.hint } };
}

let result;
if (action === 'select') {
  const { createFsKnowledgeSource } = await load('pipeline/domain/knowledge/fs.js');
  try {
    result = { entries: createFsKnowledgeSource(request.options).select(request.selector) };
  } catch (error) {
    result = refusal(error);
  }
} else if (action === 'route') {
  const { buildProposals } = await load('ui/proposals.js');
  const req = new PassThrough();
  req.end(request.body ?? '');
  let status = 0;
  let text = '';
  const res = { writeHead: (code) => (status = code), end: (body) => (text = body) };
  const env = { runsRoot: request.runsRoot, home: request.home, watcher: { currentProposals: () => buildProposals(request.runsRoot), poll() {} } };
  await (await handlers())[request.method](req, res, env);
  result = { status, body: JSON.parse(text) };
} else if (action === 'overview') {
  const { buildProposals, proposalsStreamPayload, proposalsDirFingerprint } = await load('ui/proposals.js');
  const overview = buildProposals(request.runsRoot);
  result = { overview, stream: proposalsStreamPayload(overview), fingerprints: request.projects.map((project) => proposalsDirFingerprint(project)) };
} else if (action === 'decide') {
  const { acceptProposal, rejectProposal } = await load('pipeline/domain/proposals/store.js');
  try {
    const decide = request.decision === 'accept' ? acceptProposal : rejectProposal;
    result = { record: decide(request.project, request.id, new Date(request.now)) };
  } catch (error) {
    result = refusal(error);
  }
} else if (action === 'propose') {
  const { proposeEntry } = await load('pipeline/domain/proposals/store.js');
  try {
    result = { record: proposeEntry(request.project, { ...request.input, now: new Date(request.now) }) };
  } catch (error) {
    result = refusal(error);
  }
} else {
  throw new Error(`неизвестное действие: ${action}`);
}
process.stdout.write(JSON.stringify(result));
