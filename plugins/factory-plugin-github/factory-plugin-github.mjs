#!/usr/bin/env node
/**
 * Out-of-process JSON-RPC 2.0 stdio GitHub PR sensor & operations plugin (RFC-004 §6.1).
 *
 * Lives strictly OUTSIDE `crates/factory-*` so the core factory remains 100% vendor-neutral.
 * Speaks single-request JSON-RPC 2.0 over stdin/stdout using the local authenticated `gh` CLI.
 *
 * Supported methods:
 *   - `pr.poll`          -> polls PR state, reviews, comments, and CI checks via `gh pr view`
 *   - `pr.retarget_base` -> retargets PR base branch via `gh pr edit --base <branch>`
 *   - `pr.merge`         -> merges PR safely bound to `expected_head_sha` via `gh pr merge --match-head-commit`
 */

import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

function runGh(args, cwd) {
	return execFileSync('gh', args, {
		cwd,
		encoding: 'utf8',
		stdio: ['ignore', 'pipe', 'pipe'],
		maxBuffer: 8 * 1024 * 1024
	});
}

function handlePoll(params) {
	const { change_id, repo_id, repo_path, pr_number, cursor_json, config } = params;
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

	const checks = pr.statusCheckRollup || [];
	const failedChecks = checks
		.filter((ck) =>
			['FAILURE', 'TIMED_OUT', 'ACTION_REQUIRED', 'ERROR'].includes(
				(ck.conclusion || ck.state || '').toUpperCase()
			)
		)
		.map((ck) => ck.name || ck.context || 'check');
	const pendingChecks = checks.some((ck) =>
		['IN_PROGRESS', 'QUEUED', 'PENDING', 'EXPECTED'].includes(
			(ck.status || ck.state || '').toUpperCase()
		)
	);

	if (pr.state === 'OPEN' && failedChecks.length > 0) {
		events.push({
			type: 'pr_checks_failed',
			change_id,
			repo_id,
			pr_number,
			external_event_id: `ci_fail:${pr_number}:${headSha}:${failedChecks.sort().join(',')}`,
			head_sha: headSha,
			failed_checks: failedChecks,
			details_url: null,
			ts_ms: nowMs
		});
	}

	const approvedAndGreen =
		pr.state === 'OPEN' &&
		pr.reviewDecision === 'APPROVED' &&
		failedChecks.length === 0 &&
		!pendingChecks;

	if (approvedAndGreen) {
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
	else if (approvedAndGreen) liveState = 'approved';

	return {
		events,
		next_cursor_json: JSON.stringify({ last_head_sha: headSha, polled_at_ms: nowMs, prev: cursor_json }),
		live_head_sha: headSha || null,
		live_base_branch: baseBranch || null,
		live_state: liveState,
		approved_and_green_for_head_and_base: approvedAndGreen
	};
}

function handleRetargetBase(params) {
	const { repo_path, pr_number, new_base_branch } = params;
	runGh(['pr', 'edit', String(pr_number), '--base', new_base_branch], repo_path);
	return { ok: true };
}

function handleMerge(params) {
	const { repo_path, pr_number, merge_mode, expected_head_sha } = params;
	// Check live state first: if already merged externally, report cleanly (RFC-004 §10)!
	const viewRaw = runGh(['pr', 'view', String(pr_number), '--json', 'state,mergeCommit'], repo_path);
	const view = JSON.parse(viewRaw);
	if (view.state === 'MERGED') {
		return {
			merged: true,
			already_merged_externally: true,
			merge_commit_sha: view.mergeCommit?.oid || null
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
	const afterRaw = runGh(['pr', 'view', String(pr_number), '--json', 'mergeCommit'], repo_path);
	const after = JSON.parse(afterRaw);
	return {
		merged: true,
		already_merged_externally: false,
		merge_commit_sha: after.mergeCommit?.oid || null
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
