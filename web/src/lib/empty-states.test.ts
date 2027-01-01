import { describe, expect, it } from 'vitest';
import { classifyList } from './empty-states';

describe('classifyList', () => {
	it('prioritizes project onboarding over empty list instructions', () => {
		expect(classifyList(0, 0, 0)).toBe('no_projects');
	});

	it('distinguishes a new project from a filtered list or an ineligible queue', () => {
		expect(classifyList(1, 0, 0)).toBe('no_items');
		expect(classifyList(1, 3, 0)).toBe('filter_mismatch');
	});

	it('shows results even if only one group is visible', () => {
		expect(classifyList(2, 5, 1)).toBe('ready');
	});
});
