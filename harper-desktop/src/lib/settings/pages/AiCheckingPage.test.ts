import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test } from 'vitest';
import type { AiChoice, AiModel, AiService, AiSettings } from '$lib/client';
import { AI_PRESETS } from '../ai-services';
import AiCheckingPage from './AiCheckingPage.svelte';

type Reply = unknown | Promise<unknown>;

const [ANTHROPIC, OPENAI, , OLLAMA] = AI_PRESETS;
const RELAY = 'https://ai.example.com/v1';
const HAIKU: AiModel = {
	id: 'claude-haiku-5-5',
	name: 'Claude Haiku 5.5',
	levels: ['none', 'low', 'high'],
};

let saved: AiSettings;
let keys: Map<string, string>;
let choices: Map<string, AiChoice>;
let listModels: (address: string) => Reply;
let localLevels: string[] | null;
let testModel: (args: Record<string, unknown>) => Reply;
let failing: Set<string>;
let calls: string[];
let page: ReturnType<typeof mount> | undefined;

const account = (service: AiService) => `${service.provider}|${service.service_address}`;

beforeEach(() => {
	localStorage.clear();
	const { provider, service_address } = ANTHROPIC;
	saved = { provider, service_address, model: HAIKU.id, enabled: true };
	keys = new Map([[account(ANTHROPIC), 'fake-key']]);
	choices = new Map();
	listModels = () => [HAIKU, { id: 'plain-model', name: null, levels: [] }];
	localLevels = null;
	testModel = () => ({ milliseconds: 1400, level_rejected: false });
	failing = new Set();
	calls = [];
	mockIPC((command, payload) => {
		const args = payload as Record<string, unknown>;
		const service = `${args.provider}|${args.serviceAddress}`;
		calls.push(command);
		if (failing.has(command)) throw new Error('simulated failure');
		switch (command) {
			case 'get_ai_settings':
				return { ...saved };
			case 'set_ai_settings':
				saved = JSON.parse(JSON.stringify(args.aiSettings));
				return;
			case 'get_ai_choice':
				if (!/^(https:|http:\/\/localhost)/.test(`${args.serviceAddress}`)) throw 'bad address';
				return choices.get(service) ?? null;
			case 'get_ai_key_configured':
				return keys.has(service);
			case 'save_ai_api_key':
				keys.set(service, args.apiKey as string);
				return;
			case 'delete_ai_api_key':
				keys.delete(service);
				return;
			case 'list_ai_models':
				return listModels(args.serviceAddress as string);
			case 'get_local_ai_levels':
				return localLevels;
			case 'test_ai_model':
				return testModel(args);
			default:
				throw new Error(`unexpected command ${command}`);
		}
	});
});

afterEach(async () => {
	if (page) await unmount(page);
	page = undefined;
	clearMocks();
});

const settle = () => new Promise((resolve) => setTimeout(resolve, 10));
const text = () => document.body.textContent?.replace(/\s+/g, ' ');
const refuse = (reason: string) => () => Promise.reject(reason);

async function open() {
	page = mount(AiCheckingPage, { target: document.body });
	await settle();
}

function button(label: string) {
	const found = [...document.querySelectorAll<HTMLElement>('button, [role=option]')].find((item) =>
		item.textContent?.trim().startsWith(label),
	);
	if (!found) throw new Error(`no button ${label}`);
	return found as HTMLButtonElement;
}

async function click(label: string) {
	expect(button(label).disabled).toBeFalsy();
	button(label).click();
	await settle();
}

async function enter(id: string, value: string, inputType = 'insertText') {
	const input = document.getElementById(id) as HTMLInputElement;
	input.value = value;
	input.dispatchEvent(new InputEvent('input', { bubbles: true, inputType }));
	if (inputType === 'insertText') input.dispatchEvent(new Event('change', { bubbles: true }));
	await settle();
}

const levels = () =>
	[...document.querySelectorAll('[aria-labelledby=ai-level] button')].map((item) =>
		item.textContent?.replace(/\s+/g, ' ').trim(),
	);

const service = ({ provider, service_address }: AiService) => ({ provider, service_address });

test('opening the page changes no settings', async () => {
	await open();
	expect(calls).not.toContain('set_ai_settings');
	expect(text()).toContain('Claude Haiku 5.5');
	expect(text()).toContain('2 models found · just now');
	expect(levels()).toEqual(['Default', 'Off', 'Low Recommended', 'High']);
	expect(button('Default').getAttribute('aria-pressed')).toBe('true');
});

test('saves a level, and drops it with a model that does not have it', async () => {
	await open();
	await click('Low');
	expect(saved.level).toBe('low');
	await click('Claude Haiku 5.5');
	await click('plain-model');
	expect(saved).toEqual({ ...service(ANTHROPIC), model: 'plain-model', enabled: true });
	expect(text()).toContain('This model has no thinking levels.');
});

