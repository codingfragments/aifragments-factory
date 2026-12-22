use factory_domain::*;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{
    ActiveModal, ActiveTab, App, BriefFocus, FEEDBACK_KINDS, FeedbackField, FeedbackModalState,
    GateModalKind, GateModalState, MIN_TERMINAL_COLS, MIN_TERMINAL_ROWS, ToastTone,
};
use crate::dag::{
    DagLineTone, active_plan_progress, focusable_attempt_for_run, resolve_run_semantic_column,
};
use crate::theme::ThemePalette;

const CANONICAL_COLUMNS: [(SemanticBoardColumn, &str); 7] = [
    (SemanticBoardColumn::Intake, "INTAKE"),
    (SemanticBoardColumn::Discover, "DISCOVER"),
    (SemanticBoardColumn::Plan, "PLAN"),
    (SemanticBoardColumn::Implement, "IMPLEMENT"),
    (SemanticBoardColumn::Verify, "VERIFY"),
    (SemanticBoardColumn::PrAndMerge, "PR&MERGE"),
    (SemanticBoardColumn::Done, "DONE"),
];

/// Compute EXACT Ratatui word-wrapped visual row count for `lines` inside `inner_width`
/// using Ratatui 0.30's native `Paragraph::line_count()` (handles boundary spaces & grapheme clusters identically).
pub fn exact_wrapped_rows(lines: &[Line<'_>], inner_width: u16) -> usize {
    if lines.is_empty() {
        return 0;
    }
    Paragraph::new(lines.to_vec())
        .wrap(Wrap { trim: false })
        .line_count(inner_width.max(1))
}

fn max_scroll_for(total_rows: usize, viewport_rows: u16) -> u16 {
    let max_scroll = total_rows.saturating_sub(usize::from(viewport_rows.max(1)));
    u16::try_from(max_scroll).unwrap_or(u16::MAX)
}

fn clamp_scroll(requested: u16, total_rows: usize, viewport_rows: u16) -> u16 {
    requested.min(max_scroll_for(total_rows, viewport_rows))
}

/// Compute a scroll offset guaranteeing the LAST visual row of the active control (`focus_end_row`,
/// 1-indexed wrapped row count through the focused line inclusive) stays visible inside `viewport_rows` (P1).
fn scroll_to_keep_focus_end_visible(
    focus_end_row: usize,
    total_rows: usize,
    viewport_rows: u16,
) -> u16 {
    let vp = usize::from(viewport_rows.max(1));
    if total_rows <= vp || focus_end_row <= vp {
        return 0;
    }
    let desired = focus_end_row.saturating_sub(vp);
    let max_scroll = total_rows.saturating_sub(vp);
    u16::try_from(desired.min(max_scroll)).unwrap_or(u16::MAX)
}

pub fn render(frame: &mut Frame, app: &App) {
    let p = app.palette();
    let area = frame.area();

    frame.render_widget(Block::default().style(Style::default().bg(p.crust)), area);

    if area.width < MIN_TERMINAL_COLS || area.height < MIN_TERMINAL_ROWS {
        let msg = Paragraph::new(format!(
            "Terminal too small ({}x{}). Resize to at least {}x{} (interactive actions paused; press 'q' to quit).",
            area.width, area.height, MIN_TERMINAL_COLS, MIN_TERMINAL_ROWS
        ))
        .style(Style::default().fg(p.status_yellow).bg(p.crust))
        .wrap(Wrap { trim: true });
        frame.render_widget(msg, area);
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Top header & mode badge + tabs
            Constraint::Length(3), // 7-column semantic summary bar
            Constraint::Min(8),    // Main cockpit body
            Constraint::Length(2), // Toast + keybinding footer
        ])
        .split(area);

    render_header(frame, app, chunks[0], &p);
    render_semantic_strip(frame, app, chunks[1], &p);

    match app.active_tab {
        ActiveTab::Runs => render_runs_view(frame, app, chunks[2], &p),
        ActiveTab::Gates => render_gates_view(frame, app, chunks[2], &p),
        ActiveTab::Hub => render_hub_view(frame, app, chunks[2], &p),
    }

    render_footer(frame, app, chunks[3], &p);

    if let Some(ref modal) = app.modal {
        match modal {
            ActiveModal::Gate(gm) => render_gate_modal(frame, app, gm, area, &p),
            ActiveModal::Feedback(fb) => render_feedback_modal(frame, fb, area, &p),
            ActiveModal::BacklogStart { items, cursor } => {
                render_backlog_start_modal(frame, items, *cursor, area, &p)
            }
            ActiveModal::RexFallback {
                attempt_id,
                reason,
                cli_command,
                scroll,
            } => render_rex_fallback_modal(
                frame,
                app,
                attempt_id,
                reason,
                cli_command,
                *scroll,
                area,
                &p,
            ),
            ActiveModal::Help => render_help_modal(frame, area, &p),
        }
    }
}

