<script lang="ts">
import { openUrl } from '@tauri-apps/plugin-opener';
import { Button, Input, SettingRow, Toggle } from 'components';
import { onMount } from 'svelte';
import {
	type AiChoice,
	type AiFailure,
	type AiModel,
	type AiService,
	type AiSettings,
	Client,
} from '$lib/client';
import { t, uiLanguage } from '$lib/i18n';
import {
	AI_PRESETS,
	type AiPreset,
	CUSTOM,
	isComposing,
	isLocal,
	lastCustomService,
	presetOf,
	rememberCustomService,
	sameService,
	serviceName,
	undated,
} from '../ai-services';
import AiModelPicker from '../components/AiModelPicker.svelte';

/** What Harper uses. */
let saved: AiSettings;
/** What was last written, to return to when a change cannot be saved. */
let written: AiSettings;
/** What the page shows. Harper starts to use it once it has a key and a model. */
let shown: AiService;
let tile = '';
let keys: Record<string, boolean> = {};
let loaded = false;
let error = '';

let apiKey = '';
let replacing = false;
let savingKey = false;

let models: AiModel[] = [];
let fetching = false;
let failure: AiFailure | null = null;
let fetchedAt = 0;
let now = 0;
let manual = false;
let typedModel = '';
/** The levels of the shown model, or `null` if nobody says what they are. */
let levels: string[] | null = null;
let rejectedLevel = '';

let testing = false;
let testFailure: AiFailure | null = null;
let testSeconds = '';

/** Changes with the shown service, key or model. An answer to an older question is dropped. */
let question = Symbol();
let testQuestion = Symbol();
/** Keeps quick changes in order. */
let lastWrite: Promise<void> = Promise.resolve();

$: inUse = loaded && sameService(shown, saved);
$: model = inUse ? saved.model : '';
$: level = (inUse && saved.level) || '';
$: shownName = shown ? serviceName(shown) : '';
$: hasKey = tile === CUSTOM ? keys[CUSTOM] : keys[tile];
$: local = shown ? isLocal(shown) : false;
$: ready = hasKey || local;
$: keyRefused = failure === 'credentials';
$: noList = failure === 'request' || (failure === 'response' && tile === CUSTOM);
$: typing = manual || noList;
$: unlisted =
	models.length > 0 && model && !models.some(({ id }) => id === model || undated(id) === model);
$: options = [...new Set(['', ...(levels ?? ['low', 'medium', 'high']), level])];
$: recommended = levels?.includes('low') ? 'low' : levels?.includes('on') ? 'none' : '';
$: levelNames = {
	// The rules page translates “Default” in another way.
	'': $uiLanguage === 'zh' ? '跟随默认' : 'Default',
	none: $t('Off'),
	on: $t('On'),
	minimal: $t('Minimal'),
	low: $t('Low'),
	medium: $t('Medium'),
	high: $t('High'),
	xhigh: $t('Extra high'),
	max: $t('Max'),
} as Record<string, string>;
$: minutes = Math.floor((now - fetchedAt) / 60_000);
$: failureTexts = {
	address: $t('Enter a correct address. Use HTTPS, or HTTP for a service on this Mac.'),
	credentials: $t('{name} did not accept this key. Use another key.', { name: shownName }),
	permission: $t('{name} denied access. Check that your account can use this model.', {
		name: shownName,
	}),
	request: $t('{name} rejected the request. Check the address and the model name.', {
		name: shownName,
	}),
	'rate-limit': $t('You reached a limit of {name}. Try again later, or check your balance.', {
		name: shownName,
	}),
	offline: $t('Harper could not reach {name}. Check your network.', { name: shownName }),
	timeout: $t('{name} took too long to answer. Try again later.', { name: shownName }),
	response: $t('Harper could not read the answer of {name}. Try another model.', {
		name: shownName,
	}),
	server: $t('{name} is not working now. Try again later.', { name: shownName }),
} as Record<AiFailure, string>;

