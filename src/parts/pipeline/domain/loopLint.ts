import type { ExpandedPipeline, Loop } from '../document/model.js';
import { loopOf } from './graph.js';
import type { Diagnostic } from './lint.js';

/**
 * Линт подстановок `${loop.*}` — сведений о проходе цикла по группе работ.
 *
 * Значение есть только у работы-участника и только на время её прохода:
 * раскрывается оно перед каждым проходом заново. Ссылка из работы вне цикла,
 * из поля пайплайна или из подписи `display` не раскрылась бы никогда, и
 * узнать об этом посреди прогона — после оплаченных работ выше — поздно.
 */

/** Поля пространства `loop` — те же, что в `while` цикла. */
export const LOOP_FIELDS: readonly string[] = ['id', 'iteration', 'max_iterations'];

/**
 * Что не так со ссылкой `loop.<путь>` у работы `jobId`, или `undefined`.
 * Общая для подстановок и условия `if` работы: у них одна область. `shown` —
 * ссылка так, как её написал автор (`${loop.iteration}` или `loop.iteration`).
 */
export function loopReferenceProblem(
  loops: readonly Loop[],
  jobId: string,
  path: readonly string[],
  subject: string,
  shown: string,
): { message: string; hint: string } | undefined {
  const loop = loopOf(loops, jobId);
  if (loop === undefined) {
    return {
      message: `${subject} ${shown}, а работа ${jobId} не входит ни в один цикл`,
      hint: 'Сведения о проходе есть только у участников loops: добавьте работу в jobs: цикла либо уберите ссылку',
    };
  }
  const [field] = path;
  if (field === undefined || path.length !== 1 || !LOOP_FIELDS.includes(field)) {
    return {
      message: `${subject} ${shown} — у цикла нет поля ${path.join('.') || '(пусто)'}`,
      hint: `Доступны: ${LOOP_FIELDS.map((name) => `loop.${name}`).join(', ')}`,
    };
  }
  return undefined;
}

export function checkLoopSubstitutions(expanded: ExpandedPipeline, push: (diagnostic: Diagnostic) => void): void {
  const { pipeline, substitutions } = expanded;
  const flagged = new Set<string>();

  for (const [key, list] of substitutions) {
    for (const item of list) {
      if (item.namespace !== 'loop' || !item.deferred) continue;
      const seen = `${key}|${item.expression}`;
      if (flagged.has(seen)) continue;
      const location =
        item.origin === undefined
          ? { file: item.file ?? pipeline.file, at: key }
          : { file: item.origin, at: `${item.line}:${item.column}` };
      const shown = `\${${item.expression}}`;
      const [, jobId, section] = key.split('.');

      let problem: { message: string; hint: string } | undefined;
      if (!key.startsWith('jobs.') || jobId === undefined) {
        problem = {
          message: `Пайплайн подставляет ${shown} вне работы`,
          hint: 'Сведения о проходе есть только у работ-участников цикла: сошлитесь на них из полей такой работы',
        };
      } else if (section === 'display') {
        // Подпись разбирает `checkDisplaySubstitutions`: у неё свой перечень.
        continue;
      } else {
        problem = loopReferenceProblem(pipeline.loops, jobId, item.path.split('.'), `Работа ${jobId} подставляет`, shown);
      }
      if (problem === undefined) continue;
      flagged.add(seen);
      push({ severity: 'error', message: problem.message, ...location, hint: problem.hint });
    }
  }
}
