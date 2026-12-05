// Проверяет исходники сайта без сборки (node_modules не нужны):
//
// - каждая страница разделов pages.mjs есть на обоих языках, и каждая
//   рукописная страница каталога языка в разделы внесена (кроме index);
// - front-matter рукописной страницы — блок `---` с непустыми title и
//   description;
// - внутренняя ссылка /burnex/<язык>/<slug>/#якорь ведёт на существующую
//   страницу того же набора (рукописную или справочника), а якорь — на
//   заголовок этой страницы;
// - относительная ссылка страницы справочника docs/*.md на другую страницу
//   справочника (`config.md#якорь`, `#якорь`) ведёт на существующий заголовок.
//
// Якорь считается так же, как его строит сборка (github-slugger): текст
// заголовка без разметки, строчными, без пунктуации, пробел — дефис, повтор —
// с суффиксом -1, -2…

import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { base, locales, reference, sections } from '../pages.mjs';

const site = join(dirname(fileURLToPath(import.meta.url)), '..');
const root = join(site, '..');
const content = join(site, 'src/content/docs');
const problems = [];

function slugify(text, seen) {
	const plain = text
		.replace(/`([^`]*)`/g, '$1')
		.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
		.replace(/[*_]{1,2}([^*_]+)[*_]{1,2}/g, '$1')
		.trim()
		.toLowerCase()
		.replace(/[^\p{L}\p{N}\p{M}\p{Pc} -]/gu, '')
		.replace(/ /g, '-');
	const count = seen.get(plain) ?? 0;
	seen.set(plain, count + 1);
	return count === 0 ? plain : `${plain}-${count}`;
}

function anchorsOf(markdown) {
	const seen = new Map();
	const anchors = new Set();
	let fence = false;
	for (const line of markdown.split('\n')) {
		if (/^\s*(```|~~~)/.test(line)) fence = !fence;
		if (fence) continue;
		const heading = /^#{1,6}\s+(.+?)\s*#*\s*$/.exec(line);
		if (heading) anchors.add(slugify(heading[1], seen));
	}
	return anchors;
}

/** Текст без блоков кода: ссылки в коде — не ссылки. */
function prose(markdown) {
	return markdown.replace(/^\s*(```|~~~)[\s\S]*?^\s*\1/gm, '');
}

const handwritten = sections.flatMap((section) => section.items);
const pages = new Map(); // `<язык>/<slug>` → якоря
const sources = new Map(); // `<язык>/<slug>` → путь файла рукописной страницы

for (const lang of Object.keys(locales)) {
	for (const slug of ['index', ...handwritten]) {
		const file = ['.md', '.mdx'].map((ext) => join(content, lang, `${slug}${ext}`)).find(existsSync);
		if (!file) {
			problems.push(`${lang}/${slug}: страницы нет (раздел pages.mjs)`);
			continue;
		}
		const text = readFileSync(file, 'utf8');
		const front = /^---\n([\s\S]*?)\n---\n/.exec(text);
		if (!front) problems.push(`${relative(site, file)}: нет front-matter`);
		else if (slug !== 'index') {
			for (const key of ['title', 'description']) {
				if (!new RegExp(`^${key}:\\s*\\S`, 'm').test(front[1])) problems.push(`${relative(site, file)}: нет ${key} во front-matter`);
			}
		}
		pages.set(`${lang}/${slug}`, anchorsOf(text));
		sources.set(`${lang}/${slug}`, file);
	}
	for (const file of readdirSync(join(content, lang), { recursive: true })) {
		if (!/\.mdx?$/.test(file) || file.startsWith('reference')) continue;
		const slug = file.replace(/\.mdx?$/, '').split('\\').join('/');
		if (slug !== 'index' && !handwritten.includes(slug)) problems.push(`${lang}/${slug}: страница не внесена в разделы pages.mjs`);
	}
	for (const name of reference) {
		const doc = join(root, 'docs', `${name}.md`);
		if (!existsSync(doc)) problems.push(`docs/${name}.md: исходника справочника нет`);
		else pages.set(`${lang}/reference/${name}`, anchorsOf(readFileSync(doc, 'utf8')));
	}
}

for (const [page, file] of sources) {
	const text = prose(readFileSync(file, 'utf8'));
	for (const [, href] of text.matchAll(/(?:\]\(|href=["'])(\/[^)"'\s]+)/g)) {
		if (!href.startsWith(base)) {
			problems.push(`${relative(site, file)}: ссылка мимо базы ${base}: ${href}`);
			continue;
		}
		const [path, hash] = href.slice(base.length).split('#');
		const target = path.replace(/\/$/, '');
		if (/\.[a-z0-9]+$/i.test(target)) continue;
		const anchors = pages.get(target || `${page.split('/')[0]}/index`);
		if (!anchors) problems.push(`${relative(site, file)}: нет страницы ${href}`);
		else if (hash && !anchors.has(decodeURIComponent(hash))) problems.push(`${relative(site, file)}: нет якоря ${decodeURIComponent(href)}`);
	}
}

for (const name of reference) {
	const doc = join(root, 'docs', `${name}.md`);
	if (!existsSync(doc)) continue;
	const own = pages.get(`ru/reference/${name}`);
	for (const [, href] of prose(readFileSync(doc, 'utf8')).matchAll(/\]\(([^)\s]+)\)/g)) {
		const [path, hash] = href.split('#');
		if (hash === undefined || /^[a-z][a-z0-9+.-]*:/i.test(href)) continue;
		const other = /^(?:\.\/)?([\w-]+)\.md$/.exec(path)?.[1];
		const anchors = path === '' ? own : other && reference.includes(other) ? pages.get(`ru/reference/${other}`) : undefined;
		if (anchors && !anchors.has(decodeURIComponent(hash))) problems.push(`docs/${name}.md: нет якоря ${href}`);
	}
}

if (problems.length) {
	console.error(problems.join('\n'));
	console.error(`check-source: замечаний ${problems.length}`);
	process.exit(1);
}
console.log(`check-source: страниц ${sources.size}, справочник ${reference.length} × ${Object.keys(locales).length}, ссылки и якоря целы`);
