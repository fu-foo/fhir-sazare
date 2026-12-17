//! SMART v2 granular scopes (`patient/Observation.rs?category=…`), wherever
//! a resource is read or found: a read of it or of one version, a search of
//! its type, what a search or `$everything` brings, the match of a
//! conditional interaction (design/smart-authorization.md, 6.1; milestones
//! G1 and G2).
//!
//! What a token reaches is a list of terms joined by OR, one a scope: (the
//! token's patient's compartment, if the scope is `patient/`) AND (the
//! scope's query, if it has one). The expected answers are not read off the
//! server: `visible` below works them out from the scopes as written and
//! from what each seeded resource is, and a few are written out by hand so
//! that the model itself is held.

use sazare_core::{
    compartment::CompartmentDef,
    validation::{ProfileRegistry, TerminologyRegistry},
    SearchParamRegistry,
};
use sazare_server::{build_router, config::ServerConfig, AppState};
use sazare_store::{AuditLog, SearchIndex, SqliteStore};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::Mutex;

const ADMIN_KEY: &str = "admin-key-for-tests";
const JWT_SECRET: &str = "jwt-secret-for-tests";

const OBS: &str = "http://terminology.hl7.org/CodeSystem/observation-category";
const US_OBS: &str = "http://hl7.org/fhir/us/core/CodeSystem/us-core-category";
const COND: &str = "http://terminology.hl7.org/CodeSystem/condition-category";
const US_COND: &str = "http://hl7.org/fhir/us/core/CodeSystem/condition-category";
const LOCAL: &str = "urn:local:categories";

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
    let config: ServerConfig = sazare_server::config::read_yaml(&format!(
        "auth:\n  enabled: true\n  api_keys:\n    - name: admin\n      key: {ADMIN_KEY}\n  jwt:\n    secret: {JWT_SECRET}\n"
    ))
    .unwrap();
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

// ---- the data ---------------------------------------------------------------

/// A seeded resource: its type and id, whose it is, its categories as
/// `(system, code)` (no system: a bare code) and its status.
struct Seeded {
    rt: &'static str,
    id: &'static str,
    patient: &'static str,
    categories: &'static [(Option<&'static str>, &'static str)],
    status: &'static str,
}

const fn seeded(rt: &'static str, id: &'static str, patient: &'static str, categories: &'static [(Option<&'static str>, &'static str)], status: &'static str) -> Seeded {
    Seeded { rt, id, patient, categories, status }
}

/// Patients a and b, each with Observations and Conditions of every category
/// US Core names a granular scope for, and what a scope must tell apart:
/// no category, two, the same code in another system, a bare code.
const DATA: &[Seeded] = &[
    seeded("Observation", "lab-a", "a", &[(Some(OBS), "laboratory")], "final"),
    seeded("Observation", "lab-a-amended", "a", &[(Some(OBS), "laboratory")], "amended"),
    seeded("Observation", "vital-a", "a", &[(Some(OBS), "vital-signs")], "final"),
    seeded("Observation", "social-a", "a", &[(Some(OBS), "social-history")], "final"),
    seeded("Observation", "survey-a", "a", &[(Some(OBS), "survey")], "final"),
    seeded("Observation", "sdoh-a", "a", &[(Some(US_OBS), "sdoh")], "final"),
    seeded("Observation", "none-a", "a", &[], "final"),
    seeded("Observation", "both-a", "a", &[(Some(OBS), "laboratory"), (Some(OBS), "vital-signs")], "final"),
    seeded("Observation", "local-lab-a", "a", &[(Some(LOCAL), "laboratory")], "final"),
    seeded("Observation", "bare-lab-a", "a", &[(None, "laboratory")], "final"),
    seeded("Observation", "lab-b", "b", &[(Some(OBS), "laboratory")], "final"),
    seeded("Observation", "vital-b", "b", &[(Some(OBS), "vital-signs")], "final"),
    seeded("Observation", "social-b", "b", &[(Some(OBS), "social-history")], "final"),
    seeded("Observation", "survey-b", "b", &[(Some(OBS), "survey")], "final"),
    seeded("Observation", "sdoh-b", "b", &[(Some(US_OBS), "sdoh")], "final"),
    seeded("Observation", "none-b", "b", &[], "final"),
    seeded("Condition", "problem-a", "a", &[(Some(COND), "problem-list-item")], "active"),
    seeded("Condition", "encounter-a", "a", &[(Some(COND), "encounter-diagnosis")], "active"),
    seeded("Condition", "concern-a", "a", &[(Some(US_COND), "health-concern")], "active"),
    seeded("Condition", "none-a", "a", &[], "active"),
    seeded("Condition", "problem-b", "b", &[(Some(COND), "problem-list-item")], "active"),
    seeded("Condition", "encounter-b", "b", &[(Some(COND), "encounter-diagnosis")], "active"),
    seeded("Condition", "concern-b", "b", &[(Some(US_COND), "health-concern")], "active"),
];

fn body(r: &Seeded) -> Value {
    let categories: Vec<Value> = r
        .categories
        .iter()
        .map(|(system, code)| match system {
            Some(s) => json!({"coding": [{"system": s, "code": code}]}),
            None => json!({"coding": [{"code": code}]}),
        })
        .collect();
    let mut b = json!({"resourceType": r.rt, "id": r.id, "subject": {"reference": format!("Patient/{}", r.patient)}});
    if !categories.is_empty() {
        b["category"] = json!(categories);
    }
    if r.rt == "Observation" {
        b["status"] = json!(r.status);
        b["code"] = json!({"text": "x"});
    } else {
        b["clinicalStatus"] = json!({"coding": [{"system": "http://terminology.hl7.org/CodeSystem/condition-clinical", "code": r.status}]});
        b["code"] = json!({"text": "x"});
    }
    b
}

async fn seed(base: &str) {
    let c = reqwest::Client::new();
    let put = |path: String, body: Value| {
        let c = c.clone();
        async move {
            let r = c.put(format!("{base}{path}")).bearer_auth(ADMIN_KEY).header("Content-Type", "application/fhir+json").body(body.to_string()).send().await.unwrap();
            let s = r.status();
            assert!(s.is_success(), "seed {path}: {s} {}", r.text().await.unwrap_or_default());
        }
    };
    for p in ["a", "b"] {
        put(format!("/Patient/{p}"), json!({"resourceType": "Patient", "id": p, "active": true})).await;
    }
    for r in DATA {
        put(format!("/{}/{}", r.rt, r.id), body(r)).await;
    }
}

