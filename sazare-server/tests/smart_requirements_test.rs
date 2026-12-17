//! What SMART App Launch requires of a server and today's code already meets
//! (design/smart-authorization.md, milestone B): Backend Services, a client
//! authenticated by its signed assertion, and the resource server's part of
//! both. Each test says which rows of ci/smart_requirements.tsv it holds
//! (`requirement:`), and the table's check reads that and the test run's
//! results (ci/smart_requirements.py): these rows are in the ratchet before
//! the token endpoint moves into its own crate.

use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use sazare_core::validation::{ProfileRegistry, TerminologyRegistry};
use sazare_core::{CompartmentDef, SearchParamRegistry};
use sazare_server::{build_router, config::ServerConfig, AppState};
use sazare_store::{AuditLog, SearchIndex, SqliteStore};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::Mutex;

const RS384_PEM: &str = include_str!("fixtures/smart_client_rs384.pem");
const RS384_JWK: &str = r#"{"kty":"RSA","alg":"RS384","use":"sig","kid":"rs384-1","n":"2vD05j6ZZjXPw-Z8lc_6xFwfpFGKOjt3d6I-bGNCccA-yQGGe902YMY-1ZAwuKfxr6Ya_TdDHCTY3h0PGDuAYYyzkyiqllcqaRmS58xhanlUaDIDwQhXX7yr3eC-tOQSqdiYvsrkMxtIIGYXpXee-wfgZYJ9BHQRY_rLPfgUV_6GM7gg3Zl7SxZwpAXBF9Lcp2HCXyCiLDfZ33m15MkSKAqw0lwc6YpL6GJ9wBmcPzaWBzcYos1iU82X34bnVNPvryWNNNHHmc4-XmUj4npsNmqeXEuLetqyTDZsVA1V6CLTT0MhEPymW7FQin2qpglu96xTi3z94AjFrSPAtyzNvQ","e":"AQAB"}"#;
const ES384_PEM: &str = include_str!("fixtures/smart_client_es384.pem");
const ES384_JWK: &str = r#"{"kty":"EC","crv":"P-384","use":"sig","kid":"es384-1","x":"r4-nChV_f45qrceprdYaqB7h0TVyACPIKLxCgprXwvJ4RXrxy_X6ge1PGzxx_NEy","y":"lOffMoO9-uE_bFJNQxh58huqRErZaTtbJNsdDi1hi9mrELbBYa0oY21f1PNMM-eK"}"#;
/// A P-384 key registered with nobody.
const OTHER_ES384_PEM: &str = include_str!("fixtures/test-ec384-key.pem");

const SECRET: &str = "smart-requirements-test-secret-0123456789";
const ISSUER: &str = "https://sazare.test";
const AUDIENCE: &str = "https://sazare.test/fhir";
const TOKEN_ENDPOINT: &str = "https://sazare.test/token";
const ASSERTION_TYPE: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// A server with `auth.smart` and these clients (`client_id`, how its keys are
/// registered as YAML, the scopes it may be granted), started long enough ago
/// that no assertion could be from before.
async fn start(clients: &[(&str, String, &[&str])]) -> (String, TempDir) {
    start_at(clients, now() - 3600).await
}

/// The same, having started at `started` (seconds since the epoch).
async fn start_at(clients: &[(&str, String, &[&str])], started: u64) -> (String, TempDir) {
    start_with(clients, started, "").await
}

/// The same, with more of `auth.smart`'s settings (YAML lines, each ending
/// in a newline and indented as `token_endpoint` is).
async fn start_with(clients: &[(&str, String, &[&str])], started: u64, settings: &str) -> (String, TempDir) {
    let dir = TempDir::new().unwrap();
    let mut yaml = format!(
        "auth:\n  enabled: true\n  jwt:\n    issuer: \"{ISSUER}\"\n    audience: \"{AUDIENCE}\"\n    secret: \"{SECRET}\"\n  \
         smart:\n    token_endpoint: \"{TOKEN_ENDPOINT}\"\n{settings}    backend_clients:\n"
    );
    for (id, keys, scopes) in clients {
        yaml += &format!("      - client_id: \"{id}\"\n        {keys}\n        allowed_scopes: {}\n", json!(scopes));
    }
    let config: ServerConfig = sazare_server::config::read_yaml(&yaml).unwrap();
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
        app_names: Vec::new(),
        ws_registry: Arc::new(sazare_server::websocket::WsRegistry::new()),
        webhook: Arc::new(sazare_server::webhook::WebhookManager::new(Default::default())),
        export_jobs: Arc::new(sazare_server::bulk_export::ExportJobs::new()),
        seen_jti: sazare_server::smart::SeenAssertions::started_at(started),
        authorization: Default::default(),
        resource_locks: Default::default(),
        unindexed: Default::default(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_router(state);
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap() });
    (format!("http://{addr}"), dir)
}

fn inline(jwk: &str) -> String {
    format!("jwks: {{\"keys\": [{jwk}]}}")
}

/// One client, `app`, with the RS384 key registered inline.
async fn start_one(scopes: &[&str]) -> (String, TempDir) {
    start(&[("app", inline(RS384_JWK), scopes)]).await
}

static JTI: AtomicUsize = AtomicUsize::new(0);

/// What a correct assertion of `client` claims, each with a `jti` of its own.
fn claims(client: &str) -> Value {
    json!({"iss": client, "sub": client, "aud": TOKEN_ENDPOINT, "exp": now() + 120,
           "jti": format!("jti-{}-{}", std::process::id(), JTI.fetch_add(1, Ordering::SeqCst))})
}

fn rs384(claims: &Value) -> String {
    let mut header = Header::new(Algorithm::RS384);
    header.kid = Some("rs384-1".into());
    encode(&header, claims, &EncodingKey::from_rsa_pem(RS384_PEM.as_bytes()).unwrap()).unwrap()
}

