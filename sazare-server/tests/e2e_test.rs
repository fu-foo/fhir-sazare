//! End-to-end integration test
//!
//! Tests the full FHIR CRUD + Search flow:
//! POST (create) -> GET (read) -> GET (search) -> PUT (update) -> DELETE

use sazare_core::validation::{ProfileRegistry, TerminologyRegistry};
use sazare_core::{CompartmentDef, SearchParamRegistry};
use sazare_server::{build_router, config::ServerConfig, AppState};
use sazare_store::{AuditLog, SearchIndex, SqliteStore};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::Mutex;

/// Start a test server on a random port, returns (base_url, _temp_dir)
async fn start_test_server() -> (String, TempDir) {
    let (base, dir, _) = start_test_server_with_state().await;
    (base, dir)
}

async fn start_test_server_with_state() -> (String, TempDir, Arc<AppState>) {
    let temp_dir = TempDir::new().unwrap();

    let store = SqliteStore::open(temp_dir.path().join("resources.sqlite")).unwrap();
    let index = SearchIndex::open(temp_dir.path().join("search_index.sqlite")).unwrap();
    let audit = AuditLog::open(temp_dir.path().join("audit.sqlite")).unwrap();

    let state = Arc::new(AppState {
        store,
        index: Mutex::new(index),
        index_readers: sazare_server::Readers::new(sazare_store::IndexReaders::open(temp_dir.path().join("search_index.sqlite"), 2).unwrap()),
        index_file: std::sync::RwLock::new(temp_dir.path().join("search_index.sqlite")),
        write_gate: Default::default(),
        detached: Default::default(),
        rebuild: Default::default(),
        audit: Arc::new(Mutex::new(audit)),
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
        resource_locks: Default::default(),
        unindexed: Default::default(),
    });

    let app = build_router(state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    (format!("http://{}", addr), temp_dir, state)
}

/// Sink endpoint that forwards received webhook bodies to a channel.
async fn webhook_sink(
    axum::extract::State(tx): axum::extract::State<tokio::sync::mpsc::UnboundedSender<Value>>,
    axum::Json(body): axum::Json<Value>,
) -> axum::http::StatusCode {
    let _ = tx.send(body);
    axum::http::StatusCode::OK
}

#[tokio::test]
async fn test_webhook_task_completed_fires() {
    use sazare_server::config::{WebhookEndpoint, WebhookSettings};
    use tokio::sync::mpsc;

    // A sink server that records the webhook bodies it receives.
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let sink = axum::Router::new()
        .route("/sink", axum::routing::post(webhook_sink))
        .with_state(tx);
    let sink_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sink_addr = sink_listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(sink_listener, sink).await.unwrap() });
    let sink_url = format!("http://{}/sink", sink_addr);

    // A sazare server with webhooks enabled, pointing at the sink.
    let temp_dir = TempDir::new().unwrap();
    let config = ServerConfig {
        webhook: WebhookSettings {
            enabled: true,
            endpoints: vec![WebhookEndpoint {
                url: sink_url,
                events: vec!["TaskCompleted".to_string()],
                headers: Default::default(),
            }],
        },
        ..Default::default()
    };
    let webhook = Arc::new(sazare_server::webhook::WebhookManager::new(config.webhook.clone()));
    let state = Arc::new(AppState {
        store: SqliteStore::open(temp_dir.path().join("r.sqlite")).unwrap(),
        index: Mutex::new(SearchIndex::open(temp_dir.path().join("i.sqlite")).unwrap()),
        index_readers: sazare_server::Readers::new(sazare_store::IndexReaders::open(temp_dir.path().join("i.sqlite"), 2).unwrap()),
        index_file: std::sync::RwLock::new(temp_dir.path().join("i.sqlite")),
        write_gate: Default::default(),
        detached: Default::default(),
        rebuild: Default::default(),
        audit: Arc::new(Mutex::new(AuditLog::open(temp_dir.path().join("a.sqlite")).unwrap())),
        config,
        profile_registry: ProfileRegistry::new(),
        terminology_registry: TerminologyRegistry::new(),
        search_param_registry: SearchParamRegistry::new(),
        compartment_def: CompartmentDef::patient_compartment(),
        jwk_cache: tokio::sync::RwLock::new(sazare_server::auth::JwkCache::new()),
        app_names: Vec::new(),
        ws_registry: Arc::new(sazare_server::websocket::WsRegistry::new()),
        webhook,
        export_jobs: Arc::new(sazare_server::bulk_export::ExportJobs::new()),
        seen_jti: Default::default(),
        resource_locks: Default::default(),
        unindexed: Default::default(),
    });
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap()
    });
    let base_url = format!("http://{}", addr);

    // Creating a completed Task fires the TaskCompleted webhook.
    let client = reqwest::Client::new();
    client
        .put(format!("{}/Task/task-1", base_url))
        .json(&json!({
            "resourceType": "Task", "id": "task-1",
            "status": "completed", "intent": "order"
        }))
        .send()
        .await
        .unwrap();

    let received = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("timed out waiting for webhook")
        .unwrap();
    assert_eq!(received["resourceType"], "Task");
    assert_eq!(received["status"], "completed");
}

#[tokio::test]
async fn test_bulk_data_async_export() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    create(&client, &base_url, "Patient", &json!({"resourceType": "Patient"})).await;
    create(
        &client,
        &base_url,
        "Observation",
        &json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}}),
    )
    .await;

    // Kick-off with Prefer: respond-async -> 202 + Content-Location.
    let resp = client
        .get(format!("{}/$export", base_url))
        .header("Prefer", "respond-async")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 202);
    let status_url = resp
        .headers()
        .get("content-location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    // Poll until the manifest is ready.
    let manifest = loop {
        let resp = client.get(&status_url).send().await.unwrap();
        if resp.status() == 200 {
            // Not a FHIR resource: plain JSON, as the Bulk Data IG specifies.
            assert_eq!(resp.headers()["content-type"], "application/json");
            break resp.json::<Value>().await.unwrap();
        }
        assert_eq!(resp.status(), 202, "in-progress status should be 202");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(manifest["transactionTime"].is_string());
    assert_eq!(manifest["request"], format!("{}/$export", base_url));
    let output = manifest["output"].as_array().unwrap();
    let types: Vec<&str> = output.iter().map(|o| o["type"].as_str().unwrap()).collect();
    assert!(types.contains(&"Patient") && types.contains(&"Observation"));

    // Download one NDJSON file.
    let patient_url = output
        .iter()
        .find(|o| o["type"] == "Patient")
        .unwrap()["url"]
        .as_str()
        .unwrap();
    let resp = client.get(patient_url).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.lines().next().unwrap().contains("\"resourceType\":\"Patient\""));

    // DELETE the job.
    let resp = client.delete(&status_url).send().await.unwrap();
    assert_eq!(resp.status(), 202);
    // After deletion the status URL is gone.
    let resp = client.get(&status_url).send().await.unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn test_metadata_advertises_bulk_export_operations() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    let body: Value = client
        .get(format!("{}/metadata", base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let resources = body["rest"][0]["resource"].as_array().unwrap();
    let op_def = |rtype: &str| -> Option<String> {
        resources
            .iter()
            .find(|r| r["type"] == rtype)?
            .get("operation")?
            .as_array()?
            .iter()
            .find(|o| o["name"] == "export")
            .and_then(|o| o["definition"].as_str())
            .map(String::from)
    };
    assert_eq!(
        op_def("Patient").as_deref(),
        Some("http://hl7.org/fhir/uv/bulkdata/OperationDefinition/patient-export")
    );
    assert_eq!(
        op_def("Group").as_deref(),
        Some("http://hl7.org/fhir/uv/bulkdata/OperationDefinition/group-export")
    );
}

#[tokio::test]
async fn test_bulk_patient_and_group_export() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    create(&client, &base_url, "Patient", &json!({"resourceType": "Patient", "id": "p1"})).await;
    create(&client, &base_url, "Patient", &json!({"resourceType": "Patient", "id": "p2"})).await;
    create(
        &client,
        &base_url,
        "Observation",
        &json!({"resourceType": "Observation", "id": "o1", "status": "final",
                "code": {"text": "x"}, "subject": {"reference": "Patient/p1"}}),
    )
    .await;
    create(
        &client,
        &base_url,
        "Observation",
        &json!({"resourceType": "Observation", "id": "o2", "status": "final",
                "code": {"text": "y"}, "subject": {"reference": "Patient/p2"}}),
    )
    .await;
    // Organization is outside the Patient compartment.
    create(&client, &base_url, "Organization", &json!({"resourceType": "Organization", "name": "Acme"})).await;
    create(
        &client,
        &base_url,
        "Group",
        &json!({"resourceType": "Group", "id": "g1", "type": "person", "actual": true,
                "member": [{"entity": {"reference": "Patient/p1"}}]}),
    )
    .await;

    let types_of = |body: &str| -> Vec<String> {
        body.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["resourceType"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    };

    // Patient-level export excludes non-compartment resources (Organization).
    let body = client
        .get(format!("{}/Patient/$export", base_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let types = types_of(&body);
    assert!(types.contains(&"Patient".to_string()) && types.contains(&"Observation".to_string()));
    assert!(!types.contains(&"Organization".to_string()), "Organization is outside the Patient compartment");

    // Group export returns only the member patient's compartment.
    let body = client
        .get(format!("{}/Group/g1/$export", base_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let ids: Vec<String> = body
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["id"].as_str().unwrap().to_string())
        .collect();
    assert!(ids.contains(&"p1".to_string()) && ids.contains(&"o1".to_string()));
    assert!(!ids.contains(&"p2".to_string()) && !ids.contains(&"o2".to_string()), "non-member data excluded");

    // Unknown group -> 404.
    let resp = client.get(format!("{}/Group/nope/$export", base_url)).send().await.unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn test_bulk_export_sync_fallback_and_bad_format() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    create(&client, &base_url, "Patient", &json!({"resourceType": "Patient"})).await;

    // No Prefer header -> synchronous NDJSON.
    let resp = client.get(format!("{}/$export", base_url)).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()["content-type"],
        "application/fhir+ndjson"
    );

    // Unsupported _outputFormat is rejected.
    let resp = client
        .get(format!("{}/$export?_outputFormat=csv", base_url))
        .header("Prefer", "respond-async")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);

    // A malformed _since is rejected (it used to be ignored, exporting
    // everything), in both the sync and async paths.
    for prefer in [None, Some("respond-async")] {
        let mut req = client.get(format!("{}/$export?_since=yesterday", base_url));
        if let Some(p) = prefer {
            req = req.header("Prefer", p);
        }
        assert_eq!(req.send().await.unwrap().status(), 400);
    }

    // An unencoded `+09:00` offset still parses: a future cutoff exports nothing.
    let resp = client
        .get(format!("{}/$export?_since=2999-01-01T00:00:00+09:00", base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().trim().is_empty());
}

// Test RSA key (RS384) for SMART Backend Services: the private PEM signs the
// client assertion; the JWKS is registered with the server to verify it.
const SMART_TEST_PRIV_PEM: &str = "-----BEGIN PRIVATE KEY-----
MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQDa8PTmPplmNc/D
5nyVz/rEXB+kUYo6O3d3oj5sY0JxwD7JAYZ73TZgxj7VkDC4p/Gvphr9N0McJNje
HQ8YO4BhjLOTKKqWVyppGZLnzGFqeVRoMgPBCFdfvKvd4L605BKp2Ji+yuQzG0gg
Zheld577B+Blgn0EdBFj+ss9+BRX/oYzuCDdmXtLFnCkBcEX0tynYcJfIKIsN9nf
ebXkyRIoCrDSXBzpikvoYn3AGZw/NpYHNxiizWJTzZffhudU0++vJY000ceZzj5e
ZSPiemw2ap5cS4t62rJMNmxUDVXoItNPQyEQ/KZbsVCKfaqmCW73rFOLfP3gCMWt
I8C3LM29AgMBAAECggEABdMWOM/ehd0Vn2kQ1G15huLKhrUSn9T4KysaTQjg+iS6
pt9PBBmQ+kcb4dOZsDfrkpgxLJ5dPzDtwg702Viv5Ch5mIci7qf3/V7MTTVfPBVp
PPJjri16IZZj3h2+BRLyOimEesLsCj4GD7KXm3PQu23sttafW9B4q/e+k3H3nJWg
vynl80tP5BpEQK5t//gUw1rEqqMlqKQzYA+ECu6cfDqybLJ/Vf072XeeOFugpbRi
86llLKvTXsY6igXSiuylNcT9++R10Q3Z2RZn7dVxqg0Dq/0O8rUh3HNeMwRhOtXo
ir6oHRlnqu1asIHcxCOxElmKAd6tYttViETRJnm2cwKBgQD66qBkHqSThEF6CsnD
b8+LZ/63iKr/bJikje6ODMMTy3gmRx5Lp1R3N//RhSl1Bb4hftt5kX+es8OXPAM3
e27bL4QaAEhnZSCK7ikKHc+mJq1qIiz4o/jBcNFBU/c+PGwZz7fIWJ1J57Wn3cPr
3Gdf+X8ux3fiSfV2J/4K90HahwKBgQDfYH2x2ifBUcjMLAnlE7OgnodhQv67hUb1
2WDaZem9oexhFGSmPTUxmoMrGIdQp88i0GaoYbGabKI4ZcrRJMPW/SQ9QwH3g1r5
2ls59mNXNGuuGK56NMTuftujfft60tLvJHrZToEqoOj+hI9FW6mprGAKpKT4Hxwj
A+J5I5ASmwKBgBG1FyaZpwGmFrzXIBADxwDOkQJAydiGwGr0fT5XFjlCZbNF15R9
NY/ISuxtWlSg2B8jBbgZlYkMpKP6nzt+IX+kZc0z8egiEd7cGddV7T6Lgjd4O/Y8
FCUKoinbFBq3RuW3a//eiRMbIA29r8LoZf8260vQ1dwJXiI9hkcd1e7nAoGAVvVw
WVFtEpQtEFbAj15JGmk8mL+E/SlYQ5MZYkw0X29u3ygaOqEvWR0mnRtSajK5r3rj
y/8kLdLGoB/4gczHNKWdev/f/yQywXug8gKaD7PHi6HuIoLye0oFZTNBOEJkfVZ9
QKWQITE9IwAl6kFR3kzNorcPxcwOnw7/Flui1asCgYEAvoxDAQm0JYPHFuUaseSg
uLWo8sIgz41CDC3de0WijcIBnhfW5rLugsScL88RdKh5nRZCx+a4bK6SJCwkmTWk
H4PmuZYdT4hGcpoCrnEz3EkE+o1YbJyc9rr3JYwToTrPb2XxOawOxVb9O0/JBlaF
RBZvtZSgEHvY9JvTeEu+Pog=
-----END PRIVATE KEY-----";

const SMART_TEST_JWKS: &str = r#"{"keys":[{"kty":"RSA","alg":"RS384","use":"sig","kid":"test-key-1","n":"2vD05j6ZZjXPw-Z8lc_6xFwfpFGKOjt3d6I-bGNCccA-yQGGe902YMY-1ZAwuKfxr6Ya_TdDHCTY3h0PGDuAYYyzkyiqllcqaRmS58xhanlUaDIDwQhXX7yr3eC-tOQSqdiYvsrkMxtIIGYXpXee-wfgZYJ9BHQRY_rLPfgUV_6GM7gg3Zl7SxZwpAXBF9Lcp2HCXyCiLDfZ33m15MkSKAqw0lwc6YpL6GJ9wBmcPzaWBzcYos1iU82X34bnVNPvryWNNNHHmc4-XmUj4npsNmqeXEuLetqyTDZsVA1V6CLTT0MhEPymW7FQin2qpglu96xTi3z94AjFrSPAtyzNvQ","e":"AQAB"}]}"#;

#[tokio::test]
async fn test_smart_backend_services_token_flow() {
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
    use sazare_server::config::{BackendClient, JwtSettings, SmartSettings};

    let temp_dir = TempDir::new().unwrap();
    let mut config = ServerConfig::default();
    config.auth.enabled = true;
    config.auth.jwt = Some(JwtSettings {
        issuer: Some("https://sazare.test".into()),
        audience: None,
        secret: Some("backend-services-test-secret".into()),
        public_key_file: None,
        jwk_url: None,
    });
    config.auth.smart = Some(SmartSettings {
        // Written in a form not normal: discovery, the CapabilityStatement
        // and the aud compared use the normal form, https://sazare.test/token.
        token_endpoint: Some("HTTPS://Sazare.Test:443/token".into()),
        token_ttl_secs: Some(300),
        backend_clients: vec![BackendClient {
            client_id: "inferno-client".into(),
            jwks_url: None,
            jwks: Some(serde_json::from_str(SMART_TEST_JWKS).unwrap()),
            allowed_scopes: vec!["system/*.read".to_string()],
        }],
    });

    let state = Arc::new(AppState {
        store: SqliteStore::open(temp_dir.path().join("r.sqlite")).unwrap(),
        index: Mutex::new(SearchIndex::open(temp_dir.path().join("i.sqlite")).unwrap()),
        index_readers: sazare_server::Readers::new(sazare_store::IndexReaders::open(temp_dir.path().join("i.sqlite"), 2).unwrap()),
        index_file: std::sync::RwLock::new(temp_dir.path().join("i.sqlite")),
        write_gate: Default::default(),
        detached: Default::default(),
        rebuild: Default::default(),
        audit: Arc::new(Mutex::new(AuditLog::open(temp_dir.path().join("a.sqlite")).unwrap())),
        config,
        profile_registry: ProfileRegistry::new(),
        terminology_registry: TerminologyRegistry::new(),
        search_param_registry: SearchParamRegistry::new(),
        compartment_def: CompartmentDef::patient_compartment(),
        jwk_cache: tokio::sync::RwLock::new(sazare_server::auth::JwkCache::new()),
        app_names: Vec::new(),
        ws_registry: Arc::new(sazare_server::websocket::WsRegistry::new()),
        webhook: Arc::new(sazare_server::webhook::WebhookManager::new(Default::default())),
        export_jobs: Arc::new(sazare_server::bulk_export::ExportJobs::new()),
        // Started long ago: no assertion below could be from before.
        seen_jti: sazare_server::smart::SeenAssertions::started_at(0),
        resource_locks: Default::default(),
        unindexed: Default::default(),
    });
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap()
    });
    let base_url = format!("http://{}", addr);
    let client = reqwest::Client::new();

    // Auth is enabled: an unauthenticated request is rejected.
    let resp = client.get(format!("{}/Patient", base_url)).send().await.unwrap();
    assert_eq!(resp.status(), 401, "auth enabled rejects anonymous");

    // Build a client assertion signed with the client's private key.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let assertion_claims = json!({
        "iss": "inferno-client",
        "sub": "inferno-client",
        "aud": "https://sazare.test/token",
        "exp": now + 300,
        "iat": now,
        "jti": "unique-jti-1"
    });
    let mut header = Header::new(Algorithm::RS384);
    header.kid = Some("test-key-1".into());
    let assertion = encode(
        &header,
        &assertion_claims,
        &EncodingKey::from_rsa_pem(SMART_TEST_PRIV_PEM.as_bytes()).unwrap(),
    )
    .unwrap();

    // Exchange the assertion for an access token.
    let resp = client
        .post(format!("{}/token", base_url))
        .form(&[
            ("grant_type", "client_credentials"),
            ("client_assertion_type", "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"),
            ("client_assertion", &assertion),
            ("scope", "system/*.read"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "token exchange succeeds");
    let token_resp: Value = resp.json().await.unwrap();
    assert_eq!(token_resp["token_type"], "bearer");
    let access_token = token_resp["access_token"].as_str().unwrap();

    // The issued token authorizes a request.
    let resp = client
        .get(format!("{}/Patient", base_url))
        .bearer_auth(access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "issued bearer token is accepted");

    // Discovery says what /token does, nothing more: the endpoint the
    // exchange above used (the assertion's aud), client_credentials with a
    // signed assertion, the clients' scopes; no authorization endpoint, no
    // launch, no PKCE.
    let discovery: Value = client.get(format!("{}/.well-known/smart-configuration", base_url)).send().await.unwrap().json().await.unwrap();
    let mut keys: Vec<&str> = discovery.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["capabilities", "grant_types_supported", "scopes_supported", "token_endpoint",
        "token_endpoint_auth_methods_supported", "token_endpoint_auth_signing_alg_values_supported"], "{discovery}");
    assert_eq!(discovery["token_endpoint"], assertion_claims["aud"], "{discovery}");
    assert_eq!(discovery["grant_types_supported"], json!(["client_credentials"]));
    assert_eq!(discovery["token_endpoint_auth_methods_supported"], json!(["private_key_jwt"]));
    assert_eq!(discovery["scopes_supported"], json!(["system/*.read"]));
    // `permission-v2` is granular scopes (`?category=…`): evaluated for a
    // read and a search (granular_scopes_test.rs).
    assert_eq!(discovery["capabilities"], json!(["client-confidential-asymmetric", "permission-v1", "permission-v2"]));
    assert!(discovery["token_endpoint_auth_signing_alg_values_supported"].as_array().unwrap().contains(&json!("RS384")), "the alg used above: {discovery}");
    // The CapabilityStatement names no OAuth endpoint (`oauth-uris` needs an
    // authorization endpoint too, and there is none): it names the SMART
    // configuration above, where the token endpoint is.
    let caps: Value = client.get(format!("{}/metadata", base_url)).send().await.unwrap().json().await.unwrap();
    let security = &caps["rest"][0]["security"];
    assert!(security.get("extension").is_none(), "{security}");
    assert!(security["description"].as_str().unwrap().ends_with("/.well-known/smart-configuration"), "{security}");

    // An assertion without `aud` (made for no server in particular) is
    // refused: `aud` is required, not only compared when there.
    let mut no_aud = assertion_claims.clone();
    no_aud.as_object_mut().unwrap().remove("aud");
    no_aud["jti"] = json!("unique-jti-2");
    let unaddressed = encode(&header, &no_aud, &EncodingKey::from_rsa_pem(SMART_TEST_PRIV_PEM.as_bytes()).unwrap()).unwrap();
    let resp = client
        .post(format!("{}/token", base_url))
        .form(&[
            ("grant_type", "client_credentials"),
            ("client_assertion_type", "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"),
            ("client_assertion", &unaddressed),
            ("scope", "system/*.read"),
        ])
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let body: Value = resp.json().await.unwrap();
    assert!(status == 400 || status == 401, "an assertion without aud: {status} {body}");
    assert_eq!(body["error"], "invalid_client", "{body}");

    // Through 0.32.x the form configured is also accepted as the aud (0.32.0
    // published it); another form of the same URL is not. 0.33.0 accepts only
    // the normal form: this fails then, to remove the form configured from
    // smart::token_endpoint_audiences (and this case) or decide otherwise.
    assert!(env!("CARGO_PKG_VERSION").starts_with("0.32."), "0.33.0: accept the token endpoint's normal form only");
    for (aud, jti, want) in [("HTTPS://Sazare.Test:443/token", "unique-jti-3", 200), ("https://SAZARE.test/token", "unique-jti-4", 400)] {
        let mut claims = assertion_claims.clone();
        claims["aud"] = json!(aud);
        claims["jti"] = json!(jti);
        let signed = encode(&header, &claims, &EncodingKey::from_rsa_pem(SMART_TEST_PRIV_PEM.as_bytes()).unwrap()).unwrap();
        let resp = client
            .post(format!("{}/token", base_url))
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_assertion_type", "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"),
                ("client_assertion", &signed),
                ("scope", "system/*.read"),
            ])
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let body: Value = resp.json().await.unwrap();
        assert_eq!(status, want, "aud {aud}: {body}");
        if want == 400 {
            assert_eq!(body["error"], "invalid_client", "{body}");
            assert!(body["error_description"].as_str().unwrap().contains("InvalidAudience"), "refused for its aud: {body}");
        }
    }

    // A bad grant type is rejected.
    let resp = client
        .post(format!("{}/token", base_url))
        .form(&[("grant_type", "password")])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn test_health_check() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!("{}/health", base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["fhirVersion"], "4.0.1");
}