// ---- the model --------------------------------------------------------------

/// Whether a token value (`code`, `system|code`, `system|`, `|code`) matches
/// one of the categories.
fn token_matches(value: &str, categories: &[(Option<&str>, &str)]) -> bool {
    categories.iter().any(|(system, code)| match value.split_once('|') {
        None => *code == value,
        Some(("", c)) => system.is_none() && *code == c,
        Some((s, "")) => *system == Some(s),
        Some((s, c)) => *system == Some(s) && *code == c,
    })
}

/// The ids of `rt` a token with these scopes (and this patient) reaches for a
/// read or a search, by the definition: each scope naming the type (or `*`,
/// without a query) with `r`/`s` is a term, (the patient's, if `patient/`)
/// AND (its query: `category` and `status` here); the terms joined by OR.
/// `None`: no scope names the type at all.
fn visible(scopes: &str, patient: Option<&str>, rt: &str) -> Option<BTreeSet<String>> {
    let mut any = false;
    let mut out = BTreeSet::new();
    for scope in scopes.split_whitespace() {
        let (base, query) = scope.split_once('?').map_or((scope, None), |(b, q)| (b, Some(q)));
        let (context, rest) = base.split_once('/').unwrap();
        let (ty, letters) = rest.split_once('.').unwrap();
        let reads = matches!(letters, "rs" | "read" | "*" | "cruds" | "r" | "s");
        if !reads || !(ty == rt || (ty == "*" && query.is_none())) {
            continue;
        }
        any = true;
        for r in DATA.iter().filter(|r| r.rt == rt) {
            let in_compartment = context != "patient" || patient == Some(r.patient);
            let in_query = query.is_none_or(|q| {
                q.split('&').all(|pair| match pair.split_once('=').unwrap() {
                    ("category", v) => token_matches(v, r.categories),
                    ("status", v) => r.status == v,
                    ("clinical-status", v) => r.status == v,
                    other => panic!("the model doesn't know {other:?}"),
                })
            });
            if in_compartment && in_query {
                out.insert(r.id.to_string());
            }
        }
    }
    any.then_some(out)
}

fn ids(scope: &[&str]) -> BTreeSet<String> {
    scope.iter().map(|s| s.to_string()).collect()
}

// ---- asking -----------------------------------------------------------------

async fn get(base: &str, token: &str, path: &str) -> (u16, Value) {
    let r = reqwest::Client::new().get(format!("{base}{path}")).bearer_auth(token).send().await.unwrap();
    let status = r.status().as_u16();
    (status, r.json().await.unwrap_or(Value::Null))
}

