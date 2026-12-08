//! Every kind of key a token can be verified with (`auth.jwt.secret`,
//! `public_key_file` RSA, EC or Ed25519, `jwk_url` RSA or EC, with or without
//! `alg`):
//! a token it signed is read as the same user (scopes, patient) the
//! authorization matrix (`authz_matrix_test.rs`, HS256) is checked with, and
//! every token it didn't sign as written is refused (401) — `alg: none`, an
//! HMAC made with the public key, another key type's algorithm, `exp`, `nbf`,
//! `iss`, `aud`.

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
    /// `jwk_url` serving the RSA key, `alg: RS256`.
    JwksRsa,
    /// `jwk_url` serving the EC key, `alg: ES256`.
    JwksEc,
    /// `jwk_url` serving the EC key without `alg` (it was taken as RS256).
    JwksEcNoAlg,
}

const KINDS: [Kind; 7] = [Kind::Secret, Kind::RsaFile, Kind::EcFile, Kind::EdFile, Kind::JwksRsa, Kind::JwksEc, Kind::JwksEcNoAlg];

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
            Kind::RsaFile => &[Sign::Rs256, Sign::Ps256],
            Kind::JwksRsa => &[Sign::Rs256],
            Kind::EcFile | Kind::JwksEc | Kind::JwksEcNoAlg => &[Sign::Es256],
            Kind::EdFile => &[Sign::EdDsa],
        }
    }

    fn public_pem(self) -> Vec<u8> {
        match self {
            Kind::Secret => SECRET.as_bytes().to_vec(),
            Kind::RsaFile | Kind::JwksRsa => read("test-rsa-pub.pem"),
            Kind::EdFile => read("test-ed25519-pub.pem"),
            _ => read("test-ec-pub.pem"),
        }
    }
}

async fn serve_jwks(jwk: Value) -> String {
    let jwks = json!({"keys": [jwk]});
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
        Kind::JwksRsa => serve_jwks(json!({"kty": "RSA", "n": rsa_n.trim(), "e": "AQAB", "kid": "k1", "alg": "RS256", "use": "sig"})).await,
        Kind::JwksEc => serve_jwks(json!({"kty": "EC", "crv": "P-256", "x": EC_X, "y": EC_Y, "kid": "k1", "alg": "ES256", "use": "sig"})).await,
        Kind::JwksEcNoAlg => serve_jwks(json!({"kty": "EC", "crv": "P-256", "x": EC_X, "y": EC_Y, "kid": "k1"})).await,
    };
    format!("jwk_url: \"{url}\"")
}

async fn start_with(key: &str) -> (String, TempDir) {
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
        seen_jti: std::sync::Mutex::new(std::collections::HashMap::new()),
        resource_locks: Default::default(),
    });
    let app = build_router(state);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(l, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap();
    });
    let base = format!("http://{addr}");
    seed(&base).await;
    (base, dir)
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
        if matches!(kind, Kind::Secret) {
            // The right algorithm, another secret.
            let other = jsonwebtoken::encode(
                &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
                &c,
                &jsonwebtoken::EncodingKey::from_secret(b"another-secret-of-thirty-two-bytes!!"),
            )
            .unwrap();
            forged.push(("another secret".into(), other));
        }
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
            ("expired", with("exp", json!(now() - 3600))),
            ("not yet valid (nbf)", with("nbf", json!(now() + 3600))),
            ("another issuer", with("iss", json!("https://other-idp.test"))),
            ("without an issuer", with("iss", Value::Null)),
            ("for another audience", with("aud", json!("https://other-server.test"))),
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
}

/// A granular scope (a query on the scope) grants nothing, and the refusal
/// says so: a client holding `patient/Observation.rs?category=…` is not left
/// to guess why it doesn't count. Directly and in a Bundle entry.
#[tokio::test]
async fn a_granular_scope_is_refused_saying_why() {
    let (base, _dir) = start_with(&key_setting(Kind::Secret).await).await;
    let token = sign(Sign::Hs256, Kind::Secret, &claims("patient/Observation.rs?category=laboratory", Some("p1")));
    let (s, body) = get(&base, "/Observation/o-p1", &token).await;
    assert_eq!(s, 403, "{body}");
    let says = |b: &Value| b["issue"][0]["diagnostics"].as_str().unwrap_or_default().to_string();
    assert!(says(&body).contains("patient/Observation.rs?category=laboratory narrows access with a query"), "{body}");
    assert!(says(&body).contains("grants nothing"), "{body}");

    let bundle = json!({"resourceType": "Bundle", "type": "batch",
        "entry": [{"request": {"method": "GET", "url": "Observation/o-p1"}}]});
    let r = reqwest::Client::new().post(&base).bearer_auth(&token).header("Content-Type", "application/fhir+json")
        .body(bundle.to_string()).send().await.unwrap();
    let s = r.status().as_u16();
    let body: Value = r.json().await.unwrap();
    assert_eq!(s, 403, "{body}");
    assert!(says(&body).contains("entry[0]: ") && says(&body).contains("grants nothing"), "{body}");

    // A scope for another type or permission isn't named: it isn't why.
    let other = sign(Sign::Hs256, Kind::Secret, &claims("patient/Condition.rs?category=problem-list-item", Some("p1")));
    let (s, body) = get(&base, "/Observation/o-p1", &other).await;
    assert_eq!(s, 403, "{body}");
    assert!(!says(&body).contains("query"), "{body}");
}
