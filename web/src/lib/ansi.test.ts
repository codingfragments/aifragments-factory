import { describe, expect, it } from 'vitest';
import {
	contrastRatio,
	MIN_TERMINAL_CONTRAST_RATIO,
	parseAnsiSpans,
	stripAnsi,
	TERMINAL_BG_RGB,
	TERMINAL_FG_RGB,
	type RgbTuple
} from './ansi';

function parseRgbString(s: string | undefined, fallback: RgbTuple): RgbTuple {
	if (!s) return fallback;
	const m = s.match(/^rgb\((\d+),\s*(\d+),\s*(\d+)\)$/);
	if (!m) throw new Error(`unexpected rgb string: ${s}`);
	return [Number(m[1]), Number(m[2]), Number(m[3])];
}

describe('ansi SGR parser, stripper & WCAG AA contrast enforcement', () => {
	it('parses standard colors, bold/reset, 24-bit RGB, and strips OSC/CSI control codes safely', () => {
		const raw =
			'\x1b]0;Window Title\x07\x1b[1;32mPASS\x1b[0m \x1b[38;2;138;173;244m<script>alert(1)</script>\x1b[0m';
		expect(stripAnsi(raw)).toBe('PASS <script>alert(1)</script>');

		const spans = parseAnsiSpans(raw);
		expect(spans).toHaveLength(3);
		expect(spans[0]).toMatchObject({
			text: 'PASS',
			fgStyle: 'rgb(166, 218, 149)',
			bold: true
		});
		expect(spans[1]).toEqual({ text: ' ' });
		expect(spans[2]).toMatchObject({
			text: '<script>alert(1)</script>',
			fgStyle: 'rgb(138, 173, 244)'
		});
	});

	it('handles empty and plain strings without creating empty spans', () => {
		expect(parseAnsiSpans('')).toEqual([]);
		expect(parseAnsiSpans('hello world')).toEqual([{ text: 'hello world' }]);
	});

	it('guarantees >= 4.5:1 WCAG AA contrast across ALL 16 standard colors, dark grays, truecolor, dim, and inverse video', () => {
		// All standard 30-37 & 90-97 foregrounds (including dark black `30` & bright black `90`)
		for (const code of [30, 31, 32, 33, 34, 35, 36, 37, 90, 91, 92, 93, 94, 95, 96, 97]) {
			const spans = parseAnsiSpans(`\x1b[${code}mtext\x1b[0m`);
			expect(spans).toHaveLength(1);
			const fg = parseRgbString(spans[0].fgStyle, TERMINAL_FG_RGB);
			const bg = parseRgbString(spans[0].bgStyle, TERMINAL_BG_RGB);
			expect(contrastRatio(fg, bg)).toBeGreaterThanOrEqual(MIN_TERMINAL_CONTRAST_RATIO);
		}

		// Dark xterm-256 grays (232..242) + black-on-black truecolor + yellow-on-white + dim + inverse!
		const trickyCases = [
			'\x1b[38;5;232mdark gray\x1b[0m',
			'\x1b[38;5;236mdark gray 2\x1b[0m',
			'\x1b[38;2;10;10;15mnear black on dark\x1b[0m',
			'\x1b[38;2;255;255;180;48;2;250;250;250myellow on white\x1b[0m',
			'\x1b[2;90mdim gray\x1b[0m',
			'\x1b[7;30minverse black\x1b[0m',
			'\x1b[7;37minverse white\x1b[0m',
			'\x1b[48;2;119;119;119mmid-gray truecolor bg\x1b[0m',
			'\x1b[48;5;132mmid-luminance xterm-256 bg\x1b[0m'
		];
		for (const raw of trickyCases) {
			const spans = parseAnsiSpans(raw);
			expect(spans).toHaveLength(1);
			const fg = parseRgbString(spans[0].fgStyle, TERMINAL_FG_RGB);
			const bg = parseRgbString(spans[0].bgStyle, TERMINAL_BG_RGB);
			expect(contrastRatio(fg, bg)).toBeGreaterThanOrEqual(MIN_TERMINAL_CONTRAST_RATIO);
		}
	});
});
