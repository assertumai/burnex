// Рукотворные журналы для парных тестов: то, чего сценарии движка не дают, —
// шаги `review` и `discuss`, расход по дням и моделям, прежнее хранилище
// расхода, битые журналы. Случаи взяты из `test/ui-review-feed.test.ts`,
// `test/ui-discuss-feed.test.ts`, `test/ui-usage.test.ts`; прогоны засевает
// помощник тестов Node (`dist/test/helpers.js`).
//
// node fixtures.mjs <dist> <runsRoot> <каталог проектов> <живой pid>
// Печатает JSON-массив запросов «путь?запрос» к засеянному.
import { appendFileSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';

const [dist, runsRoot, projects, pidText] = process.argv.slice(2);
const load = (path) => import(pathToFileURL(join(dist, path)).href);
const { seedRun } = await load('test/helpers.js');
const { usageRecord } = await load('src/parts/pipeline/run/journal/usageStore.js');
const livePid = Number(pidText);
const requests = [];

function project(name) {
  const root = join(projects, name);
  mkdirSync(root, { recursive: true });
  return root;
}

/** Адрес прогона по его журналу. */
function address(journal) {
  return encodeURIComponent(`${basename(dirname(journal.paths.dir))}/${journal.paths.runId}`);
}

const alive = () => ({ status: 'running', manifest: { started_at: new Date().toISOString(), pid: livePid } });

// ── Шаг review ───────────────────────────────────────────────────────────────

function reviewLock(mode, reviewers = ['security', 'tests', 'style']) {
  const extra = mode === 'defend' ? ', defend: { rounds: 3 }' : mode === 'discussion' ? ', discussion: { max_messages: 2 }' : '';
  const strategy = mode === undefined ? '{ ref: ./strategy.yml }' : `{ ref: ./strategy.yml, mode: ${mode}${extra} }`;
  return [
    'name: demo',
    'jobs:',
    '  - id: review',
    '    steps:',
    '      - id: check',
    `        review: ${strategy}`,
    '        prompt: проверь',
    '        reviewers:',
    ...reviewers.map((id, index) => `          - { id: ${id}, agent: ${index % 2 === 0 ? 'codex' : 'claude'}, model: m${index} }`),
    '        aggregator: { id: aggregator, agent: claude, model: sonnet }',
    '',
  ].join('\n');
}

const reviewRoot = project('review');
let reviewCount = 0;

function seedReview(mode, options = {}) {
  reviewCount += 1;
  const runId = options.runId ?? `review-${reviewCount}`;
  const journal = seedRun(runsRoot, reviewRoot, { runId, ...(options.lock === false ? {} : { lock: reviewLock(mode) }), ...(options.alive === true ? alive() : {}), ...(options.usage === undefined ? {} : { usage: options.usage(runId) }) });
  const stepDir = journal.prepareStep('review', 1, 'check');
  const run = address(journal);
  const base = `run=${run}&job=review&step=check`;
  requests.push(`/api/review-feed?${base}`, `/api/run?run=${run}`, `/api/step-output?${base}`);
  for (const tail of ['participant=security', 'participant=security&round=1', 'participant=security&round=2', 'participant=defender&round=1', 'participant=defender&round=2', 'participant=defender&round=1&thread=security', 'participant=aggregator&stdoutOffset=0', 'participant=absent']) {
    requests.push(`/api/step-output?${base}&${tail}`);
  }
  return { journal, stepDir };
}

function call(stepDir, participant, options = {}) {
  const base = join(stepDir, 'participants', participant, ...(options.thread === undefined ? [] : [options.thread]));
  const dir = options.round === undefined ? base : join(base, 'rounds', String(options.round));
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'stdout.log'), `{"type":"result","result":"${participant}"}\n`);
  if (options.finished === false) return;
  writeFileSync(
    join(dir, 'step.json'),
    JSON.stringify({
      participant,
      role: participant === 'aggregator' ? 'aggregator' : participant === 'defender' ? 'defender' : 'reviewer',
      status: options.status ?? 'success',
      ...(options.reason === undefined ? {} : { reason: options.reason }),
      ...(options.extra ?? {}),
      attempts: [{ attempt: 1, status: 'success', started_at: '2026-08-01T00:00:00.000Z', finished_at: '2026-08-01T00:00:05.000Z' }],
    }),
  );
  if (options.output !== undefined) writeFileSync(join(dir, 'output.json'), JSON.stringify(options.output));
}

