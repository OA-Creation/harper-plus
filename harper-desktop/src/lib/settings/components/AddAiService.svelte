<script lang="ts">
import { Button, Input } from 'components';
import { onMount } from 'svelte';
import { type AiFailure, type AiService, Client, type FoundAiService } from '$lib/client';
import { t } from '$lib/i18n';
import { CLOUD_PRESETS, cloudPresetOf, isComposing, isLocal } from '../ai-services';

export let close: () => void;
/** `name` is only a suggestion. */
export let add: (service: AiService, name: string) => void;

let address = '';
let connecting = false;
let problem = '';
let found: FoundAiService[] = [];
let finding = false;
let dialog: HTMLElement;
/** Changes with the address and when the window closes. A late answer to an older one is dropped. */
let question = Symbol();

onMount(() => {
	document.getElementById('ai-new-address')?.focus();
	void find();
	return () => {
		question = Symbol();
	};
});

async function find() {
	finding = true;
	found = await Client.findLocalAiServices().catch(() => []);
	finding = false;
}

function addAddress(service: AiService) {
	add(
		service,
		isLocal(service) ? $t('Local service') : (cloudPresetOf(service)?.name ?? $t('Other service')),
	);
}

async function connect() {
	let service_address = address.trim();
	if (!service_address || connecting) return;
	if (/^(localhost|127\.|\[::1\])/.test(service_address))
		service_address = `http://${service_address}`;
	problem = '';
	connecting = true;
	const asked = question;
	const service: AiService = { provider: 'open-ai-compatible', service_address };
	let failure = await failureOf(service);
	if (failure === 'request' || failure === 'response') {
		const other: AiService = { ...service, provider: 'anthropic' };
		if ((await failureOf(other)) === null) {
			service.provider = 'anthropic';
			failure = null;
		}
	}
	if (question !== asked) return;
	connecting = false;
	if (failure === 'address') {
		problem = $t('Enter a correct address. Use HTTPS, or HTTP for a service on this Mac.');
	} else if (failure === 'offline' || failure === 'timeout') {
		problem = $t(
			'Harper could not connect to this address. Start your local service, then try again.',
		);
	} else {
		// Without a list of models or a key, the user completes the service in its settings.
		addAddress(service);
	}
}

function forgetAnswer() {
	question = Symbol();
	connecting = false;
	problem = '';
}

async function failureOf(service: AiService): Promise<AiFailure | null> {
	try {
		await Client.listAiModels(service);
		return null;
	} catch (reason) {
		return reason as AiFailure;
	}
}

