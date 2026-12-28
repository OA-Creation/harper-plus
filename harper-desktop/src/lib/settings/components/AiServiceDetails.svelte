<script lang="ts">
import { openUrl } from '@tauri-apps/plugin-opener';
import { Button, Input } from 'components';
import { createEventDispatcher, onMount } from 'svelte';
import {
	type AiFailure,
	type AiModel,
	type AiProvider,
	type AiService,
	type AiServiceEntry,
	Client,
} from '$lib/client';
import { t, uiLanguage } from '$lib/i18n';
import { cloudPresetOf, isComposing, isLocal, undated } from '../ai-services';
import AiModelPicker from './AiModelPicker.svelte';

/** The settings of one AI service. Use a new instance for another entry. */
export let entry: AiServiceEntry;
/** Saves a change of the entry, and gives whether that worked. */
export let save: (change: Partial<AiServiceEntry>) => Promise<boolean>;
/** Both give whether they worked, and show an error themselves. */
export let saveKey: (key: string, service: AiService) => Promise<boolean>;
export let deleteKey: (service: AiService) => Promise<boolean>;

const dispatch = createEventDispatcher<{
	key: boolean;
}>();

let name: string;
let hasKey: boolean | undefined;
let error = '';

let apiKey = '';
let replacing = false;
let savingKey = false;

let models: AiModel[] = [];
let fetching = false;
let failure: AiFailure | null = null;
let badAddress = false;
/** A changed address or API type that is not saved, or `null`. Keys must wait for it. */
let pending: AiService | null = null;
let placeProblem = '';
let fetchedAt = 0;
let now = 0;
let manual = false;
let typedModel = '';
/** The newest choice of a model. Only another choice or another address replaces it. */
let modelQuestion = Symbol();
/** The levels of the model, or `null` if nobody says what they are. */
let levels: string[] | null = null;
let closed = false;

/** Changes with the address, key or model. An answer to an older question is dropped. */
let question = Symbol();

$: preset = cloudPresetOf(entry);
$: name = entry.name;
$: model = entry.model;
$: level = entry.level ?? '';
$: onThisMac = isLocal(entry);
$: ready = Boolean(entry.service_address) && !pending && (hasKey || onThisMac);
$: keyRefused = failure === 'credentials';
$: noList = failure === 'request' || (failure === 'response' && !preset);
$: typing = manual || noList;
$: unlisted =
	models.length > 0 && model && !models.some(({ id }) => id === model || undated(id) === model);
$: minutes = Math.floor((now - fetchedAt) / 60_000);
$: failureTexts = {
	address: $t('Enter a correct address. Use HTTPS, or HTTP for a service on this Mac.'),
	credentials: $t('{name} did not accept this key. Use another key.', { name }),
	permission: $t('{name} denied access. Check that your account can use this model.', { name }),
	request: $t('{name} rejected the request. Check the address and the model name.', { name }),
	'rate-limit': $t('You reached a limit of {name}. Try again later, or check your balance.', {
		name,
	}),
	offline: onThisMac
		? $t('Harper could not find {name}. Open it, then try again.', { name })
		: $t('Harper could not reach {name}. Check your network.', { name }),
	timeout: onThisMac
		? $t('{name} took too long to answer. Try again, or choose a smaller model.', { name })
		: $t('{name} took too long to answer. Try again later.', { name }),
	response: $t('Harper could not read the answer of {name}. Try another model.', { name }),
	server: onThisMac
		? $t(
				'{name} could not run this model. This Mac may not have enough free memory. Try a smaller model.',
				{ name },
			)
		: $t('{name} is not working now. Try again later.', { name }),
} as Record<AiFailure, string>;

onMount(() => {
	void start();
	const timer = setInterval(() => {
		now = Date.now();
	}, 30_000);
	return () => {
		clearInterval(timer);
		closed = true;
		question = Symbol();
		modelQuestion = Symbol();
	};
});

/** Finds the key and the models of the address. */
async function start() {
	apiKey = '';
	replacing = false;
	manual = false;
	const asked = reset();
	hasKey = undefined;
	if (!entry.service_address) return;
	try {
		const configured = await Client.getAiKeyConfigured(entry);
		if (question !== asked) return;
		hasKey = configured;
		dispatch('key', configured);
	} catch {
		if (question !== asked) return;
		error = $t('Harper could not read the keys in its keychain item.');
	}
	if (hasKey || isLocal(entry)) await fetchModels();
}

/** Forgets what was known about the service. */
function reset() {
	models = [];
	levels = null;
	failure = null;
	badAddress = false;
	placeProblem = '';
	fetching = false;
	question = Symbol();
	return question;
}

async function change(next: Partial<AiServiceEntry>) {
	error = '';
	return await save(next);
}

async function rename(value: string) {
	if (value.trim() && value.trim() !== name) await save({ name: value.trim() });
}

