import { describe, expect, it } from 'vitest';
import {
	applyAutocompleteSelection,
	buildCreateProjectRequest,
	deriveRepoSlugFromGitUrl,
	deriveRepoSlugFromLocalPath,
	deriveSlug,
	validateCredentialFreeGitUrlClient,
	type CreateProjectDraft,
	type CreateRepoRowDraft
} from './project-create';

function makeRow(overrides: Partial<CreateRepoRowDraft> = {}): CreateRepoRowDraft {
	return {
		uid: 1,
		mode: 'local',
		slug: 'app',
		slugTouched: true,
		local_path: '/workspace/app',
		git_url: '',
		default_branch: 'main',
		arch_role: '',
		delivery_mode: 'auto',
		pr_plugin_id: '',
		prPluginTouched: false,
		in_repo_memory_text: '',
		...overrides
	};
}

describe('project-create helpers', () => {
	it('derives clean slugs from names, git URLs, and local paths', () => {
		expect(deriveSlug('My Cool App!')).toBe('my-cool-app');
		expect(deriveRepoSlugFromGitUrl('git@git.example.org:acme/core-service.git')).toBe(
			'core-service'
		);
		expect(deriveRepoSlugFromGitUrl('https://git.example.org/acme/core-lib/')).toBe(
			'core-lib'
		);
		expect(deriveRepoSlugFromLocalPath('/workspace/my-app/')).toBe('my-app');
	});

	it('enforces daemon/domain URL and slug parity (no creds, no query/fragment, no dotted slugs)', () => {
		expect(validateCredentialFreeGitUrlClient('git@git.example.org:org/repo.git')).toBeNull();
		expect(validateCredentialFreeGitUrlClient('https://git.example.org/org/repo.git')).toBeNull();
		expect(
			validateCredentialFreeGitUrlClient('https://tok_secret@git.example.org/org/repo.git')
		).toMatch(/credential-free/i);
		expect(
			validateCredentialFreeGitUrlClient('ssh://user:pass@git.example.org/org/repo.git')
		).toMatch(/password/i);
		expect(
			validateCredentialFreeGitUrlClient('https://git.example.org/org/repo.git?ref=main')
		).toMatch(/query/i);
		expect(
			validateCredentialFreeGitUrlClient('https://git.example.org/org/repo.git#readme')
		).toMatch(/fragment/i);
		expect(
			validateCredentialFreeGitUrlClient('git@git.example.org:/abs/path/repo.git')
		).toMatch(/relative/i);
		expect(
			validateCredentialFreeGitUrlClient(`https://git.example.org/org/${'a'.repeat(500)}.git`)
		).toMatch(/512/);

		// Daemon allows leading `_` / `-` in safe IDs (`[A-Za-z0-9_-]{1,128}`)
		const leadingUnderscore = buildCreateProjectRequest({
			name: 'Internal',
			slug: '_internal-proj',
			workflow_id: '',
			default_harness_id: '',
			pr_plugin_id: '',
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: false,
			repositories: [makeRow({ slug: '-leading-dash-repo' })]
		});
		expect(leadingUnderscore.ok).toBe(true);

		const dottedProject = buildCreateProjectRequest({
			name: 'Dotted',
			slug: 'my.dotted.proj',
			workflow_id: '',
			default_harness_id: '',
			pr_plugin_id: '',
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: false,
			repositories: [makeRow()]
		});
		expect(dottedProject.ok).toBe(false);

		const dottedRepo = buildCreateProjectRequest({
			name: 'Ok',
			slug: 'ok-proj',
			workflow_id: '',
			default_harness_id: '',
			pr_plugin_id: '',
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: false,
			repositories: [makeRow({ slug: 'api.v2' })]
		});
		expect(dottedRepo.ok).toBe(false);
	});

	it('leaves optional project and repository overrides unset for daemon defaults', () => {
		const built = buildCreateProjectRequest({
			name: 'App',
			slug: 'app',
			workflow_id: '',
			default_harness_id: '',
			pr_plugin_id: '',
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: false,
			repositories: [makeRow({ arch_role: '  ' })]
		});
		expect(built.ok).toBe(true);
		if (!built.ok) return;
		const payload = JSON.parse(JSON.stringify(built.payload));
		expect(payload).toMatchObject({ memory_root: null, memory_templates: [], default_harness_id: null });
		expect(payload).not.toHaveProperty('workflow_id');
		expect(payload).not.toHaveProperty('pr_plugin_id');
		expect(payload.repositories[0]).not.toHaveProperty('pr_plugin_id');
		expect(payload.repositories[0]).toMatchObject({
			arch_role: '',
			git_url: null,
			rel_path: null,
			in_repo_memory_paths: []
		});
	});

	it('builds a valid CreateProjectRequest for mixed local + zero-checkout git_url repos', () => {
		const draft: CreateProjectDraft = {
			name: 'Demo Platform',
			slug: 'demo-platform',
			workflow_id: 'feature-sdlc-v2',
			default_harness_id: 'pi-custom',
			pr_plugin_id: 'pr-primary',
			memory_templates: ['ui-review', 'api'],
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: true,
			repositories: [
				makeRow({
					uid: 1,
					mode: 'local',
					slug: 'api',
					local_path: '/workspace/api',
					arch_role: ' backend ',
					in_repo_memory_text: 'AGENTS.md\ndocs/arch.md'
				}),
				makeRow({
					uid: 2,
					mode: 'git_url',
					slug: 'web',
					local_path: '',
					git_url: 'git@git.example.org:acme/web.git',
					arch_role: 'frontend',
					delivery_mode: 'remote_pr',
					pr_plugin_id: 'pr-work'
				})
			]
		};

		const built = buildCreateProjectRequest(draft);
		expect(built.ok).toBe(true);
		if (!built.ok) return;
		expect(built.payload.workflow_id).toBe('feature-sdlc-v2');
		expect(built.payload.pr_plugin_id).toBe('pr-primary');
		expect(built.payload.memory_templates).toEqual(['ui-review', 'api']);
		expect(built.payload.repositories).toHaveLength(2);
		expect(built.payload.repositories[0].local_path).toBe('/workspace/api');
		expect(built.payload.repositories[0].arch_role).toBe('backend');
		expect(built.payload.repositories[0].git_url).toBeNull();
		expect(built.payload.repositories[0].in_repo_memory_paths).toEqual(['AGENTS.md', 'docs/arch.md']);
		expect(built.payload.repositories[1].local_path).toBe('');
		expect(built.payload.repositories[1].git_url).toBe('git@git.example.org:acme/web.git');
		expect(built.payload.repositories[1].pr_plugin_id).toBe('pr-work');
	});

	it('ignores hidden leftover git_url when switching a row from git_url back to local mode (P1)', () => {
		const built = buildCreateProjectRequest({
			name: 'Switched',
			slug: 'switched',
			workflow_id: '',
			default_harness_id: '',
			pr_plugin_id: '',
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: false,
			repositories: [
				makeRow({
					mode: 'local',
					slug: 'repo-b',
					local_path: '/workspace/repo-b',
					arch_role: '  ',
					// Leftover remote from earlier remote mode (even an invalid one) MUST NOT leak or block!
					git_url: 'https://bad:secret@git.example.org/org/repo-a.git'
				})
			]
		});
		expect(built.ok).toBe(true);
		if (!built.ok) return;
		expect(built.payload.repositories[0].local_path).toBe('/workspace/repo-b');
		expect(built.payload.repositories[0].git_url).toBeNull();
	});

	it('preserves distinct per-repo pr_plugin_id overrides across multi-profile autocomplete (P1)', () => {
		const row1 = makeRow({ uid: 1, mode: 'git_url', slug: '', local_path: '' });
		const row2 = makeRow({ uid: 2, mode: 'git_url', slug: '', local_path: '' });

		const after1 = applyAutocompleteSelection(
			row1,
			{
				full_name: 'org-a/api',
				slug: 'api',
				default_branch: 'main',
				clone_url: 'https://git.example.org/org-a/api.git',
				ssh_url: 'git@git.example.org:org-a/api.git',
				private: false,
				description: null
			},
			{
				selectedPluginId: 'pr-primary',
				preferredProto: 'ssh',
				projectName: '',
				projectSlug: '',
				projectSlugTouched: false,
				projectPrPluginId: ''
			}
		);
		expect(after1.projectPrPluginId).toBe('pr-primary');
		expect(row1.pr_plugin_id).toBe(''); // inherits project default

		const after2 = applyAutocompleteSelection(
			row2,
			{
				full_name: 'work-org/sdk',
				slug: 'sdk',
				default_branch: 'develop',
				clone_url: 'https://git.example.org/work-org/sdk.git',
				ssh_url: 'git@git.example.org:work-org/sdk.git',
				private: true,
				description: null
			},
			{
				selectedPluginId: 'pr-work',
				preferredProto: 'ssh',
				projectName: after1.projectName,
				projectSlug: after1.projectSlug,
				projectSlugTouched: false,
				projectPrPluginId: after1.projectPrPluginId
			}
		);
		expect(after2.projectPrPluginId).toBe('pr-primary');
		expect(row2.pr_plugin_id).toBe('pr-work');
		expect(row2.default_branch).toBe('develop');

		// Manually touched override MUST NEVER be overwritten by autocomplete selection!
		const row3 = makeRow({
			uid: 3,
			mode: 'git_url',
			slug: '',
			local_path: '',
			pr_plugin_id: 'pr-custom-manual',
			prPluginTouched: true
		});
		applyAutocompleteSelection(
			row3,
			{
				full_name: 'work-org/tools',
				slug: 'tools',
				default_branch: 'main',
				clone_url: 'https://git.example.org/work-org/tools.git',
				ssh_url: 'git@git.example.org:work-org/tools.git',
				private: true,
				description: null
			},
			{
				selectedPluginId: 'pr-work',
				preferredProto: 'ssh',
				projectName: after2.projectName,
				projectSlug: after2.projectSlug,
				projectSlugTouched: false,
				projectPrPluginId: after2.projectPrPluginId
			}
		);
		expect(row3.pr_plugin_id).toBe('pr-custom-manual');
	});

	it('rejects duplicate repository slugs and relative local paths', () => {
		const relRes = buildCreateProjectRequest({
			name: 'Rel',
			slug: 'rel-proj',
			workflow_id: '',
			default_harness_id: '',
			pr_plugin_id: '',
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: false,
			repositories: [makeRow({ local_path: 'relative/path' })]
		});
		expect(relRes.ok).toBe(false);
		if (!relRes.ok) expect(relRes.error).toMatch(/absolute path/i);

		const dupRes = buildCreateProjectRequest({
			name: 'Dup',
			slug: 'dup-proj',
			workflow_id: '',
			default_harness_id: '',
			pr_plugin_id: '',
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: false,
			repositories: [
				makeRow({ uid: 1, slug: 'shared', local_path: '/workspace/a' }),
				makeRow({ uid: 2, slug: 'shared', local_path: '/workspace/b' })
			]
		});
		expect(dupRes.ok).toBe(false);
		if (!dupRes.ok) expect(dupRes.error).toMatch(/duplicate repository slug/i);
	});
});