function onKeydown(event: KeyboardEvent) {
	if (event.key === 'Escape' && !isComposing(event)) close();
	if (event.key !== 'Tab') return;
	const controls = [...dialog.querySelectorAll<HTMLElement>('button:enabled, input:enabled')];
	const [first, last] = [controls[0], controls[controls.length - 1]];
	const end = event.shiftKey ? first : last;
	if (document.activeElement !== end) return;
	event.preventDefault();
	(event.shiftKey ? last : first).focus();
}
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="modal-backdrop" on:click|self={close}>
	<!-- svelte-ignore a11y_interactive_supports_focus -->
	<div class="modal add" role="dialog" aria-modal="true" aria-labelledby="ai-add" bind:this={dialog} on:keydown={onKeydown}>
		<h1 id="ai-add">{$t('Add a service')}</h1>

		<div class="head"><h2>{$t('Local service')}</h2><span>{$t('Runs on this Mac')}</span></div>
		<div>
			<div class="line">
				<Input
					unstyled
					id="ai-new-address"
					class="address"
					type="url"
					spellcheck="false"
					aria-label={$t('Address')}
					placeholder="http://localhost:8000"
					bind:value={address}
					on:input={forgetAnswer}
					on:keydown={(event) => event.detail.key === 'Enter' && !isComposing(event.detail) && connect()}
				/>
				<Button unstyled class="button" disabled={!address.trim() || connecting} on:click={connect}>
					{connecting ? $t('Connecting…') : $t('Connect')}
				</Button>
			</div>
			{#if problem}<p class="bad" role="alert">{problem}</p>{/if}
			<p>{$t('Its address is enough. Any app and any model works if it is compatible with OpenAI or Anthropic, such as llama.cpp, LM Studio, Ollama or Splash.')}</p>
		</div>
		<div>
			<div class="line">
				<p class="grow" role="status">
					{#if finding}
						{$t('Looking for services on this Mac…')}
					{:else if found.length}
						{$t('Running on this Mac now. Click to add:')}
					{:else}
						{$t('No running service found. You can still enter an address.')}
					{/if}
				</p>
				<Button unstyled class="button" disabled={finding} on:click={find}>{$t('Search again')}</Button>
			</div>
			{#if found.length}
				<ul>
					{#each found as service (service.service_address)}
						<li class="line">
							<div class="grow">
								<b>{service.service_address.replace('http://', '')}</b>
								<p>
									{#if service.models === null}
										{$t('Needs a key')}
									{:else if service.models === 1}
										{$t('1 model')}
									{:else}
										{$t('{count} models', { count: service.models })}
									{/if}
								</p>
							</div>
							<Button
								unstyled
								class="button"
								aria-label={$t('Add {name}', { name: service.service_address })}
								on:click={() => addAddress({ provider: 'open-ai-compatible', service_address: service.service_address })}
							>{$t('Add')}</Button>
						</li>
					{/each}
				</ul>
			{/if}
		</div>

		<div class="head"><h2>{$t('Cloud and other computers')}</h2><span>{$t('Your sentences leave this Mac')}</span></div>
		<div class="tiles">
			{#each CLOUD_PRESETS as preset (preset.id)}
				<button type="button" on:click={() => add({ provider: preset.provider, service_address: preset.service_address }, preset.name)}>
					<b>{preset.name}</b>{$t('Needs a key')}
				</button>
			{/each}
			<button type="button" on:click={() => add({ provider: 'open-ai-compatible', service_address: '' }, $t('Other service'))}>
				<b>{$t('Other service')}</b>{$t('A relay, or another computer at home')}
			</button>
		</div>
		<div class="line">
			<p class="grow">{$t('A new service is off. Turn it on when it is ready.')}</p>
			<Button unstyled class="button" on:click={close}>{$t('Cancel')}</Button>
		</div>
	</div>
</div>

<style>
	.add {
		width: min(640px, calc(100vw - 48px));
		max-height: calc(100vh - 48px);
		gap: 14px;
		padding: 24px 28px;
		overflow: auto;
		background: var(--settings-bg-window);
	}
	h1 {
		font-size: 16px;
	}
	h2 {
		font-size: 14px;
	}
	.head {
		display: flex;
		align-items: baseline;
		gap: 10px;
	}
	.head span,
	p {
		color: var(--settings-ink-3);
		font-size: 12.5px;
	}
	.line {
		display: flex;
		align-items: center;
		gap: 9px;
	}
	.line + p,
	.line + p + p {
		margin-top: 6px;
	}
	.grow {
		flex: 1;
	}
	.bad {
		color: #b42318;
	}
	.add :global(.button) {
		height: 30px;
	}
	.add :global(.address) {
		flex: 1;
		min-width: 0;
		height: 30px;
		padding: 0 10px;
		border: 0.5px solid rgba(0, 0, 0, 0.22);
		border-radius: 6px;
		background: #fff;
		color: var(--settings-ink);
	}
	ul {
		margin: 7px 0 0;
		padding: 0;
		border: 0.5px solid var(--settings-line-strong);
		border-radius: 8px;
		background: #fff;
		list-style: none;
	}
	li {
		padding: 9px 12px;
	}
	li + li {
		border-top: 0.5px solid var(--settings-line);
	}
	.tiles {
		display: grid;
		grid-template-columns: repeat(3, 1fr);
		gap: 9px;
	}
	.tiles button {
		padding: 10px 12px;
		border: 0.5px solid var(--settings-line-strong);
		border-radius: 8px;
		background: #fff;
		color: var(--settings-ink-3);
		font-size: 12.5px;
		text-align: left;
	}
	.tiles b {
		display: block;
		color: var(--settings-ink);
		font-size: 13.5px;
	}
</style>
