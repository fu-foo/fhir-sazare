//! Authorization regression tests: a server with auth enabled, an admin API
//! key, and SMART-style JWTs (HS256) — patient-scoped and system-scoped.

use sazare_core::{
    compartment::CompartmentDef,
    validation::{ProfileRegistry, TerminologyRegistry},
    SearchParamRegistry,
};
use sazare_server::{build_router, config::ServerConfig, AppState};
use sazare_store::{AuditLog, SearchIndex, SqliteStore};
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::Mutex;

const ADMIN_KEY: &str = "admin-key-for-tests";
const JWT_SECRET: &str = "jwt-secret-for-tests";

fn secured_config() -> ServerConfig {
    sazare_server::config::read_yaml(&format!(
        r#"
auth:
  enabled: true
  api_keys:
    - name: admin
      key: {ADMIN_KEY}
  basic_auth:
    - username: ops
      password: ops-password
  jwt:
    secret: {JWT_SECRET}
"#
    ))
    .unwrap()
}

async fn start(config: ServerConfig) -> (String, TempDir) {
    start_in(config, TempDir::new().unwrap()).await
}

/// A server on the files in `dir` (a second one reopens what a first wrote).
async fn start_in(config: ServerConfig, dir: TempDir) -> (String, TempDir) {
    let app_names = sazare_server::apps::discover_app_names(&config);
    let state = Arc::new(AppState {
        store: SqliteStore::open(dir.path().join("r.sqlite")).unwrap(),
        index: Mutex::new(SearchIndex::open(dir.path().join("i.sqlite")).unwrap()),
        index_readers: sazare_server::Readers::new(sazare_store::IndexReaders::open(dir.path().join("i.sqlite"), 2).unwrap()),
        index_file: std::sync::RwLock::new(dir.path().join("i.sqlite")),
        write_gate: Default::default(),
        detached: Default::default(),
        rebuild: Default::default(),
        audit: Arc::new(Mutex::new(AuditLog::open(dir.path().join("a.sqlite")).unwrap())),
        config,
        profile_registry: ProfileRegistry::new(),
        terminology_registry: TerminologyRegistry::new(),
        search_param_registry: SearchParamRegistry::new(),
        compartment_def: CompartmentDef::patient_compartment(),
        jwk_cache: tokio::sync::RwLock::new(sazare_server::auth::JwkCache::new()),
        app_names,
        ws_registry: Arc::new(sazare_server::websocket::WsRegistry::new()),
        webhook: Arc::new(sazare_server::webhook::WebhookManager::new(Default::default())),
        export_jobs: Arc::new(sazare_server::bulk_export::ExportJobs::new()),
        seen_jti: Default::default(),
        authorization: Default::default(),
        resource_locks: Default::default(),
        unindexed: Default::default(),
    });
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .await
            .unwrap();
    });
    (format!("http://{addr}"), dir)
}

fn jwt(scope: &str, patient: Option<&str>) -> String {
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 600;
    let mut claims = json!({"sub": "app", "scope": scope, "exp": exp});
    if let Some(p) = patient {
        claims["patient"] = json!(p);
    }
    jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(JWT_SECRET.as_bytes()),
    )
    .unwrap()
}

struct Client {
    http: reqwest::Client,
    base: String,
}