function findings(summary, list = [{ severity: 'major', title: `${summary}: заголовок` }]) {
  return { summary, findings: list.map((finding) => ({ ...finding, location: 'a.ts:1', detail: 'd', suggestion: null })) };
}

function defense(stepDir, records) {
  writeFileSync(join(stepDir, 'defense.ndjson'), records.map((record) => JSON.stringify(record)).join('\n') + '\n');
}

function finding(id, by, severity, title) {
  return { kind: 'finding', id, by, severity, title, location: 'a.ts:1', detail: 'd', suggestion: null };
}

function reply(messageId, from, thread, round, responses, extra = {}) {
  return {
    kind: 'message',
    messageId,
    role: 'agent',
    from,
    ...(thread === undefined ? {} : { thread }),
    round,
    parts: [{ kind: 'text', text: `${from} в ветке ${thread ?? 'всех'}, раунд ${round}` }],
    responses,
    ...extra,
  };
}

/** Общие раунды: находки всех ревьюеров, ходы защитника с группами, ответы ревьюеров. */
function sharedRounds(stepDir, journal) {
  call(stepDir, 'security', { output: findings('security', [{ severity: 'critical', title: 'инъекция' }]) });
  call(stepDir, 'tests', { output: findings('tests') });
  call(stepDir, 'style', { output: findings('style', []) });
  for (const round of [1, 2]) call(stepDir, 'defender', { round });
  for (const round of [1, 2]) call(stepDir, 'security', { round });
  call(stepDir, 'aggregator', { output: { verdict: 'request_changes' } });
  defense(stepDir, [
    { kind: 'defender', mode: 'resume', implementer: 'build.implement', agent: 'claude', model: 'sonnet' },
    finding('security.1', 'security', 'critical', 'инъекция'),
    finding('tests.1', 'tests', 'major', 'tests: заголовок'),
    reply('m1', 'defender', undefined, 1, [
      { finding: 'security.1', stance: 'dispute', text: 'вход экранирован', evidence: 'src/x.ts:42' },
      { finding: 'tests.1', stance: 'accept', text: 'верно', evidence: null },
    ]),
    { kind: 'settled', finding: 'tests.1', status: 'accepted', severity: 'major', round: 1 },
    reply('m2', 'security', 'security', 1, [{ finding: 'security.1', stance: 'maintain', text: 'не везде', severity: null }]),
    reply('m3', 'defender', undefined, 2, [{ finding: 'security.1', stance: 'dispute', text: 'везде', evidence: null }]),
    reply('m4', 'security', 'security', 2, [{ finding: 'security.1', stance: 'maintain', text: 'настаиваю', severity: null }]),
    { kind: 'settled', finding: 'security.1', status: 'contested', severity: 'critical', round: 2 },
    { kind: 'outcome', accepted: 1, withdrawn: 0, contested: 1 },
  ]);
  journal.writeStepJson(stepDir, 'step.json', { status: 'success' });
}

{
  // Расход участников — из сводки прогона.
  const usage = (runId) => ({
    run_id: runId,
    total: { tokens_in: 900, tokens_out: 100, cache_read: 0, cache_write: 0, billable_tokens: 1000, wallclock_ms: 5000, cost_usd: 10 },
    unreported: [],
    jobs: {
      review: {
        billable_tokens: 1000,
        wallclock_ms: 5000,
        cost_usd: 10,
        steps: {
          check: {
            billable_tokens: 1000,
            wallclock_ms: 5000,
            cost_usd: 10,
            attempts: [],
            participants: {
              security: { billable_tokens: 600, wallclock_ms: 3000, cost_usd: 6, cost_source: 'catalog' },
              defender: { billable_tokens: 400, wallclock_ms: 2000 },
            },
          },
        },
      },
    },
  });
  const { journal, stepDir } = seedReview('defend', { usage });
  sharedRounds(stepDir, journal);
}

