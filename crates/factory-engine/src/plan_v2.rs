//! First-class `Plan` YAML parser, multi-Change dependency scheduler (`sequential` vs `dependency_dag`),
//! and single-transaction `Plan v1 -> Plan v2` supersession preserving merged Changes & active takeovers
//! (RFC-004 §5 & §7.1).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

use factory_domain::*;
use factory_store::FactoryStore;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDeliveryOverrideYaml {
    #[serde(default)]
    pub branch_strategy: Option<BranchStrategy>,
    #[serde(default)]
    pub execution: Option<ChangeExecutionMode>,
    #[serde(default)]
    pub closing_doc_stage: Option<bool>,
    /// Optional per-Plan active Change cap override (bounded by `min(workflow_cap, plan_override_cap)` — RFC-006 §5.1).
    #[serde(default)]
    pub max_concurrent_changes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanChangeSpecYaml {
    pub id: String,
    pub title: String,
    pub target_repos: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    /// Optional structured planner hints listing repo-scoped or plain path globs touched by this Change (RFC-006 §5.2).
    #[serde(default)]
    pub touched_paths: Vec<String>,
    /// Optional shared logical resources (e.g. `db:migrations`, `contract:webhook-event-v1`) for overlap detection (RFC-006 §5.2).
    #[serde(default)]
    pub shared_resources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSpecYaml {
    pub plan_version: u32,
    pub summary: String,
    #[serde(default)]
    pub delivery_override: Option<PlanDeliveryOverrideYaml>,
    pub changes: Vec<PlanChangeSpecYaml>,
}

/// Parse and strictly validate structured `plan.yaml` (unique slugs, non-empty target_repos,
/// valid references, and Kahn-verified acyclic `depends_on` DAG — RFC-004 §5.1).
pub fn parse_and_validate_plan_yaml(raw_yaml: &str) -> EngineResult<PlanSpecYaml> {
    let spec: PlanSpecYaml =
        serde_yaml::from_str(raw_yaml).map_err(|e| EngineError::InvalidPlanYaml(format!("{e}")))?;

    if spec.plan_version == 0 {
        return Err(EngineError::InvalidPlanYaml(
            "plan_version must be >= 1".into(),
        ));
    }
    if let Some(ref ov) = spec.delivery_override
        && ov.max_concurrent_changes == Some(0)
    {
        return Err(EngineError::InvalidPlanYaml(
            "delivery_override.max_concurrent_changes must be >= 1 when specified".into(),
        ));
    }
    if spec.summary.trim().is_empty() {
        return Err(EngineError::InvalidPlanYaml(
            "plan summary must not be empty".into(),
        ));
    }
    if spec.changes.is_empty() {
        return Err(EngineError::InvalidPlanYaml(
            "plan.yaml must declare at least one Change".into(),
        ));
    }

    let mut slugs = BTreeSet::new();
    for ch in &spec.changes {
        if ch.id.trim().is_empty() || ch.title.trim().is_empty() {
            return Err(EngineError::InvalidPlanYaml(
                "every Change must have non-empty id and title".into(),
            ));
        }
        if !slugs.insert(ch.id.as_str()) {
            return Err(EngineError::InvalidPlanYaml(format!(
                "duplicate Change id `{}` in plan.yaml",
                ch.id
            )));
        }
        if ch.target_repos.is_empty() {
            return Err(EngineError::InvalidPlanYaml(format!(
                "Change `{}` must declare at least one target repository",
                ch.id
            )));
        }
    }

    let mut indegree: BTreeMap<&str, usize> = slugs.iter().map(|&s| (s, 0usize)).collect();
    let mut adj: BTreeMap<&str, Vec<&str>> = slugs.iter().map(|&s| (s, Vec::new())).collect();
    for ch in &spec.changes {
        let mut seen_deps = BTreeSet::new();
        for dep in &ch.depends_on {
            if !slugs.contains(dep.as_str()) {
                return Err(EngineError::InvalidPlanYaml(format!(
                    "Change `{}` depends_on unknown Change `{dep}`",
                    ch.id
                )));
            }
            if dep == &ch.id {
                return Err(EngineError::InvalidPlanYaml(format!(
                    "Change `{}` cannot depend on itself",
                    ch.id
                )));
            }
            if seen_deps.insert(dep.as_str()) {
                adj.get_mut(dep.as_str()).unwrap().push(ch.id.as_str());
                *indegree.get_mut(ch.id.as_str()).unwrap() += 1;
            }
        }
    }

    let mut q: VecDeque<&str> = indegree
        .iter()
        .filter_map(|(&id, &deg)| if deg == 0 { Some(id) } else { None })
        .collect();
    let mut visited = 0usize;
    while let Some(u) = q.pop_front() {
        visited += 1;
        for &v in &adj[u] {
            let d = indegree.get_mut(v).unwrap();
            *d -= 1;
            if *d == 0 {
                q.push_back(v);
            }
        }
    }
    if visited != spec.changes.len() {
        return Err(EngineError::InvalidPlanYaml(
            "cycle detected in plan.yaml Change `depends_on` graph".into(),
        ));
    }

    Ok(spec)
}

/// Sort Changes deterministically in the exact order declared by `plan_yaml` (falling back to
/// `created_at_ms` + `slug` for carried Changes omitted from the YAML — P1 #3).
pub fn order_changes_by_plan(plan_yaml: &str, changes: &mut [Change]) {
    let rank_by_slug: BTreeMap<String, usize> = parse_and_validate_plan_yaml(plan_yaml)
        .map(|p| {
            p.changes
                .into_iter()
                .enumerate()
                .map(|(idx, c)| (c.id, idx))
                .collect()
        })
        .unwrap_or_default();
    changes.sort_by(|a, b| {
        let ra = rank_by_slug.get(&a.slug).copied().unwrap_or(usize::MAX);
        let rb = rank_by_slug.get(&b.slug).copied().unwrap_or(usize::MAX);
        (ra, a.created_at_ms, &a.slug).cmp(&(rb, b.created_at_ms, &b.slug))
    });
}

/// Compute the effective per-Plan active Change concurrency ceiling (`min` of workflow cap and
/// Plan override cap when both are specified — RFC-006 §5.1).
pub fn effective_max_concurrent_changes(
    workflow_cap: Option<u32>,
    plan_override_cap: Option<u32>,
) -> Option<u32> {
    match (
        workflow_cap.filter(|&c| c > 0),
        plan_override_cap.filter(|&c| c > 0),
    ) {
        (Some(w), Some(p)) => Some(w.min(p)),
        (Some(w), None) => Some(w),
        (None, Some(p)) => Some(p),
        (None, None) => None,
    }
}

/// Deterministic planning-phase concurrency & hidden-dependency analyzer (RFC-006 §5.2).
///
/// Computes topological execution waves, transitive reachability, theoretical vs. bounded
/// effective parallelism, and detects all 4 concurrency-limiter classes across potentially
/// concurrent Change pairs `(A, B)`:
/// 1. `SameRepoPathOverlap` (`Blocker` on hotspot paths like migrations/lockfiles/schemas/generated, else `Warning`)
/// 2. `SharedResourceContention` (`Blocker` on DB/lock/port/fixture tokens, else `Warning`)
/// 3. `UndeclaredTopologyDependency` (`Warning` when `R1.exported_paths` intersects `A.touched_paths`, else `Advisory`)
/// 4. `SameRepoHotspotWithoutPaths` (`Advisory` when concurrent same-repo Changes omit `touched_paths`)
pub fn analyze_plan_concurrency(
    plan: &PlanSpecYaml,
    repos: &[Repository],
    topology: Option<&factory_memory::TopologyConfig>,
    workflow_max_concurrent_changes: Option<u32>,
    execution_mode: ChangeExecutionMode,
) -> PlanConcurrencyReport {
    let plan_override_cap = plan
        .delivery_override
        .as_ref()
        .and_then(|d| d.max_concurrent_changes);
    let effective_cap =
        effective_max_concurrent_changes(workflow_max_concurrent_changes, plan_override_cap);
    let effective_mode = plan
        .delivery_override
        .as_ref()
        .and_then(|d| d.execution)
        .unwrap_or(execution_mode);

    let n = plan.changes.len();
    if n == 0 {
        return PlanConcurrencyReport::default();
    }

    let idx_by_id: BTreeMap<&str, usize> = plan
        .changes
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), i))
        .collect();

    // 1. Compute topological depth (wave index) for every Change.
    //    P1 #5: Under `Sequential` mode, order waves via deterministic Kahn topological order
    //    (tie-broken by original YAML declaration index) so `a depends_on [b]` reports `[b]`, `[a]`!
    if effective_mode == ChangeExecutionMode::Sequential {
        let topo_order = topological_order_by_index(n, |i| {
            plan.changes[i]
                .depends_on
                .iter()
                .filter_map(|dep| idx_by_id.get(dep.as_str()).copied())
                .collect()
        });
        let waves: Vec<Vec<String>> = topo_order
            .into_iter()
            .map(|i| vec![plan.changes[i].id.clone()])
            .collect();
        return PlanConcurrencyReport {
            waves,
            theoretical_max_parallelism: 1,
            effective_max_parallelism: 1,
            findings: Vec::new(),
        };
    }

    let mut depth = vec![0usize; n];
    // Relax DAG depths up to `n` iterations (plan is already Kahn-validated acyclic).
    for _ in 0..n {
        let mut changed = false;
        for (i, ch) in plan.changes.iter().enumerate() {
            for dep in &ch.depends_on {
                if let Some(&dep_idx) = idx_by_id.get(dep.as_str()) {
                    let cand = depth[dep_idx] + 1;
                    if cand > depth[i] {
                        depth[i] = cand;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    let max_depth = depth.iter().copied().max().unwrap_or(0);
    let mut waves: Vec<Vec<String>> = vec![Vec::new(); max_depth + 1];
    for (i, ch) in plan.changes.iter().enumerate() {
        waves[depth[i]].push(ch.id.clone());
    }

    // 2. Transitive reachability: `reaches[u][v] == true` means `u` is a transitive dependency of `v`
    //    (so `u` must precede `v` and they can never run concurrently).
    let mut reaches = vec![vec![false; n]; n];
    for (v, ch) in plan.changes.iter().enumerate() {
        for dep in &ch.depends_on {
            if let Some(&u) = idx_by_id.get(dep.as_str()) {
                reaches[u][v] = true;
            }
        }
    }
    for k in 0..n {
        for i in 0..n {
            if !reaches[i][k] {
                continue;
            }
            for j in 0..n {
                if reaches[k][j] {
                    reaches[i][j] = true;
                }
            }
        }
    }

    // P2 #2: Exact DAG width (maximum antichain size via Dilworth's theorem: `n - max_bipartite_matching(reaches)`),
    // so e.g. `A -> C`, `A -> D`, plus independent `B` accurately reports theoretical max parallelism = 3 (`{B, C, D}`)!
    let theoretical_max = compute_dag_width(&reaches).max(1);
    let effective_max = match effective_cap {
        Some(cap) => theoretical_max.min(cap).max(1),
        None => theoretical_max,
    };

    // Map repo ID or slug -> canonical repo slug.
    let canonical_repo_slug = |raw: &str| -> String {
        let trimmed = raw.trim();
        repos
            .iter()
            .find(|r| r.id == trimmed || r.slug == trimmed)
            .map(|r| r.slug.clone())
            .unwrap_or_else(|| trimmed.to_string())
    };

    // Helper: parse `touched_paths` entries into `(Option<repo_slug>, normalized_pattern)`.
    let parse_touched = |ch: &PlanChangeSpecYaml| -> Vec<(Option<String>, String)> {
        let single_repo = if ch.target_repos.len() == 1 {
            Some(canonical_repo_slug(&ch.target_repos[0]))
        } else {
            None
        };
        ch.touched_paths
            .iter()
            .filter_map(|raw| {
                let t = raw.trim().replace('\\', "/");
                if t.is_empty() {
                    return None;
                }
                if let Some((r_prefix, pat)) = t.split_once(':') {
                    let pat_clean = pat.trim().trim_start_matches("./").to_string();
                    if pat_clean.is_empty() {
                        return None;
                    }
                    Some((Some(canonical_repo_slug(r_prefix)), pat_clean))
                } else {
                    Some((single_repo.clone(), t.trim_start_matches("./").to_string()))
                }
            })
            .collect()
    };

    let topo_by_slug: BTreeMap<&str, &factory_memory::TopologyRepoEntry> = topology
        .map(|t| t.repos.iter().map(|r| (r.slug.as_str(), r)).collect())
        .unwrap_or_default();

    let mut findings = Vec::new();

    for i in 0..n {
        for j in (i + 1)..n {
            if reaches[i][j] || reaches[j][i] {
                continue;
            }
            let a = &plan.changes[i];
            let b = &plan.changes[j];
            let repos_a: BTreeSet<String> = a
                .target_repos
                .iter()
                .map(|r| canonical_repo_slug(r))
                .collect();
            let repos_b: BTreeSet<String> = b
                .target_repos
                .iter()
                .map(|r| canonical_repo_slug(r))
                .collect();
            let touched_a = parse_touched(a);
            let touched_b = parse_touched(b);

            // (1) & (4) Same-repository overlap or missing `touched_paths` advisory
            for shared_repo in repos_a.intersection(&repos_b) {
                let pats_a: Vec<&str> = touched_a
                    .iter()
                    .filter(|(r, _)| r.as_deref().is_none_or(|rs| rs == shared_repo))
                    .map(|(_, p)| p.as_str())
                    .collect();
                let pats_b: Vec<&str> = touched_b
                    .iter()
                    .filter(|(r, _)| r.as_deref().is_none_or(|rs| rs == shared_repo))
                    .map(|(_, p)| p.as_str())
                    .collect();

                if pats_a.is_empty() || pats_b.is_empty() {
                    findings.push(PlanConcurrencyFinding {
                        severity: ConcurrencyFindingSeverity::Advisory,
                        kind: ConcurrencyFindingKind::SameRepoHotspotWithoutPaths,
                        change_ids: vec![a.id.clone(), b.id.clone()],
                        detail: format!(
                            "Changes `{}` and `{}` concurrently target repo `{shared_repo}` without complete `touched_paths` hints",
                            a.id, b.id
                        ),
                        suggested_action: format!(
                            "Declare `touched_paths` on `{}` and `{}` to verify disjointness, or add `depends_on: [{}]`",
                            a.id, b.id, a.id
                        ),
                    });
                } else {
                    let mut overlapping_pairs: Vec<(String, String, bool)> = Vec::new();
                    for pa in &pats_a {
                        for pb in &pats_b {
                            let same_hotspot = hotspot_bucket(pa)
                                .zip(hotspot_bucket(pb))
                                .is_some_and(|(ba, bb)| ba == bb);
                            if same_hotspot || glob_patterns_may_overlap(pa, pb) {
                                let hotspot = same_hotspot
                                    || hotspot_bucket(pa).is_some()
                                    || hotspot_bucket(pb).is_some();
                                overlapping_pairs.push((
                                    (*pa).to_string(),
                                    (*pb).to_string(),
                                    hotspot,
                                ));
                            }
                        }
                    }
                    if !overlapping_pairs.is_empty() {
                        let any_hotspot = overlapping_pairs.iter().any(|(_, _, h)| *h);
                        let sample = overlapping_pairs
                            .iter()
                            .take(3)
                            .map(|(pa, pb, _)| format!("`{pa}` <-> `{pb}`"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        findings.push(PlanConcurrencyFinding {
                            severity: if any_hotspot {
                                ConcurrencyFindingSeverity::Blocker
                            } else {
                                ConcurrencyFindingSeverity::Warning
                            },
                            kind: ConcurrencyFindingKind::SameRepoPathOverlap,
                            change_ids: vec![a.id.clone(), b.id.clone()],
                            detail: format!(
                                "Concurrent Changes `{}` and `{}` overlap in repo `{shared_repo}` ({sample})",
                                a.id, b.id
                            ),
                            suggested_action: format!(
                                "Add `depends_on: [{}]` to `{}` (and consider `delivery_override.branch_strategy: stacked` for review overlap)",
                                a.id, b.id
                            ),
                        });
                    }
                }
            }

            // (2) Shared resource contention
            let res_a: BTreeSet<String> = a
                .shared_resources
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            let res_b: BTreeSet<String> = b
                .shared_resources
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            for shared in res_a.intersection(&res_b) {
                let is_blocker = shared.starts_with("db:")
                    || shared.starts_with("lock:")
                    || shared.starts_with("port:")
                    || shared.starts_with("fixture:");
                findings.push(PlanConcurrencyFinding {
                    severity: if is_blocker {
                        ConcurrencyFindingSeverity::Blocker
                    } else {
                        ConcurrencyFindingSeverity::Warning
                    },
                    kind: ConcurrencyFindingKind::SharedResourceContention,
                    change_ids: vec![a.id.clone(), b.id.clone()],
                    detail: format!(
                        "Concurrent Changes `{}` and `{}` contend on shared resource `{shared}`",
                        a.id, b.id
                    ),
                    suggested_action: format!(
                        "Serialize `{}` after `{}` via `depends_on: [{}]` or isolate resource `{shared}`",
                        b.id, a.id, a.id
                    ),
                });
            }

            // (3) Undeclared cross-repo topology dependency (check both directions A->B and B->A)
            for (upstream, upstream_repos, upstream_touched, downstream, downstream_repos) in [
                (a, &repos_a, &touched_a, b, &repos_b),
                (b, &repos_b, &touched_b, a, &repos_a),
            ] {
                for r2 in downstream_repos {
                    let Some(r2_entry) = topo_by_slug.get(r2.as_str()) else {
                        continue;
                    };
                    for r1 in upstream_repos {
                        if r1 == r2 || !r2_entry.depends_on.iter().any(|d| d == r1) {
                            continue;
                        }
                        let r1_exported = topo_by_slug
                            .get(r1.as_str())
                            .map(|e| e.exported_paths.as_slice())
                            .unwrap_or(&[]);
                        let upstream_pats: Vec<&str> = upstream_touched
                            .iter()
                            .filter(|(r, _)| r.as_deref().is_none_or(|rs| rs == r1))
                            .map(|(_, p)| p.as_str())
                            .collect();
                        let touches_exported = !r1_exported.is_empty()
                            && !upstream_pats.is_empty()
                            && r1_exported.iter().any(|exp| {
                                upstream_pats
                                    .iter()
                                    .any(|up| glob_patterns_may_overlap(exp, up))
                            });
                        let severity = if touches_exported {
                            ConcurrencyFindingSeverity::Warning
                        } else {
                            ConcurrencyFindingSeverity::Advisory
                        };
                        findings.push(PlanConcurrencyFinding {
                            severity,
                            kind: ConcurrencyFindingKind::UndeclaredTopologyDependency,
                            change_ids: vec![upstream.id.clone(), downstream.id.clone()],
                            detail: format!(
                                "Topology declares repo `{r2}` depends on `{r1}`, yet `{}` (`{r2}`) does not depend on `{}` (`{r1}`){}",
                                downstream.id,
                                upstream.id,
                                if touches_exported {
                                    " and upstream touches exported_paths"
                                } else {
                                    ""
                                }
                            ),
                            suggested_action: format!(
                                "Review contract impact between `{r1}` and `{r2}`; if `{}` consumes `{}`'s changes, add `depends_on: [{}]`",
                                downstream.id, upstream.id, upstream.id
                            ),
                        });
                    }
                }
            }
        }
    }

    // P2 #12: Sort findings deterministically with `Blocker` FIRST, then `Warning`, then `Advisory`
    // so Web UI and TUI NEVER bury Blockers behind earlier advisories!
    findings.sort_by(|a, b| {
        let rank = |s: ConcurrencyFindingSeverity| match s {
            ConcurrencyFindingSeverity::Blocker => 0u8,
            ConcurrencyFindingSeverity::Warning => 1u8,
            ConcurrencyFindingSeverity::Advisory => 2u8,
        };
        rank(a.severity)
            .cmp(&rank(b.severity))
            .then_with(|| a.change_ids.cmp(&b.change_ids))
            .then_with(|| a.detail.cmp(&b.detail))
    });

    PlanConcurrencyReport {
        waves,
        theoretical_max_parallelism: theoretical_max,
        effective_max_parallelism: effective_max,
        findings,
    }
}

/// Return `changes` in deterministic dependency-respecting topological order (breaking ties by
/// slice index — matching `select_ready_changes` for `ChangeExecutionMode::Sequential`, Track 2C P1 #4).
pub fn topological_changes_order(changes: &[Change]) -> Vec<&Change> {
    let idx_by_slug: BTreeMap<&str, usize> = changes
        .iter()
        .enumerate()
        .map(|(i, c)| (c.slug.as_str(), i))
        .collect();
    let idx_by_id: BTreeMap<&str, usize> = changes
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), i))
        .collect();
    topological_order_by_index(changes.len(), |i| {
        changes[i]
            .depends_on
            .iter()
            .filter_map(|dep| {
                idx_by_slug
                    .get(dep.as_str())
                    .or_else(|| idx_by_id.get(dep.as_str()))
                    .copied()
            })
            .collect()
    })
    .into_iter()
    .map(|i| &changes[i])
    .collect()
}

/// Deterministic Kahn topological ordering breaking ties by original index `0..n` (P1 #5).
/// When dependencies already go forward in declaration order, this returns `0..n` identically;
/// when an earlier-declared Change depends on a later-declared one (`a depends_on [b]`), this
/// places `b` before `a` so Sequential execution NEVER deadlocks or strands the Plan!
fn topological_order_by_index<F>(n: usize, deps_of: F) -> Vec<usize>
where
    F: Fn(usize) -> Vec<usize>,
{
    let mut indeg = vec![0usize; n];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, deg) in indeg.iter_mut().enumerate().take(n) {
        let mut seen = BTreeSet::new();
        for dep in deps_of(i) {
            if dep < n && dep != i && seen.insert(dep) {
                adj[dep].push(i);
                *deg += 1;
            }
        }
    }
    let mut ready = BTreeSet::new();
    for (i, &d) in indeg.iter().enumerate() {
        if d == 0 {
            ready.insert(i);
        }
    }
    let mut order = Vec::with_capacity(n);
    while let Some(u) = ready.pop_first() {
        order.push(u);
        for &v in &adj[u] {
            indeg[v] = indeg[v].saturating_sub(1);
            if indeg[v] == 0 {
                ready.insert(v);
            }
        }
    }
    // Defensive fallback for any cyclic input: preserve original index order for remaining nodes
    if order.len() < n {
        let placed: BTreeSet<usize> = order.iter().copied().collect();
        for i in 0..n {
            if !placed.contains(&i) {
                order.push(i);
            }
        }
    }
    order
}

fn hotspot_bucket(pattern: &str) -> Option<&'static str> {
    let lower = pattern.trim().to_ascii_lowercase();
    let segs: Vec<&str> = lower
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if segs.contains(&"migrations") {
        Some("migrations")
    } else if segs.last().is_some_and(|&s| {
        matches!(
            s,
            "cargo.lock" | "pnpm-lock.yaml" | "package-lock.json" | "yarn.lock"
        )
    }) {
        Some("lockfile")
    } else if segs.contains(&"generated") {
        Some("generated")
    } else if lower.contains("schema.") || segs.last() == Some(&"schema.sql") {
        Some("schema")
    } else {
        None
    }
}

/// Exact DAG width (maximum antichain size) via Dilworth's theorem (`n - max_matching(transitive_closure)`).
fn compute_dag_width(reaches: &[Vec<bool>]) -> u32 {
    let n = reaches.len();
    let mut match_right: Vec<Option<usize>> = vec![None; n];

    fn dfs(
        u: usize,
        reaches: &[Vec<bool>],
        visited: &mut [bool],
        match_right: &mut [Option<usize>],
    ) -> bool {
        for v in 0..reaches.len() {
            if reaches[u][v] && !visited[v] {
                visited[v] = true;
                if match_right[v].is_none()
                    || dfs(match_right[v].unwrap(), reaches, visited, match_right)
                {
                    match_right[v] = Some(u);
                    return true;
                }
            }
        }
        false
    }

    let mut matched = 0usize;
    for u in 0..n {
        let mut visited = vec![false; n];
        if dfs(u, reaches, &mut visited, &mut match_right) {
            matched += 1;
        }
    }
    (n - matched) as u32
}

/// Conservative glob & directory-prefix intersection detector (P1 #8):
/// - Handles arbitrary multiple `*` wildcards in BOTH patterns symmetrically (`a*.rs` vs `*b.rs`,
///   `*foo*.rs` vs `myfoo.rs`, `schema.*` vs `*.sql`).
/// - Handles recursive `**` wildcards and bare directory prefixes (`src/contracts` vs `src/contracts/api.rs`).
pub fn glob_patterns_may_overlap(a: &str, b: &str) -> bool {
    let trim_a = a.trim();
    let trim_b = b.trim();
    let is_dir_prefix = |raw: &str, segs: &[&str]| -> bool {
        if raw.ends_with('/') {
            return true;
        }
        segs.last()
            .is_some_and(|last| !last.contains('.') && !last.contains('*') && *last != "**")
    };
    let mut segs_a: Vec<&str> = trim_a
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let mut segs_b: Vec<&str> = trim_b
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if segs_a.is_empty() || segs_b.is_empty() {
        return false;
    }

    fn seg_overlap(x: &str, y: &str) -> bool {
        let xb: Vec<char> = x.chars().collect();
        let yb: Vec<char> = y.chars().collect();
        let (lx, ly) = (xb.len(), yb.len());
        let mut dp = vec![vec![false; ly + 1]; lx + 1];
        dp[lx][ly] = true;
        for i in (0..=lx).rev() {
            for j in (0..=ly).rev() {
                if i == lx && j == ly {
                    continue;
                }
                let cx = xb.get(i).copied();
                let cy = yb.get(j).copied();
                let ok = match (cx, cy) {
                    (Some('*'), Some('*')) => dp[i + 1][j] || dp[i][j + 1] || dp[i + 1][j + 1],
                    (Some('*'), Some(_)) => dp[i + 1][j] || dp[i][j + 1],
                    (Some('*'), None) => dp[i + 1][j],
                    (Some(_), Some('*')) => dp[i][j + 1] || dp[i + 1][j],
                    (None, Some('*')) => dp[i][j + 1],
                    (Some(a), Some(b)) => a == b && dp[i + 1][j + 1],
                    _ => false,
                };
                dp[i][j] = ok;
            }
        }
        dp[0][0]
    }

    fn seg_list_overlap(a: &[&str], b: &[&str]) -> bool {
        fn dp(
            a: &[&str],
            b: &[&str],
            i: usize,
            j: usize,
            memo: &mut BTreeMap<(usize, usize), bool>,
        ) -> bool {
            if let Some(&res) = memo.get(&(i, j)) {
                return res;
            }
            let res = match (a.get(i).copied(), b.get(j).copied()) {
                (None, None) => true,
                (Some("**"), None) => dp(a, b, i + 1, j, memo),
                (None, Some("**")) => dp(a, b, i, j + 1, memo),
                (None, Some(_)) | (Some(_), None) => false,
                (Some("**"), Some(_)) => dp(a, b, i + 1, j, memo) || dp(a, b, i, j + 1, memo),
                (Some(_), Some("**")) => dp(a, b, i, j + 1, memo) || dp(a, b, i + 1, j, memo),
                (Some(sa), Some(sb)) => seg_overlap(sa, sb) && dp(a, b, i + 1, j + 1, memo),
            };
            memo.insert((i, j), res);
            res
        }
        let mut memo = BTreeMap::new();
        dp(a, b, 0, 0, &mut memo)
    }

    // P1 (Pass 14 & Pass 15): Recognize literal directory ancestors (including dotted directories
    // like `src/v1.0` and hidden directories like `.github`) even when the descendant pattern
    // contains recursive `**` wildcards (e.g. `src/v1.0` vs `src/**/v1.0/migrations/001.sql`):
    // `anc` is a literal ancestor of `desc` whenever its final segment overlaps a strict non-`**`
    // directory segment `desc[k]` (`k + 1 < desc.len()`) AND `anc[..last]` overlaps `desc[..k]`!
    // Preserves negative non-overlap for files like `src/foo.rs` vs `src/**/*.sql`.
    let is_literal_dir_ancestor = |anc: &[&str], desc: &[&str]| -> bool {
        if anc.is_empty() || desc.len() < 2 || anc.iter().any(|s| s.contains('*')) {
            return false;
        }
        let last_anc = anc[anc.len() - 1];
        let parent_anc = &anc[..anc.len() - 1];
        for k in 0..(desc.len() - 1) {
            if desc[k] != "**"
                && seg_overlap(last_anc, desc[k])
                && seg_list_overlap(parent_anc, &desc[..k])
            {
                return true;
            }
        }
        false
    };
    if is_literal_dir_ancestor(&segs_a, &segs_b) || is_literal_dir_ancestor(&segs_b, &segs_a) {
        return true;
    }

    if is_dir_prefix(trim_a, &segs_a) {
        segs_a.push("**");
    }
    if is_dir_prefix(trim_b, &segs_b) {
        segs_b.push("**");
    }

    seg_list_overlap(&segs_a, &segs_b)
}

/// Apply `plan.yaml#delivery_override` (`branch_strategy`, `execution`, `max_concurrent_changes`)
/// to a workflow's delivery & change-loop config cleanly (RFC-006 §5.1).
pub fn apply_plan_delivery_override(
    base_delivery: &DeliveryConfig,
    base_execution: ChangeExecutionMode,
    workflow_cap: Option<u32>,
    override_spec: Option<&PlanDeliveryOverrideYaml>,
) -> (DeliveryConfig, ChangeExecutionMode, Option<u32>) {
    let mut delivery = base_delivery.clone();
    let mut execution = base_execution;
    let mut plan_cap = None;
    if let Some(ov) = override_spec {
        if let Some(bs) = ov.branch_strategy {
            delivery.branch_strategy = bs;
        }
        if let Some(ex) = ov.execution {
            execution = ex;
        }
        plan_cap = ov.max_concurrent_changes;
    }
    let effective_cap = effective_max_concurrent_changes(workflow_cap, plan_cap);
    (delivery, execution, effective_cap)
}

/// Parse `plan.yaml` from a `Plan` record to extract its `PlanDeliveryOverrideYaml`, preferring
/// `delivery_override_json` when already persisted.
pub fn extract_plan_delivery_override(plan: &Plan) -> Option<PlanDeliveryOverrideYaml> {
    if let Some(ref json) = plan.delivery_override_json
        && let Ok(ov) = serde_json::from_str::<PlanDeliveryOverrideYaml>(json)
    {
        return Some(ov);
    }
    parse_and_validate_plan_yaml(&plan.plan_yaml)
        .ok()
        .and_then(|spec| spec.delivery_override)
}

/// Select `Queued` Changes eligible to start next under `execution_mode` & `delivery` policy (P1 #9):
/// - `Sequential`: enforces strict in-order progression independently of `BranchStrategy`!
///   - Under `RebaseOnMain`: at most ONE non-merged active Change at a time.
///   - Under `Stacked`: at most ONE Change actively implementing/verifying (`Running`/`WaitingForHuman`/
///     `PausedForTakeover`/`NeedsIntervention`) at a time, and an earlier Change MUST have reached
///     `start_next_after` (or `Merged`) before ANY later Change can start!
/// - `DependencyDag`: launches all `Queued` Changes whose `depends_on` predecessors are satisfied.
/// - Multi-parent same-repo guard (RFC-004 §7.1): if a Change has `> 1` predecessors sharing the SAME
///   repository with it, ALL of those same-repository predecessors MUST be `Merged` (no octopus stack!).
pub fn select_ready_changes<'a>(
    changes: &'a [Change],
    repo_prs: &[ChangeRepoPr],
    execution_mode: ChangeExecutionMode,
    delivery: &DeliveryConfig,
) -> Vec<&'a Change> {
    let by_slug: BTreeMap<&str, &Change> = changes.iter().map(|c| (c.slug.as_str(), c)).collect();
    let by_id: BTreeMap<&str, &Change> = changes.iter().map(|c| (c.id.as_str(), c)).collect();

    if execution_mode == ChangeExecutionMode::Sequential {
        // P1 #5: Traverse Changes in deterministic dependency-respecting topological order
        // (tie-broken by Plan declaration index) so a valid `delivery_override: { execution: sequential }`
        // with forward-declared dependencies (`a depends_on [b]`) runs `b` then `a` cleanly instead
        // of permanently stranding the Plan!
        let idx_by_slug: BTreeMap<&str, usize> = changes
            .iter()
            .enumerate()
            .map(|(i, c)| (c.slug.as_str(), i))
            .collect();
        let idx_by_id: BTreeMap<&str, usize> = changes
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id.as_str(), i))
            .collect();
        let topo_indices = topological_order_by_index(changes.len(), |i| {
            changes[i]
                .depends_on
                .iter()
                .filter_map(|dep| {
                    idx_by_slug
                        .get(dep.as_str())
                        .or_else(|| idx_by_id.get(dep.as_str()))
                        .copied()
                })
                .collect()
        });
        for idx in topo_indices {
            let ch = &changes[idx];
            if matches!(
                ch.status,
                ChangeStatus::Superseded | ChangeStatus::Cancelled
            ) {
                continue;
            }
            if ch.status == ChangeStatus::Merged {
                continue;
            }
            if ch.status == ChangeStatus::Queued {
                // Only this FIRST non-merged Queued Change in topological declaration order can start!
                return if dependencies_satisfied(ch, &by_slug, &by_id, repo_prs, delivery) {
                    vec![ch]
                } else {
                    Vec::new()
                };
            }
            // Earlier Change is active (`Running` / `WaitingForHuman` / `WaitingForExternal` / etc.)
            if delivery.branch_strategy == BranchStrategy::RebaseOnMain {
                return Vec::new();
            }
            // Even in Stacked sequential mode, an earlier Change MUST have reached `start_next_after`
            // (and MUST NOT be actively running/paused/needing intervention) before starting the next!
            if matches!(
                ch.status,
                ChangeStatus::Running
                    | ChangeStatus::WaitingForHuman
                    | ChangeStatus::PausedForTakeover
                    | ChangeStatus::NeedsIntervention
            ) || !predecessor_reached_stack_milestone(ch, repo_prs, delivery)
            {
                return Vec::new();
            }
        }
        return Vec::new();
    }

    // DependencyDag mode: check every Queued Change independently
    let mut ready = Vec::new();
    for ch in changes {
        if ch.status != ChangeStatus::Queued {
            continue;
        }
        if dependencies_satisfied(ch, &by_slug, &by_id, repo_prs, delivery) {
            ready.push(ch);
        }
    }
    ready
}

