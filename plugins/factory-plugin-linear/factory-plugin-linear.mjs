#!/usr/bin/env node
/**
 * Out-of-process JSON-RPC 2.0 stdio Linear external issue tracker plugin (RFC-006 Phase 5).
 *
 * Lives strictly OUTSIDE `crates/factory-*` so the core factory remains 100% vendor-neutral.
 * Authenticates strictly via the coordinator environment variable `LINEAR_API_KEY` (never via
 * CLI argv or `config` JSON) and speaks the vendor-neutral `TrackerPlugin` JSON-RPC 2.0 contract:
 * - `tracker.poll_issues`
 * - `tracker.comment_pr_link`
 */

import { readFileSync } from 'node:fs';

const DEFAULT_LINEAR_API_URL = 'https://api.linear.app/graphql';
const ISO_8601_PARTS_RE =
	/^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d+))?(Z|([+-])(\d{2}):(\d{2}))$/;
const LINEAR_ID_PREFIX = 'linear:issue:';
const SAFE_ISSUE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const MAX_URL_BYTES = 400;
const PAGE_SIZE = 100;
const MAX_PAGES_PER_POLL = 10;
const REQUEST_TIMEOUT_MS = 15_000;
const FORBIDDEN_SECRET_KEYS = new Set([
	'api_key',
	'apikey',
	'token',
	'access_token',
	'linear_api_key',
	'authorization',
	'secret'
]);

