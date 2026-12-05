import type { JSX } from 'react';

import { Icon } from '@burnex/ui';
import './engineMessage.css';

/**
 * Текст движка под раскрытием. Движок пишет причины по-русски, витрина —
 * английская: по умолчанию видна английская формулировка, а исходные слова
 * движка остаются в одном щелчке — для отладки и для того, кто читает по-русски.
 */
export function EngineMessage({ text, className }: { readonly text: string; readonly className?: string }): JSX.Element {
  return (
    <details className={className === undefined ? 'engine-message' : `engine-message ${className}`}>
      <summary>
        <Icon name="chevron-right" size={13} className="engine-message-chevron" />
        Engine message
      </summary>
      <p lang="ru">{text}</p>
    </details>
  );
}
