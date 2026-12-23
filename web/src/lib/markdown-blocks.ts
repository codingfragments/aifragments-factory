/**
 * Lightweight, strictly XSS-safe structured Markdown parser for assistant chat bubbles.
 * Produces plain typed AST nodes rendered via Svelte text nodes — ZERO `{@html}`!
 * Guarantees strict forward progress on EVERY input line (never loops on unusual fences/syntax).
 */

export type InlineRun =
  | { kind: 'text'; text: string }
  | { kind: 'code'; text: string }
  | { kind: 'bold'; text: string };

export type MarkdownBlock =
  | { kind: 'heading'; level: number; inlines: InlineRun[] }
  | { kind: 'code'; lang: string; code: string }
  | { kind: 'list'; items: InlineRun[][] }
  | { kind: 'paragraph'; inlines: InlineRun[] };

const FENCE_OPEN_RE = /^(`{3,})(.*)$/;
const HEADING_RE = /^(#{1,4})\s+(.+)$/;
const LIST_ITEM_RE = /^\s*[-*]\s+(.+)$/;

function isBlockStarter(line: string): boolean {
  const t = line.trim();
  return (
    t.length === 0 ||
    FENCE_OPEN_RE.test(t) ||
    HEADING_RE.test(t) ||
    LIST_ITEM_RE.test(line)
  );
}

export function parseInlineRuns(text: string): InlineRun[] {
  const runs: InlineRun[] = [];
  const tokenRe = /(`[^`\n]+`|\*\*[^*\n]+\*\*)/g;
  let last = 0;
  for (const m of text.matchAll(tokenRe)) {
    const idx = m.index ?? 0;
    if (idx > last) {
      runs.push({ kind: 'text', text: text.slice(last, idx) });
    }
    const raw = m[0];
    if (raw.startsWith('`') && raw.endsWith('`')) {
      runs.push({ kind: 'code', text: raw.slice(1, -1) });
    } else if (raw.startsWith('**') && raw.endsWith('**')) {
      runs.push({ kind: 'bold', text: raw.slice(2, -2) });
    } else {
      runs.push({ kind: 'text', text: raw });
    }
    last = idx + raw.length;
  }
  if (last < text.length) {
    runs.push({ kind: 'text', text: text.slice(last) });
  }
  return runs.length > 0 ? runs : [{ kind: 'text', text }];
}

export function parseSafeMarkdownBlocks(input: string): MarkdownBlock[] {
  const lines = input.replace(/\r\n/g, '\n').split('\n');
  const blocks: MarkdownBlock[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();
    if (!trimmed) {
      i += 1;
      continue;
    }

    // Fenced code block — accepts 3+ backticks and arbitrary info strings (e.g. ```rust title="foo")
    const fenceMatch = trimmed.match(FENCE_OPEN_RE);
    if (fenceMatch) {
      const fenceLen = fenceMatch[1].length;
      const info = fenceMatch[2].trim();
      const lang = info.split(/\s+/)[0] ?? '';
      i += 1;
      const codeLines: string[] = [];
      const closeRe = new RegExp(`^\`{${fenceLen},}\\s*$`);
      while (i < lines.length && !closeRe.test(lines[i].trim())) {
        codeLines.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) i += 1;
      blocks.push({ kind: 'code', lang, code: codeLines.join('\n') });
      continue;
    }

    // Heading (# .. #### followed by space)
    const headingMatch = trimmed.match(HEADING_RE);
    if (headingMatch) {
      blocks.push({
        kind: 'heading',
        level: headingMatch[1].length,
        inlines: parseInlineRuns(headingMatch[2].trim()),
      });
      i += 1;
      continue;
    }

    // Bullet list
    if (LIST_ITEM_RE.test(line)) {
      const items: InlineRun[][] = [];
      while (i < lines.length) {
        const m = lines[i].match(LIST_ITEM_RE);
        if (!m) break;
        items.push(parseInlineRuns(m[1]));
        i += 1;
      }
      blocks.push({ kind: 'list', items });
      continue;
    }

    // Paragraph — guaranteed to advance `i` by at least 1 even for unusual lines!
    const paraLines: string[] = [lines[i]];
    i += 1;
    while (i < lines.length && !isBlockStarter(lines[i])) {
      paraLines.push(lines[i]);
      i += 1;
    }
    blocks.push({
      kind: 'paragraph',
      inlines: parseInlineRuns(paraLines.join('\n')),
    });
  }

  return blocks;
}
