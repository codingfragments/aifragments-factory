import type {
	CreateProjectRequest,
	CreateRepositoryInput,
	RemoteRepoCandidate,
	RepositoryDeliveryMode
} from './generated';

export type RepoSourceMode = 'local' | 'git_url';

export interface CreateRepoRowDraft {
	uid: number;
	mode: RepoSourceMode;
	slug: string;
	slugTouched: boolean;
	local_path: string;
	git_url: string;
	default_branch: string;
	arch_role: string;
	delivery_mode: RepositoryDeliveryMode;
	pr_plugin_id: string;
	prPluginTouched: boolean;
	in_repo_memory_text: string;
}

export interface CreateProjectDraft {
	name: string;
	slug: string;
	workflow_id: string;
	default_harness_id: string;
	pr_plugin_id: string;
	memory_root: string;
	memory_templates?: string[];
	trust_project_pi: boolean;
	strict_arch_blocking: boolean;
	repositories: CreateRepoRowDraft[];
}

// Exact parity with `crates/factory-daemon/src/state.rs::validate_safe_id` (`[A-Za-z0-9_-]{1,128}`).
const SAFE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

export function deriveSlug(raw: string): string {
	return raw
		.trim()
		.toLowerCase()
		.replace(/[^a-z0-9_-]+/g, '-')
		.replace(/^[-_]+|[-_]+$/g, '')
		.slice(0, 128);
}

export function deriveRepoSlugFromGitUrl(rawUrl: string): string {
	const trimmed = rawUrl.trim().replace(/\/+$/, '');
	if (!trimmed) return '';
	const withoutGit = trimmed.endsWith('.git') ? trimmed.slice(0, -4) : trimmed;
	const parts = withoutGit.split(/[/:]/).filter(Boolean);
	return deriveSlug(parts[parts.length - 1] ?? '');
}

export function deriveRepoSlugFromLocalPath(rawPath: string): string {
	const trimmed = rawPath.trim().replace(/[\\/]+$/, '');
	if (!trimmed) return '';
	const parts = trimmed.split(/[\\/]/).filter(Boolean);
	return deriveSlug(parts[parts.length - 1] ?? '');
}

/**
 * Mirrors `crates/factory-domain/src/workspace.rs::validate_credential_free_git_url`:
 * rejects embedded credentials, whitespace/control chars, query strings (`?`), and fragments (`#`).
 */
export function validateCredentialFreeGitUrlClient(rawUrl: string): string | null {
	const u = rawUrl.trim();
	if (!u) return 'Git URL is required.';
	if (new TextEncoder().encode(u).length > 512) {
		return 'Git URL must be at most 512 bytes.';
	}
	if (/[\r\n\0]/.test(u) || /\s/.test(u)) {
		return 'Git URL must not contain spaces or control characters.';
	}
	if (u.includes('?') || u.includes('#')) {
		return 'Git URL must not contain query parameters (`?`) or fragments (`#`).';
	}
	if (/^https?:\/\//i.test(u)) {
		try {
			const parsed = new URL(u);
			if (parsed.username || parsed.password) {
				return 'Git URL must be credential-free (never embed tokens or passwords in the URL).';
			}
			if (!parsed.hostname) return 'Git URL must include a hostname.';
			return null;
		} catch {
			return 'Invalid HTTP(S) Git URL.';
		}
	}
	if (/^ssh:\/\//i.test(u)) {
		try {
			const parsed = new URL(u);
			if (parsed.password) {
				return 'SSH Git URL must not embed a password.';
			}
			if (!parsed.hostname) return 'SSH Git URL must include a hostname.';
			return null;
		} catch {
			return 'Invalid SSH Git URL.';
		}
	}
	// SCP-style git@host:org/repo.git (matches workspace.rs: repo path must NOT start with `/`)
	if (/^[a-zA-Z0-9._-]+@[a-zA-Z0-9.-]+:[^\s]+$/.test(u)) {
		const atIdx = u.indexOf('@');
		const colonIdx = u.indexOf(':', atIdx + 1);
		const userPart = u.slice(0, atIdx);
		const repoPath = u.slice(colonIdx + 1);
		if (userPart.includes(':')) {
			return 'SSH Git URL must not embed a password.';
		}
		if (repoPath.startsWith('/')) {
			return 'SCP-style SSH Git URL path must be relative (no leading `/` after `:`).';
		}
		return null;
	}
	return 'Use a credential-free SSH (`git@host:org/repo.git`) or HTTPS (`https://host/org/repo.git`) Git URL.';
}

/**
 * Pure helper for applying an autocomplete selection to a repo row & project draft.
 * Preserves multi-profile routing cleanly: if the first repo pins project `pr_plugin_id` to A
 * and a second repo is picked from profile B, repo 2 automatically gets `row.pr_plugin_id = B`
 * (without overwriting any manually chosen override).
 */
