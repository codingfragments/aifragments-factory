/**
 * Strictly XSS-safe structured Markdown parser for all Factory UI surfaces (`fb-a75b0677`).
 * Produces plain typed AST nodes rendered via Svelte text nodes — ZERO `{@html}`!
 * Guarantees strict forward progress on EVERY input line (never loops on unusual syntax).
 */

export type InlineRun =
	| { kind: 'text'; text: string }
	| { kind: 'code'; text: string }
	| { kind: 'bold'; text: string }
	| { kind: 'italic'; text: string }
	| { kind: 'link'; label: string; href: string };

export interface ListItemNode {
	checked: boolean | null;
	inlines: InlineRun[];
}

export type MarkdownBlock =
	| { kind: 'heading'; level: number; inlines: InlineRun[] }
	| { kind: 'code'; lang: string; code: string }
	| { kind: 'hr' }
	| { kind: 'blockquote'; inlines: InlineRun[] }
	| { kind: 'table'; headers: InlineRun[][]; rows: InlineRun[][][] }
	| { kind: 'list'; ordered: boolean; items: ListItemNode[] }
	| { kind: 'paragraph'; inlines: InlineRun[] };

const FENCE_OPEN_RE = /^(`{3,})(.*)$/;
const HEADING_RE = /^(#{1,6})\s+(.+)$/;
const HR_RE = /^(-{3,}|\*{3,}|_{3,})\s*$/;
const BLOCKQUOTE_RE = /^\s*>\s?(.*)$/;
const UNORDERED_ITEM_RE = /^\s*[-*+]\s+(.+)$/;
const ORDERED_ITEM_RE = /^\s*\d+\.\s+(.+)$/;
const TASK_PREFIX_RE = /^\[([ xX])\]\s+(.*)$/;
const TABLE_SEP_RE = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$/;

export function isSafeMarkdownHref(raw: string): boolean {
	const trimmed = raw.trim();
	if (!trimmed) return false;
	// Allow http(s) URLs and safe same-origin absolute/hash paths; reject javascript:, data:, vbscript:, etc.
	if (trimmed.startsWith('https://') || trimmed.startsWith('http://')) {
		return !/[\x00-\x1f\x7f\s]/.test(trimmed);
	}
	if (trimmed.startsWith('/') && !trimmed.startsWith('//') && !trimmed.includes('\\')) {
		return !/[\x00-\x1f\x7f\s]/.test(trimmed);
	}
	if (trimmed.startsWith('#')) {
		return !/[\x00-\x1f\x7f\s]/.test(trimmed);
	}
	return false;
}

function splitTableRow(line: string): string[] {
	let s = line.trim();
	if (s.startsWith('|')) s = s.slice(1);
	if (s.endsWith('|')) s = s.slice(0, -1);
	return s.split('|').map((cell) => cell.trim());
}

function isTableStart(lines: string[], idx: number): boolean {
	if (idx + 1 >= lines.length) return false;
	const head = lines[idx];
	const sep = lines[idx + 1];
	return head.includes('|') && TABLE_SEP_RE.test(sep);
}

function isBlockStarter(lines: string[], idx: number): boolean {
	const line = lines[idx];
	const t = line.trim();
	return (
		t.length === 0 ||
		FENCE_OPEN_RE.test(t) ||
		HEADING_RE.test(t) ||
		HR_RE.test(t) ||
		BLOCKQUOTE_RE.test(line) ||
		UNORDERED_ITEM_RE.test(line) ||
		ORDERED_ITEM_RE.test(line) ||
		isTableStart(lines, idx)
	);
}

export function parseInlineRuns(text: string): InlineRun[] {
	const runs: InlineRun[] = [];
	const tokenRe = /(`[^`\n]+`|\*\*[^*\n]+\*\*|\[([^\]\n]+)\]\(([^)\n]+)\)|\*[^*\n]+\*)/g;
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
		} else if (raw.startsWith('[') && m[2] !== undefined && m[3] !== undefined) {
			const label = m[2];
			const href = m[3].trim();
			if (isSafeMarkdownHref(href)) {
				runs.push({ kind: 'link', label, href });
			} else {
				runs.push({ kind: 'text', text: raw });
			}
		} else if (raw.startsWith('*') && raw.endsWith('*') && raw.length > 2) {
			runs.push({ kind: 'italic', text: raw.slice(1, -1) });
		} else {
			runs.push({ kind: 'text', text: raw });
		}
		last = idx + raw.length;
	}
	if (last < text.length) {
		runs.push({ kind: 'text', text: text.slice(last) });
	}
	// Coalesce adjacent plain-text runs (e.g. rejected unsafe links) cleanly.
	const merged: InlineRun[] = [];
	for (const run of runs) {
		const prev = merged[merged.length - 1];
		if (run.kind === 'text' && prev && prev.kind === 'text') {
			prev.text += run.text;
		} else {
			merged.push(run);
		}
	}
	return merged.length > 0 ? merged : [{ kind: 'text', text }];
}

