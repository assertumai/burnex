import { z } from 'zod';

import { readStatus } from '../../../pipeline/run/journal/reader.js';
import { shownProjects } from '../../projects.js';
import { runPaths } from '../../../pipeline/run/journal/paths.js';
import { isBurnexError } from '../../../../kernel/errors.js';
import { selectAwaiting, validateDecision, type ValidatedDecision } from '../../../pipeline/run/decision.js';
import { resolveOfferedRestart } from '../../../pipeline/run/restartPoint.js';
import type { AwaitingDecision, DecisionEffect } from '../../../pipeline/run/journal/schema.js';
import { readBody, sendJson } from '../../daemon/http.js';
import { parseRunAddress } from '../../runAddress.js';
import { screenRow, type ApiHandler } from '../registry.js';
import { declaration } from './declaration.js';

/**
 * `POST /api/run/decision` (`user-decision-steps`, design.md решение 5, 11):
 * демон не пишет ни одного файла прогона — он проверяет запрос по его
 * состоянию (ожидание существует, исход в перечне, `reject` несёт причину,
 * `restart` называет шаг) и порождает `burnex decide` отсоединённым
 * процессом, тем же приёмом, каким `POST /api/run` порождает `burnex run`.
 *
 * Проверка здесь лёгкая: существование названного шага перезапуска в составе
 * пайплайна не проверяется — это значило бы разворачивать пайплайн ради
 * одного маршрута. Настоящая проверка — в `burnex decide`, которую этот
 * маршрут порождает следом, по свежему состоянию (design.md, риски).
 */

const PostBodySchema = z
  .object({
    run: z.string().min(1),
    outcome: z.string().min(1),
    step: z.string().min(1).optional(),
    reason: z.string().min(1).optional(),
    from: z.string().min(1).optional(),
    choice: z.string().min(1).optional(),
  })
  .strict();

const handlePost: ApiHandler = async (req, res, env) => {
  let body: string;
  try {
    body = await readBody(req);
  } catch {
    sendJson(res, 413, { error: 'Request body is too large' });
    return;
  }

  let raw: unknown;
  try {
    raw = JSON.parse(body === '' ? '{}' : body) as unknown;
  } catch {
    sendJson(res, 400, { error: 'Request body is not valid JSON' });
    return;
  }

  const parsed = PostBodySchema.safeParse(raw);
  if (!parsed.success) {
    sendJson(res, 400, { error: 'Request body does not match the format: run, outcome and, optionally, step, reason, from, choice' });
    return;
  }

  const address = parseRunAddress(parsed.data.run);
  if (address === undefined) {
    sendJson(res, 400, { error: 'run must look like <project>/<run>' });
    return;
  }

  const project = shownProjects(env.runsRoot).find((entry) => entry.key === address.key);
  if (project?.path === undefined) {
    sendJson(res, 400, { error: `Project ${address.key} is unknown to the projects.json index` });
    return;
  }

  const paths = runPaths(env.runsRoot, address.key, address.runId);
  let awaiting: ReturnType<typeof readStatus>['awaiting'];
  try {
    awaiting = readStatus(paths).awaiting;
  } catch {
    sendJson(res, 404, { error: `Run ${address.runId} not found` });
    return;
  }

  let found: AwaitingDecision;
  try {
    found = selectAwaiting(awaiting ?? [], parsed.data.step);
  } catch {
    const pending = (awaiting ?? []).map((item) => `${item.job}/${item.step}`);
    sendJson(res, 400, {
      error:
        pending.length === 0
          ? 'The run is not waiting for a decision'
          : `Name the waiting step: ${pending.join(', ')}`,
    });
    return;
  }

  // Ответ витрине — по-английски и до порождения команды: решение, которое
  // ждущий прогон отверг бы, обязано вернуться отказом здесь, пока ожидание
  // открыто, а не пропасть в отсоединённом процессе.
  const refusal = englishRefusal(found, parsed.data);
  if (refusal !== undefined) {
    sendJson(res, 400, { error: refusal });
    return;
  }

  let validated: ValidatedDecision;
  try {
    validated = validateDecision(
      found,
      {
        outcome: parsed.data.outcome,
        ...(parsed.data.reason === undefined ? {} : { reason: parsed.data.reason }),
        ...(parsed.data.from === undefined ? {} : { restartFrom: parsed.data.from }),
        ...(parsed.data.choice === undefined ? {} : { choice: parsed.data.choice }),
      },
      // Без knownSteps: точки перезапуска названы самим ожиданием
      // (`restart_targets`); у ожидания прежней формы существование шага
      // проверит `burnex decide`.
      undefined,
    );
  } catch (error) {
    sendJson(res, 400, { error: isBurnexError(error) ? error.message : 'The decision fails validation' });
    return;
  }

  env.launchDecide({
    cwd: project.path,
    run: address.runId,
    outcome: parsed.data.outcome,
    ...(parsed.data.step === undefined ? {} : { step: parsed.data.step }),
    ...(parsed.data.reason === undefined ? {} : { reason: parsed.data.reason }),
    ...(parsed.data.from === undefined ? {} : { from: parsed.data.from }),
    ...(parsed.data.choice === undefined ? {} : { choice: parsed.data.choice }),
  });
  // 202: подтверждение приёма, не обещание применения (design.md, риски) —
  // запись сделает порождённая команда. Действующая точка перезапуска
  // возвращается, чтобы витрина назвала её честно, если она шире выбранной.
  const target = found.restart_targets?.find((item) => item.from === validated.restartFrom);
  sendJson(res, 202, {
    ok: true,
    ...(validated.restartFrom === undefined ? {} : { restart_from: validated.restartFrom }),
    ...(target === undefined ? {} : { restart_label: target.label }),
  });
};