fn render_header(frame: &mut Frame, app: &App, area: Rect, p: &ThemePalette) {
    // P1-3: Prominent mode pill placed IMMEDIATELY after `AF` so it is NEVER clipped on 60-col terminals,
    // clearly distinguishing Standalone Demo, Daemon --demo, Live SSE, and Live Polling.
    let mode_span = if app.standalone_demo {
        Span::styled(
            " ● DEMO ",
            Style::default()
                .fg(p.accent_fg)
                .bg(p.lavender)
                .add_modifier(Modifier::BOLD),
        )
    } else if app.snapshot.demo_mode {
        Span::styled(
            if app.sse_connected {
                " ● DEMO-DAEMON SSE "
            } else {
                " ○ DEMO-DAEMON "
            },
            Style::default()
                .fg(p.accent_fg)
                .bg(p.lavender)
                .add_modifier(Modifier::BOLD),
        )
    } else if app.sse_connected {
        Span::styled(
            " ● LIVE SSE ",
            Style::default()
                .fg(p.accent_fg)
                .bg(p.status_green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " ○ LIVE POLL ",
            Style::default()
                .fg(p.status_yellow)
                .bg(p.surface0)
                .add_modifier(Modifier::BOLD),
        )
    };

    let tab_style = |active: bool| {
        if active {
            Style::default()
                .fg(p.accent_fg)
                .bg(p.accent_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.subtext0).bg(p.mantle)
        }
    };

    let pending_gates = app.pending_gates().len();
    let attn = app.attention_count();

    let line = Line::from(vec![
        Span::styled(
            " AF ",
            Style::default()
                .fg(p.accent_fg)
                .bg(p.accent_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        mode_span,
        Span::styled(" │ ", Style::default().fg(p.surface1)),
        Span::styled(
            format!(" 1:Runs ({}) ", app.snapshot.runs.len()),
            tab_style(app.active_tab == ActiveTab::Runs),
        ),
        Span::raw(" "),
        Span::styled(
            format!(" 2:Gates ({pending_gates}) "),
            tab_style(app.active_tab == ActiveTab::Gates),
        ),
        Span::raw(" "),
        Span::styled(" 3:Hub ", tab_style(app.active_tab == ActiveTab::Hub)),
        Span::styled(" │ ", Style::default().fg(p.surface1)),
        Span::styled(
            format!("{attn} attention"),
            Style::default()
                .fg(if attn > 0 {
                    p.status_yellow
                } else {
                    p.status_green
                })
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            format!(
                "aifragments-factory [{}] {}",
                app.theme.label(),
                app.endpoint_label
            ),
            Style::default().fg(p.subtext0),
        ),
    ]);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.surface1))
        .style(Style::default().bg(p.mantle));
    frame.render_widget(Paragraph::new(line).block(block), area);
}

fn render_semantic_strip(frame: &mut Frame, app: &App, area: Rect, p: &ThemePalette) {
    let counts = app.column_counts();
    let mut spans = vec![Span::styled(
        " 7-COL BOARD: ",
        Style::default().fg(p.subtext0).add_modifier(Modifier::BOLD),
    )];
    for (idx, (col, label)) in CANONICAL_COLUMNS.iter().enumerate() {
        let n = counts
            .iter()
            .find(|(c, _)| c == col)
            .map(|(_, n)| *n)
            .unwrap_or(0);
        if idx > 0 {
            spans.push(Span::styled(" │ ", Style::default().fg(p.surface1)));
        }
        let col_color = if n == 0 {
            p.overlay1
        } else if *col == SemanticBoardColumn::Done {
            p.status_green
        } else if matches!(
            col,
            SemanticBoardColumn::Verify | SemanticBoardColumn::PrAndMerge
        ) {
            p.status_yellow
        } else {
            p.lavender
        };
        spans.push(Span::styled(
            format!("{label}:{n}"),
            Style::default().fg(col_color).add_modifier(if n > 0 {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
        ));
    }

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.surface0))
        .style(Style::default().bg(p.base));
    frame.render_widget(Paragraph::new(Line::from(spans)).block(block), area);
}

fn render_runs_view(frame: &mut Frame, app: &App, area: Rect, p: &ThemePalette) {
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(area);

    let runs = app.ordered_runs();
    let selected_id = app.selected_run().map(|r| r.id.as_str());

    let items: Vec<ListItem> = runs
        .iter()
        .map(|run| {
            let is_sel = selected_id == Some(run.id.as_str());
            let (col, stage_label, kind) = resolve_run_semantic_column(&app.snapshot, run);
            let pending_g = app
                .snapshot
                .gates
                .iter()
                .filter(|g| g.run_id == run.id && g.status == GateStatus::Pending)
                .count();
            let (badge, badge_color) = match run.status {
                RunStatus::PausedForTakeover => ("TAKEOVER", p.mauve),
                RunStatus::WaitingForHuman => ("GATE", p.status_yellow),
                RunStatus::WaitingForExternal => ("WAIT", p.sky),
                RunStatus::Paused => ("PAUSED", p.subtext0),
                RunStatus::NeedsIntervention | RunStatus::Failed => ("ALERT", p.status_red),
                RunStatus::Completed => ("DONE", p.status_green),
                RunStatus::Running | RunStatus::Queued => ("RUN", p.sky),
                RunStatus::Cancelled => ("CANCEL", p.overlay1),
            };
            let plan_pill = active_plan_progress(&app.snapshot, &run.id)
                .map(|(v, m, t)| format!(" · Plan v{v} {m}/{t}"))
                .unwrap_or_default();
            let gate_pill = if pending_g > 0 {
                format!(" · {pending_g} gate")
            } else {
                String::new()
            };
            let kind_pill = match kind {
                StageKind::Human => " [HUMAN]",
                StageKind::Wait => " [WAIT]",
                _ => "",
            };
            let bg = if is_sel { p.surface0 } else { p.mantle };
            let marker = if is_sel { "▶ " } else { "  " };
            let title = app
                .snapshot
                .requirements
                .iter()
                .find(|r| r.id == run.requirement_id)
                .map(|r| r.title.as_str())
                .unwrap_or(run.requirement_id.as_str());

            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(
                        marker,
                        Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("[{badge}] "),
                        Style::default()
                            .fg(badge_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        title,
                        Style::default().fg(p.text).add_modifier(if is_sel {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                    ),
                ]),
                Line::from(vec![
                    Span::raw("     "),
                    Span::styled(
                        format!("{col:?} · {stage_label}{kind_pill}{plan_pill}{gate_pill}"),
                        Style::default().fg(p.subtext0),
                    ),
                ]),
            ])
            .style(Style::default().bg(bg))
        })
        .collect();

    let runs_block = Block::default()
        .title(Span::styled(
            format!(" Runs ({}) — j/k select · x Rex · g Gate ", runs.len()),
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.surface1))
        .style(Style::default().bg(p.mantle));

    // P1-6: Stateful ListState keeps selected Run scrolled into the visible viewport even at 60x16!
    let mut list_state = ListState::default();
    list_state.select(app.selected_run_index());
    frame.render_stateful_widget(
        List::new(items).block(runs_block),
        panes[0],
        &mut list_state,
    );

    // Right Pane: ASCII Branching Task-History DAG
    let dag_lines = app.selected_run_dag_lines();
    let styled_lines: Vec<Line> = dag_lines
        .iter()
        .map(|l| {
            let color = match l.tone {
                DagLineTone::Header => p.text,
                DagLineTone::Muted => p.subtext0,
                DagLineTone::Normal => p.subtext1,
                DagLineTone::Success => p.status_green,
                DagLineTone::Warning => p.status_yellow,
                DagLineTone::Error => p.status_red,
                DagLineTone::Accent => p.lavender,
                DagLineTone::Stacked => p.teal,
                DagLineTone::Backtrack => p.peach,
                DagLineTone::Wait => p.sky,
                DagLineTone::Takeover => p.mauve,
            };
            let modifier = if matches!(l.tone, DagLineTone::Header | DagLineTone::Accent) {
                Modifier::BOLD
            } else {
                Modifier::empty()
            };
            Line::from(Span::styled(
                l.text.clone(),
                Style::default().fg(color).add_modifier(modifier),
            ))
        })
        .collect();

    let rex_hint = app
        .selected_run()
        .and_then(|r| focusable_attempt_for_run(&app.snapshot, &r.id))
        .and_then(|a| a.mux_handle.as_ref())
        .map(|h| format!(" Rex:{} ", h.session_label))
        .unwrap_or_else(|| " no-rex ".into());

    let dag_block = Block::default()
        .title(Span::styled(
            format!(" Task-History DAG (J/K scroll · s superseded) │{rex_hint}"),
            Style::default().fg(p.teal).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.surface1))
        .style(Style::default().bg(p.base));

    let dag_inner = dag_block.inner(panes[1]);
    let total_dag_rows = exact_wrapped_rows(&styled_lines, dag_inner.width);
    let dag_max = max_scroll_for(total_dag_rows, dag_inner.height);
    app.dag_max_scroll.set(dag_max);
    let clamped_dag_scroll = clamp_scroll(app.dag_scroll, total_dag_rows, dag_inner.height);

    let dag_widget = Paragraph::new(styled_lines)
        .block(dag_block)
        .scroll((clamped_dag_scroll, 0))
        .wrap(Wrap { trim: false });
    frame.render_widget(dag_widget, panes[1]);
}

