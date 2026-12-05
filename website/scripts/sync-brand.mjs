// Бренд сайта берётся из веб-UI burnex, а не копируется руками:
// - токены цветов из ui/src/styles.css (блок :root, обе схемы в одном
//   значении light-dark(светлая, тёмная)) → src/styles/tokens.css
//   с :root[data-theme='light'|'dark'], потому что Starlight переключает тему
//   атрибутом, а не медиазапросом; имена получают префикс --bx-;
// - маскот (SVG со слоями .bx-eyes и .bx-crack) и favicon → src/assets/brand/ и public/.
// Пропавший токен или файл останавливает сборку. Всё, что пишет скрипт, — в .gitignore.

import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const website = join(dirname(fileURLToPath(import.meta.url)), '..');
const ui = join(website, '../ui/src');

/** Токены, на которые опирается тема сайта (burnex.css, check-contrast.mjs). */
export const required = [
	'background', 'foreground', 'card', 'popover', 'primary', 'primary-foreground',
	'secondary', 'muted', 'muted-foreground', 'accent', 'accent-foreground', 'border',
	'sidebar', 'status-running', 'status-success', 'status-failed',
	'participant-0', 'participant-1', 'participant-2', 'participant-3',
];

/**
 * Токены светлой и тёмной темы из styles.css веб-UI. Обе схемы объявлены там
 * одной строкой на токен — `light-dark(светлая, тёмная)`; токен без
 * `light-dark()` одинаков в обеих темах.
 */
export function readTokens(css = readFileSync(join(ui, 'styles.css'), 'utf8')) {
	const root = block(css, /^:root\s*\{/m);
	if (!root) fail('в ui/src/styles.css нет блока :root');
	const themes = { light: new Map(), dark: new Map() };
	for (const [name, value] of vars(root)) {
		const pair = lightDark(value);
		themes.light.set(name, pair ? pair[0] : value);
		themes.dark.set(name, pair ? pair[1] : value);
	}
	if (![...vars(root).values()].some((value) => lightDark(value))) {
		fail('в блоке :root файла ui/src/styles.css нет ни одного токена light-dark(светлая, тёмная)');
	}
	for (const [theme, map] of Object.entries(themes)) {
		const missing = required.filter((name) => !map.has(name));
		if (missing.length) fail(`в теме ${theme} нет токенов: ${missing.map((n) => `--${n}`).join(', ')}`);
	}
	return themes;
}

/** Пара значений из `light-dark(a, b)`; запятая внутри вложенных скобок парой не считается. */
export function lightDark(value) {
	const m = /^light-dark\(([\s\S]*)\)$/.exec(value.trim());
	if (!m) return null;
	let depth = 0;
	for (let i = 0; i < m[1].length; i += 1) {
		const ch = m[1][i];
		if (ch === '(') depth += 1;
		else if (ch === ')') depth -= 1;
		else if (ch === ',' && depth === 0) return [m[1].slice(0, i).trim(), m[1].slice(i + 1).trim()];
	}
	return null;
}

function block(css, start) {
	const m = start.exec(css);
	if (!m) return null;
	const from = css.indexOf('{', m.index) + 1;
	const to = css.indexOf('}', from);
	return css.slice(from, to);
}

function vars(text) {
	const clean = text.replace(/\/\*[\s\S]*?\*\//g, '');
	return new Map([...clean.matchAll(/--([a-z0-9-]+)\s*:\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
}

function fail(message) {
	console.error(`sync-brand: ${message}`);
	process.exit(1);
}

if (import.meta.url === `file://${process.argv[1]}`) {
	const themes = readTokens();
	const css = Object.entries(themes)
		.map(([theme, map]) => {
			const lines = [...map].map(([name, value]) => `\t--bx-${name}: ${value};`).join('\n');
			return `:root[data-theme='${theme}'] {\n${lines}\n}`;
		})
		.join('\n\n');
	mkdirSync(join(website, 'src/styles'), { recursive: true });
	writeFileSync(join(website, 'src/styles/tokens.css'), `/* Сгенерировано scripts/sync-brand.mjs из ui/src/styles.css — не править. */\n${css}\n`);

	mkdirSync(join(website, 'src/assets/brand'), { recursive: true });
	mkdirSync(join(website, 'public'), { recursive: true });
	copyFileSync(join(ui, 'assets/burnex-mark.svg'), join(website, 'src/assets/brand/burnex-mark.svg'));
	copyFileSync(join(ui, 'assets/burnex-mark.svg'), join(website, 'public/favicon.svg'));
	copyFileSync(join(ui, 'assets/burnex-mark.png'), join(website, 'public/apple-touch-icon.png'));
	copyFileSync(join(ui, 'assets/burnex-favicon.png'), join(website, 'public/favicon.png'));
	console.log(`sync-brand: токенов ${themes.light.size}/${themes.dark.size}, маскот и favicon`);
}
