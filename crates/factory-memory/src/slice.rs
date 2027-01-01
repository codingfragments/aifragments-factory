use std::collections::BTreeSet;

use factory_domain::{
    MemoryDoc, MemoryInjectedSkill, MemoryLayer, MemorySourceKind, StageMemoryReadRule,
    TaskMemoryEntry, TaskMemoryScopeKind,
};
use serde::{Deserialize, Serialize};

/// Default character budget for a compiled stage `memory-slice.md` (~6k tokens).
pub const DEFAULT_MEMORY_SLICE_MAX_CHARS: usize = 24_000;

/// Explicit mapping between a database entity ID (e.g. `proj-atlas`) and its
/// Git memory directory slug (e.g. `atlas-commerce`) so slicing matches both
/// DB-seeded records and filesystem-scanned documents consistently (P1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeRef {
    pub id: String,
    pub slug: String,
    memory_templates: Vec<String>,
}

impl ScopeRef {
    pub fn new(id: impl Into<String>, slug: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            slug: slug.into(),
            memory_templates: Vec::new(),
        }
    }

    pub fn from_slug(slug: impl Into<String>) -> Self {
        let s = slug.into();
        Self {
            id: s.clone(),
            slug: s,
            memory_templates: Vec::new(),
        }
    }

    pub fn with_memory_templates(mut self, templates: &[String]) -> Self {
        self.memory_templates = templates.to_vec();
        self
    }

    fn template_index(&self, doc: &MemoryDoc) -> Option<usize> {
        if doc.layer != MemoryLayer::ProjectTemplate
            || doc.source_kind != MemorySourceKind::FactoryRepo
        {
            return None;
        }
        self.memory_templates
            .iter()
            .position(|slug| slug == &doc.scope_id)
    }

    fn project_order<'a>(&self, doc: &'a MemoryDoc) -> (u8, usize, &'a str, &'a str) {
        let (tier, index) = match self.template_index(doc) {
            Some(index) => (1, index),
            None => (0, usize::from(project_doc_priority(&doc.rel_path))),
        };
        (tier, index, &doc.rel_path, &doc.id)
    }

    fn matches_doc(&self, doc: &MemoryDoc, dir_root: &str) -> bool {
        let prefix = format!("{dir_root}/");
        if let Some(rest) = doc.rel_path.strip_prefix(&prefix)
            && let Some((path_slug, _)) = rest.split_once('/')
        {
            return path_slug == self.slug;
        }
        doc.scope_id == self.id || doc.scope_id == self.slug
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledMemorySlice {
    pub markdown: String,
    pub included_doc_ids: Vec<String>,
    pub truncated_doc_ids: Vec<String>,
    pub total_chars: usize,
}

/// Deterministically compile a bounded `memory-slice.md` for a stage Execution Bundle (RFC-003).
///
/// Priority order (deduplicated by `doc.id`):
/// 1. Layer 0 (`Global`) — engineering standards & security policies
/// 2. Layer 1 (`Project` matching `project`) — `topology.yaml` & `contracts.md` before `adrs/`
/// 3. Layer 2 (`Repository` matching any of `repos`) — repo conventions & quirks
/// 4. Additional FTS5 relevance hits (`fts_hits`, preserving BM25 order)
pub fn compile_memory_slice(
    all_docs: &[MemoryDoc],
    project: &ScopeRef,
    repos: &[ScopeRef],
    fts_hits: &[MemoryDoc],
    max_chars: usize,
) -> CompiledMemorySlice {
    let mut ordered: Vec<&MemoryDoc> = Vec::new();
    let mut seen_ids = BTreeSet::new();

    // 1. Layer 0: Global
    let mut globals: Vec<&MemoryDoc> = all_docs
        .iter()
        .filter(|d| d.layer == MemoryLayer::Global)
        .collect();
    globals.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    for doc in globals {
        if seen_ids.insert(doc.id.as_str()) {
            ordered.push(doc);
        }
    }

    // 2. Layer 1: Project (topology.yaml -> contracts.md -> other files -> adrs/)
    let mut project_docs: Vec<&MemoryDoc> = all_docs
        .iter()
        .filter(|d| {
            (d.layer == MemoryLayer::Project && project.matches_doc(d, "projects"))
                || (project.template_index(d).is_some() && !is_memory_skill_doc(d))
        })
        .collect();
    project_docs.sort_by_key(|d| project.project_order(d));
    for doc in project_docs {
        if seen_ids.insert(doc.id.as_str()) {
            ordered.push(doc);
        }
    }

    // 3. Layer 2: Affected Repositories
    let mut repo_docs: Vec<&MemoryDoc> = all_docs
        .iter()
        .filter(|d| {
            d.layer == MemoryLayer::Repository && repos.iter().any(|r| r.matches_doc(d, "repos"))
        })
        .collect();
    repo_docs.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    for doc in repo_docs {
        if seen_ids.insert(doc.id.as_str()) {
            ordered.push(doc);
        }
    }

    // 4. Extra FTS5 matches (preserving BM25 relevance order)
    for doc in fts_hits {
        // Template eligibility and ordering are determined exclusively by subscriptions.
        if doc.layer == MemoryLayer::ProjectTemplate {
            continue;
        }
        if seen_ids.insert(doc.id.as_str()) {
            ordered.push(doc);
        }
    }

    let mut markdown = String::new();
    let mut included_doc_ids = Vec::new();
    let mut truncated_doc_ids = Vec::new();
    let mut used_chars = 0usize;

    for doc in ordered {
        if used_chars >= max_chars {
            break;
        }
        let layer_tag = match doc.layer {
            MemoryLayer::Global => "Layer 0 / Global",
            MemoryLayer::Project => "Layer 1 / Project",
            MemoryLayer::ProjectTemplate => "Layer 1 / Project Template",
            MemoryLayer::Repository => "Layer 2 / Repo",
            MemoryLayer::WorkflowType => "Craft / Workflow-Type",
            MemoryLayer::Persona => "Craft / Persona",
            MemoryLayer::Task => "Task Memory",
        };
        let header = format!("## [{layer_tag}] {} (`{}`)\n\n", doc.title, doc.rel_path);
        let header_chars = header.chars().count();
        if used_chars + header_chars >= max_chars {
            break;
        }

        let remaining_for_body = max_chars - used_chars - header_chars;
        let body_trimmed = doc.body.trim();
        let body_chars = body_trimmed.chars().count();

        markdown.push_str(&header);
        used_chars += header_chars;

        if body_chars + 2 <= remaining_for_body {
            markdown.push_str(body_trimmed);
            markdown.push_str("\n\n");
            used_chars += body_chars + 2;
            included_doc_ids.push(doc.id.clone());
        } else {
            let suffix = "\n…[truncated]\n\n";
            let suffix_chars = suffix.chars().count();
            if remaining_for_body <= suffix_chars {
                let new_len = markdown.len() - header.len();
                markdown.truncate(new_len);
                break;
            }
            let take = remaining_for_body - suffix_chars;
            let excerpt: String = body_trimmed.chars().take(take).collect();
            markdown.push_str(&excerpt);
            markdown.push_str(suffix);
            included_doc_ids.push(doc.id.clone());
            truncated_doc_ids.push(doc.id.clone());
            break;
        }
    }

    CompiledMemorySlice {
        total_chars: markdown.chars().count(),
        markdown,
        included_doc_ids,
        truncated_doc_ids,
    }
}

fn project_doc_priority(rel_path: &str) -> u8 {
    if rel_path.ends_with("/topology.yaml") || rel_path.ends_with("/topology.yml") {
        0
    } else if rel_path.ends_with("/contracts.md") {
        1
    } else if rel_path.contains("/adrs/") {
        3
    } else {
        2
    }
}

/// Execution context for orthogonal per-stage `compile_memory_slice_v2` (RFC-004 §8.2).
/// Carries explicit `run_id` and optional `change_id` so Change-local Task memory never bleeds
/// across concurrent Changes or into outer Run stages (P1 #11).
#[derive(Debug, Clone)]
pub struct MemorySliceContextV2 {
    pub run_id: String,
    pub change_id: Option<String>,
    pub project: ScopeRef,
    pub repos: Vec<ScopeRef>,
    pub workflow_family: String,
    pub persona_id: Option<String>,
}

/// Pinned provenance entry recorded in a stage bundle manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlicedDocProvenance {
    pub doc_id: String,
    pub layer: MemoryLayer,
    pub source_kind: MemorySourceKind,
    pub rel_path: String,
    pub content_sha256: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlicedTaskProvenance {
    pub scope_kind: TaskMemoryScopeKind,
    pub mem_key: String,
    pub revision: u32,
    pub content_sha256: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledMemorySliceV2 {
    pub markdown: String,
    pub docs: Vec<SlicedDocProvenance>,
    pub task_entries: Vec<SlicedTaskProvenance>,
    pub total_bytes: usize,
}

/// Deterministically compose a stage's `memory-slice.md` from all 6 orthogonal memory dimensions
/// in the exact order and per-scope byte budgets declared in `stage.memory.read` (RFC-004 §8.2).
pub fn compile_memory_slice_v2(
    all_docs: &[MemoryDoc],
    task_entries: &[TaskMemoryEntry],
    ctx: &MemorySliceContextV2,
    read_rules: &[StageMemoryReadRule],
    default_task_max_bytes: usize,
) -> CompiledMemorySliceV2 {
    let mut markdown = String::new();
    let mut included_docs = Vec::new();
    let mut included_tasks = Vec::new();
    let mut seen_doc_ids = BTreeSet::new();
    let mut seen_task_keys = BTreeSet::new();

    for rule in read_rules {
        let budget = rule.max_bytes.unwrap_or(default_task_max_bytes);
        if budget == 0 {
            continue;
        }
        let mut rule_used_bytes = 0usize;

        if rule.scope == MemoryLayer::Task {
            // P1 #11: Strictly filter task entries by `(ctx.run_id, ctx.change_id)`!
            // Outer stages (`ctx.change_id == None`) see ONLY `Initiative` entries;
            // Change stages see `Initiative` entries + ONLY their own `Change`'s entries!
            let scoped_tasks: Vec<&TaskMemoryEntry> = task_entries
                .iter()
                .filter(|te| {
                    te.run_id == ctx.run_id
                        && match te.scope_kind {
                            TaskMemoryScopeKind::Initiative => te.change_id.is_none(),
                            TaskMemoryScopeKind::Change => {
                                ctx.change_id.is_some() && te.change_id == ctx.change_id
                            }
                        }
                })
                .collect();

            let mut matching: Vec<&TaskMemoryEntry> = if rule.keys.is_empty() {
                scoped_tasks
            } else {
                rule.keys
                    .iter()
                    .filter_map(|full_key| {
                        let (want_scope, want_key) = parse_task_key(full_key);
                        scoped_tasks.iter().copied().find(|te| {
                            te.mem_key == want_key
                                && want_scope.map(|s| s == te.scope_kind).unwrap_or(true)
                        })
                    })
                    .collect()
            };
            if rule.keys.is_empty() {
                matching.sort_by(|a, b| {
                    a.scope_kind
                        .cmp(&b.scope_kind)
                        .then_with(|| a.mem_key.cmp(&b.mem_key))
                });
            }
            for te in matching {
                let dedup = (te.scope_kind, te.mem_key.as_str());
                if !seen_task_keys.insert(dedup) || rule_used_bytes >= budget {
                    continue;
                }
                let scope_lbl = match te.scope_kind {
                    TaskMemoryScopeKind::Initiative => "initiative",
                    TaskMemoryScopeKind::Change => "change",
                };
                let header = format!(
                    "## [task/{scope_lbl} | coordinator_task | rev:{}] `{}`\n\n",
                    te.revision, te.mem_key
                );
                match append_bounded_section(
                    &mut markdown,
                    &header,
                    te.content.trim(),
                    budget,
                    &mut rule_used_bytes,
                ) {
                    AppendResult::Skipped => {}
                    AppendResult::Full => {
                        included_tasks.push(SlicedTaskProvenance {
                            scope_kind: te.scope_kind,
                            mem_key: te.mem_key.clone(),
                            revision: te.revision,
                            content_sha256: te.content_sha256.clone(),
                            truncated: false,
                        });
                    }
                    AppendResult::Truncated => {
                        included_tasks.push(SlicedTaskProvenance {
                            scope_kind: te.scope_kind,
                            mem_key: te.mem_key.clone(),
                            revision: te.revision,
                            content_sha256: te.content_sha256.clone(),
                            truncated: true,
                        });
                    }
                }
            }
            continue;
        }

        let mut matching_docs: Vec<&MemoryDoc> = all_docs
            .iter()
            .filter(|d| doc_matches_v2_rule(d, rule.scope, ctx))
            .collect();
        if matches!(
            rule.scope,
            MemoryLayer::Project | MemoryLayer::ProjectTemplate
        ) {
            matching_docs
                .retain(|d| d.layer != MemoryLayer::ProjectTemplate || !is_memory_skill_doc(d));
            matching_docs.sort_by_key(|d| ctx.project.project_order(d));
        } else {
            matching_docs.sort_by(|a, b| a.rel_path.cmp(&b.rel_path).then_with(|| a.id.cmp(&b.id)));
        }

        for doc in matching_docs {
            if !seen_doc_ids.insert(doc.id.as_str()) || rule_used_bytes >= budget {
                continue;
            }
            let src_lbl = match doc.source_kind {
                MemorySourceKind::FactoryRepo => "factory_repo",
                MemorySourceKind::InRepo => "in_repo",
                MemorySourceKind::CoordinatorTask => "coordinator_task",
            };
            let header = format!(
                "## [{:?} | {src_lbl} | `{}`] {}\n\n",
                doc.layer, doc.rel_path, doc.title
            );
            match append_bounded_section(
                &mut markdown,
                &header,
                doc.body.trim(),
                budget,
                &mut rule_used_bytes,
            ) {
                AppendResult::Skipped => {}
                AppendResult::Full => {
                    included_docs.push(SlicedDocProvenance {
                        doc_id: doc.id.clone(),
                        layer: doc.layer,
                        source_kind: doc.source_kind,
                        rel_path: doc.rel_path.clone(),
                        content_sha256: doc.content_sha256.clone(),
                        truncated: false,
                    });
                }
                AppendResult::Truncated => {
                    included_docs.push(SlicedDocProvenance {
                        doc_id: doc.id.clone(),
                        layer: doc.layer,
                        source_kind: doc.source_kind,
                        rel_path: doc.rel_path.clone(),
                        content_sha256: doc.content_sha256.clone(),
                        truncated: true,
                    });
                }
            }
        }
    }

    CompiledMemorySliceV2 {
        total_bytes: markdown.len(),
        markdown,
        docs: included_docs,
        task_entries: included_tasks,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppendResult {
    Skipped,
    Full,
    Truncated,
}

fn parse_task_key(raw: &str) -> (Option<TaskMemoryScopeKind>, &str) {
    let normalized = raw.strip_prefix("task.").unwrap_or(raw);
    if let Some(rest) = normalized.strip_prefix("initiative.") {
        (Some(TaskMemoryScopeKind::Initiative), rest)
    } else if let Some(rest) = normalized.strip_prefix("change.") {
        (Some(TaskMemoryScopeKind::Change), rest)
    } else {
        (None, normalized)
    }
}

fn doc_matches_v2_rule(doc: &MemoryDoc, scope: MemoryLayer, ctx: &MemorySliceContextV2) -> bool {
    if doc.layer == MemoryLayer::ProjectTemplate {
        return matches!(scope, MemoryLayer::Project | MemoryLayer::ProjectTemplate)
            && ctx.project.template_index(doc).is_some();
    }
    if doc.layer != scope {
        return false;
    }
    match scope {
        MemoryLayer::Global => true,
        MemoryLayer::Project => {
            doc.scope_id == ctx.project.id
                || (ctx.project.id == ctx.project.slug && ctx.project.matches_doc(doc, "projects"))
        }
        // P1 #9: Match strictly by resolved stable ownership (`doc.scope_id == r.id`) so identical
        // repository slugs across distinct memory roots NEVER bleed AND nested legacy paths like
        // `repos/api/adr/decision.md` work cleanly without guessing layout from path depth!
        MemoryLayer::Repository => ctx.repos.iter().any(|r| {
            doc.scope_id == r.id
                || (doc.source_kind == MemorySourceKind::FactoryRepo
                    && r.id == r.slug
                    && doc.scope_id == r.slug)
        }),
        MemoryLayer::WorkflowType => {
            doc.scope_id == ctx.workflow_family
                || doc
                    .rel_path
                    .starts_with(&format!("workflows/{}/", ctx.workflow_family))
        }
        MemoryLayer::Persona => ctx.persona_id.as_deref().is_some_and(|pid| {
            doc.scope_id == pid || doc.rel_path.starts_with(&format!("personas/{pid}/"))
        }),
        MemoryLayer::ProjectTemplate | MemoryLayer::Task => false,
    }
}

fn append_bounded_section(
    markdown: &mut String,
    header: &str,
    body: &str,
    budget_bytes: usize,
    used_bytes: &mut usize,
) -> AppendResult {
    if *used_bytes + header.len() >= budget_bytes {
        return AppendResult::Skipped;
    }
    let remaining = budget_bytes - *used_bytes - header.len();
    if body.len() + 2 <= remaining {
        markdown.push_str(header);
        markdown.push_str(body);
        markdown.push_str("\n\n");
        *used_bytes += header.len() + body.len() + 2;
        AppendResult::Full
    } else {
        let suffix = "\n…[truncated]\n\n";
        if remaining <= suffix.len() {
            return AppendResult::Skipped;
        }
        let max_body = remaining - suffix.len();
        let mut end = max_body.min(body.len());
        while end > 0 && !body.is_char_boundary(end) {
            end -= 1;
        }
        markdown.push_str(header);
        markdown.push_str(&body[..end]);
        markdown.push_str(suffix);
        *used_bytes = budget_bytes;
        AppendResult::Truncated
    }
}

/// Maximum number of Memory-Injected Skills materialized per stage launch.
pub const DEFAULT_MAX_MEMORY_SKILLS: usize = 8;
/// Maximum byte length per Memory-Injected Skill file.
pub const DEFAULT_MAX_MEMORY_SKILL_BYTES: usize = 16 * 1024;

fn memory_skill_layer_priority(layer: MemoryLayer) -> u8 {
    match layer {
        MemoryLayer::Persona => 6,
        MemoryLayer::WorkflowType => 5,
        MemoryLayer::Repository => 4,
        MemoryLayer::Project => 3,
        MemoryLayer::ProjectTemplate => 2,
        MemoryLayer::Global => 1,
        MemoryLayer::Task => 0,
    }
}

fn skill_path_tail_with_project<'a>(
    segments: &'a [&'a str],
    project_slug: Option<&str>,
) -> Option<&'a [&'a str]> {
    if segments.is_empty()
        || segments
            .iter()
            .any(|seg| seg.is_empty() || *seg == "." || *seg == "..")
    {
        return None;
    }
    match segments {
        ["skills", rest @ ..] if !rest.is_empty() => Some(rest),
        ["global", "skills", rest @ ..] if !rest.is_empty() => Some(rest),
        ["projects", _, "skills", rest @ ..]
        | ["templates", "projects", _, "skills", rest @ ..]
            if !rest.is_empty() =>
        {
            Some(rest)
        }
        // Qualified `repos/<project_slug>/<repo_slug>/skills/...` (when project_slug is known,
        // `first` MUST equal `project_slug` so nested legacy docs like `repos/api/docs/skills/review.md`
        // are NEVER misclassified as qualified skills!):
        ["repos", first, _, "skills", rest @ ..]
            if !rest.is_empty() && project_slug.is_none_or(|ps| ps == *first) =>
        {
            Some(rest)
        }
        // Legacy `repos/<repo_slug>/skills/...` ONLY when `segments[1]` is NOT the known qualified
        // `project_slug` (otherwise `repos/<project>/skills/README.md` is ordinary memory inside a
        // repository legitimately named `skills`!).
        ["repos", first, "skills", rest @ ..]
            if !rest.is_empty() && project_slug.is_none_or(|ps| ps != *first) =>
        {
            Some(rest)
        }
        ["workflows", _, "skills", rest @ ..] if !rest.is_empty() => Some(rest),
        ["personas", _, "skills", rest @ ..] if !rest.is_empty() => Some(rest),
        _ => None,
    }
}

/// Resolve a portable Memory-Injected Skill slug from a `MemoryDoc`'s `rel_path`, supporting BOTH
/// production `MemoryRepository::scan_all` paths (rooted at the memory repository root):
/// - `global/skills/<slug>.md` or `global/skills/<slug>/SKILL.md`
/// - `projects/<proj>/skills/<slug>.md` or `projects/<proj>/skills/<slug>/SKILL.md`
/// - `repos/<proj>/<repo>/skills/<slug>.md` or `repos/<repo>/skills/<slug>.md` (and `.../SKILL.md`)
/// - `workflows/<wf>/skills/<slug>.md` (and `.../SKILL.md`)
/// - `personas/<persona>/skills/<slug>.md` (and `.../SKILL.md`)
/// - bare/in-repo `skills/<slug>.md` or `skills/<slug>/SKILL.md`
pub fn extract_skill_slug_from_rel_path(rel_path: &str) -> Option<String> {
    extract_skill_slug_for_project(rel_path, None)
}

pub fn extract_skill_slug_for_project(
    rel_path: &str,
    project_slug: Option<&str>,
) -> Option<String> {
    let norm = rel_path.replace('\\', "/");
    let trimmed = norm.trim_start_matches("./").trim_start_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    let tail = skill_path_tail_with_project(&segments, project_slug)?;

    let raw_slug = match tail {
        [file] => file.strip_suffix(".md")?,
        [dir, file] if file.eq_ignore_ascii_case("SKILL.md") => dir,
        _ => return None,
    };
    let clean: String = raw_slug
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let clean = clean.trim_matches('-').to_string();
    if clean.is_empty() || clean.len() > 64 {
        return None;
    }
    Some(clean)
}

/// Returns `true` for ANY document residing under a recognized Factory Memory `skills/` location,
/// independent of slug validity or secret checks — guaranteeing rejected/overlong/malformed skill
/// files NEVER fall back into ordinary `memory-slice.md` or `persona-memory.md`!
pub fn is_memory_skill_doc(doc: &MemoryDoc) -> bool {
    is_memory_skill_doc_for_project(doc, None)
}

/// Project-aware variant of `is_memory_skill_doc` that accurately distinguishes ordinary memory
/// inside a qualified repository named `skills` (`repos/<project_slug>/skills/README.md`) from a
/// genuine skill (`repos/<project_slug>/skills/skills/review.md`).
pub fn is_memory_skill_doc_for_project(doc: &MemoryDoc, project_slug: Option<&str>) -> bool {
    let norm = doc.rel_path.replace('\\', "/");
    let trimmed = norm.trim_start_matches("./").trim_start_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    skill_path_tail_with_project(&segments, project_slug).is_some()
}

fn content_contains_secret_literal(content: &str) -> bool {
    content.lines().any(factory_domain::looks_like_secret_value)
}

/// Extract portable Memory-Injected Skills matching the stage's canonical v2 ownership context
/// (`MemorySliceContextV2` via `doc_matches_v2_rule`) and optional `allowed_layers` from
/// `stage.memory.read` (Phase C).
///
/// - Higher-specificity layers override lower-specificity layers with the same slug
///   (`Persona > WorkflowType > Repository > Project > ProjectTemplate > Global`).
/// - Rejects any doc whose content contains obvious secret literals so credentials never leak
///   out of Git-backed Memory.
pub fn extract_memory_injected_skills(
    all_docs: &[MemoryDoc],
    ctx: &MemorySliceContextV2,
    allowed_layers: Option<&[MemoryLayer]>,
    max_skills: usize,
    max_bytes_per_skill: usize,
) -> Vec<MemoryInjectedSkill> {
    let mut best_by_slug: std::collections::BTreeMap<String, (&MemoryDoc, MemoryInjectedSkill)> =
        std::collections::BTreeMap::new();

    for doc in all_docs {
        let matches = match allowed_layers {
            Some(scopes) => scopes
                .iter()
                .any(|&scope| doc_matches_v2_rule(doc, scope, ctx)),
            None => doc_matches_v2_rule(doc, doc.layer, ctx),
        };
        if !matches {
            continue;
        }
        let Some(slug) = extract_skill_slug_for_project(&doc.rel_path, Some(&ctx.project.slug))
        else {
            continue;
        };
        let trimmed = doc.body.trim();
        if trimmed.is_empty() || content_contains_secret_literal(trimmed) {
            continue;
        }
        let prio = memory_skill_layer_priority(doc.layer);
        let replace = best_by_slug.get(&slug).is_none_or(|(prev, _)| {
            if doc.layer != prev.layer {
                return prio > memory_skill_layer_priority(prev.layer);
            }
            if doc.layer == MemoryLayer::ProjectTemplate {
                ctx.project.project_order(doc) < ctx.project.project_order(prev)
            } else {
                doc.id < prev.id
            }
        });
        if replace {
            let mut body = trimmed.to_string();
            if body.len() > max_bytes_per_skill {
                let mut end = max_bytes_per_skill;
                while end > 0 && !body.is_char_boundary(end) {
                    end -= 1;
                }
                body.truncate(end);
            }
            best_by_slug.insert(
                slug.clone(),
                (
                    doc,
                    MemoryInjectedSkill {
                        slug,
                        doc_id: doc.id.clone(),
                        layer: doc.layer,
                        content: body,
                    },
                ),
            );
        }
    }

    let mut ranked: Vec<(u8, MemoryInjectedSkill)> = best_by_slug
        .into_values()
        .map(|(doc, skill)| (memory_skill_layer_priority(doc.layer), skill))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.slug.cmp(&b.1.slug)));
    ranked
        .into_iter()
        .take(max_skills)
        .map(|(_, s)| s)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_memory_injected_skills_supports_scanner_layouts_ownership_stage_scopes_and_secret_filter()
     {
        let mk = |id: &str, layer: MemoryLayer, scope: &str, rel: &str, body: &str| MemoryDoc {
            id: id.into(),
            layer,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: scope.into(),
            rel_path: rel.into(),
            title: id.into(),
            body: body.into(),
            content_sha256: "0".repeat(64),
            updated_at_ms: 1,
        };
        let docs = vec![
            mk(
                "d1",
                MemoryLayer::Global,
                "global",
                "global/skills/tdd/SKILL.md",
                "# Global TDD",
            ),
            mk(
                "d2",
                MemoryLayer::Persona,
                "careful-implementer",
                "personas/careful-implementer/skills/tdd.md",
                "# Persona TDD",
            ),
            mk(
                "d3",
                MemoryLayer::Project,
                "proj-alpha",
                "projects/alpha/skills/review.md",
                "# Project Review",
            ),
            // Ownership collision check: another repo whose stable ID happens to equal our repo's slug!
            mk(
                "d4-foreign",
                MemoryLayer::Repository,
                "repo-a",
                "repos/other/repo-a/skills/foreign.md",
                "# Foreign repo skill",
            ),
            mk(
                "d4-owned",
                MemoryLayer::Repository,
                "repo-id-owned",
                "repos/alpha/repo-a/skills/owned-skill/SKILL.md",
                "# Owned repo skill",
            ),
            mk(
                "d5",
                MemoryLayer::Global,
                "global",
                "global/skills/leaked.md",
                "api_key=sk-live-secret12345",
            ),
            mk(
                "d6",
                MemoryLayer::Global,
                "global",
                "global/notes/not-a-skill.md",
                "# Ignore",
            ),
        ];
        let ctx = MemorySliceContextV2 {
            run_id: "run-test".into(),
            project: ScopeRef::new("proj-alpha", "alpha"),
            repos: vec![ScopeRef::new("repo-id-owned", "repo-a")],
            workflow_family: "feature-sdlc".into(),
            persona_id: Some("careful-implementer".into()),
            change_id: None,
        };
        // Full scope (no stage.memory.read restriction)
        let skills = extract_memory_injected_skills(
            &docs,
            &ctx,
            None,
            DEFAULT_MAX_MEMORY_SKILLS,
            DEFAULT_MAX_MEMORY_SKILL_BYTES,
        );
        assert_eq!(skills.len(), 3);
        assert_eq!(skills[0].slug, "tdd");
        assert_eq!(skills[0].layer, MemoryLayer::Persona);
        assert_eq!(skills[1].slug, "owned-skill");
        assert_eq!(skills[1].layer, MemoryLayer::Repository);
        assert_eq!(skills[2].slug, "review");
        assert_eq!(skills[2].layer, MemoryLayer::Project);
        assert!(!skills.iter().any(|s| s.slug == "foreign"));
        assert!(!skills.iter().any(|s| s.slug == "leaked"));

        // Restricted stage.memory.read (Repository only!) excludes Persona/Project/Global skills!
        let repo_only = [MemoryLayer::Repository];
        let scoped = extract_memory_injected_skills(
            &docs,
            &ctx,
            Some(&repo_only),
            DEFAULT_MAX_MEMORY_SKILLS,
            DEFAULT_MAX_MEMORY_SKILL_BYTES,
        );
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].slug, "owned-skill");

        // Overlong (65-char) slug skill is STILL recognized by `is_memory_skill_doc` (excluded from
        // ordinary memory slices!) while rejected from skill extraction!
        let overlong = mk(
            "d-overlong",
            MemoryLayer::Global,
            "global",
            &format!("global/skills/{}.md", "a".repeat(65)),
            "api_key=sk-live-overlong-secret",
        );
        assert!(is_memory_skill_doc(&overlong));
        assert!(extract_skill_slug_from_rel_path(&overlong.rel_path).is_none());

        // Qualified repository named `skills`: ordinary memory (`repos/alpha/skills/README.md`)
        // MUST stay ordinary memory, while genuine skill (`repos/alpha/skills/skills/review.md`)
        // MUST be recognized as a skill!
        let ordinary_in_skills_repo = mk(
            "d-ord-skills-repo",
            MemoryLayer::Repository,
            "repo-id-skills",
            "repos/alpha/skills/README.md",
            "# Ordinary repo README",
        );
        let genuine_in_skills_repo = mk(
            "d-skill-in-skills-repo",
            MemoryLayer::Repository,
            "repo-id-skills",
            "repos/alpha/skills/skills/review.md",
            "# Genuine skill in skills repo",
        );
        assert!(!is_memory_skill_doc_for_project(
            &ordinary_in_skills_repo,
            Some("alpha")
        ));
        assert!(is_memory_skill_doc_for_project(
            &genuine_in_skills_repo,
            Some("alpha")
        ));
        assert_eq!(
            extract_skill_slug_for_project(&ordinary_in_skills_repo.rel_path, Some("alpha")),
            None
        );
        assert_eq!(
            extract_skill_slug_for_project(&genuine_in_skills_repo.rel_path, Some("alpha"))
                .as_deref(),
            Some("review")
        );

        // Nested ordinary doc in a legacy repo (`repos/api/docs/skills/review.md` for project `alpha`)
        // MUST NOT be misclassified as a qualified skill!
        let nested_legacy_doc = mk(
            "d-nested-legacy",
            MemoryLayer::Repository,
            "repo-id-api",
            "repos/api/docs/skills/review.md",
            "# Nested ordinary doc",
        );
        assert!(!is_memory_skill_doc_for_project(
            &nested_legacy_doc,
            Some("alpha")
        ));
        assert_eq!(
            extract_skill_slug_for_project(&nested_legacy_doc.rel_path, Some("alpha")),
            None
        );
    }

    #[test]
    fn parse_task_key_accepts_optional_task_prefix_for_initiative_and_change() {
        assert_eq!(
            parse_task_key("initiative.phase_plan"),
            (Some(TaskMemoryScopeKind::Initiative), "phase_plan")
        );
        assert_eq!(
            parse_task_key("task.initiative.phase_plan"),
            (Some(TaskMemoryScopeKind::Initiative), "phase_plan")
        );
        assert_eq!(
            parse_task_key("change.oracle_notes"),
            (Some(TaskMemoryScopeKind::Change), "oracle_notes")
        );
        assert_eq!(
            parse_task_key("task.change.oracle_notes"),
            (Some(TaskMemoryScopeKind::Change), "oracle_notes")
        );
    }
}
