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
            && let Ok(mut f) = std::fs::File::open(&file_path)
        {
            // Bounded read using `take(max_bytes + 1)` so concurrent appends can NEVER cause
            // unbounded memory growth (PR 2 P1 #3/#4)!
            let mut buf = Vec::new();
            let mut limited = f.by_ref().take((max_bytes as u64).saturating_add(1));
            if limited.read_to_end(&mut buf).is_ok() {
                if buf.len() <= max_bytes {
                    return Some((buf, false));
                }
                // File exceeded `max_bytes`: re-seek to the exact current EOF tail `len - max_bytes`
                // (reading 1 preceding byte when `start_off > 0` so we drop the first line ONLY
                // if `start_off` landed mid-record, never discarding a complete record!).
                let cur_len = f.seek(SeekFrom::End(0)).ok()?;
                let tail_start = cur_len.saturating_sub(max_bytes as u64);
                let (seek_to, check_prev_byte) = if tail_start > 0 {
                    (tail_start - 1, true)
                } else {
                    (0, false)
                };
                if f.seek(SeekFrom::Start(seek_to)).is_ok() {
                    let want = max_bytes + usize::from(check_prev_byte);
                    let mut tail = Vec::with_capacity(want);
                    if f.take(want as u64).read_to_end(&mut tail).is_ok() {
                        if check_prev_byte && !tail.is_empty() {
                            let prev_byte = tail.remove(0);
                            if prev_byte != b'\n' {
                                if let Some(nl) = tail.iter().position(|&b| b == b'\n') {
                                    tail.drain(..=nl);
                                } else {
                                    tail.clear();
                                }
                            }
                        }
                        return Some((tail, true));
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
) -> (Vec<InboxSteerEntry>, bool) {
    let mut out = Vec::new();
    let Some((bytes, inbox_truncated)) = read_contained_jsonl_tail(
        transport,
        stages_root,
        &[attempt_id, "inbox.jsonl"],
        MAX_INBOX_BYTES,
    )
    .await
    else {
        return (out, false);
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
    (out, inbox_truncated)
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

/// Derive a globally stable, collision-free, window-invariant transcript entry ID from BOTH the
/// primary identity AND the full per-record seed (so two distinct records sharing a `toolCallId`
/// still hash to completely independent IDs that never shift when earlier records roll off the
/// tail window — Pass 3 P1!).
fn stable_entry_id(
    prefix: &str,
    primary: Option<&str>,
    record_seed: &str,
    seen: &mut BTreeMap<String, usize>,
) -> String {
    let combined = match primary.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!("{p}\0{record_seed}"),
        None => record_seed.to_string(),
    };
    let digest = factory_memory::sha256_hex(combined.as_bytes());
    let base = format!("{prefix}-{}", &digest[..16]);
    let count = seen.entry(base.clone()).or_insert(0);
    *count += 1;
    if *count == 1 {
        base
    } else {
        format!("{base}#{}", *count)
    }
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
    let mut seen_ids: BTreeMap<String, usize> = BTreeMap::new();
    let mut truncated = false;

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
        let ts_ms = val
            .get("timestamp")
            .and_then(|v| v.as_i64().or_else(|| parse_iso_ts_ms(v.as_str())));
        let raw_rec_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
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
                        id: stable_entry_id("user", raw_rec_id, trimmed, &mut seen_ids),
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
                for (part_idx, part) in parts.iter().enumerate() {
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
                            let part_seed = format!("{trimmed}#think:{part_idx}");
                            let part_key = raw_rec_id.map(|id| format!("{id}#think:{part_idx}"));
                            push_bounded(
                                &mut entries,
                                SessionTranscriptEntry {
                                    id: stable_entry_id(
                                        "think",
                                        part_key.as_deref(),
                                        &part_seed,
                                        &mut seen_ids,
                                    ),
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
                            let part_seed = format!("{trimmed}#out:{part_idx}");
                            let part_key = raw_rec_id.map(|id| format!("{id}#out:{part_idx}"));
                            push_bounded(
                                &mut entries,
                                SessionTranscriptEntry {
                                    id: stable_entry_id(
                                        "out",
                                        part_key.as_deref(),
                                        &part_seed,
                                        &mut seen_ids,
                                    ),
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
                            let call_seed = format!("{trimmed}#tool:{part_idx}");
                            let stable_call_id = stable_entry_id(
                                "tool-call",
                                raw_call_id,
                                &call_seed,
                                &mut seen_ids,
                            );
                            push_bounded(
                                &mut entries,
                                SessionTranscriptEntry {
                                    id: stable_call_id,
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
                let res_call_id = stable_entry_id(
                    "tool-res",
                    msg.get("toolCallId").and_then(|v| v.as_str()),
                    trimmed,
                    &mut seen_ids,
                );
                push_bounded(
                    &mut entries,
                    SessionTranscriptEntry {
                        id: res_call_id,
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
                    push_bounded(
                        &mut entries,
                        SessionTranscriptEntry {
                            id: stable_entry_id("skill", Some(cid), trimmed, &mut seen_ids),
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

    let (inbox_steers, inbox_truncated) =
        read_inbox_steering(transport, stages_root, &attempt.id).await;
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
        let total_steer_counts = remaining_steer_counts.clone();
        let (parsed_entries, discovered_skills, mut truncated) =
            parse_pi_session_jsonl(&raw, &mut remaining_steer_counts);
        truncated |= file_truncated || inbox_truncated;
        loaded_skills_set.extend(discovered_skills);

        // Select unmatched inbox steering commands in CHRONOLOGICAL order (skipping the first
        // `matched = total - remaining` occurrences so newest commands are always retained!).
        let mut skipped_so_far: BTreeMap<String, usize> = BTreeMap::new();
        let mut unmatched_steers: Vec<SessionTranscriptEntry> = Vec::new();
        for st in &inbox_steers {
            let total = total_steer_counts.get(&st.message).copied().unwrap_or(0);
            let rem = remaining_steer_counts
                .get(&st.message)
                .copied()
                .unwrap_or(0);
            let already_matched = total.saturating_sub(rem);
            let seen = skipped_so_far.entry(st.message.clone()).or_insert(0);
            if *seen < already_matched {
                *seen += 1;
                continue;
            }
            unmatched_steers.push(SessionTranscriptEntry {
                id: format!("inbox-steer-{}", st.seq),
                kind: SessionEntryKind::Steering,
                ts_ms: st.ts_ms,
                title: format!("Steering ({})", st.mode),
                body: truncate_chars(&st.message, MAX_ENTRY_BODY_CHARS),
                meta: Some(format!("seq={}", st.seq)),
                is_error: false,
            });
        }

        let mut merged: Vec<SessionTranscriptEntry> = parsed_entries;
        merged.extend(unmatched_steers);
        // Legacy timestamp-less inbox envelopes (`ts_ms: None`) sort at `attempt.started_at_ms`
        // (BEFORE newer timestamped session entries) so they NEVER displace genuinely newer live
        // activity when trimming to `MAX_ENTRIES`!
        let fallback_ts = attempt.started_at_ms;
        merged.sort_by_key(|e| e.ts_ms.unwrap_or(fallback_ts));
        if merged.len() > MAX_ENTRIES {
            let drop_count = merged.len() - MAX_ENTRIES;
            merged.drain(..drop_count);
            truncated = true;
        }

        let has_skill_entry = merged.iter().any(|e| e.kind == SessionEntryKind::Skill);
        if !loaded_skills_set.is_empty() && !has_skill_entry {
            let list: Vec<String> = loaded_skills_set.iter().cloned().collect();
            if merged.len() >= MAX_ENTRIES {
                merged.remove(0);
                truncated = true;
            }
            merged.insert(
                0,
                SessionTranscriptEntry {
                    id: "loaded-skills-0".into(),
                    kind: SessionEntryKind::Skill,
                    ts_ms: Some(attempt.started_at_ms),
                    title: format!("Configured Skills ({})", list.len()),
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
            entries: merged,
            truncated,
        };
    }

    // Fallback: lazily load bounded telemetry events + `stage-prompt.md` OR `pty-prompt.md` + `inbox.jsonl`,
    // then merge chronologically before applying the final `MAX_ENTRIES` tail cap so newest steering
    // commands are NEVER evicted by older telemetry (PR 2 P1 #3/#4/#10)!
    let (telemetry_events, tel_truncated) = load_fallback_events(MAX_ENTRIES);
    let mut truncated = tel_truncated || inbox_truncated;
    let mut merged: Vec<SessionTranscriptEntry> = Vec::with_capacity(64);

    if !loaded_skills_set.is_empty() {
        let list: Vec<String> = loaded_skills_set.iter().cloned().collect();
        merged.push(SessionTranscriptEntry {
            id: "loaded-skills-0".into(),
            kind: SessionEntryKind::Skill,
            ts_ms: Some(attempt.started_at_ms),
            title: format!("Configured Skills ({})", list.len()),
            body: list.join(", "),
            meta: Some("stage_profile".into()),
            is_error: false,
        });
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
                merged.push(SessionTranscriptEntry {
                    id: format!("prompt-{prompt_file}"),
                    kind: SessionEntryKind::Input,
                    ts_ms: Some(attempt.started_at_ms),
                    title: "Initial Stage Prompt".into(),
                    body: truncate_chars(&prompt_text, MAX_ENTRY_BODY_CHARS),
                    meta: Some(prompt_file.into()),
                    is_error: false,
                });
                break;
            }
        }
    }

    for st in &inbox_steers {
        merged.push(SessionTranscriptEntry {
            id: format!("inbox-steer-{}", st.seq),
            kind: SessionEntryKind::Steering,
            ts_ms: st.ts_ms,
            title: format!("Steering ({})", st.mode),
            body: truncate_chars(&st.message, MAX_ENTRY_BODY_CHARS),
            meta: Some(format!("seq={}", st.seq)),
            is_error: false,
        });
    }

    let mut seen_ev_ids: BTreeMap<String, usize> = BTreeMap::new();
    for ev in &telemetry_events {
        match ev {
            HarnessEvent::ToolStarted {
                tool_name,
                call_id,
                summary,
                ts_ms,
                ..
            } => {
                let fallback = format!("{ts_ms}:{tool_name}:{summary}");
                merged.push(SessionTranscriptEntry {
                    id: stable_entry_id(
                        "ev-tool-start",
                        Some(call_id),
                        &fallback,
                        &mut seen_ev_ids,
                    ),
                    kind: SessionEntryKind::Tool,
                    ts_ms: Some(*ts_ms),
                    title: format!("Tool · {}", truncate_inline(tool_name, 80)),
                    body: truncate_chars(summary, MAX_ENTRY_BODY_CHARS),
                    meta: Some("started".into()),
                    is_error: false,
                });
            }
            HarnessEvent::ToolEnded {
                tool_name,
                call_id,
                is_error,
                duration_ms,
                ts_ms,
                ..
            } => {
                let fallback = format!("{ts_ms}:{tool_name}:{is_error}:{duration_ms}");
                merged.push(SessionTranscriptEntry {
                    id: stable_entry_id("ev-tool-end", Some(call_id), &fallback, &mut seen_ev_ids),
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
                });
            }
            HarnessEvent::StageCompleted {
                verdict,
                summary,
                ts_ms,
                ..
            } => {
                let fallback = format!("{ts_ms}:{verdict:?}:{summary}");
                merged.push(SessionTranscriptEntry {
                    id: stable_entry_id("ev-complete", None, &fallback, &mut seen_ev_ids),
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
                let fallback = format!("{ts_ms}:{retryable}:{message}");
                merged.push(SessionTranscriptEntry {
                    id: stable_entry_id("ev-err", None, &fallback, &mut seen_ev_ids),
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

    let fallback_ts = attempt.started_at_ms;
    merged.sort_by_key(|e| e.ts_ms.unwrap_or(fallback_ts));
    if merged.len() > MAX_ENTRIES {
        let drop_count = merged.len() - MAX_ENTRIES;
        merged.drain(..drop_count);
        truncated = true;
    }

    StageSessionTranscriptResponse {
        attempt_id: attempt.id.clone(),
        stage_id: attempt.stage_id.clone(),
        source: "harness_events".into(),
        loaded_skills: loaded_skills_set.into_iter().collect(),
        entries: merged,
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

    #[test]
    fn stable_entry_ids_are_unique_for_missing_ids_long_call_prefixes_and_rolling_windows() {
        let long_prefix = "call_".to_string() + &"a".repeat(70);
        let call_a = format!("{long_prefix}_alpha");
        let call_b = format!("{long_prefix}_beta");
        let rec_no_id_1 = serde_json::json!({
            "type": "message",
            "timestamp": 1000,
            "message": { "role": "user", "content": "First ID-less prompt" }
        });
        let rec_no_id_2 = serde_json::json!({
            "type": "message",
            "timestamp": 1001,
            "message": { "role": "user", "content": "Second ID-less prompt" }
        });
        let rec_calls = serde_json::json!({
            "type": "message",
            "id": "m-calls",
            "timestamp": 1002,
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "toolCall", "id": call_a, "name": "bash", "arguments": {"cmd": "echo a"} },
                    { "type": "toolCall", "id": call_b, "name": "bash", "arguments": {"cmd": "echo b"} }
                ]
            }
        });
        let rec_empty_res_1 = serde_json::json!({
            "type": "message",
            "timestamp": 1003,
            "message": { "role": "toolResult", "toolCallId": "", "toolName": "bash", "content": [{"type": "text", "text": "r1"}] }
        });
        let rec_empty_res_2 = serde_json::json!({
            "type": "message",
            "timestamp": 1004,
            "message": { "role": "toolResult", "toolCallId": "", "toolName": "bash", "content": [{"type": "text", "text": "r2"}] }
        });

        let rec_dup_res_1 = serde_json::json!({
            "type": "message",
            "id": "res-dup-1",
            "timestamp": 1005,
            "message": { "role": "toolResult", "toolCallId": "shared-call-id", "toolName": "bash", "content": [{"type": "text", "text": "part 1"}] }
        });
        let rec_dup_res_2 = serde_json::json!({
            "type": "message",
            "id": "res-dup-2",
            "timestamp": 1006,
            "message": { "role": "toolResult", "toolCallId": "shared-call-id", "toolName": "bash", "content": [{"type": "text", "text": "part 2"}] }
        });

        let full = [
            rec_no_id_1.to_string(),
            rec_no_id_2.to_string(),
            rec_calls.to_string(),
            rec_empty_res_1.to_string(),
            rec_empty_res_2.to_string(),
            rec_dup_res_1.to_string(),
            rec_dup_res_2.to_string(),
        ]
        .join("\n");
        let mut sc1 = BTreeMap::new();
        let (entries1, _, _) = parse_pi_session_jsonl(&full, &mut sc1);
        let unique_ids: BTreeSet<&str> = entries1.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            unique_ids.len(),
            entries1.len(),
            "all entry IDs MUST be unique even with missing IDs, empty call IDs, duplicate toolCallIds, and shared 70+ char prefixes"
        );

        // Simulate rolling tail eviction dropping BOTH the first prompt AND the first of two
        // records sharing `toolCallId: "shared-call-id"` -> surviving second record MUST keep its exact ID!
        let rolled = [
            rec_no_id_2.to_string(),
            rec_calls.to_string(),
            rec_empty_res_1.to_string(),
            rec_empty_res_2.to_string(),
            rec_dup_res_2.to_string(),
        ]
        .join("\n");
        let mut sc2 = BTreeMap::new();
        let (entries2, _, _) = parse_pi_session_jsonl(&rolled, &mut sc2);
        let expected_surviving: Vec<&str> = entries1
            .iter()
            .filter(|e| e.body != "First ID-less prompt" && e.body != "part 1")
            .map(|e| e.id.as_str())
            .collect();
        let actual_surviving: Vec<&str> = entries2.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            expected_surviving, actual_surviving,
            "surviving entry IDs (including repeated toolCallId records) MUST stay identical when earlier records roll off the window"
        );
    }
}
