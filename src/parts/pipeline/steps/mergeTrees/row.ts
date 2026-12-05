import { stepMergeTreesContribution } from './index.js';
import { partRow } from '../../services.js';

/**
 * Строка встроенного слоя: вид шага `merge_trees` — слияние деревьев работ
 * внутри прогона (`docs/pipeline-format.md`, «Слияние деревьев»). Строка, а не
 * вид ядра, тем же доводом, что у `decision`: её отключение патчем снимает
 * вид и освобождает имя.
 */
export const row = partRow('step-merge-trees', ['steps'], (ctx) => {
  ctx.steps.register(stepMergeTreesContribution.name, stepMergeTreesContribution);
});