fn matches_of(bundle: &Value) -> BTreeSet<String> {
    bundle["entry"]
        .as_array()
        .map(|es| es.iter().filter(|e| e["search"]["mode"] == "match").filter_map(|e| e["resource"]["id"].as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

/// Everything a token is shown of `rt`, each way a search and a read tell
/// it, all of which must agree with `want`: the search (GET and POST), its
/// total, its count, its pages one by one, a batch's search entry, and a
/// read of each seeded resource and of its version (200 within, 404
/// without), alone and as a batch's entry.
async fn shown(base: &str, scopes: &str, patient: Option<&str>, rt: &str, want: &BTreeSet<String>) -> Vec<String> {
    let token = jwt(scopes, patient);
    let mut wrong = Vec::new();
    let mut differs = |what: &str, got: String| wrong.push(format!("[{scopes}] {rt} {what}: {got}, want {want:?}"));

    let (status, all) = get(base, &token, &format!("/{rt}?_count=500")).await;
    if status != 200 || &matches_of(&all) != want || all["total"].as_u64() != Some(want.len() as u64) {
        differs("search", format!("{status} {:?} total {}", matches_of(&all), all["total"]));
    }
    let r = reqwest::Client::new().post(format!("{base}/{rt}/_search")).bearer_auth(&token).header("Content-Type", "application/x-www-form-urlencoded").body("_count=500").send().await.unwrap();
    let posted: Value = r.json().await.unwrap_or(Value::Null);
    if &matches_of(&posted) != want {
        differs("POST _search", format!("{:?}", matches_of(&posted)));
    }
    let (_, count) = get(base, &token, &format!("/{rt}?_summary=count")).await;
    if count["total"].as_u64() != Some(want.len() as u64) {
        differs("_summary=count", count["total"].to_string());
    }
    // Pages of two, sorted: every match once, nothing else, and no page
    // after the last.
    let mut paged = BTreeSet::new();
    let mut next = Some(format!("/{rt}?_count=2&_sort=_id"));
    let mut pages = 0;
    while let Some(path) = next.take() {
        let (_, page) = get(base, &token, &path).await;
        let on_page = matches_of(&page);
        if on_page.len() > 2 || on_page.iter().any(|id| !paged.insert(id.clone())) {
            differs("pages", format!("page {pages} has {on_page:?}"));
        }
        pages += 1;
        next = page["link"].as_array().and_then(|l| l.iter().find(|l| l["relation"] == "next")).and_then(|l| l["url"].as_str()).map(|u| u[u.find(&format!("/{rt}?")).unwrap()..].to_string());
        if pages > 50 {
            break;
        }
    }
    if &paged != want || pages != want.len().div_ceil(2).max(1) {
        differs("pages", format!("{paged:?} in {pages} pages"));
    }
    // Each resource by itself, alone and in a batch with the search.
    let mut entries = vec![json!({"request": {"method": "GET", "url": format!("{rt}?_count=500")}})];
    let of_type: Vec<&Seeded> = DATA.iter().filter(|r| r.rt == rt).collect();
    for r in &of_type {
        let (status, _) = get(base, &token, &format!("/{rt}/{}", r.id)).await;
        let expected = if want.contains(r.id) { 200 } else { 404 };
        if status != expected {
            differs(&format!("read of {}", r.id), status.to_string());
        }
        let (status, _) = get(base, &token, &format!("/{rt}/{}/_history/1", r.id)).await;
        if status != expected {
            differs(&format!("read of version 1 of {}", r.id), status.to_string());
        }
        entries.push(json!({"request": {"method": "GET", "url": format!("{rt}/{}", r.id)}}));
    }
    let batch = reqwest::Client::new().post(base).bearer_auth(&token).header("Content-Type", "application/fhir+json")
        .body(json!({"resourceType": "Bundle", "type": "batch", "entry": entries}).to_string()).send().await.unwrap();
    let batch: Value = batch.json().await.unwrap_or(Value::Null);
    if &matches_of(&batch["entry"][0]["resource"]) != want {
        differs("a batch's search", format!("{:?}", matches_of(&batch["entry"][0]["resource"])));
    }
    for (i, r) in of_type.iter().enumerate() {
        let status = batch["entry"][i + 1]["response"]["status"].as_str().unwrap_or("");
        let expected = if want.contains(r.id) { "200" } else { "404" };
        if !status.starts_with(expected) {
            differs(&format!("a batch's read of {}", r.id), status.to_string());
        }
    }
    wrong
}

// ---- the tests --------------------------------------------------------------

/// The model, held by hand: what a few tokens reach, written out.
#[test]
fn the_model_says_what_the_definition_says() {
    let lab = format!("patient/Observation.rs?category={OBS}|laboratory");
    assert_eq!(visible(&lab, Some("a"), "Observation"), Some(ids(&["lab-a", "lab-a-amended", "both-a"])));
    assert_eq!(visible(&lab, None, "Observation"), Some(ids(&[])));
    assert_eq!(visible(&lab, Some("a"), "Condition"), None);
    // (this patient's AND laboratory) OR (vital signs, any patient): not the
    // compartment over both, and not everything because a user/ scope is there.
    let mixed = format!("{lab} user/Observation.rs?category={OBS}|vital-signs");
    assert_eq!(visible(&mixed, Some("a"), "Observation"), Some(ids(&["lab-a", "lab-a-amended", "both-a", "vital-a", "vital-b"])));
    // A bare code is the code in any system, or none.
    assert_eq!(
        visible("user/Observation.rs?category=laboratory", None, "Observation"),
        Some(ids(&["lab-a", "lab-a-amended", "both-a", "local-lab-a", "bare-lab-a", "lab-b"]))
    );
    assert_eq!(visible("user/Observation.rs?category=|laboratory", None, "Observation"), Some(ids(&["bare-lab-a"])));
    assert_eq!(visible(&format!("{lab}&status=final"), Some("a"), "Observation"), Some(ids(&["lab-a", "both-a"])));
    assert_eq!(visible("patient/*.rs", Some("b"), "Condition"), Some(ids(&["problem-b", "encounter-b", "concern-b"])));
}

/// US Core's granular scopes for Condition, each in `patient/`, `user/` and
/// `system/`: a search and a read show the Conditions of the category (the
/// patient's, for `patient/`) and no other.
///
/// requirement: us-core-scopes-158, us-core-scopes-159, us-core-scopes-160
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn us_core_s_condition_scopes_reach_their_category() {
    let server = start().await;
    seed(&server.base).await;
    let mut wrong = Vec::new();
    let mut checked = 0;
    for category in [format!("{US_COND}|health-concern"), format!("{COND}|encounter-diagnosis"), format!("{COND}|problem-list-item")] {
        for (context, patient) in [("patient", Some("a")), ("patient", Some("b")), ("user", None), ("system", None)] {
            let scopes = format!("{context}/Condition.rs?category={category}");
            let want = visible(&scopes, patient, "Condition").unwrap();
            // One Condition for a patient's token, both patients' otherwise.
            assert_eq!(want.len(), if patient.is_some() { 1 } else { 2 }, "{scopes}: {want:?}");
            wrong.extend(shown(&server.base, &scopes, patient, "Condition", &want).await);
            checked += 1;
        }
    }
    server.stop().await;
    assert!(wrong.is_empty(), "{} differences in {checked} tokens:\n{}", wrong.len(), wrong.join("\n"));
}

/// US Core's granular scopes for Observation (sdoh, social-history,
/// laboratory, survey, vital-signs), each in `patient/`, `user/` and
/// `system/`. Row 162 writes social-history's system with a typing error
/// (`http://terminology.hl7.org//CodeSystem-observation-category`); the
/// code system's URL is what the scope here carries.
///
/// requirement: us-core-scopes-161, us-core-scopes-162, us-core-scopes-163, us-core-scopes-164, us-core-scopes-165
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn us_core_s_observation_scopes_reach_their_category() {
    let server = start().await;
    seed(&server.base).await;
    let mut wrong = Vec::new();
    let mut checked = 0;
    for category in [
        format!("{US_OBS}|sdoh"),
        format!("{OBS}|social-history"),
        format!("{OBS}|laboratory"),
        format!("{OBS}|survey"),
        format!("{OBS}|vital-signs"),
    ] {
        for (context, patient) in [("patient", Some("a")), ("patient", Some("b")), ("user", None), ("system", None)] {
            let scopes = format!("{context}/Observation.rs?category={category}");
            let want = visible(&scopes, patient, "Observation").unwrap();
            assert!(!want.is_empty() && want.len() < 6, "{scopes}: {want:?}");
            wrong.extend(shown(&server.base, &scopes, patient, "Observation", &want).await);
            checked += 1;
        }
    }
    server.stop().await;
    assert!(wrong.is_empty(), "{} differences in {checked} tokens:\n{}", wrong.len(), wrong.join("\n"));
}

/// The granular scope syntax: a token's scopes are a union of terms, each
/// (the patient's, if `patient/`) AND (its query). Tokens of each shape:
/// one scope, two granular ones, a granular one beside a plain one of either
/// context, the forms of a token value, parameters joined by `&`, a scope
/// for another type beside it.
///
/// requirement: conformance-370
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scopes_with_queries_are_a_union_of_terms() {
    let server = start().await;
    seed(&server.base).await;
    let lab = format!("category={OBS}|laboratory");
    let vital = format!("category={OBS}|vital-signs");
    let tokens: Vec<(String, Option<&str>)> = vec![
        (format!("patient/Observation.rs?{lab}"), Some("a")),
        (format!("user/Observation.rs?{lab}"), None),
        // Two granular scopes of one context.
        (format!("patient/Observation.rs?{lab} patient/Observation.rs?{vital}"), Some("a")),
        // The patient's laboratory results, and anyone's vital signs.
        (format!("patient/Observation.rs?{lab} user/Observation.rs?{vital}"), Some("a")),
        // A plain patient/ scope beside a granular user/ one: all of the
        // patient's, and anyone's vital signs.
        (format!("patient/Observation.rs user/Observation.rs?{vital}"), Some("a")),
        // A plain user/ scope beside a granular one: everything.
        (format!("user/Observation.rs patient/Observation.rs?{lab}"), Some("a")),
        (format!("patient/*.rs user/Observation.rs?{vital}"), Some("b")),
        // A v1 scope beside a granular one.
        (format!("patient/Observation.read user/Observation.rs?{lab}"), Some("b")),
        // `r` and `s` each on its own: a query on one letter only.
        (format!("patient/Observation.r?{lab} patient/Observation.s?{lab}"), Some("a")),
        // The forms of a token value.
        ("user/Observation.rs?category=laboratory".to_string(), None),
        ("user/Observation.rs?category=|laboratory".to_string(), None),
        (format!("user/Observation.rs?category={OBS}|"), None),
        (format!("user/Observation.rs?category={LOCAL}|laboratory"), None),
        // A value no resource has: nothing, and not a refusal.
        (format!("user/Observation.rs?category={OBS}|imaging"), None),
        // Parameters joined by `&`.
        (format!("patient/Observation.rs?{lab}&status=final"), Some("a")),
        (format!("user/Observation.rs?status=amended&{lab}"), None),
        // Percent-encoded, as a token may carry it.
        ("user/Observation.rs?category=http%3A%2F%2Fterminology.hl7.org%2FCodeSystem%2Fobservation-category%7Claboratory".to_string(), None),
        // A granular scope of another type beside it changes nothing here.
        (format!("patient/Observation.rs?{lab} patient/Condition.rs?category={COND}|problem-list-item"), Some("a")),
        // A patient/ granular scope with no patient in the token, beside a
        // user/ one: the user/ term alone.
        (format!("patient/Observation.rs?{lab} user/Observation.rs?{vital}"), None),
    ];
    let mut wrong = Vec::new();
    let (mut some, mut narrowed) = (0, 0);
    for (scopes, patient) in &tokens {
        for rt in ["Observation", "Condition"] {
            // The model reads the scopes as written (the percent-encoded one decoded).
            let written = scopes.replace("%3A", ":").replace("%2F", "/").replace("%7C", "|");
            match visible(&written, *patient, rt) {
                Some(want) => {
                    some += usize::from(!want.is_empty());
                    narrowed += usize::from(want.len() < DATA.iter().filter(|r| r.rt == rt).count());
                    wrong.extend(shown(&server.base, scopes, *patient, rt, &want).await);
                }
                None => {
                    let (status, _) = get(&server.base, &jwt(scopes, *patient), &format!("/{rt}")).await;
                    if status != 403 {
                        wrong.push(format!("[{scopes}] {rt}: no scope names it, got {status}"));
                    }
                }
            }
        }
    }
    // A search's own criteria are ANDed with what the token reaches.
    let token = jwt(&format!("patient/Observation.rs?{lab} user/Observation.rs?{vital}"), Some("a"));
    for (query, want) in [
        ("status=final", ids(&["lab-a", "both-a", "vital-a", "vital-b"])),
        ("status=amended", ids(&["lab-a-amended"])),
        ("patient=b", ids(&["vital-b"])),
        ("_id=lab-b", ids(&[])),
        ("_id=lab-b,vital-b,none-a,lab-a", ids(&["vital-b", "lab-a"])),
        (&format!("category={OBS}|survey"), ids(&[])),
        (&format!("category={OBS}|laboratory"), ids(&["lab-a", "lab-a-amended", "both-a"])),
    ] {
        let (status, b) = get(&server.base, &token, &format!("/Observation?{query}")).await;
        if status != 200 || matches_of(&b) != want || b["total"].as_u64() != Some(want.len() as u64) {
            wrong.push(format!("Observation?{query}: {status} {:?} total {}, want {want:?}", matches_of(&b), b["total"]));
        }
    }
    server.stop().await;
    assert!(some >= 15 && narrowed >= 15, "{some} tokens see something, {narrowed} not everything");
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// Fail closed, and say so: a scope whose query is outside what is evaluated
/// (a modifier, several values, a parameter that is no token, a result
/// parameter, a chain, a wildcard type) grants nothing, and the 403 names
/// it. Beside a scope that is evaluated, it adds nothing to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_query_outside_what_is_evaluated_grants_nothing() {
    let server = start().await;
    seed(&server.base).await;
    let outside = [
        format!("user/Observation.rs?category:not={OBS}|laboratory"),
        "user/Observation.rs?category:missing=false".to_string(),
        format!("user/Observation.rs?category:in={OBS}"),
        "user/Observation.rs?category=laboratory,vital-signs".to_string(),
        "user/Observation.rs?category=".to_string(),
        "user/Observation.rs?".to_string(),
        "user/Observation.rs?category".to_string(),
        "user/Observation.rs?date=ge2020".to_string(),
        "user/Observation.rs?subject=Patient/a".to_string(),
        "user/Observation.rs?patient=a".to_string(),
        "user/Observation.rs?value-quantity=5".to_string(),
        "user/Observation.rs?no-such-parameter=x".to_string(),
        "user/Observation.rs?_id=lab-a".to_string(),
        "user/Observation.rs?_tag=x".to_string(),
        "user/Observation.rs?category=laboratory&_count=1".to_string(),
        "user/Observation.rs?category=laboratory&_sort=date".to_string(),
        "user/Observation.rs?category=laboratory&_include=Observation:subject".to_string(),
        "user/Observation.rs?category=laboratory&_summary=count".to_string(),
        "user/Observation.rs?category=laboratory&_total=none".to_string(),
        "user/Observation.rs?category=laboratory&_format=json".to_string(),
        "user/Observation.rs?subject:Patient.gender=male".to_string(),
        "user/Observation.rs?subject.gender=male".to_string(),
        "user/Observation.rs?_has:Provenance:target:agent=x".to_string(),
        "user/Observation.rs?%5Fcount=1&category=laboratory".to_string(),
        "user/Observation.rs?cat%65gory=laboratory".to_string(),
        // A wildcard with a query: a scope without a term for any type.
        "user/*.rs?category=laboratory".to_string(),
        "patient/*.rs?category=laboratory".to_string(),
    ];
    let mut wrong = Vec::new();
    for scope in &outside {
        let token = jwt(scope, Some("a"));
        for path in ["/Observation", "/Observation?_summary=count", "/Observation/lab-a", "/Observation/missing"] {
            let (status, body) = get(&server.base, &token, path).await;
            let said = body["issue"][0]["diagnostics"].as_str().unwrap_or("").to_string();
            if status != 403 || !said.contains(scope.as_str()) || !said.contains("grants nothing") {
                wrong.push(format!("[{scope}] GET {path}: {status} {said}"));
            }
        }
        // Beside a scope that is evaluated: that scope's reach, no more.
        let beside = format!("{scope} patient/Observation.rs?category={OBS}|vital-signs");
        let (status, b) = get(&server.base, &jwt(&beside, Some("a")), "/Observation").await;
        if status != 200 || matches_of(&b) != ids(&["vital-a", "both-a"]) {
            wrong.push(format!("[{beside}]: {status} {:?}", matches_of(&b)));
        }
    }
    // A patient/ granular scope without a patient in the token.
    let (status, body) = get(&server.base, &jwt(&format!("patient/Observation.rs?category={OBS}|laboratory"), None), "/Observation").await;
    if status != 403 || !body["issue"][0]["diagnostics"].as_str().unwrap_or("").contains("without patient context") {
        wrong.push(format!("no patient in the token: {status} {body}"));
    }
    server.stop().await;
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// Where a scope with a query grants nothing, and tells nothing of what is
/// outside the query: a write of any kind (the design's 12.6), an export;
/// and a chain or a `_has` through the narrowed type.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn elsewhere_a_scope_with_a_query_grants_nothing() {
    let server = start().await;
    seed(&server.base).await;
    let base = &server.base;
    let lab = format!("category={OBS}|laboratory");
    // Every letter, narrowed: nothing but `r` and `s` on a read and a search.
    let narrowed = format!("patient/Observation.cruds?{lab} patient/Patient.rs");
    let token = jwt(&narrowed, Some("a"));
    let c = reqwest::Client::new();
    let mut wrong = Vec::new();
    let lab_body = body(&DATA[0]);

    // Controls: the token reads and searches what it reaches, and a plain
    // scope does each thing refused below.
    assert_eq!(get(base, &token, "/Observation/lab-a").await.0, 200);
    let plain = jwt("patient/Observation.cruds patient/Patient.rs", Some("a"));

    // Not a read of the resource, of a version or of its history, of what
    // the scope does reach.
    for path in ["/Observation/$export", "/Observation/_history"] {
        let (status, body) = get(base, &token, path).await;
        let said = body["issue"][0]["diagnostics"].as_str().unwrap_or("").to_string();
        if status != 403 || !said.contains("grants nothing") {
            wrong.push(format!("GET {path}: {status} {said}"));
        }
    }
    // Writes, of what the scope's query matches: none.
    let send = |method: reqwest::Method, path: &str, body: Option<Value>, header: Option<(&'static str, String)>| {
        let mut req = c.request(method, format!("{base}{path}")).bearer_auth(&token);
        if let Some(b) = body {
            req = req.header("Content-Type", "application/fhir+json").body(b.to_string());
        }
        if let Some((k, v)) = header {
            req = req.header(k, v);
        }
        async move { req.send().await.unwrap().status().as_u16() }
    };
    let mut created = lab_body.clone();
    created.as_object_mut().unwrap().remove("id");
    let patch = json!([{"op": "replace", "path": "/status", "value": "amended"}]);
    for (what, status) in [
        ("create", send(reqwest::Method::POST, "/Observation", Some(created.clone()), None).await),
        ("conditional create", send(reqwest::Method::POST, "/Observation", Some(created.clone()), Some(("If-None-Exist", "_id=lab-a".into()))).await),
        ("update", send(reqwest::Method::PUT, "/Observation/lab-a", Some(lab_body.clone()), None).await),
        ("conditional update", send(reqwest::Method::PUT, "/Observation?_id=lab-a", Some(lab_body.clone()), None).await),
        ("patch", c.patch(format!("{base}/Observation/lab-a")).bearer_auth(&token).header("Content-Type", "application/json-patch+json").body(patch.to_string()).send().await.unwrap().status().as_u16()),
        ("delete", send(reqwest::Method::DELETE, "/Observation/lab-a", None, None).await),
        ("conditional delete", send(reqwest::Method::DELETE, "/Observation?_id=lab-a", None, None).await),
    ] {
        if status != 403 {
            wrong.push(format!("{what}: {status}"));
        }
    }
    for kind in ["batch", "transaction"] {
        for entry in [
            json!({"request": {"method": "PUT", "url": "Observation/lab-a"}, "resource": lab_body}),
            json!({"request": {"method": "POST", "url": "Observation"}, "resource": created}),
            json!({"request": {"method": "DELETE", "url": "Observation/lab-a"}}),
        ] {
            let status = send(reqwest::Method::POST, "/", Some(json!({"resourceType": "Bundle", "type": kind, "entry": [entry]})), None).await;
            if status != 403 {
                wrong.push(format!("a {kind}'s {}: {status}", entry["request"]["method"]));
            }
        }
    }
    // Nothing was written.
    let (_, still) = get(base, &jwt("system/*.rs", None), "/Observation?_count=500").await;
    let all: BTreeSet<String> = DATA.iter().filter(|r| r.rt == "Observation").map(|r| r.id.to_string()).collect();
    if matches_of(&still) != all || get(base, &jwt("system/*.rs", None), "/Observation/lab-a").await.1["status"] != "final" {
        wrong.push(format!("something was written: {:?}", matches_of(&still)));
    }

    // A `_has` or a chain through the narrowed type would tell of what is
    // outside the query (a's vital signs): refused.
    for path in [
        format!("/Patient?_has:Observation:subject:category={OBS}|vital-signs"),
        "/Patient?_has:Observation:patient:status=amended".to_string(),
    ] {
        let (status, body) = get(base, &token, &path).await;
        if status != 403 || !body["issue"][0]["diagnostics"].as_str().unwrap_or("").contains("through Observation") {
            wrong.push(format!("GET {path}: {status} {body}"));
        }
    }
    // The control: with a plain scope the same `_has` is answered.
    let (status, _) = get(base, &plain, &format!("/Patient?_has:Observation:subject:category={OBS}|vital-signs")).await;
    assert_eq!(status, 200, "control: _has with a plain scope");

    server.stop().await;
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// A version is judged by itself: a resource that left the scope's category
/// is no longer read or found, one that entered it is, and a deleted one is
/// Gone to the token that reached it and not there to one that didn't.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_scope_reaches_follows_the_resource_as_stored() {
    let server = start().await;
    seed(&server.base).await;
    let base = &server.base;
    let token = jwt(&format!("patient/Observation.rs?category={OBS}|laboratory"), Some("a"));
    let c = reqwest::Client::new();
    let put = |id: &'static str, categories: &'static [(Option<&'static str>, &'static str)], patient: &'static str| {
        let b = body(&seeded("Observation", id, patient, categories, "final"));
        let req = c.put(format!("{base}/Observation/{id}")).bearer_auth(ADMIN_KEY).header("Content-Type", "application/fhir+json").body(b.to_string());
        async move { assert!(req.send().await.unwrap().status().is_success()) }
    };
    let found = |b: &Value, id: &str| matches_of(b).contains(id);

    // lab-a becomes a vital sign: out of reach.
    put("lab-a", &[(Some(OBS), "vital-signs")], "a").await;
    assert_eq!(get(base, &token, "/Observation/lab-a").await.0, 404);
    assert!(!found(&get(base, &token, "/Observation").await.1, "lab-a"));
    // vital-a becomes a laboratory result: within.
    put("vital-a", &[(Some(OBS), "laboratory")], "a").await;
    assert_eq!(get(base, &token, "/Observation/vital-a").await.0, 200);
    assert!(found(&get(base, &token, "/Observation").await.1, "vital-a"));
    // Each version by itself: lab-a's first was a laboratory result and is
    // read still, its second is not; vital-a's the other way round.
    assert_eq!(get(base, &token, "/Observation/lab-a/_history/1").await.0, 200);
    assert_eq!(get(base, &token, "/Observation/lab-a/_history/2").await.0, 404);
    assert_eq!(get(base, &token, "/Observation/vital-a/_history/1").await.0, 404);
    assert_eq!(get(base, &token, "/Observation/vital-a/_history/2").await.0, 200);
    assert_eq!(get(base, &token, "/Observation/vital-a/_history/9").await.0, 404);
    // lab-b moves to patient a: within. both-a moves to b: out.
    put("lab-b", &[(Some(OBS), "laboratory")], "a").await;
    put("both-a", &[(Some(OBS), "laboratory")], "b").await;
    assert_eq!(get(base, &token, "/Observation/lab-b").await.0, 200);
    assert_eq!(get(base, &token, "/Observation/both-a").await.0, 404);
    let (_, b) = get(base, &token, "/Observation").await;
    assert_eq!(matches_of(&b), ids(&["lab-a-amended", "vital-a", "lab-b"]));
    assert_eq!(b["total"], 3);

    // Deleted: Gone when its last content was within reach, not there otherwise.
    for id in ["lab-a-amended", "survey-a", "lab-a"] {
        assert!(c.delete(format!("{base}/Observation/{id}")).bearer_auth(ADMIN_KEY).send().await.unwrap().status().is_success());
    }
    assert_eq!(get(base, &token, "/Observation/lab-a-amended").await.0, 410, "deleted, was a laboratory result of a's");
    assert_eq!(get(base, &token, "/Observation/survey-a").await.0, 404, "deleted, was a survey");
    assert_eq!(get(base, &token, "/Observation/lab-a").await.0, 404, "deleted, was a vital sign at the end");
    assert_eq!(get(base, &jwt("patient/Observation.rs", Some("a")), "/Observation/survey-a").await.0, 410, "control: a plain scope");
    // The record of a delete, as a version: Gone where its content was
    // within reach, not there otherwise.
    assert_eq!(get(base, &token, "/Observation/lab-a-amended/_history/2").await.0, 410);
    assert_eq!(get(base, &token, "/Observation/survey-a/_history/2").await.0, 404);
    server.stop().await;
}

/// An instance's history shows the versions within what the token reaches,
/// each judged by itself as a read of it is (the design's 6.1): by its
/// category for a scope with a query, by its patient for any `patient/`
/// scope. The versions outside are left out, of the entries and of the
/// total; what is said of the ones shown (created or updated) is still true
/// of the resource; and a resource with no version within reach is not there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_history_shows_the_versions_within_reach() {
    let server = start().await;
    seed(&server.base).await;
    let base = &server.base;
    let granular = jwt(&format!("patient/Observation.rs?category={OBS}|laboratory"), Some("a"));
    let plain_a = jwt("patient/Observation.rs", Some("a"));
    let plain_b = jwt("patient/Observation.rs", Some("b"));
    let c = reqwest::Client::new();
    let put = |categories: &'static [(Option<&'static str>, &'static str)], patient: &'static str| {
        let b = body(&seeded("Observation", "lab-a", patient, categories, "final"));
        let req = c.put(format!("{base}/Observation/lab-a")).bearer_auth(ADMIN_KEY).header("Content-Type", "application/fhir+json").body(b.to_string());
        async move { assert!(req.send().await.unwrap().status().is_success()) }
    };
    // lab-a: 1 a laboratory result of a's, 2 a vital sign of a's, 3 a
    // laboratory result of a's again, 4 a laboratory result of b's.
    put(&[(Some(OBS), "vital-signs")], "a").await;
    put(&[(Some(OBS), "laboratory")], "a").await;
    put(&[(Some(OBS), "laboratory")], "b").await;
    // (version, response.status) of each entry, newest first, and the total.
    let shown = |b: &Value| -> (Vec<(String, String)>, Value) {
        let entries = b["entry"].as_array().cloned().unwrap_or_default();
        let of = |e: &Value| {
            let etag = e["response"]["etag"].as_str().unwrap();
            (etag.trim_start_matches("W/\"").trim_end_matches('"').to_string(), e["response"]["status"].as_str().unwrap().to_string())
        };
        (entries.iter().map(of).collect(), b["total"].clone())
    };
    let v = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    let history = "/Observation/lab-a/_history";

    // Control: an operator sees the four, the first a create.
    let (status, b) = get(base, ADMIN_KEY, history).await;
    assert_eq!((status, shown(&b)), (200, (v(&[("4", "200"), ("3", "200"), ("2", "200"), ("1", "201")]), json!(4))));
    // The scope with a query: the two laboratory results of a's. The third
    // is an update though the version before it isn't shown.
    let (status, b) = get(base, &granular, history).await;
    assert_eq!((status, shown(&b)), (200, (v(&[("3", "200"), ("1", "201")]), json!(2))), "{b}");
    assert!(b["entry"].as_array().unwrap().iter().all(|e| e["resource"]["subject"]["reference"] == "Patient/a"
        && e["resource"]["category"][0]["coding"][0]["code"] == "laboratory"), "{b}");
    // A `patient/` scope without a query: the versions that were a's.
    let (status, b) = get(base, &plain_a, history).await;
    assert_eq!((status, shown(&b)), (200, (v(&[("3", "200"), ("2", "200"), ("1", "201")]), json!(3))), "{b}");
    // Patient b's: the one that is b's, an update and not a create.
    let (status, b) = get(base, &plain_b, history).await;
    assert_eq!((status, shown(&b)), (200, (v(&[("4", "200")]), json!(1))), "{b}");
    // Pages are of what is shown.
    let (status, b) = get(base, &granular, &format!("{history}?_count=1")).await;
    assert_eq!((status, shown(&b)), (200, (v(&[("3", "200")]), json!(2))), "{b}");
    let next = b["link"].as_array().unwrap().iter().find(|l| l["relation"] == "next").expect("a next page")["url"].as_str().unwrap().to_string();
    let (status, b) = get(base, &granular, &next[next.find("/Observation").unwrap()..]).await;
    assert_eq!((status, shown(&b)), (200, (v(&[("1", "201")]), json!(2))), "{b}");

    // Deleted while b's: the record of the delete is b's to see, not a's.
    assert!(c.delete(format!("{base}/Observation/lab-a")).bearer_auth(ADMIN_KEY).send().await.unwrap().status().is_success());
    let (_, b) = get(base, &plain_b, history).await;
    assert_eq!(shown(&b), (v(&[("5", "204"), ("4", "200")]), json!(2)), "{b}");
    let (_, b) = get(base, &granular, history).await;
    assert_eq!(shown(&b), (v(&[("3", "200"), ("1", "201")]), json!(2)), "{b}");

    // No version within reach: not there, as an id that doesn't exist, for
    // another patient's resource and for one outside the query.
    let (missing, said) = get(base, &granular, "/Observation/no-such/_history").await;
    assert_eq!(missing, 404);
    for id in ["lab-b", "survey-a"] {
        let (status, b) = get(base, &granular, &format!("/Observation/{id}/_history")).await;
        assert_eq!(status, 404, "{id}: {b}");
        assert_eq!(b["issue"][0]["code"], said["issue"][0]["code"], "{id}");
    }
    assert_eq!(get(base, &plain_a, "/Observation/survey-a/_history").await.0, 200, "control: a's survey, a plain scope");
    server.stop().await;
}

/// What comes with something else is held to the scopes as a read of it is:
/// the resources a search includes (`_include`, `_revinclude`) and those
/// `$everything` gathers, with its total and its pages.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_search_or_everything_brings_is_within_the_scopes() {
    let server = start().await;
    seed(&server.base).await;
    let base = &server.base;
    // A report of each patient's Observations, to include them from.
    for patient in ["a", "b"] {
        let results: Vec<Value> = DATA.iter().filter(|r| r.rt == "Observation" && r.patient == patient).map(|r| json!({"reference": format!("Observation/{}", r.id)})).collect();
        let report = json!({"resourceType": "DiagnosticReport", "id": format!("report-{patient}"), "status": "final", "code": {"text": "x"},
                            "subject": {"reference": format!("Patient/{patient}")}, "result": results});
        let r = reqwest::Client::new().put(format!("{base}/DiagnosticReport/report-{patient}")).bearer_auth(ADMIN_KEY)
            .header("Content-Type", "application/fhir+json").body(report.to_string()).send().await.unwrap();
        assert!(r.status().is_success());
    }
    let with = |b: &Value, rt: &str| -> BTreeSet<String> {
        b["entry"].as_array().map(|es| es.iter().filter(|e| e["resource"]["resourceType"] == rt).filter_map(|e| e["resource"]["id"].as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    let lab = format!("category={OBS}|laboratory");
    let vital = format!("category={OBS}|vital-signs");
    let tokens: Vec<(String, Option<&str>)> = vec![
        (format!("patient/Observation.rs?{lab}"), Some("a")),
        (format!("user/Observation.rs?{lab}"), None),
        (format!("patient/Observation.rs?{lab} user/Observation.rs?{vital}"), Some("a")),
        (format!("patient/Observation.r?{lab} patient/Observation.s"), Some("a")),
        ("patient/Observation.rs".to_string(), Some("a")),
        (format!("user/Observation.rs?{lab}&status=final"), None),
        // Nothing reached of the type: nothing comes.
        (format!("patient/Condition.rs?category={COND}|problem-list-item"), Some("a")),
    ];
    let mut wrong = Vec::new();
    let mut narrowed = 0;
    for (scopes, patient) in &tokens {
        // The model, for a read (`r`): what comes with something is read.
        let readable: String = scopes.split_whitespace().filter(|s| s.split('?').next().unwrap().rsplit('.').next().unwrap() != "s").collect::<Vec<_>>().join(" ");
        let reach = visible(&readable, *patient, "Observation").unwrap_or_default();
        let all = format!("{scopes} user/Patient.rs user/DiagnosticReport.rs");
        let token = jwt(&all, *patient);
        for p in ["a", "b"] {
            let of_patient: BTreeSet<String> = DATA.iter().filter(|r| r.rt == "Observation" && r.patient == p).map(|r| r.id.to_string()).collect();
            let want: BTreeSet<String> = reach.intersection(&of_patient).cloned().collect();
            narrowed += usize::from(!want.is_empty() && want.len() < of_patient.len());
            let (status, b) = get(base, &token, &format!("/Patient?_id={p}&_revinclude=Observation:subject&_count=500")).await;
            if status != 200 || with(&b, "Observation") != want {
                wrong.push(format!("[{scopes}] _revinclude for {p}: {status} {:?}, want {want:?}", with(&b, "Observation")));
            }
            let (status, b) = get(base, &token, &format!("/DiagnosticReport?_id=report-{p}&_include=DiagnosticReport:result")).await;
            if status != 200 || with(&b, "Observation") != want {
                wrong.push(format!("[{scopes}] _include for {p}: {status} {:?}, want {want:?}", with(&b, "Observation")));
            }
            // `$everything`: the Observations within reach, counted, and
            // paged with each once.
            let (status, b) = get(base, &token, &format!("/Patient/{p}/$everything?_count=500")).await;
            let others = b["entry"].as_array().map_or(0, |es| es.len()) - with(&b, "Observation").len();
            if status != 200 || with(&b, "Observation") != want || b["total"].as_u64() != Some((want.len() + others) as u64) {
                wrong.push(format!("[{scopes}] $everything of {p}: {status} {:?} total {}, want {want:?} and {others} others", with(&b, "Observation"), b["total"]));
            }
            let (mut paged, mut entries, mut offset) = (BTreeSet::new(), 0, 0);
            loop {
                let (_, page) = get(base, &token, &format!("/Patient/{p}/$everything?_count=3&_offset={offset}")).await;
                let n = page["entry"].as_array().map_or(0, |es| es.len());
                if n == 0 {
                    break;
                }
                entries += n;
                paged.extend(with(&page, "Observation"));
                offset += 3;
            }
            if paged != want || entries != want.len() + others {
                wrong.push(format!("[{scopes}] $everything of {p}, paged: {paged:?} in {entries} entries, want {want:?} and {others} others"));
            }
        }
    }
    server.stop().await;
    assert!(narrowed >= 6, "{narrowed} cases where a scope's query leaves some of a patient's Observations out");
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// The match of a conditional interaction is a search as the caller: with a
/// search scope narrowed by a query, what the query leaves out is not found
/// (as another patient's resource isn't), alone and in a transaction. The
/// write itself takes a scope without a query.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conditional_interaction_matches_within_the_scopes() {
    let server = start().await;
    seed(&server.base).await;
    let base = &server.base;
    let c = reqwest::Client::new();
    // Writes everything of Observation; searches only laboratory results.
    let token = jwt(&format!("user/Observation.cud user/Observation.s?category={OBS}|laboratory"), None);
    let admin = jwt("system/*.rs", None);
    let new = json!({"resourceType": "Observation", "status": "final", "code": {"text": "new"}, "subject": {"reference": "Patient/a"}});
    let create = |criteria: &'static str| {
        let req = c.post(format!("{base}/Observation")).bearer_auth(&token).header("Content-Type", "application/fhir+json").header("If-None-Exist", criteria).body(new.to_string());
        async move {
            let r = req.send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    // A laboratory result is found; a vital sign isn't, and a new resource is made.
    let (status, b) = create("_id=lab-a").await;
    assert_eq!((status, &b["id"]), (200, &json!("lab-a")), "{b}");
    let (status, b) = create("_id=vital-a").await;
    assert_eq!(status, 201, "outside the query: no match, so a create: {b}");
    assert_ne!(b["id"], "vital-a");
    // Several laboratory results: 412. Only vital signs of that status: none.
    assert_eq!(create("status=final").await.0, 412);
    // In a transaction, as alone.
    for (criteria, expected) in [("_id=lab-b", "200"), ("_id=vital-b", "201")] {
        let bundle = json!({"resourceType": "Bundle", "type": "transaction", "entry": [
            {"request": {"method": "POST", "url": "Observation", "ifNoneExist": criteria}, "resource": new}]});
        let r = c.post(base).bearer_auth(&token).header("Content-Type", "application/fhir+json").body(bundle.to_string()).send().await.unwrap();
        let b: Value = r.json().await.unwrap();
        assert!(b["entry"][0]["response"]["status"].as_str().unwrap_or("").starts_with(expected), "{criteria}: {b}");
    }
    // A conditional delete: what the query leaves out is not there to delete.
    let delete = |criteria: &'static str| {
        let req = c.delete(format!("{base}/Observation?{criteria}")).bearer_auth(&token);
        async move { req.send().await.unwrap().status().as_u16() }
    };
    let no_match = delete("_id=no-such-id").await;
    assert_eq!(delete("_id=vital-a").await, no_match, "as a match of nothing");
    assert_eq!(get(base, &admin, "/Observation/vital-a").await.0, 200, "still there");
    assert!(delete("_id=lab-a-amended").await < 300);
    assert_eq!(get(base, &admin, "/Observation/lab-a-amended").await.0, 410);
    // A conditional update: outside the query nothing matches (so it would
    // create); within, the match is replaced.
    let put = |criteria: &'static str, body: Value| {
        let req = c.put(format!("{base}/Observation?{criteria}")).bearer_auth(&token).header("Content-Type", "application/fhir+json").body(body.to_string());
        async move { req.send().await.unwrap().status().as_u16() }
    };
    assert_eq!(put("_id=survey-a", new.clone()).await, 201);
    assert_eq!(get(base, &admin, "/Observation/survey-a").await.1["code"]["text"], "x", "survey-a is as it was");
    let mut replaced = body(&DATA[0]);
    replaced["code"] = json!({"text": "replaced"});
    assert_eq!(put("_id=lab-a", replaced).await, 200);
    assert_eq!(get(base, &admin, "/Observation/lab-a").await.1["code"]["text"], "replaced");
    // A conditional reference: resolved within the query, not outside it.
    let referring = |criteria: &str| json!({"resourceType": "Observation", "status": "final", "code": {"text": "panel"}, "hasMember": [{"reference": format!("Observation?{criteria}")}]});
    let post = |b: Value| {
        let req = c.post(format!("{base}/Observation")).bearer_auth(&token).header("Content-Type", "application/fhir+json").body(b.to_string());
        async move {
            let r = req.send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let (status, b) = post(referring("_id=lab-b")).await;
    assert_eq!((status, &b["hasMember"][0]["reference"]), (201, &json!("Observation/lab-b")), "{b}");
    let (status, b) = post(referring("_id=vital-b")).await;
    assert_eq!(status, 412, "a reference to what the query leaves out finds nothing: {b}");
    // With no search scope for the type at all: refused, naming the scope.
    let no_search = jwt(&format!("user/Observation.cud user/Observation.s?category:not={OBS}|laboratory"), None);
    let r = c.post(format!("{base}/Observation")).bearer_auth(&no_search).header("Content-Type", "application/fhir+json").header("If-None-Exist", "_id=lab-b").body(new.to_string()).send().await.unwrap();
    assert_eq!(r.status(), 403);
    server.stop().await;
}