impl Client {
    async fn send(&self, method: reqwest::Method, path: &str, token: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self
            .http
            .request(method, format!("{}{}", self.base, path))
            .bearer_auth(token);
        if let Some(b) = body {
            req = req.header("Content-Type", "application/fhir+json").body(b.to_string());
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
    async fn put(&self, path: &str, token: &str, body: Value) -> u16 {
        self.send(reqwest::Method::PUT, path, token, Some(body)).await.0
    }
    async fn get(&self, path: &str, token: &str) -> (u16, Value) {
        self.send(reqwest::Method::GET, path, token, None).await
    }
}

/// Two patients, each with an Observation; returns the client and a
/// patient-scoped token for p1.
async fn two_patients() -> (Client, String, TempDir) {
    let (base, dir) = start(secured_config()).await;
    let c = Client { http: reqwest::Client::new(), base };
    for p in ["p1", "p2"] {
        assert_eq!(c.put(&format!("/Patient/{p}"), ADMIN_KEY, json!({"resourceType": "Patient", "id": p})).await, 201);
        let o = format!("o-{p}");
        assert_eq!(
            c.put(&format!("/Observation/{o}"), ADMIN_KEY, json!({
                "resourceType": "Observation", "id": o, "status": "final",
                "code": {"text": "x"}, "subject": {"reference": format!("Patient/{p}")}
            }))
            .await,
            201
        );
    }
    (c, jwt("patient/*.read patient/*.write", Some("p1")), dir)
}

#[tokio::test]
async fn history_and_vread_respect_the_patient_compartment() {
    let (c, t, _d) = two_patients().await;
    assert_eq!(c.get("/Observation/o-p1/_history", &t).await.0, 200);
    assert_eq!(c.get("/Observation/o-p1/_history/1", &t).await.0, 200);
    // Another patient's: as if it didn't exist (404, the same answer as for
    // an id nobody has), so a token can't tell which ids exist.
    assert_eq!(c.get("/Observation/o-p2/_history", &t).await.0, 404);
    assert_eq!(c.get("/Observation/o-p2/_history/1", &t).await.0, 404);
    let (s_other, b_other) = c.get("/Observation/o-p2", &t).await;
    let (s_none, b_none) = c.get("/Observation/no-such", &t).await;
    assert_eq!((s_other, s_none), (404, 404));
    assert_eq!(b_other["issue"][0]["code"], b_none["issue"][0]["code"]);
    // Admin is unaffected.
    assert_eq!(c.get("/Observation/o-p2/_history/1", ADMIN_KEY).await.0, 200);
}

#[tokio::test]
async fn writes_cannot_target_another_patients_compartment() {
    let (c, t, _d) = two_patients().await;
    let obs = |id: &str, subject: &str| json!({
        "resourceType": "Observation", "id": id, "status": "final",
        "code": {"text": "x"}, "subject": {"reference": subject}
    });
    // Update-as-create into p2.
    assert_eq!(c.put("/Observation/new", &t, obs("new", "Patient/p2")).await, 403);
    // Moving an own resource into p2.
    assert_eq!(c.put("/Observation/o-p1", &t, obs("o-p1", "Patient/p2")).await, 403);
    // Own resource stays writable.
    assert_eq!(c.put("/Observation/o-p1", &t, obs("o-p1", "Patient/p1")).await, 200);
    // PATCH that moves the resource out of the compartment.
    let (s, _) = c
        .http
        .patch(format!("{}/Observation/o-p1", c.base))
        .bearer_auth(&t)
        .header("Content-Type", "application/json-patch+json")
        .body(json!([{"op": "replace", "path": "/subject/reference", "value": "Patient/p2"}]).to_string())
        .send()
        .await
        .map(|r| (r.status().as_u16(), ()))
        .unwrap();
    assert_eq!(s, 403);
    // Conditional update whose match is p2's resource: no match for this
    // token, and a patient-scoped PUT doesn't create — 404 (it was 403, which
    // told the body's id exists).
    let (s, _) = c
        .send(reqwest::Method::PUT, "/Observation?_id=o-p2", &t, Some(obs("o-p2", "Patient/p1")))
        .await;
    assert_eq!(s, 404);
    // p2's data is unchanged.
    let (_, o) = c.get("/Observation/o-p2", ADMIN_KEY).await;
    assert_eq!(o["subject"]["reference"], "Patient/p2");
}

fn subscription(endpoint: &str) -> Value {
    json!({
        "resourceType": "Subscription", "status": "requested", "reason": "test",
        "criteria": "Observation?",
        "channel": {"type": "rest-hook", "endpoint": endpoint, "payload": "application/fhir+json"}
    })
}

#[tokio::test]
async fn patient_tokens_cannot_create_subscriptions() {
    let (c, t, _d) = two_patients().await;
    let sub = subscription("https://example.org/hook");
    let (s, _) = c.send(reqwest::Method::POST, "/Subscription", &t, Some(sub.clone())).await;
    assert_eq!(s, 403);
    let mut with_id = sub.clone();
    with_id["id"] = json!("s1");
    assert_eq!(c.put("/Subscription/s1", &t, with_id).await, 403);
    // A system-scoped client may.
    let system = jwt("system/*.read system/*.write", None);
    let (s, _) = c.send(reqwest::Method::POST, "/Subscription", &system, Some(sub)).await;
    assert_eq!(s, 201);
}

#[tokio::test]
async fn subscription_endpoint_must_be_http_url() {
    let (c, _t, _d) = two_patients().await;
    for bad in ["file:///etc/passwd", "gopher://x/", "not a url", "/relative"] {
        let (s, _) = c.send(reqwest::Method::POST, "/Subscription", ADMIN_KEY, Some(subscription(bad))).await;
        assert_eq!(s, 400, "{bad}");
    }
}

#[tokio::test]
async fn admin_operations_require_an_operator() {
    let (c, t, _d) = two_patients().await;
    for path in ["/$reindex", "/$demo"] {
        assert_eq!(c.send(reqwest::Method::POST, path, &t, None).await.0, 403, "{path} patient");
        let user = jwt("user/*.read user/*.write", None);
        assert_eq!(c.send(reqwest::Method::POST, path, &user, None).await.0, 403, "{path} user");
    }
    let system = jwt("system/*.write", None);
    // Accepted: a background rebuild starts (202), or one already runs (409).
    let accepted = |code: u16| code == 202 || code == 409;
    assert!(accepted(c.send(reqwest::Method::POST, "/$reindex", &system, None).await.0));
    // Metrics reveal resource counts: operators only.
    assert_eq!(c.get("/metrics", &t).await.0, 403);
    assert_eq!(c.get("/metrics", ADMIN_KEY).await.0, 200);
    assert!(accepted(c.send(reqwest::Method::POST, "/$reindex", ADMIN_KEY, None).await.0));
}

#[tokio::test]
async fn cross_site_basic_auth_writes_are_refused() {
    let (c, _t, _d) = two_patients().await;
    let post = |site: Option<&'static str>| {
        let mut r = c
            .http
            .post(format!("{}/$reindex", c.base))
            .basic_auth("ops", Some("ops-password"));
        if let Some(s) = site {
            r = r.header("Sec-Fetch-Site", s);
        }
        r.send()
    };
    // Refused: what another page can trigger. same-site is another port of
    // the host or another subdomain (it passed, and a write was made).
    for site in ["cross-site", "same-site", "bogus"] {
        assert_eq!(post(Some(site)).await.unwrap().status().as_u16(), 403, "{site}");
    }
    // Accepted: 202 (rebuild started) or 409 (one already runs).
    let accepted = |code: u16| code == 202 || code == 409;
    assert!(accepted(post(Some("same-origin")).await.unwrap().status().as_u16()));
    assert!(accepted(post(Some("none")).await.unwrap().status().as_u16())); // typed by the user
    assert!(accepted(post(None).await.unwrap().status().as_u16())); // curl & co.
    // The write Opus made: a same-site no-cors POST without Content-Type (read
    // as JSON) created a Patient with the browser's cached Basic credentials.
    let r = c.http.post(format!("{}/Patient", c.base)).basic_auth("ops", Some("ops-password"))
        .header("Sec-Fetch-Site", "same-site").body(r#"{"resourceType":"Patient"}"#).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 403);
    let (_, all) = c.get("/Patient?_summary=count", ADMIN_KEY).await;
    assert_eq!(all["total"], 2, "nothing created");
}

/// Not only writes: with Basic credentials, nothing another page can make a
/// browser send is taken, whatever the method. CORS doesn't apply to a
/// WebSocket (the page reads what comes back: Opus opened /ws from another
/// site, 101, and could learn when subscribed resources changed), and a GET
/// can start work (`$export`, 202). A top-level navigation (a link to the
/// dashboard) shows the answer to the user, not the page, and stays allowed;
/// a browser without Fetch Metadata is judged by `Origin`.
#[tokio::test]
async fn basic_auth_from_another_page_is_refused_whatever_the_method() {
    let (c, _t, _d) = two_patients().await;
    let host = c.base.trim_start_matches("http://").to_string();
    let req = |method: reqwest::Method, path: &str, headers: &[(&str, &str)]| {
        let mut r = c.http.request(method, format!("{}{path}", c.base)).basic_auth("ops", Some("ops-password"));
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        r.send()
    };
    let upgrade = [
        ("Connection", "Upgrade"),
        ("Upgrade", "websocket"),
        ("Sec-WebSocket-Version", "13"),
        ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
    ];
    let ws = |extra: &[(&'static str, String)]| {
        let mut h: Vec<(&str, String)> = upgrade.iter().map(|(k, v)| (*k, v.to_string())).collect();
        h.extend(extra.iter().cloned());
        let r = c.http.get(format!("{}/ws", c.base)).basic_auth("ops", Some("ops-password"));
        h.into_iter().fold(r, |r, (k, v)| r.header(k, v)).send()
    };
    let s = |v: &str| v.to_string();
    // A WebSocket from another site or another port: refused.
    for site in ["cross-site", "same-site"] {
        let r = ws(&[("Sec-Fetch-Site", s(site)), ("Sec-Fetch-Mode", s("websocket")), ("Origin", s("http://evil.example"))]).await.unwrap();
        assert_eq!(r.status().as_u16(), 403, "ws {site}");
    }
    // No Fetch Metadata: by Origin. Another host refused, this one accepted.
    assert_eq!(ws(&[("Origin", s("http://evil.example"))]).await.unwrap().status().as_u16(), 403);
    assert_eq!(ws(&[("Origin", format!("http://{host}"))]).await.unwrap().status().as_u16(), 101);
    // The dashboard's own page, and no browser at all: accepted.
    assert_eq!(ws(&[("Sec-Fetch-Site", s("same-origin")), ("Origin", format!("http://{host}"))]).await.unwrap().status().as_u16(), 101);
    assert_eq!(ws(&[]).await.unwrap().status().as_u16(), 101);

    // A GET that starts work, from another site: refused, no job started.
    let r = req(reqwest::Method::GET, "/$export", &[("Prefer", "respond-async"), ("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Mode", "no-cors")]).await.unwrap();
    assert_eq!(r.status().as_u16(), 403);
    // A read by fetch from another site: refused too.
    let r = req(reqwest::Method::GET, "/Patient/p1", &[("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Mode", "cors")]).await.unwrap();
    assert_eq!(r.status().as_u16(), 403);
    // A navigation into a frame of another site's page: refused.
    let r = req(reqwest::Method::GET, "/Patient/p1", &[("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Mode", "navigate"), ("Sec-Fetch-Dest", "iframe")]).await.unwrap();
    assert_eq!(r.status().as_u16(), 403);
    // A link followed from another site (top-level navigation) to the
    // dashboard's pages: accepted.
    let nav = [("Sec-Fetch-Site", "cross-site"), ("Sec-Fetch-Mode", "navigate"), ("Sec-Fetch-Dest", "document")];
    assert_eq!(req(reqwest::Method::GET, "/", &nav).await.unwrap().status().as_u16(), 200);
    assert_eq!(req(reqwest::Method::GET, "/$browse/Patient", &nav).await.unwrap().status().as_u16(), 200);
    // ...not to the API: a page could send the browser to a synchronous
    // $export of everything, again and again.
    for path in ["/Patient/p1", "/Patient", "/$export", "/$status", "/metrics"] {
        assert_eq!(req(reqwest::Method::GET, path, &nav).await.unwrap().status().as_u16(), 403, "{path}");
    }
    // ...but only a GET: a form posted from another site navigates too.
    assert_eq!(req(reqwest::Method::POST, "/$reindex", &nav).await.unwrap().status().as_u16(), 403);
    // An old browser's cross-origin write carries Origin.
    assert_eq!(req(reqwest::Method::POST, "/$reindex", &[("Origin", "http://evil.example")]).await.unwrap().status().as_u16(), 403);
}

fn bundle(kind: &str, entries: Vec<Value>) -> Value {
    json!({"resourceType": "Bundle", "type": kind, "entry": entries})
}

#[tokio::test]
async fn bundles_accept_api_credentials_and_authorize_each_entry() {
    let (c, t, _d) = two_patients().await;
    let get = |id: &str| json!({"request": {"method": "GET", "url": format!("Observation/{id}")}});
    let post_obs = |subject: &str| json!({
        "resource": {"resourceType": "Observation", "status": "final", "code": {"text": "x"},
                     "subject": {"reference": subject}},
        "request": {"method": "POST", "url": "Observation"}
    });

    // Bearer credentials work on POST / (it used to accept only Basic).
    let (s, b) = c.send(reqwest::Method::POST, "/", ADMIN_KEY, Some(bundle("batch", vec![get("o-p2")]))).await;
    assert_eq!(s, 200, "{b}");

    // Patient token: own data passes; another patient's read is a 404 entry
    // (as if absent); any write outside refuses the whole Bundle.
    let ok = |b: Value| async { c.send(reqwest::Method::POST, "/", &t, Some(b)).await.0 };
    assert_eq!(ok(bundle("batch", vec![get("o-p1")])).await, 200);
    let (s, b) = c.send(reqwest::Method::POST, "/", &t, Some(bundle("batch", vec![get("o-p1"), get("o-p2")]))).await;
    assert_eq!(s, 200);
    assert_eq!(b["entry"][0]["response"]["status"], "200 OK", "{b}");
    assert_eq!(b["entry"][1]["response"]["status"], "404 Not Found", "{b}");
    assert!(b["entry"][1].get("resource").is_none());
    assert_eq!(ok(bundle("transaction", vec![post_obs("Patient/p1")])).await, 200);
    assert_eq!(ok(bundle("transaction", vec![post_obs("Patient/p2")])).await, 403);
    // Deleting another patient's resource deletes nothing and answers as a
    // delete of an id that isn't there (204), so it can't tell one exists.
    let del = json!({"request": {"method": "DELETE", "url": "Observation/o-p2"}});
    let (s, b) = c.send(reqwest::Method::POST, "/", &t, Some(bundle("batch", vec![del]))).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["entry"][0]["response"]["status"], "204 No Content", "{b}");
    assert_eq!(c.get("/Observation/o-p2", ADMIN_KEY).await.0, 200, "still there");
    let sub = json!({"resource": subscription("https://example.org/h"), "request": {"method": "POST", "url": "Subscription"}});
    assert_eq!(ok(bundle("transaction", vec![sub])).await, 403);
    // Scopes apply per entry too.
    let read_only = jwt("patient/Observation.read", Some("p1"));
    let (s, _) = c.send(reqwest::Method::POST, "/", &read_only,
        Some(bundle("transaction", vec![post_obs("Patient/p1")]))).await;
    assert_eq!(s, 403);
    // p2's Observation still exists.
    assert_eq!(c.get("/Observation/o-p2", ADMIN_KEY).await.0, 200);
}

impl Client {
    async fn post(&self, path: &str, token: &str, body: Value, headers: &[(&str, &str)]) -> (u16, Value) {
        let mut req = self
            .http
            .post(format!("{}{}", self.base, path))
            .bearer_auth(token)
            .header("Content-Type", "application/fhir+json")
            .body(body.to_string());
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

fn ids_of(bundle: &Value, rt: &str) -> Vec<String> {
    bundle["entry"]
        .as_array()
        .map(|es| {
            es.iter()
                .filter(|e| e["resource"]["resourceType"] == rt)
                .map(|e| e["resource"]["id"].as_str().unwrap_or("").to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn conditional_create_does_not_reveal_other_patients() {
    let (c, t, _d) = two_patients().await;
    let obs = json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"},
                     "subject": {"reference": "Patient/p1"}});
    // o-p2 matches, but it isn't p1's: it must not come back (nor count).
    let (status, body) = c.post("/Observation", &t, obs.clone(), &[("If-None-Exist", "_id=o-p2")]).await;
    assert_eq!(status, 201, "{body}");
    assert_ne!(body["id"], "o-p2");
    assert_eq!(body["subject"]["reference"], "Patient/p1");
    // Two matches, one of them p1's: only p1's counts → 200 with p1's own.
    let (status, body) = c.post("/Observation", &t, obs, &[("If-None-Exist", "_id=o-p1,o-p2")]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["id"], "o-p1");
}

#[tokio::test]
async fn patient_tokens_cannot_change_resources_outside_the_compartment() {
    let (c, t, _d) = two_patients().await;
    assert_eq!(c.put("/Practitioner/dr", ADMIN_KEY, json!({"resourceType": "Practitioner", "id": "dr"})).await, 201);
    // Readable for reference resolution...
    assert_eq!(c.get("/Practitioner/dr", &t).await.0, 200);
    // ...but not writable.
    assert_eq!(c.put("/Practitioner/dr", &t, json!({"resourceType": "Practitioner", "id": "dr"})).await, 403);
    let (status, _) = c.post("/Organization", &t, json!({"resourceType": "Organization"}), &[]).await;
    assert_eq!(status, 403);
    let (status, _) = c.send(reqwest::Method::DELETE, "/Practitioner/dr", &t, None).await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn mixed_scopes_keep_the_compartment_for_patient_types() {
    let (c, _t, _d) = two_patients().await;
    let t = jwt("patient/Observation.rs user/Practitioner.rs", Some("p1"));
    assert_eq!(c.get("/Observation/o-p1", &t).await.0, 200);
    assert_eq!(c.get("/Observation/o-p2", &t).await.0, 404);
    let (_, b) = c.get("/Observation", &t).await;
    assert_eq!(ids_of(&b, "Observation"), vec!["o-p1"]);
}

#[tokio::test]
async fn mixed_permissions_on_one_type_keep_the_compartment_for_reads() {
    let (c, _t, _d) = two_patients().await;
    // Unrestricted create, but reading only within the compartment.
    let t = jwt("patient/Observation.rs user/Observation.c", Some("p1"));
    assert_eq!(c.get("/Observation/o-p1", &t).await.0, 200);
    assert_eq!(c.get("/Observation/o-p2", &t).await.0, 404);
    let (_, b) = c.get("/Observation", &t).await;
    assert_eq!(ids_of(&b, "Observation"), vec!["o-p1"]);
    // The user/ create permission does apply to creates.
    let other = json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"},
                       "subject": {"reference": "Patient/p2"}});
    assert_eq!(c.post("/Observation", &t, other, &[]).await.0, 201);
}

#[tokio::test]
async fn scopes_are_read_with_context_and_v2_permissions() {
    let (c, _t, _d) = two_patients().await;
    // v2 read+search: may search with POST, may not create.
    let t = jwt("patient/Observation.rs", Some("p1"));
    let resp = c.http.post(format!("{}/Observation/_search", c.base)).bearer_auth(&t)
        .header("Content-Type", "application/x-www-form-urlencoded").body("").send().await.unwrap();
    let status = resp.status().as_u16();
    let b: Value = resp.json().await.unwrap();
    assert_eq!(status, 200, "{b}");
    assert_eq!(b["total"], 1);
    let obs = json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"},
                     "subject": {"reference": "Patient/p1"}});
    assert_eq!(c.post("/Observation", &t, obs.clone(), &[]).await.0, 403);
    // v2 create.
    let t = jwt("patient/Observation.c", Some("p1"));
    assert_eq!(c.post("/Observation", &t, obs, &[]).await.0, 201);
    // Bulk import needs a system/ scope; user/*.write is not enough.
    let ndjson = json!({"resourceType": "Patient", "id": "bulk"}).to_string();
    let user_write = jwt("user/*.write", None);
    let resp = c.http.post(format!("{}/$import", c.base)).bearer_auth(&user_write)
        .header("Content-Type", "application/fhir+ndjson").body(ndjson.clone()).send().await.unwrap();
    assert_eq!(resp.status(), 403);
    let system_write = jwt("system/*.write", None);
    let resp = c.http.post(format!("{}/$import", c.base)).bearer_auth(&system_write)
        .header("Content-Type", "application/fhir+ndjson").body(ndjson).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    // A granular (query) scope reaches what its query matches, not
    // everything: no Observation here has a category (granular_scopes_test.rs
    // holds what one reaches). For a write it grants nothing.
    let t = jwt("user/Observation.rs?category=laboratory", None);
    let (status, b) = c.get("/Observation", &t).await;
    assert_eq!((status, &b["total"]), (200, &json!(0)), "{b}");
    assert!(b.get("entry").is_none(), "{b}");
    let t = jwt("user/Observation.cruds?category=laboratory", None);
    let lab = json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "category": [{"coding": [{"code": "laboratory"}]}]});
    assert_eq!(c.post("/Observation", &t, lab, &[]).await.0, 403);
}

#[tokio::test]
async fn includes_and_everything_respect_resource_type_scopes() {
    let (c, _t, _d) = two_patients().await;
    let t = jwt("user/Patient.rs", None);
    let (status, b) = c.get("/Patient?_id=p1&_revinclude=Observation:subject", &t).await;
    assert_eq!(status, 200);
    assert_eq!(ids_of(&b, "Patient"), vec!["p1"]);
    assert!(ids_of(&b, "Observation").is_empty(), "{b}");
    let (status, b) = c.get("/Patient/p1/$everything", &t).await;
    assert_eq!(status, 200);
    assert!(ids_of(&b, "Observation").is_empty(), "{b}");
    // With Observation scope they're there.
    let t = jwt("user/Patient.rs user/Observation.rs", None);
    let (_, b) = c.get("/Patient/p1/$everything", &t).await;
    assert_eq!(ids_of(&b, "Observation"), vec!["o-p1"]);
}

#[tokio::test]
async fn patient_search_pages_after_the_compartment_filter() {
    let (c, t, _d) = two_patients().await;
    // Other patients' Observations sort before p1's.
    for id in ["a1", "a2", "a3"] {
        assert_eq!(
            c.put(&format!("/Observation/{id}"), ADMIN_KEY, json!({
                "resourceType": "Observation", "id": id, "status": "final",
                "code": {"text": "x"}, "subject": {"reference": "Patient/p2"}
            }))
            .await,
            201
        );
    }
    let (status, b) = c.get("/Observation?_count=1", &t).await;
    assert_eq!(status, 200);
    assert_eq!(b["total"], 1);
    assert_eq!(ids_of(&b, "Observation"), vec!["o-p1"]);
    let (_, b) = c.get("/Observation?_summary=count", &t).await;
    assert_eq!(b["total"], 1);
}

#[tokio::test]
async fn patient_tokens_cannot_listen_on_the_websocket() {
    let (c, _t, _d) = two_patients().await;
    let t = jwt("patient/*.read", Some("p1"));
    // A plain GET is enough to see the refusal before any upgrade.
    assert_eq!(c.get("/ws", &t).await.0, 403);
    let t = jwt("user/Observation.read", None);
    assert_eq!(c.get("/ws", &t).await.0, 403, "needs Subscription read");
}

#[tokio::test]
async fn browse_is_for_operators_and_the_dashboard_escapes() {
    let (c, t, _d) = two_patients().await;
    // The dashboard's data endpoints take Basic credentials (operators) only.
    assert_eq!(c.get("/$browse/Patient", &t).await.0, 401);
    let resp = c.http.get(format!("{}/$browse/Patient", c.base)).basic_auth("ops", Some("ops-password"))
        .send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let html = c.http.get(format!("{}/", c.base)).basic_auth("ops", Some("ops-password")).send().await.unwrap().text().await.unwrap();
    assert!(html.contains("function esc("));
    assert!(!html.contains("onclick=\"showResource"), "no stored values in inline handlers");
}

#[tokio::test]
async fn static_apps_are_served_under_apps_only() {
    let apps = TempDir::new().unwrap();
    std::fs::create_dir(apps.path().join("demo-app")).unwrap();
    std::fs::write(apps.path().join("demo-app/index.html"), "<h1>app</h1>").unwrap();
    std::fs::write(apps.path().join("demo-app/app.js"), "1").unwrap();
    std::fs::write(apps.path().join("demo-app/manifest.json"), "{}").unwrap();
    let mut config = secured_config();
    config.apps.dir = Some(apps.path().to_path_buf());
    let (base, _d) = start(config).await;
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let get = |p: &str| http.get(format!("{base}{p}")).send();

    // App files are public (no credentials), under /apps/ only.
    let r = get("/apps/demo-app/").await.unwrap();
    assert_eq!(r.status(), 200);
    // The operator's page: not framed by another site, its scripts its own.
    assert_eq!(r.headers()["content-security-policy"], "frame-ancestors 'self'");
    assert_eq!(r.headers()["x-content-type-options"], "nosniff");
    assert_eq!(r.text().await.unwrap(), "<h1>app</h1>");
    let r = get("/apps/demo-app/app.js").await.unwrap();
    assert_eq!(r.headers()["content-type"], "application/javascript; charset=utf-8");
    // An app's JSON is its own, not FHIR.
    let r = get("/apps/demo-app/manifest.json").await.unwrap();
    assert_eq!(r.headers()["content-type"], "application/json; charset=utf-8");
    // SPA fallback.
    assert_eq!(get("/apps/demo-app/some/route").await.unwrap().text().await.unwrap(), "<h1>app</h1>");
    assert_eq!(get("/apps/demo-app").await.unwrap().status(), 308);
    // Not at the top level any more; unknown apps aren't public.
    assert_eq!(get("/demo-app/").await.unwrap().status(), 401);
    assert_eq!(get("/apps/other/").await.unwrap().status(), 401);
    // Listing.
    let list: Value = get("/$apps").await.unwrap().json().await.unwrap();
    assert_eq!(list["apps"][0]["path"], "/apps/demo-app/");
    // Path traversal stays refused.
    assert_eq!(get("/apps/demo-app/..%2F..%2Fetc%2Fpasswd").await.unwrap().status(), 400);
    // A symlink inside an app is not followed.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/hostname", apps.path().join("demo-app/leak")).unwrap();
        assert_eq!(get("/apps/demo-app/leak").await.unwrap().status(), 403);
    }
    // Unknown names aren't redirected as if they existed (with credentials: 404).
    let r = http.get(format!("{base}/apps/nope")).basic_auth("ops", Some("ops-password")).send().await.unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn no_apps_unless_configured() {
    let (base, _d) = start(secured_config()).await;
    let list: Value = reqwest::get(format!("{base}/$apps")).await.unwrap().json().await.unwrap();
    assert_eq!(list["apps"], json!([]));
}

/// A patient-scoped search narrows to the compartment in the index
/// (`_compartment`): the result must be exactly what the compartment test on
/// the resource lets through — references in arrays and in other fields
/// count; a versioned or absolute reference, or another patient's, doesn't.
#[tokio::test]
async fn patient_scoped_searches_return_exactly_the_compartment() {
    let (c, t, _d) = two_patients().await;
    let put = |path: &'static str, body: Value| {
        let c = &c;
        async move { assert_eq!(c.put(path, ADMIN_KEY, body).await, 201, "{path}") }
    };
    let obs = |id: &str, subject: &str| json!({"resourceType": "Observation", "id": id, "status": "final",
        "code": {"text": "x"}, "subject": {"reference": subject}});
    put("/Observation/o-hist", obs("o-hist", "Patient/p1/_history/1")).await;
    put("/Observation/o-abs", obs("o-abs", "http://other.example/fhir/Patient/p1")).await;
    let prov = |id: &str, targets: &[&str]| json!({"resourceType": "Provenance", "id": id, "recorded": "2024-01-01T00:00:00Z",
        "target": targets.iter().map(|t| json!({"reference": t})).collect::<Vec<_>>(),
        "agent": [{"who": {"display": "x"}}]});
    put("/Provenance/prov-both", prov("prov-both", &["Patient/p2", "Patient/p1"])).await;
    put("/Provenance/prov-p2", prov("prov-p2", &["Patient/p2"])).await;
    let task = |id: &str, f: &str, owner: Option<&str>| {
        let mut t = json!({"resourceType": "Task", "id": id, "status": "requested", "intent": "order", "for": {"reference": f}});
        if let Some(o) = owner { t["owner"] = json!({"reference": o}); }
        t
    };
    put("/Task/task-owner", task("task-owner", "Patient/p2", Some("Patient/p1"))).await;
    put("/Task/task-for", task("task-for", "Patient/p2", None)).await;
    put("/Coverage/cov-sub", json!({"resourceType": "Coverage", "id": "cov-sub", "status": "active",
        "beneficiary": {"reference": "Patient/p2"}, "subscriber": {"reference": "Patient/p1"},
        "payor": [{"display": "x"}]})).await;
    put("/Practitioner/prac", json!({"resourceType": "Practitioner", "id": "prac"})).await;

