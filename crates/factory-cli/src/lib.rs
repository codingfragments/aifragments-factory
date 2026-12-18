pub mod client;

use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::{Shell, generate};
use factory_daemon::cli::{DaemonCommand, run_daemon_cli};
use factory_daemon::lifecycle::{self, DaemonStatus, StartBackgroundOptions};
use factory_domain::*;
use factory_tui::{
    DEFAULT_DAEMON_URL, ThemeKind, TuiRunOptions, active_plan_progress, build_ascii_dag_lines,
    focusable_attempt_for_run, resolve_run_semantic_column, run_needs_attention, run_tui,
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
    /// Coordinator daemon base URL (env: FACTORY_URL).
    #[arg(long, global = true, env = "FACTORY_URL", default_value = DEFAULT_DAEMON_URL)]
    pub url: String,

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
    /// Launch the native Ratatui terminal cockpit.
    Tui(TuiArgs),
    /// Print and open the Mission Control Web UI URL in your browser.
    Web(WebArgs),
    /// Register and inspect Projects & Repositories.
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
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
    /// Capture, list, and export local SQLite feedback items.
    Feedback {
        #[command(subcommand)]
        command: FeedbackCommand,
    },
    /// Generate shell completions (`fish`, `zsh`, `bash`).
    Completions(CompletionsArgs),
    /// Print CLI binary version and connected daemon version.
    Version,
}

#[derive(Debug, Clone, Args)]
pub struct UpArgs {
    /// Start daemon in isolated --demo mode if not already running.
    #[arg(long, default_value_t = false)]
    pub demo: bool,

    /// Launch the native Ratatui TUI instead of opening the browser Web UI.
    #[arg(long, conflicts_with = "web", default_value_t = false)]
    pub tui: bool,

    /// Open the browser Web UI (default when neither --tui nor --no-open is set).
    #[arg(long, default_value_t = false)]
    pub web: bool,

    /// Start/verify daemon and print URL without launching a browser or TUI.
    #[arg(long, default_value_t = false)]
    pub no_open: bool,

    /// Loopback bind address used when starting a new daemon.
    #[arg(long, default_value = "127.0.0.1:4170")]
    pub bind: SocketAddr,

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
pub enum ProjectCommand {
    /// List registered projects and repositories.
    List,
    /// Register a new 1..N-repository project with automatic git branch & AGENTS.md detection.
    Add(ProjectAddArgs),
    /// Show detailed configuration for one project (by slug or ID).
    Show {
        /// Project slug or ID.
        project: String,
    },
}

#[derive(Debug, Clone, Args)]
pub struct ProjectAddArgs {
    /// One or more local Git repository directories (e.g. `.` or `./api ./web`).
    #[arg(required = true)]
    pub paths: Vec<PathBuf>,

    /// Human-readable project name (defaults to first repo directory name).
    #[arg(long)]
    pub name: Option<String>,

    /// URL-safe project slug (derived from name/path if omitted).
    #[arg(long)]
    pub slug: Option<String>,

    /// Optional Git memory repository root directory.
    #[arg(long)]
    pub memory_root: Option<PathBuf>,

    /// Relative in-repo memory path(s) to index from each repo's default branch (auto-detects AGENTS.md if omitted).
    #[arg(long = "in-repo-memory")]
    pub in_repo_memory: Vec<String>,

    /// Architecture role label applied to added repositories.
    #[arg(long, default_value = "service")]
    pub arch_role: String,

    /// Allow project-local `.pi` extensions/prompts without `--no-approve`.
    #[arg(long, default_value_t = false)]
    pub trust_pi: bool,

    /// Treat LLM-inferred architecture findings as blocking.
    #[arg(long, default_value_t = false)]
    pub strict_arch: bool,
}

#[derive(Debug, Clone, Subcommand)]
pub enum RunCommand {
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