fn es384(claims: &Value, pem: &str) -> String {
    let mut header = Header::new(Algorithm::ES384);
    header.kid = Some("es384-1".into());
    encode(&header, claims, &EncodingKey::from_ec_pem(pem.as_bytes()).unwrap()).unwrap()
}

/// `POST /token` with this assertion: the status, the body, the Content-Type.
async fn ask(base: &str, form: &[(&str, &str)]) -> (u16, Value, String) {
    let resp = reqwest::Client::new().post(format!("{base}/token")).form(form).send().await.unwrap();
    let status = resp.status().as_u16();
    let content_type = resp.headers().get("content-type").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    (status, resp.json().await.unwrap_or(Value::Null), content_type)
}

async fn token_for(base: &str, assertion: &str, scope: &str) -> (u16, Value) {
    let (status, body, _) = ask(base, &[("grant_type", "client_credentials"), ("client_assertion_type", ASSERTION_TYPE),
        ("client_assertion", assertion), ("scope", scope)]).await;
    (status, body)
}

async fn status(base: &str, method: reqwest::Method, path: &str, token: &str, body: Option<Value>) -> u16 {
    let mut req = reqwest::Client::new().request(method, format!("{base}{path}")).bearer_auth(token);
    if let Some(body) = body {
        req = req.header("content-type", "application/fhir+json").body(body.to_string());
    }
    req.send().await.unwrap().status().as_u16()
}

/// An access token as this server signs them, made here to choose its times.
fn access_token(scope: &str, exp: u64, aud: &str) -> String {
    let claims = json!({"iss": ISSUER, "sub": "app", "aud": aud, "scope": scope, "iat": exp.saturating_sub(300), "exp": exp});
    encode(&Header::new(Algorithm::HS256), &claims, &EncodingKey::from_secret(SECRET.as_bytes())).unwrap()
}

/// The resource server takes a token until it expires and not after, whatever
/// issued it. The time is compared with a leeway (60 s,
/// `auth::JWT_LEEWAY_SECS`) for clocks that differ, so the token refused here
/// expired longer ago than that; and one for another server (`aud`) is refused
/// while it is in time.
///
/// requirement: backend-services-265, app-launch-77, app-launch-94
#[tokio::test]
async fn an_access_token_is_refused_once_expired() {
    let (base, _dir) = start_one(&["system/*.read"]).await;
    let in_time = access_token("system/*.read", now() + 300, AUDIENCE);
    assert_eq!(status(&base, reqwest::Method::GET, "/Patient", &in_time, None).await, 200);
    let expired = access_token("system/*.read", now() - 61 - 5, AUDIENCE);
    assert_eq!(status(&base, reqwest::Method::GET, "/Patient", &expired, None).await, 401);
    // The one this server issued carries the time it said (`expires_in`).
    let (code, body) = token_for(&base, &rs384(&claims("app")), "system/*.read").await;
    assert_eq!(code, 200, "{body}");
    let issued = body["access_token"].as_str().unwrap();
    let payload: Value = serde_json::from_slice(
        &base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, issued.split('.').nth(1).unwrap()).unwrap(),
    )
    .unwrap();
    let life = payload["exp"].as_u64().unwrap() - payload["iat"].as_u64().unwrap();
    assert_eq!(json!(life), body["expires_in"], "{payload}");
    assert!(payload["exp"].as_u64().unwrap() <= now() + life, "{payload}");
    // In time, for another server: refused.
    let elsewhere = access_token("system/*.read", now() + 300, "https://elsewhere.test/fhir");
    assert_eq!(status(&base, reqwest::Method::GET, "/Patient", &elsewhere, None).await, 401);
}

/// A token reaches what its scope covers: the type, and the interaction.
///
/// requirement: backend-services-266
#[tokio::test]
async fn an_access_token_reaches_only_what_its_scope_covers() {
    let (base, _dir) = start_one(&["system/Patient.read", "system/Observation.read"]).await;
    let (code, body) = token_for(&base, &rs384(&claims("app")), "system/Patient.read").await;
    assert_eq!(code, 200, "{body}");
    let token = body["access_token"].as_str().unwrap();
    let patient = json!({"resourceType": "Patient"});
    for (method, path, body, want) in [
        (reqwest::Method::GET, "/Patient", None, 200),
        (reqwest::Method::GET, "/Patient/nobody", None, 404),
        (reqwest::Method::GET, "/Observation", None, 403),
        (reqwest::Method::GET, "/Observation/nothing", None, 403),
        (reqwest::Method::GET, "/Encounter", None, 403),
        (reqwest::Method::POST, "/Patient", Some(patient.clone()), 403),
        (reqwest::Method::PUT, "/Patient/p1", Some(json!({"resourceType": "Patient", "id": "p1"})), 403),
        (reqwest::Method::DELETE, "/Patient/p1", None, 403),
    ] {
        assert_eq!(status(&base, method.clone(), path, token, body).await, want, "{method} {path}");
    }
}

/// The grant is the scopes asked for that the client is registered for: fewer
/// than registered when fewer are asked, fewer than asked when some aren't
/// registered (the response's `scope` says which), and no token when none is.
///
/// requirement: backend-services-241, backend-services-250, backend-services-259
#[tokio::test]
async fn the_grant_is_what_was_asked_within_what_the_client_may_have() {
    let (base, _dir) = start_one(&["system/Patient.read", "system/Observation.read"]).await;
    // Asked for less than registered: the token has no more than asked.
    let (code, body) = token_for(&base, &rs384(&claims("app")), "system/Observation.read").await;
    assert_eq!((code, &body["scope"]), (200, &json!("system/Observation.read")), "{body}");
    let token = body["access_token"].as_str().unwrap();
    assert_eq!(status(&base, reqwest::Method::GET, "/Observation", token, None).await, 200);
    assert_eq!(status(&base, reqwest::Method::GET, "/Patient", token, None).await, 403);
    // Asked for more than registered: what is registered of it, and the
    // response says so.
    let asked = "system/Patient.read system/Encounter.read system/*.write";
    let (code, body) = token_for(&base, &rs384(&claims("app")), asked).await;
    assert_eq!((code, &body["scope"]), (200, &json!("system/Patient.read")), "{body}");
    let token = body["access_token"].as_str().unwrap();
    assert_eq!(status(&base, reqwest::Method::GET, "/Patient", token, None).await, 200);
    assert_eq!(status(&base, reqwest::Method::GET, "/Encounter", token, None).await, 403);
    assert_eq!(status(&base, reqwest::Method::POST, "/Patient", token, Some(json!({"resourceType": "Patient"}))).await, 403);
    // Nothing of what is asked is registered: no token.
    let (code, body) = token_for(&base, &rs384(&claims("app")), "system/*.write system/Encounter.read").await;
    assert_eq!((code, &body["error"]), (400, &json!("invalid_scope")), "{body}");
    assert!(body.get("access_token").is_none(), "{body}");
}