    let ids = |q: &'static str| {
        let (c, t) = (&c, &t);
        async move {
            let (s, b) = c.get(q, t).await;
            assert_eq!(s, 200, "{q}: {b}");
            let mut v: Vec<String> = b["entry"].as_array().cloned().unwrap_or_default().iter()
                .map(|e| e["resource"]["id"].as_str().unwrap().to_string()).collect();
            v.sort();
            (v, b["total"].as_u64())
        }
    };
    assert_eq!(ids("/Observation").await, (vec!["o-p1".to_string()], Some(1)));
    assert_eq!(ids("/Patient").await, (vec!["p1".to_string()], Some(1)));
    assert_eq!(ids("/Provenance").await, (vec!["prov-both".to_string()], Some(1)));
    assert_eq!(ids("/Task").await, (vec!["task-owner".to_string()], Some(1)));
    assert_eq!(ids("/Coverage").await, (vec!["cov-sub".to_string()], Some(1)));
    assert_eq!(ids("/Practitioner").await, (vec!["prac".to_string()], Some(1)), "not a compartment type");
    // With other criteria, paging and counting.
    assert_eq!(ids("/Observation?status=final&_count=1").await, (vec!["o-p1".to_string()], Some(1)));
    assert_eq!(ids("/Observation?_count=1&_offset=1").await, (vec![], Some(1)));
    let (_, b) = c.get("/Observation?_summary=count", &t).await;
    assert_eq!(b["total"], 1);
    // A count is a count: not a bound (_total=none), not a page (_count).
    let (_, b) = c.get("/Observation?_summary=count&_total=none&_count=0", &t).await;
    assert_eq!(b["total"], 1);
    let (_, b) = c.get("/Observation?status=final&_summary=count&_count=1&_total=none", ADMIN_KEY).await;
    assert_eq!(b["total"], 4, "o-p1, o-p2, o-hist, o-abs");
    // Conditional create decides on what the caller may see: of the four
    // final Observations, p1 sees one — it exists (200), no 412.
    let r = c.http.post(format!("{}/Observation", c.base)).bearer_auth(&t)
        .header("Content-Type", "application/fhir+json").header("If-None-Exist", "status=final")
        .body(obs("o-new", "Patient/p1").to_string()).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200, "the caller's one match exists");
    let b: Value = r.json().await.unwrap();
    assert_eq!(b["id"], "o-p1");
    let r = c.http.post(format!("{}/Observation", c.base)).bearer_auth(ADMIN_KEY)
        .header("Content-Type", "application/fhir+json").header("If-None-Exist", "status=final")
        .body(obs("o-new", "Patient/p1").to_string()).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 412, "several matches for an unrestricted caller");
    // Another patient's token sees the other side.
    let t2 = jwt("patient/*.read", Some("p2"));
    let (_, b) = c.get("/Task", &t2).await;
    assert_eq!(b["total"], 2, "for: p2 on both tasks");
}

