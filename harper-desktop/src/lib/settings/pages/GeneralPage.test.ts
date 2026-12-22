import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { mount, unmount } from 'svelte';
import { expect, test } from 'vitest';
import GeneralPage from './GeneralPage.svelte';

const settle = () => new Promise((resolve) => setTimeout(resolve, 10));

test('refreshing on focus keeps an unsaved debounce delay but shows a changed saved one', async () => {
	let debounce = 300;
	mockIPC((command) => (command === 'get_debounce_ms' ? debounce : null));
	const page = mount(GeneralPage, {
		target: document.body,
		props: { onRestartOnboarding: () => {} },
	});
	const input = () => document.querySelector('input[type=number]') as HTMLInputElement;
	const focus = async () => {
		window.dispatchEvent(new Event('focus'));
		await settle();
	};
	await settle();
	expect(input().value).toBe('300');

	debounce = 400;
	await focus();
	expect(input().value).toBe('400');

	input().value = '550';
	input().dispatchEvent(new Event('input', { bubbles: true }));
	await focus();
	expect(input().value).toBe('550');

	await unmount(page);
	clearMocks();
});