/// The response to a valid request: the four parameters, each what it says.
///
/// requirement: backend-services-253, backend-services-254, backend-services-255, backend-services-256, backend-services-258
#[tokio::test]
async fn a_token_response_has_the_token_its_type_its_life_and_its_scope() {
    let (base, _dir) = start_one(&["system/Patient.read"]).await;
    let before = now();
    let (code, body, content_type) = ask(&base, &[("grant_type", "client_credentials"), ("client_assertion_type", ASSERTION_TYPE),
        ("client_assertion", &rs384(&claims("app"))), ("scope", "system/Patient.read")]).await;
    assert_eq!(code, 200, "{body}");
    assert!(content_type.starts_with("application/json"), "{content_type}");
    let mut keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["access_token", "expires_in", "scope", "token_type"]);
    // "Fixed value: bearer" (RFC 6749 compares it without case).
    assert_eq!(body["token_type"].as_str().unwrap().to_lowercase(), "bearer");
    assert_eq!(body["scope"], "system/Patient.read");
    // `expires_in` is the token's own life, in seconds, as a number.
    let token = body["access_token"].as_str().unwrap();
    let payload: Value = serde_json::from_slice(
        &base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, token.split('.').nth(1).unwrap()).unwrap(),
    )
    .unwrap();
    let life = body["expires_in"].as_u64().expect("a number of seconds");
    assert_eq!(life, 300, "the default");
    let exp = payload["exp"].as_u64().unwrap();
    assert!(exp >= before + life && exp <= now() + life, "{payload}");
    assert_eq!(payload["scope"], body["scope"]);
    // And the token is one the resource server takes.
    assert_eq!(status(&base, reqwest::Method::GET, "/Patient", token, None).await, 200);

    // A life configured is the one said, and the token's.
    let (base, _dir) = start_with(&[("app", inline(RS384_JWK), &["system/Patient.read"])], now() - 3600, "    token_ttl_secs: 120\n").await;
    let before = now();
    let (code, body, _) = ask(&base, &[("grant_type", "client_credentials"), ("client_assertion_type", ASSERTION_TYPE),
        ("client_assertion", &rs384(&claims("app"))), ("scope", "system/Patient.read")]).await;
    assert_eq!((code, body["expires_in"].as_u64()), (200, Some(120)), "{body}");
    let payload: Value = serde_json::from_slice(
        &base64::Engine::decode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            body["access_token"].as_str().unwrap().split('.').nth(1).unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let exp = payload["exp"].as_u64().unwrap();
    assert!(exp >= before + 120 && exp <= now() + 120, "{payload}");
}

/// What goes wrong is answered as RFC 6749 section 5.2 says: 400 (or 401), a
/// JSON body, `error` one of its codes; and `invalid_client` whenever it is
/// the client's authentication that failed.
///
/// requirement: backend-services-251, client-confidential-asymmetric-340
#[tokio::test]
async fn what_the_token_endpoint_refuses_it_refuses_as_oauth_says() {
    let (base, _dir) = start_one(&["system/Patient.read"]).await;
    let good = || rs384(&claims("app"));
    let mut forged = claims("app");
    forged["sub"] = json!("another");
    let cases = vec![
        ("another grant type", vec![("grant_type", "password".to_string()), ("client_assertion_type", ASSERTION_TYPE.to_string()), ("client_assertion", good())], "unsupported_grant_type"),
        ("no scope the client may have", vec![("grant_type", "client_credentials".to_string()), ("client_assertion_type", ASSERTION_TYPE.to_string()), ("client_assertion", good()), ("scope", "system/*.write".to_string())], "invalid_scope"),
        ("no assertion", vec![("grant_type", "client_credentials".to_string()), ("client_assertion_type", ASSERTION_TYPE.to_string())], "invalid_client"),
        ("another assertion type", vec![("grant_type", "client_credentials".to_string()), ("client_assertion_type", "urn:ietf:params:oauth:client-assertion-type:saml2-bearer".to_string()), ("client_assertion", good())], "invalid_client"),
        ("not a JWT", vec![("grant_type", "client_credentials".to_string()), ("client_assertion_type", ASSERTION_TYPE.to_string()), ("client_assertion", "not.a.jwt".to_string())], "invalid_client"),
        ("an assertion whose sub is another's", vec![("grant_type", "client_credentials".to_string()), ("client_assertion_type", ASSERTION_TYPE.to_string()), ("client_assertion", rs384(&forged))], "invalid_client"),
    ];
    for (what, form, error) in cases {
        let form: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let (code, body, content_type) = ask(&base, &form).await;
        assert!(code == 400 || (code == 401 && error == "invalid_client"), "{what}: {code} {body}");
        assert!(content_type.starts_with("application/json"), "{what}: {content_type}");
        assert_eq!(body["error"], error, "{what}: {body}");
        assert!(body.get("access_token").is_none(), "{what}: {body}");
    }
}