fn render_gates_view(frame: &mut Frame, app: &App, area: Rect, p: &ThemePalette) {
    let gates = app.pending_gates();
    let selected_id = app.selected_gate().map(|g| g.id.as_str());

    if gates.is_empty() {
        let block = Block::default()
            .title(Span::styled(
                " Pending Interactive Gates (0) ",
                Style::default()
                    .fg(p.status_green)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(p.surface1))
            .style(Style::default().bg(p.mantle));
        frame.render_widget(
            Paragraph::new("All interactive gates are resolved. Every active run is clear.")
                .style(Style::default().fg(p.status_green))
                .block(block),
            area,
        );
        return;
    }

    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(area);

    let items: Vec<ListItem> = gates
        .iter()
        .map(|g| {
            let is_sel = selected_id == Some(g.id.as_str());
            let bg = if is_sel { p.surface0 } else { p.mantle };
            let marker = if is_sel { "▶ " } else { "  " };
            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(marker, Style::default().fg(p.lavender)),
                    Span::styled(
                        format!("[{:?}] ", g.gate_type),
                        Style::default()
                            .fg(p.status_yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        g.id.clone(),
                        Style::default().fg(p.text).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(Span::styled(
                    format!("     run={} · attempt={}", g.run_id, g.attempt_id),
                    Style::default().fg(p.subtext0),
                )),
            ])
            .style(Style::default().bg(bg))
        })
        .collect();

    let list_block = Block::default()
        .title(Span::styled(
            format!(
                " Pending Gates ({}) — Enter/g resolve · x Rex ",
                gates.len()
            ),
            Style::default()
                .fg(p.status_yellow)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.surface1))
        .style(Style::default().bg(p.mantle));
    // P1-6: Stateful ListState keeps selected Gate scrolled into view!
    let mut gate_list_state = ListState::default();
    gate_list_state.select(app.selected_gate_index());
    frame.render_stateful_widget(
        List::new(items).block(list_block),
        panes[0],
        &mut gate_list_state,
    );

    let mut detail_lines = Vec::new();
    if let Some(gate) = app.selected_gate() {
        detail_lines.push(Line::from(Span::styled(
            format!("Gate: {} ({:?})", gate.id, gate.gate_type),
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        )));
        detail_lines.push(Line::from(Span::styled(
            format!("Run: {} · Attempt: {}", gate.run_id, gate.attempt_id),
            Style::default().fg(p.subtext0),
        )));
        detail_lines.push(Line::raw(""));
        match &gate.request {
            GatePayload::Ask { questions } => {
                for (i, q) in questions.iter().enumerate() {
                    detail_lines.push(Line::from(Span::styled(
                        format!("Q{}: {}", i + 1, q.question),
                        Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
                    )));
                    for opt in &q.options {
                        let rec = if opt.recommended {
                            " (Recommended)"
                        } else {
                            ""
                        };
                        detail_lines.push(Line::from(Span::styled(
                            format!("  • {}{rec}", opt.label),
                            Style::default().fg(p.subtext1),
                        )));
                    }
                }
            }
            GatePayload::Brief {
                title,
                goal,
                chunks,
                summary_questions,
                ..
            } => {
                detail_lines.push(Line::from(Span::styled(
                    title.clone(),
                    Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
                )));
                detail_lines.push(Line::from(Span::styled(
                    format!("Goal: {goal}"),
                    Style::default().fg(p.subtext1),
                )));
                let q_count: usize = chunks.iter().map(|c| c.questions.len()).sum::<usize>()
                    + summary_questions.len();
                for (i, c) in chunks.iter().enumerate() {
                    detail_lines.push(Line::from(Span::styled(
                        format!("{}. {} — {}", i + 1, c.title, c.main_point),
                        Style::default().fg(p.text),
                    )));
                }
                if q_count > 0 {
                    detail_lines.push(Line::from(Span::styled(
                        format!("Structured Brief questions: {q_count} (interactive in modal)"),
                        Style::default().fg(p.teal),
                    )));
                }
            }
            GatePayload::Grill {
                topic,
                round,
                question,
                ..
            } => {
                detail_lines.push(Line::from(Span::styled(
                    format!("Grill Round #{round}: {topic}"),
                    Style::default().fg(p.peach).add_modifier(Modifier::BOLD),
                )));
                detail_lines.push(Line::from(Span::styled(
                    question.question.clone(),
                    Style::default().fg(p.text),
                )));
                for opt in &question.options {
                    detail_lines.push(Line::from(Span::styled(
                        format!("  • {}", opt.label),
                        Style::default().fg(p.subtext1),
                    )));
                }
            }
            GatePayload::StageApproval {
                stage_id,
                artifact_ids,
                memory_proposal_ids,
            } => {
                detail_lines.push(Line::from(Span::styled(
                    format!("Stage Approval: {stage_id}"),
                    Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
                )));
                detail_lines.push(Line::from(Span::styled(
                    format!(
                        "Artifacts: {} · Memory proposals: {}",
                        artifact_ids.len(),
                        memory_proposal_ids.len()
                    ),
                    Style::default().fg(p.subtext1),
                )));
            }
            GatePayload::HumanStageDecision {
                stage_id,
                stage_label,
                prompt,
                transitions,
                allow_plan_edit,
                ..
            } => {
                detail_lines.push(Line::from(Span::styled(
                    stage_label.clone().unwrap_or_else(|| stage_id.clone()),
                    Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
                )));
                if let Some(pr) = prompt {
                    detail_lines.push(Line::from(Span::styled(
                        pr.clone(),
                        Style::default().fg(p.text),
                    )));
                }
                detail_lines.push(Line::from(Span::styled(
                    format!(
                        "Transitions: [{}] · allow_plan_edit={allow_plan_edit}",
                        transitions.join(" | ")
                    ),
                    Style::default().fg(p.teal),
                )));
            }
            GatePayload::HarnessSelection {
                stage_id,
                stage_label,
                persona_id,
                blocked_harness_id,
                reason,
                compatible_harness_ids,
                node_id,
                ..
            } => {
                detail_lines.push(Line::from(Span::styled(
                    format!(
                        "Harness Selection: {} (persona={persona_id})",
                        stage_label.clone().unwrap_or_else(|| stage_id.clone())
                    ),
                    Style::default()
                        .fg(p.status_yellow)
                        .add_modifier(Modifier::BOLD),
                )));
                detail_lines.push(Line::from(Span::styled(
                    format!(
                        "Blocked harness: {blocked_harness_id} ({reason:?}) on node {}",
                        node_id.as_str()
                    ),
                    Style::default().fg(p.text),
                )));
                detail_lines.push(Line::from(Span::styled(
                    format!(
                        "Compatible harnesses: [{}]",
                        if compatible_harness_ids.is_empty() {
                            "none".to_string()
                        } else {
                            compatible_harness_ids.join(" | ")
                        }
                    ),
                    Style::default().fg(p.teal),
                )));
            }
        }
        detail_lines.push(Line::raw(""));
        detail_lines.push(Line::from(Span::styled(
            "Press Enter or 'g' to open the interactive Gate Resolution modal.",
            Style::default()
                .fg(p.status_yellow)
                .add_modifier(Modifier::BOLD),
        )));
    }

    let detail_block = Block::default()
        .title(Span::styled(
            " Gate Preview ",
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.surface1))
        .style(Style::default().bg(p.base));
    frame.render_widget(
        Paragraph::new(detail_lines)
            .block(detail_block)
            .wrap(Wrap { trim: false }),
        panes[1],
    );
}

fn render_hub_view(frame: &mut Frame, app: &App, area: Rect, p: &ThemePalette) {
    let mut lines: Vec<Line> = Vec::new();

    lines.push(Line::from(Span::styled(
        format!("PERSONAS ({})", app.snapshot.personas.len()),
        Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
    )));
    for persona in &app.snapshot.personas {
        let primary = persona
            .models
            .first()
            .map(|m| format!("{}/{}:{:?}", m.provider, m.id, m.thinking).to_lowercase())
            .unwrap_or_else(|| "none".into());
        let cap = persona
            .stage_budget_cap_usd
            .map(|c| format!("{c:.2} USD"))
            .unwrap_or_else(|| "unlimited".into());
        lines.push(Line::from(vec![
            Span::styled(
                format!("  • {:<22}", persona.id),
                Style::default().fg(p.text),
            ),
            Span::styled(
                format!("primary={primary:<36}"),
                Style::default().fg(p.teal),
            ),
            Span::styled(format!("cap={cap}"), Style::default().fg(p.subtext0)),
        ]));
    }
    lines.push(Line::raw(""));

    let unacked = app.unacked_awareness_count();
    lines.push(Line::from(Span::styled(
        format!(
            "6-DIMENSION MEMORY ({} docs · {} awareness events, {} unacked · {} proposals)",
            app.snapshot.memory_docs.len(),
            app.snapshot.memory_awareness_events.len(),
            unacked,
            app.snapshot.memory_proposals.len()
        ),
        Style::default().fg(p.teal).add_modifier(Modifier::BOLD),
    )));
    for doc in &app.snapshot.memory_docs {
        let src = if doc.source_kind == MemorySourceKind::InRepo {
            " [in-repo ro]"
        } else {
            ""
        };
        lines.push(Line::from(Span::styled(
            format!(
                "  • [{:?}] {}{src} — {}",
                doc.layer, doc.rel_path, doc.title
            ),
            Style::default().fg(p.subtext1),
        )));
    }
    lines.push(Line::raw(""));

    lines.push(Line::from(Span::styled(
        format!(
            "NODES ({}) & PLUGINS ({})",
            app.snapshot.nodes.len(),
            app.snapshot.plugins.len()
        ),
        Style::default().fg(p.sky).add_modifier(Modifier::BOLD),
    )));
    for node in &app.snapshot.nodes {
        let status_color = if node.health.status == NodeStatus::Online {
            p.status_green
        } else {
            p.subtext0
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("  • {:<16} [{:?}] ", node.id.as_str(), node.health.status),
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "{} ({:?}/{:?}) git={} mux={} pi={}",
                    node.label,
                    node.transport_kind,
                    node.mux_kind,
                    if node.health.git_available {
                        "✓"
                    } else {
                        "✗"
                    },
                    if node.health.mux_available {
                        "✓"
                    } else {
                        "✗"
                    },
                    if node.health.harness_available {
                        "✓"
                    } else {
                        "✗"
                    },
                ),
                Style::default().fg(p.subtext1),
            ),
        ]));
    }
    for plugin in &app.snapshot.plugins {
        lines.push(Line::from(Span::styled(
            format!(
                "  • plugin: {} v{} ({}) [{}]",
                plugin.name,
                plugin.version,
                if plugin.builtin { "core" } else { "stdio-rpc" },
                plugin.capabilities.join(", ")
            ),
            Style::default().fg(p.subtext0),
        )));
    }
    lines.push(Line::raw(""));

    let total_cost: f64 = app
        .snapshot
        .telemetry_summaries
        .iter()
        .map(|t| t.total_cost_usd)
        .sum();
    let total_in: u64 = app
        .snapshot
        .telemetry_summaries
        .iter()
        .map(|t| t.total_input_tokens)
        .sum();
    let total_out: u64 = app
        .snapshot
        .telemetry_summaries
        .iter()
        .map(|t| t.total_output_tokens)
        .sum();
    let total_failovers: u32 = app
        .snapshot
        .telemetry_summaries
        .iter()
        .map(|t| t.model_failover_count)
        .sum();
    lines.push(Line::from(Span::styled(
        format!(
            "TELEMETRY ({} runs · {:.2} USD · {} in / {} out · {} failover(s)) · FEEDBACK ({})",
            app.snapshot.telemetry_summaries.len(),
            total_cost,
            total_in,
            total_out,
            total_failovers,
            app.snapshot.feedback_items.len()
        ),
        Style::default()
            .fg(p.status_green)
            .add_modifier(Modifier::BOLD),
    )));

    let block = Block::default()
        .title(Span::styled(
            " Factory Hub Summary (j/k scroll · f feedback · t theme) ",
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.surface1))
        .style(Style::default().bg(p.base));
    let inner = block.inner(area);
    let total_rows = exact_wrapped_rows(&lines, inner.width);
    let hub_max = max_scroll_for(total_rows, inner.height);
    app.hub_max_scroll.set(hub_max);
    let clamped_scroll = clamp_scroll(app.hub_scroll, total_rows, inner.height);

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .scroll((clamped_scroll, 0))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_footer(frame: &mut Frame, app: &App, area: Rect, p: &ThemePalette) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(area);

    let toast_line = if let Some(ref toast) = app.toast {
        let color = match toast.tone {
            ToastTone::Info => p.sky,
            ToastTone::Success => p.status_green,
            ToastTone::Warn => p.status_yellow,
            ToastTone::Error => p.status_red,
        };
        Line::from(Span::styled(
            format!(" {} ", toast.message),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ))
    } else {
        let attn = app.attention_count();
        let summary = if attn > 0 {
            format!(
                " {attn} run(s) need attention — press 'g' to resolve gate or 'x' to jump into Rex pane."
            )
        } else {
            " All runs healthy.".into()
        };
        Line::from(Span::styled(summary, Style::default().fg(p.subtext0)))
    };
    frame.render_widget(
        Paragraph::new(toast_line).style(Style::default().bg(p.mantle)),
        rows[0],
    );

    let keys = Line::from(vec![
        Span::styled(
            " 1-3/Tab",
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Views  ", Style::default().fg(p.subtext0)),
        Span::styled(
            "j/k",
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Select  ", Style::default().fg(p.subtext0)),
        Span::styled(
            "J/K",
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Scroll DAG  ", Style::default().fg(p.subtext0)),
        Span::styled(
            "g",
            Style::default()
                .fg(p.status_yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Gate  ", Style::default().fg(p.subtext0)),
        Span::styled(
            "x",
            Style::default().fg(p.teal).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Rex Jump  ", Style::default().fg(p.subtext0)),
        Span::styled(
            "f",
            Style::default().fg(p.peach).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Feedback  ", Style::default().fg(p.subtext0)),
        Span::styled(
            "t",
            Style::default().fg(p.mauve).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Theme  ", Style::default().fg(p.subtext0)),
        Span::styled("s", Style::default().fg(p.sky).add_modifier(Modifier::BOLD)),
        Span::styled(" Plans  ", Style::default().fg(p.subtext0)),
        Span::styled(
            "r",
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Refresh  ", Style::default().fg(p.subtext0)),
        Span::styled(
            "?",
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Help  ", Style::default().fg(p.subtext0)),
        Span::styled(
            "q",
            Style::default()
                .fg(p.status_red)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Quit", Style::default().fg(p.subtext0)),
    ]);
    frame.render_widget(
        Paragraph::new(keys).style(Style::default().bg(p.crust)),
        rows[1],
    );
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}

/// P1-7: Gate modal uses a pinned header + auto-scrolled body keeping the active control visible + pinned action bar!
fn render_gate_modal(
    frame: &mut Frame,
    app: &App,
    gm: &GateModalState,
    area: Rect,
    p: &ThemePalette,
) {
    let popup = centered_rect(80, 78, area);
    frame.render_widget(Clear, popup);

    let outer_block = Block::default()
        .title(Span::styled(
            " Resolve Interactive Gate ",
            Style::default()
                .fg(p.status_yellow)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.status_yellow))
        .style(Style::default().bg(p.mantle));
    let inner = outer_block.inner(popup);
    frame.render_widget(outer_block, popup);

    let header_h = if gm.error.is_some() { 2 } else { 1 };
    let modal_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_h),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);

    // Pinned Header
    let mut header_lines = vec![Line::from(Span::styled(
        format!("Gate `{}` · Run `{}`", gm.gate_id, gm.run_id),
        Style::default().fg(p.subtext0),
    ))];
    if let Some(ref err) = gm.error {
        header_lines.push(Line::from(Span::styled(
            format!("Error: {err}"),
            Style::default()
                .fg(p.status_red)
                .add_modifier(Modifier::BOLD),
        )));
    }
    frame.render_widget(
        Paragraph::new(header_lines).style(Style::default().bg(p.mantle)),
        modal_rows[0],
    );

    // Special two-pane layout for Brief so long chunk content scrolls independently by visual rows
    // without ever scrolling the beginning away before the user can read & acknowledge (P1)!
    if let GateModalKind::Brief {
        title,
        goal,
        chunk_lines,
        chunk_scroll,
        acknowledged,
        questions,
        focus,
        notes,
    } = &gm.kind
    {
        let brief_panes = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
            .split(modal_rows[1]);

        // Top pane: Independently scrollable Brief Chunks (compact bottom-only divider saves vertical rows at 60x16!)
        let mut preview_lines = vec![Line::from(vec![
            Span::styled(
                title.clone(),
                Style::default().fg(p.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" — {goal}"), Style::default().fg(p.subtext0)),
        ])];
        for cl in chunk_lines {
            preview_lines.push(Line::from(Span::styled(
                cl.clone(),
                Style::default().fg(p.subtext1),
            )));
        }
        let chunk_border_color = if *focus == BriefFocus::Chunks {
            p.lavender
        } else {
            p.surface1
        };
        let chunk_block = Block::default()
            .borders(Borders::BOTTOM)
            .border_style(Style::default().fg(chunk_border_color))
            .style(Style::default().bg(p.base));
        let chunk_inner = chunk_block.inner(brief_panes[0]);
        let total_chunk_rows = exact_wrapped_rows(&preview_lines, chunk_inner.width);
        let chunk_max = max_scroll_for(total_chunk_rows, chunk_inner.height);
        app.brief_chunk_max_scroll.set(chunk_max);
        let clamped_chunk_scroll =
            clamp_scroll(*chunk_scroll, total_chunk_rows, chunk_inner.height);
        frame.render_widget(
            Paragraph::new(preview_lines)
                .block(chunk_block)
                .scroll((clamped_chunk_scroll, 0))
                .wrap(Wrap { trim: false }),
            brief_panes[0],
        );

        // Bottom pane: Acknowledge + Structured Questions + Notes (independently focus-end scrolled!)
        let mut ctrl_lines: Vec<Line> = Vec::new();
        let mut ctrl_focus_idx: usize = 0;

        if *focus == BriefFocus::Chunks {
            ctrl_focus_idx = ctrl_lines.len();
        }
        ctrl_lines.push(Line::from(Span::styled(
            format!(
                "{} {} Acknowledge Brief (Space)",
                if *focus == BriefFocus::Chunks {
                    "▶"
                } else {
                    " "
                },
                if *acknowledged { "[x]" } else { "[ ]" }
            ),
            Style::default()
                .fg(if *acknowledged {
                    p.status_green
                } else if *focus == BriefFocus::Chunks {
                    p.lavender
                } else {
                    p.subtext1
                })
                .add_modifier(if *acknowledged || *focus == BriefFocus::Chunks {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        )));

        if !questions.is_empty() {
            for (q_idx, q) in questions.iter().enumerate() {
                let opts_focused = *focus == BriefFocus::QuestionOptions(q_idx);
                let custom_focused = *focus == BriefFocus::QuestionCustom(q_idx);
                ctrl_lines.push(Line::from(Span::styled(
                    format!("Q{}: {}", q_idx + 1, q.question.question),
                    Style::default()
                        .fg(if opts_focused || custom_focused {
                            p.lavender
                        } else {
                            p.text
                        })
                        .add_modifier(Modifier::BOLD),
                )));
                for (o_idx, opt) in q.question.options.iter().enumerate() {
                    let is_cur = opts_focused && o_idx == q.cursor;
                    let is_sel = q.selected.contains(&o_idx);
                    if is_cur {
                        ctrl_focus_idx = ctrl_lines.len();
                    }
                    let box_char = if q.question.multi_select {
                        if is_sel { "[x]" } else { "[ ]" }
                    } else if is_sel {
                        "(●)"
                    } else {
                        "( )"
                    };
                    let rec = if opt.recommended { " ★" } else { "" };
                    ctrl_lines.push(Line::from(Span::styled(
                        format!(
                            "  {} {} {}{rec}",
                            if is_cur { "▶" } else { " " },
                            box_char,
                            opt.label
                        ),
                        Style::default().fg(if is_sel {
                            p.status_green
                        } else if is_cur {
                            p.lavender
                        } else {
                            p.subtext1
                        }),
                    )));
                }
                if custom_focused {
                    ctrl_focus_idx = ctrl_lines.len();
                }
                ctrl_lines.push(Line::from(Span::styled(
                    format!(
                        "  {} Custom{}: {}",
                        if custom_focused { "▶" } else { " " },
                        if custom_focused { " [typing]" } else { "" },
                        q.custom
                    ),
                    Style::default().fg(if custom_focused {
                        p.lavender
                    } else {
                        p.subtext0
                    }),
                )));
            }
        }

        if *focus == BriefFocus::Notes {
            ctrl_focus_idx = ctrl_lines.len();
        }
        ctrl_lines.push(Line::from(Span::styled(
            format!(
                "{} Notes{}: {}",
                if *focus == BriefFocus::Notes {
                    "▶"
                } else {
                    " "
                },
                if *focus == BriefFocus::Notes {
                    " [typing]"
                } else {
                    " (Tab)"
                },
                notes
            ),
            Style::default().fg(if *focus == BriefFocus::Notes {
                p.lavender
            } else {
                p.subtext1
            }),
        )));

        let ctrl_focus_end = exact_wrapped_rows(
            &ctrl_lines[..(ctrl_focus_idx + 1).min(ctrl_lines.len())],
            brief_panes[1].width,
        );
        let ctrl_total = exact_wrapped_rows(&ctrl_lines, brief_panes[1].width);
        let ctrl_scroll =
            scroll_to_keep_focus_end_visible(ctrl_focus_end, ctrl_total, brief_panes[1].height);

        frame.render_widget(
            Paragraph::new(ctrl_lines)
                .style(Style::default().bg(p.mantle))
                .scroll((ctrl_scroll, 0))
                .wrap(Wrap { trim: false }),
            brief_panes[1],
        );

        let action_text = if modal_rows[2].width >= 66 {
            "Space: Select/Ack  ·  Tab: Next Field  ·  Enter: Submit  ·  Esc: Cancel"
        } else {
            "Space:Ack/Sel Tab:Next Enter:OK Esc:X"
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                action_text,
                Style::default()
                    .fg(p.status_yellow)
                    .add_modifier(Modifier::BOLD),
            )))
            .style(Style::default().bg(p.surface0)),
            modal_rows[2],
        );
        return;
    }

    // Scrollable Body tracking active control line (Ask, Grill, StageApproval, HumanStageDecision)
    let mut body: Vec<Line> = Vec::new();
    let mut focus_line_idx: usize = 0;

    match &gm.kind {
        GateModalKind::HarnessSelection {
            stage_label,
            persona_id,
            blocked_harness_id,
            reason,
            compatible_harness_ids,
            node_id,
            cursor,
            selected_idx,
            allow_apply_to_run,
            apply_to_run,
            ..
        } => {
            body.push(Line::from(Span::styled(
                format!("Harness Selection: {stage_label} (persona={persona_id})"),
                Style::default()
                    .fg(p.status_yellow)
                    .add_modifier(Modifier::BOLD),
            )));
            body.push(Line::from(Span::styled(
                format!(
                    "Blocked: {blocked_harness_id} ({reason:?}) on node {}",
                    node_id.as_str()
                ),
                Style::default().fg(p.subtext0),
            )));
            if compatible_harness_ids.is_empty() {
                body.push(Line::from(Span::styled(
                    "No compatible Pi harness is enabled on this node.",
                    Style::default().fg(p.status_red),
                )));
            } else {
                for (i, hid) in compatible_harness_ids.iter().enumerate() {
                    if i == *cursor {
                        focus_line_idx = body.len();
                    }
                    let marker = if *selected_idx == Some(i) {
                        "●"
                    } else {
                        "○"
                    };
                    let style = if i == *cursor {
                        Style::default()
                            .fg(p.accent_fg)
                            .bg(p.lavender)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(p.text)
                    };
                    body.push(Line::from(Span::styled(format!(" {marker} {hid} "), style)));
                }
            }
            if *allow_apply_to_run {
                body.push(Line::from(Span::styled(
                    format!(
                        "Scope ('r' toggle): {}",
                        if *apply_to_run {
                            "[x] Switch Run default for remaining stages"
                        } else {
                            "[ ] This stage only (default)"
                        }
                    ),
                    Style::default().fg(p.teal),
                )));
            }
        }
        GateModalKind::StageApproval {
            stage_id,
            approved,
            note,
            editing_note,
        } => {
            body.push(Line::from(Span::styled(
                format!("Stage Approval: {stage_id}"),
                Style::default().fg(p.text).add_modifier(Modifier::BOLD),
            )));
            if !*editing_note {
                focus_line_idx = body.len();
            }
            let approve_sel = *approved == Some(true);
            let revise_sel = *approved == Some(false);
            body.push(Line::from(vec![
                Span::styled(
                    "Decision ('a' approve / 'r' revise): ",
                    Style::default().fg(p.text),
                ),
                Span::styled(
                    if approve_sel {
                        " [● APPROVE] "
                    } else {
                        "  ○ APPROVE  "
                    },
                    Style::default()
                        .fg(if approve_sel { p.accent_fg } else { p.subtext0 })
                        .bg(if approve_sel { p.status_green } else { p.base })
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    if revise_sel {
                        " [● REVISE] "
                    } else {
                        "  ○ REVISE  "
                    },
                    Style::default()
                        .fg(if revise_sel { p.accent_fg } else { p.subtext0 })
                        .bg(if revise_sel { p.status_red } else { p.base })
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            body.push(Line::raw(""));
            if *editing_note {
                focus_line_idx = body.len();
            }
            body.push(Line::from(Span::styled(
                format!(
                    "Note{}: {}",
                    if *editing_note {
                        " [typing]"
                    } else {
                        " (Tab to edit)"
                    },
                    note
                ),
                Style::default().fg(if *editing_note {
                    p.lavender
                } else {
                    p.subtext1
                }),
            )));
        }
        GateModalKind::HumanStageDecision {
            stage_label,
            prompt,
            transitions,
            cursor,
            selected_idx,
            concurrency_report,
            concurrency_error,
            acknowledge_blockers,
            note,
            editing_note,
            ..
        } => {
            body.push(Line::from(Span::styled(
                stage_label.clone(),
                Style::default().fg(p.text).add_modifier(Modifier::BOLD),
            )));
            if let Some(pr) = prompt {
                body.push(Line::from(Span::styled(
                    pr.clone(),
                    Style::default().fg(p.subtext1),
                )));
            }
            if let Some(err) = concurrency_error {
                body.push(Line::raw(""));
                body.push(Line::from(Span::styled(
                    format!("Concurrency report load error: {err}"),
                    Style::default().fg(p.status_red),
                )));
            }
            if let Some(conc) = concurrency_report {
                body.push(Line::raw(""));
                body.push(Line::from(Span::styled(
                    format!(
                        "BMAD Concurrency: {} wave(s) · max parallel {}/{} · {} finding(s)  (PgUp/PgDn or [/] scroll)",
                        conc.waves.len(),
                        conc.effective_max_parallelism,
                        conc.theoretical_max_parallelism,
                        conc.findings.len()
                    ),
                    Style::default().fg(p.teal).add_modifier(Modifier::BOLD),
                )));
                // P2 #12: ALWAYS render ALL `Blocker` findings FIRST (never clipped behind advisories!),
                // followed by up to 3 Warning/Advisory findings + explicit overflow count!
                let blockers: Vec<&PlanConcurrencyFinding> = conc
                    .findings
                    .iter()
                    .filter(|f| f.severity == ConcurrencyFindingSeverity::Blocker)
                    .collect();
                let non_blockers: Vec<&PlanConcurrencyFinding> = conc
                    .findings
                    .iter()
                    .filter(|f| f.severity != ConcurrencyFindingSeverity::Blocker)
                    .collect();
                for f in &blockers {
                    body.push(Line::from(Span::styled(
                        format!("  [Blocker] {}: {}", f.change_ids.join(","), f.detail),
                        Style::default()
                            .fg(p.status_red)
                            .add_modifier(Modifier::BOLD),
                    )));
                }
                for f in non_blockers.iter().take(3) {
                    let sev_color = match f.severity {
                        ConcurrencyFindingSeverity::Warning => p.status_yellow,
                        _ => p.subtext1,
                    };
                    body.push(Line::from(Span::styled(
                        format!(
                            "  [{:?}] {}: {}",
                            f.severity,
                            f.change_ids.join(","),
                            f.detail
                        ),
                        Style::default().fg(sev_color),
                    )));
                }
                if non_blockers.len() > 3 {
                    body.push(Line::from(Span::styled(
                        format!(
                            "  … +{} additional warning/advisory finding(s)",
                            non_blockers.len() - 3
                        ),
                        Style::default().fg(p.subtext0),
                    )));
                }
                if !blockers.is_empty() {
                    body.push(Line::from(Span::styled(
                        format!(
                            "  [{}] Acknowledge {} concurrency blocker(s) (press 'b' to toggle)",
                            if *acknowledge_blockers { "x" } else { " " },
                            blockers.len()
                        ),
                        Style::default().fg(if *acknowledge_blockers {
                            p.status_green
                        } else {
                            p.status_red
                        }),
                    )));
                }
            }
            body.push(Line::raw(""));
            body.push(Line::from(Span::styled(
                "Select Transition (↑/↓ move · Space confirm selection):",
                Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
            )));
            for (idx, tr) in transitions.iter().enumerate() {
                let is_cur = !*editing_note && idx == *cursor;
                let is_sel = *selected_idx == Some(idx);
                if is_cur {
                    focus_line_idx = body.len();
                }
                body.push(Line::from(Span::styled(
                    format!(
                        "{} {} {}",
                        if is_cur { "▶" } else { " " },
                        if is_sel { "(●)" } else { "( )" },
                        tr
                    ),
                    Style::default()
                        .fg(if is_sel {
                            p.status_green
                        } else if is_cur {
                            p.lavender
                        } else {
                            p.subtext1
                        })
                        .add_modifier(if is_sel || is_cur {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                )));
            }
            body.push(Line::raw(""));
            if *editing_note {
                focus_line_idx = body.len();
            }
            body.push(Line::from(Span::styled(
                format!(
                    "Optional Note{}: {}",
                    if *editing_note {
                        " [typing]"
                    } else {
                        " (Tab to edit)"
                    },
                    note
                ),
                Style::default().fg(if *editing_note {
                    p.lavender
                } else {
                    p.subtext1
                }),
            )));
        }
        GateModalKind::Ask {
            questions,
            active_q,
            editing_custom,
        } => {
            if let Some(q) = questions.get(*active_q) {
                body.push(Line::from(Span::styled(
                    format!(
                        "Question {}/{}: {}  (Space select · Tab custom/next Q)",
                        active_q + 1,
                        questions.len(),
                        q.question.question
                    ),
                    Style::default().fg(p.text).add_modifier(Modifier::BOLD),
                )));
                body.push(Line::raw(""));
                for (i, opt) in q.question.options.iter().enumerate() {
                    let is_cur = !*editing_custom && i == q.cursor;
                    let is_sel = q.selected.contains(&i);
                    if is_cur {
                        focus_line_idx = body.len();
                    }
                    let box_char = if q.question.multi_select {
                        if is_sel { "[x]" } else { "[ ]" }
                    } else if is_sel {
                        "(●)"
                    } else {
                        "( )"
                    };
                    let rec = if opt.recommended { " ★" } else { "" };
                    body.push(Line::from(Span::styled(
                        format!(
                            "{} {} {}{rec}",
                            if is_cur { "▶" } else { " " },
                            box_char,
                            opt.label
                        ),
                        Style::default()
                            .fg(if is_sel {
                                p.status_green
                            } else if is_cur {
                                p.lavender
                            } else {
                                p.text
                            })
                            .add_modifier(if is_sel || is_cur {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    )));
                }
                body.push(Line::raw(""));
                if *editing_custom {
                    focus_line_idx = body.len();
                }
                body.push(Line::from(Span::styled(
                    format!(
                        "Custom Answer{}: {}",
                        if *editing_custom {
                            " [typing]"
                        } else {
                            " (Tab to edit)"
                        },
                        q.custom
                    ),
                    Style::default().fg(if *editing_custom {
                        p.lavender
                    } else {
                        p.subtext1
                    }),
                )));
            }
        }
        GateModalKind::Brief { .. } => {
            unreachable!("Brief uses dedicated two-pane layout above")
        }
        GateModalKind::Grill {
            topic,
            round,
            prior_count,
            draft,
            editing_custom,
        } => {
            body.push(Line::from(Span::styled(
                format!("Grill Round #{round}: {topic} ({prior_count} prior decision(s))"),
                Style::default().fg(p.peach).add_modifier(Modifier::BOLD),
            )));
            body.push(Line::from(Span::styled(
                draft.question.question.clone(),
                Style::default().fg(p.text).add_modifier(Modifier::BOLD),
            )));
            body.push(Line::raw(""));
            for (i, opt) in draft.question.options.iter().enumerate() {
                let is_cur = !*editing_custom && i == draft.cursor;
                let is_sel = draft.selected.contains(&i);
                if is_cur {
                    focus_line_idx = body.len();
                }
                let rec = if opt.recommended { " ★" } else { "" };
                body.push(Line::from(Span::styled(
                    format!(
                        "{} {} {}{rec}",
                        if is_cur { "▶" } else { " " },
                        if is_sel { "(●)" } else { "( )" },
                        opt.label
                    ),
                    Style::default()
                        .fg(if is_sel {
                            p.status_green
                        } else if is_cur {
                            p.lavender
                        } else {
                            p.text
                        })
                        .add_modifier(if is_sel || is_cur {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                )));
            }
            body.push(Line::raw(""));
            if *editing_custom {
                focus_line_idx = body.len();
            }
            body.push(Line::from(Span::styled(
                format!(
                    "Custom Answer{}: {}",
                    if *editing_custom {
                        " [typing]"
                    } else {
                        " (Tab to edit)"
                    },
                    draft.custom
                ),
                Style::default().fg(if *editing_custom {
                    p.lavender
                } else {
                    p.subtext1
                }),
            )));
        }
    }

    let focus_end_slice = &body[..(focus_line_idx + 1).min(body.len())];
    let focus_end_row = exact_wrapped_rows(focus_end_slice, modal_rows[1].width);
    let total_body_rows = exact_wrapped_rows(&body, modal_rows[1].width);
    let max_body_scroll =
        u16::try_from(total_body_rows.saturating_sub(usize::from(modal_rows[1].height)))
            .unwrap_or(u16::MAX);
    let body_scroll = match &gm.kind {
        GateModalKind::HumanStageDecision {
            report_scroll: Some(y),
            ..
        } => (*y).min(max_body_scroll),
        _ => scroll_to_keep_focus_end_visible(focus_end_row, total_body_rows, modal_rows[1].height),
    };

    frame.render_widget(
        Paragraph::new(body)
            .style(Style::default().bg(p.mantle))
            .scroll((body_scroll, 0))
            .wrap(Wrap { trim: false }),
        modal_rows[1],
    );

    let action_text = if modal_rows[2].width >= 66 {
        "Space: Select  ·  Tab: Next Field  ·  Enter: Submit  ·  Esc: Cancel"
    } else {
        "Space:Sel Tab:Next Enter:Submit Esc:Cancel"
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            action_text,
            Style::default()
                .fg(p.status_yellow)
                .add_modifier(Modifier::BOLD),
        )))
        .style(Style::default().bg(p.surface0)),
        modal_rows[2],
    );
}

fn render_feedback_modal(frame: &mut Frame, fb: &FeedbackModalState, area: Rect, p: &ThemePalette) {
    let popup = centered_rect(80, 74, area);
    frame.render_widget(Clear, popup);

    let outer = Block::default()
        .title(Span::styled(
            " Global Local Feedback ",
            Style::default().fg(p.peach).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.peach))
        .style(Style::default().bg(p.mantle));
    let inner = outer.inner(popup);
    frame.render_widget(outer, popup);

    let err_h = if fb.error.is_some() { 1 } else { 0 };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(err_h),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);

    if let Some(ref err) = fb.error {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("Error: {err}"),
                Style::default()
                    .fg(p.status_red)
                    .add_modifier(Modifier::BOLD),
            )))
            .style(Style::default().bg(p.mantle)),
            rows[0],
        );
    }

    let kind_spans: Vec<Span> = FEEDBACK_KINDS
        .iter()
        .enumerate()
        .flat_map(|(idx, kind)| {
            let sel = idx == fb.kind_idx;
            let s = Span::styled(
                format!(" {:?} ", kind),
                Style::default()
                    .fg(if sel { p.accent_fg } else { p.subtext0 })
                    .bg(if sel { p.peach } else { p.base })
                    .add_modifier(if sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            );
            vec![s, Span::raw(" ")]
        })
        .collect();

    let mut lines = vec![Line::from(Span::styled(
        format!(
            "Context: route={} · run={} · stage={}",
            fb.route,
            fb.run_id.as_deref().unwrap_or("none"),
            fb.stage_id.as_deref().unwrap_or("none")
        ),
        Style::default().fg(p.subtext0),
    ))];
    lines.push(Line::raw(""));

    let mut focus_line_idx = 0usize;
    if fb.active_field == FeedbackField::Kind {
        focus_line_idx = lines.len();
    }
    let mut kind_line = vec![Span::styled(
        if fb.active_field == FeedbackField::Kind {
            "▶ Kind (←/→): "
        } else {
            "  Kind: "
        },
        Style::default().fg(if fb.active_field == FeedbackField::Kind {
            p.lavender
        } else {
            p.subtext0
        }),
    )];
    kind_line.extend(kind_spans);
    lines.push(Line::from(kind_line));
    lines.push(Line::raw(""));

    if fb.active_field == FeedbackField::Title {
        focus_line_idx = lines.len();
    }
    lines.push(Line::from(Span::styled(
        format!(
            "{} Title: {}",
            if fb.active_field == FeedbackField::Title {
                "▶"
            } else {
                " "
            },
            fb.title
        ),
        Style::default()
            .fg(if fb.active_field == FeedbackField::Title {
                p.lavender
            } else {
                p.text
            })
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::raw(""));

    if fb.active_field == FeedbackField::Notes {
        focus_line_idx = lines.len();
    }
    lines.push(Line::from(Span::styled(
        format!(
            "{} Notes: {}",
            if fb.active_field == FeedbackField::Notes {
                "▶"
            } else {
                " "
            },
            fb.notes
        ),
        Style::default().fg(if fb.active_field == FeedbackField::Notes {
            p.lavender
        } else {
            p.subtext1
        }),
    )));

    let focus_end_row = exact_wrapped_rows(
        &lines[..(focus_line_idx + 1).min(lines.len())],
        rows[1].width,
    );
    let total_rows = exact_wrapped_rows(&lines, rows[1].width);
    let scroll = scroll_to_keep_focus_end_visible(focus_end_row, total_rows, rows[1].height);

    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(p.mantle))
            .scroll((scroll, 0))
            .wrap(Wrap { trim: false }),
        rows[1],
    );

    let fb_hint = if rows[2].width >= 60 {
        "Tab: Next Field  ·  Enter: Save Local Feedback  ·  Esc: Cancel"
    } else {
        "Tab:Field Enter:Save Esc:Cancel"
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            fb_hint,
            Style::default().fg(p.peach).add_modifier(Modifier::BOLD),
        )))
        .style(Style::default().bg(p.surface0)),
        rows[2],
    );
}

/// Dedicated wrapped modal displaying a 1-line explanation + reserved scrollable copyable Rex CLI command (RFC-001 §181).
#[allow(clippy::too_many_arguments)]
fn render_rex_fallback_modal(
    frame: &mut Frame,
    app: &App,
    attempt_id: &str,
    reason: &str,
    cli_command: &str,
    scroll: u16,
    area: Rect,
    p: &ThemePalette,
) {
    let popup = centered_rect(86, 68, area);
    frame.render_widget(Clear, popup);

    let outer = Block::default()
        .title(Span::styled(
            " Rex Focus Command (Copyable) ",
            Style::default().fg(p.teal).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.teal))
        .style(Style::default().bg(p.mantle));
    let inner = outer.inner(popup);
    frame.render_widget(outer, popup);

    // Reserve dedicated command space: 1-line clipped reason + scrollable command box + 1-line footer!
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("Attempt: {attempt_id}"),
            Style::default().fg(p.subtext0),
        )))
        .style(Style::default().bg(p.mantle)),
        rows[0],
    );
    // Single-line explanation so arbitrary stderr / client lists NEVER push the command off-screen!
    let single_line_reason = reason.replace(['\r', '\n'], " ");
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            single_line_reason,
            Style::default().fg(p.subtext1),
        )))
        .style(Style::default().bg(p.mantle)),
        rows[1],
    );

    let cmd_lines = vec![Line::from(Span::styled(
        cli_command.to_string(),
        Style::default()
            .fg(p.status_green)
            .bg(p.base)
            .add_modifier(Modifier::BOLD),
    ))];
    let cmd_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.surface1))
        .style(Style::default().bg(p.base));
    let cmd_inner = cmd_block.inner(rows[2]);
    let total_cmd_rows = exact_wrapped_rows(&cmd_lines, cmd_inner.width);
    let cmd_max = max_scroll_for(total_cmd_rows, cmd_inner.height);
    app.rex_fallback_max_scroll.set(cmd_max);
    let clamped = clamp_scroll(scroll, total_cmd_rows, cmd_inner.height);

    frame.render_widget(
        Paragraph::new(cmd_lines)
            .block(cmd_block)
            .scroll((clamped, 0))
            .wrap(Wrap { trim: false }),
        rows[2],
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "↑/↓ Scroll Cmd  ·  Enter/Esc: Close",
            Style::default().fg(p.teal).add_modifier(Modifier::BOLD),
        )))
        .style(Style::default().bg(p.surface0)),
        rows[3],
    );
}

