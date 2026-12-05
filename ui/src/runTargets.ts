import { declaration as runDeclaration } from '../../src/parts/ui/screens/run/declaration.ts';
import { declaration as runsDeclaration } from '../../src/parts/ui/screens/runs/declaration.ts';
import type { RouteTarget } from '../../src/parts/ui/routes.ts';
import { hrefForTarget } from './router';
import { selectionSearch, type RunSelection } from './runView';

/**
 * Адреса страницы прогона и списка прогонов — отдельным модулем без
 * компонентов: ими пользуются и страница прогона, и диалог запуска, и карточка
 * решения, а импорт цели из модуля экрана замкнул бы круг (экран → страница →
 * диалог → экран). Адрес строится по действующей таблице маршрутов, поэтому
 * переименованный пользователем путь остаётся верным.
 */

export const RUN_SCREEN: RouteTarget = { kind: 'screen', id: runDeclaration.id };
export const RUNS_SCREEN: RouteTarget = { kind: 'screen', id: runsDeclaration.id };

/** Адрес страницы прогона, с выбором работы и шага, если он назван. */
export function runHref(projectKey: string, runId: string, selection: RunSelection = {}): string | undefined {
  const href = hrefForTarget(RUN_SCREEN, { projectKey, runId });
  return href === undefined ? undefined : `${href}${selectionSearch('', selection)}`;
}

export function runsHref(): string | undefined {
  return hrefForTarget(RUNS_SCREEN);
}

/**
 * Переход средствами History API — для мест, куда `navigate` экрана не
 * доведён (диалог запуска открывают экраны, которые его не передают).
 * Маршрутизатор слушает `popstate` и перечитывает адрес сам.
 */
export function navigateTo(href: string): void {
  window.history.pushState(null, '', href);
  window.dispatchEvent(new PopStateEvent('popstate'));
}
