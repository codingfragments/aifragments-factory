//! Structured chat-session transcript parser for Pi `.jsonl` session files, `inbox.jsonl`
//! steering envelopes, loaded skills, and bounded `HarnessEvent` fallback (PR 2 / `fb-5451490a`).
//!
//! Security & scalability invariants:
//! - Anchors ALL reads strictly at `stages_root` (validating every path component against symlinks
//!   and traversal before listing or reading).
//! - Reads the **tail** 4 MiB of long live `.jsonl` files (aligned to a complete `\n` record) and
//!   retains the most recent `MAX_ENTRIES` via a rolling `VecDeque` so long sessions ALWAYS show
//!   current activity with bounded memory.
//! - Matches steering messages 1-to-1 via an untruncated multiset so repeated identical steering
//!   commands are never dropped.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use factory_domain::*;
use factory_transport::NodeTransport;

pub const MAX_SESSION_JSONL_BYTES: usize = 4 * 1024 * 1024;
const MAX_INBOX_BYTES: usize = 512 * 1024;
const MAX_PROMPT_BYTES: usize = 128 * 1024;
const MAX_ENTRY_BODY_CHARS: usize = 16_000;
const MAX_META_CHARS: usize = 160;
pub const MAX_ENTRIES: usize = 1_500;

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("\n… (truncated)");
    out
}

fn truncate_inline(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push('…');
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
            return Some(truncate_inline(parts[parts.len() - 2], 80));
        }
        return parts
            .last()
            .map(|s| truncate_inline(s.trim_end_matches(".md"), 80));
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

fn is_safe_entry_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && name.len() <= 200
}

/// Strictly verify that every path component from `stages_root` through `components` is a real
/// non-symlink directory contained within `stages_root` before listing entries (PR 2 P1 #2).
fn verify_contained_real_dir(
    stages_root: &Path,
    components: &[&str],
) -> Option<std::path::PathBuf> {
    let root_meta = std::fs::symlink_metadata(stages_root).ok()?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return None;
    }
    let canon_root = std::fs::canonicalize(stages_root).ok()?;
    let mut cur = stages_root.to_path_buf();
    for seg in components {
        if !is_safe_entry_name(seg) {
            return None;
        }
        cur.push(seg);
        let meta = std::fs::symlink_metadata(&cur).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
    }
    let canon_target = std::fs::canonicalize(&cur).ok()?;
    if !canon_target.starts_with(&canon_root) {
        return None;
    }
    Some(canon_target)
}

/// Read the **tail** `max_bytes` of a verified non-symlink regular file under `stages_root`,
/// advancing past any split first line when truncated so JSONL parsing always starts on a complete
/// record and long live sessions ALWAYS display the latest activity (PR 2 P1 #2 & P1 #4).
async fn read_contained_jsonl_tail(
    transport: &dyn NodeTransport,
    stages_root: &Path,
    rel_components: &[&str],
    max_bytes: usize,
) -> Option<(Vec<u8>, bool)> {
    // Fast local tail read with strict per-component non-symlink containment when on local node:
    if let Some((file_name, parent_comps)) = rel_components.split_last()
        && is_safe_entry_name(file_name)
        && let Some(parent_dir) = verify_contained_real_dir(stages_root, parent_comps)
    {
        let file_path = parent_dir.join(file_name);
        if let Ok(meta) = std::fs::symlink_metadata(&file_path)
            && !meta.file_type().is_symlink()
            && meta.is_file()
        {
            let file_len = meta.len() as usize;
            if let Ok(mut f) = std::fs::File::open(&file_path) {
                if file_len <= max_bytes {
                    let mut buf = Vec::with_capacity(file_len);
                    if f.read_to_end(&mut buf).is_ok() {
                        return Some((buf, false));
                    }
                } else {
                    let start_off = (file_len - max_bytes) as u64;
                    if f.seek(SeekFrom::Start(start_off)).is_ok() {
                        let mut buf = vec![0u8; max_bytes];
                        if let Ok(n) = f.read(&mut buf) {
                            buf.truncate(n);
                            // Align to the first complete `\n` line boundary so we never parse a split record!
                            if let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                                buf.drain(..=nl);
                            }
                            return Some((buf, true));
                        }
                    }
                }
            }
        }
        return None;
    }

    // Fallback over NodeTransport (e.g. remote SSH transport in M2), anchored at `stages_root`.
    let rel_path = rel_components.join("/");
    transport
        .read_bounded_contained_file(stages_root, &rel_path, max_bytes)
        .await
        .ok()
        .flatten()
}

#[derive(Debug, Clone)]
struct InboxSteerEntry {
    seq: u64,
    mode: String,
    message: String,
    ts_ms: Option<i64>,
}

