use std::collections::BTreeSet;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use factory_domain::*;

use crate::dag::{
    DagLine, build_ascii_dag_lines, focusable_attempt_for_run, resolve_run_semantic_column,
    run_needs_attention,
};
use crate::theme::{ThemeKind, ThemePalette};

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
    Quit,
}

/// Result delivered back to `App` when an async command finishes.
#[derive(Debug, Clone)]
pub enum CommandResult {
    StateLoaded(Result<Box<FactorySnapshot>, String>),
    GateResolved {
        gate_id: String,
        result: Result<ResolveGateResponse, String>,
    },
    RexFocused {
        attempt_id: String,
        result: Result<FocusOutcome, String>,
    },
    FeedbackCreated(Result<FeedbackItem, String>),
}

#[derive(Debug, Clone)]
pub struct QuestionDraft {
    pub question: AskQuestion,
    pub cursor: usize,
    pub selected: BTreeSet<usize>,
    pub custom: String,
}

impl QuestionDraft {
    fn from_question(q: &AskQuestion) -> Self {
        let mut selected = BTreeSet::new();
        if let Some(rec_idx) = q.options.iter().position(|o| o.recommended) {
            selected.insert(rec_idx);
        } else if !q.options.is_empty() && !q.multi_select {
            selected.insert(0);
        }
        Self {
            question: q.clone(),
            cursor: 0,
            selected,
            custom: String::new(),
        }
    }

    pub fn has_answer(&self) -> bool {
        !self.selected.is_empty() || !self.custom.trim().is_empty()
    }

