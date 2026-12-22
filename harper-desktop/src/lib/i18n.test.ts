import { get } from 'svelte/store';
import { expect, test } from 'vitest';
import { t, uiLanguage } from './i18n';
import { DIALECT_OPTIONS, FOOTER_NAV_ITEMS, MAIN_NAV_ITEMS } from './settings/settings-data';
import { zh } from './zh';

const sources = Object.values(
	import.meta.glob<string>('./settings/**/*.svelte', {
		query: '?raw',
		import: 'default',
		eager: true,
	}),
);
const literals = sources.flatMap((source) =>
	[...source.matchAll(/\$t\(\s*(?:'([^']*)'|"([^"]*)")/g)].map((match) =>
		(match[1] ?? match[2]).replaceAll('\\n', '\n'),
	),
);
const slides = sources.flatMap((source) =>
	[...source.matchAll(/^\t\t(?:title|lede): '(.*)',$/gm)].map((match) =>
		match[1].replaceAll('\\n', '\n'),
	),
);

test('every text of the settings window has a Chinese translation', () => {
	const labels = [...DIALECT_OPTIONS, ...MAIN_NAV_ITEMS, ...FOOTER_NAV_ITEMS].map(
		(item) => item.label,
	);
	expect(literals.length).toBeGreaterThan(100);
	expect(slides.length).toBe(10);
	const missing = [...literals, ...slides, ...labels].filter((text) => !Object.hasOwn(zh, text));
	expect(missing).toEqual([]);
});

test('translations keep the placeholders of the English text', () => {
	const names = (text: string) => (text.match(/\{\w+\}/g) ?? []).sort();
	for (const [english, chinese] of Object.entries(zh)) {
		expect(names(chinese), english).toEqual(names(english));
	}
});

test('switching the language changes the text and unknown text stays as it is', () => {
	expect(get(t)('Remove {name}', { name: '$& {name}' })).toBe('Remove $& {name}');
	uiLanguage.set('zh');
	expect(get(t)('Remove {name}', { name: 'Mail' })).toBe('移除 Mail');
	expect(get(t)('Some new text')).toBe('Some new text');
	uiLanguage.set('en');
	expect(get(t)('Remove {name}', { name: 'Mail' })).toBe('Remove Mail');
});
