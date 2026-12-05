// Поддельный пакет playwright для прогона шаблона web-product без браузера:
// кладётся в node_modules проекта теста. Страницу он честно запрашивает у
// сервиса превью (fetch), снимок пишет крошечным PNG, а вычисления в
// странице отвечает так, будто вёрстка в порядке. Проверяется путь шага
// browser-check: поиск Playwright проекта, сочетания, снимки, сводка.
import { writeFileSync } from 'node:fs';

const PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64',
);

function page(viewport) {
  const noop = async () => {};
  const locator = { first: () => locator, tap: noop, click: noop, waitFor: noop };
  return {
    on: () => {},
    async goto(url) {
      const response = await fetch(url);
      return { status: () => response.status };
    },
    async evaluate(fn) {
      return String(fn).includes('scrollWidth') ? { scrollWidth: viewport.width, innerWidth: viewport.width } : true;
    },
    async screenshot({ path }) {
      writeFileSync(path, PNG);
    },
    waitForTimeout: noop,
    keyboard: { press: noop },
    mouse: { click: noop },
    touchscreen: { tap: noop },
    locator: () => locator,
  };
}

export const chromium = {
  async launch() {
    return {
      async newContext(options) {
        return { newPage: async () => page(options.viewport), close: async () => {} };
      },
      close: async () => {},
    };
  },
};
