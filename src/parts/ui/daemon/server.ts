import { createServer, type IncomingMessage, type ServerResponse, type Server } from 'node:http';
import { existsSync } from 'node:fs';
import { homedir } from 'node:os';
import { basename } from 'node:path';


import { shownProjects } from '../projects.js';
import { backfillUsageStore } from '../../pipeline/run/journal/usageStore.js';
import { pruneOrphanProjects } from '../../pipeline/run/cleanup.js';
import type { Config } from '../../pipeline/config/resolve.js';
import { dashboardPage, FRAME_POLICY, PAGE_POLICY, widgetFramePage } from './assets.js';
import { sendJson } from './http.js';
import { currentDaemonKernel } from './kernel.js';
import {
  createKernelCache,
  disposeRaisedKernels,
  shareKernelCache,
  type KernelCache,
} from '../pipelines.js';
import { shippedInactive } from '../../packages/composition.js';
import type { ActiveScreen, RequestEnv } from '../screens/registry.js';
import { isApiPath, isPluginPath, isSafeSegment, isSharedPath, isWidgetPath } from '../routes.js';
import { createWatcher, type Watcher } from './watcher.js';
import {
  launchDecide as defaultLaunchDecide,
  launchResume as defaultLaunchResume,
  launchRun as defaultLaunchRun,
  createMaintenance,
  type LaunchDecideFn,
  type LaunchMaintenance,
  type LaunchResumeFn,
  type LaunchRunFn,
} from '../runLaunch.js';
import { createUpdateHold, systemSystemHost, type SystemHost } from '../system.js';
import {
  createWidgetCompiler,
  errorModuleText,
  BUILTIN_WIDGETS_KEY,
  resolveBuiltinWidgetFile,
  locatePackageScreen,
  locateWidget,
  type WidgetCompiler,
  type WidgetLocation,
} from '../widgets.js';
import { SHARED_MODULE_BY_SEGMENT, sharedModuleText } from './sharedModules.js';
import { directoryFingerprint, type PluginsOverview } from '../plugins.js';
import { homeRoot } from '../../../kernel/dirs.js';

/**
 * HTTP-витрина журнала.
 *
 * Только петля: сервер, доступный всей сети, — грубый случай, которого здесь
 * быть не должно. Чтение журнала остаётся чтением: демон по-прежнему не пишет
 * в файлы прогонов.
 *
 * Диспетчер не знает ни одного имени экрана (`ui-screens`, «Сервер витрины
 * знает механизм регистрации маршрутов, а не имена экранов»): обработчик
 * запроса под `/api/` выбирается поиском в реестре `api`, который несёт
 * действующее ядро демона (`src/parts/ui/daemon/kernel.ts`). Здесь остаются: проверка
 * источника и метода, содержимое под `/widgets/` (Решение 16 — среда
 * выполнения виджетов, не маршрут экрана) и отдача страницы витрины на любой
 * прочий GET.
 */

/** Петлевой адрес: слушать `0.0.0.0` витрине незачем. */
export const LOOPBACK = '127.0.0.1';

