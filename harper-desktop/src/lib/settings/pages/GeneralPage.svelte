<script lang="ts">
import { Button, Checkbox, CheckIcon, Input, Select, SettingRow } from 'components';
import type { Dialect } from 'harper.js';
import { onMount } from 'svelte';
import { Client } from '$lib/client';
import { t, uiLanguage } from '$lib/i18n';
import AiSettingsSection from '../components/AiSettingsSection.svelte';
import InputSources from '../components/InputSources.svelte';
import UiLanguageSection from '../components/UiLanguageSection.svelte';
import { DIALECT_OPTIONS } from '../settings-data';

export let onRestartOnboarding: () => void;

const DialectValue = {
	American: 0,
	British: 1,
	Australian: 2,
	Canadian: 3,
	Indian: 4,
} as const;

let launchAtStartup = false;
let autoUpdate = true;
let dialect = 'american';
let isDialectLoading = true;
let isDialectSaving = false;
let dialectError = '';
let isLaunchAtStartupLoading = true;
let isLaunchAtStartupSaving = false;
let launchAtStartupError = '';
let isAutoUpdateLoading = true;
let isAutoUpdateSaving = false;
let isCheckingForUpdates = false;
let autoUpdateError = '';
let updateStatus = '';
let updateError: string | null = null;
let isRestartRequired = false;
let isRestarting = false;
let restartError = '';
let currentVersion = '';
let latestVersion = '';
let debounceMs = 0;
let debounceMsInput = '0';
let isDebounceLoading = true;
let isDebounceSaving = false;
let debounceError = '';

onMount(() => {
	void loadDialect();
	void loadLaunchAtStartup();
	void loadAutoUpdate();
	loadUpdateVersions();
	void loadDebounceMs();

	const refreshSettings = () => {
		if (!isDialectSaving) {
			void loadDialect();
		}

		if (!isLaunchAtStartupSaving) {
			void loadLaunchAtStartup();
		}

		if (!isAutoUpdateSaving) {
			void loadAutoUpdate();
		}

		if (!isCheckingForUpdates) {
			loadUpdateVersions();
		}

		if (!isDebounceSaving) {
			void loadDebounceMs();
		}
	};

	window.addEventListener('focus', refreshSettings);

	// Messages are translated when they appear, so drop those in the previous language.
	let shownLanguage = $uiLanguage;
	const unsubscribe = uiLanguage.subscribe((language) => {
		if (language === shownLanguage) return;
		shownLanguage = language;
		refreshSettings();
	});

	return () => {
		window.removeEventListener('focus', refreshSettings);
		unsubscribe();
	};
});

async function loadDialect() {
	isDialectLoading = true;
	dialectError = '';

	try {
		dialect = dialectToSettingsValue(await Client.getDialect());
	} catch (error) {
		dialectError = $t('Unable to load dialect: {error}', { error });
	} finally {
		isDialectLoading = false;
	}
}

async function setDialect(value: string) {
	const previousDialect = dialect;

	dialect = value;
	isDialectSaving = true;
	dialectError = '';

	try {
		await Client.setDialect(settingsValueToDialect(value));
	} catch (error) {
		dialect = previousDialect;
		dialectError = $t('Unable to save dialect: {error}', { error });
	} finally {
		isDialectSaving = false;
	}
}

async function loadLaunchAtStartup() {
	isLaunchAtStartupLoading = true;
	launchAtStartupError = '';

	try {
		launchAtStartup = await Client.getLaunchAtStartup();
	} catch (error) {
		launchAtStartupError = $t('Unable to load startup setting: {error}', { error });
	} finally {
		isLaunchAtStartupLoading = false;
	}
}

async function setLaunchAtStartup(enabled: boolean) {
	const previousLaunchAtStartup = launchAtStartup;

	launchAtStartup = enabled;
	isLaunchAtStartupSaving = true;
	launchAtStartupError = '';

	try {
		await Client.setLaunchAtStartup(enabled);
	} catch (error) {
		launchAtStartup = previousLaunchAtStartup;
		launchAtStartupError = $t('Unable to save startup setting: {error}', { error });
	} finally {
		isLaunchAtStartupSaving = false;
	}
}

async function loadAutoUpdate() {
	isAutoUpdateLoading = true;
	autoUpdateError = '';

	try {
		autoUpdate = await Client.getAutoUpdate();
	} catch (error) {
		autoUpdateError = $t('Unable to load update setting: {error}', { error });
	} finally {
		isAutoUpdateLoading = false;
	}
}

async function setAutoUpdate(enabled: boolean) {
	const previousAutoUpdate = autoUpdate;

	autoUpdate = enabled;
	isAutoUpdateSaving = true;
	autoUpdateError = '';
	updateStatus = '';

	try {
		await Client.setAutoUpdate(enabled);
	} catch (error) {
		autoUpdate = previousAutoUpdate;
		autoUpdateError = $t('Unable to save update setting: {error}', { error });
	} finally {
		isAutoUpdateSaving = false;
	}
}