/**
 * Отказ решения словами витрины: те же проверки, что у `validateDecision`, но
 * по-английски — браузер показывает текст как есть.
 */
function englishRefusal(
  awaiting: AwaitingDecision,
  body: {
    readonly outcome: string;
    readonly reason?: string | undefined;
    readonly from?: string | undefined;
    readonly choice?: string | undefined;
  },
): string | undefined {
  const spec = awaiting.outcomes[body.outcome];
  if (spec === undefined) {
    return `Outcome ${body.outcome} is not offered here. Choose one of: ${Object.keys(awaiting.outcomes).join(', ')}`;
  }
  if (spec.effect === 'reject' && (body.reason === undefined || body.reason.trim() === '')) {
    return 'Rejecting needs a reason';
  }
  const choiceRefusal = englishChoiceRefusal(awaiting, spec.effect, body.choice);
  if (choiceRefusal !== undefined) return choiceRefusal;
  if (spec.effect !== 'restart') return undefined;
  const targets = awaiting.restart_targets;
  if (body.from === undefined) {
    return targets === undefined || targets.length === 0
      ? 'Choose the step to restart from'
      : `Choose the step to restart from: ${targets.map((target) => target.label).join(', ')}`;
  }
  if (targets !== undefined && resolveOfferedRestart(targets, body.from) === undefined) {
    return `The run cannot restart from ${body.from}. Choose one of: ${targets.map((target) => target.label).join(', ')}`;
  }
  return undefined;
}

/** Выбор варианта (`decision.choices`) — те же правила, что у `validateDecision`, словами витрины. */
function englishChoiceRefusal(
  awaiting: AwaitingDecision,
  effect: DecisionEffect,
  choice: string | undefined,
): string | undefined {
  const choices = awaiting.choices;
  if (choices === undefined) return choice === undefined ? undefined : 'This decision offers no options to choose from';
  const offered = choices.map((item) => item.label ?? item.id).join(', ');
  if (choice === undefined) return effect === 'continue' ? `Choose one of the options: ${offered}` : undefined;
  if (!choices.some((item) => item.id === choice)) return `Option ${choice} is not offered here. Choose one of: ${offered}`;
  return undefined;
}

export const row = screenRow(declaration.id, ['screens', 'api'], (ctx) => {
  ctx.screens.register(declaration);
  ctx.api.register('POST', '/api/run/decision', handlePost);
});