{
  // Защитник-форк: спор до contested, принятие и снятие, ветки по ревьюерам.
  const { journal, stepDir } = seedReview('defend');
  call(stepDir, 'security', { output: findings('security', [{ severity: 'critical', title: 'инъекция' }, { severity: 'major', title: 'утечка' }]) });
  call(stepDir, 'tests', { output: findings('tests') });
  call(stepDir, 'style', { status: 'failed', reason: 'таймаут' });
  for (const round of [1, 2]) call(stepDir, 'defender', { thread: 'security', round });
  call(stepDir, 'defender', { thread: 'tests', round: 1 });
  for (const round of [1, 2]) call(stepDir, 'security', { round });
  call(stepDir, 'tests', { round: 1 });
  call(stepDir, 'aggregator', { output: { verdict: 'request_changes', summary: 'итог' } });
  defense(stepDir, [
    { kind: 'defender', mode: 'fork', implementer: 'build.implement', agent: 'claude', model: 'opus' },
    finding('security.1', 'security', 'critical', 'инъекция'),
    finding('security.2', 'security', 'major', 'утечка'),
    finding('tests.1', 'tests', 'major', 'tests: заголовок'),
    reply('m1', 'defender', 'security', 1, [
      { finding: 'security.1', stance: 'dispute', text: 'вход экранирован', evidence: 'src/x.ts:42' },
      { finding: 'security.2', stance: 'accept', text: 'верно', evidence: null },
    ]),
    reply('m2', 'defender', 'tests', 1, [{ finding: 'tests.1', stance: 'clarify', text: 'тест есть', evidence: 'test/a.test.ts:7' }]),
    { kind: 'settled', finding: 'security.2', status: 'accepted', severity: 'major', round: 1 },
    reply('m3', 'security', 'security', 1, [{ finding: 'security.1', stance: 'maintain', text: 'не везде', severity: null }]),
    reply('m4', 'tests', 'tests', 1, [{ finding: 'tests.1', stance: 'withdraw', text: 'вижу', severity: null }]),
    { kind: 'settled', finding: 'tests.1', status: 'withdrawn', severity: 'major', round: 1 },
    reply('m5', 'defender', 'security', 2, [{ finding: 'security.1', stance: 'dispute', text: 'всё ещё', evidence: 'src/x.ts:50' }]),
    reply('m6', 'security', 'security', 2, [{ finding: 'security.1', stance: 'maintain', text: 'настаиваю', severity: null }]),
    { kind: 'settled', finding: 'security.1', status: 'contested', severity: 'critical', round: 2 },
    { kind: 'outcome', accepted: 1, withdrawn: 1, contested: 1 },
  ]);
  journal.writeStepJson(stepDir, 'step.json', { status: 'success' });
}

{
  // Свежий защитник с причиной; пересмотр серьёзности.
  const { stepDir } = seedReview('defend');
  call(stepDir, 'security', { output: findings('security', [{ severity: 'critical', title: 'инъекция' }]) });
  defense(stepDir, [
    { kind: 'defender', mode: 'fresh', agent: 'claude', reason: 'no_session' },
    finding('security.1', 'security', 'critical', 'инъекция'),
    reply('m1', 'defender', 'security', 1, [{ finding: 'security.1', stance: 'dispute', text: 'не критично', evidence: null }]),
    reply('m2', 'security', 'security', 1, [{ finding: 'security.1', stance: 'revise', text: 'соглашусь на major', severity: 'major' }]),
  ]);
}

{
  // Сбой защитника и невалидная реплика; мусор в журнале защиты пропускается.
  const { stepDir } = seedReview('defend');
  call(stepDir, 'security', { output: findings('security') });
  call(stepDir, 'tests', { output: findings('tests') });
  defense(stepDir, [
    { kind: 'defender', mode: 'fork', implementer: 'implement', agent: 'claude' },
    { kind: 'defender', mode: 'странный' },
    finding('security.1', 'security', 'major', 'security: заголовок'),
    finding('security.1', 'tests', 'minor', 'повтор идентификатора'),
    finding('tests.1', 'tests', 'major', 'tests: заголовок'),
    { kind: 'finding', id: 'без автора' },
    { kind: 'message', messageId: 'm1', role: 'agent', from: 'defender', thread: 'security', round: 1, parts: [], responses: [], failure: 'форк не удался' },
    { kind: 'message', from: 'defender', round: 1 },
    { kind: 'message', messageId: 'm9', from: 'tests', round: 1.5, parts: [{ kind: 'text', text: 'а' }, { kind: 'file' }, { text: 'б' }], responses: [{ finding: 'tests.1', stance: 'странная', text: 'x' }, { finding: 'tests.1', stance: 'maintain' }, 'мусор', { stance: 'maintain' }] },
    { kind: 'settled', finding: 'security.1', status: 'contested', severity: 'major', round: 1 },
    { kind: 'message', messageId: 'm2', role: 'agent', from: 'defender', thread: 'tests', round: 1, parts: [], responses: [], invalid: true },
    { kind: 'settled', finding: 'tests.1', status: 'странный' },
    { kind: 'settled', finding: 'нет такой', status: 'accepted' },
    { kind: 'settled', finding: 'tests.1', status: 'contested', severity: 'major', round: 1 },
    { kind: 'outcome', accepted: 0, withdrawn: 0, contested: 2 },
    { kind: 'неизвестная' },
  ]);
  appendFileSync(join(stepDir, 'defense.ndjson'), 'не json\n[1,2]\n{"kind":5}\n\n   \n{"kind":"outcome","accepted":"много"}');
}

