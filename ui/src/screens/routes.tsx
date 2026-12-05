import type { JSX } from 'react';
import type { Context } from 'cordis';

import { declaration } from '../../../src/parts/ui/screens/routes/declaration.ts';
import { HOME_ROUTES_FILE, RoutesNotice } from '../pages/Routes';
import { RoutesEditor } from '../pages/RoutesEditor';
import { useRoutes } from '../router';
import { ROUTES_LISTING_KEY, SCREEN } from '@burnex/slots';
import { Icon } from '@burnex/ui';

/**
 * Экран «Маршруты» — своя строка состава, своя половина (`ui-routes`,
 * design.md Решение 12). Та же половина вносится и ключом перечня на
 * неизвестном адресе (`ROUTES_LISTING_KEY`, `ui/src/plugins/shell.tsx`):
 * перечень маршрутов — вклад этой же строки, а не отдельная сущность.
 *
 * Вклад в ключ перечня — не сам экран, а экран под причиной: пользователь,
 * попавший сюда неразобранным адресом, обязан прочесть, почему он здесь
 * («адрес не разобран», «стартовая страница не объявлена», «действующих
 * маршрутов нет»), а не увидеть просто заголовок «Маршруты» (`ui-routes`,
 * «Стартовая страница не объявлена», «Таблица пуста»).
 */
function RoutesListingScreen(): JSX.Element {
  const { table } = useRoutes();
  return (
    <div className="routes-listing">
      {/* Шапка экрана — причина: «Page not found»; перечень с правкой идёт
          под ней свёрнутым: фокус страницы — причина и путь домой, а таблица
          маршрутов нужна тому, кто их правит. Причина отказа сборки не
          дублируется: её называет сам редактор ответом `GET /api/routes` и
          полоса каркаса. */}
      <h1 className="sr-only">Page not found</h1>
      <RoutesNotice pathname={window.location.pathname} table={table} layerFile={HOME_ROUTES_FILE} />
      {table.length === 0 ? (
        <RoutesEditor embedded />
      ) : (
        <details className="routes-listing-all">
          <summary>
            <Icon name="chevron-right" className="routes-listing-chevron" />
            All addresses ({table.length})
          </summary>
          <RoutesEditor embedded />
        </details>
      )}
    </div>
  );
}

function RoutesScreen(): JSX.Element {
  return <RoutesEditor />;
}

export default function routes(ctx: Context): void {
  ctx.slots.contribute(SCREEN, { component: RoutesScreen, key: declaration.id });
  ctx.slots.contribute(SCREEN, { component: RoutesListingScreen, key: ROUTES_LISTING_KEY });
}
