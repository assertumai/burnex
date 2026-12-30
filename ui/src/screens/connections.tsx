import type { Context } from 'cordis';

import { declaration } from '../../../src/parts/ui/screens/connections/declaration.ts';
import { Connections } from '../pages/Connections';
import { SCREEN } from '@burnex/slots';

/**
 * Экран «Connections»: страница читает `GET /api/kernel/connections` при
 * открытии и после каждого своего действия. Потока событий у него нет.
 */
export default function connections(ctx: Context): void {
  ctx.slots.contribute(SCREEN, { component: Connections, key: declaration.id });
}