/// During the upgrade from 0.16 the index serving searches has no
/// compartments (`_compartment`) yet: a patient-scoped search must fall back
/// to testing each match, not find nothing.
#[tokio::test]
async fn patient_scoped_searches_on_an_index_without_compartments() {
    let (_, t, dir) = two_patients().await;
    // Make the index look like 0.16's: no format record, no compartment rows;
    // then a server that opens it (a file's format is read when it's opened).
    let db = rusqlite::Connection::open(dir.path().join("i.sqlite")).unwrap();
    db.execute("DELETE FROM index_meta WHERE key = 'index_format'", []).unwrap();
    let removed = db
        .execute("DELETE FROM v_ref WHERE pid IN (SELECT pid FROM param WHERE name = '_compartment')", [])
        .unwrap();
    assert!(removed > 0, "the compartment rows were there");
    drop(db);
    let (base, _dir) = start_in(secured_config(), dir).await;
    let c = Client { http: reqwest::Client::new(), base };
    let (s, b) = c.get("/Observation", &t).await;
    assert_eq!(s, 200);
    assert_eq!(b["total"], 1, "{b}");
    assert_eq!(b["entry"][0]["resource"]["id"], "o-p1");
    let (_, b) = c.get("/Observation?_summary=count", &t).await;
    assert_eq!(b["total"], 1);
    // Quantities aren't in such an index either: 503, not an empty result.
    let (s, _) = c.get("/Observation?value-quantity=gt1", ADMIN_KEY).await;
    assert_eq!(s, 503);
    // Nor a sort by one (it would come back unsorted).
    let (s, _) = c.get("/Observation?_sort=-value-quantity", ADMIN_KEY).await;
    assert_eq!(s, 503);
}

/// A refusal from the auth layer is a FHIR answer too.
#[tokio::test]
async fn refusals_are_fhir_json() {
    let (base, _dir) = start(secured_config()).await;
    let r = reqwest::get(format!("{base}/Patient")).await.unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(r.headers()["content-type"], "application/fhir+json; charset=utf-8");
    let b: Value = r.json().await.unwrap();
    assert_eq!(b["resourceType"], "OperationOutcome");
}

/// A token for one patient reaches nothing of another's through the paths
/// added before 1.0: searches inside a batch, `$everything`, reverse chains
/// and includes, chains, a delete's history version, counts, POST _search
/// and conditional updates.
#[tokio::test]
async fn a_patient_token_reaches_no_other_patient_through_the_newer_paths() {
    let (c, t, _dir) = two_patients().await;
    let ids = |b: &Value| -> Vec<String> {
        b["entry"].as_array().map(|e| e.iter().map(|x| format!("{}/{}", x["resource"]["resourceType"].as_str().unwrap_or(""), x["resource"]["id"].as_str().unwrap_or(""))).collect()).unwrap_or_default()
    };
    let leaks = |found: Vec<String>| found.into_iter().filter(|i| i.ends_with("p2")).collect::<Vec<_>>();

    // A search inside a batch is the same search (compartment applied).
    let batch = json!({"resourceType": "Bundle", "type": "batch", "entry": [
        {"request": {"method": "GET", "url": "Observation"}},
        {"request": {"method": "GET", "url": "Patient?_revinclude=Observation:subject"}},
        {"request": {"method": "GET", "url": "Observation?_summary=count"}}]});
    let (s, b) = c.send(reqwest::Method::POST, "/", &t, Some(batch)).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(leaks(ids(&b["entry"][0]["resource"])), Vec::<String>::new(), "{b}");
    assert_eq!(leaks(ids(&b["entry"][1]["resource"])), Vec::<String>::new(), "{b}");
    assert_eq!(b["entry"][2]["resource"]["total"], 1, "{b}");
    // Reading another's by id in a batch: a 404 entry, as for none.
    let batch = json!({"resourceType": "Bundle", "type": "batch", "entry": [{"request": {"method": "GET", "url": "Observation/o-p2"}}]});
    let (_, b) = c.send(reqwest::Method::POST, "/", &t, Some(batch)).await;
    assert_eq!(b["entry"][0]["response"]["status"], "404 Not Found", "{b}");

    // $everything of the other patient; of one's own, only one's own.
    assert_eq!(c.get("/Patient/p2/$everything", &t).await.0, 404);
    let (s, b) = c.get("/Patient/p1/$everything?_count=1", &t).await;
    assert_eq!(s, 200);
    assert_eq!(b["total"], 2, "{b}");
    let (_, b2) = c.get("/Patient/p1/$everything?_count=1&_offset=1", &t).await;
    assert_eq!(leaks([ids(&b), ids(&b2)].concat()), Vec::<String>::new());

    // Chains, reverse chains, includes, counts, POST _search.
    for q in [
        "/Observation?subject:Patient._id=p2",
        "/Patient?_has:Observation:subject:status=final",
        "/Observation?_include=Observation:subject",
        "/Patient?_id=p2",
        "/Observation?_id=o-p2",
    ] {
        let (s, b) = c.get(q, &t).await;
        assert_eq!(s, 200, "{q}: {b}");
        assert_eq!(leaks(ids(&b)), Vec::<String>::new(), "{q}");
    }
    let (_, b) = c.get("/Observation?_summary=count", &t).await;
    assert_eq!(b["total"], 1);
    let r = c.http.post(format!("{}/Observation/_search", c.base)).bearer_auth(&t)
        .header("Content-Type", "application/x-www-form-urlencoded").body("_id=o-p2").send().await.unwrap();
    let b: Value = r.json().await.unwrap();
    assert_eq!(b["total"], 0, "{b}");

    // The other patient's resource deleted: its history and its delete
    // version stay out of reach (404, as for none — not 410).
    assert_eq!(c.send(reqwest::Method::DELETE, "/Observation/o-p2", ADMIN_KEY, None).await.0, 204);
    assert_eq!(c.get("/Observation/o-p2/_history", &t).await.0, 404);
    assert_eq!(c.get("/Observation/o-p2/_history/2", &t).await.0, 404);

    // A conditional update matching only the other's resources creates one's
    // own instead of replacing theirs; one into their compartment is refused.
    let obs = |subject: &str| json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": {"reference": subject}});
    let (s, _) = c.send(reqwest::Method::PUT, "/Observation?subject=Patient/p2", &t, Some(obs("Patient/p2"))).await;
    assert_eq!(s, 403);
}

/// The compartment check sees the id the server stores: a POST's body id is
/// ignored (a new id is assigned), so a patient token can't create a Patient
/// by naming its own id in the body; a PUT's body carries the URL's id (one
/// without is a 400, whoever sends it). A transaction's urn:uuid references to
/// oneself are resolved before the check.
#[tokio::test]
async fn compartment_checks_see_the_stored_id() {
    let (c, t, _dir) = two_patients().await;
    let (s, b) = c.send(reqwest::Method::POST, "/Patient", &t, Some(json!({"resourceType": "Patient", "id": "p1"}))).await;
    assert_eq!(s, 403, "a new Patient is outside the token's compartment: {b}");
    // PUT of one's own Patient; with no id in the body, a 400 (http.html, update).
    assert_eq!(c.put("/Patient/p1", &t, json!({"resourceType": "Patient", "id": "p1", "gender": "female"})).await, 200);
    assert_eq!(c.put("/Patient/p1", &t, json!({"resourceType": "Patient", "gender": "female"})).await, 400);
    // A transaction creating an Observation for oneself through a urn:uuid
    // reference is allowed (it's resolved before the check)... here the
    // reference is to Patient/p1 directly, and via urn to a PUT of p1.
    let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [
        {"fullUrl": "urn:uuid:aaaa", "request": {"method": "PUT", "url": "Patient/p1"}, "resource": {"resourceType": "Patient", "id": "p1"}},
        {"request": {"method": "POST", "url": "Observation"}, "resource": {"resourceType": "Observation", "status": "final",
            "code": {"text": "x"}, "subject": {"reference": "urn:uuid:aaaa"}}}]});
    let (s, b) = c.send(reqwest::Method::POST, "/", &t, Some(bundle)).await;
    assert_eq!(s, 200, "{b}");
}

