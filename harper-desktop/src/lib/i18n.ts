import { derived, writable } from 'svelte/store';
import type { UiLanguage } from './client';
import { zh } from './zh';

export const uiLanguage = writable<UiLanguage>('en');

/**
 * Translates an English text of the interface, which is also its key. Text without a translation
 * stays in English. `{name}` is replaced by `values.name`.
 */
export const t = derived(
	uiLanguage,
	(language) =>
		(text: string, values: Record<string, unknown> = {}) =>
			(language === 'zh' && Object.hasOwn(zh, text) ? zh[text] : text).replace(
				/\{(\w+)\}/g,
				(placeholder, name) => (name in values ? String(values[name]) : placeholder),
			),
);