onMount(() => {
	void load();
	const timer = setInterval(() => {
		now = Date.now();
	}, 30_000);
	return () => {
		clearInterval(timer);
		question = Symbol();
		testQuestion = Symbol();
	};
});

async function load() {
	error = '';
	try {
		saved = written = await Client.getAiSettings();
	} catch (reason) {
		// Show no controls: saving now would overwrite the real settings.
		error = $t('Unable to load AI settings: {error}', { error: reason });
		return;
	}
	loaded = true;
	const current = presetOf(saved);
	for (const preset of AI_PRESETS) {
		if (preset.keyPage && preset !== current) void loadKey(preset.id, preset);
	}
	await show(current?.id ?? CUSTOM, saved);
}

async function loadKey(id: string, service: AiService) {
	try {
		const configured = await Client.getAiKeyConfigured(service);
		if (id !== CUSTOM || sameService(service, shown)) keys[id] = configured;
	} catch {
		error = $t('Harper could not read the keys in its keychain item.');
	}
}

function selectTile(id: string, preset?: AiPreset) {
	if (tile !== id) void show(id, preset ?? lastCustomService());
}

async function show(id: string, service: AiService) {
	const { provider, service_address } = service;
	tile = id;
	shown = { provider, service_address };
	apiKey = '';
	replacing = false;
	manual = false;
	error = '';
	const asked = reset();
	if (id === CUSTOM) keys[CUSTOM] = false;
	if (!service_address) return;
	let choice: AiChoice | null;
	try {
		choice = await Client.getAiChoice(shown);
	} catch {
		if (question === asked) failure = 'address';
		return;
	}
	if (question !== asked) return;
	// Only now: a rejected address may contain a secret.
	if (id === CUSTOM) rememberCustomService(shown);
	await loadKey(id, shown);
	if (question !== asked || !(keys[id] || isLocal(shown))) return;
	if (choice && !sameService(shown, saved)) {
		await save({ ...shown, ...choice, enabled: saved.enabled });
	}
	if (question === asked) await fetchModels();
}

/** Forgets what was known about the shown service. */
function reset() {
	models = [];
	levels = null;
	failure = null;
	fetching = false;
	rejectedLevel = '';
	clearTest();
	question = Symbol();
	return question;
}

function clearTest() {
	testQuestion = Symbol();
	testing = false;
	testFailure = null;
	testSeconds = '';
}

async function save(next: AiSettings) {
	saved = next;
	error = '';
	clearTest();
	const write = lastWrite.then(() => Client.setAiSettings(next));
	lastWrite = write.catch(() => {});
	try {
		await write;
		written = next;
		return true;
	} catch (reason) {
		if (saved === next) saved = written;
		error = $t('Unable to save AI settings: {error}', { error: reason });
		return false;
	}
}

async function fetchModels() {
	const asked = reset();
	fetching = true;
	try {
		const list = await Client.listAiModels(shown);
		if (question !== asked) return;
		models = list;
		fetchedAt = now = Date.now();
	} catch (reason) {
		if (question !== asked) return;
		failure = reason as AiFailure;
		typedModel = model;
	}
	fetching = false;
	await loadLevels();
}

async function loadLevels() {
	const asked = question;
	const current = sameService(shown, saved) ? saved.model : '';
	levels = models.find(({ id }) => id === current || undated(id) === current)?.levels ?? null;
	if (levels || !current || !isLocal(shown)) return;
	const known = await Client.getLocalAiLevels(shown, current).catch(() => null);
	if (question === asked && saved.model === current) levels = known;
}

async function chooseModel(id: string) {
	const next = id.trim();
	if (!next) return;
	manual = false;
	typedModel = next;
	rejectedLevel = '';
	const kept = models.find((model) => model.id === next)?.levels?.includes(level);
	await save({
		...shown,
		model: next,
		level: next === model || kept ? level || undefined : undefined,
		enabled: saved.enabled,
	});
	await loadLevels();
}

async function chooseLevel(next: string) {
	rejectedLevel = '';
	await save({ ...saved, level: next || undefined });
}