/// RFC 7523 section 3, on a client's assertion: signed by the client's
/// registered key, `iss` a registered client and `sub` the same, `aud` this
/// token endpoint, `exp` there and not past. Each refused case differs from
/// the accepted one in that alone.
///
/// requirement: client-confidential-asymmetric-335, client-confidential-asymmetric-337, backend-services-249
#[tokio::test]
async fn a_client_assertion_is_taken_only_as_rfc_7523_says() {
    let (base, _dir) = start(&[
        ("app", inline(RS384_JWK), &["system/Patient.read"]),
        ("ec-app", inline(ES384_JWK), &["system/Patient.read"]),
    ])
    .await;
    let scope = "system/Patient.read";
    let (code, body) = token_for(&base, &rs384(&claims("app")), scope).await;
    assert_eq!(code, 200, "{body}");
    let (code, body) = token_for(&base, &es384(&claims("ec-app"), ES384_PEM), scope).await;
    assert_eq!(code, 200, "{body}");

    let change = |key: &str, value: Option<Value>| {
        let mut c = claims("app");
        match value {
            Some(v) => c[key] = v,
            None => {
                c.as_object_mut().unwrap().remove(key);
            }
        }
        rs384(&c)
    };
    // The signature: another key of the same kind and `kid`; and a signed
    // assertion with its claims changed after.
    let signed = rs384(&claims("app"));
    let parts: Vec<&str> = signed.split('.').collect();
    let mut other = claims("app");
    other["jti"] = json!("changed-after-signing");
    let payload = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, other.to_string());
    let refused = [
        ("signed by a key not registered", es384(&claims("ec-app"), OTHER_ES384_PEM)),
        ("changed after it was signed", format!("{}.{}.{}", parts[0], payload, parts[2])),
        ("no signature", format!("{}.{}.", parts[0], parts[1])),
        ("a client not registered", change("iss", Some(json!("nobody")))),
        ("another client's key", es384(&claims("app"), ES384_PEM)),
        ("iss of one client, sub of another", change("sub", Some(json!("ec-app")))),
        ("no sub", change("sub", None)),
        ("no iss", change("iss", None)),
        ("another server's token endpoint", change("aud", Some(json!("https://elsewhere.test/token")))),
        ("this server's FHIR endpoint as aud", change("aud", Some(json!(AUDIENCE)))),
        ("no aud", change("aud", None)),
        ("no exp", change("exp", None)),
        ("expired", change("exp", Some(json!(now() - 61 - 5)))),
    ];
    for (what, assertion) in refused {
        let (code, body) = token_for(&base, &assertion, scope).await;
        assert!(code == 400 || code == 401, "{what}: {code} {body}");
        assert_eq!(body["error"], "invalid_client", "{what}: {body}");
        assert!(body.get("access_token").is_none(), "{what}: {body}");
    }
}

/// An assertion is taken once. The memory of those taken doesn't outlive the
/// process, so after a start the server refuses every assertion it could have
/// taken before it (one expiring within five minutes of the start, the
/// longest an assertion may live), and says when one made the same way will
/// be taken.
///
/// requirement: client-confidential-asymmetric-336
#[tokio::test]
async fn an_assertion_is_taken_once_also_across_a_restart() {
    let clients: [(&str, String, &[&str]); 2] =
        [("app", inline(RS384_JWK), &["system/Patient.read"]), ("ec-app", inline(ES384_JWK), &["system/Patient.read"])];
    let scope = "system/Patient.read";
    // Shown twice: taken once.
    let (before, _dir) = start(&clients).await;
    let shown = rs384(&claims("app"));
    let (code, body) = token_for(&before, &shown, scope).await;
    assert_eq!(code, 200, "{body}");
    let (code, body) = token_for(&before, &shown, scope).await;
    assert_eq!((code, &body["error"]), (400, &json!("invalid_client")), "{body}");
    assert!(body["error_description"].as_str().unwrap().contains("already been used"), "{body}");
    // A `jti` is one client's: another client's assertion with the same one
    // is refused as well (stricter than asked, and no way to use up a `jti`
    // of someone else's: the assertion is verified first).
    let mut same = claims("ec-app");
    same["jti"] = serde_json::from_slice::<Value>(
        &base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, shown.split('.').nth(1).unwrap()).unwrap(),
    )
    .unwrap()["jti"]
        .clone();
    let (code, body) = token_for(&before, &es384(&same, ES384_PEM), scope).await;
    assert_eq!((code, &body["error"]), (400, &json!("invalid_client")), "{body}");

    // Taken before a restart, shown again after it. The second server is the
    // first one started again: the same clients, an empty memory.
    let taken = rs384(&claims("app"));
    let (code, body) = token_for(&before, &taken, scope).await;
    assert_eq!(code, 200, "{body}");
    let started = now() - 10;
    let (after, _dir2) = start_at(&clients, started).await;
    let resp = reqwest::Client::new()
        .post(format!("{after}/token"))
        .form(&[("grant_type", "client_credentials"), ("client_assertion_type", ASSERTION_TYPE), ("client_assertion", &taken), ("scope", scope)])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    // `claims` expire 120 s from now: 180 s short of five minutes after the
    // start 10 s ago, less those 10 s, and a second.
    let wait: u64 = resp.headers()["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((169..=172).contains(&wait), "{wait}");
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "invalid_client", "{body}");
    // A new one that expires as soon is refused too (the server can't tell
    // them apart), up to the last second it could be from before; one
    // expiring after that is taken, and only once.
    let expiring = |at: u64| {
        let mut c = claims("app");
        c["exp"] = json!(at);
        rs384(&c)
    };
    let (code, body) = token_for(&after, &expiring(started + 300), scope).await;
    assert_eq!((code, &body["error"]), (400, &json!("invalid_client")), "{body}");
    let later = expiring(started + 301);
    let (code, body) = token_for(&after, &later, scope).await;
    assert_eq!(code, 200, "{body}");
    let (code, body) = token_for(&after, &later, scope).await;
    assert_eq!((code, &body["error"]), (400, &json!("invalid_client")), "{body}");
    assert!(body["error_description"].as_str().unwrap().contains("already been used"), "{body}");
}

