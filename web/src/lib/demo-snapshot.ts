import builtinWorkflowsJson from './generated/builtin-workflows.json';
import type { FactorySnapshot, HarnessCatalogSnapshot, HarnessEvent, WorkflowSpecV2 } from './generated';

const BASE = 1_760_000_000_000;

/**
 * Deterministic standalone Static Demo Mode fixture implementing the exact `ts-rs`
 * `FactorySnapshot` contract generated from Rust `factory-domain`.
 *
 * Powers interactive onboarding, zero-token demos, and deterministic Vitest tests.
 */
export function createStaticDemoSnapshot(): FactorySnapshot {
	return {
		demo_mode: true,
		default_harness_id: 'pi-plain',
		default_work_root: '~/.aifragments-factory/work',
		projects: [
			{
				id: 'proj-factory',
				slug: 'aifragments-factory',
				name: 'aifragments-factory',
				workflow_id: 'default-sdlc-v1',
				memory_root: '~/.aifragments-factory/memory',
				trust_project_pi: false,
				trust_project_workflows: false,
				strict_arch_blocking: false,
				pr_auto_reply: true,
				default_harness_id: null,
				pr_plugin_id: null,
				workflow_param_defaults: {},
				tracker_link: null,
				memory_templates: ['ui-review'],
				created_at_ms: BASE
			},
			{
				id: 'proj-atlas',
				slug: 'atlas-commerce',
				name: 'Atlas Commerce (Multi-Repo)',
				workflow_id: 'default-sdlc-v1',
				memory_root: '~/.aifragments-factory/memory',
				trust_project_pi: false,
				trust_project_workflows: false,
				strict_arch_blocking: false,
				pr_auto_reply: true,
				default_harness_id: null,
				pr_plugin_id: null,
				workflow_param_defaults: {},
				tracker_link: null,
				memory_templates: [],
				created_at_ms: BASE + 1_000
			}
		],
		repositories: [
			{
				id: 'repo-factory',
				project_id: 'proj-factory',
				slug: 'aifragments-factory',
				git_url: 'https://github.com/codingfragments/aifragments-factory.git',
				rel_path: 'aifragments-factory',
				local_path: '/workspace/aifragments-factory',
				default_branch: 'main',
				arch_role: 'monorepo-core',
				in_repo_memory_paths: [],
				approval_policy: 'allow_green_without_review_rule',
				delivery_mode: 'auto',
				pr_plugin_id: null
			},
			{
				id: 'repo-atlas-api',
				project_id: 'proj-atlas',
				slug: 'api',
				git_url: 'git@github.com:atlas-commerce/api.git',
				rel_path: 'api',
				local_path: '/workspace/atlas/api',
				default_branch: 'main',
				arch_role: 'backend-api',
				in_repo_memory_paths: [],
				approval_policy: 'allow_green_without_review_rule',
				delivery_mode: 'auto',
				pr_plugin_id: null
			},
			{
				id: 'repo-atlas-sdk',
				project_id: 'proj-atlas',
				slug: 'sdk',
				git_url: 'git@github.com:atlas-commerce/sdk.git',
				rel_path: 'sdk',
				local_path: '/workspace/atlas/sdk',
				default_branch: 'main',
				arch_role: 'client-sdk',
				in_repo_memory_paths: [],
				approval_policy: 'allow_green_without_review_rule',
				delivery_mode: 'auto',
				pr_plugin_id: null
			},
			{
				id: 'repo-atlas-web',
				project_id: 'proj-atlas',
				slug: 'web',
				git_url: 'git@github.com:atlas-commerce/web.git',
				rel_path: 'web',
				local_path: '/workspace/atlas/web',
				default_branch: 'main',
				arch_role: 'frontend-web',
				in_repo_memory_paths: [],
				approval_policy: 'allow_green_without_review_rule',
				delivery_mode: 'auto',
				pr_plugin_id: null
			}
		],
		nodes: [
			{
				id: 'local',
				label: 'Local MacBook (M1 Single-Node)',
				transport_kind: 'local',
				mux_kind: 'rex',
				ssh_host: null,
				work_root: '~/.aifragments-factory/work',
				projects_root: null,
				max_concurrent_stages: null,
				provided_harnesses: ['pi-plain'],
				health: {
					status: 'online',
					message: 'Rex server connected; pi 1.8.0 ready',
					git_available: true,
					mux_available: true,
					harness_available: true,
					checked_at_ms: BASE + 50_000
				}
			},
			{
				id: 'devbox-eu-1',
				label: 'Remote VPC Devbox (M2 One-Way SSH Hint)',
				transport_kind: 'ssh',
				mux_kind: 'rex',
				ssh_host: 'ssh://devbox-eu-1',
				work_root: '/home/dev/.aifragments-factory/work',
				projects_root: '/home/dev/projects',
				max_concurrent_stages: 4,
				provided_harnesses: ['pi-plain', 'codex-cli'],
				health: {
					status: 'offline',
					message: 'Configured for M2 outbound SSH fleet',
					git_available: true,
					mux_available: true,
					harness_available: true,
					checked_at_ms: BASE + 10_000
				}
			}
		],
		node_groups: [],
		requirements: [
			{
				id: 'req-atlas-checkout',
				project_id: 'proj-atlas',
				slug: 'idempotent-checkout',
				title: 'Add idempotency keys across Checkout API, SDK, and Web',
				description:
					'Introduce Idempotency-Key header validation in API, typed retries in SDK, and checkout button guard in Web.',
				target_repo_ids: ['repo-atlas-api', 'repo-atlas-sdk', 'repo-atlas-web'],
				workflow_family: 'feature-sdlc',
				status: 'waiting_for_human',
				external_ref: null,
				work_kind: 'story',
				priority: 'normal',
				labels: [],
				preferred_workflow_id: null,
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 2_000
			},
			{
				id: 'req-m2-ssh',
				project_id: 'proj-factory',
				slug: 'ssh-transport',
				title: 'Implement one-way SshTransport with multiplexed host watcher',
				description: 'Coordinator-initiated ControlMaster SSH transport with zero inbound ports.',
				target_repo_ids: ['repo-factory'],
				workflow_family: 'feature-sdlc',
				status: 'waiting_for_human',
				external_ref: null,
				work_kind: 'story',
				priority: 'normal',
				labels: [],
				preferred_workflow_id: null,
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 12_000
			},
			{
				id: 'req-m2-herder',
				project_id: 'proj-factory',
				slug: 'herder-adapter',
				title: 'Add HerderAdapter fallback behind MultiplexerAdapter',
				description: 'Implement the 7-primitive fallback contract for non-Rex worker nodes.',
				target_repo_ids: ['repo-factory'],
				workflow_family: 'feature-sdlc',
				status: 'waiting_for_human',
				external_ref: null,
				work_kind: 'feature',
				priority: 'normal',
				labels: [],
				preferred_workflow_id: null,
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 20_000
			},
			{
				id: 'req-m2-plugins',
				project_id: 'proj-factory',
				slug: 'plugin-sdk-rpc',
				title: 'Design JSON-RPC 2.0 stdio Plugin Host & capability sandbox',
				description: 'Out-of-process vendor-neutral plugin boundary for Compute, VCS, CLI & Telemetry.',
				target_repo_ids: ['repo-factory'],
				workflow_family: 'feature-sdlc',
				status: 'waiting_for_human',
				external_ref: null,
				work_kind: 'spike',
				priority: 'normal',
				labels: [],
				preferred_workflow_id: null,
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 22_000
			},
			{
				id: 'req-m1b-tui',
				project_id: 'proj-factory',
				slug: 'ratatui-cockpit',
				title: 'Build Ratatui status cockpit with one-key Rex focus jump',
				description: 'Fast terminal board for active runs, approvals, and instant Rex takeover.',
				target_repo_ids: ['repo-factory'],
				workflow_family: 'feature-sdlc',
				status: 'active',
				external_ref: null,
				work_kind: 'feature',
				priority: 'normal',
				labels: [],
				preferred_workflow_id: null,
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 25_000
			},
			{
				id: 'req-atlas-stacked-v2',
				project_id: 'proj-atlas',
				slug: 'stacked-gateway-v2',
				title: 'Migrate Payment Gateway to v2 across API → SDK → Web (Stacked PRs)',
				description:
					'Demonstrates Workflow v2 Plan v1→v2 replanning, 3 stacked Changes, conflict resolution with merge-verifier, external PR sensor wait, and HumanStageDecision signoff.',
				target_repo_ids: ['repo-atlas-api', 'repo-atlas-sdk', 'repo-atlas-web'],
				workflow_family: 'refactor-stacked',
				status: 'waiting_for_human',
				external_ref: null,
				work_kind: 'refactor',
				priority: 'high',
				labels: ['stacked-pr'],
				preferred_workflow_id: 'refactor-stacked-v2',
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 30_000
			},
			{
				id: 'req-m0-domain',
				project_id: 'proj-factory',
				slug: 'domain-store-spine',
				title: 'Scaffold Rust workspace, factory-domain ts-rs contracts & SQLite store',
				description: 'M0 PR 1 foundation crates and generated TypeScript contracts.',
				target_repo_ids: ['repo-factory'],
				workflow_family: 'feature-sdlc',
				status: 'completed',
				external_ref: null,
				work_kind: 'improvement',
				priority: 'normal',
				labels: [],
				preferred_workflow_id: null,
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 5_000
			},
			{
				id: 'req-atlas-queued-intake',
				project_id: 'proj-atlas',
				slug: 'webhook-retry-backoff',
				title: 'Add exponential backoff and dead-letter alerting for Stripe webhooks',
				description:
					'Queued backlog item ready for operator triage and editing before starting a pipeline.',
				target_repo_ids: [],
				workflow_family: 'feature-sdlc',
				status: 'queued',
				external_ref: null,
				work_kind: 'feature',
				priority: 'high',
				labels: ['billing', 'reliability, p1'],
				preferred_workflow_id: null,
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 35_000
			},
			{
				id: 'req-atlas-timeout',
				project_id: 'proj-atlas',
				slug: 'checkout-timeout',
				title: 'Investigate checkout timeouts',
				description: 'Review slow payment callbacks.',
				target_repo_ids: ['repo-atlas-api'],
				workflow_family: 'feature-sdlc',
				status: 'queued',
				external_ref: {
					source_plugin: 'demo-tracker',
					external_id: '18',
					external_key: 'AT-18',
					external_url: 'https://example.org/issues/18'
				},
				work_kind: 'bug',
				priority: 'urgent',
				labels: ['billing'],
				preferred_workflow_id: 'bugfix-fast-v2',
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 36_000
			},
			{
				id: 'req-atlas-legacy',
				project_id: 'proj-atlas',
				slug: 'legacy-export',
				title: 'Restore legacy export',
				description: 'Superseded by reporting API.',
				target_repo_ids: ['repo-atlas-web'],
				workflow_family: 'feature-sdlc',
				status: 'archived',
				external_ref: null,
				work_kind: 'feature',
				priority: 'low',
				labels: ['reporting'],
				preferred_workflow_id: null,
				preferred_workflow_params: {},
				preferred_harness_id: null,
				ephemeral: false,
				external_metadata_json: null,
				created_at_ms: BASE + 37_000
			}
		],
		runs: [
			{
				id: 'run-atlas-checkout',
				requirement_id: 'req-atlas-checkout',
				workflow_id: 'default-sdlc-v1',
				ephemeral: false,
				workflow_yaml: 'id: default-sdlc-v1\n',
				workflow_params: {},
		pinned_delivery_modes: {},
				auto_merge_when_green: false,
				harness_id: 'pi-plain',
				node_id: 'local',
				node_group_id: null,
				status: 'waiting_for_human',
				current_stage: 'review',
				workspace: {
					root: '/work/atlas/req-atlas-checkout',
					active_cwd: '/work/atlas/req-atlas-checkout',
					repos: [
						{
							repo_id: 'repo-atlas-api',
							slug: 'api',
							path: '/work/atlas/req-atlas-checkout/repos/api',
							branch: 'factory/idempotent-checkout',
							base_ref: 'main'
						},
						{
							repo_id: 'repo-atlas-sdk',
							slug: 'sdk',
							path: '/work/atlas/req-atlas-checkout/repos/sdk',
							branch: 'factory/idempotent-checkout',
							base_ref: 'main'
						},
						{
							repo_id: 'repo-atlas-web',
							slug: 'web',
							path: '/work/atlas/req-atlas-checkout/repos/web',
							branch: 'factory/idempotent-checkout',
							base_ref: 'main'
						}
					]
				},
				workspace_materialized: true,
				pr_set: [
					{
						repo_id: 'repo-atlas-api',
						repo_slug: 'api',
						branch: 'factory/idempotent-checkout',
						pr_number: null,
						url: null,
						state: 'draft',
						merge_order: 1
					},
					{
						repo_id: 'repo-atlas-sdk',
						repo_slug: 'sdk',
						branch: 'factory/idempotent-checkout',
						pr_number: null,
						url: null,
						state: 'draft',
						merge_order: 2
					},
					{
						repo_id: 'repo-atlas-web',
						repo_slug: 'web',
						branch: 'factory/idempotent-checkout',
						pr_number: null,
						url: null,
						state: 'draft',
						merge_order: 3
					}
				],
				created_at_ms: BASE + 2_100,
				updated_at_ms: BASE + 48_000
			},
			{
				id: 'run-m2-ssh',
				requirement_id: 'req-m2-ssh',
				workflow_id: 'default-sdlc-v1',
				ephemeral: false,
				workflow_yaml: 'id: default-sdlc-v1\n',
				workflow_params: {},
		pinned_delivery_modes: {},
				auto_merge_when_green: false,
				harness_id: 'pi-plain',
				node_id: 'local',
				node_group_id: null,
				status: 'waiting_for_human',
				current_stage: 'plan',
				workspace: {
					root: '/work/proj-factory/req-m2-ssh',
					active_cwd: '/work/proj-factory/req-m2-ssh/repos/aifragments-factory',
					repos: [
						{
							repo_id: 'repo-factory',
							slug: 'aifragments-factory',
							path: '/work/proj-factory/req-m2-ssh/repos/aifragments-factory',
							branch: 'factory/ssh-transport',
							base_ref: 'main'
						}
					]
				},
				workspace_materialized: true,
				pr_set: [],
				created_at_ms: BASE + 12_000,
				updated_at_ms: BASE + 46_000
			},
			{
				id: 'run-m2-herder',
				requirement_id: 'req-m2-herder',
				workflow_id: 'default-sdlc-v1',
				ephemeral: false,
				workflow_yaml: 'id: default-sdlc-v1\n',
				workflow_params: {},
		pinned_delivery_modes: {},
				auto_merge_when_green: false,
				harness_id: 'pi-plain',
				node_id: 'local',
				node_group_id: null,
				status: 'waiting_for_human',
				current_stage: 'discover',
				workspace: {
					root: '/work/proj-factory/req-m2-herder',
					active_cwd: '/work/proj-factory/req-m2-herder/repos/aifragments-factory',
					repos: [
						{
							repo_id: 'repo-factory',
							slug: 'aifragments-factory',
							path: '/work/proj-factory/req-m2-herder/repos/aifragments-factory',
							branch: 'factory/herder-adapter',
							base_ref: 'main'
						}
					]
				},
				workspace_materialized: true,
				pr_set: [],
				created_at_ms: BASE + 20_000,
				updated_at_ms: BASE + 45_000
			},
			{
				id: 'run-m2-plugins',
				requirement_id: 'req-m2-plugins',
				workflow_id: 'default-sdlc-v1',
				ephemeral: false,
				workflow_yaml: 'id: default-sdlc-v1\n',
				workflow_params: {},
		pinned_delivery_modes: {},
				auto_merge_when_green: false,
				harness_id: 'pi-plain',
				node_id: 'local',
				node_group_id: null,
				status: 'waiting_for_human',
				current_stage: 'plan',
				workspace: {
					root: '/work/proj-factory/req-m2-plugins',
					active_cwd: '/work/proj-factory/req-m2-plugins/repos/aifragments-factory',
					repos: [
						{
							repo_id: 'repo-factory',
							slug: 'aifragments-factory',
							path: '/work/proj-factory/req-m2-plugins/repos/aifragments-factory',
							branch: 'factory/plugin-sdk-rpc',
							base_ref: 'main'
						}
					]
				},
				workspace_materialized: true,
				pr_set: [],
				created_at_ms: BASE + 22_000,
				updated_at_ms: BASE + 45_500
			},
			{
				id: 'run-m1b-tui',
				requirement_id: 'req-m1b-tui',
				workflow_id: 'default-sdlc-v1',
				ephemeral: false,
				workflow_yaml: 'id: default-sdlc-v1\n',
				workflow_params: {},
		pinned_delivery_modes: {},
				auto_merge_when_green: false,
				harness_id: 'pi-plain',
				node_id: 'local',
				node_group_id: null,
				status: 'paused_for_takeover',
				current_stage: 'implement',
				workspace: {
					root: '/work/proj-factory/req-m1b-tui',
					active_cwd: '/work/proj-factory/req-m1b-tui/repos/aifragments-factory',
					repos: [
						{
							repo_id: 'repo-factory',
							slug: 'aifragments-factory',
							path: '/work/proj-factory/req-m1b-tui/repos/aifragments-factory',
							branch: 'factory/ratatui-cockpit',
							base_ref: 'main'
						}
					]
				},
				workspace_materialized: true,
				pr_set: [],
				created_at_ms: BASE + 25_000,
				updated_at_ms: BASE + 44_000
			},
			{
				id: 'run-m0-domain',
				archived_at_ms: BASE + 55_000,
				requirement_id: 'req-m0-domain',
				workflow_id: 'default-sdlc-v1',
				ephemeral: false,
				workflow_yaml: 'id: default-sdlc-v1\n',
				workflow_params: {},
		pinned_delivery_modes: {},
				auto_merge_when_green: false,
				harness_id: 'pi-plain',
				node_id: 'local',
				node_group_id: null,
				status: 'completed',
				current_stage: 'pr_deploy',
				workspace: {
					root: '/work/proj-factory/req-m0-domain',
					active_cwd: '/work/proj-factory/req-m0-domain/repos/aifragments-factory',
					repos: [
						{
							repo_id: 'repo-factory',
							slug: 'aifragments-factory',
							path: '/work/proj-factory/req-m0-domain/repos/aifragments-factory',
							branch: 'factory/domain-store-spine',
							base_ref: 'main'
						}
					]
				},
				workspace_materialized: true,
				pr_set: [],
				created_at_ms: BASE + 5_000,
				updated_at_ms: BASE + 10_000
			},
			{
				id: 'run-atlas-stacked-v2',
				requirement_id: 'req-atlas-stacked-v2',
				workflow_id: 'refactor-stacked-v2',
				ephemeral: false,
				workflow_yaml: 'id: refactor-stacked-v2\nversion: 2\nworkflow_family: refactor-stacked\n',
				workflow_params: {},
		pinned_delivery_modes: {},
				auto_merge_when_green: false,
				harness_id: 'pi-plain',
				node_id: 'local',
				node_group_id: null,
				status: 'waiting_for_human',
				current_stage: 'pr_signoff',
				workspace: {
					root: '/work/atlas/req-atlas-stacked-v2',
					active_cwd: '/work/atlas/req-atlas-stacked-v2',
					repos: [
						{
							repo_id: 'repo-atlas-api',
							slug: 'api',
							path: '/work/atlas/req-atlas-stacked-v2/repos/api',
							branch: 'factory/stacked-gw-api',
							base_ref: 'main'
						},
						{
							repo_id: 'repo-atlas-sdk',
							slug: 'sdk',
							path: '/work/atlas/req-atlas-stacked-v2/repos/sdk',
							branch: 'factory/stacked-gw-sdk',
							base_ref: 'main'
						},
						{
							repo_id: 'repo-atlas-web',
							slug: 'web',
							path: '/work/atlas/req-atlas-stacked-v2/repos/web',
							branch: 'factory/stacked-gw-web',
							base_ref: 'main'
						}
					]
				},
				workspace_materialized: true,
				pr_set: [],
				created_at_ms: BASE + 30_100,
				updated_at_ms: BASE + 62_000
			}
		],
		plans: [
			{
				id: 'plan-atlas-gw-v1',
				run_id: 'run-atlas-stacked-v2',
				version: 1,
				implicit: false,
				status: 'superseded',
				summary: 'Initial 2-change payment gateway migration (superseded after SDK contract split)',
				plan_yaml:
					'plan_version: 1\nsummary: Initial 2-change payment gateway migration\nchanges:\n  - id: ch-01-gateway-api\n    title: Payment Gateway v2 API endpoints\n    target_repos: [repo-atlas-api]\n    depends_on: []\n  - id: ch-02-gateway-client\n    title: Combined SDK & Web migration\n    target_repos: [repo-atlas-sdk, repo-atlas-web]\n    depends_on: [ch-01-gateway-api]\n',
				delivery_override_json: null,
				created_at_ms: BASE + 34_000,
				approved_at_ms: BASE + 35_000
			},
			{
				id: 'plan-atlas-gw-v2',
				run_id: 'run-atlas-stacked-v2',
				version: 2,
				implicit: false,
				status: 'active',
				summary: '3-change stacked gateway migration freezing merged API change',
				plan_yaml:
					'plan_version: 2\nsummary: 3-change stacked gateway migration freezing merged API change\nchanges:\n  - id: ch-01-gateway-api\n    title: Payment Gateway v2 API endpoints (merged)\n    target_repos: [repo-atlas-api]\n    depends_on: []\n  - id: ch-02-gateway-sdk\n    title: Typed Gateway v2 SDK client & retry adapter\n    target_repos: [repo-atlas-sdk]\n    depends_on: [ch-01-gateway-api]\n  - id: ch-03-gateway-web\n    title: Checkout UI Gateway v2 wiring & SDK export hook\n    target_repos: [repo-atlas-sdk, repo-atlas-web]\n    depends_on: [ch-02-gateway-sdk]\n',
				delivery_override_json: null,
				created_at_ms: BASE + 41_000,
				approved_at_ms: BASE + 42_000
			}
		],
		changes: [
			{
				id: 'ch-gw-v1-api',
				run_id: 'run-atlas-stacked-v2',
				plan_id: 'plan-atlas-gw-v1',
				slug: 'ch-01-gateway-api',
				title: 'Payment Gateway v2 API endpoints',
				target_repos: ['repo-atlas-api'],
				depends_on: [],
				acceptance_criteria: ['POST /v2/payments idempotent', 'OpenAPI schema updated'],
				workspace: {
					root: '/work/atlas/ch-gw-v1-api',
					active_cwd: '/work/atlas/ch-gw-v1-api/repos/api',
					repos: [
						{
							repo_id: 'repo-atlas-api',
							slug: 'api',
							path: '/work/atlas/ch-gw-v1-api/repos/api',
							branch: 'factory/gw-ch01-a1b2c3',
							base_ref: 'main'
						}
					]
				},
				branch_strategy: 'stacked',
				status: 'merged',
				current_stage: 'merge',
				review_cycle_count: 1,
				created_at_ms: BASE + 35_100,
				updated_at_ms: BASE + 40_000,
				merged_at_ms: BASE + 40_000
			},
			{
				id: 'ch-gw-v1-client',
				run_id: 'run-atlas-stacked-v2',
				plan_id: 'plan-atlas-gw-v1',
				slug: 'ch-02-gateway-client',
				title: 'Combined SDK & Web migration',
				target_repos: ['repo-atlas-sdk', 'repo-atlas-web'],
				depends_on: ['ch-01-gateway-api'],
				acceptance_criteria: [],
				workspace: {
					root: '/work/atlas/ch-gw-v1-client',
					active_cwd: '/work/atlas/ch-gw-v1-client',
					repos: [
						{
							repo_id: 'repo-atlas-sdk',
							slug: 'sdk',
							path: '/work/atlas/ch-gw-v1-client/repos/sdk',
							branch: 'factory/gw-ch02-old',
							base_ref: 'main'
						}
					]
				},
				branch_strategy: 'stacked',
				status: 'superseded',
				current_stage: 'implement',
				review_cycle_count: 0,
				created_at_ms: BASE + 35_200,
				updated_at_ms: BASE + 41_000,
				merged_at_ms: null
			},
			{
				id: 'ch-gw-v2-api',
				run_id: 'run-atlas-stacked-v2',
				plan_id: 'plan-atlas-gw-v2',
				slug: 'ch-01-gateway-api',
				title: 'Payment Gateway v2 API endpoints (merged)',
				target_repos: ['repo-atlas-api'],
				depends_on: [],
				acceptance_criteria: ['POST /v2/payments idempotent', 'OpenAPI schema updated'],
				workspace: {
					root: '/work/atlas/ch-gw-v1-api',
					active_cwd: '/work/atlas/ch-gw-v1-api/repos/api',
					repos: [
						{
							repo_id: 'repo-atlas-api',
							slug: 'api',
							path: '/work/atlas/ch-gw-v1-api/repos/api',
							branch: 'factory/gw-ch01-a1b2c3',
							base_ref: 'main'
						}
					]
				},
				branch_strategy: 'stacked',
				status: 'merged',
				current_stage: 'merge',
				review_cycle_count: 1,
				created_at_ms: BASE + 42_000,
				updated_at_ms: BASE + 42_000,
				merged_at_ms: BASE + 40_000
			},
			{
				id: 'ch-gw-v2-sdk',
				run_id: 'run-atlas-stacked-v2',
				plan_id: 'plan-atlas-gw-v2',
				slug: 'ch-02-gateway-sdk',
				title: 'Typed Gateway v2 SDK client & retry adapter',
				target_repos: ['repo-atlas-sdk'],
				depends_on: ['ch-01-gateway-api'],
				acceptance_criteria: ['Zero breaking v1 exports', 'Retry backoff tests green'],
				workspace: {
					root: '/work/atlas/ch-gw-v2-sdk',
					active_cwd: '/work/atlas/ch-gw-v2-sdk/repos/sdk',
					repos: [
						{
							repo_id: 'repo-atlas-sdk',
							slug: 'sdk',
							path: '/work/atlas/ch-gw-v2-sdk/repos/sdk',
							branch: 'factory/gw-ch02-sdk-d4e5f6',
							base_ref: 'main'
						}
					]
				},
				branch_strategy: 'stacked',
				status: 'waiting_for_external',
				current_stage: 'pr_review_wait',
				review_cycle_count: 2,
				created_at_ms: BASE + 42_100,
				updated_at_ms: BASE + 58_000,
				merged_at_ms: null
			},
			{
				id: 'ch-gw-v2-web',
				run_id: 'run-atlas-stacked-v2',
				plan_id: 'plan-atlas-gw-v2',
				slug: 'ch-03-gateway-web',
				title: 'Checkout UI Gateway v2 wiring & SDK export hook',
				target_repos: ['repo-atlas-sdk', 'repo-atlas-web'],
				depends_on: ['ch-02-gateway-sdk'],
				acceptance_criteria: ['Playwright checkout happy path', 'Accessible error banner'],
				workspace: {
					root: '/work/atlas/ch-gw-v2-web',
					active_cwd: '/work/atlas/ch-gw-v2-web/repos/web',
					repos: [
						{
							repo_id: 'repo-atlas-sdk',
							slug: 'sdk',
							path: '/work/atlas/ch-gw-v2-web/repos/sdk',
							branch: 'factory/gw-ch03-web-7a8b9c',
							base_ref: 'factory/gw-ch02-sdk-d4e5f6'
						},
						{
							repo_id: 'repo-atlas-web',
							slug: 'web',
							path: '/work/atlas/ch-gw-v2-web/repos/web',
							branch: 'factory/gw-ch03-web-7a8b9c',
							base_ref: 'main'
						}
					]
				},
				branch_strategy: 'stacked',
				status: 'waiting_for_human',
				current_stage: 'pr_signoff',
				review_cycle_count: 1,
				created_at_ms: BASE + 42_200,
				updated_at_ms: BASE + 62_000,
				merged_at_ms: null
			}
		],
		change_repo_prs: [
			{
				id: 'pr-gw-api',
				run_id: 'run-atlas-stacked-v2',
				plan_id: 'plan-atlas-gw-v2',
				change_id: 'ch-gw-v2-api',
				repo_id: 'repo-atlas-api',
				repo_slug: 'api',
				delivery_mode: 'remote_pr',
				branch: 'factory/gw-ch01-a1b2c3',
				base_branch: 'main',
				merge_order: 0,
				pr_number: 101,
				pr_url: 'https://github.com/atlas-commerce/api/pull/101',
				pr_title: 'feat(api): add idempotent payment intent gateway endpoint',
				checks_summary: { passed: 5, failed: 0, pending: 0, total: 5 },
				mergeable_state: null,
				last_polled_at_ms: BASE + 40_000,
				last_poll_error: null,
				expected_head_sha: '9f8e7d6c5b4a32109f8e7d6c5b4a32109f8e7d6c',
				remote_head_sha: '9f8e7d6c5b4a32109f8e7d6c5b4a32109f8e7d6c',
				pre_push_remote_sha: null,
				pending_push_head_sha: null,
				parent_change_id: null,
				branch_point_sha: null,
				restack_state: 'idle',
				merge_commit_sha: 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678',
				state: 'merged',
				cursor_json: '{}',
				hidden_at_ms: null,
				updated_at_ms: BASE + 40_000
			},
			{
				id: 'pr-gw-sdk',
				run_id: 'run-atlas-stacked-v2',
				plan_id: 'plan-atlas-gw-v2',
				change_id: 'ch-gw-v2-sdk',
				repo_id: 'repo-atlas-sdk',
				repo_slug: 'sdk',
				delivery_mode: 'remote_pr',
				branch: 'factory/gw-ch02-sdk-d4e5f6',
				base_branch: 'main',
				merge_order: 1,
				pr_number: 102,
				pr_url: 'https://github.com/atlas-commerce/sdk/pull/102',
				pr_title: 'feat(sdk): expose typed payment gateway client with retries',
				checks_summary: { passed: 4, failed: 0, pending: 0, total: 4 },
				mergeable_state: null,
				last_polled_at_ms: BASE + 58_000,
				last_poll_error: null,
				expected_head_sha: '4c3b2a109f8e7d6c5b4a32109f8e7d6c5b4a3210',
				remote_head_sha: '4c3b2a109f8e7d6c5b4a32109f8e7d6c5b4a3210',
				pre_push_remote_sha: null,
				pending_push_head_sha: null,
				parent_change_id: null,
				branch_point_sha: 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678',
				restack_state: 'idle',
				merge_commit_sha: null,
				state: 'open',
				cursor_json: '{"poll_interval_secs":90}',
				hidden_at_ms: null,
				updated_at_ms: BASE + 58_000
			},
			{
				id: 'pr-gw-web-sdk',
				run_id: 'run-atlas-stacked-v2',
				plan_id: 'plan-atlas-gw-v2',
				change_id: 'ch-gw-v2-web',
				repo_id: 'repo-atlas-sdk',
				repo_slug: 'sdk',
				delivery_mode: 'remote_pr',
				branch: 'factory/gw-ch03-web-7a8b9c',
				base_branch: 'factory/gw-ch02-sdk-d4e5f6',
				merge_order: 1,
				pr_number: null,
				pr_url: null,
				pr_title: null,
				checks_summary: null,
				mergeable_state: null,
				last_polled_at_ms: null,
				last_poll_error: null,
				expected_head_sha: null,
				remote_head_sha: null,
				pre_push_remote_sha: null,
				pending_push_head_sha: null,
				parent_change_id: 'ch-gw-v2-sdk',
				branch_point_sha: '4c3b2a109f8e7d6c5b4a32109f8e7d6c5b4a3210',
				restack_state: 'idle',
				merge_commit_sha: null,
				state: 'draft',
				cursor_json: '{}',
				hidden_at_ms: null,
				updated_at_ms: BASE + 61_500
			}
		],
		stage_attempts: [
			{
				id: 'att-atlas-impl-1',
				run_id: 'run-atlas-checkout',
				change_id: null,
				stage_id: 'implement',
				stage_kind: 'harness',
				board_column: 'implement',
				stage_label: 'implement',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'plan_approved',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'careful-implementer',
				mux_handle: null,
				last_event_offset: 4800,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: null,
				started_at_ms: BASE + 16_200,
				ended_at_ms: BASE + 26_000
			},
			{
				id: 'att-atlas-test-1',
				run_id: 'run-atlas-checkout',
				change_id: null,
				stage_id: 'test',
				stage_kind: 'harness',
				board_column: 'verify',
				stage_label: 'test',
				attempt_no: 1,
				parent_attempt_id: 'att-atlas-impl-1',
				transition_reason: 'pass',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'careful-implementer',
				mux_handle: null,
				last_event_offset: 1800,
				status: 'failed',
				verdict: 'backtrack_implement',
				outcome_transition: null,
				started_at_ms: BASE + 26_100,
				ended_at_ms: BASE + 30_000
			},
			{
				id: 'att-atlas-impl-2',
				run_id: 'run-atlas-checkout',
				change_id: null,
				stage_id: 'implement',
				stage_kind: 'harness',
				board_column: 'implement',
				stage_label: 'implement',
				attempt_no: 2,
				parent_attempt_id: 'att-atlas-test-1',
				transition_reason: 'test_fail: sdk retry header test',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'careful-implementer',
				mux_handle: null,
				last_event_offset: 3600,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: null,
				started_at_ms: BASE + 30_200,
				ended_at_ms: BASE + 38_000
			},
			{
				id: 'att-atlas-rev-1',
				run_id: 'run-atlas-checkout',
				change_id: null,
				stage_id: 'review',
				stage_kind: 'harness',
				board_column: 'verify',
				stage_label: 'Review / Arch / Docs',
				attempt_no: 1,
				parent_attempt_id: 'att-atlas-impl-2',
				transition_reason: 'tests_green',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'adversarial-reviewer',
				mux_handle: {
					node_id: 'local',
					mux_kind: 'rex',
					session_id: 'rex-sess-atlas-01',
					window_id: 'rex-win-rev',
					block_id: 'rex-blk-rev-01',
					session_label: 'atlas-idempotent-checkout'
				},
				last_event_offset: 512,
				status: 'waiting_for_human',
				verdict: 'pass',
				outcome_transition: null,
				started_at_ms: BASE + 42_200,
				ended_at_ms: null
			},
			{
				id: 'att-m2-ssh-plan-1',
				run_id: 'run-m2-ssh',
				change_id: null,
				stage_id: 'plan',
				stage_kind: 'harness',
				board_column: 'plan',
				stage_label: 'Architecture Plan',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'staff-architect',
				mux_handle: {
					node_id: 'local',
					mux_kind: 'rex',
					session_id: 'rex-sess-ssh',
					window_id: 'rex-win-plan',
					block_id: 'rex-blk-ssh-01',
					session_label: 'factory-ssh-transport'
				},
				last_event_offset: 256,
				status: 'waiting_for_human',
				verdict: null,
				outcome_transition: null,
				started_at_ms: BASE + 12_100,
				ended_at_ms: null
			},
			{
				id: 'att-m2-herder-disc-1',
				run_id: 'run-m2-herder',
				change_id: null,
				stage_id: 'discover',
				stage_kind: 'harness',
				board_column: 'discover',
				stage_label: 'Discovery',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'staff-explorer',
				mux_handle: {
					node_id: 'local',
					mux_kind: 'rex',
					session_id: 'rex-sess-herder',
					window_id: 'rex-win-disc',
					block_id: 'rex-blk-herder-01',
					session_label: 'factory-herder'
				},
				last_event_offset: 256,
				status: 'waiting_for_human',
				verdict: null,
				outcome_transition: null,
				started_at_ms: BASE + 20_100,
				ended_at_ms: null
			},
			{
				id: 'att-m2-plugins-plan-1',
				run_id: 'run-m2-plugins',
				change_id: null,
				stage_id: 'plan',
				stage_kind: 'harness',
				board_column: 'plan',
				stage_label: 'Architecture Plan',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'staff-architect',
				mux_handle: {
					node_id: 'local',
					mux_kind: 'rex',
					session_id: 'rex-sess-plugins',
					window_id: 'rex-win-plan',
					block_id: 'rex-blk-plugins-01',
					session_label: 'factory-plugins'
				},
				last_event_offset: 256,
				status: 'waiting_for_human',
				verdict: null,
				outcome_transition: null,
				started_at_ms: BASE + 22_100,
				ended_at_ms: null
			},
			{
				id: 'att-m1b-tui-impl-1',
				run_id: 'run-m1b-tui',
				change_id: null,
				stage_id: 'implement',
				stage_kind: 'harness',
				board_column: 'implement',
				stage_label: 'implement',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'careful-implementer',
				mux_handle: {
					node_id: 'local',
					mux_kind: 'rex',
					session_id: 'rex-sess-tui',
					window_id: 'rex-win-impl',
					block_id: 'rex-blk-tui-01',
					session_label: 'factory-tui'
				},
				last_event_offset: 384,
				status: 'paused_for_takeover',
				verdict: null,
				outcome_transition: null,
				started_at_ms: BASE + 25_100,
				ended_at_ms: null
			},
			{
				id: 'att-m0-domain-pr-1',
				run_id: 'run-m0-domain',
				change_id: null,
				stage_id: 'pr_deploy',
				stage_kind: 'harness',
				board_column: 'pr_and_merge',
				stage_label: 'PR / Deploy',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'careful-implementer',
				mux_handle: null,
				last_event_offset: 256,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: null,
				started_at_ms: BASE + 5_100,
				ended_at_ms: BASE + 9_500
			},
			{
				id: 'att-gw-disc-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: null,
				stage_id: 'discover',
				stage_kind: 'harness',
				board_column: 'discover',
				stage_label: 'Refactor Discovery',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial_v2',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'staff-explorer',
				mux_handle: null,
				last_event_offset: 800,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'pass',
				started_at_ms: BASE + 30_200,
				ended_at_ms: BASE + 32_000
			},
			{
				id: 'att-gw-plan-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: null,
				stage_id: 'plan',
				stage_kind: 'harness',
				board_column: 'plan',
				stage_label: 'Stacked Refactor Plan',
				attempt_no: 1,
				parent_attempt_id: 'att-gw-disc-1',
				transition_reason: 'pass',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'staff-architect',
				mux_handle: null,
				last_event_offset: 1200,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'pass',
				started_at_ms: BASE + 32_100,
				ended_at_ms: BASE + 34_000
			},
			{
				id: 'att-gw-signoff-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: null,
				stage_id: 'plan_signoff',
				stage_kind: 'human',
				board_column: 'plan',
				stage_label: 'Plan Sign-Off',
				attempt_no: 1,
				parent_attempt_id: 'att-gw-plan-1',
				transition_reason: 'pass',
				node_id: null,
				harness_id: null,
				persona_id: null,
				mux_handle: null,
				last_event_offset: 0,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'approve',
				started_at_ms: BASE + 34_100,
				ended_at_ms: BASE + 35_000
			},
			{
				id: 'att-gw-sdk-impl-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: 'ch-gw-v2-sdk',
				stage_id: 'implement',
				stage_kind: 'harness',
				board_column: 'implement',
				stage_label: 'Implement Stacked Change',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'change_loop_start',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'careful-implementer',
				mux_handle: null,
				last_event_offset: 2400,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'pass',
				started_at_ms: BASE + 43_000,
				ended_at_ms: BASE + 46_000
			},
			{
				id: 'att-gw-sdk-cr-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: 'ch-gw-v2-sdk',
				stage_id: 'conflict_resolve',
				stage_kind: 'harness',
				board_column: 'implement',
				stage_label: 'Resolve Restack Conflict',
				attempt_no: 1,
				parent_attempt_id: 'att-gw-sdk-impl-1',
				transition_reason: 'restack_conflict:repo-atlas-sdk',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'careful-implementer',
				mux_handle: null,
				last_event_offset: 1800,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'pass',
				started_at_ms: BASE + 47_000,
				ended_at_ms: BASE + 50_000
			},
			{
				id: 'att-gw-sdk-mv-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: 'ch-gw-v2-sdk',
				stage_id: 'merge_verify',
				stage_kind: 'harness',
				board_column: 'verify',
				stage_label: 'Verify Conflict Resolution',
				attempt_no: 1,
				parent_attempt_id: 'att-gw-sdk-cr-1',
				transition_reason: 'pass',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'merge-verifier',
				mux_handle: null,
				last_event_offset: 1400,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'pass',
				started_at_ms: BASE + 50_200,
				ended_at_ms: BASE + 53_000
			},
			{
				id: 'att-gw-sdk-push-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: 'ch-gw-v2-sdk',
				stage_id: 'push_pr',
				stage_kind: 'harness',
				board_column: 'pr_and_merge',
				stage_label: 'Push Stacked PR',
				attempt_no: 1,
				parent_attempt_id: 'att-gw-sdk-mv-1',
				transition_reason: 'human:approve',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'release-operator',
				mux_handle: null,
				last_event_offset: 600,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'pass',
				started_at_ms: BASE + 54_000,
				ended_at_ms: BASE + 56_000
			},
			{
				id: 'att-gw-sdk-wait-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: 'ch-gw-v2-sdk',
				stage_id: 'pr_review_wait',
				stage_kind: 'wait',
				board_column: 'pr_and_merge',
				stage_label: 'PR Awaiting Review',
				attempt_no: 1,
				parent_attempt_id: 'att-gw-sdk-push-1',
				transition_reason: 'pass',
				node_id: null,
				harness_id: null,
				persona_id: null,
				mux_handle: null,
				last_event_offset: 0,
				status: 'waiting_for_external',
				verdict: null,
				outcome_transition: null,
				started_at_ms: BASE + 56_100,
				ended_at_ms: null
			},
			{
				id: 'att-gw-web-impl-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: 'ch-gw-v2-web',
				stage_id: 'implement',
				stage_kind: 'harness',
				board_column: 'implement',
				stage_label: 'Implement Stacked Change',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'change_loop_start',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'careful-implementer',
				mux_handle: null,
				last_event_offset: 2100,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'pass',
				started_at_ms: BASE + 57_000,
				ended_at_ms: BASE + 59_500
			},
			{
				id: 'att-gw-web-tr-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: 'ch-gw-v2-web',
				stage_id: 'test_review',
				stage_kind: 'harness',
				board_column: 'verify',
				stage_label: 'Verify & Strict Cross-Arch',
				attempt_no: 1,
				parent_attempt_id: 'att-gw-web-impl-1',
				transition_reason: 'pass',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'adversarial-reviewer',
				mux_handle: null,
				last_event_offset: 1600,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'pass',
				started_at_ms: BASE + 59_600,
				ended_at_ms: BASE + 61_500
			},
			{
				id: 'att-gw-web-signoff-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: 'ch-gw-v2-web',
				stage_id: 'pr_signoff',
				stage_kind: 'human',
				board_column: 'pr_and_merge',
				stage_label: 'Pre-PR Sign-Off',
				attempt_no: 1,
				parent_attempt_id: 'att-gw-web-tr-1',
				transition_reason: 'pass',
				node_id: null,
				harness_id: null,
				persona_id: null,
				mux_handle: null,
				last_event_offset: 0,
				status: 'waiting_for_human',
				verdict: null,
				outcome_transition: null,
				started_at_ms: BASE + 61_600,
				ended_at_ms: null
			}
		],
		artifacts: [
			{
				id: 'art-gw-merge-verify',
				attempt_id: 'att-gw-sdk-mv-1',
				name: 'merge-verify.md',
				sha256: '4b227777d4dd1fc61c6f884f48641d02b4d121d3fd328cb08b5531fcacdabf8a',
				rel_path: 'artifacts/merge-verify.md',
				mime_type: 'text/markdown',
				created_at_ms: BASE + 52_800
			},
			{
				id: 'art-gw-web-review',
				attempt_id: 'att-gw-web-tr-1',
				name: 'review.md',
				sha256: 'ef2d127de37b942baad06145e54b0c619a1f22327b2ebbcfbec78f5564afe39d',
				rel_path: 'artifacts/review.md',
				mime_type: 'text/markdown',
				created_at_ms: BASE + 61_200
			},
			{
				id: 'art-atlas-arch',
				attempt_id: 'att-atlas-rev-1',
				name: 'engine-arch-check.json',
				sha256: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
				rel_path: 'artifacts/engine-arch-check.json',
				mime_type: 'application/json',
				created_at_ms: BASE + 47_000
			},
			{
				id: 'art-atlas-docs',
				attempt_id: 'att-atlas-rev-1',
				name: 'docs-diff.md',
				sha256: '9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08',
				rel_path: 'runs/run-atlas-checkout/att-atlas-rev-1/docs-diff.md',
				mime_type: 'text/markdown',
				created_at_ms: BASE + 47_200
			}
		],
		gates: [
			{
				id: 'gate-atlas-pr',
				run_id: 'run-atlas-checkout',
				attempt_id: 'att-atlas-rev-1',
				gate_type: 'stage_approval',
				status: 'pending',
				request: {
					type: 'stage_approval',
					stage_id: 'review',
					artifact_ids: ['art-atlas-arch', 'art-atlas-docs'],
					memory_proposal_ids: ['mp-atlas-idempotency']
				},
				response: null,
				created_at_ms: BASE + 47_500,
				resolved_at_ms: null
			},
			{
				id: 'gate-m2-ssh-brief',
				run_id: 'run-m2-ssh',
				attempt_id: 'att-m2-ssh-plan-1',
				gate_type: 'brief',
				status: 'pending',
				request: {
					type: 'brief',
					title: 'Plan Review: SshTransport & Per-Node Watcher',
					goal: 'Confirm outbound SSH ControlMaster pooling and watcher script packaging before implementation.',
					tray: {
						running_summary: 'Strict one-way SSH transport with zero inbound connections.',
						key_context: ['Must honor ~/.ssh/config and ProxyJump'],
						open_questions: ['Watcher script: POSIX sh vs python3 fallback']
					},
					chunks: [
						{
							title: 'Multiplexed Outbound Watcher',
							main_point:
								'One SSH watcher stream per host avoids OpenSSH MaxSessions saturation.',
							purpose: 'Keep 10+ concurrent remote stages responsive.',
							key_points: [
								'Uses ControlMaster=auto + ControlPersist=10m',
								'Commits last_event_offset strictly at LF boundaries'
							],
							details: 'Falls back to 2s reconciliation sweep on reconnect.',
							remember: ['Zero inbound sockets from worker to coordinator'],
							questions: []
						}
					],
					summary_questions: [
						{
							id: 'q-approve-plan',
							question: 'Approve this plan to proceed to Implement?',
							context: null,
							multi_select: false,
							options: [
								{
									label: 'Approve & Implement',
									description: 'Start isolated worktree implementation.',
									recommended: true,
									tradeoffs: []
								},
								{
									label: 'Revise Plan',
									description: 'Send back to Staff Architect with notes.',
									recommended: false,
									tradeoffs: []
								}
							]
						}
					]
				},
				response: null,
				created_at_ms: BASE + 46_000,
				resolved_at_ms: null
			},
			{
				id: 'gate-m2-herder-ask',
				run_id: 'run-m2-herder',
				attempt_id: 'att-m2-herder-disc-1',
				gate_type: 'ask',
				status: 'pending',
				request: {
					type: 'ask',
					questions: [
						{
							id: 'q-herder-scrollback',
							question: 'How many lines of scrollback should HerderAdapter capture by default?',
							context: 'Balances PTY fallback diagnostics against SSH payload size.',
							multi_select: false,
							options: [
								{
									label: '2,000 lines (Recommended)',
									description: 'Fast capture over SSH while retaining full test failures.',
									recommended: true,
									tradeoffs: ['Small SSH payload']
								},
								{
									label: '10,000 lines',
									description: 'Deeper scrollback for verbose compiler traces.',
									recommended: false,
									tradeoffs: ['Larger capture transfer over slow links']
								}
							]
						}
					]
				},
				response: null,
				created_at_ms: BASE + 45_000,
				resolved_at_ms: null
			},
			{
				id: 'gate-m2-plugins-grill',
				run_id: 'run-m2-plugins',
				attempt_id: 'att-m2-plugins-plan-1',
				gate_type: 'grill',
				status: 'pending',
				request: {
					type: 'grill',
					topic: 'Plugin Crash Isolation & Restart Backoff',
					round: 1,
					question: {
						id: 'q-plugin-restart',
						question: 'If a TelemetryPlugin crashes mid-run, how should the Coordinator respond?',
						context: 'Tests our crash-isolation invariant in docs/plugins.md before implementing.',
						multi_select: false,
						options: [
							{
								label: 'Mark Degraded + Continue Runs (Recommended)',
								description: 'Never interrupt active coding stages; buffer telemetry locally.',
								recommended: true,
								tradeoffs: ['Zero disruption to active agents']
							},
							{
								label: 'Pause Active Runs Until Plugin Recovers',
								description: 'Guarantees zero telemetry gaps at the expense of stalling runs.',
								recommended: false,
								tradeoffs: ['A flaky external plugin stalls the whole factory']
							}
						]
					},
					prior_decisions: []
				},
				response: null,
				created_at_ms: BASE + 45_500,
				resolved_at_ms: null
			},
			{
				id: 'gate-gw-web-pr-signoff',
				run_id: 'run-atlas-stacked-v2',
				attempt_id: 'att-gw-web-signoff-1',
				gate_type: 'human_stage_decision',
				status: 'pending',
				request: {
					type: 'human_stage_decision',
					stage_id: 'pr_signoff',
					stage_label: 'Pre-PR Sign-Off (ch-03-gateway-web)',
					prompt:
						'Review Checkout UI Gateway v2 diff stacked on PR #102 before pushing the stacked PR.',
					artifact_ids: ['art-gw-web-review'],
					transitions: ['approve', 'revise'],
					allow_plan_edit: false,
					concurrency_review_required: false
				},
				response: null,
				created_at_ms: BASE + 61_700,
				resolved_at_ms: null
			}
		],
		external_events: [],
		external_waits: [
			{
				id: 'wait-gw-sdk-102',
				run_id: 'run-atlas-stacked-v2',
				attempt_id: 'att-gw-sdk-wait-1',
				plugin_id: 'github',
				status: 'pending',
				sensor_config_json: '{"poll_interval_secs":90}',
				created_at_ms: BASE + 56_100,
				resolved_at_ms: null,
				consumed_at_ms: null
			}
		],
		telemetry_summaries: [
			{
				run_id: 'run-atlas-checkout',
				total_input_tokens: 42_800,
				total_output_tokens: 6_150,
				total_cache_read_tokens: 28_000,
				total_cost_usd: 0.41,
				model_failover_count: 1,
				retry_count: 1,
				duration_ms: 31_800
			},
			{
				run_id: 'run-atlas-stacked-v2',
				total_input_tokens: 0,
				total_output_tokens: 0,
				total_cache_read_tokens: 0,
				total_cost_usd: 0,
				model_failover_count: 0,
				retry_count: 0,
				duration_ms: 31_700
			},
			{
				run_id: 'run-m0-domain',
				total_input_tokens: 0,
				total_output_tokens: 0,
				total_cache_read_tokens: 0,
				total_cost_usd: 0,
				model_failover_count: 0,
				retry_count: 0,
				duration_ms: 5_000
			},
			{
				run_id: 'run-m1b-tui',
				total_input_tokens: 0,
				total_output_tokens: 0,
				total_cache_read_tokens: 0,
				total_cost_usd: 0,
				model_failover_count: 0,
				retry_count: 0,
				duration_ms: 5_000
			},
			{
				run_id: 'run-m2-herder',
				total_input_tokens: 0,
				total_output_tokens: 0,
				total_cache_read_tokens: 0,
				total_cost_usd: 0,
				model_failover_count: 0,
				retry_count: 0,
				duration_ms: 5_000
			},
			{
				run_id: 'run-m2-plugins',
				total_input_tokens: 0,
				total_output_tokens: 0,
				total_cache_read_tokens: 0,
				total_cost_usd: 0,
				model_failover_count: 0,
				retry_count: 0,
				duration_ms: 5_000
			},
			{
				run_id: 'run-m2-ssh',
				total_input_tokens: 0,
				total_output_tokens: 0,
				total_cache_read_tokens: 0,
				total_cost_usd: 0,
				model_failover_count: 0,
				retry_count: 0,
				duration_ms: 5_000
			}
		],
		personas: [
			{
				id: 'adversarial-reviewer',
				name: 'Adversarial Reviewer',
				role: 'Cross-model code review, Cross-Architecture check, and Living-Docs sync',
				system_instructions:
					'Verify declared topology rules (hard_blocker) and surface advisory design notes.',
				models: [
					{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' },
					{ provider: 'anthropic', id: 'claude-opus-4-6', thinking: 'high' }
				],
				max_transient_errors_before_failover: 2,
				stage_budget_cap_usd: 2.5,
				skills: ['cross-arch-check', 'living-docs'],
				extensions: ['factory-bridge.ts'],
				mcp_allowlist: { servers: [] }
			},
			{
				id: 'careful-implementer',
				name: 'Careful Implementer',
				role: 'Execute approved plans cleanly with targeted tests',
				system_instructions:
					'Keep diffs minimal, follow repo conventions, emit test evidence.',
				models: [
					{ provider: 'anthropic', id: 'claude-sonnet-4-6', thinking: 'high' },
					{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' },
					{ provider: 'google', id: 'gemini-2.5-pro', thinking: 'medium' }
				],
				max_transient_errors_before_failover: 2,
				stage_budget_cap_usd: 4.5,
				skills: ['rust-workspace', 'sveltekit-tailwind'],
				extensions: ['factory-bridge.ts'],
				mcp_allowlist: { servers: [] }
			},
			{
				id: 'docs-curator',
				name: 'Docs Curator',
				role: 'Keep evergreen architecture docs, living glossaries, and repository runbooks synchronized with code changes',
				system_instructions:
					'Verify README, docs/architecture.md, and ADR links stay current without introducing drift.',
				models: [
					{ provider: 'anthropic', id: 'claude-sonnet-4-6', thinking: 'medium' },
					{ provider: 'google', id: 'gemini-2.5-pro', thinking: 'medium' }
				],
				max_transient_errors_before_failover: 2,
				stage_budget_cap_usd: 1.75,
				skills: ['living-docs', 'architecture-check'],
				extensions: ['factory-bridge.ts'],
				mcp_allowlist: { servers: [] }
			},
			{
				id: 'merge-verifier',
				name: 'Merge Verifier',
				role: 'Audit restack & conflict resolutions against SHA-256 pinned original, parent-merge, and resolved diffs',
				system_instructions:
					'Compare conflict-report.md, original.diff, parent-merge.diff, and resolved.diff; fail loudly on silently dropped logic.',
				models: [
					{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' },
					{ provider: 'anthropic', id: 'claude-opus-4-6', thinking: 'high' }
				],
				max_transient_errors_before_failover: 2,
				stage_budget_cap_usd: 2.25,
				skills: ['conflict-audit', 'cross-arch-check'],
				extensions: ['factory-bridge.ts'],
				mcp_allowlist: { servers: [] }
			},
			{
				id: 'release-operator',
				name: 'Release Operator',
				role: 'Prepare PR descriptions, verify clean branches, and emit pr-result.json',
				system_instructions: 'Open clean PRs in topological merge order after human sign-off.',
				models: [
					{ provider: 'anthropic', id: 'claude-sonnet-4-6', thinking: 'medium' },
					{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'medium' }
				],
				max_transient_errors_before_failover: 2,
				stage_budget_cap_usd: 1.5,
				skills: [],
				extensions: ['factory-bridge.ts'],
				mcp_allowlist: {
					servers: [
						{
							name: 'github-ro',
							command: 'npx',
							args: ['-y', '@factory/mcp-github-readonly'],
							url: null,
							env_passthrough: ['GITHUB_READONLY_TOKEN']
						}
					]
				}
			},
			{
				id: 'staff-architect',
				name: 'Staff Architect',
				role: 'Draft minimal, boundary-safe implementation plans and interactive briefings',
				system_instructions: 'Use factory_brief and factory_grill before finalizing plan.md.',
				models: [
					{ provider: 'anthropic', id: 'claude-opus-4-6', thinking: 'high' },
					{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' }
				],
				max_transient_errors_before_failover: 2,
				stage_budget_cap_usd: 3.0,
				skills: ['grill-me', 'architecture-check'],
				extensions: ['factory-bridge.ts'],
				mcp_allowlist: { servers: [] }
			},
			{
				id: 'staff-explorer',
				name: 'Staff Explorer',
				role: 'Discover affected code paths, ADRs, and constraints',
				system_instructions: 'Map boundaries and surface ambiguities via factory_ask.',
				models: [
					{ provider: 'anthropic', id: 'claude-sonnet-4-6', thinking: 'medium' },
					{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'medium' }
				],
				max_transient_errors_before_failover: 2,
				stage_budget_cap_usd: 1.5,
				skills: ['repo-discovery', 'adr-reader'],
				extensions: ['factory-bridge.ts'],
				mcp_allowlist: { servers: [] }
			},
			{
				id: 'test-verifier',
				name: 'Test Verifier',
				role: 'Run unit, integration, and regression test suites and emit test-report.json',
				system_instructions: 'Verify all tests pass and backtrack cleanly on failures.',
				models: [
					{ provider: 'anthropic', id: 'claude-sonnet-4-6', thinking: 'medium' },
					{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'medium' }
				],
				max_transient_errors_before_failover: 2,
				stage_budget_cap_usd: 2.0,
				skills: [],
				extensions: ['factory-bridge.ts'],
				mcp_allowlist: { servers: [] }
			}
		],
		harness_types: [
			{ kind: 'pi', skills: [], extensions: [], mcp_allowlist: { servers: [] } },
			{ kind: 'codex', skills: [], extensions: [], mcp_allowlist: { servers: [] } },
			{ kind: 'claude_code', skills: [], extensions: [], mcp_allowlist: { servers: [] } },
			{ kind: 'custom_pty', skills: [], extensions: [], mcp_allowlist: { servers: [] } }
		],
		harness_profiles: [
			{
				id: 'pi-plain',
				name: 'Pi (Plain Isolated)',
				description:
					'Default isolated Pi harness symlinking host auth.json & models.json with only factory-bridge.ts.',
				kind: 'pi',
				binary: 'pi',
				builtin: true,
				agent_dir_mode: 'host_symlink',
				managed_agent_dir: null,
				host_symlinks: ['auth.json', 'models.json'],
				extra_extensions: [],
				extra_skills: [],
				declined_skills: [],
				declined_extensions: [],
				declined_mcp_servers: [],
				declined_personas: [],
				stage_env: {},
				env_passthrough: [],
				mcp_allowlist: { servers: [] },
				enabled_models: [],
				default_models: [
					{ provider: 'anthropic', id: 'claude-sonnet-4-6', thinking: 'medium' },
					{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'medium' }
				],
				persona_models: {
					'staff-explorer': [
						{ provider: 'anthropic', id: 'claude-sonnet-4-6', thinking: 'medium' },
						{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'medium' }
					],
					'staff-architect': [
						{ provider: 'anthropic', id: 'claude-opus-4-6', thinking: 'high' },
						{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' }
					],
					'adversarial-reviewer': [
						{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' }
					]
				},
				writable_dirs: [],
				catalog_refresh: null
			},
			{
				id: 'codex-cli',
				name: 'Codex CLI (M3 Planned)',
				description: 'Multi-harness placeholder profile for Nodes advertising OpenAI Codex CLI.',
				kind: 'codex',
				binary: 'codex',
				builtin: false,
				agent_dir_mode: 'factory_managed',
				managed_agent_dir: null,
				host_symlinks: [],
				extra_extensions: [],
				extra_skills: [],
				declined_skills: [],
				declined_extensions: [],
				declined_mcp_servers: [],
				declined_personas: [],
				stage_env: {},
				env_passthrough: [],
				mcp_allowlist: { servers: [] },
				enabled_models: ['openai/gpt-6.3-astra'],
				default_models: [{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' }],
				persona_models: {},
				writable_dirs: [],
				catalog_refresh: null
			}
		],
		harness_fallback_rules: [],
		memory_docs: [
			{
				id: 'mem-ui-review-note',
				layer: 'project_template',
				source_kind: 'factory_repo',
				scope_id: 'ui-review',
				rel_path: 'templates/projects/ui-review/screenshots.md',
				title: 'Screenshot policy',
				body: 'Include screenshots for visible changes.\n',
				content_sha256: '792d14657d7d36ca7bb55652f6519cfc21b207395a739deda30469015843d053',
				updated_at_ms: BASE
			},
			{
				id: 'mem-ui-review-skill',
				layer: 'project_template',
				source_kind: 'factory_repo',
				scope_id: 'ui-review',
				rel_path: 'templates/projects/ui-review/skills/visual-review/SKILL.md',
				title: 'Visual review',
				body: '---\nname: visual-review\nkind: skill\ndescription: Review layout changes.\n---\nCheck narrow and wide layouts.\n',
				content_sha256: 'f396e3cc977d1760493eed3432b56148551aeeeb79380b6c84af715797804513',
				updated_at_ms: BASE
			},
			{
				id: 'mem-global-standards',
				layer: 'global',
				source_kind: 'factory_repo',
				scope_id: 'global',
				rel_path: 'global/standards.md',
				title: 'Global Engineering Standards',
				body: 'All services use explicit timeouts, structured logs, and zero-inbound worker security.',
				content_sha256: '01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b',
				updated_at_ms: BASE + 1_000
			},
			{
				id: 'mem-proj-factory-arch',
				layer: 'project',
				source_kind: 'factory_repo',
				scope_id: 'proj-factory',
				rel_path: 'projects/aifragments-factory/topology.yaml',
				title: 'Factory Vendor-Neutral Core Topology',
				body: 'Core crates must stay 100% vendor neutral; external enterprise plugins attach only via JSON-RPC stdio.',
				content_sha256: '2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824',
				updated_at_ms: BASE + 2_000
			},
			{
				id: 'mem-repo-atlas-api',
				layer: 'repository',
				source_kind: 'factory_repo',
				scope_id: 'repo-atlas-api',
				rel_path: 'repos/api/conventions.md',
				title: 'Atlas API Build & Idempotency Quirks',
				body: 'Checkout mutations require Idempotency-Key TTL of 24h backed by Postgres advisory locks.',
				content_sha256: '486ea46224d1bb4fb680f34f7c9ad96a8f24ec88be73ea8e5a6c65260e9cb8a7',
				updated_at_ms: BASE + 3_000
			},
			{
				id: 'mem-repo-factory-agents',
				layer: 'repository',
				source_kind: 'in_repo',
				scope_id: 'repo-factory',
				rel_path: 'AGENTS.md',
				title: 'In-Repo AGENTS.md (Read-Only Source)',
				body: 'Acyclic Cargo workspace layering: factory-domain -> base adapters -> factory-harness -> factory-engine -> daemon/tui.',
				content_sha256: '9b74c9897bac770ffc029102a200c5de11111111111111111111111111111111',
				updated_at_ms: BASE + 3_200
			},
			{
				id: 'mem-workflow-refactor-stacked',
				layer: 'workflow_type',
				source_kind: 'factory_repo',
				scope_id: 'refactor-stacked',
				rel_path: 'workflows/refactor-stacked/playbook-notes.md',
				title: 'Stacked Refactor Playbook Heuristics',
				body: 'Always record parent_head_sha before squash-merge so git rebase --onto drops superseded parent commits cleanly.',
				content_sha256: '5e884898da28047151d0e56f8dc6292773603d0d6aabbdd62a11ef721d1542d8',
				updated_at_ms: BASE + 3_500
			},
			{
				id: 'mem-persona-merge-verifier',
				layer: 'persona',
				source_kind: 'factory_repo',
				scope_id: 'merge-verifier',
				rel_path: 'personas/merge-verifier/heuristics.md',
				title: 'Merge Verifier Conflict-Audit Checklist',
				body: 'Verify exported TypeScript symbols and retry backoff jitter survive rebase conflict resolution without silent truncation.',
				content_sha256: '6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b',
				updated_at_ms: BASE + 3_800
			},
			{
				id: 'mem-task-atlas-stacked',
				layer: 'task',
				source_kind: 'factory_repo',
				scope_id: 'req-atlas-stacked-v2',
				rel_path: 'tasks/req-atlas-stacked-v2/initiative-notes.md',
				title: 'Gateway v2 Initiative Shared Scratchpad',
				body: 'Plan v2 split SDK & Web into independent stacked PRs while freezing merged API PR #101.',
				content_sha256: 'd4735e3a265e16eee03f59718b9b5d03019c07d8b6c51f90da3a666eec13ab35',
				updated_at_ms: BASE + 4_100
			}
		],
		memory_proposals: [
			{
				id: 'mp-atlas-idempotency',
				run_id: 'run-atlas-checkout',
				target_layer: 'project',
				scope_id: 'proj-atlas',
				target_path: 'projects/atlas-commerce/contracts.md',
				rationale: 'Document shared Idempotency-Key header contract across API, SDK, and Web.',
				diff_markdown:
					'+ ## Checkout Idempotency Contract\n+ All POST /v1/checkout calls must send UUIDv7 `Idempotency-Key`.',
				status: 'pending',
				created_at_ms: BASE + 47_400
			}
		],
		memory_awareness_events: [
			{
				id: 'aware-mv-01',
				operation_id: 'op-aware-mv-01',
				revert_operation_id: null,
				proposal_id: 'prop-mv-01',
				run_id: 'run-atlas-stacked-v2',
				change_id: 'ch-gw-v2-sdk',
				persona_id: 'merge-verifier',
				target_layer: 'persona',
				scope_id: 'merge-verifier',
				rel_path: 'personas/merge-verifier/heuristics.md',
				before_file_sha256: 'aaaaaaaa11111111aaaaaaaa11111111aaaaaaaa11111111aaaaaaaa11111111',
				after_file_sha256: '6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b',
				revert_expected_file_sha256: null,
				promoted_block_sha256: 'ef2d127de37b942baad06145e54b0c619a1f22327b2ebbcfbec78f5564afe39d',
				edited_block_sha256: null,
				commit_sha: 'c4f81a9e2b7d',
				revert_commit_sha: null,
				diff_markdown:
					'+ ## Squash-Merge Rebase Symbol Check\n+ Always diff exported SDK type declarations before signing off on restack resolutions.',
				status: 'indexed',
				created_at_ms: BASE + 53_100,
				acknowledged_at_ms: null,
				reverted_at_ms: null
			},
			{
				id: 'aware-wf-02',
				operation_id: 'op-aware-wf-02',
				revert_operation_id: null,
				proposal_id: 'prop-wf-02',
				run_id: 'run-atlas-stacked-v2',
				change_id: null,
				persona_id: 'staff-architect',
				target_layer: 'workflow_type',
				scope_id: 'refactor-stacked',
				rel_path: 'workflows/refactor-stacked/playbook-notes.md',
				before_file_sha256: 'bbbbbbbb22222222bbbbbbbb22222222bbbbbbbb22222222bbbbbbbb22222222',
				after_file_sha256: '5e884898da28047151d0e56f8dc6292773603d0d6aabbdd62a11ef721d1542d8',
				revert_expected_file_sha256: null,
				promoted_block_sha256: '7902699be42c8a8e46fbbb4501726517e86b22c56a189f7625a6da49081b2451',
				edited_block_sha256: null,
				commit_sha: '8a21d04f7c33',
				revert_commit_sha: null,
				diff_markdown:
					'+ ## Freeze Merged Prefix on Replan\n+ Carry merged parent Changes forward verbatim when superseding Plan v1 -> v2.',
				status: 'indexed',
				created_at_ms: BASE + 42_500,
				acknowledged_at_ms: BASE + 44_000,
				reverted_at_ms: null
			}
		],
		plugins: [
			{
				id: 'core-transport-local',
				name: 'Local Transport',
				version: '0.1.0',
				builtin: true,
				capabilities: ['compute.local', 'watch.notify'],
				status: 'active',
				message: 'Built-in M1 local execution transport'
			},
			{
				id: 'core-mux-rex',
				name: 'Rex Multiplexer Adapter',
				version: '0.1.0',
				builtin: true,
				capabilities: ['mux.spawn', 'mux.capture', 'mux.focus_client'],
				status: 'active',
				message: 'Primary multiplexer with live client focus switching'
			},
			{
				id: 'core-harness-pi',
				name: 'pi.dev Harness Adapter',
				version: '0.1.0',
				builtin: true,
				capabilities: [
					'harness.structured_bridge',
					'harness.takeover_lease',
					'harness.model_failover'
				],
				status: 'active',
				message: 'Always-interactive Pi inside Rex + factory-bridge.ts'
			},
			{
				id: 'core-telemetry-sqlite',
				name: 'SQLite Local Ledger',
				version: '0.1.0',
				builtin: true,
				capabilities: ['telemetry.events', 'cost.summary'],
				status: 'active',
				message: 'Records retroactive token, failover, and gate timing metrics'
			}
		],
		plugin_profiles: [],
		feedback_items: [
			{
				id: 'fb-demo-1',
				kind: 'idea',
				title: 'Add keyboard shortcut to jump straight to next WaitingForHuman gate',
				notes: 'Pressing `g` from the Swimlane Kanban should focus the oldest pending gate.',
				route: '/',
				project_id: 'proj-factory',
				run_id: 'run-m2-ssh',
				stage_id: 'plan',
				screenshot_path: null,
				status: 'new',
				created_at_ms: BASE + 49_000
			}
		],
		operator_audit_log: [],
		run_comments: [
			{
				id: 'rc-demo-1',
				run_id: 'run-atlas-checkout',
				requirement_id: 'req-atlas-checkout',
				stage_id: 'plan_signoff',
				attempt_id: null,
				body: 'Keep the Idempotency-Key header backward compatible — the SDK v1 client must not break.',
				created_at_ms: BASE + 51_000
			}
		]
	};
}

export const STATIC_DEMO_EVENTS: Record<string, HarnessEvent[]> = {
	'run-atlas-checkout': [
		{
			kind: 'model_switched',
			from_model: 'anthropic/claude-sonnet-4-6',
			to_model: 'openai/gpt-6.3-astra',
			switch_kind: 'automatic_failover',
			reason: 'provider_429_rate_limit',
			ts_ms: BASE + 32_000
		},
		{
			kind: 'turn_ended',
			turn_index: 4,
			model: 'openai/gpt-6.3-astra',
			input_tokens: 42_800,
			output_tokens: 6_150,
			cache_read_tokens: 28_000,
			cost_usd: 0.41,
			ts_ms: BASE + 37_500
		}
	],
	'run-m1b-tui': [
		{
			kind: 'human_takeover_started',
			trigger: 'rex_pane_keyboard_input',
			ts_ms: BASE + 44_000
		}
	]
};

export const STATIC_DEMO_ARTIFACTS: Record<string, string> = {
	'art-atlas-arch': JSON.stringify(
		{
			verdict: 'warn',
			violations: [
				{
					severity: 'advisory',
					origin: 'llm_inferred',
					rule_ref: 'projects/atlas-commerce/contracts.md#idempotency',
					repo: 'sdk',
					file: 'src/checkout-client.ts',
					summary:
						'Retry helper reuses Idempotency-Key across 503 responses; consider documenting 24h TTL window in SDK README.',
					suggested_fix: 'Add a short TTL note under SDK retry examples or accept as-is.'
				}
			]
		},
		null,
		2
	),
	'art-atlas-docs':
		'# Living Documentation Diff\n\n- Updated `api/docs/checkout.md` with `Idempotency-Key` header specification.\n- Updated `sdk/readme.md` with automatic retry behavior.\n',
	'art-gw-merge-verify':
		'# Merge Verifier Report (`ch-02-gateway-sdk`)\n\n- **Verdict:** `PASS` — zero semantic regressions vs `original.diff` + `parent-merge.diff`\n- **Verified Inputs (SHA-256 pinned):** `conflict-report.md`, `original.diff`, `parent-merge.diff`, `resolved.diff`\n- **Checks:** Preserved `IdempotencyKey` export, kept v2 retry jitter, and retained parent squash-merge error enum.\n',
	'art-gw-web-review':
		'# Review Summary (`ch-03-gateway-web`)\n\n- Stacked cleanly on `factory/gw-ch02-sdk-d4e5f6` (PR #102).\n- Playwright checkout happy path and accessible fallback banner verified.\n- Cross-Architecture check: `PASS` (zero boundary violations).\n'
};

/**
 * Exact Rust `factory_engine::builtin_workflow_catalog()` snapshot exported directly
 * into `web/src/lib/generated/builtin-workflows.json` and verified by cargo test.
 */
export const STATIC_DEMO_WORKFLOWS: WorkflowSpecV2[] = builtinWorkflowsJson as WorkflowSpecV2[];

export const STATIC_DEMO_HARNESS_CATALOGS: Record<string, HarnessCatalogSnapshot> = {
	'pi-plain': {
		harness_id: 'pi-plain',
		agent_dir: '~/.pi/agent',
		models_json_exists: true,
		models_store_exists: true,
		last_modified_ms: BASE + 50_000,
		models: [
			{
				provider: 'anthropic',
				id: 'claude-sonnet-4-6',
				qualified_id: 'anthropic/claude-sonnet-4-6',
				name: 'Claude Sonnet 4.6',
				source: 'builtin',
				reasoning: true,
				context_window: 200_000,
				max_tokens: 64_000,
				cost_input_per_m: 3.0,
				cost_output_per_m: 15.0,
				base_url_host: 'api.anthropic.com',
				curated: true
			},
			{
				provider: 'anthropic',
				id: 'claude-opus-4-6',
				qualified_id: 'anthropic/claude-opus-4-6',
				name: 'Claude Opus 4.6',
				source: 'builtin',
				reasoning: true,
				context_window: 200_000,
				max_tokens: 64_000,
				cost_input_per_m: 15.0,
				cost_output_per_m: 75.0,
				base_url_host: 'api.anthropic.com',
				curated: true
			},
			{
				provider: 'openai',
				id: 'gpt-6.3-astra',
				qualified_id: 'openai/gpt-6.3-astra',
				name: 'GPT-6.3 Astra',
				source: 'builtin',
				reasoning: true,
				context_window: 272_000,
				max_tokens: 128_000,
				cost_input_per_m: 8.0,
				cost_output_per_m: 40.0,
				base_url_host: 'api.openai.com',
				curated: true
			}
		],
		warnings: []
	},
	'codex-cli': {
		harness_id: 'codex-cli',
		agent_dir: '~/.aifragments-factory/harnesses/codex-cli/agent',
		models_json_exists: false,
		models_store_exists: false,
		last_modified_ms: BASE + 50_000,
		models: [
			{
				provider: 'openai',
				id: 'gpt-6.3-astra',
				qualified_id: 'openai/gpt-6.3-astra',
				name: 'GPT-6.3 Astra',
				source: 'custom',
				reasoning: true,
				context_window: 272_000,
				max_tokens: 128_000,
				cost_input_per_m: 8.0,
				cost_output_per_m: 40.0,
				base_url_host: 'api.openai.com',
				curated: true
			}
		],
		warnings: []
	}
};
