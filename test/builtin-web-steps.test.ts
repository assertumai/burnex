import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { describe, it } from 'node:test';

import { findPackageRoot } from '../src/kernel/packageRoot.js';
import { tempDir } from './tmp.js';

/**
 * Встроенные шаги проверки веб-сборки (`src/builtin/steps/`): web-static-check,
 * i18n-parity и browser-check. Логика каждого — модуль рядом с `main.mjs`;
 * тесты зовут её напрямую, а браузер подменяют поддельным драйвером.
 */

const STEPS = join(findPackageRoot(fileURLToPath(new URL('.', import.meta.url))), 'src', 'builtin', 'steps');

interface Problem {
  readonly level: 'error' | 'warning';
  readonly check: string;
  readonly message: string;
  readonly file?: string;
  readonly viewport?: string;
  readonly lang?: string;
}

interface StaticSummary {
  readonly failures: number;
  readonly warnings: number;
  readonly files: number;
  readonly problems: readonly Problem[];
}

interface StaticModule {
  checkStaticSite(options: {
    dir: string;
    entry?: string;
    maxTotalKb?: number;
    requireLang?: boolean;
    allowExternal?: boolean;
  }): StaticSummary;
}

interface LocaleReport {
  readonly lang: string;
  readonly error?: string;
  readonly missing?: readonly string[];
  readonly extra?: readonly string[];
  readonly empty?: readonly string[];
  readonly placeholders?: readonly { key: string; base: string[]; locale: string[] }[];
}

interface ParityModule {
  checkParity(options: { dir: string; base?: string; langs?: string | readonly string[] }): {
    failures: number;
    warnings: number;
    keys: number;
    langs: readonly string[];
    locales: readonly LocaleReport[];
  };
  placeholders(text: string): string[];
}

interface FakeIssue {
  readonly kind: string;
  readonly message: string;
}

interface FakePage {
  goto(url: string, timeoutMs: number): Promise<{ status?: number }>;
  issues(): readonly FakeIssue[];
  overflow(): Promise<{ scrollWidth: number; innerWidth: number }>;
  screenshot(path: string): Promise<void>;
  act(action: Record<string, unknown>, timeoutMs?: number): Promise<unknown>;
  responsive(timeoutMs: number): Promise<boolean>;
  close(): Promise<void>;
}

interface Viewport {
  readonly name: string;
  readonly width: number;
  readonly height: number;
  readonly locale?: string;
}

interface BrowserSummary {
  readonly failures: number;
  readonly combinations: number;
  readonly skipped: boolean;
  readonly screenshots: readonly string[];
  readonly problems: readonly Problem[];
}

interface BrowserModule {
  DEFAULT_VIEWPORTS: readonly Viewport[];
  localizedUrl(url: string, lang: string, param?: string): string;
  runBrowserCheck(
    options: Record<string, unknown>,
    driver: { open(viewport: Viewport): Promise<FakePage>; close(): Promise<void> },
  ): Promise<BrowserSummary>;
  findPlaywright(dirs: readonly string[], browser: string): Promise<{ from: string } | undefined>;
}

async function load<T>(step: string, file: string): Promise<T> {
  return (await import(pathToFileURL(join(STEPS, step, file)).href)) as T;
}

function site(files: Readonly<Record<string, string>>): string {
  const dir = tempDir('web-site-');
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), content);
  }
  return dir;
}

