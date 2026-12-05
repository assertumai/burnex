import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';
import type { ComponentType, ReactElement } from 'react';

import type { Fiber } from 'cordis';

import { createBrowserKernel, KernelContext, ROOT, type BrowserKernel } from '../src/kernel';
import { KernelFrame, Slot } from '../src/slots.tsx';
import shellPlugin, { ConnectionBanner, LIVE_LABEL, NAV, pageBuild, ReloadBar, SCREEN } from '../src/plugins/shell.tsx';
import { NAV_BADGE, type NavBadgeProps } from '../src/sharedSlots';
import { CountBadge } from '@burnex/ui';
import { waitingDecisions } from '../src/attention';
import { bindRouterKernel } from '../src/router';
import { fakeEventSources } from './support/live';
import type { Overview, BacklogOverview, WidgetsOverview, RunSnapshot } from '../src/api';

/**
 * Механика каркаса — слот `screen` по ключу маршрута, слот `nav`, полоса
 * связи (design.md `cordis-kernel-browser`, Решение 8, 9) — проверяется
 * синтетическими вкладами, не настоящим экраном: какой именно экран сидит на
 * каком ключе — дело состава (`ui/test/screens.test.tsx`), а не каркаса.
 */

type ScreenProps = {
  readonly overview: Overview | undefined;
  readonly navigate: (href: string) => void;
  readonly params: Readonly<Record<string, string>>;
  readonly backlog: BacklogOverview | undefined;
  readonly widgets: WidgetsOverview | undefined;
  readonly snapshot: RunSnapshot | undefined;
};

const EMPTY_SCREEN_PROPS: ScreenProps = {
  overview: undefined,
  navigate: () => {},
  params: {},
  backlog: undefined,
  widgets: undefined,
  snapshot: undefined,
};

/** Ядро с подставным источником событий — см. тот же помощник в `ui/test/kernel.test.tsx`. */
function freshKernel(): BrowserKernel {
  const kernel = createBrowserKernel({ createEventSource: fakeEventSources().factory });
  bindRouterKernel(kernel.ctx);
  return kernel;
}

/**
 * Минимальное `window` для `useRoute()`: он читает `window.location.pathname`
 * прямо в теле компонента. Серверный рендерер эффектов не исполняет, поэтому
 * подписки на `popstate` здесь не случается, но `addEventListener` объявлен —
 * чтобы подмена не разошлась с настоящим окном по поверхности.
 */