async fn read_inbox_steering(
    transport: &dyn NodeTransport,
    stages_root: &Path,
    attempt_id: &str,
) -> Vec<InboxSteerEntry> {
    let mut out = Vec::new();
    let Some((bytes, _)) = read_contained_jsonl_tail(
        transport,
        stages_root,
        &[attempt_id, "inbox.jsonl"],
        MAX_INBOX_BYTES,
    )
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

/// Push into a bounded rolling `VecDeque` keeping the most recent `MAX_ENTRIES` items.
fn push_bounded(
    buf: &mut VecDeque<SessionTranscriptEntry>,
    entry: SessionTranscriptEntry,
    truncated: &mut bool,
) {
    if buf.len() >= MAX_ENTRIES {
        buf.pop_front();
        *truncated = true;
    }
    buf.push_back(entry);
}

/// Parse a Pi session `.jsonl` string into bounded, most-recent `SessionTranscriptEntry` rows
/// (pure, testable):
/// - Matches `steer_counts` 1-to-1 on full untruncated message text (decrementing counts per match
///   so repeated identical steering commands are never collapsed or misclassified — PR 2 P2 #10).
/// - Emits `SessionEntryKind::Skill` ONLY for `read` tool calls whose `toolResult` succeeds
///   (`isError != true` — PR 2 P2 #9).
pub fn parse_pi_session_jsonl(
    raw_jsonl: &str,
    steer_counts: &mut BTreeMap<String, usize>,
) -> (Vec<SessionTranscriptEntry>, BTreeSet<String>, bool) {
    let mut entries: VecDeque<SessionTranscriptEntry> = VecDeque::with_capacity(256);
    let mut discovered_skills = BTreeSet::new();
    let mut pending_skill_reads: BTreeMap<String, (String, String, Option<i64>)> = BTreeMap::new();
    let mut truncated = false;
    let mut counter: usize = 0;

    for line in raw_jsonl.lines() {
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
        let rec_id = truncate_inline(val.get("id").and_then(|v| v.as_str()).unwrap_or("msg"), 48);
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
                let matched_steer = if let Some(cnt) = steer_counts.get_mut(&text)
                    && *cnt > 0
                {
                    *cnt -= 1;
                    true
                } else {
                    false
                };
                push_bounded(
                    &mut entries,
                    SessionTranscriptEntry {
                        id: format!("{rec_id}-{counter}"),
                        kind: if matched_steer {
                            SessionEntryKind::Steering
                        } else {
                            SessionEntryKind::Input
                        },
                        ts_ms,
                        title: if matched_steer {
                            "Steering".into()
                        } else {
                            "Prompt / Input".into()
                        },
                        body: truncate_chars(&text, MAX_ENTRY_BODY_CHARS),
                        meta: None,
                        is_error: false,
                    },
                    &mut truncated,
                );
            }
            "assistant" => {
                let model = msg
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(|m| truncate_inline(m, MAX_META_CHARS));
                let Some(parts) = msg.get("content").and_then(|v| v.as_array()) else {
                    continue;
                };
                for part in parts {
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
                            push_bounded(
                                &mut entries,
                                SessionTranscriptEntry {
                                    id: format!("{rec_id}-think-{counter}"),
                                    kind: SessionEntryKind::Thinking,
                                    ts_ms,
                                    title: "Thinking".into(),
                                    body: truncate_chars(body, MAX_ENTRY_BODY_CHARS),
                                    meta: model.clone(),
                                    is_error: false,
                                },
                                &mut truncated,
                            );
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
                            push_bounded(
                                &mut entries,
                                SessionTranscriptEntry {
                                    id: format!("{rec_id}-out-{counter}"),
                                    kind: SessionEntryKind::Output,
                                    ts_ms,
                                    title: "Assistant".into(),
                                    body: truncate_chars(body, MAX_ENTRY_BODY_CHARS),
                                    meta: model.clone(),
                                    is_error: false,
                                },
                                &mut truncated,
                            );
                        }
                        "toolCall" => {
                            let tool_name = truncate_inline(
                                part.get("name").and_then(|v| v.as_str()).unwrap_or("tool"),
                                80,
                            );
                            let args_str = part
                                .get("arguments")
                                .map(|a| serde_json::to_string_pretty(a).unwrap_or_default())
                                .unwrap_or_default();
                            let raw_call_id = part.get("id").and_then(|v| v.as_str());
                            let call_meta =
                                raw_call_id.map(|s| format!("call={}", truncate_inline(s, 80)));
                            counter += 1;
                            push_bounded(
                                &mut entries,
                                SessionTranscriptEntry {
                                    id: format!("{rec_id}-tool-{counter}"),
                                    kind: SessionEntryKind::Tool,
                                    ts_ms,
                                    title: format!("Tool · {tool_name}"),
                                    body: truncate_chars(&args_str, MAX_ENTRY_BODY_CHARS),
                                    meta: call_meta,
                                    is_error: false,
                                },
                                &mut truncated,
                            );
                            // Track `read` tool calls targeting skill files; emit `Skill` entry
                            // only once its matching `toolResult` succeeds (isError == false)!
                            if tool_name == "read"
                                && let Some(cid) = raw_call_id
                                && let Some(read_path) = part
                                    .get("arguments")
                                    .and_then(|a| a.get("path"))
                                    .and_then(|v| v.as_str())
                                && let Some(skill_slug) = extract_skill_slug_from_path(read_path)
                            {
                                pending_skill_reads.insert(
                                    cid.to_string(),
                                    (skill_slug, truncate_inline(read_path, 240), ts_ms),
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            "toolResult" => {
                let tool_name = truncate_inline(
                    msg.get("toolName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool"),
                    80,
                );
                let is_err = msg
                    .get("isError")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let body = extract_text_from_content(&msg["content"])
                    .trim()
                    .to_string();
                counter += 1;
                push_bounded(
                    &mut entries,
                    SessionTranscriptEntry {
                        id: format!("{rec_id}-res-{counter}"),
                        kind: SessionEntryKind::Tool,
                        ts_ms,
                        title: format!("Result · {tool_name}"),
                        body: if body.is_empty() {
                            "(empty result)".into()
                        } else {
                            truncate_chars(&body, MAX_ENTRY_BODY_CHARS)
                        },
                        meta: Some(if is_err { "error".into() } else { "ok".into() }),
                        is_error: is_err,
                    },
                    &mut truncated,
                );
                // Confirm successful skill read!
                if let Some(cid) = msg.get("toolCallId").and_then(|v| v.as_str())
                    && let Some((skill_slug, read_path, read_ts)) = pending_skill_reads.remove(cid)
                    && !is_err
                {
                    discovered_skills.insert(skill_slug.clone());
                    counter += 1;
                    push_bounded(
                        &mut entries,
                        SessionTranscriptEntry {
                            id: format!("{rec_id}-skill-{counter}"),
                            kind: SessionEntryKind::Skill,
                            ts_ms: ts_ms.or(read_ts),
                            title: format!("Skill · {skill_slug}"),
                            body: format!("Read skill `{read_path}`"),
                            meta: Some("read".into()),
                            is_error: false,
                        },
                        &mut truncated,
                    );
                }
            }
            _ => {}
        }
    }

    (entries.into_iter().collect(), discovered_skills, truncated)
}

/// Build the full `StageSessionTranscriptResponse` for an attempt strictly anchored at `stages_root`,
/// loading `telemetry_events` lazily via `load_fallback_events` ONLY when no Pi session JSONL exists.
pub async fn load_stage_session_transcript<F>(
    transport: &dyn NodeTransport,
    stages_root: &Path,
    attempt: &StageAttempt,
    configured_skills: Vec<String>,
    load_fallback_events: F,
) -> StageSessionTranscriptResponse
where
    F: FnOnce(usize) -> (Vec<HarnessEvent>, bool),
{
    let mut loaded_skills_set: BTreeSet<String> = configured_skills
        .into_iter()
        .map(|s| truncate_inline(&s, 120))
        .collect();

    // Contained non-symlink listing of `<stages_root>/<attempt_id>/memory-skills`.
    if let Some(mem_dir) = verify_contained_real_dir(stages_root, &[&attempt.id, "memory-skills"])
        && let Ok(rd) = std::fs::read_dir(&mem_dir)
    {
        for entry in rd.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && is_safe_entry_name(name)
            {
                loaded_skills_set.insert(truncate_inline(name, 120));
            }
        }
    }

    let inbox_steers = read_inbox_steering(transport, stages_root, &attempt.id).await;
    let mut remaining_steer_counts: BTreeMap<String, usize> = BTreeMap::new();
    for st in &inbox_steers {
        *remaining_steer_counts
            .entry(st.message.clone())
            .or_insert(0) += 1;
    }

    // Contained non-symlink listing of `<stages_root>/<attempt_id>/session`.
    let mut pi_jsonl_name: Option<String> = None;
    if let Some(sess_dir) = verify_contained_real_dir(stages_root, &[&attempt.id, "session"])
        && let Ok(rd) = std::fs::read_dir(&sess_dir)
    {
        let mut names: Vec<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
            .filter(|n| is_safe_entry_name(n) && n.ends_with(".jsonl"))
            .collect();
        names.sort();
        pi_jsonl_name = names.pop();
    }

    if let Some(filename) = pi_jsonl_name
        && let Some((bytes, file_truncated)) = read_contained_jsonl_tail(
            transport,
            stages_root,
            &[&attempt.id, "session", &filename],
            MAX_SESSION_JSONL_BYTES,
        )
        .await
    {
        let raw = String::from_utf8_lossy(&bytes);
        let (parsed_entries, discovered_skills, mut truncated) =
            parse_pi_session_jsonl(&raw, &mut remaining_steer_counts);
        truncated |= file_truncated;
        loaded_skills_set.extend(discovered_skills);

        let mut entries: VecDeque<SessionTranscriptEntry> = parsed_entries.into();

        // Append ONLY the remaining unmatched inbox steering occurrences (preserving repeated messages 1-to-1!).
        for st in inbox_steers.iter().rev() {
            if let Some(cnt) = remaining_steer_counts.get_mut(&st.message)
                && *cnt > 0
            {
                *cnt -= 1;
                push_bounded(
                    &mut entries,
                    SessionTranscriptEntry {
                        id: format!("inbox-steer-{}", st.seq),
                        kind: SessionEntryKind::Steering,
                        ts_ms: st.ts_ms,
                        title: format!("Steering ({})", st.mode),
                        body: truncate_chars(&st.message, MAX_ENTRY_BODY_CHARS),
                        meta: Some(format!("seq={}", st.seq)),
                        is_error: false,
                    },
                    &mut truncated,
                );
            }
        }

        let has_skill_entry = entries.iter().any(|e| e.kind == SessionEntryKind::Skill);
        if !loaded_skills_set.is_empty() && !has_skill_entry {
            let list: Vec<String> = loaded_skills_set.iter().cloned().collect();
            if entries.len() >= MAX_ENTRIES {
                entries.pop_front();
                truncated = true;
            }
            entries.push_front(SessionTranscriptEntry {
                id: "loaded-skills-0".into(),
                kind: SessionEntryKind::Skill,
                ts_ms: Some(attempt.started_at_ms),
                title: format!("Configured Skills ({})", list.len()),
                body: list.join(", "),
                meta: Some("stage_profile".into()),
                is_error: false,
            });
        }

        return StageSessionTranscriptResponse {
            attempt_id: attempt.id.clone(),
            stage_id: attempt.stage_id.clone(),
            source: "pi_session_jsonl".into(),
            loaded_skills: loaded_skills_set.into_iter().collect(),
            entries: entries.into_iter().collect(),
            truncated,
        };
    }

    // Fallback: lazily load bounded telemetry events + `stage-prompt.md` OR `pty-prompt.md` + `inbox.jsonl`!
    let (telemetry_events, mut truncated) = load_fallback_events(MAX_ENTRIES);
    let mut entries: VecDeque<SessionTranscriptEntry> = VecDeque::with_capacity(64);

    if !loaded_skills_set.is_empty() {
        let list: Vec<String> = loaded_skills_set.iter().cloned().collect();
        push_bounded(
            &mut entries,
            SessionTranscriptEntry {
                id: "loaded-skills-0".into(),
                kind: SessionEntryKind::Skill,
                ts_ms: Some(attempt.started_at_ms),
                title: format!("Configured Skills ({})", list.len()),
                body: list.join(", "),
                meta: Some("stage_profile".into()),
                is_error: false,
            },
            &mut truncated,
        );
    }

    for prompt_file in ["stage-prompt.md", "pty-prompt.md"] {
        if let Some((bytes, prompt_trunc)) = read_contained_jsonl_tail(
            transport,
            stages_root,
            &[&attempt.id, prompt_file],
            MAX_PROMPT_BYTES,
        )
        .await
        {
            truncated |= prompt_trunc;
            let prompt_text = String::from_utf8_lossy(&bytes).trim().to_string();
            if !prompt_text.is_empty() {
                push_bounded(
                    &mut entries,
                    SessionTranscriptEntry {
                        id: format!("prompt-{prompt_file}"),
                        kind: SessionEntryKind::Input,
                        ts_ms: Some(attempt.started_at_ms),
                        title: "Initial Stage Prompt".into(),
                        body: truncate_chars(&prompt_text, MAX_ENTRY_BODY_CHARS),
                        meta: Some(prompt_file.into()),
                        is_error: false,
                    },
                    &mut truncated,
                );
                break;
            }
        }
    }

    for st in &inbox_steers {
        push_bounded(
            &mut entries,
            SessionTranscriptEntry {
                id: format!("inbox-steer-{}", st.seq),
                kind: SessionEntryKind::Steering,
                ts_ms: st.ts_ms,
                title: format!("Steering ({})", st.mode),
                body: truncate_chars(&st.message, MAX_ENTRY_BODY_CHARS),
                meta: Some(format!("seq={}", st.seq)),
                is_error: false,
            },
            &mut truncated,
        );
    }

    for (idx, ev) in telemetry_events.iter().enumerate() {
        match ev {
            HarnessEvent::ToolStarted {
                tool_name,
                summary,
                ts_ms,
                ..
            } => {
                push_bounded(
                    &mut entries,
                    SessionTranscriptEntry {
                        id: format!("ev-tool-start-{idx}"),
                        kind: SessionEntryKind::Tool,
                        ts_ms: Some(*ts_ms),
                        title: format!("Tool · {}", truncate_inline(tool_name, 80)),
                        body: truncate_chars(summary, MAX_ENTRY_BODY_CHARS),
                        meta: Some("started".into()),
                        is_error: false,
                    },
                    &mut truncated,
                );
            }
            HarnessEvent::ToolEnded {
                tool_name,
                is_error,
                duration_ms,
                ts_ms,
                ..
            } => {
                push_bounded(
                    &mut entries,
                    SessionTranscriptEntry {
                        id: format!("ev-tool-end-{idx}"),
                        kind: SessionEntryKind::Tool,
                        ts_ms: Some(*ts_ms),
                        title: format!("Result · {}", truncate_inline(tool_name, 80)),
                        body: format!("Completed in {duration_ms}ms"),
                        meta: Some(if *is_error {
                            "error".into()
                        } else {
                            "ok".into()
                        }),
                        is_error: *is_error,
                    },
                    &mut truncated,
                );
            }
            HarnessEvent::StageCompleted {
                verdict,
                summary,
                ts_ms,
                ..
            } => {
                push_bounded(
                    &mut entries,
                    SessionTranscriptEntry {
                        id: format!("ev-complete-{idx}"),
                        kind: SessionEntryKind::Output,
                        ts_ms: Some(*ts_ms),
                        title: format!("Stage Completed ({verdict:?})"),
                        body: truncate_chars(summary, MAX_ENTRY_BODY_CHARS),
                        meta: None,
                        is_error: false,
                    },
                    &mut truncated,
                );
            }
            HarnessEvent::Error {
                message,
                retryable,
                ts_ms,
                ..
            } => {
                push_bounded(
                    &mut entries,
                    SessionTranscriptEntry {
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
                    },
                    &mut truncated,
                );
            }
            _ => {}
        }
    }

    StageSessionTranscriptResponse {
        attempt_id: attempt.id.clone(),
        stage_id: attempt.stage_id.clone(),
        source: "harness_events".into(),
        loaded_skills: loaded_skills_set.into_iter().collect(),
        entries: entries.into_iter().collect(),
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pi_session_jsonl_across_all_six_categories_and_ignores_failed_skill_reads() {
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
                        {"type": "toolCall", "id": "c2", "name": "read", "arguments": {"path": "/skills/missing/SKILL.md"}},
                        {"type": "text", "text": "I read the ui-sdk skill and am ready."}
                    ]
                }
            }),
            serde_json::json!({
                "type": "message",
                "id": "m3",
                "timestamp": "2026-12-23T10:00:02.000Z",
                "message": {"role": "toolResult", "toolCallId": "c1", "toolName": "read", "isError": false, "content": [{"type": "text", "text": "# UI SDK"}]}
            }),
            serde_json::json!({
                "type": "message",
                "id": "m3b",
                "timestamp": "2026-12-23T10:00:02.500Z",
                "message": {"role": "toolResult", "toolCallId": "c2", "toolName": "read", "isError": true, "content": [{"type": "text", "text": "ENOENT"}]}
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

        // Two identical steering commands — only 1 reflected in session JSONL so 1 remains pending!
        let mut steer_counts = BTreeMap::from([("Use Catppuccin Macchiato".to_string(), 2usize)]);
        let (entries, skills, truncated) = parse_pi_session_jsonl(&jsonl, &mut steer_counts);
        assert!(!truncated);
        assert!(skills.contains("ui-sdk"));
        assert!(
            !skills.contains("missing"),
            "failed skill read must NOT be recorded"
        );
        assert_eq!(steer_counts.get("Use Catppuccin Macchiato"), Some(&1));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Input));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Thinking));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Tool));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Skill));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Output));
        assert!(entries.iter().any(|e| e.kind == SessionEntryKind::Steering));
    }
}