/// Another patient's deleted resource: reading it says nothing (404, not
/// 410), and it can't be created again by someone else to take over its
/// history.
#[tokio::test]
async fn another_patients_deleted_resource_stays_theirs() {
    let (c, t, _dir) = two_patients().await;
    assert_eq!(c.send(reqwest::Method::DELETE, "/Observation/o-p2", ADMIN_KEY, None).await.0, 204);
    assert_eq!(c.get("/Observation/o-p2", &t).await.0, 404);
    let obs = json!({"resourceType": "Observation", "id": "o-p2", "status": "final", "code": {"text": "x"}, "subject": {"reference": "Patient/p1"}});
    // A patient-scoped PUT doesn't create: 404, alone and as a batch entry.
    assert_eq!(c.put("/Observation/o-p2", &t, obs.clone()).await, 404);
    let bundle = json!({"resourceType": "Bundle", "type": "batch", "entry": [{"request": {"method": "PUT", "url": "Observation/o-p2"}, "resource": obs}]});
    let (s, b) = c.send(reqwest::Method::POST, "/", &t, Some(bundle)).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["entry"][0]["response"]["status"], "404 Not Found", "{b}");
    assert_eq!(c.get("/Observation/o-p2", ADMIN_KEY).await.0, 410, "not created again");
    // One's own deleted resource: 410 as before.
    assert_eq!(c.send(reqwest::Method::DELETE, "/Observation/o-p1", ADMIN_KEY, None).await.0, 204);
    assert_eq!(c.get("/Observation/o-p1", &t).await.0, 410);
}

/// Two Authorization headers are refused, whichever comes first: a proxy in
/// front could check one and this server the other.
#[tokio::test]
async fn two_authorization_headers_are_refused() {
    let (base, _d) = start(secured_config()).await;
    let c = reqwest::Client::new();
    let get = |headers: &[&str]| {
        let mut r = c.get(format!("{base}/Patient"));
        for h in headers {
            r = r.header("Authorization", *h);
        }
        r.send()
    };
    let good = format!("Bearer {ADMIN_KEY}");
    assert_eq!(get(&[&good]).await.unwrap().status(), 200);
    assert_eq!(get(&[&good, "Bearer forged"]).await.unwrap().status(), 400);
    assert_eq!(get(&["Bearer forged", &good]).await.unwrap().status(), 400);
}

/// Conditional references resolve as the caller, on every write path: a
/// patient token resolves to its own patient (in a transaction too — the
/// entries are authorized as resolved), not to another's; a token whose scope
/// doesn't search the referenced type can't use one.
#[tokio::test]
async fn conditional_references_resolve_as_the_caller() {
    let (c, t, _d) = two_patients().await;
    for p in ["p1", "p2"] {
        let body = json!({"resourceType": "Patient", "id": p, "identifier": [{"system": "urn:mrn", "value": p}]});
        assert_eq!(c.put(&format!("/Patient/{p}"), ADMIN_KEY, body).await, 200);
    }
    let obs = |mrn: &str| json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"},
        "subject": {"reference": format!("Patient?identifier=urn:mrn|{mrn}")}});
    let tx = |mrn: &str| json!({"resourceType": "Bundle", "type": "transaction", "entry": [
        {"resource": obs(mrn), "request": {"method": "POST", "url": "Observation"}}]});
    // Their own patient: resolved and allowed, directly and in a transaction.
    let (s, o) = c.send(reqwest::Method::POST, "/Observation", &t, Some(obs("p1"))).await;
    assert_eq!(s, 201, "{o}");
    assert_eq!(o["subject"]["reference"], "Patient/p1");
    let (s, b) = c.send(reqwest::Method::POST, "/", &t, Some(tx("p1"))).await;
    assert_eq!(s, 200, "{b}");
    // Another patient: not found as this caller (their search sees only p1).
    let (s, _) = c.send(reqwest::Method::POST, "/Observation", &t, Some(obs("p2"))).await;
    assert_eq!(s, 412);
    let (s, _) = c.send(reqwest::Method::POST, "/", &t, Some(tx("p2"))).await;
    assert_eq!(s, 412);
    // A scope that may write Observations but not search Patients.
    let narrow = jwt("user/Observation.write", None);
    let (s, o) = c.send(reqwest::Method::POST, "/Observation", &narrow, Some(obs("p1"))).await;
    assert_eq!(s, 403, "{o}");
}

/// A Bundle's scopes are checked before any body: a token that may not create
/// Observations is refused the whole batch (403), even when that entry's
/// body would itself be refused (400/412 inside a 200 before).
#[tokio::test]
async fn bundle_scopes_come_before_bodies() {
    let (c, _t, _d) = two_patients().await;
    let reader = jwt("user/Patient.read", None);
    for body in [
        json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"},
               "subject": {"reference": "Patient?identifier=urn:mrn|none"}}),
        json!({"resourceType": "Observation", "code": {"text": "x"}}),
    ] {
        let batch = json!({"resourceType": "Bundle", "type": "batch", "entry": [
            {"resource": body, "request": {"method": "POST", "url": "Observation"}}]});
        let (s, b) = c.send(reqwest::Method::POST, "/", &reader, Some(batch)).await;
        assert_eq!(s, 403, "{b}");
    }
}

/// Only the routes there are skip per-resource scopes as bulk export: a
/// resource whose id is `$export` (writable before 0.18) is read and deleted
/// under its type's scopes like any other. It used to be reached by any path
/// ending in $export, by any method: read and deleted with a token that had
/// no Observation scope at all.
#[tokio::test]
async fn a_path_ending_in_export_is_not_exempt_from_scopes() {
    let (base, dir) = start(secured_config()).await;
    let c = Client { http: reqwest::Client::new(), base };
    assert_eq!(c.put("/Patient/p2", ADMIN_KEY, json!({"resourceType": "Patient", "id": "p2"})).await, 201);
    // As an old release could have stored it (an id with `$` is refused now).
    let old = json!({"resourceType": "Observation", "id": "$export", "status": "final",
                     "code": {"text": "x"}, "subject": {"reference": "Patient/p2"}});
    SqliteStore::open(dir.path().join("r.sqlite"))
        .unwrap()
        .put_with_version("Observation", "$export", "1", old.to_string().as_bytes(), "POST")
        .unwrap();

    let patient_token = jwt("patient/Patient.read", Some("p2"));
    let (status, body) = c.get("/Observation/$export", &patient_token).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(c.get("/Observation/abc", &patient_token).await.0, 403, "the control: no Observation scope");
    let (status, body) = c.send(reqwest::Method::DELETE, "/Observation/$export", &patient_token, None).await;
    assert_eq!(status, 403, "{body}");

    // A system token without Observation scopes: refused for its scopes, not
    // as a patient-scoped token without a patient.
    let (status, body) = c.get("/Observation/$export", &jwt("system/Patient.read", None)).await;
    assert_eq!(status, 403, "{body}");
    assert!(!body.to_string().contains("without patient context"), "{body}");

    // Still there, and the export routes still answer.
    assert_eq!(c.get("/Observation/$export", ADMIN_KEY).await.0, 200);
    assert_ne!(c.get("/Patient/$export", &jwt("system/*.read", None)).await.0, 403);
}

/// A conditional PATCH matches as the token searches: `status=final` meets one
/// Observation of each patient, and a p1 token's patches its own (a match
/// made as the server sees would be 412, telling it another one exists). Its
/// search needs the type's `s` permission, as a conditional update's does.
#[tokio::test]
async fn a_conditional_patch_matches_what_the_token_sees() {
    let (c, t, _d) = two_patients().await;
    let patch = |token: &str| {
        c.http.patch(format!("{}/Observation?status=final", c.base)).bearer_auth(token.to_string())
            .header("Content-Type", "application/json-patch+json")
            .body(json!([{"op": "replace", "path": "/code/text", "value": "patched"}]).to_string()).send()
    };
    let r = patch(&t).await.unwrap();
    assert_eq!(r.status(), 200);
    let b: Value = r.json().await.unwrap();
    assert_eq!(b["id"], "o-p1");
    let (_, p2) = c.get("/Observation/o-p2", ADMIN_KEY).await;
    assert_eq!(p2["meta"]["versionId"], "1", "another patient's untouched");
    // Without `s` on Observation: no search, so no match made (403).
    let no_search = jwt("patient/Observation.u", Some("p1"));
    assert_eq!(patch(&no_search).await.unwrap().status(), 403);
}

/// A 401's headers are readable cross-origin as well (WWW-Authenticate says
/// what credentials are asked for): with auth on, every header of a refusal is
/// safelisted or exposed.
#[tokio::test]
async fn cors_exposes_what_a_refusal_carries() {
    let (base, _d) = start(secured_config()).await;
    let c = reqwest::Client::new();
    const SAFELISTED: [&str; 7] = ["cache-control", "content-language", "content-length", "content-type", "expires", "last-modified", "pragma"];
    const TRANSPORT: [&str; 7] = ["date", "vary", "transfer-encoding", "connection", "x-content-type-options",
        "content-security-policy", "access-control-allow-origin"];
    let mut challenged = false;
    for path in ["/Patient", "/", "/Patient/p1"] {
        let r = c.get(format!("{base}{path}")).header("Origin", "https://app.example").send().await.unwrap();
        assert_eq!(r.status(), 401, "{path}");
        let exposed: Vec<String> = r.headers().get("access-control-expose-headers").map(|v| v.to_str().unwrap())
            .unwrap_or("").split(',').map(|h| h.trim().to_ascii_lowercase()).collect();
        for name in r.headers().keys().map(|n| n.as_str()) {
            if name.starts_with("access-control-") || TRANSPORT.contains(&name) {
                continue;
            }
            challenged |= name == "www-authenticate";
            assert!(SAFELISTED.contains(&name) || exposed.iter().any(|e| e == name), "{path}: {name} not readable ({exposed:?})");
        }
    }
    assert!(challenged, "a 401 with WWW-Authenticate was among them");
}

/// With `nosniff`, a browser runs a script or applies a style only if it is
/// served as one: the static files' types are what lets an app load. `.js`,
/// `.mjs` and `.css` under `/apps/` and `/ui/` (the same table) are served so.
#[tokio::test]
async fn static_scripts_and_styles_are_served_with_their_types() {
    let files = TempDir::new().unwrap();
    for dir in ["demo-app", "ui"] {
        std::fs::create_dir(files.path().join(dir)).unwrap();
        for (name, body) in [("index.html", "<h1>x</h1>"), ("a.js", "1"), ("m.mjs", "1"), ("s.css", "a{}")] {
            std::fs::write(files.path().join(dir).join(name), body).unwrap();
        }
    }
    let mut config = secured_config();
    config.apps.dir = Some(files.path().to_path_buf());
    // /ui/ is mounted from SAZARE_UI_DIR when the router is built. Only this
    // test sets it; another test's server mounting it meanwhile serves nothing
    // anyone asks for.
    unsafe { std::env::set_var("SAZARE_UI_DIR", files.path().join("ui")) };
    let (base, _d) = start(config).await;
    unsafe { std::env::remove_var("SAZARE_UI_DIR") };
    let http = reqwest::Client::new();
    for prefix in ["/apps/demo-app", "/ui"] {
        for (file, want) in [
            ("a.js", "application/javascript; charset=utf-8"),
            ("m.mjs", "application/javascript; charset=utf-8"),
            ("s.css", "text/css; charset=utf-8"),
        ] {
            // /apps/ is public; /ui/ is the dashboard's, behind Basic credentials.
            let r = http.get(format!("{base}{prefix}/{file}")).basic_auth("ops", Some("ops-password")).send().await.unwrap();
            assert_eq!(r.status(), 200, "{prefix}/{file}");
            assert_eq!(r.headers()["content-type"], want, "{prefix}/{file}");
            assert_eq!(r.headers()["x-content-type-options"], "nosniff", "{prefix}/{file}");
        }
    }
}

