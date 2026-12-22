import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { mount, unmount } from 'svelte';
import { expect, test } from 'vitest';
import { uiLanguage } from '$lib/i18n';
import UiLanguageSection from './UiLanguageSection.svelte';

const settle = () => new Promise((resolve) => setTimeout(resolve, 10));

test('the language changes at once, and a failed save keeps the old one', async () => {
	const saved: unknown[] = [];
	let fail = false;
	mockIPC((command, args) => {
		if (command !== 'set_ui_language') return null;
		if (fail) throw 'disk full';
		saved.push((args as { uiLanguage: string }).uiLanguage);
		return null;
	});
	const page = mount(UiLanguageSection, { target: document.body });
	const select = () => document.querySelector('select') as HTMLSelectElement;
	const pick = async (value: string) => {
		select().value = value;
		select().dispatchEvent(new Event('change', { bubbles: true }));
		await settle();
	};
	expect(document.body.textContent).toContain('Show Harper in:');

	await pick('zh');
	expect(saved).toEqual(['zh']);
	expect(document.body.textContent).toContain('显示语言：');

	fail = true;
	await pick('en');
	expect(select().value).toBe('zh');
	expect(document.body.textContent).toContain('无法保存界面语言：disk full');

	uiLanguage.set('en');
	await unmount(page);
	clearMocks();
});
