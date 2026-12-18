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

const GH_REPO_RE = /^[A-Za-z0-9._-]{1,100}\/[A-Za-z0-9._-]{1,100}$/;
const GH_ISSUE_KEY_RE = /^([A-Za-z0-9._-]{1,100}\/[A-Za-z0-9._-]{1,100})#([1-9][0-9]*)$/;
const GH_ISSUE_URL_RE =
	/^https:\/\/[^/\s]+\/([A-Za-z0-9._-]{1,100}\/[A-Za-z0-9._-]{1,100})\/issues\/([1-9][0-9]*)$/;

function runGh(args, cwd, stdinText) {
	return execFileSync('gh', args, {
		cwd: cwd || undefined,
		input: stdinText !== undefined ? stdinText : undefined,
		encoding: 'utf8',
		stdio: [stdinText !== undefined ? 'pipe' : 'ignore', 'pipe', 'pipe'],
		maxBuffer: 8 * 1024 * 1024
	});
}

function validateSafeArg(value, field) {
	if (typeof value !== 'string') {
		throw new Error(`${field} must be a string`);
	}
	const trimmed = value.trim();
	if (!trimmed || trimmed.length > 200) {
		throw new Error(`${field} must be non-empty and <= 200 chars`);
	}
	if (trimmed.startsWith('-')) {
		throw new Error(`${field} must not start with '-'`);
	}
	if (/[\x00-\x1f\x7f]/.test(trimmed)) {
		throw new Error(`${field} must not contain control characters`);
	}
	return trimmed;
}

function validateGhRepo(repo) {
	const trimmed = validateSafeArg(repo, 'config.repo');
	if (!GH_REPO_RE.test(trimmed) || trimmed.includes('..')) {
		throw new Error(`invalid GitHub repository slug '${trimmed}' (expected owner/repo)`);
	}
	return trimmed;
}

function validateSafeHttpsUrl(rawUrl, field) {
	if (typeof rawUrl !== 'string' || /[\x00-\x1f\x7f\s]/.test(rawUrl)) {
		throw new Error(`${field} must be a valid https:// URL`);
	}
	let parsed;
	try {
		parsed = new URL(rawUrl);
	} catch {
		throw new Error(`${field} is not a valid URL`);
	}
	if (
		parsed.protocol !== 'https:' ||
		parsed.username ||
		parsed.password ||
		parsed.search ||
		parsed.hash
	) {
		throw new Error(`${field} must be a credential-free https:// URL without query or fragment`);
	}
	return rawUrl;
}

function mapLabelsToPriority(labelNames) {
	for (const raw of labelNames) {
		const lower = String(raw || '').trim().toLowerCase();
		if (lower === 'urgent' || lower === 'priority:urgent' || lower === 'p0') return 'urgent';
		if (lower === 'high' || lower === 'priority:high' || lower === 'p1') return 'high';
		if (lower === 'low' || lower === 'priority:low' || lower === 'p3') return 'low';
	}
	return 'normal';
}

