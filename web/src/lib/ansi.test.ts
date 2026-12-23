import { describe, expect, it } from 'vitest';
import { parseAnsiSpans, stripAnsi } from './ansi';

describe('ansi SGR parser & stripper (PR 2)', () => {
	it('parses standard colors, bold/reset, 24-bit RGB, and strips OSC/CSI control codes safely', () => {
		const raw =
			'\x1b]0;Window Title\x07\x1b[1;32mPASS\x1b[0m \x1b[38;2;138;173;244m<script>alert(1)</script>\x1b[0m';
		expect(stripAnsi(raw)).toBe('PASS <script>alert(1)</script>');

		const spans = parseAnsiSpans(raw);
		expect(spans).toHaveLength(3);
		expect(spans[0]).toMatchObject({ text: 'PASS', fgClass: 'text-ctp-green', bold: true });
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
});