#[tokio::test]
async fn test_metadata() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!("{}/metadata", base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["resourceType"], "CapabilityStatement");
    assert_eq!(body["fhirVersion"], "4.0.1");
}

#[tokio::test]
async fn test_patient_crud_and_search() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // 1. POST /Patient — Create
    let patient = json!({
        "resourceType": "Patient",
        "name": [{"family": "Doe", "given": ["Jane"]}],
        "gender": "female"
    });

    let resp = client
        .post(format!("{}/Patient", base_url))
        .header("Content-Type", "application/fhir+json")
        .json(&patient)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201, "POST should return 201 Created");

    let created: Value = resp.json().await.unwrap();
    let id = created["id"].as_str().expect("Created resource should have id");
    assert_eq!(created["resourceType"], "Patient");
    assert_eq!(created["name"][0]["family"], "Doe");
    assert_eq!(created["meta"]["versionId"], "1");

    // 2. GET /Patient/{id} — Read
    let resp = client
        .get(format!("{}/Patient/{}", base_url, id))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "GET should return 200 OK");

    let read: Value = resp.json().await.unwrap();
    assert_eq!(read["id"], id);
    assert_eq!(read["name"][0]["family"], "Doe");
    assert_eq!(read["name"][0]["given"][0], "Jane");

    // 3. GET /Patient?family=Doe — Search
    let resp = client
        .get(format!("{}/Patient?family=Doe", base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "Search should return 200 OK");

    let bundle: Value = resp.json().await.unwrap();
    assert_eq!(bundle["resourceType"], "Bundle");
    assert_eq!(bundle["type"], "searchset");
    assert_eq!(bundle["total"], 1);
    assert_eq!(bundle["entry"][0]["resource"]["id"], id);

    // 4. PUT /Patient/{id} — Update
    let updated_patient = json!({
        "resourceType": "Patient",
        "id": id,
        "name": [{"family": "Doe", "given": ["Jane", "M"]}],
        "gender": "female"
    });

    let resp = client
        .put(format!("{}/Patient/{}", base_url, id))
        .header("Content-Type", "application/fhir+json")
        .json(&updated_patient)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "PUT should return 200 OK");

    let updated: Value = resp.json().await.unwrap();
    assert_eq!(updated["meta"]["versionId"], "2");
    assert_eq!(updated["name"][0]["given"][1], "M");

    // 5. GET /Patient/{id}/_history — History
    let resp = client
        .get(format!("{}/Patient/{}/_history", base_url, id))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "History should return 200 OK");

    let history: Value = resp.json().await.unwrap();
    assert_eq!(history["resourceType"], "Bundle");
    assert_eq!(history["type"], "history");
    assert!(history["total"].as_u64().unwrap() >= 1);

    // 6. DELETE /Patient/{id}
    let resp = client
        .delete(format!("{}/Patient/{}", base_url, id))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204, "DELETE should return 204 No Content");

    // 7. Verify deleted — GET should return 404
    let resp = client
        .get(format!("{}/Patient/{}", base_url, id))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 410, "GET after DELETE should return 410 Gone");
}

#[tokio::test]
async fn test_observation_create_and_search() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // Create an Observation
    let observation = json!({
        "resourceType": "Observation",
        "status": "final",
        "code": {
            "coding": [{
                "system": "http://loinc.org",
                "code": "85354-9",
                "display": "Blood pressure"
            }]
        },
        "subject": {
            "reference": "Patient/test-123"
        },
        "valueQuantity": {
            "value": 120,
            "unit": "mmHg"
        }
    });

    let resp = client
        .post(format!("{}/Observation", base_url))
        .json(&observation)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);

    let created: Value = resp.json().await.unwrap();
    let id = created["id"].as_str().unwrap();

    // Search by code
    let resp = client
        .get(format!("{}/Observation?code=85354-9", base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let bundle: Value = resp.json().await.unwrap();
    assert_eq!(bundle["total"], 1);
    assert_eq!(bundle["entry"][0]["resource"]["id"], id);
}

#[tokio::test]
async fn test_resource_not_found() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!("{}/Patient/nonexistent-id", base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["resourceType"], "OperationOutcome");
}

#[tokio::test]
async fn test_invalid_resource_rejected() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // Missing resourceType
    let invalid = json!({
        "name": [{"family": "Test"}]
    });

    let resp = client
        .post(format!("{}/Patient", base_url))
        .json(&invalid)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn test_bundle_transaction() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let bundle = json!({
        "resourceType": "Bundle",
        "type": "transaction",
        "entry": [
            {
                "fullUrl": "urn:uuid:patient-1",
                "resource": {
                    "resourceType": "Patient",
                    "name": [{"family": "Smith"}],
                    "gender": "female"
                },
                "request": {
                    "method": "POST",
                    "url": "Patient"
                }
            },
            {
                "fullUrl": "urn:uuid:obs-1",
                "resource": {
                    "resourceType": "Observation",
                    "status": "final",
                    "code": {"coding": [{"system": "http://loinc.org", "code": "29463-7"}]},
                    "subject": {"reference": "urn:uuid:patient-1"}
                },
                "request": {
                    "method": "POST",
                    "url": "Observation"
                }
            }
        ]
    });

    let resp = client
        .post(&base_url)
        .json(&bundle)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let result: Value = resp.json().await.unwrap();
    assert_eq!(result["resourceType"], "Bundle");
    assert_eq!(result["type"], "transaction-response");

    let entries = result["entry"].as_array().unwrap();
    assert_eq!(entries.len(), 2);

    // First entry should be 201 Created
    assert!(entries[0]["response"]["status"].as_str().unwrap().contains("201"));
    // Second entry should be 201 Created
    assert!(entries[1]["response"]["status"].as_str().unwrap().contains("201"));
}

/// Helper: POST a resource and return its server-assigned id.
/// Create a resource: POST, or PUT to its id when the body names one (a
/// POST ignores a body's id).
async fn create(client: &reqwest::Client, base_url: &str, type_: &str, body: &Value) -> String {
    let resp = match body["id"].as_str() {
        Some(id) => client.put(format!("{base_url}/{type_}/{id}")).json(body).send().await.unwrap(),
        None => client.post(format!("{}/{}", base_url, type_)).json(body).send().await.unwrap(),
    };
    assert_eq!(resp.status(), 201, "create {} should 201", type_);
    let created: Value = resp.json().await.unwrap();
    created["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn test_demo_loads_sample_data() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // Load the curated sample dataset.
    let resp = client.post(format!("{base_url}/$demo")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    // Every demo resource must be valid (no load errors) and several must load.
    assert_eq!(body["errors"].as_array().unwrap().len(), 0, "demo data should be valid: {body}");
    assert!(body["loaded"].as_u64().unwrap() >= 5, "expected several demo resources, got {body}");

    // The sample patients are now searchable.
    let bundle: Value = client
        .get(format!("{base_url}/Patient"))
        .send().await.unwrap().json().await.unwrap();
    assert!(bundle["total"].as_u64().unwrap() >= 2, "demo patients should be searchable");

    // Idempotent: loading again doesn't error or duplicate.
    let resp2 = client.post(format!("{base_url}/$demo")).send().await.unwrap();
    assert_eq!(resp2.status(), 200);
    let bundle2: Value = client
        .get(format!("{base_url}/Patient"))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(
        bundle["total"], bundle2["total"],
        "re-running $demo must not duplicate resources"
    );
}

#[tokio::test]
async fn test_demo_cohort_loads_and_is_searchable() {
    // Guards the curated demo cohort (examples/demo/cohort.json): it must stay
    // base-R4-valid (every entry commits) and the "aha" queries it's designed
    // for must return the right sets. A regression in US Core embedding or the
    // validators that broke plain loading would trip this.
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let cohort_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo/cohort.json");
    let cohort = std::fs::read_to_string(cohort_path).expect("cohort.json should exist");

    let resp = client
        .post(format!("{base_url}/"))
        .header("Content-Type", "application/json")
        .body(cohort)
        .send().await.unwrap();
    assert_eq!(resp.status(), 200, "transaction bundle should succeed");
    let body: Value = resp.json().await.unwrap();
    let entries = body["entry"].as_array().unwrap();
    for e in entries {
        let status = e["response"]["status"].as_str().unwrap_or("");
        assert!(status.starts_with('2'), "every cohort entry must commit, got {status}: {e}");
    }

    // Five legible patients.
    let patients: Value = client
        .get(format!("{base_url}/Patient"))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(patients["total"].as_u64().unwrap(), 5, "expected 5 demo patients");

    // Reverse chain: only Ann Davis has an HbA1c (LOINC 4548-4).
    let has: Value = client
        .get(format!("{base_url}/Patient?_has:Observation:patient:code=4548-4"))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(has["total"].as_u64().unwrap(), 1, "_has HbA1c should match one patient");
    assert_eq!(has["entry"][0]["resource"]["id"], "demo-ann-davis");

    // $everything returns Ann's whole chart (patient + condition + obs + med + enc).
    let everything: Value = client
        .get(format!("{base_url}/Patient/demo-ann-davis/$everything"))
        .send().await.unwrap().json().await.unwrap();
    assert!(
        everything["total"].as_u64().unwrap() >= 6,
        "$everything should pull Ann's chart, got {}",
        everything["total"]
    );
}

#[tokio::test]
async fn test_post_ignores_the_body_id() {
    // R4: a create's body id is ignored; the server assigns one (PUT chooses).
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    let mut ids = std::collections::HashSet::new();
    for family in ["One", "Two"] {
        let body = json!({"resourceType": "Patient", "id": "fixed-1", "name": [{"family": family}]});
        let r = client.post(format!("{base_url}/Patient")).json(&body).send().await.unwrap();
        assert_eq!(r.status(), 201);
        let got: Value = r.json().await.unwrap();
        let id = got["id"].as_str().unwrap().to_string();
        assert_ne!(id, "fixed-1");
        ids.insert(id);
    }
    assert_eq!(ids.len(), 2, "each create is a new resource");
    assert_eq!(client.get(format!("{base_url}/Patient/fixed-1")).send().await.unwrap().status(), 404);
}

#[tokio::test]
async fn test_repeated_date_params_are_anded() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // Two Observations on different dates.
    create(&client, &base_url, "Observation", &json!({
        "resourceType": "Observation", "status": "final",
        "code": {"coding": [{"code": "x"}]},
        "effectiveDateTime": "2024-06-15"
    })).await;
    create(&client, &base_url, "Observation", &json!({
        "resourceType": "Observation", "status": "final",
        "code": {"coding": [{"code": "x"}]},
        "effectiveDateTime": "2023-01-01"
    })).await;

    // A bounded range (AND of two date params) must return only the 2024 one.
    let bundle: Value = client
        .get(format!("{base_url}/Observation?date=ge2024-01-01&date=le2024-12-31"))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(bundle["total"], 1, "repeated date params must AND, not last-wins");
}

/// `_profile` is a uri: the text as written, a version with it (`url|1.0`
/// was read as a token's `system|code`). A Period with only an end is open
/// before it: found by `lt`, and by `ge` a date before its end.
#[tokio::test]
async fn test_profile_with_version_and_period_with_only_an_end() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    let p = "http://example.org/StructureDefinition/sc-p";
    for (id, profile) in [("versioned", format!("{p}|1.0")), ("plain", p.to_string())] {
        create(&client, &base_url, "Patient", &json!({"resourceType": "Patient", "id": id, "meta": {"profile": [profile]}})).await;
    }
    create(&client, &base_url, "Encounter", &json!({"resourceType": "Encounter", "id": "ended", "status": "finished",
        "class": {"code": "AMB"}, "period": {"end": "2013-04-14"}})).await;
    let ids = |query: String| {
        let client = client.clone();
        let base_url = base_url.clone();
        async move {
            let bundle: Value = client.get(format!("{base_url}/{query}")).send().await.unwrap().json().await.unwrap();
            let mut ids: Vec<String> = bundle["entry"].as_array().into_iter().flatten()
                .map(|e| e["resource"]["id"].as_str().unwrap().to_string()).collect();
            ids.sort();
            ids
        }
    };
    assert_eq!(ids(format!("Patient?_profile={p}%7C1.0")).await, ["versioned"]);
    assert_eq!(ids(format!("Patient?_profile={p}")).await, ["plain"]);
    assert_eq!(ids("Encounter?date=ge2013-01-01".into()).await, ["ended"]);
    assert_eq!(ids("Encounter?date=lt1900-01-01".into()).await, ["ended"]);
    assert_eq!(ids("Encounter?date=gt2013-04-14".into()).await, Vec::<String>::new());
}

#[tokio::test]
async fn test_if_match_conflict_is_412() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    let id = create(&client, &base_url, "Patient", &json!({"resourceType": "Patient", "name": [{"family": "M"}]})).await;

    // Update with a stale If-Match version → 412 Precondition Failed.
    let r = client
        .put(format!("{base_url}/Patient/{id}"))
        .header("If-Match", "W/\"99\"")
        .json(&json!({"resourceType": "Patient", "id": id, "name": [{"family": "M2"}]}))
        .send().await.unwrap();
    assert_eq!(r.status(), 412, "stale If-Match must be 412");
}

#[tokio::test]
async fn test_conditional_create_if_none_exist() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let patient = json!({"resourceType": "Patient", "name": [{"family": "Unique"}]});
    let id = create(&client, &base_url, "Patient", &patient).await;

    // Conditional create with a matching criterion must NOT create a duplicate;
    // it returns the existing resource (200).
    let resp = client
        .post(format!("{}/Patient", base_url))
        .header("If-None-Exist", "family=Unique")
        .json(&patient)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "matching If-None-Exist should return existing (200)");
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["id"], id, "should return the existing resource, not a new one");

    // Only one Patient should exist.
    let resp = client
        .get(format!("{}/Patient?family=Unique", base_url))
        .send()
        .await
        .unwrap();
    let bundle: Value = resp.json().await.unwrap();
    assert_eq!(bundle["total"], 1, "no duplicate should be created");
}

#[tokio::test]
async fn test_conditional_update() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // 0 matches -> conditional update creates a new resource (201).
    let resp = client
        .put(format!("{}/Patient?family=Cond", base_url))
        .json(&json!({"resourceType": "Patient", "name": [{"family": "Cond"}], "gender": "male"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201, "conditional update with no match should create");
    let created: Value = resp.json().await.unwrap();
    let id = created["id"].as_str().unwrap().to_string();

    // 1 match -> conditional update updates the existing resource (200).
    let resp = client
        .put(format!("{}/Patient?family=Cond", base_url))
        .json(&json!({"resourceType": "Patient", "name": [{"family": "Cond"}], "gender": "female"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "conditional update with one match should update");
    let updated: Value = resp.json().await.unwrap();
    assert_eq!(updated["id"], id, "should update the same resource");
    assert_eq!(updated["gender"], "female");
    assert_eq!(created["meta"]["versionId"], "1", "a conditional update that creates makes version 1");
    assert_eq!(updated["meta"]["versionId"], "2");

    // Deleted, then 0 matches with the body naming the deleted id: created
    // again under it (201), its versions going on from the deleted one's
    // (history keeps every version; none is reused).
    let resp = client.delete(format!("{}/Patient/{}", base_url, id)).send().await.unwrap();
    assert!(resp.status().is_success());
    let history: Value =
        client.get(format!("{}/Patient/{}/_history", base_url, id)).send().await.unwrap().json().await.unwrap();
    let versions_before = history["total"].as_u64().unwrap();
    assert_eq!(versions_before, 3, "made, updated, deleted: {history}");
    let resp = client
        .put(format!("{}/Patient?family=Cond", base_url))
        .json(&json!({"resourceType": "Patient", "id": id, "name": [{"family": "Cond"}], "gender": "other"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201, "0 matches, the body naming a deleted id: created again under it");
    let again: Value = resp.json().await.unwrap();
    assert_eq!(again["id"], id);
    assert_eq!(again["meta"]["versionId"], (versions_before + 1).to_string(), "versions go on after the delete's: {history}");
    let history: Value =
        client.get(format!("{}/Patient/{}/_history", base_url, id)).send().await.unwrap().json().await.unwrap();
    assert_eq!(history["total"].as_u64().unwrap(), versions_before + 1);
    let read: Value = client.get(format!("{}/Patient/{}", base_url, id)).send().await.unwrap().json().await.unwrap();
    assert_eq!(read["gender"], "other");
}

#[tokio::test]
async fn test_conditional_delete() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let id = create(
        &client,
        &base_url,
        "Patient",
        &json!({"resourceType": "Patient", "name": [{"family": "DelMe"}]}),
    )
    .await;

    let resp = client
        .delete(format!("{}/Patient?family=DelMe", base_url))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "conditional delete should succeed");

    // Resource is gone.
    let resp = client
        .get(format!("{}/Patient/{}", base_url, id))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 410, "deleted resource should be 410 Gone");
}

#[tokio::test]
async fn test_bulk_export_import_roundtrip() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    create(&client, &base_url, "Patient", &json!({"resourceType": "Patient", "name": [{"family": "Exp1"}]})).await;
    create(&client, &base_url, "Patient", &json!({"resourceType": "Patient", "name": [{"family": "Exp2"}]})).await;

    // $export -> NDJSON
    let resp = client
        .get(format!("{}/$export?_type=Patient", base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "$export should return 200");
    let ndjson = resp.text().await.unwrap();
    let lines: Vec<&str> = ndjson.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 2, "two Patients should be exported");
    for line in &lines {
        let v: Value = serde_json::from_str(line).expect("each line is a JSON resource");
        assert_eq!(v["resourceType"], "Patient");
    }

    // $import the same NDJSON into a fresh server, then verify it lands.
    let (base2, _dir2) = start_test_server().await;
    let resp = client
        .post(format!("{}/$import", base2))
        .header("Content-Type", "application/fhir+ndjson")
        .body(ndjson)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "$import should return 200");

    let resp = client
        .get(format!("{}/Patient?family=Exp1", base2))
        .send()
        .await
        .unwrap();
    let bundle: Value = resp.json().await.unwrap();
    assert_eq!(bundle["total"], 1, "imported Patient should be searchable");
}

