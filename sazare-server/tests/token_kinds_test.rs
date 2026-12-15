//! Every kind of key a token can be verified with (`auth.jwt.secret`,
//! `public_key_file` RSA, EC or Ed25519, `jwk_url` RSA or EC, with or without
//! `alg`):
//! a token it signed is read as the same user (scopes, patient) the
//! authorization matrix (`authz_matrix_test.rs`, HS256) is checked with, and
//! every token it didn't sign as written is refused (401) — `alg: none`, an
//! HMAC made with the public key, another key type's algorithm, another key
//! of the type, claims changed after signing, `crit`, `exp`, `nbf`, `iss`,
//! `aud`.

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

const ADMIN_KEY: &str = "admin-key-for-token-kind-tests";
const SECRET: &str = "0123456789abcdef0123456789abcdef-token-kinds";
const ISSUER: &str = "https://idp.test";
const AUDIENCE: &str = "https://sazare.test/fhir";
/// The EC key of `test-key.pem` (P-256), as a JWK.
const EC_X: &str = "kUcy4sJjX12bh8URwgT8u4DW09AHvQAkT0rtNFqobDg";
const EC_Y: &str = "q1pDYZ7v7KCO1NdeQY-4Fu7kqK1o2FjkoUTWT1crJg0";

fn fixture(name: &str) -> String {
    format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

/// A key a token is verified with, as configured.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Secret,
    RsaFile,
    EcFile,
    EdFile,
    /// `public_key_file` a certificate of the EC key: taken for its key.
    CertFile,
    RsaCertFile,
    EdCertFile,
    /// `jwk_url` serving the RSA key, `alg: RS256`.
    JwksRsa,
    /// `jwk_url` serving the EC key, `alg: ES256`.
    JwksEc,
    /// `jwk_url` serving the EC key without `alg` (it was taken as RS256).
    JwksEcNoAlg,
}

const KINDS: [Kind; 10] = [
    Kind::Secret,
    Kind::RsaFile,
    Kind::EcFile,
    Kind::EdFile,
    Kind::CertFile,
    Kind::RsaCertFile,
    Kind::EdCertFile,
    Kind::JwksRsa, Kind::JwksEc, Kind::JwksEcNoAlg];

/// How a token is signed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sign {
    Hs256,
    Rs256,
    Ps256,
    Es256,
    EdDsa,
    /// HS256 with the public key's PEM as the secret (algorithm confusion).
    Hs256WithPublicKey,
    /// `alg: none`, no signature.
    None,
}

impl Kind {
    /// The ways of signing this key verifies.
    fn signs(self) -> &'static [Sign] {
        match self {
            Kind::Secret => &[Sign::Hs256],
            Kind::RsaFile | Kind::RsaCertFile => &[Sign::Rs256, Sign::Ps256],
            Kind::JwksRsa => &[Sign::Rs256],
            Kind::EcFile | Kind::CertFile | Kind::JwksEc | Kind::JwksEcNoAlg => &[Sign::Es256],
            Kind::EdFile | Kind::EdCertFile => &[Sign::EdDsa],
        }
    }

    fn public_pem(self) -> Vec<u8> {
        match self {
            Kind::Secret => SECRET.as_bytes().to_vec(),
            Kind::RsaFile | Kind::RsaCertFile | Kind::JwksRsa => read("test-rsa-pub.pem"),
            Kind::EdFile | Kind::EdCertFile => read("test-ed25519-pub.pem"),
            _ => read("test-ec-pub.pem"),
        }
    }
}

async fn serve_jwks(jwk: Value) -> String {
    serve_jwk_set(vec![jwk]).await
}

async fn serve_jwk_set(keys: Vec<Value>) -> String {
    let jwks = json!({"keys": keys});
    let app = axum::Router::new().route("/jwks", axum::routing::get(move || async move { axum::Json(jwks) }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}/jwks")
}

async fn key_setting(kind: Kind) -> String {
    let rsa_n = std::fs::read_to_string(fixture("test-rsa-n.txt")).unwrap();
    let url = match kind {
        Kind::Secret => return format!("secret: \"{SECRET}\""),
        Kind::RsaFile => return format!("public_key_file: \"{}\"", fixture("test-rsa-pub.pem")),
        Kind::EcFile => return format!("public_key_file: \"{}\"", fixture("test-ec-pub.pem")),
        Kind::EdFile => return format!("public_key_file: \"{}\"", fixture("test-ed25519-pub.pem")),
        Kind::CertFile => return format!("public_key_file: \"{}\"", fixture("test-cert.pem")),
        Kind::RsaCertFile => return format!("public_key_file: \"{}\"", fixture("test-rsa-cert.pem")),
        Kind::EdCertFile => return format!("public_key_file: \"{}\"", fixture("test-ed25519-cert.pem")),
        Kind::JwksRsa => serve_jwks(json!({"kty": "RSA", "n": rsa_n.trim(), "e": "AQAB", "kid": "k1", "alg": "RS256", "use": "sig"})).await,
        Kind::JwksEc => serve_jwks(json!({"kty": "EC", "crv": "P-256", "x": EC_X, "y": EC_Y, "kid": "k1", "alg": "ES256", "use": "sig"})).await,
        Kind::JwksEcNoAlg => serve_jwks(json!({"kty": "EC", "crv": "P-256", "x": EC_X, "y": EC_Y, "kid": "k1"})).await,
    };
    format!("jwk_url: \"{url}\"")
}

async fn start_with(key: &str) -> (String, TempDir) {
    let (state, dir) = state_with(key).await;
    (serve(state).await, dir)
}

/// Serve `state` and seed it; its base URL.
async fn serve(state: Arc<AppState>) -> String {
    let app = build_router(state);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(l, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap();
    });
    let base = format!("http://{addr}");
    seed(&base).await;
    base
}