fn dependencies_satisfied(
    ch: &Change,
    by_slug: &BTreeMap<&str, &Change>,
    by_id: &BTreeMap<&str, &Change>,
    repo_prs: &[ChangeRepoPr],
    delivery: &DeliveryConfig,
) -> bool {
    let mut deps: Vec<&Change> = Vec::with_capacity(ch.depends_on.len());
    for dep_ref in &ch.depends_on {
        let Some(&dep) = by_slug
            .get(dep_ref.as_str())
            .or_else(|| by_id.get(dep_ref.as_str()))
        else {
            return false;
        };
        deps.push(dep);
    }

    // RFC-004 §7.1: Check if multiple predecessors share any repository with `ch`!
    let mut same_repo_parent_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for repo_id in &ch.target_repos {
        let count = deps
            .iter()
            .filter(|d| d.target_repos.iter().any(|r| r == repo_id))
            .count();
        same_repo_parent_counts.insert(repo_id.as_str(), count);
    }

    for dep in &deps {
        if dep.status == ChangeStatus::Merged {
            continue;
        }
        // If `ch` is NOT stacked, every predecessor MUST be Merged!
        if ch.branch_strategy != BranchStrategy::Stacked {
            return false;
        }
        // If `dep` shares a repository with `ch` AND `ch` has >1 parents on that repository,
        // wait for ALL of those same-repo parents to merge into `main` (never octopus-stack!).
        let has_multi_same_repo_parents = ch.target_repos.iter().any(|repo_id| {
            dep.target_repos.iter().any(|r| r == repo_id)
                && same_repo_parent_counts
                    .get(repo_id.as_str())
                    .copied()
                    .unwrap_or(0)
                    > 1
        });
        if has_multi_same_repo_parents {
            return false;
        }
        if !predecessor_reached_stack_milestone(dep, repo_prs, delivery) {
            return false;
        }
    }
    true
}

