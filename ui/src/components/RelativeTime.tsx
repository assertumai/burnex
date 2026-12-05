import type { JSX } from 'react';

import { Tooltip } from '@burnex/ui';
import { fmtRelative, fmtTime } from '../format';

/**
 * Момент относительным временем («5m ago») — оно читается быстрее; точный
 * момент — подсказкой и атрибутом `datetime`. Пустой момент — тире.
 */
export function RelativeTime({ value, now }: { readonly value: string | undefined; readonly now?: number }): JSX.Element {
  if (value === undefined || value === '') return <span className="dim">—</span>;
  const absolute = fmtTime(value);
  return (
    <Tooltip content={absolute}>
      <time dateTime={value} className="relative-time">
        {fmtRelative(value, now)}
      </time>
    </Tooltip>
  );
}
