<script context="module" lang="ts">
/** Keeps changes in order. It outlives the page, so that a page opened again shows all of them. */
let lastWrite: Promise<void> = Promise.resolve();
</script>

<script lang="ts">
import { Button, SettingRow, Toggle } from 'components';
import { onMount, tick } from 'svelte';
import { type AiService, type AiServiceEntry, type AiServices, Client } from '$lib/client';
import { t, uiLanguage } from '$lib/i18n';
import { canUse, isLocal, cloudPresetOf, sharesKey } from '../ai-services';
import AddAiService from '../components/AddAiService.svelte';
import AiServiceDetails from '../components/AiServiceDetails.svelte';

/** What the page shows. */
let saved: AiServices | null = null;
/** What was last written, to return to when a change cannot be saved. */
let written: AiServices;
let newestSave: Promise<boolean>;
/** Whether the address of an entry has a key, by the id of the entry. */
let keys: Record<string, boolean> = {};
/** The last test of an entry, until something about it changes. */
let tests: Record<string, boolean | null> = {};
let openId = '';
let adding = false;
let error = '';
/** The entry that is being dragged, and the list while it moves. */
let dragged = '';
let dragOrder: AiServiceEntry[] | null = null;

$: services = dragOrder ?? saved?.services ?? [];
$: groups = [
	{ local: true, title: $t('Local service'), entries: services.filter((entry) => entry.local) },
	{
		local: false,
		title: $t('Cloud and other computers'),
		entries: services.filter((entry) => !entry.local),
	},
];
$: order = services.filter((entry) => entry.enabled);
$: leaving = order.filter((entry) => !entry.local);
$: names = leaving.map((entry) => entry.name).join($uiLanguage === 'zh' ? '、' : ', ');
$: gap = $uiLanguage === 'zh' ? '' : ' ';
$: levelNames = {
	none: $t('thinking off'),
	on: $t('thinking on'),
	minimal: $t('thinking minimal'),
	low: $t('thinking low'),
	medium: $t('thinking medium'),
	high: $t('thinking high'),
	xhigh: $t('thinking extra high'),
	max: $t('thinking max'),
} as Record<string, string>;

onMount(load);

async function load() {
	await lastWrite;
	try {
		saved = written = await Client.getAiServices();
	} catch (reason) {
		// Show no controls: saving now would overwrite the real settings.
		error = $t('Unable to load AI settings: {error}', { error: reason });
		return;
	}
	for (const entry of saved.services) void loadKey(entry);
}

async function loadKey(entry: AiServiceEntry) {
	if (isLocal(entry) || !entry.service_address) return;
	try {
		setKey(entry, await Client.getAiKeyConfigured(entry));
	} catch {
		error = $t('Harper could not read the keys in its keychain item.');
	}
}

/** Entries with the same address share a key. */
function setKey(service: AiService, configured: boolean) {
	for (const entry of saved?.services ?? []) {
		if (sharesKey(entry, service)) keys[entry.id] = configured;
	}
}

function save(change: (current: AiServices) => AiServices) {
	if (!saved) return Promise.resolve(false);
	saved = change(saved);
	error = '';
	newestSave = write(saved);
	return newestSave;
}

async function write(next: AiServices): Promise<boolean> {
	const writing = lastWrite.then(() => Client.setAiServices(next));
	lastWrite = writing.then(
		() => {},
		() => {},
	);
	try {
		written = await writing;
		if (saved === next) saved = written;
		return true;
	} catch (reason) {
		// A newer change contains this one, so its result counts.
		if (saved !== next) return await newestSave;
		saved = written;
		error = $t('Unable to save AI settings: {error}', { error: reason });
		return false;
	}
}

const saveServices = (change: (services: AiServiceEntry[]) => AiServiceEntry[]) =>
	save((current) => ({ ...current, services: change(current.services) }));

