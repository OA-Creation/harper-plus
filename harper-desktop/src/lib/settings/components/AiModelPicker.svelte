<script lang="ts">
import { CheckIcon } from 'components';
import { createEventDispatcher, tick } from 'svelte';
import type { AiModel } from '$lib/client';
import { t } from '$lib/i18n';
import { isComposing } from '../ai-services';

export let models: AiModel[];
export let value: string;

const dispatch = createEventDispatcher<{ choose: string; manual: undefined }>();

let root: HTMLElement;
let trigger: HTMLButtonElement;
let searchInput: HTMLInputElement;
let list: HTMLElement;
let open = false;
let search = '';
let active = 0;

$: selected = models.find((model) => model.id === value);
$: words = search.toLowerCase().split(/\s+/);
$: found = models.filter((model) => {
	const text = `${model.name ?? ''} ${model.id}`.toLowerCase();
	return words.every((word) => text.includes(word));
});

async function show() {
	search = '';
	active = Math.max(
		models.findIndex((model) => model.id === value),
		0,
	);
	open = true;
	await tick();
	searchInput.focus();
	reveal();
}

function close() {
	open = false;
	trigger.focus();
}

function choose(id: string) {
	close();
	dispatch('choose', id);
}

function reveal() {
	list.children[active]?.scrollIntoView?.({ block: 'nearest' });
}

async function onKeydown(event: KeyboardEvent) {
	if (isComposing(event)) return;
	if (event.key === 'Escape') close();
	else if (event.key === 'Enter' && found[active]) choose(found[active].id);
	else if (event.key === 'ArrowDown') active = Math.min(active + 1, found.length - 1);
	else if (event.key === 'ArrowUp') active = Math.max(active - 1, 0);
	else return;
	event.preventDefault();
	await tick();
	if (open) reveal();
}

function onFocusOut(event: FocusEvent) {
	if (!root.contains(event.relatedTarget as Node | null)) open = false;
}
</script>

<div class="picker" bind:this={root} on:focusout={onFocusOut}>
	<!-- WebKit does not focus a clicked button, so a click must not take the focus from the search
	field: the list would close before the click arrives. -->
	<button
		bind:this={trigger}
		type="button"
		class="box"
		aria-label={$t('Model: {model}', { model: value })}
		aria-haspopup="listbox"
		aria-expanded={open}
		on:mousedown|preventDefault
		on:click={() => (open ? close() : show())}
	>
		<b>{selected?.name ?? value}</b>
		{#if selected?.name}<span class="id">{value}</span>{/if}
		{#if !value}<span class="id">{$t('Choose a model')}</span>{/if}
		<span class="caret" aria-hidden="true">▾</span>
	</button>
	{#if open}
		<div class="popup">
			<input
				bind:this={searchInput}
				bind:value={search}
				on:input={() => (active = 0)}
				on:keydown={onKeydown}
				role="combobox"
				aria-expanded="true"
				aria-controls="ai-model-list"
				aria-activedescendant={found[active] ? `ai-model-${active}` : undefined}
				aria-label={$t('Search models')}
				placeholder={$t('Search models')}
				spellcheck="false"
			/>
			<div class="list" id="ai-model-list" role="listbox" bind:this={list}>
				{#each found as model, index (model.id)}
					<!-- The search field keeps the focus and handles the keys. -->
					<!-- svelte-ignore a11y_click_events_have_key_events -->
					<div
						id={`ai-model-${index}`}
						class="option"
						class:active={index === active}
						role="option"
						tabindex="-1"
						aria-selected={model.id === value}
						on:mousedown|preventDefault
						on:mousemove={() => (active = index)}
						on:click={() => choose(model.id)}
					>
						{#if model.id === value}<CheckIcon className="control-icon" />{/if}
						<span class="name">{model.name ?? model.id}</span>
						{#if model.name}<span class="id">{model.id}</span>{/if}
					</div>
				{/each}
			</div>
			<button type="button" class="manual" on:mousedown|preventDefault on:click={() => dispatch('manual')}>
				{$t('Not listed? Enter a model name')}
			</button>
		</div>
	{/if}
</div>

<style>
	.picker {
		position: relative;
		flex: 1;
		min-width: 0;
	}
	.box {
		width: 100%;
		height: 30px;
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 0 10px;
		border: 0.5px solid rgba(0, 0, 0, 0.22);
		border-radius: 6px;
		background: #fff;
		color: var(--settings-ink);
		text-align: left;
		white-space: nowrap;
		overflow: hidden;
	}
	.box b,
	.name {
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.id {
		overflow: hidden;
		text-overflow: ellipsis;
		color: var(--settings-ink-3);
		font-size: 12px;
	}
	.caret,
	.option .id {
		margin-left: auto;
	}
	.caret {
		color: var(--settings-ink-3);
	}
	.popup {
		position: absolute;
		z-index: 10;
		inset: calc(100% + 5px) 0 auto;
		overflow: hidden;
		border: 0.5px solid var(--settings-line-strong);
		border-radius: 8px;
		background: #fff;
		box-shadow: 0 8px 22px rgba(60, 45, 20, 0.16);
	}
	input {
		width: 100%;
		padding: 7px 12px;
		border: 0;
		border-bottom: 0.5px solid var(--settings-line);
		outline: 0;
		background: transparent;
	}
	.list {
		max-height: 200px;
		overflow: auto;
	}
	.option {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 7px 12px;
		white-space: nowrap;
		cursor: default;
	}
	.option.active {
		background: #f1f6ff;
	}
	.option[aria-selected='true'] .name {
		font-weight: 700;
	}
	.manual {
		width: 100%;
		padding: 7px 12px;
		border: 0;
		border-top: 0.5px solid var(--settings-line);
		background: transparent;
		color: var(--settings-accent);
		text-align: left;
	}
</style>
