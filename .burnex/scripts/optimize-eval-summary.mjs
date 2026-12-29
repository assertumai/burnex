// Сводка эвала optimize-eval по нескольким прогонам:
//   node .burnex/scripts/optimize-eval-summary.mjs <каталог прогона>...
import { join } from 'node:path';
import { readJson } from './optimize-eval-lib.mjs';

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
};
const scores = process.argv.slice(2).map((dir) => readJson(join(dir, 'eval/score.json')));
if (scores.length === 0) throw new Error('назовите каталоги прогонов optimize-eval');

console.log('| Случай | Вызовов | valid/partial/invalid | Вредных | Снято вызовов | Снято КБ | $ | мин |');
console.log('|---|---|---|---|---|---|---|---|');
for (const score of scores) {
  const cells = [
    score.case.step, score.case.calls, `${score.valid}/${score.partial}/${score.invalid}`, score.harmful,
    score.saved_calls, (score.saved_bytes / 1024).toFixed(0), score.cost_usd.toFixed(2), score.minutes.toFixed(1),
  ];
  console.log(`| ${cells.join(' | ')} |`);
}

const saved = (100 * median(scores.map((score) => score.saved_calls / score.case.calls))).toFixed(1);
const harmful = scores.reduce((sum, score) => sum + score.harmful, 0);
const proposals = scores.reduce((sum, score) => sum + score.proposals, 0);
const price = median(scores.map((score) => score.cost_usd)).toFixed(2);
console.log(`\nмедиана доли снятых вызовов ${saved}%, вредных ${harmful} из ${proposals}, медиана цены $${price}`);
