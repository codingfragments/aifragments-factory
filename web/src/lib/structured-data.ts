import YAML from 'yaml';

export type StructuredFormat = 'json' | 'yaml';

export interface ParsedStructuredData {
	format: StructuredFormat;
	value: unknown;
	raw: string;
	topLevelKind: 'object' | 'array';
	entryCount: number;
	topKeys: string[];
}

const PROSE_PROPERTY_KEYS = new Set([
	'summary',
	'description',
	'body',
	'content',
	'prompt',
	'markdown',
	'notes',
	'note',
	'rationale',
	'message',
	'context',
	'guidance',
	'explanation',
	'analysis',
	'details',
	'question',
	'comment',
	'feedback',
	'plan_summary',
	'initial_prompt'
]);

const CODE_OR_SHELL_LINE_PREFIXES = [
	'git ',
	'cargo ',
	'pnpm ',
	'npm ',
	'bun ',
	'yarn ',
	'curl ',
	'cd ',
	'rm ',
	'mkdir ',
	'set -',
	'export ',
	'#!/',
	'import ',
	'export ',
	'function ',
	'const ',
	'let ',
	'var ',
	'pub fn ',
	'fn ',
	'struct ',
	'impl ',
	'SELECT ',
	'INSERT ',
	'UPDATE ',
	'DELETE ',
	'CREATE TABLE'
];

function isPlainRecord(val: unknown): val is Record<string, unknown> {
	return typeof val === 'object' && val !== null && !Array.isArray(val);
}

function summarizeParsed(
	format: StructuredFormat,
	value: Record<string, unknown> | unknown[],
	raw: string
): ParsedStructuredData {
	if (Array.isArray(value)) {
		return {
			format,
			value,
			raw,
			topLevelKind: 'array',
			entryCount: value.length,
			topKeys: []
		};
	}
	const keys = Object.keys(value);
	return {
		format,
		value,
		raw,
		topLevelKind: 'object',
		entryCount: keys.length,
		topKeys: keys
	};
}

/**
 * Attempt to parse raw text as structured JSON or YAML (root object or array ONLY).
 * Explicitly avoids misclassifying plain Markdown prose, shell transcripts, or single scalars as YAML.
 */
export function parseStructuredData(
	raw: string | null | undefined,
	hint: 'json' | 'yaml' | 'auto' = 'auto'
): ParsedStructuredData | null {
	if (!raw) return null;
	const trimmed = raw.trim();
	if (trimmed.length < 2) return null;

	// 1. Try strict JSON first whenever content starts with `{` or `[` (or hint === 'json')
	if (hint === 'json' || trimmed.startsWith('{') || trimmed.startsWith('[')) {
		try {
			const parsed: unknown = JSON.parse(trimmed);
			if (isPlainRecord(parsed) || Array.isArray(parsed)) {
				return summarizeParsed('json', parsed, raw);
			}
		} catch {
			if (hint === 'json') return null;
		}
	}

	// 2. Try YAML when explicitly hinted OR when text has strong YAML key:value structure
	//    (guarding against Markdown prose with headings/bullets or single-line colons like URLs/timestamps!)
	const looksLikeYamlDocument =
		hint === 'yaml' ||
		(/^---\s*$/m.test(trimmed) && /^[A-Za-z_][A-Za-z0-9_.-]*\s*:/m.test(trimmed)) ||
		(() => {
			if (trimmed.startsWith('#') || trimmed.startsWith('```') || trimmed.startsWith('<')) {
				return false;
			}
			const nonEmptyLines = trimmed
				.split('\n')
				.map((l) => l.trimEnd())
				.filter((l) => l.trim().length > 0 && !l.trim().startsWith('#'));
			if (nonEmptyLines.length < 2) return false;
			// Require at least 2 top-level YAML `key:` lines (excluding URLs like `https://`)
			const topKeyLines = nonEmptyLines.filter((l) =>
				/^[A-Za-z_][A-Za-z0-9_.-]*\s*:(\s|$)/.test(l) && !/^https?:/i.test(l)
			);
			return topKeyLines.length >= 2;
		})();

	if (!looksLikeYamlDocument) return null;

	try {
		const parsed: unknown = YAML.parse(trimmed, { maxAliasCount: 64 });
		if (isPlainRecord(parsed) || Array.isArray(parsed)) {
			// Guard against degenerate YAML arrays of pure prose lines
			if (
				Array.isArray(parsed) &&
				hint !== 'yaml' &&
				!parsed.some((item) => isPlainRecord(item) || Array.isArray(item))
			) {
				return null;
			}
			return summarizeParsed('yaml', parsed, raw);
		}
	} catch {
		return null;
	}
	return null;
}

