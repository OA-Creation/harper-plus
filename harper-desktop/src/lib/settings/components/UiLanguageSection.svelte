<script lang="ts">
import { Select } from 'components';
import { Client, type UiLanguage } from '$lib/client';
import { t, uiLanguage } from '$lib/i18n';

let selected: UiLanguage;
let saving = false;
let error = '';

$: selected = $uiLanguage;

async function save() {
	saving = true;
	error = '';
	try {
		await Client.setUiLanguage(selected);
		$uiLanguage = selected;
	} catch (reason) {
		selected = $uiLanguage;
		error = $t('Unable to save the display language: {error}', { error: reason });
	} finally {
		saving = false;
	}
}

const LANGUAGES: { value: UiLanguage; label: string }[] = [
	{ value: 'zh', label: '中文' },
	{ value: 'en', label: 'English' },
];
</script>

<div class="stanza control-stanza">
	<div class="eyebrow">{$t('Display language (界面语言)')}</div>
	<p class="section-copy">
		{$t('The language of settings, popups and the menu bar menu. It does not change how Harper checks your text.')}
	</p>
	<div class="inline-row">
		<label for="ui-language">{$t('Show Harper in:')}</label>
		<Select unstyled id="ui-language" class="select wide" disabled={saving} bind:value={selected} on:change={save}>
			{#each LANGUAGES as language}
				<option value={language.value}>{language.label}</option>
			{/each}
		</Select>
	</div>
	{#if error}
		<p class="result-summary" role="alert">{error}</p>
	{/if}
</div>

<div class="divider"></div>