function typeModel() {
	typedModel = model;
	manual = true;
}

async function saveKey() {
	const key = apiKey.trim();
	if (!key || savingKey) return;
	const service = shown;
	const id = tile;
	savingKey = true;
	error = '';
	try {
		await Client.saveAiApiKey(key, service);
		if (shown !== service) {
			if (id !== CUSTOM) keys[id] = true;
			return;
		}
		apiKey = '';
		replacing = false;
		keys[id] = true;
	} catch (reason) {
		if (shown === service) error = $t('Unable to save the key: {error}', { error: reason });
		return;
	} finally {
		savingKey = false;
	}
	await show(id, service);
}

async function deleteKey() {
	const service = shown;
	const id = tile;
	error = '';
	try {
		await Client.deleteAiApiKey(service);
	} catch (reason) {
		error = $t('Unable to delete the key: {error}', { error: reason });
		return;
	}
	if (id !== CUSTOM || shown === service) keys[id] = false;
	if (shown !== service) return;
	if (isLocal(service)) await fetchModels();
	else reset();
}

function changeCustom(change: Partial<AiService>) {
	const next = { ...shown, ...change };
	next.service_address = next.service_address.trim();
	if (sameService(next, shown)) return;
	void show(CUSTOM, next);
}

async function test() {
	clearTest();
	const asked = testQuestion;
	const tried = level;
	testing = true;
	try {
		const result = await Client.testAiModel(shown, { model, level: tried || undefined });
		if (testQuestion !== asked) return;
		if (result.level_rejected) {
			const saving = save({ ...saved, level: undefined });
			const current = testQuestion;
			if (!(await saving) || testQuestion !== current) return;
			rejectedLevel = tried;
		}
		testSeconds = (result.milliseconds / 1000).toFixed(1);
	} catch (reason) {
		if (testQuestion === asked) testFailure = reason as AiFailure;
	}
	testing = false;
}
</script>