{
  // Идущая защита: находки open, ход защитника исполняется.
  const { stepDir } = seedReview('defend', { alive: true });
  call(stepDir, 'security', { output: findings('security') });
  call(stepDir, 'tests', { output: findings('tests', [{ severity: 'minor', title: 'a' }, { severity: 'info', title: 'b' }]) });
  call(stepDir, 'style', { output: findings('style', []) });
  call(stepDir, 'defender', { thread: 'security', round: 1, finished: false });
  defense(stepDir, [{ kind: 'defender', mode: 'fresh', reason: 'no_implementer', agent: 'codex' }, finding('security.1', 'security', 'major', 'security: заголовок')]);
}

{
  // Режим independent: находки по выходам и вердикт без защиты.
  const { journal, stepDir } = seedReview('independent');
  call(stepDir, 'security', { output: findings('security') });
  call(stepDir, 'tests', { output: findings('tests') });
  call(stepDir, 'style', { status: 'failed', reason: 'бэкенд недоступен' });
  call(stepDir, 'aggregator', { output: { verdict: 'approve', summary: 'ок' } });
  journal.writeStepJson(stepDir, 'step.json', { status: 'success' });
}

{
  // Журнал прежнего режима discussion.
  const { journal, stepDir } = seedReview('discussion');
  call(stepDir, 'security', { output: findings('security') });
  call(stepDir, 'security', { round: 1 });
  call(stepDir, 'aggregator', { output: { verdict: 'approve', summary: 'ок' } });
  const old = { kind: 'message', messageId: 'm1', role: 'agent', from: 'security', round: 1, seq: 1, parts: [{ kind: 'text', text: 'x' }], stance: 'agree' };
  writeFileSync(join(stepDir, 'discussion.ndjson'), `${JSON.stringify(old)}\n`);
  journal.writeStepJson(stepDir, 'step.json', { status: 'success' });
}

{
  // Без ленты и без режима в замке.
  const { journal, stepDir } = seedReview(undefined);
  call(stepDir, 'security', { output: findings('security') });
  call(stepDir, 'aggregator', { output: { verdict: 'approve' } });
  journal.writeStepJson(stepDir, 'step.json', { status: 'success' });
}

{
  // Идущий шаг: начатый вызов участника исполняется.
  const { stepDir } = seedReview('independent', { alive: true });
  call(stepDir, 'security', { output: findings('security') });
  call(stepDir, 'tests', { finished: false });
}

{
  // Без замка: участники по каталогам, их агент и модель — из записи вызова; успех без выхода.
  const { journal, stepDir } = seedReview(undefined, { lock: false });
  call(stepDir, 'zeta', { output: findings('zeta'), extra: { agent: 'codex', model: 'gpt', focus: 'скорость' } });
  call(stepDir, 'alpha', {});
  call(stepDir, 'defender', { round: 1, extra: { agent: 'claude', model: 'opus' } });
  call(stepDir, 'aggregator', { status: 'failed', reason: 'нет вердикта' });
  defense(stepDir, [finding('zeta.1', 'zeta', 'major', 'zeta: заголовок'), reply('m1', 'defender', undefined, 1, [{ finding: 'zeta.1', stance: 'accept', text: 'да' }])]);
  journal.writeStepJson(stepDir, 'step.json', { status: 'failed' });
}

{
  // Переиспользованный шаг: лента читается из исходного прогона; исходного нет — вердикт из выхода шага.
  const source = seedReview('defend', { runId: 'reuse-source' });
  sharedRounds(source.stepDir, source.journal);
  const middle = seedReview('defend', { runId: 'reuse-middle' });
  middle.journal.writeStepJson(middle.stepDir, 'step.json', { status: 'success', reused_from: 'reuse-source' });
  const last = seedReview('defend', { runId: 'reuse-last' });
  last.journal.writeStepJson(last.stepDir, 'step.json', { status: 'success', reused_from: 'reuse-middle' });
  const orphan = seedReview('defend', { runId: 'reuse-orphan' });
  orphan.journal.writeStepJson(orphan.stepDir, 'step.json', { status: 'success', reason: 'перенесён', reused_from: 'reuse-gone' });
  writeFileSync(join(orphan.stepDir, 'output.json'), JSON.stringify({ verdict: 'approve', summary: 'перенесённый вердикт' }));
}

