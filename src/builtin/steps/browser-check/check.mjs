// Проверка страницы в настоящем браузере по сочетаниям «экран × язык»:
// ошибки консоли, исключения, упавшие запросы, горизонтальная прокрутка,
// снимок экрана, необязательный сценарий нажатий и проверка, что страница
// после него ещё отвечает.
//
// Браузер приходит драйвером (`runBrowserCheck(options, driver)`): логика
// проверки не знает Playwright и тестируется поддельным драйвером, а
// `playwrightDriver` — тонкая обёртка над библиотекой, найденной в проекте.
// Сам burnex Playwright не везёт и не ставит.

import { execFileSync } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { pathToFileURL } from 'node:url';

/** Экраны по умолчанию: телефон вертикально и горизонтально, планшет, десктоп. */
export const DEFAULT_VIEWPORTS = [
  { name: 'phone', width: 390, height: 844, mobile: true, touch: true },
  { name: 'phone-landscape', width: 844, height: 390, mobile: true, touch: true },
  { name: 'tablet', width: 820, height: 1180, mobile: true, touch: true },
  { name: 'desktop', width: 1280, height: 800, mobile: false, touch: false },
];

export class BrowserCheckError extends Error {}

/** Список из массива или строки через запятую; пустое — пустой список. */
export function parseList(value) {
  if (value === undefined || value === null) return [];
  const list = Array.isArray(value) ? value : String(value).split(',');
  return list.map((item) => String(item).trim()).filter((item) => item !== '');
}

/** Адрес страницы на языке: параметр запроса `?<param>=<lang>`, если param не пуст. */
export function localizedUrl(url, lang, param) {
  if (lang === '' || param === '' || param === undefined) return url;
  const parsed = new URL(url);
  parsed.searchParams.set(param, lang);
  return parsed.toString();
}

function slug(text) {
  return text.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'page';
}

function describeAction(action) {
  return JSON.stringify(action);
}

/**
 * Пройти все сочетания экранов и языков. `driver.open(viewport)` даёт
 * страницу с методами `goto`, `issues`, `overflow`, `screenshot`, `act`,
 * `responsive`, `close`; `driver.close()` закрывает браузер.
 */
export async function runBrowserCheck(options, driver) {
  const viewports = options.viewports ?? DEFAULT_VIEWPORTS;
  const langs = parseList(options.locales);
  const locales = langs.length === 0 ? [''] : langs;
  const smoke = options.smoke ?? [];
  const ignore = (options.ignore ?? []).map((pattern) => new RegExp(pattern));
  const timeoutMs = options.timeoutMs ?? 15000;
  const settleMs = options.settleMs ?? 500;
  const shotsDir = resolve(options.shotsDir ?? '.burnex-qa/shots');
  const cwd = options.cwd ?? process.cwd();
  mkdirSync(shotsDir, { recursive: true });

  const problems = [];
  const results = [];
  try {
    for (const viewport of viewports) {
      for (const lang of locales) {
        const where = { viewport: viewport.name, ...(lang === '' ? {} : { lang }) };
        const fail = (check, message) => problems.push({ level: 'error', check, message, ...where });
        const url = localizedUrl(options.url, lang, options.localeParam ?? 'lang');
        const base = `${slug(viewport.name)}${lang === '' ? '' : `-${slug(lang)}`}`;
        const result = { ...where, url, screenshots: [], issues: [], smoke: [] };
        results.push(result);

        let page;
        try {
          page = await driver.open({ ...viewport, ...(lang === '' ? {} : { locale: lang }) });
          const response = await page.goto(url, timeoutMs);
          result.status = response?.status;
          if (response?.status !== undefined && response.status >= 400) fail('http', `страница ответила ${response.status}`);
          await page.act({ wait: settleMs });

          const shot = join(shotsDir, `${base}.png`);
          await page.screenshot(shot);
          result.screenshots.push(relative(cwd, shot).split(sep).join('/'));

          // Мерило — ширина объявленного экрана, а не `innerWidth`: мобильный
          // браузер отдаляет страницу под широкое содержимое, и `innerWidth`
          // растёт вместе с ним, пряча прокрутку на планшете и в альбомной.
          const overflow = await page.overflow();
          result.overflow = overflow.scrollWidth > viewport.width + 1;
          if (result.overflow) {
            fail('overflow', `горизонтальная прокрутка: ширина содержимого ${overflow.scrollWidth} при экране ${viewport.width}`);
          }

          for (const [index, action] of smoke.entries()) {
            try {
              await page.act(action, timeoutMs);
              result.smoke.push({ action, ok: true });
            } catch (error) {
              const message = error instanceof Error ? error.message.split('\n')[0] : String(error);
              result.smoke.push({ action, ok: false, error: message });
              fail('smoke', `шаг сценария ${index + 1} ${describeAction(action)}: ${message}`);
              break;
            }
          }
          if (smoke.length > 0) {
            const after = join(shotsDir, `${base}-after.png`);
            await page.screenshot(after);
            result.screenshots.push(relative(cwd, after).split(sep).join('/'));
          }

          result.responsive = await page.responsive(5000);
          if (!result.responsive) fail('unresponsive', 'страница не отвечает: кадр не отрисован за 5 с');
        } catch (error) {
          fail('load', error instanceof Error ? error.message.split('\n')[0] : String(error));
        } finally {
          if (page !== undefined) {
            for (const issue of page.issues()) {
              if (ignore.some((pattern) => pattern.test(issue.message))) continue;
              result.issues.push(issue);
              fail(issue.kind, issue.message);
            }
            await page.close().catch(() => {});
          }
        }
      }
    }
  } finally {
    await driver.close().catch(() => {});
  }

  return {
    url: options.url,
    browser: options.browser ?? 'chromium',
    skipped: false,
    combinations: results.length,
    failures: problems.filter((problem) => problem.level === 'error').length,
    warnings: problems.filter((problem) => problem.level === 'warning').length,
    screenshots: results.flatMap((result) => result.screenshots),
    results,
    problems,
  };
}

