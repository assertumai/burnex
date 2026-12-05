import { Service, type Context } from 'cordis';

import type { NavGroupEntry, RouteDefinition } from '../../../src/parts/ui/routes.ts';
import type { ConfigProblem } from '../../../src/parts/ui/configProblemShape.ts';
import type { ScreenDeclaration } from '../../../src/parts/ui/screens/declaration.ts';
import type { BacklogOverview, Overview, PluginRowView, ProposalsStreamEvent, RunSnapshot, WidgetsOverview } from '../api';

/**
 * Живое состояние страницы — сервис контекста на месте прежнего хука
 * `useLive` (design.md `cordis-kernel-browser`, Решение 10).
 *
 * Демон ведёт один общий наблюдатель на всех подключённых клиентов
 * (`src/parts/ui/watcher.ts`); один `EventSource` на вкладку открывается эффектом
 * СВОЕЙ области — не размонтированием компонента, — и закрывается снятием
 * этой области. `follow(адрес)` пересоздаёт подписку тем же поведением, что
 * был у эффекта хука: прежний снимок прогона не переживает смену адреса, а
 * связь на время пересоздания считается «подключение», не «нет связи».
 *
 * Обрыв потока сервис чинит сам (`ui-dashboard`, «Состояние связи названо
 * честно»): закрывает источник и открывает новый с растущей паузой, а не
 * полагается на молчаливое переподключение `EventSource` — у того не видно ни
 * номера попытки, ни момента следующей. Пока идут первые попытки, состояние —
 * «переподключение»; после нескольких отказов подряд — «нет связи», и попытки
 * продолжаются. Новое соединение демон начинает полным набором событий, так
 * что данные после возврата связи обновляются без перезагрузки страницы.
 *
 * Компонент, получивший эти данные через слот, к сервису не обращается —
 * подписан на него только каркас (`ui/src/plugins/shell.tsx`).
 */

/** Имя сервиса — занято ядром наравне с реестром слотов (`ui/src/kernel.ts`). */
export const LIVE_SERVICE_NAME = 'live';

/**
 * `connecting` — первое соединение или смена адреса; `live` — события идут;
 * `reconnecting` — поток оборвался, идут первые попытки вернуть его;
 * `offline` — попытки не удаются (или браузер сам сообщил, что сети нет):
 * показанное на странице могло устареть. Попытки продолжаются и в `offline`.
 */
export type LiveState = 'connecting' | 'live' | 'reconnecting' | 'offline';

/** Паузы перед попытками переподключения, мс: последняя повторяется, пока связь не вернётся. */
export const RECONNECT_DELAYS_MS: readonly number[] = [1000, 2000, 4000, 8000, 15000, 30000];

/** После стольких отказов подряд обрыв считается не заминкой, а отсутствием связи. */
export const OFFLINE_AFTER_FAILURES = 3;

/** Пауза перед попыткой номер `attempt` (с единицы). */
export function reconnectDelay(attempt: number): number {
  const index = Math.min(Math.max(attempt, 1), RECONNECT_DELAYS_MS.length) - 1;
  return RECONNECT_DELAYS_MS[index] ?? 0;
}

