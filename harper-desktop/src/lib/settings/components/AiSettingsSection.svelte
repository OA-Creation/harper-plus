<script lang="ts">
import { isTauri } from '@tauri-apps/api/core';
import { platform } from '@tauri-apps/plugin-os';
import { Button, Input, Select, SettingRow, Toggle } from 'components';
import { onMount } from 'svelte';
import { type AiSettings, Client } from '$lib/client';

const DEFAULT_SETTINGS: AiSettings = {
	provider: 'anthropic',
	service_address: 'https://api.anthropic.com',
	model: 'claude-haiku-5-5',
	enabled: true,
};

let visible = false;
let settings: AiSettings = DEFAULT_SETTINGS;
let draft: AiSettings = { ...DEFAULT_SETTINGS };
let keyConfigured = false;
let apiKey = '';
let loading = true;
let saving = false;
let activeCheck: symbol | null = null;
let error = '';
let status = '';

$: dirty =
	draft.provider !== settings.provider ||
	draft.service_address !== settings.service_address ||
	draft.model !== settings.model;
$: checking = activeCheck !== null;
$: if (dirty) discardCheck();

onMount(() => {
	if (!isTauri() || platform() !== 'macos') return;
	visible = true;
	void refresh();
});

async function refresh() {
	loading = true;
	error = '';
	try {
		settings = await Client.getAiSettings();
		draft = { ...settings };
		await loadKeyStatus();
		loading = false;
	} catch (reason) {
		// Stay disabled: saving now would overwrite the real settings with the defaults.
		error = `Unable to load AI settings: ${reason}`;
	}
}

async function loadKeyStatus() {
	keyConfigured = false;
	try {
		keyConfigured = await Client.getAiKeyConfigured();
	} catch (reason) {
		error = `Unable to read API key status: ${reason}`;
	}
}

/** Drops a model check, finished or not, that no longer describes the service and key shown. */
function discardCheck() {
	activeCheck = null;
	error = '';
	status = '';
}

async function saveSettings() {
	const next = {
		...draft,
		service_address: draft.service_address.trim(),
		model: draft.model.trim(),
	};
	if (!next.service_address || !next.model) {
		error = 'Enter a service address and model name.';
		return;
	}
	await persistSettings(next, true);
}

async function persistSettings(next: AiSettings, refreshKey = false) {
	saving = true;
	discardCheck();
	try {
		await Client.setAiSettings(next);
		// A key typed for the previous service must not be saved for the new one.
		if (next.provider !== settings.provider || next.service_address !== settings.service_address) {
			apiKey = '';
		}
		settings = next;
		draft = { ...next };
		if (refreshKey) await loadKeyStatus();
	} catch (reason) {
		error = `Unable to save AI settings: ${reason}`;
	} finally {
		saving = false;
	}
}

async function setAiEnabled(enabled: boolean) {
	await persistSettings({ ...settings, enabled });
}

async function saveApiKey() {
	if (!apiKey.trim()) return;
	saving = true;
	discardCheck();
	try {
		await Client.saveAiApiKey(apiKey, settings);
		apiKey = '';
		keyConfigured = true;
		status = 'API key saved in Harper’s keychain.';
	} catch (reason) {
		error = `Unable to save API key: ${reason}`;
	} finally {
		saving = false;
	}
}

async function deleteApiKey() {
	saving = true;
	discardCheck();
	try {
		await Client.deleteAiApiKey();
		keyConfigured = false;
		apiKey = '';
		status = 'API key deleted from Harper’s keychain.';
	} catch (reason) {
		error = `Unable to delete API key: ${reason}`;
	} finally {
		saving = false;
	}
}

async function checkModel() {
	discardCheck();
	const check = Symbol();
	activeCheck = check;
	try {
		const result = await Client.checkAiModel();
		if (activeCheck !== check) return;
		status =
			result === 'offered'
				? 'The service lists this model.'
				: 'The service did not list this model. A manually entered model may still work.';
	} catch (reason) {
		if (activeCheck === check) error = `Unable to check model: ${reason}`;
	} finally {
		if (activeCheck === check) activeCheck = null;
	}
}
</script>

{#if visible}
	<div class="divider"></div>
	<div class="stanza">
		<div class="eyebrow">AI checking</div>
		<div class="warning-banner" role="note">
			<strong>开启后，在生效输入法下打的句子会发送到所选的 AI 服务。</strong>
		</div>

		<SettingRow top>
			<strong>Enable AI checking</strong>
			<p>AI suggestions appear alongside Harper’s local rules when a key is configured.</p>
			<Toggle
				slot="control"
				appearance="settings"
				checked={settings.enabled}
				disabled={loading || saving || dirty}
				aria-label="Enable AI checking"
				on:click={() => setAiEnabled(!settings.enabled)}
			/>
		</SettingRow>

		<div class="inline-row">
			<label for="ai-provider">Service type:</label>
			<Select unstyled id="ai-provider" class="select wide" bind:value={draft.provider} disabled={loading || saving}>
				<option value="anthropic">Anthropic</option>
				<option value="open-ai-compatible">OpenAI-compatible</option>
			</Select>
		</div>
		<div class="inline-row">
			<label for="ai-service-address">Service address:</label>
			<Input
				unstyled
				id="ai-service-address"
				class="select wide"
				type="url"
				autocomplete="url"
				disabled={loading || saving}
				bind:value={draft.service_address}
			/>
		</div>
		<div class="inline-row">
			<label for="ai-model">Model:</label>
			<Input
				unstyled
				id="ai-model"
				class="select wide"
				disabled={loading || saving}
				bind:value={draft.model}
			/>
			<Button unstyled class="button" type="button" disabled={loading || saving || checking || dirty || !keyConfigured} on:click={checkModel}>
				{checking ? 'Checking…' : 'Check model'}
			</Button>
		</div>
		<div class="actions-row">
			<Button unstyled class="button" type="button" disabled={loading || saving || !dirty} on:click={saveSettings}>
				Save service settings
			</Button>
		</div>

		<div class="inline-row">
			<label for="ai-api-key">API key:</label>
			<Input
				unstyled
				id="ai-api-key"
				class="select wide"
				type="password"
				autocomplete="new-password"
				spellcheck="false"
				disabled={loading || saving || dirty}
				bind:value={apiKey}
			/>
			<Button unstyled class="button" type="button" disabled={loading || saving || dirty || !apiKey.trim()} on:click={saveApiKey}>
				Save key
			</Button>
		</div>
		<div class="inline-row">
			<span>Key status:</span>
			<strong>{keyConfigured ? '已配置' : '未配置'}</strong>
			{#if keyConfigured}
				<Button unstyled class="button danger" type="button" disabled={loading || saving || dirty} on:click={deleteApiKey}>
					删除
				</Button>
			{/if}
		</div>

		{#if dirty}
			<p class="result-summary" role="status">请先保存服务设置，再填写 API 密钥。</p>
		{:else if !loading && !keyConfigured && !error}
			<p class="result-summary" role="status">尚未配置 API 密钥。Harper 只使用本地规则。</p>
		{/if}
		{#if error}
			<p class="result-summary" role="alert">{error}</p>
		{:else if loading}
			<p class="result-summary">Loading AI settings…</p>
		{:else if status}
			<p class="result-summary" role="status">{status}</p>
		{/if}
	</div>
{/if}