function installWindow(pathname: string): () => void {
  const globals = globalThis as Record<string, unknown>;
  const previous = globals['window'];
  globals['window'] = {
    location: { pathname, origin: 'http://localhost' },
    history: { pushState: () => {} },
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  return () => {
    globals['window'] = previous;
  };
}

const Legacy: ComponentType<ScreenProps> = () => <span id="legacy">legacy</span>;

function Harness({ kernel, routeKey }: { readonly kernel: BrowserKernel; readonly routeKey: string }): ReactElement {
  return (
    <KernelContext.Provider value={kernel.ctx}>
      <Slot of={SCREEN} props={EMPTY_SCREEN_PROPS} k={routeKey} default={<Legacy {...EMPTY_SCREEN_PROPS} />} />
    </KernelContext.Provider>
  );
}

async function bootShellStub(kernel: BrowserKernel): Promise<void> {
  await kernel.ctx.plugin({
    name: 'shell-stub',
    apply: (ctx) => ctx.slots.contribute(ROOT, { component: () => null, slots: [NAV, SCREEN] }),
  });
}

const Sample: ComponentType<ScreenProps> = () => <span id="sample">sample экран</span>;

async function bootSample(kernel: BrowserKernel): Promise<Fiber> {
  return kernel.ctx.plugin({
    name: 'sample',
    apply: (ctx) => ctx.slots.contribute(SCREEN, { component: Sample, key: 'sample' }),
  });
}

describe('shell: слот screen по ключу маршрута', () => {
  it('ключ, которого в screen нет, отдаётся содержимому по умолчанию', async () => {
    const kernel = freshKernel();
    await bootShellStub(kernel);
    await bootSample(kernel);
    const diagnostics = await kernel.settle();
    assert.deepEqual(diagnostics, []);

    const markup = renderToStaticMarkup(<Harness kernel={kernel} routeKey="другой-ключ" />);
    assert.match(markup, /id="legacy"/);
  });

  it('ключ, для которого есть вклад, отдаёт его, а не заглушку', async () => {
    const kernel = freshKernel();
    await bootShellStub(kernel);
    await bootSample(kernel);
    await kernel.settle();

    const markup = renderToStaticMarkup(<Harness kernel={kernel} routeKey="sample" />);
    assert.doesNotMatch(markup, /id="legacy"/);
    assert.match(markup, /id="sample"/);
  });

  it('вклад с тем же ключом на место снятого меняет экран', async () => {
    const kernel = freshKernel();
    await bootShellStub(kernel);
    const sampleFiber = await bootSample(kernel);
    await kernel.settle();

    let markup = renderToStaticMarkup(<Harness kernel={kernel} routeKey="sample" />);
    assert.match(markup, /id="sample"/);

    await sampleFiber.dispose();
    await kernel.settle();

    const Replacement: ComponentType<ScreenProps> = () => <span id="replacement">replacement</span>;
    await kernel.ctx.plugin({
      name: 'replacement',
      apply: (ctx) => ctx.slots.contribute(SCREEN, { component: Replacement, key: 'sample' }),
    });
    await kernel.settle();

    markup = renderToStaticMarkup(<Harness kernel={kernel} routeKey="sample" />);
    assert.match(markup, /id="replacement"/);
  });
});

describe('shell: настоящий каркас на настоящем ядре', () => {
  /** Объявление минимального экрана — те же поля, что несёт `ScreenDeclaration` (`src/parts/ui/screens/declaration.ts`): путь и место в меню больше не его поля (`ui-routes`). */
  const SAMPLE_DECLARATION = { id: 'screen-sample', title: 'Пример', params: [] };

  /** Маршрут корня на этот экран, с местом в навигации — таблица маршрутов, а не поля объявления экрана. */
  const SAMPLE_ROUTE = { id: 'route-sample', path: '/', target: { kind: 'screen', id: SAMPLE_DECLARATION.id }, nav: { order: 0 } };

  async function bootSampleScreen(kernel: BrowserKernel): Promise<void> {
    kernel.ctx.screens.set(new Map([[SAMPLE_DECLARATION.id, SAMPLE_DECLARATION]]), undefined);
    kernel.ctx.routes.set([SAMPLE_ROUTE], undefined);
    await kernel.ctx.plugin({
      name: 'sample-screen',
      apply: (ctx) => ctx.slots.contribute(SCREEN, { component: Sample, key: SAMPLE_DECLARATION.id }),
    });
  }

  it('отрисовывается целиком: пункт меню из маршрута, экран по маршруту `/`, состояние связи', async () => {
    const restore = installWindow('/');
    try {
      const kernel = freshKernel();
      await kernel.ctx.plugin({ name: 'shell', apply: shellPlugin });
      await bootSampleScreen(kernel);
      const diagnostics = await kernel.settle();
      assert.deepEqual(diagnostics, []);

      const markup = renderToStaticMarkup(<KernelFrame kernel={kernel} diagnostics={diagnostics} />);
      assert.match(markup, /class="shell"/);
      // Название пункта меню — из заголовка цели: маршрут не объявил своё
      // `nav.title` (`ui-routes`, «Название пункта берётся из заголовка цели»).
      assert.match(markup, /Пример/);
      assert.match(markup, /Connecting…/);
      assert.match(markup, /id="sample"/);
    } finally {
      restore();
    }
  });

  it('несёт ориентиры и ссылку пропуска: меню названо, содержимое — `main`, куда ведёт «Skip to content»', async () => {
    const restore = installWindow('/');
    try {
      const kernel = freshKernel();
      await kernel.ctx.plugin({ name: 'shell', apply: shellPlugin });
      await bootSampleScreen(kernel);
      const diagnostics = await kernel.settle();

      const markup = renderToStaticMarkup(<KernelFrame kernel={kernel} diagnostics={diagnostics} />);
      // Ссылка пропуска — первый фокусируемый элемент страницы.
      const firstFocusable = /<(a|button)\b[^>]*>/.exec(markup)?.[0] ?? '';
      assert.match(firstFocusable, /class="skip-link" href="#main-content"/);
      assert.match(markup, /<main class="content" id="main-content" tabindex="-1">/);
      assert.match(markup, /<nav class="nav-scroll" aria-label="Main">/);
      assert.match(markup, /<header class="topbar">/);
      // Кнопка меню узкого окна названа и сообщает, открыто ли меню и чем она управляет.
      assert.match(markup, /aria-label="Menu" aria-expanded="false" aria-controls="app-sidebar"/);
      // Каждая кнопка каркаса названа: либо текстом, либо `aria-label`.
      for (const button of markup.match(/<button\b[^>]*>(?:(?!<\/button>).)*<\/button>/gs) ?? []) {
        const named = /aria-label="[^"]+"/.test(button) || button.replace(/<svg.*?<\/svg>/gs, '').replace(/<[^>]+>/g, '').trim() !== '';
        assert.ok(named, `кнопка без имени: ${button.slice(0, 120)}`);
      }
      // Состояние связи — область `status`, которая есть в разметке и тогда, когда сказать нечего.
      assert.match(markup, /<div role="status" aria-live="polite" class="connection-region"><\/div>/);
    } finally {
      restore();
    }
  });

  it('счётчик пункта меню — вклад слота `nav.badge` по идентификатору цели, а не знание каркаса об экране', async () => {
    const restore = installWindow('/');
    try {
      const { factory, sources } = fakeEventSources();
      const kernel = createBrowserKernel({ createEventSource: factory });
      bindRouterKernel(kernel.ctx);
      await kernel.ctx.plugin({ name: 'shell', apply: shellPlugin });
      await bootSampleScreen(kernel);
      const Badge: ComponentType<NavBadgeProps> = ({ overview }) => (
        <CountBadge count={waitingDecisions(overview).length} label="runs need your input" />
      );
      await kernel.ctx.plugin({
        name: 'sample-badge',
        apply: (ctx) => ctx.slots.contribute(NAV_BADGE, { component: Badge, key: SAMPLE_DECLARATION.id }),
      });
      const diagnostics = await kernel.settle();
      assert.deepEqual(diagnostics, []);

      // Без ждущих прогонов счётчика нет вовсе — ноль в меню не висит.
      let markup = renderToStaticMarkup(<KernelFrame kernel={kernel} diagnostics={diagnostics} />);
      assert.doesNotMatch(markup, /sc-count/);

      sources[0]!.emit('overview', {
        projects: [
          {
            key: 'a',
            runs: [
              {
                runId: 'r1', shortId: 'r1', pipeline: 'p', running: true, abandoned: false, swept: false, filesGone: false, unreadable: false,
                awaiting: [{ wait_id: 'w1', job: 'j', step: 's', outcomes: {}, since: '2026-10-31T10:00:00Z' }],
              },
            ],
          },
        ],
      });
      markup = renderToStaticMarkup(<KernelFrame kernel={kernel} diagnostics={diagnostics} />);
      // Число видно и в пункте меню, и на кнопке меню узкого окна; словами оно названо для программы чтения.
      assert.equal(markup.match(/class="sc-count sc-count--attention"/g)?.length, 2);
      assert.match(markup, /runs need your input/);
      assert.match(markup, /run needs your input/);
    } finally {
      restore();
    }
  });

  it('маршрут на экран, которого нет в действующем составе, показывает причину, а не пустое место', async () => {
    const restore = installWindow('/orphan');
    try {
      const kernel = freshKernel();
      await kernel.ctx.plugin({ name: 'shell', apply: shellPlugin });
      kernel.ctx.screens.set(new Map([[SAMPLE_DECLARATION.id, SAMPLE_DECLARATION]]), undefined);
      // Маршрут `/orphan` называет экран, которого состав не знает: диагностика
      // называет причину на месте цели (`ui-routes`, «Цели нет в составе»), а
      // не подменяет её каким-то другим экраном.
      kernel.ctx.routes.set(
        [
          SAMPLE_ROUTE,
          { id: 'route-orphan', path: '/orphan', target: { kind: 'screen', id: 'screen-orphan' }, nav: { order: 1 } },
        ],
        undefined,
      );
      await kernel.ctx.plugin({
        name: 'sample-screen',
        apply: (ctx) => ctx.slots.contribute(SCREEN, { component: Sample, key: SAMPLE_DECLARATION.id }),
      });
      const diagnostics = await kernel.settle();

      const markup = renderToStaticMarkup(<KernelFrame kernel={kernel} diagnostics={diagnostics} />);
      assert.doesNotMatch(markup, /id="sample"/);
      assert.match(markup, /screen-orphan/);
      assert.match(markup, /is not in the active composition/);
    } finally {
      restore();
    }
  });

  it('данные сервиса `live` доходят до экрана через props слота', async () => {
    const restore = installWindow('/');
    try {
      const { factory, sources } = fakeEventSources();
      const kernel = createBrowserKernel({ createEventSource: factory });
      bindRouterKernel(kernel.ctx);
      await kernel.ctx.plugin({ name: 'shell', apply: shellPlugin });

      let received: Overview | undefined;
      const Watching: ComponentType<ScreenProps> = ({ overview }) => {
        received = overview;
        return <span id="sample">sample</span>;
      };
      kernel.ctx.screens.set(new Map([[SAMPLE_DECLARATION.id, SAMPLE_DECLARATION]]), undefined);
      kernel.ctx.routes.set([SAMPLE_ROUTE], undefined);
      await kernel.ctx.plugin({
        name: 'sample-screen',
        apply: (ctx) => ctx.slots.contribute(SCREEN, { component: Watching, key: SAMPLE_DECLARATION.id }),
      });
      const diagnostics = await kernel.settle();

      // Событие демона приходит в сервис, а не в компонент: экран получает
      // обзор тем, что передал ему слот (требование `ui-kernel`, «Компонент
      // получает данные извне»).
      sources[0]!.emit('overview', { projects: [] });

      renderToStaticMarkup(<KernelFrame kernel={kernel} diagnostics={diagnostics} />);
      assert.deepEqual(received, { projects: [] });
    } finally {
      restore();
    }
  });
});