// ── Шаг discuss ──────────────────────────────────────────────────────────────

const DISCUSS_LOCK = [
  'name: demo',
  'jobs:',
  '  - id: design',
  '    steps:',
  '      - id: discuss',
  '        discuss: { ref: ./strategy.yml, rounds: 2 }',
  '        prompt: спроектируй',
  '        participants:',
  '          - { id: pragmatist, agent: codex, model: gpt, focus: просто }',
  '          - { id: skeptic, agent: claude, model: sonnet }',
  '        author: { id: author, agent: claude, model: opus }',
  '        aggregator: { id: aggregator, agent: claude, model: sonnet }',
  '',
].join('\n');

const DRAFT = {
  kind: 'draft',
  summary: 'Черновик',
  decisions: [{ id: 'd1', question: 'Где?', options: [{ by: 'pragmatist', summary: 'PG' }, { summary: 'без автора' }], choice: 'PG', rationale: 'Есть' }, { question: 'без идентификатора' }, 'мусор'],
  diagrams: [{ id: 'g1', title: 'Поток', kind: 'mermaid', source: 'flowchart LR\n A-->B', decisions: ['d1', 7] }, { id: 'g2' }],
  risks: [{ risk: 'R', mitigation: 'M' }, { mitigation: 'без риска' }],
};

const DOCUMENT = {
  title: 'Итог',
  summary: 'Сводка',
  decisions: [{ id: 'd1', question: 'Где?', choice: 'PG', rationale: 'Есть', rejected: [] }],
  diagrams: [],
  risks: [],
  open_questions: [],
  agreed: true,
  unresolved: [],
  changed_by_aggregator: [],
};

const discussRoot = project('discuss');
let discussCount = 0;

function seedDiscuss(options = {}) {
  discussCount += 1;
  const journal = seedRun(runsRoot, discussRoot, { runId: options.runId ?? `discuss-${discussCount}`, ...(options.lock === false ? {} : { lock: DISCUSS_LOCK }), ...(options.alive === true ? alive() : {}) });
  const stepDir = journal.prepareStep('design', 1, 'discuss');
  const run = address(journal);
  const base = `run=${run}&job=design&step=discuss`;
  requests.push(`/api/discuss-feed?${base}`, `/api/review-feed?${base}`, `/api/run?run=${run}`, `/api/step-output?${base}&participant=author&round=1`);
  return { journal, stepDir };
}

function discussCall(stepDir, path, options = {}) {
  const dir = join(stepDir, 'participants', ...path);
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'stdout.log'), '{}\n');
  if (options.output !== undefined) writeFileSync(join(dir, 'output.json'), JSON.stringify(options.output));
  if (options.finished === false) return;
  writeFileSync(
    join(dir, 'step.json'),
    JSON.stringify({
      status: options.status ?? 'success',
      ...(options.extra ?? {}),
      attempts: [{ attempt: 1, status: 'success', started_at: '2026-11-01T00:00:00.000Z', finished_at: '2026-11-01T00:00:04.000Z' }],
    }),
  );
}

function record(stepDir, ...records) {
  appendFileSync(join(stepDir, 'discuss.ndjson'), records.map((entry) => `${JSON.stringify(entry)}\n`).join(''));
}

function finishStep(stepDir, output) {
  writeFileSync(join(stepDir, 'output.json'), JSON.stringify(output));
  writeFileSync(join(stepDir, 'step.json'), JSON.stringify({ id: 'discuss', index: 1, kind: 'discuss', status: 'success', attempts: [] }));
}

