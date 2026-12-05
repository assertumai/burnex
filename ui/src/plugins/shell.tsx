import {
  Component,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type FocusEvent,
  type JSX,
  type MouseEvent,
  type ReactNode,
} from 'react';
import type { Context } from 'cordis';

import { buildNavMenu, hrefForRoute, type RouteDefinition } from '../../../src/parts/ui/routes.ts';
import { KernelContext, ROOT } from '../kernel';
import { HOME_ROUTES_FILE, RoutesListing } from '../pages/Routes';
import { useRoute, useRoutes, useScreens } from '../router';
import { Slot } from '../slots.tsx';
import { Alert, Button, CountBadge, EmptyState, Icon, Kbd, Toaster, Tooltip, toast } from '@burnex/ui';
import { useNarrowViewport } from '../viewport';
import { WidgetHost } from '../widgetHost';
import { ConfigNotice } from '../components/ConfigNotice';
import { fetchPipelines, type Overview } from '../api';
import { attentionEvents, attentionSummary, createAttentionLedger, documentTitle } from '../attention';
import { notificationsActive, pageUnattended, paintFaviconBadge, showNotification } from '../attentionEffects';
import { buildCommands, runHref, type CommandAction, type PipelineEntry, type ScreenEntry } from '../commands';
import { CancelRunDialog } from '../components/CancelRun';
import { RunLaunchDialog } from '../components/RunLaunchDialog';
import { requestResume } from '../pages/RunDetail';
import type { LaunchPrefill } from '../runLaunch';
import { applyThemePreference, readThemePreference, type ThemePreference } from '../theme';
import { lastPathSegment } from '../../../src/parts/ui/runsView.ts';
import type { LiveSnapshot } from '../services/live';
import { assignGotoKeys, IDLE_SHORTCUTS, paletteShortcutLabel, shortcutStep, type GotoBinding } from '../shortcuts';
import { useNow } from '../useNow';
import { CommandPalette } from './commandPalette';
import { LEGACY_COLLAPSED_KEY, NAV_GROUPS_KEY, isNavGroupCollapsed, parseNavGroupChoices, type NavGroupChoices } from '../navCollapse';
import { GenericNavItem } from './navItem';
import { PreferencesDialog, ShortcutsDialog } from './preferences';
import './shell.css';
import {
  NAV,
  NAV_ACTIONS,
  NAV_BADGE,
  ROUTES_LISTING_KEY,
  ROUTE_TARGET,
  SCREEN,
  SCREEN_FRAME,
  type ChainLinkProps,
  type RouteTargetSlotProps,
} from '@burnex/slots';

/**
 * Каркас витрины — встроенный плагин (design.md `cordis-kernel-browser`,
 * Решение 8; `ui-routes`, design.md Решения 5, 12, 13). Вносит компонент
 * каркаса в `root` с тремя дочерними слотами — `nav` (пункты меню по
 * действующей таблице маршрутов), `route.target` (цель разобранного
 * маршрута по её виду), `screen.frame` (обрамление; сюда же вносит границу
 * ошибок).
 *
 * Каркас не знает ни одного имени экрана и ни одного вида цели сверх двух
 * встроенных (`screen`, `widget`): оба заводит сам, третий (дашборд —
 * `dashboards-as-files`) добавится вкладом в тот же слот `route.target`, не
 * трогая этот файл.
 *
 * Подписка на сервис `live` — здесь и только здесь (design.md, Решение 10):
 * каркас раздаёт данные вкладчикам через props слотов, сами вкладчики к
 * контексту не обращаются вовсе.
 *
 * Сверх композиции каркас держит то, что принадлежит всей витрине, а не
 * экрану (`ui-dashboard`): состояние связи и полосу о её потере, сигналы «тебя
 * ждут» (заголовок вкладки, значок, уведомления), палитру команд и сочетания
 * клавиш, настройки этого браузера, место плашек `Toaster`, а на узком окне —
 * верхнюю полосу и выезжающее меню. Экранов он при этом по-прежнему не знает:
 * счётчик пункта вносит сам экран в слот `nav.badge`, а ссылка на прогон
 * собирается по маршруту с парой параметров `projectKey` и `runId`.
 */

// Дескрипторы — из поверхности `@burnex/slots` (design.md изменения
// `shared-module-table`, Решение 5), не копии. Ре-экспорт сохраняет прежний
// путь импорта тем, кто уже на него полагается (`ui/test/shell.test.tsx`).
export { NAV, SCREEN, SCREEN_FRAME };

interface BoundaryState {
  readonly error: Error | undefined;
}

/** Граница ошибок — единственный сегодняшний вкладчик `chain` (design.md, открытый вопрос про второго пользователя). */
class ScreenErrorBoundary extends Component<ChainLinkProps<Record<string, never>>, BoundaryState> {
  override state: BoundaryState = { error: undefined };