// Loaded separately so that a failed or slow release lookup never hides the running version.
// A failed refresh keeps the last value that was read.
function loadUpdateVersions() {
	void Client.getCurrentVersion().then(
		(version) => {
			currentVersion = version;
		},
		(error) => {
			console.error('Unable to load current version.', error);
			currentVersion ||= 'unavailable';
		},
	);
	void Client.getLatestVersion().then(
		(version) => {
			latestVersion = version;
		},
		(error) => {
			console.error('Unable to load latest version.', error);
			latestVersion ||= 'unavailable';
		},
	);
}

async function checkForUpdates() {
	isCheckingForUpdates = true;
	autoUpdateError = '';
	updateStatus = 'Checking for updates...';

	try {
		const result = await Client.updateToLatest();
		if (result.status === 'updated') {
			isRestartRequired = true;
			updateStatus = '';
		} else {
			updateError = result.error;
			updateStatus = result.error == null ? result.message : 'Unable to check for updates: {error}';
		}

		if (result.latestVersion != null) {
			latestVersion = result.latestVersion;
		}

		currentVersion = result.currentVersion ?? (await Client.getCurrentVersion());
	} catch (error) {
		autoUpdateError = $t('Unable to check for updates: {error}', { error });
		updateStatus = '';
	} finally {
		isCheckingForUpdates = false;
	}
}

async function restartHarper() {
	if (isRestarting || isCheckingForUpdates) return;
	isRestarting = true;
	restartError = '';

	try {
		await Client.restartHarper();
	} catch (error) {
		restartError = String(error);
		isRestarting = false;
	}
}

async function loadDebounceMs() {
	isDebounceLoading = true;
	debounceError = '';

	try {
		const edited = String(debounceMsInput) !== String(debounceMs);
		debounceMs = await Client.getDebounceMs();
		if (!edited) debounceMsInput = String(debounceMs);
	} catch (error) {
		debounceError = $t('Unable to load debounce delay: {error}', { error });
	} finally {
		isDebounceLoading = false;
	}
}

async function saveDebounceMs() {
	const parsedDebounceMs = Number(debounceMsInput);

	if (!Number.isInteger(parsedDebounceMs) || parsedDebounceMs < 0) {
		debounceError = $t('Debounce delay must be a non-negative whole number.');
		debounceMsInput = String(debounceMs);
		return;
	}

	const previousDebounceMs = debounceMs;
	debounceMs = parsedDebounceMs;
	debounceMsInput = String(parsedDebounceMs);
	isDebounceSaving = true;
	debounceError = '';

	try {
		await Client.setDebounceMs(parsedDebounceMs);
	} catch (error) {
		debounceMs = previousDebounceMs;
		debounceMsInput = String(previousDebounceMs);
		debounceError = $t('Unable to save debounce delay: {error}', { error });
	} finally {
		isDebounceSaving = false;
	}
}

function dialectToSettingsValue(dialect: Dialect): string {
	switch (dialect) {
		case DialectValue.British:
			return 'british';
		case DialectValue.Canadian:
			return 'canadian';
		case DialectValue.Australian:
			return 'australian';
		case DialectValue.Indian:
			return 'indian';
		default:
			return 'american';
	}
}

function settingsValueToDialect(value: string): Dialect {
	switch (value) {
		case 'british':
			return DialectValue.British as Dialect;
		case 'canadian':
			return DialectValue.Canadian as Dialect;
		case 'australian':
			return DialectValue.Australian as Dialect;
		case 'indian':
			return DialectValue.Indian as Dialect;
		default:
			return DialectValue.American as Dialect;
	}
}
</script>

