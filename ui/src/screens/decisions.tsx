import type { JSX } from 'react';
import type { Context } from 'cordis';

import { declaration } from '../../../src/parts/ui/screens/decisions/declaration.ts';
import type { RouteTarget } from '../../../src/parts/ui/routes.ts';
import type { Overview } from '../api';
import { Decisions } from '../pages/Decisions';
import { waitingDecisions } from '../attention';
import { CountBadge } from '@burnex/ui';
import { NAV_BADGE, SCREEN, type NavBadgeProps } from '@burnex/slots';

/** Цель экрана «Решения» — для ссылок с карточки шага прогона (`RunDetail`). */
export const DECISIONS_TARGET: RouteTarget = { kind: 'screen', id: declaration.id };

function DecisionsScreen({
  overview,
  navigate,
}: {
  readonly overview: Overview | undefined;
  readonly navigate: (href: string) => void;
}): JSX.Element {
  return <Decisions overview={overview} navigate={navigate} />;
}

/** Счётчик пункта меню: сколько ожиданий решения держат прогоны прямо сейчас. */
function DecisionsBadge({ overview }: NavBadgeProps): JSX.Element | null {
  const count = waitingDecisions(overview).length;
  return <CountBadge count={count} label={count === 1 ? 'decision waiting' : 'decisions waiting'} />;
}

export default function decisions(ctx: Context): void {
  ctx.slots.contribute(SCREEN, { component: DecisionsScreen, key: declaration.id });
  ctx.slots.contribute(NAV_BADGE, { component: DecisionsBadge, key: declaration.id });
}
