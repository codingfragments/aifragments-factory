import type {
	AskQuestion,
	BriefChunk,
	BriefTray,
	FactorySnapshot,
	GateRecord,
	JsonValue,
	SessionTranscriptEntry,
	StageAttempt,
	StageSessionTranscriptResponse
} from './generated';
import { formatFriendlyStageName } from './task-display';

/** Returns true when a `run_comments` body is a system-recorded live-steer or handback audit entry. */
export function isStageAuditCommentBody(body: string): boolean {
	const trimmed = body.trimStart();
	return trimmed.startsWith('[steer:') || trimmed.startsWith('[handback]');
}

/** Shared full-briefing Markdown formatter including tray open questions, chunk questions, and summary questions (Phase D3 #1). */
export function formatFullBriefMarkdown(req: {
	title: string;
	goal: string;
	tray?: BriefTray | null;
	chunks: BriefChunk[];
	summary_questions?: AskQuestion[];
}): string {
	const lines: string[] = [`# ${req.title}`, '', req.goal, ''];
	if (req.tray) {
		if (req.tray.running_summary) lines.push(`> ${req.tray.running_summary}`, '');
		if (req.tray.key_context.length > 0) {
			lines.push('**Context:** ' + req.tray.key_context.join(' · '), '');
		}
		if (req.tray.open_questions.length > 0) {
			lines.push('**Open Questions:** ' + req.tray.open_questions.join(' · '), '');
		}
	}
	const renderQuestions = (qs: AskQuestion[], heading: string) => {
		if (!qs || qs.length === 0) return;
		lines.push(`### ${heading}`, '');
		for (const q of qs) {
			lines.push(`- **${q.question}**`);
			for (const opt of q.options ?? []) {
				lines.push(
					`  - ${opt.label}${opt.recommended ? ' *(Recommended)*' : ''}${opt.description ? ` — ${opt.description}` : ''}`
				);
			}
		}
		lines.push('');
	};
	req.chunks.forEach((c, idx) => {
		lines.push(`## ${idx + 1}. ${c.title}`, '');
		if (c.purpose) lines.push(`*${c.purpose}*`, '');
		lines.push(c.main_point, '');
		for (const kp of c.key_points) lines.push(`- ${kp}`);
		if (c.key_points.length > 0) lines.push('');
		if (c.details) lines.push(c.details, '');
		if (c.remember.length > 0) lines.push(`**Remember:** ${c.remember.join(' · ')}`, '');
		renderQuestions(c.questions ?? [], 'Section Questions');
	});
	renderQuestions(req.summary_questions ?? [], 'Summary Questions');
	return lines.join('\n');
}

export interface DecisionQaPair {
	question: string;
	header?: string | null;
	options?: Array<{ label: string; recommended?: boolean }>;
	answer: string | null;
}

export interface DecisionTrailItem {
	id: string;
	actor: 'human' | 'ai';
	kind:
		| 'ask'
		| 'brief'
		| 'grill'
		| 'human_stage_decision'
		| 'stage_approval'
		| 'harness_selection'
		| 'ai_verdict'
		| 'pr_feedback'
		| 'operator_audit'
		| 'operator_steer'
		| 'operator_handback'
		| 'operator_comment';
	kindLabel: string;
	attemptId: string;
	stageId: string;
	stageName: string;
	attemptNo: number;
	changeSlug: string | null;
	isFromParentStage: boolean;
	status: 'pending' | 'resolved' | 'cancelled' | 'recorded';
	tsMs: number;
	headline: string;
	detail: string | null;
	qaPairs: DecisionQaPair[];
	note: string | null;
	/** Optional external HTTPS permalink (e.g. GitHub PR review comment URL — Phase D2 #9). */
	externalUrl?: string | null;
}