function completeDiscussion(stepDir, output = DOCUMENT) {
  discussCall(stepDir, ['pragmatist'], { output: { summary: 'Взять PG', approach: 'Таблица' } });
  discussCall(stepDir, ['skeptic'], { status: 'failed' });
  record(stepDir, { kind: 'proposal', participant: 'pragmatist', status: 'success' }, { kind: 'proposal', participant: 'skeptic', status: 'failed', reason: 'таймаут' });
  discussCall(stepDir, ['author', 'draft']);
  discussCall(stepDir, ['author', 'draft', 'retry']);
  record(stepDir, DRAFT);
  discussCall(stepDir, ['pragmatist', 'objections']);
  record(
    stepDir,
    { kind: 'objection', id: 'pragmatist.1', by: 'pragmatist', target: 'd1', weight: 'blocking', title: 'Гонка', breaks: 'Счётчик', alternative: 'UPSERT' },
    { kind: 'objection', id: 'pragmatist.2', by: 'pragmatist', target: 'g1', weight: 'preference', title: 'Подпись', breaks: null, alternative: 'Короче' },
    { kind: 'objection', id: 'pragmatist.3', by: 'pragmatist', target: 'g1', weight: 'странный' },
  );
  discussCall(stepDir, ['author', 'rounds', '1']);
  discussCall(stepDir, ['pragmatist', 'rounds', '1']);
  record(
    stepDir,
    {
      kind: 'message',
      messageId: 'm1',
      role: 'agent',
      from: 'author',
      round: 1,
      parts: [{ kind: 'text', text: 'Принимаю' }],
      responses: [{ finding: 'pragmatist.1', stance: 'accept', text: 'Верно', evidence: null, change: { choice: 'UPSERT', rationale: 'Атомарно' } }, { finding: 'pragmatist.1', stance: 'dispute', evidence: 'src/a.ts', change: { rationale: 'без выбора' } }],
    },
    { kind: 'message', messageId: 'm2', from: 'pragmatist', parts: 'мусор', responses: 'мусор', invalid: true, failure: 'сбой' },
    { kind: 'settled', finding: 'pragmatist.1', status: 'accepted', round: 1 },
    { kind: 'outcome', accepted: 1, withdrawn: 0, contested: 0, preference: 1 },
  );
  discussCall(stepDir, ['aggregator'], { output });
  finishStep(stepDir, output);
}

completeDiscussion(seedDiscuss().stepDir);

{
  // Шаг в разгаре: черновик готов, возражения идут.
  const { stepDir } = seedDiscuss({ alive: true });
  discussCall(stepDir, ['pragmatist'], { output: { summary: 'S' } });
  discussCall(stepDir, ['skeptic'], { output: { summary: 'S' } });
  record(stepDir, { kind: 'proposal', participant: 'pragmatist', status: 'success' }, { kind: 'proposal', participant: 'skeptic', status: 'success' });
  discussCall(stepDir, ['author', 'draft']);
  record(stepDir, DRAFT);
  discussCall(stepDir, ['skeptic', 'objections'], { finished: false });
}

{
  // Идущий шаг без единой записи: первая фаза исполняется.
  seedDiscuss({ alive: true });
}

{
  // Только пожелания: защита пропущена.
  const { stepDir } = seedDiscuss();
  record(
    stepDir,
    { kind: 'proposal', participant: 'pragmatist', status: 'success' },
    { kind: 'proposal', participant: 'skeptic', status: 'success' },
    DRAFT,
    { kind: 'objection', id: 'skeptic.1', by: 'skeptic', target: 'd1', weight: 'preference', title: 'P', breaks: null, alternative: null },
    { kind: 'outcome', accepted: 0, withdrawn: 0, contested: 0, preference: 1 },
  );
  finishStep(stepDir, DOCUMENT);
}

{
  // Незакрытое блокирующее после исхода — contested.
  const { stepDir } = seedDiscuss();
  record(stepDir, DRAFT, { kind: 'outcome', accepted: 0, withdrawn: 0, contested: 0, preference: 0 }, { kind: 'objection', id: 'skeptic.2', by: 'skeptic', target: 'd1', weight: 'blocking', title: 'B', breaks: 'x', alternative: 'y' });
  finishStep(stepDir, DOCUMENT);
}

{
  // Вывод не формы design-doc; битая строка журнала пропущена.
  const { stepDir } = seedDiscuss();
  appendFileSync(join(stepDir, 'discuss.ndjson'), '{"kind":"proposal","participant":"pragmatist","status":"success"}\n{"kind":"draft",');
  finishStep(stepDir, { verdict: 'ok' });
}

// Отказы формы документа: каждый — своим текстом и местом.
for (const output of [
  ['не объект'],
  'строка',
  { ...DOCUMENT, extra: 1 },
  { ...DOCUMENT, title: 5 },
  { ...DOCUMENT, decisions: [{ id: 'd1', question: 'Где?', choice: 'PG', rationale: 'Есть' }] },
  { ...DOCUMENT, decisions: [{ id: 'd1', question: 'Где?', choice: 'PG', rationale: 'Есть', rejected: [{ by: 'a', summary: 'b', reason: 'c', лишний: 1 }] }] },
  { ...DOCUMENT, diagrams: [{ id: 'g', title: 't', kind: 'plantuml', source: 's', decisions: [] }] },
  { ...DOCUMENT, agreed: 'да' },
  { ...DOCUMENT, unresolved: [1] },
  { ...DOCUMENT, changed_by_aggregator: 'x' },
  { title: 'Итог' },
]) {
  finishStep(seedDiscuss().stepDir, output);
}