const GOOD_HTML = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Cats</title>
<link rel="stylesheet" href="style.css">
<link rel="canonical" href="https://example.org/cats">
<link rel="manifest" href="app.webmanifest">
</head>
<body>
<img src="img/cat.svg" srcset="img/cat.svg 1x, img/cat.svg 2x" alt="">
<script type="module" src="main.js?v=2"></script>
</body>
</html>
`;

const GOOD_FILES = {
  'index.html': GOOD_HTML,
  'style.css': 'body { background: url("img/cat.svg"); }\n',
  'app.webmanifest': '{"name":"Cats","icons":[{"src":"img/cat.svg"}]}\n',
  'img/cat.svg': '<svg xmlns="http://www.w3.org/2000/svg"/>\n',
  'main.js': 'console.log("ok");\n',
  'locales/en.json': '{"a":"b"}\n',
};

/** Запустить `main.mjs` шага настоящим процессом по контракту файлов. */
function runStep(step: string, input: Record<string, unknown>, cwd: string): { code: number; output: Record<string, unknown>; stdout: string } {
  const io = tempDir('step-io-');
  const inputPath = join(io, 'input.json');
  const outputPath = join(io, 'output.json');
  writeFileSync(inputPath, JSON.stringify(input));
  let code = 0;
  let stdout = '';
  try {
    stdout = execFileSync(process.execPath, [join(STEPS, step, 'main.mjs')], {
      cwd,
      env: { ...process.env, BURNEX_INPUT: inputPath, BURNEX_OUTPUT: outputPath },
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  } catch (error) {
    const failed = error as { status?: number; stdout?: string; stderr?: string };
    code = failed.status ?? 1;
    stdout = `${failed.stdout ?? ''}${failed.stderr ?? ''}`;
  }
  const output = existsSync(outputPath) ? (JSON.parse(readFileSync(outputPath, 'utf8')) as Record<string, unknown>) : {};
  return { code, output, stdout };
}

describe('встроенный шаг web-static-check', () => {
  it('исправная сборка: ни одной ошибки, ссылки из HTML, CSS и манифеста найдены', async () => {
    const { checkStaticSite } = await load<StaticModule>('web-static-check', 'check.mjs');
    const summary = checkStaticSite({ dir: site(GOOD_FILES), allowExternal: false });
    assert.equal(summary.failures, 0, JSON.stringify(summary.problems));
    assert.equal(summary.files, 6);
  });

  it('называет пропавший ресурс, отсутствие viewport, адрес localhost и битый JSON', async () => {
    const { checkStaticSite } = await load<StaticModule>('web-static-check', 'check.mjs');
    const dir = site({
      'index.html': '<!doctype html><html><head><script src="app.js"></script></head><body><img src="missing.png"></body></html>',
      'app.js': 'fetch("http://localhost:5173/api"); location.href = "file:///Users/me/game/index.html";\n',
      'data.json': '{ broken',
    });
    const summary = checkStaticSite({ dir });
    const checks = summary.problems.filter((problem) => problem.level === 'error').map((problem) => problem.check).sort();
    assert.deepEqual(checks, ['asset', 'json', 'local-url', 'viewport']);
    assert.ok(summary.problems.some((problem) => problem.check === 'lang' && problem.level === 'warning'));
  });

  it('бюджет размера, обязательный lang и запрет внешних ресурсов — ошибки по параметрам', async () => {
    const { checkStaticSite } = await load<StaticModule>('web-static-check', 'check.mjs');
    const dir = site({
      'index.html':
        '<!doctype html><html><head><meta name="viewport" content="width=device-width"><title>x</title>' +
        '<script src="https://cdn.example.org/lib.js"></script></head></html>',
      'big.bin': 'x'.repeat(4096),
    });
    const summary = checkStaticSite({ dir, maxTotalKb: 2, requireLang: true, allowExternal: false });
    const checks = summary.problems.filter((problem) => problem.level === 'error').map((problem) => problem.check).sort();
    assert.deepEqual(checks, ['external', 'lang', 'size']);
    assert.equal(checkStaticSite({ dir, maxTotalKb: 100 }).failures, 0, 'внешний ресурс по умолчанию разрешён');
  });

  it('нет каталога или входной страницы — ошибка entry, а не исключение', async () => {
    const { checkStaticSite } = await load<StaticModule>('web-static-check', 'check.mjs');
    assert.equal(checkStaticSite({ dir: join(tempDir('web-none-'), 'absent') }).problems[0]?.check, 'entry');
    assert.equal(checkStaticSite({ dir: site({ 'other.html': '' }) }).problems.at(-1)?.check, 'entry');
  });

  it('одиночный % в пути ссылки — путь как есть, а не исключение без сводки', async () => {
    const { checkStaticSite } = await load<StaticModule>('web-static-check', 'check.mjs');
    const page = (src: string): string =>
      `<!doctype html><html lang="en"><head><meta name="viewport" content="width=device-width"><title>x</title></head><body><img src="${src}"></body></html>`;
    assert.equal(checkStaticSite({ dir: site({ 'index.html': page('100%.png'), '100%.png': 'x' }) }).failures, 0);
    const missing = checkStaticSite({ dir: site({ 'index.html': page('50%.png') }) });
    assert.deepEqual(
      missing.problems.filter((problem) => problem.level === 'error').map((problem) => problem.check),
      ['asset'],
    );
  });

  it('main.mjs: сводка в output.json и файл report; код возврата по fail_on_findings', () => {
    const work = site({ 'product/index.html': '<html></html>' });
    const strict = runStep('web-static-check', { dir: 'product', report: '.qa/static.json' }, work);
    assert.equal(strict.code, 1);
    assert.equal(strict.output.dir, 'product');
    assert.ok((strict.output.failures as number) > 0);
    assert.deepEqual(JSON.parse(readFileSync(join(work, '.qa/static.json'), 'utf8')), strict.output);
    assert.match(strict.stdout, /viewport/);

    const lenient = runStep('web-static-check', { dir: 'product', fail_on_findings: false }, work);
    assert.equal(lenient.code, 0);
  });
});

describe('встроенный шаг i18n-parity', () => {
  it('недостающие, лишние, пустые ключи и расхождение подстановок по каждому языку', async () => {
    const { checkParity } = await load<ParityModule>('i18n-parity', 'parity.mjs');
    const dir = site({
      'en.json': JSON.stringify({ menu: { play: 'Play', score: 'Score: {score}' }, bye: 'Bye {name}' }),
      'ru.json': JSON.stringify({ menu: { play: 'Играть', score: 'Счёт: {points}' }, extra: 'x' }),
      'es.json': JSON.stringify({ menu: { play: '', score: 'Puntos: {score}' }, bye: 'Adiós {name}' }),
    });
    const report = checkParity({ dir, base: 'en', langs: 'en,ru,es,de' });
    const by = (lang: string): LocaleReport => report.locales.find((locale) => locale.lang === lang) as LocaleReport;

    assert.equal(report.keys, 3);
    assert.deepEqual(by('en').missing, []);
    assert.deepEqual(by('ru').missing, ['bye']);
    assert.deepEqual(by('ru').extra, ['extra']);
    assert.deepEqual(by('ru').placeholders?.map((item) => item.key), ['menu.score']);
    assert.deepEqual(by('es').empty, ['menu.play']);
    assert.match(by('de').error ?? '', /нет файла de\.json/);
    // ru: нет ключа + подстановки; es: пустая строка; de: нет файла.
    assert.equal(report.failures, 4);
    assert.equal(report.warnings, 1);
  });

  it('без langs сверяет все найденные файлы; нет базового файла — одна ошибка с причиной', async () => {
    const { checkParity, placeholders } = await load<ParityModule>('i18n-parity', 'parity.mjs');
    const dir = site({ 'en.json': '{"a":"A"}', 'fr.json': '{"a":"A fr"}' });
    assert.deepEqual(checkParity({ dir }).langs, ['en', 'fr']);
    assert.equal(checkParity({ dir }).failures, 0);
    const missingBase = checkParity({ dir, base: 'ru' });
    assert.equal(missingBase.failures, 1);
    assert.match(missingBase.locales[0]?.error ?? '', /ru\.json/);
    assert.deepEqual(placeholders('Hi {name}, {{count}} items, {name}'), ['count', 'name']);
  });

  it('main.mjs: неразбираемый файл языка — отказ шага по умолчанию', () => {
    const work = site({ 'locales/en.json': '{"a":"A"}', 'locales/ru.json': '{ nope' });
    const result = runStep('i18n-parity', { dir: 'locales', base: 'en' }, work);
    assert.equal(result.code, 1);
    assert.equal(result.output.failures, 1);
  });
});

/** Поддельный драйвер: записывает действия, отдаёт заданные проблемы по экрану. */
function fakeDriver(options: {
  issues?: (viewport: Viewport) => FakeIssue[];
  overflowAt?: number;
  /** Мобильный браузер отдаляет страницу под широкое содержимое: `innerWidth` равен ширине содержимого. */
  zoomsOut?: boolean;
  failAction?: string;
  failOpen?: string;
}) {
  const log: string[] = [];
  let closed = false;
  return {
    log,
    closed: () => closed,
    driver: {
      async open(viewport: Viewport): Promise<FakePage> {
        if (viewport.name === options.failOpen) throw new Error('net::ERR_CONNECTION_REFUSED');
        log.push(`open ${viewport.name} ${viewport.locale ?? '-'}`);
        return {
          async goto(url: string) {
            log.push(`goto ${url}`);
            return { status: 200 };
          },
          issues: () => options.issues?.(viewport) ?? [],
          async overflow() {
            const scrollWidth = viewport.width > (options.overflowAt ?? Infinity) ? viewport.width + 40 : viewport.width;
            return { scrollWidth, innerWidth: options.zoomsOut === true ? scrollWidth : viewport.width };
          },
          async screenshot(path: string) {
            writeFileSync(path, 'png');
          },
          async act(action: Record<string, unknown>) {
            log.push(`act ${JSON.stringify(action)}`);
            if (options.failAction !== undefined && JSON.stringify(action).includes(options.failAction)) {
              throw new Error('locator not found');
            }
          },
          async responsive() {
            return true;
          },
          async close() {
            log.push('close page');
          },
        };
      },
      async close() {
        closed = true;
      },
    },
  };
}

describe('встроенный шаг browser-check', () => {
  it('все сочетания экранов и языков: снимок на каждое, язык параметром запроса и языком браузера', async () => {
    const { runBrowserCheck, DEFAULT_VIEWPORTS } = await load<BrowserModule>('browser-check', 'check.mjs');
    const work = tempDir('browser-');
    const fake = fakeDriver({});
    const summary = await runBrowserCheck(
      { url: 'http://127.0.0.1:4000/', locales: 'en,ru', shotsDir: join(work, 'shots'), cwd: work, settleMs: 0 },
      fake.driver,
    );
    assert.equal(summary.combinations, DEFAULT_VIEWPORTS.length * 2);
    assert.equal(summary.failures, 0, JSON.stringify(summary.problems));
    assert.equal(summary.skipped, false);
    assert.ok(summary.screenshots.includes('shots/phone-ru.png'));
    assert.ok(summary.screenshots.every((shot) => existsSync(join(work, shot))));
    assert.ok(fake.log.includes('goto http://127.0.0.1:4000/?lang=ru'));
    assert.ok(fake.log.includes('open phone-landscape ru'));
    assert.equal(fake.closed(), true);
  });

  it('прокрутка найдена и там, где мобильный браузер отдалил страницу под широкое содержимое', async () => {
    const { runBrowserCheck } = await load<BrowserModule>('browser-check', 'check.mjs');
    const work = tempDir('browser-');
    const fake = fakeDriver({ overflowAt: 800, zoomsOut: true });
    const summary = await runBrowserCheck(
      {
        url: 'http://127.0.0.1:4000/',
        viewports: [{ name: 'tablet', width: 820, height: 1180, mobile: true }],
        shotsDir: join(work, 'shots'),
        cwd: work,
      },
      fake.driver,
    );
    assert.deepEqual(
      summary.problems.map((problem) => `${problem.check} ${problem.viewport}`),
      ['overflow tablet'],
    );
    assert.match(summary.problems[0]?.message ?? '', /ширина содержимого 860 при экране 820/);
  });

  it('ошибки консоли, исключения, горизонтальная прокрутка — находки с экраном и языком; ignore снимает шум', async () => {
    const { runBrowserCheck } = await load<BrowserModule>('browser-check', 'check.mjs');
    const work = tempDir('browser-');
    const fake = fakeDriver({
      overflowAt: 800,
      issues: (viewport) =>
        viewport.name === 'phone'
          ? [
              { kind: 'exception', message: 'TypeError: board is undefined' },
              { kind: 'console', message: 'favicon.ico 404 noise' },
            ]
          : [],
    });
    const summary = await runBrowserCheck(
      {
        url: 'http://127.0.0.1:4000/',
        viewports: [
          { name: 'phone', width: 390, height: 844 },
          { name: 'desktop', width: 1280, height: 800 },
        ],
        ignore: ['favicon'],
        shotsDir: join(work, 'shots'),
        cwd: work,
        settleMs: 0,
      },
      fake.driver,
    );
    assert.deepEqual(
      summary.problems.map((problem) => [problem.check, problem.viewport]),
      [
        ['exception', 'phone'],
        ['overflow', 'desktop'],
      ],
    );
    assert.equal(summary.failures, 2);
  });

  it('сценарий нажатий: упавший шаг называется, снимок после сценария делается; отказ загрузки — находка load', async () => {
    const { runBrowserCheck } = await load<BrowserModule>('browser-check', 'check.mjs');
    const work = tempDir('browser-');
    const fake = fakeDriver({ failAction: '#start', failOpen: 'tablet' });
    const summary = await runBrowserCheck(
      {
        url: 'http://127.0.0.1:4000/',
        viewports: [
          { name: 'phone', width: 390, height: 844 },
          { name: 'tablet', width: 820, height: 1180 },
        ],
        smoke: [{ tap: [10, 10] }, { tap: '#start' }, { press: 'Space' }],
        shotsDir: join(work, 'shots'),
        cwd: work,
        settleMs: 0,
      },
      fake.driver,
    );
    const smoke = summary.problems.find((problem) => problem.check === 'smoke');
    assert.match(smoke?.message ?? '', /шаг сценария 2 .*#start.*locator not found/);
    assert.ok(!fake.log.some((line) => line.includes('Space')), 'после упавшего шага сценарий не продолжается');
    assert.ok(summary.screenshots.includes('shots/phone-after.png'));
    assert.equal(summary.problems.find((problem) => problem.viewport === 'tablet')?.check, 'load');
  });

  it('localizedUrl сохраняет прочие параметры; пустой параметр — язык только браузером', async () => {
    const { localizedUrl } = await load<BrowserModule>('browser-check', 'check.mjs');
    assert.equal(localizedUrl('http://h/x?a=1', 'ru', 'lang'), 'http://h/x?a=1&lang=ru');
    assert.equal(localizedUrl('http://h/x', 'ru', ''), 'http://h/x');
    assert.equal(localizedUrl('http://h/x', '', 'lang'), 'http://h/x');
  });

  it('main.mjs: Playwright не найден — отказ с командой установки в проект; skip: true — явный пропуск в выходе', () => {
    const work = tempDir('browser-noplaywright-');
    const missing = runStep('browser-check', { url: 'http://127.0.0.1:1/', playwright_from: work }, work);
    assert.equal(missing.code, 2);
    assert.match(missing.stdout, /Playwright не найден/);
    assert.match(missing.stdout, /npm i -D playwright && npx playwright install chromium/);
    assert.match(missing.stdout, /skip: true/);
    assert.deepEqual(missing.output, {}, 'без браузера выхода нет — шаг не притворяется прошедшим');

    const skipped = runStep('browser-check', { url: 'http://127.0.0.1:1/', skip: true, report: 'qa/browser.json' }, work);
    assert.equal(skipped.code, 0);
    assert.equal(skipped.output.skipped, true);
    assert.equal(skipped.output.failures, 0);
    assert.equal(JSON.parse(readFileSync(join(work, 'qa/browser.json'), 'utf8')).skipped, true);
  });

  it('findPlaywright находит пакет в node_modules каталога проекта', async () => {
    const { findPlaywright } = await load<BrowserModule>('browser-check', 'check.mjs');
    const project = site({
      'node_modules/playwright/package.json': '{"name":"playwright","main":"index.js"}',
      'node_modules/playwright/index.js': 'exports.chromium = { launch() {} };\n',
    });
    const found = await findPlaywright([tempDir('empty-'), project], 'chromium');
    assert.match(found?.from ?? '', /node_modules[/\\]playwright[/\\]index\.js$/);
    assert.equal(await findPlaywright([tempDir('empty-')], 'chromium'), undefined);
  });
});