    pub fn toggle_current(&mut self) {
        if self.question.options.is_empty() {
            return;
        }
        if self.question.multi_select {
            if !self.selected.remove(&self.cursor) {
                self.selected.insert(self.cursor);
            }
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

#[derive(Debug, Clone)]
pub enum GateModalKind {
    StageApproval {
        stage_id: String,
        approved: bool,
        note: String,
        editing_note: bool,
    },
    HumanStageDecision {
        stage_id: String,
        stage_label: String,
        prompt: Option<String>,
        transitions: Vec<String>,
        selected_idx: usize,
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
        scroll: u16,
        notes: String,
        editing_notes: bool,
    },
    Grill {
        topic: String,
        round: u32,
        prior_count: usize,
        draft: QuestionDraft,
        editing_custom: bool,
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
                approved: true,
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
                selected_idx: 0,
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
                ..
            } => {
                let mut chunk_lines = Vec::new();
                for (idx, chunk) in chunks.iter().enumerate() {
                    chunk_lines.push(format!(
                        "{}. {} — {}",
                        idx + 1,
                        chunk.title,
                        chunk.main_point
                    ));
                    for kp in &chunk.key_points {
                        chunk_lines.push(format!("   • {kp}"));
                    }
                }
                GateModalKind::Brief {
                    title: title.clone(),
                    goal: goal.clone(),
                    chunk_lines,
                    scroll: 0,
                    notes: String::new(),
                    editing_notes: false,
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
                let trimmed = note.trim();
                if trimmed.is_empty() {
                    Ok(serde_json::json!({ "approved": *approved }))
                } else {
                    Ok(serde_json::json!({ "approved": *approved, "note": trimmed }))
                }
            }
            GateModalKind::HumanStageDecision {
                transitions,
                selected_idx,
                note,
                ..
            } => {
                let chosen = transitions
                    .get(*selected_idx)
                    .ok_or_else(|| "no transition declared".to_string())?;
                let trimmed = note.trim();
                if trimmed.is_empty() {
                    Ok(serde_json::json!({ "transition": chosen }))
                } else {
                    Ok(serde_json::json!({ "transition": chosen, "note": trimmed }))
                }
            }
            GateModalKind::Ask { questions, .. } => {
                let mut answers = serde_json::Map::new();
                for q in questions {
                    if !q.has_answer() {
                        return Err(format!(
                            "Question `{}` requires a selection or custom answer.",
                            q.question.id
                        ));
                    }
                    answers.insert(q.question.id.clone(), q.to_json());
                }
                Ok(serde_json::json!({ "answers": answers }))
            }
            GateModalKind::Brief { notes, .. } => {
                let trimmed = notes.trim();
                Ok(serde_json::json!({
                    "answers": {},
                    "notes": if trimmed.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(trimmed.to_string()) }
                }))
            }
            GateModalKind::Grill { draft, .. } => {
                if !draft.has_answer() {
                    return Err(
                        "Select an option or type a custom response before submitting.".into(),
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
pub enum ActiveModal {
    Gate(GateModalState),
    Feedback(FeedbackModalState),
    Help,
}

/// Complete deterministic state of the native Ratatui TUI cockpit.
pub struct App {
    pub snapshot: FactorySnapshot,
    pub active_tab: ActiveTab,
    pub theme: ThemeKind,
    pub endpoint_label: String,
    pub sse_connected: bool,
    pub is_demo: bool,
    pub show_superseded_plans: bool,
    pub selected_run_id: Option<String>,
    pub selected_gate_id: Option<String>,
    pub dag_scroll: u16,
    pub hub_scroll: u16,
    pub modal: Option<ActiveModal>,
    pub toast: Option<Toast>,
    pub submitting: bool,
    pub should_quit: bool,
}

impl App {
    pub fn new(
        snapshot: FactorySnapshot,
        theme: ThemeKind,
        is_demo: bool,
        endpoint_label: String,
    ) -> Self {
        let mut app = Self {
            snapshot,
            active_tab: ActiveTab::Runs,
            theme,
            endpoint_label,
            sse_connected: false,
            is_demo,
            show_superseded_plans: true,
            selected_run_id: None,
            selected_gate_id: None,
            dag_scroll: 0,
            hub_scroll: 0,
            modal: None,
            toast: None,
            submitting: false,
            should_quit: false,
        };
        app.reconcile_selection();
        app
    }

    pub fn palette(&self) -> ThemePalette {
        self.theme.palette()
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

    pub fn selected_gate(&self) -> Option<&GateRecord> {
        let gates = self.pending_gates();
        if let Some(ref id) = self.selected_gate_id
            && let Some(found) = gates.iter().copied().find(|g| g.id == *id)
        {
            return Some(found);
        }
        gates.first().copied()
    }

    pub fn selected_run_dag_lines(&self) -> Vec<DagLine> {
        match self.selected_run() {
            Some(run) => build_ascii_dag_lines(&self.snapshot, &run.id, self.show_superseded_plans),
            None => vec![],
        }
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
        });
    }

    pub fn apply_command_result(&mut self, result: CommandResult) -> Option<AppCommand> {
        match result {
            CommandResult::StateLoaded(Ok(snap)) => {
                self.update_snapshot(*snap);
                None
            }
            CommandResult::StateLoaded(Err(err)) => {
                self.set_toast(ToastTone::Error, format!("Refresh failed: {err}"));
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
                        self.set_toast(ToastTone::Info, format!("{reason} Run: {cli_command}"));
                    }
                    Ok(FocusOutcome::AttachCommand { cli_command }) => {
                        self.set_toast(
                            ToastTone::Info,
                            format!("Attach to Rex pane: {cli_command}"),
                        );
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
        }
    }

    /// Pure key event handler returning an optional async `AppCommand`.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<AppCommand> {
        // Ctrl-C always exits cleanly
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return Some(AppCommand::Quit);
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
                self.set_toast(ToastTone::Info, "Refreshing state…");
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
            KeyCode::Char('g') => {
                self.open_gate_modal_for_context();
                None
            }
            KeyCode::Enter if self.active_tab == ActiveTab::Gates => {
                self.open_gate_modal_for_context();
                None
            }
            KeyCode::Char('x') => self.trigger_rex_focus(),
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
                    ActiveTab::Runs => self.dag_scroll = self.dag_scroll.saturating_add(4),
                    ActiveTab::Hub => self.hub_scroll = self.hub_scroll.saturating_add(4),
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
                if delta > 0 {
                    self.hub_scroll = self.hub_scroll.saturating_add(1);
                } else {
                    self.hub_scroll = self.hub_scroll.saturating_sub(1);
                }
            }
        }
    }

    fn trigger_rex_focus(&mut self) -> Option<AppCommand> {
        if self.submitting {
            return None;
        }
        let target_run_id = match self.active_tab {
            ActiveTab::Gates => self.selected_gate().map(|g| g.run_id.clone()),
            _ => self.selected_run().map(|r| r.id.clone()),
        };
        let Some(run_id) = target_run_id else {
            self.set_toast(ToastTone::Warn, "No run selected for Rex focus jump.");
            return None;
        };
        let Some(att) = focusable_attempt_for_run(&self.snapshot, &run_id) else {
            self.set_toast(
                ToastTone::Warn,
                format!("Run `{run_id}` has no stage attempt with an active Rex mux handle."),
            );
            return None;
        };
        let attempt_id = att.id.clone();
        self.submitting = true;
        self.set_toast(
            ToastTone::Info,
            format!("Focusing Rex pane for attempt `{attempt_id}`…"),
        );
        Some(AppCommand::FocusRex { attempt_id })
    }

    fn open_gate_modal_for_context(&mut self) {
        let gate_opt = match self.active_tab {
            ActiveTab::Gates => self.selected_gate().cloned(),
            _ => {
                let run_id = self.selected_run().map(|r| r.id.clone());
                run_id
                    .and_then(|rid| {
                        self.pending_gates()
                            .into_iter()
                            .find(|g| g.run_id == rid)
                            .cloned()
                    })
                    .or_else(|| self.pending_gates().into_iter().next().cloned())
            }
        };
        if let Some(gate) = gate_opt {
            self.modal = Some(ActiveModal::Gate(GateModalState::from_gate(&gate)));
        } else {
            self.set_toast(ToastTone::Info, "No pending interactive gates to resolve.");
        }
    }

    fn open_feedback_modal(&mut self) {
        let run = self.selected_run();
        let req = run.and_then(|r| {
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
            run_id: run.map(|r| r.id.clone()),
            stage_id: run.map(|r| r.current_stage.clone()),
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
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if !*editing_note => {
                    *approved = !*approved;
                    None
                }
                KeyCode::Char('a') if !*editing_note => {
                    *approved = true;
                    None
                }
                KeyCode::Char('r') if !*editing_note => {
                    *approved = false;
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
                selected_idx,
                note,
                editing_note,
                ..
            } => match key.code {
                KeyCode::Tab => {
                    *editing_note = !*editing_note;
                    None
                }
                KeyCode::Up | KeyCode::Left | KeyCode::Char('k') if !*editing_note => {
                    if *selected_idx > 0 {
                        *selected_idx -= 1;
                    }
                    None
                }
                KeyCode::Down | KeyCode::Right | KeyCode::Char('j') if !*editing_note => {
                    if *selected_idx + 1 < transitions.len() {
                        *selected_idx += 1;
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
                        *editing_custom = false;
                        *active_q = (*active_q + questions.len() - 1) % questions.len();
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
                scroll,
                notes,
                editing_notes,
                ..
            } => match key.code {
                KeyCode::Tab => {
                    *editing_notes = !*editing_notes;
                    None
                }
                KeyCode::Up | KeyCode::Char('k') if !*editing_notes => {
                    *scroll = scroll.saturating_sub(1);
                    None
                }
                KeyCode::Down | KeyCode::Char('j') if !*editing_notes => {
                    *scroll = scroll.saturating_add(1);
                    None
                }
                KeyCode::Backspace if *editing_notes => {
                    notes.pop();
                    None
                }
                KeyCode::Char(c)
                    if *editing_notes
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    notes.push(c);
                    None
                }
                KeyCode::Enter => submit(gm, &mut self.submitting),
                _ => None,
            },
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
