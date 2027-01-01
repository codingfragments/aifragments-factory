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
// Strictly accept whole-second or millisecond precision (1..=3 fractional digits) so sub-ms
// precision is never silently truncated during normalization (Pass 1 P2).
const ISO_8601_PARTS_RE =
	/^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,3}))?(Z|([+-])(\d{2}):(\d{2}))$/;
const LINEAR_ID_PREFIX = 'linear:issue:';
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const LINEAR_DISPLAY_KEY_RE = /^[A-Z][A-Z0-9]{0,19}-[1-9][0-9]*$/;
const MAX_URL_BYTES = 400;
const MAX_DNS_HOST_LEN = 253;
const PAGE_SIZE = 100;
const MAX_PAGES_PER_POLL = 10;
const REQUEST_TIMEOUT_MS = 15_000;
// Stay comfortably under coordinator's 1 MiB (`MAX_PLUGIN_RESPONSE_BYTES`) hard stdout cap
// and per-requirement intake bounds (`routes.rs`: title <= 300 bytes, description <= 65,536 bytes).
const MAX_RESPONSE_BYTES = 850 * 1024;
const MAX_TITLE_BYTES = 300;
const MAX_DESCRIPTION_BYTES = 65_536;
const MAX_LABELS = 32;
const MAX_LABEL_BYTES = 64;
const DESCRIPTION_TRUNCATION_SUFFIX =
	'\n\n[Truncated by factory-plugin-linear — see full issue in Linear]';
const TITLE_TRUNCATION_SUFFIX = '...';
const ALLOWED_POLL_CONFIG_KEYS = new Set([
	'team',
	'project',
	'state',
	'states',
	'label',
	'labels',
	'assignee',
	'target_repo_slugs',
	'preferred_workflow_id',
	'limit'
]);
const ALLOWED_COMMENT_CONFIG_KEYS = new Set([]);
// Canonicalized (lowercased, non-alphanumeric stripped) secret key names forbidden in config JSON!
const FORBIDDEN_CANONICAL_SECRET_KEYS = new Set([
	'apikey',
	'token',
	'accesstoken',
	'refreshtoken',
	'linearapikey',
	'authorization',
	'secret',
	'password',
	'bearer',
	'cookie'
]);

function truncateUtf8Bytes(raw, maxBytes, suffix) {
	const trimmed = String(raw ?? '').trim();
	if (Buffer.byteLength(trimmed, 'utf8') <= maxBytes) {
		return { text: trimmed, truncated: false };
	}
	const suffixBytes = Buffer.byteLength(suffix, 'utf8');
	const targetBytes = Math.max(0, maxBytes - suffixBytes);
	let out = '';
	let used = 0;
	for (const ch of trimmed) {
		const chBytes = Buffer.byteLength(ch, 'utf8');
		if (used + chBytes > targetBytes) break;
		out += ch;
		used += chBytes;
	}
	return { text: `${out.trimEnd()}${suffix}`, truncated: true };
}

function normalizeLinearLabels(rawNodes) {
	if (!Array.isArray(rawNodes)) return { labels: [], modified: false };
	const out = [];
	const seen = new Set();
	let modified = false;
	for (const item of rawNodes) {
		if (!item || typeof item.name !== 'string') continue;
		// Strip C0/DEL/C1 Unicode control characters (matches Rust `char::is_control()` in `routes.rs`)
		const cleaned = item.name.replace(/\p{Cc}+/gu, ' ').trim();
		if (cleaned !== item.name.trim()) modified = true;
		if (!cleaned) continue;
		const { text: bounded, truncated } = truncateUtf8Bytes(cleaned, MAX_LABEL_BYTES, '');
		const finalLabel = bounded.trim();
		if (truncated) modified = true;
		if (!finalLabel || seen.has(finalLabel)) continue;
		if (out.length >= MAX_LABELS) {
			modified = true;
			continue;
		}
		seen.add(finalLabel);
		out.push(finalLabel);
	}
	return { labels: out, modified };
}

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

