import type { Linter } from 'harper.js';
import { beforeEach, expect, test, vi } from 'vitest';
import { Client } from './client';

const TEXT = 'This is an tset. We like it.';
const empty = '{"context_hashes":[]}';
let saved = empty;

vi.mock('@tauri-apps/api/core', () => ({
	invoke: async (command: string, args?: { ignoredLints: string }) => {
		switch (command) {
			case 'get_ignored_lints':
				return saved;
			case 'ignore_lint':
				saved = args?.ignoredLints ?? saved;
				return;
			case 'get_dialect':
				return 'American';
			case 'get_lint_config':
				return {};
			default:
				return [];
		}
	},
}));

// jsdom has no web workers.
vi.mock('harper.js', async (original) => {
	const harper = await original<typeof import('harper.js')>();
	return { ...harper, WorkerLinter: harper.LocalLinter };
});

const problems = async (linter: Linter) =>
	(await linter.lint(TEXT)).filter((lint) => lint.get_problem_text() === 'tset');

beforeEach(() => {
	saved = empty;
});

test.each([
	[
		'one problem',
		async (linter: Linter) => {
			const [lint] = await problems(linter);
			await linter.ignoreLintHash(await linter.contextHash(TEXT, lint));
		},
	],
	['all problems', async (linter: Linter) => linter.ignoreLints(TEXT, await linter.lint(TEXT))],
])(
	'ignoring %s in the editor lasts after it is opened again',
	async (_, ignore) => {
		const linter = await Client.createEditorLinter();
		expect(await problems(linter)).toHaveLength(1);
		await ignore(linter);
		expect(await problems(linter)).toHaveLength(0);

		expect(saved).not.toBe(empty);
		expect(await problems(await Client.createEditorLinter())).toHaveLength(0);
	},
	60_000,
);
