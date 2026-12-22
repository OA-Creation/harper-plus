import { expect, test } from 'vitest';

const sources = import.meta.glob<string>(
	['../**/*.{ts,svelte}', '../../src-tauri/src/**/*.rs', '!../**/*.test.ts'],
	{ query: '?raw', import: 'default', eager: true },
);

test('the app never sends users to the official repository', () => {
	expect(Object.keys(sources)).toContain('./settings/pages/AboutPage.svelte');
	expect(Object.keys(sources)).toContain('../../src-tauri/src/windows.rs');

	const official = Object.keys(sources).filter((path) =>
		/github\.com\/(automattic|elijah-potter)\/harper/i.test(sources[path]),
	);
	expect(official).toEqual([]);
});