export interface UiServerOptions {
  readonly runsRoot: string;
  readonly port: number;
  readonly watcher?: Watcher;
  /**
   * Компилятор виджетов. Заводится сервером сам, если не передан; переданный
   * снаружи сервер не останавливает при `close()` — тем же приёмом, что и
   * `watcher` (design.md изменения `ui-runtime-widget-spike`, Решение 12).
   */
  readonly widgetCompiler?: WidgetCompiler;
  /**
   * Конфигурация для разбора пайплайнов. Без неё экран пайплайнов пуст:
   * раскрытие пайплайна опирается на умолчания конфигурации.
   */
  readonly config?: Config;
  /** Домашний каталог: определяет, какой глобальный конфиг правят настройки. */
  readonly home?: string;
  /** Корень проекта, в котором поднят демон — проектный слой таблицы маршрутов (`ui-daemon`). */
  readonly projectRoot?: string;
  /**
   * Кеш ядер: контекст на корень проекта плюс собственный контекст демона
   * (ключ `home:<домашний каталог>`) — им пользуется `src/parts/ui/daemon/kernel.ts`.
   * Заводится сервером сам, если не передан, тем же приёмом, что и `watcher`:
   * полученный снаружи кеш `close()` не снимает — ни один из его контекстов.
   */
  readonly kernelCache?: KernelCache;
  /**
   * Файл собранной витрины. По умолчанию — артефакт сборки рядом с кодом
   * (`dist/ui-web/index.html`). Переопределение нужно проверке отказа
   * несобранной витрины: без него она вынуждена удалять настоящий артефакт с
   * диска, то есть портить рабочее дерево ради одного сценария.
   */
  readonly dashboardFile?: string;
  /** Куда наблюдатель печатает отказ разбора файла журнала. См. `WatcherOptions.log`. */
  readonly log?: (line: string) => void;
  /**
   * Пуск прогона по `POST /api/run`. По умолчанию — настоящий отсоединённый
   * процесс (`src/parts/ui/runLaunch.ts`); подмена нужна проверкам, которым нельзя
   * порождать процесс на каждый вызов (`ui-daemon`, Решение 13).
   */
  readonly launchRun?: LaunchRunFn;
  /**
   * Приём решения по `POST /api/run/decision`. По умолчанию — настоящий
   * отсоединённый процесс `burnex decide` (`src/parts/ui/runLaunch.ts`); подмена
   * нужна проверкам по той же причине, что и у `launchRun`.
   */
  readonly launchDecide?: LaunchDecideFn;
  /**
   * Возобновление по `POST /api/run/resume` — отсоединённый `burnex resume`;
   * подмена нужна проверкам по той же причине, что и у `launchRun`.
   */
  readonly launchResume?: LaunchResumeFn;
  /**
   * Процессы обслуживания экрана System (`POST /api/system/update` и
   * `/autostart`). По умолчанию — отсоединённые процессы с журналом под
   * `~/.burnex`; подмена нужна проверкам по той же причине, что и у `launchRun`.
   */
  readonly launchMaintenance?: LaunchMaintenance;
  /** Системные вызовы экрана System; подмена — чтобы проверка не трогала настоящие launchd, git и npm. */
  readonly systemHost?: SystemHost;
  /** Точка входа CLI, которой порождаются процессы обслуживания. По умолчанию — `process.argv[1]` демона. */
  readonly entry?: string;
}

export interface UiServer {
  readonly server: Server;
  readonly port: number;
  close(): Promise<void>;
}

/**
 * Запрос на изменение пришёл со своей же страницы.
 *
 * Петлевой порт открыт любой странице, которую откроет браузер пользователя:
 * без этой проверки чужой сайт мог бы фоновым запросом снести историю
 * прогонов. Чтение остаётся свободным — оно и так ничего не меняет.
 */
function sameOrigin(req: IncomingMessage): boolean {
  const origin = req.headers.origin;
  // Запрос без Origin — не из браузера: curl и тесты обращаются к демону
  // напрямую, и запрещать это значило бы запрещать работу из терминала.
  if (origin === undefined) return true;

  try {
    return new URL(origin).hostname === LOOPBACK || new URL(origin).hostname === 'localhost';
  } catch {
    return false;
  }
}

/** Содержимое под `/widgets/`: JS всегда 200, `text/javascript` — сам модуль решает, рабочий он или ошибка (design.md, Решение 8). */
function sendWidgetModule(
  res: ServerResponse,
  code: string,
  options: { readonly error?: true; readonly forFrame?: true } = {},
): void {
  res.writeHead(200, {
    'content-type': 'text/javascript; charset=utf-8',
    'cache-control': 'no-store',
    // Заголовок-пометка ошибки — для curl и проверки, не разбирающих JS.
    ...(options.error === true ? { 'x-stepcast-widget-error': '1' } : {}),
    // У документа рамки нет источника: без разрешения браузер не отдаст ему модуль.
    ...(options.forFrame === true ? { 'access-control-allow-origin': 'null' } : {}),
  });
  res.end(code);
}

/**
 * Один и тот же отказ на все причины отсутствия: неизвестный ключ проекта,
 * проект без известного пути, отсутствующий файл виджета. Ответ не обязан
 * рассказывать любопытному, какие проекты известны демону (design.md,
 * Решение 5).
 */
function sendWidgetNotFound(res: ServerResponse): void {
  sendJson(res, 404, { error: 'Widget not found' });
}

