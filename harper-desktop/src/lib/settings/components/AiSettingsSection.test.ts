import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { AiSettings } from '$lib/client';
import AiSettingsSection from './AiSettingsSection.svelte';

vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));

const OFFICIAL = 'anthropic|https://api.anthropic.com';
const LOCAL = 'http://127.0.0.1:8080';

let saved: AiSettings;
let keys: Map<string, string>;
let failing: Set<string>;
let finishCheck: { resolve: (result: string) => void; reject: (reason: Error) => void };
let section: ReturnType<typeof mount> | undefined;

const account = (service: { provider: string; service_address: string }) =>
	`${service.provider}|${service.service_address}`;

beforeEach(async () => {
	saved = {
		provider: 'anthropic',
		service_address: 'https://api.anthropic.com',
		model: 'claude-haiku-5-5',
		enabled: true,
	};
	keys = new Map();
	failing = new Set();
	Object.assign(globalThis, { isTauri: true });
	mockIPC((command, payload) => {
		if (failing.has(command)) throw new Error('simulated failure');
		const args = payload as Record<string, unknown>;
		switch (command) {
			case 'get_ai_settings':
				return { ...saved };
			case 'set_ai_settings':
				saved = { ...(args.aiSettings as AiSettings) };
				return;
			case 'get_ai_key_configured':
				return keys.has(account(saved));
			case 'save_ai_api_key':
				if (args.provider !== saved.provider || args.serviceAddress !== saved.service_address)
					throw new Error('service mismatch');
				keys.set(account(saved), args.apiKey as string);
				return;
			case 'delete_ai_api_key':
				keys.delete(account(saved));
				return;
			case 'check_ai_model':
				return new Promise((resolve, reject) => {
					finishCheck = { resolve, reject };
				});
			default:
				throw new Error(`unexpected command ${command}`);
		}
	});
	await open();
});

afterEach(async () => {
	await close();
	clearMocks();
});

async function open() {
	section = mount(AiSettingsSection, { target: document.body });
	await settle();
}

async function close() {
	if (section) await unmount(section);
	section = undefined;
}

async function reopen() {
	await close();
	await open();
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 10));

function field(id: string) {
	return document.getElementById(id) as HTMLInputElement | HTMLSelectElement;
}

const keyStatus = () => document.querySelector('.inline-row strong')?.textContent?.trim();

function button(label: string) {
	const found = [...document.querySelectorAll('button')].find(
		(item) => item.textContent?.trim() === label,
	);
	if (!found) throw new Error(`no button ${label}`);
	return found;
}

async function edit(id: string, value: string) {
	const element = field(id);
	element.value = value;
	element.dispatchEvent(
		new Event(element instanceof HTMLSelectElement ? 'change' : 'input', { bubbles: true }),
	);
	await settle();
}

async function click(label: string) {
	expect(button(label).disabled).toBe(false);
	button(label).click();
	await settle();
}

test.each([
	['ai-provider', 'provider', 'open-ai-compatible'],
	['ai-service-address', 'service_address', LOCAL],
	['ai-model', 'model', 'example-model'],
])('saves %s and shows it after reopening', async (id, name, value) => {
	const before = { ...saved };
	expect(button('Save service settings').disabled).toBe(true);
	await edit(id, value);
	await click('Save service settings');
	expect(saved).toEqual({ ...before, [name]: value });
	expect(button('Save service settings').disabled).toBe(true);
	await reopen();
	expect(field(id).value).toBe(value);

	await edit(id, before[name as 'provider' | 'service_address' | 'model']);
	await click('Save service settings');
	expect(saved).toEqual(before);
});

test('keeps the draft when saving fails, and saves it on retry', async () => {
	await edit('ai-service-address', LOCAL);
	failing.add('set_ai_settings');
	await click('Save service settings');
	expect(saved.service_address).toBe('https://api.anthropic.com');
	expect(field('ai-service-address').value).toBe(LOCAL);
	expect(document.body.textContent).toContain('Unable to save AI settings');
	expect(field('ai-api-key').disabled).toBe(true);

	failing.clear();
	await click('Save service settings');
	expect(saved.service_address).toBe(LOCAL);
});