/**
 * Compact 1-line summary for inline cards / Session History rows before opening the popup modal.
 */
export function formatStructuredPreview(parsed: ParsedStructuredData): string {
	const fmt = parsed.format.toUpperCase();
	if (parsed.topLevelKind === 'array') {
		return `${fmt} array · ${parsed.entryCount} ${parsed.entryCount === 1 ? 'item' : 'items'}`;
	}
	const previewKeys = parsed.topKeys.slice(0, 4).join(', ');
	const more = parsed.topKeys.length > 4 ? `, +${parsed.topKeys.length - 4}` : '';
	return `${fmt} object · ${parsed.entryCount} ${parsed.entryCount === 1 ? 'key' : 'keys'}${previewKeys ? ` (${previewKeys}${more})` : ''}`;
}

/**
 * Strict Markdown detector for string properties inside JSON/YAML trees (Item #2 locked decision):
 * - Excludes short plain values, URLs, paths, git SHAs, shell commands, code snippets, and nested JSON/YAML.
 * - Matches genuine structural Markdown cues (ATX headings, fenced code, MD links, bold, multi-line lists)
 *   OR known prose keys (`summary`, `description`, `body`, `prompt`, etc.) with multi-line/prose content.
 */
export function isMarkdownStringValue(value: string, propertyKey?: string): boolean {
	const trimmed = value.trim();
	if (trimmed.length < 12) return false;

	// Never treat URLs, file paths, or git SHAs as Markdown
	if (/^https?:\/\/\S+$/i.test(trimmed)) return false;
	if (/^[/.~][^\s\n]+$/.test(trimmed)) return false;
	if (/^[0-9a-f]{7,64}$/i.test(trimmed)) return false;

	// Never treat nested JSON objects/arrays as Markdown prose
	if (
		(trimmed.startsWith('{') && trimmed.endsWith('}')) ||
		(trimmed.startsWith('[') && trimmed.endsWith(']'))
	) {
		try {
			const nested: unknown = JSON.parse(trimmed);
			if (typeof nested === 'object' && nested !== null) return false;
		} catch {
			// not valid JSON; continue checking
		}
	}

	// Exclude obvious shell commands or source code snippets
	const firstLine = trimmed.split('\n')[0].trim();
	if (CODE_OR_SHELL_LINE_PREFIXES.some((prefix) => firstLine.startsWith(prefix))) {
		return false;
	}

	// Check strong structural Markdown cues
	const hasHeading = /^#{1,6}\s+\S/m.test(trimmed);
	const hasCodeFence = /^```[\w-]*\s*$/m.test(trimmed);
	const hasMdLink = /\[[^\]\n]{1,120}\]\(https?:\/\/[^)\s]+\)/.test(trimmed);
	const hasBold = /\*\*[^*\n]{2,120}\*\*/.test(trimmed);
	const hasMultiLineList =
		trimmed.includes('\n') &&
		(/(?:^|\n)\s*[-*+]\s+\S/.test(trimmed) || /(?:^|\n)\s*\d+\.\s+\S/.test(trimmed));
	const hasBlockquote = /(?:^|\n)>\s+\S/.test(trimmed);

	if (hasHeading || hasCodeFence || hasMdLink || hasBold || hasMultiLineList || hasBlockquote) {
		return true;
	}

	// Allow known prose keys when multi-line (2+ paragraphs/lines) or substantial prose (>= 80 chars with spaces)
	if (propertyKey) {
		const normKey = propertyKey.trim().toLowerCase();
		if (PROSE_PROPERTY_KEYS.has(normKey)) {
			if (trimmed.includes('\n') && trimmed.length >= 24) return true;
			if (trimmed.length >= 80 && /\s/.test(trimmed)) return true;
		}
	}

	return false;
}

/**
 * Determine whether any key or descendant value inside `node` matches a case-insensitive search query.
 */
export function nodeMatchesSearch(key: string | null, value: unknown, query: string): boolean {
	const q = query.trim().toLowerCase();
	if (!q) return true;
	if (key !== null && key.toLowerCase().includes(q)) return true;
	if (value === null || value === undefined) return 'null'.includes(q);
	if (typeof value === 'string') return value.toLowerCase().includes(q);
	if (typeof value === 'number' || typeof value === 'boolean') {
		return String(value).toLowerCase().includes(q);
	}
	if (Array.isArray(value)) {
		return value.some((item, idx) => nodeMatchesSearch(String(idx), item, q));
	}
	if (isPlainRecord(value)) {
		return Object.entries(value).some(([k, v]) => nodeMatchesSearch(k, v, q));
	}
	return false;
}