function parseListItem(rawItem: string): ListItemNode {
	const taskMatch = rawItem.match(TASK_PREFIX_RE);
	if (taskMatch) {
		return {
			checked: taskMatch[1].toLowerCase() === 'x',
			inlines: parseInlineRuns(taskMatch[2])
		};
	}
	return {
		checked: null,
		inlines: parseInlineRuns(rawItem)
	};
}

/** Strip only addition-only promotion markers. Keep mixed and unified diffs intact. */
export function promotionMarkdown(input: string): string {
	const lines = input.split(/\r?\n/);
	return lines.every((line) => !line.trim() || line === '+' || line.startsWith('+ '))
		? lines.map((line) => line.replace(/^\+ ?/, '')).join('\n')
		: input;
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

		// Fenced code block — accepts 3+ backticks and arbitrary info strings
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

		// Horizontal rule
		if (HR_RE.test(trimmed)) {
			blocks.push({ kind: 'hr' });
			i += 1;
			continue;
		}

		// Heading (# .. ###### followed by space)
		const headingMatch = trimmed.match(HEADING_RE);
		if (headingMatch) {
			blocks.push({
				kind: 'heading',
				level: headingMatch[1].length,
				inlines: parseInlineRuns(headingMatch[2].trim())
			});
			i += 1;
			continue;
		}

		// GFM Table
		if (isTableStart(lines, i)) {
			const headerCells = splitTableRow(lines[i]);
			i += 2; // skip header + separator
			const rows: InlineRun[][][] = [];
			while (i < lines.length && lines[i].trim().length > 0 && lines[i].includes('|')) {
				const cells = splitTableRow(lines[i]);
				rows.push(cells.map((c) => parseInlineRuns(c)));
				i += 1;
			}
			blocks.push({
				kind: 'table',
				headers: headerCells.map((h) => parseInlineRuns(h)),
				rows
			});
			continue;
		}

		// Blockquote
		if (BLOCKQUOTE_RE.test(line)) {
			const qLines: string[] = [];
			while (i < lines.length) {
				const m = lines[i].match(BLOCKQUOTE_RE);
				if (!m) break;
				qLines.push(m[1]);
				i += 1;
			}
			blocks.push({
				kind: 'blockquote',
				inlines: parseInlineRuns(qLines.join('\n'))
			});
			continue;
		}

		// Unordered bullet / task list
		if (UNORDERED_ITEM_RE.test(line)) {
			const items: ListItemNode[] = [];
			while (i < lines.length) {
				const m = lines[i].match(UNORDERED_ITEM_RE);
				if (!m) break;
				items.push(parseListItem(m[1]));
				i += 1;
			}
			blocks.push({ kind: 'list', ordered: false, items });
			continue;
		}

		// Ordered list
		if (ORDERED_ITEM_RE.test(line)) {
			const items: ListItemNode[] = [];
			while (i < lines.length) {
				const m = lines[i].match(ORDERED_ITEM_RE);
				if (!m) break;
				items.push(parseListItem(m[1]));
				i += 1;
			}
			blocks.push({ kind: 'list', ordered: true, items });
			continue;
		}

		// Paragraph — guaranteed to advance `i` by at least 1 even for unusual lines!
		const paraLines: string[] = [lines[i]];
		i += 1;
		while (i < lines.length && !isBlockStarter(lines, i)) {
			paraLines.push(lines[i]);
			i += 1;
		}
		blocks.push({
			kind: 'paragraph',
			inlines: parseInlineRuns(paraLines.join('\n'))
		});
	}

	return blocks;
}
