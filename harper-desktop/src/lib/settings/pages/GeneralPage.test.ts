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

test('a failed version lookup says unavailable without hiding the other version', async () => {
	let current: () => Promise<string> | string = () => '3.4.0';
	let latest: () => Promise<string> | string = () => new Promise<string>(() => {});
	mockIPC((command) => {
		if (command === 'get_current_version') return current();
		if (command === 'get_latest_version') return latest();
		return null;
	});
	const page = mount(GeneralPage, {
		target: document.body,
		props: { onRestartOnboarding: () => {} },
	});
	const versions = () => document.body.textContent?.replace(/\s+/g, ' ');
	const focus = async () => {
		window.dispatchEvent(new Event('focus'));
		await settle();
	};

	await settle();
	expect(versions()).toContain('Current version: 3.4.0 · Latest version: loading...');

	latest = () => Promise.reject('404 Not Found');
	await focus();
	expect(versions()).toContain('Current version: 3.4.0 · Latest version: unavailable');

	latest = () => '3.4.1000';
	await focus();
	expect(versions()).toContain('Latest version: 3.4.1000');

	current = () => Promise.reject('broken');
	latest = () => Promise.reject('offline');
	await focus();
	expect(versions()).toContain('Current version: 3.4.0 · Latest version: 3.4.1000');

	await unmount(page);
	const fresh = mount(GeneralPage, {
		target: document.body,
		props: { onRestartOnboarding: () => {} },
	});
	await settle();
	expect(versions()).toContain('Current version: unavailable · Latest version: unavailable');

	await unmount(fresh);
	clearMocks();
});
