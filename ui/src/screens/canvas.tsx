import type { Context } from 'cordis';

import { declaration } from '../../../src/parts/ui/screens/canvas/declaration.ts';
import { Canvas } from '../pages/Canvas';
import { SCREEN } from '@burnex/slots';

/** Экран «Canvas»: список досок и сама доска, по параметрам адреса. */
export default function canvas(ctx: Context): void {
  ctx.slots.contribute(SCREEN, { component: Canvas, key: declaration.id });
}
