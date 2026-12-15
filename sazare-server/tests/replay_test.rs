//! A rebuild's replay of the writes made while it built: one it can't read
//! from the store is replayed again, never taken out of the new generation.
//! (A failed read was taken for a resource that is gone: removed from the
//! generation switched to, it was missing from searches until the next write
//! to it or the next rebuild.) Its own file: the hooks pause and fail the
//! process's rebuilds.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use sazare_core::validation::{ProfileRegistry, TerminologyRegistry};
use sazare_core::{CompartmentDef, SearchParamRegistry};
use sazare_server::{build_router, config::ServerConfig, AppState};
use sazare_store::{AuditLog, SearchIndex, SqliteStore};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::Mutex;

async fn start() -> (String, TempDir, Arc<AppState>) {
    let dir = TempDir::new().unwrap();
    let index_file = dir.path().join("search_index.sqlite");
    let state = Arc::new(AppState {
        store: SqliteStore::open(dir.path().join("resources.sqlite")).unwrap(),
        index: Mutex::new(SearchIndex::open(&index_file).unwrap()),
        index_readers: sazare_server::Readers::new(sazare_store::IndexReaders::open(&index_file, 2).unwrap()),
        index_file: std::sync::RwLock::new(index_file),
        write_gate: Default::default(),
        detached: Default::default(),
        rebuild: Default::default(),
        audit: Arc::new(Mutex::new(AuditLog::open(dir.path().join("audit.sqlite")).unwrap())),
        config: ServerConfig::default(),
        profile_registry: ProfileRegistry::new(),
        terminology_registry: TerminologyRegistry::new(),
        search_param_registry: SearchParamRegistry::new(),
        compartment_def: CompartmentDef::patient_compartment(),
        jwk_cache: tokio::sync::RwLock::new(sazare_server::auth::JwkCache::new()),
        app_names: Vec::new(),
        ws_registry: Arc::new(sazare_server::websocket::WsRegistry::new()),
        webhook: Arc::new(sazare_server::webhook::WebhookManager::new(Default::default())),
        export_jobs: Arc::new(sazare_server::bulk_export::ExportJobs::new()),
        seen_jti: Default::default(),
        authorization: Default::default(),
        resource_locks: Default::default(),
        unindexed: Default::default(),
    });
    let app = build_router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    (format!("http://{addr}"), dir, state)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_the_replay_cant_read_is_replayed_again_or_the_rebuild_stays_off() {
    let (base, _dir, state) = start().await;
    let c = reqwest::Client::new();
    let id = "replayed";
    let put = |family: &str| {
        c.put(format!("{base}/Patient/{id}"))
            .header("Content-Type", "application/fhir+json")
            .body(json!({"resourceType": "Patient", "id": id, "name": [{"family": family}]}).to_string())
            .send()
    };
    let found = |family: &str| {
        let (c, url) = (c.clone(), format!("{base}/Patient?_id={id}&family={family}"));
        async move {
            let s: Value = c.get(url).send().await.unwrap().json().await.unwrap();
            s["total"].as_u64().unwrap()
        }
    };
    assert_eq!(put("First").await.unwrap().status(), 201);

    // Written while the rebuild builds (after its fill read the store), and
    // its first replay can't read it: replayed again, the new generation
    // holds it.
    let before = state.index_path();
    sazare_server::test_hooks::fail_replays_of(id, 1);
    sazare_server::test_hooks::pause_after_fill(Duration::from_millis(800));
    let rebuild = tokio::spawn(sazare_server::index_generation::rebuild(state.clone(), "test"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(put("Second").await.unwrap().status(), 200);
    rebuild.await.unwrap().unwrap();
    assert_ne!(state.index_path(), before, "switched to the new generation");
    assert_eq!((found("Second").await, found("First").await), (1, 0), "the new generation holds the write");

    // It can't ever be read: the rebuild doesn't switch, and the generation in
    // use, which the write indexed, stays.
    let before = state.index_path();
    sazare_server::test_hooks::fail_replays_of(id, usize::MAX);
    sazare_server::test_hooks::pause_after_fill(Duration::from_millis(800));
    let rebuild = tokio::spawn(sazare_server::index_generation::rebuild(state.clone(), "test"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(put("Third").await.unwrap().status(), 200);
    let result = rebuild.await.unwrap();
    sazare_server::test_hooks::fail_replays_of(id, 0);
    assert!(result.is_err(), "not switched with a resource it couldn't replay");
    assert_eq!(state.index_path(), before, "the generation in use stays");
    assert_eq!((found("Third").await, found("Second").await), (1, 0), "found as stored");
}
