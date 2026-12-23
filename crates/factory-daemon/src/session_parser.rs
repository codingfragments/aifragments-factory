//! Structured chat-session transcript parser for Pi `.jsonl` session files, `inbox.jsonl`
//! steering envelopes, loaded skills, and `HarnessEvent` fallback (PR 2 / feedback `fb-5451490a`).

use std::collections::BTreeSet;
use std::path::Path;

use factory_domain::*;
use factory_transport::NodeTransport;

const MAX_SESSION_JSONL_BYTES: usize = 4 * 1024 * 1024;
const MAX_INBOX_BYTES: usize = 512 * 1024;
const MAX_PROMPT_BYTES: usize = 128 * 1024;
const MAX_ENTRY_BODY_CHARS: usize = 16_000;
const MAX_ENTRIES: usize = 1_500;

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("\n… (truncated)");
    out
}

fn parse_iso_ts_ms(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
}

fn extract_skill_slug_from_path(raw_path: &str) -> Option<String> {
    let norm = raw_path.replace('\\', "/");
    if norm.ends_with("/SKILL.md") || norm.contains("/skills/") || norm.contains("/memory-skills/")
    {
        let parts: Vec<&str> = norm.split('/').filter(|p| !p.is_empty()).collect();
        if norm.ends_with("/SKILL.md") && parts.len() >= 2 {
            return Some(parts[parts.len() - 2].to_string());
        }
        return parts.last().map(|s| s.trim_end_matches(".md").to_string());
    }
    None
}

fn extract_text_from_content(content: &serde_json::Value) -> String {
    match content {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(parts) => {
            let mut buf = Vec::new();
            for part in parts {
                if let Some(t) = part.get("text").and_then(|v| v.as_str())
                    && !t.is_empty()
                {
                    buf.push(t);
                }
            }
            buf.join("\n")
        }
        _ => String::new(),
    }
}

#[derive(Debug)]
struct InboxSteerEntry {
    seq: u64,
    mode: String,
    message: String,
    ts_ms: Option<i64>,
}

async fn read_inbox_steering(
    transport: &dyn NodeTransport,
    stage_dir: &Path,
) -> Vec<InboxSteerEntry> {
    let mut out = Vec::new();
    let Ok(Some((bytes, _))) = transport
        .read_bounded_contained_file(stage_dir, "inbox.jsonl", MAX_INBOX_BYTES)
        .await
    else {
        return out;
    };
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if kind != "steer" && kind != "follow_up" {
            continue;
        }
        let msg = val
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if msg.is_empty() {
            continue;
        }
        out.push(InboxSteerEntry {
            seq: val.get("seq").and_then(|v| v.as_u64()).unwrap_or(0),
            mode: kind.to_string(),
            message: msg.to_string(),
            ts_ms: val.get("ts_ms").and_then(|v| v.as_i64()),
        });
    }
    out
}