export function applyAutocompleteSelection(
	row: CreateRepoRowDraft,
	cand: RemoteRepoCandidate,
	opts: {
		selectedPluginId: string;
		preferredProto: 'ssh' | 'https';
		projectName: string;
		projectSlug: string;
		projectSlugTouched: boolean;
		projectPrPluginId: string;
	}
): {
	projectName: string;
	projectSlug: string;
	projectPrPluginId: string;
} {
	const chosenUrl =
		opts.preferredProto === 'ssh'
			? (cand.ssh_url ?? cand.clone_url ?? '')
			: (cand.clone_url ?? cand.ssh_url ?? '');
	row.git_url = chosenUrl;
	row.default_branch = cand.default_branch || 'main';
	row.slug = deriveSlug(cand.slug) || deriveRepoSlugFromGitUrl(chosenUrl);
	row.slugTouched = false;

	let projectName = opts.projectName;
	let projectSlug = opts.projectSlug;
	if (!projectName.trim()) {
		projectName = cand.slug;
		if (!opts.projectSlugTouched) {
			projectSlug = deriveSlug(cand.slug);
		}
	}

	let projectPrPluginId = opts.projectPrPluginId;
	if (opts.selectedPluginId) {
		if (!projectPrPluginId) {
			projectPrPluginId = opts.selectedPluginId;
			if (!row.prPluginTouched) {
				row.pr_plugin_id = '';
			}
		} else if (!row.prPluginTouched) {
			row.pr_plugin_id =
				opts.selectedPluginId !== projectPrPluginId ? opts.selectedPluginId : '';
		}
	}

	return { projectName, projectSlug, projectPrPluginId };
}

export function buildCreateProjectRequest(
	draft: CreateProjectDraft
): { ok: true; payload: CreateProjectRequest } | { ok: false; error: string } {
	const name = draft.name.trim();
	const slug = draft.slug.trim();
	if (!name) return { ok: false, error: 'Project display name is required.' };
	if (!SAFE_ID_RE.test(slug)) {
		return {
			ok: false,
			error: 'Project slug must be 1–128 ASCII letters, digits, `-`, or `_`.'
		};
	}
	if (draft.repositories.length === 0) {
		return { ok: false, error: 'Add at least one repository.' };
	}

	const memRoot = draft.memory_root.trim();
	if (memRoot && !memRoot.startsWith('/')) {
		return { ok: false, error: 'Memory root path must be an absolute path (starting with `/`).' };
	}

	const seenSlugs = new Set<string>();
	const repositories: CreateRepositoryInput[] = [];

	for (let idx = 0; idx < draft.repositories.length; idx++) {
		const row = draft.repositories[idx];
		const repoSlug = row.slug.trim();
		if (!SAFE_ID_RE.test(repoSlug)) {
			return {
				ok: false,
				error: `Repository #${idx + 1}: slug must be 1–128 ASCII letters, digits, '-', or '_'.`
			};
		}
		if (seenSlugs.has(repoSlug)) {
			return { ok: false, error: `Duplicate repository slug "${repoSlug}".` };
		}
		seenSlugs.add(repoSlug);

		const defaultBranch = row.default_branch.trim();
		if (!defaultBranch) {
			return { ok: false, error: `Repository "${repoSlug}": default branch is required.` };
		}

		let localPath = '';
		let gitUrl: string | null = null;
		if (row.mode === 'local') {
			// P1: Strictly ignore any hidden leftover `row.git_url` when row is in `local` mode!
			localPath = row.local_path.trim();
			if (!localPath || !localPath.startsWith('/')) {
				return {
					ok: false,
					error: `Repository "${repoSlug}": local checkout path must be an absolute path (e.g. /path/to/repo).`
				};
			}
			gitUrl = null;
		} else {
			const remote = row.git_url.trim();
			const urlErr = validateCredentialFreeGitUrlClient(remote);
			if (urlErr) return { ok: false, error: `Repository "${repoSlug}": ${urlErr}` };
			gitUrl = remote;
		}

		const inRepoMemoryPaths = row.in_repo_memory_text
			.split('\n')
			.map((l) => l.trim())
			.filter(Boolean);

		repositories.push({
			slug: repoSlug,
			git_url: gitUrl,
			rel_path: null,
			local_path: localPath,
			default_branch: defaultBranch,
			arch_role: row.arch_role.trim(),
			in_repo_memory_paths: inRepoMemoryPaths,
			delivery_mode: row.delivery_mode,
			pr_plugin_id: row.pr_plugin_id.trim() || undefined
		});
	}

	return {
		ok: true,
		payload: {
			slug,
			name,
			workflow_id: draft.workflow_id.trim() || undefined,
			memory_root: memRoot || null,
			memory_templates: [...(draft.memory_templates ?? [])],
			trust_project_pi: draft.trust_project_pi,
			strict_arch_blocking: draft.strict_arch_blocking,
			default_harness_id: draft.default_harness_id.trim() || null,
			pr_plugin_id: draft.pr_plugin_id.trim() || undefined,
			repositories
		}
	};
}