async function changeEntry(id: string, change: Partial<AiServiceEntry>) {
	if (Object.keys(change).some((key) => !['name', 'enabled'].includes(key))) tests[id] = null;
	const relocated = 'service_address' in change || 'provider' in change;
	// The key of the old address says nothing about the new one.
	if (relocated) keys = { ...keys, [id]: false };
	const worked = await saveServices((services) =>
		services.map((entry) => (entry.id === id ? { ...entry, ...change } : entry)),
	);
	const entry = saved?.services.find((entry) => entry.id === id);
	if (relocated && entry) void loadKey(entry);
	// The details must already show the change when this returns.
	await tick();
	return worked;
}

/** What was tested with another key says nothing now. */
function forgetTests(service: AiService) {
	for (const entry of saved?.services ?? []) {
		if (sharesKey(entry, service)) tests[entry.id] = null;
	}
}

async function saveKey(key: string, service: AiService) {
	error = '';
	try {
		await Client.saveAiApiKey(key, service);
	} catch (reason) {
		error = $t('Unable to save the key: {error}', { error: reason });
		return false;
	}
	setKey(service, true);
	forgetTests(service);
	return true;
}

/** Deletes a key after turning off every service that needs it. */
async function deleteKey(service: AiService) {
	const { provider, service_address } = service;
	const target = { provider, service_address };
	const uses = (entry: AiServiceEntry) => entry.enabled && sharesKey(entry, target);
	if (!isLocal(target) && saved?.services.some(uses)) {
		const off = await saveServices((services) =>
			services.map((entry) => (uses(entry) ? { ...entry, enabled: false } : entry)),
		);
		if (!off) return false;
	}
	error = '';
	try {
		await Client.deleteAiApiKey(target);
	} catch (reason) {
		error = $t('Unable to delete the key: {error}', { error: reason });
		return false;
	}
	setKey(target, false);
	forgetTests(target);
	return true;
}

async function add(service: AiService, name: string) {
	adding = false;
	const names = services.map((entry) => entry.name);
	let number = 1;
	const numbered = () => (number === 1 ? name : `${name} ${number}`);
	while (names.includes(numbered())) number += 1;
	const id = `service-${Date.now().toString(36)}-${services.length}`;
	const entry: AiServiceEntry = {
		...service,
		id,
		name: numbered(),
		model: '',
		enabled: false,
		runs_elsewhere: false,
		local: isLocal(service),
	};
	if (await saveServices((services) => [...services, entry])) openId = id;
}

async function remove(entry: AiServiceEntry) {
	if (!(await saveServices((services) => services.filter(({ id }) => id !== entry.id)))) return;
	openId = '';
	if (!entry.service_address || saved?.services.some((other) => sharesKey(other, entry))) return;
	await deleteKey(entry);
}

/** Puts an entry in the place of another one of its group. */
function moved(services: AiServiceEntry[], id: string, target: string) {
	const from = services.findIndex((entry) => entry.id === id);
	const to = services.findIndex((entry) => entry.id === target);
	if (from < 0 || to < 0 || services[from].local !== services[to].local) return services;
	const next = [...services];
	next.splice(to, 0, ...next.splice(from, 1));
	return next;
}

function drag(event: PointerEvent, id: string) {
	if (event.button !== 0) return;
	event.preventDefault();
	dragged = id;
	dragOrder = services;
}

function dragOver(event: PointerEvent) {
	if (!dragOrder) return;
	const row = document.elementFromPoint(event.clientX, event.clientY)?.closest('[data-service]');
	const target = row?.getAttribute('data-service');
	if (target && target !== dragged) dragOrder = moved(dragOrder, dragged, target);
}

function drop() {
	const ids = dragOrder?.map((entry) => entry.id);
	const id = dragged;
	dragOrder = null;
	dragged = '';
	if (!ids || !saved || ids.join() === saved.services.map((entry) => entry.id).join()) return;
	const target = saved.services[ids.indexOf(id)]?.id;
	if (target) void saveServices((services) => moved(services, id, target));
}

