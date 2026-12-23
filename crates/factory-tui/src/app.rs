use std::cell::Cell;
use std::collections::BTreeSet;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use factory_domain::*;

use crate::dag::{
    DagLine, build_ascii_dag_lines, focusable_attempt_for_run, resolve_run_semantic_column,
    run_needs_attention,
};
use crate::theme::{ThemeKind, ThemePalette};

pub const MIN_TERMINAL_COLS: u16 = 60;
pub const MIN_TERMINAL_ROWS: u16 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveTab {
    #[default]
    Runs,
    Gates,
    Hub,
}

impl ActiveTab {
    pub fn next(self) -> Self {
        match self {
            Self::Runs => Self::Gates,
            Self::Gates => Self::Hub,
            Self::Hub => Self::Runs,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Runs => Self::Hub,
            Self::Gates => Self::Runs,
            Self::Hub => Self::Gates,
        }
    }

    pub fn route_label(self) -> &'static str {
        match self {
            Self::Runs => "/tui/runs",
            Self::Gates => "/tui/gates",
            Self::Hub => "/tui/hub",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Success,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub tone: ToastTone,
    pub message: String,
    pub is_refresh_progress: bool,
}

/// Pure async command emitted by `App::handle_key` for execution by the event loop.
#[derive(Debug, Clone, PartialEq)]
pub enum AppCommand {
    Refresh,
    ResolveGate {
        gate_id: String,
        response: serde_json::Value,
    },
    FocusRex {
        attempt_id: String,
    },
    CreateFeedback(CreateFeedbackRequest),
    StartQueuedRequirement {
        requirement_id: String,
    },
    LoadConcurrencyReport {
        gate_id: String,
        run_id: String,
    },
    Quit,
}

/// Result delivered back to `App` when an async command finishes.
#[derive(Debug, Clone)]
pub enum CommandResult {
    StateLoaded {
        seq: u64,
        result: Result<Box<FactorySnapshot>, String>,
    },
    GateResolved {
        gate_id: String,
        result: Result<ResolveGateResponse, String>,
    },
    RexFocused {
        attempt_id: String,
        result: Result<FocusOutcome, String>,
    },
    FeedbackCreated(Result<FeedbackItem, String>),
    QueuedRequirementStarted {
        requirement_id: String,
        result: Result<StartRequirementResponse, String>,
    },
    ConcurrencyReportLoaded {
        gate_id: String,
        result: Result<PlanConcurrencyReport, String>,
    },
}

#[derive(Debug, Clone)]
pub struct QuestionDraft {
    pub question: AskQuestion,
    pub cursor: usize,
    pub selected: BTreeSet<usize>,
    pub custom: String,
}

impl QuestionDraft {
    /// Start with ZERO pre-selected answers so pressing Enter accidentally can NEVER submit
    /// an unreviewed decision (P0-1). Recommended options position the initial cursor only.
    pub fn from_question(q: &AskQuestion) -> Self {
        let initial_cursor = q.options.iter().position(|o| o.recommended).unwrap_or(0);
        Self {
            question: q.clone(),
            cursor: initial_cursor,
            selected: BTreeSet::new(),
            custom: String::new(),
        }
    }

    pub fn has_answer(&self) -> bool {
        !self.selected.is_empty() || !self.custom.trim().is_empty()
    }

