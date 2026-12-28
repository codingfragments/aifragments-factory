/**
 * Pure validation helper for declarative Plugin Profile timeout input (`<input type="number">`
 * yields `number | null` in Svelte 5 — never call `.trim()` directly on it! Phase D6 P1 #8).
 */
export function parsePluginTimeoutMs(
	raw: number | string | null | undefined
): { ok: true; value: number | null } | { ok: false; error: string } {
	if (raw === null || raw === undefined) {
		return { ok: true, value: null };
	}
	if (typeof raw === 'string') {
		const trimmed = raw.trim();
		if (!trimmed) return { ok: true, value: null };
		const n = Number(trimmed);
		if (!Number.isInteger(n) || n < 1000 || n > 120_000) {
			return { ok: false, error: 'Timeout must be an integer between 1000 and 120000 ms.' };
		}
		return { ok: true, value: n };
	}
	if (typeof raw === 'number') {
		if (Number.isNaN(raw)) return { ok: true, value: null };
		if (!Number.isInteger(raw) || raw < 1000 || raw > 120_000) {
			return { ok: false, error: 'Timeout must be an integer between 1000 and 120000 ms.' };
		}
		return { ok: true, value: raw };
	}
	return { ok: false, error: 'Timeout must be an integer between 1000 and 120000 ms.' };
}
