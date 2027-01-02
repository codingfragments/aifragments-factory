#!/usr/bin/env node
/**
 * Out-of-process JSON-RPC 2.0 stdio GitHub PR sensor & operations plugin (RFC-004 §6.1).
 *
 * Lives strictly OUTSIDE `crates/factory-*` so the core factory remains 100% vendor-neutral.
 * Speaks single-request JSON-RPC 2.0 over stdin/stdout using the local authenticated `gh` CLI.
 */

import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, statSync } from 'node:fs';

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
const ISO_8601_PARTS_RE =
	/^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d+))?(Z|([+-])(\d{2}):(\d{2}))$/;
const MAX_URL_BYTES = 400;
const FIXED_UPSTREAM_PER_PAGE = 100;
const MAX_PAGES_PER_POLL = 10;
const FACTORY_BOT_REPLY_MARKER = '<!-- factory:bot-reply -->';
const FACTORY_PR_LINK_MARKER_PREFIX = '<!-- aifragments-factory:pr-link:';

function isFactoryBotComment(body) {
	if (typeof body !== 'string') return false;
	return body.includes(FACTORY_BOT_REPLY_MARKER) || body.includes(FACTORY_PR_LINK_MARKER_PREFIX);
}

function sanitizeOptionalCommentUrl(raw) {
	if (typeof raw !== 'string') return null;
	const trimmed = raw.trim();
	if (!trimmed.startsWith('https://') || Buffer.byteLength(trimmed, 'utf8') > 600) {
		return null;
	}
	if (/[\x00-\x1f\x7f\s]/.test(trimmed)) return null;
	try {
		const u = new URL(trimmed);
		if (u.protocol !== 'https:' || u.username || u.password || !u.hostname) return null;
		return trimmed;
	} catch {
		return null;
	}
}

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
	if (!GH_REPO_RE.test(trimmed) || trimmed.includes('..') || trimmed.split('/').includes('.')) {
		throw new Error(`invalid GitHub repository slug '${trimmed}' (expected owner/repo)`);
	}
	return trimmed;
}

function validateSafeHttpsUrl(rawUrl, field) {
	if (
		typeof rawUrl !== 'string' ||
		!rawUrl.startsWith('https://') ||
		Buffer.byteLength(rawUrl, 'utf8') > MAX_URL_BYTES ||
		/[\x00-\x1f\x7f\s]/.test(rawUrl) ||
		rawUrl.includes('?') ||
		rawUrl.includes('#')
	) {
		throw new Error(
			`${field} must be a valid credential-free https:// URL (<= ${MAX_URL_BYTES} bytes, no query/fragment)`
		);
	}
	const rest = rawUrl.slice('https://'.length);
	const slashIdx = rest.indexOf('/');
	const authority = slashIdx === -1 ? rest : rest.slice(0, slashIdx);
	// Reject any userinfo (`@` including empty `https://@host`), empty host, or explicit port 0!
	if (!authority || authority.includes('@')) {
		throw new Error(`${field} must not contain userinfo or empty authority`);
	}
	const colonIdx = authority.lastIndexOf(':');
	let host = authority;
	if (colonIdx !== -1 && !authority.endsWith(']')) {
		host = authority.slice(0, colonIdx);
		const portStr = authority.slice(colonIdx + 1);
		const portNum = Number(portStr);
		if (!/^\d+$/.test(portStr) || !Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
			throw new Error(`${field} has invalid port '${portStr}'`);
		}
	}
	// GitHub PR URLs use DNS hostnames: enforce strict ASCII DNS labels (1..=63 chars, no
	// underscores, no trailing dot or `..`, no leading/trailing hyphen, no raw IPv6 literals).
	if (
		!host ||
		host.startsWith('.') ||
		host.endsWith('.') ||
		host.includes('..') ||
		!host.split('.').every((lbl) => /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/.test(lbl))
	) {
		throw new Error(`${field} has invalid hostname '${host}'`);
	}
	let parsed;
	try {
		parsed = new URL(rawUrl);
	} catch {
		throw new Error(`${field} is not a valid URL`);
	}
	if (parsed.protocol !== 'https:' || parsed.username || parsed.password || !parsed.hostname) {
		throw new Error(`${field} must be a credential-free https:// URL without query or fragment`);
	}
	return rawUrl;
}

/**
 * Strictly validate calendar components (rejecting e.g. `2026-02-30`) and normalize to canonical
 * UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SS.sssZ`) so lexicographic watermark comparisons are always
 * chronologically exact across timezone offsets and fractional seconds (Pass 3 P1 #2).
 */
