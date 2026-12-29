// Нумерует предложения агента для судьи и отбрасывает несуществующие вызовы.
import { join } from 'node:path';
import { evalDir, readJson, writeJson } from './optimize-eval-lib.mjs';

const dir = evalDir();
const known = new Set(readJson(join(dir, 'calls.json')).map((call) => call.id));
const { proposals } = readJson(join(process.env.BURNEX_ARTIFACTS, 'propose.json'));
const numbered = proposals.map((proposal, index) => ({
  id: `p${index + 1}`,
  ...proposal,
  calls: proposal.calls.filter((id) => known.has(id)),
  unknown_calls: proposal.calls.filter((id) => !known.has(id)).length,
}));
writeJson(join(dir, 'session/proposals.json'), numbered);