/// A chained or `_has` parameter searches the type it goes through: it needs
/// that type's `s`, and goes only through what the token reaches of it. A
/// patient's token learned of another patient's resources by what a search
/// of a type outside the compartment returned (`Practitioner?_has:
/// Observation:performer:…` matched on anyone's Observations), and a token
/// with no scope for a type could ask about its resources one criterion at
/// a time.
#[tokio::test]
async fn a_chain_or_has_goes_only_through_what_the_token_reaches() {
    let (c, _t, _d) = two_patients().await;
    for (id, patient) in [("pr1", "p1"), ("pr2", "p2")] {
        assert_eq!(c.put(&format!("/Practitioner/{id}"), ADMIN_KEY, json!({"resourceType": "Practitioner", "id": id, "active": true})).await, 201);
        let o = json!({"resourceType": "Observation", "id": format!("by-{id}"), "status": "final", "code": {"text": "x"},
                       "subject": {"reference": format!("Patient/{patient}")}, "performer": [{"reference": format!("Practitioner/{id}")}]});
        assert_eq!(c.put(&format!("/Observation/by-{id}"), ADMIN_KEY, o).await, 201);
    }
    let ids = |b: &Value, rt: &str| {
        let mut v = ids_of(b, rt);
        v.sort();
        v
    };
    let has = "/Practitioner?_has:Observation:performer:status=final";
    // The control: an operator's search goes through everyone's Observations.
    let (status, b) = c.get(has, ADMIN_KEY).await;
    assert_eq!((status, ids(&b, "Practitioner")), (200, vec!["pr1".to_string(), "pr2".to_string()]), "{b}");

    // p1's token: both Practitioners are readable (outside the compartment),
    // and only p1's Observations say which of them is found.
    let p1 = jwt("patient/*.rs", Some("p1"));
    let (_, b) = c.get("/Practitioner", &p1).await;
    assert_eq!(ids(&b, "Practitioner"), ["pr1", "pr2"], "the control: {b}");
    let (status, b) = c.get(has, &p1).await;
    assert_eq!((status, ids(&b, "Practitioner"), &b["total"]), (200, vec!["pr1".to_string()], &json!(1)), "{b}");
    for of_p2 in [
        "/Practitioner?_has:Observation:performer:patient=p2",
        "/Practitioner?_has:Observation:performer:subject=Patient/p2",
        "/Practitioner?_has:Observation:performer:_id=by-pr2",
        "/Practitioner?_has:Observation:performer:status=final&_id=pr2",
        "/Practitioner?_has:Observation:performer:status=final&_id=pr2&_summary=count",
    ] {
        let (status, b) = c.get(of_p2, &p1).await;
        assert_eq!((status, ids(&b, "Practitioner"), &b["total"]), (200, vec![], &json!(0)), "{of_p2}: {b}");
    }
    // A chain, from the patient's own Observations to a Patient: its own.
    let (status, b) = c.get("/Observation?subject:Patient._id=p1", &p1).await;
    assert_eq!((status, ids(&b, "Observation")), (200, vec!["by-pr1".to_string(), "o-p1".to_string()]), "{b}");
    let (status, b) = c.get("/Observation?subject:Patient._id=p2", &p1).await;
    assert_eq!((status, ids(&b, "Observation")), (200, vec![]), "{b}");
    // Without a patient in the token: nothing reached, nothing gone through.
    let (status, _) = c.get(has, &jwt("patient/*.rs", None)).await;
    assert_eq!(status, 403);
    // A patient's scope for Observation beside a user's for Practitioner.
    let (status, b) = c.get(has, &jwt("user/Practitioner.rs patient/Observation.rs", Some("p2"))).await;
    assert_eq!((status, ids(&b, "Practitioner")), (200, vec!["pr2".to_string()]), "{b}");

    // No scope for the type gone through: refused, naming it, each way a
    // search is made.
    let says = |b: &Value| b["issue"][0]["diagnostics"].as_str().unwrap_or_default().to_string();
    for (scopes, path, through) in [
        ("user/Practitioner.rs", has, "Observation"),
        ("user/Practitioner.rs user/Observation.r", has, "Observation"),
        ("user/Patient.rs", "/Patient?_has:Observation:subject:status=final", "Observation"),
        ("user/Observation.rs", "/Observation?subject:Patient._id=p2", "Patient"),
        ("user/Observation.rs", "/Observation?subject:Patient.active=true&_summary=count", "Patient"),
        ("user/Observation.rs user/Practitioner.rs", "/Observation?performer:Practitioner.active=true&subject:Patient._id=p1", "Patient"),
    ] {
        let token = jwt(scopes, None);
        let (status, b) = c.get(path, &token).await;
        assert!(status == 403 && says(&b).contains(&format!("through {through} searches {through}")), "[{scopes}] {path}: {status} {b}");
        let (query_type, query) = path.trim_start_matches('/').split_once('?').unwrap();
        let r = c.http.post(format!("{}/{query_type}/_search", c.base)).bearer_auth(&token)
            .header("Content-Type", "application/x-www-form-urlencoded").body(query.to_string()).send().await.unwrap();
        assert_eq!(r.status(), 403, "[{scopes}] POST {query_type}/_search {query}");
        let batch = json!({"resourceType": "Bundle", "type": "batch", "entry": [{"request": {"method": "GET", "url": path.trim_start_matches('/')}}]});
        let (status, b) = c.post("/", &token, batch, &[]).await;
        let entry = b["entry"][0]["response"]["status"].as_str().unwrap_or_default().to_string();
        assert!(status == 200 && entry.starts_with("403"), "[{scopes}] a batch's {path}: {status} {b}");
    }
    // With the scope: answered, as an operator is.
    let (status, b) = c.get(has, &jwt("user/Practitioner.rs user/Observation.s", None)).await;
    assert_eq!((status, ids(&b, "Practitioner")), (200, vec!["pr1".to_string(), "pr2".to_string()]), "{b}");

    // A conditional interaction's criteria are a search too.
    let writer = jwt("user/Observation.cruds", None);
    let chained = "subject:Patient._id=p2";
    let o = json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": {"reference": "Patient/p2"}});
    let (status, b) = c.post("/Observation", &writer, o.clone(), &[("If-None-Exist", chained)]).await;
    assert!(status == 403 && says(&b).contains("through Patient searches Patient"), "If-None-Exist: {status} {b}");
    let (status, b) = c.send(reqwest::Method::DELETE, &format!("/Observation?{chained}"), &writer, None).await;
    assert!(status == 403 && says(&b).contains("through Patient"), "a conditional delete: {status} {b}");
    let (status, b) = c.send(reqwest::Method::PUT, &format!("/Observation?{chained}"), &writer, Some(o)).await;
    assert!(status == 403 && says(&b).contains("through Patient"), "a conditional update: {status} {b}");
    // Nothing was deleted or written by them.
    let (_, b) = c.get("/Observation", ADMIN_KEY).await;
    assert_eq!(ids(&b, "Observation"), ["by-pr1", "by-pr2", "o-p1", "o-p2"], "{b}");
    // A conditional delete whose criteria go through another patient's
    // Observations matches nothing: pr2 is not found by p2's Observation,
    // and stays. Through the token's own patient's, pr1 is found and deleted.
    let mixed = jwt("user/Practitioner.cruds patient/Observation.rs", Some("p1"));
    let (status, _) = c.send(reqwest::Method::DELETE, "/Practitioner?_has:Observation:performer:patient=p2", &mixed, None).await;
    assert_eq!(status, 204);
    let (_, b) = c.get("/Practitioner", ADMIN_KEY).await;
    assert_eq!(ids(&b, "Practitioner"), ["pr1", "pr2"], "{b}");
    let (status, _) = c.send(reqwest::Method::DELETE, "/Practitioner?_has:Observation:performer:patient=p1", &mixed, None).await;
    assert_eq!(status, 204);
    let (_, b) = c.get("/Practitioner", ADMIN_KEY).await;
    assert_eq!(ids(&b, "Practitioner"), ["pr2"], "the control: {b}");
    // A patient's conditional delete through its own Patient finds its own.
    let p2_writer = jwt("patient/Observation.cruds patient/Patient.rs", Some("p2"));
    let (status, _) = c.send(reqwest::Method::DELETE, "/Observation?subject:Patient._id=p1", &p2_writer, None).await;
    assert_eq!(status, 204, "another patient's: nothing matched");
    let (_, b) = c.get("/Observation", ADMIN_KEY).await;
    assert_eq!(ids(&b, "Observation").len(), 4, "{b}");
}