function validateAndNormalizeIsoTimestamp(raw, field) {
	if (typeof raw !== 'string') {
		throw new Error(`${field} must be a valid ISO-8601 timestamp (got ${JSON.stringify(raw)})`);
	}
	const m = raw.match(ISO_8601_PARTS_RE);
	if (!m) {
		throw new Error(`${field} must be a valid ISO-8601 timestamp (got ${JSON.stringify(raw)})`);
	}
	const year = Number(m[1]);
	const month = Number(m[2]);
	const day = Number(m[3]);
	const hour = Number(m[4]);
	const minute = Number(m[5]);
	const second = Number(m[6]);
	const fracStr = m[7] || '0';
	const ms = Number(fracStr.slice(0, 3).padEnd(3, '0'));
	if (month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || minute > 59 || second > 59) {
		throw new Error(`${field} contains out-of-range calendar/time component: ${raw}`);
	}
	// Verify exact calendar validity (catches Feb 29 on non-leap years, Feb 30, Apr 31, etc.)
	const check = new Date(Date.UTC(year, month - 1, day, hour, minute, second, ms));
	if (
		check.getUTCFullYear() !== year ||
		check.getUTCMonth() !== month - 1 ||
		check.getUTCDate() !== day ||
		check.getUTCHours() !== hour ||
		check.getUTCMinutes() !== minute ||
		check.getUTCSeconds() !== second
	) {
		throw new Error(`${field} is not a valid calendar date: ${raw}`);
	}
	let offsetMs = 0;
	if (m[8] !== 'Z') {
		const sign = m[9] === '+' ? 1 : -1;
		const tzH = Number(m[10]);
		const tzM = Number(m[11]);
		if (tzH > 23 || tzM > 59) {
			throw new Error(`${field} has invalid timezone offset: ${raw}`);
		}
		offsetMs = sign * (tzH * 60 + tzM) * 60 * 1000;
	}
	const utcMs = check.getTime() - offsetMs;
	return new Date(utcMs).toISOString();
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

	const rawLimit =
		params?.limit !== undefined && params?.limit !== null
			? params.limit
			: cfg.limit !== undefined && cfg.limit !== null
				? cfg.limit
				: 50;
	if (typeof rawLimit !== 'number' || !Number.isInteger(rawLimit) || rawLimit < 1 || rawLimit > 200) {
		throw new Error(`limit must be an integer between 1 and 200 (got ${JSON.stringify(rawLimit)})`);
	}
	const limit = rawLimit;

	// Mutation-proof, limit-independent timestamp-bucket cursor (ZERO positional offsets!):
	// `{ since?: UTC-ISO, seen_at_since: number[] }`
	// - Always polls upstream from `page = 1` with `sort=updated&direction=asc&per_page=100` + `since`.
	// - Deduplicates only exact `(updated_at === since && seen_at_since.includes(number))` records,
	//   so ANY upstream closure, deletion, insertion, or equal-timestamp reorder (mid-page OR across
	//   page boundaries!) can NEVER silently skip an eligible issue!
	// - Automatically budgets `Math.floor(seen_at_since.length / 100) + MAX_PAGES_PER_POLL` pages so
	//   even 10+ full pages of same-second filtered records advance cleanly without stalling!
	let curSince = null;
	let curSeen = new Set();
	if (typeof params?.cursor_json === 'string' && params.cursor_json.trim().length > 0) {
		const parsedCursor = JSON.parse(params.cursor_json);
		if (parsedCursor && typeof parsedCursor === 'object') {
			const rawSince = parsedCursor.since ?? parsedCursor.last_updated_at ?? null;
			if (rawSince !== null) {
				curSince = validateAndNormalizeIsoTimestamp(rawSince, 'cursor.since');
			}
			if (Array.isArray(parsedCursor.seen_at_since)) {
				for (const num of parsedCursor.seen_at_since) {
					if (typeof num === 'number' && Number.isSafeInteger(num) && num > 0) {
						curSeen.add(num);
					}
				}
			}
		}
	}

	const subtractOneSecondIso = (iso) => new Date(Date.parse(iso) - 1000).toISOString();
	const bucketPages = Math.ceil(curSeen.size / FIXED_UPSTREAM_PER_PAGE);
	const maxRequestsThisPoll = 3 * bucketPages + MAX_PAGES_PER_POLL + 8;
	let page = 1;
	let pageSince = curSince ? subtractOneSecondIso(curSince) : null;
	let hitLimit = false;
	let traversedMultiPageBucket = false;
	let prevStableBucketTs = null;
	let prevStableBucketSig = null;
	let curPassBucketTs = curSince;
	let curPassSeenNums = new Set();
	let curPassBucketIds = [];
	let curPassHadDupOrUnseen = false;

	const resetPassTracking = (bucketTs) => {
		curPassBucketTs = bucketTs;
		curPassSeenNums = new Set();
		curPassBucketIds = [];
		curPassHadDupOrUnseen = false;
	};

	const advanceWatermark = (updatedAt, issueNumber) => {
		if (!curSince || updatedAt > curSince) {
			curSince = updatedAt;
			curSeen = new Set([issueNumber]);
			// Pass 12 P1: Immediately clear multi-page bucket reconciliation state once `curSince`
			// advances to a strictly newer timestamp so subsequent distinct timestamps on the SAME
			// page never spuriously re-trigger reconciliation!
			traversedMultiPageBucket = false;
			prevStableBucketTs = null;
			prevStableBucketSig = null;
		} else if (updatedAt === curSince) {
			curSeen.add(issueNumber);
		}
	};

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

	const issues = [];
	// Pass 5..Pass 12 P1:
	// - Send a conservative 1-second overlap (`since = curSince - 1s`) so equal-timestamp items are
	//   ALWAYS returned even under strict `updated_at > since` GitHub REST semantics.
	// - Rebase pagination back to `page = 1` whenever `curSince` advances during a page.
	// - When pagination steps to `page > 1` within a single timestamp bucket `T`, NEVER advance past
	//   `T` until TWO consecutive duplicate-free, unseen-free complete scans of bucket `T` from
	//   `page = 1` produce the EXACT same ordered membership signature (`passBucketIds === prevStableSig`)!
	//   Static buckets confirm in 2 passes (initial + 1 verification pass); ANY mid-poll closure,
	//   edit, insertion, or reorder invalidates the signature and re-scans until stable (or retains
	//   `T` if the bounded request budget expires, never skipping an issue!).

	for (let reqNo = 0; reqNo < maxRequestsThisPoll; reqNo++) {
		const sinceBeforePage = curSince;
		let needBucketReconcile = false;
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
			`per_page=${FIXED_UPSTREAM_PER_PAGE}`,
			'-f',
			`page=${page}`
		];
		if (pageSince) {
			apiArgs.push('-f', `since=${pageSince}`);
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

		// Preflight the entire page for ANY duplicate issue ID across ALL timestamps within the
		// current pass BEFORE any record on this page can advance the watermark!
		if (curPassBucketTs !== null) {
			const pageNums = new Set();
			for (const item of list) {
				if (
					item &&
					typeof item === 'object' &&
					!Array.isArray(item) &&
					typeof item.number === 'number' &&
					Number.isSafeInteger(item.number) &&
					item.number > 0
				) {
					if (curPassSeenNums.has(item.number) || pageNums.has(item.number)) {
						curPassHadDupOrUnseen = true;
						break;
					}
					pageNums.add(item.number);
				}
			}
			for (const n of pageNums) {
				curPassSeenNums.add(n);
			}
		}

		for (let idx = 0; idx < list.length; idx++) {
			const item = list[idx];
			if (!item || typeof item !== 'object' || Array.isArray(item)) {
				throw new Error('gh api returned malformed non-object issue record');
			}
			// Validate strict JSON number & calendar-valid UTC ISO-8601 timestamp BEFORE advancing watermark!
			if (
				typeof item.number !== 'number' ||
				!Number.isSafeInteger(item.number) ||
				item.number <= 0
			) {
				throw new Error(
					`gh api returned invalid issue number: ${JSON.stringify(item.number)}`
				);
			}
			const updatedAt = validateAndNormalizeIsoTimestamp(
				item.updated_at,
				`issue #${item.number}.updated_at`
			);

			if (curPassBucketTs !== null && updatedAt === curPassBucketTs) {
				curPassBucketIds.push(item.number);
			}

			// Skip records strictly older than `curSince` OR already consumed in the `curSince` bucket
			if (curSince && (updatedAt < curSince || (updatedAt === curSince && curSeen.has(item.number)))) {
				continue;
			}

			// Pass 10 P1: Before advancing past a multi-page timestamp bucket `curSince`, require
			// TWO consecutive duplicate-free, unseen-free complete scans of `curSince` with identical
			// membership (`curSig === prevStableBucketSig`)!
			if (traversedMultiPageBucket && curSince && updatedAt > curSince) {
				const curSig = curPassBucketIds.join(',');
				const passClean =
					!curPassHadDupOrUnseen &&
					curPassBucketTs === curSince &&
					prevStableBucketTs === curSince &&
					prevStableBucketSig === curSig;
				if (!passClean) {
					if (!curPassHadDupOrUnseen && curPassBucketTs === curSince) {
						prevStableBucketTs = curSince;
						prevStableBucketSig = curSig;
					} else {
						prevStableBucketTs = null;
						prevStableBucketSig = null;
					}
					needBucketReconcile = true;
					break;
				}
			}

			if (curSince && updatedAt === curSince) {
				curPassHadDupOrUnseen = true;
				prevStableBucketTs = null;
				prevStableBucketSig = null;
			}

			// GitHub REST `/issues` includes PR objects; track watermark and skip PR items
			if (item.pull_request) {
				advanceWatermark(updatedAt, item.number);
				continue;
			}
			if (milestoneFilter && item.milestone?.title !== milestoneFilter) {
				advanceWatermark(updatedAt, item.number);
				continue;
			}

			if (issues.length >= limit) {
				hitLimit = true;
				break;
			}

			advanceWatermark(updatedAt, item.number);

			const issueNumber = item.number;
			const urlStr = typeof item.html_url === 'string' ? item.html_url : null;
			let resolvedRepo = repoSlug;
			if (urlStr) {
				const m = urlStr.match(GH_ISSUE_URL_RE);
				if (m) resolvedRepo = m[1];
			}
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
		}

		if (hitLimit) {
			break;
		}
		if (needBucketReconcile) {
			// Pass 11 P1: Keep `traversedMultiPageBucket = true` active across reconciliation
			// restarts for the same timestamp so a bucket shrinking from 100 -> 99 members STILL
			// requires two consecutive identical clean scans before advancing!
			resetPassTracking(curSince);
			page = 1;
			pageSince = subtractOneSecondIso(curSince);
			continue;
		}
		if (list.length < FIXED_UPSTREAM_PER_PAGE) {
			break;
		}
		if (curSince && curSince !== sinceBeforePage) {
			// Watermark advanced -> rebase to page 1 with 1s conservative overlap (mutation-proof mid-poll!)
			prevStableBucketTs = null;
			prevStableBucketSig = null;
			resetPassTracking(curSince);
			traversedMultiPageBucket = false;
			page = 1;
			pageSince = subtractOneSecondIso(curSince);
		} else {
			if (curPassBucketTs !== curSince) {
				curPassBucketTs = curSince;
			}
			traversedMultiPageBucket = true;
			page += 1;
		}
	}

	const nextCursorObj = curSince
		? { since: curSince, seen_at_since: Array.from(curSeen).sort((a, b) => a - b) }
		: {};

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
	// P1 #5: Strict fail-closed `--slurp` validation — every outer element MUST be a page array,
	// and every comment record MUST have a string `body` before concluding the marker is absent!
	const viewRaw = runGh(
		['api', '--paginate', '--slurp', `repos/${repoSlug}/issues/${issueNumber}/comments`],
		repoPath
	);
	const parsedPages = JSON.parse(viewRaw);
	if (!Array.isArray(parsedPages)) {
		throw new Error('gh api --slurp comments response must be a JSON array of pages');
	}
	for (const pageChunk of parsedPages) {
		if (!Array.isArray(pageChunk)) {
			throw new Error('gh api --slurp comments page entry must be a JSON array');
		}
		for (const c of pageChunk) {
			if (!c || typeof c !== 'object' || Array.isArray(c) || typeof c.body !== 'string') {
				throw new Error('malformed comment record in gh api comments response');
			}
			if (c.body.includes(marker)) {
				return {
					commented: false,
					already_linked: true,
					comment_url:
						typeof c.html_url === 'string'
							? c.html_url
							: typeof c.url === 'string'
								? c.url
								: null
				};
			}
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

// Resolve both gh calls from the same metadata; never infer a repo from the
// plugin's own working directory when a managed worktree has been pruned.
function pollRepository({ pr_url, git_url, pr_number, config }) {
	if (typeof pr_url === 'string') {
		const match = /^https:\/\/([^/]+)\/([^/]+\/[^/]+)\/pull\/(\d+)\/?$/.exec(pr_url);
		if (match) {
			validateSafeHttpsUrl(pr_url, 'pr_url');
			if (match[3] !== String(pr_number)) throw new Error('pr_url does not match pr_number');
			return { host: match[1].toLowerCase(), slug: validateGhRepo(match[2]) };
		}
	}
	if (typeof git_url === 'string') {
		// SSH clone ports are not API ports. Use only the DNS host for SSH remotes.
		const match = /^(?:https?:\/\/|git:\/\/)([^/@]+)\/([^/]+\/[^/]+)\/?$/.exec(git_url)
			?? /^ssh:\/\/(?:git@)?([^/:@]+)(?::\d+)?\/([^/]+\/[^/]+)\/?$/.exec(git_url)
			?? /^git@([^/:@]+):([^/]+\/[^/]+)\/?$/.exec(git_url);
		if (match) {
			validateSafeHttpsUrl(`https://${match[1]}/`, 'git_url');
			const slug = validateGhRepo(match[2].replace(/\.git$/, ''));
			return { host: match[1].toLowerCase(), slug };
		}
	}
	const repo = config?.repo || config?.repo_slug;
	return repo ? { slug: validateGhRepo(repo) } : null;
}

function fetchInlineReviewComments(prNumber, cwd, repo) {
	try {
		const slug = repo?.slug ?? ':owner/:repo';
		const hostArgs = repo?.host ? ['--hostname', repo.host] : [];
		const raw = runGh(
			['api', `repos/${slug}/pulls/${prNumber}/comments`, '--paginate', ...hostArgs],
			cwd
		);
		const parsed = JSON.parse(raw);
		return Array.isArray(parsed) ? parsed : [];
	} catch {
		return [];
	}
}

function mergeableState(pr) {
	// A transient computation can coexist with a stale DIRTY status.
	if (pr.mergeable === 'UNKNOWN') return 'unknown';
	if (pr.mergeable === 'CONFLICTING' || pr.mergeStateStatus === 'DIRTY') return 'conflicting';
	if (pr.mergeStateStatus === 'BEHIND') return 'behind';
	return pr.mergeable === 'MERGEABLE' ? 'clean' : 'unknown';
}

function handlePoll(params) {
	const { change_id, repo_id, repo_path, fallback_repo_path, pr_number, config } = params;
	if (!Number.isSafeInteger(pr_number) || pr_number <= 0) throw new Error('invalid pr_number');
	const cwd = [repo_path, fallback_repo_path].find((path) =>
		typeof path === 'string' && existsSync(path) && statSync(path, { throwIfNoEntry: false })?.isDirectory()
	);
	const repo = pollRepository(params);
	if (!cwd && !repo) {
		throw new Error('pr.poll requires an existing repo_path or fallback_repo_path, or a repository from pr_url, git_url or config.repo');
	}
	const prefix = repo?.host && repo.host !== 'github.com' ? `${repo.host}/` : '';
	const repoArgs = repo ? ['-R', `${prefix}${repo.slug}`] : [];
	const ignoreAuthors = new Set((config && config.ignore_authors) || []);
	const fields = 'title,state,baseRefName,headRefOid,mergeCommit,mergedBy,reviewDecision,reviews,comments,statusCheckRollup,mergeable,mergeStateStatus';
	const view = (selection) =>
		JSON.parse(runGh(['pr', 'view', String(pr_number), ...repoArgs, '--json', selection], cwd));
	let pr;
	try {
		// Read the base SHA in the same snapshot, without another request per poll.
		pr = view(`${fields},baseRefOid`);
	} catch (err) {
		if (!String(err.stderr).includes('baseRefOid')) throw err;
		pr = view(fields);
	}
	const mergeability = mergeableState(pr);
	const nowMs = Date.now();
	const headSha = pr.headRefOid || '';
	const baseBranch = pr.baseRefName || '';
	const prTitle = typeof pr.title === 'string' && pr.title.trim() ? pr.title.trim() : null;
	const events = [];

	if (pr.state === 'OPEN' && mergeability === 'conflicting') {
		const suffix = pr.baseRefOid ? `:${pr.baseRefOid}` : '';
		events.push({
			type: 'pr_merge_conflict',
			change_id,
			repo_id,
			pr_number,
			external_event_id: `conflict:${pr_number}:${headSha}:${baseBranch}${suffix}`,
			head_sha: headSha,
			base_branch: baseBranch,
			ts_ms: nowMs
		});
	} else if (pr.state === 'MERGED' && pr.mergeCommit?.oid) {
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
		if (isFactoryBotComment(rev.body)) continue;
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
				comment_url: sanitizeOptionalCommentUrl(rev.url),
				ts_ms: Date.parse(rev.submittedAt || '') || nowMs
			});
		}
	}

	// Conversation comments (skip Factory bot auto-replies to prevent self-trigger loops!)
	for (const c of pr.comments || []) {
		const author = c.author?.login || '';
		if (!author || ignoreAuthors.has(author)) continue;
		if (isFactoryBotComment(c.body)) continue;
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
			comment_url: sanitizeOptionalCommentUrl(c.url),
			ts_ms: Date.parse(c.createdAt || '') || nowMs
		});
	}

	// Inline PR review comments (preserving exact `path`, `line`, and `comment_url`!)
	for (const ic of fetchInlineReviewComments(pr_number, cwd, repo)) {
		const author = ic.user?.login || '';
		if (!author || ignoreAuthors.has(author)) continue;
		if (isFactoryBotComment(ic.body)) continue;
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
			comment_url: sanitizeOptionalCommentUrl(ic.html_url),
			ts_ms: Date.parse(ic.created_at || '') || nowMs
		});
	}

	// Strict check-outcome evaluation (missing/non-array rollup, malformed check entries, or
	// CANCELLED/unrecognized conclusions are NEVER treated as green or pending — P1 fail-closed!).
	const hasRollupArray = Array.isArray(pr.statusCheckRollup);
	const checks = hasRollupArray ? pr.statusCheckRollup : [];
	const failedChecks = [];
	let passedChecksCount = 0;
	let pendingChecksCount = 0;
	let pendingChecks = false;
	let unverifiableChecks = !hasRollupArray;
	let allChecksAcceptable = hasRollupArray;

	for (const ck of checks) {
		if (!ck || typeof ck !== 'object') {
			allChecksAcceptable = false;
			unverifiableChecks = true;
			continue;
		}
		const isNullOrString = (v) => v === undefined || v === null || typeof v === 'string';
		if (
			!isNullOrString(ck.status) ||
			!isNullOrString(ck.conclusion) ||
			!isNullOrString(ck.state)
		) {
			allChecksAcceptable = false;
			unverifiableChecks = true;
			continue;
		}
		const name = ck.name || ck.context || 'check';
		const status = (ck.status || '').trim().toUpperCase();
		const rawConclusion = (ck.conclusion || '').trim().toUpperCase();
		const rawState = (ck.state || '').trim().toUpperCase();
		if (rawConclusion && rawState && rawConclusion !== rawState) {
			// Conflicting outcome fields within one check record (e.g. conclusion=PENDING, state=FAILURE):
			// fail closed as unverifiable instead of masking as pending!
			unverifiableChecks = true;
			allChecksAcceptable = false;
			continue;
		}
		const conclusion = rawConclusion || rawState;
		// Complete fail-closed `(status, conclusion)` classification:
		// - CheckRun with pending status (`IN_PROGRESS`/`QUEUED`/etc.): valid ONLY with empty or pending conclusion.
		// - CheckRun with non-empty non-pending status: MUST be `COMPLETED` with a known non-pending conclusion.
		// - StatusContext (empty `status`, uses `state`): classified strictly by `conclusion`.
		if (PENDING_STATES.has(status)) {
			if (conclusion && !PENDING_STATES.has(conclusion)) {
				unverifiableChecks = true;
				allChecksAcceptable = false;
			} else {
				pendingChecks = true;
				pendingChecksCount += 1;
				allChecksAcceptable = false;
			}
		} else if (status) {
			if (status !== 'COMPLETED' || PENDING_STATES.has(conclusion)) {
				unverifiableChecks = true;
				allChecksAcceptable = false;
			} else if (FAILED_CONCLUSIONS.has(conclusion)) {
				failedChecks.push(name);
				allChecksAcceptable = false;
			} else if (ACCEPTABLE_CONCLUSIONS.has(conclusion)) {
				passedChecksCount += 1;
			} else {
				unverifiableChecks = true;
				allChecksAcceptable = false;
			}
		} else if (PENDING_STATES.has(conclusion)) {
			pendingChecks = true;
			pendingChecksCount += 1;
			allChecksAcceptable = false;
		} else if (FAILED_CONCLUSIONS.has(conclusion)) {
			failedChecks.push(name);
			allChecksAcceptable = false;
		} else if (ACCEPTABLE_CONCLUSIONS.has(conclusion)) {
			passedChecksCount += 1;
		} else {
			unverifiableChecks = true;
			allChecksAcceptable = false;
		}
	}

	const checksSummary =
		hasRollupArray && !unverifiableChecks
			? {
					passed: passedChecksCount,
					failed: failedChecks.length,
					pending: pendingChecksCount,
					total: checks.length
				}
			: null;

	const hasReviewDecision = Object.prototype.hasOwnProperty.call(pr, 'reviewDecision');
	const reviewStatus = !hasReviewDecision
		? 'unknown'
		: pr.reviewDecision === 'APPROVED'
			? 'approved'
			: pr.reviewDecision === 'CHANGES_REQUESTED'
				? 'changes_requested'
				: pr.reviewDecision === 'REVIEW_REQUIRED'
					? 'review_required'
					: pr.reviewDecision === '' || pr.reviewDecision === null
						? 'none'
						: 'unknown';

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
	// For OPEN PRs, require explicit `APPROVED` review + green checks.
	// For ALREADY-MERGED PRs, accept `APPROVED` OR empty/null `reviewDecision` (standard on
	// solo/personal repos where GitHub has no required-review rule and prohibits self-approval),
	// while still strictly rejecting `CHANGES_REQUESTED`, `REVIEW_REQUIRED`, and non-green checks!
	const checksGreen =
		failedChecks.length === 0 && !pendingChecks && allChecksAcceptable;
	const reviewSatisfiedForOpen = pr.reviewDecision === 'APPROVED';
	const reviewSatisfiedForMerged =
		Object.prototype.hasOwnProperty.call(pr, 'reviewDecision') &&
		(pr.reviewDecision === 'APPROVED' ||
			pr.reviewDecision === '' ||
			pr.reviewDecision === null);
	const checksGreenAndApproved =
		checksGreen &&
		(pr.state === 'MERGED'
			? reviewSatisfiedForMerged
			: reviewSatisfiedForOpen && mergeability !== 'conflicting');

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
		mergeable_state: mergeability,
		approved_and_green_for_head_and_base: checksGreenAndApproved,
		pr_title: prTitle,
		checks_summary: checksSummary,
		checks_green: checksGreen,
		review_status: reviewStatus
	};
}