async function changeService(next: Partial<AiService>) {
	const service: AiService = {
		provider: next.provider ?? pending?.provider ?? entry.provider,
		service_address: (
			next.service_address ??
			pending?.service_address ??
			entry.service_address
		).trim(),
	};
	if (
		!pending &&
		service.provider === entry.provider &&
		service.service_address === entry.service_address
	)
		return;
	pending = service;
	error = '';
	const asked = reset();
	modelQuestion = Symbol();
	typedModel = '';
	if (service.service_address) {
		try {
			await Client.getAiChoice(service);
		} catch {
			// The rejected address is not saved: it may contain a secret.
			if (question === asked) badAddress = true;
			return;
		}
	}
	if (question !== asked) return;
	const changed: Partial<AiServiceEntry> = {
		...service,
		// The keychain may wait for the user, and the old address must not get text meanwhile.
		enabled: entry.enabled && isLocal(service),
	};
	if (isLocal(service) && service.service_address !== entry.service_address) {
		// Nobody knows yet where the new server runs its models.
		Object.assign(changed, { model: '', level: undefined, enabled: false, runs_elsewhere: false });
	}
	const saved = await change(changed);
	if (question !== asked) return;
	pending = null;
	if (saved) await start();
	else await fetchModels();
}

async function fetchModels() {
	const asked = reset();
	const current = model;
	fetching = true;
	try {
		const list = await Client.listAiModels(entry);
		if (question !== asked) return;
		models = list;
		fetchedAt = now = Date.now();
	} catch (reason) {
		if (question !== asked) return;
		failure = reason as AiFailure;
		typedModel ||= model;
	}
	const known = current ? await findLevels(current) : null;
	if (question !== asked) return;
	if (model === current) levels = known;
	fetching = false;
}

async function findLevels(id: string) {
	const listed = models.find((item) => item.id === id || undated(item.id) === id)?.levels;
	if (listed || !isLocal(entry)) return listed ?? null;
	return await Client.getLocalAiLevels(entry, id).catch(() => null);
}

async function chooseModel(id: string) {
	const next = id.trim();
	if (!next) return;
	manual = false;
	typedModel = next;
	const asked = Symbol();
	modelQuestion = asked;
	placeProblem = '';
	let known: string[] | null;
	let elsewhere: boolean;
	try {
		// Whether the text leaves this Mac must be known before Harper uses the model.
		[known, elsewhere] = await Promise.all([
			findLevels(next),
			isLocal(entry) && Client.aiRunsElsewhere(entry, next),
		]);
	} catch (reason) {
		if (modelQuestion === asked) placeProblem = failureTexts[reason as AiFailure];
		return;
	}
	if (modelQuestion !== asked) return;
	let chosen = next === model || known?.includes(level) ? entry.level : undefined;
	if (next !== model && !chosen && entry.local && !elsewhere && (known?.includes('none') ?? true))
		chosen = 'none';
	const saved = await change({
		model: next,
		level: chosen,
		runs_elsewhere: entry.runs_elsewhere || elsewhere,
	});
	if (saved && modelQuestion === asked && entry.model === next) levels = known;
}

function typeModel() {
	typedModel = model;
	manual = true;
}

async function submitKey() {
	const key = apiKey.trim();
	if (!key || savingKey || pending) return;
	const service = entry;
	savingKey = true;
	const saved = await saveKey(key, service);
	savingKey = false;
	if (saved) await restart(service);
}

async function removeKey() {
	const service = entry;
	if (await deleteKey(service)) await restart(service);
}

/** Starts again after a key changed, unless the address is another one by now. */
async function restart({ provider, service_address }: AiService) {
	if (closed || pending) return;
	if (provider === entry.provider && service_address === entry.service_address) await start();
}

const value = (event: CustomEvent<Event>) => (event.detail.currentTarget as HTMLInputElement).value;
const PROVIDERS: AiProvider[] = ['open-ai-compatible', 'anthropic'];
</script>