fn predecessor_reached_stack_milestone(
    dep: &Change,
    repo_prs: &[ChangeRepoPr],
    delivery: &DeliveryConfig,
) -> bool {
    if dep.status == ChangeStatus::Merged {
        return true;
    }
    if dep.target_repos.is_empty() {
        return false;
    }
    // P1 #9: Verify COMPLETE PR coverage across ALL `dep.target_repos`!
    let dep_prs: Vec<Option<&ChangeRepoPr>> = dep
        .target_repos
        .iter()
        .map(|rid| {
            repo_prs
                .iter()
                .find(|p| p.change_id == dep.id && p.repo_id == *rid)
        })
        .collect();
    if dep_prs.iter().any(Option::is_none) {
        return false;
    }
    let complete_prs: Vec<&ChangeRepoPr> = dep_prs.into_iter().flatten().collect();

    match delivery.stacked.start_next_after.as_str() {
        "pr_approved" => complete_prs
            .iter()
            .all(|p| matches!(p.state, ChangePrState::Approved | ChangePrState::Merged)),
        "push_pr" => complete_prs.iter().all(|p| {
            p.pr_number.is_some()
                && matches!(
                    p.state,
                    ChangePrState::Open | ChangePrState::Approved | ChangePrState::Merged
                )
        }),
        "test_review" => matches!(
            dep.current_stage.as_deref(),
            Some("pr_signoff" | "push_pr" | "pr_review_wait" | "merge")
        ),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplanOutcome {
    /// Active Human Takeover Lease on a non-merged Change blocked silent teardown (RFC-004 §5.1).
    BlockedByTakeover { paused_change_ids: Vec<String> },
    /// Old Plan superseded atomically in ONE transaction; merged Changes frozen & carried into `Plan v(N+1)`,
    /// and new Changes persisted as `Queued` under `Plan v(N+1)`!
    SupersededToNewPlan {
        old_plan_id: String,
        new_plan: Box<Plan>,
        superseded_change_ids: Vec<String>,
        carried_merged_changes: Vec<Change>,
        new_changes: Vec<Change>,
    },
}

/// Execute `auto_replan_v2` supersession atomically in ONE SQLite transaction (P0 #4 & Acceptance Check #6):
/// 1. Validates `new_plan_yaml` and enforces `max_plan_revisions`.
/// 2. Refuses silent teardown if ANY non-merged Change holds `PausedForTakeover` (escalating Run to `NeedsIntervention`).
/// 3. Builds frozen `Merged` Change copies AND brand-new `Queued` Changes for `Plan v(N+1)`.
/// 4. Commits EVERYTHING (superseding old Plan, non-merged Changes, open PRs, pending waits, pending gates,
///    and inserting `new_plan` + frozen + new Changes) inside `store.supersede_plan_atomic(...)`!
pub fn supersede_active_plan_for_replan(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    new_plan_yaml: &str,
    max_plan_revisions: u32,
    now_ms: i64,
) -> EngineResult<ReplanOutcome> {
    supersede_active_plan_with_optional_draft(
        store,
        run_id,
        new_plan_yaml,
        None,
        BranchStrategy::default(),
        max_plan_revisions,
        now_ms,
    )
}

/// Supersede the active Plan into either a freshly created `Plan v(N+1)` OR an already-persisted
/// Draft Plan (preserving its existing ID & version so `UNIQUE(run_id, version)` never collides — P0 #6),
/// strictly resolving repository references against the Run's Project to canonical `repo.id`s and
/// inheriting `workflow_branch_strategy` when `delivery_override` omits `branch_strategy` (P0 #2).
pub fn supersede_active_plan_with_optional_draft(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    new_plan_yaml: &str,
    existing_draft_id: Option<&str>,
    workflow_branch_strategy: BranchStrategy,
    max_plan_revisions: u32,
    now_ms: i64,
) -> EngineResult<ReplanOutcome> {
    supersede_active_plan_with_optional_draft_and_outputs(
        store,
        run_id,
        new_plan_yaml,
        existing_draft_id,
        workflow_branch_strategy,
        max_plan_revisions,
        None,
        &[],
        &[],
        now_ms,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn supersede_active_plan_with_optional_draft_and_outputs(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    new_plan_yaml: &str,
    existing_draft_id: Option<&str>,
    workflow_branch_strategy: BranchStrategy,
    max_plan_revisions: u32,
    consume_parent_attempt_id: Option<&str>,
    artifacts: &[ArtifactRecord],
    proposals: &[MemoryProposal],
    now_ms: i64,
) -> EngineResult<ReplanOutcome> {
    let parsed = parse_and_validate_plan_yaml(new_plan_yaml)?;
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;

    let active_plan = s
        .get_active_plan(run_id)?
        .ok_or_else(|| EngineError::NotFound {
            entity: "active_plan",
            id: run_id.to_string(),
        })?;
    let run = s
        .list_runs()?
        .into_iter()
        .find(|r| r.id == run_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "run",
            id: run_id.to_string(),
        })?;
    let requirement = s
        .list_requirements()?
        .into_iter()
        .find(|rq| rq.id == run.requirement_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "requirement",
            id: run.requirement_id.clone(),
        })?;
    let existing_changes = s.list_changes(Some(run_id), Some(&active_plan.id))?;

    // Human Agency Always Wins: NEVER tear down a Change under active takeover!
    let paused_ids: Vec<String> = existing_changes
        .iter()
        .filter(|c| c.status == ChangeStatus::PausedForTakeover)
        .map(|c| c.id.clone())
        .collect();
    if !paused_ids.is_empty() {
        s.update_run_status(run_id, RunStatus::NeedsIntervention, None, now_ms)?;
        return Ok(ReplanOutcome::BlockedByTakeover {
            paused_change_ids: paused_ids,
        });
    }

    let all_plans = s.list_plans(Some(run_id))?;
    let reused_draft = existing_draft_id.and_then(|did| {
        all_plans
            .iter()
            .find(|p| p.id == did && p.status == PlanStatus::Draft)
            .cloned()
    });
    let (new_plan_id, next_version) = match reused_draft {
        Some(d) => (d.id, d.version),
        None => {
            let max_v = all_plans
                .iter()
                .map(|p| p.version)
                .max()
                .unwrap_or(active_plan.version);
            (
                format!("plan-{}", Uuid::new_v4().simple()),
                max_v.saturating_add(1),
            )
        }
    };
    let delivery_override_json = parsed
        .delivery_override
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    // P0 #2: Inherit the workflow's configured BranchStrategy when no override is specified!
    let effective_branch_strategy = parsed
        .delivery_override
        .as_ref()
        .and_then(|d| d.branch_strategy)
        .unwrap_or(workflow_branch_strategy);

    let new_plan = Plan {
        id: new_plan_id.clone(),
        run_id: run_id.to_string(),
        version: next_version,
        implicit: false,
        status: PlanStatus::Active,
        summary: parsed.summary,
        plan_yaml: new_plan_yaml.to_string(),
        delivery_override_json,
        created_at_ms: now_ms,
        approved_at_ms: None,
    };

    // Carry already-Merged Changes into the replacement Plan as immutable frozen facts,
    // and build fresh Queued Changes for every unmerged entry in `parsed.changes`!
    let merged_by_slug: BTreeMap<&str, &Change> = existing_changes
        .iter()
        .filter(|c| c.status == ChangeStatus::Merged)
        .map(|c| (c.slug.as_str(), c))
        .collect();
    // P0 #2: Restrict repository resolution strictly to the Run's Project and normalize to canonical IDs!
    let project_repos: Vec<Repository> = s
        .list_repositories()?
        .into_iter()
        .filter(|r| r.project_id == requirement.project_id)
        .collect();

    let mut carried_merged_changes = Vec::new();
    let mut new_changes = Vec::new();
    let mut carried_slugs = BTreeSet::new();

    for (idx, spec_ch) in parsed.changes.iter().enumerate() {
        let ts = now_ms.saturating_add(idx as i64);
        if let Some(&prev_merged) = merged_by_slug.get(spec_ch.id.as_str()) {
            let mut frozen = prev_merged.clone();
            frozen.id = format!("ch-{}", Uuid::new_v4().simple());
            frozen.plan_id = new_plan_id.clone();
            frozen.status = ChangeStatus::Merged;
            frozen.created_at_ms = ts;
            carried_merged_changes.push(frozen);
            carried_slugs.insert(spec_ch.id.clone());
            continue;
        }
        let canonical_repo_ids: Vec<String> = spec_ch
            .target_repos
            .iter()
            .map(|target_ref| {
                project_repos
                    .iter()
                    .find(|r| r.id == *target_ref || r.slug == *target_ref)
                    .map(|r| r.id.clone())
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "repository",
                        id: target_ref.clone(),
                    })
            })
            .collect::<EngineResult<Vec<_>>>()?;

        let change_id = format!("ch-{}", Uuid::new_v4().simple());
        let ws = build_change_workspace(
            &run.workspace,
            &project_repos,
            &spec_ch.id,
            &canonical_repo_ids,
        )?;
        new_changes.push(Change {
            id: change_id,
            run_id: run_id.to_string(),
            plan_id: new_plan_id.clone(),
            slug: spec_ch.id.clone(),
            title: spec_ch.title.clone(),
            target_repos: canonical_repo_ids,
            depends_on: spec_ch.depends_on.clone(),
            acceptance_criteria: spec_ch.acceptance_criteria.clone(),
            workspace: ws,
            branch_strategy: effective_branch_strategy,
            status: ChangeStatus::Queued,
            current_stage: None,
            review_cycle_count: 0,
            created_at_ms: ts,
            updated_at_ms: now_ms,
            merged_at_ms: None,
        });
    }
    // Preserve any merged Change from Plan vN even if omitted from the revised YAML!
    for prev_merged in merged_by_slug.values() {
        if !carried_slugs.contains(&prev_merged.slug) {
            let mut frozen = (*prev_merged).clone();
            frozen.id = format!("ch-{}", Uuid::new_v4().simple());
            frozen.plan_id = new_plan_id.clone();
            frozen.status = ChangeStatus::Merged;
            carried_merged_changes.push(frozen);
        }
    }

    let superseded_change_ids = s.supersede_plan_atomic_with_outputs(
        run_id,
        &active_plan.id,
        &new_plan,
        &carried_merged_changes,
        &new_changes,
        max_plan_revisions,
        consume_parent_attempt_id,
        artifacts,
        proposals,
        now_ms,
    )?;

    Ok(ReplanOutcome::SupersededToNewPlan {
        old_plan_id: active_plan.id,
        new_plan: Box::new(new_plan),
        superseded_change_ids,
        carried_merged_changes,
        new_changes,
    })
}

