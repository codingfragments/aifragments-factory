use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use factory_daemon::{AppState, build_app};
use factory_domain::{MemoryLayer, NodeId, StageMemoryReadRule};
use factory_harness::PiHarnessAdapter;
use factory_memory::slice::{
    MemorySliceContextV2, ScopeRef, compile_memory_slice_v2, extract_memory_injected_skills,
};
use factory_mux::RexAdapter;
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tower::ServiceExt;

const APPLY: &str = "/api/memory/apply";
const DOCS: &str = "/api/memory/docs";
struct Fixture {
    root: PathBuf,
    state: Arc<AppState>,
    app: axum::Router,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
impl Fixture {
    fn new(demo: bool) -> Self {
        let root = std::env::temp_dir().join(format!("factory-templates-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let state = AppState::new_with_pr_plugin(
            FactoryStore::open(root.join("state.db")).unwrap(),
            Arc::new(LocalTransport::new(NodeId::local())),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            root.clone(),
            demo,
            None,
        );
        if !demo {
            state.ensure_live_defaults().unwrap();
        }
        let app = build_app(state.clone());
        Self { root, state, app }
    }
    async fn request(&self, method: &str, path: &str, data: Value, status: u16) -> Value {
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(Body::from(data.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let code = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            code.as_u16(),
            status,
            "{method} {path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }
    async fn post(&self, path: &str, data: Value) -> Value {
        self.request("POST", path, data, 200).await
    }
    async fn project(&self, slug: &str) -> String {
        let p = self
            .post(
                "/api/projects",
                json!({
                    "slug":slug, "name":slug, "memory_root":self.root.join(slug),
                    "memory_templates":[" base ","base"],
                    "repositories":[{"slug":"repo","rel_path":"repos/app","default_branch":"main"}]
                }),
            )
            .await;
        assert_eq!(p["project"]["memory_templates"], json!(["base"]));
        p["project"]["id"].as_str().unwrap().into()
    }
    async fn template(&self, path: &str, text: &str) -> Value {
        self.post(
            DOCS,
            json!({"layer":"project_template","scope_id":"ui","rel_path":path,"content":text}),
        )
        .await["doc"]
            .clone()
    }
}

#[tokio::test]
async fn project_creation_ignores_custom_root_templates() {
    let f = Fixture::new(false);
    let pack = f.root.join("one/templates/projects/base");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("shadow.md"), "not shared").unwrap();
    f.project("one").await;
    let docs = f.state.store.lock().unwrap().list_memory_docs().unwrap();
    assert!(!docs.iter().any(|d| d.layer == MemoryLayer::ProjectTemplate));
}

#[tokio::test]
async fn promotion_keeps_local_rule_for_unsubscribed_owner() {
    let f = Fixture::new(false);
    let owner = f.project("one").await;
    let target = f.project("two").await;
    let local = f
        .post(
            DOCS,
            json!({
                "layer":"project", "scope_id":owner, "rel_path":"rules.md", "content":"local"
            }),
        )
        .await;
    let result = f.post(APPLY, json!({
        "source":{"kind":"project_doc", "doc_id":local["doc"]["id"], "template_slug":"ui", "delete_source":true},
        "mode":"link", "project_ids":[target]
    })).await;
    assert_eq!(result["source_deleted"], false);
    assert_eq!(result["outcomes"][0]["link_change"], "linked");
    assert!(
        result["warnings"][0]
            .as_str()
            .unwrap()
            .contains("not subscribed")
    );
    assert!(f.root.join("one/projects/one/rules.md").is_file());
    let store = f.state.store.lock().unwrap();
    assert!(
        store
            .list_memory_docs()
            .unwrap()
            .iter()
            .any(|d| d.id == local["doc"]["id"])
    );
}

#[tokio::test]
async fn template_crud_roster_and_stage_reads() {
    let f = Fixture::new(false);
    let a = f.project("one").await;
    let b = f.project("two").await;
    let settings = format!("/api/projects/{b}");
    f.request("PUT", &settings, json!({"memory_templates":["../ui"]}), 400)
        .await;
    let updated = f
        .request(
            "PUT",
            &settings,
            json!({"memory_templates":[" ui ","ui"]}),
            200,
        )
        .await;
    assert_eq!(updated["project"]["memory_templates"], json!(["ui"]));
    for path in [
        "templates/projects/other/x.md",
        "../x.md",
        "projects/one/x.md",
    ] {
        f.request(
            "POST",
            DOCS,
            json!({"layer":"project_template","scope_id":"ui","rel_path":path,"content":"bad"}),
            400,
        )
        .await;
    }
    let note = f.template("rules.md", "original").await;
    f.post(
        DOCS,
        json!({
            "layer":"project_template", "scope_id":"ui", "rel_path":note["rel_path"],
            "doc_id":note["id"], "overwrite":true, "content":"edited"
        }),
    )
    .await;
    let skill = f.template("skills/check/SKILL.md", "# Check").await;
    f.post(
        DOCS,
        json!({"layer":"project","scope_id":a,"rel_path":"rules.md","content":"local"}),
    )
    .await;
    let link = json!({"source":{"kind":"project_template","template_slug":"ui"},"mode":"link","project_ids":[a,a]});
    let mut invalid = link.clone();
    invalid["project_ids"] = json!([a, "missing"]);
    f.request("POST", APPLY, invalid, 400).await;
    let res = f.post(APPLY, link.clone()).await;
    let outcomes = res["outcomes"].as_array().unwrap();
    assert_eq!(outcomes.len(), 2);
    assert!(outcomes.iter().any(|o| o["project_id"] == a
        && o["link_change"] == "linked"
        && o["warnings"][0].is_string()));
    assert!(
        outcomes
            .iter()
            .any(|o| o["project_id"] == b && o["link_change"] == "unlinked")
    );
    assert!(
        f.post(APPLY, link).await["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["link_change"] == "unchanged")
    );
    let (projects, docs) = {
        let store = f.state.store.lock().unwrap();
        (
            store.list_projects().unwrap(),
            store.list_memory_docs().unwrap(),
        )
    };
    for project in projects {
        let ctx = MemorySliceContextV2 {
            project: ScopeRef::new(&project.id, &project.slug)
                .with_memory_templates(&project.memory_templates),
            run_id: "run".into(),
            repos: vec![],
            workflow_family: "bugfix".into(),
            persona_id: None,
            change_id: None,
        };
        let slice = compile_memory_slice_v2(
            &docs,
            &[],
            &ctx,
            &[StageMemoryReadRule {
                scope: MemoryLayer::Project,
                keys: vec![],
                max_bytes: None,
            }],
            8192,
        );
        assert_eq!(slice.markdown.contains("edited"), project.id == a);
        let skills =
            extract_memory_injected_skills(&docs, &ctx, Some(&[MemoryLayer::Project]), 10, 8192);
        assert_eq!(skills.len(), usize::from(project.id == a));
    }
    let unlink = json!({"source":{"kind":"project_template","template_slug":"ui"},"mode":"link","project_ids":[]});
    assert!(
        f.post(APPLY, unlink).await["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["project_id"] == a && o["link_change"] == "unlinked")
    );
    for doc in [skill, note] {
        f.request(
            "DELETE",
            &format!("{DOCS}/{}", doc["id"].as_str().unwrap()),
            Value::Null,
            200,
        )
        .await;
        assert!(
            !f.root
                .join("memory")
                .join(doc["rel_path"].as_str().unwrap())
                .exists()
        );
    }
}

#[tokio::test]
async fn fork_and_promote_with_disk_conflicts() {
    let f = Fixture::new(false);
    let a = f.project("one").await;
    let b = f.project("two").await;
    let note = f.template("rules.md", "original").await;
    f.template("skills/check.md", "check").await;
    let mut copy = json!({"source":{"kind":"project_template","template_slug":"ui","doc_id":note["id"]},"mode":"copy","project_ids":[a]});
    let local = f.root.join("one/projects/one/rules.md");
    f.post(APPLY, copy.clone()).await;
    assert!(local.is_file());
    assert!(!local.with_file_name("skills").exists());
    copy["source"].as_object_mut().unwrap().remove("doc_id");
    copy["project_ids"] = json!([a, b]);
    f.post(APPLY, copy.clone()).await;
    for slug in ["one", "two"] {
        assert!(
            f.root
                .join(format!("{slug}/projects/{slug}/skills/check.md"))
                .is_file()
        );
    }
    std::fs::write(&local, "custom\n").unwrap();
    copy["project_ids"] = json!([a]);
    let skipped = f.post(APPLY, copy.clone()).await;
    assert_eq!(
        skipped["outcomes"][0]["skipped_conflict_paths"][0],
        "projects/one/rules.md"
    );
    assert_eq!(
        skipped["outcomes"][0]["skipped_in_sync_paths"][0],
        "projects/one/skills/check.md"
    );
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "custom\n");
    let id = f
        .state
        .store
        .lock()
        .unwrap()
        .list_memory_docs()
        .unwrap()
        .into_iter()
        .find(|d| d.rel_path == "projects/one/rules.md")
        .unwrap()
        .id;
    let mut promote = json!({"source":{"kind":"project_doc","doc_id":id,"template_slug":"ui","delete_source":true},"mode":"link","project_ids":[a]});
    let conflict = f.post(APPLY, promote.clone()).await;
    assert_eq!(conflict["ok"], false);
    assert!(local.exists());
    let fork = json!({"source":{"kind":"project_doc","doc_id":id},"mode":"copy","project_ids":[b],"conflict_policy":"overwrite"});
    assert_eq!(
        f.post(APPLY, fork).await["outcomes"][0]["overwritten_paths"][0],
        "projects/two/rules.md"
    );
    f.post(APPLY, json!({
        "source":{"kind":"project_template","template_slug":"ui"},"mode":"link","project_ids":[b]
    })).await;
    promote["conflict_policy"] = json!("overwrite");
    let res = f.post(APPLY, promote).await;
    assert_eq!(res["source_deleted"], true);
    assert!(!local.exists());
    assert_eq!(res["promoted_doc"]["body"], "custom\n");
    assert!(
        f.state
            .store
            .lock()
            .unwrap()
            .list_projects()
            .unwrap()
            .iter()
            .all(|p| p.memory_templates.contains(&"ui".to_string()))
    );
}

#[tokio::test]
async fn demo_rejects_apply() {
    let link = json!({"source":{"kind":"project_template","template_slug":"ui"},"mode":"link","project_ids":[]});
    Fixture::new(true).request("POST", APPLY, link, 400).await;
}

#[cfg(unix)]
#[tokio::test]
async fn template_symlink_refused() {
    let f = Fixture::new(false);
    std::fs::create_dir_all(f.root.join("memory")).unwrap();
    std::os::unix::fs::symlink(&f.root, f.root.join("memory/templates")).unwrap();
    let body = json!({"layer":"project_template","scope_id":"ui","rel_path":"rules.md","content":"unsafe"});
    f.request("POST", DOCS, body, 400).await;
    assert!(!f.root.join("projects").exists());
}
