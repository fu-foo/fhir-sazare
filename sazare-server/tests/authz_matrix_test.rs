//! Authorization, exhaustively: every token kind × interaction × target, each
//! on a fresh server, against what the policy says.
//!
//! The expected answer is not read off the implementation. `expected` below is
//! written from the SMART App Launch scopes (v1 `read`/`write`/`*`, v2
//! `cruds` letters; patient/, user/, system/) and sazare's documented policy:
//!
//! - API keys and Basic users are operators: anything.
//! - A JWT may do what a scope grants for that type and permission; a scope
//!   with a query (`?category=…`, granular) grants nothing.
//! - A grant from `patient/` scopes only reaches the token's patient:
//!   - without a patient in the token: nothing (403), whatever the target;
//!   - types outside the compartment (Practitioner…): read, never written
//!     (403, whatever the target);
//!   - compartment types: the patient's own resources. Another patient's is
//!     not there for the token — reading or changing it answers the 404 a
//!     missing id does, so no answer tells which ids exist. Sending a body
//!     for another patient (a create, an update moving a resource) is
//!     forbidden (403), as is a PUT on an id that was another patient's
//!     (deleted): a PUT creates where nothing is, so it can't hide that.
//! - No credentials: 401.
//!
//! When the policy allows a request, the answer must be what an operator gets
//! for the same request on the same data (so what a read, an update of a
//! missing id or a delete answers is not restated here).

use sazare_core::{
    compartment::CompartmentDef,
    validation::{ProfileRegistry, TerminologyRegistry},
    SearchParamRegistry,
};
use sazare_server::{build_router, config::ServerConfig, AppState};
use sazare_store::{AuditLog, SearchIndex, SqliteStore};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::Mutex;

const ADMIN_KEY: &str = "admin-key-for-tests";
const JWT_SECRET: &str = "jwt-secret-for-tests";

fn config() -> ServerConfig {
    serde_yaml::from_str(&format!(
        "auth:\n  enabled: true\n  api_keys:\n    - name: admin\n      key: {ADMIN_KEY}\n  jwt:\n    secret: {JWT_SECRET}\n"
    ))
    .unwrap()
}

/// A server on a fresh store; dropping the returned guard stops it and
/// closes its databases (hundreds of servers otherwise run out of files).
struct Server {
    base: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
    _dir: TempDir,
}

impl Server {
    async fn stop(mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.task.take() {
            let _ = t.await;
        }
    }
}