/// Construct a valid isolated `RequirementWorkspace` for a Change given its `target_repos`
/// (accepting either repository IDs or slugs present in the Run's workspace or Project!).
pub fn build_change_workspace(
    run_ws: &RequirementWorkspace,
    all_repos: &[Repository],
    change_slug: &str,
    target_repos: &[String],
) -> EngineResult<RequirementWorkspace> {
    let ch_root = format!("{}/changes/{change_slug}", run_ws.root);
    let mut worktrees = Vec::with_capacity(target_repos.len());
    for target in target_repos {
        if let Some(existing) = run_ws
            .repos
            .iter()
            .find(|r| r.repo_id == *target || r.slug == *target)
        {
            worktrees.push(RepoWorktree {
                repo_id: existing.repo_id.clone(),
                slug: existing.slug.clone(),
                path: format!("{ch_root}/repos/{}", existing.slug),
                branch: format!("factory/{change_slug}"),
                base_ref: existing.base_ref.clone(),
            });
        } else if let Some(repo) = all_repos
            .iter()
            .find(|r| r.id == *target || r.slug == *target)
        {
            worktrees.push(RepoWorktree {
                repo_id: repo.id.clone(),
                slug: repo.slug.clone(),
                path: format!("{ch_root}/repos/{}", repo.slug),
                branch: format!("factory/{change_slug}"),
                base_ref: repo.default_branch.clone(),
            });
        } else {
            return Err(EngineError::NotFound {
                entity: "repository",
                id: target.clone(),
            });
        }
    }
    Ok(RequirementWorkspace::new(ch_root, worktrees)?)
}
