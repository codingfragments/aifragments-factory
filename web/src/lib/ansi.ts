export interface AnsiSpan {
	text: string;
	fgClass?: string;
	fgStyle?: string;
	bgStyle?: string;
	bold?: boolean;
	dim?: boolean;
	italic?: boolean;
	underline?: boolean;
}

const STANDARD_FG_CLASSES: Record<number, string> = {
	30: 'text-ctp-surface2',
	31: 'text-ctp-red',
	32: 'text-ctp-green',
	33: 'text-ctp-yellow',
	34: 'text-ctp-blue',
	35: 'text-ctp-mauve',
	36: 'text-ctp-teal',
	37: 'text-ctp-text',
	90: 'text-ctp-overlay1',
	91: 'text-ctp-red',
	92: 'text-ctp-green',
	93: 'text-ctp-yellow',
	94: 'text-ctp-sky',
	95: 'text-ctp-pink',
	96: 'text-ctp-sapphire',
	97: 'text-ctp-text'
};

function clampByte(n: number): number {
	if (!Number.isFinite(n)) return 0;
	return Math.max(0, Math.min(255, Math.trunc(n)));
}

function xterm256ToRgb(code: number): string | undefined {
	if (code < 0 || code > 255) return undefined;
	if (code < 16) {
		const base16 = [
			'#494d64',
			'#ed8796',
			'#a6da95',
			'#eed49f',
			'#8aadf4',
			'#c6a0f6',
			'#8bd5ca',
			'#cad3f5',
			'#5b6078',
			'#ed8796',
			'#a6da95',
			'#eed49f',
			'#91d7e3',
			'#f5bde6',
			'#7dc4e4',
			'#f4dbd6'
		];
		return base16[code];
	}
	if (code >= 232) {
		const gray = 8 + (code - 232) * 10;
		return `rgb(${gray}, ${gray}, ${gray})`;
	}
	const idx = code - 16;
	const r = Math.floor(idx / 36);
	const g = Math.floor((idx % 36) / 6);
	const b = idx % 6;
	const scale = [0, 95, 135, 175, 215, 255];
	return `rgb(${scale[r]}, ${scale[g]}, ${scale[b]})`;
}

// Match SGR (`\x1b[...m`), other CSI sequences (`\x1b[...<letter>`), and OSC sequences (`\x1b]...(\x07|\x1b\\)`).
const ANSI_TOKEN_RE = /\x1b\[([0-9;]*)m|\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g;

/**
 * Strip all ANSI/VT escape sequences for clean plain-text clipboard copy (PR 2).
 */
export function stripAnsi(raw: string): string {
	return raw.replace(ANSI_TOKEN_RE, '');
}

/**
 * Pure, XSS-safe ANSI/VT SGR parser producing structured spans rendered strictly as Svelte text
 * nodes (never `{@html}`). Supports 16-color, 256-color, 24-bit RGB, bold/dim/italic/underline,
 * and safely strips non-SGR CSI/OSC terminal control codes.
 */
export function parseAnsiSpans(raw: string): AnsiSpan[] {
	const spans: AnsiSpan[] = [];
	let fgClass: string | undefined;
	let fgStyle: string | undefined;
	let bgStyle: string | undefined;
	let bold = false;
	let dim = false;
	let italic = false;
	let underline = false;

	const pushText = (text: string) => {
		if (!text) return;
		const prev = spans[spans.length - 1];
		if (
			prev &&
			prev.fgClass === fgClass &&
			prev.fgStyle === fgStyle &&
			prev.bgStyle === bgStyle &&
			Boolean(prev.bold) === bold &&
			Boolean(prev.dim) === dim &&
			Boolean(prev.italic) === italic &&
			Boolean(prev.underline) === underline
		) {
			prev.text += text;
			return;
		}
		spans.push({
			text,
			...(fgClass ? { fgClass } : {}),
			...(fgStyle ? { fgStyle } : {}),
			...(bgStyle ? { bgStyle } : {}),
			...(bold ? { bold } : {}),
			...(dim ? { dim } : {}),
			...(italic ? { italic } : {}),
			...(underline ? { underline } : {})
		});
	};

	const resetAll = () => {
		fgClass = undefined;
		fgStyle = undefined;
		bgStyle = undefined;
		bold = false;
		dim = false;
		italic = false;
		underline = false;
	};

	let lastIdx = 0;
	ANSI_TOKEN_RE.lastIndex = 0;
	let match: RegExpExecArray | null;
	while ((match = ANSI_TOKEN_RE.exec(raw)) !== null) {
		if (match.index > lastIdx) {
			pushText(raw.slice(lastIdx, match.index));
		}
		lastIdx = ANSI_TOKEN_RE.lastIndex;

		const sgrParams = match[1];
		if (sgrParams === undefined) {
			// Non-SGR CSI/OSC control sequence — safely stripped.
			continue;
		}
		const codes =
			sgrParams.length === 0
				? [0]
				: sgrParams.split(';').map((p) => (p === '' ? 0 : Number.parseInt(p, 10)));

		for (let i = 0; i < codes.length; i++) {
			const c = codes[i];
			if (Number.isNaN(c) || c === 0) {
				resetAll();
			} else if (c === 1) {
				bold = true;
			} else if (c === 2) {
				dim = true;
			} else if (c === 3) {
				italic = true;
			} else if (c === 4) {
				underline = true;
			} else if (c === 22) {
				bold = false;
				dim = false;
			} else if (c === 23) {
				italic = false;
			} else if (c === 24) {
				underline = false;
			} else if (c === 39) {
				fgClass = undefined;
				fgStyle = undefined;
			} else if (c === 49) {
				bgStyle = undefined;
			} else if (STANDARD_FG_CLASSES[c]) {
				fgClass = STANDARD_FG_CLASSES[c];
				fgStyle = undefined;
			} else if ((c >= 40 && c <= 47) || (c >= 100 && c <= 107)) {
				const mapped = xterm256ToRgb(c >= 100 ? c - 100 + 8 : c - 40);
				if (mapped) bgStyle = mapped;
			} else if (c === 38 || c === 48) {
				const isFg = c === 38;
				const mode = codes[i + 1];
				if (mode === 5 && i + 2 < codes.length) {
					const rgb = xterm256ToRgb(codes[i + 2]);
					if (rgb) {
						if (isFg) {
							fgClass = undefined;
							fgStyle = rgb;
						} else {
							bgStyle = rgb;
						}
					}
					i += 2;
				} else if (mode === 2 && i + 4 < codes.length) {
					const rgb = `rgb(${clampByte(codes[i + 2])}, ${clampByte(codes[i + 3])}, ${clampByte(codes[i + 4])})`;
					if (isFg) {
						fgClass = undefined;
						fgStyle = rgb;
					} else {
						bgStyle = rgb;
					}
					i += 4;
				}
			}
		}
	}

	if (lastIdx < raw.length) {
		pushText(raw.slice(lastIdx));
	}
	return spans;
}
