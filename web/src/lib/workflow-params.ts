import type {
	DeliveryMode,
	Repository,
	RepositoryDeliveryMode,
	WorkflowParamValue,
	WorkflowSpecV2,
	WorkflowStageSpecV2
} from './generated';

export interface CompiledWorkflowPreview {
	spec: WorkflowSpecV2;
	resolvedParams: Record<string, WorkflowParamValue>;
	skippedStageIds: string[];
	/** Non-null when `when:` stage bypasses form a cycle or invalid entry target (matches Rust). */
	previewError: string | null;
}

function displayLiteral(val: WorkflowParamValue | undefined): string {
	if (val === undefined) return '';
	return String(val);
}

interface ParsedWhen {
	key: string;
	negate: boolean;
	literal: string;
}

function parseWhenExpr(expr: string): ParsedWhen | null {
	const trimmed = expr.trim();
	let lhs = '';
	let rhs = '';
	let negate = false;
	const eqIdx = trimmed.indexOf('==');
	const neqIdx = trimmed.indexOf('!=');
	if (eqIdx !== -1 && (neqIdx === -1 || eqIdx < neqIdx)) {
		lhs = trimmed.slice(0, eqIdx).trim();
		rhs = trimmed.slice(eqIdx + 2).trim();
	} else if (neqIdx !== -1) {
		lhs = trimmed.slice(0, neqIdx).trim();
		rhs = trimmed.slice(neqIdx + 2).trim();
		negate = true;
	} else {
		return null;
	}
	if (!lhs.startsWith('param.')) return null;
	const key = lhs.slice('param.'.length);
	const literal =
		(rhs.startsWith("'") && rhs.endsWith("'")) || (rhs.startsWith('"') && rhs.endsWith('"'))
			? rhs.slice(1, -1)
			: rhs;
	if (!key || !literal) return null;
	return { key, negate, literal };
}

function evalWhenExpr(
	expr: string,
	resolved: Record<string, WorkflowParamValue>
): boolean {
	const parsed = parseWhenExpr(expr);
	if (!parsed) return true;
	const eq = displayLiteral(resolved[parsed.key]) === parsed.literal;
	return parsed.negate ? !eq : eq;
}

function canonicalBypassTarget(stage: WorkflowStageSpecV2): string | null {
	const transitions = stage.transitions ?? {};
	for (const key of ['pass', 'approve', 'start', 'continue']) {
		const target = transitions[key];
		if (target && target !== stage.id) return target;
	}
	for (const target of Object.values(transitions)) {
		if (target && target !== stage.id) return target;
	}
	return null;
}

function pruneStageList(
	stages: WorkflowStageSpecV2[],
	resolved: Record<string, WorkflowParamValue>,
	skippedOut: string[]
): { stages: WorkflowStageSpecV2[]; error: string | null } {
	const originalEntryId = stages[0]?.id ?? null;
	const bypass = new Map<string, string>();
	for (const st of stages) {
		if (st.when && !evalWhenExpr(st.when, resolved)) {
			const target = canonicalBypassTarget(st);
			if (!target) {
				return {
					stages,
					error: `Skipped stage \`${st.id}\` has no forward transition target to bypass to`
				};
			}
			bypass.set(st.id, target);
			skippedOut.push(st.id);
		}
	}
	if (bypass.size === 0) {
		return {
			stages: stages.map((s) => ({ ...s, transitions: { ...s.transitions } })),
			error: null
		};
	}
	// P1 #12: Explicit cycle detection across ALL bypass chains + entry validation matching Rust 1:1!
	let cycleError: string | null = null;
	const resolveTarget = (initial: string): string => {
		let cur = initial;
		const seen = new Set<string>();
		while (bypass.has(cur)) {
			if (seen.has(cur)) {
				cycleError = `Circular stage \`when:\` bypass cycle detected at \`${cur}\``;
				return cur;
			}
			seen.add(cur);
			cur = bypass.get(cur)!;
		}
		return cur;
	};
	for (const startId of bypass.keys()) {
		resolveTarget(startId);
		if (cycleError) return { stages, error: cycleError };
	}
	const resolvedEntryId = originalEntryId ? resolveTarget(originalEntryId) : null;
	if (cycleError) return { stages, error: cycleError };
	const remaining = stages
		.filter((st) => !bypass.has(st.id))
		.map((st) => {
			const nextTransitions: Record<string, string | undefined> = {};
			for (const [k, v] of Object.entries(st.transitions ?? {})) {
				if (v !== undefined) {
					nextTransitions[k] = resolveTarget(v);
				}
			}
			return {
				...st,
				when: undefined,
				transitions: nextTransitions
			};
		});
	if (cycleError) return { stages, error: cycleError };
	if (resolvedEntryId) {
		const idx = remaining.findIndex((s) => s.id === resolvedEntryId);
		if (idx === -1) {
			return {
				stages,
				error: `Skipping entry stage resolved to non-stage target \`${resolvedEntryId}\``
			};
		}
		if (idx > 0) {
			const [entryStage] = remaining.splice(idx, 1);
			remaining.unshift(entryStage);
		}
	}
	return { stages: remaining, error: null };
}