#[tokio::test]
async fn test_search_include_and_revinclude() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let pid = create(
        &client,
        &base_url,
        "Patient",
        &json!({"resourceType": "Patient", "name": [{"family": "Incl"}]}),
    )
    .await;
    create(
        &client,
        &base_url,
        "Observation",
        &json!({
            "resourceType": "Observation",
            "status": "final",
            "code": {"coding": [{"system": "http://loinc.org", "code": "1234-5"}]},
            "subject": {"reference": format!("Patient/{}", pid)}
        }),
    )
    .await;

    // _include: searching Observations pulls in the referenced Patient.
    let resp = client
        .get(format!("{}/Observation?code=1234-5&_include=Observation:subject", base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let bundle: Value = resp.json().await.unwrap();
    let types: Vec<&str> = bundle["entry"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["resource"]["resourceType"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"Observation"), "_include result has the Observation");
    assert!(types.contains(&"Patient"), "_include should pull in the referenced Patient");

    // _revinclude: searching the Patient pulls in Observations referencing it.
    let resp = client
        .get(format!("{}/Patient?family=Incl&_revinclude=Observation:subject", base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let bundle: Value = resp.json().await.unwrap();
    let types: Vec<&str> = bundle["entry"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["resource"]["resourceType"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"Patient"), "_revinclude result has the Patient");
    assert!(types.contains(&"Observation"), "_revinclude should pull in the referencing Observation");
}

#[tokio::test]
async fn test_websocket_subscription_ping() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // Create a websocket-channel Subscription (no endpoint needed).
    let sub_id = create(
        &client,
        &base_url,
        "Subscription",
        &json!({
            "resourceType": "Subscription",
            "status": "active",
            "reason": "test",
            "criteria": "Observation?status=final",
            "channel": {"type": "websocket"}
        }),
    )
    .await;

    // Connect and bind to the subscription.
    let ws_url = format!("{}/ws", base_url.replace("http://", "ws://"));
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    ws.send(Message::text(format!("bind {sub_id}"))).await.unwrap();

    // Helper: read the next non-empty text frame, with a timeout.
    async fn next_text(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> String {
        let fut = async {
            while let Some(Ok(msg)) = ws.next().await {
                if let Ok(t) = msg.to_text()
                    && !t.is_empty()
                {
                    return t.to_string();
                }
            }
            String::new()
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), fut)
            .await
            .expect("timed out waiting for ws frame")
    }

    assert_eq!(next_text(&mut ws).await, format!("bound {sub_id}"));

    // Binding to an id that isn't a websocket Subscription is refused.
    ws.send(Message::text("bind no-such-subscription")).await.unwrap();
    assert!(next_text(&mut ws).await.starts_with("error no-such-subscription"));

    // A create that doesn't match the criteria sends nothing...
    create(
        &client,
        &base_url,
        "Observation",
        &json!({
            "resourceType": "Observation",
            "status": "preliminary",
            "code": {"coding": [{"system": "http://loinc.org", "code": "9999-9"}]}
        }),
    )
    .await;

    // ...a matching create triggers a ping.
    create(
        &client,
        &base_url,
        "Observation",
        &json!({
            "resourceType": "Observation",
            "status": "final",
            "code": {"coding": [{"system": "http://loinc.org", "code": "9999-9"}]}
        }),
    )
    .await;

    assert_eq!(
        next_text(&mut ws).await,
        format!("ping {sub_id}"),
        "matching create should ping the bound websocket client"
    );
    // Exactly one ping: the non-matching create didn't produce one.
    let extra = tokio::time::timeout(std::time::Duration::from_millis(500), ws.next()).await;
    assert!(extra.is_err(), "unexpected frame: {extra:?}");

    // A conditional update notifies too: creating (no match) and updating (one).
    let obs = json!({
        "resourceType": "Observation",
        "status": "final",
        "code": {"coding": [{"system": "http://loinc.org", "code": "1111-1"}]}
    });
    for want in [201, 200] {
        let r = client
            .put(format!("{base_url}/Observation?code=http://loinc.org|1111-1"))
            .header("Content-Type", "application/fhir+json")
            .body(obs.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), want);
        if want == 201 {
            assert!(r.headers().contains_key("location"), "a create has a Location");
        }
        assert_eq!(next_text(&mut ws).await, format!("ping {sub_id}"), "conditional update ({want})");
    }
}

#[tokio::test]
async fn test_search_multi_level_chain() {
    // Condition -> encounter -> Encounter -> subject -> Patient.name
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let pid = create(
        &client,
        &base_url,
        "Patient",
        &json!({"resourceType": "Patient", "name": [{"family": "Zelda"}]}),
    )
    .await;
    let eid = create(
        &client,
        &base_url,
        "Encounter",
        &json!({
            "resourceType": "Encounter",
            "status": "finished",
            "class": {"code": "AMB"},
            "subject": {"reference": format!("Patient/{}", pid)}
        }),
    )
    .await;
    create(
        &client,
        &base_url,
        "Condition",
        &json!({
            "resourceType": "Condition",
            "subject": {"reference": format!("Patient/{}", pid)},
            "encounter": {"reference": format!("Encounter/{}", eid)}
        }),
    )
    .await;

    let total = |bundle: &Value| bundle["entry"].as_array().map(|a| a.len()).unwrap_or(0);

    // Two-level chain resolves through Encounter to the Patient's name.
    let resp = client
        .get(format!(
            "{}/Condition?encounter:Encounter.subject:Patient.name=Zelda",
            base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let bundle: Value = resp.json().await.unwrap();
    assert_eq!(total(&bundle), 1, "multi-level chain should match the Condition");

    // Negative control: a name that doesn't exist matches nothing.
    let resp = client
        .get(format!(
            "{}/Condition?encounter:Encounter.subject:Patient.name=Nobody",
            base_url
        ))
        .send()
        .await
        .unwrap();
    let bundle: Value = resp.json().await.unwrap();
    assert_eq!(total(&bundle), 0, "non-matching terminal value yields nothing");

    // One-level chains still work.
    let resp = client
        .get(format!("{}/Condition?subject:Patient.name=Zelda", base_url))
        .send()
        .await
        .unwrap();
    let bundle: Value = resp.json().await.unwrap();
    assert_eq!(total(&bundle), 1, "single-level chain still works");
}

#[tokio::test]
async fn test_search_include_choice_type_medication_reference() {
    // Regression: `_include=MedicationRequest:medication` must resolve the
    // choice-type `medicationReference` element (not a bare `medication` field).
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let med_id = create(
        &client,
        &base_url,
        "Medication",
        &json!({
            "resourceType": "Medication",
            "code": {"coding": [{"system": "http://www.nlm.nih.gov/research/umls/rxnorm", "code": "860975"}]}
        }),
    )
    .await;
    create(
        &client,
        &base_url,
        "MedicationRequest",
        &json!({
            "resourceType": "MedicationRequest",
            "status": "active",
            "intent": "order",
            "medicationReference": {"reference": format!("Medication/{}", med_id)},
            "subject": {"reference": "Patient/example"}
        }),
    )
    .await;

    let resp = client
        .get(format!(
            "{}/MedicationRequest?_include=MedicationRequest:medication",
            base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let bundle: Value = resp.json().await.unwrap();
    let types: Vec<&str> = bundle["entry"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["resource"]["resourceType"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"MedicationRequest"), "result has the MedicationRequest");
    assert!(
        types.contains(&"Medication"),
        "_include should resolve the choice-type medicationReference and pull in the Medication, got {types:?}"
    );
}

#[tokio::test]
async fn test_json_patch() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let id = create(
        &client,
        &base_url,
        "Patient",
        &json!({"resourceType": "Patient", "name": [{"family": "Patch"}], "gender": "male"}),
    )
    .await;

    let patch = json!([{"op": "replace", "path": "/gender", "value": "female"}]);
    let resp = client
        .patch(format!("{}/Patient/{}", base_url, id))
        .header("Content-Type", "application/json-patch+json")
        .json(&patch)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "PATCH should return 200");

    let resp = client
        .get(format!("{}/Patient/{}", base_url, id))
        .send()
        .await
        .unwrap();
    let read: Value = resp.json().await.unwrap();
    assert_eq!(read["gender"], "female", "patch should have applied");
}

#[tokio::test]
async fn test_patient_everything() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let pid = create(
        &client,
        &base_url,
        "Patient",
        &json!({"resourceType": "Patient", "name": [{"family": "Every"}]}),
    )
    .await;
    create(
        &client,
        &base_url,
        "Observation",
        &json!({
            "resourceType": "Observation",
            "status": "final",
            "code": {"coding": [{"system": "http://loinc.org", "code": "9999-9"}]},
            "subject": {"reference": format!("Patient/{}", pid)}
        }),
    )
    .await;

    let resp = client
        .get(format!("{}/Patient/{}/$everything", base_url, pid))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "$everything should return 200");
    let bundle: Value = resp.json().await.unwrap();
    assert_eq!(bundle["resourceType"], "Bundle");
    let types: Vec<&str> = bundle["entry"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["resource"]["resourceType"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"Patient"), "$everything includes the Patient");
    assert!(types.contains(&"Observation"), "$everything includes compartment members");
}

#[tokio::test]
async fn test_vread_specific_version() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    let id = create(
        &client,
        &base_url,
        "Patient",
        &json!({"resourceType": "Patient", "name": [{"family": "Ver"}], "gender": "male"}),
    )
    .await;

    // Update -> version 2
    client
        .put(format!("{}/Patient/{}", base_url, id))
        .json(&json!({"resourceType": "Patient", "name": [{"family": "Ver"}], "gender": "female"}))
        .send()
        .await
        .unwrap();

    // vread version 1 still has the original value.
    let resp = client
        .get(format!("{}/Patient/{}/_history/1", base_url, id))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "vread of v1 should return 200");
    let v1: Value = resp.json().await.unwrap();
    assert_eq!(v1["meta"]["versionId"], "1");
    assert_eq!(v1["gender"], "male", "v1 should retain the original value");
}

#[tokio::test]
async fn test_bundle_batch() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // Pre-create a resource so the batch can read it.
    let id = create(
        &client,
        &base_url,
        "Patient",
        &json!({"resourceType": "Patient", "name": [{"family": "Batch"}]}),
    )
    .await;

    // Mixed batch: a GET hit, a GET miss, and a POST — entries are independent,
    // so each resolves on its own and the bundle as a whole returns 200.
    let bundle = json!({
        "resourceType": "Bundle",
        "type": "batch",
        "entry": [
            { "request": {"method": "GET", "url": format!("Patient/{}", id)} },
            { "request": {"method": "GET", "url": "Patient/does-not-exist"} },
            {
                "resource": {"resourceType": "Patient", "name": [{"family": "BatchNew"}]},
                "request": {"method": "POST", "url": "Patient"}
            }
        ]
    });

    let resp = client.post(&base_url).json(&bundle).send().await.unwrap();
    assert_eq!(resp.status(), 200, "batch itself returns 200 even with a failing entry");
    let result: Value = resp.json().await.unwrap();
    assert_eq!(result["type"], "batch-response");
    let entries = result["entry"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    // GET hit: 200 with the resource body.
    assert!(entries[0]["response"]["status"].as_str().unwrap().contains("200"));
    assert_eq!(entries[0]["resource"]["id"], id);
    // GET miss: 404, independently of the others.
    assert!(entries[1]["response"]["status"].as_str().unwrap().contains("404"));
    // POST still creates.
    assert!(entries[2]["response"]["status"].as_str().unwrap().contains("201"));
}

#[tokio::test]
async fn test_search_by_profile() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    let jp_patient = "http://jpfhir.jp/fhir/core/StructureDefinition/JP_Patient";

    let pid = create(&client, &base_url, "Patient", &json!({
        "resourceType": "Patient",
        "meta": {"profile": [jp_patient]},
        "identifier": [{"system": "urn:oid:1.2.392.100495.20.3.51.1", "value": "1"}],
        "name": [{"family": "見本"}]
    })).await;
    // A non-JP patient that must not match.
    create(&client, &base_url, "Patient", &json!({"resourceType": "Patient", "name": [{"family": "Doe"}]})).await;

    let resp = client
        .get(format!("{}/Patient", base_url))
        .query(&[("_profile", jp_patient)])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let bundle: Value = resp.json().await.unwrap();
    assert_eq!(bundle["total"], 1, "_profile search should return only the JP_Patient");
    assert_eq!(bundle["entry"][0]["resource"]["id"], pid);
}

#[tokio::test]
async fn test_metadata_mode_terminology() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // Default and ?mode=full return a CapabilityStatement.
    for url in [format!("{base_url}/metadata"), format!("{base_url}/metadata?mode=full")] {
        let body: Value = client.get(&url).send().await.unwrap().json().await.unwrap();
        assert_eq!(body["resourceType"], "CapabilityStatement", "{url}");
    }

    // ?mode=terminology returns a *different* resource type.
    let term: Value = client
        .get(format!("{base_url}/metadata?mode=terminology"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(term["resourceType"], "TerminologyCapabilities");
    assert_eq!(term["kind"], "instance");
    assert_eq!(term["status"], "active");
    assert!(term["date"].is_string());
    // Not a terminology server: no operations are declared.
    assert!(term.get("validateCode").is_none());
    assert!(term.get("expansion").is_none());
}

/// Bodies above axum's 2MB extractor default must be accepted up to the
/// configured `server.max_request_mb` (default 64MB), and rejected with 413
/// beyond it.
#[tokio::test]
async fn test_large_request_bodies() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();

    // ~5MB NDJSON $import: 5000 Patients padded with a long text narrative.
    let pad = "x".repeat(1000);
    let ndjson: String = (0..5000)
        .map(|i| {
            json!({"resourceType": "Patient", "id": format!("big{i}"),
                   "name": [{"family": format!("Big{i}")}],
                   "text": {"status": "generated", "div": format!("<div xmlns=\"http://www.w3.org/1999/xhtml\">{pad}</div>")}})
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(ndjson.len() > 4 * 1024 * 1024);
    let resp = client
        .post(format!("{}/$import", base_url))
        .header("Content-Type", "application/fhir+ndjson")
        .body(ndjson)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "5MB $import should be accepted");
    let resp = client
        .get(format!("{}/Patient?_summary=count", base_url))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["total"], 5000);

    // Beyond the limit → 413.
    let huge = "x".repeat(65 * 1024 * 1024);
    let resp = client
        .post(format!("{}/$import", base_url))
        .header("Content-Type", "application/fhir+ndjson")
        .body(huge)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 413, "bodies over max_request_mb are rejected");
}

#[tokio::test]
async fn test_sort_and_default_page_size() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    for (family, birth) in [("Silva", "1990-03-01"), ("Abbott", "1960-07-07"), ("Taylor", "1975-12-31")] {
        create(&client, &base_url, "Patient", &json!({
            "resourceType": "Patient", "name": [{"family": family}], "birthDate": birth
        }))
        .await;
    }
    let families = |b: &Value| -> Vec<String> {
        b["entry"].as_array().unwrap().iter()
            .map(|e| e["resource"]["name"][0]["family"].as_str().unwrap().to_string())
            .collect()
    };
    let get = |q: &str| {
        let url = format!("{}/Patient?{}", base_url, q);
        let client = client.clone();
        async move { client.get(url).send().await.unwrap() }
    };

    let b: Value = get("_sort=-birthdate").await.json().await.unwrap();
    assert_eq!(families(&b), vec!["Silva", "Taylor", "Abbott"]);
    let b: Value = get("_sort=family").await.json().await.unwrap();
    assert_eq!(families(&b), vec!["Abbott", "Silva", "Taylor"]);
    // The page boundary follows the sort order, and links keep _sort.
    let b: Value = get("_sort=birthdate&_count=1&_offset=1").await.json().await.unwrap();
    assert_eq!(families(&b), vec!["Taylor"]);
    let next = b["link"].as_array().unwrap().iter()
        .find(|l| l["relation"] == "next").unwrap()["url"].as_str().unwrap().to_string();
    assert!(next.contains("_sort=birthdate") && next.contains("_offset=2"), "{next}");

    // Unknown sort key is a 400, not a silently unsorted result.
    assert_eq!(get("_sort=nope").await.status(), 400);

    // Without _count, the advertised default page size (100) is applied.
    let ndjson: String = (0..120)
        .map(|i| format!("{{\"resourceType\":\"Patient\",\"id\":\"bulk{i:03}\"}}\n"))
        .collect();
    let resp = client.post(format!("{}/$import", base_url))
        .header("Content-Type", "application/fhir+ndjson")
        .body(ndjson).send().await.unwrap();
    assert!(resp.status().is_success());
    let b: Value = get("").await.json().await.unwrap();
    assert_eq!(b["total"], 123);
    assert_eq!(b["entry"].as_array().unwrap().len(), 100);
    assert!(b["link"].as_array().unwrap().iter().any(|l| l["relation"] == "next"));
    // _count is capped.
    let b: Value = get("_count=5000").await.json().await.unwrap();
    assert_eq!(b["entry"].as_array().unwrap().len(), 123);
    // _count=0: total only, no endless next link.
    let b: Value = get("_count=0").await.json().await.unwrap();
    assert_eq!(b["total"], 123);
    assert!(!b["link"].as_array().unwrap().iter().any(|l| l["relation"] == "next"));
}

#[tokio::test]
async fn test_full_text_search_and_total_none() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    create(&client, &base_url, "Condition", &json!({
        "resourceType": "Condition",
        "subject": {"reference": "Patient/p1"},
        "code": {"coding": [{"system": "http://hl7.org/fhir/sid/icd-10", "code": "E11"}], "text": "2型糖尿病"},
        "text": {"status": "generated",
                 "div": "<div xmlns=\"http://www.w3.org/1999/xhtml\">外来: HbA1c 8.2%</div>"}
    }))
    .await;
    // Imported resources are indexed too (batched writes).
    let ndjson = "{\"resourceType\":\"Condition\",\"id\":\"c2\",\"subject\":{\"reference\":\"Patient/p2\"},\"code\":{\"text\":\"Essential hypertension\"}}\n";
    let resp = client.post(format!("{}/$import", base_url))
        .header("Content-Type", "application/fhir+ndjson").body(ndjson).send().await.unwrap();
    assert!(resp.status().is_success());

    let total = |q: &'static str| {
        let client = client.clone();
        let url = format!("{}/Condition?{}", base_url, q);
        async move {
            let b: Value = client.get(url).send().await.unwrap().json().await.unwrap();
            b["total"].as_u64().unwrap()
        }
    };
    assert_eq!(total("_content=%E7%B3%96%E5%B0%BF%E7%97%85").await, 1); // 糖尿病
    assert_eq!(total("_content=E11").await, 1);
    assert_eq!(total("_content=HYPERTENSION").await, 1);
    assert_eq!(total("_content=essential%20hypertension").await, 1);
    assert_eq!(total("_content=hypertension%20diabetes").await, 0);
    assert_eq!(total("_content=hypertension,E11").await, 2); // comma = OR
    assert_eq!(total("_text=%E5%A4%96%E6%9D%A5").await, 1); // 外来 (two characters)
    assert_eq!(total("_text=E11").await, 0); // _text is the narrative only

    // Updates replace the text; deletes remove it.
    let resp = client.put(format!("{}/Condition/c2", base_url))
        .header("Content-Type", "application/fhir+json")
        .json(&json!({"resourceType": "Condition", "id": "c2", "subject": {"reference": "Patient/p2"}, "code": {"text": "Asthma"}}))
        .send().await.unwrap();
    assert!(resp.status().is_success());
    assert_eq!(total("_content=hypertension").await, 0);
    assert_eq!(total("_content=asthma").await, 1);
    client.delete(format!("{}/Condition/c2", base_url)).send().await.unwrap();
    assert_eq!(total("_content=asthma").await, 0);

    // _total=none leaves Bundle.total out.
    let b: Value = client.get(format!("{}/Condition?_total=none", base_url)).send().await.unwrap().json().await.unwrap();
    assert!(b.get("total").is_none());
    assert_eq!(b["entry"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn test_chain_depth_limit_is_a_400() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    let deep = "subject:Patient.organization:Organization.partof:Organization.partof:Organization.partof:Organization.name=x";
    let resp = client.get(format!("{}/Observation?{}", base_url, deep)).send().await.unwrap();
    assert_eq!(resp.status(), 400);
    let body: Value = resp.json().await.unwrap();
    assert!(body.to_string().contains("at most 4"), "{body}");
}

#[tokio::test]
async fn test_revinclude_through_standard_reference_params() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    let put = |path: &str, body: Value| {
        let client = client.clone();
        let url = format!("{}/{}", base_url, path);
        async move {
            client.put(url).header("Content-Type", "application/fhir+json").body(body.to_string()).send().await.unwrap()
        }
    };
    put("Practitioner/dr1", json!({"resourceType": "Practitioner", "id": "dr1"})).await;
    put("Medication/med1", json!({"resourceType": "Medication", "id": "med1"})).await;
    put("Observation/o1", json!({"resourceType": "Observation", "id": "o1", "status": "final",
        "code": {"text": "x"}, "performer": [{"reference": "Practitioner/dr1"}]})).await;
    put("MedicationRequest/mr1", json!({"resourceType": "MedicationRequest", "id": "mr1", "status": "active",
        "intent": "order", "subject": {"reference": "Patient/p1"},
        "medicationReference": {"reference": "Medication/med1"}})).await;

    let ids = |q: &'static str| {
        let client = client.clone();
        let url = format!("{}/{}", base_url, q);
        async move {
            let b: Value = client.get(url).send().await.unwrap().json().await.unwrap();
            b["entry"].as_array().map(|a| a.iter()
                .map(|e| format!("{}/{}", e["resource"]["resourceType"].as_str().unwrap(), e["resource"]["id"].as_str().unwrap()))
                .collect::<Vec<_>>()).unwrap_or_default()
        }
    };
    assert_eq!(ids("Practitioner?_id=dr1&_revinclude=Observation:performer").await,
        vec!["Practitioner/dr1", "Observation/o1"]);
    assert_eq!(ids("Medication?_id=med1&_revinclude=MedicationRequest:medication").await,
        vec!["Medication/med1", "MedicationRequest/mr1"]);
    // Chaining through the new parameters works too.
    assert_eq!(ids("MedicationRequest?medication=Medication/med1").await, vec!["MedicationRequest/mr1"]);

    // An unknown parameter is a 400, not a silently empty include.
    let r = client.get(format!("{}/Practitioner?_revinclude=Observation:nope", base_url)).send().await.unwrap();
    assert_eq!(r.status(), 400);
    let r = client.get(format!("{}/Observation?_include=Observation:status", base_url)).send().await.unwrap();
    assert_eq!(r.status(), 400, "status is not a reference parameter");
}

/// `$reindex` builds a new index generation in the background and switches to
/// it: searches keep answering, writes made during the build are in the new
/// index, and the old generation's files go.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_reindex_builds_a_new_generation_in_the_background() {
    let (base_url, dir) = start_test_server().await;
    let client = reqwest::Client::new();
    let ndjson: String = (0..3000)
        .map(|i| json!({"resourceType": "Patient", "id": format!("g{i}"), "name": [{"family": "Before"}]}).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let r = client.post(format!("{base_url}/$import")).header("Content-Type", "application/fhir+ndjson")
        .body(ndjson).send().await.unwrap();
    assert_eq!(r.status(), 200);

    let r = client.post(format!("{base_url}/$reindex")).send().await.unwrap();
    assert_eq!(r.status(), 202);
    let second = client.post(format!("{base_url}/$reindex")).send().await.unwrap().status();
    let health: Value = client.get(format!("{base_url}/health")).send().await.unwrap().json().await.unwrap();
    if health["index"]["state"] == "rebuilding" {
        assert_eq!(second, 409, "a second rebuild is refused while one runs");
    }

    // Writes during the build: a new resource, a change, a delete.
    let put = |id: &str, family: &str| {
        client.put(format!("{base_url}/Patient/{id}")).header("Content-Type", "application/fhir+json")
            .body(json!({"resourceType": "Patient", "id": id, "name": [{"family": family}]}).to_string()).send()
    };
    assert_eq!(put("during", "During").await.unwrap().status(), 201);
    assert_eq!(put("g7", "Changed").await.unwrap().status(), 200);
    assert_eq!(client.delete(format!("{base_url}/Patient/g8")).send().await.unwrap().status(), 204);
    // Searches answer meanwhile.
    assert_eq!(client.get(format!("{base_url}/Patient?_summary=count")).send().await.unwrap().status(), 200);

    let mut state = Value::Null;
    for _ in 0..300 {
        let h: Value = client.get(format!("{base_url}/health")).send().await.unwrap().json().await.unwrap();
        state = h["index"]["state"].clone();
        if state == "ready" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(state, "ready");

    let count = |q: &'static str| {
        let c = client.clone();
        let url = format!("{base_url}/Patient?{q}&_summary=count");
        async move { c.get(url).send().await.unwrap().json::<Value>().await.unwrap()["total"].clone() }
    };
    assert_eq!(count("family:exact=During").await, 1, "created during the build");
    assert_eq!(count("family:exact=Changed").await, 1, "changed during the build");
    assert_eq!(count("_id=g8").await, 0, "deleted during the build");
    assert_eq!(count("family:exact=Before").await, 2998);

    // The new generation is complete and carries the fingerprint; the old files go.
    let gen1 = dir.path().join("search_index.g1.sqlite");
    let index = SearchIndex::open_read_only(&gen1).unwrap();
    assert_eq!(index.get_meta("ready").unwrap().as_deref(), Some("1"));
    let stored = index.get_meta(sazare_server::handlers::reindex::FINGERPRINT_KEY).unwrap().unwrap();
    assert_eq!(stored, sazare_server::handlers::reindex::index_fingerprint(&SearchParamRegistry::new()));
    let old = dir.path().join("search_index.sqlite");
    for _ in 0..100 {
        if !old.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(!old.exists(), "the old generation is deleted once unused");
    assert_eq!(
        sazare_server::index_generation::current(&old, false),
        gen1,
        "the next start opens the new generation"
    );
}

#[tokio::test]
async fn test_metrics_prometheus_text() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    create(&client, &base_url, "Patient", &json!({"resourceType": "Patient"})).await;
    client.get(format!("{}/Patient/does-not-exist", base_url)).send().await.unwrap();
    let resp = client.get(format!("{}/metrics", base_url)).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.headers()["content-type"].to_str().unwrap().starts_with("text/plain"));
    let body = resp.text().await.unwrap();
    for want in [
        "sazare_build_info{version=",
        // Labelled by route template, not the concrete id. (Counters are
        // process-wide and other tests run in parallel, so no exact counts.)
        "sazare_http_requests_total{method=\"GET\",route=\"/{resource_type}/{id}\",status=\"404\"} ",
        "sazare_http_requests_total{method=\"POST\",route=\"/{resource_type}\",status=\"201\"} ",
        "sazare_http_request_duration_seconds_bucket{method=\"GET\",route=\"/{resource_type}/{id}\",le=\"+Inf\"} ",
        "sazare_resources{type=\"Patient\"} 1",
        "sazare_database_size_bytes{db=\"resources\"}",
    ] {
        assert!(body.contains(want), "missing {want} in:\n{body}");
    }
    assert!(!body.contains("does-not-exist"), "concrete ids must not become labels");
}

