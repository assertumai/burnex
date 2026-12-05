#!/usr/bin/env node
// Поддельный Claude Code для прогона шаблона web-product без модели: читает
// тот же argv, что настоящий CLI (`--json-schema`), и промпт из stdin. В
// сессии схему держит движок: она приходит разделом промпта, а ответ ждётся
// блоком ```json в итоговом тексте — поддельный агент отвечает обоими путями.
// Отвечает потоком stream-json с выходом по схеме и, как настоящий агент,
// пишет файлы в рабочую директорию: крошечную статическую сборку, файлы
// языков, REPORT.md. Роль узнаёт по заголовку схемы (`title`), язык
// локализатора — по промпту. Нужен test/init-templates.test.ts и ручному
// прогону с подменённым backends.claude.command.
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';

const args = process.argv.slice(2);
const schemaAt = args.indexOf('--json-schema');
const prompt = readFileSync(0, 'utf8');
const textSchema = /## Формат итогового ответа[\s\S]*```json\n([\s\S]*?)\n```\s*$/.exec(prompt)?.[1];
const schema =
  schemaAt !== -1 ? JSON.parse(args[schemaAt + 1]) : textSchema === undefined ? undefined : JSON.parse(textSchema);
const out = /into the directory `([^`/]+)\/`/.exec(prompt)?.[1] ?? /product in `([^`/]+)\/`/.exec(prompt)?.[1] ?? 'product';

function write(path, content) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, content);
}

/** Наименьший экземпляр схемы: обязательные поля, первый вариант enum, minItems элементов. */
function sample(node) {
  if (node === undefined || node === null) return 'x';
  if (node.const !== undefined) return node.const;
  if (Array.isArray(node.enum)) return node.enum[0];
  const type = Array.isArray(node.type) ? (node.type.includes('null') ? 'null' : node.type[0]) : node.type;
  switch (type) {
    case 'object': {
      const value = {};
      for (const key of node.required ?? []) value[key] = sample(node.properties?.[key]);
      return value;
    }
    case 'array':
      return Array.from({ length: node.minItems ?? 0 }, () => sample(node.items));
    case 'integer':
    case 'number':
      return node.minimum ?? 1;
    case 'boolean':
      return true;
    case 'null':
      return null;
    default:
      return 'x';
  }
}

const STRINGS = { 'app.title': 'Cat Match', 'menu.play': 'Play', 'hud.score': 'Score: {score}' };
const TRANSLATIONS = {
  ru: { 'app.title': 'Кошачий ряд', 'menu.play': 'Играть', 'hud.score': 'Счёт: {score}' },
  de: { 'app.title': 'Katzenreihe', 'menu.play': 'Spielen', 'hud.score': 'Punkte: {score}' },
};

const INDEX = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Cat Match</title>
<link rel="stylesheet" href="style.css">
</head>
<body>
<h1 id="title"></h1>
<button id="play"></button>
<script type="module" src="main.js"></script>
</body>
</html>
`;
const MAIN = `const lang = new URLSearchParams(location.search).get('lang') ?? 'en';
const strings = await (await fetch('locales/' + lang + '.json')).json();
document.documentElement.lang = lang;
document.getElementById('title').textContent = strings['app.title'];
document.getElementById('play').textContent = strings['menu.play'];
`;

const title = schema?.title;
let structured = schema === undefined ? undefined : sample(schema);
switch (title) {
  case 'Product brief':
    structured = {
      title: 'Cat Match',
      slug: 'cat-match',
      kind: 'game',
      pitch: 'Match three cats in a row on a phone.',
      audience: 'Casual players on a phone.',
      core_loop: 'Swap two tiles, clear a row, score.',
      screens: [{ id: 'menu', purpose: 'Start' }, { id: 'board', purpose: 'Play' }],
      success_criteria: ['Level 1 is finished in two minutes', 'Works in portrait and landscape'],
      risks: [{ risk: 'Small tiles', mitigation: 'Big tap targets' }],
      out_of_scope: ['Accounts'],
    };
    break;
  case 'Content plan':
    structured = {
      content: {
        screens: [{ id: 'menu', purpose: 'Start', elements: ['menu.play'] }],
        items: [{ id: 'level-1', kind: 'level', title_key: 'app.title', data: { grid: 6, goal: 300 } }],
      },
      strings: STRINGS,
      notes: 'Six by six grid.',
    };
    break;
  case 'Implementation report':
    write(`${out}/index.html`, INDEX);
    write(`${out}/main.js`, MAIN);
    write(`${out}/style.css`, 'body { margin: 0; font: 16px system-ui; }\n');
    structured = { summary: 'Built.', entry: 'index.html', files: ['index.html', 'main.js', 'style.css'], i18n: '?lang=', limitations: [] };
    break;
  case 'Localization report': {
    const lang = /professional localizer for ([a-z0-9-]+)/.exec(prompt)?.[1] ?? 'xx';
    write(`${out}/locales/${lang}.json`, `${JSON.stringify(TRANSLATIONS[lang] ?? STRINGS, null, 2)}\n`);
    structured = { lang, keys: Object.keys(STRINGS).length, notes: [] };
    break;
  }
  case 'burnex discuss draft': {
    // Черновик автора обсуждения обязан нести хотя бы одну точку решения d1;
    // вариант предлагает сам автор — `by: author`.
    const option = { by: 'author', summary: 'One column' };
    structured = {
      ...structured,
      decisions: [{ id: 'd1', question: 'Layout?', options: [option], choice: 'One column', rationale: 'Phones first.' }],
    };
    break;
  }
  case 'Delivery report':
    write('REPORT.md', '# Cat Match\n\n## What was built\n\nA tiny game.\n');
    structured = { title: 'Cat Match', limitations: ['Fake agent'] };
    break;
  default:
    // Починка и доработка без схемы — правка, которую видно в дереве.
    if (schema === undefined && existsSync(`${out}/style.css`)) appendFileSync(`${out}/style.css`, '/* polished */\n');
}

console.log(JSON.stringify({ type: 'system', subtype: 'init', model: 'fake' }));
console.log(
  JSON.stringify({
    type: 'result',
    subtype: 'success',
    result: structured === undefined ? 'done' : `done\n\n\`\`\`json\n${JSON.stringify(structured, null, 2)}\n\`\`\``,
    ...(structured === undefined || schemaAt === -1 ? {} : { structured_output: structured }),
    total_cost_usd: 0.001,
    usage: { input_tokens: 100, output_tokens: 20 },
  }),
);