test('keeps an unsaved draft when the window regains focus', async () => {
	await edit('ai-service-address', LOCAL);
	window.dispatchEvent(new Event('focus'));
	await settle();
	expect(field('ai-service-address').value).toBe(LOCAL);
	expect(button('Save service settings').disabled).toBe(false);
});

test('does not accept a key until service changes are saved', async () => {
	await edit('ai-service-address', LOCAL);
	expect(field('ai-api-key').disabled).toBe(true);
	expect(button('Save key').disabled).toBe(true);
	expect(document.body.textContent).toContain(
		'First click “Save service settings”. Then enter your API key (密钥).',
	);

	await click('Save service settings');
	await edit('ai-api-key', 'fake-key');
	await click('Save key');
	expect([...keys]).toEqual([[`anthropic|${LOCAL}`, 'fake-key']]);
});

test('discards a typed key when the service changes', async () => {
	await edit('ai-api-key', 'fake-key');
	await edit('ai-model', 'example-model');
	await click('Save service settings');
	expect(field('ai-api-key').value).toBe('fake-key');

	await edit('ai-service-address', LOCAL);
	await click('Save service settings');
	expect(field('ai-api-key').value).toBe('');
	expect(button('Save key').disabled).toBe(true);
	expect(keys.size).toBe(0);
});

test('does not show the old key status when the new one cannot be read', async () => {
	keys.set(OFFICIAL, 'fake-key');
	await reopen();
	expect(keyStatus()).toBe('Saved');

	await edit('ai-service-address', LOCAL);
	failing.add('get_ai_key_configured');
	await click('Save service settings');
	expect(saved.service_address).toBe(LOCAL);
	expect(document.body.textContent).toContain('Unable to read API key (密钥) status');
	expect(document.body.textContent).not.toContain('Unable to save AI settings');
	expect(keyStatus()).toBe('Not saved');
});

test('shows the saved service when the key status cannot be read', async () => {
	saved.service_address = LOCAL;
	failing.add('get_ai_key_configured');
	await reopen();
	expect(field('ai-service-address').value).toBe(LOCAL);
	expect(field('ai-service-address').disabled).toBe(false);
});

test('allows no edits when the settings cannot be loaded', async () => {
	saved.service_address = LOCAL;
	failing.add('get_ai_settings');
	await reopen();
	expect(document.body.textContent).toContain('Unable to load AI settings');
	expect(field('ai-service-address').disabled).toBe(true);
	expect(field('ai-api-key').disabled).toBe(true);
	expect(
		(document.querySelector('[aria-label="Enable AI checking"]') as HTMLButtonElement).disabled,
	).toBe(true);
});

const changesDuringCheck: [string, () => Promise<void>][] = [
	['an unsaved edit', () => edit('ai-service-address', LOCAL)],
	[
		'a saved service change',
		async () => {
			await edit('ai-service-address', LOCAL);
			await click('Save service settings');
		},
	],
	[
		'a new key',
		async () => {
			await edit('ai-api-key', 'another-fake-key');
			await click('Save key');
		},
	],
	['a deleted key', () => click('Delete key')],
];

test.each(
	changesDuringCheck.flatMap(([name, change]) => [
		{ name, change, outcome: 'success' },
		{ name, change, outcome: 'failure' },
	]),
)('drops a late model check $outcome after $name', async ({ change, outcome }) => {
	keys.set(OFFICIAL, 'fake-key');
	await reopen();
	await click('Check model');
	await change();
	const before = document.body.textContent;
	if (outcome === 'success') finishCheck.resolve('offered');
	else finishCheck.reject(new Error('late failure'));
	await settle();
	expect(document.body.textContent).toBe(before);
	expect(before).not.toContain('Checking…');
});

test('shows a model check result until the service is edited', async () => {
	keys.set(OFFICIAL, 'fake-key');
	await reopen();
	await click('Check model');
	finishCheck.resolve('offered');
	await settle();
	expect(document.body.textContent).toContain('The service lists this model.');
	expect(button('Check model').disabled).toBe(false);

	await click('Check model');
	finishCheck.reject(new Error('refused'));
	await settle();
	expect(document.body.textContent).toContain('Unable to check model');

	await edit('ai-model', 'example-model');
	expect(document.body.textContent).not.toContain('Unable to check model');
});
