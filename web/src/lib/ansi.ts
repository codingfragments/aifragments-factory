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

export type RgbTuple = readonly [number, number, number];

/** Fixed dark Catppuccin Macchiato Crust terminal surface (`#181926`) and default text (`#cad3f5`). */
export const TERMINAL_BG_RGB: RgbTuple = [24, 25, 38];
export const TERMINAL_FG_RGB: RgbTuple = [202, 211, 245];
export const MIN_TERMINAL_CONTRAST_RATIO = 4.5;

const STANDARD_16_RGB: readonly RgbTuple[] = [
	[91, 96, 120], // 0: black (Macchiato surface2 — lifted to >= 4.5:1 on dark bg automatically)
	[237, 135, 150], // 1: red
	[166, 218, 149], // 2: green
	[238, 212, 159], // 3: yellow
	[138, 173, 244], // 4: blue
	[198, 160, 246], // 5: magenta / mauve
	[139, 213, 202], // 6: cyan / teal
	[202, 211, 245], // 7: white / text
	[128, 135, 162], // 8: bright black / overlay1
	[237, 135, 150], // 9: bright red
	[166, 218, 149], // 10: bright green
	[238, 212, 159], // 11: bright yellow
	[145, 215, 227], // 12: bright blue / sky
	[245, 189, 230], // 13: bright magenta / pink
	[125, 196, 228], // 14: bright cyan / sapphire
	[244, 219, 214] // 15: bright white / rosewater
];

// Pure black `[0, 0, 0]` and pure white `[255, 255, 255]` mathematically guarantee >= sqrt(21) ≈ 4.58:1
// contrast against EVERY possible sRGB background (including mid-luminance grays like `#777777`)!
const DARK_INK: RgbTuple = [0, 0, 0];
const LIGHT_INK: RgbTuple = [255, 255, 255];

function clampByte(n: number): number {
	if (!Number.isFinite(n)) return 0;
	return Math.max(0, Math.min(255, Math.trunc(n)));
}

function srgbChannelToLinear(c: number): number {
	const v = c / 255;
	return v <= 0.04045 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
}

/** W3C WCAG 2.1 relative luminance in `[0, 1]`. */
export function relativeLuminance(rgb: RgbTuple): number {
	return (
		0.2126 * srgbChannelToLinear(rgb[0]) +
		0.7152 * srgbChannelToLinear(rgb[1]) +
		0.0722 * srgbChannelToLinear(rgb[2])
	);
}

/** W3C WCAG 2.1 contrast ratio in `[1, 21]`. */
export function contrastRatio(a: RgbTuple, b: RgbTuple): number {
	const la = relativeLuminance(a);
	const lb = relativeLuminance(b);
	const hi = Math.max(la, lb);
	const lo = Math.min(la, lb);
	return (hi + 0.05) / (lo + 0.05);
}

function blendRgb(from: RgbTuple, to: RgbTuple, t: number): RgbTuple {
	return [
		Math.round(from[0] + (to[0] - from[0]) * t),
		Math.round(from[1] + (to[1] - from[1]) * t),
		Math.round(from[2] + (to[2] - from[2]) * t)
	];
}

export function formatRgb(rgb: RgbTuple): string {
	return `rgb(${rgb[0]}, ${rgb[1]}, ${rgb[2]})`;
}

/**
 * Guarantee minimum WCAG contrast (`>= minRatio`, default 4.5:1 AA) between `fg` and `bg`
 * by hue-preserving binary-search blending toward the higher-contrast ink (light on dark bg,
 * dark on light bg). Returns the original `fg` untouched when it already meets the ratio!
 */
export function ensureReadableContrast(
	fg: RgbTuple,
	bg: RgbTuple,
	minRatio = MIN_TERMINAL_CONTRAST_RATIO
): RgbTuple {
	if (contrastRatio(fg, bg) >= minRatio) {
		return fg;
	}
	const target =
		contrastRatio(LIGHT_INK, bg) >= contrastRatio(DARK_INK, bg) ? LIGHT_INK : DARK_INK;
	if (contrastRatio(target, bg) < minRatio) {
		return target;
	}
	let lo = 0;
	let hi = 1;
	let best: RgbTuple = target;
	for (let step = 0; step < 12; step++) {
		const mid = (lo + hi) / 2;
		const candidate = blendRgb(fg, target, mid);
		if (contrastRatio(candidate, bg) >= minRatio) {
			best = candidate;
			hi = mid;
		} else {
			lo = mid;
		}
	}
	return best;
}

