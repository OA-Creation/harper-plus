import { emit } from '@tauri-apps/api/event';
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test } from 'vitest';
import type {
	AiModel,
	AiProvider,
	AiService,
	AiServiceEntry,
	AiServiceState,
	AiServices,
	AiTrouble,
	FoundAiService,
} from '$lib/client';
import { CLOUD_PRESETS, isLocal } from '../ai-services';
import AiServicesPage from './AiServicesPage.svelte';

type Reply = unknown | Promise<unknown>;

const [ANTHROPIC, OPENAI] = CLOUD_PRESETS;
const RELAY = 'https://ai.example.com/v1';
const LOCAL = 'http://localhost:8000';
const HAIKU: AiModel = {
	id: 'claude-haiku-5-5',
	name: 'Claude Haiku 5.5',
	levels: ['none', 'low', 'high'],
};
const SMALL: AiModel = { id: 'small-model', name: null, levels: null };

let saved: AiServices;
let keys: Map<string, string>;
let listModels: (address: string, provider: AiProvider) => Reply;
let localLevels: string[] | null;
let elsewhere: () => Reply;
let testModel: (args: Record<string, unknown>) => Reply;
let running: FoundAiService[];
let states: AiServiceState[];
let failing: Set<string>;
/** What a key command waits for. */
let keychain: Promise<void> | undefined;
/** What a save waits for. */
let waiting: Promise<void> | undefined;
let calls: string[];
let page: ReturnType<typeof mount> | undefined;

const account = (service: AiService) => `${service.provider}|${service.service_address}`;

function entry(change: Partial<AiServiceEntry>): AiServiceEntry {
	const { provider, service_address } = ANTHROPIC;
	const result = {
		id: 'cloud',
		name: 'Anthropic',
		provider,
		service_address,
		model: HAIKU.id,
		enabled: true,
		runs_elsewhere: false,
		...change,
	};
	return { ...result, local: isLocal(result) && !result.runs_elsewhere };
}

const local = (change: Partial<AiServiceEntry> = {}) =>
	entry({
		id: 'local',
		name: 'My model',
		provider: 'open-ai-compatible',
		service_address: LOCAL,
		model: SMALL.id,
		...change,
	});

beforeEach(() => {
	saved = { enabled: true, services: [entry({})] };
	keys = new Map([[account(ANTHROPIC), 'fake-key']]);
	listModels = (address) =>
		address.includes('localhost')
			? [SMALL, { id: 'other-model', name: null, levels: [] }]
			: [HAIKU, { id: 'plain-model', name: null, levels: [] }];
	localLevels = null;
	elsewhere = () => false;
	testModel = () => ({ milliseconds: 1400, level_rejected: false });
	running = [];
	states = [];
	failing = new Set();
	keychain = undefined;
	waiting = undefined;
	calls = [];
	const answer = async (command: string, payload: unknown) => {
		const args = payload as Record<string, unknown>;
		const service = `${args.provider}|${args.serviceAddress}`;
		calls.push(command);
		if (failing.has(command)) throw new Error('simulated failure');
		switch (command) {
			case 'get_ai_services':
				return structuredClone(saved);
			case 'set_ai_services': {
				await waiting;
				const { enabled, services } = JSON.parse(JSON.stringify(args)) as AiServices;
				const all = services.map((item) => entry(item));
				saved = {
					enabled,
					services: [...all.filter((item) => item.local), ...all.filter((item) => !item.local)],
				};
				return structuredClone(saved);
			}
			case 'get_ai_choice':
				if (!/^(https:|http:\/\/localhost)/.test(`${args.serviceAddress}`)) throw 'bad address';
				return null;
			case 'get_ai_key_configured':
				await keychain;
				return keys.has(service);
			case 'save_ai_api_key':
				keys.set(service, args.apiKey as string);
				return;
			case 'delete_ai_api_key':
				await keychain;
				keys.delete(service);
				return;
			case 'list_ai_models':
				return listModels(args.serviceAddress as string, args.provider as AiProvider);
			case 'get_local_ai_levels':
				return localLevels;
			case 'ai_runs_elsewhere':
				return elsewhere();
			case 'test_ai_model':
				return testModel(args);
			case 'find_local_ai_services':
				return running;
			case 'get_ai_service_states':
				return structuredClone(states);
			case 'retry_ai_services':
				states = [];
				return;
			default:
				throw new Error(`unexpected command ${command}`);
		}
	};
	mockIPC(answer, { shouldMockEvents: true });
});

