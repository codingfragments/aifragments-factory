export type ListState = 'no_projects' | 'no_items' | 'filter_mismatch' | 'ready';

/** Count items before applying view-specific eligibility and filters. */
export function classifyList(projects: number, total: number, visible: number): ListState {
	if (projects === 0) return 'no_projects';
	if (total === 0) return 'no_items';
	return visible === 0 ? 'filter_mismatch' : 'ready';
}
