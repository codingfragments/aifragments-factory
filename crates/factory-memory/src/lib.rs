pub mod error;
pub mod promotion;
pub mod repo;
pub mod slice;
pub mod topology;

pub use error::{MemoryError, MemoryResult};
pub use promotion::apply_memory_promotion;
pub use repo::{MAX_MEMORY_FILE_BYTES, MemoryRepository, sha256_hex};
pub use slice::{
    CompiledMemorySlice, DEFAULT_MEMORY_SLICE_MAX_CHARS, ScopeRef, compile_memory_slice,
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
}