  static getDerivedStateFromError(error: Error): BoundaryState {
    return { error };
  }

  override render(): ReactNode {
    if (this.state.error !== undefined) {
      return <div className="screen-error">This screen crashed: {this.state.error.message}</div>;
    }
    return this.props.next;
  }
}

function useKernelContext(): Context {
  const ctx = useContext(KernelContext);
  if (ctx === undefined) throw new Error('Shell rendered outside the kernel tree');
  return ctx;
}

/**
 * Состояние меню этой вкладки — узкая колонка и свёрнутые группы — живёт в
 * `localStorage`, а не в `routes.yml`: это привычка человека за этим
 * браузером, а не состав меню проекта. Хранилище недоступно (приватный
 * режим, тест без него) — меню просто не помнит состояние.
 */
const RAIL_KEY = 'burnex.nav.rail';
/** Якоря разметки: цель ссылки «к содержимому» и меню, которым управляет кнопка верхней полосы. */
const MAIN_ID = 'main-content';
const SIDEBAR_ID = 'app-sidebar';

function readStored(key: string): string | undefined {
  try {
    return globalThis.localStorage?.getItem(key) ?? undefined;
  } catch {
    return undefined;
  }
}

function writeStored(key: string, value: string): void {
  try {
    globalThis.localStorage?.setItem(key, value);
  } catch {
    // Нет хранилища — нет памяти; меню работает и без неё.
  }
}

function readNavGroupChoices(): NavGroupChoices {
  return parseNavGroupChoices(readStored(NAV_GROUPS_KEY), readStored(LEGACY_COLLAPSED_KEY));
}

/** Подсказка узкой колонки: подпись пункта рядом с ним, вне прокручиваемой области (та обрезала бы её). */
interface NavTip {
  readonly text: string;
  readonly top: number;
  readonly left: number;
}

/** Слово состояния связи — в подвале меню рядом со значком своей формы. */
export const LIVE_LABEL = {
  connecting: 'Connecting…',
  live: 'Live',
  reconnecting: 'Reconnecting…',
  offline: 'Offline',
} as const;