    /// Workflow v2 playbook ID (`feature-sdlc-v2`, `refactor-stacked-v2`, `bugfix-fast-v2`, `research-spike-v2`, `doc-sync-v2`), `default-sdlc-v1`, or path to a custom `.yaml` file.
    #[arg(long, default_value = "feature-sdlc-v2")]
    pub workflow: String,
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
}

#[derive(Debug, Clone, Subcommand)]
pub enum PluginCommand {
    /// List registered built-in and external plugins.
    List,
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
    /// Export local feedback items as Markdown (stdout or `--output <file>`).
    Export {
        /// Write Markdown output to a file instead of stdout.
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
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

/// Build a `CreateProjectRequest` from local repository paths, auto-detecting git default branch & `AGENTS.md`.
pub fn build_project_add_request(args: &ProjectAddArgs) -> CliResult<CreateProjectRequest> {
    if args.paths.is_empty() {
        return Err(CliError::Message(
            "provide at least one repository path".into(),
        ));
    }
    let mut repos = Vec::with_capacity(args.paths.len());
    let mut first_dir_name = String::from("project");

    for (idx, raw_path) in args.paths.iter().enumerate() {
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
        let dir_name = canonical
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("repo-{}", idx + 1));
        if idx == 0 {
            first_dir_name = dir_name.clone();
        }
        let repo_slug = slugify(&dir_name);
        let default_branch = detect_git_default_branch(&canonical).unwrap_or_else(|| "main".into());
        let in_repo_memory_paths = if !args.in_repo_memory.is_empty() {
            args.in_repo_memory.clone()
        } else if canonical.join("AGENTS.md").is_file() {
            vec!["AGENTS.md".into()]
        } else {
            vec![]
        };

        repos.push(CreateRepositoryInput {
            slug: repo_slug,
            local_path: canonical.to_string_lossy().into_owned(),
            default_branch,
            arch_role: args.arch_role.clone(),
            in_repo_memory_paths,
        });
    }

    let name = args.name.clone().unwrap_or_else(|| first_dir_name.clone());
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
        slug,
        name,
        memory_root,
        trust_project_pi: args.trust_pi,
        strict_arch_blocking: args.strict_arch,
        repositories: repos,
    })
}

fn detect_git_default_branch(repo_dir: &Path) -> Option<String> {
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

/// Build the JSON payload for `factory gate resolve` from CLI flags.
pub fn build_gate_resolve_payload(args: &GateResolveArgs) -> CliResult<serde_json::Value> {
    let mut payload = if let Some(ref json_path) = args.response_json {
        let raw = std::fs::read_to_string(json_path).map_err(|e| {
            CliError::Message(format!("failed to read `{}`: {e}", json_path.display()))
        })?;
        serde_json::from_str::<serde_json::Value>(&raw).map_err(|e| {
            CliError::Message(format!("invalid JSON in `{}`: {e}", json_path.display()))
        })?
    } else if let Some(ref transition) = args.transition {
        let trimmed = transition.trim();
        if trimmed.is_empty() {
            return Err(CliError::Message("--transition must not be empty".into()));
        }
        serde_json::json!({ "transition": trimmed })
    } else if args.approve {
        serde_json::json!({ "approved": true })
    } else if args.revise {
        serde_json::json!({ "approved": false })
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
        let yaml = std::fs::read_to_string(plan_path).map_err(|e| {
            CliError::Message(format!(
                "failed to read plan YAML `{}`: {e}",
                plan_path.display()
            ))
        })?;
        let Some(obj) = payload.as_object_mut() else {
            return Err(CliError::Message(
                "--plan-yaml requires a JSON object gate response".into(),
            ));
        };
        obj.insert("plan_yaml".into(), serde_json::Value::String(yaml));
    }
    Ok(payload)
}

/// Resolve a `--workflow` argument to `Option<String>` (`None` for legacy `default-sdlc-v1`,
/// built-in YAML for built-in v2 IDs, or file contents for custom YAML paths).
pub fn resolve_workflow_yaml_arg(raw: &str) -> CliResult<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "default-sdlc-v1" {
        return Ok(None);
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
        "unknown workflow `{trimmed}`: expected one of feature-sdlc-v2, refactor-stacked-v2, bugfix-fast-v2, research-spike-v2, doc-sync-v2, default-sdlc-v1, or an existing .yaml file path"
    )))
}