function handleRetargetBase(params) {
	const { repo_path, pr_number, new_base_branch } = params;
	runGh(['pr', 'edit', String(pr_number), '--base', new_base_branch], repo_path);
	return { ok: true };
}

function handleComment(params) {
	const { repo_path, pr_number, body } = params || {};
	if (!Number.isInteger(pr_number) || pr_number <= 0) {
		throw new Error('pr.comment requires a positive integer pr_number');
	}
	if (typeof body !== 'string' || !body.trim()) {
		throw new Error('pr.comment requires a non-empty body');
	}
	const trimmed = body.trim();
	const stampedBody = trimmed.includes(FACTORY_BOT_REPLY_MARKER)
		? `${trimmed}\n`
		: `${trimmed}\n\n${FACTORY_BOT_REPLY_MARKER}\n`;
	const out = runGh(
		['pr', 'comment', String(pr_number), '--body-file', '-'],
		repo_path,
		stampedBody
	).trim();
	const commentUrl = sanitizeOptionalCommentUrl(out.split(/\s+/)[0]);
	return {
		commented: true,
		comment_url: commentUrl
	};
}

function handleMerge(params) {
	const { repo_path, pr_number, merge_mode, expected_head_sha, commit_title, commit_message } = params;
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
	const mergeArgs = [
		'pr',
		'merge',
		String(pr_number),
		modeFlag,
		'--delete-branch',
		'--match-head-commit',
		expected_head_sha
	];
	if (typeof commit_title === 'string' && commit_title.trim()) {
		const cleanTitle = commit_title.trim().replace(/[\x00-\x1f\x7f]/g, ' ');
		mergeArgs.push('--subject', cleanTitle);
	}
	if (typeof commit_message === 'string' && commit_message.trim()) {
		const cleanBody = commit_message.trim().replace(/\x00/g, '');
		mergeArgs.push('--body', cleanBody);
	}
	runGh(mergeArgs, repo_path);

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

function mapGithubRepoCandidate(raw) {
	if (!raw || typeof raw !== 'object') return null;
	const fullName = typeof raw.full_name === 'string' ? raw.full_name.trim() : '';
	const slug = typeof raw.name === 'string' ? raw.name.trim() : '';
	if (!fullName || !slug) return null;
	const defaultBranch =
		typeof raw.default_branch === 'string' && raw.default_branch.trim()
			? raw.default_branch.trim()
			: 'main';
	const cloneUrl = typeof raw.clone_url === 'string' && raw.clone_url.trim() ? raw.clone_url.trim() : null;
	const sshUrl = typeof raw.ssh_url === 'string' && raw.ssh_url.trim() ? raw.ssh_url.trim() : null;
	if (!cloneUrl && !sshUrl) return null;
	return {
		full_name: fullName,
		slug,
		default_branch: defaultBranch,
		clone_url: cloneUrl,
		ssh_url: sshUrl,
		private: Boolean(raw.private),
		description: typeof raw.description === 'string' && raw.description.trim() ? raw.description.trim() : null
	};
}

function handleListRepos(params) {
	const rawLimit = Number(params?.limit);
	const limit = Number.isFinite(rawLimit) ? Math.max(1, Math.min(50, Math.floor(rawLimit))) : 25;
	const query =
		typeof params?.query === 'string'
			? params.query.replace(/[\x00-\x1f\x7f]/g, '').trim().slice(0, 128)
			: '';

	const seen = new Set();
	const results = [];
	const pushUnique = (rawRepo) => {
		const mapped = mapGithubRepoCandidate(rawRepo);
		if (!mapped) return;
		const key = mapped.full_name.toLowerCase();
		if (seen.has(key)) return;
		seen.add(key);
		results.push(mapped);
	};

	const lowerQ = query.toLowerCase();
	let recentErr = null;
	// First page (up to 100 most recently pushed accessible repos); non-empty queries also
	// fall through to GitHub Search API independently if needed or if recent-list fails.
	try {
		const recentRaw = runGh([
			'api',
			'user/repos?sort=pushed&direction=desc&per_page=100&affiliation=owner,collaborator,organization_member'
		]);
		const recentList = JSON.parse(recentRaw || '[]');
		if (Array.isArray(recentList)) {
			for (const r of recentList) {
				if (!lowerQ) {
					pushUnique(r);
				} else {
					const haystack = `${r?.full_name || ''} ${r?.name || ''} ${r?.description || ''}`.toLowerCase();
					if (haystack.includes(lowerQ)) {
						pushUnique(r);
					}
				}
				if (results.length >= limit) break;
			}
		}
	} catch (err) {
		recentErr = err;
	}

	let searchErr = null;
	if (query && results.length < limit) {
		try {
			// Search across both repository name and description to stay consistent with recent filtering.
			const searchPath = `search/repositories?q=${encodeURIComponent(`${query} in:name,description`)}&per_page=${Math.min(
				25,
				limit
			)}`;
			const searchRaw = runGh(['api', searchPath]);
			const searchParsed = JSON.parse(searchRaw || '{}');
			if (Array.isArray(searchParsed?.items)) {
				for (const r of searchParsed.items) {
					pushUnique(r);
					if (results.length >= limit) break;
				}
			}
		} catch (err) {
			searchErr = err;
		}
	}

	if (results.length === 0 && recentErr && (!query || searchErr)) {
		throw recentErr;
	}

	return {
		repos: results.slice(0, limit),
		message: null
	};
}

function handleHealth() {
	const login = runGh(['api', 'user', '--jq', '.login']).trim();
	return {
		ok: Boolean(login),
		capabilities: [
			'pr.poll',
			'pr.retarget_base',
			'pr.merge',
			'pr.comment',
			'pr.list_repos',
			'tracker.poll_issues',
			'tracker.comment_pr_link'
		],
		identity: login || null,
		message: login
			? `Authenticated with GitHub as @${login}`
			: 'GitHub CLI reachable, but no authenticated user returned'
	};
}

function main() {
	const input = readFileSync(0, 'utf8').trim();
	if (!input) process.exit(1);
	const req = JSON.parse(input);
	try {
		let result;
		if (req.method === 'plugin.health') result = handleHealth();
		else if (req.method === 'pr.list_repos') result = handleListRepos(req.params);
		else if (req.method === 'pr.poll') result = handlePoll(req.params);
		else if (req.method === 'pr.retarget_base') result = handleRetargetBase(req.params);
		else if (req.method === 'pr.merge') result = handleMerge(req.params);
		else if (req.method === 'pr.comment') result = handleComment(req.params);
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
