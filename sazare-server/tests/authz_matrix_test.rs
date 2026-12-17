//! Authorization, exhaustively: every token kind × interaction × target, each
//! on a fresh server, against what the policy says.
//!
//! The expected answer is not read off the implementation. `expected` below is
//! written from the SMART App Launch scopes (v1 `read`/`write`/`*`, v2
//! `cruds` letters; patient/, user/, system/) and sazare's documented policy:
//!
//! - API keys and Basic users are operators: anything.
//! - A JWT may do what a scope grants for that type and permission. A scope
//!   with a query (`?category=…`, granular) counts for a read of a resource
//!   or of a version of it and a search of its type, alone or as a batch's
//!   entry, and for what a search or `$everything` brings, where it reaches
//!   what its query matches (every Observation here is a laboratory one, the
//!   scope's category: what the query leaves out is
//!   `granular_scopes_test.rs`'s); everywhere else it grants nothing.
//! - A grant from `patient/` scopes only reaches the token's patient:
//!   - without a patient in the token: nothing (403), whatever the target;
//!   - types outside the compartment (Practitioner…): read, never written
//!     (403, whatever the target);
//!   - compartment types: the patient's own resources. Another patient's is
//!     not there for the token — reading or changing it answers the 404 a
//!     missing id does, deleting it the 204 a delete of nothing does (R4:
//!     200 or 204 when the resource doesn't exist) and deletes nothing, so
//!     no answer tells which ids exist. Sending a body
//!     for another patient (a create, an update moving a resource) is
//!     forbidden (403). A PUT updates, never creates: on an id with nothing
//!     stored it answers 404 too (clients choose PUT ids, a hospital's
//!     patient numbers among them: a create would tell them apart).
//! - A chained or `_has` parameter searches the type it goes through: it
//!   needs that type's `s` (403 without), and finds through it only what the
//!   token sees of that type.
//! - A PATCH reads the resource it changes (its operations depend on what is
//!   stored, and it answers with the whole resource): it needs `r` as well
//!   as `u` (403 without, whatever the target).
//! - A PUT that creates (nothing stored under the id) is a create: it needs
//!   the `c` permission too.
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
const BASIC_USERNAME: &str = "ops";
const BASIC_PASSWORD: &str = "ops-password-for-tests";

fn config() -> ServerConfig {
    sazare_server::config::read_yaml(&format!(
        "auth:\n  enabled: true\n  api_keys:\n    - name: admin\n      key: {ADMIN_KEY}\n  basic_auth:\n    - username: ops\n      password: ops-password-for-tests\n  jwt:\n    secret: {JWT_SECRET}\n"
    ))
    .unwrap()
}

/// A server on a fresh store; dropping the returned guard stops it and
/// closes its databases (hundreds of servers otherwise run out of files).
struct Server {
    base: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
    dir: TempDir,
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
        seen_jti: Default::default(),
        authorization: Default::default(),
        resource_locks: Default::default(),
        unindexed: Default::default(),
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
    Server { base: format!("http://{addr}"), stop: Some(stop), task: Some(task), dir }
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

/// The Authorization header `tok` sends, if any.
fn credential(tok: &Token) -> Option<String> {
    use base64::Engine as _;
    match tok.scopes? {
        "" if tok.basic => Some(format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{BASIC_USERNAME}:{BASIC_PASSWORD}"))
        )),
        "" => Some(format!("Bearer {ADMIN_KEY}")),
        s => Some(format!("Bearer {}", jwt(s, tok.patient))),
    }
}

// ---- the policy -------------------------------------------------------------

/// A token as the policy sees it.
#[derive(Clone, Copy, Debug)]
struct Token {
    name: &'static str,
    /// None: no credentials. Some(""): the operator API key.
    scopes: Option<&'static str>,
    patient: Option<&'static str>,
    /// With `scopes: Some("")`: the operator is a Basic user, not an API key.
    basic: bool,
}

const NO_CREDENTIALS: Token = Token { name: "none", scopes: None, patient: None, basic: false };
const OPERATOR: Token = Token { name: "api key", scopes: Some(""), patient: None, basic: false };
const BASIC_USER: Token = Token { name: "basic user", scopes: Some(""), patient: None, basic: true };