test('keeps the old service until the new one has a key and a model', async () => {
	await open();
	await click('OpenAI');
	expect(text()).toContain('Harper still uses Anthropic.');
	expect(calls.filter((call) => call === 'list_ai_models')).toHaveLength(1);

	await enter('ai-key', 'fake-openai-key', 'insertFromPaste');
	expect(keys.get(account(OPENAI))).toBe('fake-openai-key');
	expect(keys.get(account(ANTHROPIC))).toBe('fake-key');
	expect(saved.service_address).toBe(ANTHROPIC.service_address);

	await click('Choose a model');
	await click('plain-model');
	expect(saved).toEqual({ ...service(OPENAI), model: 'plain-model', enabled: true });
	expect(text()).not.toContain('Harper still uses');
});

test('returns to the model and level last used with a service', async () => {
	keys.set(account(OPENAI), 'fake-openai-key');
	choices.set(account(OPENAI), { model: 'gpt-6-luna', level: 'low' });
	saved.enabled = false;
	await open();
	await click('OpenAI');
	expect(saved).toEqual({ ...service(OPENAI), model: 'gpt-6-luna', level: 'low', enabled: false });
});

test('drops a late model list of another service', async () => {
	let finish = (_: AiModel[]) => {};
	listModels = (address) =>
		address === ANTHROPIC.service_address
			? new Promise<AiModel[]>((resolve) => {
					finish = resolve;
				})
			: [];
	await open();
	await click('OpenAI');
	finish([HAIKU]);
	await settle();
	expect(text()).not.toContain('models found');
	expect(text()).toContain('Add a key to get models');
});

test.each([
	['a new key', 'works'],
	['a new key', 'fails'],
	['a deleted key', 'works'],
	['a deleted key', 'fails'],
])('drops a late model list and test after %s when it %s', async (change, outcome) => {
	const finish: (() => void)[] = [];
	const late = (value: unknown) => () =>
		new Promise((resolve, reject) => {
			finish.push(() => (outcome === 'works' ? resolve(value) : reject('credentials')));
		});
	listModels = late([HAIKU]);
	testModel = late({ milliseconds: 1400, level_rejected: false });
	await open();
	await click('Test');
	expect(finish).toHaveLength(2);
	listModels = () => [HAIKU, HAIKU, HAIKU];
	if (change === 'a new key') {
		await click('Replace');
		await enter('ai-key', 'second-fake-key');
	} else {
		await click('Delete');
	}
	const before = text();
	for (const answer of finish) answer();
	await settle();
	expect(text()).toBe(before);
	expect(text()).not.toContain('did not accept');
	expect(text()).not.toContain('Works');
});

test('replacing and deleting a key', async () => {
	listModels = refuse('credentials');
	await open();
	expect(text()).toContain('Anthropic did not accept this key.');
	listModels = () => [HAIKU];
	await click('Replace');
	await enter('ai-key', 'second-fake-key');
	expect(keys.get(account(ANTHROPIC))).toBe('second-fake-key');
	expect(text()).toContain('1 model found');
	await click('Delete');
	expect(keys.size).toBe(0);
	expect(text()).toContain('Harper uses only its own rules on this Mac.');
	expect(button('Test').disabled).toBe(true);
});

test('a failed list does not change the model', async () => {
	listModels = refuse('offline');
	await open();
	expect(text()).toContain('Harper could not reach Anthropic.');
	expect(text()).toContain('Your model has not changed.');
	expect(calls).not.toContain('set_ai_settings');
	listModels = () => [HAIKU];
	await click('Try again');
	expect(text()).toContain('1 model found');
});

test('a local service needs no key', async () => {
	listModels = refuse('offline');
	await open();
	await click('Ollama');
	expect(text()).toContain('Harper could not find Ollama.');
	listModels = () => [{ id: 'small-model', name: null, levels: null }];
	localLevels = ['none', 'on'];
	await click('Refresh');
	await click('Choose a model');
	await click('small-model');
	expect(saved).toEqual({ ...service(OLLAMA), model: 'small-model', enabled: true });
	expect(levels()).toEqual(['Default', 'Off Recommended', 'On']);
});

test('a custom service with its own address, key and typed model', async () => {
	listModels = refuse('request');
	await open();
	await click('Custom');
	await enter('ai-address', 'not an address');
	expect(text()).toContain('Enter a correct address.');
	await enter('ai-address', RELAY);
	await enter('ai-key', 'fake-relay-key');
	expect([...keys.keys()]).toContain(`open-ai-compatible|${RELAY}`);
	expect(text()).toContain('This service does not list its models.');
	await enter('ai-model', 'my-model');
	await click('Use');
	expect(saved).toMatchObject({ service_address: RELAY, model: 'my-model' });
	expect(levels()).toEqual(['Default', 'Low', 'Medium', 'High']);

	await click('Anthropic');
	await click('Custom');
	expect((document.getElementById('ai-address') as HTMLInputElement).value).toBe(RELAY);
});

