<script lang="ts">
import { isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { platform } from '@tauri-apps/plugin-os';
import { Checkbox, CheckIcon, SettingRow } from 'components';
import { onMount } from 'svelte';
import { Client, type InputSource } from '$lib/client';
import { t, uiLanguage } from '$lib/i18n';

let visible = false;
let sources: InputSource[] = [];
let selected: string[] = [];
let loading = true;
let saving = false;
let error = '';
let generation = 0;

onMount(() => {
	if (!isTauri() || platform() !== 'macos') return;
	visible = true;
	const subscription = listen('input-sources-changed', refresh);
	void subscription.then(refresh, refresh);
	window.addEventListener('focus', refresh);
	const unsubscribe = uiLanguage.subscribe(refresh);
	return () => {
		window.removeEventListener('focus', refresh);
		unsubscribe();
		void subscription.then(
			(unlisten) => unlisten(),
			() => {},
		);
	};
});

async function refresh() {
	const request = ++generation;
	try {
		const [enabled, ids] = await Promise.all([
			Client.getInputSources(),
			Client.getInputSourceIds(),
		]);
		if (request !== generation) return;
		sources = enabled;
		if (!saving) selected = ids;
		error = '';
		loading = false;
	} catch (reason) {
		if (request === generation)
			error = $t('Unable to load input source (输入法) settings: {error}', { error: reason });
	}
}

async function toggle(id: string) {
	if (saving) return;
	const next = selected.includes(id) ? selected.filter((item) => item !== id) : [...selected, id];
	saving = true;
	error = '';
	try {
		await Client.setInputSourceIds(next);
		selected = next;
		void refresh();
	} catch (reason) {
		error = $t('Unable to save input source (输入法) settings: {error}', { error: reason });
	} finally {
		saving = false;
	}
}
</script>

{#if visible}
	<div class="stanza">
		<div class="eyebrow">{$t('Input sources (输入法)')}</div>
		<p class="section-copy">{$t('Harper checks your text only when you use an input source (输入法) that you select here.')}</p>
		<div class="rows">
			{#each sources as source (source.id)}
				<SettingRow top>
					<strong>{source.name}</strong>
					<Checkbox
						slot="control"
						appearance="settings"
						aria-label={source.name}
						checked={selected.includes(source.id)}
						disabled={saving}
						on:click={() => toggle(source.id)}
					>
						{#if selected.includes(source.id)}<CheckIcon className="control-icon" />{/if}
					</Checkbox>
				</SettingRow>
			{/each}
		</div>
		{#if error}
			<p class="result-summary" role="alert">{error}</p>
		{:else if loading}
			<p class="result-summary">{$t('Loading input sources (输入法)…')}</p>
		{:else if !sources.some((source) => selected.includes(source.id))}
			<p class="result-summary" role="status">{$t('Checking is paused (暂停). Select an input source (输入法) to start again.')}</p>
		{/if}
	</div>
	<div class="divider"></div>
{/if}
