import { describe, expect, it } from 'vitest';
import { isSafeMarkdownHref, parseSafeMarkdownBlocks, promotionMarkdown } from './markdown-blocks';

it('renders addition-only promotion headings without dropping mixed diff content', () => {
	expect(promotionMarkdown('+ ## Title\n+\n+ Body')).toBe('## Title\n\nBody');
	for (const input of ['## Note\n+ bullet', '- old\n+ new', '@@ -1 +1 @@\n+ foo']) {
		expect(promotionMarkdown(input)).toBe(input);
	}
});

describe('parseSafeMarkdownBlocks (XSS-safe universal renderer)', () => {
	it('parses headings, bullet/task lists, inline code/bold/italic/safe links, tables, blockquotes, and fenced code blocks without HTML injection', () => {
		const md = [
			'## Summary',
			'',
			'Implemented **safe** *Markdown* `parseSafeMarkdownBlocks` with [Docs](https://example.com/docs) and [XSS](javascript:alert(1)) plus <script>alert(1)</script>.',
			'',
			'> Important architectural note',
			'',
			'- [x] Task **one**',
			'- [ ] Task `two`',
			'',
			'| Col A | Col B |',
			'| --- | --- |',
			'| val1 | `val2` |',
			'',
			'---',
			'',
			'```ts',
			'const x = "<img onerror=alert(1)>";',
			'```'
		].join('\n');

		const blocks = parseSafeMarkdownBlocks(md);
		expect(blocks.map((b) => b.kind)).toEqual([
			'heading',
			'paragraph',
			'blockquote',
			'list',
			'table',
			'hr',
			'code'
		]);
		expect(blocks[0]).toEqual({
			kind: 'heading',
			level: 2,
			inlines: [{ kind: 'text', text: 'Summary' }]
		});
		expect(blocks[1]).toEqual({
			kind: 'paragraph',
			inlines: [
				{ kind: 'text', text: 'Implemented ' },
				{ kind: 'bold', text: 'safe' },
				{ kind: 'text', text: ' ' },
				{ kind: 'italic', text: 'Markdown' },
				{ kind: 'text', text: ' ' },
				{ kind: 'code', text: 'parseSafeMarkdownBlocks' },
				{ kind: 'text', text: ' with ' },
				{ kind: 'link', label: 'Docs', href: 'https://example.com/docs' },
				{ kind: 'text', text: ' and [XSS](javascript:alert(1)) plus <script>alert(1)</script>.' }
			]
		});
		expect(blocks[3]).toEqual({
			kind: 'list',
			ordered: false,
			items: [
				{
					checked: true,
					inlines: [
						{ kind: 'text', text: 'Task ' },
						{ kind: 'bold', text: 'one' }
					]
				},
				{
					checked: false,
					inlines: [
						{ kind: 'text', text: 'Task ' },
						{ kind: 'code', text: 'two' }
					]
				}
			]
		});
		expect(blocks[4]).toEqual({
			kind: 'table',
			headers: [[{ kind: 'text', text: 'Col A' }], [{ kind: 'text', text: 'Col B' }]],
			rows: [[[{ kind: 'text', text: 'val1' }], [{ kind: 'code', text: 'val2' }]]]
		});
		expect(blocks[6]).toEqual({
			kind: 'code',
			lang: 'ts',
			code: 'const x = "<img onerror=alert(1)>";'
		});
	});

	it('strictly validates safe link hrefs and rejects javascript:/data:/protocol-relative URLs', () => {
		expect(isSafeMarkdownHref('https://github.com/org/repo')).toBe(true);
		expect(isSafeMarkdownHref('http://localhost:5173/runs/1')).toBe(true);
		expect(isSafeMarkdownHref('/runs/run-1')).toBe(true);
		expect(isSafeMarkdownHref('#section-1')).toBe(true);
		expect(isSafeMarkdownHref('javascript:alert(1)')).toBe(false);
		expect(isSafeMarkdownHref('data:text/html,<script>')).toBe(false);
		expect(isSafeMarkdownHref('//evil.example.com')).toBe(false);
		expect(isSafeMarkdownHref('/\\evil.example.com')).toBe(false);
	});

	it('always terminates on fence metadata, four-backtick fences, and malformed headings (PR 2 P1 #13)', () => {
		const md = [
			'```rust title="example" showLineNumbers',
			'fn main() {}',
			'```',
			'',
			'````markdown',
			'```nested',
			'````',
			'',
			'####',
			'#no-space-heading',
			'####### seven-hashes heading'
		].join('\n');

		const blocks = parseSafeMarkdownBlocks(md);
		expect(blocks.map((b) => b.kind)).toEqual(['code', 'code', 'paragraph']);
		expect(blocks[0]).toEqual({
			kind: 'code',
			lang: 'rust',
			code: 'fn main() {}'
		});
		expect(blocks[1]).toEqual({
			kind: 'code',
			lang: 'markdown',
			code: '```nested'
		});
		expect(blocks[2]).toEqual({
			kind: 'paragraph',
			inlines: [{ kind: 'text', text: '####\n#no-space-heading\n####### seven-hashes heading' }]
		});
	});
});