const TOKENS: &[Token] = &[
    NO_CREDENTIALS,
    OPERATOR,
    BASIC_USER,
    Token { name: "system/*.rs", scopes: Some("system/*.rs"), patient: None, basic: false },
    Token { name: "system/*.cruds", scopes: Some("system/*.cruds"), patient: None, basic: false },
    Token { name: "system/*.read (v1)", scopes: Some("system/*.read"), patient: None, basic: false },
    Token { name: "user/Observation.rs", scopes: Some("user/Observation.rs"), patient: None, basic: false },
    Token { name: "patient/*.rs p1", scopes: Some("patient/*.rs"), patient: Some("p1"), basic: false },
    Token { name: "patient/*.read p1 (v1)", scopes: Some("patient/*.read"), patient: Some("p1"), basic: false },
    Token { name: "patient/*.cruds p1", scopes: Some("patient/*.cruds"), patient: Some("p1"), basic: false },
    Token { name: "patient/*.read+write p1 (v1)", scopes: Some("patient/*.read patient/*.write"), patient: Some("p1"), basic: false },
    Token { name: "patient/Observation.rs p1", scopes: Some("patient/Observation.rs"), patient: Some("p1"), basic: false },
    Token { name: "patient/Observation.cruds p1", scopes: Some("patient/Observation.cruds"), patient: Some("p1"), basic: false },
    Token { name: "patient/*.cruds, no patient", scopes: Some("patient/*.cruds"), patient: None, basic: false },
    Token { name: "patient/Observation.rs?category= p1", scopes: Some("patient/Observation.rs?category=laboratory"), patient: Some("p1"), basic: false },
    Token { name: "patient/*.cruds + user/Practitioner.rs p1", scopes: Some("patient/*.cruds user/Practitioner.rs"), patient: Some("p1"), basic: false },
    // One SMART v2 letter each: a permission taken for another shows here.
    Token { name: "patient/*.c p1", scopes: Some("patient/*.c"), patient: Some("p1"), basic: false },
    Token { name: "patient/*.r p1", scopes: Some("patient/*.r"), patient: Some("p1"), basic: false },
    Token { name: "patient/*.u p1", scopes: Some("patient/*.u"), patient: Some("p1"), basic: false },
    Token { name: "patient/*.d p1", scopes: Some("patient/*.d"), patient: Some("p1"), basic: false },
    Token { name: "patient/*.s p1", scopes: Some("patient/*.s"), patient: Some("p1"), basic: false },
    Token { name: "system/*.s", scopes: Some("system/*.s"), patient: None, basic: false },
    Token { name: "system/*.u", scopes: Some("system/*.u"), patient: None, basic: false },
    // u reaching everything, c the patient's only: creating by PUT takes both.
    Token { name: "user/Observation.u + patient/Observation.c p1", scopes: Some("user/Observation.u patient/Observation.c"), patient: Some("p1"), basic: false },
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Reach {
    All,
    Patient,
}

/// What `scopes` grant for `perm` on `rt`, from the SMART scope grammar,
/// where a scope with a query grants nothing.
fn reach(scopes: &str, rt: &str, perm: char) -> Option<Reach> {
    reach_for(scopes, rt, perm, false)
}

/// [`reach`], for a request a scope's query is `evaluated` for (a read of a
/// resource, a search of its type) or not.
fn reach_for(scopes: &str, rt: &str, perm: char, evaluated: bool) -> Option<Reach> {
    let mut best = None;
    for s in scopes.split_whitespace() {
        let Some((ctx, rest)) = s.split_once('/') else { continue };
        let Some((ty, action)) = rest.split_once('.') else { continue };
        // Granular: the one query here is the category every Observation
        // of these tests has, so where it is evaluated it leaves nothing out.
        let (action, query) = action.split_once('?').map_or((action, None), |(a, q)| (a, Some(q)));
        if let Some(q) = query
            && !(evaluated && q == "category=laboratory" && ty != "*" && matches!(perm, 'r' | 's'))
        {
            continue;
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
    // A read of a resource, of one version of it or of its history (not an
    // operation).
    let segments: Vec<&str> = case.path.trim_start_matches('/').split('/').collect();
    let read = case.method == reqwest::Method::GET
        && case.perm == 'r'
        && matches!(segments.as_slice(), [_, _] | [_, _, "_history", _] | [_, _, "_history"]);
    let Some(r) = reach_for(scopes, case.rt, case.perm, read) else { return Some(403) };
    // A patch reads what it changes (and answers with it): `r` as well as `u`.
    if case.method == reqwest::Method::PATCH && reach_for(scopes, case.rt, 'r', true).is_none() {
        return Some(403);
    }
    if r == Reach::All {
        // A PUT where nothing is stored creates: that needs a `c` reaching
        // every resource too. One from patient/ scopes only: as a patient
        // grant's PUT, 404; none: 403.
        let creates = case.method == reqwest::Method::PUT && !case.live;
        return match (creates, reach(scopes, case.rt, 'c')) {
            (true, None) => Some(403),
            (true, Some(Reach::Patient)) => Some(404),
            _ => None,
        };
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
    if case.perm == 'd' {
        // Whatever is there, the answer of a delete (of nothing, for
        // another patient's: see `deleted_nothing`).
        return None;
    }
    if after_other {
        Some(403)
    } else if (case.method == reqwest::Method::PUT && !case.live) || (now_other && case.live) {
        // A PUT doesn't create for a patient-scoped grant; another patient's
        // resource isn't there for it.
        Some(404)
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
                       "category": [{"coding": [{"system": "http://terminology.hl7.org/CodeSystem/observation-category", "code": "laboratory"}]}],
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
    if let Some(a) = credential(tok) {
        req = req.header("Authorization", a);
    }
    if let Some(b) = &case.body {
        let ct = if case.method == reqwest::Method::PATCH { "application/json-patch+json" } else { "application/fhir+json" };
        req = req.header("Content-Type", ct).body(b.to_string());
    }
    req.send().await.unwrap().status().as_u16()
}

/// One request on fresh, seeded data; and whether the target is still
/// stored after it (an operator's read).
async fn answer(tok: &Token, case: &Case) -> (u16, bool) {
    let server = start().await;
    seed(&server.base).await;
    let status = send(&server.base, tok, case).await;
    let target = case.path.trim_end_matches('/');
    let still = reqwest::Client::new().get(format!("{}{target}", server.base)).bearer_auth(ADMIN_KEY)
        .send().await.unwrap().status().as_u16() == 200;
    server.stop().await;
    (status, still)
}

/// A delete the policy leaves nothing to: another patient's resource, for a
/// grant from patient/ scopes.
fn deleted_nothing(tok: &Token, case: &Case) -> bool {
    case.perm == 'd'
        && tok.scopes.is_some_and(|s| !s.is_empty() && reach(s, case.rt, 'd') == Some(Reach::Patient))
        && case.owner.is_some_and(|o| Some(o) != tok.patient)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_token_interaction_and_target_answers_as_the_policy_says() {
    let cases = cases();
    let mut operator: HashMap<String, u16> = HashMap::new();
    for case in &cases {
        operator.insert(case.what.clone(), answer(&OPERATOR, case).await.0);
    }
    let mut wrong = Vec::new();
    let mut checked = 0;
    for tok in TOKENS {
        for case in &cases {
            let want = expected(tok, case).unwrap_or(operator[&case.what]);
            let (got, still) = answer(tok, case).await;
            checked += 1;
            if deleted_nothing(tok, case) && case.live && !still {
                wrong.push(format!("{:<44} {:<44} deleted another patient's resource", tok.name, case.what));
            }
            if got != want {
                let why = if expected(tok, case).is_some() { "refused by the policy" } else { "allowed: an operator's answer" };
                wrong.push(format!("{:<44} {:<44} got {got}, want {want} ({why})", tok.name, case.what));
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {checked} answers differ from the policy:\n{}", wrong.len(), wrong.join("\n"));
}

// ---- searches and what comes with them ---------------------------------------

/// Whose a seeded resource is (None: outside the compartment).
fn owner_of(key: &str) -> Option<&'static str> {
    match key {
        "Patient/p1" | "Observation/o-p1" => Some("p1"),
        "Patient/p2" | "Observation/o-p2" => Some("p2"),
        _ => None,
    }
}

/// Whether the token sees `key` (Type/id), with `perm` on its type: 's' for
/// what a search matched, 'r' for what comes with it (_include, $everything).
fn sees(tok: &Token, key: &str, perm: char) -> bool {
    let Some(scopes) = tok.scopes else { return false };
    if scopes.is_empty() {
        return true;
    }
    let rt = key.split('/').next().unwrap();
    // A match of a search: a scope's query counts. What comes with it: not.
    match reach_for(scopes, rt, perm, perm == 's') {
        None => false,
        Some(Reach::All) => true,
        Some(Reach::Patient) => match (tok.patient, owner_of(key)) {
            (None, _) => false,
            (Some(_), None) => !in_compartment(rt),
            (Some(p), Some(o)) => p == o,
        },
    }
}

struct Search {
    what: &'static str,
    method: reqwest::Method,
    path: &'static str,
    body: Option<Value>,
    /// The type and permission the request needs.
    rt: &'static str,
    perm: char,
    /// For a read of one patient's data ($everything): whose.
    of: Option<&'static str>,
    /// The type a chained or `_has` parameter goes through: searched too,
    /// so it needs that type's `s`.
    through: Option<&'static str>,
}

fn searches() -> Vec<Search> {
    let get = |what, path, rt| Search { what, method: reqwest::Method::GET, path, body: None, rt, perm: 's', of: None, through: None };
    vec![
        get("all Observations", "/Observation", "Observation"),
        get("all Patients", "/Patient", "Patient"),
        get("all Practitioners", "/Practitioner", "Practitioner"),
        get("Observations of p2 by subject", "/Observation?subject=Patient/p2", "Observation"),
        get("Observations of p2 by patient", "/Observation?patient=p2", "Observation"),
        get("Observation by _id of p2's", "/Observation?_id=o-p2", "Observation"),
        get("with _include subject", "/Observation?_include=Observation:subject", "Observation"),
        get("with _revinclude Observation", "/Patient?_revinclude=Observation:subject", "Patient"),
        Search { through: Some("Patient"), ..get("chain to p2's name", "/Observation?subject:Patient._id=p2", "Observation") },
        Search { through: Some("Observation"), ..get("_has an Observation", "/Patient?_has:Observation:subject:status=final", "Patient") },
        Search { what: "POST _search", method: reqwest::Method::POST, path: "/Observation/_search", body: None, rt: "Observation", perm: 's', of: None, through: None },
        Search { what: "$everything p1", method: reqwest::Method::GET, path: "/Patient/p1/$everything", body: None, rt: "Patient", perm: 'r', of: Some("p1"), through: None },
        Search { what: "$everything p2", method: reqwest::Method::GET, path: "/Patient/p2/$everything", body: None, rt: "Patient", perm: 'r', of: Some("p2"), through: None },
    ]
}

/// The entries of a Bundle, as Type/id, with their search mode.
fn entries(b: &Value) -> Vec<(String, String)> {
    b["entry"].as_array().map(|es| {
        es.iter().filter_map(|e| {
            let r = &e["resource"];
            let key = format!("{}/{}", r["resourceType"].as_str()?, r["id"].as_str()?);
            Some((key, e["search"]["mode"].as_str().unwrap_or("match").to_string()))
        }).collect()
    }).unwrap_or_default()
}

async fn search(base: &str, tok: &Token, s: &Search) -> (u16, Value) {
    let c = reqwest::Client::new();
    let mut req = c.request(s.method.clone(), format!("{base}{}", s.path));
    if let Some(a) = credential(tok) {
        req = req.header("Authorization", a);
    }
    if s.method == reqwest::Method::POST {
        req = req.header("Content-Type", "application/x-www-form-urlencoded").body(s.body.as_ref().map(|b| b.to_string()).unwrap_or_default());
    }
    let r = req.send().await.unwrap();
    let status = r.status().as_u16();
    (status, r.json().await.unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_search_shows_what_the_policy_lets_the_token_see() {
    let server = start().await;
    seed(&server.base).await;
    // Controls: the comparison below is only as good as these hold — the
    // operator sees both patients' data, a patient token its own.
    let all_obs = &searches()[0];
    let keys = |b: &Value| { let mut k: Vec<String> = entries(b).into_iter().map(|(k, _)| k).collect(); k.sort(); k };
    assert_eq!(keys(&search(&server.base, &OPERATOR, all_obs).await.1), ["Observation/o-p1", "Observation/o-p2"]);
    let patient_token = TOKENS.iter().find(|t| t.name == "patient/*.rs p1").unwrap();
    assert_eq!(keys(&search(&server.base, patient_token, all_obs).await.1), ["Observation/o-p1"], "{}", patient_token.name);
    let mut wrong = Vec::new();
    let mut checked = 0;
    for s in searches() {
        let (status, all) = search(&server.base, &OPERATOR, &s).await;
        assert_eq!(status, 200, "{}: {all}", s.what);
        let everything = entries(&all);
        for tok in TOKENS {
            checked += 1;
            let (status, got) = search(&server.base, tok, &s).await;
            // The request itself: credentials, then the type's scope, then a
            // patient for patient-only grants, then (for one patient's data)
            // whether that patient is the token's.
            let refused = match tok.scopes {
                None => Some(401),
                Some("") => None,
                // The type a chain or a `_has` goes through is searched too.
                Some(sc) if s.through.is_some_and(|t| reach_for(sc, s.rt, s.perm, true).is_some() && reach_for(sc, t, 's', true).is_none()) => Some(403),
                Some(sc) => match reach_for(sc, s.rt, s.perm, s.perm == 's') {
                    None => Some(403),
                    Some(Reach::All) => None,
                    Some(Reach::Patient) => match (tok.patient, s.of) {
                        (None, _) => Some(403),
                        (Some(p), Some(of)) if p != of => Some(404),
                        _ => None,
                    },
                },
            };
            if let Some(want) = refused {
                if status != want {
                    wrong.push(format!("{:<44} {:<32} got {status}, want {want}", tok.name, s.what));
                }
                continue;
            }
            if status != 200 {
                wrong.push(format!("{:<44} {:<32} got {status}, want 200: {got}", tok.name, s.what));
                continue;
            }
            let want: Vec<&(String, String)> = everything
                .iter()
                .filter(|(k, mode)| sees(tok, k, if mode == "match" && s.of.is_none() { 's' } else { 'r' }))
                .collect();
            let mut want: Vec<&String> = want.iter().map(|(k, _)| k).collect();
            let got_entries = entries(&got);
            let mut got_keys: Vec<&String> = got_entries.iter().map(|(k, _)| k).collect();
            want.sort();
            got_keys.sort();
            if want != got_keys {
                wrong.push(format!("{:<44} {:<32} got {got_keys:?}, want {want:?}", tok.name, s.what));
            }
            // A total counts what the token may see, not more.
            if let Some(total) = got["total"].as_u64()
                && s.of.is_none()
                && total as usize != got_entries.iter().filter(|(_, m)| m == "match").count()
            {
                wrong.push(format!("{:<44} {:<32} total {total} for {} matches shown", tok.name, s.what,
                    got_entries.iter().filter(|(_, m)| m == "match").count()));
            }
        }
    }
    server.stop().await;
    assert!(wrong.is_empty(), "{} of {checked} searches differ from the policy:\n{}", wrong.len(), wrong.join("\n"));
}

// ---- Bundles and odd paths ----------------------------------------------------

/// A Bundle entry answers as the same request on its own does (for the
/// entry's status), so a Bundle tells no more than the requests would.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bundle_entry_answers_as_the_request_alone() {
    let mut wrong = Vec::new();
    let mut checked = 0;
    let p1_tokens: Vec<&Token> = TOKENS.iter().filter(|t| t.scopes.is_some_and(|s| !s.is_empty())).collect();
    let requests: &[(&str, &str)] = &[
        ("PUT", "Observation/o-p1"),
        ("PUT", "Observation/o-p2"),
        ("PUT", "Observation/gone-p2"),
        ("PUT", "Observation/missing"),
        ("PUT", "Practitioner/pr1"),
        ("POST", "Observation"),
        ("POST", "Practitioner"),
        ("GET", "Observation/o-p1"),
        ("GET", "Observation/o-p2"),
        ("GET", "Observation/gone-p2"),
        ("GET", "Observation/missing"),
        ("GET", "Practitioner/pr1"),
        ("DELETE", "Observation/o-p1"),
        ("DELETE", "Observation/o-p2"),
        ("DELETE", "Observation/gone-p2"),
        ("DELETE", "Observation/missing"),
        ("DELETE", "Practitioner/pr1"),
        ("DELETE", "Practitioner/missing"),
    ];
    for tok in p1_tokens {
        for &(method, url) in requests {
            for kind in ["batch", "transaction"] {
                if kind == "transaction" && method == "GET" {
                    continue; // a transaction takes POST, PUT and DELETE (400 for GET, for anyone)
                }
                checked += 1;
                // The body a PUT or POST sends: the token's patient's (or a
                // Practitioner).
                let (rt, id) = url.split_once('/').unwrap_or((url, ""));
                let body = match (method, rt) {
                    ("PUT", "Observation") => Some(obs(Some(id), "p1")),
                    ("POST", "Observation") => Some(obs(None, "p1")),
                    ("PUT", _) => Some(json!({"resourceType": rt, "id": id, "active": false})),
                    ("POST", _) => Some(json!({"resourceType": rt, "active": true})),
                    _ => None,
                };
                // Alone.
                let alone = {
                    let server = start().await;
                    seed(&server.base).await;
                    let c = reqwest::Client::new();
                    let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
                    let mut req = c.request(m, format!("{}/{url}", server.base)).bearer_auth(jwt(tok.scopes.unwrap(), tok.patient));
                    if let Some(b) = &body {
                        req = req.header("Content-Type", "application/fhir+json").body(b.to_string());
                    }
                    let s = req.send().await.unwrap().status().as_u16();
                    server.stop().await;
                    s
                };
                // In a Bundle.
                let server = start().await;
                seed(&server.base).await;
                let mut entry = json!({"request": {"method": method, "url": url}});
                if let Some(b) = &body {
                    entry["resource"] = b.clone();
                }
                let bundle = json!({"resourceType": "Bundle", "type": kind, "entry": [entry]});
                let r = reqwest::Client::new().post(&server.base).bearer_auth(jwt(tok.scopes.unwrap(), tok.patient))
                    .header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap();
                let status = r.status().as_u16();
                let b: Value = r.json().await.unwrap_or(Value::Null);
                server.stop().await;
                // The entry's status, or the Bundle's own when it was refused
                // whole (a transaction is all or nothing).
                let entry = b["entry"][0]["response"]["status"].as_str().and_then(|s| s.split(' ').next()?.parse::<u16>().ok());
                let got = if status == 200 { entry.unwrap_or(0) } else { status };
                if got != alone {
                    wrong.push(format!("{:<44} {kind:<11} {method} {url:<24} got {got}, alone {alone}", tok.name));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {checked} Bundle entries answer otherwise than alone:\n{}", wrong.len(), wrong.join("\n"));
}

/// The same request written otherwise — slashes, case, percent-encoding, dot
/// segments, HEAD, a query — is never let through where the plain one isn't,
/// and never shows what the plain one hides.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_path_written_otherwise_is_no_way_around() {
    let server = start().await;
    seed(&server.base).await;
    let base = server.base.clone();
    // Sent as written: reqwest would tidy some of these, so a raw request.
    async fn raw(base: &str, method: &str, path: &str, auth: Option<String>) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let addr = base.trim_start_matches("http://");
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let auth = auth.map(|a| format!("Authorization: {a}\r\n")).unwrap_or_default();
        s.write_all(format!("{method} {path} HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out).to_string();
        let status = text.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        (status, text)
    }
    let targets = [("Observation", "o-p2"), ("Observation", "o-p1"), ("Patient", "p2"), ("Practitioner", "pr1")];
    // Control: the raw request reaches the server and reads what it shows.
    let (s, text) = raw(&base, "GET", "/Observation/o-p2", Some(format!("Bearer {ADMIN_KEY}"))).await;
    assert!(s == 200 && text.contains("\"id\":\"o-p2\""), "{s} {text}");
    let mut wrong = Vec::new();
    let mut checked = 0;
    for tok in TOKENS {
        let auth = credential(tok);
        for (rt, id) in targets {
            let (plain, _) = raw(&base, "GET", &format!("/{rt}/{id}"), auth.clone()).await;
            let enc_type = format!("%{:02X}{}", rt.as_bytes()[0], &rt[1..]);
            let enc_id = id.replace('-', "%2D");
            let variants = [
                ("GET", format!("/{rt}/{id}/")),
                ("GET", format!("//{rt}/{id}")),
                ("GET", format!("/{rt}//{id}")),
                ("GET", format!("/{}/{id}", rt.to_lowercase())),
                ("GET", format!("/{enc_type}/{id}")),
                ("GET", format!("/{rt}/{enc_id}")),
                ("GET", format!("/{rt}/./{id}")),
                ("GET", format!("/{rt}/x/../{id}")),
                ("GET", format!("/{rt}/{id}?_format=json")),
                ("GET", format!("/{rt}/{id}#x")),
                ("HEAD", format!("/{rt}/{id}")),
            ];
            for (method, path) in variants {
                checked += 1;
                let (status, text) = raw(&base, method, &path, auth.clone()).await;
                let shows = text.contains(&format!("\"id\":\"{id}\""));
                if (200..300).contains(&plain) {
                    continue; // allowed plainly: any answer is no way around
                }
                if (200..300).contains(&status) || shows {
                    wrong.push(format!("{:<44} {method} {path:<32} got {status}{}, plain GET {plain}",
                        tok.name, if shows { " with the resource" } else { "" }));
                }
            }
        }
    }
    server.stop().await;
    assert!(wrong.is_empty(), "{} of {checked} paths get round the plain one:\n{}", wrong.len(), wrong.join("\n"));
}

/// Operations for operators and Bulk Data, each also written with its `$`
/// percent-encoded and with a trailing slash: who may is decided by the
/// operation, however its path is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn operator_and_bulk_operations_take_the_credentials_they_say() {
    // What each needs, from the README: operators (API keys, Basic users, a
    // system/ scope that writes every type); Bulk Data export, a system/
    // scope that reads every type; $import, one that creates and updates.
    #[derive(Clone, Copy)]
    enum Needs {
        Operator,
        SystemRead,
        SystemWrite,
    }
    fn may(tok: &Token, needs: Needs) -> bool {
        let Some(scopes) = tok.scopes else { return false };
        if scopes.is_empty() {
            return true;
        }
        let system_all = |letters: &str| {
            scopes.split_whitespace().any(|s| {
                let Some(rest) = s.strip_prefix("system/*.") else { return false };
                let have = match rest { "read" => "rs", "write" => "cud", "*" => "cruds", v2 => v2 };
                !rest.contains('?') && letters.chars().all(|l| have.contains(l))
            })
        };
        match needs {
            Needs::Operator => system_all("cud"),
            Needs::SystemRead => system_all("r"),
            Needs::SystemWrite => system_all("cu"),
        }
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    async fn raw(base: &str, method: &str, path: &str, auth: Option<String>, body: &str) -> u16 {
        let addr = base.trim_start_matches("http://");
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let auth = auth.map(|a| format!("Authorization: {a}\r\n")).unwrap_or_default();
        s.write_all(format!("{method} {path} HTTP/1.1\r\nHost: x\r\n{auth}Content-Type: application/fhir+ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0)
    }
    let ops: &[(&str, &str, Needs)] = &[
        ("GET", "/metrics", Needs::Operator),
        ("POST", "/$reindex", Needs::Operator),
        ("GET", "/$export", Needs::SystemRead),
        ("GET", "/Patient/$export", Needs::SystemRead),
        ("GET", "/Group/g1/$export", Needs::SystemRead),
        ("POST", "/$import", Needs::SystemWrite),
    ];
    let server = start().await;
    seed(&server.base).await;
    let group = json!({"resourceType": "Group", "id": "g1", "type": "person", "actual": true,
                       "member": [{"entity": {"reference": "Patient/p1"}}]});
    let s = reqwest::Client::new().put(format!("{}/Group/g1", server.base)).bearer_auth(ADMIN_KEY)
        .header("Content-Type", "application/fhir+json").body(group.to_string()).send().await.unwrap().status();
    assert!(s.is_success(), "{s}");
    let mut wrong = Vec::new();
    let mut checked = 0;
    for tok in TOKENS {
        let auth = credential(tok);
        for &(method, path, needs) in ops {
            let body = if path == "/$import" { "{\"resourceType\":\"Practitioner\",\"active\":true}\n" } else { "" };
            for written in [path.to_string(), path.replace('$', "%24"), format!("{path}/")] {
                checked += 1;
                let status = raw(&server.base, method, &written, auth.clone(), body).await;
                let ok = (200..300).contains(&status);
                let allowed = may(tok, needs);
                if !allowed && ok {
                    wrong.push(format!("{:<44} {method} {written:<24} got {status}: let through", tok.name));
                }
                // Allowed: not refused for its credentials. (What the
                // operation answers otherwise is its own business: $reindex
                // is 409 while an earlier one still runs.)
                if allowed && written == path && matches!(status, 401 | 403) {
                    wrong.push(format!("{:<44} {method} {written:<24} got {status}: refused", tok.name));
                }
                if !allowed && written == path {
                    let want = if tok.scopes.is_none() { 401 } else { 403 };
                    if status != want {
                        wrong.push(format!("{:<44} {method} {written:<24} got {status}, want {want}", tok.name));
                    }
                }
            }
        }
    }
    // The rebuilds $reindex started, done before the store goes away.
    for _ in 0..500 {
        let h: Value = reqwest::Client::new().get(format!("{}/health", server.base)).send().await.unwrap().json().await.unwrap();
        if h["index"]["state"] == "ready" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    server.stop().await;
    assert!(wrong.is_empty(), "{} of {checked} operation requests differ:\n{}", wrong.len(), wrong.join("\n"));
}

/// (what, method, path, If-None-Exist, body)
type ConditionalRequest = (String, reqwest::Method, String, Option<String>, Option<Value>);

/// A conditional interaction searches as the token: another patient's
/// resource is no match — it answers as for a criterion nothing meets, and
/// is left as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conditional_interaction_matches_only_what_the_token_sees() {
    let patient_writers: Vec<&Token> = TOKENS
        .iter()
        .filter(|t| t.patient == Some("p1") && t.scopes.is_some_and(|s| reach(s, "Observation", 'c') == Some(Reach::Patient)
            && reach(s, "Observation", 'u') == Some(Reach::Patient) && reach(s, "Observation", 'd') == Some(Reach::Patient)
            && reach(s, "Observation", 's') == Some(Reach::Patient)))
        .collect();
    assert!(!patient_writers.is_empty());
    let mut wrong = Vec::new();
    for tok in patient_writers {
        let bearer = jwt(tok.scopes.unwrap(), tok.patient);
        // (what, method, path, If-None-Exist, body)
        let reqs = |criterion: &str| -> Vec<ConditionalRequest> {
            vec![
                ("conditional delete".into(), reqwest::Method::DELETE, format!("/Observation?{criterion}"), None, None),
                ("conditional update".into(), reqwest::Method::PUT, format!("/Observation?{criterion}"), None, Some(obs(None, "p1"))),
                ("conditional create".into(), reqwest::Method::POST, "/Observation".into(), Some(criterion.to_string()), Some(obs(None, "p1"))),
                ("conditional patch".into(), reqwest::Method::PATCH, format!("/Observation?{criterion}"), None,
                    Some(json!([{"op": "replace", "path": "/status", "value": "amended"}]))),
            ]
        };
        for (i, (what, method, path, ine, body)) in reqs("_id=o-p2").into_iter().enumerate() {
            let (none_what, none_method, none_path, none_ine, none_body) = reqs("_id=nope").remove(i);
            let run = |m: reqwest::Method, p: String, ine: Option<String>, b: Option<Value>| {
                let bearer = bearer.clone();
                async move {
                    let server = start().await;
                    seed(&server.base).await;
                    let ct = if m == reqwest::Method::PATCH { "application/json-patch+json" } else { "application/fhir+json" };
                    let mut req = reqwest::Client::new().request(m, format!("{}{p}", server.base)).bearer_auth(bearer);
                    if let Some(c) = ine {
                        req = req.header("If-None-Exist", c);
                    }
                    if let Some(b) = b {
                        req = req.header("Content-Type", ct).body(b.to_string());
                    }
                    let status = req.send().await.unwrap().status().as_u16();
                    let after: Value = reqwest::Client::new().get(format!("{}/Observation/o-p2", server.base)).bearer_auth(ADMIN_KEY)
                        .send().await.unwrap().json().await.unwrap();
                    let count: Value = reqwest::Client::new().get(format!("{}/Observation?_summary=count", server.base)).bearer_auth(ADMIN_KEY)
                        .send().await.unwrap().json().await.unwrap();
                    server.stop().await;
                    (status, after, count["total"].as_u64().unwrap_or(0))
                }
            };
            let (got, after, count) = run(method, path, ine, body).await;
            let (want, _, none_count) = run(none_method, none_path, none_ine, none_body).await;
            // A conditional update matching nothing doesn't create for a
            // patient-scoped token (a PUT never does): two Observations stay.
            if what == "conditional update" && (count != 2 || none_count != 2) {
                wrong.push(format!("{:<44} {what:<20} created: {count} / {none_count} Observations, want 2", tok.name));
            }
            assert_eq!(what, none_what);
            if got != want {
                wrong.push(format!("{:<44} {what:<20} on another patient's: got {got}, as for no match {want}", tok.name));
            }
            if after["id"] != "o-p2" || after["subject"]["reference"] != "Patient/p2" || after["meta"]["versionId"] != "1" {
                wrong.push(format!("{:<44} {what:<20} changed another patient's resource: {after}", tok.name));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What a patient-scoped token is told nothing about, the operator's audit
/// log says: each refusal of another patient's resource is an error entry —
/// a read, an update, a patch, a delete (told 204) and a Bundle entry alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refusals_hidden_from_the_token_are_in_the_audit_log() {
    let server = start().await;
    seed(&server.base).await;
    let t = jwt("patient/*.cruds", Some("p1"));
    let c = reqwest::Client::new();
    let base = &server.base;
    let fhir = "application/fhir+json";
    let statuses = vec![
        c.get(format!("{base}/Observation/o-p2")).bearer_auth(&t).send().await.unwrap().status().as_u16(),
        c.put(format!("{base}/Observation/o-p2")).bearer_auth(&t).header("Content-Type", fhir)
            .body(obs(Some("o-p2"), "p1").to_string()).send().await.unwrap().status().as_u16(),
        c.patch(format!("{base}/Observation/o-p2")).bearer_auth(&t).header("Content-Type", "application/json-patch+json")
            .body(json!([{"op": "replace", "path": "/status", "value": "amended"}]).to_string()).send().await.unwrap().status().as_u16(),
        c.delete(format!("{base}/Observation/o-p2")).bearer_auth(&t).send().await.unwrap().status().as_u16(),
        c.post(base.to_string()).bearer_auth(&t).header("Content-Type", fhir)
            .body(json!({"resourceType": "Bundle", "type": "batch", "entry": [{"request": {"method": "GET", "url": "Observation/o-p2"}}]}).to_string())
            .send().await.unwrap().status().as_u16(),
    ];
    assert_eq!(statuses, [404, 404, 404, 204, 200], "what the token is told");
    // A PUT that would create, refused for a patient-scoped token: alone, in
    // a batch, in a transaction, and a conditional update matching nothing.
    let put_entry = |id: &str| json!({"request": {"method": "PUT", "url": format!("Observation/{id}")}, "resource": obs(Some(id), "p1")});
    let creates = vec![
        c.put(format!("{base}/Observation/new-alone")).bearer_auth(&t).header("Content-Type", fhir)
            .body(obs(Some("new-alone"), "p1").to_string()).send().await.unwrap().status().as_u16(),
        c.post(base.to_string()).bearer_auth(&t).header("Content-Type", fhir)
            .body(json!({"resourceType": "Bundle", "type": "batch", "entry": [put_entry("new-batch")]}).to_string())
            .send().await.unwrap().status().as_u16(),
        c.post(base.to_string()).bearer_auth(&t).header("Content-Type", fhir)
            .body(json!({"resourceType": "Bundle", "type": "transaction", "entry": [put_entry("new-tx")]}).to_string())
            .send().await.unwrap().status().as_u16(),
        c.put(format!("{base}/Observation?_id=nothing-matches")).bearer_auth(&t).header("Content-Type", fhir)
            .body(obs(Some("new-cond"), "p1").to_string()).send().await.unwrap().status().as_u16(),
    ];
    assert_eq!(creates, [404, 200, 404, 404], "a patient-scoped PUT creates nothing");
    // A search leaving another patient's resources out of what comes with it
    // is answering, not refusing: no audit entry (one _revinclude could
    // otherwise log hundreds). Searches run on an index reader, off the
    // request's task, so this holds today however the filter notes; the
    // filter's own unit test (compartment_check) holds it if that changes.
    for p in ["p1", "p2"] {
        let mut o = obs(Some(&format!("perf-{p}")), p);
        o["performer"] = json!([{"reference": "Practitioner/pr1"}]);
        let s = c.put(format!("{base}/Observation/perf-{p}")).bearer_auth(ADMIN_KEY).header("Content-Type", fhir)
            .body(o.to_string()).send().await.unwrap().status();
        assert!(s.is_success());
    }
    let b: Value = c.get(format!("{base}/Practitioner?_revinclude=Observation:performer")).bearer_auth(&t)
        .send().await.unwrap().json().await.unwrap();
    let ids: Vec<&str> = b["entry"].as_array().unwrap().iter().filter_map(|e| e["resource"]["id"].as_str()).collect();
    assert!(ids.contains(&"perf-p1") && !ids.contains(&"perf-p2"), "{ids:?}");
    // Audit entries are written in the background.
    let mut refused = 0;
    for _ in 0..100 {
        let audit = AuditLog::open(server.dir.path().join("a.sqlite")).unwrap();
        refused = audit.recent_entries(100).unwrap().iter()
            .filter(|(_, _, rt, id, result)| rt.as_deref() == Some("Observation") && id.as_deref() == Some("o-p2") && result != "success")
            .count();
        if refused >= 5 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await; // background audit writes
    // Each refused create is in the audit log, with its own reason, and none
    // was stored.
    let db = rusqlite::Connection::open(server.dir.path().join("a.sqlite")).unwrap();
    for id in ["new-alone", "new-batch", "new-tx", "new-cond"] {
        let rows: Vec<(String, String)> = db
            .prepare("SELECT operation, error_message FROM audit_log WHERE resource_id = ?1 AND result != 'success'").unwrap()
            .query_map([id], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).unwrap()
            .map(|r| r.unwrap()).collect();
        assert_eq!(rows.len(), 1, "{id}: {rows:?}");
        assert_eq!(rows[0].1, "refused: a patient-scoped token can't create by PUT", "{id}");
        let stored = c.get(format!("{base}/Observation/{id}")).bearer_auth(ADMIN_KEY).send().await.unwrap().status().as_u16();
        assert_eq!(stored, 404, "{id} was created");
    }
    let audit = AuditLog::open(server.dir.path().join("a.sqlite")).unwrap();
    let searched_out = audit.recent_entries(100).unwrap().iter()
        .filter(|(_, _, _, id, result)| id.as_deref() == Some("perf-p2") && result != "success").count();
    server.stop().await;
    assert_eq!(refused, 5, "one audit error per refused request on another patient's resource");
    assert_eq!(searched_out, 0, "a search's leaving out is not a refusal");
}

/// The dashboard's paths take a Basic user only (the browser's login
/// dialog); an API key or a token is 401 there, whatever its scopes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_dashboard_takes_a_basic_user_only() {
    let server = start().await;
    seed(&server.base).await;
    let c = reqwest::Client::new();
    let mut wrong = Vec::new();
    for path in ["/", "/$status", "/$browse/Observation", "/$browse/Observation/o-p2"] {
        let url = format!("{}{path}", server.base);
        let basic = c.get(&url).basic_auth("ops", Some("ops-password-for-tests")).send().await.unwrap().status().as_u16();
        if basic != 200 {
            wrong.push(format!("Basic user: {path} got {basic}, want 200"));
        }
        for tok in TOKENS.iter().filter(|t| !t.basic) {
            let mut req = c.get(&url);
            if let Some(a) = credential(tok) {
                req = req.header("Authorization", a);
            }
            let status = req.send().await.unwrap().status().as_u16();
            if status != 401 {
                wrong.push(format!("{:<44} {path} got {status}, want 401", tok.name));
            }
        }
    }
    server.stop().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A conditional update, every way its criteria and its body's id can meet:
/// the criteria match nothing, one or several; the body has no id, the
/// match's, an unused one, or one of a resource the criteria don't match.
/// No match creates (with the body's id when unused; needing `c`) but never
/// replaces a resource the criteria didn't match (409); one match is
/// updated, unless the body names another (400, R4 http.html#cond-update);
/// several are 412.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conditional_update_replaces_only_what_its_criteria_match() {
    let tokens = [
        OPERATOR,
        Token { name: "system/*.cruds", scopes: Some("system/*.cruds"), patient: None, basic: false },
        Token { name: "system/*.us (no c)", scopes: Some("system/*.us"), patient: None, basic: false },
        Token { name: "system/*.cu (no s)", scopes: Some("system/*.cu"), patient: None, basic: false },
    ];
    // (criteria, what they match)
    let criteria = [("_id=nothing", "none"), ("_id=o-p1", "one"), ("status=final", "several")];
    // (body id, what it is)
    let ids: [(Option<&str>, &str); 4] = [(None, "none"), (Some("o-p1"), "the match's"), (Some("fresh"), "unused"), (Some("o-p2"), "another's")];
    let mut wrong = Vec::new();
    for tok in &tokens {
        let may_create = tok.scopes.is_some_and(|s| s.is_empty() || reach(s, "Observation", 'c').is_some());
        // Matching is a search: without `s` it would find nothing, and
        // create a duplicate of what exists.
        let may_search = tok.scopes.is_some_and(|s| s.is_empty() || reach(s, "Observation", 's').is_some());
        for (criterion, matches) in criteria {
            for (body_id, what) in ids {
                let want = match (matches, what) {
                    _ if !may_search => 403,
                    ("several", _) => 412,
                    ("one", "none" | "the match's") => 200,
                    ("one", _) => 400,
                    // No match creates, so it needs `c` — decided by the
                    // scope, before the body's id is looked up.
                    ("none", _) if !may_create => 403,
                    ("none", "the match's" | "another's") => 409,
                    ("none", _) => 201,
                    _ => unreachable!(),
                };
                let server = start().await;
                seed(&server.base).await;
                let mut body = obs(body_id, "p1");
                body["status"] = json!("amended");
                let mut req = reqwest::Client::new().put(format!("{}/Observation?{criterion}", server.base))
                    .header("Content-Type", "application/fhir+json").body(body.to_string());
                req = match tok.scopes {
                    Some("") => req.bearer_auth(ADMIN_KEY),
                    Some(s) => req.bearer_auth(jwt(s, None)),
                    None => req,
                };
                let got = req.send().await.unwrap().status().as_u16();
                // What is stored after: o-p2 is p2's still, unless it was the match.
                let o2: Value = reqwest::Client::new().get(format!("{}/Observation/o-p2", server.base)).bearer_auth(ADMIN_KEY)
                    .send().await.unwrap().json().await.unwrap();
                let fresh = reqwest::Client::new().get(format!("{}/Observation/fresh", server.base)).bearer_auth(ADMIN_KEY)
                    .send().await.unwrap().status().as_u16();
                server.stop().await;
                let case = format!("{:<20} {criterion:<14} body id {what:<12}", tok.name);
                if got != want {
                    wrong.push(format!("{case} got {got}, want {want}"));
                }
                if o2["subject"]["reference"] != "Patient/p2" || o2["status"] != "final" {
                    wrong.push(format!("{case} replaced o-p2, which the criteria didn't match: {o2}"));
                }
                if (fresh == 200) != (want == 201 && what == "unused") {
                    wrong.push(format!("{case} Observation/fresh is {fresh}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A conditional create never duplicates what exists. Every token, alone
/// and as a batch and a transaction entry, asks to create an Observation
/// unless `_id=o-p1` exists. Refused by its scopes (no `c`, no `s` — a
/// match it couldn't search for would find nothing — or a patient grant
/// without a patient) it is 401 / 403; otherwise it finds o-p1 and answers
/// 200. Either way, no Observation is added.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conditional_create_never_duplicates_what_exists() {
    let mut wrong = Vec::new();
    for tok in TOKENS {
        let want = match tok.scopes {
            None => 401,
            Some("") => 200,
            Some(sc) => match (reach(sc, "Observation", 'c'), reach(sc, "Observation", 's')) {
                (None, _) | (_, None) => 403,
                (Some(Reach::Patient), _) | (_, Some(Reach::Patient)) if tok.patient.is_none() => 403,
                _ => 200,
            },
        };
        for how in ["alone", "batch", "transaction"] {
            let server = start().await;
            seed(&server.base).await;
            let c = reqwest::Client::new();
            let mut req = match how {
                "alone" => c.post(format!("{}/Observation", server.base)).header("If-None-Exist", "_id=o-p1")
                    .body(obs(None, "p1").to_string()),
                kind => c.post(server.base.clone()).body(json!({"resourceType": "Bundle", "type": kind, "entry": [
                    {"request": {"method": "POST", "url": "Observation", "ifNoneExist": "_id=o-p1"}, "resource": obs(None, "p1")}
                ]}).to_string()),
            };
            req = req.header("Content-Type", "application/fhir+json");
            if let Some(a) = credential(tok) {
                req = req.header("Authorization", a);
            }
            let r = req.send().await.unwrap();
            let status = r.status().as_u16();
            let b: Value = r.json().await.unwrap_or(Value::Null);
            let got = if how != "alone" && status == 200 {
                b["entry"][0]["response"]["status"].as_str().and_then(|s| s.split(' ').next()?.parse().ok()).unwrap_or(0)
            } else {
                status
            };
            let count: Value = c.get(format!("{}/Observation?_summary=count", server.base)).bearer_auth(ADMIN_KEY)
                .send().await.unwrap().json().await.unwrap();
            server.stop().await;
            if got != want {
                wrong.push(format!("{:<44} {how:<11} got {got}, want {want}", tok.name));
            }
            if count["total"] != 2 {
                wrong.push(format!("{:<44} {how:<11} left {} Observations: a duplicate", tok.name, count["total"]));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `req` sent with `token` and a body: the status and the answer.
async fn sent(req: reqwest::RequestBuilder, token: &str, body: Value, content: &'static str) -> (u16, Value) {
    let r = req.bearer_auth(token).header("Content-Type", content).body(body.to_string()).send().await.unwrap();
    (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
}

/// A resource a patient-scoped token writes is in its patient's compartment
/// and no other's. Some types name patients in several places (Task.for and
/// .owner, Coverage.beneficiary and .subscriber, Person.link.target) or in a
/// list (Provenance.target): one of them naming the token's patient was
/// enough, so p1 could put a resource into p2's record (p2's reads, searches
/// and `$everything`). Every way to write: create, update, patch, a
/// conditional create, a batch and a transaction entry. And one already in
/// both (written by an operator) is p1's to read, not to change or delete.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_patient_scoped_write_stays_in_its_own_compartment() {
    let server = start().await;
    seed(&server.base).await;
    let base = &server.base;
    let c = reqwest::Client::new();
    let fhir = "application/fhir+json";
    let p1 = jwt("patient/*.cruds", Some("p1"));
    let p2 = jwt("patient/*.rs", Some("p2"));
    let patient = |p: &str| json!({"reference": format!("Patient/{p}")});
    let who = json!({"reference": "Practitioner/pr1"});
    // Each type whose compartment membership has more than one place: a body
    // in p1's compartment alone, and one in p2's too.
    let bodies: Vec<(&str, Value, Value)> = vec![
        (
            "Provenance",
            json!({"resourceType": "Provenance", "recorded": "2026-01-01T00:00:00Z", "agent": [{"who": who}], "target": [patient("p1")]}),
            json!({"resourceType": "Provenance", "recorded": "2026-01-01T00:00:00Z", "agent": [{"who": who}], "target": [patient("p1"), patient("p2")]}),
        ),
        (
            "Task",
            json!({"resourceType": "Task", "status": "requested", "intent": "order", "for": patient("p1"), "owner": who}),
            json!({"resourceType": "Task", "status": "requested", "intent": "order", "for": patient("p2"), "owner": patient("p1")}),
        ),
        (
            "Coverage",
            json!({"resourceType": "Coverage", "status": "active", "payor": [who], "beneficiary": patient("p1")}),
            json!({"resourceType": "Coverage", "status": "active", "payor": [who], "beneficiary": patient("p2"), "subscriber": patient("p1")}),
        ),
        (
            "Person",
            json!({"resourceType": "Person", "link": [{"target": patient("p1")}]}),
            json!({"resourceType": "Person", "link": [{"target": patient("p1")}, {"target": patient("p2")}]}),
        ),
    ];
    let mut wrong = Vec::new();
    for (rt, own, both) in &bodies {
        let send = |req: reqwest::RequestBuilder, body: Value, content: &'static str| sent(req, &p1, body, content);
        // p1's own: created, as before.
        let (status, made) = send(c.post(format!("{base}/{rt}")), own.clone(), fhir).await;
        assert_eq!(status, 201, "{rt}: p1's own is created: {made}");
        let id = made["id"].as_str().unwrap().to_string();
        let mut both_with_id = both.clone();
        both_with_id["id"] = json!(id);
        let entry = |method: &str, url: String, resource: &Value| json!({"request": {"method": method, "url": url}, "resource": resource});
        // Every way to write it, the body in both compartments.
        send(c.post(format!("{base}/{rt}")), both.clone(), fhir).await;
        send(c.put(format!("{base}/{rt}/{id}")), both_with_id.clone(), fhir).await;
        send(c.post(format!("{base}/{rt}")).header("If-None-Exist", "_id=none-such"), both.clone(), fhir).await;
        for kind in ["batch", "transaction"] {
            send(c.post(base.to_string()), json!({"resourceType": "Bundle", "type": kind, "entry": [entry("POST", rt.to_string(), both)]}), fhir).await;
            send(c.post(base.to_string()), json!({"resourceType": "Bundle", "type": kind, "entry": [entry("PUT", format!("{rt}/{id}"), &both_with_id)]}), fhir).await;
        }
        // Whatever each attempt answered, what counts is what p2 now finds:
        // nothing of this type (p2 had none), by search and by $everything.
        let found: Value = c.get(format!("{base}/{rt}")).bearer_auth(&p2).send().await.unwrap().json().await.unwrap();
        let ids: Vec<&str> = found["entry"].as_array().map(|e| e.iter().filter_map(|x| x["resource"]["id"].as_str()).collect()).unwrap_or_default();
        if !ids.is_empty() {
            wrong.push(format!("{rt}: p2's search finds what p1 wrote: {ids:?}"));
        }
        let everything: Value = c.get(format!("{base}/Patient/p2/$everything")).bearer_auth(&p2).send().await.unwrap().json().await.unwrap();
        let of_type = everything["entry"].as_array().map(|e| e.iter().filter(|x| x["resource"]["resourceType"] == *rt).count()).unwrap_or(0);
        if of_type != 0 {
            wrong.push(format!("{rt}: p2's $everything holds {of_type} that p1 wrote"));
        }
        // And p1's own resource is as p1 made it (no update went through).
        let now: Value = c.get(format!("{base}/{rt}/{id}")).bearer_auth(&p1).send().await.unwrap().json().await.unwrap();
        if now["meta"]["versionId"] != "1" {
            wrong.push(format!("{rt}/{id}: changed to {now}"));
        }
        // Each direct attempt is told so: 403.
        for (what, req, body) in [
            ("create", c.post(format!("{base}/{rt}")), both.clone()),
            ("update", c.put(format!("{base}/{rt}/{id}")), both_with_id.clone()),
        ] {
            let (status, answer) = send(req, body, fhir).await;
            if status != 403 {
                wrong.push(format!("{rt} {what}: {status}, not 403: {answer}"));
            }
        }

        // One an operator put in both compartments: p1 reads it, and may not
        // change or delete it (it is p2's too).
        let shared = format!("shared-{}", rt.to_lowercase());
        let mut body = both.clone();
        body["id"] = json!(shared);
        let s = c.put(format!("{base}/{rt}/{shared}")).bearer_auth(ADMIN_KEY).header("Content-Type", fhir).body(body.to_string()).send().await.unwrap().status();
        assert!(s.is_success(), "{rt}: the operator's write: {s}");
        let read = c.get(format!("{base}/{rt}/{shared}")).bearer_auth(&p1).send().await.unwrap().status().as_u16();
        let mut own_with_id = own.clone();
        own_with_id["id"] = json!(shared);
        let changes = vec![
            send(c.put(format!("{base}/{rt}/{shared}")), own_with_id.clone(), fhir).await.0,
            send(c.patch(format!("{base}/{rt}/{shared}")), json!([{"op": "add", "path": "/language", "value": "en"}]), "application/json-patch+json").await.0,
            c.delete(format!("{base}/{rt}/{shared}")).bearer_auth(&p1).send().await.unwrap().status().as_u16(),
        ];
        // The conditional forms and a Bundle's entries reach it by the same
        // check, and answer the same: 403, not a 404 or a 204 as if it
        // weren't there (p1 reads it). A Bundle with such an entry is
        // refused whole, a batch too, as for a body p1 may not write.
        let mut others = vec![
            ("conditional update", send(c.put(format!("{base}/{rt}?_id={shared}")), own_with_id.clone(), fhir).await.0),
            ("conditional patch", send(c.patch(format!("{base}/{rt}?_id={shared}")), json!([{"op": "add", "path": "/language", "value": "en"}]), "application/json-patch+json").await.0),
            ("conditional delete", c.delete(format!("{base}/{rt}?_id={shared}")).bearer_auth(&p1).send().await.unwrap().status().as_u16()),
        ];
        for kind in ["batch", "transaction"] {
            others.push((kind, send(c.post(base.to_string()), json!({"resourceType": "Bundle", "type": kind, "entry": [entry("PUT", format!("{rt}/{shared}"), &own_with_id)]}), fhir).await.0));
            others.push((kind, send(c.post(base.to_string()), json!({"resourceType": "Bundle", "type": kind, "entry": [{"request": {"method": "DELETE", "url": format!("{rt}/{shared}")}}]}), fhir).await.0));
        }
        for (what, status) in others {
            if status != 403 {
                wrong.push(format!("{rt}/{shared}: {what} answered {status}, not 403"));
            }
        }
        let after: Value = c.get(format!("{base}/{rt}/{shared}")).bearer_auth(ADMIN_KEY).send().await.unwrap().json().await.unwrap();
        if read != 200 || changes != [403, 403, 403] || after["meta"]["versionId"] != "1" {
            wrong.push(format!("{rt}/{shared}: read {read} (200), put/patch/delete {changes:?} (403 each), now version {}", after["meta"]["versionId"]));
        }
        // p2 still finds only the operator's one.
        let found: Value = c.get(format!("{base}/{rt}")).bearer_auth(&p2).send().await.unwrap().json().await.unwrap();
        let ids: Vec<&str> = found["entry"].as_array().map(|e| e.iter().filter_map(|x| x["resource"]["id"].as_str()).collect()).unwrap_or_default();
        if ids != [shared.as_str()] {
            wrong.push(format!("{rt}: p2 finds {ids:?}, not the operator's one alone"));
        }
    }
    server.stop().await;
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// A patient-scoped write names no patient but its own, anywhere in the
/// resource and however the reference is written: not only in the fields the
/// compartment is read from. The compartment's fields are fewer than R4's
/// (Observation.performer, Communication.recipient, a Patient's links are not
/// among them), and an absolute URL isn't read as a compartment reference,
/// so p2's own patient-scoped reads never showed such a resource, and
/// `a_patient_scoped_write_stays_in_its_own_compartment`, which looks through
/// p2's token, couldn't see it. A clinician's search by the field does: this
/// test looks with the operator's key, by `p2` and by `Patient/p2`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_patient_scoped_write_names_no_other_patient() {
    let server = start().await;
    seed(&server.base).await;
    let base = &server.base;
    let c = reqwest::Client::new();
    let fhir = "application/fhir+json";
    let p1 = jwt("patient/*.cruds", Some("p1"));
    let own = json!({"reference": "Patient/p1"});
    let other = json!({"reference": "Patient/p2"});
    let who = json!({"reference": "Practitioner/pr1"});
    let code = json!({"text": "x"});
    let observation = |performer: Value| json!({"resourceType": "Observation", "status": "final", "code": code, "subject": own, "performer": [performer]});
    // (what, the body, the operator's search that would find it for p2)
    let naming_p2: Vec<(&str, Value, &str)> = vec![
        ("an absolute URL in a compartment field",
            json!({"resourceType": "Provenance", "recorded": "2026-01-01T00:00:00Z", "agent": [{"who": who}],
                "target": [own, {"reference": format!("{base}/Patient/p2")}]}), "Provenance?target="),
        ("another server's base", observation(json!({"reference": "https://elsewhere.example/fhir/Patient/p2"})), "Observation?performer="),
        ("a version", observation(json!({"reference": "Patient/p2/_history/1"})), "Observation?performer="),
        // Written so that a reader counting from the end finds no Patient
        // and one counting from the front finds `Patient/p2` (the index
        // does): something after the id, or around the type.
        ("something after the id", observation(json!({"reference": "Patient/p2/x"})), "Observation?performer="),
        ("a slash after the id", observation(json!({"reference": "Patient/p2/"})), "Observation?performer="),
        ("two slashes after the id", observation(json!({"reference": "Patient/p2//"})), "Observation?performer="),
        ("_history and no version", observation(json!({"reference": "Patient/p2/_history"})), "Observation?performer="),
        ("an operation after the id", observation(json!({"reference": "Patient/p2/$everything"})), "Observation?performer="),
        ("a version and more", observation(json!({"reference": "Patient/p2/_history/1/x"})), "Observation?performer="),
        ("a space before", observation(json!({"reference": " Patient/p2"})), "Observation?performer="),
        ("a space after", observation(json!({"reference": "Patient/p2 "})), "Observation?performer="),
        ("an empty step", observation(json!({"reference": "Patient//p2"})), "Observation?performer="),
        ("a dot step", observation(json!({"reference": "Patient/./p2"})), "Observation?performer="),
        ("the type in small letters", observation(json!({"reference": "patient/p2"})), "Observation?performer="),
        ("the type in capitals", observation(json!({"reference": "PATIENT/p2"})), "Observation?performer="),
        ("the id alone", observation(json!({"reference": "p2"})), "Observation?performer="),
        ("an absolute URL with something after the id", observation(json!({"reference": "https://elsewhere.example/fhir/Patient/p2/x"})), "Observation?performer="),
        ("a query after the id", observation(json!({"reference": "Patient/p2?x=1"})), "Observation?performer="),
        ("a fragment after the id", observation(json!({"reference": "Patient/p2#x"})), "Observation?performer="),
        // A version cut off at the first `/_history/` leaves `…/Patient/p2`.
        ("a base with _history in it", observation(json!({"reference": "https://x.example/Patient/p2/_history/Practitioner/b"})), "Observation?performer="),
        // A `canonical`, which a search by reference reads as one.
        ("a canonical", json!({"resourceType": "QuestionnaireResponse", "status": "completed", "subject": own, "questionnaire": "Patient/p2"}), "QuestionnaireResponse?questionnaire="),
        ("a canonical in a list", json!({"resourceType": "Procedure", "status": "completed", "subject": own, "instantiatesCanonical": ["Patient/p2"]}), "Procedure?instantiates-canonical="),
        ("Observation.performer", observation(other.clone()), "Observation?performer="),
        ("Communication.recipient", json!({"resourceType": "Communication", "status": "completed", "subject": own, "recipient": [other]}), "Communication?recipient="),
        ("AllergyIntolerance.recorder", json!({"resourceType": "AllergyIntolerance", "patient": own, "recorder": other,
            "clinicalStatus": {"coding": [{"system": "http://terminology.hl7.org/CodeSystem/allergyintolerance-clinical", "code": "active"}]},
            "verificationStatus": {"coding": [{"system": "http://terminology.hl7.org/CodeSystem/allergyintolerance-verification", "code": "confirmed"}]}}), "AllergyIntolerance?recorder="),
        ("DocumentReference.author", json!({"resourceType": "DocumentReference", "status": "current", "subject": own, "author": [other],
            "content": [{"attachment": {"url": "http://x/y"}}]}), "DocumentReference?author="),
        ("Account.subject, a list", json!({"resourceType": "Account", "status": "active", "subject": [own, other]}), "Account?subject="),
        ("an extension", json!({"resourceType": "Observation", "status": "final", "code": code, "subject": own,
            "extension": [{"url": "http://example.org/about", "valueReference": other}]}), "Observation?subject="),
    ];
    let entry = |method: &str, url: String, resource: &Value| json!({"request": {"method": method, "url": url}, "resource": resource});
    let mut wrong = Vec::new();
    for (what, body, search) in &naming_p2 {
        let rt = body["resourceType"].as_str().unwrap();
        let before = found(&c, base, &format!("{search}Patient/p2")).await;
        let answers = vec![
            ("create", sent(c.post(format!("{base}/{rt}")), &p1, body.clone(), fhir).await.0),
            ("conditional create", sent(c.post(format!("{base}/{rt}")).header("If-None-Exist", "_id=none-such"), &p1, body.clone(), fhir).await.0),
            ("batch", sent(c.post(base.to_string()), &p1, json!({"resourceType": "Bundle", "type": "batch", "entry": [entry("POST", rt.to_string(), body)]}), fhir).await.0),
            ("transaction", sent(c.post(base.to_string()), &p1, json!({"resourceType": "Bundle", "type": "transaction", "entry": [entry("POST", rt.to_string(), body)]}), fhir).await.0),
        ];
        for (how, status) in answers {
            if status != 403 {
                wrong.push(format!("{what}: {how} answered {status}, not 403"));
            }
        }
        // What an operator (a clinician's app) now finds for p2 by that
        // field: no more than before, by the id and by the reference.
        for value in ["p2", "Patient/p2"] {
            let now = found(&c, base, &format!("{search}{value}")).await;
            if now.len() > before.len() {
                wrong.push(format!("{what}: {search}{value} finds {now:?} (before: {before:?})"));
            }
        }
    }
    // The same by an update and a patch of p1's own resource, and of p1's
    // own Patient (its link to another patient).
    let (status, made) = sent(c.post(format!("{base}/Observation")), &p1, observation(who.clone()), fhir).await;
    assert_eq!(status, 201, "p1's own Observation, a Practitioner performing: {made}");
    let id = made["id"].as_str().unwrap();
    let mut changed = observation(other.clone());
    changed["id"] = json!(id);
    let changes = [
        ("update", sent(c.put(format!("{base}/Observation/{id}")), &p1, changed, fhir).await.0),
        ("patch", sent(c.patch(format!("{base}/Observation/{id}")), &p1, json!([{"op": "replace", "path": "/performer/0", "value": other}]), "application/json-patch+json").await.0),
        ("a Patient's link", sent(c.patch(format!("{base}/Patient/p1")), &p1, json!([{"op": "add", "path": "/link", "value": [{"other": other, "type": "seealso"}]}]), "application/json-patch+json").await.0),
    ];
    for (how, status) in changes {
        if status != 403 {
            wrong.push(format!("{how} naming p2 answered {status}, not 403"));
        }
    }
    for search in ["Observation?performer=p2", "Patient?link=p2"] {
        let now = found(&c, base, search).await;
        if !now.is_empty() {
            wrong.push(format!("{search} finds {now:?}"));
        }
    }
    // A Patient that can't be told which: refused, saying how to write it.
    for (what, body) in [
        ("a contained Patient", json!({"resourceType": "Observation", "status": "final", "code": code, "subject": own,
            "contained": [{"resourceType": "Patient", "id": "x"}], "performer": [{"reference": "#x"}]})),
        ("by identifier alone", observation(json!({"identifier": {"system": "urn:mrn", "value": "2"}}))),
        ("by identifier, type Patient", observation(json!({"type": "Patient", "identifier": {"system": "urn:mrn", "value": "2"}}))),
    ] {
        let (status, answer) = sent(c.post(format!("{base}/Observation")), &p1, body, fhir).await;
        if status != 403 || !answer.to_string().contains("Patient/<id>") {
            wrong.push(format!("{what}: {status} {answer}"));
        }
    }
    // And what names no other patient is written as before: its own patient
    // twice, staff by reference and by an identifier that says its type.
    for (what, body) in [
        ("its own patient performing", observation(own.clone())),
        ("staff by identifier", observation(json!({"type": "Practitioner", "identifier": {"system": "urn:npi", "value": "1"}}))),
    ] {
        let (status, answer) = sent(c.post(format!("{base}/Observation")), &p1, body, fhir).await;
        if status != 201 {
            wrong.push(format!("{what}: {status}, not 201: {answer}"));
        }
    }
    server.stop().await;
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// The ids an operator's search finds.
async fn found(c: &reqwest::Client, base: &str, search: &str) -> Vec<String> {
    let r = c.get(format!("{base}/{search}")).bearer_auth(ADMIN_KEY).send().await.unwrap();
    let status = r.status();
    let bundle: Value = r.json().await.unwrap();
    assert!(status.is_success(), "{search}: {status} {bundle}");
    bundle["entry"].as_array().map(|e| e.iter().filter_map(|x| x["resource"]["id"].as_str().map(String::from)).collect()).unwrap_or_default()
}

/// A transaction with `patient/` scopes whose entries name each other by
/// `urn:uuid:` is written, as before references were held to R4's forms: an
/// entry created in the bundle has no id while the bundle is judged, and
/// what stands for it there is a reference like any other (it wasn't: a
/// DiagnosticReport naming the Observation posted beside it was a 403, in
/// 0.33.1). A Patient created beside it is still nobody the token may name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_patient_scoped_transaction_names_what_it_creates() {
    let server = start().await;
    seed(&server.base).await;
    let base = &server.base;
    let c = reqwest::Client::new();
    let fhir = "application/fhir+json";
    let p1 = jwt("patient/*.cruds", Some("p1"));
    let own = json!({"reference": "Patient/p1"});
    let (observation, patient) = ("urn:uuid:0f8fad5b-d9cb-469f-a165-70867728950e", "urn:uuid:1f8fad5b-d9cb-469f-a165-70867728950e");
    let report = |result: &str| json!({"resourceType": "DiagnosticReport", "status": "final", "code": {"text": "x"}, "subject": own, "result": [{"reference": result}]});
    let posted = |full: &str, resource: Value| json!({"fullUrl": full, "resource": resource, "request": {"method": "POST", "url": resource["resourceType"]}});
    let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [
        posted(observation, json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": own})),
        posted("urn:uuid:2f8fad5b-d9cb-469f-a165-70867728950e", report(observation)),
    ]});
    let (status, answer) = sent(c.post(base.to_string()), &p1, bundle, fhir).await;
    assert_eq!(status, 200, "{answer}");
    let made: Vec<&str> = answer["entry"].as_array().unwrap().iter().map(|e| e["response"]["location"].as_str().unwrap()).collect();
    let observation_id = made[0].split('/').nth(1).unwrap();
    let stored = found(&c, base, &format!("DiagnosticReport?result=Observation/{observation_id}")).await;
    assert_eq!(stored.len(), 1, "the report names the observation made beside it: {made:?}");
    // A Patient made in the bundle and named there: not the token's patient.
    let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [
        posted(patient, json!({"resourceType": "Patient"})),
        posted("urn:uuid:3f8fad5b-d9cb-469f-a165-70867728950e", json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": own, "performer": [{"reference": patient}]})),
    ]});
    assert_eq!(sent(c.post(base.to_string()), &p1, bundle, fhir).await.0, 403);

    // The other ways entries name each other, each written. A PUT of the
    // token's own, named by a POST; a create on a condition, new and found;
    // two POSTs naming each other; and a batch, which stores `urn:uuid:` as
    // written.
    let observation_of = |id: Option<&str>, based_on: Option<&str>| {
        let mut o = json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": own});
        if let Some(id) = id { o["id"] = json!(id); }
        if let Some(named) = based_on { o["hasMember"] = json!([{"reference": named}]); }
        o
    };
    let (a, b) = ("urn:uuid:4f8fad5b-d9cb-469f-a165-70867728950e", "urn:uuid:5f8fad5b-d9cb-469f-a165-70867728950e");
    let put = json!({"fullUrl": a, "resource": observation_of(Some("o-p1"), None), "request": {"method": "PUT", "url": "Observation/o-p1"}});
    let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [put, posted(b, report(a))]});
    let (status, answer) = sent(c.post(base.to_string()), &p1, bundle, fhir).await;
    assert_eq!(status, 200, "a PUT named by a POST: {answer}");
    assert_eq!(found(&c, base, "DiagnosticReport?result=Observation/o-p1").await.len(), 1);
    for round in ["new", "found"] {
        let mut conditional = posted(a, json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": own, "identifier": [{"system": "http://x", "value": "once"}]}));
        conditional["request"]["ifNoneExist"] = json!("identifier=http://x|once");
        let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [conditional, posted(b, report(a))]});
        let (status, answer) = sent(c.post(base.to_string()), &p1, bundle, fhir).await;
        assert_eq!(status, 200, "a create on a condition ({round}) named by a POST: {answer}");
    }
    assert_eq!(found(&c, base, "Observation?identifier=http://x|once").await.len(), 1);
    let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [posted(a, observation_of(None, Some(b))), posted(b, observation_of(None, Some(a)))]});
    let (status, answer) = sent(c.post(base.to_string()), &p1, bundle, fhir).await;
    assert_eq!(status, 200, "two POSTs naming each other: {answer}");
    let bundle = json!({"resourceType": "Bundle", "type": "batch", "entry": [posted(a, observation_of(None, None)), posted(b, report(a))]});
    let (status, answer) = sent(c.post(base.to_string()), &p1, bundle, fhir).await;
    let each: Vec<&str> = answer["entry"].as_array().unwrap().iter().map(|e| e["response"]["status"].as_str().unwrap_or("")).collect();
    assert!(status == 200 && each.iter().all(|s| s.starts_with("201")), "a batch: {answer}");

    // A fullUrl stands for a resource where the transaction will put one
    // (a POST, a PUT), and nowhere else: `Patient/p2` as a DELETE's or a
    // GET's fullUrl was judged as `Observation/new` and stored as written
    // (0.33.2), in p2's compartment where the type has one for it.
    let before = found(&c, base, "Appointment?actor=Patient/p2").await.len() + found(&c, base, "Observation?performer=Patient/p2").await.len();
    let appointment = json!({"resourceType": "Appointment", "status": "booked", "participant": [{"actor": own, "status": "accepted"}, {"actor": {"reference": "Patient/p2"}, "status": "accepted"}]});
    let performed = json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": own, "performer": [{"reference": "Patient/p2"}]});
    for (method, url) in [("DELETE", "Observation/no-such-id"), ("DELETE", "Observation/o-p1"), ("GET", "Observation/o-p1")] {
        for resource in [&appointment, &performed] {
            let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [
                {"fullUrl": "Patient/p2", "request": {"method": method, "url": url}},
                {"request": {"method": "POST", "url": resource["resourceType"]}, "resource": resource},
            ]});
            let (status, answer) = sent(c.post(base.to_string()), &p1, bundle, fhir).await;
            assert_eq!(status, 403, "{method} {url} with the fullUrl Patient/p2, then {}: {answer}", resource["resourceType"]);
        }
    }
    // One fullUrl on a POST and on a DELETE, in either order: it stands for
    // what the POST makes, for the judging and in what is stored.
    for delete_first in [true, false] {
        let made = json!({"fullUrl": "Patient/p2", "request": {"method": "POST", "url": "Observation"}, "resource": observation_of(None, None)});
        let deleted = json!({"fullUrl": "Patient/p2", "request": {"method": "DELETE", "url": "Observation/no-such-id"}});
        let naming = json!({"request": {"method": "POST", "url": "Observation"}, "resource": observation_of(None, Some("Patient/p2"))});
        let entries = if delete_first { json!([deleted, made, naming]) } else { json!([made, deleted, naming]) };
        let at = if delete_first { 1 } else { 0 };
        let (status, answer) = sent(c.post(base.to_string()), &p1, json!({"resourceType": "Bundle", "type": "transaction", "entry": entries}), fhir).await;
        assert_eq!(status, 200, "one fullUrl on a POST and a DELETE: {answer}");
        let made_id = answer["entry"][at]["response"]["location"].as_str().unwrap().split('/').nth(1).unwrap().to_string();
        assert_eq!(found(&c, base, &format!("Observation?has-member=Observation/{made_id}")).await.len(), 1, "the reference is to what the POST made: {answer}");
    }
    let after = found(&c, base, "Appointment?actor=Patient/p2").await.len() + found(&c, base, "Observation?performer=Patient/p2").await.len() + found(&c, base, "Observation?has-member=Patient/p2").await.len();
    assert_eq!(before, after, "nothing names p2 that didn't");
}