fn render_backlog_start_modal(
    frame: &mut Frame,
    items: &[crate::app::BacklogItemOption],
    cursor: usize,
    area: Rect,
    p: &ThemePalette,
) {
    let popup = centered_rect(82, 68, area);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.lavender))
        .style(Style::default().bg(p.mantle).fg(p.text))
        .title(Span::styled(
            " Start Queued Backlog Requirement (j/k select · Enter start · Esc cancel) ",
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let list_items: Vec<ListItem> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let marker = if idx == cursor { "▸ " } else { "  " };
            let ext = item
                .external_key
                .as_deref()
                .map(|k| format!("[{k}] "))
                .unwrap_or_default();
            let style = if idx == cursor {
                Style::default()
                    .bg(p.surface0)
                    .fg(p.text)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(p.subtext1)
            };
            ListItem::new(Line::from(vec![
                Span::styled(marker, Style::default().fg(p.lavender)),
                Span::styled(
                    format!("[{}] ", item.project_label),
                    Style::default().fg(p.teal),
                ),
                Span::styled(ext, Style::default().fg(p.status_yellow)),
                Span::styled(item.title.clone(), style),
            ]))
        })
        .collect();
    let list = List::new(list_items)
        .style(Style::default().bg(p.mantle))
        .highlight_style(
            Style::default()
                .bg(p.surface0)
                .fg(p.text)
                .add_modifier(Modifier::BOLD),
        );
    let mut list_state = ListState::default().with_selected(Some(cursor));
    frame.render_stateful_widget(list, inner, &mut list_state);
}