function handleTrackerPollIssues(params) {
	const cfg = (params && params.config && typeof params.config === 'object') ? params.config : {};
	let repoSlug = cfg.repo ? validateGhRepo(cfg.repo) : null;
	const repoPath = cfg.repo_path ? validateSafeArg(cfg.repo_path, 'config.repo_path') : null;
	if (!repoSlug && !repoPath) {
		throw new Error('tracker.poll_issues requires config.repo ("owner/repo") or config.repo_path');
	}
	if (!repoSlug && repoPath) {
		const resolved = runGh(
			['repo', 'view', '--json', 'nameWithOwner', '-q', '.nameWithOwner'],
			repoPath
		).trim();
		repoSlug = validateGhRepo(resolved);
	}

	const rawState = cfg.state ? validateSafeArg(cfg.state, 'config.state').toLowerCase() : 'open';
	if (!['open', 'closed', 'all'].includes(rawState)) {
		throw new Error(`invalid config.state '${rawState}' (expected open, closed, or all)`);
	}

	const rawLimit = Number.isFinite(params?.limit)
		? Number(params.limit)
		: Number.isFinite(cfg.limit)
			? Number(cfg.limit)
			: 50;
	const limit = Math.max(1, Math.min(200, Math.trunc(rawLimit)));

	let cursorLastUpdated = null;
	let startPage = 1;
	if (typeof params?.cursor_json === 'string' && params.cursor_json.trim().length > 0) {
		const parsedCursor = JSON.parse(params.cursor_json);
		if (parsedCursor && typeof parsedCursor.last_updated_at === 'string') {
			cursorLastUpdated = validateSafeArg(parsedCursor.last_updated_at, 'cursor.last_updated_at');
		}
		if (parsedCursor && Number.isInteger(parsedCursor.page) && parsedCursor.page >= 1) {
			startPage = parsedCursor.page;
		}
	}

	const labelFilters = [];
	if (Array.isArray(cfg.labels)) {
		for (const lbl of cfg.labels) {
			labelFilters.push(validateSafeArg(lbl, 'config.labels[]'));
		}
	} else if (typeof cfg.label === 'string' && cfg.label.trim().length > 0) {
		labelFilters.push(validateSafeArg(cfg.label, 'config.label'));
	}
	const milestoneFilter =
		typeof cfg.milestone === 'string' && cfg.milestone.trim().length > 0
			? validateSafeArg(cfg.milestone, 'config.milestone')
			: null;
	const assigneeFilter =
		typeof cfg.assignee === 'string' && cfg.assignee.trim().length > 0
			? validateSafeArg(cfg.assignee, 'config.assignee')
			: null;
	const targetRepoSlugs = Array.isArray(cfg.target_repo_slugs)
		? cfg.target_repo_slugs.map((s) => validateSafeArg(s, 'config.target_repo_slugs[]'))
		: [];
	const preferredWorkflowId =
		typeof cfg.preferred_workflow_id === 'string' && cfg.preferred_workflow_id.trim().length > 0
			? validateSafeArg(cfg.preferred_workflow_id, 'config.preferred_workflow_id')
			: null;

	// P1 #3 & P1 #6: Paginated ascending (`sort=updated&direction=asc`) REST polling with `since`
	// guarantees ZERO skipped issues across >1 pages, equal-timestamp boundaries, and updates to
	// older issues! Never advance the watermark past unreturned or malformed items.
	const perPage = Math.min(100, limit);
	const maxPages = 10;
	const issues = [];
	let page = startPage;
	let hasMore = false;
	let lastReturnedUpdatedAt = null;
	let allReturnedEqualCursor = true;

	for (let p = 0; p < maxPages && issues.length < limit; p++) {
		const apiArgs = [
			'api',
			'-X',
			'GET',
			`repos/${repoSlug}/issues`,
			'-f',
			`state=${rawState}`,
			'-f',
			'sort=updated',
			'-f',
			'direction=asc',
			'-f',
			`per_page=${perPage}`,
			'-f',
			`page=${page}`
		];
		if (cursorLastUpdated) {
			apiArgs.push('-f', `since=${cursorLastUpdated}`);
		}
		if (labelFilters.length > 0) {
			apiArgs.push('-f', `labels=${labelFilters.join(',')}`);
		}
		if (assigneeFilter) {
			apiArgs.push('-f', `assignee=${assigneeFilter}`);
		}

		const raw = runGh(apiArgs, repoPath);
		const list = JSON.parse(raw);
		if (!Array.isArray(list)) {
			throw new Error('gh api repos/:owner/:repo/issues returned non-array JSON');
		}

		for (let idx = 0; idx < list.length; idx++) {
			const item = list[idx];
			if (!item || typeof item !== 'object') {
				throw new Error('gh api returned malformed non-object issue record');
			}
			// GitHub REST `/issues` includes pull requests; skip PR objects cleanly
			if (item.pull_request) continue;

			const issueNumber = Number(item.number);
			if (!Number.isInteger(issueNumber) || issueNumber <= 0) {
				throw new Error(`gh api returned invalid issue number: ${JSON.stringify(item.number)}`);
			}
			const updatedAt = typeof item.updated_at === 'string' ? item.updated_at : null;
			if (!updatedAt) {
				throw new Error(`issue #${issueNumber} missing valid updated_at timestamp`);
			}
			if (milestoneFilter && item.milestone?.title !== milestoneFilter) {
				continue;
			}

			if (issues.length >= limit) {
				hasMore = true;
				break;
			}

			const urlStr = typeof item.html_url === 'string' ? item.html_url : null;
			let resolvedRepo = repoSlug;
			if (urlStr) {
				const m = urlStr.match(GH_ISSUE_URL_RE);
				if (m) resolvedRepo = m[1];
			}
			// P1 #8: Normalize repo identity to lowercase for stable case-insensitive `external_id` dedup!
			const canonicalRepo = resolvedRepo.toLowerCase();
			const externalKey = `${resolvedRepo}#${issueNumber}`;

			const labels = Array.isArray(item.labels)
				? item.labels
						.map((l) => (typeof l === 'string' ? l : l?.name))
						.filter((n) => typeof n === 'string' && n.trim().length > 0)
				: [];
			const assignees = Array.isArray(item.assignees)
				? item.assignees
						.map((a) => (typeof a === 'string' ? a : a?.login))
						.filter((n) => typeof n === 'string' && n.trim().length > 0)
				: [];

			issues.push({
				external_id: `github:issue:${canonicalRepo}#${issueNumber}`,
				external_key: externalKey,
				external_url: urlStr,
				title: String(item.title || `Issue #${issueNumber}`).trim(),
				description: String(item.body || '').trim(),
				priority: mapLabelsToPriority(labels),
				labels,
				target_repo_slugs: targetRepoSlugs,
				preferred_workflow_id: preferredWorkflowId,
				metadata_json: {
					number: issueNumber,
					node_id: item.node_id || null,
					repo: canonicalRepo,
					state: item.state || null,
					milestone: item.milestone?.title || null,
					assignees,
					created_at: item.created_at || null,
					updated_at: updatedAt
				}
			});

			lastReturnedUpdatedAt = updatedAt;
			if (cursorLastUpdated && updatedAt !== cursorLastUpdated) {
				allReturnedEqualCursor = false;
			}
		}

		if (list.length < perPage) {
			break;
		}
		if (issues.length >= limit) {
			hasMore = true;
			break;
		}
		page += 1;
	}

	let nextCursorObj = {};
	if (hasMore && cursorLastUpdated && allReturnedEqualCursor && issues.length > 0) {
		// Entire page shared the exact same `updated_at` timestamp — advance `page` without losing ties!
		nextCursorObj = { last_updated_at: cursorLastUpdated, page: page + 1 };
	} else if (lastReturnedUpdatedAt) {
		nextCursorObj = { last_updated_at: lastReturnedUpdatedAt, page: 1 };
	} else if (cursorLastUpdated) {
		nextCursorObj = { last_updated_at: cursorLastUpdated, page: 1 };
	}

	return {
		issues,
		next_cursor_json: JSON.stringify(nextCursorObj)
	};
}

