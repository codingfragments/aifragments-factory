import { describe, expect, it } from 'vitest';
import { parseSafeMarkdownBlocks } from './markdown-blocks';

describe('parseSafeMarkdownBlocks (XSS-safe structured renderer)', () => {
  it('parses headings, bullet lists, inline code/bold, and fenced code blocks without HTML injection', () => {
    const md = [
      '## Summary',
      '',
      'Implemented **safe** `parseSafeMarkdownBlocks` with <script>alert(1)</script> preserved as text.',
      '',
      '- Item **one**',
      '- Item `two`',
      '',
      '```ts',
      'const x = "<img onerror=alert(1)>";',
      '```',
    ].join('\n');

    const blocks = parseSafeMarkdownBlocks(md);
    expect(blocks.map((b) => b.kind)).toEqual(['heading', 'paragraph', 'list', 'code']);
    expect(blocks[0]).toEqual({
      kind: 'heading',
      level: 2,
      inlines: [{ kind: 'text', text: 'Summary' }],
    });
    expect(blocks[1]).toEqual({
      kind: 'paragraph',
      inlines: [
        { kind: 'text', text: 'Implemented ' },
        { kind: 'bold', text: 'safe' },
        { kind: 'text', text: ' ' },
        { kind: 'code', text: 'parseSafeMarkdownBlocks' },
        { kind: 'text', text: ' with <script>alert(1)</script> preserved as text.' },
      ],
    });
    expect(blocks[3]).toEqual({
      kind: 'code',
      lang: 'ts',
      code: 'const x = "<img onerror=alert(1)>";',
    });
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
      '##### five-hashes heading',
    ].join('\n');

    const blocks = parseSafeMarkdownBlocks(md);
    expect(blocks.map((b) => b.kind)).toEqual(['code', 'code', 'paragraph']);
    expect(blocks[0]).toEqual({
      kind: 'code',
      lang: 'rust',
      code: 'fn main() {}',
    });
    expect(blocks[1]).toEqual({
      kind: 'code',
      lang: 'markdown',
      code: '```nested',
    });
    expect(blocks[2]).toEqual({
      kind: 'paragraph',
      inlines: [{ kind: 'text', text: '####\n#no-space-heading\n##### five-hashes heading' }],
    });
  });
});
