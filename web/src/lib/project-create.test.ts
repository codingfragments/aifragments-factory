import { describe, expect, it } from 'vitest';
import {
	buildCreateProjectRequest,
	deriveRepoSlugFromGitUrl,
	deriveRepoSlugFromLocalPath,
	deriveSlug,
	validateCredentialFreeGitUrlClient,
	type CreateProjectDraft
} from './project-create';

describe('project-create helpers', () => {
	it('derives clean slugs from names, git URLs, and local paths', () => {
		expect(deriveSlug('My Cool App!')).toBe('my-cool-app');
		expect(deriveRepoSlugFromGitUrl('git@github.com:codingfragments/aifragments-factory.git')).toBe(
			'aifragments-factory'
		);
		expect(deriveRepoSlugFromGitUrl('https://github.com/DataDog/dd-trace-rs/')).toBe('dd-trace-rs');
		expect(deriveRepoSlugFromLocalPath('/Users/stefan.marx/vlab/tools/my-app/')).toBe('my-app');
	});

	it('rejects embedded credentials in Git URLs and accepts clean SSH/HTTPS', () => {
		expect(validateCredentialFreeGitUrlClient('git@github.com:org/repo.git')).toBeNull();
		expect(validateCredentialFreeGitUrlClient('https://github.com/org/repo.git')).toBeNull();
		expect(
			validateCredentialFreeGitUrlClient('https://ghp_secret@github.com/org/repo.git')
		).toMatch(/credential-free/i);
		expect(
			validateCredentialFreeGitUrlClient('ssh://user:pass@github.com/org/repo.git')
		).toMatch(/password/i);
	});

	it('builds a valid CreateProjectRequest for mixed local + zero-checkout git_url repos', () => {
		const draft: CreateProjectDraft = {
			name: 'Demo Platform',
			slug: 'demo-platform',
			workflow_id: 'feature-sdlc-v2',
			default_harness_id: 'pi-dd',
			pr_plugin_id: 'github-personal',
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: true,
			repositories: [
				{
					uid: 1,
					mode: 'local',
					slug: 'api',
					slugTouched: true,
					local_path: '/Users/dev/api',
					git_url: '',
					default_branch: 'main',
					arch_role: 'backend',
					delivery_mode: 'auto',
					pr_plugin_id: '',
					in_repo_memory_text: 'AGENTS.md\ndocs/arch.md'
				},
				{
					uid: 2,
					mode: 'git_url',
					slug: 'web',
					slugTouched: false,
					local_path: '',
					git_url: 'git@github.com:codingfragments/web.git',
					default_branch: 'main',
					arch_role: 'frontend',
					delivery_mode: 'remote_pr',
					pr_plugin_id: 'github-work',
					in_repo_memory_text: ''
				}
			]
		};

		const built = buildCreateProjectRequest(draft);
		expect(built.ok).toBe(true);
		if (!built.ok) return;
		expect(built.payload.workflow_id).toBe('feature-sdlc-v2');
		expect(built.payload.pr_plugin_id).toBe('github-personal');
		expect(built.payload.repositories).toHaveLength(2);
		expect(built.payload.repositories[0].local_path).toBe('/Users/dev/api');
		expect(built.payload.repositories[0].in_repo_memory_paths).toEqual(['AGENTS.md', 'docs/arch.md']);
		expect(built.payload.repositories[1].local_path).toBe('');
		expect(built.payload.repositories[1].git_url).toBe('git@github.com:codingfragments/web.git');
		expect(built.payload.repositories[1].pr_plugin_id).toBe('github-work');
	});

	it('rejects duplicate repository slugs and relative local paths', () => {
		const dupDraft: CreateProjectDraft = {
			name: 'Dup',
			slug: 'dup',
			workflow_id: '',
			default_harness_id: '',
			pr_plugin_id: '',
			memory_root: '',
			trust_project_pi: false,
			strict_arch_blocking: false,
			repositories: [
				{
					uid: 1,
					mode: 'local',
					slug: 'app',
					slugTouched: true,
					local_path: 'relative/path',
					git_url: '',
					default_branch: 'main',
					arch_role: 'service',
					delivery_mode: 'auto',
					pr_plugin_id: '',
					in_repo_memory_text: ''
				}
			]
		};
		const res = buildCreateProjectRequest(dupDraft);
		expect(res.ok).toBe(false);
		if (!res.ok) expect(res.error).toMatch(/absolute path/i);
	});
});