/// Parse a Pi session `.jsonl` string into structured `SessionTranscriptEntry` rows (pure, testable).
pub fn parse_pi_session_jsonl(
    raw_jsonl: &str,
    steer_messages: &BTreeSet<String>,
) -> (Vec<SessionTranscriptEntry>, BTreeSet<String>, bool) {
    let mut entries = Vec::new();
    let mut discovered_skills = BTreeSet::new();
    let mut truncated = false;
    let mut counter: usize = 0;

    for line in raw_jsonl.lines() {
        if entries.len() >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            // Tolerate a partial trailing line while Pi is actively writing!
            continue;
        };
        if val.get("type").and_then(|v| v.as_str()) != Some("message") {
            continue;
        }
        let ts_ms = parse_iso_ts_ms(val.get("timestamp").and_then(|v| v.as_str()));
        let rec_id = val.get("id").and_then(|v| v.as_str()).unwrap_or("msg");
        let Some(msg) = val.get("message") else {
            continue;
        };
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        match role {
            "user" => {
                let text = extract_text_from_content(&msg["content"])
                    .trim()
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                counter += 1;
                let is_steer = steer_messages.contains(&text);
                entries.push(SessionTranscriptEntry {
                    id: format!("{rec_id}-{counter}"),
                    kind: if is_steer {
                        SessionEntryKind::Steering
                    } else {
                        SessionEntryKind::Input
                    },
                    ts_ms,
                    title: if is_steer {
                        "Steering".into()
                    } else {
                        "Prompt / Input".into()
                    },
                    body: truncate_chars(&text, MAX_ENTRY_BODY_CHARS),
                    meta: None,
                    is_error: false,
                });
            }
            "assistant" => {
                let model = msg
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let Some(parts) = msg.get("content").and_then(|v| v.as_array()) else {
                    continue;
                };
                for part in parts {
                    if entries.len() >= MAX_ENTRIES {
                        truncated = true;
                        break;
                    }
                    let ptype = part.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    match ptype {
                        "thinking" => {
                            let body = part
                                .get("thinking")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim();
                            if body.is_empty() {
                                continue;
                            }
                            counter += 1;
                            entries.push(SessionTranscriptEntry {
                                id: format!("{rec_id}-think-{counter}"),
                                kind: SessionEntryKind::Thinking,
                                ts_ms,
                                title: "Thinking".into(),
                                body: truncate_chars(body, MAX_ENTRY_BODY_CHARS),
                                meta: model.clone(),
                                is_error: false,
                            });
                        }
                        "text" => {
                            let body = part
                                .get("text")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim();
                            if body.is_empty() {
                                continue;
                            }
                            counter += 1;
                            entries.push(SessionTranscriptEntry {
                                id: format!("{rec_id}-out-{counter}"),
                                kind: SessionEntryKind::Output,
                                ts_ms,
                                title: "Assistant".into(),
                                body: truncate_chars(body, MAX_ENTRY_BODY_CHARS),
                                meta: model.clone(),
                                is_error: false,
                            });
                        }
                        "toolCall" => {
                            let tool_name =
                                part.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                            let args_str = part
                                .get("arguments")
                                .map(|a| serde_json::to_string_pretty(a).unwrap_or_default())
                                .unwrap_or_default();
                            let call_id = part
                                .get("id")
                                .and_then(|v| v.as_str())
                                .map(|s| format!("call={s}"));
                            counter += 1;
                            entries.push(SessionTranscriptEntry {
                                id: format!("{rec_id}-tool-{counter}"),
                                kind: SessionEntryKind::Tool,
                                ts_ms,
                                title: format!("Tool · {tool_name}"),
                                body: truncate_chars(&args_str, MAX_ENTRY_BODY_CHARS),
                                meta: call_id,
                                is_error: false,
                            });
                            // Detect skill reads (`read` tool on `.../SKILL.md` or `.../skills/...`)
                            if let Some(read_path) = part
                                .get("arguments")
                                .and_then(|a| a.get("path"))
                                .and_then(|v| v.as_str())
                                && let Some(skill_slug) = extract_skill_slug_from_path(read_path)
                            {
                                discovered_skills.insert(skill_slug.clone());
                                if entries.len() < MAX_ENTRIES {
                                    counter += 1;
                                    entries.push(SessionTranscriptEntry {
                                        id: format!("{rec_id}-skill-{counter}"),
                                        kind: SessionEntryKind::Skill,
                                        ts_ms,
                                        title: format!("Skill · {skill_slug}"),
                                        body: format!("Loaded skill from `{read_path}`"),
                                        meta: Some("read".into()),
                                        is_error: false,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "toolResult" => {
                let tool_name = msg
                    .get("toolName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool");
                let is_err = msg
                    .get("isError")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let body = extract_text_from_content(&msg["content"])
                    .trim()
                    .to_string();
                counter += 1;
                entries.push(SessionTranscriptEntry {
                    id: format!("{rec_id}-res-{counter}"),
                    kind: SessionEntryKind::Tool,
                    ts_ms,
                    title: format!("Result · {tool_name}"),
                    body: if body.is_empty() {
                        "(empty result)".into()
                    } else {
                        truncate_chars(&body, MAX_ENTRY_BODY_CHARS)
                    },
                    meta: if is_err {
                        Some("error".into())
                    } else {
                        Some("ok".into())
                    },
                    is_error: is_err,
                });
            }
            _ => {}
        }
    }

    (entries, discovered_skills, truncated)
}

/// Build the full `StageSessionTranscriptResponse` for an attempt over `NodeTransport`, falling
/// back cleanly to normalized `telemetry_events` + `stage-prompt.md` when no Pi session file exists.
pub async fn load_stage_session_transcript(
    transport: &dyn NodeTransport,
    stage_dir: &Path,
    attempt: &StageAttempt,
    configured_skills: Vec<String>,
    telemetry_events: &[HarnessEvent],
) -> StageSessionTranscriptResponse {
    let mut loaded_skills_set: BTreeSet<String> = configured_skills.into_iter().collect();

    // Include materialized memory-injected skills (`<stage_dir>/memory-skills/<slug>/`).
    let mem_skills_dir = stage_dir.join("memory-skills");
    if let Ok(slugs) = transport.list_dir(&mem_skills_dir).await {
        for slug in slugs {
            loaded_skills_set.insert(slug);
        }
    }

    let inbox_steers = read_inbox_steering(transport, stage_dir).await;
    let steer_set: BTreeSet<String> = inbox_steers.iter().map(|s| s.message.clone()).collect();

    // Look for Pi `.jsonl` session files under `<stage_dir>/session/`.
    let session_dir = stage_dir.join("session");
    let mut pi_jsonl_name: Option<String> = None;
    if let Ok(mut files) = transport.list_dir(&session_dir).await {
        files.retain(|f| f.ends_with(".jsonl"));
        files.sort();
        pi_jsonl_name = files.pop();
    }

    if let Some(filename) = pi_jsonl_name
        && let Ok(Some((bytes, file_truncated))) = transport
            .read_bounded_contained_file(&session_dir, &filename, MAX_SESSION_JSONL_BYTES)
            .await
    {
        let raw = String::from_utf8_lossy(&bytes);
        let (mut entries, discovered_skills, entries_truncated) =
            parse_pi_session_jsonl(&raw, &steer_set);
        loaded_skills_set.extend(discovered_skills);

        // Append any `inbox.jsonl` steering messages not yet reflected as user messages in session JSONL.
        let seen_steers: BTreeSet<String> = entries
            .iter()
            .filter(|e| e.kind == SessionEntryKind::Steering)
            .map(|e| e.body.clone())
            .collect();
        for st in &inbox_steers {
            if !seen_steers.contains(&st.message) && entries.len() < MAX_ENTRIES {
                entries.push(SessionTranscriptEntry {
                    id: format!("inbox-steer-{}", st.seq),
                    kind: SessionEntryKind::Steering,
                    ts_ms: st.ts_ms,
                    title: format!("Steering ({})", st.mode),
                    body: truncate_chars(&st.message, MAX_ENTRY_BODY_CHARS),
                    meta: Some(format!("seq={}", st.seq)),
                    is_error: false,
                });
            }
        }

        // Prepend loaded skills summary entry if skills are configured/materialized & none were explicitly read yet.
        let has_skill_entry = entries.iter().any(|e| e.kind == SessionEntryKind::Skill);
        if !loaded_skills_set.is_empty() && !has_skill_entry {
            let list: Vec<String> = loaded_skills_set.iter().cloned().collect();
            entries.insert(
                0,
                SessionTranscriptEntry {
                    id: "loaded-skills-0".into(),
                    kind: SessionEntryKind::Skill,
                    ts_ms: Some(attempt.started_at_ms),
                    title: format!("Loaded Skills ({})", list.len()),
                    body: list.join(", "),
                    meta: Some("stage_profile".into()),
                    is_error: false,
                },
            );
        }

        return StageSessionTranscriptResponse {
            attempt_id: attempt.id.clone(),
            stage_id: attempt.stage_id.clone(),
            source: "pi_session_jsonl".into(),
            loaded_skills: loaded_skills_set.into_iter().collect(),
            entries,
            truncated: file_truncated || entries_truncated,
        };
    }

    // Fallback: normalize `stage-prompt.md`, `inbox.jsonl`, loaded skills, and `telemetry_events`
    // so non-Pi PTY harnesses and brand-new stages still render cleanly in the chat timeline!
    let mut entries = Vec::new();
    if !loaded_skills_set.is_empty() {
        let list: Vec<String> = loaded_skills_set.iter().cloned().collect();
        entries.push(SessionTranscriptEntry {
            id: "loaded-skills-0".into(),
            kind: SessionEntryKind::Skill,
            ts_ms: Some(attempt.started_at_ms),
            title: format!("Loaded Skills ({})", list.len()),
            body: list.join(", "),
            meta: Some("stage_profile".into()),
            is_error: false,
        });
    }
    if let Ok(Some((bytes, _))) = transport
        .read_bounded_contained_file(stage_dir, "stage-prompt.md", MAX_PROMPT_BYTES)
        .await
    {
        let prompt_text = String::from_utf8_lossy(&bytes).trim().to_string();
        if !prompt_text.is_empty() {
            entries.push(SessionTranscriptEntry {
                id: "stage-prompt-0".into(),
                kind: SessionEntryKind::Input,
                ts_ms: Some(attempt.started_at_ms),
                title: "Initial Stage Prompt".into(),
                body: truncate_chars(&prompt_text, MAX_ENTRY_BODY_CHARS),
                meta: None,
                is_error: false,
            });
        }
    }
    for st in &inbox_steers {
        entries.push(SessionTranscriptEntry {
            id: format!("inbox-steer-{}", st.seq),
            kind: SessionEntryKind::Steering,
            ts_ms: st.ts_ms,
            title: format!("Steering ({})", st.mode),
            body: truncate_chars(&st.message, MAX_ENTRY_BODY_CHARS),
            meta: Some(format!("seq={}", st.seq)),
            is_error: false,
        });
    }
    for (idx, ev) in telemetry_events.iter().enumerate() {
        if entries.len() >= MAX_ENTRIES {
            break;
        }
        match ev {
            HarnessEvent::ToolStarted {
                tool_name,
                summary,
                ts_ms,
                ..
            } => {
                entries.push(SessionTranscriptEntry {
                    id: format!("ev-tool-start-{idx}"),
                    kind: SessionEntryKind::Tool,
                    ts_ms: Some(*ts_ms),
                    title: format!("Tool · {tool_name}"),
                    body: truncate_chars(summary, MAX_ENTRY_BODY_CHARS),
                    meta: Some("started".into()),
                    is_error: false,
                });
            }
            HarnessEvent::ToolEnded {
                tool_name,
                is_error,
                duration_ms,
                ts_ms,
                ..
            } => {
                entries.push(SessionTranscriptEntry {
                    id: format!("ev-tool-end-{idx}"),
                    kind: SessionEntryKind::Tool,
                    ts_ms: Some(*ts_ms),
                    title: format!("Result · {tool_name}"),
                    body: format!("Completed in {duration_ms}ms"),
                    meta: Some(if *is_error {
                        "error".into()
                    } else {
                        "ok".into()
                    }),
                    is_error: *is_error,
                });
            }
            HarnessEvent::StageCompleted {
                verdict,
                summary,
                ts_ms,
                ..
            } => {
                entries.push(SessionTranscriptEntry {
                    id: format!("ev-complete-{idx}"),
                    kind: SessionEntryKind::Output,
                    ts_ms: Some(*ts_ms),
                    title: format!("Stage Completed ({verdict:?})"),
                    body: truncate_chars(summary, MAX_ENTRY_BODY_CHARS),
                    meta: None,
                    is_error: false,
                });
            }
            HarnessEvent::Error {
                message,
                retryable,
                ts_ms,
                ..
            } => {
                entries.push(SessionTranscriptEntry {
                    id: format!("ev-err-{idx}"),
                    kind: SessionEntryKind::Output,
                    ts_ms: Some(*ts_ms),
                    title: if *retryable {
                        "Transient Error".into()
                    } else {
                        "Fatal Error".into()
                    },
                    body: truncate_chars(message, MAX_ENTRY_BODY_CHARS),
                    meta: None,
                    is_error: true,
                });
            }
            _ => {}
        }
    }

    StageSessionTranscriptResponse {
        attempt_id: attempt.id.clone(),
        stage_id: attempt.stage_id.clone(),
        source: "harness_events".into(),
        loaded_skills: loaded_skills_set.into_iter().collect(),
        entries,
        truncated: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pi_session_jsonl_across_all_six_categories() {
        let jsonl = [
            serde_json::json!({
                "type": "message",
                "id": "m1",
                "timestamp": "2026-12-23T10:00:00.000Z",
                "message": {"role": "user", "content": [{"type": "text", "text": "Build todo app"}]}
            }),
            serde_json::json!({
                "type": "message",
                "id": "m2",
                "timestamp": "2026-12-23T10:00:01.000Z",
                "message": {
                    "role": "assistant",
                    "model": "gemini-4-neon",
                    "content": [
                        {"type": "thinking", "thinking": "Let me inspect the repo first."},
                        {"type": "toolCall", "id": "c1", "name": "read", "arguments": {"path": "/skills/ui-sdk/SKILL.md"}},
                        {"type": "text", "text": "I read the ui-sdk skill and am ready."}
                    ]
                }
            }),
            serde_json::json!({
                "type": "message",
                "id": "m3",
                "timestamp": "2026-12-23T10:00:02.000Z",
                "message": {"role": "toolResult", "toolName": "read", "isError": false, "content": [{"type": "text", "text": "# UI SDK"}]}
            }),
            serde_json::json!({
                "type": "message",
                "id": "m4",
                "timestamp": "2026-12-23T10:00:03.000Z",
                "message": {"role": "user", "content": "Use Catppuccin Macchiato"}
            }),
        ]
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n")
            + "\n{partial trailing line";

        let steers = BTreeSet::from(["Use Catppuccin Macchiato".to_string()]);
        let (entries, skills, truncated) = parse_pi_session_jsonl(&jsonl, &steers);
        assert!(!truncated);
        assert!(skills.contains("ui-sdk"));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Input));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Thinking));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Tool));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Skill));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Output));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Steering));
    }
}