/// Write-path consistency: every way of writing keeps the same FHIR rules.
#[tokio::test]
async fn test_write_paths_keep_fhir_rules() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let put = |path: &str, body: Value| {
        c.put(format!("{base}{path}")).header("Content-Type", "application/fhir+json").body(body.to_string()).send()
    };

    // meta.tag / meta.security survive a REST create and update (and are searchable).
    let body = json!({"resourceType": "Patient", "id": "t1",
        "meta": {"tag": [{"system": "urn:t", "code": "vip"}], "security": [{"system": "urn:s", "code": "R"}]}});
    assert_eq!(put("/Patient/t1", body).await.unwrap().status(), 201);
    let p: Value = c.get(format!("{base}/Patient/t1")).send().await.unwrap().json().await.unwrap();
    assert_eq!(p["meta"]["tag"][0]["code"], "vip", "{p}");
    assert_eq!(p["meta"]["security"][0]["code"], "R");
    let b: Value = c.get(format!("{base}/Patient?_tag=urn:t|vip")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 1);

    // PUT: body type and id must match the URL.
    let r = put("/Patient/t1", json!({"resourceType": "Observation", "id": "t1", "status": "final", "code": {"text": "x"}})).await.unwrap();
    assert_eq!(r.status(), 400);
    let r = put("/Patient/t1", json!({"resourceType": "Patient", "id": "other"})).await.unwrap();
    assert_eq!(r.status(), 400);

    // Delete, then re-create: the delete is version 2, the history continues
    // (v1 is not overwritten).
    assert_eq!(c.delete(format!("{base}/Patient/t1")).send().await.unwrap().status(), 204);
    assert_eq!(c.get(format!("{base}/Patient/t1/_history/2")).send().await.unwrap().status(), 410, "the delete's version");
    let r = put("/Patient/t1", json!({"resourceType": "Patient", "id": "t1", "name": [{"family": "Again"}]})).await.unwrap();
    assert_eq!(r.status(), 201);
    let p: Value = r.json().await.unwrap();
    assert_eq!(p["meta"]["versionId"], "3", "{p}");
    let v1: Value = c.get(format!("{base}/Patient/t1/_history/1")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v1["meta"]["tag"][0]["code"], "vip", "version 1 is the original");

    // PATCH may not change identity; a patch dropping meta still gets a new version.
    let patch = |ops: Value| {
        c.patch(format!("{base}/Patient/t1")).header("Content-Type", "application/json-patch+json").body(ops.to_string()).send()
    };
    let r = patch(json!([{"op": "replace", "path": "/id", "value": "zzz"}])).await.unwrap();
    assert_eq!(r.status(), 422);
    let r = patch(json!([{"op": "remove", "path": "/meta"}])).await.unwrap();
    assert_eq!(r.status(), 200);
    let p: Value = c.get(format!("{base}/Patient/t1")).send().await.unwrap().json().await.unwrap();
    assert_eq!(p["meta"]["versionId"], "4", "{p}");

    // Batch PUT with a mismatched body type is refused for that entry.
    let bundle = json!({"resourceType": "Bundle", "type": "batch", "entry": [
        {"request": {"method": "PUT", "url": "Patient/t2"},
         "resource": {"resourceType": "Observation", "id": "t2", "status": "final", "code": {"text": "x"}}}
    ]});
    let r: Value = c.post(&base).header("Content-Type", "application/fhir+json").body(bundle.to_string())
        .send().await.unwrap().json().await.unwrap();
    assert!(r["entry"][0]["response"]["status"].as_str().unwrap().starts_with("400"), "{r}");
    assert_eq!(c.get(format!("{base}/Patient/t2")).send().await.unwrap().status(), 404);

    // The history lists every version, the delete and the re-created ones
    // included, newest first, each with the method that made it: PATCH, PUT
    // (the re-create), DELETE, PUT (the create).
    let h: Value = c.get(format!("{base}/Patient/t1/_history")).send().await.unwrap().json().await.unwrap();
    assert_eq!(h["total"], 4, "{h}");
    let methods: Vec<&str> = h["entry"].as_array().unwrap().iter().map(|e| e["request"]["method"].as_str().unwrap()).collect();
    assert_eq!(methods, ["PATCH", "PUT", "DELETE", "PUT"], "{h}");
    let statuses: Vec<&str> = h["entry"].as_array().unwrap().iter().map(|e| e["response"]["status"].as_str().unwrap()).collect();
    assert_eq!(statuses, ["200", "201", "204", "201"], "{h}");
    let urls: Vec<&str> = h["entry"].as_array().unwrap().iter().map(|e| e["request"]["url"].as_str().unwrap()).collect();
    assert_eq!(urls, ["Patient/t1"; 4], "{h}");
    // A POST's entry names the type.
    let r = c.post(format!("{base}/Patient")).json(&json!({"resourceType": "Patient"})).send().await.unwrap();
    let id = r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    let h: Value = c.get(format!("{base}/Patient/{id}/_history")).send().await.unwrap().json().await.unwrap();
    assert_eq!(h["entry"][0]["request"], json!({"method": "POST", "url": "Patient"}), "{h}");
    assert!(h["entry"][2].get("resource").is_none(), "a delete has no resource");
}

/// Async exports keep a copy of the data on disk, so the number of held jobs is
/// capped; deleting a finished one frees a slot.
#[tokio::test]
async fn test_export_jobs_are_bounded() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let kick = || c.get(format!("{base}/$export")).header("Prefer", "respond-async").send();
    let mut status_urls = Vec::new();
    for _ in 0..8 {
        let r = kick().await.unwrap();
        assert_eq!(r.status(), 202);
        status_urls.push(r.headers()["content-location"].to_str().unwrap().to_string());
    }
    let r = kick().await.unwrap();
    assert_eq!(r.status(), 429);
    assert!(r.headers().contains_key("retry-after"));
    // Free one (DELETE the status URL, as the Bulk Data IG specifies).
    let path = status_urls[0].split_once("/$export-status/").unwrap().1;
    let r = c.delete(format!("{base}/$export-status/{path}")).send().await.unwrap();
    assert!(r.status().is_success(), "{}", r.status());
    assert_eq!(kick().await.unwrap().status(), 202);
}

/// `:exact` end to end — through extraction, not just the index: case
/// matters for `:exact`, not for the default prefix or `:contains`.
#[tokio::test]
async fn test_string_exact_is_case_sensitive_end_to_end() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "name": [{"family": "McAllister", "given": ["Ada"]}]})).await;
    let total = |q: &str| {
        let c = c.clone();
        let url = format!("{base}/Patient?{q}&_summary=count");
        async move { c.get(url).send().await.unwrap().json::<Value>().await.unwrap()["total"].clone() }
    };
    assert_eq!(total("family:exact=McAllister").await, 1);
    assert_eq!(total("family:exact=mcallister").await, 0);
    assert_eq!(total("family:exact=MCALLISTER").await, 0);
    assert_eq!(total("family=mcall").await, 1, "prefix stays case-insensitive");
    assert_eq!(total("family:contains=ALLIS").await, 1, ":contains stays case-insensitive");
    assert_eq!(total("name:exact=Ada").await, 1);
}

/// The R4 parameters the hand-written lists lacked (#34), end to end:
/// extraction through the FHIRPath definitions, search, and `_include` of a
/// reference parameter that isn't a plain element (`Appointment:patient`).
#[tokio::test]
async fn test_r4_parameters_from_the_definitions() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let p1 = create(&c, &base, "Patient", &json!({"resourceType": "Patient", "active": true,
        "name": [{"family": "Rivera"}],
        "address": [{"use": "home", "line": ["1 Main St"], "city": "Springfield", "state": "IL", "postalCode": "62701", "country": "US"}],
        "telecom": [{"system": "phone", "value": "555-0100"}, {"system": "email", "value": "rivera@example.org"}],
        "communication": [{"language": {"coding": [{"system": "urn:ietf:bcp:47", "code": "es"}]}}],
        "deceasedBoolean": false})).await;
    let p2 = create(&c, &base, "Patient", &json!({"resourceType": "Patient", "active": false,
        "name": [{"family": "Okafor"}], "deceasedDateTime": "2020-01-01",
        "address": [{"city": "Shelbyville"}]})).await;
    create(&c, &base, "Practitioner", &json!({"resourceType": "Practitioner",
        "telecom": [{"system": "phone", "value": "555-0199"}], "address": [{"city": "Springfield"}]})).await;
    let appt = create(&c, &base, "Appointment", &json!({"resourceType": "Appointment", "status": "booked",
        "participant": [{"actor": {"reference": format!("Patient/{p1}")}, "status": "accepted"}]})).await;

    let ids = |q: &str| {
        let c = c.clone();
        let url = format!("{base}/{q}");
        async move {
            let b: Value = c.get(url).send().await.unwrap().json().await.unwrap();
            assert_eq!(b["resourceType"], "Bundle", "{b}");
            let mut v: Vec<String> = b["entry"].as_array().cloned().unwrap_or_default().iter()
                .map(|e| format!("{}/{}", e["resource"]["resourceType"].as_str().unwrap(), e["resource"]["id"].as_str().unwrap()))
                .collect();
            v.sort();
            v
        }
    };
    let pat = |id: &str| format!("Patient/{id}");
    assert_eq!(ids("Patient?address=springfield").await, [pat(&p1)]);
    assert_eq!(ids("Patient?address=1%20main").await, [pat(&p1)], "any part of the address (prefix)");
    assert_eq!(ids("Patient?address=us").await, [pat(&p1)], "the country too");
    assert_eq!(ids("Patient?address-city=Shelbyville").await, [pat(&p2)]);
    assert_eq!(ids("Patient?address-postalcode=62701").await, [pat(&p1)]);
    assert_eq!(ids("Patient?address-use=home").await, [pat(&p1)]);
    assert_eq!(ids("Patient?phone=555-0100").await, [pat(&p1)]);
    assert_eq!(ids("Patient?email=rivera@example.org").await, [pat(&p1)]);
    assert_eq!(ids("Patient?telecom=555-0100").await, [pat(&p1)]);
    assert!(ids("Patient?phone=rivera@example.org").await.is_empty(), "an email is not a phone");
    assert_eq!(ids("Patient?active=true").await, [pat(&p1)]);
    assert_eq!(ids("Patient?deceased=true").await, [pat(&p2)]);
    assert_eq!(ids("Patient?deceased=false").await, [pat(&p1)]);
    assert_eq!(ids("Patient?language=es").await, [pat(&p1)]);
    assert_eq!(ids("Practitioner?phone=555-0199").await.len(), 1);
    assert_eq!(ids("Practitioner?address-city=Springfield").await.len(), 1);
    // A FHIRPath reference parameter: search and _include.
    assert_eq!(ids(&format!("Appointment?patient={p1}")).await, [format!("Appointment/{appt}")]);
    let mut with = vec![format!("Appointment/{appt}"), pat(&p1)];
    with.sort();
    assert_eq!(ids(&format!("Appointment?_id={appt}&_include=Appointment:patient")).await, with);
    // `_include` of another type's parameter adds nothing (not the Appointment's patient).
    assert_eq!(ids(&format!("Patient?_id={p1}&_include=Appointment:patient")).await, [pat(&p1)]);
    // Choice elements named without their type in the R4 expressions.
    let sr = create(&c, &base, "ServiceRequest", &json!({"resourceType": "ServiceRequest", "status": "active", "intent": "order",
        "subject": {"reference": format!("Patient/{p1}")}, "occurrencePeriod": {"start": "2024-03-01", "end": "2024-03-31"}})).await;
    let sp = create(&c, &base, "Specimen", &json!({"resourceType": "Specimen",
        "collection": {"collectedDateTime": "2024-05-02T10:00:00Z"}})).await;
    let cp = create(&c, &base, "CarePlan", &json!({"resourceType": "CarePlan", "status": "active", "intent": "plan",
        "subject": {"reference": format!("Patient/{p1}")},
        "activity": [{"detail": {"status": "scheduled", "scheduledPeriod": {"start": "2024-07-01"}}}]})).await;
    assert_eq!(ids("ServiceRequest?occurrence=2024-03").await, [format!("ServiceRequest/{sr}")]);
    assert_eq!(ids("Specimen?collected=2024-05-02").await, [format!("Specimen/{sp}")]);
    assert_eq!(ids("CarePlan?activity-date=ge2024-06").await, [format!("CarePlan/{cp}")]);
    // An embedded resource as a reference: Bundle.composition (the document's first entry).
    let bundle = create(&c, &base, "Bundle", &json!({"resourceType": "Bundle", "type": "document",
        "entry": [{"resource": {"resourceType": "Composition", "id": "comp-1", "status": "final",
            "type": {"text": "note"}, "date": "2024-01-01", "author": [{"display": "x"}], "title": "t"}}]})).await;
    assert_eq!(ids("Bundle?composition=Composition/comp-1").await, [format!("Bundle/{bundle}")]);
    // Advertised in the CapabilityStatement.
    let meta: Value = c.get(format!("{base}/metadata")).send().await.unwrap().json().await.unwrap();
    let patient = meta["rest"][0]["resource"].as_array().unwrap().iter().find(|r| r["type"] == "Patient").unwrap().clone();
    let names: Vec<&str> = patient["searchParam"].as_array().unwrap().iter().filter_map(|p| p["name"].as_str()).collect();
    for n in ["address", "address-city", "phone", "email", "telecom", "active", "deceased", "language", "phonetic"] {
        assert!(names.contains(&n), "metadata lacks Patient.{n}");
    }
}

/// Quantity search end to end: `[prefix]number[|system|code]`, `||code`
/// matching the code or the unit, components, sorting and /metadata.
#[tokio::test]
async fn test_quantity_search() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let ucum = "http://unitsofmeasure.org";
    let bp = |sys: f64, dia: f64| json!({"resourceType": "Observation", "status": "final",
        "code": {"coding": [{"system": "http://loinc.org", "code": "85354-9"}]},
        "component": [
            {"code": {"coding": [{"system": "http://loinc.org", "code": "8480-6"}]},
             "valueQuantity": {"value": sys, "unit": "mmHg", "system": ucum, "code": "mm[Hg]"}},
            {"code": {"coding": [{"system": "http://loinc.org", "code": "8462-4"}]},
             "valueQuantity": {"value": dia, "unit": "mmHg", "system": ucum, "code": "mm[Hg]"}}]});
    let weight = |kg: f64| json!({"resourceType": "Observation", "status": "final",
        "code": {"coding": [{"system": "http://loinc.org", "code": "29463-7"}]},
        "valueQuantity": {"value": kg, "unit": "kg", "system": ucum, "code": "kg"}});
    let high = create(&c, &base, "Observation", &bp(150.0, 95.0)).await;
    let normal = create(&c, &base, "Observation", &bp(118.0, 76.0)).await;
    let w70 = create(&c, &base, "Observation", &weight(70.2)).await;
    let w85 = create(&c, &base, "Observation", &weight(85.0)).await;
    let ids = |q: &str| {
        let c = c.clone();
        let url = format!("{base}/Observation?{q}");
        async move {
            let b: Value = c.get(url).send().await.unwrap().json().await.unwrap();
            assert_eq!(b["resourceType"], "Bundle", "{b}");
            b["entry"].as_array().cloned().unwrap_or_default().iter()
                .map(|e| e["resource"]["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        }
    };
    assert_eq!(ids("value-quantity=70").await, [w70.as_str()], "implicit precision: [69.5, 70.5)");
    assert_eq!(ids("value-quantity=gt80|http://unitsofmeasure.org|kg").await, [w85.as_str()]);
    assert_eq!(ids("value-quantity=gt80||kg").await, [w85.as_str()]);
    assert!(ids("value-quantity=gt80|http://unitsofmeasure.org|g").await.is_empty(), "no unit conversion");
    assert_eq!(ids("component-value-quantity=ge140|http://unitsofmeasure.org|mm[Hg]").await, [high.as_str()]);
    assert_eq!(ids("component-value-quantity=lt80||mmHg").await, [normal.as_str()], "||code also matches the unit");
    assert_eq!(ids("value-quantity:missing=true&code=85354-9&_sort=_id").await.len(), 2);
    assert_eq!(ids("code=29463-7&_sort=-value-quantity").await, vec![w85.clone(), w70.clone()]);
    let r = c.get(format!("{base}/Observation?value-quantity=heavy")).send().await.unwrap();
    assert_eq!(r.status(), 400, "not a number");
    let r = c.get(format!("{base}/Observation?value-quantity=70|kg")).send().await.unwrap();
    assert_eq!(r.status(), 400, "one pipe: number|system|code needs two");
    // Alternatives, each with its own prefix.
    let mut both = ids("value-quantity=gt80||kg,lt71||kg").await;
    both.sort();
    let mut want = vec![w70.clone(), w85.clone()];
    want.sort();
    assert_eq!(both, want);
    assert_eq!(ids("value-quantity=gt80||kg,70.2||kg").await.len(), 2, "the second is eq, not gt");
    assert_eq!(ids("value-quantity=,lt71||kg").await, [w70.as_str()], "a leading comma: lt90 is still lt");
    // Empty, it is ignored (search.html: "Empty parameters are not an error").
    let r = c.get(format!("{base}/Observation?value-quantity=")).send().await.unwrap();
    assert_eq!(r.status(), 200, "an empty quantity is no parameter");
    let meta: Value = c.get(format!("{base}/metadata")).send().await.unwrap().json().await.unwrap();
    let obs = meta["rest"][0]["resource"].as_array().unwrap().iter().find(|r| r["type"] == "Observation").unwrap().clone();
    let vq = obs["searchParam"].as_array().unwrap().iter().find(|p| p["name"] == "value-quantity").cloned();
    assert_eq!(vq.map(|p| p["type"].clone()), Some(json!("quantity")));
}

/// FHIR answers — `/metadata`, errors — are `application/fhir+json`; the
/// endpoints that aren't FHIR keep `application/json`.
#[tokio::test]
async fn test_fhir_content_type() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let ct = |r: &reqwest::Response| r.headers()["content-type"].to_str().unwrap().to_string();
    for (path, want) in [
        ("/metadata", "application/fhir+json; charset=utf-8"),
        ("/Patient/missing", "application/fhir+json; charset=utf-8"),
        ("/Patient?_sort=nope", "application/fhir+json; charset=utf-8"),
        ("/health", "application/json"),
        ("/.well-known/smart-configuration", "application/json"),
    ] {
        let r = c.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(ct(&r), want, "{path} ({})", r.status());
    }
    let caps: Value = c.get(format!("{base}/metadata")).send().await.unwrap().json().await.unwrap();
    let types: Vec<&str> = caps["rest"][0]["resource"].as_array().unwrap().iter().map(|r| r["type"].as_str().unwrap()).collect();
    assert!(types.contains(&"Appointment"), "{types:?}");
}

/// `request.ifMatch` in a Bundle: a transaction whose entry names a version
/// that isn't current fails as a whole (412); a batch fails that entry.
#[tokio::test]
async fn test_bundle_if_match() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let put = |id: &str, family: &str, if_match: &str| {
        let mut request = json!({"method": "PUT", "url": format!("Patient/{id}")});
        if !if_match.is_empty() {
            request["ifMatch"] = json!(if_match);
        }
        json!({"resource": {"resourceType": "Patient", "id": id, "name": [{"family": family}]}, "request": request})
    };
    let post = |kind: &str, entries: Vec<Value>| {
        let c = c.clone();
        let url = format!("{base}/");
        let body = json!({"resourceType": "Bundle", "type": kind, "entry": entries});
        async move {
            let r = c.post(url).header("Content-Type", "application/fhir+json").body(body.to_string()).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap())
        }
    };
    let family = |id: &str| {
        let c = c.clone();
        let url = format!("{base}/Patient/{id}");
        async move { c.get(url).send().await.unwrap().json::<Value>().await.unwrap()["name"][0]["family"].clone() }
    };
    let (s, _) = post("transaction", vec![put("a", "A1", ""), put("b", "B1", "")]).await;
    assert_eq!(s, 200);

    // Transaction: one stale ifMatch, nothing is written.
    let (s, b) = post("transaction", vec![put("a", "A2", "W/\"1\""), put("b", "B2", "W/\"7\"")]).await;
    assert_eq!(s, 412, "{b}");
    assert_eq!(family("a").await, "A1");
    let (s, _) = post("transaction", vec![put("a", "A2", "W/\"1\""), put("b", "B2", "1")]).await;
    assert_eq!(s, 200);
    assert_eq!(family("b").await, "B2");

    // Batch: each entry on its own.
    let (s, b) = post("batch", vec![put("a", "A3", "W/\"2\""), put("b", "B3", "W/\"1\"")]).await;
    assert_eq!(s, 200);
    assert!(b["entry"][0]["response"]["status"].as_str().unwrap().starts_with("200"), "{b}");
    assert!(b["entry"][1]["response"]["status"].as_str().unwrap().starts_with("412"), "{b}");
    assert_eq!(family("a").await, "A3");
    assert_eq!(family("b").await, "B2");
    // A batch DELETE with a stale ifMatch leaves the resource.
    let del = json!({"request": {"method": "DELETE", "url": "Patient/b", "ifMatch": "W/\"1\""}});
    let (_, b) = post("batch", vec![del]).await;
    assert!(b["entry"][0]["response"]["status"].as_str().unwrap().starts_with("412"), "{b}");
    assert_eq!(family("b").await, "B2");
}

/// Every URL the server builds is the one clients reach it at (proxy headers
/// honored), not its bind address: the CapabilityStatement and the Bulk
/// Data manifest included.
#[tokio::test]
async fn test_urls_follow_the_request() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let proxied = |url: String| c.get(url).header("X-Forwarded-Proto", "https").header("X-Forwarded-Host", "fhir.example.org");
    let caps: Value = proxied(format!("{base}/metadata")).send().await.unwrap().json().await.unwrap();
    assert_eq!(caps["implementation"]["url"], "https://fhir.example.org");
    let r = proxied(format!("{base}/$export")).header("Prefer", "respond-async").send().await.unwrap();
    assert_eq!(r.status(), 202);
    let status = r.headers()["content-location"].to_str().unwrap().to_string();
    assert!(status.starts_with("https://fhir.example.org/"), "{status}");
    let path = status.trim_start_matches("https://fhir.example.org");
    let manifest = loop {
        let r = proxied(format!("{base}{path}")).send().await.unwrap();
        if r.status() == 200 {
            break r.json::<Value>().await.unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(manifest["request"].as_str().unwrap().starts_with("https://fhir.example.org/"), "{manifest}");
}

/// `$everything` pages (`_count`, `_offset`, a next link) and filters by
/// `_type`; entries have absolute full URLs; other parameters are a 400.
#[tokio::test]
async fn test_everything_pages() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let pid = create(&c, &base, "Patient", &json!({"resourceType": "Patient"})).await;
    for _ in 0..5 {
        create(&c, &base, "Observation", &json!({"resourceType": "Observation", "status": "final",
            "code": {"text": "x"}, "subject": {"reference": format!("Patient/{pid}")}})).await;
    }
    let mut url = format!("{base}/Patient/{pid}/$everything?_count=2");
    let mut seen = std::collections::HashSet::new();
    let mut pages = 0;
    loop {
        let b: Value = c.get(&url).send().await.unwrap().json().await.unwrap();
        assert_eq!(b["total"], 6, "{b}");
        for e in b["entry"].as_array().unwrap() {
            let full = e["fullUrl"].as_str().unwrap();
            assert!(full.starts_with("http://"), "{full}");
            assert!(seen.insert(full.to_string()), "{full} twice");
        }
        pages += 1;
        match b["link"].as_array().unwrap().iter().find(|l| l["relation"] == "next") {
            Some(next) => url = next["url"].as_str().unwrap().to_string(),
            None => break,
        }
    }
    assert_eq!((pages, seen.len()), (3, 6));
    let b: Value = c.get(format!("{base}/Patient/{pid}/$everything?_type=Observation")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 5);
    let r = c.get(format!("{base}/Patient/{pid}/$everything?start=2020-01-01")).send().await.unwrap();
    assert_eq!(r.status(), 400);
}

