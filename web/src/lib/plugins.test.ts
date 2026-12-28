import { describe, expect, it } from 'vitest';
import { parsePluginTimeoutMs } from './plugins';

describe('parsePluginTimeoutMs (Phase D6 P1 #8)', () => {
	it('accepts numeric values, null, undefined, empty string, and NaN cleanly', () => {
		expect(parsePluginTimeoutMs(null)).toEqual({ ok: true, value: null });
		expect(parsePluginTimeoutMs(undefined)).toEqual({ ok: true, value: null });
		expect(parsePluginTimeoutMs('')).toEqual({ ok: true, value: null });
		expect(parsePluginTimeoutMs('   ')).toEqual({ ok: true, value: null });
		expect(parsePluginTimeoutMs(Number.NaN)).toEqual({ ok: true, value: null });
		expect(parsePluginTimeoutMs(30000)).toEqual({ ok: true, value: 30000 });
		expect(parsePluginTimeoutMs(1000)).toEqual({ ok: true, value: 1000 });
		expect(parsePluginTimeoutMs(120000)).toEqual({ ok: true, value: 120000 });
		expect(parsePluginTimeoutMs('15000')).toEqual({ ok: true, value: 15000 });
	});

	it('rejects out-of-range and non-integer timeout values', () => {
		expect(parsePluginTimeoutMs(500).ok).toBe(false);
		expect(parsePluginTimeoutMs(120001).ok).toBe(false);
		expect(parsePluginTimeoutMs(1500.5).ok).toBe(false);
		expect(parsePluginTimeoutMs('abc').ok).toBe(false);
	});
});