/**
 * Корень проекта, которому принадлежит рабочее дерево прогона: у git worktree
 * общий каталог `.git` лежит в исходном checkout, где и стоит `node_modules`.
 */
export function gitProjectRoot(cwd) {
  try {
    const common = execFileSync('git', ['rev-parse', '--path-format=absolute', '--git-common-dir'], {
      cwd,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    }).trim();
    return common.endsWith(`${sep}.git`) || common.endsWith('/.git') ? dirname(common) : undefined;
  } catch {
    return undefined;
  }
}

/** Найти Playwright проекта: первый каталог, из которого разрешается пакет. */
export async function findPlaywright(dirs, browser) {
  for (const dir of dirs) {
    const require = createRequire(join(dir, 'noop.js'));
    for (const name of ['playwright', '@playwright/test', 'playwright-core']) {
      let path;
      try {
        path = require.resolve(name);
      } catch {
        continue;
      }
      const loaded = await import(pathToFileURL(path).href);
      const library = loaded[browser] === undefined ? loaded.default : loaded;
      if (library?.[browser] !== undefined) return { browserType: library[browser], from: path };
    }
  }
  return undefined;
}

/** Драйвер поверх найденного Playwright. */
export async function playwrightDriver(browserType, browserName) {
  let browser;
  try {
    browser = await browserType.launch({ headless: true });
  } catch (error) {
    const first = error instanceof Error ? error.message.split('\n')[0] : String(error);
    throw new BrowserCheckError(
      `Playwright найден, но браузер ${browserName} не запускается: ${first}\n` +
        `Поставьте браузер в проекте: npx playwright install ${browserName}`,
    );
  }
  return {
    async open(viewport) {
      const context = await browser.newContext({
        viewport: { width: viewport.width, height: viewport.height },
        hasTouch: viewport.touch === true,
        // Firefox режима мобильного устройства не знает — флаг для него опускается.
        ...(browserName === 'firefox' ? {} : { isMobile: viewport.mobile === true }),
        deviceScaleFactor: viewport.scale ?? (viewport.mobile === true ? 2 : 1),
        ...(viewport.locale === undefined ? {} : { locale: viewport.locale }),
      });
      const page = await context.newPage();
      const issues = [];
      page.on('console', (message) => {
        if (message.type() === 'error') issues.push({ kind: 'console', message: message.text() });
      });
      page.on('pageerror', (error) => issues.push({ kind: 'exception', message: error.message }));
      page.on('requestfailed', (request) =>
        issues.push({ kind: 'request', message: `${request.url()} — ${request.failure()?.errorText ?? 'отказ'}` }),
      );
      page.on('response', (response) => {
        if (response.status() >= 400) issues.push({ kind: 'http', message: `${response.status()} ${response.url()}` });
      });
      const touch = viewport.touch === true;
      return {
        async goto(url, timeoutMs) {
          const response = await page.goto(url, { waitUntil: 'load', timeout: timeoutMs });
          return { status: response?.status() };
        },
        issues: () => issues,
        overflow: () =>
          page.evaluate(() => ({ scrollWidth: document.documentElement.scrollWidth, innerWidth: window.innerWidth })),
        async screenshot(path) {
          await page.screenshot({ path });
        },
        async act(action, timeoutMs) {
          if (action.wait !== undefined) return page.waitForTimeout(Number(action.wait));
          if (action.press !== undefined) return page.keyboard.press(String(action.press));
          if (action.visible !== undefined) {
            return page.locator(String(action.visible)).first().waitFor({ state: 'visible', timeout: timeoutMs });
          }
          const target = action.tap ?? action.click;
          if (target === undefined) throw new BrowserCheckError(`неизвестное действие: ${JSON.stringify(action)}`);
          const viaTouch = action.tap !== undefined && touch;
          if (Array.isArray(target)) {
            const [x, y] = target.map(Number);
            return viaTouch ? page.touchscreen.tap(x, y) : page.mouse.click(x, y);
          }
          const locator = page.locator(String(target)).first();
          return viaTouch ? locator.tap({ timeout: timeoutMs }) : locator.click({ timeout: timeoutMs });
        },
        async responsive(timeoutMs) {
          let timer;
          const frame = page.evaluate(() => new Promise((done) => requestAnimationFrame(() => done(true))));
          const limit = new Promise((done) => {
            timer = setTimeout(() => done(false), timeoutMs);
          });
          try {
            return await Promise.race([frame, limit]);
          } catch {
            return false;
          } finally {
            clearTimeout(timer);
          }
        },
        close: () => context.close(),
      };
    },
    close: () => browser.close(),
  };
}