/// Every R4 type can be stored and searched (Subscription, Medication, …
/// had no search parameters: every search of them came back empty); a type
/// that isn't R4 is refused.
#[tokio::test]
async fn test_every_r4_type_is_searchable_and_others_are_refused() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Medication", &json!({"resourceType": "Medication", "status": "active"})).await;
    let total = |q: &str| {
        let c = c.clone();
        let url = format!("{base}/{q}");
        async move { c.get(url).send().await.unwrap().json::<Value>().await.unwrap()["total"].clone() }
    };
    assert_eq!(total("Medication?status=active").await, 1);
    assert_eq!(total("Medication?status=inactive").await, 0);
    assert_eq!(c.get(format!("{base}/Medication?bogus=1")).send().await.unwrap().status(), 400);
    let caps: Value = c.get(format!("{base}/metadata")).send().await.unwrap().json().await.unwrap();
    assert_eq!(caps["rest"][0]["resource"].as_array().unwrap().len(), 146);

    let r = c.post(format!("{base}/Foo")).header("Content-Type", "application/fhir+json").body(r#"{"resourceType":"Foo"}"#).send().await.unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(c.get(format!("{base}/Foo?x=1")).send().await.unwrap().status(), 404);
    // In a Bundle too (the body's type is checked like a REST create's).
    let bundle = json!({"resourceType": "Bundle", "type": "batch", "entry": [
        {"request": {"method": "POST", "url": "Foo"}, "resource": {"resourceType": "Foo"}}]});
    let b: Value = c.post(&base).header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap().json().await.unwrap();
    assert!(b["entry"][0]["response"]["status"].as_str().unwrap().starts_with("400"), "{b}");
}

/// JSON only: another format asked for is a 406, a body in another a 415
/// (OAuth's form-encoded /token and form _search excepted); a date that
/// isn't one is a 400 instead of matching nothing.
#[tokio::test]
async fn test_json_only_and_invalid_dates() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let status = |r: reqwest::Response| r.status().as_u16();
    assert_eq!(status(c.get(format!("{base}/Patient?_format=xml")).send().await.unwrap()), 406);
    assert_eq!(status(c.get(format!("{base}/Patient?_format=json")).send().await.unwrap()), 200);
    // The R4 spec's own example, `+` unencoded; parameters; capitals.
    for f in ["application/fhir+json", "application/fhir%2Bjson;charset=utf-8", "JSON"] {
        assert_eq!(status(c.get(format!("{base}/Patient?_format={f}")).send().await.unwrap()), 200, "{f}");
    }
    assert_eq!(status(c.get(format!("{base}/Patient")).header("Accept", "APPLICATION/FHIR+JSON").send().await.unwrap()), 200);
    assert_eq!(status(c.get(format!("{base}/Patient")).header("Accept", "application/fhir+xml").send().await.unwrap()), 406);
    for ok in ["application/fhir+json", "application/json", "*/*", "text/html, */*;q=0.8"] {
        assert_eq!(status(c.get(format!("{base}/Patient")).header("Accept", ok).send().await.unwrap()), 200, "{ok}");
    }
    let post = |ct: &str| {
        c.post(format!("{base}/Patient")).header("Content-Type", ct).body(r#"{"resourceType":"Patient"}"#).send()
    };
    assert_eq!(status(post("text/plain").await.unwrap()), 415);
    assert_eq!(status(post("application/fhir+xml").await.unwrap()), 415);
    assert_eq!(status(post("application/fhir+json; charset=utf-8").await.unwrap()), 201);
    let form = c.post(format!("{base}/Patient/_search")).header("Content-Type", "application/x-www-form-urlencoded").body("gender=female").send().await.unwrap();
    assert_eq!(status(form), 200);
    // Parameters in the URL count too (here: an unknown one, so a 400).
    let form = c.post(format!("{base}/Patient/_search?bogus=1")).header("Content-Type", "application/x-www-form-urlencoded").body("gender=female").send().await.unwrap();
    assert_eq!(status(form), 400);
    // A search's body that isn't a form is refused, not read as no criteria
    // (it matched every Patient): JSON with its type, and with none (read as
    // a form, whose one "name" has no value).
    let json_body = r#"{"resourceType":"Parameters","parameter":[{"name":"gender","valueString":"female"}]}"#;
    for ct in ["application/fhir+json", "application/json", "text/plain"] {
        let r = c.post(format!("{base}/Patient/_search")).header("Content-Type", ct).body(json_body).send().await.unwrap();
        assert_eq!(status(r), 415, "{ct}");
    }
    // Without Content-Type: a body must say what it is (415).
    let r = c.post(format!("{base}/Patient/_search")).body(json_body).send().await.unwrap();
    assert_eq!(status(r), 415);
    // A name with no value, in the URL or a form, is refused too.
    assert_eq!(status(c.get(format!("{base}/Patient?bogus")).send().await.unwrap()), 400);
    let r = c.post(format!("{base}/Patient/_search")).header("Content-Type", "application/x-www-form-urlencoded").body("gender").send().await.unwrap();
    assert_eq!(status(r), 400);
    // An empty form is a search with no criteria.
    let r = c.post(format!("{base}/Patient/_search")).header("Content-Type", "application/x-www-form-urlencoded").body("").send().await.unwrap();
    assert_eq!(status(r), 200);
    // Not a FHIR endpoint: form-encoded OAuth (here refused for its own reasons, not 415).
    let token = c.post(format!("{base}/token")).header("Content-Type", "application/x-www-form-urlencoded").body("grant_type=x").send().await.unwrap();
    assert_ne!(status(token), 415);

    for q in ["Observation?date=notadate", "Observation?date=ge2020,lt20x", "Patient?_lastUpdated=gt20xx"] {
        assert_eq!(status(c.get(format!("{base}/{q}")).send().await.unwrap()), 400, "{q}");
    }
    assert_eq!(status(c.get(format!("{base}/Observation?date=ge2020,lt2021-06")).send().await.unwrap()), 200);
}

/// An id is a FHIR id (1–64 of A–Z a–z 0–9 - .); paths that aren't a type or
/// the server's own are a 404 that says so, `/_history` included.
#[tokio::test]
async fn test_ids_and_paths() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let put = |id: &str| {
        let url = format!("{base}/Patient/{}", id.replace(' ', "%20"));
        let body = json!({"resourceType": "Patient", "id": id}).to_string();
        c.put(url).header("Content-Type", "application/fhir+json").body(body).send()
    };
    for bad in ["a b", "a_b", &"a".repeat(65)] {
        assert_eq!(put(bad).await.unwrap().status(), 400, "{bad:?}");
    }
    for good in ["a-b.c", "A1", &"a".repeat(64)] {
        assert!(put(good).await.unwrap().status().is_success(), "{good:?}");
    }
    // The URL's id counts when the body has none; in a Bundle too.
    let r = c.put(format!("{base}/Patient/a_b")).header("Content-Type", "application/fhir+json").body(r#"{"resourceType":"Patient"}"#).send().await.unwrap();
    assert_eq!(r.status(), 400);
    let bundle = json!({"resourceType": "Bundle", "type": "batch", "entry": [
        {"request": {"method": "PUT", "url": "Patient/a/b"}, "resource": {"resourceType": "Patient"}}]});
    let r = c.post(&base).header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap();
    assert_eq!(r.status(), 400);
    for path in ["/_history", "/_search", "/nonsense", "/Patient/_history"] {
        let r = c.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(r.status(), 404, "{path}");
        let b: Value = r.json().await.unwrap();
        assert_eq!(b["resourceType"], "OperationOutcome");
    }
    assert_eq!(c.get(format!("{base}/Patient/A1/_history")).send().await.unwrap().status(), 200);
}

/// A search inside a batch answers the searchset Bundle the same search
/// gives on its own; a conditional PUT inside a Bundle is refused, not
/// misread as a resource type.
#[tokio::test]
async fn test_batch_search_entries() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "gender": "female"})).await;
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "gender": "male"})).await;
    let post = |entries: Value| {
        let c = c.clone();
        let url = format!("{base}/");
        async move {
            let r = c.post(url).header("Content-Type", "application/fhir+json")
                .body(json!({"resourceType": "Bundle", "type": "batch", "entry": entries}).to_string()).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap())
        }
    };
    let (s, b) = post(json!([
        {"request": {"method": "GET", "url": "Patient?gender=female"}},
        {"request": {"method": "GET", "url": "Patient?_summary=count"}},
        {"request": {"method": "GET", "url": "Patient?_filter=x"}}
    ])).await;
    assert_eq!(s, 200, "{b}");
    let e = b["entry"].as_array().unwrap();
    assert_eq!(e[0]["response"]["status"], "200 OK", "{b}");
    assert_eq!(e[0]["resource"]["type"], "searchset");
    assert_eq!(e[0]["resource"]["total"], 1);
    assert_eq!(e[1]["resource"]["total"], 2);
    assert!(e[2]["response"]["status"].as_str().unwrap().starts_with("400"), "{b}");
    let (s, b) = post(json!([{"request": {"method": "PUT", "url": "Patient?identifier=x"}, "resource": {"resourceType": "Patient"}}])).await;
    assert_eq!(s, 400, "{b}");
    assert!(b["issue"][0]["diagnostics"].as_str().unwrap().contains("conditional PUT"), "{b}");
}

/// String search is accent- as well as case-insensitive (FHIR); `:exact` is
/// neither. A FHIRPath Patch is refused as such.
#[tokio::test]
async fn test_accents_and_patch_kinds() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "j", "name": [{"family": "José", "given": ["Ñandú"]}]})).await;
    let total = |q: &str| {
        let c = c.clone();
        let url = format!("{base}/Patient?{q}");
        async move { c.get(url).send().await.unwrap().json::<Value>().await.unwrap()["total"].clone() }
    };
    for q in ["family=jose", "family=JOSÉ", "given=nandu", "family:contains=OSE", "name=jos"] {
        assert_eq!(total(q).await, 1, "{q}");
    }
    assert_eq!(total("family:exact=José").await, 1);
    assert_eq!(total("family:exact=Jose").await, 0);
    let r = c.patch(format!("{base}/Patient/j")).header("Content-Type", "application/fhir+json")
        .body(r#"{"resourceType":"Parameters","parameter":[]}"#).send().await.unwrap();
    assert_eq!(r.status(), 415);
}

/// Concurrent writes to one resource: without If-Match the last wins and
/// every one is a version (none a 409); concurrent patches all apply; with
/// the same If-Match only one succeeds, the others are a 412.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_concurrent_writes_to_one_resource() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let put = |n: usize, if_match: Option<&'static str>| {
        let c = c.clone();
        let url = format!("{base}/Patient/c");
        async move {
            let mut r = c.put(url).header("Content-Type", "application/fhir+json")
                .body(json!({"resourceType": "Patient", "id": "c", "name": [{"text": n.to_string()}]}).to_string());
            if let Some(m) = if_match {
                r = r.header("If-Match", m);
            }
            r.send().await.unwrap().status().as_u16()
        }
    };
    let statuses = futures_util::future::join_all((0..30).map(|n| put(n, None))).await;
    assert!(statuses.iter().all(|s| *s == 200 || *s == 201), "{statuses:?}");
    let h: Value = c.get(format!("{base}/Patient/c/_history")).send().await.unwrap().json().await.unwrap();
    assert_eq!(h["total"], 30, "every write a version");

    let patch = |n: usize| {
        let c = c.clone();
        let url = format!("{base}/Patient/c");
        async move {
            c.patch(url).header("Content-Type", "application/json-patch+json")
                .body(json!([{"op": "add", "path": "/name/-", "value": {"text": format!("p{n}")}}]).to_string())
                .send().await.unwrap().status().as_u16()
        }
    };
    let statuses = futures_util::future::join_all((0..20).map(patch)).await;
    assert!(statuses.iter().all(|s| *s == 200), "{statuses:?}");
    let p: Value = c.get(format!("{base}/Patient/c")).send().await.unwrap().json().await.unwrap();
    assert_eq!(p["name"].as_array().unwrap().len(), 21, "no patch lost");

    let statuses = futures_util::future::join_all((0..10).map(|n| put(n, Some("W/\"50\"")))).await;
    assert_eq!(statuses.iter().filter(|s| **s == 200).count(), 1, "{statuses:?}");
    assert!(statuses.iter().all(|s| *s == 200 || *s == 412), "{statuses:?}");
}

/// A reference to this server by its absolute URL matches like the local
/// reference (`subject=http://host/Patient/x` = `subject=Patient/x`).
#[tokio::test]
async fn test_absolute_reference_to_this_server() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "x"})).await;
    create(&c, &base, "Observation", &json!({"resourceType": "Observation", "status": "final", "code": {"text": "t"},
        "subject": {"reference": "Patient/x"}})).await;
    for q in [format!("subject={base}/Patient/x"), "subject=Patient/x".into(), format!("subject={base}/Patient/x,Patient/y")] {
        let b: Value = c.get(format!("{base}/Observation?{q}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(b["total"], 1, "{q}");
    }
    let b: Value = c.get(format!("{base}/Patient?_has:Observation:subject:status=final")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 1);
}

/// `$export` takes the Bulk Data IG's parameters it supports; anything else,
/// or a `_type` that isn't an R4 type, is a 400 instead of an export of
/// something other than what was asked.
#[tokio::test]
async fn test_export_parameters_are_checked() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let status = |q: &str| {
        let c = c.clone();
        let url = format!("{base}/{q}");
        async move { c.get(url).send().await.unwrap().status().as_u16() }
    };
    for q in ["$export?_type=Foo", "$export?_type=Patient,Foo", "$export?bogus=1", "Patient/$export?patient=x"] {
        assert_eq!(status(q).await, 400, "{q}");
    }
    for q in ["$export?_type=Patient", "$export?_since=2020-01-01T00:00:00Z&_outputFormat=ndjson", "Patient/$export"] {
        assert_eq!(status(q).await, 200, "{q}");
    }
}

/// Compartment membership follows the R4 elements (EpisodeOfCare.patient,
/// Task.for, …): `$everything` and a patient-scoped view find them, through
/// the index's compartment rows whatever the search parameter is called.
#[tokio::test]
async fn test_everything_finds_every_compartment_member() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "x"})).await;
    create(&c, &base, "EpisodeOfCare", &json!({"resourceType": "EpisodeOfCare", "status": "active", "patient": {"reference": "Patient/x"}})).await;
    create(&c, &base, "Task", &json!({"resourceType": "Task", "status": "requested", "intent": "order", "for": {"reference": "Patient/x"}})).await;
    create(&c, &base, "NutritionOrder", &json!({"resourceType": "NutritionOrder", "status": "active", "intent": "order",
        "dateTime": "2024-01-01", "patient": {"reference": "Patient/x"}})).await;
    let b: Value = c.get(format!("{base}/Patient/x/$everything")).send().await.unwrap().json().await.unwrap();
    let mut types: Vec<&str> = b["entry"].as_array().unwrap().iter().map(|e| e["resource"]["resourceType"].as_str().unwrap()).collect();
    types.sort();
    assert_eq!(types, ["EpisodeOfCare", "NutritionOrder", "Patient", "Task"], "{b}");
}

/// A transaction names a resource once (http.html: overlapping identities fail
/// the transaction): a PUT and a DELETE of one resource were both done, two PUTs
/// stored two versions. Refused whole, nothing stored or indexed.
#[tokio::test]
async fn test_transaction_names_a_resource_once() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "there", "gender": "male"})).await;
    let put = |id: &str, g: &str| json!({"request": {"method": "PUT", "url": format!("Patient/{id}")},
                                         "resource": {"resourceType": "Patient", "id": id, "gender": g}});
    let del = |id: &str| json!({"request": {"method": "DELETE", "url": format!("Patient/{id}")}});
    let found = json!({"request": {"method": "POST", "url": "Patient", "ifNoneExist": "_id=there"},
                       "resource": {"resourceType": "Patient", "gender": "male"}});
    for (what, entries) in [
        ("PUT, DELETE", vec![put("gone", "other"), del("gone")]),
        ("PUT twice", vec![put("gone", "other"), put("gone", "unknown")]),
        ("DELETE twice", vec![del("there"), del("there")]),
        ("a conditional create's match, then DELETE", vec![found.clone(), del("there")]),
        ("PUT, then a conditional create that matches it", vec![put("there", "male"), found.clone()]),
    ] {
        let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": entries});
        let r = c.post(&base).header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap();
        assert_eq!(r.status(), 400, "{what}");
        let b: Value = r.json().await.unwrap();
        assert!(b["issue"][0]["diagnostics"].as_str().unwrap().contains("appear in a transaction once"), "{what}: {b}");
    }
    assert_eq!(c.get(format!("{base}/Patient/gone")).send().await.unwrap().status(), 404);
    assert_eq!(c.get(format!("{base}/Patient/there")).send().await.unwrap().status(), 200);
    let b: Value = c.get(format!("{base}/Patient?gender=other,unknown")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 0, "{b}");
    // Two conditional creates with one condition are refused, found or not
    // (finding nothing, both were created); two conditions that find one
    // resource write it no times, both 200 with what they found.
    let cc = |q: &str| json!({"request": {"method": "POST", "url": "Patient", "ifNoneExist": q},
                              "resource": {"resourceType": "Patient", "gender": "female"}});
    for q in ["_id=there", "_id=nobody"] {
        let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [cc(q), cc(q)]});
        let r = c.post(&base).header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap();
        assert_eq!(r.status(), 400, "{q}");
        let b: Value = r.json().await.unwrap();
        assert!(b["issue"][0]["diagnostics"].as_str().unwrap().contains("one condition in a transaction once"), "{b}");
    }
    let b: Value = c.get(format!("{base}/Patient?gender=female")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 0, "nothing created: {b}");
    let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [cc("_id=there"), cc("_id=there&gender=male")]});
    let r = c.post(&base).header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let b: Value = r.json().await.unwrap();
    for e in 0..2 {
        assert_eq!(b["entry"][e]["response"]["status"], "200 OK", "{b}");
        assert_eq!(b["entry"][e]["response"]["location"], "Patient/there", "{b}");
    }
    // Different resources, and one id under two types, are fine.
    let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [
        put("a", "other"), put("b", "other"),
        {"request": {"method": "PUT", "url": "Group/a"}, "resource": {"resourceType": "Group", "id": "a", "type": "person", "actual": true}}]});
    let r = c.post(&base).header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap();
    assert_eq!(r.status(), 200);
}

