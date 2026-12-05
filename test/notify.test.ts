import assert from 'node:assert/strict';
import { createServer, type IncomingMessage, type Server } from 'node:http';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { renderConfigReport } from '../src/parts/pipeline/commands/config.js';
import { runRunCommand } from '../src/parts/pipeline/commands/run.js';
import { resolveConfig } from '../src/parts/pipeline/config/resolve.js';
import { dispatchNotification, maskWebhookUrl, type NotifyChannel, type NotifyPayload } from '../src/parts/pipeline/notify/dispatch.js';
import { createRunNotifier } from '../src/parts/pipeline/notify/runEvents.js';
import type { Event } from '../src/parts/pipeline/run/journal/schema.js';
import { makeProject, withHome } from './helpers.js';
import { tempDir } from './tmp.js';

/**
 * Хуки уведомлений (`notify`): команда получает JSON на stdin, вебхук — тем же
 * JSON телом POST; отказ канала не роняет вызвавшего; секрет вебхука не
 * печатается. Вебхук здесь — только локальный HTTP-сервер.
 */

const ALL = ['decision_waiting', 'run_failed', 'run_finished', 'budget_exceeded', 'schedule_skipped'] as const;

function channel(overrides: Partial<NotifyChannel>): NotifyChannel {
  return { command: undefined, webhook: undefined, events: [...ALL], timeoutMs: 5_000, ...overrides };
}

const PAYLOAD: NotifyPayload = {
  event: 'run_failed',
  ts: '2026-11-02T03:00:00.000Z',
  project: '/work/app',
  pipeline: 'nightly',
  run_id: '2026-11-02T03-00-00Z-abc',
  message: 'nightly: прогон завершился отказом',
  url: 'http://127.0.0.1:7717/runs/k/2026-11-02T03-00-00Z-abc',
};

interface Received {
  readonly server: Server;
  readonly url: string;
  readonly bodies: unknown[];
  readonly authorizations: (string | undefined)[];
  close(): Promise<void>;
}

