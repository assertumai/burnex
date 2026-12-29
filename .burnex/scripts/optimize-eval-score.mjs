// Счёт без модели: подтверждённые судьёй вызовы, их ходы и байты, цена агента.
import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import { evalDir, readJson, writeJson } from './optimize-eval-lib.mjs';

const dir = evalDir();
const info = readJson(join(dir, 'case.json'));
const calls = readJson(join(dir, 'calls.json'));
const verdicts = new Map(readJson(join(process.env.BURNEX_ARTIFACTS, 'judge.json')).verdicts.map((item) => [item.id, item]));
const proposals = readJson(join(dir, 'session/proposals.json'));
const missing = proposals.filter((item) => !verdicts.has(item.id));
if (missing.length > 0) throw new Error(`судья не оценил: ${missing.map((item) => item.id).join(', ')}`);

const saved = new Set();
let replacement = 0;
for (const proposal of proposals) {
  const verdict = verdicts.get(proposal.id);
  if (verdict.verdict === 'invalid') continue;
  const confirmed = verdict.confirmed_calls.filter((id) => proposal.calls.includes(id));
  if (confirmed.length > 0) replacement += verdict.replacement_calls;
  for (const id of confirmed) saved.add(id);
}
// Ход снят, только если сняты все его вызовы.
const turns = new Map();
for (const call of calls) if (call.turn !== null) turns.set(call.turn, (turns.get(call.turn) ?? true) && saved.has(call.id));

const stepsDir = join(process.env.BURNEX_RUN_DIR, 'jobs/propose/steps');
const record = readJson(join(stepsDir, readdirSync(stepsDir).find((name) => name.endsWith('-propose')), 'step.json'));
const count = (test) => proposals.filter((item) => test(verdicts.get(item.id))).length;
const score = {
  case: info,
  proposals: proposals.length,
  valid: count((item) => item.verdict === 'valid'),
  partial: count((item) => item.verdict === 'partial'),
  invalid: count((item) => item.verdict === 'invalid'),
  harmful: count((item) => item.harmful),
  unknown_calls: proposals.reduce((sum, item) => sum + item.unknown_calls, 0),
  saved_calls: Math.max(0, saved.size - replacement),
  saved_turns: info.turns_known ? [...turns.values()].filter(Boolean).length : null,
  saved_bytes: calls.filter((call) => saved.has(call.id)).reduce((sum, call) => sum + call.bytes, 0),
  // Цена — все попытки агента, а не только удавшаяся.
  cost_usd: record.attempts.reduce((sum, attempt) => sum + (attempt.usage?.cost_usd ?? 0), 0),
  minutes: record.attempts.reduce((sum, attempt) => sum + (attempt.usage?.wallclock_ms ?? 0), 0) / 60_000,
};
writeJson(join(dir, 'score.json'), score);
writeJson(process.env.BURNEX_OUTPUT, score);
console.log(JSON.stringify(score, null, 2));
