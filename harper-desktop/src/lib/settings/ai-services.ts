import type { AiService, AiServiceEntry } from '$lib/client';

/** An AI service that Harper knows. Servers on this computer are named by the user. Addresses from Lantern aiPresets.ts (MIT, see LICENSE-Lantern). */
export interface AiPreset extends AiService {
	id: string;
	name: string;
	/** Where to get a key. A service on this computer needs none. */
	keyPage?: string;
}

/** The services of other companies. */
export const CLOUD_PRESETS: (AiPreset & { keyPage: string })[] = [
	{
		id: 'anthropic',
		name: 'Anthropic',
		provider: 'anthropic',
		service_address: 'https://api.anthropic.com',
		keyPage: 'https://console.anthropic.com/settings/keys',
	},
	{
		id: 'openai',
		name: 'OpenAI',
		provider: 'open-ai-compatible',
		service_address: 'https://api.openai.com',
		keyPage: 'https://platform.openai.com/api-keys',
	},
	{
		id: 'deepseek',
		name: 'DeepSeek',
		provider: 'open-ai-compatible',
		service_address: 'https://api.deepseek.com',
		keyPage: 'https://platform.deepseek.com/api_keys',
	},
];

export const AI_PRESETS: AiPreset[] = [
	...CLOUD_PRESETS,
	{
		id: 'ollama',
		name: 'Ollama',
		provider: 'open-ai-compatible',
		service_address: 'http://localhost:11434',
	},
	{
		id: 'lm-studio',
		name: 'LM Studio',
		provider: 'open-ai-compatible',
		service_address: 'http://localhost:1234',
	},
];

export const CUSTOM = 'custom';

const CUSTOM_STORAGE = 'harper-custom-ai-service';

/** Whether both use the same key, as `Service::account` decides. */
export function sharesKey(a: AiService, b: AiService) {
	const address = ({ service_address }: AiService) => {
		try {
			return new URL(service_address.trim()).href.replace(/\/+$/, '');
		} catch {
			return service_address;
		}
	};
	return a.provider === b.provider && address(a) === address(b);
}

export function sameService(a: AiService, b: AiService) {
	const address = (service: AiService) => service.service_address.replace(/\/+$/, '');
	return a.provider === b.provider && address(a) === address(b);
}

export function cloudPresetOf(service: AiService) {
	return CLOUD_PRESETS.find((preset) => sharesKey(preset, service));
}

export function presetOf(service: AiService) {
	return AI_PRESETS.find((preset) => sameService(preset, service));
}

/** Whether requests go to this computer. The server may still pass them on. */
export function isLocal(service: AiService) {
	try {
		const { hostname } = new URL(service.service_address);
		return /^(localhost|127(\.\d+){3}|\[::1\])$/.test(hostname);
	} catch {
		return false;
	}
}

/** The name of a service in messages. */
export function serviceName(service: AiService) {
	const preset = presetOf(service);
	if (preset) return preset.name;
	try {
		return new URL(service.service_address).host;
	} catch {
		return service.service_address;
	}
}

/** The custom service shown last, so that its address survives a look at another service. */
export function lastCustomService(): AiService {
	try {
		const stored = JSON.parse(localStorage.getItem(CUSTOM_STORAGE) ?? '');
		if (typeof stored.service_address === 'string' && stored.provider) return stored;
	} catch {
		// Nothing usable was stored.
	}
	return { provider: 'open-ai-compatible', service_address: '' };
}

export function rememberCustomService({ provider, service_address }: AiService) {
	localStorage.setItem(CUSTOM_STORAGE, JSON.stringify({ provider, service_address }));
}

/** Whether a key press belongs to an input method. WebKit sends 229 for the one that ends it. */
export const isComposing = (event: KeyboardEvent) => event.isComposing || event.keyCode === 229;

/** The name of a model without the date at its end. */
export const undated = (model: string) => model.replace(/-(\d{8}|\d{4}-\d{2}-\d{2})$/, '');

/** Whether Harper can use a service. `hasKey` is about its saved key. */
export const canUse = (entry: AiServiceEntry, hasKey = false) =>
	Boolean(entry.model && entry.service_address) && (hasKey || isLocal(entry));