export interface ParsedPrFeedbackEvent {
	id: string;
	changeId: string;
	repoId: string;
	prNumber: number;
	eventType: 'pr_review_comment' | 'pr_changes_requested';
	author: string;
	body: string;
	path: string | null;
	line: number | null;
	commentUrl: string | null;
	tsMs: number;
	consumedByWaitId: string | null;
}

export function extractRunPrFeedbackEvents(
	snapshot: FactorySnapshot,
	runId: string,
	changeId?: string | null,
	waitId?: string | null
): ParsedPrFeedbackEvent[] {
	const runPrs = (snapshot.change_repo_prs ?? []).filter(
		(pr) => pr.run_id === runId && (!changeId || pr.change_id === changeId)
	);
	if (runPrs.length === 0) return [];
	const prKeys = new Set(
		runPrs
			.filter((pr) => pr.pr_number != null)
			.map((pr) => `${pr.repo_id}#${pr.pr_number}`)
	);
	const out: ParsedPrFeedbackEvent[] = [];
	for (const row of snapshot.external_events ?? []) {
		// Accept BOTH canonical ledger `event_type` (`review_comment` / `changes_requested` persisted
		// by `sensor.rs` via `ExternalEvent::transition_key()`) AND payload-style discriminators!
		const isFeedbackLedgerType =
			row.event_type === 'review_comment' ||
			row.event_type === 'changes_requested' ||
			row.event_type === 'pr_review_comment' ||
			row.event_type === 'pr_changes_requested';
		if (!isFeedbackLedgerType) {
			continue;
		}
		if (!prKeys.has(`${row.repo_id}#${row.pr_number}`)) continue;
		if (waitId && row.consumed_by_wait_id !== waitId) continue;
		try {
			const parsed = JSON.parse(row.payload_json) as Record<string, unknown>;
			const evChangeId = typeof parsed.change_id === 'string' ? parsed.change_id : '';
			if (changeId && evChangeId && evChangeId !== changeId) continue;
			const rawUrl = typeof parsed.comment_url === 'string' ? parsed.comment_url.trim() : '';
			const safeUrl = rawUrl.startsWith('https://') ? rawUrl : null;
			const canonicalType: 'pr_review_comment' | 'pr_changes_requested' =
				parsed.type === 'pr_changes_requested' ||
				row.event_type === 'changes_requested' ||
				row.event_type === 'pr_changes_requested'
					? 'pr_changes_requested'
					: 'pr_review_comment';
			out.push({
				id: row.id,
				changeId: evChangeId,
				repoId: row.repo_id,
				prNumber: row.pr_number,
				eventType: canonicalType,
				author: typeof parsed.author === 'string' ? parsed.author : 'reviewer',
				body: typeof parsed.body === 'string' ? parsed.body : '',
				path: typeof parsed.path === 'string' ? parsed.path : null,
				line: typeof parsed.line === 'number' ? parsed.line : null,
				commentUrl: safeUrl,
				tsMs: typeof parsed.ts_ms === 'number' ? parsed.ts_ms : row.observed_at_ms,
				consumedByWaitId: row.consumed_by_wait_id ?? null
			});
		} catch {
			// Skip malformed JSON rows cleanly
		}
	}
	out.sort((a, b) => a.tsMs - b.tsMs || a.id.localeCompare(b.id));
	return out;
}

export interface InteractiveSessionBadge {
	toolKind: 'ask' | 'brief' | 'grill' | 'complete' | 'decision';
	label: string;
	badgeClass: string;
	summary: string | null;
	questions: Array<{ question: string; options: string[] }>;
}