describe('shell: плашка перезагрузки после обновления демона', () => {
  it('появляется, только когда отпечаток страницы расходится с отпечатком демона', () => {
    const shown = renderToStaticMarkup(<ReloadBar page="aaaa" daemon="bbbb" />);
    assert.match(shown, /The dashboard was updated/);
    assert.match(shown, /Reload/);

    assert.equal(renderToStaticMarkup(<ReloadBar page="aaaa" daemon="aaaa" />), '');
    // Страница не от демона (дев-сервер Vite) и демон, ещё не приславший отпечаток, — сравнивать не с чем.
    assert.equal(renderToStaticMarkup(<ReloadBar page={undefined} daemon="bbbb" />), '');
    assert.equal(renderToStaticMarkup(<ReloadBar page="aaaa" daemon={undefined} />), '');
  });

  it('кнопка перезагружает страницу', () => {
    let reloaded = 0;
    const element = ReloadBar({ page: 'aaaa', daemon: 'bbbb', reload: () => reloaded++ }) as ReactElement<{
      readonly children: readonly unknown[];
    }>;
    const button = element.props.children.find(
      (child): child is ReactElement<{ onClick: () => void }> =>
        typeof child === 'object' && child !== null && 'props' in child && typeof (child as ReactElement<{ onClick?: unknown }>).props.onClick === 'function',
    );
    button?.props.onClick();
    assert.equal(reloaded, 1);
  });

  it('pageBuild читает отпечаток из meta страницы', () => {
    const globals = globalThis as Record<string, unknown>;
    const previous = globals['document'];
    globals['document'] = {
      querySelector: (selector: string) =>
        selector === 'meta[name="burnex-build"]' ? { getAttribute: (name: string) => (name === 'content' ? 'cafe' : null) } : null,
    };
    try {
      assert.equal(pageBuild(), 'cafe');
    } finally {
      globals['document'] = previous;
    }
    assert.equal(pageBuild(), undefined);
  });
});