function xterm256ToRgbTuple(code: number): RgbTuple | undefined {
	if (code < 0 || code > 255) return undefined;
	if (code < 16) {
		return STANDARD_16_RGB[code];
	}
	if (code >= 232) {
		const gray = 8 + (code - 232) * 10;
		return [gray, gray, gray];
	}
	const idx = code - 16;
	const r = Math.floor(idx / 36);
	const g = Math.floor((idx % 36) / 6);
	const b = idx % 6;
	const scale = [0, 95, 135, 175, 215, 255];
	return [scale[r], scale[g], scale[b]];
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
 * Pure, XSS-safe ANSI/VT SGR parser producing contrast-verified spans rendered strictly as Svelte
 * text nodes (never `{@html}`). Supports 16-color, 256-color, 24-bit RGB, inverse video (`7`/`27`),
 * bold/dim/italic/underline, strips non-SGR CSI/OSC codes, and automatically lifts any low-contrast
 * foreground/background color pair to meet WCAG AA readability (`>= 4.5:1`)!
 */
export function parseAnsiSpans(
	raw: string,
	terminalBg: RgbTuple = TERMINAL_BG_RGB,
	terminalFg: RgbTuple = TERMINAL_FG_RGB
): AnsiSpan[] {
	const spans: AnsiSpan[] = [];
	let fgRgb: RgbTuple | undefined;
	let bgRgb: RgbTuple | undefined;
	let bold = false;
	let dim = false;
	let italic = false;
	let underline = false;
	let inverse = false;

	const resolveStyles = (): { fgStyle?: string; bgStyle?: string } => {
		const hasCustom =
			fgRgb !== undefined || bgRgb !== undefined || inverse || dim;
		if (!hasCustom) {
			return {};
		}
		let effFg: RgbTuple = fgRgb ?? terminalFg;
		let effBg: RgbTuple = bgRgb ?? terminalBg;
		if (inverse) {
			const tmp = effFg;
			effFg = effBg;
			effBg = tmp;
		}
		if (dim) {
			// Gently dim toward the background while still enforcing >= 4.5:1 WCAG AA readability!
			effFg = blendRgb(effFg, effBg, 0.3);
		}
		const readableFg = ensureReadableContrast(effFg, effBg, MIN_TERMINAL_CONTRAST_RATIO);
		const needsBg = inverse || bgRgb !== undefined;
		return {
			fgStyle: formatRgb(readableFg),
			...(needsBg ? { bgStyle: formatRgb(effBg) } : {})
		};
	};

	const pushText = (text: string) => {
		if (!text) return;
		const { fgStyle, bgStyle } = resolveStyles();
		const prev = spans[spans.length - 1];
		if (
			prev &&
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
			...(fgStyle ? { fgStyle } : {}),
			...(bgStyle ? { bgStyle } : {}),
			...(bold ? { bold } : {}),
			...(dim ? { dim } : {}),
			...(italic ? { italic } : {}),
			...(underline ? { underline } : {})
		});
	};

	const resetAll = () => {
		fgRgb = undefined;
		bgRgb = undefined;
		bold = false;
		dim = false;
		italic = false;
		underline = false;
		inverse = false;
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
			} else if (c === 7) {
				inverse = true;
			} else if (c === 22) {
				bold = false;
				dim = false;
			} else if (c === 23) {
				italic = false;
			} else if (c === 24) {
				underline = false;
			} else if (c === 27) {
				inverse = false;
			} else if (c === 39) {
				fgRgb = undefined;
			} else if (c === 49) {
				bgRgb = undefined;
			} else if (c >= 30 && c <= 37) {
				fgRgb = STANDARD_16_RGB[c - 30];
			} else if (c >= 90 && c <= 97) {
				fgRgb = STANDARD_16_RGB[c - 90 + 8];
			} else if (c >= 40 && c <= 47) {
				bgRgb = STANDARD_16_RGB[c - 40];
			} else if (c >= 100 && c <= 107) {
				bgRgb = STANDARD_16_RGB[c - 100 + 8];
			} else if (c === 38 || c === 48) {
				const isFg = c === 38;
				const mode = codes[i + 1];
				if (mode === 5 && i + 2 < codes.length) {
					const rgb = xterm256ToRgbTuple(codes[i + 2]);
					if (rgb) {
						if (isFg) fgRgb = rgb;
						else bgRgb = rgb;
					}
					i += 2;
				} else if (mode === 2 && i + 4 < codes.length) {
					const rgb: RgbTuple = [
						clampByte(codes[i + 2]),
						clampByte(codes[i + 3]),
						clampByte(codes[i + 4])
					];
					if (isFg) fgRgb = rgb;
					else bgRgb = rgb;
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