function validateSafeArg(value, field) {
	if (typeof value !== 'string') {
		throw new Error(`${field} must be a string`);
	}
	const trimmed = value.trim();
	if (!trimmed || trimmed.length > 200) {
		throw new Error(`${field} must be non-empty and <= 200 chars`);
	}
	if (/[\x00-\x1f\x7f]/.test(trimmed)) {
		throw new Error(`${field} must not contain control characters`);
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
	if (
		!host ||
		host.startsWith('.') ||
		host.endsWith('.') ||
		host.includes('..') ||
		!host
			.split('.')
			.every((lbl) => /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/.test(lbl))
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
	return new Date(check.getTime() - offsetMs).toISOString();
}

function rejectSecretsInConfig(obj, path = 'config') {
	if (!obj || typeof obj !== 'object') return;
	if (Array.isArray(obj)) {
		for (let i = 0; i < obj.length; i++) {
			rejectSecretsInConfig(obj[i], `${path}[${i}]`);
		}
		return;
	}
	for (const [k, v] of Object.entries(obj)) {
		if (FORBIDDEN_SECRET_KEYS.has(k.toLowerCase())) {
			throw new Error(
				`${path}.${k} is forbidden in config JSON; supply credentials exclusively via LINEAR_API_KEY env var`
			);
		}
		rejectSecretsInConfig(v, `${path}.${k}`);
	}
}

function resolveLinearApiUrl() {
	const raw = (process.env.LINEAR_API_URL || DEFAULT_LINEAR_API_URL).trim();
	let parsed;
	try {
		parsed = new URL(raw);
	} catch {
		throw new Error(`invalid LINEAR_API_URL '${raw}'`);
	}
	if (parsed.username || parsed.password || parsed.search || parsed.hash) {
		throw new Error('LINEAR_API_URL must not contain credentials, query strings, or fragments');
	}
	if (parsed.protocol === 'https:') {
		return raw;
	}
	const isLoopback =
		parsed.protocol === 'http:' &&
		(parsed.hostname === '127.0.0.1' || parsed.hostname === 'localhost' || parsed.hostname === '[::1]');
	if (!isLoopback) {
		throw new Error('LINEAR_API_URL must use https:// (or loopback http:// for local testing)');
	}
	return raw;
}

function requireLinearApiKey() {
	const key = (process.env.LINEAR_API_KEY || '').trim();
	if (!key || /[\x00-\x1f\x7f]/.test(key)) {
		throw new Error(
			'LINEAR_API_KEY environment variable is required by factory-plugin-linear (set it in the coordinator environment)'
		);
	}
	return key;
}

async function linearGraphql(query, variables) {
	const apiKey = requireLinearApiKey();
	const endpoint = resolveLinearApiUrl();
	const resp = await fetch(endpoint, {
		method: 'POST',
		headers: {
			'content-type': 'application/json',
			authorization: apiKey
		},
		body: JSON.stringify({ query, variables }),
		redirect: 'error',
		signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS)
	});
	if (!resp.ok) {
		throw new Error(`Linear GraphQL HTTP ${resp.status} ${resp.statusText}`);
	}
	const payload = await resp.json();
	if (!payload || typeof payload !== 'object') {
		throw new Error('Linear GraphQL returned non-object JSON');
	}
	if (Array.isArray(payload.errors) && payload.errors.length > 0) {
		const msgs = payload.errors
			.map((e) => (e && typeof e.message === 'string' ? e.message : 'unknown error'))
			.join('; ');
		throw new Error(`Linear GraphQL error: ${msgs}`);
	}
	if (!payload.data || typeof payload.data !== 'object') {
		throw new Error('Linear GraphQL response missing `data` object');
	}
	return payload.data;
}

function mapLinearPriority(priorityNum) {
	// Linear priority: 0 = No priority, 1 = Urgent, 2 = High, 3 = Medium, 4 = Low
	switch (priorityNum) {
		case 1:
			return 'urgent';
		case 2:
			return 'high';
		case 4:
			return 'low';
		default:
			return 'normal';
	}
}

function subtractOneSecondIso(iso) {
	return new Date(Date.parse(iso) - 1000).toISOString();
}

const POLL_ISSUES_QUERY = `
query FactoryPollIssues($first: Int!, $after: String, $filter: IssueFilter) {
  issues(first: $first, after: $after, orderBy: updatedAt, filter: $filter) {
    nodes {
      id
      identifier
      title
      description
      url
      priority
      createdAt
      updatedAt
      state { name type }
      team { id key name }
      assignee { id name email }
      labels { nodes { name } }
      project { id name }
    }
    pageInfo {
      hasNextPage
      endCursor
    }
  }
}
`;

const ISSUE_COMMENTS_QUERY = `
query FactoryIssueComments($id: String!, $first: Int!, $after: String) {
  issue(id: $id) {
    id
    identifier
    comments(first: $first, after: $after) {
      nodes {
        id
        body
        url
      }
      pageInfo {
        hasNextPage
        endCursor
      }
    }
  }
}
`;

const CREATE_COMMENT_MUTATION = `
mutation FactoryCommentCreate($input: CommentCreateInput!) {
  commentCreate(input: $input) {
    success
    comment {
      id
      url
    }
  }
}
`;

function buildLinearFilter(cfg, gteIso, lteIso) {
	const filter = {};
	if (gteIso || lteIso) {
		filter.updatedAt = {};
		if (gteIso) filter.updatedAt.gte = gteIso;
		if (lteIso) filter.updatedAt.lte = lteIso;
	}
	if (typeof cfg.team === 'string' && cfg.team.trim().length > 0) {
		const team = validateSafeArg(cfg.team, 'config.team');
		filter.team = { key: { eqIgnoreCase: team } };
	}
	if (typeof cfg.project === 'string' && cfg.project.trim().length > 0) {
		const project = validateSafeArg(cfg.project, 'config.project');
		filter.project = { name: { eqIgnoreCase: project } };
	}
	const states = [];
	if (Array.isArray(cfg.states)) {
		for (const st of cfg.states) states.push(validateSafeArg(st, 'config.states[]'));
	} else if (typeof cfg.state === 'string' && cfg.state.trim().length > 0) {
		states.push(validateSafeArg(cfg.state, 'config.state'));
	}
	if (states.length > 0) {
		filter.state = { name: { in: states } };
	}
	const labels = [];
	if (Array.isArray(cfg.labels)) {
		for (const lbl of cfg.labels) labels.push(validateSafeArg(lbl, 'config.labels[]'));
	} else if (typeof cfg.label === 'string' && cfg.label.trim().length > 0) {
		labels.push(validateSafeArg(cfg.label, 'config.label'));
	}
	if (labels.length > 0) {
		// Require every specified label to be present on the issue
		filter.and = labels.map((lbl) => ({ labels: { some: { name: { eqIgnoreCase: lbl } } } }));
	}
	if (typeof cfg.assignee === 'string' && cfg.assignee.trim().length > 0) {
		const assignee = validateSafeArg(cfg.assignee, 'config.assignee');
		filter.assignee = assignee.includes('@')
			? { email: { eqIgnoreCase: assignee } }
			: { name: { eqIgnoreCase: assignee } };
	}
	return filter;
}

async function handleTrackerPollIssues(params) {
	const cfg = params && params.config && typeof params.config === 'object' ? params.config : {};
	rejectSecretsInConfig(cfg);

	const rawLimit =
		params?.limit !== undefined && params?.limit !== null
			? params.limit
			: cfg.limit !== undefined && cfg.limit !== null
				? cfg.limit
				: 50;
	if (
		typeof rawLimit !== 'number' ||
		!Number.isInteger(rawLimit) ||
		rawLimit < 1 ||
		rawLimit > 200
	) {
		throw new Error(`limit must be an integer between 1 and 200 (got ${JSON.stringify(rawLimit)})`);
	}
	const limit = rawLimit;

	const targetRepoSlugs = Array.isArray(cfg.target_repo_slugs)
		? cfg.target_repo_slugs.map((s) => validateSafeArg(s, 'config.target_repo_slugs[]'))
		: [];
	const preferredWorkflowId =
		typeof cfg.preferred_workflow_id === 'string' && cfg.preferred_workflow_id.trim().length > 0
			? validateSafeArg(cfg.preferred_workflow_id, 'config.preferred_workflow_id')
			: null;

	// Mutation-proof timestamp-bucket + bounded descending-window cursor:
	// `{ since?: UTC-ISO, seen_at_since: string[], upper_bound?: UTC-ISO }`
	// Linear GraphQL `orderBy: updatedAt` returns newest-first; if a window `[since - 1s, upper_bound]`
	// has > MAX_PAGES_PER_POLL pages (1,000+ issues), we narrow `upper_bound` to the oldest fetched
	// timestamp and return `issues: []` (drilling down to the oldest window BEFORE advancing `since`,
	// guaranteeing ZERO skipped older issues!). Once a window fits completely within MAX_PAGES_PER_POLL,
	// we sort ascending by `(updatedAt, id)`, deduplicate via `(updatedAt < curSince || (updatedAt === curSince && curSeen.has(id)))`,
	// emit up to `limit` oldest-first issues, and advance `since` strictly to the last emitted item!
	let curSince = null;
	let curSeen = new Set();
	let upperBound = null;
	if (typeof params?.cursor_json === 'string' && params.cursor_json.trim().length > 0) {
		const parsedCursor = JSON.parse(params.cursor_json);
		if (parsedCursor && typeof parsedCursor === 'object') {
			const rawSince = parsedCursor.since ?? parsedCursor.last_updated_at ?? null;
			if (rawSince !== null) {
				curSince = validateAndNormalizeIsoTimestamp(rawSince, 'cursor.since');
			}
			if (Array.isArray(parsedCursor.seen_at_since)) {
				for (const id of parsedCursor.seen_at_since) {
					if (typeof id === 'string' && SAFE_ISSUE_ID_RE.test(id)) {
						curSeen.add(id.toLowerCase());
					}
				}
			}
			if (parsedCursor.upper_bound != null) {
				upperBound = validateAndNormalizeIsoTimestamp(
					parsedCursor.upper_bound,
					'cursor.upper_bound'
				);
			}
		}
	}

	const gteIso = curSince ? subtractOneSecondIso(curSince) : null;
	const filter = buildLinearFilter(cfg, gteIso, upperBound);

	const collectedById = new Map();
	let after = null;
	let truncatedWindow = false;
	let oldestFetchedTs = null;

	for (let p = 0; p < MAX_PAGES_PER_POLL; p++) {
		const data = await linearGraphql(POLL_ISSUES_QUERY, {
			first: PAGE_SIZE,
			after,
			filter
		});
		const conn = data.issues;
		if (!conn || typeof conn !== 'object' || !Array.isArray(conn.nodes)) {
			throw new Error('Linear GraphQL `issues.nodes` must be an array');
		}
		for (const node of conn.nodes) {
			if (!node || typeof node !== 'object') {
				throw new Error('Linear GraphQL returned malformed issue node');
			}
			if (typeof node.id !== 'string' || !SAFE_ISSUE_ID_RE.test(node.id.trim())) {
				throw new Error(`Linear issue missing valid id: ${JSON.stringify(node.id)}`);
			}
			const canonicalId = node.id.trim().toLowerCase();
			if (typeof node.identifier !== 'string' || !node.identifier.trim()) {
				throw new Error(`Linear issue '${canonicalId}' missing identifier`);
			}
			const updatedAt = validateAndNormalizeIsoTimestamp(
				node.updatedAt,
				`issue ${node.identifier}.updatedAt`
			);
			if (!oldestFetchedTs || updatedAt < oldestFetchedTs) {
				oldestFetchedTs = updatedAt;
			}
			// Keep newest version if an issue shifted across pages during the sweep
			const prev = collectedById.get(canonicalId);
			if (!prev || updatedAt >= prev.updatedAt) {
				collectedById.set(canonicalId, { ...node, canonicalId, updatedAt });
			}
		}
		const hasNext = Boolean(conn.pageInfo?.hasNextPage);
		const endCursor = typeof conn.pageInfo?.endCursor === 'string' ? conn.pageInfo.endCursor : null;
		if (!hasNext) {
			break;
		}
		if (!endCursor) {
			throw new Error('Linear GraphQL returned hasNextPage=true without endCursor');
		}
		if (p === MAX_PAGES_PER_POLL - 1) {
			truncatedWindow = true;
			break;
		}
		after = endCursor;
	}

	if (truncatedWindow) {
		if (!oldestFetchedTs) {
			throw new Error('Linear pagination exceeded page cap without valid updatedAt');
		}
		if (upperBound && oldestFetchedTs >= upperBound) {
			throw new Error(
				`Linear timestamp bucket '${upperBound}' exceeds ${MAX_PAGES_PER_POLL * PAGE_SIZE} issues in a single instant`
			);
		}
		// Drill down into the older sub-window `[curSince - 1s, oldestFetchedTs]` without advancing `curSince`!
		return {
			issues: [],
			next_cursor_json: JSON.stringify({
				since: curSince,
				seen_at_since: Array.from(curSeen).sort(),
				upper_bound: oldestFetchedTs
			})
		};
	}

	// Complete window fetched -> sort ascending by `(updatedAt, canonicalId)` for deterministic oldest-first emission
	const sorted = Array.from(collectedById.values()).sort((a, b) => {
		if (a.updatedAt < b.updatedAt) return -1;
		if (a.updatedAt > b.updatedAt) return 1;
		return a.canonicalId.localeCompare(b.canonicalId);
	});

	const eligible = sorted.filter(
		(n) => !curSince || n.updatedAt > curSince || (n.updatedAt === curSince && !curSeen.has(n.canonicalId))
	);

	const emitted = eligible.slice(0, limit);
	const hadMoreEligible = eligible.length > limit;

	const advanceWatermark = (updatedAt, canonicalId) => {
		if (!curSince || updatedAt > curSince) {
			curSince = updatedAt;
			curSeen = new Set([canonicalId]);
		} else if (updatedAt === curSince) {
			curSeen.add(canonicalId);
		}
	};

	const issues = [];
	for (const node of emitted) {
		advanceWatermark(node.updatedAt, node.canonicalId);
		const labels = Array.isArray(node.labels?.nodes)
			? node.labels.nodes
					.map((l) => (l && typeof l.name === 'string' ? l.name.trim() : ''))
					.filter((n) => n.length > 0)
			: [];
		const urlStr = typeof node.url === 'string' && node.url.trim() ? node.url.trim() : null;
		if (urlStr) {
			validateSafeHttpsUrl(urlStr, `issue ${node.identifier}.url`);
		}
		issues.push({
			external_id: `${LINEAR_ID_PREFIX}${node.canonicalId}`,
			external_key: node.identifier.trim(),
			external_url: urlStr,
			title: String(node.title || node.identifier).trim(),
			description: String(node.description || '').trim(),
			priority: mapLinearPriority(node.priority),
			labels,
			target_repo_slugs: targetRepoSlugs,
			preferred_workflow_id: preferredWorkflowId,
			metadata_json: {
				id: node.canonicalId,
				identifier: node.identifier.trim(),
				state: node.state?.name || null,
				state_type: node.state?.type || null,
				team_key: node.team?.key || null,
				team_name: node.team?.name || null,
				project_name: node.project?.name || null,
				assignee: node.assignee?.email || node.assignee?.name || null,
				created_at: node.createdAt || null,
				updated_at: node.updatedAt
			}
		});
	}

	const nextCursorObj = {};
	if (curSince) {
		nextCursorObj.since = curSince;
		nextCursorObj.seen_at_since = Array.from(curSeen).sort();
	}
	// Preserve `upper_bound` ONLY while more eligible items remain inside the bounded sub-window;
	// clear it once the sub-window is completely drained so the next poll sweeps `[curSince, ∞)`!
	if (hadMoreEligible && upperBound) {
		nextCursorObj.upper_bound = upperBound;
	}

	return {
		issues,
		next_cursor_json: JSON.stringify(nextCursorObj)
	};
}

async function handleTrackerCommentPrLink(params) {
	const cfg = params && params.config && typeof params.config === 'object' ? params.config : {};
	rejectSecretsInConfig(cfg);
	const prUrl = validateSafeHttpsUrl(params?.pr_url, 'pr_url');

	const rawExtId = typeof params?.external_id === 'string' ? params.external_id.trim() : '';
	const rawExtKey = typeof params?.external_key === 'string' ? params.external_key.trim() : '';
	let issueLookupId = '';
	if (rawExtId.toLowerCase().startsWith(LINEAR_ID_PREFIX)) {
		issueLookupId = rawExtId.slice(LINEAR_ID_PREFIX.length).trim();
	} else if (rawExtKey) {
		issueLookupId = rawExtKey;
	}
	if (!issueLookupId || !SAFE_ISSUE_ID_RE.test(issueLookupId)) {
		throw new Error(
			`tracker.comment_pr_link requires valid Linear external_id ('linear:issue:<id>') or external_key (got '${rawExtId}' / '${rawExtKey}')`
		);
	}

	const marker = `<!-- aifragments-factory:pr-link:${prUrl} -->`;

	// Fail-closed complete paginated comment inspection before posting!
	let resolvedIssueId = null;
	let after = null;
	for (let p = 0; p < MAX_PAGES_PER_POLL; p++) {
		const data = await linearGraphql(ISSUE_COMMENTS_QUERY, {
			id: issueLookupId,
			first: PAGE_SIZE,
			after
		});
		const issue = data.issue;
		if (!issue || typeof issue !== 'object' || typeof issue.id !== 'string') {
			throw new Error(`Linear issue '${issueLookupId}' not found`);
		}
		resolvedIssueId = issue.id;
		const conn = issue.comments;
		if (!conn || typeof conn !== 'object' || !Array.isArray(conn.nodes)) {
			throw new Error('Linear GraphQL `issue.comments.nodes` must be an array');
		}
		for (const c of conn.nodes) {
			if (!c || typeof c !== 'object' || typeof c.body !== 'string') {
				throw new Error('malformed comment record in Linear GraphQL comments response');
			}
			if (c.body.includes(marker)) {
				return {
					commented: false,
					already_linked: true,
					comment_url: typeof c.url === 'string' ? c.url : null
				};
			}
		}
		const hasNext = Boolean(conn.pageInfo?.hasNextPage);
		const endCursor = typeof conn.pageInfo?.endCursor === 'string' ? conn.pageInfo.endCursor : null;
		if (!hasNext) {
			break;
		}
		if (!endCursor) {
			throw new Error('Linear comments returned hasNextPage=true without endCursor');
		}
		if (p === MAX_PAGES_PER_POLL - 1) {
			throw new Error('Linear issue has too many comment pages to verify PR link safely');
		}
		after = endCursor;
	}

	const prLabel = params?.pr_number ? `PR #${Number(params.pr_number)}` : 'Pull Request';
	const contextParts = [];
	if (params?.repo_slug) {
		contextParts.push(`repo \`${validateSafeArg(params.repo_slug, 'repo_slug')}\``);
	}
	if (params?.change_slug) {
		contextParts.push(`change \`${validateSafeArg(params.change_slug, 'change_slug')}\``);
	}
	if (params?.run_id) {
		contextParts.push(`run \`${validateSafeArg(params.run_id, 'run_id')}\``);
	}
	const suffix = contextParts.length > 0 ? ` (${contextParts.join(' · ')})` : '';
	const body = `Linked ${prLabel} from **aifragments-factory**: ${prUrl}${suffix}\n\n${marker}\n`;

	const mutData = await linearGraphql(CREATE_COMMENT_MUTATION, {
		input: {
			issueId: resolvedIssueId,
			body
		}
	});
	const created = mutData.commentCreate;
	if (!created || !created.success) {
		throw new Error('Linear GraphQL commentCreate returned success=false');
	}
	return {
		commented: true,
		already_linked: false,
		comment_url: typeof created.comment?.url === 'string' ? created.comment.url : null
	};
}

async function main() {
	const input = readFileSync(0, 'utf8').trim();
	if (!input) process.exit(1);
	const req = JSON.parse(input);
	try {
		let result;
		if (req.method === 'tracker.poll_issues') {
			result = await handleTrackerPollIssues(req.params);
		} else if (req.method === 'tracker.comment_pr_link') {
			result = await handleTrackerCommentPrLink(req.params);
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