/**
 * Deterministic 3-layer Workflow v2 parameter merger matching Rust `compile_workflow_with_params`
 * (`workflow defaults` → `project defaults` → `requirement defaults` → `preset` → `overrides`).
 */
export function resolveWorkflowParams(
	base: WorkflowSpecV2,
	projectDefaults: Record<string, WorkflowParamValue | undefined> = {},
	requirementDefaults: Record<string, WorkflowParamValue | undefined> = {},
	presetId: string | null = null,
	overrides: Record<string, WorkflowParamValue | undefined> = {}
): Record<string, WorkflowParamValue> {
	const params = base.parameters ?? {};
	const out: Record<string, WorkflowParamValue> = {};
	for (const [k, spec] of Object.entries(params)) {
		if (spec) out[k] = spec.default;
	}
	for (const layer of [projectDefaults, requirementDefaults]) {
		for (const [k, v] of Object.entries(layer)) {
			if (v !== undefined && params[k]) out[k] = v;
		}
	}
	if (presetId && base.presets?.[presetId]?.values) {
		for (const [k, v] of Object.entries(base.presets[presetId]!.values)) {
			if (v !== undefined && params[k]) out[k] = v;
		}
	}
	for (const [k, v] of Object.entries(overrides)) {
		if (v !== undefined && params[k]) out[k] = v;
	}
	return out;
}

/**
 * Compile a live preview of `WorkflowSpecV2` for `WorkflowStepsDag` when an operator selects
 * a Preset or toggles Parameters (Track 2B / `fb-0960371b`).
 */
export function previewCompiledWorkflow(
	base: WorkflowSpecV2,
	resolvedParams: Record<string, WorkflowParamValue>
): CompiledWorkflowPreview {
	const skippedStageIds: string[] = [];
	const delivery = {
		...base.delivery,
		stacked: { ...base.delivery.stacked },
		rebase_on_main: { ...base.delivery.rebase_on_main },
		conflict_policy: { ...base.delivery.conflict_policy }
	};

	for (const [k, pspec] of Object.entries(base.parameters ?? {})) {
		if (!pspec?.binds) continue;
		const val = resolvedParams[k];
		if (val === undefined) continue;
		const lit = displayLiteral(val);
		if (pspec.binds === 'branch_strategy' && (lit === 'rebase_on_main' || lit === 'stacked')) {
			delivery.branch_strategy = lit;
		} else if (
			pspec.binds === 'auto_rebase_on_main_drift' &&
			(lit === 'on_conflict' || lit === 'on_merge' || lit === 'never')
		) {
			delivery.rebase_on_main.auto_rebase_on_main_drift = lit;
		} else if (pspec.binds === 'merge_mode' && (lit === 'squash' || lit === 'merge' || lit === 'rebase')) {
			delivery.merge_mode = lit;
		} else if (
			pspec.binds === 'delivery_mode' &&
			(lit === 'auto' || lit === 'remote_pr' || lit === 'local_merge' || lit === 'local_branch')
		) {
			delivery.delivery_mode = lit;
		} else if (pspec.binds === 'auto_merge_when_green' && typeof val === 'boolean') {
			delivery.auto_merge_when_green = val;
		} else if (pspec.binds === 'start_next_after') {
			delivery.stacked.start_next_after = lit;
		}
	}

	let previewError: string | null = null;
	const outerRes = pruneStageList(base.stages, resolvedParams, skippedStageIds);
	if (outerRes.error) previewError = outerRes.error;
	const outerStages = outerRes.stages.map((st) => {
		if (st.kind === 'change_loop') {
			const innerRes = pruneStageList(st.stages ?? [], resolvedParams, skippedStageIds);
			if (innerRes.error && !previewError) previewError = innerRes.error;
			return {
				...st,
				stages: innerRes.stages
			};
		}
		return st;
	});

	return {
		spec: {
			...base,
			delivery,
			stages: outerStages
		},
		resolvedParams,
		skippedStageIds,
		previewError
	};
}

/**
 * Fallback/demo local resolver mirroring Rust `resolve_effective_repo_delivery_mode`
 * when the live `/api/projects/{id}/effective-delivery` response is loading or in Static Demo Mode.
 */
export function resolveEffectiveRepoDeliveryFallback(
	repo: Repository,
	workflowDeliveryMode: RepositoryDeliveryMode | null | undefined,
	prPluginActive: boolean
): DeliveryMode {
	if (workflowDeliveryMode && workflowDeliveryMode !== 'auto') {
		return workflowDeliveryMode;
	}
	const configured = repo.delivery_mode ?? 'auto';
	if (configured !== 'auto') {
		return configured;
	}
	const hasRemote = Boolean(repo.git_url?.trim());
	if (hasRemote && prPluginActive) return 'remote_pr';
	if (!hasRemote) return 'local_merge';
	return 'local_branch';
}
