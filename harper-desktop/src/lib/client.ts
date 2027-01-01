import { invoke } from '@tauri-apps/api/core';
import { disable, isEnabled } from '@tauri-apps/plugin-autostart';
import type {
	Dialect,
	LintConfig,
	Linter,
	LocalLinter as LocalLinterType,
	StructuredLintConfig,
} from 'harper.js';

type RustDialect = 'American' | 'British' | 'Australian' | 'Canadian' | 'Indian';

const DialectValue = {
	American: 0,
	British: 1,
	Australian: 2,
	Canadian: 3,
	Indian: 4,
} as const;

const ACCESSIBILITY_PERMISSION_TIMEOUT_MS = 6_000;

let configLinterPromise: Promise<LocalLinterType> | null = null;

function getConfigLinter(): Promise<LocalLinterType> {
	configLinterPromise ??= Promise.all([
		import('harper.js'),
		import('harper.js/slimBinaryInlined'),
	]).then(
		([{ LocalLinter }, { slimBinaryInlined }]) => new LocalLinter({ binary: slimBinaryInlined }),
	);

	return configLinterPromise;
}

/** Persisted pack metadata and original archive, shared with Rust and the highlighter. */
export interface InstalledWeirpack {
	id: string;
	name: string;
	filename: string;
	version: string;
	size: number;
	ruleCount: number;
	addedAt: number;
	enabled: boolean;
	bytesBase64: string;
}

export interface InputSource {
	id: string;
	name: string;
}

export interface Integration {
	bundle_id: string;
	enabled: boolean;
	ai_enabled: boolean;
	display_name: string;
}

export type AiProvider = 'anthropic' | 'open-ai-compatible';

export interface AiService {
	provider: AiProvider;
	service_address: string;
}

export interface AiChoice {
	model: string;
	/** How much the model thinks. Without it, the service decides. */
	level?: string;
}

export interface AiSettings extends AiService, AiChoice {
	enabled: boolean;
}

/** One service of the list. Harper tries them in order. */
export interface AiServiceEntry extends AiSettings {
	id: string;
	name: string;
	/** The user or the server says that the model is not on this computer. */
	runs_elsewhere: boolean;
	/** Whether the text stays on this computer, as far as Harper can tell. */
	local: boolean;
}

export interface AiServices {
	/** The switch for all AI checking. */
	enabled: boolean;
	/** Local services come first. */
	services: AiServiceEntry[];
}

/** A server that answers on this computer. */
export interface FoundAiService {
	service_address: string;
	/** `null` when it needs a key first. */
	models: number | null;
}

export interface AiModel {
	id: string;
	name: string | null;
	/** Lowest first. `null` when unknown, empty when the model has none. */
	levels: string[] | null;
}

export interface AiTestResult {
	milliseconds: number;
	level_rejected: boolean;
}

/** Why a call to an AI service failed. */
export type AiFailure =
	| 'address'
	| 'credentials'
	| 'permission'
	| 'request'
	| 'rate-limit'
	| 'offline'
	| 'timeout'
	| 'response'
	| 'server';

/** What the last checks showed about a service that is on. Times are in milliseconds since 1970. */
export interface AiServiceState {
	id: string;
	/** Why Harper uses another service for now. */
	trouble: { failure: AiTrouble; at: number } | null;
	/** Only for the service that gave the last answer. */
	answered_at: number | null;
}

export type AiTrouble =
	| Exclude<AiFailure, 'address'>
	| 'not-found'
	| 'balance'
	| 'paused'
	| 'elsewhere';

const serviceArgs = (service: AiService) => ({
	provider: service.provider,
	serviceAddress: service.service_address,
});

export interface AppSearchResult {
	name: string;
	bundle_id: string;
}

export type OnboardingState =
	| 'welcome'
	| 'accessibility'
	| 'integration'
	| 'test-drive'
	| 'ready'
	| 'complete';

export type UiLanguage = 'en' | 'zh';

export type AccessibilityPermissionStatus = 'Granted' | 'NotGranted' | 'Unsupported';

/** Serializable Rust updater outcome; an installed update may still require a restart. */
export interface UpdateResult {
	status: 'up-to-date' | 'updated' | 'error';
	currentVersion: string | null;
	latestVersion: string | null;
	message: string;
	error: string | null;
}