<section class="ai-page">
	{#if loaded}
		<SettingRow>
			<h2>{$t('Check grammar with AI')}</h2>
			<p>{$t('Harper sends sentences to this service only while you use a selected input source.')}</p>
			<Toggle
				slot="control"
				appearance="settings"
				checked={saved.enabled}
				aria-label={$t('Check grammar with AI')}
				on:click={() => save({ ...saved, enabled: !saved.enabled })}
			/>
		</SettingRow>
		<div class="divider"></div>

		<h2 id="ai-service">{$t('Service')}</h2>
		<div class="tiles" role="group" aria-labelledby="ai-service">
			{#each AI_PRESETS as preset (preset.id)}
				<button type="button" aria-pressed={tile === preset.id} on:click={() => selectTile(preset.id, preset)}>
					<b>{preset.name}</b>
					{#if !preset.keyPage}
						<span>{$t('Runs on this Mac')}</span>
					{:else if keys[preset.id]}
						<span class="ok">{$t('Key saved')}</span>
					{:else}
						<span>{$t('No key')}</span>
					{/if}
				</button>
			{/each}
			<button type="button" aria-pressed={tile === CUSTOM} on:click={() => selectTile(CUSTOM)}>
				<b>{$t('Custom')}</b>
				<span>{$t('A relay or your own server')}</span>
			</button>
		</div>

		{#if !inUse}
			<p class="info" role="status">
				{#if local}
					{$t('Harper still uses {current}. It switches after you choose a model.', { current: serviceName(saved) })}
				{:else if shownName}
					{$t('Harper still uses {current}. It switches to {name} after you add a key and choose a model.', { current: serviceName(saved), name: shownName })}
				{:else}
					{$t('Harper still uses {current}. It switches after you add an address and a key, and choose a model.', { current: serviceName(saved) })}
				{/if}
			</p>
		{:else if hasKey === false && !local}
			<p class="info" role="status">{$t('No key is saved. Harper uses only its own rules on this Mac.')}</p>
		{/if}

		{#if tile === CUSTOM}
			<div class="field">
				<span class="label" id="ai-type">{$t('API type')}</span>
				<div class="segments" role="group" aria-labelledby="ai-type">
					<button type="button" aria-pressed={shown.provider === 'open-ai-compatible'} on:click={() => changeCustom({ provider: 'open-ai-compatible' })}>
						{$t('OpenAI-compatible')}
					</button>
					<button type="button" aria-pressed={shown.provider === 'anthropic'} on:click={() => changeCustom({ provider: 'anthropic' })}>
						{$t('Anthropic-compatible')}
					</button>
				</div>
			</div>
			<div class="field">
				<label for="ai-address">{$t('Address')}</label>
				<div>
					<Input
						unstyled
						id="ai-address"
						class="box"
						type="url"
						spellcheck="false"
						placeholder="https://api.example.com/v1"
						value={shown.service_address}
						on:change={(event) => changeCustom({ service_address: (event.detail.currentTarget as HTMLInputElement).value })}
					/>
					{#if failure === 'address'}<p class="note bad" role="alert">{failureTexts.address}</p>{/if}
				</div>
			</div>
		{/if}

		<div class="field">
			<label for="ai-key">{$t('API key')}</label>
			{#if local && tile !== CUSTOM && !hasKey && !keyRefused}
				<p class="plain">{$t('No key needed')}</p>
			{:else}
				<div>
					<div class="line">
						{#if hasKey && !replacing}
							<div class="box" class:bad={keyRefused}>
								<span aria-hidden="true">••••••••••••</span>
								{#if !keyRefused}<span class="end ok">{$t('Saved')}</span>{/if}
							</div>
							<Button unstyled class="button" on:click={() => (replacing = true)}>{$t('Replace')}</Button>
							<Button unstyled class="button danger" on:click={deleteKey}>{$t('Delete')}</Button>
						{:else}
							<Input
								unstyled
								id="ai-key"
								class="box"
								type="password"
								autocomplete="new-password"
								spellcheck="false"
								placeholder={$t('Paste your key')}
								disabled={savingKey || !shown.service_address}
								bind:value={apiKey}
								on:input={(event) => (event.detail as InputEvent).inputType === 'insertFromPaste' && saveKey()}
								on:change={saveKey}
							/>
							{#if replacing}
								<!-- Leaving the field saves the key, so this click must not take the focus. -->
								<Button unstyled class="button" onmousedown={(event) => event.preventDefault()} on:click={() => { apiKey = ''; replacing = false; }}>{$t('Cancel')}</Button>
							{/if}
						{/if}
					</div>
					{#if keyRefused}
						<p class="note bad" role="alert">
							{hasKey ? failureTexts.credentials : $t('{name} needs a key.', { name: shownName })}
						</p>
					{/if}
					<p class="note">
						{#if hasKey && !replacing}
							{$t('Kept in Harper’s own keychain item.')}
						{:else if tile === CUSTOM}
							{$t('If you change the address, add a key for the new one.')}
						{:else}
							{$t('Saved when you paste it. Then Harper gets the models.')}
						{/if}
						{#each AI_PRESETS.filter((preset) => preset.id === tile && preset.keyPage) as preset}
							<button type="button" class="link" on:click={() => openUrl(preset.keyPage ?? '')}>{$t('Get a key')} ↗</button>
						{/each}
					</p>
				</div>
			{/if}
		</div>

		<div class="field">
			<span class="label">{$t('Model')}</span>
			<div>
				<div class="line">
					{#if !ready || keyRefused}
						<div class="box off">
							{hasKey ? $t('Replace the key to get models') : $t('Add a key to get models')}
							<span class="end" aria-hidden="true">▾</span>
						</div>
					{:else if fetching && !model}
						<div class="box off" role="status"><span class="spinner"></span>{$t('Getting models…')}</div>
					{:else if typing}
						<Input
							unstyled
							id="ai-model"
							class="box"
							spellcheck="false"
							aria-label={$t('Model name')}
							placeholder={$t('For example, {model}', { model: 'gpt-6-luna' })}
							bind:value={typedModel}
							on:keydown={(event) => event.detail.key === 'Enter' && !isComposing(event.detail) && chooseModel(typedModel)}
						/>
						<Button unstyled class="button" disabled={!typedModel.trim()} on:click={() => chooseModel(typedModel)}>{$t('Use')}</Button>
						{#if manual}
							<Button unstyled class="button" on:click={() => (manual = false)}>{$t('Cancel')}</Button>
						{/if}
					{:else if failure && !model}
						<div class="box off">{$t('No models')}<span class="end" aria-hidden="true">▾</span></div>
					{:else}
						<AiModelPicker {models} value={model} on:choose={(event) => chooseModel(event.detail)} on:manual={typeModel} />
					{/if}
					{#if ready && !keyRefused && !manual}
						<Button unstyled class="button" disabled={fetching} on:click={fetchModels}>
							{failure && !noList && !local ? $t('Try again') : $t('Refresh')}
						</Button>
					{/if}
				</div>
				{#if ready && !keyRefused}
					{#if fetching}
						{#if model}<p class="note" role="status">{$t('Getting models…')}</p>{/if}
					{:else if noList}
						<p class="note">
							{$t('This service does not list its models. Enter a model name.')}
						</p>
					{:else if failure && failure !== 'address'}
						<p class="note bad" role="alert">
							{#if local && failure === 'offline'}
								{$t('Harper could not find {name}. Open it, then click Refresh.', { name: shownName })}
							{:else if local && failure === 'response'}
								{$t('{name} has no models yet. Download one, then click Refresh.', { name: shownName })}
							{:else}
								{failureTexts[failure]}
							{/if}{#if model}{$uiLanguage === 'zh' ? '' : ' '}{$t('Your model has not changed.')}{/if}
						</p>
					{:else if unlisted}
						<p class="note">{$t('The service does not list {model}. It may have a new name, or it may be gone. Keep it or choose another.', { model })}</p>
					{:else if models.length > 0}
						<p class="note">
							{models.length === 1 ? $t('1 model found') : $t('{count} models found', { count: models.length })}
							· {minutes < 1 ? $t('just now') : $t('{minutes} min ago', { minutes })}
						</p>
					{/if}
				{/if}
			</div>
		</div>

		{#if ready && !keyRefused}
			<div class="field">
				<span class="label" id="ai-level">{$t('Thinking level')}</span>
				<div>
					{#if !model}
						<div class="box off">{$t('Choose a model first')}</div>
					{:else if fetching}
						<div class="box off">{$t('Getting levels…')}</div>
					{:else if levels?.length === 0 && !level}
						<p class="plain">{$t('This model has no thinking levels.')}</p>
					{:else}
						<div class="segments" role="group" aria-labelledby="ai-level">
							{#each options as option (option)}
								<button type="button" aria-pressed={option === level} on:click={() => chooseLevel(option)}>
									{levelNames[option] ?? option}
									{#if option && option === recommended}<em>{$t('Recommended')}</em>{/if}
								</button>
							{/each}
						</div>
						{#if rejectedLevel}
							<p class="note bad" role="alert">
								{$t('{model} does not accept {level}. Harper changed it back to Default. Checking continues.', { model, level: levelNames[rejectedLevel] ?? rejectedLevel })}
							</p>
						{:else if levels}
							<p class="note">{$t('More thinking is slower and costs more. Levels come from {name}.', { name: shownName })}</p>
						{:else if !failure || noList}
							<p class="note">{$t('This service does not say which levels it supports. Default is the safest choice.')}</p>
						{/if}
					{/if}
				</div>
			</div>
		{/if}

		<div class="divider"></div>
		<div class="line">
			<Button unstyled class="button" disabled={!ready || !model || testing} on:click={test}>
				{testing ? $t('Testing…') : $t('Test')}
			</Button>
			<span role="status">{#if testSeconds}<b class="ok">{$t('Works · {seconds} s', { seconds: testSeconds })}</b>{/if}{#if testFailure}<span class="bad">{failureTexts[testFailure]}</span>{/if}</span>
			{#if !testFailure}<p>{$t('Sends one sample sentence, never your own text.')}</p>{/if}
		</div>
	{/if}
	{#if error}<p class="note bad" role="alert">{error}</p>{/if}
</section>

<style>
	.ai-page h2 {
		margin-bottom: 2px;
	}
	.divider {
		margin: 22px 0 20px;
	}
	.tiles {
		display: grid;
		grid-template-columns: repeat(3, 1fr);
		gap: 8px;
		margin-top: 10px;
	}
	.tiles button {
		min-height: 54px;
		padding: 9px 12px;
		border: 0;
		border-radius: 8px;
		background: #fff;
		box-shadow: inset 0 0 0 0.5px rgba(0, 0, 0, 0.18);
		color: var(--settings-ink-3);
		font-size: 12px;
		text-align: left;
	}
	.tiles button[aria-pressed='true'] {
		background: #f1f6ff;
		box-shadow: inset 0 0 0 1.5px var(--settings-accent);
	}
	.tiles b {
		display: block;
		color: var(--settings-ink);
		font-size: 13px;
	}
	.info {
		margin-top: 16px;
		padding: 9px 12px;
		border-radius: 7px;
		background: #f1f6ff;
		color: var(--settings-ink-2);
		font-size: 12.5px;
	}
	.field {
		display: grid;
		grid-template-columns: 92px 1fr;
		gap: 10px;
		align-items: start;
		margin-top: 20px;
	}
	.field > label,
	.label {
		font-weight: 700;
		line-height: 30px;
	}
	.field > div {
		min-width: 0;
	}
	.line {
		display: flex;
		align-items: center;
		gap: 12px;
	}
	.ai-page :global(.button) {
		height: 30px;
	}
	.ai-page :global(.box) {
		width: 100%;
		min-width: 0;
		height: 30px;
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 0 10px;
		border: 0.5px solid rgba(0, 0, 0, 0.22);
		border-radius: 6px;
		background: #fff;
		color: var(--settings-ink);
	}
	.ai-page .box.off {
		background: #f3f0e9;
		color: var(--settings-ink-3);
	}
	.ai-page .box.bad {
		border-color: #b42318;
		color: var(--settings-ink);
	}
	.end {
		margin-left: auto;
	}
	.plain {
		line-height: 30px;
	}
	.note {
		margin-top: 6px;
		font-size: 12.5px;
	}
	[role='status']:empty {
		display: none;
	}
	.ok {
		color: #1f8f5c;
	}
	.bad {
		color: #b42318;
	}
	.link {
		margin-left: 8px;
		padding: 0;
		border: 0;
		background: transparent;
		color: var(--settings-accent);
	}
	.segments {
		display: flex;
		flex-wrap: wrap;
		width: fit-content;
		max-width: 100%;
		padding: 2px;
		border-radius: 7px;
		background: #ece7dc;
	}
	.segments button {
		height: 26px;
		padding: 0 11px;
		border: 0;
		border-radius: 5px;
		background: transparent;
		color: var(--settings-ink-2);
		white-space: nowrap;
	}
	.segments button[aria-pressed='true'] {
		background: #fff;
		box-shadow: 0 1px 2px rgba(0, 0, 0, 0.16);
		color: var(--settings-ink);
		font-weight: 700;
	}
	.segments em {
		margin-left: 2px;
		color: var(--settings-amber);
		font-size: 11px;
		font-style: normal;
		font-weight: 700;
	}
	.spinner {
		width: 13px;
		height: 13px;
		border: 2px solid #d5cfc2;
		border-top-color: var(--settings-accent);
		border-radius: 50%;
		animation: spin 0.8s linear infinite;
	}
	@keyframes spin {
		to {
			transform: rotate(1turn);
		}
	}
	@media (prefers-reduced-motion: reduce) {
		.spinner {
			animation: none;
		}
	}
</style>