/// A reference to a conditional create's fullUrl, in a transaction, names what
/// it stands for (bundle.html, transaction processing): the resource its
/// `ifNoneExist` found, or, finding nothing, the one it made.
#[tokio::test]
async fn test_transaction_reference_to_a_conditional_create() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "known",
        "identifier": [{"system": "urn:x", "value": "known"}]})).await;
    for (value, existing) in [("known", true), ("new", false)] {
        let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [
            {"fullUrl": "urn:uuid:5f1c3b1e-0000-4000-8000-000000000001",
             "resource": {"resourceType": "Patient", "identifier": [{"system": "urn:x", "value": value}]},
             "request": {"method": "POST", "url": "Patient", "ifNoneExist": format!("identifier=urn:x|{value}")}},
            {"resource": {"resourceType": "Observation", "status": "final", "code": {"text": value},
                          "subject": {"reference": "urn:uuid:5f1c3b1e-0000-4000-8000-000000000001"}},
             "request": {"method": "POST", "url": "Observation"}}]});
        let r = c.post(&base).header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap();
        assert_eq!(r.status(), 200, "{value}");
        let b: Value = r.json().await.unwrap();
        let (status, location) = (&b["entry"][0]["response"]["status"], b["entry"][0]["response"]["location"].as_str().unwrap());
        let patient = location.split('/').nth(1).unwrap();
        if existing {
            assert_eq!((status.as_str().unwrap(), patient), ("200 OK", "known"), "{b}");
        } else {
            assert_eq!(status, "201 Created", "{b}");
            assert_ne!(patient, "known", "{b}");
        }
        let obs = b["entry"][1]["response"]["location"].as_str().unwrap().split('/').nth(1).unwrap().to_string();
        let o: Value = c.get(format!("{base}/Observation/{obs}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(o["subject"]["reference"], format!("Patient/{patient}"), "{value}: {o}");
        // And searched by it.
        let s: Value = c.get(format!("{base}/Observation?subject=Patient/{patient}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(s["total"], 1, "{value}: {s}");
    }
    let s: Value = c.get(format!("{base}/Patient?identifier=urn:x|known")).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["total"], 1, "the match made no second: {s}");
}

/// Writes to one resource at once lose none: each is made against the version
/// it read, by a compare-and-swap in the store. An update and a PATCH by id go
/// one at a time (`ResourceLocks`), a conditional update and a conditional
/// PATCH's search don't; so they meet at the compare-and-swap, each kind with
/// itself and the ones by id with conditional updates. A write that loses is
/// answered 412 (made against a version: If-Match, or the one its criteria
/// found) or made again on the new one (an update or PATCH by id without
/// If-Match; 409 after a few). After each round, the writes answered 200
/// made the versions 2 to 1 + their count, one each, and each version holds
/// its write (a PATCH adds a name; an update replaces them).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_writes_at_once_to_one_resource_lose_none() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    const AT_ONCE: usize = 8;
    const ROUNDS: usize = 10;
    // Each write waits before its compare-and-swap, having read its version:
    // the others read the same one meanwhile (else, microseconds apart, they
    // rarely meet there).
    sazare_server::test_hooks::pause_writes_to("lose-none-", std::time::Duration::from_millis(20));
    // A connection each, open before the writes, so that they start together.
    let warm = (0..AT_ONCE).map(|_| tokio::spawn(c.get(format!("{base}/health")).send()));
    for w in warm.collect::<Vec<_>>() {
        w.await.unwrap().unwrap();
    }
    // Each round's writes: the kinds of its first and second half.
    let rounds = [
        ("patch", "patch"),
        ("conditional patch", "conditional patch"),
        ("conditional update", "conditional update"),
        ("if-match", "if-match"),
        ("patch", "conditional update"),
        ("update", "conditional update"),
    ];
    let mut lost: std::collections::BTreeMap<(&str, &str), usize> = Default::default();
    for (first, second) in rounds {
        for round in 0..ROUNDS {
            let id = format!("lose-none-{}-{}-{round}", first.replace(' ', "-"), second.replace(' ', "-"));
            let mrn = format!("mrn-{id}");
            create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": id,
                "identifier": [{"system": "urn:mrn", "value": mrn}], "name": [{"family": "First"}]})).await;
            let together = std::sync::Arc::new(tokio::sync::Barrier::new(AT_ONCE));
            let writes: Vec<_> = (0..AT_ONCE)
                .map(|i| {
                    let kind = if i < AT_ONCE / 2 { first } else { second };
                    let family = format!("W{i}");
                    let add = json!([{"op": "add", "path": "/name/-", "value": {"family": family}}]).to_string();
                    let put = json!({"resourceType": "Patient", "id": id,
                        "identifier": [{"system": "urn:mrn", "value": mrn}], "name": [{"family": family}]})
                    .to_string();
                    let (by_id, by_condition) = (format!("{base}/Patient/{id}"), format!("{base}/Patient?identifier=urn:mrn|{mrn}"));
                    let request = match kind {
                        "patch" => c.patch(by_id).header("Content-Type", "application/json-patch+json").body(add),
                        "conditional patch" => c.patch(by_condition).header("Content-Type", "application/json-patch+json").body(add),
                        "conditional update" => c.put(by_condition).header("Content-Type", "application/fhir+json").body(put),
                        "update" => c.put(by_id).header("Content-Type", "application/fhir+json").body(put),
                        _ => c.put(by_id).header("Content-Type", "application/fhir+json").header("If-Match", "W/\"1\"").body(put),
                    };
                    let together = together.clone();
                    tokio::spawn(async move {
                        together.wait().await;
                        let r = request.send().await.unwrap();
                        let status = r.status().as_u16();
                        let body: Value = r.json().await.unwrap();
                        (kind, family, status, body["meta"]["versionId"].as_str().map(str::to_string))
                    })
                })
                .collect();
            let mut written = Vec::new();
            for w in writes {
                let (kind, family, status, version) = w.await.unwrap();
                match (kind, status) {
                    (_, 200) => written.push((kind, family, version.unwrap().parse::<usize>().unwrap())),
                    ("patch" | "update", 409) | ("conditional patch" | "conditional update" | "if-match", 412) => {
                        *lost.entry((first, second)).or_default() += 1
                    }
                    _ => panic!("{first}/{second}: the {kind} answered {status}"),
                }
            }
            let b: Value = c.get(format!("{base}/Patient/{id}")).send().await.unwrap().json().await.unwrap();
            let h: Value = c.get(format!("{base}/Patient/{id}/_history")).send().await.unwrap().json().await.unwrap();
            let n = written.len();
            assert!(n >= 1, "{first}/{second}: none of {AT_ONCE} written");
            assert_eq!(b["meta"]["versionId"], (1 + n).to_string(), "{first}/{second}: {n} answered 200: {b}");
            // The current resource is its last version. Shown to fail alone: a store whose
            // PUT kept the current row's names (versionId and history right) fails only
            // here in the rounds of updates alone (conditional update, if-match); with
            // this check left out, only a mixed round caught it, by a PATCH's names.
            let last: Value = c.get(format!("{base}/Patient/{id}/_history/{}", 1 + n)).send().await.unwrap().json().await.unwrap();
            assert_eq!(b["name"], last["name"], "{first}/{second}: the current resource is not its last version");
            assert_eq!(h["total"], 1 + n, "{first}/{second}: {n} answered 200: {h}");
            if first == "if-match" {
                assert_eq!(n, 1, "two writes to version 1 both answered 200");
            }
            // One version each, none lost or made twice, and each holds its
            // write (a PATCH made against the version before it).
            let mut versions: Vec<usize> = written.iter().map(|(_, _, v)| *v).collect();
            versions.sort();
            assert_eq!(versions, (2..=1 + n).collect::<Vec<_>>(), "{first}/{second}: {written:?}");
            let names_at = |version: usize| {
                let (c, base, id) = (c.clone(), base.clone(), id.clone());
                async move {
                    let v: Value = c.get(format!("{base}/Patient/{id}/_history/{version}")).send().await.unwrap().json().await.unwrap();
                    v["name"].as_array().unwrap().iter().map(|n| n["family"].as_str().unwrap().to_string()).collect::<Vec<_>>()
                }
            };
            for (kind, family, version) in &written {
                let names = names_at(*version).await;
                // A PATCH applied to the version before it: that one's names
                // and its own (not to one another write had replaced).
                let expected = match *kind {
                    "patch" | "conditional patch" => [names_at(version - 1).await, vec![family.clone()]].concat(),
                    _ => vec![family.clone()],
                };
                assert_eq!(names, expected, "{first}/{second}: version {version}, by a {kind} of {family}");
            }
            // The index holds the last version: found by each of its names, and
            // by none only an earlier version had. (Not shown to fail alone: the
            // writes here meet at the compare-and-swap, and rarely between a
            // write's store and index writes, even paused there; an index written
            // from what a write had, not from the store, passed it.
            // test_the_index_follows_the_store_when_writes_meet pauses one write
            // there, and fails on that.)
            let current = names_at(1 + n).await;
            let mut earlier = Vec::new();
            for version in 1..=n {
                earlier.extend(names_at(version).await.into_iter().filter(|f| !current.contains(f)));
            }
            for (family, want) in current.iter().map(|f| (f, 1)).chain(earlier.iter().map(|f| (f, 0))) {
                let s: Value = c.get(format!("{base}/Patient?_id={id}&family={family}")).send().await.unwrap().json().await.unwrap();
                assert_eq!(s["total"], want, "{first}/{second}: the index, searched by {family} (last version's: {current:?})");
            }
        }
    }
    // How often a write lost the race (else this tests little): each kind made
    // against one version, alone and against a conditional update.
    eprintln!("lost the race, of {} each: {lost:?}", AT_ONCE * ROUNDS);
    for kinds in rounds.into_iter().filter(|kinds| *kinds != ("patch", "patch")) {
        assert!(lost.get(&kinds).copied().unwrap_or(0) > 0, "{kinds:?}: no write lost a race in {ROUNDS} rounds");
    }
}

/// The index holds what the store holds, also when writes to one resource
/// meet between a write to the store and its write to the index: each write
/// indexes what the store holds once it has the index. A write paused there,
/// of each kind, while another stores a later version: the index then holds
/// the later one. (Each writing its own copy, a delete then a PUT left the
/// resource out of searches, and a conditional update then an update left it
/// found by the conditional update's contents, until a rebuild.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_the_index_follows_the_store_when_writes_meet() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let found = |id: &str, family: &str| {
        let (c, url) = (c.clone(), format!("{base}/Patient?_id={id}&family={family}"));
        async move {
            let s: Value = c.get(url).send().await.unwrap().json().await.unwrap();
            s["total"].as_u64().unwrap()
        }
    };
    let patient = |id: &str, family: &str| {
        json!({"resourceType": "Patient", "id": id, "identifier": [{"system": "urn:follows", "value": id}],
            "name": [{"family": family}]})
    };
    let fhir = "application/fhir+json";
    let pause = std::time::Duration::from_millis(500);
    let between = std::time::Duration::from_millis(150);
    // Each kind of write, paused between its store and index writes.
    let kinds = [
        "delete",
        "conditional delete",
        "conditional update",
        "update",
        "patch",
        "batch update",
        "batch delete",
        "transaction",
        "import",
    ];
    for kind in kinds {
        let id = format!("follows-{}", kind.replace(' ', "-"));
        let (by_id, by_condition) = (format!("{base}/Patient/{id}"), format!("{base}/Patient?identifier=urn:follows|{id}"));
        let r = c.put(&by_id).header("Content-Type", fhir).body(patient(&id, "First").to_string()).send().await.unwrap();
        assert_eq!(r.status(), 201, "{kind}");
        let entry_in = |kind: &str, method: &str, body: Option<Value>| {
            let mut e = json!({"request": {"method": method, "url": format!("Patient/{id}")}});
            if let Some(b) = body {
                e["resource"] = b;
            }
            json!({"resourceType": "Bundle", "type": kind, "entry": [e]}).to_string()
        };
        let entry = |method: &str, body: Option<Value>| entry_in("batch", method, body);
        let paused = match kind {
            "delete" => c.delete(&by_id),
            "conditional delete" => c.delete(&by_condition),
            "conditional update" => c.put(&by_condition).header("Content-Type", fhir).body(patient(&id, "Paused").to_string()),
            "update" => c.put(&by_id).header("Content-Type", fhir).body(patient(&id, "Paused").to_string()),
            "patch" => c
                .patch(&by_id)
                .header("Content-Type", "application/json-patch+json")
                .body(json!([{"op": "add", "path": "/name/-", "value": {"family": "Paused"}}]).to_string()),
            "batch update" => c.post(&base).header("Content-Type", fhir).body(entry("PUT", Some(patient(&id, "Paused")))),
            "batch delete" => c.post(&base).header("Content-Type", fhir).body(entry("DELETE", None)),
            "transaction" => c.post(&base).header("Content-Type", fhir).body(entry_in("transaction", "PUT", Some(patient(&id, "Paused")))),
            _ => c.post(format!("{base}/$import")).header("Content-Type", "application/fhir+ndjson").body(format!("{}\n", patient(&id, "Paused"))),
        };
        sazare_server::test_hooks::pause_next_index_write(&id, pause);
        let paused = tokio::spawn(paused.send());
        tokio::time::sleep(between).await;
        // The later write: by id, or by its condition where the paused write
        // holds the resource by id (an update or PATCH by id, one at a time).
        let last = patient(&id, "Last").to_string();
        let later = match kind {
            "update" | "patch" => c.put(&by_condition),
            _ => c.put(&by_id),
        };
        let later = later.header("Content-Type", fhir).body(last).send().await.unwrap();
        assert!(later.status().is_success(), "{kind}: the later write answered {}", later.status());
        // They met: the later write was stored while the paused one waited
        // (else this passes on a defect it guards, with a late later write).
        assert!(!paused.is_finished(), "{kind}: the paused write was done before the later one was answered: they didn't meet");
        let paused = paused.await.unwrap().unwrap();
        assert!(paused.status().is_success(), "{kind}: the paused write answered {}", paused.status());
        let b: Value = c.get(&by_id).send().await.unwrap().json().await.unwrap();
        assert_eq!(b["name"], json!([{"family": "Last"}]), "{kind}: the later write is stored last: {b}");
        assert_eq!(
            (found(&id, "Last").await, found(&id, "Paused").await, found(&id, "First").await),
            (1, 0, 0),
            "{kind}: the index holds what the store holds"
        );
    }
}

/// A write the index couldn't take (a read of the store or the index's write
/// failed) is indexed again by the next mark, which doesn't move the point the
/// index matches past it until it is: a crash meanwhile finds it again by the
/// store's changes. (It was a warning only, and the mark moved past it,
/// forgetting the changes: missing until a rebuild.)
#[tokio::test]
async fn test_a_write_the_index_missed_is_indexed_again() {
    let (base, _dir, state) = start_test_server_with_state().await;
    let c = reqwest::Client::new();
    let id = "missed";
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
    sazare_server::consistency::mark(&state).await.unwrap();
    let synced = state.index.lock().await.synced().unwrap();

    // Its index write fails, and the next one (the mark's) too.
    sazare_server::test_hooks::fail_index_writes(id, 2);
    assert_eq!(put("Second").await.unwrap().status(), 200);
    assert_eq!((found("Second").await, found("First").await), (0, 1), "the index missed the write");
    assert!(sazare_server::consistency::mark(&state).await.is_err(), "a mark with a resource left unindexed says so");
    assert_eq!(state.index.lock().await.synced().unwrap(), synced, "the point stays before the missed write");
    let changed = state.store.changed_since(synced.unwrap()).unwrap();
    assert!(changed.contains(&("Patient".to_string(), id.to_string())), "the store's change is kept: {changed:?}");
    assert_eq!(found("Second").await, 0);

    // The next mark indexes it, then moves on.
    sazare_server::consistency::mark(&state).await.unwrap();
    assert_eq!((found("Second").await, found("First").await), (1, 0), "indexed again from the store");
    assert_ne!(state.index.lock().await.synced().unwrap(), synced);
    assert!(state.unindexed.list().is_empty());
}

/// A batch's PUT without `ifMatch`, and a conditional update creating under
/// its body's id, write against the version they read (compare-and-swap):
/// two at once to one resource, the batch's second reads again and writes
/// the next version, the second create is refused as one naming an existing
/// resource (409). Each wrote unchecked, and the second's history row
/// clashed with the first's: a 500.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_batch_puts_and_conditional_creates_at_once() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let fhir = "application/fhir+json";
    let patient = |id: &str, family: &str| {
        json!({"resourceType": "Patient", "id": id, "identifier": [{"system": "urn:clash", "value": id}],
            "name": [{"family": family}]})
    };
    // Both read the version before either writes.
    sazare_server::test_hooks::pause_writes_to("clash-", std::time::Duration::from_millis(300));

    let id = "clash-batch";
    let r = c.put(format!("{base}/Patient/{id}")).header("Content-Type", fhir).body(patient(id, "First").to_string()).send().await.unwrap();
    assert_eq!(r.status(), 201);
    let batch = |family: &str| {
        let b = json!({"resourceType": "Bundle", "type": "batch", "entry": [
            {"request": {"method": "PUT", "url": format!("Patient/{id}")}, "resource": patient(id, family)}]});
        c.post(&base).header("Content-Type", fhir).body(b.to_string()).send()
    };
    let (a, b) = tokio::join!(batch("A"), batch("B"));
    for r in [a, b] {
        let r: Value = r.unwrap().json().await.unwrap();
        assert_eq!(r["entry"][0]["response"]["status"], "200 OK", "{r}");
    }
    let now: Value = c.get(format!("{base}/Patient/{id}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(now["meta"]["versionId"], "3", "both stored, one after the other: {now}");

    let id = "clash-cond";
    let create = || {
        c.put(format!("{base}/Patient?identifier=urn:clash|{id}"))
            .header("Content-Type", fhir)
            .body(patient(id, "Created").to_string())
            .send()
    };
    let (a, b) = tokio::join!(create(), create());
    let mut statuses = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [201, 409], "one creates, the other is refused");
}

/// A PUT's body carries the URL's id (http.html, update: no id, or another, is
/// a 400), as a REST update and as a Bundle entry; it was stored under the URL's.
#[tokio::test]
async fn test_put_body_without_id() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let r = c.put(format!("{base}/Patient/noid")).header("Content-Type", "application/fhir+json")
        .body(json!({"resourceType": "Patient"}).to_string()).send().await.unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(c.get(format!("{base}/Patient/noid")).send().await.unwrap().status(), 404);
    for t in ["transaction", "batch"] {
        let bundle = json!({"resourceType": "Bundle", "type": t, "entry": [
            {"request": {"method": "PUT", "url": "Patient/noid"}, "resource": {"resourceType": "Patient"}}]});
        let r = c.post(&base).header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap();
        let code = r.status().as_u16();
        let b: Value = r.json().await.unwrap();
        // A transaction is refused whole; a batch answers 200 with the entry's 400.
        let (want, status, why) = if t == "batch" {
            (200, b["entry"][0]["response"]["status"].as_str().unwrap_or(""), b["entry"][0]["response"]["outcome"].to_string())
        } else {
            (400, "400", b["issue"].to_string())
        };
        assert_eq!(code, want, "{t}: {b}");
        assert!(status.starts_with("400") && why.contains("has no id"), "{t}: {b}");
    }
    assert_eq!(c.get(format!("{base}/Patient/noid")).send().await.unwrap().status(), 404);
    // A conditional update's body may leave the id out (http.html: "The resource MAY contain an id element").
    let r = c.put(format!("{base}/Patient?_id=noid")).header("Content-Type", "application/fhir+json")
        .body(json!({"resourceType": "Patient"}).to_string()).send().await.unwrap();
    assert_eq!(r.status(), 201);
}

/// Up to 1000 comma-separated values in one parameter search correctly
/// (SQLite caps a compound SELECT at 500 terms: they were a 500); more are a
/// 400.
#[tokio::test]
async fn test_long_lists_of_values() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "real", "name": [{"family": "Zed"}]})).await;
    let list = |n: usize, real: &str| (0..n - 1).map(|i| format!("x{i}")).chain([real.to_string()]).collect::<Vec<_>>().join(",");
    for q in [format!("_id={}", list(1000, "real")), format!("family={}", list(1000, "Ze")), format!("_id={}", list(450, "real"))] {
        let b: Value = c.get(format!("{base}/Patient?{q}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(b["total"], 1, "{}", &q[..20]);
    }
    let r = c.get(format!("{base}/Patient?_id={}", list(1001, "real"))).send().await.unwrap();
    assert_eq!(r.status(), 400);
}

/// Input edges: a NUL in a search value is a 400 (full-text search failed
/// on it with a 500); forwarded headers only set an http(s) scheme and a
/// plain host in the links; chains and _has have the value-count cap too.
#[tokio::test]
async fn test_input_edges() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    for q in ["Patient?_content=a%00b", "Patient?family=a%00"] {
        assert_eq!(c.get(format!("{base}/{q}")).send().await.unwrap().status(), 400, "{q}");
    }
    let b: Value = c.get(format!("{base}/Patient"))
        .header("X-Forwarded-Proto", "javascript")
        .header("X-Forwarded-Host", "evil.example/x y")
        .send().await.unwrap().json().await.unwrap();
    let link = b["link"][0]["url"].as_str().unwrap();
    assert!(link.starts_with("http://127.0.0.1:"), "{link}");
    let b: Value = c.get(format!("{base}/Patient"))
        .header("X-Forwarded-Proto", "HTTPS, http")
        .header("X-Forwarded-Host", "fhir.example.org, internal")
        .send().await.unwrap().json().await.unwrap();
    assert!(b["link"][0]["url"].as_str().unwrap().starts_with("https://fhir.example.org/"), "{b}");
    let many = (0..1001).map(|i| format!("c{i}")).collect::<Vec<_>>().join(",");
    let r = c.get(format!("{base}/Patient?_has:Observation:subject:code={many}")).send().await.unwrap();
    assert_eq!(r.status(), 400);
}

/// Unsupported search features are `not-supported`, like an unknown
/// parameter; a malformed value is `invalid`.
#[tokio::test]
async fn test_unsupported_search_issue_codes() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let code = |q: &str| {
        let c = c.clone();
        let url = format!("{base}/{q}");
        async move { c.get(url).send().await.unwrap().json::<Value>().await.unwrap()["issue"][0]["code"].clone() }
    };
    for q in ["Patient?_filter=x", "Patient?bogus=1", "Patient?gender:text=x"] {
        assert_eq!(code(q).await, "not-supported", "{q}");
    }
    assert_eq!(code("Patient?birthdate=notadate").await, "invalid");
}

/// A chain written without types (`subject.family`) searches like the typed
/// one; an ambiguous one says which type to name.
#[tokio::test]
async fn test_chains_without_types() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "p", "name": [{"family": "Doe"}]})).await;
    create(&c, &base, "Observation", &json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"},
        "subject": {"reference": "Patient/p"}})).await;
    for q in ["subject.family=Doe", "subject:Patient.family=Doe", "patient.family=doe"] {
        let b: Value = c.get(format!("{base}/Observation?{q}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(b["total"], 1, "{q}: {b}");
    }
    let r = c.get(format!("{base}/Observation?performer.family=Doe")).send().await.unwrap();
    assert_eq!(r.status(), 400);
    let b: Value = r.json().await.unwrap();
    assert!(b["issue"][0]["diagnostics"].as_str().unwrap().contains("performer:"), "{b}");
}

/// The dashboard's tab icon is served, without credentials, as SVG.
#[tokio::test]
async fn test_favicon() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    for p in ["favicon.svg", "favicon.ico"] {
        let r = c.get(format!("{base}/{p}")).send().await.unwrap();
        assert_eq!(r.status(), 200, "{p}");
        assert_eq!(r.headers()["content-type"], "image/svg+xml", "{p}");
        assert!(r.text().await.unwrap().starts_with("<svg"), "{p}");
    }
    let page = c.get(format!("{base}/")).send().await.unwrap().text().await.unwrap();
    assert!(page.contains(r#"href="/favicon.svg""#));
}

/// $import writes in batches: the same id twice in a file is two versions,
/// and everything is readable and searchable afterwards.
#[tokio::test]
async fn test_import_batches_keep_versions() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let mut body = String::new();
    for i in 0..2500 {
        body.push_str(&format!("{{\"resourceType\":\"Patient\",\"id\":\"b{i}\",\"gender\":\"male\"}}\n"));
    }
    body.push_str("{\"resourceType\":\"Patient\",\"id\":\"b7\",\"gender\":\"female\"}\n");
    body.push_str("{\"resourceType\":\"Patient\",\"gender\":5}\n");
    let r = c.post(format!("{base}/$import")).header("Content-Type", "application/fhir+ndjson").body(body)
        .send().await.unwrap();
    let out: Value = r.json().await.unwrap();
    assert_eq!(out["issue"][0]["diagnostics"], "2501 resources imported, 1 error", "{out}");
    assert!(out["issue"][1]["diagnostics"].as_str().unwrap().starts_with("line 2502"), "{out}");
    let p: Value = c.get(format!("{base}/Patient/b7")).send().await.unwrap().json().await.unwrap();
    assert_eq!(p["meta"]["versionId"], "2", "{p}");
    assert_eq!(p["gender"], "female");
    let h: Value = c.get(format!("{base}/Patient/b7/_history")).send().await.unwrap().json().await.unwrap();
    assert_eq!(h["entry"].as_array().unwrap().len(), 2, "{h}");
    let n: Value = c.get(format!("{base}/Patient?gender=male&_summary=count")).send().await.unwrap().json().await.unwrap();
    assert_eq!(n["total"], 2499, "{n}");
}

/// The dashboard's list: the newest first, paged, with the kept count as the
/// total; `$status` counts follow creates, updates and deletes.
#[tokio::test]
async fn test_dashboard_lists_newest_first_with_kept_counts() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    for id in ["a", "b", "c"] {
        create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": id})).await;
    }
    // Updating `a` makes it the newest; it is still one Patient.
    let r = c.put(format!("{base}/Patient/a")).json(&json!({"resourceType": "Patient", "id": "a", "gender": "male"}))
        .send().await.unwrap();
    assert_eq!(r.status(), 200);
    let page: Value = c.get(format!("{base}/$browse/Patient?_count=2")).send().await.unwrap().json().await.unwrap();
    assert_eq!(page["total"], 3, "{page}");
    let ids: Vec<&str> = page["entries"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["a", "c"], "{page}");
    let next: Value = c.get(format!("{base}/$browse/Patient?_count=2&_offset=2")).send().await.unwrap().json().await.unwrap();
    assert_eq!(next["entries"][0]["id"], "b", "{next}");

    assert_eq!(c.delete(format!("{base}/Patient/b")).send().await.unwrap().status(), 204);
    let status: Value = c.get(format!("{base}/$status")).send().await.unwrap().json().await.unwrap();
    let patients = status["resourceCounts"].as_array().unwrap().iter().find(|t| t["type"] == "Patient").unwrap();
    assert_eq!(patients["count"], 2, "{status}");
    assert_eq!(status["totalResources"], 2, "{status}");
}

