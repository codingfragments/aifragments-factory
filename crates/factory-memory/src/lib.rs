pub mod error;
pub mod promotion;
pub mod repo;
pub mod slice;
pub mod topology;

pub use error::{MemoryError, MemoryResult};
pub use promotion::apply_memory_promotion;
pub use repo::{MAX_MEMORY_FILE_BYTES, MemoryRepository, sha256_hex};
pub use slice::{CompiledMemorySlice, DEFAULT_MEMORY_SLICE_MAX_CHARS, compile_memory_slice};
pub use topology::{
    ChangedFileContent, ForbiddenImportRule, TopologyConfig, TopologyRepoEntry,
    evaluate_declared_rules,
};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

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
    fn scans_three_git_layers_computes_sha256_and_compiles_bounded_slice() {
        let root = make_tmp_root("scan");
        fs::create_dir_all(root.join("global")).unwrap();
        fs::create_dir_all(root.join("projects/factory/adrs")).unwrap();
        fs::create_dir_all(root.join("repos/core")).unwrap();

        fs::write(
            root.join("global/standards.md"),
            "# Global Standards\n\nAlways enforce zero-inbound SSH.\n",
        )
        .unwrap();
        fs::write(
            root.join("projects/factory/topology.yaml"),
            "project: factory\nrepos:\n  - slug: core\n    role: core\n    merge_order: 1\n",
        )
        .unwrap();
        fs::write(
            root.join("projects/factory/contracts.md"),
            "# Shared Contracts\n\nAll HTTP types live in factory-domain.\n",
        )
        .unwrap();
        fs::write(
            root.join("projects/factory/adrs/ADR-0001.md"),
            "# ADR 0001: Always-Interactive Pi\n\nRun interactive pi inside Rex.\n",
        )
        .unwrap();
        fs::write(
            root.join("repos/core/conventions.md"),
            "# Core Conventions\n\nRun mise run check before every PR.\n",
        )
        .unwrap();
        // Ignored non-doc file
        fs::write(root.join("global/notes.bin"), [0u8, 1, 2, 3]).unwrap();

        let repo = MemoryRepository::open(&root).unwrap();
        let docs = repo.scan_all().unwrap();
        assert_eq!(docs.len(), 5);
        for d in &docs {
            assert_eq!(d.content_sha256.len(), 64);
            assert!(d.content_sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        }

        // Full slice preserves exact priority order: Global -> topology -> contracts -> ADR -> Repo
        let full = compile_memory_slice(&docs, "factory", &["core".into()], &[], 10_000);
        assert_eq!(full.included_doc_ids.len(), 5);
        assert!(full.truncated_doc_ids.is_empty());
        let pos_global = full.markdown.find("Global Standards").unwrap();
        let pos_topo = full.markdown.find("topology.yaml").unwrap();
        let pos_contracts = full.markdown.find("Shared Contracts").unwrap();
        let pos_adr = full.markdown.find("ADR 0001").unwrap();
        let pos_repo = full.markdown.find("Core Conventions").unwrap();
        assert!(pos_global < pos_topo);
        assert!(pos_topo < pos_contracts);
        assert!(pos_contracts < pos_adr);
        assert!(pos_adr < pos_repo);

        // Tight character budget truncates cleanly without exceeding max_chars or panicking on multi-byte UTF-8
        let mut utf8_docs = docs.clone();
        utf8_docs[0].body = "🚀🔥✅ ".repeat(80);
        let tiny = compile_memory_slice(&utf8_docs, "factory", &["core".into()], &[], 120);
        assert!(tiny.total_chars <= 120);
        assert!(!tiny.included_doc_ids.is_empty());
        assert_eq!(tiny.truncated_doc_ids.len(), 1);

        // TopologyConfig::load_from_project loads valid file and rejects traversal slugs
        let loaded = TopologyConfig::load_from_project(repo.root(), "factory")
            .unwrap()
            .unwrap();
        assert_eq!(loaded.project, "factory");
        assert!(matches!(
            TopologyConfig::load_from_project(repo.root(), "../escape"),
            Err(MemoryError::UnsafePath { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn topology_yaml_evaluates_deterministic_hard_blockers_and_merge_order() {
        let yaml = r#"
project: aifragments-factory
repos:
  - slug: api
    role: backend
    merge_order: 1
  - slug: sdk
    role: client
    merge_order: 2
    depends_on: [api]
forbidden_imports:
  - id: vendor-neutral-core
    rule_ref: "ADR-0001 / topology.yaml#vendor-neutral-core"
    description: "Core crates must stay 100% vendor-neutral"
    path_prefix: "crates/factory-"
    forbidden_patterns: ["datadog_internal", "dd_workspace"]
    suggested_fix: "Move vendor integration behind factory-plugins JSON-RPC boundary."
"#;
        let topo = TopologyConfig::parse_yaml(yaml, "topology.yaml").unwrap();
        assert_eq!(topo.merge_order_for("api"), 1);
        assert_eq!(topo.merge_order_for("sdk"), 2);
        assert_eq!(topo.merge_order_for("unknown"), u32::MAX);

        let report = evaluate_declared_rules(
            &topo,
            &[
                ChangedFileContent {
                    repo_slug: "core".into(),
                    rel_path: "crates/factory-engine/src/lib.rs".into(),
                    content: "use datadog_internal::client;".into(),
                },
                ChangedFileContent {
                    repo_slug: "core".into(),
                    rel_path: "plugins/dd-ext/src/lib.rs".into(),
                    content: "use datadog_internal::client;".into(),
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
    }

    #[test]
    fn promotion_writes_atomically_deduplicates_and_blocks_traversal_and_symlinks() {
        let root = make_tmp_root("promo");
        let outside = make_tmp_root("outside");
        let repo = MemoryRepository::open(&root).unwrap();

        let valid = MemoryProposal {
            id: "mp-1".into(),
            run_id: "run-1".into(),
            target_layer: MemoryLayer::Project,
            scope_id: "atlas".into(),
            target_path: "projects/atlas/contracts.md".into(),
            rationale: "Record idempotency header".into(),
            diff_markdown: "+ ## Idempotency\n+ Send UUIDv7 Idempotency-Key.".into(),
            status: MemoryProposalStatus::Accepted,
            created_at_ms: 1,
        };

        let doc1 = apply_memory_promotion(&repo, &valid).unwrap();
        assert_eq!(doc1.rel_path, "projects/atlas/contracts.md");
        assert!(doc1.body.contains("UUIDv7 Idempotency-Key"));
        assert_eq!(doc1.content_sha256.len(), 64);

        // Idempotent re-application does not duplicate the section
        let doc2 = apply_memory_promotion(&repo, &valid).unwrap();
        assert_eq!(doc1.body, doc2.body);

        // Wrong layer prefix rejected
        let mut wrong_scope = valid.clone();
        wrong_scope.target_path = "projects/other-proj/contracts.md".into();
        assert!(matches!(
            apply_memory_promotion(&repo, &wrong_scope),
            Err(MemoryError::UnsafePath { .. })
        ));

        // Path traversal rejected
        let mut traversal = valid.clone();
        traversal.target_path = "projects/atlas/../../escape.md".into();
        assert!(matches!(
            apply_memory_promotion(&repo, &traversal),
            Err(MemoryError::UnsafePath { .. })
        ));

        // Rejected proposal status refused
        let mut rejected = valid.clone();
        rejected.status = MemoryProposalStatus::Rejected;
        assert!(matches!(
            apply_memory_promotion(&repo, &rejected),
            Err(MemoryError::InvalidPromotion { .. })
        ));

        // Layer 3 (Run) refused
        let mut run_layer = valid.clone();
        run_layer.target_layer = MemoryLayer::Run;
        assert!(matches!(
            apply_memory_promotion(&repo, &run_layer),
            Err(MemoryError::InvalidPromotion { .. })
        ));

        // Symlinked parent directory inside memory root refused
        #[cfg(unix)]
        {
            fs::create_dir_all(root.join("projects/atlas")).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("projects/atlas/escape-dir")).unwrap();
            let mut sym = valid.clone();
            sym.target_path = "projects/atlas/escape-dir/pwn.md".into();
            assert!(matches!(
                apply_memory_promotion(&repo, &sym),
                Err(MemoryError::SymlinkNotAllowed(_))
            ));
            assert!(!outside.join("pwn.md").exists());
        }

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}