fn probe_tool(binary: &str, args: &[&str], required: bool) -> DoctorCheck {
    match Command::new(binary).args(args).output() {
        Ok(out) if out.status.success() => {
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
        Ok(out) => DoctorCheck {
            name: binary.to_string(),
            ok: false,
            required,
            detail: format!("exited with {}", out.status),
        },
        Err(err) => DoctorCheck {
            name: binary.to_string(),
            ok: false,
            required,
            detail: format!("not found ({err})"),
        },
    }
}

pub async fn collect_doctor_report(url: &str) -> DoctorReport {
    let mut checks = vec![
        probe_tool("git", &["--version"], true),
        probe_tool("rex", &["--version"], true),
        probe_tool("pi", &["--version"], true),
        probe_tool("gh", &["--version"], false),
    ];

    let data_root = lifecycle::default_data_root();
    checks.push(DoctorCheck {
        name: "data_dir".into(),
        ok: true,
        required: false,
        detail: format!(
            "{} ({})",
            data_root.display(),
            if data_root.exists() {
                "exists"
            } else {
                "will be created on start"
            }
        ),
    });

    match FactoryClient::new(url) {
        Ok(client) => match client.health().await {
            Ok(h) => checks.push(DoctorCheck {
                name: "daemon".into(),
                ok: h.ok,
                required: false,
                detail: format!(
                    "reachable at {} (v{}, mode={})",
                    client.base_url_str(),
                    h.version,
                    if h.demo_mode { "demo" } else { "live" }
                ),
            }),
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

/// Main CLI dispatcher returning exit code (`0` on success, non-zero on failure).
pub async fn dispatch(cli: FactoryCli) -> Result<i32, Box<dyn std::error::Error>> {
    let json = cli.json;
    let url = cli.url.clone();

    match cli.command {
        TopCommand::Daemon { command } => {
            run_daemon_cli(command, vec!["daemon".into()]).await?;
            Ok(0)
        }
        TopCommand::Tui(args) => {
            run_tui(TuiRunOptions {
                url,
                demo: args.demo,
                theme: args.theme.into(),
                poll_ms: args.poll_ms,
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
            let pid_file = lifecycle::default_pid_file();
            let log_file = lifecycle::default_log_file();
            let active_url = match lifecycle::check_status(&pid_file).await {
                Ok(DaemonStatus::Running {
                    info,
                    healthy: true,
                }) => {
                    format!("http://{}", info.bind)
                }
                _ => {
                    let info = lifecycle::start_background(StartBackgroundOptions {
                        bind: args.bind,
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
                })
                .await?;
            } else {
                if json {
                    print_json(&serde_json::json!({ "ok": true, "url": active_url }))?;
                } else {
                    println!("aifragments-factory ready at {active_url}");
                }
                if !args.no_open {
                    open_browser_url(&active_url);
                }
            }
            Ok(0)
        }
        TopCommand::Doctor(args) => {
            let report = collect_doctor_report(&url).await;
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
                    let workflow_yaml = resolve_workflow_yaml_arg(&args.workflow)?;
                    let resp = client
                        .start_requirement(&StartRequirementRequest {
                            project_id: proj.id.clone(),
                            title: args.title,
                            description,
                            target_repo_ids,
                            workflow_yaml,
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
                        if let Some(ref col_filter) = args.column {
                            let col_json = serde_json::to_string(&col)
                                .unwrap_or_default()
                                .trim_matches('"')
                                .to_string();
                            if col_json != col_filter.to_ascii_lowercase() {
                                continue;
                            }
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
                    let payload = build_gate_resolve_payload(&args)?;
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
                    let persona: ResolvedPersona = if file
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
                    let snap = client.state().await?;
                    let exists = snap.personas.iter().any(|p| p.id == persona.id);
                    let resp = if exists {
                        client.update_persona(&persona.id, &persona).await?
                    } else {
                        client.create_persona(&persona).await?
                    };
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "{} persona `{}` ({})",
                            if exists { "Updated" } else { "Created" },
                            resp.persona.id,
                            resp.persona.name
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
                            "{:<22} family={:<18} strategy={:?}  stages={}",
                            wf.id,
                            wf.workflow_family,
                            wf.delivery.branch_strategy,
                            wf.stages.len()
                        );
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
                    if let Some(desc) = wf.description {
                        println!("{desc}");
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
                    if json {
                        print_json(&resp)?;
                    } else {
                        println!(
                            "Awareness event `{}` -> {:?}",
                            resp.event.id, resp.event.status
                        );
                    }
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
            }
            Ok(0)
        }
        TopCommand::Plugin { command } => {
            let client = FactoryClient::new(&url)?;
            match command {
                PluginCommand::List => {
                    let snap = client.state().await?;
                    if json {
                        print_json(&snap.plugins)?;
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
                    }
                }
            }
            Ok(0)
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

    #[test]
    fn cli_parsers_helpers_and_offline_workflow_validation_work() {
        assert_eq!(slugify("My Cool Platform!"), "my-cool-platform");
        assert_eq!(slugify("___"), "project");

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
        assert!(
            resolve_workflow_yaml_arg(valid_yaml.to_str().unwrap())
                .unwrap()
                .is_some()
        );
        assert!(resolve_workflow_yaml_arg("nonexistent-wf").is_err());

        // Project add auto-detects AGENTS.md
        let repo_dir = tmp.join("demo-repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::write(repo_dir.join("AGENTS.md"), "# Rules").unwrap();
        let req = build_project_add_request(&ProjectAddArgs {
            paths: vec![repo_dir],
            name: None,
            slug: None,
            memory_root: None,
            in_repo_memory: vec![],
            arch_role: "backend".into(),
            trust_pi: false,
            strict_arch: true,
        })
        .unwrap();
        assert_eq!(req.slug, "demo-repo");
        assert_eq!(req.repositories[0].in_repo_memory_paths, vec!["AGENTS.md"]);
        assert!(req.strict_arch_blocking);

        // Gate resolve payload builder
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
        let payload = build_gate_resolve_payload(&gargs).unwrap();
        assert_eq!(payload["transition"], "approve");
        assert_eq!(payload["note"], "LGTM");

        // Completions command parses for fish/zsh/bash
        assert!(FactoryCli::try_parse_from(["factory", "completions", "fish"]).is_ok());

        let _ = std::fs::remove_dir_all(&tmp);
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
}