    /// Toggle the highlighted option. For single-select questions, toggling an already-selected
    /// option deselects it so operators can submit a custom-only answer cleanly (P0-1).
    pub fn toggle_current(&mut self) {
        if self.question.options.is_empty() {
            return;
        }
        if self.question.multi_select {
            if !self.selected.remove(&self.cursor) {
                self.selected.insert(self.cursor);
            }
        } else if self.selected.contains(&self.cursor) {
            self.selected.clear();
        } else {
            self.selected.clear();
            self.selected.insert(self.cursor);
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        let selected_labels: Vec<String> = self
            .selected
            .iter()
            .filter_map(|&idx| self.question.options.get(idx).map(|o| o.label.clone()))
            .collect();
        let custom = if self.custom.trim().is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(self.custom.trim().to_string())
        };
        serde_json::json!({
            "selected": selected_labels,
            "custom": custom,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BriefFocus {
    Chunks,
    QuestionOptions(usize),
    QuestionCustom(usize),
    Notes,
}

#[derive(Debug, Clone)]
pub enum GateModalKind {
    StageApproval {
        stage_id: String,
        /// `None` until the operator explicitly chooses Approve (`a`) or Revise (`r`).
        approved: Option<bool>,
        note: String,
        editing_note: bool,
    },
    HumanStageDecision {
        stage_id: String,
        stage_label: String,
        prompt: Option<String>,
        transitions: Vec<String>,
        cursor: usize,
        /// `None` until the operator explicitly selects a transition (`Space`/`a` or navigating + selecting).
        selected_idx: Option<usize>,
        /// Optional pinned BMAD `plan-concurrency-report.json` loaded for `plan_signoff` (RFC-006 §5.2).
        concurrency_report: Option<PlanConcurrencyReport>,
        /// Visible error if structured concurrency report failed to load (never silently ignored — P1 #9).
        concurrency_error: Option<String>,
        /// Manual scroll position (`None` = auto-follow transition cursor; `Some(y)` = explicit report scroll — P1 #7).
        report_scroll: Option<u16>,
        /// Explicit operator acknowledgment toggle (`b`) for `Blocker` findings under `block_on_overlap`.
        acknowledge_blockers: bool,
        note: String,
        editing_note: bool,
    },
    Ask {
        questions: Vec<QuestionDraft>,
        active_q: usize,
        editing_custom: bool,
    },
    Brief {
        title: String,
        goal: String,
        chunk_lines: Vec<String>,
        chunk_scroll: u16,
        /// Explicit human acknowledgement flag for questionless Briefs (P0).
        acknowledged: bool,
        /// All structured questions from `BriefChunk.questions` + `summary_questions` (P0-2).
        questions: Vec<QuestionDraft>,
        focus: BriefFocus,
        notes: String,
    },
    Grill {
        topic: String,
        round: u32,
        prior_count: usize,
        draft: QuestionDraft,
        editing_custom: bool,
    },
    HarnessSelection {
        stage_id: String,
        stage_label: String,
        persona_id: String,
        blocked_harness_id: String,
        reason: HarnessSelectionReason,
        compatible_harness_ids: Vec<String>,
        node_id: NodeId,
        cursor: usize,
        selected_idx: Option<usize>,
        allow_apply_to_run: bool,
        apply_to_run: bool,
    },
}

#[derive(Debug, Clone)]
pub struct GateModalState {
    pub gate_id: String,
    pub run_id: String,
    pub kind: GateModalKind,
    pub error: Option<String>,
}

impl GateModalState {
    pub fn from_gate(gate: &GateRecord) -> Self {
        let kind = match &gate.request {
            GatePayload::StageApproval { stage_id, .. } => GateModalKind::StageApproval {
                stage_id: stage_id.clone(),
                approved: None,
                note: String::new(),
                editing_note: false,
            },
            GatePayload::HumanStageDecision {
                stage_id,
                stage_label,
                prompt,
                transitions,
                ..
            } => GateModalKind::HumanStageDecision {
                stage_id: stage_id.clone(),
                stage_label: stage_label.clone().unwrap_or_else(|| stage_id.clone()),
                prompt: prompt.clone(),
                transitions: transitions.clone(),
                cursor: 0,
                selected_idx: None,
                concurrency_report: None,
                concurrency_error: None,
                report_scroll: None,
                acknowledge_blockers: false,
                note: String::new(),
                editing_note: false,
            },
            GatePayload::Ask { questions } => GateModalKind::Ask {
                questions: questions.iter().map(QuestionDraft::from_question).collect(),
                active_q: 0,
                editing_custom: false,
            },
            GatePayload::Brief {
                title,
                goal,
                chunks,
                summary_questions,
                ..
            } => {
                let mut chunk_lines = Vec::new();
                let mut questions = Vec::new();
                for (idx, chunk) in chunks.iter().enumerate() {
                    chunk_lines.push(format!(
                        "{}. {} — {}",
                        idx + 1,
                        chunk.title,
                        chunk.main_point
                    ));
                    if let Some(ref purpose) = chunk.purpose
                        && !purpose.trim().is_empty()
                    {
                        chunk_lines.push(format!("   Purpose: {}", purpose.trim()));
                    }
                    for kp in &chunk.key_points {
                        chunk_lines.push(format!("   • {kp}"));
                    }
                    if let Some(ref details) = chunk.details
                        && !details.trim().is_empty()
                    {
                        chunk_lines.push(format!("   Details: {}", details.trim()));
                    }
                    for rem in &chunk.remember {
                        chunk_lines.push(format!("   Remember: {rem}"));
                    }
                    for q in &chunk.questions {
                        let q_no = questions.len() + 1;
                        chunk_lines.push(format!("   Q{q_no}: {}", q.question));
                        if let Some(ref ctx) = q.context
                            && !ctx.trim().is_empty()
                        {
                            chunk_lines.push(format!("       Context: {}", ctx.trim()));
                        }
                        questions.push(QuestionDraft::from_question(q));
                    }
                }
                for q in summary_questions {
                    let q_no = questions.len() + 1;
                    chunk_lines.push(format!("Q{q_no} (Summary): {}", q.question));
                    if let Some(ref ctx) = q.context
                        && !ctx.trim().is_empty()
                    {
                        chunk_lines.push(format!("   Context: {}", ctx.trim()));
                    }
                    questions.push(QuestionDraft::from_question(q));
                }
                let initial_focus = match questions.first() {
                    None => BriefFocus::Chunks,
                    Some(first) if first.question.options.is_empty() => {
                        BriefFocus::QuestionCustom(0)
                    }
                    Some(_) => BriefFocus::QuestionOptions(0),
                };
                GateModalKind::Brief {
                    title: title.clone(),
                    goal: goal.clone(),
                    chunk_lines,
                    chunk_scroll: 0,
                    acknowledged: false,
                    questions,
                    focus: initial_focus,
                    notes: String::new(),
                }
            }
            GatePayload::Grill {
                topic,
                round,
                question,
                prior_decisions,
            } => GateModalKind::Grill {
                topic: topic.clone(),
                round: *round,
                prior_count: prior_decisions.len(),
                draft: QuestionDraft::from_question(question),
                editing_custom: false,
            },
            GatePayload::HarnessSelection {
                stage_id,
                stage_label,
                persona_id,
                blocked_harness_id,
                reason,
                compatible_harness_ids,
                node_id,
                allow_apply_to_run,
            } => GateModalKind::HarnessSelection {
                stage_id: stage_id.clone(),
                stage_label: stage_label.clone().unwrap_or_else(|| stage_id.clone()),
                persona_id: persona_id.clone(),
                blocked_harness_id: blocked_harness_id.clone(),
                reason: *reason,
                compatible_harness_ids: compatible_harness_ids.clone(),
                node_id: node_id.clone(),
                cursor: 0,
                selected_idx: None,
                allow_apply_to_run: *allow_apply_to_run,
                apply_to_run: false,
            },
        };
        Self {
            gate_id: gate.id.clone(),
            run_id: gate.run_id.clone(),
            kind,
            error: None,
        }
    }

    pub fn build_response(&self) -> Result<serde_json::Value, String> {
        match &self.kind {
            GateModalKind::StageApproval { approved, note, .. } => {
                let Some(decision) = approved else {
                    return Err(
                        "Explicitly choose Approve ('a') or Revise ('r') before submitting.".into(),
                    );
                };
                let trimmed = note.trim();
                if trimmed.is_empty() {
                    Ok(serde_json::json!({ "approved": decision }))
                } else {
                    Ok(serde_json::json!({ "approved": decision, "note": trimmed }))
                }
            }
            GateModalKind::HarnessSelection {
                compatible_harness_ids,
                selected_idx,
                apply_to_run,
                ..
            } => {
                let Some(idx) = selected_idx else {
                    return Err(
                        "Explicitly select a compatible harness with Space before submitting."
                            .into(),
                    );
                };
                let chosen = compatible_harness_ids
                    .get(*idx)
                    .ok_or_else(|| "no compatible harness available on this node".to_string())?;
                Ok(serde_json::json!({
                    "harness_id": chosen,
                    "apply_to_run": *apply_to_run,
                }))
            }
            GateModalKind::HumanStageDecision {
                transitions,
                selected_idx,
                acknowledge_blockers,
                note,
                ..
            } => {
                let Some(idx) = selected_idx else {
                    return Err(
                        "Explicitly select a transition with Space before submitting.".into(),
                    );
                };
                let chosen = transitions
                    .get(*idx)
                    .ok_or_else(|| "no transition declared".to_string())?;
                let mut obj = serde_json::Map::new();
                obj.insert("transition".into(), serde_json::json!(chosen));
                let trimmed = note.trim();
                if !trimmed.is_empty() {
                    obj.insert("note".into(), serde_json::json!(trimmed));
                }
                if *acknowledge_blockers {
                    obj.insert("acknowledge_blockers".into(), serde_json::json!(true));
                }
                Ok(serde_json::Value::Object(obj))
            }
            GateModalKind::Ask { questions, .. } => {
                let mut answers = serde_json::Map::new();
                for q in questions {
                    if !q.has_answer() {
                        return Err(format!(
                            "Question `{}` requires an explicit selection (Space) or custom answer.",
                            q.question.id
                        ));
                    }
                    answers.insert(q.question.id.clone(), q.to_json());
                }
                Ok(serde_json::json!({ "answers": answers }))
            }
            GateModalKind::Brief {
                acknowledged,
                questions,
                notes,
                ..
            } => {
                let mut answers = serde_json::Map::new();
                for q in questions {
                    if q.has_answer() {
                        answers.insert(q.question.id.clone(), q.to_json());
                    }
                }
                let trimmed = notes.trim();
                // P0: Require explicit human action — NEVER submit an untouched Brief (with OR without questions).
                if answers.is_empty() && trimmed.is_empty() && !*acknowledged {
                    return Err(if questions.is_empty() {
                        "Explicitly acknowledge the Brief (Space on Chunks) or enter notes before submitting."
                            .into()
                    } else {
                        "Answer at least one Brief question (Space), acknowledge (Space on Chunks), or enter notes."
                            .into()
                    });
                }
                Ok(serde_json::json!({
                    "answers": answers,
                    "notes": if trimmed.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(trimmed.to_string()) }
                }))
            }
            GateModalKind::Grill { draft, .. } => {
                if !draft.has_answer() {
                    return Err(
                        "Select an option (Space) or type a custom response before submitting."
                            .into(),
                    );
                }
                Ok(serde_json::json!({ "answer": draft.to_json() }))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackField {
    Kind,
    Title,
    Notes,
}

#[derive(Debug, Clone)]
pub struct FeedbackModalState {
    pub kind_idx: usize,
    pub title: String,
    pub notes: String,
    pub active_field: FeedbackField,
    pub route: String,
    pub project_id: Option<String>,
    pub run_id: Option<String>,
    pub stage_id: Option<String>,
    pub error: Option<String>,
}

pub const FEEDBACK_KINDS: [FeedbackKind; 4] = [
    FeedbackKind::Idea,
    FeedbackKind::Bug,
    FeedbackKind::Feature,
    FeedbackKind::Polish,
];

impl FeedbackModalState {
    pub fn selected_kind(&self) -> FeedbackKind {
        FEEDBACK_KINDS[self.kind_idx % FEEDBACK_KINDS.len()]
    }

    pub fn build_request(&self) -> Result<CreateFeedbackRequest, String> {
        let title = self.title.trim();
        if title.is_empty() {
            return Err("Title is required.".into());
        }
        Ok(CreateFeedbackRequest {
            kind: self.selected_kind(),
            title: title.to_string(),
            notes: self.notes.trim().to_string(),
            route: self.route.clone(),
            project_id: self.project_id.clone(),
            run_id: self.run_id.clone(),
            stage_id: self.stage_id.clone(),
            screenshot_path: None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct BacklogItemOption {
    pub requirement_id: String,
    pub project_label: String,
    pub title: String,
    pub priority: RequirementPriority,
    pub external_key: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ActiveModal {
    Gate(GateModalState),
    Feedback(FeedbackModalState),
    /// Explicit queued-backlog selector & confirmation modal (opened by `S`).
    BacklogStart {
        items: Vec<BacklogItemOption>,
        cursor: usize,
    },
    /// Dedicated wrapped modal displaying the full copyable Rex CLI fallback command (RFC-001).
    RexFallback {
        attempt_id: String,
        reason: String,
        cli_command: String,
        scroll: u16,
    },
    Help,
}

/// Complete deterministic state of the native Ratatui TUI cockpit.
pub struct App {
    pub snapshot: FactorySnapshot,
    pub active_tab: ActiveTab,
    pub theme: ThemeKind,
    pub no_color: bool,
    pub endpoint_label: String,
    pub sse_connected: bool,
    /// True strictly when running the local standalone in-memory `DemoTuiClient` (no daemon).
    pub standalone_demo: bool,
    pub show_superseded_plans: bool,
    pub selected_run_id: Option<String>,
    pub selected_gate_id: Option<String>,
    pub dag_scroll: u16,
    pub hub_scroll: u16,
    /// Exact wrapped max scroll bounds updated by `ui::render` from Ratatui's `Paragraph::line_count`.
    pub dag_max_scroll: Cell<u16>,
    pub hub_max_scroll: Cell<u16>,
    pub brief_chunk_max_scroll: Cell<u16>,
    pub rex_fallback_max_scroll: Cell<u16>,
    pub modal: Option<ActiveModal>,
    pub toast: Option<Toast>,
    pub submitting: bool,
    pub should_quit: bool,
    /// Tracks whether the last observed terminal size is below minimum readable dimensions (P1-7).
    pub terminal_too_small: bool,
    /// Monotonic refresh request sequence guarding out-of-order `StateLoaded` responses (P1-1).
    refresh_seq: u64,
    last_applied_refresh_seq: u64,
}

impl App {
    pub fn new(
        snapshot: FactorySnapshot,
        theme: ThemeKind,
        standalone_demo: bool,
        endpoint_label: String,
    ) -> Self {
        let mut app = Self {
            snapshot,
            active_tab: ActiveTab::Runs,
            theme,
            no_color: false,
            endpoint_label,
            sse_connected: false,
            standalone_demo,
            show_superseded_plans: true,
            selected_run_id: None,
            selected_gate_id: None,
            dag_scroll: 0,
            hub_scroll: 0,
            dag_max_scroll: Cell::new(u16::MAX),
            hub_max_scroll: Cell::new(u16::MAX),
            brief_chunk_max_scroll: Cell::new(u16::MAX),
            rex_fallback_max_scroll: Cell::new(u16::MAX),
            modal: None,
            toast: None,
            submitting: false,
            should_quit: false,
            terminal_too_small: false,
            refresh_seq: 0,
            last_applied_refresh_seq: 0,
        };
        app.reconcile_selection();
        app
    }

    pub fn next_refresh_seq(&mut self) -> u64 {
        self.refresh_seq = self.refresh_seq.saturating_add(1);
        self.refresh_seq
    }

    pub fn update_terminal_size(&mut self, cols: u16, rows: u16) {
        self.terminal_too_small = cols < MIN_TERMINAL_COLS || rows < MIN_TERMINAL_ROWS;
    }

    /// True if either standalone `--demo` OR connected to a daemon started with `--demo`.
    pub fn is_demo_data(&self) -> bool {
        self.standalone_demo || self.snapshot.demo_mode
    }

    pub fn palette(&self) -> ThemePalette {
        if self.no_color {
            ThemePalette::monochrome()
        } else {
            self.theme.palette()
        }
    }

    /// Deterministically sorted runs: attention-needing runs first, then newest updated_at_ms.
    pub fn ordered_runs(&self) -> Vec<&Run> {
        let mut runs: Vec<&Run> = self.snapshot.runs.iter().collect();
        runs.sort_by(|a, b| {
            let attn_a = run_needs_attention(&self.snapshot, a);
            let attn_b = run_needs_attention(&self.snapshot, b);
            attn_b
                .cmp(&attn_a)
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                .then_with(|| a.id.cmp(&b.id))
        });
        runs
    }

    pub fn pending_gates(&self) -> Vec<&GateRecord> {
        let mut gates: Vec<&GateRecord> = self
            .snapshot
            .gates
            .iter()
            .filter(|g| g.status == GateStatus::Pending)
            .collect();
        gates.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        gates
    }

    pub fn selected_run(&self) -> Option<&Run> {
        let runs = self.ordered_runs();
        if let Some(ref id) = self.selected_run_id
            && let Some(found) = runs.iter().copied().find(|r| r.id == *id)
        {
            return Some(found);
        }
        runs.first().copied()
    }

    pub fn selected_run_index(&self) -> Option<usize> {
        let runs = self.ordered_runs();
        if runs.is_empty() {
            return None;
        }
        self.selected_run_id
            .as_deref()
            .and_then(|id| runs.iter().position(|r| r.id == id))
            .or(Some(0))
    }

    pub fn selected_gate(&self) -> Option<&GateRecord> {
        let gates = self.pending_gates();
        if let Some(ref id) = self.selected_gate_id
            && let Some(found) = gates.iter().copied().find(|g| g.id == *id)
        {
            return Some(found);
        }
        gates.first().copied()
    }

    pub fn selected_gate_index(&self) -> Option<usize> {
        let gates = self.pending_gates();
        if gates.is_empty() {
            return None;
        }
        self.selected_gate_id
            .as_deref()
            .and_then(|id| gates.iter().position(|g| g.id == id))
            .or(Some(0))
    }

    pub fn selected_run_dag_lines(&self) -> Vec<DagLine> {
        match self.selected_run() {
            Some(run) => build_ascii_dag_lines(&self.snapshot, &run.id, self.show_superseded_plans),
            None => vec![],
        }
    }

    pub fn hub_total_lines(&self) -> usize {
        // Approximate line count of hub view for scroll clamping
        6 + self.snapshot.personas.len()
            + self.snapshot.memory_docs.len()
            + self.snapshot.nodes.len()
            + self.snapshot.plugins.len()
            + 4
    }

    /// Count runs per canonical 7-column semantic board column in canonical display order.
    pub fn column_counts(&self) -> [(SemanticBoardColumn, usize); 7] {
        let mut counts = [
            (SemanticBoardColumn::Intake, 0usize),
            (SemanticBoardColumn::Discover, 0usize),
            (SemanticBoardColumn::Plan, 0usize),
            (SemanticBoardColumn::Implement, 0usize),
            (SemanticBoardColumn::Verify, 0usize),
            (SemanticBoardColumn::PrAndMerge, 0usize),
            (SemanticBoardColumn::Done, 0usize),
        ];
        for run in &self.snapshot.runs {
            let (col, _, _) = resolve_run_semantic_column(&self.snapshot, run);
            if let Some((_, count)) = counts.iter_mut().find(|(c, _)| *c == col) {
                *count += 1;
            }
        }
        counts
    }

    pub fn attention_count(&self) -> usize {
        self.snapshot
            .runs
            .iter()
            .filter(|r| run_needs_attention(&self.snapshot, r))
            .count()
    }

    pub fn unacked_awareness_count(&self) -> usize {
        self.snapshot
            .memory_awareness_events
            .iter()
            .filter(|e| {
                e.status == MemoryAwarenessStatus::Indexed && e.acknowledged_at_ms.is_none()
            })
            .count()
    }

    pub fn update_snapshot(&mut self, snapshot: FactorySnapshot) {
        self.snapshot = snapshot;
        self.reconcile_selection();
        self.dag_scroll = self.dag_scroll.min(self.dag_max_scroll.get());
        self.hub_scroll = self.hub_scroll.min(self.hub_max_scroll.get());
    }

    fn reconcile_selection(&mut self) {
        let runs = self.ordered_runs();
        let run_exists = self
            .selected_run_id
            .as_deref()
            .is_some_and(|id| runs.iter().any(|r| r.id == id));
        if !run_exists {
            self.selected_run_id = runs.first().map(|r| r.id.clone());
            self.dag_scroll = 0;
        }

        let gates = self.pending_gates();
        let gate_exists = self
            .selected_gate_id
            .as_deref()
            .is_some_and(|id| gates.iter().any(|g| g.id == id));
        if !gate_exists {
            self.selected_gate_id = gates.first().map(|g| g.id.clone());
        }
    }

    pub fn set_toast(&mut self, tone: ToastTone, message: impl Into<String>) {
        self.toast = Some(Toast {
            tone,
            message: message.into(),
            is_refresh_progress: false,
        });
    }

    fn set_refresh_toast(&mut self) {
        self.toast = Some(Toast {
            tone: ToastTone::Info,
            message: "Refreshing state…".into(),
            is_refresh_progress: true,
        });
    }

    pub fn apply_command_result(&mut self, result: CommandResult) -> Option<AppCommand> {
        match result {
            CommandResult::StateLoaded { seq, result } => {
                // P1-1: Drop obsolete/out-of-order refresh responses so stale snapshots never overwrite newer state.
                if seq < self.last_applied_refresh_seq {
                    return None;
                }
                self.last_applied_refresh_seq = seq;
                match result {
                    Ok(snap) => {
                        self.update_snapshot(*snap);
                        // P2-6: Clear transient "Refreshing state…" toast on completion without disturbing other toasts.
                        if self.toast.as_ref().is_some_and(|t| t.is_refresh_progress) {
                            self.toast = None;
                        }
                    }
                    Err(err) => {
                        self.set_toast(ToastTone::Error, format!("Refresh failed: {err}"));
                    }
                }
                None
            }
            CommandResult::GateResolved { gate_id, result } => {
                self.submitting = false;
                match result {
                    Ok(_) => {
                        self.modal = None;
                        self.set_toast(ToastTone::Success, format!("Resolved gate `{gate_id}`"));
                        Some(AppCommand::Refresh)
                    }
                    Err(err) => {
                        if let Some(ActiveModal::Gate(ref mut m)) = self.modal {
                            m.error = Some(err.clone());
                        }
                        self.set_toast(ToastTone::Error, format!("Gate resolve failed: {err}"));
                        None
                    }
                }
            }
            CommandResult::RexFocused { attempt_id, result } => {
                self.submitting = false;
                match result {
                    Ok(FocusOutcome::Focused { client_id }) => {
                        self.set_toast(
                            ToastTone::Success,
                            format!("Switched Rex client `{client_id}` → attempt `{attempt_id}`"),
                        );
                    }
                    Ok(FocusOutcome::ManualHint {
                        reason,
                        cli_command,
                    }) => {
                        self.modal = Some(ActiveModal::RexFallback {
                            attempt_id,
                            reason: reason.clone(),
                            cli_command: cli_command.clone(),
                            scroll: 0,
                        });
                        self.set_toast(ToastTone::Info, format!("Rex command: {cli_command}"));
                    }
                    Ok(FocusOutcome::AttachCommand { cli_command }) => {
                        self.modal = Some(ActiveModal::RexFallback {
                            attempt_id,
                            reason: "Attach directly to the live Rex pane using this command:"
                                .into(),
                            cli_command: cli_command.clone(),
                            scroll: 0,
                        });
                        self.set_toast(ToastTone::Info, format!("Rex command: {cli_command}"));
                    }
                    Err(err) => {
                        self.set_toast(ToastTone::Error, format!("Rex focus failed: {err}"));
                    }
                }
                None
            }
            CommandResult::FeedbackCreated(result) => {
                self.submitting = false;
                match result {
                    Ok(item) => {
                        self.modal = None;
                        self.set_toast(
                            ToastTone::Success,
                            format!("Saved local feedback `{}` ({:?})", item.title, item.kind),
                        );
                        Some(AppCommand::Refresh)
                    }
                    Err(err) => {
                        if let Some(ActiveModal::Feedback(ref mut m)) = self.modal {
                            m.error = Some(err.clone());
                        }
                        self.set_toast(ToastTone::Error, format!("Feedback save failed: {err}"));
                        None
                    }
                }
            }
            CommandResult::ConcurrencyReportLoaded { gate_id, result } => {
                if let Some(ActiveModal::Gate(ref mut gm)) = self.modal
                    && gm.gate_id == gate_id
                    && let GateModalKind::HumanStageDecision {
                        ref mut concurrency_report,
                        ref mut concurrency_error,
                        ..
                    } = gm.kind
                {
                    match result {
                        Ok(report) => {
                            *concurrency_report = Some(report);
                            *concurrency_error = None;
                        }
                        Err(err) => {
                            *concurrency_report = None;
                            *concurrency_error = Some(err);
                        }
                    }
                }
                None
            }
            CommandResult::QueuedRequirementStarted {
                requirement_id,
                result,
            } => {
                self.submitting = false;
                match result {
                    Ok(resp) => {
                        self.modal = None;
                        self.set_toast(
                            ToastTone::Success,
                            format!(
                                "Started queued requirement `{requirement_id}` -> run `{}`",
                                resp.run_id
                            ),
                        );
                        Some(AppCommand::Refresh)
                    }
                    Err(err) => {
                        self.set_toast(
                            ToastTone::Error,
                            format!("Failed to start `{requirement_id}`: {err}"),
                        );
                        None
                    }
                }
            }
        }
    }

    /// Pure key event handler returning an optional async `AppCommand`.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<AppCommand> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return Some(AppCommand::Quit);
        }

        // P1-7: When terminal is too small to render confirmation UI, allow only quit / Esc.
        if self.terminal_too_small {
            if key.code == KeyCode::Char('q') && self.modal.is_none() {
                self.should_quit = true;
                return Some(AppCommand::Quit);
            }
            if key.code == KeyCode::Esc && !self.submitting {
                self.modal = None;
            }
            return None;
        }

        if self.modal.is_some() {
            return self.handle_modal_key(key);
        }

        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                Some(AppCommand::Quit)
            }
            KeyCode::Char('t') => {
                self.theme = self.theme.toggle();
                self.set_toast(
                    ToastTone::Info,
                    format!("Switched theme to {}", self.theme.label()),
                );
                None
            }
            KeyCode::Char('?') => {
                self.modal = Some(ActiveModal::Help);
                None
            }
            KeyCode::Char('1') => {
                self.active_tab = ActiveTab::Runs;
                None
            }
            KeyCode::Char('2') => {
                self.active_tab = ActiveTab::Gates;
                None
            }
            KeyCode::Char('3') => {
                self.active_tab = ActiveTab::Hub;
                None
            }
            KeyCode::Tab => {
                self.active_tab = self.active_tab.next();
                None
            }
            KeyCode::BackTab => {
                self.active_tab = self.active_tab.prev();
                None
            }
            KeyCode::Char('r') => {
                self.set_refresh_toast();
                Some(AppCommand::Refresh)
            }
            KeyCode::Char('s') => {
                self.show_superseded_plans = !self.show_superseded_plans;
                self.dag_scroll = 0;
                self.set_toast(
                    ToastTone::Info,
                    if self.show_superseded_plans {
                        "Showing superseded Plans in ASCII DAG"
                    } else {
                        "Hiding superseded Plans in ASCII DAG"
                    },
                );
                None
            }
            KeyCode::Char('f') => {
                self.open_feedback_modal();
                None
            }
            KeyCode::Char('g') => self.open_gate_modal_for_context(),
            KeyCode::Enter if self.active_tab == ActiveTab::Gates => {
                self.open_gate_modal_for_context()
            }
            KeyCode::Char('x') => self.trigger_rex_focus(),
            KeyCode::Char('S') => {
                let started_req_ids: std::collections::BTreeSet<&str> = self
                    .snapshot
                    .runs
                    .iter()
                    .map(|r| r.requirement_id.as_str())
                    .collect();
                let items: Vec<BacklogItemOption> = self
                    .snapshot
                    .requirements
                    .iter()
                    .filter(|r| {
                        r.status == RequirementStatus::Queued
                            && !started_req_ids.contains(r.id.as_str())
                    })
                    .map(|r| {
                        let project_label = self
                            .snapshot
                            .projects
                            .iter()
                            .find(|p| p.id == r.project_id)
                            .map(|p| p.name.clone())
                            .unwrap_or_else(|| r.project_id.clone());
                        BacklogItemOption {
                            requirement_id: r.id.clone(),
                            project_label,
                            title: r.title.clone(),
                            priority: r.priority,
                            external_key: r
                                .external_ref
                                .as_ref()
                                .and_then(|e| e.external_key.clone()),
                        }
                    })
                    .collect();
                if items.is_empty() {
                    self.set_toast(ToastTone::Info, "No queued backlog requirements to start");
                } else {
                    self.modal = Some(ActiveModal::BacklogStart { items, cursor: 0 });
                }
                None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_selection(1);
                None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_selection(-1);
                None
            }
            KeyCode::Char('J') | KeyCode::PageDown => {
                match self.active_tab {
                    ActiveTab::Runs => {
                        let max_scroll = self.dag_max_scroll.get();
                        self.dag_scroll = self.dag_scroll.saturating_add(4).min(max_scroll);
                    }
                    ActiveTab::Hub => {
                        let max_scroll = self.hub_max_scroll.get();
                        self.hub_scroll = self.hub_scroll.saturating_add(4).min(max_scroll);
                    }
                    ActiveTab::Gates => self.move_selection(1),
                }
                None
            }
            KeyCode::Char('K') | KeyCode::PageUp => {
                match self.active_tab {
                    ActiveTab::Runs => self.dag_scroll = self.dag_scroll.saturating_sub(4),
                    ActiveTab::Hub => self.hub_scroll = self.hub_scroll.saturating_sub(4),
                    ActiveTab::Gates => self.move_selection(-1),
                }
                None
            }
            _ => None,
        }
    }

    fn move_selection(&mut self, delta: isize) {
        match self.active_tab {
            ActiveTab::Runs => {
                let ids: Vec<String> = self
                    .ordered_runs()
                    .into_iter()
                    .map(|r| r.id.clone())
                    .collect();
                if ids.is_empty() {
                    return;
                }
                let cur = self
                    .selected_run_id
                    .as_deref()
                    .and_then(|id| ids.iter().position(|x| x == id))
                    .unwrap_or(0);
                let next = (cur as isize + delta).clamp(0, (ids.len() - 1) as isize) as usize;
                if self.selected_run_id.as_deref() != Some(ids[next].as_str()) {
                    self.selected_run_id = Some(ids[next].clone());
                    self.dag_scroll = 0;
                }
            }
            ActiveTab::Gates => {
                let ids: Vec<String> = self
                    .pending_gates()
                    .into_iter()
                    .map(|g| g.id.clone())
                    .collect();
                if ids.is_empty() {
                    return;
                }
                let cur = self
                    .selected_gate_id
                    .as_deref()
                    .and_then(|id| ids.iter().position(|x| x == id))
                    .unwrap_or(0);
                let next = (cur as isize + delta).clamp(0, (ids.len() - 1) as isize) as usize;
                self.selected_gate_id = Some(ids[next].clone());
            }
            ActiveTab::Hub => {
                let max_scroll = self.hub_max_scroll.get();
                if delta > 0 {
                    self.hub_scroll = self.hub_scroll.saturating_add(1).min(max_scroll);
                } else {
                    self.hub_scroll = self.hub_scroll.saturating_sub(1);
                }
            }
        }
    }

    /// P2-5: On the Gates tab, prefer the selected gate's OWN attempt handle before falling back to run-level focus.
    fn trigger_rex_focus(&mut self) -> Option<AppCommand> {
        if self.submitting {
            return None;
        }
        let attempt_id = match self.active_tab {
            ActiveTab::Gates => {
                let Some(gate) = self.selected_gate() else {
                    self.set_toast(ToastTone::Warn, "No gate selected for Rex focus jump.");
                    return None;
                };
                let direct = self
                    .snapshot
                    .stage_attempts
                    .iter()
                    .find(|a| a.id == gate.attempt_id && a.mux_handle.is_some())
                    .map(|a| a.id.clone());
                let resolved = direct.or_else(|| {
                    focusable_attempt_for_run(&self.snapshot, &gate.run_id).map(|a| a.id.clone())
                });
                let Some(aid) = resolved else {
                    self.set_toast(
                        ToastTone::Warn,
                        format!(
                            "Gate `{}` (run `{}`) has no stage attempt with an active Rex mux handle.",
                            gate.id, gate.run_id
                        ),
                    );
                    return None;
                };
                aid
            }
            _ => {
                let Some(run) = self.selected_run() else {
                    self.set_toast(ToastTone::Warn, "No run selected for Rex focus jump.");
                    return None;
                };
                let run_id = run.id.clone();
                let Some(att) = focusable_attempt_for_run(&self.snapshot, &run_id) else {
                    self.set_toast(
                        ToastTone::Warn,
                        format!(
                            "Run `{run_id}` has no stage attempt with an active Rex mux handle."
                        ),
                    );
                    return None;
                };
                att.id.clone()
            }
        };

        self.submitting = true;
        self.set_toast(
            ToastTone::Info,
            format!("Focusing Rex pane for attempt `{attempt_id}`…"),
        );
        Some(AppCommand::FocusRex { attempt_id })
    }

    /// P1-2: On Runs/Hub tabs, ONLY open a pending gate belonging to the selected run (never another run's gate).
    fn open_gate_modal_for_context(&mut self) -> Option<AppCommand> {
        let gate = match self.active_tab {
            ActiveTab::Gates => {
                if let Some(gate) = self.selected_gate().cloned() {
                    gate
                } else {
                    self.set_toast(ToastTone::Info, "No pending interactive gates to resolve.");
                    return None;
                }
            }
            _ => {
                let Some(run) = self.selected_run() else {
                    self.set_toast(ToastTone::Info, "No run selected.");
                    return None;
                };
                let run_id = run.id.clone();
                if let Some(gate) = self
                    .pending_gates()
                    .into_iter()
                    .find(|g| g.run_id == run_id)
                    .cloned()
                {
                    gate
                } else {
                    self.set_toast(
                        ToastTone::Info,
                        format!(
                            "Selected run `{run_id}` has no pending gates (press '2' for all Gates)."
                        ),
                    );
                    return None;
                }
            }
        };
        let conc_cmd = match &gate.request {
            GatePayload::HumanStageDecision {
                artifact_ids,
                allow_plan_edit,
                concurrency_review_required,
                ..
            } => {
                let has_conc_art = artifact_ids.iter().any(|aid| {
                    self.snapshot
                        .artifacts
                        .iter()
                        .any(|a| &a.id == aid && a.name == "plan-concurrency-report.json")
                });
                if *concurrency_review_required || *allow_plan_edit || has_conc_art {
                    Some(AppCommand::LoadConcurrencyReport {
                        gate_id: gate.id.clone(),
                        run_id: gate.run_id.clone(),
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        let mut modal = GateModalState::from_gate(&gate);
        if let GateModalKind::HarnessSelection {
            ref persona_id,
            ref node_id,
            ref mut compatible_harness_ids,
            ..
        } = modal.kind
            && !self.snapshot.harness_profiles.is_empty()
        {
            let node = self.snapshot.nodes.iter().find(|n| &n.id == node_id);
            let run_group = self
                .snapshot
                .runs
                .iter()
                .find(|r| r.id == gate.run_id)
                .and_then(|r| r.node_group_id.as_deref())
                .and_then(|gid| self.snapshot.node_groups.iter().find(|g| g.id == gid));
            let allowlist = EffectiveHarnessAllowlist::compute(node, run_group);
            let persona = self.snapshot.personas.iter().find(|p| &p.id == persona_id);
            let mut live: Vec<String> = self
                .snapshot
                .harness_profiles
                .iter()
                .filter(|hp| {
                    hp.kind == HarnessKind::Pi
                        && allowlist.allows(&hp.id)
                        && hp.supports_persona(persona_id)
                        && persona.is_none_or(|p| !hp.effective_models_for_persona(p).is_empty())
                })
                .map(|hp| hp.id.clone())
                .collect();
            live.sort();
            live.dedup();
            *compatible_harness_ids = live;
        }
        self.modal = Some(ActiveModal::Gate(modal));
        conc_cmd
    }

    /// P2-5: On Gates tab, resolve feedback metadata from the selected gate's run/attempt rather than `selected_run()`.
    fn open_feedback_modal(&mut self) {
        let (run_opt, stage_override) = if self.active_tab == ActiveTab::Gates {
            if let Some(gate) = self.selected_gate() {
                let run = self.snapshot.runs.iter().find(|r| r.id == gate.run_id);
                let stage = self
                    .snapshot
                    .stage_attempts
                    .iter()
                    .find(|a| a.id == gate.attempt_id)
                    .map(|a| a.stage_id.clone());
                (run, stage)
            } else {
                (None, None)
            }
        } else {
            (self.selected_run(), None)
        };

        let req = run_opt.and_then(|r| {
            self.snapshot
                .requirements
                .iter()
                .find(|rq| rq.id == r.requirement_id)
        });
        self.modal = Some(ActiveModal::Feedback(FeedbackModalState {
            kind_idx: 0,
            title: String::new(),
            notes: String::new(),
            active_field: FeedbackField::Title,
            route: self.active_tab.route_label().to_string(),
            project_id: req.map(|rq| rq.project_id.clone()),
            run_id: run_opt.map(|r| r.id.clone()),
            stage_id: stage_override.or_else(|| run_opt.map(|r| r.current_stage.clone())),
            error: None,
        }));
    }

    fn handle_modal_key(&mut self, key: KeyEvent) -> Option<AppCommand> {
        if key.code == KeyCode::Esc {
            if !self.submitting {
                self.modal = None;
            }
            return None;
        }
        if self.submitting {
            return None;
        }

        let mut modal = self.modal.take()?;

        let cmd = match &mut modal {
            ActiveModal::Help => {
                if matches!(
                    key.code,
                    KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter
                ) {
                    return None;
                }
                None
            }
            ActiveModal::RexFallback { scroll, .. } => {
                match key.code {
                    KeyCode::Enter | KeyCode::Char('q') => return None,
                    KeyCode::Up | KeyCode::Char('k') => {
                        *scroll = scroll.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        *scroll = scroll
                            .saturating_add(1)
                            .min(self.rex_fallback_max_scroll.get());
                    }
                    _ => {}
                }
                None
            }
            ActiveModal::Feedback(fb) => match key.code {
                KeyCode::Tab => {
                    fb.active_field = match fb.active_field {
                        FeedbackField::Kind => FeedbackField::Title,
                        FeedbackField::Title => FeedbackField::Notes,
                        FeedbackField::Notes => FeedbackField::Kind,
                    };
                    None
                }
                KeyCode::BackTab => {
                    fb.active_field = match fb.active_field {
                        FeedbackField::Kind => FeedbackField::Notes,
                        FeedbackField::Title => FeedbackField::Kind,
                        FeedbackField::Notes => FeedbackField::Title,
                    };
                    None
                }
                KeyCode::Left if fb.active_field == FeedbackField::Kind => {
                    fb.kind_idx = (fb.kind_idx + FEEDBACK_KINDS.len() - 1) % FEEDBACK_KINDS.len();
                    None
                }
                KeyCode::Right | KeyCode::Char(' ') if fb.active_field == FeedbackField::Kind => {
                    fb.kind_idx = (fb.kind_idx + 1) % FEEDBACK_KINDS.len();
                    None
                }
                KeyCode::Backspace => {
                    match fb.active_field {
                        FeedbackField::Title => {
                            fb.title.pop();
                        }
                        FeedbackField::Notes => {
                            fb.notes.pop();
                        }
                        FeedbackField::Kind => {}
                    }
                    None
                }
                KeyCode::Enter => match fb.build_request() {
                    Ok(req) => {
                        fb.error = None;
                        self.submitting = true;
                        Some(AppCommand::CreateFeedback(req))
                    }
                    Err(err) => {
                        fb.error = Some(err);
                        None
                    }
                },
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    match fb.active_field {
                        FeedbackField::Title => fb.title.push(c),
                        FeedbackField::Notes => fb.notes.push(c),
                        FeedbackField::Kind => {}
                    }
                    None
                }
                _ => None,
            },
            ActiveModal::BacklogStart { items, cursor } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => return None,
                KeyCode::Down | KeyCode::Char('j') => {
                    if *cursor + 1 < items.len() {
                        *cursor += 1;
                    }
                    None
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *cursor = cursor.saturating_sub(1);
                    None
                }
                KeyCode::Enter => {
                    if let Some(chosen) = items.get(*cursor) {
                        let req_id = chosen.requirement_id.clone();
                        self.submitting = true;
                        self.set_toast(
                            ToastTone::Info,
                            format!("Starting queued requirement `{req_id}`..."),
                        );
                        Some(AppCommand::StartQueuedRequirement {
                            requirement_id: req_id,
                        })
                    } else {
                        None
                    }
                }
                _ => None,
            },
            ActiveModal::Gate(gm) => self.handle_gate_modal_key(gm, key),
        };

        self.modal = Some(modal);
        cmd
    }

    fn handle_gate_modal_key(
        &mut self,
        gm: &mut GateModalState,
        key: KeyEvent,
    ) -> Option<AppCommand> {
        let submit = |gm: &mut GateModalState, submitting: &mut bool| match gm.build_response() {
            Ok(response) => {
                gm.error = None;
                *submitting = true;
                Some(AppCommand::ResolveGate {
                    gate_id: gm.gate_id.clone(),
                    response,
                })
            }
            Err(err) => {
                gm.error = Some(err);
                None
            }
        };

        match &mut gm.kind {
            GateModalKind::HarnessSelection {
                compatible_harness_ids,
                cursor,
                selected_idx,
                allow_apply_to_run,
                apply_to_run,
                ..
            } => match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    *cursor = cursor.saturating_sub(1);
                    None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *cursor + 1 < compatible_harness_ids.len() {
                        *cursor += 1;
                    }
                    None
                }
                KeyCode::Char(' ') => {
                    if *cursor < compatible_harness_ids.len() {
                        *selected_idx = Some(*cursor);
                    }
                    None
                }
                KeyCode::Char('r') if *allow_apply_to_run => {
                    *apply_to_run = !*apply_to_run;
                    None
                }
                KeyCode::Enter => submit(gm, &mut self.submitting),
                _ => None,
            },
            GateModalKind::StageApproval {
                approved,
                note,
                editing_note,
                ..
            } => match key.code {
                KeyCode::Tab => {
                    *editing_note = !*editing_note;
                    None
                }
                KeyCode::Left | KeyCode::Char('a') if !*editing_note => {
                    *approved = Some(true);
                    None
                }
                KeyCode::Right | KeyCode::Char('r') if !*editing_note => {
                    *approved = Some(false);
                    None
                }
                KeyCode::Char(' ') if !*editing_note => {
                    *approved = Some(!approved.unwrap_or(false));
                    None
                }
                KeyCode::Backspace if *editing_note => {
                    note.pop();
                    None
                }
                KeyCode::Char(c)
                    if *editing_note
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    note.push(c);
                    None
                }
                KeyCode::Enter => submit(gm, &mut self.submitting),
                _ => None,
            },
            GateModalKind::HumanStageDecision {
                transitions,
                cursor,
                selected_idx,
                concurrency_report,
                report_scroll,
                acknowledge_blockers,
                note,
                editing_note,
                ..
            } => match key.code {
                KeyCode::Tab => {
                    *editing_note = !*editing_note;
                    *report_scroll = None;
                    None
                }
                KeyCode::PageUp | KeyCode::Char('[') if !*editing_note => {
                    *report_scroll = Some(match *report_scroll {
                        None => 0,
                        Some(y) => y.saturating_sub(3),
                    });
                    None
                }
                KeyCode::PageDown | KeyCode::Char(']') if !*editing_note => {
                    *report_scroll = Some(report_scroll.unwrap_or(0).saturating_add(3));
                    None
                }
                KeyCode::Char('b') if !*editing_note => {
                    // P1 #7: Only allow blocker acknowledgment when a loaded report actually has Blockers!
                    let has_blockers = concurrency_report.as_ref().is_some_and(|r| {
                        r.findings
                            .iter()
                            .any(|f| f.severity == ConcurrencyFindingSeverity::Blocker)
                    });
                    if has_blockers {
                        *acknowledge_blockers = !*acknowledge_blockers;
                    }
                    None
                }
                KeyCode::Up | KeyCode::Left | KeyCode::Char('k') if !*editing_note => {
                    *report_scroll = None;
                    if *cursor > 0 {
                        *cursor -= 1;
                    }
                    None
                }
                KeyCode::Down | KeyCode::Right | KeyCode::Char('j') if !*editing_note => {
                    *report_scroll = None;
                    if *cursor + 1 < transitions.len() {
                        *cursor += 1;
                    }
                    None
                }
                KeyCode::Char(' ') if !*editing_note && !transitions.is_empty() => {
                    if *selected_idx == Some(*cursor) {
                        *selected_idx = None;
                    } else {
                        *selected_idx = Some(*cursor);
                    }
                    None
                }
                KeyCode::Backspace if *editing_note => {
                    note.pop();
                    None
                }
                KeyCode::Char(c)
                    if *editing_note
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    note.push(c);
                    None
                }
                KeyCode::Enter => submit(gm, &mut self.submitting),
                _ => None,
            },
            GateModalKind::Ask {
                questions,
                active_q,
                editing_custom,
            } => {
                if questions.is_empty() {
                    return None;
                }
                match key.code {
                    KeyCode::Tab => {
                        if *editing_custom {
                            *editing_custom = false;
                            *active_q = (*active_q + 1) % questions.len();
                        } else {
                            *editing_custom = true;
                        }
                        None
                    }
                    KeyCode::BackTab => {
                        if *editing_custom {
                            *editing_custom = false;
                        } else {
                            *active_q = (*active_q + questions.len() - 1) % questions.len();
                        }
                        None
                    }
                    KeyCode::Up | KeyCode::Char('k') if !*editing_custom => {
                        let q = &mut questions[*active_q];
                        if q.cursor > 0 {
                            q.cursor -= 1;
                        }
                        None
                    }
                    KeyCode::Down | KeyCode::Char('j') if !*editing_custom => {
                        let q = &mut questions[*active_q];
                        if q.cursor + 1 < q.question.options.len() {
                            q.cursor += 1;
                        }
                        None
                    }
                    KeyCode::Char(' ') if !*editing_custom => {
                        questions[*active_q].toggle_current();
                        None
                    }
                    KeyCode::Backspace if *editing_custom => {
                        questions[*active_q].custom.pop();
                        None
                    }
                    KeyCode::Char(c)
                        if *editing_custom
                            && !key.modifiers.contains(KeyModifiers::CONTROL)
                            && !key.modifiers.contains(KeyModifiers::ALT) =>
                    {
                        questions[*active_q].custom.push(c);
                        None
                    }
                    KeyCode::Enter => submit(gm, &mut self.submitting),
                    _ => None,
                }
            }
            GateModalKind::Brief {
                chunk_scroll,
                acknowledged,
                questions,
                focus,
                notes,
                ..
            } => {
                let focus_for_question = |idx: usize, qs: &[QuestionDraft]| -> BriefFocus {
                    if qs.get(idx).is_some_and(|q| q.question.options.is_empty()) {
                        BriefFocus::QuestionCustom(idx)
                    } else {
                        BriefFocus::QuestionOptions(idx)
                    }
                };
                match key.code {
                    KeyCode::Tab => {
                        *focus = match *focus {
                            BriefFocus::Chunks => {
                                if questions.is_empty() {
                                    BriefFocus::Notes
                                } else {
                                    focus_for_question(0, questions)
                                }
                            }
                            BriefFocus::QuestionOptions(idx) => BriefFocus::QuestionCustom(idx),
                            BriefFocus::QuestionCustom(idx) => {
                                if idx + 1 < questions.len() {
                                    focus_for_question(idx + 1, questions)
                                } else {
                                    BriefFocus::Notes
                                }
                            }
                            BriefFocus::Notes => BriefFocus::Chunks,
                        };
                        None
                    }
                    KeyCode::BackTab => {
                        *focus = match *focus {
                            BriefFocus::Chunks => BriefFocus::Notes,
                            BriefFocus::Notes => {
                                if questions.is_empty() {
                                    BriefFocus::Chunks
                                } else {
                                    BriefFocus::QuestionCustom(questions.len() - 1)
                                }
                            }
                            BriefFocus::QuestionCustom(idx) => {
                                if questions
                                    .get(idx)
                                    .is_some_and(|q| q.question.options.is_empty())
                                {
                                    if idx == 0 {
                                        BriefFocus::Chunks
                                    } else {
                                        BriefFocus::QuestionCustom(idx - 1)
                                    }
                                } else {
                                    BriefFocus::QuestionOptions(idx)
                                }
                            }
                            BriefFocus::QuestionOptions(idx) => {
                                if idx == 0 {
                                    BriefFocus::Chunks
                                } else {
                                    BriefFocus::QuestionCustom(idx - 1)
                                }
                            }
                        };
                        None
                    }
                    KeyCode::PageUp => {
                        *chunk_scroll = chunk_scroll.saturating_sub(2);
                        None
                    }
                    KeyCode::PageDown => {
                        let max_scroll = self.brief_chunk_max_scroll.get();
                        *chunk_scroll = chunk_scroll.saturating_add(2).min(max_scroll);
                        None
                    }
                    KeyCode::Up => {
                        match *focus {
                            BriefFocus::Chunks
                            | BriefFocus::QuestionCustom(_)
                            | BriefFocus::Notes => {
                                *chunk_scroll = chunk_scroll.saturating_sub(1);
                            }
                            BriefFocus::QuestionOptions(idx) => {
                                if let Some(q) = questions.get_mut(idx)
                                    && q.cursor > 0
                                {
                                    q.cursor -= 1;
                                }
                            }
                        }
                        None
                    }
                    KeyCode::Down => {
                        match *focus {
                            BriefFocus::Chunks
                            | BriefFocus::QuestionCustom(_)
                            | BriefFocus::Notes => {
                                let max_scroll = self.brief_chunk_max_scroll.get();
                                *chunk_scroll = chunk_scroll.saturating_add(1).min(max_scroll);
                            }
                            BriefFocus::QuestionOptions(idx) => {
                                if let Some(q) = questions.get_mut(idx)
                                    && q.cursor + 1 < q.question.options.len()
                                {
                                    q.cursor += 1;
                                }
                            }
                        }
                        None
                    }
                    // P1: Restrict vim 'j'/'k' navigation strictly to non-text-editing focus states so typing 'j'/'k' works!
                    KeyCode::Char('k')
                        if matches!(
                            *focus,
                            BriefFocus::Chunks | BriefFocus::QuestionOptions(_)
                        ) =>
                    {
                        match *focus {
                            BriefFocus::Chunks => *chunk_scroll = chunk_scroll.saturating_sub(1),
                            BriefFocus::QuestionOptions(idx) => {
                                if let Some(q) = questions.get_mut(idx)
                                    && q.cursor > 0
                                {
                                    q.cursor -= 1;
                                }
                            }
                            _ => {}
                        }
                        None
                    }
                    KeyCode::Char('j')
                        if matches!(
                            *focus,
                            BriefFocus::Chunks | BriefFocus::QuestionOptions(_)
                        ) =>
                    {
                        match *focus {
                            BriefFocus::Chunks => {
                                let max_scroll = self.brief_chunk_max_scroll.get();
                                *chunk_scroll = chunk_scroll.saturating_add(1).min(max_scroll);
                            }
                            BriefFocus::QuestionOptions(idx) => {
                                if let Some(q) = questions.get_mut(idx)
                                    && q.cursor + 1 < q.question.options.len()
                                {
                                    q.cursor += 1;
                                }
                            }
                            _ => {}
                        }
                        None
                    }
                    KeyCode::Char(' ') => {
                        match *focus {
                            BriefFocus::Chunks => {
                                *acknowledged = !*acknowledged;
                            }
                            BriefFocus::QuestionOptions(idx) => {
                                if let Some(q) = questions.get_mut(idx) {
                                    q.toggle_current();
                                }
                            }
                            BriefFocus::QuestionCustom(idx) => {
                                if let Some(q) = questions.get_mut(idx) {
                                    q.custom.push(' ');
                                }
                            }
                            BriefFocus::Notes => notes.push(' '),
                        }
                        None
                    }
                    KeyCode::Backspace => {
                        match *focus {
                            BriefFocus::QuestionCustom(idx) => {
                                if let Some(q) = questions.get_mut(idx) {
                                    q.custom.pop();
                                }
                            }
                            BriefFocus::Notes => {
                                notes.pop();
                            }
                            _ => {}
                        }
                        None
                    }
                    KeyCode::Char(c)
                        if !key.modifiers.contains(KeyModifiers::CONTROL)
                            && !key.modifiers.contains(KeyModifiers::ALT) =>
                    {
                        match *focus {
                            BriefFocus::QuestionCustom(idx) => {
                                if let Some(q) = questions.get_mut(idx) {
                                    q.custom.push(c);
                                }
                            }
                            BriefFocus::Notes => notes.push(c),
                            _ => {}
                        }
                        None
                    }
                    KeyCode::Enter => submit(gm, &mut self.submitting),
                    _ => None,
                }
            }
            GateModalKind::Grill {
                draft,
                editing_custom,
                ..
            } => match key.code {
                KeyCode::Tab => {
                    *editing_custom = !*editing_custom;
                    None
                }
                KeyCode::Up | KeyCode::Char('k') if !*editing_custom => {
                    if draft.cursor > 0 {
                        draft.cursor -= 1;
                    }
                    None
                }
                KeyCode::Down | KeyCode::Char('j') if !*editing_custom => {
                    if draft.cursor + 1 < draft.question.options.len() {
                        draft.cursor += 1;
                    }
                    None
                }
                KeyCode::Char(' ') if !*editing_custom => {
                    draft.toggle_current();
                    None
                }
                KeyCode::Backspace if *editing_custom => {
                    draft.custom.pop();
                    None
                }
                KeyCode::Char(c)
                    if *editing_custom
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    draft.custom.push(c);
                    None
                }
                KeyCode::Enter => submit(gm, &mut self.submitting),
                _ => None,
            },
        }
    }
}
