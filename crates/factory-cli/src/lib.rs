pub mod client;
pub mod mcp;

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::{Shell, generate};
use factory_daemon::cli::{DaemonCommand, run_daemon_cli};
use factory_daemon::config_dir::{
    ConfigInitOptions, ConfigItemAction, ConfigUpdateOptions, init_config_dir,
    inspect_config_status, is_initialized_config_dir, load_config_workflows, update_config_dir,
};
use factory_daemon::lifecycle::{self, StartBackgroundOptions};
use factory_domain::*;
use factory_tui::{
    DEFAULT_DAEMON_URL, ThemeKind, TuiRunOptions, active_plan_progress, build_ascii_dag_lines,
    focusable_attempt_for_run, normalize_daemon_url, resolve_run_semantic_column,
    run_needs_attention, run_tui,
};
use serde::Serialize;

use crate::client::{CliError, CliResult, FactoryClient};

/// Top-level unified `factory` CLI (RFC-005).
#[derive(Debug, Parser)]
#[command(
    name = "factory",
    version,
    about = "aifragments-factory — Sovereign, harness-agnostic agentic coding factory"
)]
pub struct FactoryCli {
    /// Bearer credential file (overrides FACTORY_TOKEN).
    #[arg(long, global = true)]
    pub token_file: Option<PathBuf>,

    /// Coordinator daemon base URL (env: FACTORY_URL).
    #[arg(long, global = true, env = "FACTORY_URL", default_value = DEFAULT_DAEMON_URL)]
    pub url: String,

    /// Local config/data directory holding config.yaml, workflows/, personas/, and state.db (env: FACTORY_CONFIG_DIR).
    #[arg(long, global = true, env = "FACTORY_CONFIG_DIR")]
    pub config_dir: Option<PathBuf>,

    /// Emit machine-readable JSON output where supported.
    #[arg(long, global = true, default_value_t = false)]
    pub json: bool,

    /// Disable ANSI color output (also honors NO_COLOR).
    #[arg(long, global = true, default_value_t = false)]
    pub no_color: bool,

    #[command(subcommand)]
    pub command: TopCommand,
}

#[derive(Debug, Subcommand)]
pub enum TopCommand {
    /// Ensure the coordinator daemon is running, then open the Web UI or launch the TUI.
    Up(UpArgs),
    /// Check local toolchain (`git`, `rex`, `pi`, `gh`), state directory, and daemon health.
    Doctor(DoctorArgs),
    /// Manage the local coordinator daemon (`run | start | stop | status | logs`).
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Initialize, update, and inspect the local config directory (workflows, personas, SQLite DB).
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Launch the native Ratatui terminal cockpit.
    Tui(TuiArgs),
    /// Print and open the Mission Control Web UI URL in your browser.
    Web(WebArgs),
    /// Register and inspect Projects & Repositories.
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Enqueue, import, inspect, edit, and start Requirements in the intake backlog.
    Req {
        #[command(subcommand)]
        command: ReqCommand,
    },
    /// Launch, inspect, steer, and jump into parallel agentic Runs.
    Run {
        #[command(subcommand)]
        command: RunCommand,
    },
    /// List and resolve pending interactive human gates.
    Gate {
        #[command(subcommand)]
        command: GateCommand,
    },
    /// Manage Personas (model failover chains, budget caps, skills, MCP allowlists).
    Persona {
        #[command(subcommand)]
        command: PersonaCommand,
    },
    /// Manage target Harness Profiles (`pi-plain`, custom profiles), model catalogs, and YAML import/export.
    Harness {
        #[command(subcommand)]
        command: HarnessCommand,
    },
    /// Inspect built-in Workflow v2 playbooks or validate custom YAML offline.
    Workflow {
        #[command(subcommand)]
        command: WorkflowCommand,
    },
    /// Search durable memory, decide promotion proposals, and manage the Awareness Feed.
    Memory {
        #[command(subcommand)]
        command: MemoryCommand,
    },
    /// Inspect compute worker nodes and toolchain readiness.
    Node {
        #[command(subcommand)]
        command: NodeCommand,
    },
    /// Inspect registered core and external plugins.
    Plugin {
        #[command(subcommand)]
        command: PluginCommand,
    },
    /// Inspect factory-created PRs, force on-demand polling, and run head-SHA-pinned Active Merge.
    Pr {
        #[command(subcommand)]
        command: PrCommand,
    },
    /// Capture, list, promote, and export local SQLite feedback items.
    Feedback {
        #[command(subcommand)]
        command: FeedbackCommand,
    },
    /// Create, list, and revoke local-only scoped bearer tokens (`auth.db`, mode 0600).
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
    /// Run the loopback-only Coordinator Admin MCP server over stdio.
    Mcp(mcp::McpOptions),
    /// Export SQLite state as a private online backup (`--format sqlite`) or sanitized bundle (`--format bundle`).
    Export(ExportArgs),
    /// Preview (`--dry-run`) or import a sanitized portable bundle into the local SQLite store.
    Import(ImportArgs),
    /// Generate shell completions (`fish`, `zsh`, `bash`).
    Completions(CompletionsArgs),
    /// Print CLI binary version and connected daemon version.
    Version,
}

#[derive(Debug, Clone, Subcommand)]
pub enum HarnessCommand {
    /// List configured target harness profiles.
    List,
    /// Show details of a harness profile.
    Show { id: String },
    /// List discovered models available in a harness profile's catalog.
    Models { id: String },
    /// Run a harness profile's configured `catalog_refresh` command (`--dry-run` to preview).
    Refresh {
        id: String,
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// Optional trailing args / preset passed to the refresh command.
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },
    /// Copy host `~/.pi/agent/models.json` into a `factory_managed` harness profile (never copies auth.json).
    CopyHostCatalog { id: String },
    /// Import a harness profile YAML/JSON file from outside the repo (e.g. ~/.dotfiles).
    Import {
        file: PathBuf,
        #[arg(long, default_value_t = false)]
        overwrite: bool,
    },
    /// Export a harness profile as portable YAML to stdout.
    Export { id: String },
    /// Set the Global Factory Default harness profile ID.
    SetDefault { id: String },
    /// Delete an unreferenced non-builtin harness profile.
    Delete { id: String },
}

#[derive(Debug, Clone, Args)]
pub struct UpArgs {
    /// Start or attach to a daemon in isolated --demo mode (errors if an existing daemon on the target URL is in live mode).
    #[arg(long, default_value_t = false)]
    pub demo: bool,

    /// Launch the native Ratatui TUI instead of opening the browser Web UI.
    #[arg(long, conflicts_with_all = ["web", "no_open"], default_value_t = false)]
    pub tui: bool,

    /// Open the browser Web UI (default when neither --tui nor --no-open is set).
    #[arg(long, conflicts_with_all = ["tui", "no_open"], default_value_t = false)]
    pub web: bool,

    /// Start/verify daemon and print URL without launching a browser or TUI.
    #[arg(long, conflicts_with_all = ["tui", "web"], default_value_t = false)]
    pub no_open: bool,

    /// Explicit loopback bind address override (takes precedence over `--url`/`FACTORY_URL`).
    #[arg(long)]
    pub bind: Option<SocketAddr>,