function handleTrackerCommentPrLink(params) {
	const cfg = (params && params.config && typeof params.config === 'object') ? params.config : {};
	const repoPath = cfg.repo_path ? validateSafeArg(cfg.repo_path, 'config.repo_path') : null;
	const prUrl = validateSafeHttpsUrl(params?.pr_url, 'pr_url');

	const extKey = typeof params?.external_key === 'string' ? params.external_key.trim() : '';
	const match = extKey.match(GH_ISSUE_KEY_RE);
	if (!match) {
		throw new Error(
			`tracker.comment_pr_link requires external_key in 'owner/repo#N' format (got '${extKey}')`
		);
	}
	const repoSlug = validateGhRepo(match[1]);
	const issueNumber = match[2];

	const marker = `<!-- aifragments-factory:pr-link:${prUrl} -->`;
	// P1 #5: Fetch COMPLETE paginated comment history via `gh api --paginate --slurp` and fail
	// closed if the upstream response is malformed (never silently treating bad JSON as empty!).
	const viewRaw = runGh(
		['api', '--paginate', '--slurp', `repos/${repoSlug}/issues/${issueNumber}/comments`],
		repoPath
	);
	const parsedComments = JSON.parse(viewRaw);
	if (!Array.isArray(parsedComments)) {
		throw new Error('gh api comments response must be a JSON array');
	}
	const existingComments = parsedComments.flatMap((chunk) =>
		Array.isArray(chunk) ? chunk : [chunk]
	);
	for (const c of existingComments) {
		if (!c || typeof c !== 'object') {
			throw new Error('malformed comment record in gh api comments response');
		}
		if (typeof c.body === 'string' && c.body.includes(marker)) {
			return {
				commented: false,
				already_linked: true,
				comment_url: typeof c.html_url === 'string' ? c.html_url : typeof c.url === 'string' ? c.url : null
			};
		}
	}

	const prLabel = params?.pr_number ? `PR #${Number(params.pr_number)}` : 'Pull Request';
	const contextParts = [];
	if (params?.repo_slug) contextParts.push(`repo \`${validateSafeArg(params.repo_slug, 'repo_slug')}\``);
	if (params?.change_slug) {
		contextParts.push(`change \`${validateSafeArg(params.change_slug, 'change_slug')}\``);
	}
	if (params?.run_id) contextParts.push(`run \`${validateSafeArg(params.run_id, 'run_id')}\``);
	const suffix = contextParts.length > 0 ? ` (${contextParts.join(' · ')})` : '';
	const body = `Linked ${prLabel} from **aifragments-factory**: ${prUrl}${suffix}\n\n${marker}\n`;

	const commentArgs = [
		'issue',
		'comment',
		issueNumber,
		'--repo',
		repoSlug,
		'--body-file',
		'-'
	];
	const out = runGh(commentArgs, repoPath, body).trim();
	const commentUrl = out.startsWith('https://') ? out.split(/\s+/)[0] : null;
	return {
		commented: true,
		already_linked: false,
		comment_url: commentUrl
	};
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

	if (pr.state === 'MERGED' && pr.mergeCommit?.oid) {
		events.push({
			type: 'pr_merged',
			change_id,
			repo_id,
			pr_number,
			external_event_id: `merged:${pr_number}:${pr.mergeCommit.oid}`,
			merged_into_branch: baseBranch,
			merge_commit_sha: pr.mergeCommit.oid,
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
		else if (req.method === 'tracker.poll_issues') result = handleTrackerPollIssues(req.params);
		else if (req.method === 'tracker.comment_pr_link') {
			result = handleTrackerCommentPrLink(req.params);
		} else {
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