function isRecord(v: unknown): v is Record<string, unknown> {
	return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function formatAnswerValue(raw: unknown): string | null {
	if (raw === null || raw === undefined) return null;
	if (typeof raw === 'string') return raw.trim() || null;
	if (typeof raw === 'boolean' || typeof raw === 'number') return String(raw);
	if (Array.isArray(raw)) {
		const parts = raw
			.map((item) => formatAnswerValue(item))
			.filter((x): x is string => Boolean(x));
		return parts.length > 0 ? parts.join(', ') : null;
	}
	if (isRecord(raw)) {
		const selected = raw.selected ?? raw.choice ?? raw.answer ?? raw.value;
		const custom = typeof raw.custom === 'string' ? raw.custom.trim() : '';
		const parts: string[] = [];
		const selFmt = formatAnswerValue(selected);
		if (selFmt) parts.push(selFmt);
		if (custom) parts.push(custom);
		if (parts.length > 0) return parts.join(' — ');
		return JSON.stringify(raw);
	}
	return String(raw);
}

function extractAnswersMap(response: JsonValue | null): Record<string, unknown> {
	if (!isRecord(response)) return {};
	if (isRecord(response.answers)) return response.answers;
	return response;
}

/**
 * Collect the selected stage attempt plus all parent/ancestor attempts up the DAG:
 * - Walks `parent_attempt_id` links backwards (cycle-safe).
 * - When `selectedAttempt` belongs to a Change (`change_id !== null`), also includes Run-level
 *   initiative attempts (`change_id === null`, e.g. `discover -> discuss -> plan -> plan_signoff`)
 *   that started at or before the selected attempt, since those decisions directly shaped the Change!
 */
export function collectAttemptAncestry(
	runAttempts: StageAttempt[],
	selectedAttemptId: string | null
): Set<string> {
	const ids = new Set<string>();
	if (!selectedAttemptId) return ids;
	const byId = new Map(runAttempts.map((a) => [a.id, a]));
	const selected = byId.get(selectedAttemptId);
	if (!selected) return ids;

	let cur: StageAttempt | undefined = selected;
	while (cur) {
		ids.add(cur.id);
		const parentId = cur.parent_attempt_id;
		if (!parentId || ids.has(parentId)) break;
		cur = byId.get(parentId);
	}

	if (selected.change_id !== null) {
		for (const att of runAttempts) {
			if (att.change_id === null && att.started_at_ms <= selected.started_at_ms) {
				ids.add(att.id);
			}
		}
	}
	return ids;
}

function gateToTrailItem(
	gate: GateRecord,
	att: StageAttempt | undefined,
	changeSlugById: Map<string, string>,
	selectedAttemptId: string | null
): DecisionTrailItem {
	const stageId = att?.stage_id ?? 'stage';
	const stageName = formatFriendlyStageName(stageId, att?.stage_label);
	const attemptNo = att?.attempt_no ?? 1;
	const changeSlug = att?.change_id ? (changeSlugById.get(att.change_id) ?? att.change_id) : null;
	const isFromParentStage = selectedAttemptId !== null && gate.attempt_id !== selectedAttemptId;
	const resp = gate.response;
	const respObj = isRecord(resp) ? resp : null;
	const note =
		respObj && typeof respObj.notes === 'string' && respObj.notes.trim()
			? respObj.notes.trim()
			: respObj && typeof respObj.note === 'string' && respObj.note.trim()
				? respObj.note.trim()
				: respObj && typeof respObj.comment === 'string' && respObj.comment.trim()
					? respObj.comment.trim()
					: null;
	const answersMap = extractAnswersMap(resp);
	const tsMs = gate.resolved_at_ms ?? gate.created_at_ms;

	switch (gate.request.type) {
		case 'ask': {
			const qaPairs: DecisionQaPair[] = gate.request.questions.map((q) => ({
				question: q.question,
				header: q.context ?? null,
				options: q.options.map((o) => ({ label: o.label, recommended: o.recommended })),
				answer: formatAnswerValue(answersMap[q.id])
			}));
			const headline =
				gate.status === 'cancelled'
					? `Cancelled Q&A (${qaPairs.length} ${qaPairs.length === 1 ? 'question' : 'questions'})`
					: gate.status === 'pending'
						? qaPairs.length === 1
							? `Awaiting answer: ${qaPairs[0].question}`
							: `Awaiting answers to ${qaPairs.length} clarifying questions`
						: qaPairs.length === 1
							? qaPairs[0].question
							: `Answered ${qaPairs.length} clarifying questions`;
			return {
				id: `gate:${gate.id}`,
				actor: 'human',
				kind: 'ask',
				kindLabel: 'Human Q&A',
				attemptId: gate.attempt_id,
				stageId,
				stageName,
				attemptNo,
				changeSlug,
				isFromParentStage,
				status: gate.status,
				tsMs,
				headline,
				detail: null,
				qaPairs,
				note
			};
		}
		case 'brief': {
			// Pass 1 P1 #2: Include BOTH per-chunk questions AND top-level `summary_questions`!
			const allQs = [
				...gate.request.chunks.flatMap((c) => c.questions ?? []),
				...(gate.request.summary_questions ?? [])
			];
			const qaPairs: DecisionQaPair[] = allQs.map((q) => ({
				question: q.question,
				header: q.context ?? null,
				options: q.options.map((o) => ({ label: o.label, recommended: o.recommended })),
				answer: formatAnswerValue(answersMap[q.id])
			}));
			const baseTitle = gate.request.title || 'Structured Briefing';
			const headline =
				gate.status === 'cancelled' ? `Cancelled briefing: ${baseTitle}` : baseTitle;
			return {
				id: `gate:${gate.id}`,
				actor: 'human',
				kind: 'brief',
				kindLabel: 'Briefing',
				attemptId: gate.attempt_id,
				stageId,
				stageName,
				attemptNo,
				changeSlug,
				isFromParentStage,
				status: gate.status,
				tsMs,
				headline,
				detail: gate.request.goal || null,
				qaPairs,
				note
			};
		}
		case 'grill': {
			const q = gate.request.question;
			const qaPairs: DecisionQaPair[] = [
				...gate.request.prior_decisions.map((pd) => ({
					question: pd.question,
					header: `Round ${pd.round}`,
					answer: pd.selected
				})),
				{
					question: q.question,
					header: `Round ${gate.request.round}`,
					options: q.options.map((o) => ({ label: o.label, recommended: o.recommended })),
					answer: formatAnswerValue(answersMap[q.id] ?? respObj?.choice ?? respObj?.answer)
				}
			];
			return {
				id: `gate:${gate.id}`,
				actor: 'human',
				kind: 'grill',
				kindLabel: `Design Grill (R${gate.request.round})`,
				attemptId: gate.attempt_id,
				stageId,
				stageName,
				attemptNo,
				changeSlug,
				isFromParentStage,
				status: gate.status,
				tsMs,
				headline: gate.request.topic || q.question || 'Adversarial Grill',
				detail: null,
				qaPairs,
				note
			};
		}
		case 'human_stage_decision': {
			const chosen =
				respObj && typeof respObj.transition === 'string' ? respObj.transition : null;
			const stLabel = formatFriendlyStageName(gate.request.stage_id, gate.request.stage_label);
			const headline =
				gate.status === 'cancelled'
					? `Cancelled sign-off on ${stLabel}`
					: chosen
						? `Decision: ${chosen} (${stLabel})`
						: `Awaiting sign-off on ${stLabel}`;
			return {
				id: `gate:${gate.id}`,
				actor: 'human',
				kind: 'human_stage_decision',
				kindLabel: 'Sign-Off / Decision',
				attemptId: gate.attempt_id,
				stageId: gate.request.stage_id,
				stageName: stLabel,
				attemptNo,
				changeSlug,
				isFromParentStage,
				status: gate.status,
				tsMs,
				headline,
				detail: gate.request.prompt ?? null,
				qaPairs: [
					{
						question: `Available transitions: ${gate.request.transitions.join(', ')}`,
						answer: chosen
					}
				],
				note
			};
		}
		case 'stage_approval': {
			const approved =
				respObj && typeof respObj.approved === 'boolean'
					? respObj.approved
						? 'Approved'
						: 'Rejected'
					: null;
			const stLabel = formatFriendlyStageName(gate.request.stage_id);
			const headline =
				gate.status === 'cancelled'
					? `Cancelled approval for ${stLabel}`
					: approved
						? `${approved} ${stLabel}`
						: `Approval required for ${stLabel}`;
			return {
				id: `gate:${gate.id}`,
				actor: 'human',
				kind: 'stage_approval',
				kindLabel: 'Approval',
				attemptId: gate.attempt_id,
				stageId: gate.request.stage_id,
				stageName: stLabel,
				attemptNo,
				changeSlug,
				isFromParentStage,
				status: gate.status,
				tsMs,
				headline,
				detail: null,
				qaPairs: [],
				note
			};
		}
		case 'harness_selection': {
			const chosenHarness =
				respObj && typeof respObj.harness_id === 'string' ? respObj.harness_id : null;
			const headline =
				gate.status === 'cancelled'
					? `Cancelled harness selection (${gate.request.blocked_harness_id})`
					: chosenHarness
						? `Selected harness ${chosenHarness} (blocked: ${gate.request.blocked_harness_id})`
						: `Harness selection needed (${gate.request.blocked_harness_id} unavailable)`;
			return {
				id: `gate:${gate.id}`,
				actor: 'human',
				kind: 'harness_selection',
				kindLabel: 'Harness Override',
				attemptId: gate.attempt_id,
				stageId: gate.request.stage_id,
				stageName: formatFriendlyStageName(gate.request.stage_id, gate.request.stage_label),
				attemptNo,
				changeSlug,
				isFromParentStage,
				status: gate.status,
				tsMs,
				headline,
				detail: null,
				qaPairs: [],
				note
			};
		}
	}
}

/**
 * Build the chronological Human & AI Decisions / Q&A Trail for a Run, scoped either to the
 * currently selected stage attempt or across its complete parent/ancestor DAG chain (Item #3).
 */
export function buildDecisionTrail(params: {
	snapshot: FactorySnapshot;
	runId: string;
	selectedAttemptId: string | null;
	includeParents: boolean;
}): DecisionTrailItem[] {
	const { snapshot, runId, selectedAttemptId, includeParents } = params;
	const runAttempts = snapshot.stage_attempts
		.filter((a) => a.run_id === runId)
		.sort((a, b) => a.started_at_ms - b.started_at_ms);
	const attemptById = new Map(runAttempts.map((a) => [a.id, a]));
	const changeSlugById = new Map(
		(snapshot.changes ?? []).filter((c) => c.run_id === runId).map((c) => [c.id, c.slug])
	);

	const scopeIds = includeParents
		? selectedAttemptId
			? collectAttemptAncestry(runAttempts, selectedAttemptId)
			: new Set(runAttempts.map((a) => a.id))
		: selectedAttemptId
			? new Set([selectedAttemptId])
			: new Set<string>();

	const items: DecisionTrailItem[] = [];

	// 1. All durable coordinator GateRecords in scope
	for (const gate of snapshot.gates) {
		if (gate.run_id !== runId) continue;
		if (!scopeIds.has(gate.attempt_id)) continue;
		items.push(
			gateToTrailItem(gate, attemptById.get(gate.attempt_id), changeSlugById, selectedAttemptId)
		);
	}

	// 2. AI stage completion verdicts / routing decisions in scope
	for (const att of runAttempts) {
		if (!scopeIds.has(att.id)) continue;
		if (att.stage_kind !== 'harness') continue;
		if (!att.verdict && !att.outcome_transition) continue;
		const stageName = formatFriendlyStageName(att.stage_id, att.stage_label);
		const changeSlug = att.change_id ? (changeSlugById.get(att.change_id) ?? att.change_id) : null;
		const transitionLabel = att.outcome_transition ? ` → ${att.outcome_transition}` : '';
		items.push({
			id: `verdict:${att.id}`,
			actor: 'ai',
			kind: 'ai_verdict',
			kindLabel: 'AI Stage Verdict',
			attemptId: att.id,
			stageId: att.stage_id,
			stageName,
			attemptNo: att.attempt_no,
			changeSlug,
			isFromParentStage: selectedAttemptId !== null && att.id !== selectedAttemptId,
			status: 'recorded',
			tsMs: att.ended_at_ms ?? att.started_at_ms,
			headline: `${stageName} #${att.attempt_no}: ${att.verdict ?? 'completed'}${transitionLabel}`,
			detail: att.intervention_reason ?? null,
			qaPairs: [],
			note: null
		});
	}

	// 3. External PR review comments / requested changes observed for this Run's PRs (Phase D2 #9)
	const waitById = new Map((snapshot.external_waits ?? []).map((w) => [w.id, w]));
	const selectedAttempt = selectedAttemptId ? attemptById.get(selectedAttemptId) : undefined;
	const filterChangeId = selectedAttempt?.change_id ?? null;
	for (const ev of extractRunPrFeedbackEvents(snapshot, runId, filterChangeId)) {
		const wait = ev.consumedByWaitId ? waitById.get(ev.consumedByWaitId) : undefined;
		const waitAtt = wait ? attemptById.get(wait.attempt_id) : undefined;
		const linkedAttId = waitAtt?.id ?? selectedAttempt?.id ?? runAttempts[0]?.id ?? '';
		if (selectedAttemptId && (!waitAtt || !scopeIds.has(waitAtt.id))) {
			continue;
		}
		const loc = ev.path ? ` (${ev.path}${ev.line != null ? `:${ev.line}` : ''})` : '';
		items.push({
			id: `prfb:${ev.id}`,
			actor: 'human',
			kind: 'pr_feedback',
			kindLabel: ev.eventType === 'pr_changes_requested' ? 'PR Changes Requested' : 'PR Review Comment',
			attemptId: linkedAttId,
			stageId: waitAtt?.stage_id ?? 'pr_review_wait',
			stageName: formatFriendlyStageName(waitAtt?.stage_id ?? 'pr_review_wait', waitAtt?.stage_label),
			attemptNo: waitAtt?.attempt_no ?? 1,
			changeSlug: ev.changeId ? (changeSlugById.get(ev.changeId) ?? ev.changeId) : null,
			isFromParentStage: Boolean(selectedAttemptId && waitAtt && waitAtt.id !== selectedAttemptId),
			status: ev.consumedByWaitId ? 'resolved' : 'recorded',
			tsMs: ev.tsMs,
			headline: `PR #${ev.prNumber} · @${ev.author}${loc}`,
			detail: ev.body.trim() || null,
			qaPairs: [],
			note: null,
			externalUrl: ev.commentUrl
		});
	}

	// 4. Operator steerings, follow-ups, handback notes & run comments (Phase D3 #13)
	for (const rc of snapshot.run_comments ?? []) {
		if (rc.run_id !== runId) continue;
		const linkedAtt = rc.attempt_id ? attemptById.get(rc.attempt_id) : undefined;
		if (selectedAttemptId && (!linkedAtt || !scopeIds.has(linkedAtt.id))) {
			continue;
		}
		const trimmed = rc.body.trim();
		if (!trimmed) continue;
		let kind: DecisionTrailItem['kind'] = 'operator_comment';
		let kindLabel = 'Operator Comment';
		let headline = 'Operator note recorded';
		let detail = trimmed;
		if (trimmed.startsWith('[steer:interrupt]')) {
			kind = 'operator_steer';
			kindLabel = 'Live Steer';
			headline = 'Operator interrupted active turn with steering';
			detail = trimmed.slice('[steer:interrupt]'.length).trim();
		} else if (trimmed.startsWith('[steer:follow_up]')) {
			kind = 'operator_steer';
			kindLabel = 'Follow-Up Steer';
			headline = 'Operator queued follow-up steering';
			detail = trimmed.slice('[steer:follow_up]'.length).trim();
		} else if (trimmed.startsWith('[handback]')) {
			kind = 'operator_handback';
			kindLabel = 'Handback Note';
			headline = 'Operator handed control back with note';
			detail = trimmed.slice('[handback]'.length).trim();
		}
		const stId = linkedAtt?.stage_id ?? rc.stage_id ?? 'run';
		const stName = formatFriendlyStageName(stId, linkedAtt?.stage_label);
		const chSlug = linkedAtt?.change_id
			? (changeSlugById.get(linkedAtt.change_id) ?? linkedAtt.change_id)
			: null;
		items.push({
			id: `comment:${rc.id}`,
			actor: 'human',
			kind,
			kindLabel,
			attemptId: linkedAtt?.id ?? selectedAttempt?.id ?? runAttempts[0]?.id ?? '',
			stageId: stId,
			stageName: stName,
			attemptNo: linkedAtt?.attempt_no ?? 1,
			changeSlug: chSlug,
			isFromParentStage: Boolean(selectedAttemptId && linkedAtt && linkedAtt.id !== selectedAttemptId),
			status: 'recorded',
			tsMs: rc.created_at_ms,
			headline,
			detail: detail || null,
			qaPairs: [],
			note: null
		});
	}

	// Run-wide operations have no single stage to navigate to.
	for (const entry of snapshot.operator_audit_log ?? []) {
		if (entry.run_id !== runId) continue;
		if (selectedAttemptId && entry.attempt_id && !scopeIds.has(entry.attempt_id)) continue;
		const attempt = entry.attempt_id ? attemptById.get(entry.attempt_id) : undefined;
		items.push({
			id: `audit:${entry.id}`,
			kind: 'operator_audit',
			kindLabel: 'Operator Audit',
			actor: 'human',
			attemptId: attempt?.id ?? '',
			stageId: attempt?.stage_id ?? 'run',
			stageName: attempt ? formatFriendlyStageName(attempt.stage_id, attempt.stage_label) : 'Run',
			attemptNo: attempt?.attempt_no ?? 0,
			changeSlug: attempt?.change_id ? changeSlugById.get(attempt.change_id) ?? attempt.change_id : null,
			isFromParentStage: Boolean(selectedAttemptId && attempt && attempt.id !== selectedAttemptId),
			status: entry.outcome === 'pending' ? 'pending' : 'recorded',
			tsMs: entry.created_at_ms,
			headline: `${entry.actor_label} · ${entry.action} · ${entry.outcome}`,
			detail: entry.reason,
			qaPairs: [],
			note: null
		});
	}

	items.sort((a, b) => a.tsMs - b.tsMs || a.id.localeCompare(b.id));
	return items;
}

/**
 * Recognize common interactive decision / completion tool calls inside Session History
 * (`factory_ask`, `factory_brief`, `factory_grill`, `ask_user_question`, `factory_complete_stage`)
 * so `SessionChatViewer` can badge and summarize them cleanly (Item #3).
 */
export interface Step1PromptResolution {
	state: 'ready' | 'truncated' | 'not_recorded';
	text: string | null;
	cacheable: boolean;
}

/**
 * Safely classify Step 1's initial prompt from a transcript response (Pass 2 P1):
 * - Rejects `res.truncated` for BOTH `pi_session_jsonl` and `harness_events` fallback sources
 *   (so a tail-read partial prompt is never cached as the complete starting prompt).
 * - Detects individually truncated entry bodies (`"\n… (truncated)"`) and marks them non-cacheable
 *   `truncated` with source-neutral messaging.
 */
export function resolveStep1PromptFromTranscript(
	res: StageSessionTranscriptResponse
): Step1PromptResolution {
	if (res.truncated) {
		return { state: 'truncated', text: null, cacheable: false };
	}
	const firstInput = res.entries.find((e) => e.kind === 'input');
	const body = firstInput?.body?.trim() ?? '';
	if (!body) {
		return { state: 'not_recorded', text: null, cacheable: false };
	}
	if (firstInput!.body.endsWith('\n… (truncated)')) {
		return { state: 'truncated', text: firstInput!.body, cacheable: false };
	}
	return { state: 'ready', text: firstInput!.body, cacheable: true };
}

export function classifyInteractiveSessionEntry(
	entry: SessionTranscriptEntry
): InteractiveSessionBadge | null {
	if (entry.kind !== 'tool') return null;
	const lowerTitle = entry.title.toLowerCase();
	if (!lowerTitle.startsWith('tool ·')) return null;

	const toolName = entry.title.replace(/^tool\s*·\s*/i, '').trim().toLowerCase();
	let parsedBody: Record<string, unknown> | null = null;
	try {
		const raw: unknown = JSON.parse(entry.body);
		if (isRecord(raw)) parsedBody = raw;
	} catch {
		// body may be truncated
	}

	const extractQuestions = (
		list: unknown
	): Array<{ question: string; options: string[] }> => {
		if (!Array.isArray(list)) return [];
		const out: Array<{ question: string; options: string[] }> = [];
		for (const item of list) {
			if (!isRecord(item) || typeof item.question !== 'string') continue;
			const opts = Array.isArray(item.options)
				? item.options
						.map((o) => (isRecord(o) && typeof o.label === 'string' ? o.label : null))
						.filter((x): x is string => Boolean(x))
				: [];
			out.push({ question: item.question, options: opts });
		}
		return out;
	};

	if (toolName === 'factory_ask' || toolName === 'ask_user_question') {
		const questions = extractQuestions(parsedBody?.questions);
		return {
			toolKind: 'ask',
			label: 'Interactive Q&A',
			badgeClass: 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-status-yellow',
			summary:
				questions.length > 0
					? `${questions.length} ${questions.length === 1 ? 'question' : 'questions'} asked`
					: null,
			questions
		};
	}
	if (toolName === 'factory_grill') {
		// Pass 1 P2 #5: Bridge defines `factory_grill` with singular `question` object (also tolerate `questions[]`)
		const questions = parsedBody?.question
			? extractQuestions([parsedBody.question])
			: extractQuestions(parsedBody?.questions);
		const topic = typeof parsedBody?.topic === 'string' ? parsedBody.topic : null;
		return {
			toolKind: 'grill',
			label: 'Design Grill',
			badgeClass: 'border-ctp-peach/50 bg-ctp-peach/15 text-ctp-peach',
			summary: topic ?? (questions.length > 0 ? `${questions.length} grill question` : null),
			questions
		};
	}
	if (toolName === 'factory_brief') {
		const title = typeof parsedBody?.title === 'string' ? parsedBody.title : null;
		const chunks = Array.isArray(parsedBody?.chunks) ? parsedBody.chunks : [];
		const questions = [
			...chunks.flatMap((c) => (isRecord(c) ? extractQuestions(c.questions) : [])),
			...extractQuestions(parsedBody?.summary_questions)
		];
		return {
			toolKind: 'brief',
			label: 'Briefing',
			badgeClass: 'border-ctp-sapphire/50 bg-ctp-sapphire/15 text-ctp-sapphire',
			summary: title,
			questions
		};
	}
	if (toolName === 'factory_complete_stage') {
		const verdict = typeof parsedBody?.verdict === 'string' ? parsedBody.verdict : null;
		const transition =
			typeof parsedBody?.transition === 'string' ? parsedBody.transition : null;
		const summary = typeof parsedBody?.summary === 'string' ? parsedBody.summary : null;
		return {
			toolKind: 'complete',
			label: verdict
				? `Stage Verdict: ${verdict}${transition ? ` → ${transition}` : ''}`
				: 'Stage Completion',
			badgeClass: 'border-ctp-green/50 bg-ctp-green/15 text-ctp-status-green',
			summary,
			questions: []
		};
	}
	return null;
}