/** Сегмент адреса без `suffix`, раскодированный; `undefined` — другая форма адреса. */
function segmentFromRoute(raw: string, suffix = ''): string | undefined {
  if (!raw.endsWith(suffix)) return undefined;
  try {
    const segment = decodeURIComponent(raw.slice(0, raw.length - suffix.length));
    return isSafeSegment(segment) ? segment : undefined;
  } catch {
    return undefined;
  }
}

/** Файл виджета (`<ключ>/<id>`) либо экрана пакета (`<ключ>/<пакет>/<id>`). */
function locateWidgetRoute(runsRoot: string, home: string, segments: readonly string[]): WidgetLocation {
  const [key, first, screen] = segments as [string, string, string | undefined];
  // Ключ каталога поставки — не проект: файл берётся из пакета, той же
  // компиляцией и тем же адресом с версией.
  if (key === BUILTIN_WIDGETS_KEY) {
    const file = screen === undefined ? resolveBuiltinWidgetFile(first) : undefined;
    return file === undefined ? { kind: 'missing' } : { kind: 'found', file, source: { layer: 'home' } };
  }
  const project = shownProjects(runsRoot).find((candidate) => candidate.key === key);
  if (project?.path === undefined || !existsSync(project.path)) return { kind: 'missing' };
  return screen === undefined
    ? locateWidget(project.path, first, { home })
    : locatePackageScreen(project.path, first, screen, { home });
}

/** Страница изолированной рамки; сам модуль она загружает по своему же адресу с `.js`. */
function sendWidgetFrame(res: ServerResponse): void {
  const page = widgetFramePage();
  if (page === undefined) {
    res.writeHead(503, { 'content-type': 'text/plain; charset=utf-8' });
    res.end('The dashboard is not built. Run npm run build:ui.\n');
    return;
  }
  res.writeHead(200, {
    'content-type': 'text/html; charset=utf-8',
    'cache-control': 'no-store',
    'content-security-policy': FRAME_POLICY,
  });
  res.end(page);
}

/**
 * Диспетчер `/widgets/...`: `<ключ>/<id>` — виджет, `<ключ>/<пакет>/<id>` —
 * экран пакета; `.js` отдаёт модуль (компиляция при запросе, ошибка — модулем,
 * а не отказом HTTP), `.html` — рамку для кода чужого пакета. Остальное — 404
 * без перечисления каталога (design.md, Решение 10).
 */
async function handleWidgetRequest(
  runsRoot: string,
  home: string,
  compiler: WidgetCompiler,
  pathname: string,
  req: IncomingMessage,
  res: ServerResponse,
): Promise<void> {
  // Первый сегмент — всегда `widgets`: вызывающий уже проверил `isWidgetPath`.
  const parts = pathname.split('/').filter((part) => part !== '').slice(1);
  const last = parts.at(-1) ?? '';
  const frame = last.endsWith('.html');
  const segments = [...parts.slice(0, -1).map((part) => segmentFromRoute(part)), segmentFromRoute(last, frame ? '.html' : '.js')];
  if (segments.length < 2 || segments.length > 3 || segments.includes(undefined)) {
    sendWidgetNotFound(res);
    return;
  }

  const located = locateWidgetRoute(runsRoot, home, segments as readonly string[]);
  // Рамка есть только у чужого кода: своему она не нужна.
  if (located.kind !== 'found' || (frame && located.source.foreign !== true)) {
    sendWidgetNotFound(res);
    return;
  }
  if (frame) {
    sendWidgetFrame(res);
    return;
  }

  // Запрос модуля из рамки приходит с `Origin: null`, со страницы витрины — без
  // него. Чужой код странице не отдаётся вовсе: решает сервер, а не витрина.
  const foreign = located.source.foreign === true;
  if (foreign && req.headers.origin !== 'null') {
    const text = `Package ${located.source.package ?? ''} was installed from an external source: its code runs only inside the isolated frame`;
    sendWidgetModule(res, errorModuleText({ file: basename(located.file), line: 0, column: 0, text }), { error: true });
    return;
  }

  // Файл мог исчезнуть между разрешением адреса и компиляцией — тот же 404,
  // что и на отсутствующий файл, не отказ сервера.
  const outcome = await compiler.compile(located.file);
  if (outcome === undefined) {
    sendWidgetNotFound(res);
    return;
  }
  const forFrame = foreign ? { forFrame: true as const } : {};
  if (outcome.kind === 'ok') sendWidgetModule(res, outcome.code, forFrame);
  else sendWidgetModule(res, errorModuleText(outcome.failure), { error: true, ...forFrame });
}