/** Provides an easy-to-use interface for interacting with the main Rust Tauri process.
 * Relevant because that is where the canonical state is stored. */
export class Client {
	static getInputSources(): Promise<InputSource[]> {
		return invoke('get_input_sources');
	}

	static getInputSourceIds(): Promise<string[]> {
		return invoke('get_input_source_ids');
	}

	static setInputSourceIds(ids: string[]): Promise<void> {
		return invoke('set_input_source_ids', { ids });
	}

	/** Rebuild the editor engine from canonical settings. A fresh engine removes disabled pack rules and words. */
	static async createEditorLinter(): Promise<Linter> {
		const [{ WorkerLinter }, { slimBinaryInlined }, packs, dialect, words, config, ignoredLints] =
			await Promise.all([
				import('harper.js'),
				import('harper.js/slimBinaryInlined'),
				Client.getWeirpacks(),
				Client.getDialect(),
				Client.getDictionary(),
				Client.getLintConfig(),
				invoke<string>('get_ignored_lints'),
			]);
		const linter = new WorkerLinter({ binary: slimBinaryInlined, dialect });
		try {
			await linter.setup();
			await linter.importWords(words);
			await linter.importIgnoredLints(ignoredLints);
			for (const pack of packs.filter((pack) => pack.enabled)) {
				const bytes = Uint8Array.from(atob(pack.bytesBase64), (character) =>
					character.charCodeAt(0),
				);
				const failures = await linter.loadWeirpackFromBytes(bytes);
				if (failures && Object.keys(failures).length)
					throw new Error(`Tests failed in ${pack.name}.`);
			}
			await linter.setLintConfig({
				...(await linter.getLintConfig()),
				...Object.fromEntries(Object.entries(config).filter(([, value]) => value != null)),
			});
			Client.saveIgnoredLintsOf(linter);
			return linter;
		} catch (error) {
			await linter.dispose();
			throw error;
		}
	}

	static async getWeirpacks(): Promise<InstalledWeirpack[]> {
		return invoke('get_weirpacks');
	}

	/** Rust validates rules, tests, and dictionaries before saving and notifying open editors. */
	static async installWeirpack(filename: string, bytes: Uint8Array): Promise<void> {
		await invoke('install_weirpack', { filename, bytes: Array.from(bytes) });
	}

	static async removeWeirpack(id: string): Promise<void> {
		await invoke('remove_weirpack', { id });
	}

	static async updateWeirpack(
		id: string,
		patch: { name?: string; enabled?: boolean },
	): Promise<void> {
		await invoke('update_weirpack', { id, ...patch });
	}

	static async getLintConfig(): Promise<LintConfig> {
		return await invoke<LintConfig>('get_lint_config');
	}

	static async getDefaultLintConfig(): Promise<LintConfig> {
		const configLinter = await getConfigLinter();

		return JSON.parse(await configLinter.getDefaultLintConfigAsJSON()) as LintConfig;
	}

	static async getStructuredLintConfig(): Promise<StructuredLintConfig> {
		const configLinter = await getConfigLinter();

		await configLinter.setLintConfigWithJSON(JSON.stringify(await Client.getLintConfig()));

		return JSON.parse(await configLinter.getStructuredLintConfigJSON()) as StructuredLintConfig;
	}

	static async getDialect(): Promise<Dialect> {
		return rustDialectToDialect(await invoke<RustDialect>('get_dialect'));
	}

	static async setDialect(dialect: Dialect): Promise<void> {
		await invoke('set_dialect', { dialect: dialectToRustDialect(dialect) });
	}

	static async getDebounceMs(): Promise<number> {
		return await invoke<number>('get_debounce_ms');
	}

	static async setDebounceMs(debounceMs: number): Promise<void> {
		await invoke('set_debounce_ms', { debounceMs });
	}

	/** Check if the app is configured to auto update. */
	static async getAutoUpdate(): Promise<boolean> {
		return await invoke<boolean>('get_auto_update');
	}

	/** Configure the app to auto update. */
	static async setAutoUpdate(autoUpdate: boolean): Promise<void> {
		await invoke('set_auto_update', { autoUpdate });
	}

	static async getCurrentVersion(): Promise<string> {
		return await invoke<string>('get_current_version');
	}