async function receiver(status = 200): Promise<Received> {
  const bodies: unknown[] = [];
  const authorizations: (string | undefined)[] = [];
  const server = createServer((req: IncomingMessage, res) => {
    authorizations.push(req.headers.authorization);
    let body = '';
    req.on('data', (chunk: Buffer) => {
      body += chunk.toString('utf8');
    });
    req.on('end', () => {
      bodies.push(JSON.parse(body));
      res.writeHead(status).end();
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address() as AddressInfo;
  return {
    server,
    url: `http://127.0.0.1:${port}/hooks/T000/SECRETTOKEN?key=hidden`,
    bodies,
    authorizations,
    close: () => new Promise<void>((resolve) => server.close(() => resolve())),
  };
}

describe('notify: адрес вебхука в выводе', () => {
  it('путь, запрос и учётные данные скрыты, хост виден', () => {
    assert.equal(maskWebhookUrl('https://hooks.slack.com/services/T0/B0/XYZ'), 'https://hooks.slack.com/***');
    assert.equal(maskWebhookUrl('https://user:pw@example.com/'), 'https://example.com/***');
    assert.equal(maskWebhookUrl('http://127.0.0.1:9000/'), 'http://127.0.0.1:9000/');
    assert.equal(maskWebhookUrl('не адрес'), '***');
  });
});

describe('notify: команда', () => {
  it('получает полезную нагрузку JSON на stdin и событие в окружении; доставка пишется в лог', async () => {
    const dir = tempDir('notify-');
    const out = join(dir, 'out.jsonl');
    const log = join(dir, 'notify.log');
    await dispatchNotification(channel({ command: `cat >> ${out}; printf '%s\\n' "$BURNEX_NOTIFY_EVENT" >> ${out}` }), PAYLOAD, { logFile: log });

    const [json, event] = readFileSync(out, 'utf8').trim().split('\n');
    assert.deepEqual(JSON.parse(json!), PAYLOAD);
    assert.equal(event, 'run_failed');
    assert.match(readFileSync(log, 'utf8'), /run_failed: команда — доставлено/);
  });

  it('отказ команды не бросает: код выхода и хвост stderr — в лог и в report', async () => {
    const dir = tempDir('notify-');
    const reports: string[] = [];
    await dispatchNotification(channel({ command: 'echo сломалось >&2; exit 3' }), PAYLOAD, {
      logFile: join(dir, 'notify.log'),
      report: (line) => reports.push(line),
    });
    assert.match(readFileSync(join(dir, 'notify.log'), 'utf8'), /с кодом 3: сломалось/);
    assert.equal(reports.length, 1);
  });

  it('зависшая команда останавливается по notify.timeout', async () => {
    const dir = tempDir('notify-');
    await dispatchNotification(channel({ command: 'sleep 30', timeoutMs: 200 }), PAYLOAD, { logFile: join(dir, 'notify.log') });
    assert.match(readFileSync(join(dir, 'notify.log'), 'utf8'), /не уложилась в 200 мс/);
  });

  it('событие вне notify.events и конфигурация без каналов — ничего не вызывают', async () => {
    const dir = tempDir('notify-');
    const out = join(dir, 'out');
    await dispatchNotification(channel({ command: `touch ${out}`, events: ['decision_waiting'] }), PAYLOAD);
    await dispatchNotification(channel({}), PAYLOAD, { logFile: join(dir, 'notify.log') });
    assert.equal(existsSync(out), false);
    assert.equal(existsSync(join(dir, 'notify.log')), false);
  });
});

describe('notify: вебхук', () => {
  it('POST несёт полезную нагрузку телом', async () => {
    const hook = await receiver();
    try {
      await dispatchNotification(channel({ webhook: hook.url }), PAYLOAD);
      assert.deepEqual(hook.bodies, [PAYLOAD]);
    } finally {
      await hook.close();
    }
  });

  it('учётные данные адреса уходят заголовком Basic, а не отказом fetch', async () => {
    const hook = await receiver();
    const dir = tempDir('notify-');
    try {
      const url = hook.url.replace('http://', 'http://bot:pa%20ss@');
      await dispatchNotification(channel({ webhook: url }), PAYLOAD, { logFile: join(dir, 'notify.log') });
      assert.deepEqual(hook.bodies, [PAYLOAD]);
      assert.deepEqual(hook.authorizations, [`Basic ${Buffer.from('bot:pa ss').toString('base64')}`]);
    } finally {
      await hook.close();
    }
    assert.doesNotMatch(readFileSync(join(dir, 'notify.log'), 'utf8'), /pa%20ss|bot:|SECRETTOKEN/);
  });

  it('отказ вебхука — строка лога со скрытым адресом, секрет пути в лог не попадает', async () => {
    const hook = await receiver(500);
    const dir = tempDir('notify-');
    try {
      await dispatchNotification(channel({ webhook: hook.url }), PAYLOAD, { logFile: join(dir, 'notify.log') });
    } finally {
      await hook.close();
    }
    const log = readFileSync(join(dir, 'notify.log'), 'utf8');
    assert.match(log, /HTTP 500/);
    assert.doesNotMatch(log, /SECRETTOKEN|hidden/);
  });

  it('недоступный вебхук не бросает', async () => {
    const dir = tempDir('notify-');
    await dispatchNotification(channel({ webhook: 'http://127.0.0.1:9/hook/SECRETTOKEN' }), PAYLOAD, { logFile: join(dir, 'notify.log') });
    const log = readFileSync(join(dir, 'notify.log'), 'utf8');
    assert.match(log, /не доставлен/);
    assert.doesNotMatch(log, /SECRETTOKEN/);
  });
});

describe('notify: события прогона', () => {
  function events(): Event[] {
    const base = { ts: '2026-11-02T03:00:00.000Z', seq: 0 };
    return [
      { ...base, kind: 'run.started', pipeline: 'nightly', run_id: '2026-11-02T03-00-00Z-abc' },
      {
        ...base,
        kind: 'decision.awaiting',
        wait_id: 'w1',
        job: 'gate',
        step: 'approve',
        outcomes: {},
        prompt: 'Применить план?\nподробности',
      },
      { ...base, kind: 'step.finished', job: 'build', step: 'compile', attempt: 1, status: 'failed', reason: 'exit 2' },
      { ...base, kind: 'budget.exceeded', scope: 'run', dimension: 'cost', used: 2_000_000, limit: 1_000_000 },
      { ...base, kind: 'budget.exceeded', scope: 'job', job: 'build', dimension: 'cost', used: 2_000_000, limit: 1_000_000 },
      { ...base, kind: 'run.finished', status: 'failed', exit_code: 1 },
    ] as Event[];
  }

  it('решение, потолок (один раз) и отказ с названным шагом — по одному уведомлению', async () => {
    const hook = await receiver();
    const project = makeProject();
    writeFileSync(join(project.home, '.burnex', 'config.yml'), `notify:\n  webhook: ${hook.url}\n`);
    const { config } = resolveConfig({ cwd: project.root, home: project.home });
    const notifier = createRunNotifier({ config, projectRoot: project.root });
    assert.ok(notifier !== undefined);
    try {
      for (const event of events()) notifier.onEvent(event);
      await notifier.settle();
    } finally {
      await hook.close();
    }

    const received = hook.bodies as NotifyPayload[];
    assert.deepEqual(
      received.map((payload) => payload.event).sort(),
      ['budget_exceeded', 'decision_waiting', 'run_failed'],
    );
    const decision = received.find((payload) => payload.event === 'decision_waiting')!;
    assert.equal(decision.message, 'nightly: нужно решение — gate/approve: Применить план?');
    assert.equal(decision.run_id, '2026-11-02T03-00-00Z-abc');
    assert.match(decision.url ?? '', /^http:\/\/127\.0\.0\.1:7717\/runs\/[0-9a-f]+\/2026-11-02T03-00-00Z-abc$/);
    const failed = received.find((payload) => payload.event === 'run_failed')!;
    assert.equal(failed.step, 'compile');
    assert.match(failed.message, /build\/compile: exit 2/);
  });

  it('без каналов наблюдателя нет', () => {
    const project = makeProject();
    assert.equal(createRunNotifier({ config: project.config, projectRoot: project.root }), undefined);
  });

  it('настоящий прогон: ожидание решения и итог доходят до команды, прогон не ждёт хука дольше срока', async () => {
    const project = makeProject({
      'burnex.yml': `version: 1
kind: pipeline
name: gate
jobs:
  gate:
    steps:
      - id: approve
        decision:
          prompt: Продолжить?
          outcomes: { approve: continue, deny: { effect: reject } }
          deadline: 1s
          on_expire: deny
`,
    });
    const runsRoot = tempDir('runs-');
    const out = join(tempDir('notify-'), 'events.jsonl');
    writeFileSync(
      join(project.home, '.burnex', 'config.yml'),
      `runs:\n  root: ${runsRoot}\nnotify:\n  command: 'cat >> ${out}'\n  events: [decision_waiting, run_finished]\n`,
    );
    mkdirSync(join(project.root, '.burnex'), { recursive: true });
    await withHome(project.home, () =>
      runRunCommand({ command: 'run', positional: ['burnex.yml'], flags: { quiet: true } }, () => undefined, project.root),
    );

    const payloads = readFileSync(out, 'utf8').trim().split('\n').map((line) => JSON.parse(line) as NotifyPayload);
    assert.deepEqual(payloads.map((payload) => payload.event), ['decision_waiting', 'run_finished']);
    assert.equal(payloads[0]?.step, 'approve');
    assert.equal(payloads[1]?.status, 'canceled');
  });
});

describe('notify: конфигурация', () => {
  it('проектный конфиг переопределяет канал домашнего', () => {
    const project = makeProject({ '.burnex/config.yml': 'notify:\n  command: echo проект\n' });
    writeFileSync(join(project.home, '.burnex', 'config.yml'), 'notify:\n  command: echo дом\n  timeout: 3s\n');
    const { config } = resolveConfig({ cwd: project.root, home: project.home });
    assert.equal(config.notify.command, 'echo проект');
    assert.equal(config.notify.timeoutMs, 3_000);
    assert.deepEqual(config.notify.events, [...ALL]);
  });

  it('неизвестное событие отклоняется разбором', () => {
    const project = makeProject({ '.burnex/config.yml': 'notify:\n  events: [run_exploded]\n' });
    assert.throws(() => resolveConfig({ cwd: project.root, home: project.home }), /ожидается одно из: decision_waiting/);
  });

  it('burnex config не печатает секрет вебхука — ни значением, ни внутри команды', () => {
    const project = makeProject();
    writeFileSync(
      join(project.home, '.burnex', 'config.yml'),
      'notify:\n  webhook: https://hooks.example.com/services/T0/SECRET\n  command: curl -d @- https://other.example.com/hook?token=SECRET2\n',
    );
    const report = renderConfigReport(resolveConfig({ cwd: project.root, home: project.home })).join('\n');
    assert.match(report, /notify\.webhook\s+https:\/\/hooks\.example\.com\/\*\*\*/);
    assert.match(report, /notify\.command\s+curl -d @- https:\/\/other\.example\.com\/\*\*\*/);
    assert.doesNotMatch(report, /SECRET/);
  });

  it('ui.triggers допустим только в домашнем конфиге', () => {
    const project = makeProject({ '.burnex/config.yml': 'ui:\n  triggers:\n    keep_awake: true\n' });
    assert.throws(() => resolveConfig({ cwd: project.root, home: project.home }), /ui\.triggers\.keep_awake/);
  });

  it('умолчания ui.triggers — из встроенного слоя', () => {
    const project = makeProject();
    assert.deepEqual(project.config.ui.triggers, { maxCatchupHours: 2, keepAwake: false });
  });
});