async fn start() -> Server {
    let dir = TempDir::new().unwrap();
    let config = config();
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
        seen_jti: std::sync::Mutex::new(std::collections::HashMap::new()),
        resource_locks: Default::default(),
    });
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .with_graceful_shutdown(async move {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    Server { base: format!("http://{addr}"), stop: Some(stop), task: Some(task), _dir: dir }
}

fn jwt(scope: &str, patient: Option<&str>) -> String {
    let exp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 600;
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

// ---- the policy -------------------------------------------------------------

/// A token as the policy sees it.
#[derive(Clone, Copy, Debug)]
struct Token {
    name: &'static str,
    /// None: no credentials. Some(""): the operator API key.
    scopes: Option<&'static str>,
    patient: Option<&'static str>,
}

const NO_CREDENTIALS: Token = Token { name: "none", scopes: None, patient: None };
const OPERATOR: Token = Token { name: "api key", scopes: Some(""), patient: None };

const TOKENS: &[Token] = &[
    NO_CREDENTIALS,
    OPERATOR,
    Token { name: "system/*.rs", scopes: Some("system/*.rs"), patient: None },
    Token { name: "system/*.cruds", scopes: Some("system/*.cruds"), patient: None },
    Token { name: "system/*.read (v1)", scopes: Some("system/*.read"), patient: None },
    Token { name: "user/Observation.rs", scopes: Some("user/Observation.rs"), patient: None },
    Token { name: "patient/*.rs p1", scopes: Some("patient/*.rs"), patient: Some("p1") },
    Token { name: "patient/*.read p1 (v1)", scopes: Some("patient/*.read"), patient: Some("p1") },
    Token { name: "patient/*.cruds p1", scopes: Some("patient/*.cruds"), patient: Some("p1") },
    Token { name: "patient/*.read+write p1 (v1)", scopes: Some("patient/*.read patient/*.write"), patient: Some("p1") },
    Token { name: "patient/Observation.rs p1", scopes: Some("patient/Observation.rs"), patient: Some("p1") },
    Token { name: "patient/Observation.cruds p1", scopes: Some("patient/Observation.cruds"), patient: Some("p1") },
    Token { name: "patient/*.cruds, no patient", scopes: Some("patient/*.cruds"), patient: None },
    Token { name: "patient/Observation.rs?category= p1", scopes: Some("patient/Observation.rs?category=laboratory"), patient: Some("p1") },
    Token { name: "patient/*.cruds + user/Practitioner.rs p1", scopes: Some("patient/*.cruds user/Practitioner.rs"), patient: Some("p1") },
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Reach {
    All,
    Patient,
}

/// What `scopes` grant for `perm` on `rt`, from the SMART scope grammar.
fn reach(scopes: &str, rt: &str, perm: char) -> Option<Reach> {
    let mut best = None;
    for s in scopes.split_whitespace() {
        let Some((ctx, rest)) = s.split_once('/') else { continue };
        let Some((ty, action)) = rest.split_once('.') else { continue };
        if action.contains('?') {
            continue; // granular: not evaluated, so it grants nothing
        }
        let letters = match action {
            "read" => "rs",
            "write" => "cud",
            "*" => "cruds",
            v2 => v2,
        };
        if (ty == "*" || ty == rt) && letters.contains(perm) {
            match ctx {
                "user" | "system" => return Some(Reach::All),
                "patient" => best = Some(Reach::Patient),
                _ => {}
            }
        }
    }
    best
}

/// The patient compartment's types used here.
fn in_compartment(rt: &str) -> bool {
    matches!(rt, "Patient" | "Observation")
}

/// What the policy says: `None` when allowed (the answer is then an
/// operator's), `Some(status)` when refused.
fn expected(tok: &Token, case: &Case) -> Option<u16> {
    let Some(scopes) = tok.scopes else { return Some(401) };
    if scopes.is_empty() {
        return None;
    }
    let Some(r) = reach(scopes, case.rt, case.perm) else { return Some(403) };
    if r == Reach::All {
        return None;
    }
    let Some(patient) = tok.patient else { return Some(403) };
    let write = matches!(case.perm, 'c' | 'u' | 'd');
    if !in_compartment(case.rt) {
        return if write { Some(403) } else { None };
    }
    // Whose it is now (if it is anyone's), and whose it would be after.
    let now_other = case.owner.is_some_and(|o| o != patient);
    let after_other = case.new_owner.is_some_and(|o| o != patient);
    if !write {
        return if now_other { Some(404) } else { None };
    }
    if after_other {
        Some(403)
    } else if now_other && case.live {
        Some(404)
    } else if now_other && case.method == reqwest::Method::PUT {
        Some(403)
    } else {
        None
    }
}

// ---- the cases --------------------------------------------------------------

#[derive(Clone, Debug)]
struct Case {
    what: String,
    method: reqwest::Method,
    path: String,
    body: Option<Value>,
    rt: &'static str,
    perm: char,
    /// The patient the target belongs to now (stored, or deleted), if any.
    owner: Option<&'static str>,
    /// Whether the target is stored now (not deleted, not missing).
    live: bool,
    /// The patient the resource would belong to after the write, if any.
    new_owner: Option<&'static str>,
}

fn obs(id: Option<&str>, patient: &str) -> Value {
    let mut o = json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"},
                       "subject": {"reference": format!("Patient/{patient}")}});
    if let Some(id) = id {
        o["id"] = json!(id);
    }
    o
}

/// p1 and p2, an Observation each, a deleted Observation each, a Practitioner.
async fn seed(base: &str) {
    let c = reqwest::Client::new();
    let put = |path: String, body: Value| {
        let c = c.clone();
        async move {
            let r = c.put(format!("{base}{path}")).bearer_auth(ADMIN_KEY).header("Content-Type", "application/fhir+json")
                .body(body.to_string()).send().await.unwrap();
            let s = r.status();
            assert!(s.is_success(), "seed {path}: {s} {}", r.text().await.unwrap_or_default());
        }
    };
    for p in ["p1", "p2"] {
        put(format!("/Patient/{p}"), json!({"resourceType": "Patient", "id": p, "active": true})).await;
        put(format!("/Observation/o-{p}"), obs(Some(&format!("o-{p}")), p)).await;
        put(format!("/Observation/gone-{p}"), obs(Some(&format!("gone-{p}")), p)).await;
        let s = c.delete(format!("{base}/Observation/gone-{p}")).bearer_auth(ADMIN_KEY).send().await.unwrap().status();
        assert!(s.is_success());
    }
    put("/Practitioner/pr1".into(), json!({"resourceType": "Practitioner", "id": "pr1", "active": true})).await;
}

fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    // (type, id, owner): the targets.
    let targets: &[(&str, &str, Option<&str>, bool)] = &[
        ("Observation", "o-p1", Some("p1"), true),
        ("Observation", "o-p2", Some("p2"), true),
        ("Observation", "gone-p1", Some("p1"), false),
        ("Observation", "gone-p2", Some("p2"), false),
        ("Observation", "missing", None, false),
        ("Patient", "p1", Some("p1"), true),
        ("Patient", "p2", Some("p2"), true),
        ("Practitioner", "pr1", None, true),
        ("Practitioner", "missing", None, false),
    ];
    for &(rt, id, owner, live) in targets {
        let tag = format!("{rt}/{id}");
        let read = |what: &str, path: String| Case {
            what: format!("{what} {tag}"), method: reqwest::Method::GET, path, body: None, rt, perm: 'r', owner, live, new_owner: None,
        };
        out.push(read("read", format!("/{rt}/{id}")));
        out.push(read("vread", format!("/{rt}/{id}/_history/1")));
        out.push(read("history", format!("/{rt}/{id}/_history")));
        // Update: the same owner, and (Observations) moved to the other patient.
        let owners: Vec<Option<&'static str>> = match (rt, owner) {
            ("Observation", Some(o)) => vec![Some(o), Some(if o == "p1" { "p2" } else { "p1" })],
            ("Observation", None) => vec![Some("p1"), Some("p2")],
            ("Patient", o) => vec![o],
            _ => vec![None],
        };
        for new_owner in owners {
            let body = match rt {
                "Observation" => obs(Some(id), new_owner.unwrap()),
                "Patient" => json!({"resourceType": "Patient", "id": id, "active": false}),
                _ => json!({"resourceType": rt, "id": id, "active": false}),
            };
            out.push(Case {
                what: format!("update {tag} (for {})", new_owner.unwrap_or("-")),
                method: reqwest::Method::PUT, path: format!("/{rt}/{id}"), body: Some(body), rt, perm: 'u', owner, live, new_owner,
            });
        }
        let patch = match rt {
            "Observation" => json!([{"op": "replace", "path": "/status", "value": "amended"}]),
            _ => json!([{"op": "replace", "path": "/active", "value": false}]),
        };
        out.push(Case {
            what: format!("patch {tag}"), method: reqwest::Method::PATCH, path: format!("/{rt}/{id}"), body: Some(patch),
            rt, perm: 'u', owner, live, new_owner: None,
        });
        out.push(Case {
            what: format!("delete {tag}"), method: reqwest::Method::DELETE, path: format!("/{rt}/{id}"), body: None,
            rt, perm: 'd', owner, live, new_owner: None,
        });
    }
    // Creates.
    for p in ["p1", "p2"] {
        out.push(Case {
            what: format!("create Observation for {p}"), method: reqwest::Method::POST, path: "/Observation".into(),
            body: Some(obs(None, p)), rt: "Observation", perm: 'c', owner: None, live: false, new_owner: Some(p),
        });
    }
    out.push(Case {
        what: "create Patient".into(), method: reqwest::Method::POST, path: "/Patient".into(),
        body: Some(json!({"resourceType": "Patient", "active": true})), rt: "Patient", perm: 'c', owner: None, live: false,
        new_owner: Some("someone new"),
    });
    out.push(Case {
        what: "create Practitioner".into(), method: reqwest::Method::POST, path: "/Practitioner".into(),
        body: Some(json!({"resourceType": "Practitioner", "active": true})), rt: "Practitioner", perm: 'c', owner: None, live: false,
        new_owner: None,
    });
    out
}