/** Тот же отказ на все причины отсутствия под `/shared/` — сегмент вне таблицы, путь лишней вложенности. */
function sendSharedNotFound(res: ServerResponse): void {
  sendJson(res, 404, { error: 'Shared module not found' });
}

/**
 * `/shared/<имя>.js`: закрытый перечень модулей-переходников таблицы общих
 * модулей витрины (design.md изменения `shared-module-table`, Решения 1, 3—4).
 */
function handleSharedModule(rawName: string, res: ServerResponse): void {
  if (!rawName.endsWith('.js')) {
    sendSharedNotFound(res);
    return;
  }
  const entry = SHARED_MODULE_BY_SEGMENT.get(rawName.slice(0, -'.js'.length));
  if (entry === undefined) {
    sendSharedNotFound(res);
    return;
  }
  sendWidgetModule(res, sharedModuleText(entry), { forFrame: true });
}

/** Диспетчер `/shared/...`: ровно одна объявленная форма адреса, остальное — 404 без перечисления каталога. */
function handleSharedRequest(pathname: string, res: ServerResponse): void {
  const parts = pathname.split('/').filter((part) => part !== '');
  // `parts[0]` — всегда `shared`: вызывающий уже проверил `isSharedPath`.
  if (parts.length === 2) {
    handleSharedModule(parts[1] as string, res);
    return;
  }
  sendSharedNotFound(res);
}

/** Тот же отказ на все причины отсутствия плагина — небезопасный сегмент, неизвестный `id`, строка вне действующего состава, строка без браузерной половины. */
function sendPluginNotFound(res: ServerResponse): void {
  sendJson(res, 404, { error: 'Plugin not found' });
}

/**
 * `/plugins/<id>.js`: отдаётся только строка действующего состава
 * (`daemon.plugins`, `src/parts/ui/daemon/kernel.ts` — патч и коллизии имени уже учтены),
 * компиляция бандлом при запросе, кеш по отпечатку каталога, ошибка сборки —
 * модулем, а не отказом HTTP (design.md изменения `hot-swap-preserves-data`,
 * Решение 13).
 */
async function handlePluginModule(
  home: string,
  kernelCache: KernelCache | undefined,
  compiler: WidgetCompiler,
  rawId: string,
  res: ServerResponse,
): Promise<void> {
  if (!rawId.endsWith('.js')) {
    sendPluginNotFound(res);
    return;
  }
  let id: string;
  try {
    id = decodeURIComponent(rawId.slice(0, -'.js'.length));
  } catch {
    sendPluginNotFound(res);
    return;
  }

  if (!isSafeSegment(id)) {
    sendPluginNotFound(res);
    return;
  }

  const daemon = await currentDaemonKernel(kernelCache, home);
  // Каталог и файл половины берутся у самой строки состава, а не выводятся из
  // `id`: их назвал манифест, применённый сборкой дерева, и границы каталога
  // плагина по реальному пути проверены там же (`resolvePluginHalf`,
  // `src/kernel/tree/manifest.ts`) — демон отдаёт то, что назвал манифест, и
  // ничего сверх.
  const row = daemon.plugins.find((candidate) => candidate.id === id);
  if (row === undefined) {
    sendPluginNotFound(res);
    return;
  }

  const cacheKey = directoryFingerprint(row.dir);
  const outcome = await compiler.compileBundle(row.browser, cacheKey);
  if (outcome === undefined) {
    sendPluginNotFound(res);
    return;
  }

  if (outcome.kind === 'ok') {
    sendWidgetModule(res, outcome.code);
    return;
  }
  sendWidgetModule(res, errorModuleText(outcome.failure), { error: true });
}

/** Диспетчер `/plugins/...`: ровно одна объявленная форма адреса, остальное — 404 без перечисления каталога. */
async function handlePluginRequest(
  home: string,
  kernelCache: KernelCache | undefined,
  compiler: WidgetCompiler,
  pathname: string,
  res: ServerResponse,
): Promise<void> {
  const parts = pathname.split('/').filter((part) => part !== '');
  // `parts[0]` — всегда `plugins`: вызывающий уже проверил `isPluginPath`.
  if (parts.length === 2) {
    await handlePluginModule(home, kernelCache, compiler, parts[1] as string, res);
    return;
  }
  sendPluginNotFound(res);
}

