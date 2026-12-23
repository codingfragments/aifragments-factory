export type InlineSegment =
	| { kind: 'text'; text: string }
	| { kind: 'code'; text: string }
	| { kind: 'bold'; text: string };

export type MarkdownBlock =
	| { kind: 'heading'; level: 1 | 2 | 3; inlines: InlineSegment[] }
	| { kind: 'code'; language: string; code: string }
	| { kind: 'list'; items: InlineSegment[][] }
	| { kind: 'paragraph'; inlines: InlineSegment[] };

const INLINE_RE = /`([^`\n]+)`|\*\*([^*\n]+)\*\*/g;

export function parseInlineMarkdown(line: string): InlineSegment[] {
	const out: InlineSegment[] = [];
	let lastIdx = 0;
	INLINE_RE.lastIndex = 0;
	let m: RegExpExecArray | null;
	while ((m = INLINE_RE.exec(line)) !== null) {
		if (m.index > lastIdx) {
			out.push({ kind: 'text', text: line.slice(lastIdx, m.index) });
		}
		if (m[1] !== undefined) {
			out.push({ kind: 'code', text: m[1] });
		} else if (m[2] !== undefined) {
			out.push({ kind: 'bold', text: m[2] });
		}
		lastIdx = INLINE_RE.lastIndex;
	}
	if (lastIdx < line.length) {
		out.push({ kind: 'text', text: line.slice(lastIdx) });
	}
	return out.length > 0 ? out : [{ kind: 'text', text: line }];
}

/**
 * Safe zero-`{@html}` structured Markdown block parser for assistant session output (PR 2 P2 #13).
 * Renders headings, fenced code blocks, bullet lists, paragraphs, inline code, and bold strictly
 * via Svelte text nodes — zero raw HTML injection surface.
 */
export function parseSafeMarkdownBlocks(raw: string): MarkdownBlock[] {
	const lines = raw.replace(/\r\n/g, '\n').split('\n');
	const blocks: MarkdownBlock[] = [];
	let i = 0;

	while (i < lines.length) {
		const line = lines[i];
		if (line.trim() === '') {
			i++;
			continue;
		}
		const fence = line.match(/^```([A-Za-z0-9_+-]*)\s*$/);
		if (fence) {
			const lang = fence[1] ?? '';
			const codeLines: string[] = [];
			i++;
			while (i < lines.length && !/^```\s*$/.test(lines[i])) {
				codeLines.push(lines[i]);
				i++;
			}
			if (i < lines.length) i++;
			blocks.push({ kind: 'code', language: lang, code: codeLines.join('\n') });
			continue;
		}
		const heading = line.match(/^(#{1,3})\s+(.+)$/);
		if (heading) {
			const level = Math.min(3, heading[1].length) as 1 | 2 | 3;
			blocks.push({ kind: 'heading', level, inlines: parseInlineMarkdown(heading[2].trim()) });
			i++;
			continue;
		}
		if (/^\s*[-*]\s+/.test(line)) {
			const items: InlineSegment[][] = [];
			while (i < lines.length && /^\s*[-*]\s+/.test(lines[i])) {
				items.push(parseInlineMarkdown(lines[i].replace(/^\s*[-*]\s+/, '').trim()));
				i++;
			}
			blocks.push({ kind: 'list', items });
			continue;
		}
		const paraLines: string[] = [];
		while (
			i < lines.length &&
			lines[i].trim() !== '' &&
			!/^```/.test(lines[i]) &&
			!/^#{1,3}\s+/.test(lines[i]) &&
			!/^\s*[-*]\s+/.test(lines[i])
		) {
			paraLines.push(lines[i]);
			i++;
		}
		blocks.push({ kind: 'paragraph', inlines: parseInlineMarkdown(paraLines.join('\n')) });
	}
	return blocks;
}