function fmtClock(ms: number): string {
  return new Date(ms).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

/**
 * Полоса о потере связи (`ui-dashboard`, «Состояние связи названо честно»).
 * Содержимого не перекрывает: показанное остаётся на месте, полоса лишь
 * говорит, что оно могло устареть. Обёртка `role="status"` отрисована всегда,
 * а текст появляется внутри неё: программа чтения объявляет только то, что
 * добавлено в уже существующую живую область.
 */
export function ConnectionBanner({
  live,
  onRetry,
  now,
}: {
  readonly live: Pick<LiveSnapshot, 'state' | 'retryAt' | 'lastEventAt'>;
  readonly onRetry: () => void;
  /** Текущий момент, мс — для отсчёта до следующей попытки. */
  readonly now: number;
}): JSX.Element {
  const down = live.state === 'reconnecting' || live.state === 'offline';
  const seconds = live.retryAt === undefined ? undefined : Math.max(0, Math.ceil((live.retryAt - now) / 1000));
  return (
    <div role="status" aria-live="polite" className="connection-region">
      {!down ? null : (
        <div className={live.state === 'offline' ? 'connection-banner connection-banner--offline' : 'connection-banner'}>
          <span className="connection-banner-text">
            {live.state === 'offline' ? (
              <>
                <strong>Offline.</strong> The daemon is not reachable — if it is stopped, <code>burnex up</code> starts
                it.
              </>
            ) : (
              <>
                <strong>Connection lost.</strong> Reconnecting to the daemon.
              </>
            )}{' '}
            {live.lastEventAt === undefined
              ? 'Nothing has loaded yet.'
              : `This page may be out of date — last update ${fmtClock(live.lastEventAt)}.`}
            {/* Отсчёт меняется каждую секунду — программе чтения он не нужен. */}
            <span aria-hidden="true">{seconds === undefined ? ' Trying now…' : ` Next try in ${seconds}s.`}</span>
          </span>
          <Button size="sm" variant="secondary" onClick={onRetry}>
            Retry now
          </Button>
        </div>
      )}
    </div>
  );
}

/**
 * Отпечаток сборки этой страницы — `<meta name="burnex-build">`, который
 * демон вставляет в отдаваемую разметку (`src/parts/ui/daemon/assets.ts`,
 * `BUILD_META`). `undefined` вне браузера и под дев-сервером Vite: страницу
 * там отдаёт не демон, и сравнивать не с чем.
 */
export function pageBuild(): string | undefined {
  if (typeof document === 'undefined') return undefined;
  return document.querySelector('meta[name="burnex-build"]')?.getAttribute('content') ?? undefined;
}

/**
 * Плашка перезагрузки: демон перезапущен на другой сборке витрины, а вкладка
 * держит прежний бандл. Новые маршруты и экраны приходят ей потоком, а их
 * браузерных половин в старом бандле нет — без перезагрузки экран покажет
 * «browser half is unavailable».
 */
export function ReloadBar({
  page,
  daemon,
  reload = () => window.location.reload(),
}: {
  readonly page: string | undefined;
  readonly daemon: string | undefined;
  readonly reload?: () => void;
}): JSX.Element | null {
  if (page === undefined || daemon === undefined || page === daemon) return null;
  return (
    <Alert variant="warning" className="reload-bar">
      The dashboard was updated. Reload to get the new version.{' '}
      <Button size="sm" onClick={reload}>
        Reload
      </Button>
    </Alert>
  );
}

/**
 * Причина, по которой цель маршрута не показана, — общий вид для обоих
 * встроенных видов цели (design.md, Решение 5). Спокойное пустое состояние,
 * а не красная полоса: адрес разобран, страница просто не может открыться в
 * этом составе, и человеку нужен путь домой, а не тревога.
 */
function MissingTarget({ reason }: { readonly reason: string }): JSX.Element {
  return (
    <EmptyState
      className="missing-target"
      icon="compass"
      title="This page can’t open here"
      description={reason}
      action={
        <a className="sc-button sc-button--outline sc-button--default" href="/">
          <Icon name="house" />
          Go to Home
        </a>
      }
    />
  );
}

/**
 * Причина отказа сборки — полосой над содержимым (`ui-daemon`, «Отказ сборки
 * состава не гасит витрину»): причина приходит вместе с составом либо
 * таблицей и показывается пользователю. Отдельно от полосы диагностик ядра
 * витрины (`ui/src/slots.tsx`): та про отказы плагинов страницы, эта — про
 * отказ сборки на демоне.
 */
function BuildErrorBar({ label, reason }: { readonly label: string; readonly reason: string }): JSX.Element {
  return (
    <Alert variant="destructive">
      {label} was not rebuilt: {reason}
    </Alert>
  );
}

/**
 * Вид цели `screen` — ключ слота экранов, тем же приёмом, что и прежде.
 * Присутствие `id` проверяется реактивно по сервису `screens`: отключённая
 * или незнакомая строка перестаёт быть экраном сразу по следующему событию
 * потока, без хот-свопа слотов (`ui-daemon`, «Состав экранов изменён без
 * перезагрузки»).
 */
function ScreenTargetView({ target, pathParams, targetParams, ...live }: RouteTargetSlotProps): JSX.Element {
  const { table, buildError } = useScreens();

  if (!table.has(target.id)) {
    return (
      <MissingTarget
        reason={
          buildError === undefined
            ? `Screen “${target.id}” is not in the active composition`
            : `Screen “${target.id}” is not in the active composition (composition build: ${buildError})`
        }
      />
    );
  }

  // Параметры пути доезжают до экрана по своим именам, а объявленные
  // маршрутом параметры цели — поверх них (`ui-routes`, Решение 6): их
  // подстановки уже применены разбором адреса (`parseRoute`), а литерал,
  // названный маршрутом явно, сильнее одноимённого сегмента пути — иначе
  // объявить его было бы невозможно.
  const params = { ...pathParams, ...targetParams };

  return (
    <Slot
      of={SCREEN}
      k={target.id}
      props={{ ...live, params }}
      default={<MissingTarget reason={`Screen “${target.id}” is declared, but its browser half is unavailable`} />}
    />
  );
}

/**
 * Вид цели `widget` — хост виджета, тем же компонентом, каким виджет
 * показан на экране виджетов (`ui-routes`, Решение 5). Параметры цели
 * маршруту на виджет пока недоступны — контракт `props` виджета откладывает
 * `dashboards-as-files` (`docs/widgets.md`, Non-Goals).
 */
function WidgetTargetView({ target, targetParams, widgets }: RouteTargetSlotProps): JSX.Element {
  const paramNames = Object.keys(targetParams);
  if (paramNames.length > 0) {
    return (
      <MissingTarget
        reason={`The route declares widget target params (${paramNames.join(', ')}), but widgets have no props contract yet`}
      />
    );
  }

  const parts = target.id.split('/');
  if (parts.length !== 2) {
    return <MissingTarget reason={`Widget target “${target.id}” must have the form <project>/<id>`} />;
  }
  const [projectKey, id] = parts as [string, string];
  const found = widgets?.projects
    .find((project) => project.projectKey === projectKey)
    ?.widgets.find((widget) => widget.id === id);
  if (found === undefined) {
    return <MissingTarget reason={`Widget “${id}” of project “${projectKey}” is not in the active composition`} />;
  }
  return <WidgetHost projectKey={projectKey} id={id} version={found.version} />;
}

function UnknownTargetKind({ kind }: { readonly kind: string }): JSX.Element {
  return <MissingTarget reason={`Target kind “${kind}” is unknown to the active composition`} />;
}

function Shell(): JSX.Element {
  const ctx = useKernelContext();
  const live = useSyncExternalStore(
    (listener) => ctx.live.subscribe(listener),
    () => ctx.live.get(),
    () => ctx.live.get(),
  );
  const { route, navigate: go } = useRoute();
  const routesSnapshot = useRoutes();
  const { table: screensTable, buildError: screensBuildError, buildProblem } = useScreens();

  // Прогон, за которым следит поток событий, — по разобранным параметрам
  // адреса, а не по имени экрана: каркас не знает ни одного (`ui-screens`,
  // «каркас витрины MUST NOT содержать перечня экранов»). Пара «проект и
  // прогон» и есть адрес прогона, кто бы её ни объявил.
  const { projectKey, runId } = route?.pathParams ?? {};
  const followed = projectKey === undefined || runId === undefined ? undefined : `${projectKey}/${runId}`;

  // Единственное место подписки: смена адреса пересоздаёт её через `follow`,
  // а не размонтирование компонента (design.md, Решение 10).
  useEffect(() => {
    ctx.live.follow(followed);
  }, [ctx, followed]);

  const narrow = useNarrowViewport();
  const [drawerOpen, setDrawerOpen] = useState(false);
  const menuButton = useRef<HTMLButtonElement | null>(null);
  const sidebar = useRef<HTMLDivElement | null>(null);

  // Переход закрывает выезжающее меню: человек выбрал, куда идти.
  const navigate = (href: string): void => {
    setDrawerOpen(false);
    go(href);
  };

  const liveProps = {
    overview: live.overview,
    navigate,
    backlog: live.backlog,
    widgets: live.widgets,
    snapshot: live.snapshot,
    proposals: live.proposals,
  };

  const activeRouteId = route?.route.id;
  const isActive = (navRoute: RouteDefinition): boolean =>
    activeRouteId !== undefined &&
    (activeRouteId === navRoute.id || navRoute.nav?.activeFor?.includes(activeRouteId) === true);

  // Раскладка по группам — общая с экраном настройки меню (`buildNavMenu`);
  // каркас не знает ни одной группы и ни одного экрана: и те и другие
  // объявлены файлом маршрутов. Скрытые пункты и опустевшие группы меню
  // пропускает.
  const menu = useMemo(
    () => buildNavMenu(routesSnapshot.table, routesSnapshot.navGroups),
    [routesSnapshot.table, routesSnapshot.navGroups],
  );
  const visible = (routes: readonly RouteDefinition[]): readonly RouteDefinition[] =>
    routes.filter((candidate) => candidate.nav?.hidden !== true);
  const groups = menu.groups
    .map((group) => ({ ...group, items: visible(group.items) }))
    .filter((group) => group.items.length > 0);
  const ungrouped = visible(menu.ungrouped);

  const titleOf = (navRoute: RouteDefinition): string =>
    navRoute.nav?.title ??
    (navRoute.target.kind === 'screen' ? screensTable.get(navRoute.target.id)?.title : undefined) ??
    navRoute.target.id;

  // Буквы переходов `g …` — по видимым пунктам в порядке меню; палитра знает и скрытые.
  const bindings: readonly GotoBinding[] = useMemo(
    () =>
      assignGotoKeys(
        [...groups.flatMap((group) => group.items), ...ungrouped].flatMap((navRoute) => {
          const href = hrefForRoute(navRoute);
          return href === undefined ? [] : [{ id: navRoute.id, title: titleOf(navRoute), href }];
        }),
      ),
    // Раскладка меню и названия экранов — всё, от чего зависят буквы.
    [menu, screensTable],
  );
  // Палитре сверх обзора нужны пайплайны (запросом при открытии), тема и
  // открытый прогон; исполняет её действия каркас — окна запуска и отмены здесь же.
  const [palettePipelines, setPalettePipelines] = useState<readonly PipelineEntry[] | undefined>(undefined);
  const [theme, setTheme] = useState<ThemePreference>(readThemePreference);
  const [launching, setLaunching] = useState<LaunchPrefill | undefined>(undefined);
  const [canceling, setCanceling] = useState<string | undefined>(undefined);
  const currentRun = live.snapshot !== undefined && live.snapshot.runId === runId && live.snapshot.projectKey === projectKey ? live.snapshot : undefined;
  const commands = useMemo(() => {
    const keyOf = new Map(bindings.map((binding) => [binding.id, binding.key]));
    const screens: ScreenEntry[] = [
      ...menu.groups.flatMap((group) => group.items.map((navRoute) => ({ navRoute, group: group.title }))),
      ...menu.ungrouped.map((navRoute) => ({ navRoute, group: undefined })),
    ].flatMap(({ navRoute, group }) => {
      const href = hrefForRoute(navRoute);
      if (href === undefined) return [];
      const shortcut = keyOf.get(navRoute.id);
      return [
        {
          id: navRoute.id,
          title: titleOf(navRoute),
          href,
          ...(navRoute.nav?.icon === undefined ? {} : { icon: navRoute.nav.icon }),
          ...(group === undefined ? {} : { group }),
          ...(shortcut === undefined ? {} : { shortcut }),
        },
      ];
    });
    return buildCommands(screens, live.overview, routesSnapshot.table, {
      ...(palettePipelines === undefined ? {} : { pipelines: palettePipelines }),
      ...(currentRun === undefined ? {} : { current: currentRun }),
      theme,
    });
  }, [menu, bindings, screensTable, live.overview, routesSnapshot.table, palettePipelines, currentRun, theme]);

  const runAction = (action: CommandAction): void => {
    switch (action.kind) {
      case 'launch':
        setLaunching({
          ...(action.projectKey === undefined ? {} : { projectKey: action.projectKey }),
          ...(action.pipeline === undefined ? {} : { pipeline: action.pipeline }),
        });
        return;
      case 'theme':
        applyThemePreference(action.theme);
        setTheme(action.theme);
        return;
      case 'cancel-run':
        setCanceling(action.address);
        return;
      case 'resume-run':
        void requestResume(action.address, action.from).then((result) => {
          const href = result.runId === undefined ? undefined : runHref(routesSnapshot.table, action.projectKey, result.runId);
          if (href !== undefined) navigate(href);
          else toast({ id: 'run-resume', title: result.failed ? 'Could not resume' : result.text, ...(result.failed ? { description: result.text, variant: 'error' as const } : { variant: 'success' as const }) });
        });
        return;
      default:
    }
  };

  // Узкая колонка — привычка широкого окна: на телефоне меню выезжает целиком.
  const [railPreferred, setRail] = useState(() => readStored(RAIL_KEY) === '1');
  const rail = railPreferred && !narrow;
  const [groupChoices, setGroupChoices] = useState(readNavGroupChoices);
  // Группа текущего экрана, раскрытая самим переходом, — не выбором человека.
  const [openedFor, setOpenedFor] = useState<string | undefined>(undefined);
  const [tip, setTip] = useState<NavTip | undefined>(undefined);

  const toggleRail = (): void => {
    setTip(undefined);
    setRail((current) => {
      writeStored(RAIL_KEY, current ? '0' : '1');
      return !current;
    });
  };
  const setGroupCollapsed = (id: string, value: boolean): void => {
    if (openedFor === id) setOpenedFor(undefined);
    setGroupChoices((current) => {
      const next = { ...current, [id]: value };
      writeStored(NAV_GROUPS_KEY, JSON.stringify(next));
      return next;
    });
  };

  // Переход на экран свёрнутой группы раскрывает её на время, пока экран
  // открыт: текущий пункт должен быть виден, но редкий экран не оставляет
  // меню длинным навсегда. Свернуть её и тут вправе сам человек — заголовок
  // такой группы остаётся отмеченным как содержащий текущую страницу.
  const activeGroupId = groups.find((group) => group.items.some(isActive))?.id;
  useEffect(() => {
    setOpenedFor(activeGroupId);
    // Зависимости — только текущий пункт: раскрытие не должно повторяться на каждую отрисовку.
  }, [activeGroupId, activeRouteId]);

  const showTip = (event: MouseEvent<HTMLElement> | FocusEvent<HTMLElement>): void => {
    if (!rail) return;
    const item = (event.target as HTMLElement).closest<HTMLElement>('[data-nav-tip]');
    const text = item?.dataset.navTip;
    if (item === null || item === undefined || text === undefined) return;
    const box = item.getBoundingClientRect();
    setTip({ text, top: box.top + box.height / 2, left: box.right + 8 });
  };
  const hideTip = (): void => setTip(undefined);

  const renderNavItem = (navRoute: RouteDefinition): JSX.Element => {
    const title = titleOf(navRoute);
    // Ссылка пункта — адрес своего маршрута, а не поиск по цели: цель
    // вправе иметь несколько маршрутов, и пункт обязан вести на тот, чей
    // `nav` его и породил (`ui-routes`, Решение 13).
    const href = hrefForRoute(navRoute);
    const props = {
      route: navRoute,
      title,
      href,
      active: isActive(navRoute),
      navigate,
      ...(navRoute.nav?.icon === undefined ? {} : { icon: navRoute.nav.icon }),
      compact: rail,
      // Счётчик пункта считает экран-цель, а не каркас: вклад по ключу цели маршрута.
      badge: (
        <Slot
          of={NAV_BADGE}
          k={navRoute.target.id}
          props={{ overview: live.overview, proposals: live.proposals, backlog: live.backlog }}
          default={null}
        />
      ),
    };
    return <Slot key={navRoute.id} of={NAV} k={navRoute.id} props={props} default={<GenericNavItem {...props} />} />;
  };

  // --- Сигналы «тебя ждут»: заголовок вкладки, значок, уведомления.
  const attention = useMemo(() => attentionSummary(live.overview, live.proposals), [live.overview, live.proposals]);
  const activeNav = routesSnapshot.table.find((candidate) => candidate.nav !== undefined && isActive(candidate));
  const screenTitle =
    route === undefined
      ? undefined
      : activeNav !== undefined
        ? titleOf(activeNav)
        : route.route.target.kind === 'screen'
          ? screensTable.get(route.route.target.id)?.title
          : undefined;
  useEffect(() => {
    document.title = documentTitle(screenTitle, attention.decisions);
  }, [screenTitle, attention.decisions]);
  useEffect(() => {
    paintFaviconBadge(attention.decisions);
  }, [attention.decisions]);

  const previousOverview = useRef<Overview | undefined>(undefined);
  const ledger = useRef(createAttentionLedger());
  useEffect(() => {
    const events = ledger.current.fresh(attentionEvents(previousOverview.current, live.overview));
    previousOverview.current = live.overview;
    for (const event of events) {
      const href = runHref(routesSnapshot.table, event.projectKey, event.runId);
      const open = (): void => {
        if (href !== undefined) navigate(href);
      };
      if (pageUnattended()) {
        // Человек в другом окне — говорим через рабочий стол, если он это включил.
        if (notificationsActive()) showNotification(event, open);
      } else if (event.kind === 'failed' && followed !== `${event.projectKey}/${event.runId}`) {
        // Человек здесь, но смотрит не на этот прогон: отказ иначе прошёл бы незамеченным.
        toast({
          id: event.key,
          variant: 'error',
          title: event.title,
          description: event.body,
          ...(href === undefined ? {} : { action: { label: 'Open run', onClick: open } }),
        });
      }
    }
    // Событие — сдвиг обзора; таблица маршрутов и адрес читаются на момент сдвига.
  }, [live.overview]);

  // --- Палитра, справка по клавишам, настройки.
  const [paletteOpen, setPaletteOpen] = useState(false);

  // Пайплайны для палитры — разовым запросом при каждом открытии: потоком
  // они не приходят, а палитра без них остаётся той же, только без запуска.
  useEffect(() => {
    if (!paletteOpen) return undefined;
    let alive = true;
    fetchPipelines()
      .then((data) => {
        if (!alive) return;
        setPalettePipelines(
          data.pipelines
            .filter((pipeline) => pipeline.error === undefined)
            .map((pipeline) => ({
              projectKey: pipeline.projectKey,
              projectName: lastPathSegment(pipeline.projectPath),
              file: pipeline.file,
              name: pipeline.name,
            })),
        );
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [paletteOpen]);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [preferencesOpen, setPreferencesOpen] = useState(false);
  const paletteKeys = paletteShortcutLabel(typeof navigator === 'undefined' ? undefined : navigator.platform);

  // Слушатель клавиш вешается один раз, а читает всегда свежие буквы и переход.
  const keyboard = useRef({ bindings, navigate, paletteOpen });
  keyboard.current = { bindings, navigate, paletteOpen };
  useEffect(() => {
    let state = IDLE_SHORTCUTS;
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.isComposing) return;
      const step = shortcutStep(state, event, Date.now());
      state = step.state;
      const action = step.action;
      if (action === undefined) return;
      const dialogOpen = document.querySelector('[role="dialog"]') !== null;
      if (action.kind === 'palette') {
        // Поверх чужого окна палитра не открывается: два запертых фокуса — ловушка.
        if (dialogOpen && !keyboard.current.paletteOpen) return;
        event.preventDefault();
        setPaletteOpen((open) => !open);
        return;
      }
      if (dialogOpen) return;
      if (action.kind === 'help') {
        event.preventDefault();
        setShortcutsOpen(true);
        return;
      }
      const binding = keyboard.current.bindings.find((candidate) => candidate.key === action.key);
      if (binding === undefined) return;
      event.preventDefault();
      keyboard.current.navigate(binding.href);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  // --- Выезжающее меню узкого окна: Esc закрывает, фокус уходит в меню и возвращается на кнопку.
  useEffect(() => {
    if (!narrow) setDrawerOpen(false);
  }, [narrow]);
  useEffect(() => {
    if (!drawerOpen) return undefined;
    // Фокус получает само меню, а не первая ссылка: кольцо фокуса на бренде человек, открывший меню пальцем, не просил.
    sidebar.current?.focus({ preventScroll: true });
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape' || document.querySelector('[role="dialog"]') !== null) return;
      setDrawerOpen(false);
      menuButton.current?.focus();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [drawerOpen]);

  // Переход переносит фокус на содержимое: иначе после выбора пункта клавиатура и программа чтения остаются в меню.
  const firstPath = useRef(true);
  const pathname = typeof window === 'undefined' ? '' : window.location.pathname;
  useEffect(() => {
    if (firstPath.current) {
      firstPath.current = false;
      return;
    }
    document.getElementById(MAIN_ID)?.focus({ preventScroll: true });
  }, [pathname]);

  const down = live.state === 'reconnecting' || live.state === 'offline';
  const now = useNow(1000, down);
  const liveLabel = LIVE_LABEL[live.state];
  const tipSide = rail ? 'right' : 'top';

  const brand = (
    <a
      className="brand"
      href="/"
      aria-label="burnex home"
      onClick={(event) => {
        if (event.metaKey || event.ctrlKey) return;
        event.preventDefault();
        navigate('/');
      }}
    >
      <span className="brand-mark" aria-hidden="true" />
      <span className="brand-name">burnex</span>
    </a>
  );

  return (
    <div className="shell" data-nav-open={drawerOpen ? 'true' : undefined}>
      <a
        className="skip-link"
        href={`#${MAIN_ID}`}
        onClick={(event) => {
          // Адрес с `#` маршрутизатор принял бы за переход — фокус переносится без него.
          event.preventDefault();
          document.getElementById(MAIN_ID)?.focus();
        }}
      >
        Skip to content
      </a>

      <header className="topbar">
        <button
          type="button"
          className="topbar-button"
          ref={menuButton}
          aria-label="Menu"
          aria-expanded={drawerOpen}
          aria-controls={SIDEBAR_ID}
          onClick={() => setDrawerOpen((open) => !open)}
        >
          <Icon name={drawerOpen ? 'x' : 'menu'} size={20} />
          <CountBadge count={attention.decisions} label={attention.decisions === 1 ? 'run needs your input' : 'runs need your input'} />
        </button>
        {brand}
        <button type="button" className="topbar-button" aria-label="Search and commands" onClick={() => setPaletteOpen(true)}>
          <Icon name="search" size={20} />
        </button>
      </header>
      <button type="button" className="sidebar-scrim" tabIndex={-1} aria-label="Close menu" onClick={() => setDrawerOpen(false)} />

      <div className={rail ? 'sidebar rail' : 'sidebar'} id={SIDEBAR_ID} ref={sidebar} tabIndex={-1}>
        {brand}

        <button
          type="button"
          className="palette-trigger"
          aria-label="Search and commands"
          aria-keyshortcuts="Meta+K Control+K"
          onClick={() => {
            setDrawerOpen(false);
            setPaletteOpen(true);
          }}
        >
          <Icon name="search" size={14} />
          <span className="palette-trigger-label">Search…</span>
          <Kbd>{paletteKeys}</Kbd>
        </button>

        {/* Прокручивается только середина: бренд и подвал остаются на месте при любой высоте окна. */}
        <nav
          className="nav-scroll"
          aria-label="Main"
          onMouseOver={showTip}
          onMouseLeave={hideTip}
          onFocus={showTip}
          onBlur={hideTip}
        >
          {groups.map((group) => {
            // В узкой колонке группы не сворачиваются: без подписей свёрнутую группу не найти.
            const isCollapsed = !rail && isNavGroupCollapsed(group, groupChoices, openedFor);
            const holdsCurrent = group.id === activeGroupId;
            return (
              <div className={isCollapsed ? 'nav-group collapsed' : 'nav-group'} key={group.id}>
                {rail ? (
                  // Заголовок без подписи — кнопка без имени и без дела: в узкой колонке от него остаётся черта.
                  <div className="nav-group-rule" role="presentation" />
                ) : (
                  <button
                    type="button"
                    className={holdsCurrent ? 'nav-group-label holds-current' : 'nav-group-label'}
                    aria-expanded={!isCollapsed}
                    aria-controls={`nav-group-${group.id}`}
                    onClick={() => setGroupCollapsed(group.id, !isCollapsed)}
                  >
                    <span className="nav-group-title">{group.title}</span>
                    <Icon name="chevron-down" size={13} className="nav-group-chevron" />
                  </button>
                )}
                <div className="nav-group-items" id={`nav-group-${group.id}`}>
                  {group.items.map(renderNavItem)}
                </div>
              </div>
            );
          })}
          {ungrouped.length === 0 ? null : (
            <div className="nav-group">
              <div className="nav-group-items">{ungrouped.map(renderNavItem)}</div>
            </div>
          )}
        </nav>

        <div className="sidebar-footer">
          <div className={`live live--${live.state}`}>
            <span className="live-dot" aria-hidden="true" />
            {/* В узкой колонке слово спрятано с экрана, но не из разметки: состояние связи остаётся названным. */}
            <span className="live-label">{liveLabel}</span>
          </div>
          <div className="sidebar-actions">
            <Tooltip content="Preferences" side={tipSide} decorative>
              <button type="button" className="sidebar-action" aria-label="Preferences" onClick={() => setPreferencesOpen(true)}>
                <Icon name="settings" size={16} />
              </button>
            </Tooltip>
            <Slot of={NAV_ACTIONS} props={{ navigate, compact: rail }} />
            <Tooltip content={rail ? 'Expand menu' : 'Collapse menu'} side={tipSide} decorative className="sidebar-toggle">
              <button
                type="button"
                className="sidebar-action"
                aria-label={rail ? 'Expand menu' : 'Collapse menu'}
                aria-pressed={rail}
                onClick={toggleRail}
              >
                <Icon name={rail ? 'panel-left-open' : 'panel-left-close'} size={16} />
              </button>
            </Tooltip>
          </div>
        </div>
        {tip === undefined ? null : (
          <div className="nav-tip" style={{ top: tip.top, left: tip.left }} aria-hidden="true">
            {tip.text}
          </div>
        )}
      </div>

      {/* Под открытым меню узкого окна страница недоступна ни клавиатуре, ни программе чтения. */}
      <div className="main-column" inert={drawerOpen}>
        <main className="content" id={MAIN_ID} tabIndex={-1}>
          <ConnectionBanner live={live} onRetry={() => ctx.live.retryNow()} now={now} />
          <ReloadBar page={pageBuild()} daemon={live.build} />
          {/*
            Беда конфигурации называется один раз — уведомлением каркаса с
            файлом и местом; сырой отказ сборки полосой — только когда разобрать
            его демону нечем (прежний демон без `buildProblem`).
          */}
          {buildProblem !== undefined ? (
            <ConfigNotice problem={buildProblem} onRecheck={() => ctx.screens.refresh()} />
          ) : screensBuildError === undefined ? null : (
            <BuildErrorBar label="Screen composition" reason={screensBuildError} />
          )}
          {routesSnapshot.buildError === undefined ? null : (
            <BuildErrorBar label="Route table" reason={routesSnapshot.buildError} />
          )}
          <Slot
            of={SCREEN_FRAME}
            props={{}}
            default={
              route === undefined ? (
                <Slot
                  of={SCREEN}
                  k={ROUTES_LISTING_KEY}
                  props={{ ...liveProps, params: {} }}
                  default={
                    <RoutesListing
                      pathname={window.location.pathname}
                      table={routesSnapshot.table}
                      buildError={routesSnapshot.buildError}
                      layerFile={HOME_ROUTES_FILE}
                    />
                  }
                />
              ) : (
                <Slot
                  of={ROUTE_TARGET}
                  k={route.route.target.kind}
                  props={{
                    ...liveProps,
                    target: route.route.target,
                    pathParams: route.pathParams,
                    targetParams: route.targetParams,
                  }}
                  default={<UnknownTargetKind kind={route.route.target.kind} />}
                />
              )
            }
          />
        </main>
      </div>

      <Toaster />
      <CommandPalette open={paletteOpen} onOpenChange={setPaletteOpen} commands={commands} navigate={navigate} onAction={runAction} />
      <RunLaunchDialog
        open={launching !== undefined}
        {...(launching === undefined ? {} : { preselect: launching })}
        onClose={() => setLaunching(undefined)}
        navigate={navigate}
      />
      {canceling === undefined ? null : (
        <CancelRunDialog address={canceling} open onOpenChange={(open) => (open ? undefined : setCanceling(undefined))} />
      )}
      <ShortcutsDialog open={shortcutsOpen} onOpenChange={setShortcutsOpen} paletteKeys={paletteKeys} bindings={bindings} />
      <PreferencesDialog
        open={preferencesOpen}
        onOpenChange={setPreferencesOpen}
        onShowShortcuts={() => {
          setPreferencesOpen(false);
          setShortcutsOpen(true);
        }}
      />
    </div>
  );
}

export default function shell(ctx: Context): void {
  ctx.slots.contribute(ROOT, {
    component: Shell,
    slots: [NAV, NAV_ACTIONS, NAV_BADGE, SCREEN, SCREEN_FRAME, ROUTE_TARGET],
  });
  ctx.slots.contribute<Record<string, never>, 'chain'>(SCREEN_FRAME, { component: ScreenErrorBoundary });
  ctx.slots.contribute(ROUTE_TARGET, { component: ScreenTargetView, key: 'screen' });
  ctx.slots.contribute(ROUTE_TARGET, { component: WidgetTargetView, key: 'widget' });
}
