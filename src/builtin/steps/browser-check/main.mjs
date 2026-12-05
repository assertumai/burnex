// Встроенный переиспользуемый шаг browser-check: голый контракт файлов
// (`BURNEX_INPUT`/`BURNEX_OUTPUT`) — см. src/builtin/steps/README.md.
//
// Playwright берётся из проекта, а не из burnex: из `playwright_from`, из
// рабочей директории шага и из checkout, которому принадлежит рабочее дерево
// прогона. Нет его — шаг отказывает понятным сообщением; пропуск возможен
// только явно (`skip: true`) и виден в выходе полем `skipped`.

import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';

import {
  BrowserCheckError,
  DEFAULT_VIEWPORTS,
  findPlaywright,
  gitProjectRoot,
  parseList,
  playwrightDriver,
  runBrowserCheck,
} from './check.mjs';

const input = JSON.parse(readFileSync(process.env.BURNEX_INPUT, 'utf8'));
const browser = input.browser ?? 'chromium';

function finish(output) {
  writeFileSync(process.env.BURNEX_OUTPUT, JSON.stringify(output));
  if (typeof input.report === 'string' && input.report !== '') {
    mkdirSync(dirname(resolve(input.report)), { recursive: true });
    writeFileSync(resolve(input.report), `${JSON.stringify(output, null, 2)}\n`);
  }
}

async function main() {
  if (input.skip === true) {
    finish({ url: input.url, browser, skipped: true, combinations: 0, failures: 0, warnings: 0, screenshots: [], results: [], problems: [] });
    console.log('browser-check: пропущен явно (skip: true) — браузерной проверки не было');
    return;
  }

  const dirs = [
    ...(typeof input.playwright_from === 'string' ? [resolve(input.playwright_from)] : []),
    process.cwd(),
    ...[gitProjectRoot(process.cwd())].filter((dir) => dir !== undefined),
  ];
  const found = await findPlaywright(dirs, browser);
  if (found === undefined) {
    throw new BrowserCheckError(
      `Playwright не найден ни в одном из каталогов: ${[...new Set(dirs)].join(', ')}\n` +
        'burnex не везёт браузер сам — добавьте Playwright в проект:\n' +
        `  npm i -D playwright && npx playwright install ${browser}\n` +
        'либо назовите каталог с ним параметром playwright_from, либо отключите проверку явно: with: { skip: true }',
    );
  }
  console.log(`browser-check: Playwright из ${found.from}`);

  const driver = await playwrightDriver(found.browserType, browser);
  const output = await runBrowserCheck(
    {
      url: input.url,
      browser,
      viewports: input.viewports ?? DEFAULT_VIEWPORTS,
      locales: parseList(input.locales),
      localeParam: input.locale_param,
      smoke: input.smoke,
      ignore: input.ignore,
      timeoutMs: input.timeout_ms,
      settleMs: input.settle_ms,
      shotsDir: input.shots_dir,
    },
    driver,
  );
  finish(output);

  for (const problem of output.problems) {
    console.log(`ошибка [${problem.check}] ${problem.viewport}${problem.lang === undefined ? '' : `/${problem.lang}`}: ${problem.message}`);
  }
  console.log(`browser-check: ${output.url} — сочетаний ${output.combinations}, ошибок ${output.failures}, снимков ${output.screenshots.length}`);
  if (output.failures > 0 && input.fail_on_findings !== false) process.exitCode = 1;
}

main().catch((error) => {
  console.error(error instanceof BrowserCheckError ? error.message : error instanceof Error ? error.stack : String(error));
  process.exitCode = 2;
});
