import * as ReactNamespace from 'react';
import * as ReactDomNamespace from 'react-dom';
import * as JsxRuntimeNamespace from 'react/jsx-runtime';
import * as CordisNamespace from 'cordis';
import * as SharedSlotsNamespace from '@burnex/slots';
import * as SharedUiNamespace from '@burnex/ui';

import { WIDGET_RUNTIME_GLOBAL } from '../../src/parts/ui/daemon/sharedModules';

/**
 * Публикация экземпляра каждого имени таблицы общих модулей — до первой
 * отрисовки, чтобы переходники (`/shared/<имя>.js`) нашли его к моменту
 * первого `import()` виджета или браузерной половины плагина (design.md
 * изменения `shared-module-table`, Решение 1). Без общего экземпляра
 * импортирующий, получивший свой React или свой cordis, молча ломает хуки
 * или заводит сервис в чужом контексте.
 *
 * Таблица общих модулей (`src/parts/ui/daemon/sharedModules.ts`) достигла всех шести
 * имён здесь — объект публикации растёт вместе с самими модулями поверхности
 * (`ui/src/sharedSlots.ts`, `ui/src/parts/ui/index.ts`), а не раньше их появления.
 */
(globalThis as Record<string, unknown>)[WIDGET_RUNTIME_GLOBAL] = {
  react: ReactNamespace,
  'react-dom': ReactDomNamespace,
  'react/jsx-runtime': JsxRuntimeNamespace,
  cordis: CordisNamespace,
  '@burnex/slots': SharedSlotsNamespace,
  '@burnex/ui': SharedUiNamespace,
};
