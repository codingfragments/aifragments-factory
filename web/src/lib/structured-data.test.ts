import { describe, expect, it } from 'vitest';
import {
	formatStructuredPreview,
	isMarkdownStringValue,
	nodeMatchesSearch,
	parseStructuredData,
	safeStringifyStructured
} from './structured-data';

describe('structured-data helpers (Phase C1 Item #2)', () => {
	it('parses JSON objects/arrays and YAML documents while rejecting plain Markdown prose', () => {
		const jsonObj = parseStructuredData('{"repo_id":"r1","summary":"## Plan\\n- step 1"}');
		expect(jsonObj).not.toBeNull();
		expect(jsonObj!.format).toBe('json');
		expect(jsonObj!.topLevelKind).toBe('object');
		expect(jsonObj!.entryCount).toBe(2);
		expect(formatStructuredPreview(jsonObj!)).toBe('JSON object · 2 keys (repo_id, summary)');

		const jsonArr = parseStructuredData('[{"pr_number":6}]');
		expect(jsonArr!.format).toBe('json');
		expect(jsonArr!.topLevelKind).toBe('array');
		expect(formatStructuredPreview(jsonArr!)).toBe('JSON array · 1 item');

		const planYaml = parseStructuredData(
			'plan_version: 1\nsummary: |\n  ## Goal\n  Ship phase C1\nchanges:\n  - id: ch-1\n    title: Viewer\n'
		);
		expect(planYaml).not.toBeNull();
		expect(planYaml!.format).toBe('yaml');
		expect(planYaml!.topKeys).toEqual(['plan_version', 'summary', 'changes']);

		// Plain Markdown prose MUST NOT be misclassified as structured YAML
		expect(parseStructuredData('## Summary\n- item one\n- item two')).toBeNull();
		expect(parseStructuredData('Just a plain sentence with a colon: hello')).toBeNull();
		expect(parseStructuredData('42')).toBeNull();
	});

	it('detects Markdown properties strictly without mangling shell commands, code, paths, or nested JSON', () => {
		// Positive cases: structural Markdown cues
		expect(isMarkdownStringValue('## Summary\n- Added JSON viewer\n- Added YAML viewer')).toBe(true);
		expect(isMarkdownStringValue('See [PR #74](https://github.com/org/repo/pull/74) for details.')).toBe(true);
		expect(isMarkdownStringValue('Use **strict** detection with `MarkdownView`.')).toBe(true);
		expect(isMarkdownStringValue('Example:\n```ts\nconst x = 1;\n```')).toBe(true);

		// Positive case: known prose key with multi-line text
		expect(isMarkdownStringValue('Line one of description\nLine two of description', 'description')).toBe(true);

		// Negative cases: shell commands, code, URLs, paths, SHAs, nested JSON
		expect(isMarkdownStringValue('git status && cargo test --workspace', 'command')).toBe(false);
		expect(isMarkdownStringValue('git -C /tmp/repo worktree add --detach /tmp/a main\ncd /tmp/a', 'command')).toBe(false);
		expect(isMarkdownStringValue('import { foo } from "./bar";\nexport const x = foo();', 'code')).toBe(false);
		expect(isMarkdownStringValue('https://github.com/codingfragments/aifragments-factory/pull/74', 'url')).toBe(false);
		expect(isMarkdownStringValue('/Users/dev/project/src/lib/structured-data.ts', 'path')).toBe(false);
		expect(isMarkdownStringValue('a3623fabcd65f71f0945dae7cd0f1c48dd76ba03', 'head_sha')).toBe(false);
		expect(isMarkdownStringValue('{"nested": "**bold**"}', 'content')).toBe(false);
		// Pass 1 P2 #6: Machine-oriented keys & relative path globs with markdown-like asterisks MUST stay raw!
		expect(isMarkdownStringValue('echo "**building**"', 'command')).toBe(false);
		expect(isMarkdownStringValue('src/**/lib/**/file.ts', 'path')).toBe(false);
		expect(isMarkdownStringValue('src/**/lib/**/file.ts')).toBe(false);
	});

	it('searches keys and nested values case-insensitively and handles cyclic/deep structures safely (Pass 1 P1 #1)', () => {
		const data = {
			plan_version: 2,
			changes: [{ id: 'ch-1', summary: 'Catppuccin Macchiato Theme' }]
		};
		expect(nodeMatchesSearch(null, data, 'macchiato')).toBe(true);
		expect(nodeMatchesSearch(null, data, 'plan_version')).toBe(true);
		expect(nodeMatchesSearch(null, data, 'nonexistent-token')).toBe(false);

		// Cyclic YAML MUST be rejected cleanly at parse time!
		const cyclicYaml = 'root: &self\n  child: *self\n';
		expect(parseStructuredData(cyclicYaml, 'yaml')).toBeNull();

		// Cyclic JS object passed directly to search & safeStringify MUST terminate cleanly!
		const cyc: Record<string, unknown> = { name: 'loop' };
		cyc.self = cyc;
		expect(nodeMatchesSearch(null, cyc, 'missing')).toBe(false);
		expect(safeStringifyStructured(cyc)).toContain('[Circular]');

		// Deeply nested object (> 40 levels) MUST not throw on search or safeStringify!
		let deep: Record<string, unknown> = { leaf: 'target' };
		for (let i = 0; i < 45; i += 1) {
			deep = { nested: deep };
		}
		expect(nodeMatchesSearch(null, deep, 'missing')).toBe(false);
		expect(safeStringifyStructured(deep, 6)).toContain('[Object(');
	});
});