/// A Subscription is a standing search whose matches are sent out, whole
/// resources to a rest-hook: who writes one, or listens to one on `/ws`,
/// must reach every resource of the type its criteria watch (to search and
/// to read), and of each type a chain or `_has` in them goes through. A
/// token with a scope for Subscription alone was sent every Observation
/// written, any patient's.
#[tokio::test]
async fn a_subscription_is_held_only_by_who_may_read_all_it_watches() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

    let (tx, mut rx) = mpsc::unbounded_channel::<(String, Value)>();
    async fn sink(
        axum::extract::State(tx): axum::extract::State<mpsc::UnboundedSender<(String, Value)>>,
        axum::extract::Path(who): axum::extract::Path<String>,
        body: String,
    ) -> &'static str {
        let _ = tx.send((who, serde_json::from_str(&body).unwrap_or(Value::Null)));
        "ok"
    }
    let app = axum::Router::new().route("/hook/{who}", axum::routing::post(sink)).with_state(tx);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hooks = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut config = secured_config();
    config.subscription.allow_private_endpoints = true;
    let (base, _d) = start(config).await;
    let c = Client { http: reqwest::Client::new(), base };
    let sub = |who: &str, criteria: &str| {
        json!({"resourceType": "Subscription", "status": "active", "reason": "test", "criteria": criteria,
               "channel": {"type": "rest-hook", "endpoint": format!("{hooks}/{who}"), "payload": "application/fhir+json"}})
    };
    let says = |b: &Value| b["issue"][0]["diagnostics"].as_str().unwrap_or_default().to_string();
    // An operator's Subscription, for the tokens below to try to change.
    let mut operators = sub("operator", "Observation?status=final");
    operators["id"] = json!("operators");
    assert_eq!(c.put("/Subscription/operators", ADMIN_KEY, operators.clone()).await, 201);

    // Refused: each token lacks, of a type the criteria watch or go
    // through, the reach of every resource for `s` or for `r`.
    let refused = [
        ("user/Subscription.cruds", None, "Observation?status=final", "Observation"),
        ("user/Subscription.cruds", None, "Observation", "Observation"),
        ("user/Subscription.cruds user/Observation.s", None, "Observation?status=final", "Observation"),
        ("user/Subscription.cruds user/Observation.r", None, "Observation?status=final", "Observation"),
        ("user/Subscription.cruds user/Observation.cud", None, "Observation?status=final", "Observation"),
        ("user/Subscription.cruds user/Patient.rs", None, "Observation?status=final", "Observation"),
        // Narrowed by a query, or to a patient: not every resource.
        ("user/Subscription.cruds user/Observation.rs?category=laboratory", None, "Observation?status=final", "Observation"),
        ("user/Subscription.cruds user/Observation.rs?category=laboratory", None, "Observation?category=laboratory", "Observation"),
        ("user/Subscription.cruds patient/Observation.rs", Some("p1"), "Observation?status=final", "Observation"),
        ("user/Subscription.cruds user/Observation.s patient/Observation.r", Some("p1"), "Observation?status=final", "Observation"),
        // What the criteria go through.
        ("user/Subscription.cruds user/Observation.rs", None, "Observation?subject:Patient._id=p1", "Patient"),
        ("user/Subscription.cruds user/Observation.rs user/Patient.r", None, "Observation?subject:Patient._id=p1", "Patient"),
        ("user/Subscription.cruds user/Patient.rs", None, "Patient?_has:Observation:subject:status=final", "Observation"),
        ("user/Subscription.cruds user/Observation.rs patient/Patient.rs", Some("p1"), "Observation?subject:Patient._id=p1", "Patient"),
    ];
    for (i, (scopes, patient, criteria, lacking)) in refused.iter().enumerate() {
        let token = jwt(scopes, *patient);
        let who = format!("refused-{i}");
        let body = sub(&who, criteria);
        let mut with_id = body.clone();
        with_id["id"] = json!(who);
        let (status, b) = c.send(reqwest::Method::POST, "/Subscription", &token, Some(body.clone())).await;
        assert!(status == 403 && says(&b).contains(&format!("on every {lacking}")), "[{scopes}] POST {criteria}: {status} {b}");
        assert_eq!(c.put(&format!("/Subscription/{who}"), &token, with_id.clone()).await, 403, "[{scopes}] PUT {criteria}");
        // An existing one made its own: by an update, by a patch of its criteria.
        let mut taken = body.clone();
        taken["id"] = json!("operators");
        assert_eq!(c.put("/Subscription/operators", &token, taken).await, 403, "[{scopes}] PUT over the operator's");
        let patch = json!([{"op": "replace", "path": "/channel/endpoint", "value": format!("{hooks}/{who}")}, {"op": "replace", "path": "/criteria", "value": criteria}]);
        let r = c.http.patch(format!("{}/Subscription/operators", c.base)).bearer_auth(&token)
            .header("Content-Type", "application/json-patch+json").body(patch.to_string()).send().await.unwrap();
        assert_eq!(r.status(), 403, "[{scopes}] PATCH {criteria}");
        for kind in ["batch", "transaction"] {
            for entry in [json!({"request": {"method": "POST", "url": "Subscription"}, "resource": body}),
                          json!({"request": {"method": "PUT", "url": format!("Subscription/{who}")}, "resource": with_id})] {
                let (status, b) = c.post("/", &token, json!({"resourceType": "Bundle", "type": kind, "entry": [entry]}), &[]).await;
                let entry_status = b["entry"][0]["response"]["status"].as_str().unwrap_or_default().to_string();
                assert!(status == 403 || entry_status.starts_with("403"), "[{scopes}] a {kind}'s entry for {criteria}: {status} {b}");
            }
        }
    }
    // Nothing of theirs was stored, and the operator's is as it was.
    let (_, b) = c.get("/Subscription", ADMIN_KEY).await;
    assert_eq!(ids_of(&b, "Subscription"), ["operators"], "{b}");
    assert_eq!(c.get("/Subscription/operators", ADMIN_KEY).await.1["channel"]["endpoint"], operators["channel"]["endpoint"]);

    // Allowed: every resource of each type, for `s` and `r`.
    let allowed = [
        ("user/Subscription.cruds user/Observation.rs", "Observation?status=final"),
        ("user/Subscription.cruds user/Observation.read", "Observation?status=final"),
        ("user/Subscription.c user/*.rs", "Observation?status=final"),
        ("system/*.cruds", "Observation"),
        ("user/Subscription.cruds user/Observation.rs user/Patient.s", "Observation?subject:Patient._id=p1"),
        // A scope with a query beside one without: everything all the same.
        ("user/Subscription.cruds user/Observation.rs user/Observation.rs?category=laboratory", "Observation?status=final"),
    ];
    for (i, (scopes, criteria)) in allowed.iter().enumerate() {
        let (status, b) = c.send(reqwest::Method::POST, "/Subscription", &jwt(scopes, None), Some(sub(&format!("allowed-{i}"), criteria))).await;
        assert_eq!(status, 201, "[{scopes}] {criteria}: {b}");
    }

    // A websocket Subscription: a ping says a match was written. Bound only
    // by who may read all it watches.
    let mut ws_sub = json!({"resourceType": "Subscription", "id": "pings", "status": "active", "reason": "test",
                            "criteria": "Observation?status=final", "channel": {"type": "websocket"}});
    assert_eq!(c.put("/Subscription/pings", ADMIN_KEY, ws_sub.clone()).await, 201);
    ws_sub["id"] = json!("other");
    let bind = |scopes: &'static str| {
        let url = format!("{}/ws", c.base.replace("http://", "ws://"));
        async move {
            let mut request = url.into_client_request().unwrap();
            request.headers_mut().insert("Authorization", format!("Bearer {}", jwt(scopes, None)).parse().unwrap());
            let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
            ws.send(Message::text("bind pings")).await.unwrap();
            let answer = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while let Some(Ok(m)) = ws.next().await {
                    if let Ok(t) = m.to_text() && !t.is_empty() {
                        return t.to_string();
                    }
                }
                String::new()
            })
            .await
            .expect("an answer to bind");
            (ws, answer)
        }
    };
    let (_reader, answer) = bind("user/Subscription.rs user/Observation.rs").await;
    assert_eq!(answer, "bound pings");
    for scopes in ["user/Subscription.rs", "user/Subscription.rs user/Observation.s", "user/Subscription.rs user/Observation.rs?category=laboratory"] {
        let (mut ws, answer) = bind(scopes).await;
        assert!(answer.starts_with("error pings: the token's scopes don't reach"), "[{scopes}] {answer}");
        // And no ping follows a write.
        assert_eq!(c.put("/Observation/for-ws", ADMIN_KEY, json!({"resourceType": "Observation", "id": "for-ws", "status": "final", "code": {"text": "x"}})).await / 100, 2);
        let more = tokio::time::timeout(std::time::Duration::from_millis(300), async {
            while let Some(Ok(m)) = ws.next().await {
                if m.to_text().is_ok_and(|t| t.starts_with("ping")) {
                    return true;
                }
            }
            false
        })
        .await;
        assert!(!matches!(more, Ok(true)), "[{scopes}] a ping came");
    }

    // A matching Observation is written: delivered to the operator's and
    // the allowed tokens' endpoints, and to none of the refused ones'.
    while rx.try_recv().is_ok() {}
    assert_eq!(c.put("/Patient/p1", ADMIN_KEY, json!({"resourceType": "Patient", "id": "p1"})).await, 201);
    let secret = json!({"resourceType": "Observation", "id": "secret", "status": "final", "code": {"text": "secret"}, "subject": {"reference": "Patient/p1"}});
    assert_eq!(c.put("/Observation/secret", ADMIN_KEY, secret).await, 201);
    let mut delivered = std::collections::BTreeSet::new();
    while let Ok(Some((who, body))) = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv()).await {
        if body["id"] == "secret" {
            delivered.insert(who);
        }
    }
    let expected: std::collections::BTreeSet<String> =
        std::iter::once("operator".to_string()).chain((0..allowed.len()).map(|i| format!("allowed-{i}"))).collect();
    assert_eq!(delivered, expected);
}