	static async getLatestVersion(): Promise<string> {
		return await invoke<string>('get_latest_version');
	}

	static async updateToLatest(): Promise<UpdateResult> {
		return await invoke<UpdateResult>('update_to_latest');
	}

	static async restartHarper(): Promise<void> {
		await invoke('restart_harper');
	}

	static async getOnboardingState(): Promise<OnboardingState> {
		return await invoke<OnboardingState>('get_onboarding_state');
	}

	static async setOnboardingState(onboardingState: OnboardingState): Promise<void> {
		await invoke('set_onboarding_state', { onboardingState });
	}

	static async getLaunchAtStartup(): Promise<boolean> {
		return await isEnabled();
	}

	static async setLaunchAtStartup(enabled: boolean): Promise<void> {
		if (enabled) {
			await invoke('enable_launch_at_login');
		} else {
			await disable();
		}
	}

	static async setLintConfig(lintConfig: LintConfig): Promise<void> {
		await invoke('set_lint_config', { lintConfig });
	}

	static async getDictionary(): Promise<string[]> {
		return await invoke<string[]>('get_dictionary');
	}

	static async setDictionary(words: string[]): Promise<void> {
		await invoke('set_dictionary', { words });
	}

	static async disableRule(ruleName: string): Promise<LintConfig> {
		const lintConfig = await Client.getLintConfig();
		lintConfig[ruleName] = false;

		await Client.setLintConfig(lintConfig);

		return lintConfig;
	}

	/** The editor ignores problems only in its own engine, so save them for other apps and later. */
	private static saveIgnoredLintsOf(linter: Linter): void {
		const save = async () => {
			await invoke('ignore_lint', { ignoredLints: await linter.exportIgnoredLints() });
		};
		const ignoreLints = linter.ignoreLints.bind(linter);
		linter.ignoreLints = async (source, lints) => {
			await ignoreLints(source, lints);
			await save();
		};
		const ignoreLintHash = linter.ignoreLintHash.bind(linter);
		linter.ignoreLintHash = async (hash) => {
			await ignoreLintHash(hash);
			await save();
		};
	}

	static async addToDictionary(word: string): Promise<void> {
		await invoke('add_to_dictionary', { word });
	}

	static async getIntegrations(): Promise<Integration[]> {
		return await invoke<Integration[]>('get_integrations');
	}

	static async getAiServices(): Promise<AiServices> {
		return await invoke<AiServices>('get_ai_services');
	}

	/** Returns the list as it was saved, with local services first. */
	static async setAiServices(value: AiServices): Promise<AiServices> {
		return await invoke<AiServices>('set_ai_services', { ...value });
	}

	static async getAiServiceStates(): Promise<AiServiceState[]> {
		return await invoke<AiServiceState[]>('get_ai_service_states');
	}

	/** Ends the pause of every service that failed. */
	static async retryAiServices(): Promise<void> {
		await invoke('retry_ai_services');
	}

	/** Asks the usual ports of this computer for their models. Sends no text and no key. */
	static async findLocalAiServices(): Promise<FoundAiService[]> {
		return await invoke<FoundAiService[]>('find_local_ai_services');
	}

	/** Whether a server on this computer passes the text on to another one. Rejects if it gave no answer. */
	static async aiRunsElsewhere(service: AiService, model: string): Promise<boolean> {
		return await invoke<boolean>('ai_runs_elsewhere', { ...serviceArgs(service), model });
	}

	static async getAiKeyConfigured(service: AiService): Promise<boolean> {
		return await invoke<boolean>('get_ai_key_configured', serviceArgs(service));
	}

	static async saveAiApiKey(apiKey: string, service: AiService): Promise<void> {
		await invoke('save_ai_api_key', { apiKey, ...serviceArgs(service) });
	}

	static async deleteAiApiKey(service: AiService): Promise<void> {
		await invoke('delete_ai_api_key', serviceArgs(service));
	}

	/** The model and level last used with a service. */
	static async getAiChoice(service: AiService): Promise<AiChoice | null> {
		return await invoke<AiChoice | null>('get_ai_choice', serviceArgs(service));
	}

	/** Sends no text. Rejects with an `AiFailure`, like the other calls to a service. */
	static async listAiModels(service: AiService): Promise<AiModel[]> {
		return await invoke<AiModel[]>('list_ai_models', serviceArgs(service));
	}