    /// Optional on-disk static Web UI directory override when starting the daemon.
    #[arg(long)]
    pub web_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
pub struct DoctorArgs {
    /// Print detailed version strings and paths.
    #[arg(short = 'v', long, default_value_t = false)]
    pub verbose: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliTheme {
    Macchiato,
    Latte,
}

impl From<CliTheme> for ThemeKind {
    fn from(value: CliTheme) -> Self {
        match value {
            CliTheme::Macchiato => ThemeKind::Macchiato,
            CliTheme::Latte => ThemeKind::Latte,
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct TuiArgs {
    /// Boot in standalone --demo mode (zero daemon required).
    #[arg(long, default_value_t = false)]
    pub demo: bool,

    /// Initial Catppuccin flavor (`t` toggles at runtime).
    #[arg(long, value_enum, default_value_t = CliTheme::Macchiato)]
    pub theme: CliTheme,

    /// Fallback snapshot poll interval in milliseconds.
    #[arg(long, default_value_t = 5000)]
    pub poll_ms: u64,
}

#[derive(Debug, Clone, Args)]
pub struct WebArgs {
    /// Append `?demo=1` to open browser Static Demo Mode.
    #[arg(long, default_value_t = false)]
    pub demo: bool,

    /// Print the URL only without opening the system browser.
    #[arg(long, default_value_t = false)]
    pub no_open: bool,
}

#[derive(Debug, Clone, Subcommand)]
pub enum ConfigCommand {
    /// Initialize a new local config directory (refuses if non-empty).
    #[command(alias = "init-cfg")]
    Init(ConfigInitArgs),
    /// Update built-in workflows/personas and run pending SQLite migrations (preserves local edits unless --force).
    #[command(alias = "update-cfg")]
    Update(ConfigUpdateArgs),
    /// Show active config directory status, loaded workflows/personas, and available default updates.
    Status(ConfigStatusArgs),
}

#[derive(Debug, Clone, Args)]
pub struct ConfigInitArgs {
    /// Target config directory path (defaults to --config-dir / FACTORY_CONFIG_DIR / ~/.aifragments-factory).
    pub path: Option<PathBuf>,

    /// Create an empty config directory with zero built-in workflows or personas seeded.
    #[arg(long, default_value_t = false)]
    pub empty: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ConfigUpdateArgs {
    /// Target config directory path (defaults to --config-dir / FACTORY_CONFIG_DIR / ~/.aifragments-factory).
    pub path: Option<PathBuf>,

    /// Limit update to built-in workflow playbooks.
    #[arg(long, default_value_t = false)]
    pub workflows: bool,

    /// Limit update to built-in personas (disk YAML + SQLite).
    #[arg(long, default_value_t = false)]
    pub personas: bool,

    /// Limit update to pending SQLite schema migrations.
    #[arg(long, default_value_t = false)]
    pub migrate: bool,

    /// Restrict workflow/persona updates to specific built-in IDs (repeatable or comma-separated).
    #[arg(long = "only")]
    pub only: Vec<String>,

    /// Overwrite locally modified built-in workflow/persona files.
    #[arg(long, default_value_t = false)]
    pub force: bool,

    /// Preview planned changes without modifying any files or SQLite state.
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ConfigStatusArgs {
    /// Target config directory path (defaults to --config-dir / FACTORY_CONFIG_DIR / ~/.aifragments-factory).
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum ProjectCommand {
    /// List registered projects and repositories.
    List,
    /// Register a new 1..N-repository project (local Git paths and/or zero-checkout `--git-url` mirrors).
    Add(Box<ProjectAddArgs>),
    /// Show detailed configuration for one project (by slug or ID).
    Show {
        /// Project slug or ID.
        project: String,
    },
}

#[derive(Debug, Clone, Args)]
pub struct ProjectAddArgs {
    /// Zero or more local Git repository directories (e.g. `.` or `./api ./web`).
    /// At least one local path or `--git-url` must be provided.
    pub paths: Vec<PathBuf>,

    /// One or more credential-free remote Git repository URLs to use via managed bare mirrors
    /// without a local checkout (e.g. `git@git.example.org:org/repo.git` or `https://git.example.org/org/repo.git`).
    #[arg(long = "git-url")]
    pub git_urls: Vec<String>,

    /// Human-readable project name (defaults to first repository name).
    #[arg(long)]
    pub name: Option<String>,

    /// URL-safe project slug (derived from name/path/URL if omitted).
    #[arg(long)]
    pub slug: Option<String>,

    /// Default Workflow v2 playbook ID for new Runs in this project (e.g. `feature-sdlc-v2`).
    #[arg(long)]
    pub workflow: Option<String>,

    /// Default PR plugin profile ID for this project (e.g. `pr-personal`, `pr-work`).
    #[arg(long = "pr-plugin")]
    pub pr_plugin: Option<String>,

    /// Optional Git memory repository root directory.
    #[arg(long)]
    pub memory_root: Option<PathBuf>,

    /// Relative in-repo memory path(s) to index from each repo's default branch (auto-detects AGENTS.md for local checkouts if omitted).
    #[arg(long = "in-repo-memory")]
    pub in_repo_memory: Vec<String>,

    /// Architecture role label applied to added repositories.
    #[arg(long, default_value = "service")]
    pub arch_role: String,

    /// Explicit default branch override applied to added repositories (defaults to git detection for local paths or `main` for `--git-url` repos).
    #[arg(long)]
    pub default_branch: Option<String>,

    /// Allow project-local `.pi` extensions/prompts without `--no-approve`.
    #[arg(long, default_value_t = false)]
    pub trust_pi: bool,

    /// Treat LLM-inferred architecture findings as blocking.
    #[arg(long, default_value_t = false)]
    pub strict_arch: bool,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Recovery {
    #[command(alias = "reconcile_watcher")]
    ReconcileWatcher {
        #[arg(long)]
        attempt_id: String,
    },
    #[command(alias = "poll_wait")]
    PollWait {
        #[arg(long)]
        wait_id: String,
    },
    Reingest,
    #[command(alias = "retry_stage")]
    RetryStage,
    #[command(alias = "cancel_attempt")]
    CancelAttempt {
        #[arg(long)]
        attempt_id: String,
    },
    #[command(alias = "override_wait")]
    OverrideWait {
        #[arg(long)]
        wait_id: String,
        #[arg(long)]
        transition_key: String,
    },
    Escalate,
}

#[derive(Debug, Clone, Subcommand)]
pub enum RunCommand {
    /// Show Coordinator diagnostics as JSON.
    Diagnose { run_id: String },
    /// Request a takeover-safe recovery action.
    Unblock {
        run_id: String,
        #[arg(long, global = true)]
        reason: Option<String>,
        #[command(subcommand)]
        action: Recovery,
    },
    /// Start a new Requirement pipeline run.
    Start(RunStartArgs),
    /// List runs (optionally filtered by project, attention state, or semantic column).
    List(RunListArgs),
    /// Show detailed status, active Plan/Changes, PRs, and pending gates for one run.
    Show {
        /// Run ID.
        run_id: String,
    },
    /// Print the ASCII branching Task-History DAG for a run to stdout.
    Dag {
        /// Run ID.
        run_id: String,
        /// Include superseded Plan versions (default: active & completed plans only unless --all-plans).
        #[arg(long, default_value_t = false)]
        all_plans: bool,
    },
    /// Send a steering or follow-up instruction to a running stage attempt.
    Steer {
        /// Stage attempt ID.
        attempt_id: String,
        /// Instruction message delivered via `inbox.jsonl`.
        message: String,
        /// Queue as `follow_up` instead of immediate `steer`.
        #[arg(long, default_value_t = false)]
        follow_up: bool,
    },
    /// Abort the active turn of a stage attempt.
    Abort {
        /// Stage attempt ID.
        attempt_id: String,
    },
    /// Release a `PausedForTakeover` lease and hand control back to the factory.
    Handback {
        /// Stage attempt ID.
        attempt_id: String,
        /// Optional handback note passed to the resumed harness.
        #[arg(long)]
        note: Option<String>,
    },
    /// Focus a connected Rex.app client on a run's active pane (or specific attempt ID).
    Rex {
        /// Run ID or stage attempt ID.
        target: String,
        /// Optional explicit Rex client ID.
        #[arg(long)]
        client: Option<String>,
    },
    /// Promote an active Run parked in PR review wait to stacked delivery and start Change N+1 immediately (Track 2C).
    StackNext {
        /// Active Run ID.
        run_id: String,
    },
    /// Enable or disable opt-in `"Auto-Merge Stack When Green"` for a Run (Track 2C).
    AutoMerge {
        /// Run ID.
        run_id: String,
        /// Turn Auto-Merge Stack When Green ON.
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        /// Turn Auto-Merge Stack When Green OFF.
        #[arg(long, conflicts_with = "enable")]
        disable: bool,
    },
    /// Poll open PRs & active external waits for a Run immediately (Phase D2 #12).
    PollPr {
        /// Run ID.
        run_id: String,
    },
    /// Archive (or `--unarchive` restore) a finished Run from the Board DONE column (PR 3 / #28).
    Archive {
        /// Terminal Run ID.
        run_id: String,
        /// Restore a previously archived Run back onto the Board DONE column.
        #[arg(long, default_value_t = false)]
        unarchive: bool,
    },
    /// Resubmit a finished Run as a new linked Requirement + Run (`parent_run_id`, PR 3 / #28).
    Resubmit {
        /// Predecessor terminal Run ID.
        run_id: String,
        /// Optional override title (defaults to the predecessor Requirement's title).
        #[arg(long)]
        title: Option<String>,
        /// Optional follow-up notes appended to the original Requirement description.
        #[arg(long)]
        notes: Option<String>,
        /// Optional workflow playbook ID or YAML path override.
        #[arg(long)]
        workflow: Option<String>,
        /// Optional target harness profile override.
        #[arg(long)]
        harness: Option<String>,
    },
}

#[derive(Debug, Clone, Args)]
pub struct RunStartArgs {
    /// Target project slug or ID.
    #[arg(long)]
    pub project: String,

    /// Requirement title.
    #[arg(long)]
    pub title: String,

    /// Requirement description text.
    #[arg(long, conflicts_with = "desc_file")]
    pub desc: Option<String>,

    /// Read requirement description from a Markdown/text file.
    #[arg(long, conflicts_with = "desc")]
    pub desc_file: Option<PathBuf>,

    /// Restrict to specific repository slug(s) or ID(s) (defaults to all repos in the project).
    #[arg(long = "repo")]
    pub repos: Vec<String>,

    /// Optional Work Type (`story|feature|improvement|bug|refactor|spike|docs`).
    #[arg(long, value_enum)]
    pub kind: Option<CliRequirementWorkKind>,

    /// Optional Workflow playbook ID (`feature-sdlc-v2`, `bugfix-fast-v2`, `refactor-stacked-v2`, `research-spike-v2`, `doc-sync-v2`, `gsd-waves-v2`, `superpowers-tdd-v2`, `openspec-brownfield-v2`, `ralph-oracle-v2`, `bmad-agile-v2`), `default-sdlc-v1`, or path to a custom `.yaml` file. Omit to inherit the Project's configured default workflow.
    #[arg(long)]
    pub workflow: Option<String>,

    /// Optional per-Run target harness override (defaults to Project default -> Factory Global Default).
    #[arg(long)]
    pub harness: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct RunListArgs {
    /// Filter by project slug or ID.
    #[arg(long)]
    pub project: Option<String>,

    /// Show only runs needing human attention (gates, takeover, conflict, failure).
    #[arg(long, default_value_t = false)]
    pub attention: bool,

    /// Filter by canonical semantic column (`intake|discover|plan|implement|verify|pr_and_merge|done`).
    #[arg(long)]
    pub column: Option<String>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum GateCommand {
    /// List pending (or all) interactive gates.
    List {
        /// Include resolved and cancelled gates.
        #[arg(long, default_value_t = false)]
        all: bool,
        /// Filter by run ID.
        #[arg(long)]
        run: Option<String>,
    },
    /// Resolve a pending interactive gate (`HumanStageDecision`, `StageApproval`, or JSON response file).
    Resolve(GateResolveArgs),
}

#[derive(Debug, Clone, Args)]
pub struct GateResolveArgs {
    /// Gate ID to resolve.
    pub gate_id: String,

    /// Named transition for `HumanStageDecision` gates (e.g. `start`, `approve`, `revise`).
    #[arg(long, conflicts_with_all = ["approve", "revise", "response_json"])]
    pub transition: Option<String>,

    /// Approve a `StageApproval` gate (`{"approved": true}`).
    #[arg(long, conflicts_with_all = ["transition", "revise", "response_json"])]
    pub approve: bool,

    /// Reject/revise a `StageApproval` gate (`{"approved": false}`).
    #[arg(long, conflicts_with_all = ["transition", "approve", "response_json"])]
    pub revise: bool,

    /// Read full raw JSON response object from a file (supports `Ask`, `Brief`, `Grill`, etc.).
    #[arg(long, conflicts_with_all = ["transition", "approve", "revise"])]
    pub response_json: Option<PathBuf>,

    /// Optional note attached to the decision.
    #[arg(long)]
    pub note: Option<String>,

    /// Optional `plan.yaml` override file for `HumanStageDecision` gates with `allow_plan_edit=true`.
    #[arg(long)]
    pub plan_yaml: Option<PathBuf>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum PersonaCommand {
    /// List all registered personas.
    List,
    /// Show detailed configuration for one persona.
    Show {
        /// Persona ID.
        id: String,
    },
    /// Create or update a persona from a YAML or JSON definition file.
    Apply {
        /// Path to a YAML or JSON file matching `ResolvedPersona`.
        file: PathBuf,
    },
    /// Delete an unreferenced custom persona (built-in personas return 409).
    Delete {
        /// Persona ID.
        id: String,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum WorkflowCommand {
    /// List built-in Workflow v2 playbooks from the daemon catalog.
    List,
    /// Show stage pipeline and delivery policy for one workflow playbook.
    Show {
        /// Workflow ID (e.g. `refactor-stacked-v2`).
        id: String,
    },
    /// Validate a Workflow v2 (or legacy v1) YAML file completely offline.
    Validate {
        /// Path to workflow YAML file.
        file: PathBuf,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum MemoryCommand {
    /// Search durable memory via daemon SQLite FTS5.
    Search {
        /// Search query string.
        query: String,
        /// Maximum results to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// List memory promotion proposals.
    Proposals {
        /// Show only pending proposals.
        #[arg(long, default_value_t = false)]
        pending: bool,
    },
    /// Accept (or reject with `--reject`) a pending memory promotion proposal.
    Promote {
        /// Proposal ID.
        proposal_id: String,
        /// Reject instead of accepting and promoting.
        #[arg(long, default_value_t = false)]
        reject: bool,
    },
    /// List Tier-3 Awareness Feed entries.
    Awareness {
        /// Show only unacknowledged indexed entries.
        #[arg(long, default_value_t = false)]
        unacked: bool,
    },
    /// Acknowledge an Awareness Feed memory commit.
    Ack {
        /// Awareness event ID.
        event_id: String,
    },
    /// Revert an Awareness Feed memory commit.
    Revert {
        /// Awareness event ID.
        event_id: String,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum NodeCommand {
    /// List compute worker nodes and their toolchain probes.
    List,
    /// Configure per-Node `work_root` and/or `projects_root` paths (empty string clears override to inherit NodeGroup/default — Phase D2).
    Paths {
        /// Target Node ID (e.g. `local`).
        id: String,
        /// Explicit per-Node `work_root` override (pass `""` to inherit NodeGroup / daemon default).
        #[arg(long)]
        work_root: Option<String>,
        /// Explicit per-Node `projects_root` override (pass `""` to inherit NodeGroup / none).
        #[arg(long)]
        projects_root: Option<String>,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum PluginCommand {
    /// List registered built-in plugins and declarative external plugin profiles.
    List,
    /// Run a read-only health & authentication test for a configured external plugin profile (Phase D6).
    Test {
        /// Plugin profile ID (from `~/.aifragments-factory/plugins/*.yaml` or `--pr-plugin-id`).
        id: String,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliMergeMode {
    Squash,
    Merge,
    Rebase,
}

impl From<CliMergeMode> for MergeMode {
    fn from(value: CliMergeMode) -> Self {
        match value {
            CliMergeMode::Squash => MergeMode::Squash,
            CliMergeMode::Merge => MergeMode::Merge,
            CliMergeMode::Rebase => MergeMode::Rebase,
        }
    }
}

#[derive(Debug, Clone, Subcommand)]
pub enum PrCommand {
    /// List all factory-created PRs grouped across projects.
    List {
        /// Filter to a single project ID.
        #[arg(long)]
        project: Option<String>,
        /// Filter by PR state (`open`, `approved`, `checks_failed`, `changes_requested`, `merged`, `closed_without_merge`, `draft`).
        #[arg(long)]
        state: Option<String>,
        /// Include PRs from superseded historical plans.
        #[arg(long, default_value_t = false)]
        include_superseded: bool,
    },
    /// Poll one PR or all open active-plan PRs immediately (bypassing watcher poll backoff).
    Poll {
        /// Optional specific PR record ID (`pr-...`). Omit to poll all open active-plan PRs.
        id: Option<String>,
        /// Restrict bulk poll to a project ID.
        #[arg(long)]
        project: Option<String>,
        /// Restrict bulk poll to a run ID.
        #[arg(long)]
        run: Option<String>,
    },
    /// Execute a head-SHA-pinned Active Merge for an open PR record.
    Merge {
        /// Factory PR record ID (`pr-...`).
        id: String,
        /// Explicit expected head commit SHA (defaults to the recorded head SHA from the PR Registry).
        #[arg(long)]
        expected_head_sha: Option<String>,
        /// Optional merge mode override (`squash`, `merge`, `rebase`).
        #[arg(long, value_enum)]
        mode: Option<CliMergeMode>,
        /// Optional custom commit subject (`--subject`, Phase D2 #16).
        #[arg(long)]
        subject: Option<String>,
        /// Optional custom commit message body (`--body`, Phase D2 #16).
        #[arg(long = "body", alias = "message")]
        message: Option<String>,
    },
    /// Manually hide (or `--unhide`) a PR record from the default `/prs` view (Phase D2 #10).
    Hide {
        /// Factory PR record ID (`pr-...`).
        id: String,
        /// Restore a previously hidden PR record.
        #[arg(long, default_value_t = false)]
        unhide: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliFeedbackKind {
    Idea,
    Bug,
    Feature,
    Polish,
}

impl From<CliFeedbackKind> for FeedbackKind {
    fn from(value: CliFeedbackKind) -> Self {
        match value {
            CliFeedbackKind::Idea => FeedbackKind::Idea,
            CliFeedbackKind::Bug => FeedbackKind::Bug,
            CliFeedbackKind::Feature => FeedbackKind::Feature,
            CliFeedbackKind::Polish => FeedbackKind::Polish,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliRequirementWorkKind {
    Story,
    Feature,
    Improvement,
    Bug,
    Refactor,
    Spike,
    Docs,
}

impl From<CliRequirementWorkKind> for RequirementWorkKind {
    fn from(v: CliRequirementWorkKind) -> Self {
        match v {
            CliRequirementWorkKind::Story => RequirementWorkKind::Story,
            CliRequirementWorkKind::Feature => RequirementWorkKind::Feature,
            CliRequirementWorkKind::Improvement => RequirementWorkKind::Improvement,
            CliRequirementWorkKind::Bug => RequirementWorkKind::Bug,
            CliRequirementWorkKind::Refactor => RequirementWorkKind::Refactor,
            CliRequirementWorkKind::Spike => RequirementWorkKind::Spike,
            CliRequirementWorkKind::Docs => RequirementWorkKind::Docs,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliRequirementPriority {
    Urgent,
    High,
    Normal,
    Low,
}

impl From<CliRequirementPriority> for RequirementPriority {
    fn from(v: CliRequirementPriority) -> Self {
        match v {
            CliRequirementPriority::Urgent => RequirementPriority::Urgent,
            CliRequirementPriority::High => RequirementPriority::High,
            CliRequirementPriority::Normal => RequirementPriority::Normal,
            CliRequirementPriority::Low => RequirementPriority::Low,
        }
    }
}

#[derive(Debug, Clone, Subcommand)]
pub enum ReqCommand {
    /// Enqueue or idempotently upsert a `Queued` Requirement (0 worktrees, 0 tokens).
    Add(ReqAddArgs),
    /// List Requirements in the intake backlog (filterable by project, status, label, source).
    List(ReqListArgs),
    /// Batch-import `Queued` Requirements from a JSON file or stdin (`-`).
    Import(ReqImportArgs),
    /// Poll a configured external tracker plugin (e.g. `github`, `linear`) into the `Queued` backlog.
    Sync(ReqSyncArgs),
    /// Post an idempotent PR-link comment back to an imported Requirement's upstream tracker issue.
    CommentPr(ReqCommentPrArgs),
    /// Progress a `Queued` Requirement into a live `Run`.
    Start(ReqStartArgs),
}

#[derive(Debug, Clone, Args)]
pub struct ReqAddArgs {
    /// Target Project slug or ID.
    #[arg(long)]
    pub project: String,

    /// Short Requirement title.
    #[arg(long)]
    pub title: String,

    /// Optional detailed description (or use `--desc-file`).
    #[arg(long, conflicts_with = "desc_file")]
    pub desc: Option<String>,

    /// Read Requirement description from a file.
    #[arg(long, conflicts_with = "desc")]
    pub desc_file: Option<PathBuf>,

    /// Optional target repository slug(s) or ID(s) (repeatable).
    #[arg(long = "repo")]
    pub repos: Vec<String>,

    /// Optional Work Type (`story|feature|improvement|bug|refactor|spike|docs`; inferred from labels if omitted).
    #[arg(long, value_enum)]
    pub kind: Option<CliRequirementWorkKind>,

    /// Priority (`urgent|high|normal|low`).
    #[arg(long, value_enum, default_value_t = CliRequirementPriority::Normal)]
    pub priority: CliRequirementPriority,

    /// Optional labels (repeatable).
    #[arg(long = "label")]
    pub labels: Vec<String>,

    /// Optional preferred Workflow v2 playbook ID hint.
    #[arg(long)]
    pub workflow: Option<String>,

    /// Optional external source plugin ID for idempotent dedup (requires `--external-id`).
    #[arg(long, requires = "external_id")]
    pub external_plugin: Option<String>,

    /// Optional stable external identifier for idempotent dedup (defaults source plugin to `cli`).
    #[arg(long)]
    pub external_id: Option<String>,

    /// Optional human-readable external key (e.g. `LIN-412`, `org/repo#184`).
    #[arg(long, requires = "external_id")]
    pub external_key: Option<String>,

    /// Optional http(s) URL linking to the upstream ticket.
    #[arg(long, requires = "external_id")]
    pub external_url: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct ReqListArgs {
    /// Filter by Project slug or ID.
    #[arg(long)]
    pub project: Option<String>,

    /// Filter by status (`queued|active|waiting_for_human|completed|archived`).
    #[arg(long)]
    pub status: Option<String>,

    /// Filter by label.
    #[arg(long)]
    pub label: Option<String>,

    /// Filter by external `source_plugin` (e.g. `mcp`, `github`, `linear`, `feedback`).
    #[arg(long)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct ReqImportArgs {
    /// JSON file path containing either an `ImportRequirementsRequest` object or a JSON array of items (`-` for stdin).
    pub file: String,

    /// Allow updating title/description/labels even when a matching external_ref is already non-Queued.
    #[arg(long, default_value_t = false)]
    pub force_update_non_queued: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ReqSyncArgs {
    /// Target Project slug or ID.
    #[arg(long)]
    pub project: String,

    /// Installed coordinator tracker plugin ID (e.g. `github`, `linear`).
    #[arg(long)]
    pub plugin: String,

    /// Upstream tracker repository or scope identifier (e.g. `owner/repo` for GitHub Issues).
    #[arg(long)]
    pub repo: Option<String>,

    /// Filter upstream issues by label (repeatable, e.g. `--label factory-intake`).
    #[arg(long = "label")]
    pub labels: Vec<String>,

    /// Optional upstream milestone filter.
    #[arg(long)]
    pub milestone: Option<String>,

    /// Optional upstream assignee filter.
    #[arg(long)]
    pub assignee: Option<String>,

    /// Optional upstream issue state filter (e.g. `open`, `closed`, `all`).
    #[arg(long)]
    pub state: Option<String>,

    /// Maximum number of upstream issues fetched per poll.
    #[arg(long)]
    pub limit: Option<u32>,

    /// Default Factory repository slug(s) or ID(s) to bind to imported Requirements (repeatable).
    #[arg(long = "target-repo")]
    pub target_repos: Vec<String>,

    /// Default preferred Workflow v2 ID for imported Requirements.
    #[arg(long)]
    pub workflow: Option<String>,

    /// Additional plugin-specific JSON config object merged with the convenience flags above.
    #[arg(long)]
    pub config_json: Option<String>,

    /// Preview fetched issues without mutating SQLite or advancing the sync cursor.
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,

    /// Ignore any stored incremental cursor and perform a fresh bounded poll.
    #[arg(long, default_value_t = false)]
    pub reset_cursor: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ReqCommentPrArgs {
    /// Imported Requirement ID whose upstream tracker issue will receive the PR link comment.
    pub requirement_id: String,

    /// Credential-free HTTPS Pull Request URL to post back to the upstream issue.
    #[arg(long)]
    pub pr_url: String,

    /// Optional PR number for concise display.
    #[arg(long)]
    pub pr_number: Option<u32>,

    /// Optional repository slug label.
    #[arg(long)]
    pub repo_slug: Option<String>,

    /// Optional Factory Run ID for traceability.
    #[arg(long)]
    pub run_id: Option<String>,

    /// Optional Change slug for traceability.
    #[arg(long)]
    pub change_slug: Option<String>,

    /// Optional plugin-specific JSON config object.
    #[arg(long)]
    pub config_json: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct ReqStartArgs {
    /// Queued Requirement ID to start.
    pub requirement_id: String,

    /// Override target repository slug(s) or ID(s) (repeatable).
    #[arg(long = "repo")]
    pub repos: Vec<String>,

    /// Override Workflow v2 playbook ID or `.yaml` file path.
    #[arg(long)]
    pub workflow: Option<String>,

    /// Skip an initial `enqueue` human gate stage and enter the next stage directly.
    #[arg(long, default_value_t = false)]
    pub skip_enqueue: bool,

    /// Optional per-Run target harness override.
    #[arg(long)]
    pub harness: Option<String>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum TokenCommand {
    /// Issue a new scoped bearer token in local `auth.db` (prints plaintext token once).
    Create {
        /// Comma-separated scopes: read_only, intake, operator, admin.
        #[arg(long, default_value = "intake,read_only")]
        scope: String,
        /// Human-readable token label.
        #[arg(long, default_value = "integration")]
        label: String,
    },
    /// List issued bearer tokens (prefixes & scopes only; never prints secrets).
    List,
    /// Revoke a bearer token by ID.
    Revoke {
        /// Token ID (`tok-...`).
        id: String,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum FeedbackCommand {
    /// Capture a local feedback item into SQLite.
    Add {
        /// Short feedback title.
        title: String,
        /// Category (`idea|bug|feature|polish`).
        #[arg(long, value_enum, default_value_t = CliFeedbackKind::Idea)]
        kind: CliFeedbackKind,
        /// Optional detailed notes.
        #[arg(long, default_value = "")]
        notes: String,
        /// Optional project ID context.
        #[arg(long)]
        project: Option<String>,
        /// Optional run ID context.
        #[arg(long)]
        run: Option<String>,
        /// Optional stage ID context.
        #[arg(long)]
        stage: Option<String>,
    },
    /// List all local feedback items.
    List,
    /// Promote a local feedback item into a `Queued` Requirement.
    Promote {
        /// Feedback item ID.
        id: String,
        /// Target Project slug or ID (optional if feedback already records `project_id`).
        #[arg(long)]
        project: Option<String>,
        /// Optional target repository slug(s) or ID(s).
        #[arg(long = "repo")]
        repos: Vec<String>,
        /// Optional Work Type (`story|feature|improvement|bug|refactor|spike|docs`; inferred from feedback kind if omitted).
        #[arg(long, value_enum)]
        kind: Option<CliRequirementWorkKind>,
        /// Priority (`urgent|high|normal|low`).
        #[arg(long, value_enum, default_value_t = CliRequirementPriority::Normal)]
        priority: CliRequirementPriority,
        /// Optional labels.
        #[arg(long = "label")]
        labels: Vec<String>,
        /// Optional preferred workflow ID.
        #[arg(long)]
        workflow: Option<String>,
    },
    /// Export local feedback items as Markdown (stdout or `--output <file>`).
    Export {
        /// Write Markdown output to a file instead of stdout.
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliExportFormat {
    Sqlite,
    Bundle,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliImportMode {
    Merge,
    SkipExisting,
    ReplaceProject,
}

impl From<CliImportMode> for ImportMode {
    fn from(m: CliImportMode) -> Self {
        match m {
            CliImportMode::Merge => ImportMode::Merge,
            CliImportMode::SkipExisting => ImportMode::SkipExisting,
            CliImportMode::ReplaceProject => ImportMode::ReplaceProject,
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct ExportArgs {
    /// Export format: `sqlite` (private online backup) or `bundle` (sanitized JSON/YAML).
    #[arg(long, value_enum, default_value_t = CliExportFormat::Bundle)]
    pub format: CliExportFormat,

    /// Output file path (required for `--format sqlite`; prints to stdout if omitted for `bundle`).
    #[arg(short = 'o', long)]
    pub output: Option<PathBuf>,

    /// Optional Project slug(s) or ID(s) to include (repeatable; all projects if omitted).
    #[arg(long = "project")]
    pub projects: Vec<String>,

    /// Comma-separated or repeatable entities (`projects,repositories,nodes,personas,mcp,requirements,runs`).
    #[arg(long = "entities")]
    pub entities: Vec<String>,

    /// Include full foreign-key closure automatically (default: true).
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub with_deps: bool,

    /// Include historical Runs, Plans, Changes, StageAttempts, Artifacts, Gates, and Task Memory.
    #[arg(long, default_value_t = false)]
    pub include_runs: bool,

    /// Include telemetry metadata flag in bundle scope.
    #[arg(long, default_value_t = false)]
    pub include_telemetry: bool,

    /// Redact machine-local filesystem paths across projects, repos, nodes, workspaces, and personas.
    #[arg(long, default_value_t = false)]
    pub redact_paths: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ImportArgs {
    /// Bundle JSON or YAML file path (`-` for stdin).
    pub file: String,

    /// Preview add/update/skip counts and redaction warnings without mutating SQLite.
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,

    /// Conflict resolution mode (`merge`, `skip-existing`, or `replace-project`).
    #[arg(long, value_enum, default_value_t = CliImportMode::Merge)]
    pub mode: CliImportMode,

    /// Remap imported Node IDs (`old=new`, repeatable).
    #[arg(long = "remap-node")]
    pub remap_nodes: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct CompletionsArgs {
    /// Target shell (`fish`, `zsh`, `bash`).
    #[arg(value_enum)]
    pub shell: Shell,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorCheck {
    pub name: String,
    pub ok: bool,
    pub required: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub checks: Vec<DoctorCheck>,
}

/// Derive a clean URL-safe slug from an arbitrary name or directory name.
pub fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "project".into()
    } else {
        trimmed
    }
}

fn normalize_git_url_for_dedup(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let without_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    if let Some((scheme, rest)) = without_git.split_once("://") {
        let (auth_host, path_part) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        let norm_auth_host = match auth_host.rsplit_once('@') {
            Some((user, host)) => format!("{user}@{}", host.to_ascii_lowercase()),
            None => auth_host.to_ascii_lowercase(),
        };
        return format!(
            "{}://{norm_auth_host}{path_part}",
            scheme.to_ascii_lowercase()
        );
    }
    if let Some((left, path_part)) = without_git.split_once(':')
        && let Some((user, host)) = left.rsplit_once('@')
    {
        return format!("{user}@{}:{path_part}", host.to_ascii_lowercase());
    }
    without_git.to_string()
}

fn derive_repo_name_from_git_url(raw_url: &str, fallback_idx: usize) -> String {
    let trimmed = raw_url.trim().trim_end_matches('/');
    let without_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let last_segment = without_git
        .rsplit(['/', ':'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    last_segment
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("repo-{fallback_idx}"))
}

/// Build a `CreateProjectRequest` from local Git repository paths and/or zero-checkout `--git-url`
/// managed mirrors, deduplicating canonical paths/URLs, disambiguating derived slugs, resolving the
/// real default branch (`--default-branch` -> `origin/HEAD` -> `main`/`master` -> current branch,
/// or `main` for remote URLs), and detecting `AGENTS.md`.
pub fn build_project_add_request(args: &ProjectAddArgs) -> CliResult<CreateProjectRequest> {
    if args.paths.is_empty() && args.git_urls.is_empty() {
        return Err(CliError::Message(
            "provide at least one local repository path or --git-url <URL>".into(),
        ));
    }
    let mut repos = Vec::with_capacity(args.paths.len() + args.git_urls.len());
    let mut seen_paths = BTreeSet::new();
    let mut seen_urls = BTreeSet::new();
    let mut seen_slugs = BTreeSet::new();
    let mut first_repo_name: Option<String> = None;

    let mut git_roots: Vec<PathBuf> = Vec::with_capacity(args.paths.len());
    for raw_path in &args.paths {
        let canonical = std::fs::canonicalize(raw_path).map_err(|e| {
            CliError::Message(format!(
                "repository path `{}` is not accessible: {e}",
                raw_path.display()
            ))
        })?;
        if !canonical.is_dir() {
            return Err(CliError::Message(format!(
                "repository path `{}` is not a directory",
                canonical.display()
            )));
        }
        // P1 #3: Verify directory is a real Git repository and resolve its worktree root.
        let git_root = verify_git_repo_root(&canonical)?;
        let canonical_str = git_root.to_string_lossy().into_owned();
        if !seen_paths.insert(canonical_str.clone()) {
            return Err(CliError::Message(format!(
                "duplicate repository path `{canonical_str}`"
            )));
        }
        git_roots.push(git_root);
    }

    // P2 #15: Compute longest common ancestor directory for multi-repo projects so nested
    // subdirectories (`services/api`, `clients/web`) preserve their relative structure!
    let common_root: Option<PathBuf> = if git_roots.len() > 1 {
        let mut common = git_roots[0]
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        for root in &git_roots[1..] {
            while !common.as_os_str().is_empty() && !root.starts_with(&common) {
                if !common.pop() {
                    break;
                }
            }
        }
        if common.components().count() > 1 {
            Some(common)
        } else {
            None
        }
    } else {
        None
    };

    for (idx, git_root) in git_roots.iter().enumerate() {
        let canonical_str = git_root.to_string_lossy().into_owned();
        let dir_name = git_root
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("repo-{}", idx + 1));
        if first_repo_name.is_none() {
            first_repo_name = Some(dir_name.clone());
        }

        // P2 #2: Deterministic slug disambiguation when two repos share a basename (e.g. frontend/api, backend/api).
        let base_slug = slugify(&dir_name);
        let mut repo_slug = base_slug.clone();
        let mut suffix = 2u32;
        while !seen_slugs.insert(repo_slug.clone()) {
            repo_slug = format!("{base_slug}-{suffix}");
            suffix += 1;
        }

        let default_branch = if let Some(ref explicit) = args.default_branch {
            let b = explicit.trim();
            if b.is_empty() {
                return Err(CliError::Message(
                    "--default-branch must not be empty".into(),
                ));
            }
            b.to_string()
        } else {
            detect_git_default_branch(git_root).ok_or_else(|| {
                CliError::Message(format!(
                    "could not determine default branch for `{}`; pass --default-branch <name>",
                    git_root.display()
                ))
            })?
        };
        let default_branch = verify_git_branch_has_commit(git_root, &repo_slug, &default_branch)?;

        let in_repo_memory_paths = if !args.in_repo_memory.is_empty() {
            args.in_repo_memory.clone()
        } else if git_root.join("AGENTS.md").is_file() {
            vec!["AGENTS.md".into()]
        } else {
            vec![]
        };

        // RFC-006 §3.4: Auto-infer credential-free `git_url` from `origin` (never printing raw URL on rejection!).
        let git_url = Command::new("git")
            .args(["-C", &canonical_str, "remote", "get-url", "origin"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                let raw = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if raw.is_empty() {
                    return None;
                }
                match validate_credential_free_git_url(&raw) {
                    Ok(()) => Some(raw),
                    Err(err) => {
                        eprintln!(
                            "warning: ignoring `origin` remote for `{repo_slug}` ({err}); configure a credential-free git_url manually"
                        );
                        None
                    }
                }
            });
        let raw_rel = common_root
            .as_ref()
            .and_then(|cr| git_root.strip_prefix(cr).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or(dir_name);
        let rel_path = validate_portable_rel_path(&raw_rel).ok().map(|()| raw_rel);

        if let Some(ref url) = git_url {
            seen_urls.insert(normalize_git_url_for_dedup(url));
        }

        repos.push(CreateRepositoryInput {
            slug: repo_slug,
            git_url,
            rel_path,
            local_path: canonical_str,
            default_branch,
            arch_role: args.arch_role.clone(),
            in_repo_memory_paths,
            delivery_mode: None,
            pr_plugin_id: None,
        });
    }

    for (idx, raw_url) in args.git_urls.iter().enumerate() {
        let trimmed = raw_url.trim();
        if trimmed.is_empty() {
            return Err(CliError::Message("--git-url must not be empty".into()));
        }
        // P0: NEVER interpolate the rejected URL into the error message (may contain embedded secrets!).
        validate_credential_free_git_url(trimmed)
            .map_err(|e| CliError::Message(format!("invalid --git-url #{}: {e}", idx + 1)))?;
        let norm_key = normalize_git_url_for_dedup(trimmed);
        if !seen_urls.insert(norm_key) {
            return Err(CliError::Message(format!(
                "duplicate --git-url #{} (matches an earlier repository URL or local checkout origin)",
                idx + 1
            )));
        }
        let repo_name = derive_repo_name_from_git_url(trimmed, repos.len() + idx + 1);
        if first_repo_name.is_none() {
            first_repo_name = Some(repo_name.clone());
        }
        let base_slug = slugify(&repo_name);
        let mut repo_slug = base_slug.clone();
        let mut suffix = 2u32;
        while !seen_slugs.insert(repo_slug.clone()) {
            repo_slug = format!("{base_slug}-{suffix}");
            suffix += 1;
        }
        let default_branch = match args.default_branch.as_deref() {
            Some(explicit) => {
                let b = explicit.trim();
                if b.is_empty() {
                    return Err(CliError::Message(
                        "--default-branch must not be empty".into(),
                    ));
                }
                b.to_string()
            }
            None => "main".into(),
        };
        repos.push(CreateRepositoryInput {
            slug: repo_slug,
            git_url: Some(trimmed.to_string()),
            rel_path: None,
            local_path: String::new(),
            default_branch,
            arch_role: args.arch_role.clone(),
            in_repo_memory_paths: args.in_repo_memory.clone(),
            delivery_mode: None,
            pr_plugin_id: None,
        });
    }

    let first_name = first_repo_name.unwrap_or_else(|| "project".into());
    let name = args.name.clone().unwrap_or_else(|| first_name.clone());
    let slug = args.slug.clone().unwrap_or_else(|| slugify(&name));
    let memory_root = match &args.memory_root {
        Some(dir) => {
            let abs = if dir.is_absolute() {
                dir.clone()
            } else {
                std::env::current_dir()
                    .map_err(|e| CliError::Message(e.to_string()))?
                    .join(dir)
            };
            Some(abs.to_string_lossy().into_owned())
        }
        None => None,
    };

    Ok(CreateProjectRequest {
        memory_templates: Vec::new(),
        slug,
        name,
        workflow_id: args
            .workflow
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        memory_root,
        trust_project_pi: args.trust_pi,
        strict_arch_blocking: args.strict_arch,
        default_harness_id: None,
        pr_plugin_id: args
            .pr_plugin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        repositories: repos,
    })
}

fn verify_git_repo_root(dir: &Path) -> CliResult<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(dir)
        .output()
        .map_err(|e| CliError::Message(format!("failed to invoke `git`: {e}")))?;
    if !out.status.success() {
        return Err(CliError::Message(format!(
            "`{}` is not a Git repository (run `git init` or pass a valid Git checkout)",
            dir.display()
        )));
    }
    let raw_stdout = std::str::from_utf8(&out.stdout).map_err(|_| {
        CliError::Message(format!(
            "Git worktree root for `{}` is not valid UTF-8 and cannot be represented in API payloads",
            dir.display()
        ))
    })?;
    let root = raw_stdout.trim_end_matches(['\r', '\n']);
    if root.is_empty() {
        return Err(CliError::Message(format!(
            "`{}` did not return a Git worktree root",
            dir.display()
        )));
    }
    let canonical = std::fs::canonicalize(root)
        .map_err(|e| CliError::Message(format!("cannot canonicalize Git root `{root}`: {e}")))?;
    if canonical.to_str().is_none() {
        return Err(CliError::Message(format!(
            "canonical Git root for `{}` is not valid UTF-8",
            dir.display()
        )));
    }
    Ok(canonical)
}

/// Resolve the repository's default branch without misidentifying an active feature branch:
/// 1. `git symbolic-ref --short refs/remotes/origin/HEAD` (strip `origin/`)
/// 2. Existing local `refs/heads/main` or `refs/heads/master`
/// 3. Fallback to current `HEAD` branch (`git symbolic-ref --short HEAD`)
fn detect_git_default_branch(repo_dir: &Path) -> Option<String> {
    if let Ok(out) = Command::new("git")
        .args(["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .current_dir(repo_dir)
        .output()
        && out.status.success()
    {
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stripped = raw.strip_prefix("origin/").unwrap_or(&raw).trim();
        if !stripped.is_empty() {
            return Some(stripped.to_string());
        }
    }
    for candidate in ["main", "master"] {
        if let Ok(out) = Command::new("git")
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{candidate}"),
            ])
            .current_dir(repo_dir)
            .output()
            && out.status.success()
        {
            return Some(candidate.to_string());
        }
    }
    let out = Command::new("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(repo_dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if branch.is_empty() {
        None
    } else {
        Some(branch)
    }
}

/// Normalize `default_branch` as a local branch name and verify that `refs/heads/<branch>`
/// resolves to an existing local commit in `repo_dir` — rejecting qualified tag/remote refs,
/// empty (`git init` with unborn HEAD) repos, missing local tracking branches for
/// `origin/<branch>`, and mismatched `--default-branch` flags up front with an actionable hint.
fn verify_git_branch_has_commit(
    repo_dir: &Path,
    repo_slug: &str,
    default_branch: &str,
) -> CliResult<String> {
    let branch = factory_domain::normalize_default_branch_name(default_branch)
        .map_err(|reason| CliError::Message(format!("repository `{repo_slug}` {reason}")))?;
    let branch_commit_spec = format!("refs/heads/{branch}^{{commit}}");
    if let Ok(out) = Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &branch_commit_spec,
        ])
        .current_dir(repo_dir)
        .output()
        && out.status.success()
    {
        return Ok(branch);
    }

    let remote_spec = format!("refs/remotes/origin/{branch}^{{commit}}");
    if let Ok(out) = Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &remote_spec,
        ])
        .current_dir(repo_dir)
        .output()
        && out.status.success()
    {
        return Err(CliError::Message(format!(
            "repository `{repo_slug}` at `{}` has remote default branch `origin/{branch}` but no local branch `{branch}`; create it first (e.g. git -C '{}' branch {branch} origin/{branch})",
            repo_dir.display(),
            repo_dir.display()
        )));
    }

    let head_has_commit = Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            "HEAD^{commit}",
        ])
        .current_dir(repo_dir)
        .output()
        .is_ok_and(|o| o.status.success());

    if !head_has_commit {
        return Err(CliError::Message(format!(
            "repository `{repo_slug}` at `{}` has no commits yet (unborn branch `{branch}`); create an initial commit first (e.g. git -C '{}' commit --allow-empty -m \"chore: initial commit\")",
            repo_dir.display(),
            repo_dir.display()
        )));
    }

    match detect_git_default_branch(repo_dir) {
        Some(detected) if detected != branch => Err(CliError::Message(format!(
            "repository `{repo_slug}` at `{}` does not have branch or commit `{branch}` (detected default branch: `{detected}`)",
            repo_dir.display()
        ))),
        _ => Err(CliError::Message(format!(
            "repository `{repo_slug}` at `{}` does not have branch or commit `{branch}`",
            repo_dir.display()
        ))),
    }
}

/// Build and validate the JSON response object for `factory gate resolve` against the pending gate's type (P1 #5).
pub fn build_and_validate_gate_resolve_payload(
    args: &GateResolveArgs,
    gate: &GateRecord,
) -> CliResult<serde_json::Value> {
    if gate.status != GateStatus::Pending {
        return Err(CliError::Message(format!(
            "gate `{}` is not pending (status={:?})",
            gate.id, gate.status
        )));
    }

    let mut payload = if let Some(ref json_path) = args.response_json {
        let raw = std::fs::read_to_string(json_path).map_err(|e| {
            CliError::Message(format!("failed to read `{}`: {e}", json_path.display()))
        })?;
        let val = serde_json::from_str::<serde_json::Value>(&raw).map_err(|e| {
            CliError::Message(format!("invalid JSON in `{}`: {e}", json_path.display()))
        })?;
        if !val.is_object() {
            return Err(CliError::Message(format!(
                "`{}` must contain a JSON object",
                json_path.display()
            )));
        }
        val
    } else if let Some(ref transition) = args.transition {
        let GatePayload::HumanStageDecision {
            ref transitions, ..
        } = gate.request
        else {
            return Err(CliError::Message(format!(
                "--transition can only be used with HumanStageDecision gates (gate `{}` is {:?})",
                gate.id, gate.gate_type
            )));
        };
        let trimmed = transition.trim();
        if trimmed.is_empty() {
            return Err(CliError::Message("--transition must not be empty".into()));
        }
        if !transitions.iter().any(|t| t == trimmed) {
            return Err(CliError::Message(format!(
                "transition `{trimmed}` is not valid for gate `{}` (allowed: {})",
                gate.id,
                transitions.join(", ")
            )));
        }
        serde_json::json!({ "transition": trimmed })
    } else if args.approve || args.revise {
        if gate.gate_type != GateType::StageApproval {
            return Err(CliError::Message(format!(
                "--approve/--revise can only be used with StageApproval gates (gate `{}` is {:?}; use --transition or --response-json)",
                gate.id, gate.gate_type
            )));
        }
        serde_json::json!({ "approved": args.approve })
    } else {
        return Err(CliError::Message(
            "specify one of --transition <name>, --approve, --revise, or --response-json <file>"
                .into(),
        ));
    };

    if let Some(ref note) = args.note
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("note".into(), serde_json::Value::String(note.clone()));
    }
    if let Some(ref plan_path) = args.plan_yaml {
        match &gate.request {
            GatePayload::HumanStageDecision {
                allow_plan_edit: true,
                ..
            } => {}
            GatePayload::HumanStageDecision {
                allow_plan_edit: false,
                ..
            } => {
                return Err(CliError::Message(format!(
                    "gate `{}` does not allow plan edits (`allow_plan_edit=false`)",
                    gate.id
                )));
            }
            _ => {
                return Err(CliError::Message(format!(
                    "--plan-yaml is only supported on HumanStageDecision gates (gate `{}` is {:?})",
                    gate.id, gate.gate_type
                )));
            }
        }
        let yaml = std::fs::read_to_string(plan_path).map_err(|e| {
            CliError::Message(format!(
                "failed to read plan YAML `{}`: {e}",
                plan_path.display()
            ))
        })?;
        payload
            .as_object_mut()
            .expect("payload validated as JSON object")
            .insert("plan_yaml".into(), serde_json::Value::String(yaml));
    }
    Ok(payload)
}

/// Parse a canonical snake-case semantic board column name (P2 #4).
pub fn parse_semantic_board_column(raw: &str) -> CliResult<SemanticBoardColumn> {
    let lower = raw.trim().to_ascii_lowercase();
    serde_json::from_value::<SemanticBoardColumn>(serde_json::Value::String(lower.clone()))
        .map_err(|_| {
            CliError::Message(format!(
                "unknown semantic board column `{raw}`; valid columns: intake, discover, plan, implement, verify, pr_and_merge, done"
            ))
        })
}

/// Resolve a `--workflow` argument to `Option<String>` (`None` for legacy `default-sdlc-v1`,
/// built-in YAML for built-in v2 IDs, or file contents for custom YAML paths).
pub fn resolve_workflow_yaml_arg(raw: &str) -> CliResult<Option<String>> {
    resolve_workflow_yaml_arg_in_config_dir(raw, None)
}

/// Resolve a `--workflow` argument against an initialized local `<config-dir>/workflows/` directory
/// when present (falling back to compiled-in built-ins only for uninitialized legacy setups),
/// or from an explicit YAML file path.
pub fn resolve_workflow_yaml_arg_in_config_dir(
    raw: &str,
    config_dir: Option<&Path>,
) -> CliResult<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "default-sdlc-v1" {
        return Ok(None);
    }

    if let Some(dir) = config_dir
        && is_initialized_config_dir(dir)
    {
        let loaded = load_config_workflows(dir).map_err(CliError::Message)?;
        if let Some((_, yaml)) = loaded.into_iter().find(|(spec, _)| spec.id == trimmed) {
            return Ok(Some(yaml));
        }
        let path = Path::new(trimmed);
        if path.is_file() {
            let yaml = std::fs::read_to_string(path).map_err(|e| {
                CliError::Message(format!(
                    "failed to read workflow file `{}`: {e}",
                    path.display()
                ))
            })?;
            factory_engine::parse_and_validate_workflow_v2(&yaml).map_err(|e| {
                CliError::Message(format!("invalid workflow YAML `{}`: {e}", path.display()))
            })?;
            return Ok(Some(yaml));
        }
        return Err(CliError::Message(format!(
            "unknown workflow `{trimmed}` in config directory `{}` (check `{}/workflows/` or run `factory config update --workflows`, or pass an existing .yaml file path)",
            dir.display(),
            dir.display()
        )));
    }

    if let Some(builtin) = factory_engine::load_builtin_workflow_yaml(trimmed) {
        return Ok(Some(builtin.to_string()));
    }
    let path = Path::new(trimmed);
    if path.is_file() {
        let yaml = std::fs::read_to_string(path).map_err(|e| {
            CliError::Message(format!(
                "failed to read workflow file `{}`: {e}",
                path.display()
            ))
        })?;
        factory_engine::parse_and_validate_workflow_v2(&yaml).map_err(|e| {
            CliError::Message(format!("invalid workflow YAML `{}`: {e}", path.display()))
        })?;
        return Ok(Some(yaml));
    }
    Err(CliError::Message(format!(
        "unknown workflow `{trimmed}`: expected one of feature-sdlc-v2, bugfix-fast-v2, refactor-stacked-v2, research-spike-v2, doc-sync-v2, gsd-waves-v2, superpowers-tdd-v2, openspec-brownfield-v2, ralph-oracle-v2, bmad-agile-v2, default-sdlc-v1, or an existing .yaml file path"
    )))
}

/// Bounded asynchronous subprocess probe with timeout & `kill_on_drop(true)` cleanup (P1 #7).
pub async fn probe_tool_with_timeout(
    binary: &str,
    args: &[&str],
    required: bool,
    timeout: Duration,
) -> DoctorCheck {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return DoctorCheck {
                name: binary.to_string(),
                ok: false,
                required,
                detail: format!("not found ({err})"),
            };
        }
    };

    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) if out.status.success() => {
            let line = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("available")
                .trim()
                .to_string();
            DoctorCheck {
                name: binary.to_string(),
                ok: true,
                required,
                detail: if line.is_empty() {
                    "available".into()
                } else {
                    line
                },
            }
        }
        Ok(Ok(out)) => DoctorCheck {
            name: binary.to_string(),
            ok: false,
            required,
            detail: format!("exited with {}", out.status),
        },
        Ok(Err(err)) => DoctorCheck {
            name: binary.to_string(),
            ok: false,
            required,
            detail: format!("probe I/O error ({err})"),
        },
        Err(_) => DoctorCheck {
            name: binary.to_string(),
            ok: false,
            required,
            detail: format!("timed out after {}ms", timeout.as_millis()),
        },
    }
}

pub async fn collect_doctor_report(url: &str) -> DoctorReport {
    collect_doctor_report_with_config_dir(url, None).await
}

pub async fn collect_doctor_report_with_config_dir(
    url: &str,
    config_dir: Option<&Path>,
) -> DoctorReport {
    let probe_timeout = Duration::from_secs(3);
    let (git_c, rex_c, pi_c, gh_c) = tokio::join!(
        probe_tool_with_timeout("git", &["--version"], true, probe_timeout),
        probe_tool_with_timeout("rex", &["--version"], true, probe_timeout),
        probe_tool_with_timeout("pi", &["--version"], true, probe_timeout),
        probe_tool_with_timeout("gh", &["--version"], false, probe_timeout),
    );
    let mut checks = vec![git_c, rex_c, pi_c, gh_c];

    let data_root = lifecycle::resolve_data_root(config_dir);
    match inspect_config_status(&data_root) {
        Ok(st) => {
            let has_errors = !st.workflow_errors.is_empty() || !st.persona_errors.is_empty();
            let detail = if st.initialized {
                let mut notes = vec![format!(
                    "{} (initialized, {} workflow(s), {} persona file(s), db v{}/v{})",
                    st.config_dir,
                    st.workflows_count,
                    st.personas_file_count,
                    st.db_schema_version.unwrap_or(0),
                    st.latest_schema_version,
                )];
                if st.migrations_pending
                    || !st.outdated_builtin_workflows.is_empty()
                    || !st.outdated_builtin_personas.is_empty()
                {
                    notes.push("run `factory config update` to apply updates/migrations".into());
                }
                if has_errors {
                    notes.extend(st.workflow_errors);
                    notes.extend(st.persona_errors);
                }
                notes.join("; ")
            } else if st.legacy_detected {
                format!(
                    "{} (legacy state.db without config.yaml — run `factory config update` to materialize local workflows/ & personas/)",
                    st.config_dir
                )
            } else if st.exists {
                format!(
                    "{} (exists, uninitialized — run `factory config init`)",
                    st.config_dir
                )
            } else {
                format!(
                    "{} (not initialized — run `factory config init` or `factory up`)",
                    st.config_dir
                )
            };
            checks.push(DoctorCheck {
                name: "config_dir".into(),
                ok: !has_errors,
                required: false,
                detail,
            });
        }
        Err(err) => checks.push(DoctorCheck {
            name: "config_dir".into(),
            ok: false,
            required: false,
            detail: format!("{} ({err})", data_root.display()),
        }),
    }

    match FactoryClient::new(url) {
        Ok(client) => match client.health().await {
            Ok(h) => {
                checks.push(DoctorCheck {
                    name: "daemon".into(),
                    ok: h.ok,
                    required: false,
                    detail: format!(
                        "reachable at {} (v{}, mode={})",
                        client.base_url_str(),
                        h.version,
                        if h.demo_mode { "demo" } else { "live" }
                    ),
                });
                // RFC-006 §3.4 (P1 #7): Advisory origin-consistency check for local checkouts with `git_url`.
                if !h.demo_mode
                    && let Ok(snap) = client.state().await
                {
                    let mut mismatches = Vec::new();
                    for repo in &snap.repositories {
                        let Some(ref expected_url) = repo.git_url else {
                            continue;
                        };
                        if repo.local_path.trim().is_empty()
                            || !Path::new(&repo.local_path).is_dir()
                        {
                            continue;
                        }
                        if let Ok(out) = Command::new("git")
                            .args(["-C", &repo.local_path, "remote", "get-url", "origin"])
                            .output()
                            && out.status.success()
                        {
                            let actual = String::from_utf8_lossy(&out.stdout).trim().to_string();
                            if validate_credential_free_git_url(&actual).is_ok()
                                && factory_engine::normalize_git_remote_for_compare(&actual)
                                    != factory_engine::normalize_git_remote_for_compare(
                                        expected_url,
                                    )
                            {
                                mismatches.push(format!(
                                    "repo `{}` origin differs from configured git_url",
                                    repo.slug
                                ));
                            }
                        }
                    }
                    if !mismatches.is_empty() {
                        checks.push(DoctorCheck {
                            name: "repo_remotes".into(),
                            ok: false,
                            required: false,
                            detail: mismatches.join("; "),
                        });
                    }
                }
            }
            Err(err) => checks.push(DoctorCheck {
                name: "daemon".into(),
                ok: false,
                required: false,
                detail: format!("not reachable at {url} ({err})"),
            }),
        },
        Err(err) => checks.push(DoctorCheck {
            name: "daemon".into(),
            ok: false,
            required: false,
            detail: err.to_string(),
        }),
    }

    let ok = checks.iter().filter(|c| c.required).all(|c| c.ok);
    DoctorReport { ok, checks }
}

fn open_browser_url(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open").arg(url).spawn();
}

fn print_json<T: Serialize>(val: &T) -> CliResult<()> {
    let s = serde_json::to_string_pretty(val)
        .map_err(|e| CliError::Message(format!("JSON serialization failed: {e}")))?;
    println!("{s}");
    Ok(())
}

/// Resolve whether color output is disabled via `--no-color` or non-empty `NO_COLOR`.
pub fn resolve_no_color(cli_no_color: bool) -> bool {
    cli_no_color || std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
}

/// Resolve the target URL and optional local auto-spawn bind address for `factory up`.
/// - Explicit `--bind` takes precedence over `--url`/`FACTORY_URL` and MUST be a loopback IP.
/// - Auto-spawning a local daemon is permitted ONLY for loopback `http://` URLs with an empty/root base path
///   (HTTPS and path-prefixed URLs are still probed for reuse, but fail clearly if unreachable).
pub fn resolve_up_target(
    cli_url: &str,
    bind_override: Option<SocketAddr>,
) -> CliResult<(String, Option<SocketAddr>)> {
    if let Some(addr) = bind_override {
        if !addr.ip().is_loopback() {
            return Err(CliError::Message(format!(
                "--bind `{addr}` must use a loopback address (e.g. 127.0.0.1:4170 or [::1]:4170)"
            )));
        }
        return Ok((format!("http://{addr}"), Some(addr)));
    }
    let parsed =
        normalize_daemon_url(cli_url).map_err(|_| CliError::InvalidUrl(cli_url.to_string()))?;
    let is_plain_root_http =
        parsed.scheme() == "http" && (parsed.path().is_empty() || parsed.path() == "/");
    let host = parsed.host_str().unwrap_or("");
    let port = parsed.port_or_known_default().unwrap_or(4170);
    let local_bind = if is_plain_root_http {
        match host {
            "127.0.0.1" | "localhost" => Some(SocketAddr::from(([127, 0, 0, 1], port))),
            "::1" | "[::1]" => Some(SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port))),
            _ => None,
        }
    } else {
        None
    };
    Ok((
        parsed.as_str().trim_end_matches('/').to_string(),
        local_bind,
    ))
}

/// Main CLI dispatcher returning exit code (`0` on success, non-zero on failure).
pub async fn dispatch(cli: FactoryCli) -> Result<i32, Box<dyn std::error::Error>> {
    match cli.token_file.clone() {
        Some(path) => client::TOKEN_FILE.scope(path, dispatch_inner(cli)).await,
        None => dispatch_inner(cli).await,
    }
}

async fn dispatch_inner(cli: FactoryCli) -> Result<i32, Box<dyn std::error::Error>> {
    let json = cli.json;
    let no_color = resolve_no_color(cli.no_color);
    let url = cli.url.clone();
    let global_config_dir = cli.config_dir.clone();

    match cli.command {
        TopCommand::Daemon { mut command } => {
            if let Some(ref cfg) = global_config_dir {
                match &mut command {
                    DaemonCommand::Run(a) if a.config_dir.is_none() => {
                        a.config_dir = Some(cfg.clone());
                    }
                    DaemonCommand::Start(a) if a.config_dir.is_none() => {
                        a.config_dir = Some(cfg.clone());
                    }
                    DaemonCommand::Stop(a) if a.config_dir.is_none() => {
                        a.config_dir = Some(cfg.clone());
                    }
                    DaemonCommand::Status(a) if a.config_dir.is_none() => {
                        a.config_dir = Some(cfg.clone());
                    }
                    DaemonCommand::Logs(a) if a.config_dir.is_none() => {
                        a.config_dir = Some(cfg.clone());
                    }
                    _ => {}
                }
            }
            run_daemon_cli(command, vec!["daemon".into()]).await?;
            Ok(0)
        }
        TopCommand::Config { command } => match command {
            ConfigCommand::Init(args) => {
                let target = args
                    .path
                    .or(global_config_dir)
                    .unwrap_or_else(|| lifecycle::resolve_data_root(None));
                let report = init_config_dir(&target, &ConfigInitOptions { empty: args.empty })
                    .map_err(CliError::Message)?;
                if json {
                    print_json(&report)?;
                } else if report.empty {
                    println!(
                        "Initialized empty config directory at {} (db={} v{}, 0 workflows, 0 personas)",
                        report.config_dir, report.db_path, report.db_schema_version
                    );
                } else {
                    println!(
                        "Initialized config directory at {} (db={} v{}, {} workflow(s), {} persona(s))",
                        report.config_dir,
                        report.db_path,
                        report.db_schema_version,
                        report.workflows_written,
                        report.personas_written
                    );
                }
                Ok(0)
            }
            ConfigCommand::Update(args) => {
                let target = args
                    .path
                    .or(global_config_dir)
                    .unwrap_or_else(|| lifecycle::resolve_data_root(None));
                let report = update_config_dir(
                    &target,
                    &ConfigUpdateOptions {
                        workflows: args.workflows,
                        personas: args.personas,
                        migrate: args.migrate,
                        only: args.only,
                        force: args.force,
                        dry_run: args.dry_run,
                    },
                )
                .map_err(CliError::Message)?;
                if json {
                    print_json(&report)?;
                } else {
                    let prefix = if report.dry_run { "[dry-run] " } else { "" };
                    println!(
                        "{prefix}Config update for {} (scopes: {})",
                        report.config_dir,
                        report.scopes.join(", ")
                    );
                    if report.bootstrapped_manifest {
                        println!("  + bootstrapped config.yaml for existing directory");
                    }
                    if report.migrations_applied {
                        println!(
                            "  ~ SQLite migrations: v{} -> v{}",
                            report.db_schema_before.unwrap_or(0),
                            report.db_schema_after
                        );
                    }
                    let mut unchanged = 0usize;
                    let mut skipped = 0usize;
                    for item in &report.items {
                        match item.action {
                            ConfigItemAction::Unchanged => unchanged += 1,
                            ConfigItemAction::Added => {
                                println!("  + [{}] {} ({})", item.kind, item.id, item.path);
                            }
                            ConfigItemAction::Updated => {
                                println!(
                                    "  ~ [{}] {} ({})",
                                    item.kind,
                                    item.id,
                                    item.detail.as_deref().unwrap_or("updated")
                                );
                            }
                            ConfigItemAction::Overwritten => {
                                println!(
                                    "  ! [{}] {} ({})",
                                    item.kind,
                                    item.id,
                                    item.detail.as_deref().unwrap_or("overwritten")
                                );
                            }
                            ConfigItemAction::SkippedModified => {
                                skipped += 1;
                                println!(
                                    "  - [{}] {} skipped: {}",
                                    item.kind,
                                    item.id,
                                    item.detail.as_deref().unwrap_or("locally modified")
                                );
                            }
                        }
                    }
                    println!(
                        "Summary: {} unchanged, {} skipped (modified)",
                        unchanged, skipped
                    );
                }
                Ok(0)
            }
            ConfigCommand::Status(args) => {
                let target = args
                    .path
                    .or(global_config_dir)
                    .unwrap_or_else(|| lifecycle::resolve_data_root(None));
                let report = inspect_config_status(&target).map_err(CliError::Message)?;
                if json {
                    print_json(&report)?;
                } else {
                    let mode = if report.initialized {
                        "initialized"
                    } else if report.legacy_detected {
                        "legacy (run `factory config update`)"
                    } else if report.exists {
                        "uninitialized"
                    } else {
                        "not created"
                    };
                    println!("Config dir: {} [{}]", report.config_dir, mode);
                    println!(
                        "  Database:  {} (v{}/v{}{})",
                        report.db_path,
                        report.db_schema_version.unwrap_or(0),
                        report.latest_schema_version,
                        if report.migrations_pending {
                            ", migrations pending"
                        } else {
                            ""
                        }
                    );
                    println!("  Work root: {}", report.work_root);
                    println!(
                        "  Workflows: {} loaded (missing defaults: {}, outdated: {}, modified: {})",
                        report.workflows_count,
                        report.missing_builtin_workflows.len(),
                        report.outdated_builtin_workflows.len(),
                        report.modified_builtin_workflows.len(),
                    );
                    println!(
                        "  Personas:  {} files (missing defaults: {}, outdated: {}, modified: {})",
                        report.personas_file_count,
                        report.missing_builtin_personas.len(),
                        report.outdated_builtin_personas.len(),
                        report.modified_builtin_personas.len(),
                    );
                    for err in &report.workflow_errors {
                        println!("  ! workflow error: {err}");
                    }
                    for err in &report.persona_errors {
                        println!("  ! persona error: {err}");
                    }
                }
                Ok(0)
            }
        },
        TopCommand::Tui(args) => {
            run_tui(TuiRunOptions {
                url,
                demo: args.demo,
                theme: args.theme.into(),
                poll_ms: args.poll_ms,
                no_color,
            })
            .await?;
            Ok(0)
        }
        TopCommand::Web(args) => {
            let client = FactoryClient::new(&url)?;
            let target = if args.demo {
                format!("{}/?demo=1", client.base_url_str())
            } else {
                client.base_url_str().to_string()
            };
            if json {
                print_json(&serde_json::json!({ "url": target }))?;
            } else {
                println!("{target}");
            }
            if !args.no_open {
                open_browser_url(&target);
            }
            Ok(0)
        }
        TopCommand::Up(args) => {
            let (target_url, local_bind) = resolve_up_target(&url, args.bind)?;
            let probe_client = FactoryClient::new(&target_url)?;

            // P1 #1 & #2: Always probe the selected target URL FIRST (detects foreground `run` AND background `start`!).
            let active_url = match probe_client.health().await {
                Ok(health) if health.ok => {
                    if health.demo_mode != args.demo {
                        let running_mode = if health.demo_mode { "demo" } else { "live" };
                        let requested_mode = if args.demo { "demo" } else { "live" };
                        return Err(Box::new(CliError::Message(format!(
                            "daemon at {target_url} is running in `{running_mode}` mode, but `{requested_mode}` mode was requested; stop it first (`factory daemon stop`) or target another --bind port"
                        ))));
                    }
                    // P2 #12: When `--config-dir` (or FACTORY_CONFIG_DIR) was explicitly selected for
                    // a live daemon, verify the already-running daemon serves that exact directory!
                    if !args.demo
                        && let Some(ref requested_raw) = global_config_dir
                    {
                        let requested_resolved = lifecycle::resolve_data_root(Some(requested_raw));
                        let requested_canon = std::fs::canonicalize(&requested_resolved)
                            .unwrap_or(requested_resolved);
                        let running_canon = health.config_dir.as_deref().map(|s| {
                            let p = PathBuf::from(s);
                            std::fs::canonicalize(&p).unwrap_or(p)
                        });
                        if running_canon.as_ref() != Some(&requested_canon) {
                            let running_desc = health
                                .config_dir
                                .as_deref()
                                .unwrap_or("<legacy/uninitialized>");
                            return Err(Box::new(CliError::Message(format!(
                                "daemon at {target_url} is serving config_dir `{running_desc}`, but `{}` was requested; stop it first (`factory daemon stop`) or target another --bind port",
                                requested_canon.display()
                            ))));
                        }
                    }
                    target_url
                }
                _ => {
                    let Some(bind_addr) = local_bind else {
                        return Err(Box::new(CliError::Message(format!(
                            "daemon at {target_url} is unreachable (auto-start is restricted to loopback http:// URLs without a path prefix)"
                        ))));
                    };
                    let data_root = lifecycle::resolve_data_root(global_config_dir.as_deref());
                    let pid_file = lifecycle::default_pid_file_in(&data_root);
                    let log_file = lifecycle::default_log_file_in(&data_root);
                    let info = lifecycle::start_background(StartBackgroundOptions {
                        bind: bind_addr,
                        config_dir: global_config_dir.clone(),
                        db: None,
                        work_root: None,
                        web_dir: args.web_dir,
                        pr_plugin: None,
                        pr_plugin_args: vec![],
                        pr_plugin_id: None,
                        demo: args.demo,
                        pid_file,
                        log_file,
                        subcommand_prefix: vec!["daemon".into()],
                        startup_timeout: Duration::from_secs(8),
                    })
                    .await
                    .map_err(CliError::Message)?;
                    format!("http://{}", info.bind)
                }
            };

            if args.tui {
                run_tui(TuiRunOptions {
                    url: active_url,
                    demo: false,
                    theme: ThemeKind::Macchiato,
                    poll_ms: 5000,
                    no_color,
                })
                .await?;
            } else {
                let active_client = FactoryClient::new(&active_url)?;
                let web_available = active_client.probe_web_ui_available().await;
                if json {
                    print_json(&serde_json::json!({
                        "ok": true,
                        "url": active_url,
                        "demo": args.demo,
                        "web_ui_available": web_available,
                    }))?;
                } else if web_available {
                    println!("aifragments-factory ready at {active_url}");
                } else {
                    println!(
                        "aifragments-factory daemon ready at {active_url} (Web UI assets not embedded in this build — run `mise run web-dev`, pass `--web-dir web/build`, compile with `--features embed-web`, or use `factory up --tui`)"
                    );
                }
                if !args.no_open && web_available {
                    open_browser_url(&active_url);
                }
            }
            Ok(0)
        }
        TopCommand::Doctor(args) => {
            let report =
                collect_doctor_report_with_config_dir(&url, global_config_dir.as_deref()).await;
            if json {
                print_json(&report)?;
            } else {
                println!("aifragments-factory doctor:");
                for c in &report.checks {
                    let mark = if c.ok {
                        "✓"
                    } else if c.required {
                        "✗"
                    } else {
                        "○"
                    };
                    let req = if c.required { "required" } else { "optional" };
                    if args.verbose || !c.ok {
                        println!("  {mark} {:<10} [{req:<8}] {}", c.name, c.detail);
                    } else {
                        let summary = c.detail.split('\n').next().unwrap_or("ok");
                        println!("  {mark} {:<10} [{req:<8}] {summary}", c.name);
                    }
                }
            }
            Ok(if report.ok { 0 } else { 1 })
        }
        TopCommand::Completions(args) => {
            let mut cmd = FactoryCli::command();
            generate(args.shell, &mut cmd, "factory", &mut io::stdout());
            Ok(0)
        }
        TopCommand::Version => {
            let cli_ver = env!("CARGO_PKG_VERSION");
            let daemon_info = match FactoryClient::new(&url) {
                Ok(c) => c.health().await.ok(),
                Err(_) => None,
            };
            if json {
                print_json(&serde_json::json!({
                    "cli_version": cli_ver,
                    "daemon": daemon_info,
                }))?;
            } else {
                println!("factory {cli_ver}");
                if let Some(d) = daemon_info {
                    println!(
                        "daemon  {} ({})",
                        d.version,
                        if d.demo_mode { "demo" } else { "live" }
                    );
                } else {
                    println!("daemon  unreachable ({url})");
                }
            }
            Ok(0)
        }
        TopCommand::Project { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                ProjectCommand::List => {
                    let snap = client.state().await?;
                    if json {
                        print_json(&snap.projects)?;
                    } else if snap.projects.is_empty() {
                        println!("No projects registered.");
                    } else {
                        for p in &snap.projects {
                            let repo_count = snap
                                .repositories
                                .iter()
                                .filter(|r| r.project_id == p.id)
                                .count();
                            println!(
                                "{:<24} {:<24} repos={}  id={}",
                                p.slug, p.name, repo_count, p.id
                            );
                        }
                    }
                }
                ProjectCommand::Add(args) => {
                    let req = build_project_add_request(&args)?;
                    let resp = client.create_project(&req).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Registered project `{}` ({}) with {} repository(ies)",
                            resp.project.slug,
                            resp.project.id,
                            resp.repositories.len()
                        );
                    }
                }
                ProjectCommand::Show { project } => {
                    let snap = client.state().await?;
                    let p = snap
                        .projects
                        .iter()
                        .find(|p| p.slug == project || p.id == project)
                        .ok_or_else(|| {
                            CliError::Message(format!("project `{project}` not found"))
                        })?;
                    let repos: Vec<&Repository> = snap
                        .repositories
                        .iter()
                        .filter(|r| r.project_id == p.id)
                        .collect();
                    if json {
                        print_json(&serde_json::json!({ "project": p, "repositories": repos }))?;
                    } else {
                        println!("Project: {} ({})  id={}", p.name, p.slug, p.id);
                        println!(
                            "Policy:  trust_project_pi={}  strict_arch_blocking={}  memory_root={}",
                            p.trust_project_pi, p.strict_arch_blocking, p.memory_root
                        );
                        for r in repos {
                            println!(
                                "  • {:<16} {} (branch={}, role={}, in_repo_memory={:?})",
                                r.slug,
                                r.local_path,
                                r.default_branch,
                                r.arch_role,
                                r.in_repo_memory_paths
                            );
                        }
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Run { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                RunCommand::Diagnose { run_id } => {
                    print_json(&client.diagnose_run(&run_id).await?)?
                }
                RunCommand::Unblock {
                    run_id,
                    action,
                    reason,
                } => {
                    let action = match action {
                        Recovery::ReconcileWatcher { attempt_id } => {
                            UnblockAction::ReconcileWatcher { attempt_id }
                        }
                        Recovery::CancelAttempt { attempt_id } => {
                            UnblockAction::CancelAttempt { attempt_id }
                        }
                        Recovery::PollWait { wait_id } => UnblockAction::PollWait { wait_id },
                        Recovery::OverrideWait {
                            wait_id,
                            transition_key,
                        } => UnblockAction::OverrideWait {
                            wait_id,
                            transition_key,
                        },
                        Recovery::Reingest => UnblockAction::Reingest,
                        Recovery::RetryStage => UnblockAction::RetryStage,
                        Recovery::Escalate => UnblockAction::Escalate,
                    };
                    print_json(
                        &client
                            .unblock_run(&run_id, &UnblockRunRequest { action, reason })
                            .await?,
                    )?;
                }
                RunCommand::Start(args) => {
                    let snap = client.state().await?;
                    let proj = snap
                        .projects
                        .iter()
                        .find(|p| p.slug == args.project || p.id == args.project)
                        .ok_or_else(|| {
                            CliError::Message(format!("project `{}` not found", args.project))
                        })?;
                    let proj_repos: Vec<&Repository> = snap
                        .repositories
                        .iter()
                        .filter(|r| r.project_id == proj.id)
                        .collect();
                    let target_repo_ids: Vec<String> = if args.repos.is_empty() {
                        proj_repos.iter().map(|r| r.id.clone()).collect()
                    } else {
                        let mut out = Vec::new();
                        for sel in &args.repos {
                            let found = proj_repos
                                .iter()
                                .find(|r| r.slug == *sel || r.id == *sel)
                                .ok_or_else(|| {
                                    CliError::Message(format!(
                                        "repository `{sel}` not found in project `{}`",
                                        proj.slug
                                    ))
                                })?;
                            out.push(found.id.clone());
                        }
                        out
                    };
                    let description = if let Some(ref file) = args.desc_file {
                        std::fs::read_to_string(file).map_err(|e| {
                            CliError::Message(format!("failed to read `{}`: {e}", file.display()))
                        })?
                    } else {
                        args.desc.unwrap_or_else(|| args.title.clone())
                    };
                    let resolved_cfg_dir =
                        lifecycle::resolve_data_root(global_config_dir.as_deref());
                    let (workflow_id, workflow_yaml) = match args.workflow.as_deref() {
                        None => (None, None),
                        Some(raw) if raw.trim() == "default-sdlc-v1" => {
                            (Some("default-sdlc-v1".to_string()), None)
                        }
                        Some(raw) => (
                            None,
                            resolve_workflow_yaml_arg_in_config_dir(raw, Some(&resolved_cfg_dir))?,
                        ),
                    };
                    let resp = client
                        .start_requirement(&StartRequirementRequest {
                            project_id: proj.id.clone(),
                            title: args.title,
                            description,
                            target_repo_ids,
                            work_kind: args.kind.map(Into::into),
                            workflow_yaml,
                            workflow_id,
                            harness_id: args.harness,
                            node_id: None,
                            node_group_id: None,
                            parent_run_id: None,
                            workflow_preset: None,
                            workflow_params: None,
                        })
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Started run={}  requirement={}  initial_attempt={}",
                            resp.run_id, resp.requirement_id, resp.attempt_id
                        );
                    }
                }
                RunCommand::List(args) => {
                    let snap = client.state().await?;
                    let proj_filter_id = args.project.as_deref().and_then(|pf| {
                        snap.projects
                            .iter()
                            .find(|p| p.slug == pf || p.id == pf)
                            .map(|p| p.id.as_str())
                    });
                    if args.project.is_some() && proj_filter_id.is_none() {
                        return Err(Box::new(CliError::Message(format!(
                            "project `{}` not found",
                            args.project.unwrap_or_default()
                        ))));
                    }
                    // P2 #4: Strictly validate `--column` before filtering so typos fail loudly!
                    let col_filter = args
                        .column
                        .as_deref()
                        .map(parse_semantic_board_column)
                        .transpose()?;
                    let mut matched: Vec<&Run> = Vec::new();
                    for run in &snap.runs {
                        let req = snap
                            .requirements
                            .iter()
                            .find(|r| r.id == run.requirement_id);
                        if let Some(pid) = proj_filter_id
                            && req.map(|r| r.project_id.as_str()) != Some(pid)
                        {
                            continue;
                        }
                        if args.attention && !run_needs_attention(&snap, run) {
                            continue;
                        }
                        let (col, _, _) = resolve_run_semantic_column(&snap, run);
                        if let Some(expected_col) = col_filter
                            && col != expected_col
                        {
                            continue;
                        }
                        matched.push(run);
                    }
                    if json {
                        print_json(&matched)?;
                    } else if matched.is_empty() {
                        println!("No runs matched.");
                    } else {
                        for run in matched {
                            let (col, stage_lbl, _) = resolve_run_semantic_column(&snap, run);
                            let title = snap
                                .requirements
                                .iter()
                                .find(|r| r.id == run.requirement_id)
                                .map(|r| r.title.as_str())
                                .unwrap_or(&run.id);
                            let plan_info = active_plan_progress(&snap, &run.id)
                                .map(|(v, m, t)| format!("  plan=v{v}({m}/{t})"))
                                .unwrap_or_default();
                            let attn = if run_needs_attention(&snap, run) {
                                " [ATTENTION]"
                            } else {
                                ""
                            };
                            println!(
                                "{:<24} [{:?}] {:<12} {:<20}{plan_info}{attn}  {title}",
                                run.id,
                                run.status,
                                format!("{col:?}"),
                                stage_lbl
                            );
                        }
                    }
                }
                RunCommand::Show { run_id } => {
                    let snap = client.state().await?;
                    let run =
                        snap.runs.iter().find(|r| r.id == run_id).ok_or_else(|| {
                            CliError::Message(format!("run `{run_id}` not found"))
                        })?;
                    let req = snap
                        .requirements
                        .iter()
                        .find(|r| r.id == run.requirement_id);
                    let plans: Vec<&Plan> =
                        snap.plans.iter().filter(|p| p.run_id == run_id).collect();
                    let changes: Vec<&Change> =
                        snap.changes.iter().filter(|c| c.run_id == run_id).collect();
                    let gates: Vec<&GateRecord> = snap
                        .gates
                        .iter()
                        .filter(|g| g.run_id == run_id && g.status == GateStatus::Pending)
                        .collect();
                    if json {
                        print_json(&serde_json::json!({
                            "requirement": req,
                            "run": run,
                            "plans": plans,
                            "changes": changes,
                            "pending_gates": gates,
                        }))?;
                    } else {
                        println!(
                            "Run: {}  ({:?})  workflow={}",
                            run.id, run.status, run.workflow_id
                        );
                        if let Some(rq) = req {
                            println!("Requirement: {} ({})", rq.title, rq.id);
                        }
                        println!(
                            "Stage: {}  |  Plans: {}  |  Changes: {}  |  Pending Gates: {}",
                            run.current_stage,
                            plans.len(),
                            changes.len(),
                            gates.len()
                        );
                        for g in gates {
                            println!("  • pending gate: {} ({:?})", g.id, g.gate_type);
                        }
                    }
                }
                RunCommand::Dag { run_id, all_plans } => {
                    let snap = client.state().await?;
                    if !snap.runs.iter().any(|r| r.id == run_id) {
                        return Err(Box::new(CliError::Message(format!(
                            "run `{run_id}` not found"
                        ))));
                    }
                    let lines = build_ascii_dag_lines(&snap, &run_id, all_plans);
                    if json {
                        let raw: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
                        print_json(&serde_json::json!({ "run_id": run_id, "lines": raw }))?;
                    } else {
                        for line in lines {
                            println!("{}", line.text);
                        }
                    }
                }
                RunCommand::Steer {
                    attempt_id,
                    message,
                    follow_up,
                } => {
                    let mode = if follow_up {
                        SteerMode::FollowUp
                    } else {
                        SteerMode::Steer
                    };
                    let ack = client.steer_stage(&attempt_id, mode, Some(message)).await?;
                    if json {
                        print_json(&ack)?;
                    } else {
                        println!(
                            "Delivered {:?} to attempt `{attempt_id}` (seq={})",
                            mode, ack.seq
                        );
                    }
                }
                RunCommand::Abort { attempt_id } => {
                    let ack = client
                        .steer_stage(&attempt_id, SteerMode::Abort, None)
                        .await?;
                    if json {
                        print_json(&ack)?;
                    } else {
                        println!(
                            "Delivered Abort to attempt `{attempt_id}` (seq={})",
                            ack.seq
                        );
                    }
                }
                RunCommand::Handback { attempt_id, note } => {
                    let ack = client.handback_stage(&attempt_id, note).await?;
                    if json {
                        print_json(&ack)?;
                    } else {
                        println!(
                            "Handed attempt `{attempt_id}` back to factory (seq={})",
                            ack.seq
                        );
                    }
                }
                RunCommand::Rex {
                    target,
                    client: rex_client,
                } => {
                    let snap = client.state().await?;
                    let attempt_id = if snap.stage_attempts.iter().any(|a| a.id == target) {
                        target
                    } else if let Some(att) = focusable_attempt_for_run(&snap, &target) {
                        att.id.clone()
                    } else {
                        return Err(Box::new(CliError::Message(format!(
                            "no focusable stage attempt with a Rex mux handle found for `{target}`"
                        ))));
                    };
                    let outcome = client.focus_rex(&attempt_id, rex_client).await?;
                    if json {
                        print_json(&outcome)?;
                    } else {
                        match outcome {
                            FocusOutcome::Focused { client_id } => {
                                println!(
                                    "Focused Rex client `{client_id}` on attempt `{attempt_id}`"
                                );
                            }
                            FocusOutcome::ManualHint {
                                reason,
                                cli_command,
                            } => {
                                println!("{reason}");
                                println!("{cli_command}");
                            }
                            FocusOutcome::AttachCommand { cli_command } => {
                                println!("{cli_command}");
                            }
                        }
                    }
                }
                RunCommand::StackNext { run_id } => {
                    let resp = client.promote_run_to_stacked(&run_id).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!("{}", resp.message);
                    }
                }
                RunCommand::AutoMerge {
                    run_id,
                    enable,
                    disable,
                } => {
                    if !enable && !disable {
                        return Err(Box::new(CliError::Message(
                            "specify either --enable or --disable for `factory run auto-merge`"
                                .into(),
                        )));
                    }
                    let resp = client.update_run_auto_merge(&run_id, enable).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!("{}", resp.message);
                    }
                }
                RunCommand::PollPr { run_id } => {
                    let resp = client.poll_run_prs(&run_id).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Polled {} PR(s) for run `{run_id}`, advanced={}",
                            resp.polled_count,
                            resp.advanced_runs > 0
                        );
                    }
                    if !resp.ok {
                        return Ok(1);
                    }
                }
                RunCommand::Archive { run_id, unarchive } => {
                    let resp = client.archive_run(&run_id, unarchive).await?;
                    if json {
                        print_json(&resp)?;
                    } else if unarchive {
                        println!("Restored run `{}` onto the Board DONE column", resp.run.id);
                    } else {
                        println!("Archived run `{}` from the Board DONE column", resp.run.id);
                    }
                }
                RunCommand::Resubmit {
                    run_id,
                    title,
                    notes,
                    workflow,
                    harness,
                } => {
                    let snap = client.state().await?;
                    let parent_run =
                        snap.runs.iter().find(|r| r.id == run_id).ok_or_else(|| {
                            CliError::Message(format!("run `{run_id}` not found"))
                        })?;
                    let parent_req = snap
                        .requirements
                        .iter()
                        .find(|r| r.id == parent_run.requirement_id)
                        .ok_or_else(|| {
                            CliError::Message(format!(
                                "requirement `{}` for run `{run_id}` not found",
                                parent_run.requirement_id
                            ))
                        })?;
                    let description =
                        match notes.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            Some(extra) => format!(
                                "{}\n\n## Follow-up Notes (from {run_id})\n{extra}",
                                parent_req.description.trim_end()
                            ),
                            None => parent_req.description.clone(),
                        };
                    let resolved_cfg_dir =
                        lifecycle::resolve_data_root(global_config_dir.as_deref());
                    let (workflow_id, workflow_yaml) = match workflow.as_deref() {
                        None => {
                            if parent_run.workflow_id == "default-sdlc-v1" {
                                (Some("default-sdlc-v1".to_string()), None)
                            } else {
                                let catalog = client.workflows().await?;
                                if catalog
                                    .workflows
                                    .iter()
                                    .any(|w| w.id == parent_run.workflow_id)
                                {
                                    (Some(parent_run.workflow_id.clone()), None)
                                } else {
                                    return Err(Box::new(CliError::Message(format!(
                                        "predecessor workflow `{}` is not in the daemon's active workflow catalog (e.g. it was started from a custom YAML file); pass `--workflow <id|path>` to explicitly select a workflow for resubmission",
                                        parent_run.workflow_id
                                    ))));
                                }
                            }
                        }
                        Some(raw) if raw.trim() == "default-sdlc-v1" => {
                            (Some("default-sdlc-v1".to_string()), None)
                        }
                        Some(raw) => (
                            None,
                            resolve_workflow_yaml_arg_in_config_dir(raw, Some(&resolved_cfg_dir))?,
                        ),
                    };
                    let target_repo_ids = if !parent_req.target_repo_ids.is_empty() {
                        parent_req.target_repo_ids.clone()
                    } else {
                        parent_run
                            .workspace
                            .repos
                            .iter()
                            .map(|r| r.repo_id.clone())
                            .collect()
                    };
                    let resp = client
                        .start_requirement(&StartRequirementRequest {
                            project_id: parent_req.project_id.clone(),
                            title: title.unwrap_or_else(|| parent_req.title.clone()),
                            description,
                            target_repo_ids,
                            work_kind: Some(parent_req.work_kind),
                            workflow_yaml,
                            workflow_id,
                            harness_id: harness.or_else(|| Some(parent_run.harness_id.clone())),
                            node_id: None,
                            node_group_id: None,
                            parent_run_id: Some(parent_run.id.clone()),
                            workflow_preset: None,
                            workflow_params: None,
                        })
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Resubmitted run={}  parent_run={}  requirement={}  initial_attempt={}",
                            resp.run_id, parent_run.id, resp.requirement_id, resp.attempt_id
                        );
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Gate { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                GateCommand::List { all, run } => {
                    let snap = client.state().await?;
                    let gates: Vec<&GateRecord> = snap
                        .gates
                        .iter()
                        .filter(|g| all || g.status == GateStatus::Pending)
                        .filter(|g| run.as_deref().is_none_or(|rid| g.run_id == rid))
                        .collect();
                    if json {
                        print_json(&gates)?;
                    } else if gates.is_empty() {
                        println!("No gates matched.");
                    } else {
                        for g in gates {
                            println!(
                                "{:<28} [{:?}] {:<20} run={}",
                                g.id,
                                g.status,
                                format!("{:?}", g.gate_type),
                                g.run_id
                            );
                        }
                    }
                }
                GateCommand::Resolve(args) => {
                    let snap = client.state().await?;
                    let gate = snap
                        .gates
                        .iter()
                        .find(|g| g.id == args.gate_id)
                        .ok_or_else(|| {
                            CliError::Message(format!("gate `{}` not found", args.gate_id))
                        })?;
                    let payload = build_and_validate_gate_resolve_payload(&args, gate)?;
                    let resp = client.resolve_gate(&args.gate_id, payload).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Resolved gate `{}` (delivered={})",
                            resp.gate_id, resp.delivered
                        );
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Persona { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                PersonaCommand::List => {
                    let snap = client.state().await?;
                    if json {
                        print_json(&snap.personas)?;
                    } else {
                        for p in &snap.personas {
                            let primary = p
                                .models
                                .first()
                                .map(|m| {
                                    format!("{}/{}:{:?}", m.provider, m.id, m.thinking)
                                        .to_lowercase()
                                })
                                .unwrap_or_else(|| "none".into());
                            println!("{:<22} {:<24} primary={primary}", p.id, p.name);
                        }
                    }
                }
                PersonaCommand::Show { id } => {
                    let snap = client.state().await?;
                    let p =
                        snap.personas.iter().find(|p| p.id == id).ok_or_else(|| {
                            CliError::Message(format!("persona `{id}` not found"))
                        })?;
                    if json {
                        print_json(p)?;
                    } else {
                        println!("{} ({})", p.name, p.id);
                        println!("Role:   {}", p.role);
                        println!(
                            "Models: {}",
                            p.models
                                .iter()
                                .map(|m| format!("{}/{}:{:?}", m.provider, m.id, m.thinking)
                                    .to_lowercase())
                                .collect::<Vec<_>>()
                                .join(" -> ")
                        );
                        println!("Skills: {:?}", p.skills);
                        println!("MCP:    {} server(s)", p.mcp_allowlist.servers.len());
                    }
                }
                PersonaCommand::Apply { file } => {
                    let raw = std::fs::read_to_string(&file).map_err(|e| {
                        CliError::Message(format!("failed to read `{}`: {e}", file.display()))
                    })?;
                    let mut persona: ResolvedPersona = if file
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
                    {
                        serde_json::from_str(&raw)
                            .map_err(|e| CliError::Message(format!("invalid persona JSON: {e}")))?
                    } else {
                        serde_yaml::from_str(&raw)
                            .map_err(|e| CliError::Message(format!("invalid persona YAML: {e}")))?
                    };
                    // P2 #3: Normalize ID and use status-specific PUT -> 404 POST -> 409 PUT retry (zero TOCTOU race!).
                    persona.id = persona.id.trim().to_string();
                    let (verb, resp) = match client.update_persona(&persona.id, &persona).await {
                        Ok(r) => ("Updated", r),
                        Err(CliError::Api { status: 404, .. }) => {
                            match client.create_persona(&persona).await {
                                Ok(r) => ("Created", r),
                                Err(CliError::Api { status: 409, .. }) => (
                                    "Updated",
                                    client.update_persona(&persona.id, &persona).await?,
                                ),
                                Err(other) => return Err(Box::new(other)),
                            }
                        }
                        Err(other) => return Err(Box::new(other)),
                    };
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "{verb} persona `{}` ({})",
                            resp.persona.id, resp.persona.name
                        );
                    }
                }
                PersonaCommand::Delete { id } => {
                    let resp = client.delete_persona(&id).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!("Deleted persona `{}`", resp.id);
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Workflow { command } => match command {
            WorkflowCommand::List => {
                let client = FactoryClient::new(&url)?;
                let resp = client.workflows().await?;
                if json {
                    print_json(&resp)?;
                } else {
                    for wf in &resp.workflows {
                        println!(
                            "{:<24} family={:<20} strategy={:?}  stages={}",
                            wf.id,
                            wf.workflow_family,
                            wf.delivery.branch_strategy,
                            wf.stages.len()
                        );
                        if let Some(summary) = wf.summary.as_deref().or(wf.description.as_deref()) {
                            println!("  Summary:  {summary}");
                        }
                        if let Some(best_use) = wf.best_use.as_deref() {
                            println!("  Best use: {best_use}");
                        }
                    }
                }
                Ok(0)
            }
            WorkflowCommand::Show { id } => {
                let client = FactoryClient::new(&url)?;
                let resp = client.workflows().await?;
                let wf = resp
                    .workflows
                    .into_iter()
                    .find(|w| w.id == id)
                    .ok_or_else(|| CliError::Message(format!("workflow `{id}` not found")))?;
                if json {
                    print_json(&wf)?;
                } else {
                    println!(
                        "{} (v{}, family={}, strategy={:?})",
                        wf.id, wf.version, wf.workflow_family, wf.delivery.branch_strategy
                    );
                    if let Some(summary) = wf.summary {
                        println!("Summary:  {summary}");
                    }
                    if let Some(best_use) = wf.best_use {
                        println!("Best use: {best_use}");
                    }
                    if let Some(desc) = wf.description {
                        println!("Details:  {desc}");
                    }
                    for s in &wf.stages {
                        println!(
                            "  • {:<18} [{:?}] col={:?} persona={}",
                            s.id,
                            s.kind,
                            s.board_column,
                            s.persona.as_deref().unwrap_or("-")
                        );
                    }
                }
                Ok(0)
            }
            WorkflowCommand::Validate { file } => {
                let raw = std::fs::read_to_string(&file).map_err(|e| {
                    CliError::Message(format!("failed to read `{}`: {e}", file.display()))
                })?;
                let spec = factory_engine::parse_and_validate_workflow_v2(&raw)
                    .map_err(|e| CliError::Message(format!("workflow validation failed: {e}")))?;
                if json {
                    print_json(&serde_json::json!({
                        "valid": true,
                        "id": spec.id,
                        "version": spec.version,
                        "workflow_family": spec.workflow_family,
                        "stage_count": spec.stages.len(),
                    }))?;
                } else {
                    println!(
                        "OK: workflow `{}` (v{}, family={}, {} outer stage(s))",
                        spec.id,
                        spec.version,
                        spec.workflow_family,
                        spec.stages.len()
                    );
                }
                Ok(0)
            }
        },
        TopCommand::Memory { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                MemoryCommand::Search { query, limit } => {
                    let resp = client.search_memory(&query, limit).await?;
                    if json {
                        print_json(&resp)?;
                    } else if resp.results.is_empty() {
                        println!("No memory documents matched `{query}`.");
                    } else {
                        for doc in &resp.results {
                            println!("[{:?}] {} — {}", doc.layer, doc.rel_path, doc.title);
                        }
                    }
                }
                MemoryCommand::Proposals { pending } => {
                    let snap = client.state().await?;
                    let props: Vec<&MemoryProposal> = snap
                        .memory_proposals
                        .iter()
                        .filter(|p| !pending || p.status == MemoryProposalStatus::Pending)
                        .collect();
                    if json {
                        print_json(&props)?;
                    } else if props.is_empty() {
                        println!("No memory promotion proposals.");
                    } else {
                        for mp in props {
                            println!(
                                "{:<24} [{:?}] [{:?}] {}",
                                mp.id, mp.status, mp.target_layer, mp.target_path
                            );
                        }
                    }
                }
                MemoryCommand::Promote {
                    proposal_id,
                    reject,
                } => {
                    let resp = client.decide_memory_proposal(&proposal_id, !reject).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!("Proposal `{}` -> {:?}", resp.proposal_id, resp.status);
                    }
                }
                MemoryCommand::Awareness { unacked } => {
                    let snap = client.state().await?;
                    let events: Vec<&MemoryAwarenessEvent> = snap
                        .memory_awareness_events
                        .iter()
                        .filter(|e| {
                            !unacked
                                || (e.status == MemoryAwarenessStatus::Indexed
                                    && e.acknowledged_at_ms.is_none())
                        })
                        .collect();
                    if json {
                        print_json(&events)?;
                    } else if events.is_empty() {
                        println!("No memory awareness events.");
                    } else {
                        for ev in events {
                            let ack = if ev.acknowledged_at_ms.is_some() {
                                "acked"
                            } else {
                                "unacked"
                            };
                            println!(
                                "{:<16} [{:?}/{ack}] [{:?}] {}",
                                ev.id, ev.status, ev.target_layer, ev.rel_path
                            );
                        }
                    }
                }
                MemoryCommand::Ack { event_id } => {
                    let resp = client.acknowledge_memory_awareness(&event_id).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!("Acknowledged awareness event `{}`", resp.event.id);
                    }
                }
                MemoryCommand::Revert { event_id } => {
                    let resp = client.revert_memory_awareness(&event_id).await?;
                    let succeeded = resp.event.status == MemoryAwarenessStatus::Reverted;
                    if json {
                        print_json(&resp)?;
                    } else if succeeded {
                        println!(
                            "Reverted awareness event `{}` (revert_commit={})",
                            resp.event.id,
                            resp.event.revert_commit_sha.as_deref().unwrap_or("none")
                        );
                    }
                    if !succeeded {
                        eprintln!(
                            "error: awareness event `{}` could not be reverted cleanly (status={:?}); inspect `{}` manually",
                            resp.event.id, resp.event.status, resp.event.rel_path
                        );
                    }
                    return Ok(if succeeded { 0 } else { 1 });
                }
            }
            Ok(0)
        }
        TopCommand::Node { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                NodeCommand::List => {
                    let snap = client.state().await?;
                    if json {
                        print_json(&snap.nodes)?;
                    } else {
                        for n in &snap.nodes {
                            println!(
                                "{:<16} [{:?}] {:?}/{:?} git={} mux={} pi={}  {}",
                                n.id.as_str(),
                                n.health.status,
                                n.transport_kind,
                                n.mux_kind,
                                if n.health.git_available { "✓" } else { "✗" },
                                if n.health.mux_available { "✓" } else { "✗" },
                                if n.health.harness_available {
                                    "✓"
                                } else {
                                    "✗"
                                },
                                n.label
                            );
                        }
                    }
                }
                NodeCommand::Paths {
                    id,
                    work_root,
                    projects_root,
                } => {
                    let req = UpdateNodePathsRequest {
                        work_root: work_root.map(|s| {
                            let t = s.trim();
                            if t.is_empty() {
                                None
                            } else {
                                Some(t.to_string())
                            }
                        }),
                        projects_root: projects_root.map(|s| {
                            let t = s.trim();
                            if t.is_empty() {
                                None
                            } else {
                                Some(t.to_string())
                            }
                        }),
                    };
                    let resp = client.update_node_paths(&id, &req).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Node `{}` effective work_root={} ({:?}), projects_root={:?}",
                            resp.node.id.as_str(),
                            resp.effective_paths.work_root,
                            resp.effective_paths.work_root_source,
                            resp.effective_paths.projects_root
                        );
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Plugin { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                PluginCommand::List => {
                    let snap = client.state().await?;
                    if json {
                        print_json(&serde_json::json!({
                            "plugins": snap.plugins,
                            "plugin_profiles": snap.plugin_profiles,
                        }))?;
                    } else {
                        for p in &snap.plugins {
                            println!(
                                "{:<24} v{:<8} ({}) [{}]",
                                p.id,
                                p.version,
                                if p.builtin { "core" } else { "stdio-rpc" },
                                p.capabilities.join(", ")
                            );
                        }
                        if !snap.plugin_profiles.is_empty() {
                            println!("\nConfigured External Plugin Profiles:");
                            for prof in &snap.plugin_profiles {
                                let def_tag = if prof.is_default { " [default]" } else { "" };
                                let match_str = if prof.match_repos.is_empty() {
                                    "-".to_string()
                                } else {
                                    prof.match_repos.join(", ")
                                };
                                let env_str = if prof.env_keys.is_empty() {
                                    "-".to_string()
                                } else {
                                    prof.env_keys
                                        .iter()
                                        .map(|e| format!("{}={}", e.key, e.display))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                };
                                println!(
                                    "  {:<22} {:?} ({:?}){} match=[{}] env=[{}]",
                                    prof.id, prof.status, prof.source, def_tag, match_str, env_str
                                );
                            }
                        }
                    }
                }
                PluginCommand::Test { id } => {
                    let resp = client.test_plugin(&id).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        let id_str = resp
                            .identity
                            .as_deref()
                            .map(|i| format!(" (identity: {i})"))
                            .unwrap_or_default();
                        println!(
                            "Plugin `{}`: {} ({:?}, {}ms){} — {}",
                            resp.plugin_id,
                            if resp.ok { "OK" } else { "FAILED" },
                            resp.status,
                            resp.latency_ms,
                            id_str,
                            resp.message
                        );
                    }
                    if !resp.ok {
                        return Ok(1);
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Pr { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                PrCommand::List {
                    project,
                    state,
                    include_superseded,
                } => {
                    let resp = client
                        .list_prs(project.as_deref(), state.as_deref(), include_superseded)
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else if resp.prs.is_empty() {
                        println!("No factory PRs match the current filter.");
                    } else {
                        for entry in &resp.prs {
                            let pr_num = entry
                                .pr
                                .pr_number
                                .map(|n| format!("#{n}"))
                                .unwrap_or_else(|| "—".into());
                            let title = entry.pr.pr_title.as_deref().unwrap_or(&entry.change_title);
                            let url_s = entry.pr.pr_url.as_deref().unwrap_or("");
                            println!(
                                "{:<24} {:<18} {:<8} {:<16} {}  {}",
                                entry.pr.id,
                                entry.project_name,
                                pr_num,
                                format!("{:?}", entry.pr.state).to_lowercase(),
                                title,
                                url_s
                            );
                        }
                    }
                }
                PrCommand::Poll { id, project, run } => {
                    let resp = if let Some(pr_id) = id {
                        client.poll_single_pr(&pr_id).await?
                    } else {
                        client
                            .poll_prs(&PollPrRequest {
                                project_id: project,
                                run_id: run,
                            })
                            .await?
                    };
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Polled {} PR(s), advanced {} run(s){}",
                            resp.polled_count,
                            resp.advanced_runs,
                            if resp.errors.is_empty() {
                                String::new()
                            } else {
                                format!(
                                    " ({} error(s): {})",
                                    resp.errors.len(),
                                    resp.errors.join("; ")
                                )
                            }
                        );
                    }
                    if !resp.ok {
                        return Ok(1);
                    }
                }
                PrCommand::Merge {
                    id,
                    expected_head_sha,
                    mode,
                    subject,
                    message,
                } => {
                    let sha = match expected_head_sha {
                        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                        _ => {
                            let listed = client.list_prs(None, None, true).await?;
                            let entry = listed.prs.into_iter().find(|e| e.pr.id == id).ok_or_else(
                                || CliError::Message(format!("PR `{id}` not found in registry")),
                            )?;
                            entry
                                .pr
                                .expected_head_sha
                                .filter(|s| !s.trim().is_empty())
                                .ok_or_else(|| {
                                    CliError::Message(format!(
                                        "PR `{id}` has no Factory-authorized expected_head_sha — pass --expected-head-sha only if verified"
                                    ))
                                })?
                        }
                    };
                    let resp = client
                        .merge_pr(
                            &id,
                            &MergePrRequest {
                                expected_head_sha: sha,
                                merge_mode: mode.map(Into::into),
                                commit_title: subject,
                                commit_message: message,
                            },
                        )
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Merged PR `{}` (change_merged={}, run_advanced={}, restacks_triggered={})",
                            resp.pr.id,
                            resp.change_merged,
                            resp.run_advanced,
                            resp.restacks_triggered
                        );
                    }
                }
                PrCommand::Hide { id, unhide } => {
                    let resp = client.hide_pr(&id, !unhide).await?;
                    if json {
                        print_json(&resp)?;
                    } else if unhide {
                        println!("Unhid PR `{}` in the /prs registry", resp.pr.id);
                    } else {
                        println!("Hid PR `{}` from the default /prs view", resp.pr.id);
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Req { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                ReqCommand::Add(args) => {
                    let description = if let Some(ref file) = args.desc_file {
                        std::fs::read_to_string(file).map_err(|e| {
                            CliError::Message(format!("failed to read `{}`: {e}", file.display()))
                        })?
                    } else {
                        args.desc.unwrap_or_default()
                    };
                    let external_ref = args.external_id.map(|external_id| ExternalRequirementRef {
                        source_plugin: args.external_plugin.unwrap_or_else(|| "cli".to_string()),
                        external_id,
                        external_key: args.external_key,
                        external_url: args.external_url,
                    });
                    let resp = client
                        .create_requirement(&CreateRequirementRequest {
                            project_id: args.project,
                            title: args.title,
                            description,
                            target_repo_ids: args.repos,
                            work_kind: args.kind.map(Into::into),
                            priority: args.priority.into(),
                            labels: args.labels,
                            preferred_workflow_id: args.workflow,
                            preferred_harness_id: None,
                            external_ref,
                            external_metadata_json: None,
                            preferred_workflow_params: None,
                        })
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        let tag = if resp.deduped {
                            if resp.updated {
                                "updated existing"
                            } else {
                                "deduped unchanged"
                            }
                        } else {
                            "queued"
                        };
                        println!(
                            "Requirement {} ({tag})  kind={}  status={:?}  priority={:?}  title={}",
                            resp.requirement.id,
                            resp.requirement.work_kind.as_str(),
                            resp.requirement.status,
                            resp.requirement.priority,
                            resp.requirement.title
                        );
                    }
                }
                ReqCommand::List(args) => {
                    let resp = client
                        .list_requirements(
                            args.project.as_deref(),
                            args.status.as_deref(),
                            args.label.as_deref(),
                            args.source.as_deref(),
                        )
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else if resp.requirements.is_empty() {
                        println!("No requirements matched.");
                    } else {
                        for r in &resp.requirements {
                            let ext = r
                                .external_ref
                                .as_ref()
                                .map(|e| {
                                    e.external_key
                                        .as_deref()
                                        .unwrap_or(&e.external_id)
                                        .to_string()
                                })
                                .unwrap_or_else(|| "-".into());
                            println!(
                                "{:<38} {:<11} {:<10} {:<8} {:<16} {}",
                                r.id,
                                r.work_kind.as_str(),
                                format!("{:?}", r.status).to_lowercase(),
                                format!("{:?}", r.priority).to_lowercase(),
                                ext,
                                r.title
                            );
                        }
                    }
                }
                ReqCommand::Import(args) => {
                    let raw = if args.file == "-" {
                        let mut buf = String::new();
                        std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)
                            .map_err(|e| CliError::Message(format!("stdin read failed: {e}")))?;
                        buf
                    } else {
                        std::fs::read_to_string(&args.file).map_err(|e| {
                            CliError::Message(format!("failed to read `{}`: {e}", args.file))
                        })?
                    };
                    let import_req: ImportRequirementsRequest = if let Ok(mut parsed) =
                        serde_json::from_str::<ImportRequirementsRequest>(&raw)
                    {
                        if args.force_update_non_queued {
                            parsed.force_update_non_queued = true;
                        }
                        parsed
                    } else {
                        let items: Vec<CreateRequirementRequest> = serde_json::from_str(&raw)
                                .map_err(|e| {
                                    CliError::Message(format!(
                                        "invalid JSON import payload (expected object with `items` or array): {e}"
                                    ))
                                })?;
                        ImportRequirementsRequest {
                            items,
                            force_update_non_queued: args.force_update_non_queued,
                        }
                    };
                    let resp = client.import_requirements(&import_req).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Imported requirements: {} created, {} updated, {} skipped",
                            resp.created, resp.updated, resp.skipped
                        );
                    }
                }
                ReqCommand::Sync(args) => {
                    let mut cfg_map = match args.config_json {
                        Some(ref raw) => match serde_json::from_str::<serde_json::Value>(raw)
                            .map_err(|e| CliError::Message(format!("invalid --config-json: {e}")))?
                        {
                            serde_json::Value::Object(map) => map,
                            _ => {
                                return Err(CliError::Message(
                                    "--config-json must be a JSON object".into(),
                                )
                                .into());
                            }
                        },
                        None => serde_json::Map::new(),
                    };
                    if let Some(ref repo) = args.repo {
                        cfg_map.insert("repo".into(), serde_json::json!(repo));
                    }
                    if !args.labels.is_empty() {
                        cfg_map.insert("labels".into(), serde_json::json!(args.labels));
                    }
                    if let Some(ref ms) = args.milestone {
                        cfg_map.insert("milestone".into(), serde_json::json!(ms));
                    }
                    if let Some(ref assignee) = args.assignee {
                        cfg_map.insert("assignee".into(), serde_json::json!(assignee));
                    }
                    if let Some(ref st) = args.state {
                        cfg_map.insert("state".into(), serde_json::json!(st));
                    }
                    let resp = client
                        .sync_tracker_requirements(&SyncTrackerRequest {
                            project_id: args.project,
                            plugin_id: Some(args.plugin),
                            config: serde_json::Value::Object(cfg_map),
                            limit: args.limit,
                            target_repo_ids: args.target_repos,
                            preferred_workflow_id: args.workflow,
                            dry_run: args.dry_run,
                            reset_cursor: args.reset_cursor,
                        })
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        let mode = if resp.dry_run { " [dry-run]" } else { "" };
                        println!(
                            "Tracker sync ({}){mode}: {} fetched -> {} created, {} updated, {} skipped",
                            resp.plugin_id, resp.fetched, resp.created, resp.updated, resp.skipped
                        );
                        for r in &resp.items {
                            let badge = r
                                .external_ref
                                .as_ref()
                                .and_then(|e| e.external_key.as_deref())
                                .unwrap_or("-");
                            println!(
                                "  {:<18} {:<8} {:<24} {}",
                                r.id,
                                format!("{:?}", r.priority).to_lowercase(),
                                badge,
                                r.title
                            );
                        }
                    }
                }
                ReqCommand::CommentPr(args) => {
                    let config = match args.config_json {
                        Some(ref raw) => {
                            serde_json::from_str::<serde_json::Value>(raw).map_err(|e| {
                                CliError::Message(format!("invalid --config-json: {e}"))
                            })?
                        }
                        None => serde_json::json!({}),
                    };
                    let resp = client
                        .comment_tracker_pr_link(
                            &args.requirement_id,
                            &CommentTrackerPrLinkRequest {
                                pr_url: args.pr_url,
                                run_id: args.run_id,
                                change_slug: args.change_slug,
                                pr_number: args.pr_number,
                                repo_slug: args.repo_slug,
                                config,
                            },
                        )
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else if resp.already_linked {
                        println!(
                            "PR link already posted on upstream issue via `{}` ({})",
                            resp.plugin_id,
                            resp.comment_url.as_deref().unwrap_or("existing comment")
                        );
                    } else {
                        println!(
                            "Posted PR link comment via `{}` ({})",
                            resp.plugin_id,
                            resp.comment_url.as_deref().unwrap_or("ok")
                        );
                    }
                }
                ReqCommand::Start(args) => {
                    let resolved_cfg_dir =
                        lifecycle::resolve_data_root(global_config_dir.as_deref());
                    let (workflow_id, workflow_yaml) = match args.workflow {
                        None => (None, None),
                        Some(ref raw) => {
                            let path = Path::new(raw.trim());
                            if path.is_file() {
                                (
                                    None,
                                    resolve_workflow_yaml_arg_in_config_dir(
                                        raw,
                                        Some(&resolved_cfg_dir),
                                    )?,
                                )
                            } else {
                                (Some(raw.trim().to_string()), None)
                            }
                        }
                    };
                    let resp = client
                        .start_queued_requirement(
                            &args.requirement_id,
                            &StartQueuedRequirementRequest {
                                target_repo_ids: if args.repos.is_empty() {
                                    None
                                } else {
                                    Some(args.repos)
                                },
                                workflow_id,
                                workflow_yaml,
                                delivery_override: None,
                                skip_enqueue: args.skip_enqueue,
                                harness_id: args.harness,
                                node_id: None,
                                node_group_id: None,
                                workflow_preset: None,
                                workflow_params: None,
                            },
                        )
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Started run={}  requirement={}  initial_attempt={}",
                            resp.run_id, resp.requirement_id, resp.attempt_id
                        );
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Token { command } => {
            let data_root = lifecycle::resolve_data_root(global_config_dir.as_deref());
            let auth_db_path = data_root.join(factory_store::auth::AUTH_DB_FILENAME);
            let state_db_path = if is_initialized_config_dir(&data_root) {
                factory_daemon::config_dir::load_manifest(&data_root)
                    .and_then(|m| m.resolved_db_path(&data_root))
                    .map_err(CliError::Message)?
            } else {
                data_root.join(factory_daemon::config_dir::DEFAULT_DB_FILENAME)
            };
            factory_daemon::cli::ensure_distinct_state_and_auth_paths(
                &state_db_path,
                &auth_db_path,
            )
            .map_err(CliError::Message)?;
            let auth = factory_store::auth::AuthStore::open(&auth_db_path).map_err(|e| {
                CliError::Message(format!("failed to open {}: {e}", auth_db_path.display()))
            })?;
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            match command {
                TokenCommand::Create { scope, label } => {
                    let mut scopes = Vec::new();
                    for raw_s in scope.split(',') {
                        let s = raw_s.trim();
                        if s.is_empty() {
                            continue;
                        }
                        scopes.push(
                            factory_store::auth::TokenScope::parse(s).map_err(CliError::Message)?,
                        );
                    }
                    let created = auth
                        .create_token(&label, &scopes, now_ms)
                        .map_err(|e| CliError::Message(e.to_string()))?;
                    if json {
                        print_json(&created)?;
                    } else {
                        println!(
                            "Created token {} (label={})",
                            created.record.id, created.record.label
                        );
                        println!(
                            "  Scopes: {}",
                            created
                                .record
                                .scopes
                                .iter()
                                .map(|s| s.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                        println!("  Token (shown once): {}", created.plaintext_token);
                    }
                }
                TokenCommand::List => {
                    let tokens = auth
                        .list_tokens()
                        .map_err(|e| CliError::Message(e.to_string()))?;
                    if json {
                        print_json(&tokens)?;
                    } else if tokens.is_empty() {
                        println!("No tokens in {}.", auth_db_path.display());
                    } else {
                        for t in &tokens {
                            let state = if t.revoked_at_ms.is_some() {
                                "revoked"
                            } else {
                                "active"
                            };
                            let sc = t
                                .scopes
                                .iter()
                                .map(|s| s.as_str())
                                .collect::<Vec<_>>()
                                .join(",");
                            println!(
                                "{:<18} {:<10} {:<18} [{}] {}",
                                t.id, state, t.token_prefix, sc, t.label
                            );
                        }
                    }
                }
                TokenCommand::Revoke { id } => {
                    let revoked = auth
                        .revoke_token(&id, now_ms)
                        .map_err(|e| CliError::Message(e.to_string()))?;
                    if json {
                        print_json(&serde_json::json!({ "ok": revoked, "id": id }))?;
                    } else if revoked {
                        println!("Revoked token {id}");
                    } else {
                        return Err(Box::new(CliError::Message(format!(
                            "active token `{id}` not found"
                        ))));
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Mcp(options) => {
            mcp::run_stdio_mcp_server(&url, options).await?;
            Ok(0)
        }
        TopCommand::Export(args) => {
            let data_root = lifecycle::resolve_data_root(global_config_dir.as_deref());
            let db_path = if is_initialized_config_dir(&data_root) {
                factory_daemon::config_dir::load_manifest(&data_root)
                    .and_then(|m| m.resolved_db_path(&data_root))
                    .map_err(CliError::Message)?
            } else {
                data_root.join(factory_daemon::config_dir::DEFAULT_DB_FILENAME)
            };
            let auth_db_path = data_root.join(factory_store::auth::AUTH_DB_FILENAME);
            // P0 #4: Enforce strict `state.db` vs `auth.db` separation BEFORE opening source DB!
            factory_daemon::cli::ensure_distinct_state_and_auth_paths(&db_path, &auth_db_path)
                .map_err(CliError::Message)?;
            if let Some(ref dest) = args.output {
                // P0 #3: Guard BOTH configured AND canonicalized database paths + their `-wal`/`-shm` sidecars
                // so symlinked `state.db -> /data/actual.db` protects `/data/actual.db-wal` too!
                let mut protected_bases = vec![db_path.clone(), auth_db_path.clone()];
                for raw in [&db_path, &auth_db_path] {
                    if let Ok(canon) = std::fs::canonicalize(raw)
                        && !protected_bases.contains(&canon)
                    {
                        protected_bases.push(canon);
                    }
                }
                for protected in &protected_bases {
                    for suffix in ["", "-wal", "-shm"] {
                        let mut os = protected.as_os_str().to_os_string();
                        os.push(suffix);
                        let p = PathBuf::from(os);
                        factory_daemon::cli::ensure_distinct_state_and_auth_paths(dest, &p)
                            .map_err(|_| {
                                CliError::Message(format!(
                                    "export output `{}` must not alias live database or sidecar `{}`",
                                    dest.display(),
                                    p.display()
                                ))
                            })?;
                    }
                }
            }
            if !db_path.is_file() {
                return Err(Box::new(CliError::Message(format!(
                    "SQLite store not found at {}",
                    db_path.display()
                ))));
            }
            let store = factory_store::FactoryStore::open(&db_path).map_err(|e| {
                CliError::Message(format!("failed to open {}: {e}", db_path.display()))
            })?;
            match args.format {
                CliExportFormat::Sqlite => {
                    let Some(dest) = args.output else {
                        return Err(Box::new(CliError::Message(
                            "`--output <file>` is required for `--format sqlite`".into(),
                        )));
                    };
                    store
                        .export_sqlite_online_backup(&dest)
                        .map_err(|e| CliError::Message(e.to_string()))?;
                    if json {
                        print_json(&serde_json::json!({
                            "ok": true,
                            "format": "sqlite",
                            "output": dest.display().to_string(),
                        }))?;
                    } else {
                        println!(
                            "Exported private SQLite online backup to {}",
                            dest.display()
                        );
                    }
                }
                CliExportFormat::Bundle => {
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0);
                    let bundle = store
                        .export_bundle(&factory_store::portability::ExportBundleOptions {
                            projects: args.projects,
                            entities: args.entities,
                            with_deps: args.with_deps,
                            include_runs: args.include_runs,
                            include_telemetry: args.include_telemetry,
                            redact_paths: args.redact_paths,
                            factory_version: env!("CARGO_PKG_VERSION").to_string(),
                            now_ms,
                        })
                        .map_err(|e| CliError::Message(e.to_string()))?;
                    let encoded = serde_json::to_string_pretty(&bundle)
                        .map_err(|e| CliError::Message(e.to_string()))?;
                    if let Some(dest) = args.output {
                        factory_daemon::config_dir::write_file_atomic(&dest, encoded.as_bytes())
                            .map_err(CliError::Message)?;
                        if json {
                            print_json(&serde_json::json!({
                                "ok": true,
                                "format": "bundle",
                                "output": dest.display().to_string(),
                                "warnings": bundle.warnings,
                            }))?;
                        } else {
                            println!(
                                "Exported portable bundle to {} ({} project(s), {} repo(s), {} persona(s), {} requirement(s), {} run(s))",
                                dest.display(),
                                bundle.data.projects.len(),
                                bundle.data.repositories.len(),
                                bundle.data.personas.len(),
                                bundle.data.requirements.len(),
                                bundle.data.runs.len()
                            );
                        }
                    } else {
                        println!("{encoded}");
                    }
                }
            }
            Ok(0)
        }
        TopCommand::Import(args) => {
            let raw = if args.file == "-" {
                let mut buf = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)
                    .map_err(|e| CliError::Message(format!("stdin read failed: {e}")))?;
                buf
            } else {
                std::fs::read_to_string(&args.file).map_err(|e| {
                    CliError::Message(format!("failed to read `{}`: {e}", args.file))
                })?
            };
            let bundle: ExportBundleV1 = serde_json::from_str(&raw)
                .or_else(|_| serde_yaml::from_str(&raw))
                .map_err(|e| CliError::Message(format!("failed to parse export bundle: {e}")))?;
            let mut remap_nodes = std::collections::BTreeMap::new();
            for entry in &args.remap_nodes {
                let Some((old_id, new_id)) = entry.split_once('=') else {
                    return Err(Box::new(CliError::Message(format!(
                        "invalid `--remap-node` value `{entry}` (expected `old_id=new_id`)"
                    ))));
                };
                let (old_t, new_t) = (old_id.trim(), new_id.trim());
                if old_t.is_empty() || new_t.is_empty() {
                    return Err(Box::new(CliError::Message(format!(
                        "invalid `--remap-node` value `{entry}` (both IDs must be non-empty)"
                    ))));
                }
                remap_nodes.insert(old_t.to_string(), new_t.to_string());
            }

            let data_root = lifecycle::resolve_data_root(global_config_dir.as_deref());
            let db_path = if is_initialized_config_dir(&data_root) {
                factory_daemon::config_dir::load_manifest(&data_root)
                    .and_then(|m| m.resolved_db_path(&data_root))
                    .map_err(CliError::Message)?
            } else {
                data_root.join(factory_daemon::config_dir::DEFAULT_DB_FILENAME)
            };
            let auth_db_path = data_root.join(factory_store::auth::AUTH_DB_FILENAME);
            factory_daemon::cli::ensure_distinct_state_and_auth_paths(&db_path, &auth_db_path)
                .map_err(CliError::Message)?;
            // P1 #9: On `--dry-run`, NEVER create directories or SQLite files when `db_path` does not exist yet!
            let store = if args.dry_run && !db_path.exists() {
                factory_store::FactoryStore::open_in_memory()
                    .map_err(|e| CliError::Message(format!("failed to open dry-run store: {e}")))?
            } else {
                if !args.dry_run
                    && let Some(parent) = db_path.parent()
                {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        CliError::Message(format!("failed to create {}: {e}", parent.display()))
                    })?;
                }
                factory_store::FactoryStore::open(&db_path).map_err(|e| {
                    CliError::Message(format!("failed to open {}: {e}", db_path.display()))
                })?
            };
            let report = store
                .import_bundle(
                    &bundle,
                    &factory_store::portability::ImportBundleOptions {
                        dry_run: args.dry_run,
                        mode: args.mode.into(),
                        remap_nodes,
                    },
                )
                .map_err(|e| CliError::Message(e.to_string()))?;
            if json {
                print_json(&report)?;
            } else {
                let prefix = if report.dry_run { "[dry-run] " } else { "" };
                println!(
                    "{prefix}Import ({:?}): projects +{}/~{}/-{}, repos +{}/~{}/-{}, nodes +{}/~{}/-{}, personas +{}/~{}/-{}, reqs +{}/~{}/-{}, runs +{}/~{}/-{}",
                    report.mode,
                    report.projects.added,
                    report.projects.updated,
                    report.projects.skipped,
                    report.repositories.added,
                    report.repositories.updated,
                    report.repositories.skipped,
                    report.nodes.added,
                    report.nodes.updated,
                    report.nodes.skipped,
                    report.personas.added,
                    report.personas.updated,
                    report.personas.skipped,
                    report.requirements.added,
                    report.requirements.updated,
                    report.requirements.skipped,
                    report.runs.added,
                    report.runs.updated,
                    report.runs.skipped,
                );
                for w in &report.warnings {
                    println!("  ! {w}");
                }
            }
            Ok(0)
        }
        TopCommand::Harness { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                HarnessCommand::List => {
                    let profiles = client.list_harnesses().await?;
                    let default_id = client
                        .get_settings()
                        .await
                        .ok()
                        .map(|s| s.default_harness_id);
                    if json {
                        print_json(&profiles)?;
                    } else if profiles.is_empty() {
                        println!("No harness profiles configured.");
                    } else {
                        for p in &profiles {
                            let mut tags = Vec::new();
                            if default_id.as_deref() == Some(p.id.as_str()) {
                                tags.push("default");
                            }
                            if p.builtin {
                                tags.push("built-in");
                            }
                            let tag = if tags.is_empty() {
                                String::new()
                            } else {
                                format!(" [{}]", tags.join(", "))
                            };
                            println!(
                                "{:<18} {:<12} {:<15} {}{}",
                                p.id,
                                format!("{:?}", p.kind),
                                format!("{:?}", p.agent_dir_mode),
                                p.name,
                                tag
                            );
                        }
                    }
                    Ok(0)
                }
                HarnessCommand::Show { id } => {
                    let profiles = client.list_harnesses().await?;
                    let profile = profiles
                        .into_iter()
                        .find(|p| p.id == id)
                        .ok_or_else(|| CliError::Message(format!("harness `{id}` not found")))?;
                    if json {
                        print_json(&profile)?;
                    } else {
                        let yaml = serde_yaml::to_string(&profile)
                            .map_err(|e| CliError::Message(e.to_string()))?;
                        print!("{yaml}");
                    }
                    Ok(0)
                }
                HarnessCommand::Models { id } => {
                    let cat = client.get_harness_models(&id).await?;
                    if json {
                        print_json(&cat)?;
                    } else {
                        println!(
                            "Harness `{}` catalog ({} models, dir: {})",
                            cat.harness_id,
                            cat.models.len(),
                            cat.agent_dir
                        );
                        for w in &cat.warnings {
                            println!("  ! {w}");
                        }
                        for m in &cat.models {
                            let src = match m.source {
                                HarnessModelSource::Custom => "custom ",
                                HarnessModelSource::Builtin => "builtin",
                            };
                            let ctx = m
                                .context_window
                                .map(|c| format!("{}k", c / 1000))
                                .unwrap_or_else(|| "-".into());
                            println!("  [{src}] {:<46} {:<6} {}", m.qualified_id, ctx, m.name);
                        }
                    }
                    Ok(0)
                }
                HarnessCommand::Refresh { id, dry_run, args } => {
                    let resp = client
                        .refresh_harness_catalog(
                            &id,
                            &RefreshHarnessCatalogRequest { dry_run, args },
                        )
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        let mode = if resp.dry_run { " [dry-run]" } else { "" };
                        println!(
                            "Refresh `{}`{mode}: ok={} exit={} changed={} models={}",
                            resp.harness_id,
                            resp.ok,
                            resp.exit_code,
                            resp.changed,
                            resp.catalog.models.len()
                        );
                        if !resp.added.is_empty() {
                            println!("  + added: {}", resp.added.join(", "));
                        }
                        if !resp.removed.is_empty() {
                            println!("  - removed: {}", resp.removed.join(", "));
                        }
                        for n in &resp.notices {
                            println!("  * {n}");
                        }
                        if !resp.ok && !resp.stderr.trim().is_empty() {
                            eprintln!("{}", resp.stderr.trim());
                        }
                    }
                    Ok(if resp.ok { 0 } else { 1 })
                }
                HarnessCommand::CopyHostCatalog { id } => {
                    let resp = client.copy_host_catalog(&id).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Copied {} into `{}` ({} models discovered)",
                            resp.copied_files.join(", "),
                            resp.harness_id,
                            resp.catalog.models.len()
                        );
                    }
                    Ok(0)
                }
                HarnessCommand::Import { file, overwrite } => {
                    let yaml = std::fs::read_to_string(&file).map_err(|e| {
                        CliError::Message(format!("failed to read `{}`: {e}", file.display()))
                    })?;
                    let resp = client
                        .import_harness(&ImportHarnessProfileRequest { yaml, overwrite })
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Imported harness profile `{}` ({})",
                            resp.harness.id, resp.harness.name
                        );
                    }
                    Ok(0)
                }
                HarnessCommand::Export { id } => {
                    let yaml = client.export_harness_yaml(&id).await?;
                    print!("{yaml}");
                    Ok(0)
                }
                HarnessCommand::SetDefault { id } => {
                    let resp = client.set_default_harness(&id).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Global Factory Default harness set to `{}`",
                            resp.default_harness_id
                        );
                    }
                    Ok(0)
                }
                HarnessCommand::Delete { id } => {
                    let resp = client.delete_harness(&id).await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!("Deleted harness profile `{}`", resp.id);
                    }
                    Ok(0)
                }
            }
        }
        TopCommand::Feedback { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                FeedbackCommand::Add {
                    title,
                    kind,
                    notes,
                    project,
                    run,
                    stage,
                } => {
                    let item = client
                        .create_feedback(&CreateFeedbackRequest {
                            kind: kind.into(),
                            title,
                            notes,
                            route: "/cli".into(),
                            project_id: project,
                            run_id: run,
                            stage_id: stage,
                            screenshot_path: None,
                        })
                        .await?;
                    if json {
                        print_json(&item)?;
                    } else {
                        println!(
                            "Saved feedback `{}` ({:?}, id={})",
                            item.title, item.kind, item.id
                        );
                    }
                }
                FeedbackCommand::List => {
                    let items = client.list_feedback().await?;
                    if json {
                        print_json(&items)?;
                    } else if items.is_empty() {
                        println!("No feedback items recorded.");
                    } else {
                        for it in items {
                            println!("{:<18} [{:?}/{:?}] {}", it.id, it.kind, it.status, it.title);
                        }
                    }
                }
                FeedbackCommand::Promote {
                    id,
                    project,
                    repos,
                    kind,
                    priority,
                    labels,
                    workflow,
                } => {
                    let resp = client
                        .promote_feedback(
                            &id,
                            &PromoteFeedbackRequest {
                                project_id: project,
                                target_repo_ids: repos,
                                work_kind: kind.map(Into::into),
                                priority: priority.into(),
                                labels,
                                preferred_workflow_id: workflow,
                            },
                        )
                        .await?;
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Promoted feedback {} -> requirement {} (deduped={})",
                            resp.feedback.id, resp.requirement.id, resp.deduped
                        );
                    }
                }
                FeedbackCommand::Export { output } => {
                    let md = client.export_feedback_markdown().await?;
                    if let Some(path) = output {
                        std::fs::write(&path, &md)?;
                        if json {
                            print_json(&serde_json::json!({ "ok": true, "path": path }))?;
                        } else {
                            println!("Exported feedback Markdown to {}", path.display());
                        }
                    } else {
                        let mut stdout = io::stdout().lock();
                        stdout.write_all(md.as_bytes())?;
                    }
                }
            }
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use factory_daemon::{AppState, build_app};
    use factory_harness::PiHarnessAdapter;
    use factory_mux::RexAdapter;
    use factory_store::FactoryStore;
    use factory_transport::LocalTransport;

    use super::*;

    async fn spawn_demo_daemon() -> (String, tokio::task::JoinHandle<()>) {
        let store = FactoryStore::open_in_memory().unwrap();
        factory_store::demo::seed_demo(&store).unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            std::env::temp_dir().join(format!("factory-cli-e2e-{}", uuid::Uuid::new_v4())),
            true,
        );
        let router = build_app(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn scoped_cli_credentials_and_recovery_arguments() {
        assert!(FactoryCli::try_parse_from(["factory", "--token", "bad", "run", "list"]).is_err());
        let cli = FactoryCli::try_parse_from([
            "factory",
            "--token-file",
            "missing-token-file",
            "run",
            "unblock",
            "r1",
            "override_wait",
            "--wait-id",
            "w1",
            "--transition-key",
            "done",
            "--reason",
            "verified",
        ])
        .unwrap();
        assert!(
            matches!(&cli.command, TopCommand::Run {command: RunCommand::Unblock {reason: Some(reason), action: Recovery::OverrideWait {..}, ..}} if reason == "verified")
        );
        assert!(
            dispatch(cli)
                .await
                .unwrap_err()
                .to_string()
                .contains("--token-file")
        );
        let (url, server) = spawn_demo_daemon().await;
        let path = std::env::temp_dir().join(format!("token-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, "test-invalid-credential\n").unwrap();
        let client = client::TOKEN_FILE
            .scope(path.clone(), async { FactoryClient::new(&url).unwrap() })
            .await;
        std::fs::remove_file(path).unwrap();
        assert!(matches!(
            client.diagnose_run("run-atlas-stacked-v2").await,
            Err(CliError::Api { status: 401, .. })
        ));
        server.abort();
    }

    #[test]
    fn cli_parsers_helpers_and_offline_workflow_validation_work() {
        assert_eq!(slugify("My Cool Platform!"), "my-cool-platform");
        assert_eq!(slugify("___"), "project");

        // Contradictory `up` flags rejected by Clap (P2 #1)
        assert!(FactoryCli::try_parse_from(["factory", "up", "--tui", "--no-open"]).is_err());
        assert!(FactoryCli::try_parse_from(["factory", "up", "--web", "--no-open"]).is_err());

        // Strict `--column` parsing rejects typos (P2 #4)
        assert_eq!(
            parse_semantic_board_column("pr_and_merge").unwrap(),
            SemanticBoardColumn::PrAndMerge
        );
        assert!(parse_semantic_board_column("typo_col").is_err());

        // `--no-color` & `resolve_up_target` precedence
        assert!(resolve_no_color(true));
        let (u1, b1) = resolve_up_target("http://127.0.0.1:5000", None).unwrap();
        assert_eq!(u1, "http://127.0.0.1:5000");
        assert_eq!(b1, Some("127.0.0.1:5000".parse().unwrap()));
        let (u2, b2) = resolve_up_target(
            "http://127.0.0.1:5000",
            Some("127.0.0.1:6000".parse().unwrap()),
        )
        .unwrap();
        assert_eq!(u2, "http://127.0.0.1:6000");
        assert_eq!(b2, Some("127.0.0.1:6000".parse().unwrap()));
        let (_, remote_bind) = resolve_up_target("https://factory.example.com", None).unwrap();
        assert!(remote_bind.is_none());

        // P1 #1: Explicit `--bind` MUST reject wildcard and non-loopback addresses, while accepting IPv4 & IPv6 loopback!
        assert!(
            resolve_up_target(
                "http://127.0.0.1:4170",
                Some("0.0.0.0:4170".parse().unwrap())
            )
            .is_err()
        );
        assert!(
            resolve_up_target("http://127.0.0.1:4170", Some("[::]:4170".parse().unwrap())).is_err()
        );
        assert!(
            resolve_up_target(
                "http://127.0.0.1:4170",
                Some("192.168.1.5:4170".parse().unwrap())
            )
            .is_err()
        );
        let (v6_url, v6_bind) =
            resolve_up_target("http://127.0.0.1:4170", Some("[::1]:5170".parse().unwrap()))
                .unwrap();
        assert_eq!(v6_url, "http://[::1]:5170");
        assert_eq!(v6_bind, Some("[::1]:5170".parse().unwrap()));

        // P1 #2: HTTPS loopback & path-prefixed loopback URLs stay probeable but MUST NOT auto-spawn plaintext root daemon!
        let (https_url, https_bind) = resolve_up_target("https://127.0.0.1:8443", None).unwrap();
        assert_eq!(https_url, "https://127.0.0.1:8443");
        assert!(https_bind.is_none());
        let (prefixed_url, prefixed_bind) =
            resolve_up_target("http://localhost:4170/factory", None).unwrap();
        assert_eq!(prefixed_url, "http://localhost:4170/factory");
        assert!(prefixed_bind.is_none());

        // Offline workflow validation accepts built-in v2 YAML and rejects invalid YAML
        let tmp = std::env::temp_dir().join(format!("factory-cli-wf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let valid_yaml = tmp.join("stacked.yaml");
        std::fs::write(
            &valid_yaml,
            factory_engine::load_builtin_workflow_yaml("refactor-stacked-v2").unwrap(),
        )
        .unwrap();
        assert!(
            resolve_workflow_yaml_arg("default-sdlc-v1")
                .unwrap()
                .is_none()
        );
        assert!(
            resolve_workflow_yaml_arg("feature-sdlc-v2")
                .unwrap()
                .is_some()
        );
        for new_wf in [
            "gsd-waves-v2",
            "superpowers-tdd-v2",
            "openspec-brownfield-v2",
            "ralph-oracle-v2",
            "bmad-agile-v2",
        ] {
            assert!(
                resolve_workflow_yaml_arg(new_wf).unwrap().is_some(),
                "expected built-in workflow `{new_wf}` to resolve"
            );
        }
        // Smoke-test parsing the documented `factory run start --workflow ... --desc ...` invocation
        let parsed_doc_cmd = FactoryCli::try_parse_from([
            "factory",
            "run",
            "start",
            "--project",
            "my-project",
            "--workflow",
            "gsd-waves-v2",
            "--title",
            "Implement webhook delivery pipeline",
            "--desc",
            "Add signed webhooks with retries, dead-letter queue, and dashboard view.",
        ])
        .expect("documented `factory run start` CLI command must parse cleanly");
        match parsed_doc_cmd.command {
            TopCommand::Run {
                command: RunCommand::Start(args),
            } => {
                assert_eq!(args.project, "my-project");
                assert_eq!(args.workflow.as_deref(), Some("gsd-waves-v2"));
                assert_eq!(args.title, "Implement webhook delivery pipeline");
                assert!(args.desc.as_deref().unwrap().contains("signed webhooks"));
            }
            other => panic!("unexpected parsed command: {other:?}"),
        }
        assert!(
            resolve_workflow_yaml_arg(valid_yaml.to_str().unwrap())
                .unwrap()
                .is_some()
        );
        assert!(resolve_workflow_yaml_arg("nonexistent-wf").is_err());

        // P1 #3: Non-Git directory MUST be rejected by `build_project_add_request`!
        let non_git = tmp.join("plain-dir");
        std::fs::create_dir_all(&non_git).unwrap();
        assert!(
            build_project_add_request(&ProjectAddArgs {
                paths: vec![non_git],
                git_urls: vec![],
                workflow: None,
                pr_plugin: None,
                name: None,
                slug: None,
                memory_root: None,
                in_repo_memory: vec![],
                arch_role: "backend".into(),
                default_branch: None,
                trust_pi: false,
                strict_arch: false,
            })
            .is_err()
        );

        // Real Git repos: feature-branch checkout still detects `main`, AGENTS.md detected,
        // and duplicate repo basenames (`frontend/api`, `backend/api`) disambiguate cleanly!
        let init_repo = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            assert!(
                Command::new("git")
                    .args(["init", "-b", "main"])
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            std::fs::write(dir.join("AGENTS.md"), "# Rules").unwrap();
            assert!(
                Command::new("git")
                    .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            assert!(
                Command::new("git")
                    .args([
                        "-c",
                        "user.name=Test",
                        "-c",
                        "user.email=t@t",
                        "commit",
                        "-m",
                        "init",
                    ])
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            // Checkout a feature branch to verify `detect_git_default_branch` STILL picks `main`!
            assert!(
                Command::new("git")
                    .args(["checkout", "-b", "feat/work-in-progress"])
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        let repo_a = tmp.join("frontend").join("api");
        let repo_b = tmp.join("backend").join("api");
        init_repo(&repo_a);
        init_repo(&repo_b);

        let req = build_project_add_request(&ProjectAddArgs {
            paths: vec![repo_a.clone(), repo_b],
            git_urls: vec![],
            workflow: None,
            pr_plugin: None,
            name: Some("Dual API".into()),
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "backend".into(),
            default_branch: None,
            trust_pi: false,
            strict_arch: true,
        })
        .unwrap();
        assert_eq!(req.slug, "dual-api");
        assert_eq!(req.repositories.len(), 2);
        assert_eq!(req.repositories[0].slug, "api");
        assert_eq!(req.repositories[1].slug, "api-2");
        assert_eq!(req.repositories[0].default_branch, "main");
        assert_eq!(req.repositories[0].in_repo_memory_paths, vec!["AGENTS.md"]);

        // Duplicate canonical path rejected
        assert!(
            build_project_add_request(&ProjectAddArgs {
                paths: vec![repo_a.clone(), repo_a],
                git_urls: vec![],
                workflow: None,
                pr_plugin: None,
                name: None,
                slug: None,
                memory_root: None,
                in_repo_memory: vec![],
                arch_role: "backend".into(),
                default_branch: None,
                trust_pi: false,
                strict_arch: false,
            })
            .is_err()
        );

        // P1 #5: Gate resolve payload validation against gate types + non-object JSON rejection!
        let human_gate = GateRecord {
            id: "gate-1".into(),
            run_id: "run-1".into(),
            attempt_id: "att-1".into(),
            gate_type: GateType::HumanStageDecision,
            status: GateStatus::Pending,
            request: GatePayload::HumanStageDecision {
                stage_id: "plan_signoff".into(),
                stage_label: None,
                prompt: None,
                artifact_ids: vec![],
                transitions: vec!["approve".into(), "revise".into()],
                allow_plan_edit: false,
                concurrency_review_required: false,
            },
            response: None,
            created_at_ms: 1,
            resolved_at_ms: None,
        };
        let parsed = FactoryCli::try_parse_from([
            "factory",
            "gate",
            "resolve",
            "gate-1",
            "--transition",
            "approve",
            "--note",
            "LGTM",
        ])
        .unwrap();
        let TopCommand::Gate {
            command: GateCommand::Resolve(gargs),
        } = parsed.command
        else {
            unreachable!()
        };
        let payload = build_and_validate_gate_resolve_payload(&gargs, &human_gate).unwrap();
        assert_eq!(payload["transition"], "approve");
        assert_eq!(payload["note"], "LGTM");

        // Using --approve on a HumanStageDecision gate MUST fail validation!
        let bad_flag =
            FactoryCli::try_parse_from(["factory", "gate", "resolve", "gate-1", "--approve"])
                .unwrap();
        let TopCommand::Gate {
            command: GateCommand::Resolve(bad_args),
        } = bad_flag.command
        else {
            unreachable!()
        };
        assert!(build_and_validate_gate_resolve_payload(&bad_args, &human_gate).is_err());

        // Non-object JSON response file MUST fail validation!
        let arr_json = tmp.join("array.json");
        std::fs::write(&arr_json, "[1, 2, 3]").unwrap();
        let arr_cli = FactoryCli::try_parse_from([
            "factory",
            "gate",
            "resolve",
            "gate-1",
            "--response-json",
            arr_json.to_str().unwrap(),
        ])
        .unwrap();
        let TopCommand::Gate {
            command: GateCommand::Resolve(arr_args),
        } = arr_cli.command
        else {
            unreachable!()
        };
        assert!(build_and_validate_gate_resolve_payload(&arr_args, &human_gate).is_err());

        // Completions command parses for fish/zsh/bash
        assert!(FactoryCli::try_parse_from(["factory", "completions", "fish"]).is_ok());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn p1_regressions_up_mode_check_foreground_reuse_doctor_timeout_and_revert_conflict_exit()
    {
        let (base_url, server) = spawn_demo_daemon().await;

        // 1. P1 #2: `factory up --demo --no-open` reuses the healthy foreground demo daemon (no PID file)!
        let up_demo = FactoryCli::try_parse_from([
            "factory",
            "--url",
            &base_url,
            "up",
            "--demo",
            "--no-open",
        ])
        .unwrap();
        assert_eq!(dispatch(up_demo).await.unwrap(), 0);

        // 2. P1 #1: `factory up --no-open` (live requested) against the demo daemon MUST FAIL instead of silently attaching!
        let up_mismatch =
            FactoryCli::try_parse_from(["factory", "--url", &base_url, "up", "--no-open"]).unwrap();
        assert!(dispatch(up_mismatch).await.is_err());

        // 3. P2 #4: `factory run list --column bad_col` returns an error (not empty exit 0)
        let bad_col = FactoryCli::try_parse_from([
            "factory",
            "--url",
            &base_url,
            "run",
            "list",
            "--column",
            "nonexistent",
        ])
        .unwrap();
        assert!(dispatch(bad_col).await.is_err());

        // 4. P1 #7: Bounded async `probe_tool_with_timeout` times out promptly and kills hanging child!
        #[cfg(unix)]
        {
            let res =
                probe_tool_with_timeout("sh", &["-c", "sleep 5"], true, Duration::from_millis(80))
                    .await;
            assert!(!res.ok);
            assert!(res.detail.contains("timed out"));
        }

        // 5. P1 #4: `factory memory revert` returns exit code 1 when daemon reports `revert_conflict` (HTTP 200)!
        let conflict_router = axum::Router::new().route(
            "/api/memory/awareness/{id}/revert",
            axum::routing::post(|| async {
                axum::Json(serde_json::json!({
                    "ok": true,
                    "event": {
                        "id": "aware-conflict-1",
                        "operation_id": "op-1",
                        "revert_operation_id": null,
                        "proposal_id": "prop-1",
                        "run_id": "run-1",
                        "change_id": null,
                        "persona_id": null,
                        "target_layer": "persona",
                        "scope_id": "merge-verifier",
                        "rel_path": "personas/merge-verifier/heuristics.md",
                        "before_file_sha256": null,
                        "after_file_sha256": null,
                        "revert_expected_file_sha256": null,
                        "promoted_block_sha256": "abc",
                        "edited_block_sha256": null,
                        "commit_sha": "deadbeef",
                        "revert_commit_sha": null,
                        "diff_markdown": "+ test",
                        "status": "revert_conflict",
                        "created_at_ms": 1,
                        "acknowledged_at_ms": null,
                        "reverted_at_ms": null
                    }
                }))
            }),
        );
        let conflict_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let conflict_addr = conflict_listener.local_addr().unwrap();
        let conflict_srv = tokio::spawn(async move {
            let _ = axum::serve(conflict_listener, conflict_router).await;
        });
        let conflict_url = format!("http://{conflict_addr}");
        let rev_cli = FactoryCli::try_parse_from([
            "factory",
            "--url",
            &conflict_url,
            "--json",
            "memory",
            "revert",
            "aware-conflict-1",
        ])
        .unwrap();
        assert_eq!(
            dispatch(rev_cli).await.unwrap(),
            1,
            "RevertConflict MUST exit nonzero (1)"
        );

        conflict_srv.abort();
        server.abort();
    }

    #[tokio::test]
    async fn factory_cli_dispatches_end_to_end_against_real_ephemeral_factoryd() {
        let (base_url, server) = spawn_demo_daemon().await;

        for argv in [
            vec!["factory", "--url", &base_url, "version"],
            vec!["factory", "--url", &base_url, "--json", "project", "list"],
            vec![
                "factory",
                "--url",
                &base_url,
                "project",
                "show",
                "proj-atlas",
            ],
            vec!["factory", "--url", &base_url, "run", "list", "--attention"],
            vec![
                "factory",
                "--url",
                &base_url,
                "run",
                "show",
                "run-atlas-stacked-v2",
            ],
            vec![
                "factory",
                "--url",
                &base_url,
                "run",
                "dag",
                "run-atlas-stacked-v2",
                "--all-plans",
            ],
            vec!["factory", "--url", &base_url, "run", "rex", "run-m1b-tui"],
            vec!["factory", "--url", &base_url, "gate", "list"],
            vec![
                "factory",
                "--url",
                &base_url,
                "gate",
                "resolve",
                "gate-gw-web-pr-signoff",
                "--transition",
                "approve",
            ],
            vec!["factory", "--url", &base_url, "persona", "list"],
            vec![
                "factory",
                "--url",
                &base_url,
                "persona",
                "show",
                "merge-verifier",
            ],
            vec!["factory", "--url", &base_url, "workflow", "list"],
            vec![
                "factory",
                "--url",
                &base_url,
                "workflow",
                "show",
                "refactor-stacked-v2",
            ],
            vec!["factory", "--url", &base_url, "memory", "search", "AGENTS"],
            vec![
                "factory",
                "--url",
                &base_url,
                "memory",
                "proposals",
                "--pending",
            ],
            vec![
                "factory",
                "--url",
                &base_url,
                "memory",
                "awareness",
                "--unacked",
            ],
            vec![
                "factory",
                "--url",
                &base_url,
                "memory",
                "ack",
                "aware-mv-01",
            ],
            vec![
                "factory",
                "--url",
                &base_url,
                "memory",
                "revert",
                "aware-mv-01",
            ],
            vec!["factory", "--url", &base_url, "node", "list"],
            vec!["factory", "--url", &base_url, "plugin", "list"],
            vec![
                "factory",
                "--url",
                &base_url,
                "feedback",
                "add",
                "CLI E2E works",
                "--kind",
                "polish",
            ],
            vec!["factory", "--url", &base_url, "feedback", "list"],
            vec!["factory", "--url", &base_url, "feedback", "export"],
        ] {
            let cli = FactoryCli::try_parse_from(&argv)
                .unwrap_or_else(|e| panic!("failed to parse {argv:?}: {e}"));
            let code = dispatch(cli)
                .await
                .unwrap_or_else(|e| panic!("command {argv:?} failed: {e}"));
            assert_eq!(code, 0, "expected exit 0 for {argv:?}");
        }

        // Verify persona apply (create -> update -> delete) end-to-end
        let tmp =
            std::env::temp_dir().join(format!("factory-cli-persona-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let pfile = tmp.join("auditor.yaml");
        std::fs::write(
            &pfile,
            r#"id: cli_auditor
name: CLI Auditor
role: Verifies CLI persona apply
system_instructions: Be thorough.
models:
  - provider: openai
    id: gpt-6.3-astra
    thinking: high
max_transient_errors_before_failover: 2
stage_budget_cap_usd: 2.0
skills: []
extensions:
  - factory-bridge.ts
mcp_allowlist:
  servers: []
"#,
        )
        .unwrap();
        let ppath = pfile.to_str().unwrap();
        for argv in [
            vec!["factory", "--url", &base_url, "persona", "apply", ppath],
            vec!["factory", "--url", &base_url, "persona", "apply", ppath],
            vec![
                "factory",
                "--url",
                &base_url,
                "persona",
                "delete",
                "cli_auditor",
            ],
        ] {
            let cli = FactoryCli::try_parse_from(&argv).unwrap();
            assert_eq!(dispatch(cli).await.unwrap(), 0);
        }

        let _ = std::fs::remove_dir_all(&tmp);
        server.abort();
    }

    #[tokio::test]
    async fn cli_config_init_update_status_and_config_dir_workflow_resolution() {
        let dir = std::env::temp_dir().join(format!(
            "factory-cli-config-dir-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_str = dir.to_str().unwrap();

        // 1. `factory config init --empty <dir>` initializes an empty config dir
        let cli_init_empty =
            FactoryCli::try_parse_from(["factory", "--json", "config", "init", "--empty", dir_str])
                .unwrap();
        assert_eq!(dispatch(cli_init_empty).await.unwrap(), 0);

        // 2. Re-running `factory config init-cfg <dir>` refuses non-empty directory
        let cli_reinit =
            FactoryCli::try_parse_from(["factory", "config", "init-cfg", dir_str]).unwrap();
        assert!(dispatch(cli_reinit).await.is_err());

        // 3. In an empty initialized config dir, built-in IDs are NOT silently resurrected by `resolve_workflow_yaml_arg_in_config_dir`
        assert!(resolve_workflow_yaml_arg_in_config_dir("feature-sdlc-v2", Some(&dir)).is_err());

        // 4. `factory config update-cfg --workflows --only bugfix-fast-v2 <dir>` populates just that workflow
        let cli_upd = FactoryCli::try_parse_from([
            "factory",
            "--json",
            "config",
            "update-cfg",
            "--workflows",
            "--only",
            "bugfix-fast-v2",
            dir_str,
        ])
        .unwrap();
        assert_eq!(dispatch(cli_upd).await.unwrap(), 0);
        assert!(
            resolve_workflow_yaml_arg_in_config_dir("bugfix-fast-v2", Some(&dir))
                .unwrap()
                .is_some()
        );

        // 5. `factory --config-dir <dir> config status --json` succeeds
        let cli_status = FactoryCli::try_parse_from([
            "factory",
            "--json",
            "--config-dir",
            dir_str,
            "config",
            "status",
        ])
        .unwrap();
        assert_eq!(dispatch(cli_status).await.unwrap(), 0);

        // 6. `build_background_args` propagates `--config-dir`
        let bg_args = lifecycle::build_background_args(&StartBackgroundOptions {
            bind: "127.0.0.1:4170".parse().unwrap(),
            config_dir: Some(dir.clone()),
            db: None,
            work_root: None,
            web_dir: None,
            pr_plugin: None,
            pr_plugin_args: vec![],
            pr_plugin_id: None,
            demo: false,
            pid_file: dir.join("factoryd.pid.json"),
            log_file: dir.join("factoryd.log"),
            subcommand_prefix: vec!["daemon".into()],
            startup_timeout: Duration::from_secs(5),
        });
        assert!(bg_args.iter().any(|a| a == "--config-dir"));
        assert!(bg_args.iter().any(|a| a == dir.as_os_str()));

        // 7. P2 #12: `factory up --config-dir <other>` rejects reusing a live daemon serving `<dir>`!
        let other_dir = std::env::temp_dir().join(format!(
            "factory-cli-other-cfg-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&other_dir).unwrap();
        let store = factory_store::FactoryStore::open(dir.join("state.db")).unwrap();
        let state = factory_daemon::AppState::new(
            store,
            std::sync::Arc::new(factory_transport::LocalTransport::local()),
            std::sync::Arc::new(factory_mux::RexAdapter::local()),
            std::sync::Arc::new(factory_harness::PiHarnessAdapter::new()),
            dir.join("work"),
            false,
        );
        state.configure_local_config_dir(dir.clone()).unwrap();
        let app = factory_daemon::build_app(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let up_same = FactoryCli::try_parse_from([
            "factory",
            "--url",
            &base_url,
            "--config-dir",
            dir_str,
            "up",
            "--no-open",
        ])
        .unwrap();
        assert_eq!(dispatch(up_same).await.unwrap(), 0);

        let up_mismatch = FactoryCli::try_parse_from([
            "factory",
            "--url",
            &base_url,
            "--config-dir",
            other_dir.to_str().unwrap(),
            "up",
            "--no-open",
        ])
        .unwrap();
        assert!(dispatch(up_mismatch).await.is_err());

        srv.abort();

        // 8. P2 #7: Consecutive `factory up --config-dir <legacy_dir>` reuses a live daemon serving
        //    an uninitialized legacy directory (`set_live_data_root` without `config.yaml`)!
        let legacy_store = factory_store::FactoryStore::open(other_dir.join("state.db")).unwrap();
        let legacy_state = factory_daemon::AppState::new(
            legacy_store,
            std::sync::Arc::new(factory_transport::LocalTransport::local()),
            std::sync::Arc::new(factory_mux::RexAdapter::local()),
            std::sync::Arc::new(factory_harness::PiHarnessAdapter::new()),
            other_dir.join("work"),
            false,
        );
        legacy_state.set_live_data_root(other_dir.clone());
        let legacy_app = factory_daemon::build_app(legacy_state);
        let legacy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let legacy_url = format!("http://{}", legacy_listener.local_addr().unwrap());
        let legacy_srv = tokio::spawn(async move {
            let _ = axum::serve(legacy_listener, legacy_app).await;
        });

        let up_legacy_same = FactoryCli::try_parse_from([
            "factory",
            "--url",
            &legacy_url,
            "--config-dir",
            other_dir.to_str().unwrap(),
            "up",
            "--no-open",
        ])
        .unwrap();
        assert_eq!(dispatch(up_legacy_same).await.unwrap(), 0);

        let up_legacy_mismatch = FactoryCli::try_parse_from([
            "factory",
            "--url",
            &legacy_url,
            "--config-dir",
            dir_str,
            "up",
            "--no-open",
        ])
        .unwrap();
        assert!(dispatch(up_legacy_mismatch).await.is_err());

        legacy_srv.abort();
        let _ = std::fs::remove_dir_all(&other_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_add_rejects_unborn_repo_and_validates_master_branch() {
        let tmp = std::env::temp_dir().join(format!(
            "factory-cli-branch-val-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let unborn = tmp.join("unborn-todo");
        let master_repo = tmp.join("dotfiles");
        std::fs::create_dir_all(&unborn).unwrap();
        std::fs::create_dir_all(&master_repo).unwrap();

        // 1. Fresh `git init` with zero commits -> rejected up front with actionable hint.
        assert!(
            Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(&unborn)
                .output()
                .unwrap()
                .status
                .success()
        );
        let unborn_err = build_project_add_request(&ProjectAddArgs {
            paths: vec![unborn.clone()],
            git_urls: vec![],
            workflow: None,
            pr_plugin: None,
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "service".into(),
            default_branch: None,
            trust_pi: false,
            strict_arch: false,
        })
        .unwrap_err()
        .to_string();
        assert!(
            unborn_err.contains("has no commits yet"),
            "expected unborn HEAD message, got: {unborn_err}"
        );

        // 2. Repo with only `master` -> auto-detects `master`, rejects explicit `--default-branch main`.
        assert!(
            Command::new("git")
                .args(["init", "-b", "master"])
                .current_dir(&master_repo)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(master_repo.join("README.md"), "# dotfiles").unwrap();
        assert!(
            Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                .current_dir(&master_repo)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-m",
                    "init",
                ])
                .current_dir(&master_repo)
                .output()
                .unwrap()
                .status
                .success()
        );

        let ok_req = build_project_add_request(&ProjectAddArgs {
            paths: vec![master_repo.clone()],
            git_urls: vec![],
            workflow: None,
            pr_plugin: None,
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "workspace".into(),
            default_branch: None,
            trust_pi: false,
            strict_arch: false,
        })
        .unwrap();
        assert_eq!(ok_req.repositories[0].default_branch, "master");

        let mismatch_err = build_project_add_request(&ProjectAddArgs {
            paths: vec![master_repo],
            git_urls: vec![],
            workflow: None,
            pr_plugin: None,
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "workspace".into(),
            default_branch: Some("main".into()),
            trust_pi: false,
            strict_arch: false,
        })
        .unwrap_err()
        .to_string();
        assert!(
            mismatch_err.contains("does not have branch or commit `main`")
                && mismatch_err.contains("master"),
            "expected mismatch error mentioning master, got: {mismatch_err}"
        );

        // 3. P1 #2 regression: checkout with `origin/HEAD -> origin/main` and only local
        //    `feature/example` MUST preserve authoritative `main` (never silently select `feature/example`)!
        let bare_origin = tmp.join("origin.git");
        let clone_dir = tmp.join("feature-only-clone");
        assert!(
            Command::new("git")
                .args([
                    "init",
                    "--bare",
                    "-b",
                    "main",
                    bare_origin.to_str().unwrap()
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        let seed_dir = tmp.join("seed-origin");
        std::fs::create_dir_all(&seed_dir).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(seed_dir.join("README.md"), "# origin").unwrap();
        assert!(
            Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-m",
                    "init",
                ])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["remote", "add", "origin", bare_origin.to_str().unwrap()])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["push", "-u", "origin", "main"])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "clone",
                    bare_origin.to_str().unwrap(),
                    clone_dir.to_str().unwrap(),
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["checkout", "-b", "feature/example"])
                .current_dir(&clone_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["branch", "-D", "main"])
                .current_dir(&clone_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert_eq!(
            detect_git_default_branch(&clone_dir).as_deref(),
            Some("main"),
            "origin/HEAD MUST remain authoritative when local default branch is absent"
        );
        let remote_only_err = build_project_add_request(&ProjectAddArgs {
            paths: vec![clone_dir.clone()],
            git_urls: vec![],
            workflow: None,
            pr_plugin: None,
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "service".into(),
            default_branch: None,
            trust_pi: false,
            strict_arch: false,
        })
        .unwrap_err()
        .to_string();
        assert!(
            remote_only_err.contains("remote default branch `origin/main`")
                && remote_only_err.contains("no local branch `main`"),
            "expected remote-default hint, got: {remote_only_err}"
        );

        // P1 regression: a tag named `main` MUST NOT masquerade as the missing local branch `main`!
        assert!(
            Command::new("git")
                .args(["-c", "tag.gpgsign=false", "tag", "main"])
                .current_dir(&clone_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        let tag_masquerade_err = build_project_add_request(&ProjectAddArgs {
            paths: vec![clone_dir.clone()],
            git_urls: vec![],
            workflow: None,
            pr_plugin: None,
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "service".into(),
            default_branch: None,
            trust_pi: false,
            strict_arch: false,
        })
        .unwrap_err()
        .to_string();
        assert!(
            tag_masquerade_err.contains("remote default branch `origin/main`")
                && tag_masquerade_err.contains("no local branch `main`"),
            "same-named tag `main` MUST NOT satisfy missing local branch `main`, got: {tag_masquerade_err}"
        );

        // P1 regression: qualified tag & remote refs MUST be rejected!
        for qualified in ["refs/tags/main", "refs/remotes/origin/main"] {
            let q_err = build_project_add_request(&ProjectAddArgs {
                paths: vec![clone_dir.clone()],
                git_urls: vec![],
                workflow: None,
                pr_plugin: None,
                name: None,
                slug: None,
                memory_root: None,
                in_repo_memory: vec![],
                arch_role: "service".into(),
                default_branch: Some(qualified.into()),
                trust_pi: false,
                strict_arch: false,
            })
            .unwrap_err()
            .to_string();
            assert!(
                q_err.contains("must be a local branch name"),
                "expected qualified ref `{qualified}` rejection, got: {q_err}"
            );
        }

        // 4. P1 #3 regression: valid Git branch outside engine ref grammar (`topic+experiment`) rejected!
        let plus_repo = tmp.join("plus-branch");
        std::fs::create_dir_all(&plus_repo).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-b", "topic+experiment"])
                .current_dir(&plus_repo)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(plus_repo.join("README.md"), "# plus").unwrap();
        assert!(
            Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                .current_dir(&plus_repo)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-m",
                    "init",
                ])
                .current_dir(&plus_repo)
                .output()
                .unwrap()
                .status
                .success()
        );
        let plus_err = build_project_add_request(&ProjectAddArgs {
            paths: vec![plus_repo],
            git_urls: vec![],
            workflow: None,
            pr_plugin: None,
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "service".into(),
            default_branch: None,
            trust_pi: false,
            strict_arch: false,
        })
        .unwrap_err()
        .to_string();
        assert!(
            plus_err.contains("is not a valid git ref"),
            "expected invalid git ref rejection for topic+experiment, got: {plus_err}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn build_project_add_request_supports_zero_checkout_git_urls_and_rejects_bad_inputs() {
        // 1. Zero-checkout `--git-url` derives project name/slug, repo slug, and preserves workflow/pr-plugin!
        let req = build_project_add_request(&ProjectAddArgs {
            paths: vec![],
            git_urls: vec![
                "git@github.com:codingfragments/aifragments-factory.git".into(),
                "https://github.com/codingfragments/aifragments-factory/".into(),
            ],
            workflow: Some("feature-sdlc-v2".into()),
            pr_plugin: Some("github-personal".into()),
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec!["AGENTS.md".into()],
            arch_role: "service".into(),
            default_branch: Some("develop".into()),
            trust_pi: false,
            strict_arch: true,
        })
        .unwrap();
        assert_eq!(req.name, "aifragments-factory");
        assert_eq!(req.slug, "aifragments-factory");
        assert_eq!(req.workflow_id.as_deref(), Some("feature-sdlc-v2"));
        assert_eq!(req.pr_plugin_id.as_deref(), Some("github-personal"));
        assert_eq!(req.repositories.len(), 2);
        assert_eq!(req.repositories[0].slug, "aifragments-factory");
        assert_eq!(req.repositories[1].slug, "aifragments-factory-2");
        assert_eq!(req.repositories[0].local_path, "");
        assert_eq!(req.repositories[0].default_branch, "develop");
        assert_eq!(req.repositories[0].in_repo_memory_paths, vec!["AGENTS.md"]);

        // 2. Rejects missing both paths and --git-url
        assert!(
            build_project_add_request(&ProjectAddArgs {
                paths: vec![],
                git_urls: vec![],
                workflow: None,
                pr_plugin: None,
                name: None,
                slug: None,
                memory_root: None,
                in_repo_memory: vec![],
                arch_role: "service".into(),
                default_branch: None,
                trust_pi: false,
                strict_arch: false,
            })
            .is_err()
        );

        // 3. Rejects credential-bearing --git-url AND NEVER leaks the embedded token into the error!
        let cred_err = build_project_add_request(&ProjectAddArgs {
            paths: vec![],
            git_urls: vec!["https://ghp_secret@git.example.org/org/repo.git".into()],
            workflow: None,
            pr_plugin: None,
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "service".into(),
            default_branch: None,
            trust_pi: false,
            strict_arch: false,
        })
        .unwrap_err()
        .to_string();
        assert!(
            !cred_err.contains("ghp_secret"),
            "P0: rejected credential MUST NEVER appear in CLI error: {cred_err}"
        );

        // 4. Case-sensitive remote paths (`team/API.git` vs `team/api.git`) remain distinct on case-sensitive hosts!
        let case_req = build_project_add_request(&ProjectAddArgs {
            paths: vec![],
            git_urls: vec![
                "https://git.example.org/team/API.git".into(),
                "https://git.example.org/team/api.git".into(),
            ],
            workflow: None,
            pr_plugin: None,
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "service".into(),
            default_branch: None,
            trust_pi: false,
            strict_arch: false,
        })
        .unwrap();
        assert_eq!(case_req.repositories.len(), 2);

        // 5. Duplicate host-case-insensitive URL (`GIT.EXAMPLE.ORG` vs `git.example.org`) IS rejected!
        assert!(
            build_project_add_request(&ProjectAddArgs {
                paths: vec![],
                git_urls: vec![
                    "https://GIT.EXAMPLE.ORG/team/api.git".into(),
                    "https://git.example.org/team/api".into(),
                ],
                workflow: None,
                pr_plugin: None,
                name: None,
                slug: None,
                memory_root: None,
                in_repo_memory: vec![],
                arch_role: "service".into(),
                default_branch: None,
                trust_pi: false,
                strict_arch: false,
            })
            .is_err()
        );
    }
}