/// Every type of R4's Patient compartment is held to the token's patient:
/// the six that sazare read as outside it (a patient's token read every
/// patient's Appointments, ClaimResponses, Groups, Schedules, Appointment
/// responses and AuditEvents), by each way a resource is reached.
#[tokio::test]
async fn a_patients_token_reads_only_its_own_of_the_types_that_were_missing() {
    let (c, _t, _d) = two_patients().await;
    let p = |id: &str| json!({"reference": format!("Patient/{id}")});
    // One resource of each type for each patient: (type, the search by the
    // patient, the body for a patient).
    type Body = fn(&Value) -> Value;
    let types: [(&str, &str, Body); 6] = [
        ("Appointment", "actor", |p| json!({"status": "booked", "participant": [{"actor": {"reference": "Practitioner/x"}, "status": "accepted"}, {"actor": p, "status": "accepted"}]})),
        ("AppointmentResponse", "actor", |p| json!({"appointment": {"reference": "Appointment/x"}, "actor": p, "participantStatus": "accepted"})),
        ("AuditEvent", "patient", |p| json!({"type": {"code": "rest"}, "recorded": "2020-01-01T00:00:00Z", "agent": [{"who": {"reference": "Practitioner/x"}, "requestor": true}], "source": {"observer": {"display": "x"}}, "entity": [{"what": p}]})),
        ("ClaimResponse", "patient", |p| json!({"status": "active", "type": {"text": "x"}, "use": "claim", "patient": p, "created": "2020-01-01", "insurer": {"display": "x"}, "outcome": "complete"})),
        ("Group", "member", |p| json!({"type": "person", "actual": true, "member": [{"entity": p}]})),
        ("Schedule", "actor", |p| json!({"actor": [{"reference": "Practitioner/x"}, p]})),
    ];
    for (rt, _, body) in &types {
        for patient in ["p1", "p2"] {
            let mut b = body(&p(patient));
            b["resourceType"] = json!(rt);
            b["id"] = json!(format!("of-{patient}"));
            assert_eq!(c.put(&format!("/{rt}/of-{patient}"), ADMIN_KEY, b).await, 201, "{rt} of {patient}");
        }
    }
    let p1 = jwt("patient/*.cruds", Some("p1"));
    for (rt, by_patient, body) in &types {
        // The control: an operator sees both.
        let (_, all) = c.get(&format!("/{rt}"), ADMIN_KEY).await;
        assert_eq!(all["total"], 2, "{rt}: {all}");
        // A read: its own, and another's is not there.
        assert_eq!(c.get(&format!("/{rt}/of-p1"), &p1).await.0, 200, "{rt}");
        assert_eq!(c.get(&format!("/{rt}/of-p2"), &p1).await.0, 404, "{rt}");
        assert_eq!(c.get(&format!("/{rt}/of-p2/_history/1"), &p1).await.0, 404, "{rt} vread");
        assert_eq!(c.get(&format!("/{rt}/of-p2/_history"), &p1).await.0, 404, "{rt} history");
        // A search, however it asks.
        for query in ["".to_string(), format!("{by_patient}=Patient/p2"), "_id=of-p2".to_string(), "_id=of-p1,of-p2".to_string()] {
            let (status, b) = c.get(&format!("/{rt}?{query}"), &p1).await;
            let found = ids_of(&b, rt);
            let own = if query.contains("p2") && !query.contains("of-p1") { vec![] } else { vec!["of-p1".to_string()] };
            assert_eq!((status, &found, b["total"].as_u64()), (200, &own, Some(own.len() as u64)), "{rt}?{query}: {b}");
        }
        let (_, b) = c.get(&format!("/{rt}?_summary=count"), &p1).await;
        assert_eq!(b["total"], 1, "{rt} count");
        // In a batch.
        let batch = json!({"resourceType": "Bundle", "type": "batch", "entry": [
            {"request": {"method": "GET", "url": format!("{rt}/of-p2")}}, {"request": {"method": "GET", "url": rt}}]});
        let (_, b) = c.post("/", &p1, batch, &[]).await;
        assert!(b["entry"][0]["response"]["status"].as_str().unwrap_or("").starts_with("404"), "{rt}: {b}");
        assert_eq!(b["entry"][1]["resource"]["total"], 1, "{rt}: {b}");
        // A write for another patient, or of another's: refused, nothing changed.
        let mut theirs = body(&p("p2"));
        theirs["resourceType"] = json!(rt);
        assert_eq!(c.post(&format!("/{rt}"), &p1, theirs.clone(), &[]).await.0, 403, "{rt} create for p2");
        theirs["id"] = json!("of-p2");
        assert_eq!(c.put(&format!("/{rt}/of-p2"), &p1, theirs).await, 403, "{rt} update of p2's, for p2");
        // With a body of its own patient's: p2's is not there to update.
        let mut mine = body(&p("p1"));
        mine["resourceType"] = json!(rt);
        mine["id"] = json!("of-p2");
        assert_eq!(c.put(&format!("/{rt}/of-p2"), &p1, mine).await, 404, "{rt} update of p2's, for p1");
        assert_eq!(c.send(reqwest::Method::DELETE, &format!("/{rt}/of-p2"), &p1, None).await.0, 204, "{rt} delete of p2's");
        assert_eq!(c.get(&format!("/{rt}/of-p2"), ADMIN_KEY).await.0, 200, "{rt}: p2's is still there");
        // Through another search: what comes with a match, and a `_has`.
        let (_, b) = c.get(&format!("/Patient?_id=p1,p2&_revinclude={rt}:{by_patient}"), &jwt(&format!("user/Patient.rs patient/{rt}.rs"), Some("p1"))).await;
        assert_eq!(ids_of(&b, rt), ["of-p1"], "{rt} _revinclude: {b}");
        let (_, b) = c.get(&format!("/Patient?_has:{rt}:{by_patient}:_id=of-p2"), &jwt(&format!("user/Patient.rs patient/{rt}.rs"), Some("p1"))).await;
        assert_eq!(b["total"], 0, "{rt} _has: {b}");
    }
    // `$everything` of the token's patient has its own of each, and no other's.
    let (status, b) = c.get("/Patient/p1/$everything?_count=500", &p1).await;
    assert_eq!(status, 200);
    for (rt, _, _) in &types {
        assert_eq!(ids_of(&b, rt), ["of-p1"], "{rt} in $everything: {b}");
    }
    // A resource naming both patients: each reads it, neither writes it.
    let shared = json!({"resourceType": "Appointment", "id": "shared", "status": "booked", "participant": [{"actor": p("p1"), "status": "accepted"}, {"actor": p("p2"), "status": "accepted"}]});
    assert_eq!(c.put("/Appointment/shared", ADMIN_KEY, shared.clone()).await, 201);
    assert_eq!(c.get("/Appointment/shared", &p1).await.0, 200);
    assert_eq!(c.put("/Appointment/shared", &p1, shared).await, 403);
}

/// During the upgrade to index format 11 the index serving searches has no
/// compartments for the types that came into the compartment then: a
/// patient's search of one must test each match, not find nothing, and not
/// find everyone's. Through such a type (a `_has`) it can't be held to the
/// patient yet: 503, not an answer from everyone's.
#[tokio::test]
async fn a_patients_search_of_a_type_new_to_the_compartment_on_an_older_index() {
    let (c, _t, dir) = two_patients().await;
    for patient in ["p1", "p2"] {
        let a = json!({"resourceType": "Appointment", "id": format!("of-{patient}"), "status": "booked",
                       "participant": [{"actor": {"reference": format!("Patient/{patient}")}, "status": "accepted"}]});
        assert_eq!(c.put(&format!("/Appointment/of-{patient}"), ADMIN_KEY, a).await, 201);
    }
    // Make the index look like format 10's: its record, and no compartment
    // rows for Appointments. Then a server that opens it.
    let db = rusqlite::Connection::open(dir.path().join("i.sqlite")).unwrap();
    assert_eq!(db.execute("UPDATE index_meta SET value = '10' WHERE key = 'index_format'", []).unwrap(), 1);
    let removed = db
        .execute(
            "DELETE FROM v_ref WHERE pid IN (SELECT pid FROM param WHERE name = '_compartment' \
             AND tid = (SELECT tid FROM rtype WHERE name = 'Appointment'))",
            [],
        )
        .unwrap();
    assert_eq!(removed, 2, "the Appointments' compartment rows were there");
    drop(db);
    let (base, _dir) = start_in(secured_config(), dir).await;
    let c = Client { http: reqwest::Client::new(), base };
    let p1 = jwt("patient/*.rs", Some("p1"));
    let (status, b) = c.get("/Appointment", &p1).await;
    assert_eq!((status, ids_of(&b, "Appointment"), &b["total"]), (200, vec!["of-p1".to_string()], &json!(1)), "{b}");
    let (_, b) = c.get("/Appointment?_summary=count", &p1).await;
    assert_eq!(b["total"], 1);
    let (_, b) = c.get("/Appointment?actor=Patient/p2", &p1).await;
    assert_eq!(b["total"], 0, "{b}");
    assert_eq!(c.get("/Appointment/of-p2", &p1).await.0, 404);
    // A type whose compartments the index has is searched in it, as before.
    let (_, b) = c.get("/Observation", &p1).await;
    assert_eq!(ids_of(&b, "Observation"), ["o-p1"], "{b}");
    // Through Appointments: not while the index can't hold them to the patient.
    let (status, _) = c.get("/Patient?_has:Appointment:actor:status=booked", &p1).await;
    assert_eq!(status, 503);
}

/// A PATCH reads what it changes: a `test` operation succeeds or fails by a
/// stored value, and the answer is the whole resource. With `u` alone a
/// token read any resource of the type that way, and one whose `r` is
/// narrowed by a query read what the query leaves out. It takes `r` too.
#[tokio::test]
async fn a_patch_takes_the_read_permission_too() {
    let (c, _t, _d) = two_patients().await;
    let lab = json!({"resourceType": "Observation", "id": "lab", "status": "final", "code": {"text": "secret"},
                     "category": [{"coding": [{"code": "laboratory"}]}], "subject": {"reference": "Patient/p1"}});
    assert_eq!(c.put("/Observation/lab", ADMIN_KEY, lab).await, 201);
    let patch = |scopes: &'static str, patient: Option<&'static str>, path: &'static str, ops: Value| {
        let c = &c;
        async move {
            let r = c.http.patch(format!("{}{path}", c.base)).bearer_auth(jwt(scopes, patient))
                .header("Content-Type", "application/json-patch+json").body(ops.to_string()).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let probe = |value: &str| json!([{"op": "test", "path": "/code/text", "value": value}]);
    let says = |b: &Value| b["issue"][0]["diagnostics"].as_str().unwrap_or_default().to_string();

    // `u` without `r`: refused whatever the operations and the target, with
    // nothing of the resource in the answer, by id and by criteria.
    for scopes in ["user/Observation.u", "user/Observation.cud", "user/Observation.us", "user/*.write", "system/*.u"] {
        for (path, ops) in [
            ("/Observation/o-p2", probe("x")),
            ("/Observation/o-p2", probe("no")),
            ("/Observation/o-p2", json!([{"op": "replace", "path": "/status", "value": "amended"}])),
            ("/Observation/missing", probe("x")),
            ("/Observation?_id=o-p2", probe("x")),
        ] {
            if path.contains('?') && !scopes.contains(".us") {
                continue; // criteria search: without `s` that is refused for itself
            }
            let (status, b) = patch(scopes, None, path, ops).await;
            assert!(status == 403 && says(&b).contains("needs the 'r' permission as well as 'u'"), "[{scopes}] {path}: {status} {b}");
            assert!(b.get("code").is_none() && !b.to_string().contains("\"x\""), "[{scopes}] {path}: {b}");
        }
    }
    // Nothing was changed by them.
    assert_eq!(c.get("/Observation/o-p2", ADMIN_KEY).await.1["status"], "final");

    // With `r`: applied, and answered with the resource.
    let (status, b) = patch("user/Observation.ru", None, "/Observation/o-p2", json!([{"op": "replace", "path": "/status", "value": "amended"}])).await;
    assert_eq!((status, &b["status"]), (200, &json!("amended")), "{b}");
    let (status, _) = patch("user/Observation.read user/Observation.write", None, "/Observation/o-p2", probe("x")).await;
    assert_eq!(status, 200);
    let (status, _) = patch("patient/Observation.cruds", Some("p2"), "/Observation/o-p2", probe("x")).await;
    assert_eq!(status, 200);

    // `r` narrowed by a query: what it reaches is patched; what it leaves
    // out is not there, whether the `test` would hold or not.
    let narrowed = "user/Observation.u user/Observation.rs?category=laboratory";
    let (status, b) = patch(narrowed, None, "/Observation/lab", probe("secret")).await;
    assert_eq!((status, &b["id"]), (200, &json!("lab")), "{b}");
    for value in ["x", "no"] {
        let (status, b) = patch(narrowed, None, "/Observation/o-p1", probe(value)).await;
        assert_eq!(status, 404, "outside the query, test for {value}: {b}");
        assert!(b.get("code").is_none(), "{b}");
    }
    let (status, _) = patch(narrowed, None, "/Observation/missing", probe("x")).await;
    assert_eq!(status, 404);
    assert_eq!(c.get("/Observation/o-p1", ADMIN_KEY).await.1["status"], "final");
}