/** Страница витрины. Любой не-API адрес ведёт на неё: маршруты разбирает клиент. */
function handlePage(res: ServerResponse, dashboardFile: string | undefined): void {
  const page = dashboardFile === undefined ? dashboardPage() : dashboardPage(dashboardFile);
  if (page === undefined) {
    res.writeHead(503, { 'content-type': 'text/plain; charset=utf-8' });
    res.end('The dashboard is not built. Run npm run build:ui.\n');
    return;
  }

  res.writeHead(200, {
    'content-type': 'text/html; charset=utf-8',
    'cache-control': 'no-store',
    'content-security-policy': PAGE_POLICY,
  });
  res.end(page.html);
}

/** Что витрина отдаёт без пайплайнов — тот же перечень, что `serves_without_pipelines` в `burnex-server`. */
function servesWithoutPipelines(method: string, pathname: string): boolean {
  switch (pathname) {
    // Решение ждёт уже начатый прогон: он обязан завершиться.
    case '/api/run/decision':
    case '/api/events':
    case '/api/projects':
      return true;
    case '/api/routes':
    case '/api/screens':
    case '/api/dashboards':
    case '/api/packages':
      return method === 'GET';
    default:
      return !isApiPath(pathname) && !isWidgetPath(pathname) && !isSharedPath(pathname) && !isPluginPath(pathname);
  }
}

/** Как часто сервер проверяет, не отключили ли интерфейс, чтобы закрыть открытые потоки событий. */
const FOLLOW_MS = 1000;