/// A chain's terminal parameter takes its modifiers; an unknown `_` parameter
/// at the end is refused; the history of an id that never existed is a 404.
#[tokio::test]
async fn test_chain_modifiers_and_missing_history() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "cp", "name": [{"family": "Doe"}]})).await;
    create(&c, &base, "Observation", &json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"},
        "subject": {"reference": "Patient/cp"}})).await;
    for (q, n) in [
        ("subject:Patient.family:exact=Doe", 1),
        ("subject:Patient.family:exact=doe", 0),
        ("subject:Patient.family:contains=o", 1),
        ("subject:Patient.birthdate:missing=true", 1),
        ("subject.family:exact=Doe", 1),
    ] {
        let b: Value = c.get(format!("{base}/Observation?{q}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(b["total"], n, "{q}: {b}");
    }
    assert_eq!(c.get(format!("{base}/Observation?subject:Patient._bogus=1")).send().await.unwrap().status(), 400);
    assert_eq!(c.get(format!("{base}/Observation/no-such/_history")).send().await.unwrap().status(), 404);
}

/// `Prefer: return=minimal | OperationOutcome` on writes; the history records
/// a create by PUT as a PUT; conditional references resolve (or fail).
#[tokio::test]
async fn test_prefer_history_method_and_conditional_references() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let post = |body: Value, prefer: &'static str| {
        c.post(format!("{base}/Patient")).header("Prefer", prefer).json(&body).send()
    };
    let r = post(json!({"resourceType": "Patient"}), "return=minimal").await.unwrap();
    assert_eq!(r.status(), 201);
    assert!(r.headers().contains_key("location") && r.headers().contains_key("etag"));
    assert_eq!(r.text().await.unwrap(), "");
    let r = post(json!({"resourceType": "Patient"}), "return=OperationOutcome").await.unwrap();
    let o: Value = r.json().await.unwrap();
    assert_eq!(o["resourceType"], "OperationOutcome", "{o}");
    let r = post(json!({"resourceType": "Patient"}), "return=representation").await.unwrap();
    let p: Value = r.json().await.unwrap();
    assert_eq!(p["resourceType"], "Patient");
    // An error keeps its outcome whatever was preferred.
    let r = post(json!({"resourceType": "Patient", "gender": 5}), "return=minimal").await.unwrap();
    assert_eq!(r.status(), 400);
    assert!(!r.text().await.unwrap().is_empty());

    // Created by PUT, then updated: PUT, PUT (newest first).
    for g in ["male", "female"] {
        c.put(format!("{base}/Patient/h")).json(&json!({"resourceType": "Patient", "id": "h", "gender": g})).send().await.unwrap();
    }
    let h: Value = c.get(format!("{base}/Patient/h/_history")).send().await.unwrap().json().await.unwrap();
    let methods: Vec<&str> = h["entry"].as_array().unwrap().iter().map(|e| e["request"]["method"].as_str().unwrap()).collect();
    assert_eq!(methods, ["PUT", "PUT"], "{h}");
    assert_eq!(h["entry"][1]["response"]["status"], "201");

    // Conditional references.
    for (id, mrn) in [("m1", "A"), ("m2", "B"), ("m3", "B")] {
        create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": id,
            "identifier": [{"system": "urn:mrn", "value": mrn}]})).await;
    }
    let obs = |r: &str| json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": {"reference": r}});
    let tx = |r: &str| json!({"resourceType": "Bundle", "type": "transaction", "entry": [
        {"resource": obs(r), "request": {"method": "POST", "url": "Observation"}}]});
    let r = c.post(&base).json(&tx("Patient?identifier=urn:mrn|A")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let b: Value = r.json().await.unwrap();
    let loc = b["entry"][0]["response"]["location"].as_str().unwrap().to_string();
    let stored: Value = c.get(format!("{base}/{}", loc.split("/_history").next().unwrap())).send().await.unwrap().json().await.unwrap();
    assert_eq!(stored["subject"]["reference"], "Patient/m1", "{stored}");
    assert_eq!(c.post(&base).json(&tx("Patient?identifier=urn:mrn|B")).send().await.unwrap().status(), 412);
    assert_eq!(c.post(&base).json(&tx("Patient?identifier=urn:mrn|Z")).send().await.unwrap().status(), 412);
    // A plain create resolves too.
    let r = c.post(format!("{base}/Observation")).json(&obs("Patient?identifier=urn:mrn|A")).send().await.unwrap();
    let o: Value = r.json().await.unwrap();
    assert_eq!(o["subject"]["reference"], "Patient/m1", "{o}");
}

/// Decimals come back as written (R4: a decimal's precision is part of its
/// value): through create, $import, a transaction, a search and $export.
#[tokio::test]
async fn test_decimals_keep_their_precision() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let values = ["5.40", "1.000000000000000000001", "0.000000000000000000001", "1.0e2", "0.0", "-0.00",
        "123456789012345678901234567890", "1e-400"];
    let obs = |id: &str, v: &str| {
        format!(r#"{{"resourceType":"Observation","id":"{id}","status":"final","code":{{"text":"x"}},"valueQuantity":{{"value":{v},"unit":"mg"}}}}"#)
    };
    let raw = |text: String| -> String {
        let at = text.find(r#""value":"#).expect("a value") + 8;
        text[at..].split([',', '}']).next().unwrap().to_string()
    };
    for (i, v) in values.iter().enumerate() {
        let id = format!("d{i}");
        let r = c.put(format!("{base}/Observation/{id}")).header("Content-Type", "application/fhir+json")
            .body(obs(&id, v)).send().await.unwrap();
        assert_eq!(r.status(), 201, "{v}");
        // An exponent is written with its sign (serde_json's form): the same
        // value and the same significant digits.
        let want = if *v == "1.0e2" { "1.0e+2" } else { v };
        assert_eq!(raw(r.text().await.unwrap()), want, "create response");
        let back = c.get(format!("{base}/Observation/{id}")).send().await.unwrap().text().await.unwrap();
        assert_eq!(raw(back), want, "read");
    }
    // $import and a transaction.
    let r = c.post(format!("{base}/$import")).header("Content-Type", "application/fhir+ndjson")
        .body(format!("{}\n", obs("imp", "7.250"))).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(raw(c.get(format!("{base}/Observation/imp")).send().await.unwrap().text().await.unwrap()), "7.250");
    let tx = format!(r#"{{"resourceType":"Bundle","type":"transaction","entry":[{{"resource":{},"request":{{"method":"PUT","url":"Observation/tx"}}}}]}}"#, obs("tx", "3.10"));
    assert_eq!(c.post(&base).header("Content-Type", "application/fhir+json").body(tx).send().await.unwrap().status(), 200);
    assert_eq!(raw(c.get(format!("{base}/Observation/tx")).send().await.unwrap().text().await.unwrap()), "3.10");
    // A search result and $export.
    let s = c.get(format!("{base}/Observation?_id=d0")).send().await.unwrap().text().await.unwrap();
    assert_eq!(raw(s), "5.40");
    let e = c.get(format!("{base}/$export?_type=Observation")).send().await.unwrap().text().await.unwrap();
    assert!(e.contains(r#""value":5.40"#) && e.contains(r#""value":7.250"#), "{e}");
    // PATCH and conditional update keep them too (they parse a Value once;
    // `from_value` re-read numbers as floats: 1e-21).
    let r = c.patch(format!("{base}/Observation/d4")).header("Content-Type", "application/json-patch+json")
        .body(r#"[{"op":"replace","path":"/valueQuantity/value","value":0.000000000000000000001}]"#).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(raw(c.get(format!("{base}/Observation/d4")).send().await.unwrap().text().await.unwrap()), "0.000000000000000000001");
    let r = c.put(format!("{base}/Observation?_id=cu")).header("Content-Type", "application/fhir+json")
        .body(obs("cu", "0.000000000000000000001")).send().await.unwrap();
    assert!(r.status().is_success());
    assert_eq!(raw(c.get(format!("{base}/Observation/cu")).send().await.unwrap().text().await.unwrap()), "0.000000000000000000001");
    // Searching by quantity still compares values, not text.
    let n: Value = c.get(format!("{base}/Observation?value-quantity=5.4")).send().await.unwrap().json().await.unwrap();
    assert_eq!(n["total"], 1, "{n}");
    // Beyond 2^53 the implicit range is below the float spacing: still found.
    let n: Value = c.get(format!("{base}/Observation?value-quantity=123456789012345678901234567890")).send().await.unwrap().json().await.unwrap();
    assert_eq!(n["total"], 1, "{n}");
    // Not numbers: refused, not searched.
    for q in ["NaN", "inf", "1e400", "-inf"] {
        let r = c.get(format!("{base}/Observation?value-quantity={q}")).send().await.unwrap();
        assert_eq!(r.status(), 400, "{q}");
    }
}

/// Conditional references resolve on every write path, not only create,
/// update and transaction: batch entries, PATCH, conditional update, $import.
#[tokio::test]
async fn test_conditional_references_on_every_write_path() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "m1",
        "identifier": [{"system": "urn:mrn", "value": "A"}]})).await;
    let cref = json!({"reference": "Patient?identifier=urn:mrn|A"});
    let obs = |id: &str| json!({"resourceType": "Observation", "id": id, "status": "final", "code": {"text": "x"}, "subject": cref});
    let subject = |id: &str| {
        let c = c.clone();
        let url = format!("{base}/Observation/{id}");
        async move { c.get(url).send().await.unwrap().json::<Value>().await.unwrap()["subject"]["reference"].clone() }
    };
    // Batch, POST and PUT entries.
    let batch = json!({"resourceType": "Bundle", "type": "batch", "entry": [
        {"resource": obs("b1"), "request": {"method": "PUT", "url": "Observation/b1"}},
        {"resource": obs("b2"), "request": {"method": "PUT", "url": "Observation/b2"}},
        {"resource": {"resourceType": "Observation", "status": "final", "code": {"text": "x"},
                      "subject": {"reference": "Patient?identifier=urn:mrn|none"}},
         "request": {"method": "POST", "url": "Observation"}}]});
    let r: Value = c.post(&base).json(&batch).send().await.unwrap().json().await.unwrap();
    assert!(r["entry"][0]["response"]["status"].as_str().unwrap().starts_with("201"), "{r}");
    assert!(r["entry"][2]["response"]["status"].as_str().unwrap().starts_with("412"), "{r}");
    assert_eq!(subject("b1").await, "Patient/m1");
    // PATCH.
    create(&c, &base, "Observation", &json!({"resourceType": "Observation", "id": "p1", "status": "final", "code": {"text": "x"}})).await;
    let r = c.patch(format!("{base}/Observation/p1")).header("Content-Type", "application/json-patch+json")
        .body(json!([{"op": "add", "path": "/subject", "value": cref}]).to_string()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(subject("p1").await, "Patient/m1");
    // Conditional update (creates when nothing matches).
    let r = c.put(format!("{base}/Observation?_id=cu1")).json(&obs("cu1")).send().await.unwrap();
    assert!(r.status().is_success(), "{}", r.status());
    assert_eq!(subject("cu1").await, "Patient/m1");
    // $import.
    let r = c.post(format!("{base}/$import")).header("Content-Type", "application/fhir+ndjson")
        .body(format!("{}\n", obs("i1"))).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(subject("i1").await, "Patient/m1");
}

/// A line `$import` refuses gets the issues a POST of it answers — the same
/// code and expression, every one of them — each said to be of its line.
#[tokio::test]
async fn test_import_refusals_match_a_post() {
    let (base_url, _dir) = start_test_server().await;
    let client = reqwest::Client::new();
    let bad = json!({"resourceType": "Patient", "foo": 1, "birthDate": "bad"});

    let post: Value = client.post(format!("{base_url}/Patient")).json(&bad).send().await.unwrap().json().await.unwrap();
    let posted: Vec<(Value, Value)> = post["issue"].as_array().unwrap().iter().map(|i| (i["code"].clone(), i["expression"].clone())).collect();
    assert!(posted.len() >= 2, "{post}");

    let ndjson = format!("{}\n{}\n", json!({"resourceType": "Patient"}), bad);
    let out: Value = client
        .post(format!("{base_url}/$import"))
        .header("Content-Type", "application/fhir+ndjson")
        .body(ndjson)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let line2: Vec<&Value> = out["issue"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["diagnostics"].as_str().is_some_and(|d| d.starts_with("line 2 ")))
        .collect();
    let imported: Vec<(Value, Value)> = line2.iter().map(|i| (i["code"].clone(), i["expression"].clone())).collect();
    assert_eq!(imported, posted, "{out}");
    // Still one line not imported, however many issues it has.
    assert_eq!(out["extension"][0]["extension"][1]["valueInteger"], 1, "{out}");
}

/// A declared profile sazare hasn't loaded (an unknown URL, another version of
/// a built-in one) is accepted — the HL7 validator only warns — but not
/// silently: the outcome asked for says it wasn't checked, on every write
/// path, and a Bundle entry says so in its `response.outcome`.
#[tokio::test]
async fn test_profile_not_loaded_is_said() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let not_checked = |o: &Value, url: &str| {
        o["issue"].as_array().into_iter().flatten().any(|i| {
            i["severity"] == "warning" && i["diagnostics"].as_str().is_some_and(|d| d.contains(url) && d.contains("not checked"))
        })
    };
    let ooc = "return=OperationOutcome";
    for url in [
        "http://example.org/StructureDefinition/nowhere",
        "http://hl7.org/fhir/us/core/StructureDefinition/us-core-patient|9.0.0",
    ] {
        let p = |id: &str| json!({"resourceType": "Patient", "id": id, "meta": {"profile": [url]}});
        let check = |what: &str, o: Value| assert!(not_checked(&o, url), "{what} {url}: {o}");
        let r = c.post(format!("{base}/Patient")).header("Prefer", ooc).json(&p("x")).send().await.unwrap();
        assert_eq!(r.status(), 201);
        check("POST", r.json().await.unwrap());
        let r = c.put(format!("{base}/Patient/nl")).header("Prefer", ooc).json(&p("nl")).send().await.unwrap();
        assert!(r.status().is_success());
        check("PUT", r.json().await.unwrap());
        let r = c.put(format!("{base}/Patient?_id=nl")).header("Prefer", ooc).json(&p("nl")).send().await.unwrap();
        assert!(r.status().is_success());
        check("conditional PUT", r.json().await.unwrap());
        let patch = json!([{"op": "add", "path": "/gender", "value": "other"}]);
        let r = c.patch(format!("{base}/Patient/nl")).header("Prefer", ooc)
            .header("Content-Type", "application/json-patch+json").body(patch.to_string()).send().await.unwrap();
        assert!(r.status().is_success());
        check("PATCH", r.json().await.unwrap());
        for kind in ["batch", "transaction"] {
            let b = json!({"resourceType": "Bundle", "type": kind, "entry": [
                {"resource": p("b1"), "request": {"method": "PUT", "url": "Patient/b1"}},
                {"resource": {"resourceType": "Patient"}, "request": {"method": "POST", "url": "Patient"}}]});
            let r: Value = c.post(&base).json(&b).send().await.unwrap().json().await.unwrap();
            check(kind, r["entry"][0]["response"]["outcome"].clone());
            // Control: the entry with nothing to say carries no outcome.
            assert!(r["entry"][1]["response"].get("outcome").is_none(), "{kind}: {r}");
        }
    }
    // $import: the warnings of the lines it stored, by line; not of a line
    // it refused.
    let url = "http://example.org/StructureDefinition/nowhere";
    let ndjson = [
        json!({"resourceType": "Patient", "id": "imp1", "meta": {"profile": [url]}}),
        json!({"resourceType": "Patient", "id": "imp2"}),
        json!({"resourceType": "Patient", "id": "imp3", "gender": "f", "meta": {"profile": [url]}}),
    ].iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n");
    let r = c.post(format!("{base}/$import")).header("Content-Type", "application/fhir+ndjson").body(ndjson).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let o: Value = r.json().await.unwrap();
    let warnings: Vec<&str> = o["issue"].as_array().unwrap().iter()
        .filter(|i| i["severity"] == "warning" && i["code"] != "informational")
        .filter_map(|i| i["diagnostics"].as_str()).collect();
    assert!(warnings.len() == 1 && warnings[0].starts_with("line 1 (Patient)") && warnings[0].contains("not checked"), "{o}");

    // A conditional create that finds its match stores nothing: the body's
    // warnings aren't answered (alone, and as a Bundle entry).
    let url = "http://example.org/StructureDefinition/nowhere";
    let p = json!({"resourceType": "Patient", "identifier": [{"system": "urn:x", "value": "cc1"}], "meta": {"profile": [url]}});
    for expect_warning in [true, false] {
        let r = c.post(format!("{base}/Patient")).header("Prefer", ooc).header("If-None-Exist", "identifier=urn:x|cc1")
            .json(&p).send().await.unwrap();
        assert_eq!(r.status(), if expect_warning { 201 } else { 200 });
        let o: Value = r.json().await.unwrap();
        assert_eq!(not_checked(&o, url), expect_warning, "{o}");
    }
    let b = json!({"resourceType": "Bundle", "type": "batch", "entry": [
        {"resource": p, "request": {"method": "POST", "url": "Patient", "ifNoneExist": "identifier=urn:x|cc1"}}]});
    let r: Value = c.post(&base).json(&b).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["entry"][0]["response"]["status"], "200 OK", "{r}");
    assert!(r["entry"][0]["response"].get("outcome").is_none(), "{r}");
    // One warning per profile not loaded, not one per time the body was prepared.
    let r = c.put(format!("{base}/Patient/once")).header("Prefer", ooc)
        .json(&json!({"resourceType": "Patient", "id": "once", "meta": {"profile": [url]}})).send().await.unwrap();
    let o: Value = r.json().await.unwrap();
    assert_eq!(o["issue"].as_array().unwrap().iter().filter(|i| i["severity"] == "warning").count(), 1, "{o}");

    // Control: no profile, no warning.
    let r = c.post(format!("{base}/Patient")).header("Prefer", ooc).json(&json!({"resourceType": "Patient"})).send().await.unwrap();
    let o: Value = r.json().await.unwrap();
    assert_eq!(o["issue"].as_array().unwrap().len(), 1, "{o}");
}

/// A conditional PATCH (http.html, patch: servers with PATCH and conditional
/// update SHOULD have it): 0 matches 404, 1 the match patched as by its id
/// (If-Match, a patch that can't apply, the result validated), several 412.
/// It was a 405 with no body. The CapabilityStatement says a PUT may create.
#[tokio::test]
async fn test_conditional_patch() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let pat = |id: &str, mrn: &str| json!({"resourceType": "Patient", "id": id,
        "identifier": [{"system": "urn:mrn", "value": mrn}], "name": [{"family": "Before"}]});
    create(&c, &base, "Patient", &pat("one", "1")).await;
    create(&c, &base, "Patient", &pat("two-a", "2")).await;
    create(&c, &base, "Patient", &pat("two-b", "2")).await;
    let patch = |q: &str, ops: Value, if_match: Option<&str>| {
        let mut r = c.patch(format!("{base}/Patient?{q}")).header("Content-Type", "application/json-patch+json").body(ops.to_string());
        if let Some(m) = if_match {
            r = r.header("If-Match", m);
        }
        r.send()
    };
    let family = json!([{"op": "replace", "path": "/name/0/family", "value": "After"}]);

    let r = patch("identifier=urn:mrn|1", family.clone(), None).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["etag"], "W/\"2\"");
    let b: Value = c.get(format!("{base}/Patient/one")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["name"][0]["family"], "After");
    assert_eq!(b["meta"]["versionId"], "2");

    let r = patch("identifier=urn:mrn|none", family.clone(), None).await.unwrap();
    assert_eq!(r.status(), 404);
    let r = patch("identifier=urn:mrn|2", family.clone(), None).await.unwrap();
    assert_eq!(r.status(), 412);
    for id in ["two-a", "two-b"] {
        let b: Value = c.get(format!("{base}/Patient/{id}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(b["meta"]["versionId"], "1", "{id} untouched");
    }
    // As a PATCH by id: a stale If-Match, a patch that can't apply, a result
    // that isn't valid, an unknown parameter.
    assert_eq!(patch("identifier=urn:mrn|1", family.clone(), Some("W/\"1\"")).await.unwrap().status(), 412);
    assert_eq!(patch("identifier=urn:mrn|1", json!([{"op": "remove", "path": "/nope"}]), None).await.unwrap().status(), 422);
    assert_eq!(patch("identifier=urn:mrn|1", json!([{"op": "add", "path": "/gender", "value": "x"}]), None).await.unwrap().status(), 400);
    assert_eq!(patch("bogus=1", family.clone(), None).await.unwrap().status(), 400);
    let r = c.patch(format!("{base}/Patient")).header("Content-Type", "application/json-patch+json").body(family.to_string()).send().await.unwrap();
    assert_eq!(r.status(), 400, "no criteria");
    let b: Value = c.get(format!("{base}/Patient/one")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["meta"]["versionId"], "2", "none of those wrote");

    let meta: Value = c.get(format!("{base}/metadata")).send().await.unwrap().json().await.unwrap();
    let patient = meta["rest"][0]["resource"].as_array().unwrap().iter().find(|r| r["type"] == "Patient").unwrap();
    assert_eq!(patient["updateCreate"], true);
    // No 304 (If-None-Match is answered with the resource), and said so.
    assert_eq!(patient["conditionalRead"], "not-supported");
}

/// An unknown parameter is a 400 in a conditional create, update, delete and
/// patch, as in a search: they took it as matching nothing, so a conditional
/// create or update made a duplicate of what it was there to find.
#[tokio::test]
async fn test_conditional_interactions_refuse_unknown_parameters() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "only"})).await;
    let fhir = "application/fhir+json";
    let body = json!({"resourceType": "Patient"}).to_string();
    let answers = [
        ("search", c.get(format!("{base}/Patient?bogus=1")).send().await.unwrap().status()),
        ("conditional create", c.post(format!("{base}/Patient")).header("Content-Type", fhir).header("If-None-Exist", "bogus=1").body(body.clone()).send().await.unwrap().status()),
        ("conditional update", c.put(format!("{base}/Patient?bogus=1")).header("Content-Type", fhir).body(body.clone()).send().await.unwrap().status()),
        ("conditional delete", c.delete(format!("{base}/Patient?bogus=1")).send().await.unwrap().status()),
        ("conditional patch", c.patch(format!("{base}/Patient?bogus=1")).header("Content-Type", "application/json-patch+json").body("[]").send().await.unwrap().status()),
    ];
    for (what, status) in answers {
        assert_eq!(status, 400, "{what}");
    }
    let b: Value = c.get(format!("{base}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 1, "nothing created or deleted");
    // Said the same way from a search and a conditional interaction.
    for r in [c.get(format!("{base}/Patient?bogus=1")).send().await.unwrap(), c.delete(format!("{base}/Patient?bogus=1")).send().await.unwrap()] {
        let b: Value = r.json().await.unwrap();
        assert_eq!(b["issue"][0]["code"], "not-supported", "{b}");
    }
    // A transaction's ifNoneExist and conditional reference, the same.
    let tx = |entry: Value| json!({"resourceType": "Bundle", "type": "transaction", "entry": [entry]}).to_string();
    let r = c.post(&base).header("Content-Type", fhir).body(tx(json!({"request": {"method": "POST", "url": "Patient", "ifNoneExist": "bogus=1"},
        "resource": {"resourceType": "Patient"}}))).send().await.unwrap();
    assert_eq!(r.status(), 400, "ifNoneExist");
    let r = c.post(&base).header("Content-Type", fhir).body(tx(json!({"request": {"method": "POST", "url": "Observation"},
        "resource": {"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": {"reference": "Patient?bogus=1"}}}))).send().await.unwrap();
    assert_eq!(r.status(), 400, "conditional reference");
}

/// A conditional interaction needs a criterion: a query of result parameters
/// only (`_count`, `_sort`, `_format`, `_summary`) matched every resource, so
/// with one stored a conditional delete deleted it, a patch patched it, a
/// conditional create returned it and a conditional reference pointed at it.
#[tokio::test]
async fn test_conditional_interactions_need_a_criterion() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "only"})).await;
    let fhir = "application/fhir+json";
    let body = json!({"resourceType": "Patient"}).to_string();
    for q in ["", "_count=1", "_sort=family", "_format=json", "_summary=count", "_elements=id", "_total=none"] {
        let url = if q.is_empty() { format!("{base}/Patient") } else { format!("{base}/Patient?{q}") };
        let answers = [
            ("update", c.put(&url).header("Content-Type", fhir).body(body.clone()).send().await.unwrap().status()),
            ("patch", c.patch(&url).header("Content-Type", "application/json-patch+json")
                .body(json!([{"op": "add", "path": "/active", "value": true}]).to_string()).send().await.unwrap().status()),
            ("delete", c.delete(&url).send().await.unwrap().status()),
        ];
        for (what, status) in answers {
            // An empty query to PUT or DELETE /Patient is the conditional form too.
            assert_eq!(status, 400, "conditional {what} ?{q}");
        }
        if !q.is_empty() {
            let r = c.post(format!("{base}/Patient")).header("Content-Type", fhir).header("If-None-Exist", q).body(body.clone()).send().await.unwrap();
            assert_eq!(r.status(), 400, "conditional create {q}");
            let r = c.post(&base).header("Content-Type", fhir).body(json!({"resourceType": "Bundle", "type": "transaction", "entry": [
                {"request": {"method": "POST", "url": "Observation"}, "resource": {"resourceType": "Observation", "status": "final",
                 "code": {"text": "x"}, "subject": {"reference": format!("Patient?{q}")}}}]}).to_string()).send().await.unwrap();
            assert_eq!(r.status(), 400, "conditional reference {q}");
        }
    }
    let b: Value = c.get(format!("{base}/Patient/only")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["meta"]["versionId"], "1", "untouched: {b}");
    let b: Value = c.get(format!("{base}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 1);
    let b: Value = c.get(format!("{base}/Observation?_summary=count")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 0);
    // A criterion that is a `_` parameter is one: `_id` matches.
    let r = c.patch(format!("{base}/Patient?_id=only")).header("Content-Type", "application/json-patch+json")
        .body(json!([{"op": "add", "path": "/active", "value": true}]).to_string()).send().await.unwrap();
    assert_eq!(r.status(), 200);
}

/// search.html: "Empty parameters are not an error - they are just ignored by
/// the server." `family=` matched none (a family equal to nothing); now the
/// search is answered as without it. A conditional interaction whose
/// parameters are all empty holds no criterion, so it is refused, not matched
/// against everything. A name with no `=` stays a 400.
#[tokio::test]
async fn test_empty_search_parameters_are_ignored() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    for id in ["a", "b"] {
        create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": id, "name": [{"family": "Fam"}]})).await;
    }
    let total = |q: &'static str| {
        let c = c.clone();
        let base = base.clone();
        async move {
            let r = c.get(format!("{base}/Patient?{q}")).send().await.unwrap();
            assert_eq!(r.status(), 200, "{q}");
            r.json::<Value>().await.unwrap()["total"].clone()
        }
    };
    assert_eq!(total("family=").await, 2);
    assert_eq!(total("family=&given=").await, 2);
    assert_eq!(total("family=Fam&given=").await, 2);
    assert_eq!(total("_count=&family=Fam").await, 2);
    assert_eq!(c.get(format!("{base}/Patient?family")).send().await.unwrap().status(), 400);
    // Nothing but empty parameters: no criterion for a conditional interaction.
    let r = c.delete(format!("{base}/Patient?family=")).send().await.unwrap();
    assert_eq!(r.status(), 400);
    let r = c.put(format!("{base}/Patient?identifier=")).header("Content-Type", "application/fhir+json")
        .body(json!({"resourceType": "Patient"}).to_string()).send().await.unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(total("_summary=count").await, 2, "nothing deleted or created");
}