{
  // Без замка: участники по каталогам, автор и агрегатор — по записи вызова.
  const { stepDir } = seedDiscuss({ lock: false });
  discussCall(stepDir, ['b-second'], { extra: { agent: 'codex', model: 'gpt', focus: 'f' } });
  discussCall(stepDir, ['a-first', 'objections']);
  discussCall(stepDir, ['author', 'draft'], { extra: { agent: 'claude', model: 'opus' } });
  discussCall(stepDir, ['aggregator'], { status: 'failed' });
  record(stepDir, { kind: 'proposal', participant: 'b-second', status: 'success' });
}

{
  // Переиспользованный шаг.
  const source = seedDiscuss({ runId: 'reuse-source' });
  completeDiscussion(source.stepDir);
  const reused = seedDiscuss({ runId: 'reuse-last' });
  writeFileSync(join(reused.stepDir, 'step.json'), JSON.stringify({ status: 'success', reused_from: 'reuse-source' }));
  const orphan = seedDiscuss({ runId: 'reuse-orphan' });
  writeFileSync(join(orphan.stepDir, 'step.json'), JSON.stringify({ status: 'success', reused_from: 'reuse-gone' }));
}

// ── Расход по дням и моделям ─────────────────────────────────────────────────

const DAY = 86_400_000;
const daysAgo = (days, hour = 9) => new Date(Date.now() - days * DAY + hour * 60_000).toISOString();

function report(runId, total, attempts, extra = {}) {
  const step = { billable_tokens: total.tokens, wallclock_ms: 5000, ...(total.cost === undefined ? {} : { cost_usd: total.cost }), attempts };
  return {
    run_id: runId,
    total: { tokens_in: 900, tokens_out: 100, cache_read: 0, cache_write: 0, billable_tokens: total.tokens, wallclock_ms: 5000, ...(total.cost === undefined ? {} : { cost_usd: total.cost }), ...extra },
    unreported: [],
    jobs: { build: { billable_tokens: step.billable_tokens, wallclock_ms: 5000, ...(total.cost === undefined ? {} : { cost_usd: total.cost }), steps: { write: step } } },
  };
}

const attempt = (index, model, tokens, cost, extra = {}) => ({ attempt: index, backend: 'claude', ...(model === undefined ? {} : { model }), billable_tokens: tokens, wallclock_ms: 1000, ...(cost === undefined ? {} : { cost_usd: cost }), ...extra });

const usageRoot = project('usage');
const otherRoot = project('usage-other');
const seeded = [
  seedRun(runsRoot, usageRoot, { runId: 'a', manifest: { started_at: daysAgo(3) }, usage: report('a', { tokens: 1000, cost: 10 }, [attempt(1, 'opus', 1000, 10)]) }),
  seedRun(runsRoot, usageRoot, { runId: 'b', manifest: { started_at: daysAgo(1) }, usage: report('b', { tokens: 500, cost: 5 }, [attempt(1, 'sonnet', 500, 5)]) }),
  // Перенесённая попытка: доли ужимаются до итога прогона.
  seedRun(runsRoot, usageRoot, { runId: 'continued', manifest: { started_at: daysAgo(3, 30) }, usage: report('continued', { tokens: 1000, cost: 10 }, [attempt(1, 'opus', 1500, 15), attempt(2, 'sonnet', 500, 5)]) }),
  // Дробные суммы и попытка без цены и без модели.
  seedRun(runsRoot, usageRoot, { runId: 'fractions', status: 'failed', manifest: { started_at: daysAgo(0), pipeline: 'другой', pipeline_file: join(usageRoot, 'other.yml') }, usage: report('fractions', { tokens: 333, cost: 0.1 }, [attempt(1, 'opus', 111, 0.07), attempt(2, 'haiku', 111, 0.03), attempt(3, undefined, 111)]) }),
  // Оценка по каталогу.
  seedRun(runsRoot, otherRoot, { runId: 'catalog', manifest: { started_at: daysAgo(2) }, usage: { ...report('catalog', { tokens: 700, cost: 0.7 }, [attempt(1, 'opus', 700, 0.7, { cost_source: 'catalog' })], { cost_source: 'catalog' }), cost_catalog_as_of: '2026-07-01' } }),
  seedRun(runsRoot, otherRoot, { runId: 'mixed', manifest: { started_at: daysAgo(2, 20) }, usage: report('mixed', { tokens: 900, cost: 0.9 }, [attempt(1, 'opus', 500, 0.5), attempt(2, 'sonnet', 400, 0.4, { cost_source: 'catalog' })], { cost_source: 'mixed' }) }),
  // Без сводки, без попыток, без цены.
  seedRun(runsRoot, otherRoot, { runId: 'no-usage', manifest: { started_at: daysAgo(5) }, skipUsage: true }),
  seedRun(runsRoot, otherRoot, { runId: 'no-attempts', manifest: { started_at: daysAgo(40) }, usage: report('no-attempts', { tokens: 250, cost: 2.5 }, undefined) }),
  seedRun(runsRoot, otherRoot, { runId: 'no-cost', manifest: { started_at: daysAgo(400) }, usage: report('no-cost', { tokens: 250 }, [attempt(1, 'opus', 250)]) }),
  seedRun(runsRoot, otherRoot, { runId: 'live', ...alive(), usage: report('live', { tokens: 120, cost: 1.2 }, [attempt(1, 'opus', 120, 1.2)]) }),
];
for (const journal of seeded) requests.push(`/api/run?run=${address(journal)}`);