async fn send(base: &str, tok: &Token, case: &Case) -> u16 {
    let c = reqwest::Client::new();
    let mut req = c.request(case.method.clone(), format!("{base}{}", case.path));
    match tok.scopes {
        None => {}
        Some("") => req = req.bearer_auth(ADMIN_KEY),
        Some(s) => req = req.bearer_auth(jwt(s, tok.patient)),
    }
    if let Some(b) = &case.body {
        let ct = if case.method == reqwest::Method::PATCH { "application/json-patch+json" } else { "application/fhir+json" };
        req = req.header("Content-Type", ct).body(b.to_string());
    }
    req.send().await.unwrap().status().as_u16()
}

/// One request on fresh, seeded data.
async fn answer(tok: &Token, case: &Case) -> u16 {
    let server = start().await;
    seed(&server.base).await;
    let status = send(&server.base, tok, case).await;
    server.stop().await;
    status
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_token_interaction_and_target_answers_as_the_policy_says() {
    let cases = cases();
    let mut operator: HashMap<String, u16> = HashMap::new();
    for case in &cases {
        operator.insert(case.what.clone(), answer(&OPERATOR, case).await);
    }
    let mut wrong = Vec::new();
    let mut checked = 0;
    for tok in TOKENS {
        for case in &cases {
            let want = expected(tok, case).unwrap_or(operator[&case.what]);
            let got = answer(tok, case).await;
            checked += 1;
            if got != want {
                let why = if expected(tok, case).is_some() { "refused by the policy" } else { "allowed: an operator's answer" };
                wrong.push(format!("{:<44} {:<44} got {got}, want {want} ({why})", tok.name, case.what));
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {checked} answers differ from the policy:\n{}", wrong.len(), wrong.join("\n"));
}