export function createUiServer(options: UiServerOptions): Promise<UiServer> {
  const { runsRoot, config, home, dashboardFile } = options;
  // Плагины домашнего слоя читаются от действующего домашнего каталога, тем
  // же умолчанием, что и `currentDaemonKernel` (`src/parts/ui/daemon/kernel.ts`), — здесь
  // разрешается один раз, а не в каждом запросе `/plugins/...`.
  const homeDir = home ?? homedir();
  // Перенос накопленного делает тот, кто открывает хранилище — здесь, при
  // старте демона, до первого обзора и до первого запроса, — поэтому
  // `GET /api/usage` и прочие читающие маршруты остаются чтением (design.md
  // изменения run-stats-retention, Решение 9).
  backfillUsageStore(runsRoot);
  // Проекты-призраки вычёркиваются при старте, до первого обзора: след
  // прогона из временного каталога иначе жил бы в каждом списке витрины.
  const pruned = pruneOrphanProjects(runsRoot);
  if (pruned.length > 0) {
    options.log?.(`forgot ${pruned.length} orphaned project(s): ${pruned.map((orphan) => orphan.path).join(', ')}`);
  }
  const startedAt = Date.now();
  let boundPort = options.port;
  const launchMaintenance = options.launchMaintenance ?? createMaintenance(homeRoot(homeDir));
  const systemHost = options.systemHost ?? systemSystemHost();
  const updateHold = createUpdateHold();
  const watcher =
    options.watcher ??
    createWatcher({
      runsRoot,
      home: homeDir,
      ...(options.projectRoot === undefined ? {} : { projectRoot: options.projectRoot }),
      ...(options.log === undefined ? {} : { log: options.log }),
    });
  const ownsWatcher = options.watcher === undefined;
  // Один кеш ядер на сервер, не на модуль: тесты поднимают несколько демонов в
  // одном процессе, и общий кеш связал бы их между собой (design.md,
  // Решение 3). Ядро проекта и собственное ядро демона (ключ `home:...`,
  // `src/parts/ui/daemon/kernel.ts`) живут в одном кеше — их пространства имён не
  // пересекаются (Решение 6).
  const kernelCache =
    options.kernelCache === undefined
      ? createKernelCache(options.log)
      : shareKernelCache(options.kernelCache, options.log);
  // Компилятор виджетов — тем же приёмом, что и `watcher`: заводится сервером
  // сам, если не передан, и снаружи полученный сервер не останавливает
  // (design.md, Решение 12).
  const widgetCompiler =
    options.widgetCompiler ??
    createWidgetCompiler(options.log === undefined ? {} : { log: options.log });
  const ownsWidgetCompiler = options.widgetCompiler === undefined;

  /**
   * Действующий состав браузерных строк для потока событий — пересечение двух
   * взглядов, и оба нужны целиком: членство берётся у ядра демона
   * (`currentDaemonKernel`, патч и итоги применения уже учтены), потому что
   * этим же составом гейтится адрес `/plugins/<id>.js`, и разойдись они —
   * страница просила бы строку, на которую демон отвечает 404, и садила бы её
   * в состояние отказа вместо того, чтобы не знать о ней вовсе. Версия
   * берётся у наблюдателя: она свежий отпечаток каталога, а состав ядра
   * переживает попадание в кеш (дерево от правки файла половины не меняется)
   * и нёс бы версию последней сборки дерева — то есть замена не случалась бы
   * вовсе.
   *
   * Асимметрия одна: строка, чей каталог лежит вне домашнего слоя, у
   * наблюдателя не отпечатывается и в поток не уходит, хотя по адресу
   * отдаётся. Это то же самое, чем она была до сих пор, — расширять взгляд
   * наблюдателя на каталоги, названные конфигом, эта работа не бралась.
   */
  const activePlugins = async (): Promise<PluginsOverview> => {
    const daemon = await currentDaemonKernel(kernelCache, homeDir);
    const active = new Set(daemon.plugins.map((row) => row.id));
    return { plugins: watcher.currentPlugins().plugins.filter((row) => active.has(row.id)) };
  };

  /**
   * Состав экранов на каждый такт потока событий — тем же приёмом, что и
   * `activePlugins`: ядро демона (не наблюдатель) — единственное место,
   * знающее действующий состав, и звать его на каждый такт, а не один раз на
   * соединение, обязательно (`ui-daemon`, «Поток событий несёт действующие
   * маршруты и состав экранов»).
   */
  const activeScreens = async (): Promise<{ screens: ReadonlyMap<string, ActiveScreen>; buildError: string | undefined }> => {
    const daemon = await currentDaemonKernel(kernelCache, homeDir);
    return { screens: daemon.screens, buildError: daemon.buildError };
  };

  /**
   * Обработчик запроса под `/api/`: ядро демона собирается заново на каждый
   * вызов (`currentDaemonKernel`, попадание в кеш — сравнение дерева, не
   * пересборка), обработчик ищется в его сервисе `api`. Путь, известный под
   * другим методом, отвечает 405; путь, которого не объявила ни одна строка,
   * — 404 (`ui-screens`, «Сервер витрины знает механизм регистрации
   * маршрутов, а не имена экранов»).
   */
  async function dispatchApi(req: IncomingMessage, res: ServerResponse, url: URL, method: string): Promise<void> {
    const daemon = await currentDaemonKernel(kernelCache, homeDir);
    const handler = daemon.api.find(method, url.pathname);
    if (handler === undefined) {
      if (daemon.api.hasAnyMethod(url.pathname)) {
        sendJson(res, 405, { error: 'The dashboard has no such action' });
      } else {
        sendJson(res, 404, { error: `No such route: ${method} ${url.pathname}` });
      }
      return;
    }

    const env: RequestEnv = {
      runsRoot,
      watcher,
      config,
      home,
      kernelCache,
      screens: daemon.screens,
      buildError: daemon.buildError,
      dashboardBuild: (dashboardFile === undefined ? dashboardPage() : dashboardPage(dashboardFile))?.build,
      projectRoot: options.projectRoot,
      activePlugins,
      activeScreens,
      launchRun: options.launchRun ?? defaultLaunchRun,
      launchDecide: options.launchDecide ?? defaultLaunchDecide,
      launchResume: options.launchResume ?? defaultLaunchResume,
      self: {
        pid: process.pid,
        startedAt,
        port: boundPort,
        projectRoot: options.projectRoot,
        entry: options.entry ?? process.argv[1] ?? '',
      },
      launchMaintenance,
      systemHost,
      updateHold,
    };
    await handler(req, res, env);
  }

  /**
   * Отказ, не пойманный обработчиком, — ответ 500, а не необработанное
   * отклонение промиса: обработчики приходят и от строк пользователя, а демон
   * — процесс долгоживущий, и падать от чужой ошибки в одном маршруте он не
   * вправе. Заголовки, уже отправленные обработчиком (поток событий), не
   * переписываются — соединение просто закрывается.
   */
  function dispatchApiSafely(req: IncomingMessage, res: ServerResponse, url: URL, method: string): void {
    void dispatchApi(req, res, url, method).catch((error: unknown) => {
      const message = error instanceof Error ? error.message : String(error);
      options.log?.(`отказ обработчика ${method} ${url.pathname}: ${message}`);
      if (res.headersSent) {
        res.end();
        return;
      }
      sendJson(res, 500, { error: `Handler failed for ${method} ${url.pathname}: ${message}` });
    });
  }

  const server = createServer((req, res) => {
    const url = new URL(req.url ?? '/', `http://${LOOPBACK}`);
    const method = req.method ?? 'GET';

    if (method !== 'GET' && !sameOrigin(req)) {
      sendJson(res, 403, { error: 'Request came from a foreign origin' });
      return;
    }

    // Встроенные пакеты отключают при работающем сервере, поэтому состояние
    // читается на каждый запрос. Процесс при этом живёт: под автозапуском
    // launchd завершение означало бы бесконечный перезапуск.
    const refusal =
      shippedInactive('interface', homeRoot(homeDir)) ??
      (servesWithoutPipelines(method, url.pathname) ? undefined : shippedInactive('pipelines', homeRoot(homeDir)));
    if (refusal !== undefined) {
      sendJson(res, 409, { error: refusal });
      return;
    }

    if (isApiPath(url.pathname)) {
      dispatchApiSafely(req, res, url, method);
      return;
    }

    if (method !== 'GET') {
      sendJson(res, 405, { error: 'The dashboard has no such action' });
      return;
    }

    // Содержимое под `/widgets/` — среда выполнения виджетов, не маршрут
    // экрана (design.md, Решение 16): разбирается по префиксу и сегментам, а
    // не по точному совпадению пути реестра.
    if (isWidgetPath(url.pathname)) {
      void handleWidgetRequest(runsRoot, homeDir, widgetCompiler, url.pathname, req, res);
      return;
    }

    // Переходники общих модулей — своя форма адреса, не про виджеты
    // (design.md изменения `shared-module-table`, Решение 3).
    if (isSharedPath(url.pathname)) {
      handleSharedRequest(url.pathname, res);
      return;
    }

    // Браузерная половина плагина домашнего слоя — тем же приёмом, что и
    // виджет: форма адреса демона (design.md изменения
    // `hot-swap-preserves-data`, Решение 13).
    if (isPluginPath(url.pathname)) {
      void handlePluginRequest(homeDir, kernelCache, widgetCompiler, url.pathname, res);
      return;
    }

    handlePage(res, dashboardFile);
  });

  const follow = setInterval(() => {
    if (shippedInactive('interface', homeRoot(homeDir)) !== undefined) server.closeAllConnections();
  }, FOLLOW_MS);
  follow.unref();
  server.once('close', () => clearInterval(follow));

  return new Promise((resolve, reject) => {
    server.once('error', () => clearInterval(follow));
    server.once('error', reject);
    server.listen(options.port, LOOPBACK, () => {
      server.removeListener('error', reject);
      const address = server.address();
      const port = typeof address === 'object' && address !== null ? address.port : options.port;
      boundPort = port;

      resolve({
        server,
        port,
        close: async () => {
          if (ownsWatcher) watcher.dispose();
          // Служебный процесс esbuild переживает `burnex down` и вешает
          // `node --test`, если его не остановить (design.md, Решение 12);
          // компилятор, полученный снаружи, останавливает тот, кто его поднял.
          if (ownsWidgetCompiler) await widgetCompiler.dispose();
          // Тем же правилом «останавливает тот, кто поднял», считанным по
          // ядру: снимаются контексты, поднятые этим сервером, и остаются
          // действующими те, что положил в кеш кто-то другой (design.md,
          // Решение 6, ui-daemon spec).
          await disposeRaisedKernels(kernelCache);
          server.closeAllConnections();
          await new Promise<void>((done) => server.close(() => done()));
        },
      });
    });
  });
}