test('a refused level goes back to the default', async () => {
	saved.level = 'high';
	testModel = () => ({ milliseconds: 1400, level_rejected: true });
	await open();
	await click('Test');
	expect(text()).toContain('Works · 1.4 s');
	expect(text()).toContain('claude-haiku-5-5 does not accept High.');
	expect(saved.level).toBeUndefined();
});

test('a failed or late test', async () => {
	testModel = refuse('rate-limit');
	await open();
	await click('Test');
	expect(text()).toContain('You reached a limit of Anthropic.');
	let finish = (_: unknown) => {};
	testModel = () =>
		new Promise((resolve) => {
			finish = resolve;
		});
	await click('Test');
	await click('High');
	finish({ milliseconds: 1400, level_rejected: true });
	await settle();
	expect(saved.level).toBe('high');
	expect(text()).not.toContain('Works');
});

test('shows no controls when the settings cannot be read', async () => {
	failing.add('get_ai_settings');
	await open();
	expect(text()).toContain('Unable to load AI settings');
	expect(document.querySelector('button')).toBeNull();
});

test('shows the saved settings when saving fails', async () => {
	await open();
	failing.add('set_ai_settings');
	await click('Low');
	expect(text()).toContain('Unable to save AI settings');
	expect(button('Default').getAttribute('aria-pressed')).toBe('true');
});

test('goes back to the written settings when quick changes fail', async () => {
	await open();
	failing.add('set_ai_settings');
	button('Low').click();
	button('High').click();
	await settle();
	expect(button('Default').getAttribute('aria-pressed')).toBe('true');
	failing.clear();
	(document.querySelector('[role=switch]') as HTMLButtonElement).click();
	await settle();
	expect(saved).toEqual({ ...service(ANTHROPIC), model: HAIKU.id, enabled: false });
});

test('does not claim that a refused level was changed when saving fails', async () => {
	saved.level = 'high';
	testModel = () => ({ milliseconds: 1400, level_rejected: true });
	await open();
	failing.add('set_ai_settings');
	await click('Test');
	expect(text()).toContain('Unable to save AI settings');
	expect(text()).not.toContain('changed it back');
	expect(button('High').getAttribute('aria-pressed')).toBe('true');
});

test('a local service can still need a key', async () => {
	keys.set(account(OLLAMA), 'old-fake-key');
	listModels = refuse('credentials');
	await open();
	await click('Ollama');
	expect(text()).toContain('Ollama did not accept this key.');
	await click('Delete');
	expect(keys.has(account(OLLAMA))).toBe(false);
	expect(text()).toContain('Ollama needs a key.');
	listModels = () => [HAIKU];
	await enter('ai-key', 'new-fake-key', 'insertFromPaste');
	expect(keys.get(account(OLLAMA))).toBe('new-fake-key');
	expect(text()).toContain('1 model found');
});

test('does not store a rejected address', async () => {
	await open();
	await click('Custom');
	await enter('ai-address', 'fake-key-in-the-wrong-field');
	expect(JSON.stringify({ ...localStorage })).not.toContain('fake-key');
});

test('drops a typed key when the service changes', async () => {
	await open();
	await click('OpenAI');
	await enter('ai-key', 'fake-key', 'insertCompositionText');
	await click('DeepSeek');
	expect((document.getElementById('ai-key') as HTMLInputElement).value).toBe('');
	expect(keys.size).toBe(1);
});

test('does not show an old key status when the new one cannot be read', async () => {
	await open();
	await click('Custom');
	await enter('ai-address', RELAY);
	await enter('ai-key', 'fake-relay-key');
	failing.add('get_ai_key_configured');
	await enter('ai-address', 'https://other.example.com');
	expect(text()).toContain('Harper could not read the keys');
	expect(document.getElementById('ai-key')).not.toBeNull();
});

test('the Enter key of an input method chooses nothing', async () => {
	await open();
	await click('Claude Haiku 5.5');
	const search = document.querySelector('[role=combobox]') as HTMLInputElement;
	const press = (init: KeyboardEventInit) =>
		search.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, ...init }));
	press({ key: 'ArrowDown' });
	press({ keyCode: 229 });
	await settle();
	expect(saved.model).toBe(HAIKU.id);
	press({});
	await settle();
	expect(saved.model).toBe('plain-model');
});