<div class="details">
	<div class="field">
		<label for="ai-name">{$t('Name')}</label>
		<div>
			<Input unstyled id="ai-name" class="box" spellcheck="false" value={name} on:change={(event) => rename(value(event))} />
			<p class="note">{$t('Your choice. Harper uses this name in its messages and menu.')}</p>
		</div>
	</div>

	{#if !preset}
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
					value={entry.service_address}
					on:change={(event) => changeService({ service_address: value(event) })}
				/>
				{#if badAddress || failure === 'address'}
					<p class="note bad" role="alert">{failureTexts.address}</p>
				{:else if onThisMac}
					<p class="note">{$t('The address that your local service shows. It can run in any app.')}</p>
				{/if}
			</div>
		</div>
		<div class="field">
			<span class="label" id="ai-type">{$t('API type')}</span>
			<div>
				<div class="segments" role="group" aria-labelledby="ai-type">
					{#each PROVIDERS as provider}
						<button type="button" aria-pressed={entry.provider === provider} on:click={() => changeService({ provider })}>
							{provider === 'anthropic' ? $t('Anthropic-compatible') : $t('OpenAI-compatible')}
						</button>
					{/each}
				</div>
				{#if onThisMac}<p class="note">{$t('For most local services, choose “OpenAI-compatible”.')}</p>{/if}
			</div>
		</div>
	{/if}

	<div class="field">
		<label for="ai-key">{$t('API key')}</label>
		<div>
			<div class="line">
				{#if hasKey && !replacing}
					<div class="box" class:bad={keyRefused}>
						<span aria-hidden="true">••••••••••••</span>
						{#if !keyRefused}<span class="end ok">{$t('Saved')}</span>{/if}
					</div>
					<Button unstyled class="button" disabled={Boolean(pending)} on:click={() => (replacing = true)}>{$t('Replace')}</Button>
					<Button unstyled class="button danger" disabled={Boolean(pending)} on:click={removeKey}>{$t('Delete')}</Button>
				{:else}
					<Input
						unstyled
						id="ai-key"
						class="box"
						type="password"
						autocomplete="new-password"
						spellcheck="false"
						placeholder={onThisMac ? $t('No key needed. Add one only if the service asks for it.') : $t('Paste your key')}
						disabled={savingKey || Boolean(pending) || !entry.service_address}
						bind:value={apiKey}
						on:input={(event) => (event.detail as InputEvent).inputType === 'insertFromPaste' && submitKey()}
						on:change={submitKey}
					/>
					{#if replacing}
						<!-- Leaving the field saves the key, so this click must not take the focus. -->
						<Button unstyled class="button" onmousedown={(event) => event.preventDefault()} on:click={() => { apiKey = ''; replacing = false; }}>{$t('Cancel')}</Button>
					{/if}
				{/if}
			</div>
			{#if keyRefused}
				<p class="note bad" role="alert">
					{hasKey ? failureTexts.credentials : $t('{name} needs a key.', { name })}
				</p>
			{/if}
			{#if hasKey || !onThisMac}
				<p class="note">
					{#if hasKey && !replacing}
						{$t('Kept in Harper’s own keychain item.')}
					{:else if !preset}
						{$t('If you change the address, add a key for the new one.')}
					{:else}
						{$t('Saved when you paste it. Then Harper gets the models.')}
					{/if}
					{#if preset}
						<button type="button" class="link" on:click={() => openUrl(preset.keyPage)}>{$t('Get a key')} ↗</button>
					{/if}
				</p>
			{/if}
		</div>
	</div>

	<div class="field">
		<span class="label">{$t('Model')}</span>
		<div>
			<div class="line">
				{#if !ready || keyRefused}
					<div class="box off">
						{badAddress ? $t('Enter a correct address first') : hasKey ? $t('Replace the key to get models') : $t('Add a key to get models')}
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
						<Button unstyled class="button" on:click={() => { manual = false; typedModel = model; }}>{$t('Cancel')}</Button>
					{/if}
				{:else if failure && !model}
					<div class="box off">{$t('No models')}<span class="end" aria-hidden="true">▾</span></div>
				{:else}
					<AiModelPicker {models} value={model} on:choose={(event) => chooseModel(event.detail)} on:manual={typeModel} />
				{/if}
				{#if ready && !keyRefused && !manual}
					<Button unstyled class="button" disabled={fetching} on:click={fetchModels}>
						{failure && !noList && !onThisMac ? $t('Try again') : $t('Refresh')}
					</Button>
				{/if}
			</div>
			{#if ready && !keyRefused}
				{#if fetching}
					{#if model}<p class="note" role="status">{$t('Getting models…')}</p>{/if}
				{:else if noList}
					<p class="note">
						{failure === 'response' && onThisMac
							? $t('No models found. Download one and click Refresh, or enter a model name.')
							: $t('This service does not list its models. Enter a model name.')}
					</p>
				{:else if failure}
					<p class="note bad" role="alert">
						{failureTexts[failure]}{#if model}{$uiLanguage === 'zh' ? '' : ' '}{$t('Your model has not changed.')}{/if}
					</p>
				{:else if unlisted}
					<p class="note">{$t('The service does not list {model}. It may have a new name, or it may be gone. Keep it or choose another.', { model })}</p>
				{:else if models.length > 0}
					<p class="note">
						{models.length === 1 ? $t('1 model found') : $t('{count} models found', { count: models.length })}
						· {minutes < 1 ? $t('just now') : $t('{minutes} min ago', { minutes })}{$uiLanguage === 'zh' ? '。' : '. '}{$t('You can also enter a name.')}
					</p>
				{/if}
			{/if}
		</div>
	</div>

	{#if error}<p class="note bad" role="alert">{error}</p>{/if}
</div>

<style>
	.details {
		padding: 0 16px 18px 58px;
	}
	.field {
		display: grid;
		grid-template-columns: 76px 1fr;
		gap: 10px;
		align-items: start;
		margin-top: 14px;
	}
	.field:first-child {
		margin-top: 4px;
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
	.details :global(.button) {
		height: 30px;
	}
	.details :global(.box) {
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
	.details .box.off {
		background: #f3f0e9;
		color: var(--settings-ink-3);
	}
	.details .box.bad {
		border-color: #b42318;
		color: var(--settings-ink);
	}
	.end {
		margin-left: auto;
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
