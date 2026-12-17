import type { FactorySnapshot, HarnessEvent } from './generated';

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
				created_at_ms: BASE + 1_000
			}
		],
		repositories: [
			{
				id: 'repo-factory',
				project_id: 'proj-factory',
				slug: 'aifragments-factory',
				local_path: '/workspace/aifragments-factory',
				default_branch: 'main',
				arch_role: 'monorepo-core',
				in_repo_memory_paths: []
			},
			{
				id: 'repo-atlas-api',
				project_id: 'proj-atlas',
				slug: 'api',
				local_path: '/workspace/atlas/api',
				default_branch: 'main',
				arch_role: 'backend-api',
				in_repo_memory_paths: []
			},
			{
				id: 'repo-atlas-sdk',
				project_id: 'proj-atlas',
				slug: 'sdk',
				local_path: '/workspace/atlas/sdk',
				default_branch: 'main',
				arch_role: 'client-sdk',
				in_repo_memory_paths: []
			},
			{
				id: 'repo-atlas-web',
				project_id: 'proj-atlas',
				slug: 'web',
				local_path: '/workspace/atlas/web',
				default_branch: 'main',
				arch_role: 'frontend-web',
				in_repo_memory_paths: []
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
				created_at_ms: BASE + 25_000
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
				created_at_ms: BASE + 5_000
			}
		],
		runs: [
			{
				id: 'run-atlas-checkout',
				requirement_id: 'req-atlas-checkout',
				workflow_id: 'default-sdlc-v1',
				workflow_yaml: 'id: default-sdlc-v1\n',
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
				workflow_yaml: 'id: default-sdlc-v1\n',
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
				pr_set: [],
				created_at_ms: BASE + 12_000,
				updated_at_ms: BASE + 46_000
			},
			{
				id: 'run-m2-herder',
				requirement_id: 'req-m2-herder',
				workflow_id: 'default-sdlc-v1',
				workflow_yaml: 'id: default-sdlc-v1\n',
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
				pr_set: [],
				created_at_ms: BASE + 20_000,
				updated_at_ms: BASE + 45_000
			},
			{
				id: 'run-m2-plugins',
				requirement_id: 'req-m2-plugins',
				workflow_id: 'default-sdlc-v1',
				workflow_yaml: 'id: default-sdlc-v1\n',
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
				pr_set: [],
				created_at_ms: BASE + 22_000,
				updated_at_ms: BASE + 45_500
			},
			{
				id: 'run-m1b-tui',
				requirement_id: 'req-m1b-tui',
				workflow_id: 'default-sdlc-v1',
				workflow_yaml: 'id: default-sdlc-v1\n',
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
				pr_set: [],
				created_at_ms: BASE + 25_000,
				updated_at_ms: BASE + 44_000
			},
			{
				id: 'run-m0-domain',
				requirement_id: 'req-m0-domain',
				workflow_id: 'default-sdlc-v1',
				workflow_yaml: 'id: default-sdlc-v1\n',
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
				pr_set: [],
				created_at_ms: BASE + 5_000,
				updated_at_ms: BASE + 10_000
			}
		],
		plans: [],
		changes: [],
		change_repo_prs: [],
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
				board_column: 'implement',
				stage_label: 'test',
				attempt_no: 1,
				parent_attempt_id: 'att-atlas-impl-1',
				transition_reason: 'pass',
				node_id: 'local',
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
				board_column: 'implement',
				stage_label: 'review',
				attempt_no: 1,
				parent_attempt_id: 'att-atlas-impl-2',
				transition_reason: 'tests_green',
				node_id: 'local',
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
				board_column: 'implement',
				stage_label: 'plan',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial',
				node_id: 'local',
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
				board_column: 'implement',
				stage_label: 'discover',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial',
				node_id: 'local',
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
				board_column: 'implement',
				stage_label: 'plan',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial',
				node_id: 'local',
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
				board_column: 'implement',
				stage_label: 'pr_deploy',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'initial',
				node_id: 'local',
				persona_id: 'careful-implementer',
				mux_handle: null,
				last_event_offset: 256,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: null,
				started_at_ms: BASE + 5_100,
				ended_at_ms: BASE + 9_500
			}
		],
		artifacts: [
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
			}
		],
		external_waits: [],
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
			}
		],
		personas: [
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
				id: 'adversarial-reviewer',
				name: 'Adversarial Reviewer',
				role: 'Cross-model code review, Cross-Architecture check, and Living-Docs sync',
				system_instructions: 'Verify declared topology rules and surface advisory notes.',
				models: [
					{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' },
					{ provider: 'anthropic', id: 'claude-opus-4-6', thinking: 'high' }
				],
				max_transient_errors_before_failover: 2,
				stage_budget_cap_usd: 2.5,
				skills: ['cross-arch-check', 'living-docs'],
				extensions: ['factory-bridge.ts'],
				mcp_allowlist: { servers: [] }
			}
		],
		memory_docs: [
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
		memory_awareness_events: [],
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
		'# Living Documentation Diff\n\n- Updated `api/docs/checkout.md` with `Idempotency-Key` header specification.\n- Updated `sdk/readme.md` with automatic retry behavior.\n'
};