/// A client's keys are registered as a JWK Set or as the URL of one, which
/// the server fetches with a GET; and an assertion signed with RS384 or with
/// ES384 is verified (SMART asks for at least one of the two).
///
/// requirement: client-confidential-asymmetric-296, client-confidential-asymmetric-297, client-confidential-asymmetric-310, client-confidential-asymmetric-339
#[tokio::test]
async fn keys_registered_directly_or_by_url_verify_rs384_and_es384() {
    // A JWKS of the client's, counting how it is asked for.
    let gets = Arc::new(AtomicUsize::new(0));
    let others = Arc::new(AtomicUsize::new(0));
    let (g, o) = (gets.clone(), others.clone());
    let jwks: Value = serde_json::from_str(&format!("{{\"keys\": [{ES384_JWK}]}}")).unwrap();
    let app = axum::Router::new().route(
        "/jwks.json",
        axum::routing::any(move |method: axum::http::Method| {
            let (g, o, jwks) = (g.clone(), o.clone(), jwks.clone());
            async move {
                if method == axum::http::Method::GET { g.fetch_add(1, Ordering::SeqCst) } else { o.fetch_add(1, Ordering::SeqCst) };
                axum::Json(jwks)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let jwks_url = format!("http://{}/jwks.json", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (base, _dir) = start(&[
        ("direct", inline(RS384_JWK), &["system/Patient.read"]),
        ("by-url", format!("jwks_url: \"{jwks_url}\""), &["system/Patient.read"]),
    ])
    .await;
    assert_eq!(gets.load(Ordering::SeqCst), 0, "not fetched before a client asks");
    let (code, body) = token_for(&base, &rs384(&claims("direct")), "system/Patient.read").await;
    assert_eq!(code, 200, "registered directly, RS384: {body}");
    let (code, body) = token_for(&base, &es384(&claims("by-url"), ES384_PEM), "system/Patient.read").await;
    assert_eq!(code, 200, "registered by URL, ES384: {body}");
    assert_eq!((gets.load(Ordering::SeqCst), others.load(Ordering::SeqCst)), (1, 0), "one GET of the URL");
    // The key at the URL is what verifies: another key is refused.
    let (code, body) = token_for(&base, &es384(&claims("by-url"), OTHER_ES384_PEM), "system/Patient.read").await;
    assert_eq!((code, &body["error"]), (400, &json!("invalid_client")), "{body}");
}

/// A key set with these keys, as a client is registered with it inline.
fn inline_set(keys: &[Value]) -> String {
    format!("jwks: {}", json!({"keys": keys}))
}

/// `jwk` under another `kid`.
fn with_kid(jwk: &str, kid: &str) -> Value {
    let mut key: Value = serde_json::from_str(jwk).unwrap();
    key["kid"] = json!(kid);
    key
}

/// An assertion signed with the RS384 or the ES384 key, its header naming
/// this `kid` and this `jku`, or neither.
fn signed(alg: Algorithm, kid: Option<&str>, jku: Option<&str>, claims: &Value) -> String {
    let mut header = Header::new(alg);
    header.kid = kid.map(str::to_string);
    header.jku = jku.map(str::to_string);
    let key = match alg {
        Algorithm::RS384 => EncodingKey::from_rsa_pem(RS384_PEM.as_bytes()).unwrap(),
        _ => EncodingKey::from_ec_pem(ES384_PEM.as_bytes()).unwrap(),
    };
    encode(&header, claims, &key).unwrap()
}

/// The key an assertion is verified with is resolved as SMART says: a `jku`
/// must be the URL registered and then the keys are that URL's; the key is
/// the one whose `kid` is the header's and whose type goes with its `alg`;
/// none or more than one, and it isn't verified.
///
/// requirement: client-confidential-asymmetric-338
#[tokio::test]
async fn the_key_is_resolved_by_jku_and_kid_as_smart_says() {
    // Two URLs with the ES384 key, counting how often each is asked for.
    let (registered, elsewhere) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let set: Value = serde_json::from_str(&format!("{{\"keys\": [{ES384_JWK}]}}")).unwrap();
    let serve = |count: Arc<AtomicUsize>, set: Value| {
        axum::routing::get(move || {
            let (count, set) = (count.clone(), set.clone());
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                axum::Json(set)
            }
        })
    };
    let app = axum::Router::new()
        .route("/jwks.json", serve(registered.clone(), set.clone()))
        .route("/elsewhere.json", serve(elsewhere.clone(), set));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (url, other_url) = (format!("{at}/jwks.json"), format!("{at}/elsewhere.json"));

    let scope: &[&str] = &["system/Patient.read"];
    let rsa = || serde_json::from_str::<Value>(RS384_JWK).unwrap();
    let (base, _dir) = start(&[
        // The RSA key inline, the EC key at the URL.
        ("both", format!("{}\n        jwks_url: \"{url}\"", inline(RS384_JWK)), scope),
        ("direct", inline(RS384_JWK), scope),
        ("by-url", format!("jwks_url: \"{url}\""), scope),
        ("twice", inline_set(&[rsa(), rsa()]), scope),
        ("shared", inline_set(&[with_kid(RS384_JWK, "shared"), with_kid(ES384_JWK, "shared")]), scope),
        ("unnamed", inline_set(&[{
            let mut key = rsa();
            key.as_object_mut().unwrap().remove("kid");
            key
        }]), scope),
    ])
    .await;
    let ask = |client: &'static str, alg: Algorithm, kid: Option<&'static str>, jku: Option<String>| {
        let base = base.clone();
        async move { token_for(&base, &signed(alg, kid, jku.as_deref(), &claims(client)), "system/Patient.read").await }
    };
    let refused = |(code, body): (u16, Value), why: &str| {
        assert_eq!((code, &body["error"]), (400, &json!("invalid_client")), "{why}: {body}");
        assert!(body.get("access_token").is_none(), "{why}: {body}");
    };
    let taken = |(code, body): (u16, Value), why: &str| assert_eq!(code, 200, "{why}: {body}");
    let (rs, es) = (Algorithm::RS384, Algorithm::ES384);

    // Step 2, no `jku`: the keys registered. Inline ones when there are.
    taken(ask("both", rs, Some("rs384-1"), None).await, "the inline key");
    refused(ask("both", es, Some("es384-1"), None).await, "the URL's key, with keys inline and no jku");
    assert_eq!(registered.load(Ordering::SeqCst), 0, "the URL isn't asked while the inline keys are the ones");

    // Step 1: a `jku` that is the URL registered, and the keys are that URL's.
    taken(ask("both", es, Some("es384-1"), Some(url.clone())).await, "the URL's key, with the jku registered");
    refused(ask("both", rs, Some("rs384-1"), Some(url.clone())).await, "the inline key, with the jku registered");
    taken(ask("by-url", es, Some("es384-1"), Some(url.clone())).await, "registered by URL, the jku the same");
    assert!(registered.load(Ordering::SeqCst) >= 1);
    // One that isn't: refused, though the key there would verify it, and
    // the URL is never asked.
    refused(ask("both", es, Some("es384-1"), Some(other_url.clone())).await, "another jku");
    refused(ask("by-url", es, Some("es384-1"), Some(other_url.clone())).await, "another jku, registered by URL");
    refused(ask("by-url", es, Some("es384-1"), Some(format!("{url}?"))).await, "nearly the URL registered");
    refused(ask("direct", rs, Some("rs384-1"), Some(url.clone())).await, "a jku, and no URL registered");
    assert_eq!(elsewhere.load(Ordering::SeqCst), 0, "a jku not registered is never fetched");

    // Step 3: the single key with the header's `kid`, of the `alg`'s type.
    taken(ask("direct", rs, Some("rs384-1"), None).await, "the key named");
    refused(ask("direct", rs, None, None).await, "no kid, though the client has one key");
    refused(ask("direct", rs, Some("another"), None).await, "a kid no key has");
    refused(ask("unnamed", rs, None, None).await, "no kid, and a key with none");
    refused(ask("unnamed", rs, Some("rs384-1"), None).await, "a kid, and a key with none");
    refused(ask("twice", rs, Some("rs384-1"), None).await, "two keys under the kid");
    // Under one `kid`, a key of each type: the `alg` says which, and it is one.
    taken(ask("shared", rs, Some("shared"), None).await, "the RSA key of two under one kid");
    taken(ask("shared", es, Some("shared"), None).await, "the EC key of two under one kid");
}

/// A key set fetched from a client's URL is kept as its response's
/// `Cache-Control` says: not fetched anew for every assertion, and never used
/// longer than the client allowed.
///
/// requirement: client-confidential-asymmetric-341, client-confidential-asymmetric-342
#[tokio::test]
async fn a_key_set_is_kept_as_long_as_the_client_says() {
    // The client's key set at four URLs, each answering with another
    // `Cache-Control` and counting how often it is asked for.
    let policies = [("unsaid", None), ("long", Some("max-age=3600")), ("short", Some("max-age=1")), ("never", Some("no-store"))];
    let counts: Vec<Arc<AtomicUsize>> = policies.iter().map(|_| Arc::new(AtomicUsize::new(0))).collect();
    let set: Value = serde_json::from_str(&format!("{{\"keys\": [{ES384_JWK}]}}")).unwrap();
    let mut app = axum::Router::new();
    for ((name, policy), count) in policies.iter().zip(&counts) {
        let (count, set, policy) = (count.clone(), set.clone(), *policy);
        app = app.route(
            &format!("/{name}.json"),
            axum::routing::get(move || {
                let (count, set) = (count.clone(), set.clone());
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    let mut response = axum::response::IntoResponse::into_response(axum::Json(set));
                    if let Some(policy) = policy {
                        response.headers_mut().insert("cache-control", policy.parse().unwrap());
                    }
                    response
                }
            }),
        );
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let scope: &[&str] = &["system/Patient.read"];
    let clients: Vec<(&str, String, &[&str])> =
        policies.iter().map(|(name, _)| (*name, format!("jwks_url: \"{at}/{name}.json\""), scope)).collect();
    let (base, _dir) = start(&clients).await;
    let fetched = |name: &str| counts[policies.iter().position(|(n, _)| *n == name).unwrap()].load(Ordering::SeqCst);
    let ask = |name: &'static str| {
        let base = base.clone();
        async move {
            let (code, body) = token_for(&base, &es384(&claims(name), ES384_PEM), "system/Patient.read").await;
            assert_eq!(code, 200, "{name}: {body}");
        }
    };

    // Kept: one fetch serves the assertions after it.
    for name in ["unsaid", "long", "short"] {
        for _ in 0..3 {
            ask(name).await;
        }
        assert_eq!(fetched(name), 1, "{name}: fetched once for three assertions");
    }
    // Not to be kept: fetched for each.
    for asked in 1..=3 {
        ask("never").await;
        assert_eq!(fetched("never"), asked, "no-store: fetched for each assertion");
    }
    // Kept for a second, and no longer.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    ask("short").await;
    assert_eq!(fetched("short"), 2, "max-age=1: fetched again after a second");
    ask("short").await;
    assert_eq!(fetched("short"), 2, "and kept again");
    // The others weren't asked again meanwhile.
    for name in ["unsaid", "long"] {
        ask(name).await;
        assert_eq!(fetched(name), 1, "{name}");
    }
}

/// `/.well-known/smart-configuration` of a server that takes asymmetric
/// clients: the capability, and the properties that go with it.
///
/// requirement: backend-services-228, client-confidential-asymmetric-285, client-confidential-asymmetric-286, client-confidential-asymmetric-287, client-confidential-asymmetric-288, client-confidential-asymmetric-289
#[tokio::test]
async fn discovery_says_how_an_asymmetric_client_authenticates() {
    let (base, _dir) = start_one(&["system/Patient.read", "system/Observation.read"]).await;
    let resp = reqwest::Client::new().get(format!("{base}/.well-known/smart-configuration")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.headers()["content-type"].to_str().unwrap().starts_with("application/json"));
    let document: Value = resp.json().await.unwrap();
    let list = |key: &str| -> Vec<String> {
        document[key].as_array().unwrap_or_else(|| panic!("{key}: {document}")).iter().map(|v| v.as_str().unwrap().to_string()).collect()
    };
    assert!(list("capabilities").contains(&"client-confidential-asymmetric".to_string()), "{document}");
    assert_eq!(document["token_endpoint"], TOKEN_ENDPOINT);
    assert_eq!(list("scopes_supported"), ["system/Observation.read", "system/Patient.read"]);
    assert!(list("token_endpoint_auth_methods_supported").contains(&"private_key_jwt".to_string()), "{document}");
    let algorithms = list("token_endpoint_auth_signing_alg_values_supported");
    assert!(algorithms.contains(&"RS384".to_string()) && algorithms.contains(&"ES384".to_string()), "{document}");
    // And the endpoint it names is the one a client's assertion is taken at:
    // an assertion for it gets a token (the tests above, all with this `aud`).
    let (code, body) = token_for(&base, &rs384(&claims("app")), "system/Patient.read").await;
    assert_eq!(code, 200, "{body}");
}

/// `/.well-known/smart-configuration` is served where SMART says, at the
/// base URL, as `application/json`, whatever the request says it accepts: a
/// FHIR client asking for `application/fhir+json` gets the same document.
///
/// requirement: conformance-372, conformance-374, conformance-377, conformance-380
#[tokio::test]
async fn the_well_known_document_is_json_whatever_is_accepted() {
    let (base, _dir) = start_one(&["system/Patient.read"]).await;
    let c = reqwest::Client::new();
    let mut first: Option<Value> = None;
    for accept in [None, Some("application/json"), Some("application/fhir+json"), Some("application/fhir+xml"), Some("text/html"),
        Some("application/xml;q=0.9, text/plain"), Some("not a media type")] {
        let mut req = c.get(format!("{base}/.well-known/smart-configuration"));
        if let Some(accept) = accept {
            req = req.header("accept", accept);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 200, "Accept: {accept:?}");
        let content_type = resp.headers()["content-type"].to_str().unwrap().to_string();
        let media_type = content_type.split(';').next().unwrap().trim().to_string();
        assert_eq!(media_type, "application/json", "Accept: {accept:?}");
        let document: Value = resp.json().await.unwrap_or_else(|e| panic!("Accept: {accept:?}: not JSON: {e}"));
        assert!(document.is_object(), "Accept: {accept:?}: {document}");
        // One document, not one for each Accept.
        assert_eq!(first.get_or_insert_with(|| document.clone()), &document, "Accept: {accept:?}");
    }
}

/// What the document must hold and today's server has to say: the token
/// endpoint, the grant types taken there, and the capabilities, each
/// capability one this server has; and every URL in it is absolute.
/// (`authorization_endpoint` and `code_challenge_methods_supported` are of
/// the authorization flow: their rows are milestone A2's.)
///
/// requirement: conformance-378, conformance-384, conformance-385, conformance-393, us-core-scopes-167
#[tokio::test]
async fn the_well_known_document_names_the_token_endpoint_the_grants_and_the_capabilities() {
    let (base, _dir) = start_one(&["system/Patient.read"]).await;
    let document: Value = reqwest::get(format!("{base}/.well-known/smart-configuration")).await.unwrap().json().await.unwrap();
    let strings = |key: &str| -> Vec<String> {
        let list = document[key].as_array().unwrap_or_else(|| panic!("{key} is not an array: {document}"));
        list.iter().map(|v| v.as_str().unwrap_or_else(|| panic!("{key} holds {v}: a string is asked")).to_string()).collect()
    };
    assert_eq!(document["token_endpoint"], TOKEN_ENDPOINT);
    // Backend Services is what this server has: `client_credentials`, and
    // not `authorization_code`, which is said "when SMART App Launch is
    // supported".
    assert_eq!(strings("grant_types_supported"), ["client_credentials"]);
    // The capabilities listed are the ones this server has, and all of them:
    // asymmetric client authentication (the tests above), and scopes of
    // SMART v1 and v2, granular ones too (token_kinds_test.rs,
    // granular_scopes_test.rs). None of a launch, of a public or a symmetric
    // client, of OpenID Connect or of a refresh token.
    assert_eq!(strings("capabilities"), ["client-confidential-asymmetric", "permission-v1", "permission-v2"]);
    // Every URL: a value under a key that names an endpoint or a URI, and any
    // other string value that reads as one.
    let mut urls = 0;
    for (key, value) in document.as_object().unwrap() {
        let Some(text) = value.as_str() else { continue };
        if key.ends_with("_endpoint") || key.ends_with("_uri") || key == "issuer" || text.contains("://") {
            let url = reqwest::Url::parse(text).unwrap_or_else(|e| panic!("{key}: {text} is not an absolute URL: {e}"));
            assert!(matches!(url.scheme(), "http" | "https") && url.host().is_some(), "{key}: {text}");
            urls += 1;
        }
    }
    assert!(urls >= 1, "no URL looked at: {document}");
}

/// A client is known to the server before it asks: registered with its
/// `client_id`, its keys and what it may be granted (in the configuration
/// file, read at start). One that isn't registered gets no token, though its
/// assertion is well made and signed with a key the server knows of another
/// client; and a registration without a `client_id`, or a second one with
/// the same, is not taken.
///
/// requirement: backend-services-240, client-confidential-asymmetric-316
#[tokio::test]
async fn a_client_is_registered_with_its_client_id_before_it_asks() {
    let (base, _dir) = start_one(&["system/Patient.read"]).await;
    // Control: the registered client gets its token.
    let (code, body) = token_for(&base, &rs384(&claims("app")), "system/Patient.read").await;
    assert_eq!(code, 200, "{body}");
    // The same key and a well-made assertion, of a client nobody registered.
    let (code, body) = token_for(&base, &rs384(&claims("stranger")), "system/Patient.read").await;
    assert!(code == 400 || code == 401, "{code} {body}");
    assert_eq!(body["error"], "invalid_client", "{body}");
    assert!(body.get("access_token").is_none(), "{body}");
    // A registration names its client: without a `client_id`, or with an
    // empty one, the configuration is refused.
    let registered = |clients: &[&str]| {
        let mut yaml = format!(
            "auth:\n  enabled: true\n  jwt:\n    issuer: \"{ISSUER}\"\n    audience: \"{AUDIENCE}\"\n    secret: \"{SECRET}\"\n  \
             smart:\n    token_endpoint: \"{TOKEN_ENDPOINT}\"\n    backend_clients:\n"
        );
        for client_id in clients {
            yaml += &format!("      - {}\n        allowed_scopes: [\"system/Patient.read\"]\n{client_id}", inline(RS384_JWK));
        }
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.yaml");
        std::fs::write(&file, yaml).unwrap();
        ServerConfig::load(Some(file.to_str().unwrap())).map(|_| ()).map_err(|e| e.to_string())
    };
    assert_eq!(registered(&["        client_id: \"app\"\n"]), Ok(()), "control: a registration with its client_id");
    for unnamed in ["", "        client_id: \"\"\n", "        client_id:\n"] {
        let e = registered(&[unnamed]).unwrap_err();
        assert!(e.contains("client_id"), "{unnamed:?}: {e}");
    }
    // And a `client_id` names one registration: a second entry with it (whose
    // keys and scopes would never be read) is refused, by its place and id.
    let app = "        client_id: \"app\"\n";
    assert_eq!(registered(&[app, "        client_id: \"other\"\n"]), Ok(()), "control: two clients");
    let e = registered(&[app, "        client_id: \"other\"\n", app]).unwrap_err();
    assert!(e.contains("auth.smart.backend_clients[2] is a second registration of client_id `app`"), "{e}");
}

/// A system-level scope reaches the data the client is authorized for with
/// no user in the loop: every patient's resources of the scope's type, no
/// patient or user in the token response, and nothing of another type.
///
/// requirement: scopes-and-launch-context-142, us-core-scopes-121
#[tokio::test]
async fn a_system_scope_reaches_every_patient_s_data_of_its_type_with_no_user() {
    let (base, _dir) = start_one(&["system/Observation.rs"]).await;
    let operator = access_token("system/*.cruds", now() + 300, AUDIENCE);
    for (path, body) in [
        ("/Patient/a", json!({"resourceType": "Patient", "id": "a"})),
        ("/Patient/b", json!({"resourceType": "Patient", "id": "b"})),
        ("/Observation/of-a", json!({"resourceType": "Observation", "id": "of-a", "status": "final",
            "code": {"text": "weight"}, "subject": {"reference": "Patient/a"}})),
        ("/Observation/of-b", json!({"resourceType": "Observation", "id": "of-b", "status": "final",
            "code": {"text": "weight"}, "subject": {"reference": "Patient/b"}})),
    ] {
        assert_eq!(status(&base, reqwest::Method::PUT, path, &operator, Some(body)).await, 201, "{path}");
    }
    let (code, body) = token_for(&base, &rs384(&claims("app")), "system/Observation.rs").await;
    assert_eq!((code, &body["scope"]), (200, &json!("system/Observation.rs")), "{body}");
    // Nobody logged in and nobody was picked: the response names no patient
    // and no user.
    for key in ["patient", "encounter", "fhirUser", "id_token", "need_patient_banner"] {
        assert!(body.get(key).is_none(), "{key}: {body}");
    }
    let token = body["access_token"].as_str().unwrap();
    for path in ["/Observation/of-a", "/Observation/of-b"] {
        assert_eq!(status(&base, reqwest::Method::GET, path, token, None).await, 200, "{path}");
    }
    let found: Value = reqwest::Client::new().get(format!("{base}/Observation")).bearer_auth(token).send().await.unwrap().json().await.unwrap();
    let mut ids: Vec<&str> = found["entry"].as_array().unwrap().iter().map(|e| e["resource"]["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!((ids, &found["total"]), (vec!["of-a", "of-b"], &json!(2)), "{found}");
    // The type it is authorized for, and no other.
    assert_eq!(status(&base, reqwest::Method::GET, "/Patient/a", token, None).await, 403);
}

/// A server that lists `client-confidential-asymmetric` takes such a client,
/// with either algorithm SMART has a server support; and one that takes
/// Backend Services (`client_credentials`) lists the capability.
///
/// requirement: conformance-357, us-core-scopes-120, us-core-scopes-122
#[tokio::test]
async fn a_server_listing_the_asymmetric_capability_takes_such_a_client() {
    let (base, _dir) = start(&[
        ("app", inline(RS384_JWK), &["system/Patient.read"]),
        ("ec-app", inline(ES384_JWK), &["system/Patient.read"]),
    ])
    .await;
    let document: Value = reqwest::get(format!("{base}/.well-known/smart-configuration")).await.unwrap().json().await.unwrap();
    let has = |key: &str, value: &str| document[key].as_array().is_some_and(|list| list.iter().any(|v| v == value));
    assert!(has("grant_types_supported", "client_credentials"), "{document}");
    assert!(has("capabilities", "client-confidential-asymmetric"), "{document}");
    for (client, assertion) in [("app", rs384(&claims("app"))), ("ec-app", es384(&claims("ec-app"), ES384_PEM))] {
        let (code, body) = token_for(&base, &assertion, "system/Patient.read").await;
        assert_eq!(code, 200, "{client}: {body}");
        let token = body["access_token"].as_str().unwrap();
        assert_eq!(status(&base, reqwest::Method::GET, "/Patient", token, None).await, 200, "{client}");
    }
    // And a client that doesn't authenticate so gets nothing: no assertion.
    let (code, body, _) = ask(&base, &[("grant_type", "client_credentials"), ("scope", "system/Patient.read")]).await;
    assert!(code == 400 || code == 401, "{code} {body}");
    assert!(body.get("access_token").is_none(), "{body}");
}