function status(
	entry: AiServiceEntry,
	hasKey: boolean | undefined,
	tested: boolean | null | undefined,
): [string, string] {
	if (!isLocal(entry) && hasKey === false)
		return entry.enabled ? [$t('No key'), 'bad'] : [$t('Add a key first'), ''];
	if (!entry.model) return [$t('Choose a model'), ''];
	if (tested === false) return [$t('Test failed'), 'bad'];
	if (!entry.enabled) return [$t('Off'), ''];
	if (tested) return [$t('Test passed'), 'ok'];
	return hasKey ? [$t('Key saved'), 'ok'] : [$t('On'), 'ok'];
}

function summary(entry: AiServiceEntry) {
	if (!entry.model) return $t('No model yet');
	const parts = [entry.model];
	if (entry.level) parts.push(levelNames[entry.level] ?? entry.level);
	if (!isLocal(entry) && !cloudPresetOf(entry)) parts.unshift(entry.service_address);
	return parts.join(' · ');
}
</script>

<!-- A row that moves in the list would lose a captured pointer. -->
<svelte:window on:pointermove={dragOver} on:pointerup={drop} on:pointercancel={drop} on:blur={drop} />

<section class="ai-page">
	{#if saved}
		<SettingRow>
			<h2>{$t('Check grammar with AI')}</h2>
			<p>{$t('Harper sends sentences to the services that are on, only while you use a selected input source.')}</p>
			<Toggle
				slot="control"
				appearance="settings"
				checked={saved.enabled}
				aria-label={$t('Check grammar with AI')}
				on:click={() => save((current) => ({ ...current, enabled: !current.enabled }))}
			/>
		</SettingRow>
		<div class="divider"></div>

		<p class="info" role="status">
			{#if !saved.enabled}
				{$t('AI checking is off. Harper sends nothing.')}
			{:else if !order.length}
				{$t('No service is on. Harper uses only its own rules.')}
			{:else if !leaving.length}
				<b>{$t('Only local services. Harper never changes to the cloud.')}</b><br />
				{$t('If none of them works, Harper uses only its own rules.')}
			{:else}
				{#if order.length > 1}{$t('Order now:')}{gap}<b>{order.map((entry) => entry.name).join(' → ')}</b>{$uiLanguage === 'zh' ? '。' : '. '}{$t('Harper uses the next one only if the one before fails.')}{gap}{/if}<b>{order.length > leaving.length ? $t('Sentences may leave this Mac and go to {names}.', { names }) : $t('Sentences leave this Mac and go to {names}.', { names })}</b>
			{/if}
		</p>

		{#each groups as group (group.local)}
			{#if group.entries.length}
				<div class="head">
					<h2>{group.title}</h2>
					<span>
						{#if group.local}
							{$t('Runs on this Mac. Always first, from top to bottom.')}
						{:else if !group.entries.some((entry) => entry.enabled)}
							{$t('All off. They get no sentences.')}
						{:else if order.length > leaving.length}
							{$t('Only if the ones above fail. May cost money.')}
						{:else}
							{$t('From top to bottom. May cost money.')}
						{/if}
					</span>
				</div>
				<ul>
					{#each group.entries as entry, index (entry.id)}
						{@const [state, color] = status(entry, keys[entry.id], tests[entry.id])}
						<li data-service={entry.id} class:dragged={entry.id === dragged}>
							<div class="row">
								<!-- The buttons in the details do the same with the keyboard. -->
								<span class="grip" aria-hidden="true" on:pointerdown={(event) => drag(event, entry.id)}>
									<svg width="10" height="16" viewBox="0 0 10 16" fill="currentColor">
										{#each [3, 8, 13] as y}<circle cx="2.5" cy={y} r="1.3" /><circle cx="7.5" cy={y} r="1.3" />{/each}
									</svg>
								</span>
								<span class="number" class:on={entry.enabled}>{entry.enabled ? order.indexOf(entry) + 1 : ''}</span>
								<div class="name">
									<b>{entry.name}</b>
									<span>{summary(entry)}</span>
								</div>
								<span class={`state ${color}`}>{state}</span>
								<Toggle
									appearance="settings"
									checked={entry.enabled}
									disabled={!entry.enabled && !canUse(entry, keys[entry.id])}
									aria-label={$t('Use {name}', { name: entry.name })}
									on:click={() => changeEntry(entry.id, { enabled: !entry.enabled })}
								/>
								<button
									type="button"
									class="open"
									aria-expanded={openId === entry.id}
									aria-label={$t('Settings of {name}', { name: entry.name })}
									on:click={() => (openId = openId === entry.id ? '' : entry.id)}
								>
									<svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d={openId === entry.id ? 'M2 4l4 4 4-4' : 'M4 2l4 4-4 4'} /></svg>
								</button>
							</div>
							{#if isLocal(entry) && !entry.local}
								<p class="warning">{$t('The address is on this Mac, but the model runs in another place. Your sentences leave this Mac.')}</p>
							{/if}
							{#if openId === entry.id}
								<AiServiceDetails
									{entry}
									keyShared={services.some((other) => other !== entry && sharesKey(other, entry))}
									canMoveUp={index > 0}
									canMoveDown={index < group.entries.length - 1}
									save={(change) => changeEntry(entry.id, change)}
									{saveKey}
									{deleteKey}
									on:key={(event) => setKey(entry, event.detail)}
									on:tested={(event) => (tests[entry.id] = event.detail)}
									on:move={(event) => saveServices((services) => moved(services, entry.id, group.entries[index + event.detail].id))}
									on:remove={() => remove(entry)}
								/>
							{/if}
						</li>
					{/each}
				</ul>
			{/if}
		{/each}

		<div class="add-line">
			<Button unstyled class="button" on:click={() => (adding = true)}>＋ {$t('Add a service')}</Button>
			<p>{$t('You can add the same service twice, with different models.')}</p>
		</div>
	{/if}
	{#if error}<p class="bad" role="alert">{error}</p>{/if}
</section>

{#if adding}
	<AddAiService close={() => (adding = false)} {add} />
{/if}

<style>
	h2 {
		margin-bottom: 2px;
	}
	.divider {
		margin: 18px 0;
	}
	.info {
		padding: 10px 13px;
		border-radius: 7px;
		background: #edf3fe;
		color: var(--settings-ink-2);
		line-height: 1.6;
	}
	.head {
		display: flex;
		align-items: baseline;
		gap: 10px;
		margin: 18px 0 9px;
	}
	.head h2 {
		margin: 0;
		font-size: 14.5px;
	}
	.head span,
	.name span,
	.state,
	.add-line p {
		color: var(--settings-ink-3);
		font-size: 12.5px;
	}
	ul {
		margin: 0;
		padding: 0;
		border: 0.5px solid var(--settings-line-strong);
		border-radius: 9px;
		background: #fff;
		list-style: none;
	}
	li + li {
		border-top: 0.5px solid var(--settings-line);
	}
	.dragged {
		background: #f1f6ff;
	}
	.row {
		display: flex;
		align-items: center;
		gap: 10px;
		min-height: 34px;
		padding: 11px 14px;
	}
	.grip {
		display: flex;
		color: #8b8578;
		cursor: grab;
		touch-action: none;
	}
	.number {
		flex: none;
		width: 20px;
		height: 20px;
		border-radius: 50%;
		color: #1d4fa8;
		font-size: 12px;
		font-weight: 700;
		line-height: 20px;
		text-align: center;
	}
	.number.on {
		background: #e3ecfb;
	}
	.name {
		flex: 1;
		min-width: 0;
		line-height: 1.4;
	}
	.name > * {
		display: block;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.open {
		display: flex;
		padding: 6px;
		border: 0;
		background: transparent;
		color: var(--settings-ink-3);
	}
	.warning {
		padding: 0 14px 11px 64px;
		color: #b42318;
		font-size: 12.5px;
	}
	.add-line {
		display: flex;
		align-items: center;
		gap: 9px;
		margin-top: 18px;
	}
	.state.ok {
		color: #1a7a4e;
	}
	.state.bad,
	.bad {
		color: #b42318;
	}
</style>
