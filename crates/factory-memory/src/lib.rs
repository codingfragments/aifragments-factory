pub mod awareness;
pub mod error;
pub mod promotion;
pub mod repo;
pub mod slice;
pub mod topology;

pub use awareness::{
    AppliedAwarenessPromotion, PreparedAwarenessPromotion, PreparedAwarenessRevert, RevertOutcome,
    end_marker, enforce_awareness_governance_floor, execute_awareness_write_and_commit,
    execute_or_recover_awareness_revert, find_git_commit_by_exact_trailer,
    prepare_awareness_promotion, prepare_awareness_revert, start_marker,
};
pub use error::{MemoryError, MemoryResult};
pub use promotion::{apply_memory_promotion, delete_memory_doc_direct, write_memory_doc_direct};
pub use repo::{
    MAX_MEMORY_FILE_BYTES, MemoryRepository, RETIRED_MEMORY_SCOPE_MARKER, RepoOwnerHint,
    canonical_memory_doc_id, scan_in_repo_memory_paths,
    scan_in_repo_memory_paths_at_default_branch,
    scan_in_repo_memory_paths_at_default_branch_strict, sha256_hex,
};
pub use slice::{
    CompiledMemorySlice, CompiledMemorySliceV2, DEFAULT_MAX_MEMORY_SKILL_BYTES,
    DEFAULT_MAX_MEMORY_SKILLS, DEFAULT_MEMORY_SLICE_MAX_CHARS, MemorySliceContextV2, ScopeRef,
    SlicedDocProvenance, SlicedTaskProvenance, compile_memory_slice, compile_memory_slice_v2,
    extract_memory_injected_skills, extract_skill_slug_for_project,
    extract_skill_slug_from_rel_path, is_memory_skill_doc, is_memory_skill_doc_for_project,
};
pub use topology::{
    ChangedFileContent, ForbiddenImportRule, TopologyConfig, TopologyRepoEntry,
    evaluate_declared_rules,
};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicU64, Ordering},
    };

    use factory_domain::*;

    use super::*;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_tmp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "factory-memory-{tag}-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn project_templates_are_opt_in_ordered_and_share_project_budget() {
        let root = make_tmp_root("templates");
        let repo = MemoryRepository::open(&root).unwrap();
        for (slug, path) in [
            ("a", "topology.yaml"),
            ("z", "b.md"),
            ("z", "a.md"),
            ("other", "hidden.md"),
            ("a", "skills/check.md"),
            ("z", "skills/check/SKILL.md"),
            ("a", "skills/test.md"),
        ] {
            write_memory_doc_direct(
                &repo,
                MemoryLayer::ProjectTemplate,
                slug,
                slug,
                &format!("templates/projects/{slug}/{path}"),
                slug,
                false,
            )
            .unwrap();
        }
        let packs = repo.scan_all_with_owners(&[]).unwrap();
        assert_eq!(packs.len(), 7);
        assert!(packs.iter().all(|d| d.layer == MemoryLayer::ProjectTemplate
            && d.scope_id == d.rel_path.split('/').nth(2).unwrap()));
        for (layer, slug, path) in [
            (MemoryLayer::Project, "app", "projects/app/adrs/local.md"),
            (MemoryLayer::Project, "app", "projects/app/skills/test.md"),
            (MemoryLayer::Global, "global", "global/skills/check.md"),
        ] {
            write_memory_doc_direct(&repo, layer, slug, slug, path, slug, false).unwrap();
        }
        let docs = repo.scan_all().unwrap();
        let ctx = MemorySliceContextV2 {
            project: ScopeRef::from_slug("app").with_memory_templates(&["z".into(), "a".into()]),
            run_id: "run".into(),
            change_id: None,
            repos: vec![],
            workflow_family: String::new(),
            persona_id: None,
        };
        let rules = [StageMemoryReadRule {
            scope: MemoryLayer::Project,
            keys: vec![],
            max_bytes: None,
        }];
        let notes: Vec<_> = docs
            .iter()
            .filter(|d| !is_memory_skill_doc(d))
            .cloned()
            .collect();
        let slice = compile_memory_slice_v2(&notes, &[], &ctx, &rules, 4096);
        assert_eq!(
            slice
                .docs
                .iter()
                .map(|d| d.rel_path.as_str())
                .collect::<Vec<_>>(),
            [
                "projects/app/adrs/local.md",
                "templates/projects/z/a.md",
                "templates/projects/z/b.md",
                "templates/projects/a/topology.yaml"
            ]
        );
        let legacy = compile_memory_slice(&notes, &ctx.project, &[], &packs, 4096);
        assert_eq!(
            legacy.included_doc_ids,
            slice
                .docs
                .iter()
                .map(|d| d.doc_id.clone())
                .collect::<Vec<_>>()
        );
        let small = compile_memory_slice_v2(&notes, &[], &ctx, &rules, 90);
        assert_eq!(small.docs.len(), 1);
        assert_eq!(small.docs[0].layer, MemoryLayer::Project);
        let skills = extract_memory_injected_skills(&docs, &ctx, None, 8, 1024);
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].layer, MemoryLayer::Project);
        assert_eq!(skills[1].layer, MemoryLayer::ProjectTemplate);
        assert_eq!(skills[1].content, "z");
        assert_eq!(
            skills,
            extract_memory_injected_skills(&docs, &ctx, Some(&[MemoryLayer::Project]), 8, 1024)
        );
        let template_rules = [StageMemoryReadRule {
            scope: MemoryLayer::ProjectTemplate,
            ..rules[0].clone()
        }];
        let templates = compile_memory_slice_v2(&docs, &[], &ctx, &template_rules, 4096);
        assert_eq!(
            templates.docs.iter().map(|d| &d.doc_id).collect::<Vec<_>>(),
            slice.docs[1..]
                .iter()
                .map(|d| &d.doc_id)
                .collect::<Vec<_>>()
        );
        let template_skills = extract_memory_injected_skills(
            &docs,
            &ctx,
            Some(&[MemoryLayer::ProjectTemplate]),
            8,
            1024,
        );
        assert_eq!(template_skills.len(), 2);
        assert!(
            template_skills
                .iter()
                .all(|s| s.layer == MemoryLayer::ProjectTemplate)
        );
        assert!(template_skills.contains(&skills[1]));
        let unlinked = MemorySliceContextV2 {
            project: ScopeRef::from_slug("app"),
            ..ctx
        };
        assert!(extract_memory_injected_skills(&packs, &unlinked, None, 8, 1024).is_empty());
        assert!(
            compile_memory_slice_v2(&packs, &[], &unlinked, &rules, 4096)
                .docs
                .is_empty()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn project_template_mutations_require_canonical_safe_paths() {
        let root = make_tmp_root("template-safe");
        let repo = MemoryRepository::open(&root).unwrap();
        let layer = MemoryLayer::ProjectTemplate;
        let write = |path: &str, body: &str| {
            write_memory_doc_direct(&repo, layer, "ui", "ui", path, body, false)
        };
        let delete = |path: &str| delete_memory_doc_direct(&repo, layer, "ui", path);
        for path in [
            "templates/projects/ui/../bad.md",
            "projects/ui/bad.md",
            "templates/projects/other/bad.md",
        ] {
            assert!(write(path, "bad").is_err());
            assert!(delete(path).is_err());
        }
        let path = "templates/projects/ui/note.md";
        assert!(write(path, &"x".repeat(256 * 1024 + 1)).is_err());
        write(path, "note").unwrap();
        assert!(write(path, "conflict").is_err());
        assert!(delete(path).unwrap());
        assert!(!delete(path).unwrap());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, root.join("templates/projects/ui/escape")).unwrap();
            let escape = "templates/projects/ui/escape/note.md";
            assert!(write(escape, "bad").is_err());
            assert!(delete(escape).is_err());
            assert!(repo.scan_all().is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scans_three_git_layers_handles_distinct_ids_vs_slugs_and_fts_ordering() {
        let root = make_tmp_root("scan");
        fs::create_dir_all(root.join("global")).unwrap();
        fs::create_dir_all(root.join("projects/atlas-commerce/adrs")).unwrap();
        fs::create_dir_all(root.join("repos/api")).unwrap();

        fs::write(
            root.join("global/standards.md"),
            "# Global Standards\n\nAlways enforce zero-inbound SSH.\n",
        )
        .unwrap();
        fs::write(
            root.join("projects/atlas-commerce/topology.yaml"),
            "project: atlas-commerce\nrepos:\n  - slug: api\n    role: backend\n",
        )
        .unwrap();
        fs::write(
            root.join("projects/atlas-commerce/contracts.md"),
            "# Shared Contracts\n\nAll POST calls use Idempotency-Key.\n",
        )
        .unwrap();
        fs::write(
            root.join("projects/atlas-commerce/adrs/ADR-0001.md"),
            "# ADR 0001: Advisory Locks\n\nUse Postgres advisory locks.\n",
        )
        .unwrap();
        fs::write(
            root.join("repos/api/conventions.md"),
            "# API Conventions\n\nRun cargo test before every PR.\n",
        )
        .unwrap();
        fs::write(root.join("global/notes.bin"), [0u8, 1, 2, 3]).unwrap();

        let repo = MemoryRepository::open(&root).unwrap();
        let docs = repo.scan_all().unwrap();
        assert_eq!(docs.len(), 5);
        for d in &docs {
            assert_eq!(d.content_sha256.len(), 64);
            assert!(d.content_sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        }

        // Extra FTS5 hit (e.g. from another repo) plus a duplicate of an already-included doc
        let fts_extra = MemoryDoc {
            id: "mem-fts-extra".into(),
            layer: MemoryLayer::Repository,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: "sdk".into(),
            rel_path: "repos/sdk/retries.md".into(),
            title: "SDK Retries".into(),
            body: "Exponential backoff with jitter.".into(),
            content_sha256: "a".repeat(64),
            updated_at_ms: 1,
        };

        // P1: Unrelated scanned doc under `projects/proj-atlas/` MUST NOT match `ScopeRef::new("proj-atlas", "atlas-commerce")`!
        let unrelated_proj_doc = MemoryDoc {
            id: "mem-unrelated-proj".into(),
            layer: MemoryLayer::Project,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: "proj-atlas".into(),
            rel_path: "projects/proj-atlas/other.md".into(),
            title: "Unrelated Project".into(),
            body: "Should not bleed into atlas-commerce slice.".into(),
            content_sha256: "b".repeat(64),
            updated_at_ms: 1,
        };
        let mut docs_with_collision = docs.clone();
        docs_with_collision.push(unrelated_proj_doc);

        // P1: Distinct DB entity IDs (`proj-atlas`, `repo-atlas-api`) vs directory slugs (`atlas-commerce`, `api`)
        let project_scope = ScopeRef::new("proj-atlas", "atlas-commerce");
        let repo_scopes = vec![ScopeRef::new("repo-atlas-api", "api")];
        let full = compile_memory_slice(
            &docs_with_collision,
            &project_scope,
            &repo_scopes,
            &[docs[0].clone(), fts_extra.clone()],
            10_000,
        );
        assert!(!full.markdown.contains("Unrelated Project"));
        // 5 scanned docs + 1 extra FTS hit (duplicate docs[0] deduplicated!)
        assert_eq!(full.included_doc_ids.len(), 6);
        assert!(full.truncated_doc_ids.is_empty());
        let pos_global = full.markdown.find("Global Standards").unwrap();
        let pos_topo = full.markdown.find("topology.yaml").unwrap();
        let pos_contracts = full.markdown.find("Shared Contracts").unwrap();
        let pos_adr = full.markdown.find("ADR 0001").unwrap();
        let pos_repo = full.markdown.find("API Conventions").unwrap();
        let pos_fts = full.markdown.find("SDK Retries").unwrap();
        assert!(pos_global < pos_topo);
        assert!(pos_topo < pos_contracts);
        assert!(pos_contracts < pos_adr);
        assert!(pos_adr < pos_repo);
        assert!(pos_repo < pos_fts);

        // Multi-byte UTF-8 truncation never panics or exceeds max_chars
        let mut utf8_docs = docs.clone();
        utf8_docs[0].body = "🚀🔥✅ ".repeat(80);
        let tiny = compile_memory_slice(&utf8_docs, &project_scope, &repo_scopes, &[], 120);
        assert!(tiny.total_chars <= 120);
        assert_eq!(tiny.truncated_doc_ids.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn topology_resolves_depends_on_ordering_detects_cycles_and_enforces_scan_parity() {
        // Dependency-only ordering with NO numeric merge_order AND conflicting numeric order
        let dep_only_yaml = r#"
project: atlas
repos:
  - slug: web
    merge_order: 1
    depends_on: [sdk]
  - slug: sdk
    depends_on: [api]
  - slug: api
    merge_order: 99
forbidden_imports:
  - id: vendor-neutral-core
    rule_ref: "ADR-0001 / topology.yaml#vendor-neutral-core"
    description: "Core crates must stay 100% vendor-neutral"
    path_prefix: "crates/factory-"
    forbidden_patterns: ["vendor_internal"]
    suggested_fix: "Move behind factory-plugins JSON-RPC boundary."
"#;
        let topo = TopologyConfig::parse_yaml(dep_only_yaml, "topology.yaml").unwrap();
        // `depends_on` MUST take precedence over conflicting numeric `merge_order`!
        assert!(topo.merge_order_for("api") < topo.merge_order_for("sdk"));
        assert!(topo.merge_order_for("sdk") < topo.merge_order_for("web"));
        assert_eq!(topo.merge_order_for("unlisted"), u32::MAX);

        // Cycle rejected
        let cyclic_yaml = r#"
project: cycle
repos:
  - slug: a
    depends_on: [b]
  - slug: b
    depends_on: [a]
"#;
        assert!(matches!(
            TopologyConfig::parse_yaml(cyclic_yaml, "topology.yaml"),
            Err(MemoryError::InvalidTopology { .. })
        ));

        // Unknown dependency rejected
        let unknown_dep = r#"
project: bad
repos:
  - slug: a
    depends_on: [missing]
"#;
        assert!(matches!(
            TopologyConfig::parse_yaml(unknown_dep, "topology.yaml"),
            Err(MemoryError::InvalidTopology { .. })
        ));

        // Deterministic DeclaredRule + HardBlocker evaluation
        let report = evaluate_declared_rules(
            &topo,
            &[
                ChangedFileContent {
                    repo_slug: "core".into(),
                    rel_path: "crates/factory-engine/src/lib.rs".into(),
                    content: "use vendor_internal::client;".into(),
                },
                ChangedFileContent {
                    repo_slug: "core".into(),
                    rel_path: "plugins/ext/src/lib.rs".into(),
                    content: "use vendor_internal::client;".into(),
                },
            ],
        );
        assert_eq!(report.verdict, ArchCheckVerdict::Fail);
        assert_eq!(report.violations.len(), 1);
        assert_eq!(
            report.violations[0].severity,
            ArchViolationSeverity::HardBlocker
        );
        assert_eq!(
            report.violations[0].origin,
            ArchViolationOrigin::DeclaredRule
        );
        assert!(report.should_auto_backtrack(false));

        // P1: Parity check — oversized topology.yaml rejected by BOTH scan_all and load_from_repo!
        let root = make_tmp_root("topo-parity");
        fs::create_dir_all(root.join("projects/big")).unwrap();
        let huge = format!(
            "project: big\n# {}\n",
            "x".repeat(MAX_MEMORY_FILE_BYTES as usize + 100)
        );
        fs::write(root.join("projects/big/topology.yaml"), huge).unwrap();
        let repo = MemoryRepository::open(&root).unwrap();
        assert!(matches!(
            repo.scan_all(),
            Err(MemoryError::FileTooLarge { .. })
        ));
        assert!(matches!(
            TopologyConfig::load_from_repo(&repo, "big"),
            Err(MemoryError::FileTooLarge { .. })
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn promotion_requires_accepted_handles_diffs_size_caps_block_dedup_and_concurrency() {
        let root = make_tmp_root("promo");
        let outside = make_tmp_root("outside");
        let repo = MemoryRepository::open(&root).unwrap();

        // Real demo pattern: DB scope_id = "proj-atlas", filesystem slug = "atlas-commerce"
        let base_proposal = MemoryProposal {
            id: "mp-1".into(),
            run_id: "run-1".into(),
            target_layer: MemoryLayer::Project,
            scope_id: "proj-atlas".into(),
            target_path: "projects/atlas-commerce/contracts.md".into(),
            rationale: "Record idempotency header".into(),
            diff_markdown: "+ ## Idempotency\n+ Send UUIDv7 Idempotency-Key.".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 1,
        };

        // P0: Pending proposal MUST be rejected without creating target file!
        assert!(matches!(
            apply_memory_promotion(&repo, &base_proposal, "atlas-commerce"),
            Err(MemoryError::InvalidPromotion { .. })
        ));
        assert!(!root.join("projects/atlas-commerce/contracts.md").exists());

        // Accepted proposal succeeds
        let mut accepted = base_proposal.clone();
        accepted.status = MemoryProposalStatus::Accepted;
        let doc1 = apply_memory_promotion(&repo, &accepted, "atlas-commerce").unwrap();
        assert_eq!(doc1.rel_path, "projects/atlas-commerce/contracts.md");
        assert!(doc1.body.contains("UUIDv7 Idempotency-Key"));

        // Exact re-application is idempotent
        let doc2 = apply_memory_promotion(&repo, &accepted, "atlas-commerce").unwrap();
        assert_eq!(doc1.body, doc2.body);

        // P2: Proper substring of existing text MUST NOT be falsely suppressed as a duplicate!
        let mut sub_prop = accepted.clone();
        sub_prop.id = "mp-sub".into();
        sub_prop.diff_markdown = "Idempotency-Key".into();
        let doc_sub = apply_memory_promotion(&repo, &sub_prop, "atlas-commerce").unwrap();
        assert!(doc_sub.body.ends_with("\n\nIdempotency-Key\n"));

        // P1: Standard unified diff preserves first-line indentation AND hunk lines starting with `++`!
        let mut unified = accepted.clone();
        unified.id = "mp-unified".into();
        unified.target_path = "projects/atlas-commerce/unified.md".into();
        unified.diff_markdown =
            "--- a/unified.md\n+++ b/unified.md\n@@ -0,0 +1,3 @@\n+    indented_first_line();\n++++plus_literal\n-removed line\n"
                .into();
        let udoc = apply_memory_promotion(&repo, &unified, "atlas-commerce").unwrap();
        assert_eq!(udoc.body, "    indented_first_line();\n+++plus_literal\n");

        // P1: Raw Markdown containing a `+ bullet` list preserves surrounding non-prefixed lines!
        let mut raw_md = accepted.clone();
        raw_md.id = "mp-raw-list".into();
        raw_md.target_path = "projects/atlas-commerce/raw.md".into();
        raw_md.diff_markdown = "# Checklist\n\n+ First item\n+ Second item\n".into();
        let rdoc = apply_memory_promotion(&repo, &raw_md, "atlas-commerce").unwrap();
        assert!(rdoc.body.contains("# Checklist"));
        assert!(rdoc.body.contains("+ First item"));

        // P1: Deletion-only diff rejected cleanly
        let mut del_only = accepted.clone();
        del_only.id = "mp-del".into();
        del_only.diff_markdown = "--- a/x.md\n+++ b/x.md\n@@ -1 +0,0 @@\n-old line\n".into();
        assert!(matches!(
            apply_memory_promotion(&repo, &del_only, "atlas-commerce"),
            Err(MemoryError::InvalidPromotion { .. })
        ));

        // P1: Global layer requires canonical scope_id="global" & target_slug="global"
        let mut bad_global = accepted.clone();
        bad_global.target_layer = MemoryLayer::Global;
        bad_global.scope_id = "custom".into();
        bad_global.target_path = "global/standards.md".into();
        assert!(matches!(
            apply_memory_promotion(&repo, &bad_global, "global"),
            Err(MemoryError::InvalidPromotion { .. })
        ));

        // P1: Size limit enforced BEFORE replacement (original file stays intact on overflow!)
        let mut oversized = accepted.clone();
        oversized.id = "mp-huge".into();
        oversized.diff_markdown = "z".repeat(MAX_MEMORY_FILE_BYTES as usize + 10);
        let before_body =
            fs::read_to_string(root.join("projects/atlas-commerce/contracts.md")).unwrap();
        assert!(matches!(
            apply_memory_promotion(&repo, &oversized, "atlas-commerce"),
            Err(MemoryError::FileTooLarge { .. })
        ));
        assert_eq!(
            fs::read_to_string(root.join("projects/atlas-commerce/contracts.md")).unwrap(),
            before_body
        );

        // P1: Concurrent promotions to the SAME target file preserve BOTH additions (zero lost updates!)
        let barrier = Arc::new(Barrier::new(2));
        let repo_arc = Arc::new(repo.clone());
        let mut threads = Vec::new();
        for idx in 1..=2 {
            let b = barrier.clone();
            let r = repo_arc.clone();
            let mut p = accepted.clone();
            p.id = format!("mp-conc-{idx}");
            p.target_path = "projects/atlas-commerce/concurrent.md".into();
            p.diff_markdown = format!("## Concurrent Section {idx}\nBody from writer {idx}.");
            threads.push(std::thread::spawn(move || {
                b.wait();
                apply_memory_promotion(&r, &p, "atlas-commerce").unwrap()
            }));
        }
        for h in threads {
            h.join().unwrap();
        }
        let conc_body =
            fs::read_to_string(root.join("projects/atlas-commerce/concurrent.md")).unwrap();
        assert!(conc_body.contains("Concurrent Section 1"));
        assert!(conc_body.contains("Concurrent Section 2"));

        // Symlinked parent directory AND symlinked `.lock` file inside memory root refused!
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("projects/atlas-commerce/escape-dir"))
                .unwrap();
            let mut sym = accepted.clone();
            sym.target_path = "projects/atlas-commerce/escape-dir/pwn.md".into();
            assert!(matches!(
                apply_memory_promotion(&repo, &sym, "atlas-commerce"),
                Err(MemoryError::SymlinkNotAllowed(_))
            ));
            assert!(!outside.join("pwn.md").exists());

            // Symlinked lock file refused by BOTH promotion AND scan_all!
            let _ = fs::remove_file(root.join("projects/atlas-commerce/escape-dir"));
            let outside_lock_target = outside.join("not-a-lock");
            fs::write(&outside_lock_target, "keep").unwrap();
            std::os::unix::fs::symlink(
                &outside_lock_target,
                root.join("projects/atlas-commerce/.locked.md.lock"),
            )
            .unwrap();
            let mut sym_lock = accepted.clone();
            sym_lock.target_path = "projects/atlas-commerce/locked.md".into();
            assert!(matches!(
                apply_memory_promotion(&repo, &sym_lock, "atlas-commerce"),
                Err(MemoryError::SymlinkNotAllowed(_))
            ));
            assert!(matches!(
                repo.scan_all(),
                Err(MemoryError::SymlinkNotAllowed(_))
            ));
        }

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    fn init_git_memory_repo(dir: &std::path::Path) {
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.email", "factory@local"]);
        run(&["config", "user.name", "Factory Memory"]);
    }

    #[test]
    fn rfc004_orthogonal_six_dimensions_in_repo_identity_and_ambiguous_legacy_rejection() {
        let root = make_tmp_root("ortho6");
        fs::create_dir_all(root.join("global")).unwrap();
        fs::create_dir_all(root.join("projects/alpha")).unwrap();
        fs::create_dir_all(root.join("repos/alpha/api")).unwrap();
        fs::create_dir_all(root.join("repos/beta/api")).unwrap();
        fs::create_dir_all(root.join("workflows/feature-sdlc")).unwrap();
        fs::create_dir_all(root.join("personas/merge-verifier")).unwrap();

        fs::write(root.join("global/sec.md"), "# Security\nZero inbound.\n").unwrap();
        fs::write(root.join("projects/alpha/adr.md"), "# ADR\nUse UUIDv7.\n").unwrap();
        fs::write(
            root.join("repos/alpha/api/quirks.md"),
            "# Alpha API\nPort 8081.\n",
        )
        .unwrap();
        fs::write(
            root.join("repos/beta/api/quirks.md"),
            "# Beta API\nPort 9091.\n",
        )
        .unwrap();
        fs::write(
            root.join("workflows/feature-sdlc/playbook.md"),
            "# Playbook\nWrite plan.yaml.\n",
        )
        .unwrap();
        fs::write(
            root.join("personas/merge-verifier/traps.md"),
            "# Merge Traps\nCheck imports after rebase.\n",
        )
        .unwrap();

        let owners = vec![
            RepoOwnerHint {
                project_id: "proj-alpha".into(),
                project_slug: "alpha".into(),
                repo_id: "repo-alpha-api".into(),
                repo_slug: "api".into(),
            },
            RepoOwnerHint {
                project_id: "proj-beta".into(),
                project_slug: "beta".into(),
                repo_id: "repo-beta-api".into(),
                repo_slug: "api".into(),
            },
        ];

        let mem_repo = MemoryRepository::open(&root).unwrap();
        let docs = mem_repo.scan_all_with_owners(&owners).unwrap();
        assert_eq!(docs.len(), 6);
        // Project-qualified `repos/alpha/api` and `repos/beta/api` have DISTINCT canonical IDs!
        let repo_docs: Vec<_> = docs
            .iter()
            .filter(|d| d.layer == MemoryLayer::Repository)
            .collect();
        assert_eq!(repo_docs.len(), 2);
        assert_ne!(repo_docs[0].id, repo_docs[1].id);
        assert!(docs.iter().any(|d| d.layer == MemoryLayer::WorkflowType));
        assert!(docs.iter().any(|d| d.layer == MemoryLayer::Persona));

        // Two target repos BOTH having `AGENTS.md` produce DISTINCT collision-free `InRepo` IDs!
        let r1 = make_tmp_root("inrepo-1");
        let r2 = make_tmp_root("inrepo-2");
        fs::write(r1.join("AGENTS.md"), "# Repo 1 Agents\nRule A.\n").unwrap();
        fs::write(r2.join("AGENTS.md"), "# Repo 2 Agents\nRule B.\n").unwrap();
        let in1 = scan_in_repo_memory_paths(&r1, "repo-alpha-api", &["AGENTS.md".into()]).unwrap();
        let in2 = scan_in_repo_memory_paths(&r2, "repo-beta-api", &["AGENTS.md".into()]).unwrap();
        assert_eq!(in1.len(), 1);
        assert_eq!(in2.len(), 1);
        assert_eq!(in1[0].source_kind, MemorySourceKind::InRepo);
        assert_ne!(in1[0].id, in2[0].id);

        // Compile v2 orthogonal slice combining FactoryRepo + InRepo + WorkflowType + Persona + Task!
        let mut combined = docs;
        combined.extend(in1);
        let root_distinct = make_tmp_root("ortho6-distinct");
        fs::create_dir_all(root_distinct.join("repos/api/adr")).unwrap();
        fs::write(
            root_distinct.join("repos/api/adr/decision.md"),
            "# Separate Root API\nSeparateRootSecret999\n…[truncated]",
        )
        .unwrap();
        let distinct_owner = vec![RepoOwnerHint {
            project_id: "proj-gamma".into(),
            project_slug: "gamma".into(),
            repo_id: "repo-gamma-api".into(),
            repo_slug: "api".into(),
        }];
        let gamma_docs = MemoryRepository::open(&root_distinct)
            .unwrap()
            .scan_all_with_owners(&distinct_owner)
            .unwrap();
        assert_eq!(gamma_docs.len(), 1);
        assert_eq!(gamma_docs[0].scope_id, "repo-gamma-api");
        combined.extend(gamma_docs.clone());

        let task_entries = vec![
            TaskMemoryEntry {
                id: "tm-1".into(),
                run_id: "run-1".into(),
                change_id: None,
                scope_kind: TaskMemoryScopeKind::Initiative,
                mem_key: "plan_spec".into(),
                revision: 2,
                content: "changes: [ch-01, ch-02]".into(),
                content_sha256: sha256_hex(b"changes: [ch-01, ch-02]"),
                updated_at_ms: 1,
            },
            TaskMemoryEntry {
                id: "tm-c1".into(),
                run_id: "run-1".into(),
                change_id: Some("ch-01".into()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: "impl_notes".into(),
                revision: 1,
                content: "CHANGE_ONE_ONLY_SECRET".into(),
                content_sha256: sha256_hex(b"CHANGE_ONE_ONLY_SECRET"),
                updated_at_ms: 2,
            },
            TaskMemoryEntry {
                id: "tm-c2".into(),
                run_id: "run-1".into(),
                change_id: Some("ch-02".into()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: "impl_notes".into(),
                revision: 1,
                content: "CHANGE_TWO_ONLY_SECRET".into(),
                content_sha256: sha256_hex(b"CHANGE_TWO_ONLY_SECRET"),
                updated_at_ms: 3,
            },
        ];
        let ctx = MemorySliceContextV2 {
            run_id: "run-1".into(),
            change_id: Some("ch-02".into()),
            project: ScopeRef::new("proj-alpha", "alpha"),
            repos: vec![ScopeRef::new("repo-alpha-api", "api")],
            workflow_family: "feature-sdlc".into(),
            persona_id: Some("merge-verifier".into()),
        };
        let rules = vec![
            StageMemoryReadRule {
                scope: MemoryLayer::Global,
                keys: vec![],
                max_bytes: Some(2048),
            },
            StageMemoryReadRule {
                scope: MemoryLayer::Repository,
                keys: vec![],
                max_bytes: Some(2048),
            },
            StageMemoryReadRule {
                scope: MemoryLayer::WorkflowType,
                keys: vec![],
                max_bytes: Some(2048),
            },
            StageMemoryReadRule {
                scope: MemoryLayer::Persona,
                keys: vec![],
                max_bytes: Some(2048),
            },
            StageMemoryReadRule {
                scope: MemoryLayer::Task,
                keys: vec!["initiative.plan_spec".into(), "change.impl_notes".into()],
                max_bytes: Some(2048),
            },
        ];
        let sliced = compile_memory_slice_v2(&combined, &task_entries, &ctx, &rules, 8192);
        assert!(sliced.markdown.contains("Zero inbound"));
        assert!(sliced.markdown.contains("Port 8081"));
        assert!(!sliced.markdown.contains("Port 9091"));
        assert!(!sliced.markdown.contains("SeparateRootSecret999"));
        assert!(sliced.markdown.contains("Rule A"));
        assert!(sliced.markdown.contains("Write plan.yaml"));
        assert!(sliced.markdown.contains("Check imports after rebase"));
        assert!(sliced.markdown.contains("rev:2"));
        assert!(sliced.markdown.contains("CHANGE_TWO_ONLY_SECRET"));
        assert!(!sliced.markdown.contains("CHANGE_ONE_ONLY_SECRET"));

        let outer_ctx = MemorySliceContextV2 {
            change_id: None,
            ..ctx.clone()
        };
        let outer_sliced =
            compile_memory_slice_v2(&combined, &task_entries, &outer_ctx, &rules, 8192);
        assert!(!outer_sliced.markdown.contains("CHANGE_ONE_ONLY_SECRET"));
        assert!(!outer_sliced.markdown.contains("CHANGE_TWO_ONLY_SECRET"));

        let gamma_ctx = MemorySliceContextV2 {
            run_id: "run-g".into(),
            change_id: None,
            project: ScopeRef::new("proj-gamma", "gamma"),
            repos: vec![ScopeRef::new("repo-gamma-api", "api")],
            workflow_family: "feature-sdlc".into(),
            persona_id: None,
        };
        let gamma_sliced = compile_memory_slice_v2(
            &combined,
            &[],
            &gamma_ctx,
            &[StageMemoryReadRule {
                scope: MemoryLayer::Repository,
                keys: vec![],
                max_bytes: Some(4096),
            }],
            8192,
        );
        assert_eq!(gamma_sliced.docs.len(), 1);
        assert!(!gamma_sliced.docs[0].truncated);
        assert!(gamma_sliced.markdown.contains("SeparateRootSecret999"));

        // P1 #12: Default-branch Git indexing ignores feature-branch-only AGENTS.md edits!
        let git_r = make_tmp_root("inrepo-git-branch");
        init_git_memory_repo(&git_r);
        fs::write(git_r.join("AGENTS.md"), "# Main Agents\nMAIN_BRANCH_RULE\n").unwrap();
        let run_g = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&git_r)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {:?} failed", args);
        };
        run_g(&["add", "AGENTS.md"]);
        run_g(&["commit", "-m", "main agents"]);
        run_g(&["checkout", "-b", "feat/unmerged-work"]);
        fs::write(
            git_r.join("AGENTS.md"),
            "# Feature Agents\nUNMERGED_FEATURE_SECRET\n",
        )
        .unwrap();
        let main_only = scan_in_repo_memory_paths_at_default_branch(
            &git_r,
            "repo-alpha-api",
            "main",
            &["AGENTS.md".into()],
        )
        .unwrap();
        assert_eq!(main_only.len(), 1);
        assert!(main_only[0].body.contains("MAIN_BRANCH_RULE"));
        assert!(!main_only[0].body.contains("UNMERGED_FEATURE_SECRET"));

        // Unowned legacy `repos/ghost/` MUST return UnownedLegacyRepoScope!
        fs::create_dir_all(root.join("repos/ghost")).unwrap();
        fs::write(root.join("repos/ghost/notes.md"), "# Ghost\n").unwrap();
        assert!(matches!(
            mem_repo.scan_all_with_owners(&owners),
            Err(MemoryError::UnownedLegacyRepoScope { slug }) if slug == "ghost"
        ));
        let _ = fs::remove_dir_all(root.join("repos/ghost"));

        // Ambiguous legacy `repos/api/` shared by two projects MUST return AmbiguousLegacyRepoScope!
        fs::create_dir_all(root.join("repos/api")).unwrap();
        fs::write(root.join("repos/api/legacy.md"), "# Ambiguous\n").unwrap();
        assert!(matches!(
            mem_repo.scan_all_with_owners(&owners),
            Err(MemoryError::AmbiguousLegacyRepoScope { slug, .. }) if slug == "api"
        ));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&root_distinct);
        let _ = fs::remove_dir_all(&git_r);
        let _ = fs::remove_dir_all(&r1);
        let _ = fs::remove_dir_all(&r2);
    }

    #[test]
    fn rfc004_acceptance_check_7_crash_safe_awareness_journal_and_conflict_safe_revert() {
        let root = make_tmp_root("awareness");
        init_git_memory_repo(&root);
        fs::create_dir_all(root.join("personas/merge-verifier")).unwrap();
        let target = root.join("personas/merge-verifier/heuristics.md");
        fs::write(&target, "# Heuristics\n\nExisting human line.\n").unwrap();
        // Initial git commit
        let out = std::process::Command::new("git")
            .args(["add", "."])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success());
        let out = std::process::Command::new("git")
            .args(["commit", "-m", "seed"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success());

        let mem_repo = MemoryRepository::open(&root).unwrap();
        let prop = MemoryProposal {
            id: "mp-mv-1".into(),
            run_id: "run-1".into(),
            target_layer: MemoryLayer::Persona,
            scope_id: "merge-verifier".into(),
            target_path: "personas/merge-verifier/heuristics.md".into(),
            rationale: "Check cargo lock after rebase".into(),
            diff_markdown: "+Always verify Cargo.lock conflicts carefully.".into(),
            status: MemoryProposalStatus::Accepted,
            created_at_ms: 100,
        };

        // P1 #8: Governance safety floor MUST reject Global, topology.yaml, and non-AutoWithAwareness!
        let template = MemoryProposal {
            target_layer: MemoryLayer::ProjectTemplate,
            scope_id: "ui".into(),
            target_path: "templates/projects/ui/note.md".into(),
            ..prop.clone()
        };
        assert!(
            enforce_awareness_governance_floor(
                &template,
                MemoryGovernancePolicy::AutoWithAwareness
            )
            .is_err()
        );
        let global_prop = MemoryProposal {
            id: "mp-global".into(),
            target_layer: MemoryLayer::Global,
            scope_id: "global".into(),
            target_path: "global/sec.md".into(),
            ..prop.clone()
        };
        assert!(
            prepare_awareness_promotion(
                &mem_repo,
                &global_prop,
                "global",
                "global",
                "op-g",
                MemoryGovernancePolicy::AutoWithAwareness
            )
            .is_err()
        );
        let topo_prop = MemoryProposal {
            id: "mp-topo".into(),
            target_layer: MemoryLayer::Project,
            scope_id: "proj-a".into(),
            target_path: "projects/alpha/topology.yaml".into(),
            ..prop.clone()
        };
        assert!(
            prepare_awareness_promotion(
                &mem_repo,
                &topo_prop,
                "alpha",
                "proj-a",
                "op-t",
                MemoryGovernancePolicy::AutoWithAwareness
            )
            .is_err()
        );
        assert!(
            prepare_awareness_promotion(
                &mem_repo,
                &prop,
                "merge-verifier",
                "merge-verifier",
                "op-gate",
                MemoryGovernancePolicy::ApprovalGate
            )
            .is_err()
        );

        // P0 #2: Stage an UNRELATED human file in the memory Git repo; awareness promotion MUST NOT commit it!
        fs::write(root.join("unrelated-human-wip.md"), "# Human WIP\n").unwrap();
        let stage_wip = std::process::Command::new("git")
            .args(["add", "unrelated-human-wip.md"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(stage_wip.status.success());

        // 1. Prepare + execute awareness promotion -> commits ONLY target with exact Factory-Op trailer!
        let prepared = prepare_awareness_promotion(
            &mem_repo,
            &prop,
            "merge-verifier",
            "merge-verifier",
            "op-10",
            MemoryGovernancePolicy::AutoWithAwareness,
        )
        .unwrap();
        let applied1 = execute_awareness_write_and_commit(&mem_repo, &prepared).unwrap();

        let committed_files = String::from_utf8(
            std::process::Command::new("git")
                .args(["show", "--name-only", "--format=", &applied1.commit_sha])
                .current_dir(&root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(committed_files.contains("personas/merge-verifier/heuristics.md"));
        assert!(!committed_files.contains("unrelated-human-wip.md"));
        let still_staged = String::from_utf8(
            std::process::Command::new("git")
                .args(["diff", "--cached", "--name-only"])
                .current_dir(&root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(still_staged.contains("unrelated-human-wip.md"));

        // P1 #7: Exact trailer parsing MUST NOT match substring `op-1` against `op-10`!
        assert_eq!(
            find_git_commit_by_exact_trailer(&root, "Factory-Op", "op-1").unwrap(),
            None
        );
        assert_eq!(
            find_git_commit_by_exact_trailer(&root, "Factory-Op", "op-10").unwrap(),
            Some(applied1.commit_sha.clone())
        );

        let applied2 = execute_awareness_write_and_commit(&mem_repo, &prepared).unwrap();
        assert_eq!(applied1.commit_sha, applied2.commit_sha);

        // 2. Make UNRELATED edits including an INDENTED code block & NO trailing newline (P1 #5)!
        let current_text = fs::read_to_string(&target).unwrap();
        let with_unrelated =
            format!("{current_text}\n    indented_code_line();\n\nNo trailing newline");
        fs::write(&target, &with_unrelated).unwrap();

        let mut ev = MemoryAwarenessEvent {
            id: "aw-1".into(),
            operation_id: "op-10".into(),
            revert_operation_id: None,
            proposal_id: prop.id.clone(),
            run_id: "run-1".into(),
            change_id: None,
            persona_id: Some("merge-verifier".into()),
            target_layer: MemoryLayer::Persona,
            scope_id: "merge-verifier".into(),
            rel_path: "personas/merge-verifier/heuristics.md".into(),
            before_file_sha256: prepared.before_file_sha256.clone(),
            after_file_sha256: Some(applied1.after_file_sha256.clone()),
            revert_expected_file_sha256: None,
            promoted_block_sha256: prepared.promoted_block_sha256.clone(),
            edited_block_sha256: None,
            commit_sha: Some(applied1.commit_sha.clone()),
            revert_commit_sha: None,
            diff_markdown: prop.diff_markdown.clone(),
            status: MemoryAwarenessStatus::Indexed,
            created_at_ms: 100,
            acknowledged_at_ms: None,
            reverted_at_ms: None,
        };

        let prep_rev = prepare_awareness_revert(&mem_repo, &ev, "merge-verifier", "op-rev-1")
            .unwrap()
            .expect("clean block should prepare revert");
        ev.status = MemoryAwarenessStatus::Reverting;
        ev.revert_operation_id = Some(prep_rev.revert_operation_id.clone());
        ev.revert_expected_file_sha256 = Some(prep_rev.revert_expected_file_sha256.clone());

        // P1 #6: Unrelated edit AFTER prepare returns NeedsReprepare!
        fs::write(&target, format!("{with_unrelated} extra")).unwrap();
        assert!(matches!(
            execute_or_recover_awareness_revert(&mem_repo, &ev, "merge-verifier", "merge-verifier")
                .unwrap(),
            RevertOutcome::NeedsReprepare { .. }
        ));

        // 3. Simulate crash AFTER atomic block removal, BEFORE `Factory-Revert-Op` Git commit!
        let post_revert_only = "# Heuristics\n\nExisting human line.\n\n    indented_code_line();\n\nNo trailing newline";
        assert_eq!(
            sha256_hex(post_revert_only.as_bytes()),
            prep_rev.revert_expected_file_sha256
        );
        fs::write(&target, post_revert_only).unwrap();

        let rev_res =
            execute_or_recover_awareness_revert(&mem_repo, &ev, "merge-verifier", "merge-verifier")
                .unwrap();
        let rev_sha = match rev_res {
            RevertOutcome::Reverted {
                doc,
                revert_commit_sha,
            } => {
                assert_eq!(doc.body, post_revert_only);
                revert_commit_sha
            }
            other => panic!("expected Reverted, got {other:?}"),
        };

        // 4. Simulate crash AFTER `Factory-Revert-Op` Git commit, BEFORE SQLite `reverted` update!
        // Retrying with `ev.status == Reverting` recovers the EXACT same `rev_sha` (0 duplicate commits)!
        let rev_res_again =
            execute_or_recover_awareness_revert(&mem_repo, &ev, "merge-verifier", "merge-verifier")
                .unwrap();
        assert!(matches!(
            rev_res_again,
            RevertOutcome::Reverted { revert_commit_sha, .. } if revert_commit_sha == rev_sha
        ));

        // 5. Idempotent retry once marked `Reverted`!
        ev.status = MemoryAwarenessStatus::Reverted;
        ev.revert_commit_sha = Some(rev_sha.clone());
        assert_eq!(
            execute_or_recover_awareness_revert(&mem_repo, &ev, "merge-verifier", "merge-verifier")
                .unwrap(),
            RevertOutcome::AlreadyReverted {
                commit_sha: Some(rev_sha),
            }
        );

        // 6. Overlapping manual edit INSIDE the marker block returns Conflict (never overwrites human edit)!
        let prop2 = MemoryProposal {
            id: "mp-mv-2".into(),
            diff_markdown: "+Original promoted line.".into(),
            ..prop
        };
        let prep2 = prepare_awareness_promotion(
            &mem_repo,
            &prop2,
            "merge-verifier",
            "merge-verifier",
            "op-promote-2",
            MemoryGovernancePolicy::AutoWithAwareness,
        )
        .unwrap();
        let app2 = execute_awareness_write_and_commit(&mem_repo, &prep2).unwrap();
        let ws_tampered = fs::read_to_string(&target)
            .unwrap()
            .replace("Original promoted line.", "Original promoted line.   ");
        fs::write(&target, &ws_tampered).unwrap();
        let ev2 = MemoryAwarenessEvent {
            id: "aw-2".into(),
            operation_id: "op-promote-2".into(),
            revert_operation_id: Some("op-rev-2".into()),
            proposal_id: prop2.id,
            promoted_block_sha256: prep2.promoted_block_sha256,
            after_file_sha256: Some(app2.after_file_sha256),
            commit_sha: Some(app2.commit_sha),
            revert_commit_sha: None,
            revert_expected_file_sha256: None,
            status: MemoryAwarenessStatus::Indexed,
            ..ev
        };
        assert!(
            prepare_awareness_revert(&mem_repo, &ev2, "merge-verifier", "op-rev-2")
                .unwrap()
                .is_err(),
            "whitespace-only edit inside promoted block MUST report conflict"
        );
        assert!(matches!(
            execute_or_recover_awareness_revert(
                &mem_repo,
                &ev2,
                "merge-verifier",
                "merge-verifier"
            )
            .unwrap(),
            RevertOutcome::Conflict { .. }
        ));

        // P0 #2: Two concurrent promotions to DIFFERENT targets in the SAME Git memory repo!
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for idx in 0..2 {
            let repo_c = mem_repo.clone();
            let bar = barrier.clone();
            handles.push(std::thread::spawn(move || {
                let p = MemoryProposal {
                    id: format!("mp-conc-{idx}"),
                    run_id: "run-conc".into(),
                    target_layer: MemoryLayer::Persona,
                    scope_id: "merge-verifier".into(),
                    target_path: format!("personas/merge-verifier/conc-{idx}.md"),
                    rationale: "concurrent".into(),
                    diff_markdown: format!("+Concurrent note {idx}"),
                    status: MemoryProposalStatus::Accepted,
                    created_at_ms: 200 + idx,
                };
                let pr = prepare_awareness_promotion(
                    &repo_c,
                    &p,
                    "merge-verifier",
                    "merge-verifier",
                    format!("op-conc-{idx}"),
                    MemoryGovernancePolicy::AutoWithAwareness,
                )
                .unwrap();
                bar.wait();
                execute_awareness_write_and_commit(&repo_c, &pr).unwrap()
            }));
        }
        let r0 = handles.remove(0).join().unwrap();
        let r1 = handles.remove(0).join().unwrap();
        assert_ne!(r0.commit_sha, r1.commit_sha);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rfc004_literal_pathspec_unborn_root_index_exact_newlines_and_strict_ownership() {
        // 1. P0 #2 (Literal pathspec): wildcard filename `notes?.md` MUST NOT commit `notes1.md`!
        let root = make_tmp_root("literal-pathspec");
        init_git_memory_repo(&root);
        fs::create_dir_all(root.join("personas/merge-verifier")).unwrap();
        fs::write(
            root.join("personas/merge-verifier/notes1.md"),
            "# Unrelated staged\n",
        )
        .unwrap();
        let out = std::process::Command::new("git")
            .args(["add", "personas/merge-verifier/notes1.md"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success());

        // Also exercises P1 #2: UNBORN repository (zero seed commits!) with unrelated staged `notes1.md`!
        let mem_repo = MemoryRepository::open(&root).unwrap();
        let wild_prop = MemoryProposal {
            id: "mp-wild-1".into(),
            run_id: "run-w".into(),
            target_layer: MemoryLayer::Persona,
            scope_id: "merge-verifier".into(),
            target_path: "personas/merge-verifier/notes?.md".into(),
            rationale: "Wildcard filename test".into(),
            diff_markdown: "+Literal wildcard file.".into(),
            status: MemoryProposalStatus::Accepted,
            created_at_ms: 10,
        };
        let prep_w = prepare_awareness_promotion(
            &mem_repo,
            &wild_prop,
            "merge-verifier",
            "merge-verifier",
            "op-wild-1",
            MemoryGovernancePolicy::AutoWithAwareness,
        )
        .unwrap();
        let app_w = execute_awareness_write_and_commit(&mem_repo, &prep_w).unwrap();
        let committed = String::from_utf8(
            std::process::Command::new("git")
                .args(["show", "--name-only", "--format=", &app_w.commit_sha])
                .current_dir(&root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert_eq!(committed.trim(), "personas/merge-verifier/notes?.md");
        // Unborn root commit MUST sync committed target into normal index (NO staged deletion!)
        // while keeping `notes1.md` staged!
        let porcelain = String::from_utf8(
            std::process::Command::new("git")
                .args(["status", "--porcelain"])
                .current_dir(&root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(porcelain.contains("A  personas/merge-verifier/notes1.md"));
        assert!(
            !porcelain.contains("D  personas/merge-verifier/notes?.md"),
            "root commit MUST NOT leave a staged deletion in normal index: {porcelain}"
        );

        // P1 #2: Simulate interruption BETWEEN isolated root commit and normal-index sync
        // (by removing ONLY `notes?.md` from `.git/index` while keeping `HEAD` + disk + staged `notes1.md`),
        // then invoke crash recovery via `execute_awareness_write_and_commit`!
        let rm_cached = std::process::Command::new("git")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["rm", "--cached", "--", "personas/merge-verifier/notes?.md"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(rm_cached.status.success());
        let recovered_w = execute_awareness_write_and_commit(&mem_repo, &prep_w).unwrap();
        assert_eq!(
            recovered_w.commit_sha, app_w.commit_sha,
            "recovery MUST reuse existing root commit without duplicate commit"
        );
        let porcelain_after_rec = String::from_utf8(
            std::process::Command::new("git")
                .args(["status", "--porcelain"])
                .current_dir(&root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(porcelain_after_rec.contains("A  personas/merge-verifier/notes1.md"));
        assert!(
            !porcelain_after_rec.contains("D  personas/merge-verifier/notes?.md"),
            "crash recovery MUST repair missing root-commit index entry: {porcelain_after_rec}"
        );

        // 2. P1 #5: Byte-exact round-trip revert for 0, 1, 2, 3 trailing newlines AND empty file!
        for (idx, original) in [
            "",
            "Existing text",
            "Existing text\n",
            "Existing text\n\n",
            "Existing text\n\n\n",
        ]
        .iter()
        .enumerate()
        {
            let fname = format!("personas/merge-verifier/nl-{idx}.md");
            let abs = root.join(&fname);
            fs::write(&abs, original).unwrap();
            let p = MemoryProposal {
                id: format!("mp-nl-{idx}"),
                run_id: "run-nl".into(),
                target_layer: MemoryLayer::Persona,
                scope_id: "merge-verifier".into(),
                target_path: fname.clone(),
                rationale: "newline check".into(),
                diff_markdown: "+Promoted block.".into(),
                status: MemoryProposalStatus::Accepted,
                created_at_ms: 20 + idx as i64,
            };
            let pr = prepare_awareness_promotion(
                &mem_repo,
                &p,
                "merge-verifier",
                "merge-verifier",
                format!("op-nl-{idx}"),
                MemoryGovernancePolicy::AutoWithAwareness,
            )
            .unwrap();
            let ap = execute_awareness_write_and_commit(&mem_repo, &pr).unwrap();
            let mut ev = MemoryAwarenessEvent {
                id: format!("aw-nl-{idx}"),
                operation_id: format!("op-nl-{idx}"),
                revert_operation_id: None,
                proposal_id: p.id.clone(),
                run_id: "run-nl".into(),
                change_id: None,
                persona_id: Some("merge-verifier".into()),
                target_layer: MemoryLayer::Persona,
                scope_id: "merge-verifier".into(),
                rel_path: fname,
                before_file_sha256: pr.before_file_sha256,
                after_file_sha256: Some(ap.after_file_sha256),
                revert_expected_file_sha256: None,
                promoted_block_sha256: pr.promoted_block_sha256,
                edited_block_sha256: None,
                commit_sha: Some(ap.commit_sha),
                revert_commit_sha: None,
                diff_markdown: p.diff_markdown,
                status: MemoryAwarenessStatus::Indexed,
                created_at_ms: 20,
                acknowledged_at_ms: None,
                reverted_at_ms: None,
            };
            let prev =
                prepare_awareness_revert(&mem_repo, &ev, "merge-verifier", format!("rev-nl-{idx}"))
                    .unwrap()
                    .unwrap();
            ev.status = MemoryAwarenessStatus::Reverting;
            ev.revert_operation_id = Some(prev.revert_operation_id);
            ev.revert_expected_file_sha256 = Some(prev.revert_expected_file_sha256);
            match execute_or_recover_awareness_revert(
                &mem_repo,
                &ev,
                "merge-verifier",
                "merge-verifier",
            )
            .unwrap()
            {
                RevertOutcome::Reverted { doc, .. } => {
                    assert_eq!(
                        doc.body, *original,
                        "case {idx}: revert MUST reconstruct original bytes identically"
                    );
                }
                other => panic!("expected Reverted for case {idx}, got {other:?}"),
            }
        }

        // 3. P1 #9: Strict ownership rejects unknown qualified repo, empty-owner legacy dir,
        //    and conflicting project/repo directory with direct legacy files!
        let strict_root = make_tmp_root("strict-own");
        fs::create_dir_all(strict_root.join("repos/alpha/unknown-repo")).unwrap();
        fs::write(
            strict_root.join("repos/alpha/unknown-repo/notes.md"),
            "# Unknown\n",
        )
        .unwrap();
        let strict_repo = MemoryRepository::open(&strict_root).unwrap();
        let alpha_owner = vec![RepoOwnerHint {
            project_id: "proj-alpha".into(),
            project_slug: "alpha".into(),
            repo_id: "repo-alpha-api".into(),
            repo_slug: "api".into(),
        }];
        assert!(matches!(
            strict_repo.scan_all_with_owners(&alpha_owner),
            Err(MemoryError::UnownedQualifiedRepoScope { project_slug, repo_slug })
                if project_slug == "alpha" && repo_slug == "unknown-repo"
        ));
        // Empty owners MUST STILL reject legacy repo directories in strict mode!
        assert!(matches!(
            strict_repo.scan_all_with_owners(&[]),
            Err(MemoryError::UnownedLegacyRepoScope { slug }) if slug == "alpha"
        ));
        // Direct legacy file inside `repos/alpha/` where `alpha` is also a project slug -> AmbiguousProjectRepoDirectory!
        let _ = fs::remove_dir_all(strict_root.join("repos/alpha/unknown-repo"));
        fs::write(strict_root.join("repos/alpha/conventions.md"), "# Direct\n").unwrap();
        assert!(matches!(
            strict_repo.scan_all_with_owners(&alpha_owner),
            Err(MemoryError::AmbiguousProjectRepoDirectory { slug }) if slug == "alpha"
        ));
        // P2: Unresolved `projects/<slug>/` directory MUST return UnownedProjectScope!
        let _ = fs::remove_dir_all(strict_root.join("repos"));
        fs::create_dir_all(strict_root.join("projects/unknown-proj")).unwrap();
        fs::write(
            strict_root.join("projects/unknown-proj/adr.md"),
            "# Unowned Project\n",
        )
        .unwrap();
        assert!(matches!(
            strict_repo.scan_all_with_owners(&alpha_owner),
            Err(MemoryError::UnownedProjectScope { slug }) if slug == "unknown-proj"
        ));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&strict_root);
    }
}
