// The settings window's editor finds, applies and ignores problems through lint-framework,
// which has no tests of its own. jsdom has no layout, so the tests stand in for it.
import { type Lint, type Linter, SuggestionKind } from 'harper.js';
import { afterEach, beforeAll, beforeEach, expect, test, vi } from 'vitest';
import {
	LintFramework,
	type UnpackedLint,
	unpackLint,
} from '../../../packages/lint-framework/dist/index';

const rect = {
	x: 10,
	y: 10,
	left: 10,
	top: 10,
	right: 60,
	bottom: 30,
	width: 50,
	height: 20,
} as DOMRect;

function problem(source: string, word: string, replacement: string): UnpackedLint {
	const start = source.indexOf(word);
	return {
		span: { start, end: start + word.length },
		message_html: 'Fix this',
		problem_text: word,
		lint_kind: 'Spelling',
		lint_kind_pretty: 'Spelling',
		suggestions: [{ kind: SuggestionKind.Replace, replacement_text: replacement }],
		context_hash: '42',
		source,
	};
}

function paragraph(text: string): HTMLElement {
	const p = document.createElement('p');
	p.textContent = text;
	document.body.append(p);
	return p;
}

beforeAll(() => {
	vi.stubGlobal('CSS', { supports: () => false });
	Object.defineProperty(HTMLElement.prototype, 'innerText', {
		configurable: true,
		get() {
			return this.textContent;
		},
	});
	const matches = Element.prototype.matches;
	Element.prototype.matches = function (selector: string) {
		return selector !== ':popover-open' && matches.call(this, selector);
	};
	HTMLElement.prototype.showPopover = () => {};
	HTMLElement.prototype.hidePopover = () => {};
	Element.prototype.getBoundingClientRect = () => rect;
	Range.prototype.getBoundingClientRect = () => rect;
	Range.prototype.getClientRects = () => [rect] as unknown as DOMRectList;
});

beforeEach(() => {
	vi.useFakeTimers();
});

afterEach(() => {
	vi.useRealTimers();
	document.body.replaceChildren();
});

test('finds a problem and replaces only that word', async () => {
	const text = 'I recieve mail.';
	const p = paragraph(text);
	const framework = new LintFramework(
		async (source) => ({ SpellCheck: [problem(source, 'recieve', 'receive')] }),
		{},
	);
	framework.addTarget(p);
	await vi.advanceTimersByTimeAsync(100);

	const boxes = framework.getLastIgnorableLintBoxes();
	expect(boxes.map((box) => [box.rule, box.range?.toString()])).toEqual([
		['SpellCheck', 'recieve'],
	]);

	boxes[0].applySuggestion(boxes[0].lint.suggestions[0]);
	expect(p.textContent).toBe('I receive mail.');
});

test('hides a problem once its word changes, and moves it when earlier text changes', async () => {
	const p = paragraph('I recieve mail.');
	let answer: ((lints: Record<string, UnpackedLint[]>) => void) | undefined;
	let calls = 0;
	const framework = new LintFramework(async (source) => {
		calls++;
		if (calls === 1) return { SpellCheck: [problem(source, 'recieve', 'receive')] };
		// Later checks never answer, so only the first result is left.
		return new Promise((resolve) => {
			answer = resolve;
		});
	}, {});
	framework.addTarget(p);
	await vi.advanceTimersByTimeAsync(100);

	p.textContent = 'Today I recieve mail.';
	await vi.advanceTimersByTimeAsync(1100);
	expect(answer).toBeDefined();
	expect(framework.getLastIgnorableLintBoxes()[0].range?.toString()).toBe('recieve');

	p.textContent = 'Today I receive mail.';
	await vi.advanceTimersByTimeAsync(1100);
	expect(framework.getLastIgnorableLintBoxes()).toEqual([]);
});

test('ignoring a problem reports its hash and checks again', async () => {
	const p = paragraph('I recieve mail.');
	const ignored: string[] = [];
	const framework = new LintFramework(
		async (source): Promise<Record<string, UnpackedLint[]>> =>
			ignored.length > 0 ? {} : { SpellCheck: [problem(source, 'recieve', 'receive')] },
		{
			ignoreLint: async (hash) => {
				ignored.push(hash);
			},
		},
	);
	framework.addTarget(p);
	await vi.advanceTimersByTimeAsync(100);

	await framework.getLastIgnorableLintBoxes()[0].ignoreLint?.();
	await vi.advanceTimersByTimeAsync(100);
	expect(ignored).toEqual(['42']);
	expect(framework.getLastIgnorableLintBoxes()).toEqual([]);
	expect(p.textContent).toBe('I recieve mail.');
});

test('copies a problem out of the engine', async () => {
	const free = vi.fn();
	const lint = {
		span: () => ({ start: 2, end: 9, free }),
		message_html: () => 'Fix this',
		get_problem_text: () => 'recieve',
		lint_kind: () => 'Spelling',
		lint_kind_pretty: () => 'Spelling',
		suggestions: () => [
			{ kind: () => SuggestionKind.Replace, get_replacement_text: () => 'receive', free },
		],
	} as unknown as Lint;
	const linter = { contextHash: async () => 42n } as unknown as Linter;

	const text = 'I recieve mail.';
	expect(await unpackLint(text, lint, linter)).toEqual(problem(text, 'recieve', 'receive'));
	expect(free).toHaveBeenCalledTimes(2);
});
