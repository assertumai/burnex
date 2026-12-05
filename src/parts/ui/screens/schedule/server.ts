import { homedir } from 'node:os';
import { z } from 'zod';

import { readBody, sendJson } from '../../daemon/http.js';
import { buildSchedule, collectSchedules } from '../../schedule.js';
import { setEntryPaused, setServiceEnabled, triggerStatePath } from '../../triggers/state.js';
import { screenRow, type ApiHandler, type RequestEnv } from '../registry.js';
import { declaration } from './declaration.js';

/**
 * Расписания пайплайнов проектов (`ui-schedule-view`) и управление сервисом
 * триггеров (`schedule-catchup-and-keep-awake`). Документ пайплайна экран не
 * правит: выражение живёт в репозитории. Меняются только состояние
 * пользователя в `~/.burnex/triggers.json` — общий выключатель и пауза записи,
 * — то же, что меняет `burnex schedule`.
 */
const handleSchedule: ApiHandler = async (_req, res, env) => {
  if (env.config === undefined) {
    sendJson(res, 200, { projects: [], service: { present: false }, recent: [], generatedAt: new Date().toISOString() });
    return;
  }

  const abandoned = new AbortController();
  res.on('close', () => {
    if (!res.writableFinished) abandoned.abort();
  });

  try {
    sendJson(
      res,
      200,
      await buildSchedule(env.runsRoot, env.config, {
        ...(env.home === undefined ? {} : { home: env.home }),
        kernelCache: env.kernelCache,
        signal: abandoned.signal,
        ...(env.projectRoot === undefined ? {} : { alsoProject: env.projectRoot }),
        runtime: { running: env.triggers !== undefined, ...(env.triggers === undefined ? {} : { since: env.triggers.startedAt }) },
      }),
    );
  } catch (error) {
    sendJson(res, 500, { error: (error as Error).message });
  }
};

async function readJson<T>(req: Parameters<ApiHandler>[0], res: Parameters<ApiHandler>[1], schema: z.ZodType<T>): Promise<T | undefined> {
  let body: string;
  try {
    body = await readBody(req);
  } catch {
    sendJson(res, 413, { error: 'Request body is too large' });
    return undefined;
  }
  let raw: unknown;
  try {
    raw = JSON.parse(body === '' ? '{}' : body) as unknown;
  } catch {
    sendJson(res, 400, { error: 'Request body is not valid JSON' });
    return undefined;
  }
  const parsed = schema.safeParse(raw);
  if (!parsed.success) {
    sendJson(res, 400, { error: `Request body does not match the format: ${parsed.error.issues[0]?.message ?? 'invalid'}` });
    return undefined;
  }
  return parsed.data;
}

function stateFile(env: RequestEnv): string {
  return triggerStatePath(env.home ?? homedir());
}

const ServiceBodySchema = z.object({ enabled: z.boolean({ error: 'enabled must be true or false' }) }).strict();

/** `POST /api/schedule/service` — общий выключатель сервиса. */
const handleService: ApiHandler = async (req, res, env) => {
  const body = await readJson(req, res, ServiceBodySchema);
  if (body === undefined) return;
  const state = setServiceEnabled(stateFile(env), body.enabled);
  sendJson(res, 200, { ok: true, enabled: state.enabled });
};

const EntryBodySchema = z
  .object({
    key: z.string({ error: 'key must be a string' }).min(1).max(2000),
    paused: z.boolean({ error: 'paused must be true or false' }),
  })
  .strict();

/**
 * `POST /api/schedule/entry` — пауза записи. Ключ проверяется по нынешним
 * расписаниям: пауза несуществующей записи осела бы в файле состояния мусором.
 */
const handleEntry: ApiHandler = async (req, res, env) => {
  const body = await readJson(req, res, EntryBodySchema);
  if (body === undefined) return;
  if (env.config === undefined) {
    sendJson(res, 409, { error: 'The daemon has no configuration to read schedules with' });
    return;
  }
  const projects = await collectSchedules(env.runsRoot, env.config, {
    ...(env.home === undefined ? {} : { home: env.home }),
    kernelCache: env.kernelCache,
    ...(env.projectRoot === undefined ? {} : { alsoProject: env.projectRoot }),
  });
  const known = projects.some((project) =>
    project.pipelines.some((pipeline) => pipeline.entries.some((entry) => entry.key === body.key)),
  );
  if (!known) {
    sendJson(res, 404, { error: 'No such schedule entry. It may have been edited — reload the page.' });
    return;
  }
  setEntryPaused(stateFile(env), body.key, body.paused);
  sendJson(res, 200, { ok: true, key: body.key, paused: body.paused });
};

export const row = screenRow(declaration.id, ['screens', 'api'], (ctx) => {
  ctx.screens.register(declaration);
  ctx.api.register('GET', '/api/schedule', handleSchedule);
  ctx.api.register('POST', '/api/schedule/service', handleService);
  ctx.api.register('POST', '/api/schedule/entry', handleEntry);
});
