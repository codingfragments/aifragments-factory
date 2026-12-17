#!/usr/bin/env node
/**
 * Out-of-process JSON-RPC 2.0 stdio GitHub PR sensor & operations plugin (RFC-004 §6.1).
 *
 * Lives strictly OUTSIDE `crates/factory-*` so the core factory remains 100% vendor-neutral.
 * Speaks single-request JSON-RPC 2.0 over stdin/stdout using the local authenticated `gh` CLI.
 */

import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

const ACCEPTABLE_CONCLUSIONS = new Set(['SUCCESS', 'NEUTRAL', 'SKIPPED']);
const FAILED_CONCLUSIONS = new Set([
	'FAILURE',
	'TIMED_OUT',
	'ACTION_REQUIRED',
	'ERROR',
	'CANCELLED',
	'STALE'
]);
const PENDING_STATES = new Set(['IN_PROGRESS', 'QUEUED', 'PENDING', 'EXPECTED', 'WAITING']);

function runGh(args, cwd) {
	return execFileSync('gh', args, {
		cwd,
		encoding: 'utf8',
		stdio: ['ignore', 'pipe', 'pipe'],
		maxBuffer: 8 * 1024 * 1024
	});
}

function fetchInlineReviewComments(prNumber, cwd) {
	try {
		const raw = runGh(
			['api', `repos/:owner/:repo/pulls/${prNumber}/comments`, '--paginate'],
			cwd
		);
		const parsed = JSON.parse(raw);
		return Array.isArray(parsed) ? parsed : [];
	} catch {
		return [];
	}
}

function handlePoll(params) {
	const { change_id, repo_id, repo_path, pr_number, config } = params;
	const ignoreAuthors = new Set((config && config.ignore_authors) || []);
	const raw = runGh(
		[
			'pr',
			'view',
			String(pr_number),
			'--json',
			'state,baseRefName,headRefOid,mergeCommit,mergedBy,reviewDecision,reviews,comments,statusCheckRollup'
		],
		repo_path
	);
	const pr = JSON.parse(raw);
	const nowMs = Date.now();
	const headSha = pr.headRefOid || '';
	const baseBranch = pr.baseRefName || '';
	const events = [];

	if (pr.state === 'MERGED') {
		events.push({
			type: 'pr_merged',
			change_id,
			repo_id,
			pr_number,
			external_event_id: `merged:${pr_number}:${pr.mergeCommit?.oid || headSha}`,
			merged_into_branch: baseBranch,
			merge_commit_sha: pr.mergeCommit?.oid || headSha,
			merged_by: pr.mergedBy?.login || null,
			ts_ms: nowMs
		});
	} else if (pr.state === 'CLOSED') {
		events.push({
			type: 'pr_closed_without_merge',
			change_id,
			repo_id,
			pr_number,
			external_event_id: `closed:${pr_number}:${headSha}`,
			ts_ms: nowMs
		});
	}

	for (const rev of pr.reviews || []) {
		const author = rev.author?.login || '';
		if (!author || ignoreAuthors.has(author)) continue;
		if (rev.state === 'CHANGES_REQUESTED') {
			events.push({
				type: 'pr_changes_requested',
				change_id,
				repo_id,
				pr_number,
				external_event_id: `review:${rev.id || rev.submittedAt}`,
				head_sha: headSha,
				author,
				body: rev.body || '',
				ts_ms: Date.parse(rev.submittedAt || '') || nowMs
			});
		}
	}

	// Conversation comments
	for (const c of pr.comments || []) {
		const author = c.author?.login || '';
		if (!author || ignoreAuthors.has(author)) continue;
		events.push({
			type: 'pr_review_comment',
			change_id,
			repo_id,
			pr_number,
			external_event_id: `comment:${c.id || c.createdAt}`,
			head_sha: headSha,
			author,
			body: c.body || '',
			path: null,
			line: null,
			ts_ms: Date.parse(c.createdAt || '') || nowMs
		});
	}

	// Inline PR review comments (preserving exact `path` and `line` — P1 #11!)
	for (const ic of fetchInlineReviewComments(pr_number, repo_path)) {
		const author = ic.user?.login || '';
		if (!author || ignoreAuthors.has(author)) continue;
		const lineNum = typeof ic.line === 'number' ? ic.line : typeof ic.original_line === 'number' ? ic.original_line : null;
		events.push({
			type: 'pr_review_comment',
			change_id,
			repo_id,
			pr_number,
			external_event_id: `inline_comment:${ic.id || ic.created_at}`,
			head_sha: headSha,
			author,
			body: ic.body || '',
			path: ic.path || null,
			line: lineNum,
			ts_ms: Date.parse(ic.created_at || '') || nowMs
		});
	}

	// Strict check-outcome evaluation (CANCELLED / unrecognized conclusions are NEVER treated as green — P1 #11!)
	const checks = pr.statusCheckRollup || [];
	const failedChecks = [];
	let pendingChecks = false;
	let allChecksAcceptable = true;

	for (const ck of checks) {
		const name = ck.name || ck.context || 'check';
		const status = (ck.status || '').toUpperCase();
		const conclusion = (ck.conclusion || ck.state || '').toUpperCase();
		if (PENDING_STATES.has(status) || PENDING_STATES.has(conclusion)) {
			pendingChecks = true;
			allChecksAcceptable = false;
		} else if (FAILED_CONCLUSIONS.has(conclusion)) {
			failedChecks.push(name);
			allChecksAcceptable = false;
		} else if (!ACCEPTABLE_CONCLUSIONS.has(conclusion)) {
			allChecksAcceptable = false;
		}
	}

	if (pr.state === 'OPEN' && failedChecks.length > 0) {
		events.push({
			type: 'pr_checks_failed',
			change_id,
			repo_id,
			pr_number,
			external_event_id: `ci_fail:${pr_number}:${headSha}:${failedChecks.slice().sort().join(',')}`,
			head_sha: headSha,
			failed_checks: failedChecks,
			details_url: null,
			ts_ms: nowMs
		});
	}

	// P0 #5: Compute verified approval & green checks for BOTH OPEN and MERGED PRs
	// so valid external merges satisfy RFC-004 §5.2 eligibility!
	const checksGreenAndApproved =
		pr.reviewDecision === 'APPROVED' &&
		failedChecks.length === 0 &&
		!pendingChecks &&
		allChecksAcceptable;

	if (pr.state === 'OPEN' && checksGreenAndApproved) {
		events.push({
			type: 'pr_approved_and_green',
			change_id,
			repo_id,
			pr_number,
			external_event_id: `approved:${pr_number}:${headSha}:${baseBranch}`,
			head_sha: headSha,
			base_branch: baseBranch,
			ts_ms: nowMs
		});
	}

	let liveState = 'open';
	if (pr.state === 'MERGED') liveState = 'merged';
	else if (pr.state === 'CLOSED') liveState = 'closed_without_merge';
	else if (failedChecks.length > 0) liveState = 'checks_failed';
	else if (pr.reviewDecision === 'CHANGES_REQUESTED') liveState = 'changes_requested';
	else if (checksGreenAndApproved) liveState = 'approved';

	// P1 #11: Bounded cursor (never nests `prev` recursively!)
	return {
		events,
		next_cursor_json: JSON.stringify({ last_head_sha: headSha, polled_at_ms: nowMs }),
		live_head_sha: headSha || null,
		live_base_branch: baseBranch || null,
		live_state: liveState,
		approved_and_green_for_head_and_base: checksGreenAndApproved
	};
}

