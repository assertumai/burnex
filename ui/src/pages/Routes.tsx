import type { JSX } from 'react';

import type { RouteTable } from '../../../src/parts/ui/routes.ts';
import { Alert, EmptyState, Icon, Page, Section } from '@burnex/ui';
import './routes.css';

/** Файл слоя, в который витрина пишет маршруты по умолчанию, — для подсказок на странице. */
export const HOME_ROUTES_FILE = '~/.burnex/routes.yml';

export interface RoutesNoticeProps {
  readonly pathname: string;
  readonly table: RouteTable;
  /** Причина отказа последней сборки таблицы — не показывается там, где её уже называет соседний вид. */
  readonly buildError?: string | undefined;
  /** Файл слоя, в который пишутся маршруты, — для подсказки на пустой таблице (`ui-routes`, «Таблица пуста»). */
  readonly layerFile: string;
}

/**
 * Причина, по которой вместо цели показан перечень маршрутов (`ui-routes`,
 * «Адрес без маршрута показывает перечень объявленных маршрутов»): адрес не
 * разобран, стартовая страница не объявлена, действующих маршрутов нет вовсе.
 *
 * Отдельный вид, а не часть перечня, потому что перечней два: голый текстовый
 * (ниже) и полный, с источниками и формой правки, от строки `screen-routes`
 * (`ui/src/screens/routes.tsx`). Причина обязана быть названа в обоих — иначе
 * в поставочной конфигурации, где строка включена, пользователь видел бы
 * экран «Маршруты» без единого слова о том, почему он на него попал.
 *
 * Полоса предупреждения, а не заголовок страницы: в поставочной конфигурации
 * она стоит над экраном «Маршруты» с его собственной шапкой, и второй
 * заголовок над первым читался бы как две страницы разом.
 */
export function RoutesNotice({ pathname, table, buildError, layerFile }: RoutesNoticeProps): JSX.Element {
  const hasRoot = table.some((route) => route.path === '/');
  const noStart = pathname === '/' && !hasRoot;
  return (
    <div className="routes-notice">
      <EmptyState
        icon="compass"
        title={noStart ? 'No start page' : table.length === 0 ? 'No active routes' : 'Page not found'}
        description={
          <>
            <span className="routes-notice-line">
              No route matches this address: <code>{pathname}</code>
            </span>
            {noStart ? (
              <span className="routes-notice-line">No start page: no route declares the path “/”.</span>
            ) : null}
            {table.length === 0 ? (
              <span className="routes-notice-line">
                No active routes — all are disabled by user layers. Layer file: <code>{layerFile}</code>
              </span>
            ) : null}
          </>
        }
        action={
          hasRoot && pathname !== '/' ? (
            // Полная загрузка корня, а не переход роутера: перечень стоит и там, где ядро ещё не подняло маршруты.
            <a className="sc-button sc-button--primary sc-button--default" href="/">
              <Icon name="house" />
              Go to Home
            </a>
          ) : undefined
        }
      />
      {buildError === undefined ? null : (
        <Alert variant="destructive" className="route-alert">
          Route table was not rebuilt: {buildError}
        </Alert>
      )}
    </div>
  );
}

export type RoutesListingProps = RoutesNoticeProps;

/**
 * Перечень объявленных маршрутов на неизвестном адресе — голым текстом, без
 * источников (`ui-routes`, design.md Решение 12): экран «Маршруты»
 * (`ui/src/screens/routes.tsx`) вносит более полный вид с источниками и
 * правкой в тот же ключ слота, если он в действующем составе. Этот компонент
 * — то, что видит пользователь, когда строка отключена или состав экранов
 * ещё не пришёл: витрина не должна становиться пустой страницей из-за того,
 * что выключен один экран (`ui-routes`, Решение 12).
 */
export function RoutesListing({ pathname, table, buildError, layerFile }: RoutesListingProps): JSX.Element {
  return (
    <Page className="routes-listing">
      <h1 className="sr-only">Page not found</h1>
      <RoutesNotice pathname={pathname} table={table} buildError={buildError} layerFile={layerFile} />
      {table.length === 0 ? null : (
        <Section title="Addresses that open" count={table.length}>
          <ul className="routes-plain-list">
            {table.map((route) => (
              <li key={route.id}>
                <code>{route.path}</code>
                <span className="dim">
                  {route.target.kind} {route.target.id}
                </span>
              </li>
            ))}
          </ul>
        </Section>
      )}
    </Page>
  );
}