/// A history's parameters (http.html, history): `_since` ("versions created at
/// or after"), `_at` ("current at some point during"), `_count` ("cannot return
/// more", with pages), each at most once; anything else a 400. They were all
/// ignored: `_count=1` answered every version, `_bogus=1` a 200.
#[tokio::test]
async fn test_history_parameters() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let put = |g: &'static str| {
        let c = c.clone();
        let url = format!("{base}/Patient/h");
        async move {
            let r = c.put(url).header("Content-Type", "application/fhir+json")
                .body(json!({"resourceType": "Patient", "id": "h", "gender": g}).to_string()).send().await.unwrap();
            assert!(r.status().is_success());
        }
    };
    put("male").await;
    put("female").await;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let between = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    put("other").await;
    c.delete(format!("{base}/Patient/h")).send().await.unwrap();
    let hist = |q: String| {
        let c = c.clone();
        let url = format!("{base}/Patient/h/_history{q}");
        async move {
            let r = c.get(url).send().await.unwrap();
            let status = r.status().as_u16();
            (status, r.json::<Value>().await.unwrap())
        }
    };
    let versions = |b: &Value| -> Vec<String> {
        b["entry"].as_array().map_or(vec![], |e| e.iter().map(|e| e["response"]["etag"].as_str().unwrap().to_string()).collect())
    };
    let (s, all) = hist(String::new()).await;
    assert_eq!((s, versions(&all)), (200, vec!["W/\"4\"".into(), "W/\"3\"".into(), "W/\"2\"".into(), "W/\"1\"".into()]));

    // _since: the versions made after it (the third and the delete).
    let (s, b) = hist(format!("?_since={between}")).await;
    assert_eq!((s, versions(&b)), (200, vec!["W/\"4\"".to_string(), "W/\"3\"".into()]), "{b}");
    assert_eq!(b["total"], 2);
    // _at: the versions current at that instant: the second (made before it,
    // replaced after).
    let (s, b) = hist(format!("?_at={between}")).await;
    assert_eq!((s, versions(&b)), (200, vec!["W/\"2\"".to_string()]), "{b}");
    // _count: no more than asked, a next page, the total of all.
    let (s, b) = hist("?_count=1".into()).await;
    assert_eq!((s, versions(&b)), (200, vec!["W/\"4\"".to_string()]));
    assert_eq!(b["total"], 4);
    let next = b["link"].as_array().unwrap().iter().find(|l| l["relation"] == "next").unwrap()["url"].as_str().unwrap().to_string();
    let b: Value = c.get(next).send().await.unwrap().json().await.unwrap();
    assert_eq!(versions(&b), vec!["W/\"3\"".to_string()]);
    // Combined: _since with _count.
    let (_, b) = hist(format!("?_since={between}&_count=1&_offset=1")).await;
    assert_eq!(versions(&b), vec!["W/\"3\"".to_string()]);
    // Refused, not ignored.
    for q in ["?_bogus=1", "?_list=List/1", "?_count=1&_count=2", "?_since=2026-01-01", "?_count=0", "?_offset=1", "?_at=notadate"] {
        let (s, _) = hist(q.into()).await;
        assert_eq!(s, 400, "{q}");
    }
    // An empty value is no parameter; _format is the server's.
    let (s, b) = hist("?_count=&_format=json".into()).await;
    assert_eq!((s, versions(&b).len()), (200, 4));
}

/// Conditional update and delete with one match, at the same time as other
/// writes to the match: each is made against the version its criteria found,
/// so a write in between is a 412, never a write over what no longer matched or
/// a version lost. Every success is a version of the history.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_concurrent_conditional_writes_to_one_match() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "m",
        "identifier": [{"system": "urn:x", "value": "1"}]})).await;
    let cond_put = |n: usize| {
        let c = c.clone();
        let url = format!("{base}/Patient?identifier=urn:x|1");
        async move {
            c.put(url).header("Content-Type", "application/fhir+json")
                .body(json!({"resourceType": "Patient", "identifier": [{"system": "urn:x", "value": "1"}],
                             "name": [{"text": n.to_string()}]}).to_string())
                .send().await.unwrap().status().as_u16()
        }
    };
    let statuses = futures_util::future::join_all((0..30).map(cond_put)).await;
    assert!(statuses.iter().all(|s| *s == 200 || *s == 412), "{statuses:?}");
    let ok = statuses.iter().filter(|s| **s == 200).count();
    assert!(ok >= 1, "{statuses:?}");
    let h: Value = c.get(format!("{base}/Patient/m/_history")).send().await.unwrap().json().await.unwrap();
    assert_eq!(h["total"], 1 + ok as u64, "every success a version, no other: {statuses:?}");
    let versions: Vec<&str> = h["entry"].as_array().unwrap().iter().map(|e| e["resource"]["meta"]["versionId"].as_str().unwrap()).collect();
    let mut sorted = versions.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), versions.len(), "no version written twice: {versions:?}");

    // Conditional patches, the same.
    let cond_patch = |n: usize| {
        let c = c.clone();
        let url = format!("{base}/Patient?identifier=urn:x|1");
        async move {
            c.patch(url).header("Content-Type", "application/json-patch+json")
                .body(json!([{"op": "add", "path": "/name/-", "value": {"text": format!("p{n}")}}]).to_string())
                .send().await.unwrap().status().as_u16()
        }
    };
    let before: Value = c.get(format!("{base}/Patient/m")).send().await.unwrap().json().await.unwrap();
    let names_before = before["name"].as_array().map_or(0, |a| a.len());
    let statuses = futures_util::future::join_all((0..20).map(cond_patch)).await;
    assert!(statuses.iter().all(|s| *s == 200 || *s == 412), "{statuses:?}");
    let ok = statuses.iter().filter(|s| **s == 200).count();
    let after: Value = c.get(format!("{base}/Patient/m")).send().await.unwrap().json().await.unwrap();
    assert_eq!(after["name"].as_array().unwrap().len(), names_before + ok, "each 200 applied once, no other: {statuses:?}");

    // A conditional delete racing conditional updates, many times over (the
    // race is rare in one try): each answer is one the race allows, and the
    // history is a sequence of versions, none written twice.
    for round in 0..40 {
        let v = format!("r{round}");
        create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": v,
            "identifier": [{"system": "urn:race", "value": v}]})).await;
        let url = format!("{base}/Patient?identifier=urn:race|{v}");
        let del = { let c = c.clone(); let url = url.clone();
            async move { c.delete(url).send().await.unwrap().status().as_u16() } };
        let puts = (0..8).map(|n| { let c = c.clone(); let url = url.clone(); let v = v.clone();
            async move {
                c.put(url).header("Content-Type", "application/fhir+json")
                    .body(json!({"resourceType": "Patient", "identifier": [{"system": "urn:race", "value": v}],
                                 "name": [{"text": n.to_string()}]}).to_string())
                    .send().await.unwrap().status().as_u16()
            } });
        let (d, puts) = tokio::join!(del, futures_util::future::join_all(puts));
        assert!(d == 204 || d == 412, "round {round}: delete {d}");
        assert!(puts.iter().all(|s| [200, 201, 412].contains(s)), "round {round}: {puts:?}");
        let h: Value = c.get(format!("{base}/Patient/{v}/_history")).send().await.unwrap().json().await.unwrap();
        let versions: Vec<String> = h["entry"].as_array().unwrap().iter()
            .filter_map(|e| e["response"]["etag"].as_str().or(e["resource"]["meta"]["versionId"].as_str()).map(str::to_string)).collect();
        let mut sorted = versions.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), versions.len(), "round {round}: no version written twice: {versions:?}");
    }
}

/// `$validate` takes `profile`; anything else is refused, never dropped:
/// `mode` and unknown names were ignored, the resource validated as if they
/// weren't there.
#[tokio::test]
async fn test_validate_refuses_what_it_does_not_take() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let post = |q: &str, body: Value| {
        let c = c.clone();
        let url = format!("{base}/Patient/$validate{q}");
        async move { c.post(url).header("Content-Type", "application/fhir+json").body(body.to_string()).send().await.unwrap().status().as_u16() }
    };
    let patient = json!({"resourceType": "Patient"});
    for q in ["?mode=create", "?mode=delete", "?bogus=1", "?profile=http://a&profile=http://b"] {
        assert_eq!(post(q, patient.clone()).await, 400, "{q}");
    }
    for p in ["mode", "bogus"] {
        let body = json!({"resourceType": "Parameters", "parameter": [
            {"name": "resource", "resource": patient}, {"name": p, "valueCode": "create"}]});
        assert_eq!(post("", body).await, 400, "{p}");
    }
    // What it takes still answers.
    assert_eq!(post("", patient.clone()).await, 200);
    assert_eq!(post("?_format=json&mode=", patient.clone()).await, 200);
    assert_eq!(post("?profile=http://hl7.org/fhir/StructureDefinition/Patient", patient).await, 200);
}

/// `$validate` over HTTP (STABILITY.md: an operation the REST API promises): a
/// valid body is 200 with an information issue, an invalid one 200 with the
/// errors (it inspects, it doesn't refuse), a body of another type 200 with
/// an error, a body that isn't JSON a 400. Nothing is stored.
#[tokio::test]
async fn test_validate_operation() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let validate = |body: String| {
        let c = c.clone();
        let url = format!("{base}/Patient/$validate");
        async move {
            let r = c.post(url).header("Content-Type", "application/fhir+json").body(body).send().await.unwrap();
            let status = r.status().as_u16();
            (status, r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let severities = |b: &Value| -> Vec<String> {
        b["issue"].as_array().unwrap().iter().map(|i| i["severity"].as_str().unwrap().to_string()).collect()
    };
    let (s, b) = validate(json!({"resourceType": "Patient", "gender": "male"}).to_string()).await;
    assert_eq!((s, b["resourceType"].as_str()), (200, Some("OperationOutcome")));
    assert!(!severities(&b).contains(&"error".to_string()), "{b}");
    let (s, b) = validate(json!({"resourceType": "Patient", "gender": "nope"}).to_string()).await;
    assert_eq!(s, 200);
    assert!(severities(&b).contains(&"error".to_string()), "{b}");
    let (s, b) = validate(json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}}).to_string()).await;
    assert_eq!(s, 200);
    assert!(severities(&b).contains(&"error".to_string()), "{b}");
    // Wrapped in Parameters, as the operation's definition has it.
    let (s, b) = validate(json!({"resourceType": "Parameters", "parameter": [
        {"name": "resource", "resource": {"resourceType": "Patient", "gender": "nope"}}]}).to_string()).await;
    assert_eq!(s, 200);
    assert!(severities(&b).contains(&"error".to_string()), "{b}");
    let (s, _) = validate("{not json".into()).await;
    assert_eq!(s, 400);
    let t: Value = c.get(format!("{base}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
    assert_eq!(t["total"], 0, "nothing stored");
}

/// A Subscription's rest-hook delivery end to end (STABILITY.md: Subscriptions,
/// rest-hook delivery): a resource its criteria match is POSTed to the
/// endpoint; one they don't match isn't.
#[tokio::test]
async fn test_rest_hook_subscription_delivers() {
    use tokio::sync::mpsc;
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let sink = axum::Router::new().route("/hook", axum::routing::post(webhook_sink)).with_state(tx);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, sink).await.unwrap() });

    // Auth is off in the test server: a private endpoint is allowed.
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Subscription", &json!({"resourceType": "Subscription", "status": "active", "reason": "test",
        "criteria": "Observation?status=final",
        "channel": {"type": "rest-hook", "endpoint": hook, "payload": "application/fhir+json"}})).await;
    let obs = |status: &str, id: &str| json!({"resourceType": "Observation", "id": id, "status": status, "code": {"text": "x"}});
    create(&c, &base, "Observation", &obs("preliminary", "no-match")).await;
    create(&c, &base, "Observation", &obs("final", "match")).await;
    let got = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv()).await
        .expect("a notification within 10 s").unwrap();
    assert_eq!((got["resourceType"].as_str(), got["id"].as_str()), (Some("Observation"), Some("match")), "{got}");
    // And nothing for the one that doesn't match.
    let more = tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv()).await;
    assert!(more.is_err(), "only the matching one: {more:?}");
}

/// `_count` is capped at 1000 (STABILITY.md: a limit clients see): with more
/// than that stored, `_count=5000` answers a page of 1000 and a next link.
#[tokio::test]
async fn test_count_is_capped_at_1000() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let entries: Vec<Value> = (0..1005)
        .map(|n| json!({"request": {"method": "PUT", "url": format!("Patient/cap{n}")},
                        "resource": {"resourceType": "Patient", "id": format!("cap{n}")}}))
        .collect();
    let r = c.post(&base).header("Content-Type", "application/fhir+json")
        .body(json!({"resourceType": "Bundle", "type": "transaction", "entry": entries}).to_string()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let b: Value = c.get(format!("{base}/Patient?_count=5000")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 1005);
    assert_eq!(b["entry"].as_array().unwrap().len(), 1000);
    assert!(b["link"].as_array().unwrap().iter().any(|l| l["relation"] == "next"), "{}", b["link"]);
}

/// A browser app on another origin reads an answer's headers only if CORS
/// safelists or exposes them: every header sazare's answers carry is one or the
/// other (else the app couldn't learn the id it created from Location, or poll
/// an export by its Content-Location). The transport's and the browser's own
/// headers aside.
#[tokio::test]
async fn test_cors_exposes_what_answers_carry() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    const SAFELISTED: [&str; 7] = ["cache-control", "content-language", "content-length", "content-type", "expires", "last-modified", "pragma"];
    // Not for the app to read: the connection's, CORS's own, and the browser's
    // instructions (nosniff, the dashboard's CSP), date and vary.
    const TRANSPORT: [&str; 7] = ["date", "vary", "transfer-encoding", "connection", "x-content-type-options",
        "content-security-policy", "access-control-allow-origin"];
    let origin = "https://app.example";
    let fhir = "application/fhir+json";
    let mut answers = vec![
        ("create", c.post(format!("{base}/Patient")).header("Origin", origin).header("Content-Type", fhir)
            .body(json!({"resourceType": "Patient"}).to_string()).send().await.unwrap()),
        ("update", c.put(format!("{base}/Patient/x")).header("Origin", origin).header("Content-Type", fhir)
            .body(json!({"resourceType": "Patient", "id": "x"}).to_string()).send().await.unwrap()),
        ("read", c.get(format!("{base}/Patient/x")).header("Origin", origin).send().await.unwrap()),
        ("search", c.get(format!("{base}/Patient")).header("Origin", origin).send().await.unwrap()),
        ("export kick-off", c.get(format!("{base}/$export")).header("Origin", origin).header("Prefer", "respond-async").send().await.unwrap()),
    ];
    let status_url = answers[4].1.headers()["content-location"].to_str().unwrap().to_string();
    answers.push(("export status", c.get(status_url).header("Origin", origin).send().await.unwrap()));
    let mut seen = std::collections::BTreeSet::new();
    for (what, r) in &answers {
        let exposed: Vec<String> = r.headers().get("access-control-expose-headers").map(|v| v.to_str().unwrap())
            .unwrap_or("").split(',').map(|h| h.trim().to_ascii_lowercase()).filter(|h| !h.is_empty()).collect();
        for name in r.headers().keys().map(|n| n.as_str()) {
            if name.starts_with("access-control-") || TRANSPORT.contains(&name) {
                continue;
            }
            seen.insert(name.to_string());
            assert!(SAFELISTED.contains(&name) || exposed.iter().any(|e| e == name),
                "{what}: {name} is neither safelisted nor exposed ({exposed:?})");
        }
    }
    // The ones apps need were among them.
    for h in ["location", "etag", "content-location"] {
        assert!(seen.contains(h), "{h} not seen in {seen:?}");
    }
}

/// A body without Content-Type is a 415 (it was read as JSON: a request a
/// browser sends from any page without a preflight). Every way a body comes
/// in: create, update, patch, `$import`, a Bundle, a `_search` form. A request
/// without a body needs none.
#[tokio::test]
async fn test_a_body_needs_a_content_type() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    create(&c, &base, "Patient", &json!({"resourceType": "Patient", "id": "p"})).await;
    let patient = json!({"resourceType": "Patient", "id": "p"}).to_string();
    let cases = [
        ("create", c.post(format!("{base}/Patient")).body(patient.clone())),
        ("update", c.put(format!("{base}/Patient/p")).body(patient.clone())),
        ("patch", c.patch(format!("{base}/Patient/p")).body(r#"[{"op":"add","path":"/active","value":true}]"#)),
        ("$import", c.post(format!("{base}/$import")).body(patient.clone())),
        ("Bundle", c.post(&base).body(json!({"resourceType": "Bundle", "type": "batch", "entry": []}).to_string())),
        ("_search", c.post(format!("{base}/Patient/_search")).body("gender=male")),
    ];
    for (what, req) in cases {
        let r = req.send().await.unwrap();
        assert_eq!(r.status(), 415, "{what}");
        let b: Value = r.json().await.unwrap();
        assert!(b["issue"][0]["diagnostics"].as_str().unwrap().contains("application/fhir+json"), "{what}: {b}");
    }
    // A form's type is a search's only: a JSON body sent as a form (a simple
    // request, no preflight) wrote a Patient.
    let form = "application/x-www-form-urlencoded";
    for (what, req) in [
        ("create", c.post(format!("{base}/Patient")).header("Content-Type", form).body(patient.clone())),
        ("update", c.put(format!("{base}/Patient/p")).header("Content-Type", form).body(patient.clone())),
        ("Bundle", c.post(&base).header("Content-Type", form).body(json!({"resourceType": "Bundle", "type": "batch", "entry": []}).to_string())),
    ] {
        assert_eq!(req.send().await.unwrap().status(), 415, "{what} as a form");
    }
    let b: Value = c.get(format!("{base}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["total"], 1, "nothing created");
    let b: Value = c.get(format!("{base}/Patient/p")).send().await.unwrap().json().await.unwrap();
    assert_eq!(b["meta"]["versionId"], "1", "nothing written");
    // No body, no Content-Type needed.
    assert_eq!(c.post(format!("{base}/Patient/_search")).send().await.unwrap().status(), 200);
    // With its type, each goes through.
    let r = c.put(format!("{base}/Patient/p")).header("Content-Type", "application/fhir+json").body(patient).send().await.unwrap();
    assert_eq!(r.status(), 200);
}

/// Security headers: every answer says `nosniff`; the dashboard has a CSP
/// that loads nothing from elsewhere and can't be framed; an API answer has
/// no CSP of the dashboard's (it is data, not a page).
#[tokio::test]
async fn test_security_headers() {
    let (base, _dir) = start_test_server().await;
    let c = reqwest::Client::new();
    let r = c.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-content-type-options"], "nosniff");
    let csp = r.headers()["content-security-policy"].to_str().unwrap().to_string();
    for part in ["default-src 'self'", "frame-ancestors 'none'", "object-src 'none'", "connect-src 'self'"] {
        assert!(csp.contains(part), "{part}: {csp}");
    }
    for path in ["/metadata", "/Patient", "/Patient/none", "/health"] {
        let r = c.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(r.headers()["x-content-type-options"], "nosniff", "{path}");
        assert!(r.headers().get("content-security-policy").is_none(), "{path}");
    }
}