function handleRetargetBase(params) {
	const { repo_path, pr_number, new_base_branch } = params;
	runGh(['pr', 'edit', String(pr_number), '--base', new_base_branch], repo_path);
	return { ok: true };
}

function handleMerge(params) {
	const { repo_path, pr_number, merge_mode, expected_head_sha } = params;
	const viewRaw = runGh(
		['pr', 'view', String(pr_number), '--json', 'state,mergeCommit,baseRefName,headRefOid'],
		repo_path
	);
	const view = JSON.parse(viewRaw);
	if (view.state === 'MERGED') {
		const headMatches = Boolean(expected_head_sha) && view.headRefOid === expected_head_sha;
		return {
			merged: headMatches && Boolean(view.mergeCommit?.oid),
			already_merged_externally: headMatches,
			pending: false,
			merge_commit_sha: view.mergeCommit?.oid || null,
			merged_into_branch: view.baseRefName || null,
			head_sha: view.headRefOid || null
		};
	}

	const modeFlag =
		merge_mode === 'rebase' ? '--rebase' : merge_mode === 'merge' ? '--merge' : '--squash';
	runGh(
		[
			'pr',
			'merge',
			String(pr_number),
			modeFlag,
			'--delete-branch',
			'--match-head-commit',
			expected_head_sha
		],
		repo_path
	);

	// P1 #12: Re-read full live state to confirm merge actually landed (vs queued/deferred)!
	const afterRaw = runGh(
		['pr', 'view', String(pr_number), '--json', 'state,mergeCommit,baseRefName,headRefOid'],
		repo_path
	);
	const after = JSON.parse(afterRaw);
	const confirmedMerged = after.state === 'MERGED' && Boolean(after.mergeCommit?.oid);
	return {
		merged: confirmedMerged,
		already_merged_externally: false,
		pending: !confirmedMerged && after.state === 'OPEN',
		merge_commit_sha: after.mergeCommit?.oid || null,
		merged_into_branch: after.baseRefName || null,
		head_sha: after.headRefOid || null
	};
}

function main() {
	const input = readFileSync(0, 'utf8').trim();
	if (!input) process.exit(1);
	const req = JSON.parse(input);
	try {
		let result;
		if (req.method === 'pr.poll') result = handlePoll(req.params);
		else if (req.method === 'pr.retarget_base') result = handleRetargetBase(req.params);
		else if (req.method === 'pr.merge') result = handleMerge(req.params);
		else {
			process.stdout.write(
				JSON.stringify({
					jsonrpc: '2.0',
					id: req.id ?? null,
					error: { code: -32601, message: `Unknown method: ${req.method}` }
				}) + '\n'
			);
			return;
		}
		process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: req.id, result }) + '\n');
	} catch (err) {
		process.stdout.write(
			JSON.stringify({
				jsonrpc: '2.0',
				id: req.id ?? null,
				error: { code: -32000, message: err instanceof Error ? err.message : String(err) }
			}) + '\n'
		);
	}
}

main();