<section>
        <UiLanguageSection />

        <div class="stanza">
          <div class="eyebrow">{$t('General')}</div>
          <div class="rows">
            <SettingRow top>
              <strong>{$t('Launch Harper at startup')}</strong>
              <p>{$t('Harper will start silently when you log in.')}</p>
              <Checkbox
                slot="control"
                appearance="settings"
                checked={launchAtStartup}
                disabled={isLaunchAtStartupLoading || isLaunchAtStartupSaving}
                on:click={() => setLaunchAtStartup(!launchAtStartup)}
              >
                {#if launchAtStartup}<CheckIcon className="control-icon" />{/if}
              </Checkbox>
            </SettingRow>
            {#if isLaunchAtStartupLoading}
              <p class="result-summary">{$t('Loading startup setting...')}</p>
            {:else if launchAtStartupError}
              <p class="result-summary">{launchAtStartupError}</p>
            {:else if isLaunchAtStartupSaving}
              <p class="result-summary">{$t('Saving startup setting...')}</p>
            {/if}

            <SettingRow top>
              <strong>{$t('Automatically check for updates')}</strong>
              <p>{$t('Harper will check for new versions daily.')}</p>
              <p class="result-summary">
                {$t('Current version: {current} · Latest version: {latest}', { current: $t(currentVersion || 'loading...'), latest: $t(latestVersion || 'loading...') })}
              </p>
              <div class="inline-row">
                <Button
                  unstyled
                  class="button"
                  type="button"
                  disabled={isCheckingForUpdates || isRestarting}
                  on:click={checkForUpdates}
                >
                  {isCheckingForUpdates ? $t('Checking...') : $t('Check for updates')}
                </Button>
              </div>
              <Checkbox
                slot="control"
                appearance="settings"
                checked={autoUpdate}
                disabled={isAutoUpdateLoading || isAutoUpdateSaving}
                on:click={() => setAutoUpdate(!autoUpdate)}
              >
                {#if autoUpdate}<CheckIcon className="control-icon" />{/if}
              </Checkbox>
            </SettingRow>
            {#if isAutoUpdateLoading}
              <p class="result-summary">{$t('Loading update setting...')}</p>
            {:else if autoUpdateError}
              <p class="result-summary">{autoUpdateError}</p>
            {:else if isAutoUpdateSaving}
              <p class="result-summary">{$t('Saving update setting...')}</p>
            {:else if updateStatus}
              <p class="result-summary">{$t(updateStatus, { error: updateError })}</p>
            {/if}
            {#if isRestartRequired}
              <p class="result-summary restart-summary">
                {$t('Update installed.')}
                {#if isRestarting}
                  {$t('Restarting Harper…')}
                {:else}
                  <button type="button" class="restart-link" disabled={isCheckingForUpdates} on:click={restartHarper}>{$t('Restart Harper')}</button> {$t('to finish.')}
                {/if}
              </p>
              {#if restartError}
                <p class="result-summary" role="alert">{restartError}</p>
              {/if}
            {/if}
          </div>
        </div>

        <div class="divider"></div>

        <div class="stanza">
          <SettingRow top>
            <div class="eyebrow">{$t('Restart Onboarding from the Beginning')}</div>
            <p class="section-copy">
              {$t('Useful to give Harper accessibility permission again or to learn how Harper works.')}
            </p>
            <Button slot="control" unstyled class="button" type="button" on:click={onRestartOnboarding}>
              {$t('Restart onboarding')}
            </Button>
          </SettingRow>
        </div>

        <div class="divider"></div>

        <div class="stanza">
          <div class="eyebrow">{$t('Language')}</div>
          <p class="section-copy">
            {$t('Choose the dialect Harper uses to check spelling and grammar.')}
          </p>
          <div class="inline-row">
            <label for="dialect">{$t('English dialect:')}</label>
            <Select
              unstyled
              id="dialect"
              class="select wide"
              disabled={isDialectLoading || isDialectSaving}
              bind:value={dialect}
              on:change={(event) => setDialect((event.detail.currentTarget as HTMLSelectElement).value)}
            >
              {#each DIALECT_OPTIONS as option}
                <option value={option.value}>{$t(option.label)}</option>
              {/each}
            </Select>
          </div>
          {#if isDialectLoading}
            <p class="result-summary">{$t('Loading dialect...')}</p>
          {:else if dialectError}
            <p class="result-summary">{dialectError}</p>
          {:else if isDialectSaving}
            <p class="result-summary">{$t('Saving dialect...')}</p>
          {/if}
        </div>

        <div class="divider"></div>

        <InputSources />

        <AiSettingsSection />

        <div class="stanza">
          <div class="eyebrow">{$t('Writing')}</div>
          <p class="section-copy">
            {$t('Choose how long Harper waits after text changes before checking it. Use 0 ms for immediate checking.')}
          </p>
          <div class="inline-row">
            <label for="debounce-ms">{$t('Debounce delay:')}</label>
            <Input
              unstyled
              id="debounce-ms"
              class="select"
              type="number"
              min="0"
              step="50"
              disabled={isDebounceLoading || isDebounceSaving}
              bind:value={debounceMsInput}
              on:change={saveDebounceMs}
            />
            <span>ms</span>
          </div>
          {#if isDebounceLoading}
            <p class="result-summary">{$t('Loading debounce delay...')}</p>
          {:else if debounceError}
            <p class="result-summary">{debounceError}</p>
          {:else if isDebounceSaving}
            <p class="result-summary">{$t('Saving debounce delay...')}</p>
          {/if}
        </div>
      </section>

<style>
.restart-summary {
  margin-bottom: 0;
}

.restart-link {
  padding: 0;
  border: 0;
  background: transparent;
  font: inherit;
  color: var(--settings-accent);
  text-decoration: underline;
  cursor: pointer;
}

.restart-link:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
</style>
