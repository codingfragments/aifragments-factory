import { describe, expect, it } from 'vitest';
import { parseSafeMarkdownBlocks } from './markdown-blocks';

describe('markdown-blocks XSS-safe assistant renderer (PR 2)', () => {
	it('parses headings, bullet lists, fenced code blocks, and inline code/bold without HTML execution', () => {
		const md = [
			'## Summary',
			'Updated **plan.yaml** with `target_repos` and `<script>alert(1)</script>`.',
			'- First **check**',
			'- Second `item`',
			'```yaml',
			'plan_version: 1',
			'```'
		].join('\n');

		const blocks = parseSafeMarkdownBlocks(md);
		expect(blocks.map((b) => b.kind)).toEqual(['heading', 'paragraph', 'list', 'code']);
		expect(blocks[0]).toMatchObject({ kind: 'heading', level: 2 });
		expect(blocks[3]).toEqual({ kind: 'code', language: 'yaml', code: 'plan_version: 1' });
	});
});