afterEach(async () => {
	if (page) await unmount(page);
	page = undefined;
	clearMocks();
});

const settle = () => new Promise((resolve) => setTimeout(resolve, 10));
const text = () => document.body.textContent?.replace(/\s+/g, ' ');
const refuse = (reason: string) => () => Promise.reject(reason);
const find = (label: string) => {
	const items = [...document.querySelectorAll<HTMLElement>('button, [role=option]')];
	return items.find(
		(item) =>
			item.getAttribute('aria-label') === label || item.textContent?.trim().startsWith(label),
	) as HTMLButtonElement | undefined;
};
const row = (id: string) => saved.services.find((item) => item.id === id);
const names = () => saved.services.map((item) => item.name);

/** Opens the page, and the settings of the service with this name. */
async function open(name?: string) {
	page = mount(AiServicesPage, { target: document.body });
	await settle();
	if (name) await click(`Settings of ${name}`);
}

function button(label: string) {
	const found = find(label);
	if (!found) throw new Error(`no button ${label}`);
	return found;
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

test('opening the page and a service changes no settings', async () => {
	saved.services.unshift(local());
	await open('Anthropic');
	expect(calls).not.toContain('set_ai_services');
	expect(text()).toContain('Claude Haiku 5.5');
	expect(text()).toContain('2 models found · just now');
	expect(levels()).toEqual(['Default', 'Off', 'Low Recommended', 'High']);
});

test('says where sentences go', async () => {
	saved.services = [local(), entry({})];
	await open();
	expect(text()).toContain('My model → Anthropic');
	expect(text()).toContain('Sentences may leave this Mac and go to Anthropic.');
	await click('Use Anthropic');
	expect(row('cloud')?.enabled).toBe(false);
	expect(text()).toContain('Harper never changes to the cloud.');
	expect(text()).toContain('All off. They get no sentences.');
	await click('Use My model');
	expect(text()).toContain('No service is on.');
	await click('Use Anthropic');
	expect(text()).toContain('Sentences leave this Mac and go to Anthropic.');
	await click('Check grammar with AI');
	expect(text()).toContain('AI checking is off.');
	expect(row('cloud')?.enabled).toBe(true);
});

test('a service can be turned on only with a key and a model', async () => {
	saved.services.push(
		entry({ id: 'a', name: 'No key', ...service(OPENAI), enabled: false }),
		entry({ id: 'b', name: 'No model', model: '', enabled: false }),
		local({ model: '', enabled: false }),
	);
	await open();
	for (const name of ['No key', 'No model', 'My model']) {
		expect(button(`Use ${name}`).disabled).toBe(true);
	}
	await click('Settings of No key');
	await enter('ai-key', 'fake-openai-key', 'insertFromPaste');
	expect(keys.get(account(OPENAI))).toBe('fake-openai-key');
	expect(keys.get(account(ANTHROPIC))).toBe('fake-key');
	expect(row('a')?.enabled).toBe(false);
	await click('Use No key');
	expect(row('a')?.enabled).toBe(true);
});

test('adds a running local service and chooses its model', async () => {
	running = [
		{ service_address: LOCAL, models: 1 },
		{ service_address: 'http://localhost:1234', models: null },
	];
	saved.services.push(local({ name: 'Local service' }));
	await open();
	await click('＋ Add a service');
	expect(text()).toContain('localhost:8000 1 model');
	expect(text()).toContain('localhost:1234 Needs a key');
	await click(`Add ${LOCAL}`);
	expect(document.querySelector('[role=dialog]')).toBeNull();
	const added = saved.services[1];
	expect(added).toMatchObject({ name: 'Local service 2', enabled: false, model: '', local: true });
	await click('Choose a model');
	await click('small-model');
	expect(row(added.id)).toMatchObject({ model: 'small-model', level: 'none', enabled: false });
	expect(levels()).toEqual(['Default', 'Off Recommended', 'On']);
	expect(text()).not.toMatch(/Ollama|LM Studio|Splash/);
});

test('connects to an address with either API', async () => {
	await open();
	await click('＋ Add a service');
	expect(text()).toContain('No running service found.');
	listModels = refuse('offline');
	await enter('ai-new-address', 'localhost:9000');
	await click('Connect');
	expect(text()).toContain('Harper could not connect to this address.');
	expect(saved.services).toHaveLength(1);

	listModels = (_, provider) => (provider === 'anthropic' ? [SMALL] : Promise.reject('request'));
	await click('Connect');
	expect(saved.services[0]).toMatchObject({
		provider: 'anthropic',
		service_address: 'http://localhost:9000',
	});
});

test('adds a cloud service twice', async () => {
	await open();
	await click('＋ Add a service');
	await click('AnthropicNeeds a key');
	expect(names()).toEqual(['Anthropic', 'Anthropic 2']);
	expect(saved.services[1].enabled).toBe(false);
	expect(text()).toContain('Kept in Harper’s own keychain item.');
});

test('a closed window adds nothing', async () => {
	let finish = (_: AiModel[]) => {};
	await open();
	await click('＋ Add a service');
	listModels = () =>
		new Promise<AiModel[]>((resolve) => {
			finish = resolve;
		});
	await enter('ai-new-address', LOCAL);
	await click('Connect');
	await click('Cancel');
	finish([SMALL]);
	await settle();
	expect(saved.services).toHaveLength(1);
});

test('an answer for an older address adds nothing', async () => {
	let finish = (_: AiModel[]) => {};
	await open();
	await click('＋ Add a service');
	listModels = (address) =>
		address === LOCAL
			? new Promise<AiModel[]>((resolve) => {
					finish = resolve;
				})
			: [SMALL];
	await enter('ai-new-address', LOCAL);
	await click('Connect');
	await enter('ai-new-address', 'http://localhost:9000');
	finish([SMALL]);
	await settle();
	expect(saved.services).toHaveLength(1);
	await click('Connect');
	expect(saved.services[0].service_address).toBe('http://localhost:9000');
});

test('a new address keeps the mark that the model runs in another place', async () => {
	saved.services = [local({ runs_elsewhere: true })];
	await open('My model');
	await enter('ai-address', `${LOCAL}/v1`);
	expect(row('local')).toMatchObject({ enabled: false, runs_elsewhere: true, local: false });
	await click('Choose a model');
	await click('small-model');
	await click('Use My model');
	expect(text()).toContain('Sentences leave this Mac and go to My model.');
});

test('a model on another server moves below and shows a warning', async () => {
	saved.services = [local(), local({ id: 'second', name: 'Second' }), entry({ enabled: false })];
	elsewhere = () => true;
	await open('My model');
	await click('Model: small-model');
	await click('other-model');
	expect(row('local')).toMatchObject({ runs_elsewhere: true, model: 'other-model' });
	expect(row('local')?.level).toBeUndefined();
	expect(names()).toEqual(['Second', 'My model', 'Anthropic']);
	expect(text()).toContain('the model runs in another place. Your sentences leave this Mac.');
	expect(text()).toContain('Sentences may leave this Mac and go to My model.');
	await click('This Mac');
	expect(text()).toContain('My model says that this model runs in another place.');
	elsewhere = refuse('offline');
	await click('This Mac');
	expect(text()).toContain('Harper could not find My model.');
	expect(row('local')?.runs_elsewhere).toBe(true);
	elsewhere = () => false;
	await click('This Mac');
	expect(row('local')?.runs_elsewhere).toBe(false);
});

test('the order changes only inside a group', async () => {
	saved.services = [local(), local({ id: 'second', name: 'Second' }), entry({})];
	await open('My model');
	expect(button('Move up').disabled).toBe(true);
	await click('Move down');
	expect(names()).toEqual(['Second', 'My model', 'Anthropic']);
	expect(button('Move down').disabled).toBe(true);
	expect(text()).toContain('Second → My model → Anthropic');
});

test('a new address does not get the old key, and the service turns off', async () => {
	keys.set(`open-ai-compatible|${RELAY}`, 'fake-relay-key');
	saved.services = [
		entry({ name: 'Relay', provider: 'open-ai-compatible', service_address: RELAY }),
	];
	await open('Relay');
	await enter('ai-address', 'fake-key-in-the-wrong-field');
	expect(text()).toContain('Enter a correct address.');
	expect(calls).not.toContain('set_ai_services');
	expect(button('Replace').disabled).toBe(true);
	expect(button('Delete').disabled).toBe(true);
	expect(button('Test').disabled).toBe(true);
	await enter('ai-address', 'https://other.example.com');
	expect(row('cloud')).toMatchObject({
		service_address: 'https://other.example.com',
		enabled: false,
	});
	expect(keys.size).toBe(2);
	expect(text()).toContain('Add a key to get models');
});

test('a new address is saved without waiting for the keychain', async () => {
	saved.services = [
		entry({ name: 'Relay', provider: 'open-ai-compatible', service_address: RELAY }),
	];
	await open('Relay');
	keychain = new Promise(() => {});
	await enter('ai-address', 'https://other.example.com');
	expect(row('cloud')).toMatchObject({
		service_address: 'https://other.example.com',
		enabled: false,
	});
});

test('the place cannot change while a wrong address waits', async () => {
	saved.services = [local()];
	await open('My model');
	await enter('ai-address', 'localhost:9000');
	expect(button('This Mac').disabled).toBe(true);
	expect(button('Another place').disabled).toBe(true);
	expect((document.getElementById('ai-address') as HTMLInputElement).value).toBe('localhost:9000');
});

test('getting the models again keeps the state of the key', async () => {
	let finish = () => {};
	await open('Anthropic');
	keychain = new Promise((resolve) => {
		finish = resolve;
	});
	await click('Delete');
	await click('Refresh');
	finish();
	await settle();
	expect(keys.size).toBe(0);
	expect(text()).toContain('Add a key to get models');
});

test('getting the models again keeps a choice that is not saved yet', async () => {
	let finish = (_: boolean) => {};
	saved.services = [local()];
	elsewhere = () =>
		new Promise((resolve) => {
			finish = resolve;
		});
	await open('My model');
	await click('Model: small-model');
	await click('other-model');
	listModels = refuse('request');
	await click('Refresh');
	expect((document.getElementById('ai-model') as HTMLInputElement).value).toBe('other-model');
	finish(false);
	await settle();
	expect(row('local')?.model).toBe('other-model');
});

test('deleting a service deletes only a key that no other service uses', async () => {
	saved.services = [
		entry({}),
		entry({ id: 'copy', name: 'Copy', service_address: 'https://API.anthropic.com:443/' }),
	];
	keys.set(`anthropic|${saved.services[1].service_address}`, 'fake-key');
	await open('Copy');
	await click('Delete this service');
	expect(saved.services).toHaveLength(2);
	expect(text()).not.toContain('Delete it and its key');
	await click('Delete it');
	expect(names()).toEqual(['Anthropic']);
	expect(calls).not.toContain('delete_ai_api_key');

	await click('Settings of Anthropic');
	await click('Delete this service');
	failing.add('set_ai_services');
	await click('Delete it and its key');
	expect(calls).not.toContain('delete_ai_api_key');
	expect(text()).toContain('Unable to save AI settings');
	failing.clear();
	await click('Delete this service');
	await click('Delete it and its key');
	expect(saved.services).toEqual([]);
	expect(keys.has(account(ANTHROPIC))).toBe(false);
});

test('a late answer about the place does not undo a newer choice', async () => {
	let finish = (_: boolean) => {};
	saved.services = [local({ runs_elsewhere: true })];
	elsewhere = () =>
		new Promise((resolve) => {
			finish = resolve;
		});
	await open('My model');
	await click('This Mac');
	await click('Another place');
	finish(false);
	await settle();
	expect(row('local')?.runs_elsewhere).toBe(true);
});

test('a model that turns out to run in another place is moved', async () => {
	saved.services = [local()];
	elsewhere = () => true;
	await open('My model');
	await click('This Mac');
	expect(row('local')?.runs_elsewhere).toBe(true);
	expect(text()).toContain('Your sentences leave this Mac.');
});

test('a model whose place is not known is not used', async () => {
	saved.services = [local()];
	elsewhere = refuse('timeout');
	await open('My model');
	await click('Model: small-model');
	await click('other-model');
	expect(row('local')?.model).toBe('small-model');
	expect(text()).toContain('My model took too long to answer.');
	expect(calls).not.toContain('set_ai_services');

	await enter('ai-address', 'http://localhost:11434');
	expect(row('local')).toMatchObject({ model: '', enabled: false });
});

const answered = (id: string, at = Date.now()): AiServiceState => ({
	id,
	trouble: null,
	answered_at: at,
});
const failed = (id: string, failure: AiTrouble, at = Date.now()): AiServiceState => ({
	id,
	trouble: { failure, at },
	answered_at: null,
});

async function report(...next: AiServiceState[]) {
	states = next;
	await emit('ai-services-reported');
	await settle();
}

test('says which service answers and what is wrong with the one before it', async () => {
	saved.services = [local(), entry({})];
	states = [answered('local')];
	await open();
	expect(text()).toContain('Last answer · just now');
	expect(find('Try now')).toBeUndefined();

	const at = new Date().setHours(15, 4);
	await report(failed('local', 'offline', at), answered('cloud', Date.now() - 5 * 60_000));
	expect(text()).toContain('“My model”: Not running. Harper now uses Anthropic.');
	expect(text()).toContain('Sentences go to Anthropic and may cost money. When it is open,');
	expect(text()).toContain('Not running · 15:04');
	expect(text()).toContain('Last answer · 5 min ago');
	await report(failed('local', 'credentials', new Date(2026, 0, 2, 15, 4).getTime()));
	expect(text()).toContain('Key does not work · 1/2, 15:04');
	expect(text()).toContain('When this is solved, Harper changes back by itself.');

	await click('Try now');
	expect(calls).toContain('retry_ai_services');
	await report(...states);
	expect(text()).toContain('My model → Anthropic');
	expect(text()).not.toContain('Key does not work');
	expect(calls).not.toContain('set_ai_services');
});

test('another local service in use does not hide that the cloud may get sentences', async () => {
	saved.services = [local(), local({ id: 'second', name: 'Second' }), entry({})];
	states = [failed('local', 'timeout')];
	await open();
	expect(text()).toContain('Harper now uses Second.');
	expect(text()).toContain('Sentences may leave this Mac and go to Anthropic.');
	await report(failed('local', 'timeout'), failed('second', 'server'));
	expect(text()).toContain(
		'“My model”: Too slow; “Second”: Has an error. Harper now uses Anthropic',
	);
	await click('Use Anthropic');
	expect(text()).not.toContain('Harper now uses');
	expect(text()).toContain('Harper never changes to the cloud.');
	await report(failed('local', 'timeout'));
	expect(text()).toContain('Harper now uses Second.');
	expect(text()).not.toContain('leave this Mac');
});

test('shows no reports about what is off', async () => {
	saved.services = [local(), entry({})];
	states = [failed('local', 'offline'), answered('cloud')];
	await open();
	await click('Use My model');
	expect(text()).not.toMatch(/Not running|Harper now uses/);
	expect(text()).toContain('Last answer');
	await click('Check grammar with AI');
	expect(text()).not.toContain('Last answer');
});

test('an answer replaces an older failed test', async () => {
	testModel = refuse('offline');
	states = [answered('cloud', 1)];
	await open('Anthropic');
	await click('Test');
	await report();
	await report(answered('cloud', 1));
	expect(text()).toContain('Test failed');
	await report(answered('cloud', Date.now() + 1));
	expect(text()).not.toContain('Test failed');
	expect(text()).toContain('Last answer · just now');
});

test('says that a model was not saved when its settings close too early', async () => {
	saved.services = [local()];
	elsewhere = () => new Promise(() => {});
	await open('My model');
	await click('Model: small-model');
	await click('other-model');
	await click('Settings of My model');
	expect(row('local')?.model).toBe('small-model');
	expect(text()).toContain('The model of My model is still the old one.');
	await click('Settings of My model');
	elsewhere = () => false;
	await click('Model: small-model');
	await click('other-model');
	await click('Settings of My model');
	expect(row('local')?.model).toBe('other-model');
	expect(text()).not.toContain('is still the old one');
});

test('getting the models again does not lose a slow answer about the key', async () => {
	let finish = () => {};
	saved.services = [local()];
	keys.set(`open-ai-compatible|${LOCAL}`, 'fake-key');
	keychain = new Promise((resolve) => {
		finish = resolve;
	});
	await open('My model');
	await click('Refresh');
	finish();
	await settle();
	expect(text()).toContain('Kept in Harper’s own keychain item.');
	expect(text()).toContain('2 models found');
});

test('a custom cloud service with its own address, key and typed model', async () => {
	await open();
	await click('＋ Add a service');
	listModels = refuse('request');
	await enter('ai-new-address', RELAY);
	await click('Connect');
	expect(names()).toEqual(['Anthropic', 'Other service']);
	await enter('ai-key', 'fake-relay-key');
	expect(keys.get(`open-ai-compatible|${RELAY}`)).toBe('fake-relay-key');
	expect(text()).toContain('This service does not list its models.');
	await enter('ai-model', 'my-model');
	await click('Use');
	expect(saved.services[1]).toMatchObject({ service_address: RELAY, model: 'my-model' });
	expect(levels()).toEqual(['Default', 'Low', 'Medium', 'High']);
});

test('a rejected address keeps a typed key away from the old service', async () => {
	keys.clear();
	saved.services = [entry({ name: 'Relay', service_address: RELAY, enabled: false })];
	await open('Relay');
	await enter('ai-address', 'http://192.168.1.5:8000');
	expect((document.getElementById('ai-key') as HTMLInputElement).disabled).toBe(true);
	await enter('ai-key', 'fake-new-key', 'insertFromPaste');
	expect(calls).not.toContain('save_ai_api_key');
	await enter('ai-address', 'https://other.example.com');
	await enter('ai-key', 'fake-new-key', 'insertFromPaste');
	expect([...keys.keys()]).toEqual(['anthropic|https://other.example.com']);
});

test('a typed address survives a quick change of the API type', async () => {
	saved.services = [entry({ name: 'Relay', service_address: RELAY })];
	await open('Relay');
	const input = document.getElementById('ai-address') as HTMLInputElement;
	input.value = 'https://other.example.com';
	input.dispatchEvent(new Event('change', { bubbles: true }));
	await click('OpenAI-compatible');
	expect(row('cloud')).toMatchObject({
		provider: 'open-ai-compatible',
		service_address: 'https://other.example.com',
	});
});

test('a keychain that does not answer is not a wrong address', async () => {
	saved.services = [entry({ name: 'Relay', service_address: RELAY })];
	keys.set(`anthropic|${RELAY}`, 'fake-key');
	await open('Relay');
	failing.add('get_ai_key_configured');
	await enter('ai-address', 'https://other.example.com');
	expect(text()).toContain('Harper could not read the keys');
	expect(text()).not.toContain('Enter a correct address');
	expect(document.getElementById('ai-key')).not.toBeNull();
	expect(button('Use Relay').disabled).toBe(true);
	expect(text()).not.toContain('Key saved');
	expect(row('cloud')).toMatchObject({
		service_address: 'https://other.example.com',
		enabled: false,
	});
});

test('drops a typed key when another service is opened', async () => {
	keys.clear();
	saved.services.push(entry({ id: 'b', name: 'OpenAI', ...service(OPENAI) }));
	await open('Anthropic');
	await enter('ai-key', 'fake-key', 'insertCompositionText');
	await click('Settings of OpenAI');
	expect((document.getElementById('ai-key') as HTMLInputElement).value).toBe('');
	expect(keys.size).toBe(0);
});

test('deleting a shared key turns off every service that needs it', async () => {
	saved.services.push(entry({ id: 'copy', name: 'Copy' }));
	await open('Copy');
	button('Delete').click();
	await settle();
	expect(saved.services.map((item) => item.enabled)).toEqual([false, false]);
	expect(keys.size).toBe(0);
	expect(text()).not.toContain('Key saved');
});

test('a key saved after its service was closed still counts', async () => {
	keys.clear();
	saved.services = [entry({ enabled: false })];
	await open('Anthropic');
	const input = document.getElementById('ai-key') as HTMLInputElement;
	input.value = 'fake-key';
	input.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertFromPaste' }));
	button('Settings of Anthropic').click();
	await settle();
	await click('Use Anthropic');
	expect(row('cloud')?.enabled).toBe(true);
});

test('an old test result is dropped with the model that it was about', async () => {
	await open('Anthropic');
	await click('Test');
	await click('Settings of Anthropic');
	expect(text()).toContain('Test passed');
	await click('Settings of Anthropic');
	await click('Low');
	expect(text()).not.toContain('Test passed');
});

test('replacing and deleting a key', async () => {
	listModels = refuse('credentials');
	await open('Anthropic');
	expect(text()).toContain('Anthropic did not accept this key.');
	listModels = () => [HAIKU];
	await click('Replace');
	await enter('ai-key', 'second-fake-key');
	expect(keys.get(account(ANTHROPIC))).toBe('second-fake-key');
	expect(text()).toContain('1 model found');
	button('Delete').click();
	await settle();
	expect(keys.size).toBe(0);
	expect(row('cloud')?.enabled).toBe(false);
	expect(text()).toContain('Add a key first');
	expect(button('Test').disabled).toBe(true);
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
	await open('Anthropic');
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

test('drops the answers about a service that was closed', async () => {
	let finish = (_: AiModel[]) => {};
	saved.services.push(entry({ id: 'copy', name: 'Copy', model: 'plain-model' }));
	listModels = () =>
		new Promise<AiModel[]>((resolve) => {
			finish = resolve;
		});
	await open('Anthropic');
	const late = finish;
	listModels = refuse('offline');
	await click('Settings of Copy');
	late([HAIKU]);
	await settle();
	expect(text()).not.toContain('model found');
	expect(text()).toContain('Harper could not reach Copy.');
});

test('a failed list does not change the model', async () => {
	listModels = refuse('offline');
	await open('Anthropic');
	expect(text()).toContain('Harper could not reach Anthropic.');
	expect(text()).toContain('Your model has not changed.');
	expect(calls).not.toContain('set_ai_services');
	listModels = () => [HAIKU];
	await click('Try again');
	expect(text()).toContain('1 model found');
});

test('messages about a local service use its own name', async () => {
	saved.services = [local()];
	await open('My model');
	for (const [reason, message] of [
		['offline', 'Harper could not find My model. Open it, then try again.'],
		['timeout', 'My model took too long to answer. Try again, or choose a smaller model.'],
		['server', 'This Mac may not have enough free memory.'],
		['request', 'My model rejected the request.'],
	]) {
		testModel = refuse(reason);
		await click('Test');
		expect(text()).toContain(message);
		expect(text()).toContain('Test failed');
	}
	listModels = refuse('response');
	await click('Refresh');
	expect(text()).toContain('No models found.');
	await enter('ai-model', 'typed-model');
	await click('Use');
	expect(row('local')?.model).toBe('typed-model');
});

test('saves a level, and drops it with a model that does not have it', async () => {
	await open('Anthropic');
	await click('Low');
	expect(row('cloud')?.level).toBe('low');
	await click('Model: claude-haiku-5-5');
	await click('plain-model');
	expect(row('cloud')).toEqual(entry({ model: 'plain-model' }));
	expect(text()).toContain('This model has no thinking levels.');
});

test('a refused level goes back to the default', async () => {
	saved.services = [entry({ level: 'high' })];
	testModel = () => ({ milliseconds: 1400, level_rejected: true });
	await open('Anthropic');
	await click('Test');
	expect(text()).toContain('Works · 1.4 s');
	expect(text()).toContain('Test passed');
	expect(text()).toContain('claude-haiku-5-5 does not accept High.');
	expect(row('cloud')?.level).toBeUndefined();
	await click('Low');
	expect(text()).not.toContain('Test passed');
});

test('a late test does not change a newer level', async () => {
	let finish = (_: unknown) => {};
	testModel = () =>
		new Promise((resolve) => {
			finish = resolve;
		});
	await open('Anthropic');
	await click('Test');
	await click('High');
	finish({ milliseconds: 1400, level_rejected: true });
	await settle();
	expect(row('cloud')?.level).toBe('high');
	expect(text()).not.toContain('Works');
});

test('shows no controls when the settings cannot be read', async () => {
	failing.add('get_ai_services');
	await open();
	expect(text()).toContain('Unable to load AI settings');
	expect(document.querySelector('button')).toBeNull();
});

test('goes back to the written settings when quick changes fail', async () => {
	await open('Anthropic');
	failing.add('set_ai_services');
	button('Low').click();
	button('High').click();
	await settle();
	expect(text()).toContain('Unable to save AI settings');
	expect(button('Default').getAttribute('aria-pressed')).toBe('true');
	failing.clear();
	await click('Check grammar with AI');
	expect(saved).toEqual({ enabled: false, services: [entry({})] });
});

test('a page that is opened again shows a change that was still being saved', async () => {
	let finish = () => {};
	saved.services = [entry({ enabled: false })];
	await open();
	waiting = new Promise((resolve) => {
		finish = resolve;
	});
	await click('Use Anthropic');
	if (page) await unmount(page);
	await open();
	expect(text()).not.toContain('No service is on.');
	finish();
	await settle();
	expect(text()).toContain('Sentences leave this Mac and go to Anthropic.');
});

test('a change right after a failed one is kept', async () => {
	await open('Anthropic');
	failing.add('set_ai_services');
	button('Low').click();
	await Promise.resolve();
	await Promise.resolve();
	failing.clear();
	button('High').click();
	await settle();
	expect(row('cloud')?.level).toBe('high');
	expect(button('High').getAttribute('aria-pressed')).toBe('true');
	expect(text()).not.toContain('Unable to save');
});

test('a deletion that a newer change saves also deletes the key', async () => {
	saved.services.push(entry({ id: 'other', name: 'Other', ...service(OPENAI) }));
	await open('Anthropic');
	await click('Delete this service');
	failing.add('set_ai_services');
	button('Delete it and its key').click();
	await Promise.resolve();
	await Promise.resolve();
	failing.clear();
	button('Check grammar with AI').click();
	await settle();
	expect(names()).toEqual(['Other']);
	expect(keys.size).toBe(0);
	expect(text()).not.toContain('Unable to save');
});

test('does not claim that a refused level was changed when saving fails', async () => {
	saved.services = [entry({ level: 'high' })];
	testModel = () => ({ milliseconds: 1400, level_rejected: true });
	await open('Anthropic');
	failing.add('set_ai_services');
	await click('Test');
	expect(text()).toContain('Unable to save AI settings');
	expect(text()).not.toContain('changed it back');
	expect(button('High').getAttribute('aria-pressed')).toBe('true');
});

test('a local service can still need a key', async () => {
	saved.services = [local()];
	keys.set(`open-ai-compatible|${LOCAL}`, 'old-fake-key');
	listModels = refuse('credentials');
	await open('My model');
	expect(text()).toContain('My model did not accept this key.');
	await click('Delete');
	expect(keys.has(`open-ai-compatible|${LOCAL}`)).toBe(false);
	expect(row('local')?.enabled).toBe(true);
	expect(text()).toContain('My model needs a key.');
	listModels = () => [SMALL];
	await enter('ai-key', 'new-fake-key', 'insertFromPaste');
	expect(keys.get(`open-ai-compatible|${LOCAL}`)).toBe('new-fake-key');
	expect(text()).toContain('1 model found');
});

test('the Enter key of an input method chooses nothing', async () => {
	await open('Anthropic');
	await click('Model: claude-haiku-5-5');
	const search = document.querySelector('[role=combobox]') as HTMLInputElement;
	const press = (init: KeyboardEventInit) =>
		search.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, ...init }));
	press({ key: 'ArrowDown' });
	press({ keyCode: 229 });
	await settle();
	expect(row('cloud')?.model).toBe(HAIKU.id);
	press({});
	await settle();
	expect(row('cloud')?.model).toBe('plain-model');
});

function service({ provider, service_address }: AiService) {
	return { provider, service_address };
}