{
  // Прежнее хранилище расхода: запись прогона, каталога которого уже нет.
  const scratch = project('legacy-scratch');
  const journal = seedRun(scratch, scratch, { runId: 'legacy', manifest: { started_at: daysAgo(6) }, usage: report('legacy', { tokens: 4000, cost: 40 }, [attempt(1, 'opus', 3000, 30), attempt(2, 'sonnet', 1000, 10)]) });
  const read = (name) => JSON.parse(readFileSync(join(journal.paths.dir, name), 'utf8'));
  const key = basename(dirname(journal.paths.dir));
  writeFileSync(join(runsRoot, 'usage.ndjson'), `${JSON.stringify(usageRecord(key, read('run.json'), read('status.json'), read('usage.json')))}\nне json\n`);
  requests.push(`/api/run?run=${key}%2Flegacy`, `/api/usage-records?project=${key}`, `/api/runs?run=${key}%2Flegacy`);
  rmSync(scratch, { recursive: true, force: true });
}

// ── Битые журналы ────────────────────────────────────────────────────────────

const brokenRoot = project('broken');
function broken(runId, change) {
  const journal = seedRun(runsRoot, brokenRoot, { runId, manifest: { started_at: daysAgo(1) } });
  change(journal.paths.dir);
  const run = address(journal);
  requests.push(`/api/run?run=${run}`, `/api/runs?run=${run}`);
}
const edit = (dir, name, change) => {
  const value = JSON.parse(readFileSync(join(dir, name), 'utf8'));
  change(value);
  writeFileSync(join(dir, name), JSON.stringify(value));
};
broken('no-status', (dir) => rmSync(join(dir, 'status.json')));
broken('no-manifest', (dir) => rmSync(join(dir, 'run.json')));
broken('unknown-manifest-key', (dir) => edit(dir, 'run.json', (value) => (value.surprise = 1)));
broken('unknown-status-key', (dir) => edit(dir, 'status.json', (value) => (value.budget.surprise = 1)));
broken('unknown-usage-key', (dir) => edit(dir, 'usage.json', (value) => (value.total.surprise = 1)));
broken('newer-format', (dir) => edit(dir, 'run.json', (value) => (value.format = 99)));
broken('older-format', (dir) => edit(dir, 'run.json', (value) => (value.format = 3)));
broken('no-format', (dir) => edit(dir, 'run.json', (value) => delete value.format));
broken('empty-dir', (dir) => {
  for (const name of ['run.json', 'status.json', 'usage.json']) rmSync(join(dir, name), { force: true });
});

requests.push('/api/overview', '/api/usage', '/api/usage?days=1', '/api/usage?days=4', '/api/usage?days=45', '/api/usage?days=3650', '/api/usage-records', '/api/usage-records?trait=failed', '/api/usage-records?older-than=36h', '/api/runs?trait=failed', '/api/runs?trait=abandoned', '/api/runs?older-than=36h', '/api/runs?older-than=1w&trait=failed');
process.stdout.write(JSON.stringify(requests));
