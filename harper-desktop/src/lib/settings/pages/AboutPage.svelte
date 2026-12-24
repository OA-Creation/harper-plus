<script lang="ts">
import { getName } from '@tauri-apps/api/app';
import { openUrl } from '@tauri-apps/plugin-opener';
import { Button, Logo } from 'components';
import { onMount } from 'svelte';
import { Client } from '$lib/client';
import { t } from '$lib/i18n';

const SOURCE_URL = 'https://github.com/OA-Creation/harper-plus';
const ISSUE_URL = 'https://github.com/OA-Creation/harper-plus/issues/new/choose';

let appName = 'Harper Plus for Mac';
let currentVersion = '';

onMount(() => {
	void loadCurrentVersion();
});

async function loadCurrentVersion() {
	try {
		appName = await getName();
		currentVersion = await Client.getCurrentVersion();
	} catch (error) {
		console.error('Unable to load Harper Desktop version.', error);
	}
}
</script>

<section class="about">
        <div class="about-mark" aria-hidden="true"><Logo /></div>
        <h1>{appName}</h1>
        <p class="muted">{$t('Version {version}', { version: currentVersion || $t('unknown') })}</p>
        <p>
          {$t(
            'An open-source (开源) grammar checker. Its rules run on your device (设备). If AI checking is on and you save an API key (密钥) or choose a model on your Mac, Harper also sends sentences from the text you are editing to your AI service. No accounts, no telemetry.',
          )}
        </p>
        <div class="actions-row center">
          <Button
            unstyled
            class="button"
            type="button"
            on:click={() => void openUrl('https://github.com/OA-Creation/harper-plus/releases/latest')}
          >{$t('Release notes')}</Button>
          <Button unstyled class="button" type="button" on:click={() => void openUrl(SOURCE_URL)}>{$t('Source on GitHub')}</Button>
          <Button unstyled class="button" type="button" on:click={() => void openUrl(ISSUE_URL)}>{$t('Report an issue')}</Button>
        </div>
        <div class="about-footer">
          {$t('Harper is free software released under the Apache 2.0 license.')}
          <br />
          Copyright 2026 The Harper Contributors.
        </div>
      </section>