async fn state_with(key: &str) -> (Arc<AppState>, TempDir) {
    let dir = TempDir::new().unwrap();
    let config: ServerConfig = sazare_server::config::read_yaml(&format!(
        "auth:\n  enabled: true\n  api_keys:\n    - name: admin\n      key: {ADMIN_KEY}\n  jwt:\n    issuer: \"{ISSUER}\"\n    audience: \"{AUDIENCE}\"\n    {key}\n"
    ))
    .unwrap();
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
        seen_jti: Default::default(),
        authorization: Default::default(),
        resource_locks: Default::default(),
        unindexed: Default::default(),
    });
    (state, dir)
}

async fn seed(base: &str) {
    let c = reqwest::Client::new();
    for p in ["p1", "p2"] {
        for (path, body) in [
            (format!("/Patient/{p}"), json!({"resourceType": "Patient", "id": p})),
            (
                format!("/Observation/o-{p}"),
                json!({"resourceType": "Observation", "id": format!("o-{p}"), "status": "final", "code": {"text": "x"},
                       "subject": {"reference": format!("Patient/{p}")}}),
            ),
        ] {
            let s = c.put(format!("{base}{path}")).bearer_auth(ADMIN_KEY).header("Content-Type", "application/fhir+json")
                .body(body.to_string()).send().await.unwrap().status();
            assert!(s.is_success(), "seed {path}: {s}");
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

fn claims(scope: &str, patient: Option<&str>) -> Value {
    let mut c = json!({"sub": "app", "scope": scope, "iss": ISSUER, "aud": AUDIENCE, "exp": now() + 600});
    if let Some(p) = patient {
        c["patient"] = json!(p);
    }
    c
}

fn sign(how: Sign, kind: Kind, claims: &Value) -> String {
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
    let header = |alg| {
        let mut h = Header::new(alg);
        h.kid = Some("k1".into());
        h
    };
    match how {
        Sign::Hs256 => encode(&header(Algorithm::HS256), claims, &EncodingKey::from_secret(SECRET.as_bytes())).unwrap(),
        Sign::Hs256WithPublicKey => {
            encode(&header(Algorithm::HS256), claims, &EncodingKey::from_secret(&kind.public_pem())).unwrap()
        }
        Sign::Rs256 | Sign::Ps256 => {
            let alg = if how == Sign::Rs256 { Algorithm::RS256 } else { Algorithm::PS256 };
            encode(&header(alg), claims, &EncodingKey::from_rsa_pem(&read("test-rsa-key.pem")).unwrap()).unwrap()
        }
        Sign::Es256 => encode(&header(Algorithm::ES256), claims, &EncodingKey::from_ec_pem(&read("test-key.pem")).unwrap()).unwrap(),
        Sign::EdDsa => encode(&header(Algorithm::EdDSA), claims, &EncodingKey::from_ed_pem(&read("test-ed25519-key.pem")).unwrap()).unwrap(),
        Sign::None => {
            use base64::Engine as _;
            let b = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
            format!("{}.{}.", b(&json!({"alg": "none", "typ": "JWT", "kid": "k1"})), b(claims))
        }
    }
}

/// The key and algorithm a way of signing uses (`other`: another key of the
/// same type, not the one the server verifies with).
fn key_for(how: Sign, other: bool) -> (jsonwebtoken::Algorithm, jsonwebtoken::EncodingKey) {
    use jsonwebtoken::{Algorithm, EncodingKey};
    let pick = |one: &str, two: &str| read(if other { two } else { one });
    match how {
        Sign::Hs256 => (
            Algorithm::HS256,
            EncodingKey::from_secret(if other { b"another-secret-of-thirty-two-bytes!!" } else { SECRET.as_bytes() }),
        ),
        Sign::Rs256 => (Algorithm::RS256, EncodingKey::from_rsa_pem(&pick("test-rsa-key.pem", "test-rsa-other-key.pem")).unwrap()),
        Sign::Ps256 => (Algorithm::PS256, EncodingKey::from_rsa_pem(&pick("test-rsa-key.pem", "test-rsa-other-key.pem")).unwrap()),
        Sign::Es256 => (Algorithm::ES256, EncodingKey::from_ec_pem(&pick("test-key.pem", "test-ec-other-key.pem")).unwrap()),
        Sign::EdDsa => (Algorithm::EdDSA, EncodingKey::from_ed_pem(&pick("test-ed25519-key.pem", "test-ed25519-other-key.pem")).unwrap()),
        _ => unreachable!("{how:?}"),
    }
}

fn b64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// A token signed as written: `header` as given (whatever jsonwebtoken's
/// `Header` can't say, `crit` among it), signed with `how`'s key.
fn raw_token(header: Value, claims: &Value, how: Sign, other: bool) -> String {
    let (alg, key) = key_for(how, other);
    let msg = format!("{}.{}", b64(header.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
    let sig = jsonwebtoken::crypto::sign(msg.as_bytes(), &key, alg).unwrap();
    format!("{msg}.{sig}")
}

fn alg_name(how: Sign) -> &'static str {
    match how {
        Sign::Hs256 => "HS256",
        Sign::Rs256 => "RS256",
        Sign::Ps256 => "PS256",
        Sign::Es256 => "ES256",
        Sign::EdDsa => "EdDSA",
        _ => unreachable!(),
    }
}

async fn get(base: &str, path: &str, token: &str) -> (u16, Value) {
    let r = reqwest::Client::new().get(format!("{base}{path}")).bearer_auth(token).send().await.unwrap();
    let s = r.status().as_u16();
    (s, r.json().await.unwrap_or(Value::Null))
}

fn ids(bundle: &Value) -> Vec<String> {
    let mut v: Vec<String> = bundle["entry"].as_array().map(|es| {
        es.iter().filter_map(|e| e["resource"]["id"].as_str().map(String::from)).collect()
    }).unwrap_or_default();
    v.sort();
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_key_kind_reads_the_token_it_signed_as_the_matrix_does_and_nothing_else() {
    let mut wrong = Vec::new();
    for kind in KINDS {
        let (base, _dir) = start_with(&key_setting(kind).await).await;
        for &how in kind.signs() {
            let tag = format!("{kind:?} {how:?}");
            // The same user as with HS256 in the matrix: scopes and patient.
            let patient = sign(how, kind, &claims("patient/Observation.rs", Some("p1")));
            let system = sign(how, kind, &claims("system/*.rs", None));
            for (what, token, path, want) in [
                ("patient: own", &patient, "/Observation/o-p1", 200),
                ("patient: another's", &patient, "/Observation/o-p2", 404),
                ("patient: a type not granted", &patient, "/Patient/p1", 403),
                ("system: any", &system, "/Observation/o-p2", 200),
            ] {
                let (got, body) = get(&base, path, token).await;
                if got != want {
                    wrong.push(format!("{tag} {what}: {path} got {got}, want {want}: {body}"));
                }
            }
            let (s, b) = get(&base, "/Observation", &patient).await;
            if s != 200 || ids(&b) != ["o-p1"] {
                wrong.push(format!("{tag} patient search: {s} {:?}, want only o-p1", ids(&b)));
            }
            // Within the leeway (60s) on `exp` and `nbf`: passes.
            for (what, k, v) in [("expired 30s ago", "exp", now() - 30), ("valid in 30s", "nbf", now() + 30)] {
                let mut c = claims("system/*.rs", None);
                c[k] = json!(v);
                let (s, b) = get(&base, "/Observation/o-p2", &sign(how, kind, &c)).await;
                if s != 200 {
                    wrong.push(format!("{tag} {what} (within the leeway): got {s}, want 200: {b}"));
                }
            }
            // `aud` a list naming this server among others: for it.
            let mut listed = claims("system/*.rs", None);
            listed["aud"] = json!(["https://other-server.test", AUDIENCE]);
            let (s, b) = get(&base, "/Observation/o-p2", &sign(how, kind, &listed)).await;
            if s != 200 {
                wrong.push(format!("{tag} aud a list naming this server: got {s}, want 200: {b}"));
            }
            // The control for the tokens written by hand below (`crit`): one
            // written so without it passes.
            let by_hand = raw_token(json!({"alg": alg_name(how), "typ": "JWT", "kid": "k1"}), &claims("system/*.rs", None), how, false);
            let (s, b) = get(&base, "/Observation/o-p2", &by_hand).await;
            if s != 200 {
                wrong.push(format!("{tag} written by hand, no crit: got {s}, want 200: {b}"));
            }
            let (s, b) = get(&base, "/Observation", &system).await;
            if s != 200 || ids(&b) != ["o-p1", "o-p2"] {
                wrong.push(format!("{tag} system search: {s} {:?}, want both", ids(&b)));
            }
        }

        // Tokens this key didn't sign as written: refused, whatever they claim.
        let good = kind.signs()[0];
        let mut forged: Vec<(String, String)> = Vec::new();
        let c = claims("system/*.rs", None);
        forged.push(("alg none".into(), sign(Sign::None, kind, &c)));
        for how in [Sign::Hs256, Sign::Rs256, Sign::Ps256, Sign::Es256, Sign::EdDsa, Sign::Hs256WithPublicKey] {
            if !kind.signs().contains(&how) && !(matches!(kind, Kind::Secret) && how == Sign::Hs256WithPublicKey) {
                forged.push((format!("signed {how:?}"), sign(how, kind, &c)));
            }
        }
        let head = json!({"alg": alg_name(good), "typ": "JWT", "kid": "k1"});
        // The right algorithm, another key of the type: the signature is
        // checked with the key, not only its algorithm.
        forged.push(("the right algorithm, another key".into(), raw_token(head.clone(), &c, good, true)));
        // Signed, then the claims changed (wider scope), the signature kept.
        let signed = sign(good, kind, &claims("patient/Observation.rs", Some("p1")));
        let parts: Vec<&str> = signed.split('.').collect();
        forged.push(("claims changed after signing".into(), format!("{}.{}.{}", parts[0], b64(c.to_string().as_bytes()), parts[2])));
        // A critical extension sazare doesn't understand (RFC 7515 §4.1.11).
        let mut critical = head.clone();
        critical["crit"] = json!(["exp"]);
        forged.push(("crit in the header".into(), raw_token(critical, &c, good, false)));
        // Not a signed JWT: two parts, five (a JWE).
        let three: Vec<&str> = signed.split('.').collect();
        forged.push(("two parts".into(), format!("{}.{}", three[0], three[1])));
        forged.push(("five parts (a JWE's shape)".into(), format!("{signed}.{}.{}", three[1], three[2])));
        // A key carried in the header (`jwk`), the token signed with it: the
        // key is the configured one, never the token's.
        if good == Sign::Es256 {
            let mut embedded = head.clone();
            embedded["jwk"] = json!({"kty": "EC", "crv": "P-256", "x": EC_OTHER_X, "y": EC_OTHER_Y});
            forged.push(("its own key in the header (jwk)".into(), raw_token(embedded, &c, good, true)));
        }
        // No `typ: at+jwt` is asked (RFC 9068; most IdPs don't send it): an
        // ID token is kept out by `aud` (its `aud` is the client's id).
        let with = |k: &str, v: Value| {
            let mut c = c.clone();
            if v.is_null() {
                c.as_object_mut().unwrap().remove(k);
            } else {
                c[k] = v;
            }
            c
        };
        for (what, cl) in [
            ("expired 90s ago (past the leeway)", with("exp", json!(now() - 90))),
            ("valid in 90s (nbf, past the leeway)", with("nbf", json!(now() + 90))),
            ("another issuer", with("iss", json!("https://other-idp.test"))),
            ("without an issuer", with("iss", Value::Null)),
            ("for another audience", with("aud", json!("https://other-server.test"))),
            ("for a list of other audiences", with("aud", json!(["https://other-server.test", "https://third.test"]))),
            ("without an audience", with("aud", Value::Null)),
        ] {
            forged.push((what.into(), sign(good, kind, &cl)));
        }
        // The control: the same claims, signed as the key does, pass.
        let (s, _) = get(&base, "/Observation/o-p2", &sign(good, kind, &c)).await;
        assert_eq!(s, 200, "{kind:?}: control");
        for (what, token) in forged {
            let (got, body) = get(&base, "/Observation/o-p2", &token).await;
            if got != 401 {
                wrong.push(format!("{kind:?} {what}: got {got}, want 401: {body}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The identity provider not answering is neither the token's fault (401)
/// nor sazare's (500): 503, saying what couldn't be had.
#[tokio::test]
async fn keys_that_cant_be_had_answer_503() {
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let (base, _dir) = start_with(&format!("jwk_url: \"http://{closed}/jwks\"")).await;
    let token = sign(Sign::Es256, Kind::JwksEc, &claims("system/*.rs", None));
    let (s, body) = get(&base, "/Observation/o-p1", &token).await;
    assert_eq!(s, 503, "{body}");
    assert_eq!(body["issue"][0]["code"], "transient", "{body}");
    assert!(body["issue"][0]["diagnostics"].as_str().unwrap().contains("auth.jwt.jwk_url"), "{body}");
    // No keys ever fetched: no age to show.
    assert!(!metrics(&base).await.contains("sazare_jwks_age_seconds"), "jwk_url never fetched");
    // Without jwk_url there are none.
    let (base, _dir) = start_with(&key_setting(Kind::Secret).await).await;
    let m = metrics(&base).await;
    assert!(m.contains("sazare_uptime_seconds") && !m.contains("sazare_jwks_age_seconds"), "without jwk_url:\n{m}");
}

async fn metrics(base: &str) -> String {
    reqwest::Client::new().get(format!("{base}/metrics")).bearer_auth(ADMIN_KEY).send().await.unwrap().text().await.unwrap()
}

/// Where a granular scope (a query on the scope) grants nothing (everything
/// but a read and a search of the type), the refusal says so: a client
/// holding `patient/Observation.rs?category=…` is not left to guess why it
/// doesn't count. Directly and in a Bundle entry. A read of what the query
/// leaves out is the 404 of an id that isn't there.
#[tokio::test]
async fn where_a_granular_scope_grants_nothing_the_refusal_says_why() {
    let (base, _dir) = start_with(&key_setting(Kind::Secret).await).await;
    let token = sign(Sign::Hs256, Kind::Secret, &claims("patient/Observation.cruds?category=laboratory", Some("p1")));
    let says = |b: &Value| b["issue"][0]["diagnostics"].as_str().unwrap_or_default().to_string();
    // o-p1 is no laboratory result: not there for this token, and the
    // answer names no scope.
    let (s, body) = get(&base, "/Observation/o-p1", &token).await;
    assert_eq!(s, 404, "{body}");
    assert!(!says(&body).contains("category"), "{body}");
    // Its history is read as it is: no version of it a laboratory result.
    let (s, body) = get(&base, "/Observation/o-p1/_history", &token).await;
    assert_eq!(s, 404, "{body}");
    assert!(!says(&body).contains("category"), "{body}");
    // A delete of it: the scope grants nothing there, and the 403 says so.
    let r = reqwest::Client::new().delete(format!("{base}/Observation/o-p1")).bearer_auth(&token).send().await.unwrap();
    let s = r.status().as_u16();
    let body: Value = r.json().await.unwrap();
    assert_eq!(s, 403, "{body}");
    assert!(says(&body).contains("patient/Observation.cruds?category=laboratory narrows access with a query"), "{body}");
    assert!(says(&body).contains("grants nothing"), "{body}");

    let bundle = json!({"resourceType": "Bundle", "type": "batch",
        "entry": [{"request": {"method": "DELETE", "url": "Observation/o-p1"}}]});
    let r = reqwest::Client::new().post(&base).bearer_auth(&token).header("Content-Type", "application/fhir+json")
        .body(bundle.to_string()).send().await.unwrap();
    let s = r.status().as_u16();
    let body: Value = r.json().await.unwrap();
    assert_eq!(s, 403, "{body}");
    assert!(says(&body).contains("entry[0]: ") && says(&body).contains("grants nothing"), "{body}");

    // The refusals made past the first check say it too: a conditional
    // interaction that would search, a PUT that would create.
    let obs = json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "subject": {"reference": "Patient/p1"}});
    let c = reqwest::Client::new();
    // (A search scope whose query is evaluated narrows the match; one whose
    // query isn't grants nothing, and the refusal says which and why.)
    let conditional = sign(Sign::Hs256, Kind::Secret, &claims("user/Observation.c user/Observation.s?category:not=laboratory", None));
    let r = c.post(format!("{base}/Observation")).bearer_auth(&conditional).header("Content-Type", "application/fhir+json")
        .header("If-None-Exist", "status=final").body(obs.to_string()).send().await.unwrap();
    let (s, body) = (r.status().as_u16(), r.json::<Value>().await.unwrap());
    assert_eq!(s, 403, "{body}");
    assert!(says(&body).contains("A conditional interaction searches Observation") && says(&body).contains("user/Observation.s?category:not=laboratory grants nothing"), "{body}");
    let put = sign(Sign::Hs256, Kind::Secret, &claims("user/Observation.u user/Observation.c?category=laboratory", None));
    let mut created = obs.clone();
    created["id"] = json!("fresh");
    let r = c.put(format!("{base}/Observation/fresh")).bearer_auth(&put).header("Content-Type", "application/fhir+json")
        .body(created.to_string()).send().await.unwrap();
    let (s, body) = (r.status().as_u16(), r.json::<Value>().await.unwrap());
    assert_eq!(s, 403, "{body}");
    assert!(says(&body).contains("This PUT would create a Observation") && says(&body).contains("user/Observation.c?category=laboratory narrows"), "{body}");

    // A scope for another type or permission isn't named: it isn't why.
    let other = sign(Sign::Hs256, Kind::Secret, &claims("patient/Condition.rs?category=problem-list-item", Some("p1")));
    let (s, body) = get(&base, "/Observation/o-p1", &other).await;
    assert_eq!(s, 403, "{body}");
    assert!(!says(&body).contains("query"), "{body}");
}

const EC_OTHER_X: &str = "aCJc9mPTZjLWOb8InyGABR5MA5IojwY9Z_3UmrthNUQ";
const EC_OTHER_Y: &str = "HHQPsKN_8POgdNHAXZs15Xbp3MPaUtIpYmOLrKDue-0";

/// With several keys, a token is verified with the one its `kid` names:
/// signed by one key and naming another, it is refused; without a `kid` it
/// is refused too (none to choose); a key of another curve (P-384, ES384)
/// naming a P-256 key is refused.
#[tokio::test]
async fn the_kid_chooses_the_key() {
    let url = serve_jwk_set(vec![
        json!({"kty": "EC", "crv": "P-256", "x": EC_X, "y": EC_Y, "kid": "k1", "use": "sig"}),
        json!({"kty": "EC", "crv": "P-256", "x": EC_OTHER_X, "y": EC_OTHER_Y, "kid": "k2", "use": "sig"}),
    ])
    .await;
    let (base, _dir) = start_with(&format!("jwk_url: \"{url}\"")).await;
    let c = claims("system/*.rs", None);
    let es384 = {
        let key = jsonwebtoken::EncodingKey::from_ec_pem(&read("test-ec384-key.pem")).unwrap();
        let msg = format!("{}.{}", b64(json!({"alg": "ES384", "kid": "k1"}).to_string().as_bytes()), b64(c.to_string().as_bytes()));
        format!("{msg}.{}", jsonwebtoken::crypto::sign(msg.as_bytes(), &key, jsonwebtoken::Algorithm::ES384).unwrap())
    };
    for (what, token, want) in [
        ("key 1, kid k1", raw_token(json!({"alg": "ES256", "kid": "k1"}), &c, Sign::Es256, false), 200),
        ("key 2, kid k2", raw_token(json!({"alg": "ES256", "kid": "k2"}), &c, Sign::Es256, true), 200),
        ("key 2, kid k1", raw_token(json!({"alg": "ES256", "kid": "k1"}), &c, Sign::Es256, true), 401),
        ("key 1, kid k2", raw_token(json!({"alg": "ES256", "kid": "k2"}), &c, Sign::Es256, false), 401),
        ("key 1, no kid (two keys)", raw_token(json!({"alg": "ES256"}), &c, Sign::Es256, false), 401),
        ("a P-384 key, ES384, kid k1", es384, 401),
    ] {
        let (s, body) = get(&base, "/Observation/o-p1", &token).await;
        assert_eq!(s, want, "{what}: {body}");
    }
}

/// A JWK verifies only what its type and its `alg`, `use` and `key_ops`
/// allow: an `alg` outside the key's type, a key for encryption (`use:
/// enc`), `key_ops` without `verify` — each verifies nothing, and a token
/// its key really signed is refused, saying why.
#[tokio::test]
async fn a_jwk_not_meant_to_verify_verifies_nothing() {
    let rsa_n = std::fs::read_to_string(fixture("test-rsa-n.txt")).unwrap();
    let ec = |extra: Value| {
        let mut k = json!({"kty": "EC", "crv": "P-256", "x": EC_X, "y": EC_Y, "kid": "k1"});
        k.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        k
    };
    let c = claims("system/*.rs", None);
    for (what, jwk, how) in [
        ("RSA, alg HS256", json!({"kty": "RSA", "n": rsa_n.trim(), "e": "AQAB", "kid": "k1", "alg": "HS256"}), Sign::Rs256),
        ("RSA, alg HS256, a token HMAC'd with the key", json!({"kty": "RSA", "n": rsa_n.trim(), "e": "AQAB", "kid": "k1", "alg": "HS256"}), Sign::Hs256WithPublicKey),
        ("EC, alg RS256", ec(json!({"alg": "RS256"})), Sign::Es256),
        ("EC, use enc", ec(json!({"use": "enc"})), Sign::Es256),
        ("EC, key_ops without verify", ec(json!({"key_ops": ["encrypt"]})), Sign::Es256),
    ] {
        // Beside a key that verifies (k2): a set with none is a failed fetch.
        let usable = json!({"kty": "EC", "crv": "P-256", "x": EC_OTHER_X, "y": EC_OTHER_Y, "kid": "k2"});
        let (base, _dir) = start_with(&format!("jwk_url: \"{}\"", serve_jwk_set(vec![jwk, usable]).await)).await;
        let token = sign(how, Kind::JwksRsa, &c);
        let (s, body) = get(&base, "/Observation/o-p1", &token).await;
        assert_eq!(s, 401, "{what}: {body}");
        if how != Sign::Hs256WithPublicKey {
            assert!(body["issue"][0]["diagnostics"].as_str().unwrap().contains("verifies no signature algorithm"), "{what}: {body}");
        }
    }
    // The control: the same EC key meant to verify (`use: sig`, `key_ops: [verify]`).
    let (base, _dir) = start_with(&format!("jwk_url: \"{}\"", serve_jwks(ec(json!({"use": "sig", "key_ops": ["verify"]}))).await)).await;
    assert_eq!(get(&base, "/Observation/o-p1", &sign(Sign::Es256, Kind::JwksEc, &c)).await.0, 200);
}

/// Tokens that couldn't be judged (the identity provider unreachable: 503)
/// are not failed logins: an address sending them is never locked out, as
/// a proxy's address, which all its users share, was while the IdP was down.
/// Tokens refused (401) still count, and lock the address out (429).
#[tokio::test]
async fn keys_that_cant_be_had_lock_nobody_out() {
    use tower::ServiceExt as _;
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let (unreachable, _d1) = state_with(&format!("jwk_url: \"http://{closed}/jwks\"")).await;
    let (secret, _d2) = state_with(&key_setting(Kind::Secret).await).await;
    // Not loopback (which is never locked out): a proxy's address.
    let send = |app: axum::Router, from: &'static str, token: String| async move {
        let mut req = axum::http::Request::get("/Observation/o-p1")
            .header("Authorization", format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(from.parse::<std::net::SocketAddr>().unwrap()));
        app.oneshot(req).await.unwrap().status().as_u16()
    };
    let token = sign(Sign::Es256, Kind::JwksEc, &claims("system/*.rs", None));
    let mut got = Vec::new();
    for _ in 0..12 {
        got.push(send(build_router(unreachable.clone()), "203.0.113.7:4000", token.clone()).await);
    }
    assert!(got.iter().all(|&s| s == 503), "the IdP unreachable, 12 times: {got:?}");
    // But a string that isn't a JWT (an API key guessed) is judged without
    // the IdP: refused, counted, and locked out as ever, the IdP down or not.
    let mut got = Vec::new();
    for i in 0..12 {
        got.push(send(build_router(unreachable.clone()), "203.0.113.9:4000", format!("guessed-api-key-{i}")).await);
    }
    assert_eq!(&got[..10], &[401; 10], "a guessed key, the IdP unreachable: {got:?}");
    assert_eq!(got.last(), Some(&429), "a guessed key, the IdP unreachable: {got:?}");
    // The control: tokens refused do lock an address out.
    let forged = sign(Sign::Hs256, Kind::Secret, &json!({"sub": "x", "exp": now() + 600}));
    let mut got = Vec::new();
    for _ in 0..12 {
        got.push(send(build_router(secret.clone()), "203.0.113.8:4000", forged.clone()).await);
    }
    assert_eq!(got.last(), Some(&429), "refused 12 times: {got:?}");
}

/// When the identity provider can't be reached, the keys fetched are used
/// while younger than a day (stale-if-error): a token whose `kid` they have
/// passes, one whose `kid` they don't is 503 (it can't be judged), and past
/// a day nothing is used that old.
#[tokio::test]
async fn keys_held_are_used_while_the_idp_is_down() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let up = Arc::new(AtomicBool::new(true));
    // Down, it answers 502, or (`empty`) 200 with no keys, as some IdPs do
    // in maintenance: either way the keys held stay.
    let empty = Arc::new(AtomicBool::new(false));
    let empty_flag = empty.clone();
    let jwks = json!({"keys": [{"kty": "EC", "crv": "P-256", "x": EC_X, "y": EC_Y, "kid": "k1", "use": "sig"}]});
    let flag = up.clone();
    let idp = axum::Router::new().route(
        "/jwks",
        axum::routing::get(move || {
            let (up, jwks, empty) = (flag.clone(), jwks.clone(), empty_flag.clone());
            async move {
                if up.load(Ordering::SeqCst) {
                    axum::Json(jwks).into_response()
                } else if empty.load(Ordering::SeqCst) {
                    axum::Json(json!({"keys": []})).into_response()
                } else {
                    axum::http::StatusCode::BAD_GATEWAY.into_response()
                }
            }
        }),
    );
    use axum::response::IntoResponse as _;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/jwks", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, idp).await.unwrap() });

    let (state, _dir) = state_with(&format!("jwk_url: \"{url}\"")).await;
    let base = serve(state.clone()).await;
    let c = claims("system/*.rs", None);
    let known = raw_token(json!({"alg": "ES256", "kid": "k1"}), &c, Sign::Es256, false);
    let unknown = raw_token(json!({"alg": "ES256", "kid": "k9"}), &c, Sign::Es256, true);
    assert_eq!(get(&base, "/Observation/o-p1", &known).await.0, 200, "the IdP up");

    up.store(false, Ordering::SeqCst);
    // Past the cache's 15 minutes: the keys are fetched again, and can't be.
    state.jwk_cache.write().await.age(std::time::Duration::from_secs(16 * 60));
    let (s, body) = get(&base, "/Observation/o-p1", &known).await;
    assert_eq!(s, 200, "a known kid, the IdP down, keys 16 minutes old: {body}");
    let (s, body) = get(&base, "/Observation/o-p1", &unknown).await;
    assert_eq!(s, 503, "an unknown kid, the IdP down: {body}");

    // A day on: nothing that old is used.
    state.jwk_cache.write().await.age(std::time::Duration::from_secs(24 * 60 * 60));
    let (s, body) = get(&base, "/Observation/o-p1", &known).await;
    assert_eq!(s, 503, "a known kid, the IdP down, keys a day old: {body}");

    // The IdP back: fetched again (after the wait between tries).
    up.store(true, Ordering::SeqCst);
    state.jwk_cache.write().await.age(std::time::Duration::from_secs(60));
    assert_eq!(get(&base, "/Observation/o-p1", &known).await.0, 200, "the IdP back");

    // An empty key set is a failed fetch: the keys held stay in use.
    up.store(false, Ordering::SeqCst);
    empty.store(true, Ordering::SeqCst);
    state.jwk_cache.write().await.age(std::time::Duration::from_secs(16 * 60));
    let (s, body) = get(&base, "/Observation/o-p1", &known).await;
    assert_eq!(s, 200, "a known kid, the IdP answering no keys: {body}");
    assert!(state.jwk_cache.read().await.age_secs().is_some_and(|a| a >= 16 * 60), "the keys held are the old ones");
    // The operator sees how old they are.
    let metrics = metrics(&base).await;
    let age: u64 = metrics.lines().find_map(|l| l.strip_prefix("sazare_jwks_age_seconds ")).and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("no sazare_jwks_age_seconds in:\n{metrics}"));
    assert!(age >= 16 * 60, "sazare_jwks_age_seconds {age}");
}

/// One fetch at a time: twenty requests needing keys while the IdP is slow
/// make one request to it, not twenty (and tokens with made-up `kid`s,
/// forcing refreshes, don't multiply them either).
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn one_fetch_however_many_requests_need_keys() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let asked = Arc::new(AtomicUsize::new(0));
    let jwks = json!({"keys": [{"kty": "EC", "crv": "P-256", "x": EC_X, "y": EC_Y, "kid": "k1", "use": "sig"}]});
    let count = asked.clone();
    let idp = axum::Router::new().route(
        "/jwks",
        axum::routing::get(move || {
            let (count, jwks) = (count.clone(), jwks.clone());
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                axum::Json(jwks)
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/jwks", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, idp).await.unwrap() });
    let (base, _dir) = start_with(&format!("jwk_url: \"{url}\"")).await;
    let c = claims("system/*.rs", None);
    let known = raw_token(json!({"alg": "ES256", "kid": "k1"}), &c, Sign::Es256, false);
    let made_up = raw_token(json!({"alg": "ES256", "kid": "made-up"}), &c, Sign::Es256, true);

    let mut tasks = Vec::new();
    for i in 0..20 {
        let (base, token) = (base.clone(), if i % 2 == 0 { known.clone() } else { made_up.clone() });
        tasks.push(tokio::spawn(async move { get(&base, "/Observation/o-p1", &token).await.0 }));
    }
    let mut got = Vec::new();
    for t in tasks {
        got.push(t.await.unwrap());
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1, "requests to the IdP for 20 at once: {got:?}");
    assert!(got.iter().step_by(2).all(|&s| s == 200), "known kid: {got:?}");
    assert!(got.iter().skip(1).step_by(2).all(|&s| s == 401), "made-up kid: {got:?}");
}

/// Without `auth.smart` sazare issues no tokens, so it has no SMART
/// configuration to give: 404, whatever verifies the tokens (an identity
/// provider publishes its own). The CapabilityStatement names no OAuth
/// endpoint either (none guessed from the issuer).
#[tokio::test]
async fn no_smart_configuration_without_a_token_endpoint_here() {
    for kind in [Kind::Secret, Kind::RsaFile, Kind::JwksEc] {
        let (base, _dir) = start_with(&key_setting(kind).await).await;
        let r = reqwest::Client::new().get(format!("{base}/.well-known/smart-configuration")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404, "{kind:?}");
        let caps: Value = reqwest::Client::new().get(format!("{base}/metadata")).send().await.unwrap().json().await.unwrap();
        let security = &caps["rest"][0]["security"];
        assert_eq!(security["service"][0]["coding"][0]["code"], "SMART-on-FHIR", "{kind:?}: {security}");
        assert!(security.get("extension").is_none(), "{kind:?}: no OAuth URIs guessed: {security}");
    }
}

/// With `/token` but no client registered, no scope can be granted:
/// `scopes_supported` is left out, not an empty list (which would say no
/// scope is supported). Discovery needs no credentials.
#[tokio::test]
async fn no_clients_no_scopes_supported() {
    let key = format!("secret: \"{SECRET}\"\n  smart:\n    token_endpoint: \"https://sazare.test/token\"");
    let (base, _dir) = start_with(&key).await;
    let r = reqwest::Client::new().get(format!("{base}/.well-known/smart-configuration")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let d: Value = r.json().await.unwrap();
    assert_eq!(d["token_endpoint"], "https://sazare.test/token", "{d}");
    assert!(d.get("scopes_supported").is_none(), "{d}");
    assert!(d.get("code_challenge_methods_supported").is_none(), "{d}");
}
