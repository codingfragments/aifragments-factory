use std::collections::BTreeSet;

use factory_domain::{MemoryDoc, MemoryLayer};

/// Default character budget for a compiled stage `memory-slice.md` (~6k tokens).
pub const DEFAULT_MEMORY_SLICE_MAX_CHARS: usize = 24_000;

/// Explicit mapping between a database entity ID (e.g. `proj-atlas`) and its
/// Git memory directory slug (e.g. `atlas-commerce`) so slicing matches both
/// DB-seeded records and filesystem-scanned documents consistently (P1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeRef {
    pub id: String,
    pub slug: String,
}

impl ScopeRef {
    pub fn new(id: impl Into<String>, slug: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            slug: slug.into(),
        }
    }

    pub fn from_slug(slug: impl Into<String>) -> Self {
        let s = slug.into();
        Self {
            id: s.clone(),
            slug: s,
        }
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
        .filter(|d| d.layer == MemoryLayer::Project && project.matches_doc(d, "projects"))
        .collect();
    project_docs.sort_by(|a, b| {
        project_doc_priority(&a.rel_path)
            .cmp(&project_doc_priority(&b.rel_path))
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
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
            MemoryLayer::Repository => "Layer 2 / Repo",
            MemoryLayer::Run => "Layer 3 / Run",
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