/** Часы сервиса — подменяемы, чтобы паузы проверялись без ожидания (`ui-kernel`). */
export interface LiveClock {
  now(): number;
  setTimeout(callback: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

const defaultClock: LiveClock = {
  now: () => Date.now(),
  setTimeout: (callback, ms) => {
    const handle = setTimeout(callback, ms);
    // В Node (тесты) таймер не должен держать процесс; в браузере `unref` нет.
    if (typeof handle === 'object' && handle !== null && 'unref' in handle) (handle as { unref(): void }).unref();
    return handle;
  },
  clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

/** Событие `routes` потока — та же форма, что и ответ `GET /api/routes` (`ui-daemon`). */
export interface RoutesEvent {
  readonly routes: readonly RouteDefinition[];
  readonly navGroups?: readonly NavGroupEntry[];
  readonly buildError?: string;
}

/** Событие `screens` потока — та же форма, что и ответ `GET /api/screens` (`ui-daemon`). */
export interface ScreensEvent {
  readonly screens: readonly (ScreenDeclaration & { readonly builtin: boolean })[];
  readonly buildError?: string;
  readonly buildProblem?: ConfigProblem;
}

export interface LiveSnapshot {
  readonly overview: Overview | undefined;
  readonly backlog: BacklogOverview | undefined;
  readonly widgets: WidgetsOverview | undefined;
  readonly snapshot: RunSnapshot | undefined;
  readonly state: LiveState;
  /** Отказов соединения подряд; ноль, пока связь есть. */
  readonly failures: number;
  /** Момент следующей попытки, мс эпохи. Есть только между попытками. */
  readonly retryAt: number | undefined;
  /** Момент последнего события потока, мс эпохи: с какого времени показанное не обновлялось. */
  readonly lastEventAt: number | undefined;
  /**
   * Состав браузерных строк, событие `plugins` потока (design.md изменения
   * `hot-swap-preserves-data`, Решение 11): ядро сверяет его со своими
   * применёнными строками (`ui/src/services/plugins.ts`) и запускает замены.
   * Та же ссылка, пока демон не прислал отличающийся состав — сравнение по
   * ссылке и решает, звать ли сверку заново.
   */
  readonly plugins: readonly PluginRowView[];
  /**
   * Таблица маршрутов и состав экранов — событиями `routes`/`screens`
   * потока (`ui-daemon`, «Поток событий несёт действующие маршруты и состав
   * экранов»). `undefined` — обмена ещё не было; плагины `routes`/`screens`
   * (`ui/src/plugins/`) читают их отсюда и пишут в свои сервисы тем же
   * приёмом, каким ядро сверяет `plugins` ниже.
   */
  readonly routes: RoutesEvent | undefined;
  readonly screens: ScreensEvent | undefined;
  /**
   * Состав очереди предложений потоком (`ui-proposals`, «Состав очереди идёт
   * потоком событий») — облегчённый, без текущего содержимого цели: экран
   * очереди читает его как сигнал перечитать `GET /api/proposals`, а не как
   * прямой источник данных для дифа.
   */
  readonly proposals: ProposalsStreamEvent | undefined;
  /**
   * Отпечаток страницы, которую демон отдаёт сейчас, — событие `build`
   * потока (`src/parts/ui/shell/row.ts`). Расхождение с отпечатком своей
   * страницы каркас показывает плашкой перезагрузки (`ui/src/plugins/shell.tsx`).
   */
  readonly build: string | undefined;
}

/** Поверхность `EventSource`, которой пользуется сервис — минимум, достаточный для проверки без браузера. */
export interface EventSourceLike {
  addEventListener(type: string, listener: (event: MessageEvent<string>) => void): void;
  close(): void;
}

export type EventSourceFactory = (url: string) => EventSourceLike;

const defaultFactory: EventSourceFactory = (url) => new EventSource(url);

const EMPTY_PLUGINS: readonly PluginRowView[] = Object.freeze([]);

const INITIAL_SNAPSHOT: LiveSnapshot = {
  overview: undefined,
  backlog: undefined,
  widgets: undefined,
  snapshot: undefined,
  state: 'connecting',
  failures: 0,
  retryAt: undefined,
  lastEventAt: undefined,
  plugins: EMPTY_PLUGINS,
  routes: undefined,
  screens: undefined,
  proposals: undefined,
  build: undefined,
};

export class LiveService extends Service {
  private data: LiveSnapshot = INITIAL_SNAPSHOT;
  private readonly listeners = new Set<() => void>();
  private readonly createSource: EventSourceFactory;
  /**
   * Контекст сборки, а не `this.ctx`: доступ к сервису через `ctx.live`
   * отдаёт его через трекер, привязанный к ОБРАЩАЮЩЕМУСЯ контексту (тем же
   * приёмом, каким `SlotsService.contribute` в `ui/src/slots.ts` узнаёт
   * вызвавшего) — `this.ctx` внутри `follow()`, позванного снаружи, был бы
   * контекстом вызвавшего, а не сервиса. Подписке нужен ровно противоположный
   * эффект: она обязана жить, пока жив сам сервис, а не пока жива область
   * плагина, который случайно попросил её пересоздать (`hot-swap-preserves-data`).
   */
  private readonly rootCtx: Context;
  private address: string | undefined;
  private closeCurrent: (() => void) | undefined;
  private readonly clock: LiveClock;
  private retryTimer: unknown;

  constructor(ctx: Context, createSource: EventSourceFactory = defaultFactory, clock: LiveClock = defaultClock) {
    super(ctx, LIVE_SERVICE_NAME);
    this.rootCtx = ctx;
    this.createSource = createSource;
    this.clock = clock;
    // Таймер попытки и слушатели сети живут ровно столько же, сколько сервис.
    ctx.effect(() => {
      // Окна нет в Node, а подставное окно тестов может не уметь слушать события.
      const target = typeof window === 'undefined' || typeof window.addEventListener !== 'function' ? undefined : window;
      const online = (): void => this.retryNow();
      const offline = (): void => {
        if (this.data.state !== 'live') this.patch({ state: 'offline' });
      };
      target?.addEventListener('online', online);
      target?.addEventListener('offline', offline);
      return () => {
        target?.removeEventListener('online', online);
        target?.removeEventListener('offline', offline);
        this.clearRetry();
      };
    }, 'live.network');
    this.openSubscription('fresh');
  }

  /** Снимок — та же ссылка, пока ничего не изменилось: сервис читают через `useSyncExternalStore`. */
  get(): LiveSnapshot {
    return this.data;
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  /** Адрес прогона, за которым следить, — `undefined`, если наблюдение общее. Смена адреса пересоздаёт подписку, повтор того же — нет. */
  follow(address: string | undefined): void {
    if (address === this.address) return;
    this.address = address;
    this.openSubscription('fresh');
  }

  /** Не ждать паузы: попытаться вернуть связь сейчас. Пока связь есть или уже устанавливается — ничего не делает. */
  retryNow(): void {
    if (this.data.state !== 'reconnecting' && this.data.state !== 'offline') return;
    if (this.retryTimer === undefined) return;
    this.openSubscription('retry');
  }

  private clearRetry(): void {
    if (this.retryTimer !== undefined) this.clock.clearTimeout(this.retryTimer);
    this.retryTimer = undefined;
  }

  private openSubscription(reason: 'fresh' | 'retry'): void {
    this.clearRetry();
    this.closeCurrent?.();
    if (reason === 'fresh') {
      // Прежний снимок принадлежит прежнему адресу — показывать его, пока не
      // пришёл новый, значило бы приписать чужие данные новой подписке.
      // Обзор, очередь и виджеты не привязаны к адресу — переживают смену.
      this.patch({ snapshot: undefined, state: 'connecting', failures: 0, retryAt: undefined });
    } else {
      // Повторная попытка состояния не меняет: «переподключение» и «нет связи»
      // сменит только пришедшее событие; снимок прогона остаётся — адрес тот же.
      this.patch({ retryAt: undefined });
    }

    const address = this.address;
    this.closeCurrent = this.rootCtx.effect(() => {
      const query = address === undefined ? '' : `?run=${encodeURIComponent(address)}`;
      const source = this.createSource(`/api/events${query}`);
      let closed = false;

      /** Любое событие потока — свидетельство связи: счёт отказов обнуляется. */
      const received = (update: Partial<LiveSnapshot>): void => {
        if (closed) return;
        this.patch({ ...update, state: 'live', failures: 0, retryAt: undefined, lastEventAt: this.clock.now() });
      };

      source.addEventListener('overview', (event) => {
        received({ overview: JSON.parse(event.data) as Overview });
      });
      source.addEventListener('backlog', (event) => {
        received({ backlog: JSON.parse(event.data) as BacklogOverview });
      });
      source.addEventListener('widgets', (event) => {
        received({ widgets: JSON.parse(event.data) as WidgetsOverview });
      });
      source.addEventListener('run', (event) => {
        received({ snapshot: JSON.parse(event.data) as RunSnapshot });
      });
      source.addEventListener('plugins', (event) => {
        const parsed = JSON.parse(event.data) as { readonly plugins: readonly PluginRowView[] };
        received({ plugins: parsed.plugins });
      });
      source.addEventListener('routes', (event) => {
        received({ routes: JSON.parse(event.data) as RoutesEvent });
      });
      source.addEventListener('screens', (event) => {
        received({ screens: JSON.parse(event.data) as ScreensEvent });
      });
      source.addEventListener('proposals', (event) => {
        received({ proposals: JSON.parse(event.data) as ProposalsStreamEvent });
      });
      source.addEventListener('build', (event) => {
        const parsed = JSON.parse(event.data) as { readonly build: string };
        received({ build: parsed.build });
      });
      source.addEventListener('error', () => {
        if (closed) return;
        // Источник закрывается сразу: его собственное переподключение шло бы
        // вслепую и наперегонки с нашим.
        closed = true;
        source.close();
        this.scheduleRetry();
      });

      return () => {
        closed = true;
        source.close();
      };
    }, 'live.subscribe');
  }

  private scheduleRetry(): void {
    const failures = this.data.failures + 1;
    const delay = reconnectDelay(failures);
    const browserOffline = typeof navigator !== 'undefined' && navigator.onLine === false;
    this.clearRetry();
    this.retryTimer = this.clock.setTimeout(() => {
      this.retryTimer = undefined;
      this.openSubscription('retry');
    }, delay);
    this.patch({
      state: browserOffline || failures >= OFFLINE_AFTER_FAILURES ? 'offline' : 'reconnecting',
      failures,
      retryAt: this.clock.now() + delay,
    });
  }

  private patch(update: Partial<LiveSnapshot>): void {
    this.data = { ...this.data, ...update };
    this.notify();
  }

  private notify(): void {
    for (const listener of this.listeners) listener();
  }
}

declare module 'cordis' {
  interface Context {
    live: LiveService;
  }
}