function validateSafeStringArray(value, field) {
	if (!Array.isArray(value)) {
		throw new Error(`${field} must be an array of non-empty strings`);
	}
	return value.map((item, idx) => validateSafeArg(item, `${field}[${idx}]`));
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
		host.length > MAX_DNS_HOST_LEN ||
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
		throw new Error(
			`${field} must be a valid ISO-8601 timestamp with up to millisecond precision (got ${JSON.stringify(raw)})`
		);
	}
	const year = Number(m[1]);
	const month = Number(m[2]);
	const day = Number(m[3]);
	const hour = Number(m[4]);
	const minute = Number(m[5]);
	const second = Number(m[6]);
	const fracStr = m[7] || '0';
	const ms = Number(fracStr.padEnd(3, '0'));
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
		const canonicalKey = k.toLowerCase().replace(/[^a-z0-9]/g, '');
		if (FORBIDDEN_CANONICAL_SECRET_KEYS.has(canonicalKey)) {
			throw new Error(
				`${path}.${k} is forbidden in config JSON; supply credentials exclusively via LINEAR_API_KEY env var`
			);
		}
		rejectSecretsInConfig(v, `${path}.${k}`);
	}
}

function resolveLinearApiUrl() {
	const raw = (process.env.LINEAR_API_URL || DEFAULT_LINEAR_API_URL).trim();
	if (
		!raw ||
		Buffer.byteLength(raw, 'utf8') > MAX_URL_BYTES ||
		/[\x00-\x1f\x7f\s]/.test(raw) ||
		raw.includes('?') ||
		raw.includes('#')
	) {
		throw new Error(
			'LINEAR_API_URL must be a valid credential-free URL without query strings or fragments'
		);
	}
	if (!raw.startsWith('https://') && !raw.startsWith('http://')) {
		throw new Error('LINEAR_API_URL must start with https:// (or loopback http://)');
	}
	const schemeEnd = raw.indexOf('://') + 3;
	const slashIdx = raw.indexOf('/', schemeEnd);
	const authority = slashIdx === -1 ? raw.slice(schemeEnd) : raw.slice(schemeEnd, slashIdx);
	if (!authority || authority.includes('@')) {
		throw new Error('LINEAR_API_URL must not contain userinfo or empty authority');
	}
	let parsed;
	try {
		parsed = new URL(raw);
	} catch {
		throw new Error(`invalid LINEAR_API_URL '${raw}'`);
	}
	if (parsed.username || parsed.password) {
		throw new Error('LINEAR_API_URL must not contain credentials');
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
	if (!payload || typeof payload !== 'object' || Array.isArray(payload)) {
		throw new Error('Linear GraphQL returned non-object JSON');
	}
	if (Array.isArray(payload.errors) && payload.errors.length > 0) {
		const msgs = payload.errors
			.map((e) => (e && typeof e.message === 'string' ? e.message : 'unknown error'))
			.join('; ');
		throw new Error(`Linear GraphQL error: ${msgs}`);
	}
	if (!payload.data || typeof payload.data !== 'object' || Array.isArray(payload.data)) {
		throw new Error('Linear GraphQL response missing `data` object');
	}
	return payload.data;
}

function validatePageInfo(pageInfo, context) {
	if (!pageInfo || typeof pageInfo !== 'object' || Array.isArray(pageInfo)) {
		throw new Error(`${context} response missing valid pageInfo object`);
	}
	if (typeof pageInfo.hasNextPage !== 'boolean') {
		throw new Error(`${context} pageInfo.hasNextPage must be a boolean`);
	}
	const hasNextPage = pageInfo.hasNextPage;
	let endCursor = null;
	if (hasNextPage) {
		if (typeof pageInfo.endCursor !== 'string' || pageInfo.endCursor.trim().length === 0) {
			throw new Error(`${context} returned hasNextPage=true without non-empty endCursor`);
		}
		endCursor = pageInfo.endCursor;
	}
	return { hasNextPage, endCursor };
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

function hierarchyLine(value) {
	return typeof value === 'string' ? value.replace(/[\p{Cc}\p{Cs}]+/gu, ' ').trim() : '';
}

function hierarchyKey(issue) {
	const key = hierarchyLine(issue?.identifier);
	return LINEAR_DISPLAY_KEY_RE.test(key) ? key : null;
}

function inlineSubIssues(node) {
	const children = node.children;
	const childKeys = [];
	const sections = [];
	for (const child of Array.isArray(children?.nodes) ? children.nodes : []) {
		const key = hierarchyKey(child);
		const title = hierarchyLine(child?.title);
		if (!key || !title) continue;
		childKeys.push(key);
		const status = hierarchyLine(child.state?.name);
		sections.push(`### ${key}: ${title}${status ? ` [${status}]` : ''}`);
		if (typeof child.description === 'string') {
			// Preserve Markdown line breaks and indentation, including code blocks.
			const body = child.description.replace(/(?![\t\r\n])[\p{Cc}\p{Cs}]/gu, '').trimEnd();
			if (body) sections.push(body);
		}
	}
	const metadata = { parent_key: hierarchyKey(node.parent) };
	const description = node.description || '';
	if (!childKeys.length) return { description, metadata };
	metadata.child_keys = childKeys;
	if (children.pageInfo?.hasNextPage === true) {
		metadata.children_truncated = true;
		sections.push('[Sub-issues truncated after 25 — see remaining sub-issues in Linear]');
	}
	return {
		description: [String(description).trim(), '## Sub-Issues', ...sections].join('\n\n'),
		metadata
	};
}

const POLL_ISSUES_QUERY = `
query FactoryPollIssues($first: Int!, $after: String, $filter: IssueFilter) {
  issues(first: $first, after: $after, orderBy: updatedAt, filter: $filter) {
    nodes {
      id
      identifier
      title
      description
      parent { id identifier title }
      children(first: 25) {
        nodes { id identifier title description state { name type } }
        pageInfo { hasNextPage }
      }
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

function validateAllowedConfigKeys(cfg, allowedKeys, method) {
	for (const key of Object.keys(cfg)) {
		if (!allowedKeys.has(key)) {
			const supported = Array.from(allowedKeys).sort().join(', ');
			throw new Error(
				`${method} does not support config.${key} on Linear (supported keys: ${supported || 'none'})`
			);
		}
	}
}

function buildLinearFilter(cfg, lowerBoundIso, strictGtLower, upperBoundIso, upperBoundExclusive) {
	const filter = {};
	if (lowerBoundIso || upperBoundIso) {
		filter.updatedAt = {};
		if (lowerBoundIso) {
			if (strictGtLower) {
				filter.updatedAt.gt = lowerBoundIso;
			} else {
				filter.updatedAt.gte = lowerBoundIso;
			}
		}
		if (upperBoundIso) {
			if (upperBoundExclusive) {
				filter.updatedAt.lt = upperBoundIso;
			} else {
				filter.updatedAt.lte = upperBoundIso;
			}
		}
	}

	if (cfg.team !== undefined && cfg.team !== null) {
		const team = validateSafeArg(cfg.team, 'config.team');
		filter.team = { key: { eqIgnoreCase: team } };
	}
	if (cfg.project !== undefined && cfg.project !== null) {
		const project = validateSafeArg(cfg.project, 'config.project');
		filter.project = { name: { eqIgnoreCase: project } };
	}

	const states = [];
	if (cfg.states !== undefined && cfg.states !== null) {
		states.push(...validateSafeStringArray(cfg.states, 'config.states'));
	}
	if (cfg.state !== undefined && cfg.state !== null) {
		states.push(validateSafeArg(cfg.state, 'config.state'));
	}
	if (states.length > 0) {
		filter.state = { name: { in: states } };
	}

	const labels = [];
	if (cfg.labels !== undefined && cfg.labels !== null) {
		labels.push(...validateSafeStringArray(cfg.labels, 'config.labels'));
	}
	if (cfg.label !== undefined && cfg.label !== null) {
		labels.push(validateSafeArg(cfg.label, 'config.label'));
	}
	if (labels.length > 0) {
		filter.and = labels.map((lbl) => ({ labels: { some: { name: { eqIgnoreCase: lbl } } } }));
	}

	if (cfg.assignee !== undefined && cfg.assignee !== null) {
		const assignee = validateSafeArg(cfg.assignee, 'config.assignee');
		filter.assignee = assignee.includes('@')
			? { email: { eqIgnoreCase: assignee } }
			: { name: { eqIgnoreCase: assignee } };
	}

	return filter;
}

async function handleTrackerPollIssues(params) {
	if (params?.config !== undefined && params?.config !== null) {
		if (typeof params.config !== 'object' || Array.isArray(params.config)) {
			throw new Error('config must be a JSON object');
		}
	}
	const cfg = params?.config || {};
	rejectSecretsInConfig(cfg);
	validateAllowedConfigKeys(cfg, ALLOWED_POLL_CONFIG_KEYS, 'tracker.poll_issues');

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

	const targetRepoSlugs =
		cfg.target_repo_slugs !== undefined && cfg.target_repo_slugs !== null
			? validateSafeStringArray(cfg.target_repo_slugs, 'config.target_repo_slugs')
			: [];
	const preferredWorkflowId =
		cfg.preferred_workflow_id !== undefined && cfg.preferred_workflow_id !== null
			? validateSafeArg(cfg.preferred_workflow_id, 'config.preferred_workflow_id')
			: null;

	// Bounded descending-window cursor with guaranteed monotonic progress (Pass 1 P0):
	// `{ since?: UTC-ISO, seen_at_since: UUID[], strict_gt_since?: boolean, upper_bound?: UTC-ISO }`
	// - Queries Linear GraphQL with inclusive `gte: curSince` (or `gt: curSince` ONLY once the
	//   exact timestamp bucket `curSince` was verified completely drained via `lte: curSince`!).
	// - When a window `[since, upper_bound]` has > MAX_PAGES_PER_POLL (1,000+) items:
	//   * If `!curSince || oldestFetchedTs > curSince`: narrow `upper_bound = oldestFetchedTs` and
	//     drill down into the older half without advancing `curSince`.
	//   * If `curSince && oldestFetchedTs === curSince`: narrow `upper_bound = curSince` (`gte=curSince, lte=curSince`)
	//     so the equality bucket drains completely and flips `strict_gt_since = true` on completion —
	//     ZERO cycles, ZERO skipped issues, even when ties span index 1,000!
	let curSince = null;
	let curSeen = new Set();
	let strictGtSince = false;
	let upperBound = null;
	let upperBoundExclusive = false;
	let verifyEqualityTs = null;
	if (typeof params?.cursor_json === 'string' && params.cursor_json.trim().length > 0) {
		const parsedCursor = JSON.parse(params.cursor_json);
		if (parsedCursor && typeof parsedCursor === 'object' && !Array.isArray(parsedCursor)) {
			const rawSince = parsedCursor.since ?? parsedCursor.last_updated_at ?? null;
			if (rawSince !== null) {
				curSince = validateAndNormalizeIsoTimestamp(rawSince, 'cursor.since');
			}
			if (Array.isArray(parsedCursor.seen_at_since)) {
				for (const id of parsedCursor.seen_at_since) {
					if (typeof id !== 'string' || !UUID_RE.test(id)) {
						throw new Error(`cursor.seen_at_since contains invalid UUID: ${JSON.stringify(id)}`);
					}
					curSeen.add(id.toLowerCase());
				}
			}
			if (typeof parsedCursor.strict_gt_since === 'boolean') {
				strictGtSince = parsedCursor.strict_gt_since;
			}
			if (parsedCursor.upper_bound != null) {
				upperBound = validateAndNormalizeIsoTimestamp(
					parsedCursor.upper_bound,
					'cursor.upper_bound'
				);
			}
			if (typeof parsedCursor.upper_bound_exclusive === 'boolean') {
				upperBoundExclusive = parsedCursor.upper_bound_exclusive;
			}
			if (parsedCursor.verify_equality_ts != null) {
				verifyEqualityTs = validateAndNormalizeIsoTimestamp(
					parsedCursor.verify_equality_ts,
					'cursor.verify_equality_ts'
				);
			}
		}
	}

	const filter = verifyEqualityTs
		? buildLinearFilter(cfg, verifyEqualityTs, false, verifyEqualityTs, false)
		: buildLinearFilter(cfg, curSince, strictGtSince, upperBound, upperBoundExclusive);

	const collectedById = new Map();
	let after = null;
	const seenAfterCursors = new Set();
	let truncatedWindow = false;
	let oldestFetchedTs = null;

	for (let p = 0; p < MAX_PAGES_PER_POLL; p++) {
		const data = await linearGraphql(POLL_ISSUES_QUERY, {
			first: PAGE_SIZE,
			after,
			filter
		});
		const conn = data.issues;
		if (!conn || typeof conn !== 'object' || Array.isArray(conn) || !Array.isArray(conn.nodes)) {
			throw new Error('Linear GraphQL `issues.nodes` must be an array');
		}
		for (const node of conn.nodes) {
			if (!node || typeof node !== 'object' || Array.isArray(node)) {
				throw new Error('Linear GraphQL returned malformed issue node');
			}
			if (typeof node.id !== 'string' || !UUID_RE.test(node.id.trim())) {
				throw new Error(`Linear issue id must be a valid UUID (got ${JSON.stringify(node.id)})`);
			}
			const canonicalId = node.id.trim().toLowerCase();
			if (typeof node.identifier !== 'string' || !LINEAR_DISPLAY_KEY_RE.test(node.identifier.trim())) {
				throw new Error(
					`Linear issue '${canonicalId}' has invalid identifier: ${JSON.stringify(node.identifier)}`
				);
			}
			const updatedAt = validateAndNormalizeIsoTimestamp(
				node.updatedAt,
				`issue ${node.identifier}.updatedAt`
			);
			if (!oldestFetchedTs || updatedAt < oldestFetchedTs) {
				oldestFetchedTs = updatedAt;
			}
			const prev = collectedById.get(canonicalId);
			if (!prev || updatedAt >= prev.updatedAt) {
				collectedById.set(canonicalId, { ...node, canonicalId, updatedAt });
			}
		}

		const { hasNextPage, endCursor } = validatePageInfo(conn.pageInfo, 'Linear issues');
		if (!hasNextPage) {
			break;
		}
		if (seenAfterCursors.has(endCursor)) {
			throw new Error(`Linear issues pagination repeated endCursor '${endCursor}'`);
		}
		seenAfterCursors.add(endCursor);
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
		if (verifyEqualityTs) {
			// Isolated equality slice `[T, T]` ITSELF exceeded 1,000 issues -> demonstrably oversized!
			throw new Error(
				`Linear timestamp bucket '${verifyEqualityTs}' exceeds ${MAX_PAGES_PER_POLL * PAGE_SIZE} issues in a single millisecond`
			);
		}
		if (upperBound && oldestFetchedTs >= upperBound) {
			// Pass 2/3 P0/P1: First switch `lte` -> `lt` (`upper_bound_exclusive = true`) to drain
			// strictly older issues; if we were ALREADY on `lt` or at `curSince`, verify the exact
			// equality bucket `[oldestFetchedTs, oldestFetchedTs]` before declaring overflow!
			if (!upperBoundExclusive && (!curSince || oldestFetchedTs > curSince)) {
				return {
					issues: [],
					next_cursor_json: JSON.stringify({
						since: curSince,
						seen_at_since: Array.from(curSeen).sort(),
						strict_gt_since: strictGtSince,
						upper_bound: oldestFetchedTs,
						upper_bound_exclusive: true
					})
				};
			}
			return {
				issues: [],
				next_cursor_json: JSON.stringify({
					since: curSince,
					seen_at_since: Array.from(curSeen).sort(),
					strict_gt_since: strictGtSince,
					verify_equality_ts: oldestFetchedTs
				})
			};
		}
		return {
			issues: [],
			next_cursor_json: JSON.stringify({
				since: curSince,
				seen_at_since: Array.from(curSeen).sort(),
				strict_gt_since: strictGtSince,
				upper_bound: oldestFetchedTs,
				upper_bound_exclusive: false
			})
		};
	}

	// Pass 3 P1: If an exclusive `< upperBound` probe returned ZERO items (e.g. older issues moved
	// out of the window between polls OR the bucket genuinely has >1,000 items), transition to an
	// explicit `verify_equality_ts` cursor state so the next poll verifies `[upperBound, upperBound]`
	// directly — draining cleanly if `<= 1,000` and failing closed ONLY if `[upperBound, upperBound]`
	// itself is truncated!
	if (upperBound && upperBoundExclusive && collectedById.size === 0) {
		return {
			issues: [],
			next_cursor_json: JSON.stringify({
				since: curSince,
				seen_at_since: Array.from(curSeen).sort(),
				strict_gt_since: strictGtSince,
				verify_equality_ts: upperBound
			})
		};
	}

	// Complete window fetched -> sort ascending by `(updatedAt, canonicalId)` for deterministic oldest-first emission
	const sorted = Array.from(collectedById.values()).sort((a, b) => {
		if (a.updatedAt < b.updatedAt) return -1;
		if (a.updatedAt > b.updatedAt) return 1;
		return a.canonicalId.localeCompare(b.canonicalId);
	});

	const eligible = sorted.filter((n) => {
		if (!curSince) return true;
		if (strictGtSince) return n.updatedAt > curSince;
		return n.updatedAt > curSince || (n.updatedAt === curSince && !curSeen.has(n.canonicalId));
	});

	const candidates = eligible.slice(0, limit);
	let hadMoreEligible = eligible.length > limit;

	const advanceWatermark = (updatedAt, canonicalId) => {
		if (!curSince || updatedAt > curSince) {
			curSince = updatedAt;
			curSeen = new Set([canonicalId]);
			strictGtSince = false;
		} else if (updatedAt === curSince) {
			curSeen.add(canonicalId);
		}
	};

	const issues = [];
	let approxBytes = 512; // JSON-RPC envelope + fixed cursor fields
	for (const node of candidates) {
		const { labels, modified: labelsTruncated } = normalizeLinearLabels(node.labels?.nodes);
		let urlStr = null;
		if (node.url !== undefined && node.url !== null) {
			if (typeof node.url !== 'string') {
				throw new Error(`issue ${node.identifier}.url must be a string when present`);
			}
			const trimmedUrl = node.url.trim();
			if (trimmedUrl.length > 0) {
				urlStr = validateSafeHttpsUrl(trimmedUrl, `issue ${node.identifier}.url`);
			}
		}
		const { text: safeTitle, truncated: titleTruncated } = truncateUtf8Bytes(
			node.title || node.identifier,
			MAX_TITLE_BYTES,
			TITLE_TRUNCATION_SUFFIX
		);
		const hierarchy = inlineSubIssues(node);
		const { text: safeDescription, truncated: descriptionTruncated } = truncateUtf8Bytes(
			String(hierarchy.description).toWellFormed(),
			MAX_DESCRIPTION_BYTES,
			DESCRIPTION_TRUNCATION_SUFFIX
		);
		const mapped = {
			external_id: `${LINEAR_ID_PREFIX}${node.canonicalId}`,
			external_key: node.identifier.trim(),
			external_url: urlStr,
			title: safeTitle,
			description: safeDescription,
			priority: mapLinearPriority(node.priority),
			labels,
			target_repo_slugs: targetRepoSlugs,
			preferred_workflow_id: preferredWorkflowId,
			metadata_json: {
				id: node.canonicalId,
				identifier: node.identifier.trim(),
				...hierarchy.metadata,
				state: node.state?.name || null,
				state_type: node.state?.type || null,
				team_key: node.team?.key || null,
				team_name: node.team?.name || null,
				project_name: node.project?.name || null,
				assignee: node.assignee?.email || node.assignee?.name || null,
				created_at: node.createdAt || null,
				updated_at: node.updatedAt,
				...(titleTruncated ? { title_truncated: true } : {}),
				...(descriptionTruncated ? { description_truncated: true } : {}),
				...(labelsTruncated ? { labels_truncated: true } : {})
			}
		};
		// Pass 2 P1: Bound serialized UTF-8 response size strictly below coordinator's 1 MiB cap!
		const itemBytes = Buffer.byteLength(JSON.stringify(mapped), 'utf8') + 2;
		// Each UUID in the JSON-encoded cursor costs 36 bytes plus escaped quotes and a comma.
		const cursorBytes = 41 * (node.updatedAt === curSince ? curSeen.size + 1 : 1);
		if (approxBytes + itemBytes + cursorBytes >= MAX_RESPONSE_BYTES) {
			if (issues.length === 0) {
				throw new Error(
					`Linear issue ${node.identifier} exceeds maximum single-response payload budget (${MAX_RESPONSE_BYTES} bytes)`
				);
			}
			hadMoreEligible = true;
			break;
		}
		approxBytes += itemBytes;
		advanceWatermark(node.updatedAt, node.canonicalId);
		issues.push(mapped);
	}

	const nextCursorObj = {};
	if (curSince) {
		nextCursorObj.since = curSince;
		nextCursorObj.seen_at_since = Array.from(curSeen).sort();
	}
	if (verifyEqualityTs) {
		if (hadMoreEligible) {
			nextCursorObj.verify_equality_ts = verifyEqualityTs;
			if (strictGtSince) nextCursorObj.strict_gt_since = true;
		} else {
			// Entire verified equality slice `[verifyEqualityTs, verifyEqualityTs]` has been drained!
			nextCursorObj.since = curSince && curSince > verifyEqualityTs ? curSince : verifyEqualityTs;
			nextCursorObj.seen_at_since = Array.from(curSeen).sort();
			nextCursorObj.strict_gt_since = true;
		}
	} else if (hadMoreEligible && upperBound) {
		nextCursorObj.upper_bound = upperBound;
		if (upperBoundExclusive) nextCursorObj.upper_bound_exclusive = true;
		if (strictGtSince) nextCursorObj.strict_gt_since = true;
	} else if (!hadMoreEligible && upperBound && curSince) {
		if (upperBound === curSince || upperBoundExclusive) {
			nextCursorObj.strict_gt_since = true;
		}
	} else if (!hadMoreEligible && strictGtSince && curSince) {
		nextCursorObj.strict_gt_since = true;
	}

	return {
		issues,
		next_cursor_json: JSON.stringify(nextCursorObj)
	};
}

async function handleTrackerCommentPrLink(params) {
	if (params?.config !== undefined && params?.config !== null) {
		if (typeof params.config !== 'object' || Array.isArray(params.config)) {
			throw new Error('config must be a JSON object');
		}
	}
	const cfg = params?.config || {};
	rejectSecretsInConfig(cfg);
	validateAllowedConfigKeys(cfg, ALLOWED_COMMENT_CONFIG_KEYS, 'tracker.comment_pr_link');
	const prUrl = validateSafeHttpsUrl(params?.pr_url, 'pr_url');

	const rawExtId = typeof params?.external_id === 'string' ? params.external_id.trim() : '';
	const rawExtKey = typeof params?.external_key === 'string' ? params.external_key.trim() : '';
	let issueLookupId = '';
	let expectedUuid = null;
	if (rawExtId.toLowerCase().startsWith(LINEAR_ID_PREFIX)) {
		const candUuid = rawExtId.slice(LINEAR_ID_PREFIX.length).trim();
		if (!UUID_RE.test(candUuid)) {
			throw new Error(
				`tracker.comment_pr_link external_id must contain a valid UUID after '${LINEAR_ID_PREFIX}' (got '${rawExtId}')`
			);
		}
		issueLookupId = candUuid.toLowerCase();
		expectedUuid = issueLookupId;
	} else if (rawExtKey) {
		if (!LINEAR_DISPLAY_KEY_RE.test(rawExtKey)) {
			throw new Error(
				`tracker.comment_pr_link external_key must match Linear display key format e.g. 'LIN-412' (got '${rawExtKey}')`
			);
		}
		issueLookupId = rawExtKey;
	} else {
		throw new Error(
			"tracker.comment_pr_link requires Linear external_id ('linear:issue:<uuid>') or external_key ('LIN-412')"
		);
	}

	const marker = `<!-- aifragments-factory:pr-link:${prUrl} -->`;

	// Fail-closed complete paginated comment inspection pinning the resolved UUID across every page!
	let resolvedIssueId = expectedUuid;
	let after = null;
	const seenAfterCursors = new Set();
	for (let p = 0; p < MAX_PAGES_PER_POLL; p++) {
		const data = await linearGraphql(ISSUE_COMMENTS_QUERY, {
			id: issueLookupId,
			first: PAGE_SIZE,
			after
		});
		const issue = data.issue;
		if (!issue || typeof issue !== 'object' || Array.isArray(issue)) {
			throw new Error(`Linear issue '${issueLookupId}' not found`);
		}
		if (typeof issue.id !== 'string' || !UUID_RE.test(issue.id.trim())) {
			throw new Error(`Linear issue response returned invalid UUID: ${JSON.stringify(issue.id)}`);
		}
		const pageUuid = issue.id.trim().toLowerCase();
		if (resolvedIssueId === null) {
			resolvedIssueId = pageUuid;
		} else if (resolvedIssueId !== pageUuid) {
			throw new Error(
				`Linear issue UUID changed across comment pages (expected '${resolvedIssueId}', got '${pageUuid}')`
			);
		}

		const conn = issue.comments;
		if (!conn || typeof conn !== 'object' || Array.isArray(conn) || !Array.isArray(conn.nodes)) {
			throw new Error('Linear GraphQL `issue.comments.nodes` must be an array');
		}
		for (const c of conn.nodes) {
			if (!c || typeof c !== 'object' || Array.isArray(c) || typeof c.body !== 'string') {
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

		const { hasNextPage, endCursor } = validatePageInfo(conn.pageInfo, 'Linear comments');
		if (!hasNextPage) {
			break;
		}
		if (seenAfterCursors.has(endCursor)) {
			throw new Error(`Linear comments pagination repeated endCursor '${endCursor}'`);
		}
		seenAfterCursors.add(endCursor);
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

const VIEWER_HEALTH_QUERY = `query ViewerHealth { viewer { id name displayName email } }`;

async function handlePluginHealth() {
	const data = await linearGraphql(VIEWER_HEALTH_QUERY, {});
	const viewer = data.viewer || {};
	const identity =
		(typeof viewer.displayName === 'string' && viewer.displayName.trim()) ||
		(typeof viewer.name === 'string' && viewer.name.trim()) ||
		(typeof viewer.email === 'string' && viewer.email.trim()) ||
		null;
	return {
		ok: Boolean(viewer.id),
		capabilities: ['tracker.poll_issues', 'tracker.comment_pr_link'],
		identity,
		message: identity
			? `Authenticated with Linear as ${identity}`
			: 'Authenticated with Linear API'
	};
}

async function main() {
	const input = readFileSync(0, 'utf8').trim();
	if (!input) process.exit(1);
	const req = JSON.parse(input);
	try {
		let result;
		if (req.method === 'plugin.health') {
			result = await handlePluginHealth();
		} else if (req.method === 'tracker.poll_issues') {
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
		const response = JSON.stringify({ jsonrpc: '2.0', id: req.id, result }) + '\n';
		if (req.method === 'tracker.poll_issues' && Buffer.byteLength(response) >= MAX_RESPONSE_BYTES) {
			throw new Error('Linear poll response exceeds payload budget');
		}
		process.stdout.write(response);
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