fn render_help_modal(frame: &mut Frame, area: Rect, p: &ThemePalette) {
    let popup = centered_rect(68, 62, area);
    frame.render_widget(Clear, popup);

    let lines = vec![
        Line::from(Span::styled(
            "aifragments-factory — Native Ratatui Cockpit Keybindings",
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            "  1 / 2 / 3 / Tab  Switch between Runs+DAG, Pending Gates, and Hub Summary",
            Style::default().fg(p.subtext1),
        )),
        Line::from(Span::styled(
            "  j / k or ↑ / ↓   Select Run or Pending Gate (scroll Hub)",
            Style::default().fg(p.subtext1),
        )),
        Line::from(Span::styled(
            "  J / K / PgUp/Dn  Scroll the ASCII Branching Task-History DAG",
            Style::default().fg(p.subtext1),
        )),
        Line::from(Span::styled(
            "  g / Enter        Open Interactive Gate Modal (selected run on Runs tab)",
            Style::default().fg(p.status_yellow),
        )),
        Line::from(Span::styled(
            "  x                One-key Rex Focus Jump (focus active pane)",
            Style::default().fg(p.teal),
        )),
        Line::from(Span::styled(
            "  f                Global Local Feedback Hotkey (SQLite)",
            Style::default().fg(p.peach),
        )),
        Line::from(Span::styled(
            "  t                Toggle Catppuccin Macchiato (Dark) / Latte (Light)",
            Style::default().fg(p.mauve),
        )),
        Line::from(Span::styled(
            "  s                Toggle Superseded Plan visibility in ASCII DAG",
            Style::default().fg(p.sky),
        )),
        Line::from(Span::styled(
            "  r                Force immediate snapshot refresh",
            Style::default().fg(p.subtext1),
        )),
        Line::from(Span::styled(
            "  q / Ctrl-C       Exit cockpit cleanly",
            Style::default().fg(p.status_red),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            "Press Esc or '?' to close.",
            Style::default().fg(p.lavender),
        )),
    ];

    let block = Block::default()
        .title(Span::styled(
            " Help ",
            Style::default().fg(p.lavender).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.lavender))
        .style(Style::default().bg(p.mantle));

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn color_to_hex(color: Color, fallback: &str) -> String {
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        _ => fallback.to_string(),
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Export a rendered Ratatui `Buffer` to a crisp self-contained SVG terminal screenshot.
pub fn buffer_to_svg(buf: &Buffer, palette: ThemePalette) -> String {
    let cols = buf.area.width as usize;
    let rows = buf.area.height as usize;
    let cell_w = 8.4_f64;
    let cell_h = 17.0_f64;
    let pad_x = 16.0_f64;
    let pad_y = 16.0_f64;
    let width = (cols as f64 * cell_w + pad_x * 2.0).ceil();
    let height = (rows as f64 * cell_h + pad_y * 2.0).ceil();

    let default_bg = color_to_hex(palette.crust, "#181926");
    let default_fg = color_to_hex(palette.text, "#cad3f5");

    let mut svg = String::with_capacity(cols * rows * 16);
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">\n"
    ));
    svg.push_str(&format!(
        "<rect width=\"100%\" height=\"100%\" rx=\"10\" fill=\"{default_bg}\"/>\n"
    ));
    svg.push_str("<g font-family=\"ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace\" font-size=\"13\">\n");

    for y in 0..rows {
        let py = pad_y + y as f64 * cell_h;
        let mut x = 0;
        while x < cols {
            let cell = &buf[(x as u16, y as u16)];
            let bg = color_to_hex(cell.bg, &default_bg);
            let start_x = x;
            while x < cols && color_to_hex(buf[(x as u16, y as u16)].bg, &default_bg) == bg {
                x += 1;
            }
            if bg != default_bg {
                let rx = pad_x + start_x as f64 * cell_w;
                let rw = (x - start_x) as f64 * cell_w + 0.5;
                svg.push_str(&format!(
                    "<rect x=\"{rx:.1}\" y=\"{py:.1}\" width=\"{rw:.1}\" height=\"{cell_h:.1}\" fill=\"{bg}\"/>\n"
                ));
            }
        }
        let mut x = 0;
        while x < cols {
            let cell = &buf[(x as u16, y as u16)];
            let fg = color_to_hex(cell.fg, &default_fg);
            let bold = cell.modifier.contains(Modifier::BOLD);
            let start_x = x;
            let mut run = String::new();
            while x < cols {
                let c = &buf[(x as u16, y as u16)];
                if color_to_hex(c.fg, &default_fg) != fg
                    || c.modifier.contains(Modifier::BOLD) != bold
                {
                    break;
                }
                let sym = c.symbol();
                if sym.is_empty() {
                    run.push(' ');
                } else {
                    run.push_str(sym);
                }
                x += 1;
            }
            if !run.trim().is_empty() {
                let tx = pad_x + start_x as f64 * cell_w;
                let ty = py + 13.0;
                let run_w = (x - start_x) as f64 * cell_w;
                let weight = if bold { " font-weight=\"700\"" } else { "" };
                svg.push_str(&format!(
                    "<text x=\"{tx:.1}\" y=\"{ty:.1}\" textLength=\"{run_w:.1}\" lengthAdjust=\"spacing\" fill=\"{fg}\"{weight} xml:space=\"preserve\">{}</text>\n",
                    xml_escape(&run)
                ));
            }
        }
    }

    svg.push_str("</g>\n</svg>\n");
    svg
}