describe('shell: полоса состояния связи', () => {
  const NOW = Date.parse('2026-10-31T12:00:00Z');

  it('пока связь есть, область пуста, но остаётся в разметке — иначе программа чтения не объявит появление текста', () => {
    for (const state of ['connecting', 'live'] as const) {
      const markup = renderToStaticMarkup(<ConnectionBanner live={{ state, retryAt: undefined, lastEventAt: undefined }} onRetry={() => {}} now={NOW} />);
      assert.equal(markup, '<div role="status" aria-live="polite" class="connection-region"></div>');
    }
  });

  it('обрыв: говорит, что данные могли устареть, когда следующая попытка, и даёт повторить сейчас', () => {
    const markup = renderToStaticMarkup(
      <ConnectionBanner live={{ state: 'reconnecting', retryAt: NOW + 3200, lastEventAt: NOW - 60_000 }} onRetry={() => {}} now={NOW} />,
    );
    assert.match(markup, /Connection lost\./);
    assert.match(markup, /may be out of date/);
    assert.match(markup, /Next try in 4s\./);
    assert.match(markup, /Retry now/);
    assert.doesNotMatch(markup, /connection-banner--offline/);
  });

  it('нет связи: называет демон и команду, которая его поднимает', () => {
    const markup = renderToStaticMarkup(
      <ConnectionBanner live={{ state: 'offline', retryAt: undefined, lastEventAt: undefined }} onRetry={() => {}} now={NOW} />,
    );
    assert.match(markup, /connection-banner--offline/);
    assert.match(markup, /<strong>Offline\.<\/strong>/);
    assert.match(markup, /<code>burnex up<\/code>/);
    assert.match(markup, /Nothing has loaded yet\./);
    assert.match(markup, /Trying now…/);
  });

  it('у каждого состояния связи своя подпись', () => {
    assert.deepEqual(LIVE_LABEL, { connecting: 'Connecting…', live: 'Live', reconnecting: 'Reconnecting…', offline: 'Offline' });
  });
});