	/** The levels of a model on this computer, whose model list does not name them. */
	static async getLocalAiLevels(service: AiService, model: string): Promise<string[] | null> {
		return await invoke<string[] | null>('get_local_ai_levels', {
			...serviceArgs(service),
			model,
		});
	}

	/** Checks one sample sentence, never the user's own text. */
	static async testAiModel(service: AiService, choice: AiChoice): Promise<AiTestResult> {
		return await invoke<AiTestResult>('test_ai_model', { ...serviceArgs(service), ...choice });
	}

	static async getAutoEnableNewApps(): Promise<boolean> {
		return await invoke<boolean>('get_auto_enable_new_apps');
	}

	static async setAutoEnableNewApps(autoEnableNewApps: boolean): Promise<void> {
		await invoke('set_auto_enable_new_apps', { autoEnableNewApps });
	}

	static async getUiLanguage(): Promise<UiLanguage> {
		return await invoke<UiLanguage>('get_ui_language');
	}

	static async setUiLanguage(uiLanguage: UiLanguage): Promise<void> {
		await invoke('set_ui_language', { uiLanguage });
	}

	static async addIntegration(bundleId: string): Promise<void> {
		await invoke('add_integration', { bundleId });
	}

	static async removeIntegration(bundleId: string): Promise<void> {
		await invoke('remove_integration', { bundleId });
	}

	static async setIntegrationEnabled(bundleId: string, enabled: boolean): Promise<void> {
		await invoke('set_integration_enabled', { bundleId, enabled });
	}

	static async setIntegrationAiEnabled(bundleId: string, enabled: boolean): Promise<void> {
		await invoke('set_integration_ai_enabled', { bundleId, enabled });
	}

	static async getApplicationIconDataUrl(bundleId: string): Promise<string> {
		return await invoke<string>('get_application_icon_data_url', { bundleId });
	}

	static async searchApps(query: string): Promise<AppSearchResult[]> {
		return await invoke<AppSearchResult[]>('search_apps', { query });
	}

	static async launchApp(bundleId: string): Promise<void> {
		await invoke('launch_app', { bundleId });
	}

	static async getAccessibilityPermissionStatus(): Promise<AccessibilityPermissionStatus> {
		return await withTimeout(
			invoke<AccessibilityPermissionStatus>('get_accessibility_permission_status'),
			ACCESSIBILITY_PERMISSION_TIMEOUT_MS,
			'Accessibility permission check timed out',
		);
	}

	static async requestAccessibilityPermission(): Promise<AccessibilityPermissionStatus> {
		return await withTimeout(
			invoke<AccessibilityPermissionStatus>('request_accessibility_permission'),
			ACCESSIBILITY_PERMISSION_TIMEOUT_MS,
			'Accessibility permission request timed out',
		);
	}

	static async startHighlighterService(): Promise<boolean> {
		return await invoke<boolean>('start_highlighter_service');
	}

	static async stopHighlighterService(): Promise<boolean> {
		return await invoke<boolean>('stop_highlighter_service');
	}
}

async function withTimeout<T>(promise: Promise<T>, timeoutMs: number, message: string): Promise<T> {
	let timeoutId: ReturnType<typeof setTimeout> | undefined;

	const timeout = new Promise<never>((_, reject) => {
		timeoutId = setTimeout(() => reject(new Error(message)), timeoutMs);
	});

	try {
		return await Promise.race([promise, timeout]);
	} finally {
		if (timeoutId) {
			clearTimeout(timeoutId);
		}
	}
}

function rustDialectToDialect(dialect: RustDialect): Dialect {
	switch (dialect) {
		case 'British':
			return DialectValue.British as Dialect;
		case 'Australian':
			return DialectValue.Australian as Dialect;
		case 'Canadian':
			return DialectValue.Canadian as Dialect;
		case 'Indian':
			return DialectValue.Indian as Dialect;
		default:
			return DialectValue.American as Dialect;
	}
}

function dialectToRustDialect(dialect: Dialect): RustDialect {
	switch (dialect) {
		case DialectValue.British:
			return 'British';
		case DialectValue.Australian:
			return 'Australian';
		case DialectValue.Canadian:
			return 'Canadian';
		case DialectValue.Indian:
			return 'Indian';
		default:
			return 'American';
	}
}
