//! The authorization server, from an app's request to a token used at the
//! FHIR API (design/smart-authorization.md, §5; milestone A2): the user is
//! played by plain HTTP requests, which the pages allow because they hold
//! no script (§5.3). What a browser alone enforces (the CSP, the cookie's
//! attributes) is checked as headers here and walked through in a browser
//! when the pages change.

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

const SECRET: &str = "authorization-flow-test-secret-0123456789";
const ISSUER: &str = "http://localhost:18080";
const AUDIENCE: &str = "http://localhost:18080";
const CALLBACK: &str = "https://app.example/callback";
/// RFC 7636, Appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

/// An Argon2id hash of the lowest cost (the verifier reads the cost from
/// the hash), so the tests don't wait on it.
fn cheap_hash(password: &str) -> String {
    use argon2::password_hash::{rand_core::OsRng, PasswordHasher, SaltString};
    let params = argon2::Params::new(8, 1, 1, None).unwrap();
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
        .unwrap()
        .to_string()
}

fn settings(enabled: bool) -> String {
    format!(
        "auth:\n  enabled: true\n  jwt:\n    issuer: \"{ISSUER}\"\n    audience: \"{AUDIENCE}\"\n    secret: \"{SECRET}\"\n  \
         smart:\n    authorization:\n      enabled: {enabled}\n      apps:\n        \
         - client_id: growth-chart\n          name: \"Growth Chart\"\n          redirect_uris: [\"{CALLBACK}\"]\n          \
         allowed_scopes: [\"launch/patient\", \"patient/*.rs\", \"user/Practitioner.rs\", \"openid\"]\n      users:\n        \
         - username: drsmith\n          password_hash: \"{}\"\n          fhir_user: \"Practitioner/smith\"\n        \
         - username: amy\n          password_hash: \"{}\"\n          fhir_user: \"Patient/a\"\n",
        cheap_hash("smith-pw"),
        cheap_hash("amy-pw")
    )
}

async fn start(yaml: &str) -> (String, TempDir) {
    let dir = TempDir::new().unwrap();
    let base = start_in(yaml, dir.path(), false).await;
    (base, dir)
}

/// A server on a data directory. `as_at_a_start`: with the authorization
/// server's grants in their file there, opened as a start opens them (what
/// a restart keeps and ends); without, in memory.
async fn start_in(yaml: &str, dir: &std::path::Path, as_at_a_start: bool) -> String {
    let mut config: ServerConfig = sazare_server::config::read_yaml(yaml).unwrap();
    config.storage.data_dir = dir.to_path_buf();
    let authorization = match as_at_a_start {
        true => sazare_server::authorization::Authorization::open(&config).unwrap(),
        false => Default::default(),
    };
    let dir = dir.join(format!("store-{}", sazare_authz::session::random_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = &dir;
    let app_names = sazare_server::apps::discover_app_names(&config);
    let state = Arc::new(AppState {
        store: SqliteStore::open(dir.join("r.sqlite")).unwrap(),
        index: Mutex::new(SearchIndex::open(dir.join("i.sqlite")).unwrap()),
        index_readers: sazare_server::Readers::new(sazare_store::IndexReaders::open(dir.join("i.sqlite"), 2).unwrap()),
        index_file: std::sync::RwLock::new(dir.join("i.sqlite")),
        write_gate: Default::default(),
        detached: Default::default(),
        rebuild: Default::default(),
        audit: Arc::new(Mutex::new(AuditLog::open(dir.join("a.sqlite")).unwrap())),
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
        // Started long enough ago that no assertion could be from before.
        seen_jti: sazare_server::smart::SeenAssertions::started_at(
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() - 3600,
        ),
        authorization,
        resource_locks: Default::default(),
        unindexed: Default::default(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_router(state);
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
    format!("http://{addr}")
}

/// Two patients, an Observation of each, and a Practitioner, put with a
/// token made here.
async fn seed(base: &str) {
    let exp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 600;
    let claims = json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "seed", "scope": "system/*.cruds", "exp": exp});
    let token = jsonwebtoken::encode(&jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256), &claims, &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes())).unwrap();
    for (path, body) in [
        ("/Patient/a", json!({"resourceType": "Patient", "id": "a", "name": [{"given": ["Amy"], "family": "Shaw"}]})),
        ("/Patient/b", json!({"resourceType": "Patient", "id": "b", "name": [{"text": "Bob <Lee>"}]})),
        ("/Practitioner/smith", json!({"resourceType": "Practitioner", "id": "smith"})),
        ("/Observation/of-a", json!({"resourceType": "Observation", "id": "of-a", "status": "final", "code": {"text": "w"}, "subject": {"reference": "Patient/a"}})),
        ("/Observation/of-b", json!({"resourceType": "Observation", "id": "of-b", "status": "final", "code": {"text": "w"}, "subject": {"reference": "Patient/b"}})),
        ("/Encounter/enc-a", json!({"resourceType": "Encounter", "id": "enc-a", "status": "finished", "class": {"system": "http://terminology.hl7.org/CodeSystem/v3-ActCode", "code": "AMB"},
            "subject": {"reference": "Patient/a"}, "period": {"start": "2026-12-01T09:00:00Z"}})),
        ("/Encounter/enc-b", json!({"resourceType": "Encounter", "id": "enc-b", "status": "finished", "class": {"system": "http://terminology.hl7.org/CodeSystem/v3-ActCode", "code": "IMP"},
            "subject": {"reference": "Patient/b"}})),
    ] {
        let resp = reqwest::Client::new().put(format!("{base}{path}")).bearer_auth(&token).header("content-type", "application/fhir+json").body(body.to_string()).send().await.unwrap();
        assert_eq!(resp.status(), 201, "{path}");
    }
}

/// What a browser would hold: the session cookie, and no following of
/// redirects (where the server sends the browser is what is looked at).
struct Browser {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

struct Answer {
    status: u16,
    location: Option<String>,
    headers: reqwest::header::HeaderMap,
    body: String,
}

impl Answer {
    /// The value of a hidden field of the page.
    fn field(&self, name: &str) -> String {
        let marker = format!("name=\"{name}\" value=\"");
        let at = self.body.find(&marker).unwrap_or_else(|| panic!("no field `{name}` in: {}", self.body)) + marker.len();
        self.body[at..].split('"').next().unwrap().to_string()
    }
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map(|v| v.to_str().unwrap()).unwrap_or("")
    }
    /// The query of the address the browser is sent to, and the address
    /// without it.
    fn sent_to(&self) -> (String, Vec<(String, String)>) {
        let url = reqwest::Url::parse(self.location.as_deref().unwrap_or_else(|| panic!("not a redirect: {} {}", self.status, self.body))).unwrap();
        let pairs = url.query_pairs().into_owned().collect();
        (format!("{}://{}{}", url.scheme(), url.host_str().unwrap(), url.path()), pairs)
    }
}

fn value(pairs: &[(String, String)], name: &str) -> Option<String> {
    pairs.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
}

impl Browser {
    fn new(base: &str) -> Self {
        let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        Browser { http, base: base.to_string(), cookie: None }
    }

    async fn send(&mut self, request: reqwest::RequestBuilder) -> Answer {
        let request = match &self.cookie {
            Some(cookie) => request.header("cookie", cookie),
            None => request,
        };
        let resp = request.send().await.unwrap();
        let headers = resp.headers().clone();
        if let Some(set) = headers.get("set-cookie") {
            let pair = set.to_str().unwrap().split(';').next().unwrap().to_string();
            self.cookie = if pair.ends_with('=') { None } else { Some(pair) };
        }
        Answer {
            status: resp.status().as_u16(),
            location: headers.get("location").map(|v| v.to_str().unwrap().to_string()),
            headers,
            body: resp.text().await.unwrap(),
        }
    }

    async fn get(&mut self, path_and_query: &str) -> Answer {
        let request = self.http.get(format!("{}{path_and_query}", self.base));
        self.send(request).await
    }

    async fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Answer {
        let request = self.http.post(format!("{}{path}", self.base)).form(fields);
        self.send(request).await
    }
}

/// An authorization request's query: the good one, with `changes` applied
/// (`None` takes a parameter out).
fn authorize_query(scope: &str, changes: &[(&str, Option<&str>)]) -> String {
    let mut params: Vec<(String, String)> = [
        ("response_type", "code"), ("client_id", "growth-chart"), ("redirect_uri", CALLBACK), ("scope", scope),
        ("state", "st/ate 1&x"), ("aud", AUDIENCE), ("code_challenge", CHALLENGE), ("code_challenge_method", "S256"),
    ]
    .iter()
    .map(|(n, v)| (n.to_string(), v.to_string()))
    .collect();
    for (name, value) in changes {
        params.retain(|(n, _)| n != name);
        if let Some(value) = value {
            params.push((name.to_string(), value.to_string()));
        }
    }
    format!("/authorize?{}", serde_urlencoded::to_string(&params).unwrap())
}

async fn token(base: &str, fields: &[(&str, &str)]) -> (u16, Value) {
    let resp = reqwest::Client::new().post(format!("{base}/token")).form(fields).send().await.unwrap();
    (resp.status().as_u16(), resp.json().await.unwrap_or(Value::Null))
}

async fn api(base: &str, token: &str, path: &str) -> (u16, Value) {
    let resp = reqwest::Client::new().get(format!("{base}{path}")).bearer_auth(token).send().await.unwrap();
    (resp.status().as_u16(), resp.json().await.unwrap_or(Value::Null))
}

fn code_fields(code: &str) -> Vec<(&str, &str)> {
    vec![("grant_type", "authorization_code"), ("code", code), ("redirect_uri", CALLBACK), ("code_verifier", VERIFIER), ("client_id", "growth-chart")]
}

/// A standalone launch by a practitioner user, start to end: the request,
/// the login, the consent with a patient picked, the code back at the app
/// with its state, the token, and the token at the FHIR API reaching that
/// patient's data and not another's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_standalone_launch_ends_in_a_token_for_the_patient_picked() {
    let (base, _dir) = start(&settings(true)).await;
    seed(&base).await;
    let mut browser = Browser::new(&base);

    // The app sends the user to /authorize: the login page, and a session.
    let login = browser.get(&authorize_query("launch/patient patient/Observation.rs user/Practitioner.rs openid system/*.cruds", &[])).await;
    assert_eq!(login.status, 200, "{}", login.body);
    assert!(login.body.contains("<h1>Sign in</h1>"), "{}", login.body);
    let session_before = browser.cookie.clone().expect("a session before login");
    assert!(login.header("set-cookie").contains("HttpOnly") && login.header("set-cookie").contains("SameSite=Lax") && login.header("set-cookie").contains("Path=/"));
    assert_eq!(login.header("cache-control"), "no-store");
    assert_eq!(login.header("referrer-policy"), "no-referrer");
    assert_eq!(login.header("content-security-policy"), "default-src 'none'; style-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'");
    assert!(login.header("content-type").starts_with("text/html"));
    let (form_token, request) = (login.field("form_token"), login.field("request"));

    // The stylesheet the page names is served, and is one.
    let style = browser.get("/authorize/style.css").await;
    assert_eq!((style.status, style.header("content-type")), (200, "text/css; charset=utf-8"));

    // The user logs in: the consent page, under a new session.
    let consent = browser.post("/authorize/login", &[("form_token", &form_token), ("request", &request), ("username", "drsmith"), ("password", "smith-pw")]).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    let session_after = browser.cookie.clone().unwrap();
    assert_ne!(session_after, session_before, "a new session id at login");
    assert!(consent.body.contains("<h1>Growth Chart asks for access</h1>") && consent.body.contains("Signed in as drsmith."), "{}", consent.body);
    // Offered: what the app may have and a practitioner may grant. Not a
    // system scope, and not `fhirUser`, which the app doesn't list.
    for offered in ["launch/patient", "patient/Observation.rs", "user/Practitioner.rs", "openid"] {
        assert!(consent.body.contains(&format!("name=\"scope\" value=\"{offered}\"")), "{offered}: {}", consent.body);
    }
    assert!(!consent.body.contains("fhirUser") && !consent.body.contains("system/"), "{}", consent.body);
    // The patients of the store, by name, escaped.
    assert!(consent.body.contains("value=\"a\"> Amy Shaw (a)") && consent.body.contains("value=\"b\"> Bob &lt;Lee&gt; (b)"), "{}", consent.body);
    // The consent page's forms may end at the app's origin, and only there.
    assert_eq!(consent.header("content-security-policy"), "default-src 'none'; style-src 'self'; form-action 'self' https://app.example; frame-ancestors 'none'; base-uri 'none'");
    let (form_token, request) = (consent.field("form_token"), consent.field("request"));

    // Allowed, for patient a, without the practitioner scope.
    let allowed = browser.post("/authorize/consent", &[("form_token", &form_token), ("request", &request), ("scope", "launch/patient"),
        ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    assert_eq!(allowed.status, 303, "{}", allowed.body);
    let (address, query) = allowed.sent_to();
    assert_eq!(address, CALLBACK);
    assert_eq!(value(&query, "state").as_deref(), Some("st/ate 1&x"), "the state exact");
    let code = value(&query, "code").expect("a code");
    assert_eq!(query.len(), 2, "{query:?}");

    // The app exchanges the code.
    let (status, body) = token(&base, &code_fields(&code)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!((&body["token_type"], &body["scope"], &body["patient"]), (&json!("Bearer"), &json!("launch/patient patient/Observation.rs"), &json!("a")));
    assert_eq!(body["expires_in"], 300);
    let access = body["access_token"].as_str().unwrap();

    // And uses the token: patient a's Observations, and nothing else.
    let (status, found) = api(&base, access, "/Observation").await;
    assert_eq!(status, 200, "{found}");
    let ids: Vec<&str> = found["entry"].as_array().unwrap().iter().map(|e| e["resource"]["id"].as_str().unwrap()).collect();
    assert_eq!((ids, &found["total"]), (vec!["of-a"], &json!(1)));
    assert_eq!(api(&base, access, "/Observation/of-a").await.0, 200);
    assert_eq!(api(&base, access, "/Observation/of-b").await.0, 404, "another patient's");
    assert_eq!(api(&base, access, "/Practitioner/smith").await.0, 403, "a scope that wasn't ticked");
    assert_eq!(api(&base, access, "/Patient/a").await.0, 403, "a scope that wasn't asked");

    // The code again: nothing.
    let (status, body) = token(&base, &code_fields(&code)).await;
    assert_eq!((status, &body["error"]), (400, &json!("invalid_grant")), "{body}");
    assert!(body.get("access_token").is_none());
    // The consent again (the browser's back button): the request is gone.
    let again = browser.post("/authorize/consent", &[("form_token", &form_token), ("request", &request), ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    assert_eq!((again.status, again.location.clone()), (400, None), "{}", again.body);

    // Logged in already, the next request goes straight to consent; and
    // the old session finds nothing.
    let next = browser.get(&authorize_query("patient/Observation.rs", &[])).await;
    assert!(next.status == 200 && next.body.contains("asks for access"), "{}", next.body);
    let mut old = Browser::new(&base);
    old.cookie = Some(session_before);
    let stale = old.post("/authorize/consent", &[("form_token", &next.field("form_token")), ("request", &next.field("request")), ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    assert_eq!((stale.status, stale.location), (403, None), "the session from before the login");
}

/// A patient user: offered their own record alone, to read; and denying
/// tells the app so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_patient_user_grants_their_own_record_and_no_other() {
    let (base, _dir) = start(&settings(true)).await;
    seed(&base).await;
    let mut browser = Browser::new(&base);
    let login = browser.get(&authorize_query("launch/patient patient/Observation.rs patient/Observation.cruds user/Practitioner.rs", &[])).await;
    let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "amy"), ("password", "amy-pw")]).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    // Their own record, picked already; no other patient, no write, no
    // `user/` scope.
    assert!(consent.body.contains("name=\"patient\" value=\"a\" checked> Amy Shaw (a)"), "{}", consent.body);
    assert!(!consent.body.contains("value=\"b\"") && !consent.body.contains("cruds") && !consent.body.contains("user/"), "{}", consent.body);
    let (form_token, request) = (consent.field("form_token"), consent.field("request"));

    // Another patient picked, or a scope that wasn't offered: refused on a
    // page, nothing sent to the app, and the request is over.
    let other = browser.post("/authorize/consent", &[("form_token", &form_token), ("request", &request), ("scope", "patient/Observation.rs"), ("patient", "b"), ("decision", "allow")]).await;
    assert_eq!((other.status, other.location.clone()), (400, None), "{}", other.body);
    let over = browser.post("/authorize/consent", &[("form_token", &form_token), ("request", &request), ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    assert_eq!((over.status, over.location), (400, None));
    for tampered in ["patient/Observation.cruds", "user/Practitioner.rs", "patient/*.rs", "system/*.cruds"] {
        let again = browser.get(&authorize_query("launch/patient patient/Observation.rs", &[])).await;
        let refused = browser.post("/authorize/consent", &[("form_token", &again.field("form_token")), ("request", &again.field("request")),
            ("scope", tampered), ("patient", "a"), ("decision", "allow")]).await;
        assert_eq!((refused.status, refused.location), (400, None), "{tampered}");
    }

    // Granted as offered: a token for their own record.
    let again = browser.get(&authorize_query("launch/patient patient/Observation.rs", &[])).await;
    let (form_token, request) = (again.field("form_token"), again.field("request"));
    // No patient picked: the page again, with the request still waiting.
    let pick = browser.post("/authorize/consent", &[("form_token", &form_token), ("request", &request), ("scope", "patient/Observation.rs"), ("decision", "allow")]).await;
    assert!(pick.status == 200 && pick.body.contains("Choose the patient this is for."), "{}", pick.body);
    let allowed = browser.post("/authorize/consent", &[("form_token", &form_token), ("request", &request), ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    let code = value(&allowed.sent_to().1, "code").unwrap();
    let (status, body) = token(&base, &code_fields(&code)).await;
    assert_eq!((status, &body["patient"], &body["scope"]), (200, &json!("a"), &json!("patient/Observation.rs")), "{body}");
    let access = body["access_token"].as_str().unwrap();
    assert_eq!(api(&base, access, "/Observation/of-a").await.0, 200);
    assert_eq!(api(&base, access, "/Observation/of-b").await.0, 404);

    // Denied: the app is told, with its state, and gets no code.
    let again = browser.get(&authorize_query("patient/Observation.rs", &[])).await;
    let denied = browser.post("/authorize/consent", &[("form_token", &again.field("form_token")), ("request", &again.field("request")),
        ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "deny")]).await;
    let (address, query) = denied.sent_to();
    assert_eq!((address.as_str(), value(&query, "error").as_deref(), value(&query, "state").as_deref()), (CALLBACK, Some("access_denied"), Some("st/ate 1&x")));
    assert_eq!(value(&query, "code"), None);
    // Nothing ticked is a denial too.
    let again = browser.get(&authorize_query("patient/Observation.rs", &[])).await;
    let nothing = browser.post("/authorize/consent", &[("form_token", &again.field("form_token")), ("request", &again.field("request")), ("patient", "a"), ("decision", "allow")]).await;
    assert_eq!(value(&nothing.sent_to().1, "error").as_deref(), Some("access_denied"));
    // Nothing of what is asked can be granted by this user: the app is told.
    let none = browser.get(&authorize_query("user/Practitioner.rs system/*.rs", &[])).await;
    assert_eq!(value(&none.sent_to().1, "error").as_deref(), Some("invalid_scope"), "{}", none.body);
}

/// What is refused on the way, and where: on a page until the app and its
/// address are known, at the app after; a form with another session's
/// token; a wrong password; a code with the wrong verifier.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_wrong_is_refused_where_it_can_do_no_harm() {
    let (base, _dir) = start(&settings(true)).await;
    seed(&base).await;
    let mut browser = Browser::new(&base);
    let scope = "launch/patient patient/Observation.rs";

    // Open redirect: an app or an address that isn't registered is answered
    // here, and the browser sent nowhere.
    for (what, changes) in [
        ("an unknown app", vec![("client_id", Some("stranger"))]),
        ("another address", vec![("redirect_uri", Some("https://evil.example/callback"))]),
        ("the address with a query", vec![("redirect_uri", Some("https://app.example/callback?x=1"))]),
        ("no address", vec![("redirect_uri", None)]),
    ] {
        let refused = browser.get(&authorize_query(scope, &changes)).await;
        assert_eq!((refused.status, refused.location.clone()), (400, None), "{what}: {}", refused.body);
        assert!(refused.header("content-type").starts_with("text/html") && !refused.body.contains("evil.example"), "{what}");
    }
    // A parameter twice, in the query, and one in the query and one in the
    // body of a POST.
    let twice = browser.get(&format!("{}&redirect_uri=https%3A%2F%2Fevil.example%2F", authorize_query(scope, &[]))).await;
    assert_eq!((twice.status, twice.location), (400, None));
    let query = authorize_query(scope, &[]);
    let request = browser.http.post(format!("{base}{query}")).form(&[("state", "another")]);
    let twice = browser.send(request).await;
    assert_eq!((twice.status, twice.location), (400, None), "one in the query, one in the body");
    // POST with the parameters in the body is the same request.
    let request = browser.http.post(format!("{base}/authorize")).form(&[
        ("response_type", "code"), ("client_id", "growth-chart"), ("redirect_uri", CALLBACK), ("scope", scope),
        ("state", "s"), ("aud", AUDIENCE), ("code_challenge", CHALLENGE), ("code_challenge_method", "S256"),
    ]);
    let posted = browser.send(request).await;
    assert!(posted.status == 200 && posted.body.contains("Sign in"), "{}", posted.body);

    // Past the address: back to the app, with the error and the state.
    for (what, changes, error) in [
        ("no PKCE", vec![("code_challenge", None)], "invalid_request"),
        ("plain", vec![("code_challenge_method", Some("plain"))], "invalid_request"),
        ("the implicit flow", vec![("response_type", Some("token"))], "unsupported_response_type"),
        ("another server's aud", vec![("aud", Some("https://other.example/fhir"))], "invalid_request"),
        ("an EHR launch", vec![("launch", Some("xyz"))], "invalid_request"),
    ] {
        let refused = browser.get(&authorize_query(scope, &changes)).await;
        assert_eq!(refused.status, 303, "{what}: {}", refused.body);
        let (address, query) = refused.sent_to();
        assert_eq!((address.as_str(), value(&query, "error").as_deref(), value(&query, "state").as_deref()), (CALLBACK, Some(error), Some("st/ate 1&x")), "{what}");
    }

    // The login form: with no session, another session's token, or none.
    let login = browser.get(&authorize_query(scope, &[])).await;
    let (form_token, request) = (login.field("form_token"), login.field("request"));
    let mut other = Browser::new(&base);
    let others = other.get(&authorize_query(scope, &[])).await;
    for (what, cookie, token) in [
        ("no session", None, form_token.clone()),
        ("another session's token", browser.cookie.clone(), others.field("form_token")),
        ("no token", browser.cookie.clone(), String::new()),
        ("another session with this one's token", other.cookie.clone(), form_token.clone()),
    ] {
        let mut b = Browser::new(&base);
        b.cookie = cookie;
        let refused = b.post("/authorize/login", &[("form_token", &token), ("request", &request), ("username", "drsmith"), ("password", "smith-pw")]).await;
        assert_eq!(refused.status, 403, "{what}: {}", refused.body);
        assert!(b.cookie.as_ref().is_none_or(|c| Some(c) == browser.cookie.as_ref() || Some(c) == other.cookie.as_ref()), "{what}: no new session");
    }
    // A wrong password and an unknown user: one answer, and no session
    // changes.
    let before = browser.cookie.clone();
    let unknown = browser.post("/authorize/login", &[("form_token", &form_token), ("request", &request), ("username", "nobody"), ("password", "smith-pw")]).await;
    let wrong = browser.post("/authorize/login", &[("form_token", &form_token), ("request", &request), ("username", "drsmith"), ("password", "wrong")]).await;
    assert_eq!((wrong.status, unknown.status), (401, 401));
    let said = |a: &Answer| a.body[a.body.find("role=\"alert\">").unwrap()..].split('<').next().unwrap().to_string();
    assert_eq!(said(&wrong), said(&unknown));
    assert_eq!(browser.cookie, before);
    // Too soon after a failure for that name: told to wait, at once, the
    // right password or not. (The wait is counted in whole seconds: if the
    // second turned between the two posts, the next one is a failure of its
    // own, and the one after it is too soon.)
    let mut soon = browser.post("/authorize/login", &[("form_token", &form_token), ("request", &request), ("username", "drsmith"), ("password", "wrong")]).await;
    if soon.status == 401 {
        soon = browser.post("/authorize/login", &[("form_token", &form_token), ("request", &request), ("username", "drsmith"), ("password", "wrong")]).await;
    }
    let wait: u64 = soon.header("retry-after").parse().unwrap_or_else(|_| panic!("{} {}", soon.status, soon.body));
    assert!(soon.status == 429 && (1..=2).contains(&wait), "{} {wait}", soon.status);
    let right = browser.post("/authorize/login", &[("form_token", &form_token), ("request", &request), ("username", "drsmith"), ("password", "smith-pw")]).await;
    assert_eq!(right.status, 429, "the right password, too soon: {}", right.body);
    assert_eq!(browser.cookie, before);
    tokio::time::sleep(std::time::Duration::from_millis(wait * 1000 + 100)).await;
    let consent = browser.post("/authorize/login", &[("form_token", &form_token), ("request", &request), ("username", "drsmith"), ("password", "smith-pw")]).await;
    assert_eq!(consent.status, 200, "{}", consent.body);

    // The consent form with another session's token, or by a session where
    // nobody is logged in.
    let (form_token, request) = (consent.field("form_token"), consent.field("request"));
    let refused = other.post("/authorize/consent", &[("form_token", &form_token), ("request", &request), ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    assert_eq!((refused.status, refused.location), (403, None));
    let refused = other.post("/authorize/consent", &[("form_token", &others.field("form_token")), ("request", &others.field("request")), ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    assert_eq!((refused.status, refused.location), (403, None), "nobody logged in");

    // A code with another verifier, by another app, or at another address:
    // no token, and the code is used up.
    for (what, change) in [("code_verifier", "x".repeat(43)), ("client_id", "stranger".to_string()), ("redirect_uri", "https://app.example/other".to_string())] {
        let again = browser.get(&authorize_query(scope, &[])).await;
        let allowed = browser.post("/authorize/consent", &[("form_token", &again.field("form_token")), ("request", &again.field("request")),
            ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
        let code = value(&allowed.sent_to().1, "code").unwrap();
        let mut fields = code_fields(&code);
        fields.retain(|(n, _)| *n != what);
        fields.push((what, &change));
        let (status, body) = token(&base, &fields).await;
        assert!(status == 400 || status == 401, "{what}: {status} {body}");
        assert!(body.get("access_token").is_none(), "{what}: {body}");
        if what != "client_id" {
            let (status, body) = token(&base, &code_fields(&code)).await;
            assert_eq!((status, &body["error"]), (400, &json!("invalid_grant")), "{what}: used up: {body}");
        }
    }
    // A parameter twice at the token endpoint.
    let mut fields = code_fields("x");
    fields.push(("code_verifier", VERIFIER));
    assert_eq!(token(&base, &fields).await.1["error"], "invalid_request");
}

/// The well-known document says what the authorization server offers when
/// it is on, and nothing of it when it is off; and off, no route of it
/// exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_and_the_routes_follow_the_switch() {
    let (on, _d1) = start(&settings(true)).await;
    let (off, _d2) = start(&settings(false)).await;
    let document = |base: String| async move { reqwest::get(format!("{base}/.well-known/smart-configuration")).await.unwrap().json::<Value>().await.unwrap() };
    let list = |d: &Value, key: &str| -> Vec<String> { d[key].as_array().map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect()).unwrap_or_default() };

    let d = document(on.clone()).await;
    assert_eq!(d["authorization_endpoint"], format!("{ISSUER}/authorize"));
    assert_eq!(d["token_endpoint"], format!("{ISSUER}/token"));
    assert_eq!(list(&d, "grant_types_supported"), ["authorization_code", "client_credentials", "refresh_token"]);
    assert_eq!(list(&d, "code_challenge_methods_supported"), ["S256"]);
    assert_eq!(
        list(&d, "capabilities"),
        ["launch-ehr", "launch-standalone", "client-public", "client-confidential-asymmetric", "sso-openid-connect",
         "context-ehr-patient", "context-ehr-encounter", "context-standalone-patient",
         "permission-patient", "permission-user", "permission-offline", "permission-online", "permission-v1", "permission-v2",
         "authorize-post"]
    );
    // What an app may be granted: its list as written, and, for the scope
    // of every type, each type's that has a US Core profile.
    let supported = list(&d, "scopes_supported");
    for as_written in ["launch/patient", "openid", "patient/*.rs", "user/Practitioner.rs"] {
        assert!(supported.contains(&as_written.to_string()), "{as_written}: {supported:?}");
    }
    assert!(supported.iter().all(|s| ["launch/patient", "openid", "user/Practitioner.rs"].contains(&s.as_str()) || s.starts_with("patient/")), "{supported:?}");
    assert!(supported.contains(&"patient/Observation.rs".to_string()) && supported.len() > 20, "{supported:?}");

    let d = document(off.clone()).await;
    assert!(d.get("authorization_endpoint").is_none() && d.get("code_challenge_methods_supported").is_none(), "{d}");
    assert_eq!(list(&d, "grant_types_supported"), ["client_credentials"]);
    assert_eq!(list(&d, "capabilities"), ["client-confidential-asymmetric", "permission-v1", "permission-v2"]);
    let mut browser = Browser::new(&off);
    for path in [authorize_query("patient/Observation.rs", &[]), "/authorize/style.css".to_string()] {
        assert_eq!(browser.get(&path).await.status, 404, "{path}");
    }
    for path in ["/authorize", "/authorize/login", "/authorize/consent"] {
        assert_eq!(browser.post(path, &[("form_token", "x")]).await.status, 404, "{path}");
    }
    assert!(browser.cookie.is_none(), "no session without the authorization server");
    // And a code is no grant type there.
    let (status, body) = token(&off, &code_fields("x")).await;
    assert_eq!((status, &body["error"]), (400, &json!("unsupported_grant_type")), "{body}");
}

// ---- the rows of ci/smart_requirements.tsv that milestone A2 answers --------
//
// Each test says which rows it holds (`requirement:`), and the table's check
// reads that and the test run's results (ci/smart_requirements.py).

const RS384_PEM: &str = include_str!("fixtures/smart_client_rs384.pem");
const RS384_JWK: &str = r#"{"kty":"RSA","alg":"RS384","use":"sig","kid":"rs384-1","n":"2vD05j6ZZjXPw-Z8lc_6xFwfpFGKOjt3d6I-bGNCccA-yQGGe902YMY-1ZAwuKfxr6Ya_TdDHCTY3h0PGDuAYYyzkyiqllcqaRmS58xhanlUaDIDwQhXX7yr3eC-tOQSqdiYvsrkMxtIIGYXpXee-wfgZYJ9BHQRY_rLPfgUV_6GM7gg3Zl7SxZwpAXBF9Lcp2HCXyCiLDfZ33m15MkSKAqw0lwc6YpL6GJ9wBmcPzaWBzcYos1iU82X34bnVNPvryWNNNHHmc4-XmUj4npsNmqeXEuLetqyTDZsVA1V6CLTT0MhEPymW7FQin2qpglu96xTi3z94AjFrSPAtyzNvQ","e":"AQAB"}"#;

/// As `settings(true)`, with an app that may have any `patient/` or `user/`
/// scope that reads, and a backend client registered for US Core's
/// `system/` scopes, one by one (a backend client's list is compared as
/// whole strings).
fn wide_settings() -> String {
    let system: Vec<String> = us_core_types().into_iter().map(|(_, t)| format!("system/{t}.rs")).collect();
    settings(true).replace("\"user/Practitioner.rs\", \"openid\"", "\"user/*.rs\", \"offline_access\", \"online_access\", \"openid\", \"fhirUser\", \"launch\", \"launch/encounter\"")
        .replacen("          redirect_uris:", "          launch_uri: \"https://app.example/launch\"\n          redirect_uris:", 1)
        + &format!(
            "    backend_clients:\n      - client_id: backend\n        jwks: {{\"keys\": [{RS384_JWK}]}}\n        allowed_scopes: {}\n",
            json!(system)
        )
}

/// A standalone launch up to the app's `redirect_uri`: the user logs in,
/// ticks `ticked` (all that is offered, for `None`) and picks `patient`.
/// The answer that sends the browser back.
async fn launch(base: &str, user: (&str, &str), scope: &str, ticked: Option<&[&str]>, patient: Option<&str>) -> Answer {
    let mut browser = Browser::new(base);
    let login = browser.get(&authorize_query(scope, &[])).await;
    assert_eq!(login.status, 200, "{}", login.body);
    let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", user.0), ("password", user.1)]).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    let offered: Vec<String> = consent.body.match_indices("name=\"scope\" value=\"").map(|(i, m)| consent.body[i + m.len()..].split('"').next().unwrap().to_string()).collect();
    let (form_token, request) = (consent.field("form_token"), consent.field("request"));
    let mut fields: Vec<(&str, &str)> = vec![("form_token", &form_token), ("request", &request), ("decision", "allow")];
    match ticked {
        Some(ticked) => fields.extend(ticked.iter().map(|s| ("scope", *s))),
        None => fields.extend(offered.iter().map(|s| ("scope", s.as_str()))),
    }
    if let Some(patient) = patient {
        fields.push(("patient", patient));
    }
    browser.post("/authorize/consent", &fields).await
}

/// The token endpoint's answer whole: status, headers, body as text.
async fn exchange(base: &str, fields: &[(&str, &str)]) -> (u16, reqwest::header::HeaderMap, String) {
    let resp = reqwest::Client::new().post(format!("{base}/token")).form(fields).send().await.unwrap();
    (resp.status().as_u16(), resp.headers().clone(), resp.text().await.unwrap())
}

/// A launch through to the token response's JSON.
async fn token_of(base: &str, user: (&str, &str), scope: &str, ticked: Option<&[&str]>, patient: Option<&str>) -> Value {
    let back = launch(base, user, scope, ticked, patient).await;
    let code = value(&back.sent_to().1, "code").unwrap_or_else(|| panic!("no code: {:?}", back.location));
    let (status, _, body) = exchange(base, &code_fields(&code)).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

const SMITH: (&str, &str) = ("drsmith", "smith-pw");
const AMY: (&str, &str) = ("amy", "amy-pw");

async fn well_known(base: &str) -> Value {
    reqwest::get(format!("{base}/.well-known/smart-configuration")).await.unwrap().json().await.unwrap()
}

fn listed(document: &Value, key: &str) -> Vec<String> {
    document[key].as_array().unwrap_or_else(|| panic!("{key}: {document}")).iter().map(|v| v.as_str().unwrap().to_string()).collect()
}

/// PKCE: S256 and never plain, said in discovery and held at the request;
/// and the verifier is there and right when the code is exchanged.
///
/// requirement: app-launch-14, app-launch-15, app-launch-31, conformance-394
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pkce_is_s256_and_the_verifier_is_checked_at_the_exchange() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    assert_eq!(listed(&well_known(&base).await, "code_challenge_methods_supported"), ["S256"]);
    let mut browser = Browser::new(&base);
    // S256 is taken; plain, or a challenge with no method (plain by RFC 7636's default), is not.
    assert_eq!(browser.get(&authorize_query("patient/Observation.rs", &[])).await.status, 200);
    for (what, changes) in [
        ("plain", vec![("code_challenge_method", Some("plain"))]),
        ("no method", vec![("code_challenge_method", None)]),
        ("plain, the challenge being the verifier", vec![("code_challenge_method", Some("plain")), ("code_challenge", Some(VERIFIER))]),
        ("no challenge at all", vec![("code_challenge", None), ("code_challenge_method", None)]),
    ] {
        let refused = browser.get(&authorize_query("patient/Observation.rs", &changes)).await;
        assert_eq!(value(&refused.sent_to().1, "error").as_deref(), Some("invalid_request"), "{what}");
        assert_eq!(value(&refused.sent_to().1, "code"), None, "{what}");
    }
    // At the exchange: no verifier, an empty one, another one, the challenge itself.
    for (what, verifier) in [("none", None), ("empty", Some("")), ("another", Some("x-x-x-x-x-x-x-x-x-x-x-x-x-x-x-x-x-x-x-x-x-x")), ("the challenge", Some(CHALLENGE))] {
        let back = launch(&base, AMY, "patient/Observation.rs", None, Some("a")).await;
        let code = value(&back.sent_to().1, "code").unwrap();
        let mut fields = code_fields(&code);
        fields.retain(|(n, _)| *n != "code_verifier");
        if let Some(verifier) = verifier {
            fields.push(("code_verifier", verifier));
        }
        let (status, _, body) = exchange(&base, &fields).await;
        assert_eq!(status, 400, "{what}: {body}");
        assert!(!body.contains("access_token"), "{what}: {body}");
    }
    // Control: the verifier the challenge was made from.
    assert!(token_of(&base, AMY, "patient/Observation.rs", None, Some("a")).await["access_token"].is_string());
}

/// A page of any origin reads discovery, and reaches the token endpoint and
/// the FHIR API: a browser-based app's origin is among them (sazare keeps
/// no list of origins; README, Authorization, says what that rests on).
///
/// requirement: app-launch-16, app-launch-17
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browser_based_app_reads_discovery_and_reaches_the_token_endpoint_and_the_api() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let c = reqwest::Client::new();
    let origin = "https://app.example";
    let allowed = |r: &reqwest::Response| r.headers().get("access-control-allow-origin").map(|v| v.to_str().unwrap().to_string());
    for path in ["/.well-known/smart-configuration", "/metadata"] {
        let resp = c.get(format!("{base}{path}")).header("origin", origin).send().await.unwrap();
        assert_eq!((resp.status().as_u16(), allowed(&resp).as_deref()), (200, Some("*")), "{path}");
        // Any other origin too.
        let resp = c.get(format!("{base}{path}")).header("origin", "https://elsewhere.example").send().await.unwrap();
        assert_eq!(allowed(&resp).as_deref(), Some("*"), "{path}");
    }
    // The preflight a browser sends before a token request or an API call
    // with a bearer token, and the answers themselves.
    for (path, method, headers) in [("/token", "POST", "content-type"), ("/Observation", "GET", "authorization")] {
        let pre = c.request(reqwest::Method::OPTIONS, format!("{base}{path}")).header("origin", origin)
            .header("access-control-request-method", method).header("access-control-request-headers", headers).send().await.unwrap();
        assert!(pre.status().is_success(), "{path}: {}", pre.status());
        assert_eq!(allowed(&pre).as_deref(), Some("*"), "{path}");
        let methods = pre.headers()["access-control-allow-methods"].to_str().unwrap().to_string();
        assert!(methods.contains(method), "{path}: {methods}");
        let wanted = pre.headers()["access-control-allow-headers"].to_str().unwrap().to_lowercase();
        assert!(wanted == "*" || wanted.contains(headers), "{path}: {wanted}");
    }
    let back = launch(&base, AMY, "patient/Observation.rs", None, Some("a")).await;
    let code = value(&back.sent_to().1, "code").unwrap();
    let resp = c.post(format!("{base}/token")).header("origin", origin).form(&code_fields(&code)).send().await.unwrap();
    assert_eq!((resp.status().as_u16(), allowed(&resp).as_deref()), (200, Some("*")));
    let token: Value = resp.json().await.unwrap();
    let resp = c.get(format!("{base}/Observation")).header("origin", origin).bearer_auth(token["access_token"].as_str().unwrap()).send().await.unwrap();
    assert_eq!((resp.status().as_u16(), allowed(&resp).as_deref()), (200, Some("*")));
}

/// An app is registered with the authorization server before it asks: its
/// `client_id`, and the complete address it may be sent back to. One that
/// isn't registered, or an address that isn't the registered one whole, is
/// refused; and a registration without a `client_id` or an address is not
/// taken.
///
/// requirement: app-launch-18, app-launch-24
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_is_registered_with_its_client_id_and_its_complete_address() {
    let (base, _dir) = start(&wide_settings()).await;
    let mut browser = Browser::new(&base);
    assert_eq!(browser.get(&authorize_query("patient/Observation.rs", &[])).await.status, 200, "control: the registered app and address");
    for (what, changes) in [
        ("an app that isn't registered", vec![("client_id", Some("stranger"))]),
        ("the registered address with a path added", vec![("redirect_uri", Some("https://app.example/callback/x"))]),
        ("the registered address with a query added", vec![("redirect_uri", Some("https://app.example/callback?a=b"))]),
        ("the registered host with another path", vec![("redirect_uri", Some("https://app.example/other"))]),
        ("the registered address over http", vec![("redirect_uri", Some("http://app.example/callback"))]),
    ] {
        let refused = browser.get(&authorize_query("patient/Observation.rs", &changes)).await;
        assert_eq!((refused.status, refused.location), (400, None), "{what}");
    }
    // The registration itself, as the server loads it.
    let registered = |app: &str| {
        let yaml = settings(true).replace("        - client_id: growth-chart\n          name: \"Growth Chart\"\n          redirect_uris: [\"https://app.example/callback\"]\n", app);
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.yaml");
        // The cheap hashes of these tests are Argon2 hashes as any other.
        std::fs::write(&file, yaml).unwrap();
        ServerConfig::load(Some(file.to_str().unwrap())).map(|_| ()).map_err(|e| e.to_string())
    };
    let app = |id: &str, uris: &str| format!("        - {id}name: \"Growth Chart\"\n          redirect_uris: {uris}\n");
    assert_eq!(registered(&app("client_id: growth-chart\n          ", "[\"https://app.example/callback\"]")), Ok(()), "control");
    assert!(registered(&app("", "[\"https://app.example/callback\"]")).unwrap_err().contains("client_id"));
    assert!(registered(&app("client_id: \"\"\n          ", "[\"https://app.example/callback\"]")).unwrap_err().contains("client_id"));
    assert!(registered(&app("client_id: growth-chart\n          ", "[]")).unwrap_err().contains("redirect_uri"));
    assert!(registered(&app("client_id: growth-chart\n          ", "[\"/callback\"]")).unwrap_err().contains("not an absolute URL"));
}

/// The authorization endpoint takes a GET and a POST; the decision goes to
/// the app by the browser being sent to its `redirect_uri`: with a `code`
/// when access is granted, with an error when it is denied.
///
/// requirement: app-launch-48, app-launch-49, app-launch-53, app-launch-54, app-launch-56, app-launch-57
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_decision_reaches_the_app_at_its_redirect_uri() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    // GET, and POST with the same parameters as a form: the login page.
    let mut browser = Browser::new(&base);
    let by_get = browser.get(&authorize_query("patient/Observation.rs", &[])).await;
    let query = authorize_query("patient/Observation.rs", &[]);
    let params: Vec<(String, String)> = serde_urlencoded::from_str(query.split_once('?').unwrap().1).unwrap();
    let request = browser.http.post(format!("{base}/authorize")).form(&params);
    let by_post = browser.send(request).await;
    for (how, answer) in [("GET", &by_get), ("POST", &by_post)] {
        assert!(answer.status == 200 && answer.body.contains("<h1>Sign in</h1>"), "{how}: {} {}", answer.status, answer.body);
    }
    // And a POST goes on to a code as a GET does.
    let consent = browser.post("/authorize/login", &[("form_token", &by_post.field("form_token")), ("request", &by_post.field("request")), ("username", "amy"), ("password", "amy-pw")]).await;
    let granted = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")),
        ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    // Granted: the browser is sent (a redirect) to the registered address, with the code.
    assert_eq!(granted.status, 303);
    let (address, query) = granted.sent_to();
    assert_eq!(address, CALLBACK);
    let code = value(&query, "code").expect("a code");
    assert!(code.len() >= 43 && value(&query, "error").is_none(), "{query:?}");
    // The code is the one the server made: it is exchanged.
    assert_eq!(exchange(&base, &code_fields(&code)).await.0, 200);
    // Denied: sent to the same address, with an error and no code.
    let again = browser.get(&authorize_query("patient/Observation.rs", &[])).await;
    let denied = browser.post("/authorize/consent", &[("form_token", &again.field("form_token")), ("request", &again.field("request")),
        ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "deny")]).await;
    assert_eq!(denied.status, 303);
    let (address, query) = denied.sent_to();
    assert_eq!((address.as_str(), value(&query, "error").as_deref(), value(&query, "code")), (CALLBACK, Some("access_denied"), None));
}

/// The `state` comes back exact; and what the capabilities listed say is
/// so: a standalone launch, by POST too, of a public app that authenticates
/// with nothing, with the patient asked for by `launch/patient` given in
/// the token response; and the document names the authorization endpoint.
///
/// requirement: app-launch-59, conformance-353, conformance-354, conformance-355, conformance-363, conformance-383
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_capabilities_say_is_so() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let document = well_known(&base).await;
    let capabilities = listed(&document, "capabilities");
    for capability in ["launch-standalone", "authorize-post", "client-public", "context-standalone-patient"] {
        assert!(capabilities.contains(&capability.to_string()), "{capability}: {capabilities:?}");
    }
    // launch-standalone: the document names where a launch begins, and one
    // begun there, with no EHR and no `launch` parameter, ends in a token.
    assert_eq!(document["authorization_endpoint"], format!("{ISSUER}/authorize"));
    // The state, exact, with what a URL could mangle.
    for state in ["st/ate 1&x", "a+b%20c=d#e", "日本語 ✓", "x".repeat(300).as_str()] {
        let mut browser = Browser::new(&base);
        let login = browser.get(&authorize_query("launch/patient patient/Observation.rs", &[("state", Some(state))])).await;
        let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "amy"), ("password", "amy-pw")]).await;
        let back = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")),
            ("scope", "launch/patient"), ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
        assert_eq!(value(&back.sent_to().1, "state").as_deref(), Some(state));
    }
    // client-public: the exchange carries nothing that authenticates the
    // app (no secret, no assertion, no Authorization header): its client_id
    // and the verifier. context-standalone-patient: `launch/patient` asked,
    // `patient` in the token response.
    let body = token_of(&base, SMITH, "launch/patient user/Observation.rs", None, Some("b")).await;
    assert_eq!(body["patient"], "b", "{body}");
    assert_eq!(body["scope"], "launch/patient user/Observation.rs");
    // authorize-post: the request by POST (the test above takes it to a code).
    let mut browser = Browser::new(&base);
    let query = authorize_query("patient/Observation.rs", &[]);
    let params: Vec<(String, String)> = serde_urlencoded::from_str(query.split_once('?').unwrap().1).unwrap();
    let request = browser.http.post(format!("{base}/authorize")).form(&params);
    assert_eq!(browser.send(request).await.status, 200);
}

/// The token response: a JSON object in the entity body with the access
/// token, `Bearer`, and the scope authorized, which may be less than was
/// asked; or, refused, a JSON object that says so. The token is a string a
/// bearer token may be.
///
/// requirement: app-launch-73, app-launch-74, app-launch-75, app-launch-78, app-launch-84, app-launch-85
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_token_response_is_a_json_object_with_the_token_its_type_and_its_scope() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    // Asked for more than is granted: a scope the app may not have, and one
    // the user leaves unticked.
    let asked = "launch/patient patient/Observation.rs patient/Condition.rs system/*.cruds";
    let back = launch(&base, AMY, asked, Some(&["launch/patient", "patient/Observation.rs"]), Some("a")).await;
    let code = value(&back.sent_to().1, "code").unwrap();
    let (status, headers, text) = exchange(&base, &code_fields(&code)).await;
    assert_eq!(status, 200, "{text}");
    assert!(headers["content-type"].to_str().unwrap().starts_with("application/json"), "{headers:?}");
    let body: Value = serde_json::from_str(&text).expect("JSON in the entity body");
    assert!(body.is_object());
    let token = body["access_token"].as_str().expect("access_token, a string");
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["scope"], "launch/patient patient/Observation.rs", "the scope authorized, not the scope asked");
    // RFC 6750 §2.1: b64token.
    assert!(!token.is_empty() && token.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b)), "{token}");
    // And it is the token: the API takes it.
    assert_eq!(api(&base, token, "/Observation/of-a").await.0, 200);
    assert_eq!(api(&base, token, "/Condition").await.0, 403, "a scope asked and not granted");
    // Refused: a JSON object that says so, and no token.
    let (status, headers, text) = exchange(&base, &code_fields(&code)).await;
    assert_eq!(status, 400);
    assert!(headers["content-type"].to_str().unwrap().starts_with("application/json"));
    let body: Value = serde_json::from_str(&text).expect("JSON");
    assert!(body["error"].is_string() && body["error_description"].is_string() && body.get("access_token").is_none(), "{body}");
}

/// The token response is not to be stored; it says how long the token
/// lives, and holds no refresh token (none is issued yet); a user gives a
/// part of what is asked by unticking; and a request whose `aud` isn't this
/// server's FHIR base gets no code.
///
/// requirement: app-launch-86, app-launch-87, app-launch-88, app-launch-89, app-launch-96, us-core-scopes-171
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_token_response_is_not_stored_and_says_how_long_the_token_lives() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let back = launch(&base, SMITH, "launch/patient patient/Observation.rs user/Practitioner.rs", Some(&["launch/patient", "patient/Observation.rs"]), Some("a")).await;
    let code = value(&back.sent_to().1, "code").unwrap();
    let (status, headers, text) = exchange(&base, &code_fields(&code)).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!((headers["cache-control"].to_str().unwrap(), headers["pragma"].to_str().unwrap()), ("no-store", "no-cache"));
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["expires_in"], 300);
    // The token's own `exp` is that far from now.
    let payload = body["access_token"].as_str().unwrap().split('.').nth(1).unwrap();
    use base64::Engine;
    let claims: Value = serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap();
    assert_eq!(claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(), 300);
    // The decision on a refresh token: none (the design's A3 makes them).
    assert!(body.get("refresh_token").is_none(), "{body}");
    // The subset the user ticked is what was granted.
    assert_eq!(body["scope"], "launch/patient patient/Observation.rs");
    assert_eq!(api(&base, body["access_token"].as_str().unwrap(), "/Practitioner/smith").await.0, 403, "offered, unticked");
    // The refusal isn't to be stored either.
    let (_, headers, _) = exchange(&base, &code_fields(&code)).await;
    assert_eq!(headers["cache-control"].to_str().unwrap(), "no-store");

    // `aud`: this server's FHIR base, with or without its trailing slash;
    // anything else, or none, and the app gets an error and no code.
    let mut browser = Browser::new(&base);
    for aud in [AUDIENCE.to_string(), format!("{AUDIENCE}/")] {
        assert_eq!(browser.get(&authorize_query("patient/Observation.rs", &[("aud", Some(&aud))])).await.status, 200, "{aud}");
    }
    for aud in [Some("https://other.example/fhir"), Some("http://localhost:18080/other"), Some("http://localhost:18081"), Some(""), None] {
        let refused = browser.get(&authorize_query("patient/Observation.rs", &[("aud", aud)])).await;
        let query = refused.sent_to().1;
        assert_eq!((value(&query, "error").as_deref(), value(&query, "code")), (Some("invalid_request"), None), "{aud:?}");
    }
}

/// Launch context: `launch/patient` asked, a patient in the token response,
/// a JSON string beside the access token; a `patient/` scope is never
/// granted without a patient in context; and the token's patient-level
/// scopes are that patient's.
///
/// requirement: scopes-and-launch-context-149, scopes-and-launch-context-164, scopes-and-launch-context-168, scopes-and-launch-context-169, scopes-and-launch-context-170
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_patient_in_context_comes_with_the_token_and_scopes_the_patient_scopes() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    // `launch/patient` and a `patient/` scope: the patient picked, a string.
    let body = token_of(&base, SMITH, "launch/patient patient/Observation.rs", None, Some("b")).await;
    assert_eq!(body["patient"], json!("b"), "{body}");
    let token = body["access_token"].as_str().unwrap();
    assert_eq!(api(&base, token, "/Observation/of-b").await.0, 200, "the patient in context");
    assert_eq!(api(&base, token, "/Observation/of-a").await.0, 404, "another patient");
    let (_, found) = api(&base, token, "/Observation").await;
    assert_eq!(found["total"], 1, "{found}");
    // A `patient/` scope alone (no `launch/patient` asked): a patient is in
    // context all the same, and the response says which.
    let body = token_of(&base, AMY, "patient/Observation.rs", None, Some("a")).await;
    assert_eq!(body["patient"], "a");
    // And it can't be granted without one: the consent page comes again.
    let mut browser = Browser::new(&base);
    let login = browser.get(&authorize_query("patient/Observation.rs", &[])).await;
    let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    let again = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")),
        ("scope", "patient/Observation.rs"), ("decision", "allow")]).await;
    assert_eq!((again.status, again.location.clone()), (200, None), "no patient picked: no code");
    assert!(again.body.contains("Choose the patient this is for."), "{}", again.body);
    // No patient-level scope and no `launch/patient`: no patient in the
    // response (nothing asked for one), though one was picked.
    let body = token_of(&base, SMITH, "user/Observation.rs", None, Some("a")).await;
    assert!(body.get("patient").is_none(), "{body}");
    assert_eq!(api(&base, body["access_token"].as_str().unwrap(), "/Observation").await.1["total"], 2, "a user scope: every patient's");
}

/// The two standalone capability sets, each capability of them listed; the
/// document conveys the authorization endpoint and the capabilities, and
/// holds every field SMART requires of it.
///
/// requirement: conformance-348, conformance-350, conformance-373, app-launch-30
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_lists_the_standalone_capability_sets() {
    let (base, _dir) = start(&wide_settings()).await;
    let resp = reqwest::get(format!("{base}/.well-known/smart-configuration")).await.unwrap();
    assert!(resp.status() == 200 && resp.headers()["content-type"].to_str().unwrap().starts_with("application/json"));
    let document: Value = resp.json().await.unwrap();
    let capabilities = listed(&document, "capabilities");
    let has = |c: &str| capabilities.contains(&c.to_string());
    // Patient Access for Standalone Apps.
    assert!(has("launch-standalone") && has("client-public") && has("context-standalone-patient") && has("permission-patient"), "{capabilities:?}");
    // Clinician Access for Standalone.
    assert!(has("launch-standalone") && has("client-public") && has("permission-user") && has("permission-patient"), "{capabilities:?}");
    // The document as conformance.html describes it: what is required, and
    // what is required of a server with these capabilities.
    for url in ["authorization_endpoint", "token_endpoint"] {
        let value = document[url].as_str().unwrap_or_else(|| panic!("{url}: {document}"));
        assert!(reqwest::Url::parse(value).is_ok_and(|u| matches!(u.scheme(), "http" | "https")), "{url}: {value}");
    }
    assert_eq!(listed(&document, "grant_types_supported"), ["authorization_code", "client_credentials", "refresh_token"]);
    assert_eq!(listed(&document, "code_challenge_methods_supported"), ["S256"]);
    assert!(!capabilities.is_empty());
    // And nothing of what isn't built.
    for not_yet in ["client-confidential-symmetric", "context-banner", "context-style", "context-standalone-encounter"] {
        assert!(!has(not_yet), "{not_yet}");
    }
    // `issuer` and `jwks_uri` are required with `sso-openid-connect`.
    assert!(has("sso-openid-connect") && document["issuer"] == ISSUER && document["jwks_uri"] == format!("{ISSUER}/jwks"), "{document}");
}

/// US Core's required scopes, read from the table's own rows (133 to 155:
/// one a resource type): `<patient|user|system>/Type.rs`.
fn us_core_types() -> Vec<(String, String)> {
    let table = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../ci/smart_requirements.tsv")).unwrap();
    let mut types = Vec::new();
    for line in table.lines() {
        let columns: Vec<&str> = line.split('\t').collect();
        let Some(rest) = columns.get(4).and_then(|text| text.split("[For] ").nth(1)) else { continue };
        // The rows of a type alone: the granular ones (`.rs?category=…`) are G1's.
        if !columns[4].contains("<patient|user|system>/") || columns[4].contains(".rs?") {
            continue;
        }
        let resource_type = rest.split(' ').next().unwrap().to_string();
        assert!(columns[4].contains(&format!("<patient|user|system>/{resource_type}.rs")), "{line}");
        types.push((columns[0].to_string(), resource_type));
    }
    assert_eq!(types.len(), 23, "{types:?}");
    types
}

/// For each of these rows' types: `patient/Type.rs` and `user/Type.rs` are
/// granted to an app by a launch and `system/Type.rs` to a backend client,
/// and with each the type is read and searched.
async fn us_core_scopes_are_supported(rows: &[&str]) {
    let types: Vec<String> = us_core_types().into_iter().filter(|(row, _)| rows.is_empty() || rows.contains(&row.as_str())).map(|(_, t)| t).collect();
    assert_eq!(types.len(), if rows.is_empty() { 23 } else { rows.len() }, "{rows:?}");
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let scopes = |context: &str| types.iter().map(|t| format!("{context}/{t}.rs")).collect::<Vec<_>>().join(" ");
    // By a launch: every one asked is offered, granted, and in the token.
    let by_patient = token_of(&base, AMY, &scopes("patient"), None, Some("a")).await;
    assert_eq!(by_patient["scope"], scopes("patient"));
    let by_user = token_of(&base, SMITH, &scopes("user"), None, None).await;
    assert_eq!(by_user["scope"], scopes("user"));
    // By Backend Services.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let claims = json!({"iss": "backend", "sub": "backend", "aud": format!("{ISSUER}/token"), "exp": now + 120, "jti": format!("us-core-{now}-{}", rows.first().unwrap_or(&"all"))});
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS384);
    header.kid = Some("rs384-1".into());
    let assertion = jsonwebtoken::encode(&header, &claims, &jsonwebtoken::EncodingKey::from_rsa_pem(RS384_PEM.as_bytes()).unwrap()).unwrap();
    let (status, by_system) = token(&base, &[("grant_type", "client_credentials"), ("client_assertion_type", "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"),
        ("client_assertion", &assertion), ("scope", &scopes("system"))]).await;
    assert_eq!((status, &by_system["scope"]), (200, &json!(scopes("system"))), "{by_system}");
    // Each token searches each of its types (`s`), and reads one (`r`:
    // nothing is stored of most, and a read of nothing is a 404, not a 403).
    for (context, body) in [("patient", &by_patient), ("user", &by_user), ("system", &by_system)] {
        let access = body["access_token"].as_str().unwrap();
        for t in &types {
            let (status, found) = api(&base, access, &format!("/{t}")).await;
            assert_eq!((status, &found["type"]), (200, &json!("searchset")), "{context}/{t}.rs: search: {found}");
            let read = api(&base, access, &format!("/{t}/no-such-id")).await.0;
            assert_eq!(read, 404, "{context}/{t}.rs: read");
        }
        // Control: a type this token has no scope for.
        let other = us_core_types().into_iter().map(|(_, t)| t).find(|t| !types.contains(t)).unwrap_or_else(|| "Appointment".to_string());
        assert_eq!(api(&base, access, &format!("/{other}")).await.0, 403, "{context}: {other} wasn't granted");
    }
}

/// requirement: us-core-scopes-133, us-core-scopes-134, us-core-scopes-135, us-core-scopes-136, us-core-scopes-137, us-core-scopes-138
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn us_core_scopes_care_plan_to_diagnostic_report() {
    us_core_scopes_are_supported(&["us-core-scopes-133", "us-core-scopes-134", "us-core-scopes-135", "us-core-scopes-136", "us-core-scopes-137", "us-core-scopes-138"]).await;
}

/// requirement: us-core-scopes-139, us-core-scopes-140, us-core-scopes-141, us-core-scopes-142, us-core-scopes-143, us-core-scopes-144
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn us_core_scopes_document_reference_to_medication_request() {
    us_core_scopes_are_supported(&["us-core-scopes-139", "us-core-scopes-140", "us-core-scopes-141", "us-core-scopes-142", "us-core-scopes-143", "us-core-scopes-144"]).await;
}

/// requirement: us-core-scopes-145, us-core-scopes-146, us-core-scopes-147, us-core-scopes-148, us-core-scopes-149, us-core-scopes-150
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn us_core_scopes_observation_to_procedure() {
    us_core_scopes_are_supported(&["us-core-scopes-145", "us-core-scopes-146", "us-core-scopes-147", "us-core-scopes-148", "us-core-scopes-149", "us-core-scopes-150"]).await;
}

/// The last five types, and with them the whole list at system level.
///
/// requirement: us-core-scopes-151, us-core-scopes-152, us-core-scopes-153, us-core-scopes-154, us-core-scopes-155, us-core-scopes-130
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn us_core_scopes_provenance_to_specimen() {
    us_core_scopes_are_supported(&["us-core-scopes-151", "us-core-scopes-152", "us-core-scopes-153", "us-core-scopes-154", "us-core-scopes-155"]).await;
    // Row 130: the required scopes at system level, all of them in one token.
    us_core_scopes_are_supported(&[]).await;
}


/// `POST /token` with a refresh token, as a public app sends it.
async fn refresh(base: &str, token: &str, more: &[(&str, &str)]) -> (u16, Value) {
    let mut fields = vec![("grant_type", "refresh_token"), ("refresh_token", token)];
    if !more.iter().any(|(name, _)| *name == "client_id") {
        fields.push(("client_id", "growth-chart"));
    }
    fields.extend_from_slice(more);
    let (status, _, body) = exchange(base, &fields).await;
    (status, serde_json::from_str(&body).unwrap_or_else(|_| panic!("not JSON: {body}")))
}

fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body[key].as_str().unwrap_or_else(|| panic!("no {key}: {body}"))
}

/// `permission-offline` and `permission-online` are listed, and are so: an
/// app that asks for `offline_access` (or `online_access`) and is granted
/// it gets a refresh token, and with it new access tokens with nobody at a
/// browser, each of which the API takes. Without either scope there is no
/// refresh token; and the scope is the user's to untick.
///
/// requirement: app-launch-100, app-launch-101, conformance-365, conformance-366
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_granted_offline_or_online_access_gets_new_access_tokens_without_the_user() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let document = well_known(&base).await;
    for (capability, scope) in [("permission-offline", "offline_access"), ("permission-online", "online_access")] {
        assert!(listed(&document, "capabilities").contains(&capability.to_string()), "{capability}");
        assert!(listed(&document, "scopes_supported").contains(&scope.to_string()), "{scope}");
        assert!(listed(&document, "grant_types_supported").contains(&"refresh_token".to_string()));
        let first = token_of(&base, SMITH, &format!("launch/patient patient/Observation.rs {scope}"), None, Some("a")).await;
        assert_eq!(first["scope"], format!("launch/patient patient/Observation.rs {scope}"));
        let mut token = text(&first, "refresh_token").to_string();
        // Three times over, with no browser anywhere: a new access token
        // each time, and the API takes it for the patient of the launch.
        let mut seen = vec![text(&first, "access_token").to_string()];
        for _ in 0..3 {
            let (status, body) = refresh(&base, &token, &[]).await;
            assert_eq!(status, 200, "{scope}: {body}");
            let access = text(&body, "access_token").to_string();
            assert!(!seen.contains(&access), "{scope}: a new access token");
            assert_eq!(api(&base, &access, "/Observation/of-a").await.0, 200);
            assert_eq!(api(&base, &access, "/Observation/of-b").await.0, 404);
            seen.push(access);
            token = text(&body, "refresh_token").to_string();
        }
        // A refresh token is no access token.
        assert_eq!(api(&base, &token, "/Observation/of-a").await.0, 401);
    }
    // Neither scope asked: no refresh token.
    let body = token_of(&base, SMITH, "launch/patient patient/Observation.rs", None, Some("a")).await;
    assert!(body.get("refresh_token").is_none(), "{body}");
    // Asked and unticked at consent: none either, and the scope not granted.
    let body = token_of(&base, SMITH, "launch/patient patient/Observation.rs offline_access", Some(&["launch/patient", "patient/Observation.rs"]), Some("a")).await;
    assert!(body.get("refresh_token").is_none(), "{body}");
    assert_eq!(body["scope"], "launch/patient patient/Observation.rs");
    // An app that doesn't list the scope isn't granted it.
    let (narrow, _dir2) = start(&settings(true)).await;
    seed(&narrow).await;
    let body = token_of(&narrow, SMITH, "launch/patient patient/Observation.rs offline_access", None, Some("a")).await;
    assert!(body.get("refresh_token").is_none(), "{body}");
    assert_eq!(body["scope"], "launch/patient patient/Observation.rs");
}

/// A refresh token is its app's, and stands for what was granted and no
/// more: with no `scope` the new token has the scopes of the launch;
/// fewer may be asked; one not granted is refused; another app's
/// `client_id` gets nothing.
///
/// requirement: app-launch-103, app-launch-104, app-launch-109, app-launch-114
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refresh_token_is_its_app_s_and_never_more_than_what_was_granted() {
    let other_app = "        - client_id: other-app\n          name: \"Other\"\n          redirect_uris: [\"https://other.example/cb\"]\n          \
                     allowed_scopes: [\"patient/*.rs\", \"user/*.rs\", \"offline_access\"]\n      users:\n";
    let (base, _dir) = start(&wide_settings().replacen("      users:\n", other_app, 1)).await;
    seed(&base).await;
    let granted = "launch/patient patient/Observation.rs patient/Condition.rs offline_access";
    let first = token_of(&base, SMITH, granted, None, Some("a")).await;
    let token = text(&first, "refresh_token");
    // Another app, registered here and allowed more: nothing, and the same
    // answer as for a token nobody issued.
    let (status, theirs) = refresh(&base, token, &[("client_id", "other-app")]).await;
    let (_, nobody_s) = refresh(&base, "not-a-token", &[]).await;
    assert_eq!((status, theirs["error"].as_str()), (400, Some("invalid_grant")));
    assert_eq!(theirs, nobody_s);
    // An app nobody registered.
    assert_eq!(refresh(&base, token, &[("client_id", "stranger")]).await.0, 401);
    // More than was granted: a scope of the app's list the user wasn't
    // asked for, a wider one, a `user/` one, a write.
    for more in ["patient/Observation.rs patient/Patient.rs", "patient/*.rs", "user/Observation.rs", "patient/Observation.cruds"] {
        let (status, body) = refresh(&base, token, &[("scope", more)]).await;
        assert_eq!((status, body["error"].as_str()), (400, Some("invalid_scope")), "{more}: {body}");
        assert!(body.get("access_token").is_none(), "{more}: {body}");
    }
    // A parameter twice, where one check could read the first and the
    // grant the second: refused before anything is looked up.
    for twice in [("refresh_token", "not-a-token"), ("scope", "patient/Observation.rs"), ("client_id", "growth-chart")] {
        let fields = [("grant_type", "refresh_token"), ("refresh_token", token), ("client_id", "growth-chart"), ("scope", "patient/Observation.rs"), twice];
        let (status, _, raw) = exchange(&base, &fields).await;
        assert!(status == 400 && raw.contains("invalid_request") && raw.contains("more than once"), "{}: {raw}", twice.0);
    }
    // None of that used the token up. No scope: the scopes of the launch,
    // as the first access token had them.
    let (status, same) = refresh(&base, token, &[]).await;
    assert_eq!((status, &same["scope"]), (200, &first["scope"]), "{same}");
    assert_eq!(same["scope"], granted);
    assert_eq!(same["patient"], "a");
    // A subset: that token reads what it names and not what it left out.
    let (status, fewer) = refresh(&base, text(&same, "refresh_token"), &[("scope", "patient/Observation.rs")]).await;
    assert_eq!((status, fewer["scope"].as_str()), (200, Some("patient/Observation.rs")), "{fewer}");
    assert_eq!(api(&base, text(&fewer, "access_token"), "/Observation/of-a").await.0, 200);
    assert_eq!(api(&base, text(&fewer, "access_token"), "/Condition?patient=a").await.0, 403);
    assert_eq!(api(&base, text(&same, "access_token"), "/Condition?patient=a").await.0, 200);
    // The grant isn't made smaller by it.
    let (_, again) = refresh(&base, text(&fewer, "refresh_token"), &[]).await;
    assert_eq!(again["scope"], granted);
}

/// The answer to a refresh: a new access token, `Bearer`, its life in
/// seconds, and the scope authorized, which is what the user granted and
/// may be other than what the app asked for at the launch.
///
/// requirement: app-launch-110, app-launch-111, app-launch-112, app-launch-113, app-launch-115
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_answer_to_a_refresh_has_the_token_its_type_its_life_and_its_scope() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    // The app asks for three resource scopes; the user unticks one.
    let asked = "launch/patient patient/Observation.rs patient/Condition.rs patient/Patient.rs offline_access";
    let ticked = ["launch/patient", "patient/Observation.rs", "patient/Patient.rs", "offline_access"];
    let first = token_of(&base, SMITH, asked, Some(&ticked), Some("a")).await;
    let (status, headers, raw) = exchange(&base, &[("grant_type", "refresh_token"), ("refresh_token", text(&first, "refresh_token")), ("client_id", "growth-chart")]).await;
    assert_eq!(status, 200, "{raw}");
    assert!(headers["content-type"].to_str().unwrap().starts_with("application/json"));
    assert_eq!((headers["cache-control"].to_str().unwrap(), headers["pragma"].to_str().unwrap()), ("no-store", "no-cache"));
    let body: Value = serde_json::from_str(&raw).unwrap();
    // A new token the API takes.
    assert_ne!(body["access_token"], first["access_token"]);
    assert_eq!(api(&base, text(&body, "access_token"), "/Observation/of-a").await.0, 200);
    assert!(text(&body, "token_type").eq_ignore_ascii_case("bearer"));
    // Its life, and the token itself says the same.
    let life = body["expires_in"].as_u64().expect("expires_in, a number");
    let claims: Value = {
        use base64::Engine;
        let payload = text(&body, "access_token").split('.').nth(1).unwrap();
        serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
    };
    assert_eq!(claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(), life);
    assert_eq!(life, 300);
    // The scope authorized: what was ticked, not what was asked.
    assert_eq!(body["scope"], ticked.join(" "));
    assert_ne!(body["scope"], asked);
    assert_eq!(claims["scope"], body["scope"]);
    assert_eq!(api(&base, text(&body, "access_token"), "/Condition?patient=a").await.0, 403);
}

/// Rotation, a second showing, and what a restart and a backup keep: a
/// refresh token is used once and the next one comes with the answer; an
/// old one shown again ends the grant for every token of it. The grants
/// are in a file of the data directory: an `offline_access` grant is there
/// after a restart, an `online_access` one is ended by it, one whose user
/// is no longer configured is revoked, and a backup of the file (as
/// `sazare-server backup` copies a database) refreshes as the original did.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refresh_token_is_used_once_and_the_grants_outlive_a_restart() {
    let dir = TempDir::new().unwrap();
    let yaml = wide_settings();
    let base = start_in(&yaml, dir.path(), true).await;
    seed(&base).await;
    let file = dir.path().join("authz.sqlite");
    assert!(file.exists(), "made at a start with the authorization server on");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let scope = |kind: &str| format!("launch/patient patient/Observation.rs {kind}");
    let offline = token_of(&base, SMITH, &scope("offline_access"), None, Some("a")).await;
    let online = token_of(&base, SMITH, &scope("online_access"), None, Some("a")).await;
    let amy_s = token_of(&base, AMY, &scope("offline_access"), None, Some("a")).await;
    let reused = token_of(&base, SMITH, &scope("offline_access"), None, Some("b")).await;

    // Once: the second showing gets nothing, and ends the grant, so the
    // token that replaced it is no good either.
    let old = text(&reused, "refresh_token");
    let (status, next) = refresh(&base, old, &[]).await;
    assert_eq!(status, 200, "{next}");
    assert_ne!(text(&next, "refresh_token"), old);
    let (status, body) = refresh(&base, old, &[]).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")), "{body}");
    assert_eq!(refresh(&base, text(&next, "refresh_token"), &[]).await.0, 400);
    // The other grants are untouched by it.
    let (status, offline_2) = refresh(&base, text(&offline, "refresh_token"), &[]).await;
    assert_eq!(status, 200, "{offline_2}");
    // A code shown twice ends the grant it made.
    let back = launch(&base, SMITH, &scope("offline_access"), None, Some("a")).await;
    let code = value(&back.sent_to().1, "code").unwrap();
    let (_, _, raw) = exchange(&base, &code_fields(&code)).await;
    let from_code: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(exchange(&base, &code_fields(&code)).await.0, 400);
    assert_eq!(refresh(&base, text(&from_code, "refresh_token"), &[]).await.0, 400);

    // The file holds no token: not one of those given out is in it.
    let bytes = std::fs::read(&file).unwrap();
    let wal = std::fs::read(dir.path().join("authz.sqlite-wal")).unwrap_or_default();
    for body in [&offline, &offline_2, &online, &amy_s] {
        let token = text(body, "refresh_token").as_bytes();
        for (name, data) in [("the file", &bytes), ("its WAL", &wal)] {
            assert!(!data.windows(token.len()).any(|w| w == token), "a refresh token in {name}");
        }
    }

    // A backup, taken as `sazare-server backup` takes a database.
    let backup = TempDir::new().unwrap();
    sazare_store::backup_database(&file, &backup.path().join("authz.sqlite")).unwrap();

    // A restart, with amy no longer a user.
    let without_amy = yaml.replace("fhir_user: \"Patient/a\"", "fhir_user: \"Patient/b\"");
    assert_ne!(without_amy, yaml);
    let restarted = start_in(&without_amy, dir.path(), true).await;
    let (status, body) = refresh(&restarted, text(&offline_2, "refresh_token"), &[]).await;
    assert_eq!(status, 200, "an offline grant is there after a restart: {body}");
    assert_eq!(body["patient"], "a");
    assert_eq!(refresh(&restarted, text(&online, "refresh_token"), &[]).await.0, 400, "an online grant ends with the sessions");
    assert_eq!(refresh(&restarted, text(&amy_s, "refresh_token"), &[]).await.0, 400, "the user is someone else now");

    // The backup, restored into another data directory: as it was when
    // taken (amy still amy there, the token of that moment still unused).
    let restored = start_in(&yaml, backup.path(), true).await;
    let (status, body) = refresh(&restored, text(&offline_2, "refresh_token"), &[]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(refresh(&restored, text(&amy_s, "refresh_token"), &[]).await.0, 200);
    assert_eq!(refresh(&restored, text(&reused, "refresh_token"), &[]).await.0, 400, "revoked before the backup, revoked in it");
}

/// An assertion signed with the test's RS384 key, as an app that signs its
/// token requests sends it.
fn assertion_of(client_id: &str, jti: &str, changes: &[(&str, Value)]) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let mut claims = json!({"iss": client_id, "sub": client_id, "aud": format!("{ISSUER}/token"), "exp": now + 120, "jti": jti});
    for (name, value) in changes {
        claims[*name] = value.clone();
    }
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS384);
    header.kid = Some("rs384-1".into());
    jsonwebtoken::encode(&header, &claims, &jsonwebtoken::EncodingKey::from_rsa_pem(RS384_PEM.as_bytes()).unwrap()).unwrap()
}

const JWT_BEARER: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// An app registered as `auth: asymmetric` gets its tokens by a signed
/// assertion and by nothing less: its `client_id` alone, which anyone can
/// read from its pages, exchanges no code and refreshes nothing. PKCE is
/// required of it as of any app. A grant made for it is not one for an app
/// that only names itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_asymmetric_app_authenticates_with_a_signed_assertion_at_the_token_endpoint() {
    let signed_app = format!(
        "        - client_id: signed-app\n          name: \"Signed\"\n          auth: asymmetric\n          jwks: {{\"keys\": [{RS384_JWK}]}}\n          \
         redirect_uris: [\"{CALLBACK}\"]\n          allowed_scopes: [\"launch/patient\", \"patient/*.rs\", \"offline_access\"]\n      users:\n"
    );
    let dir = TempDir::new().unwrap();
    let yaml = wide_settings().replacen("      users:\n", &signed_app, 1);
    let base = start_in(&yaml, dir.path(), true).await;
    seed(&base).await;
    let scope = "launch/patient patient/Observation.rs offline_access";
    // A launch by the signed app, up to its code.
    let code_for = |client: &'static str| {
        let base = base.clone();
        async move {
            let mut browser = Browser::new(&base);
            let login = browser.get(&authorize_query(scope, &[("client_id", Some(client))])).await;
            assert_eq!(login.status, 200, "{}", login.body);
            let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "drsmith"), ("password", "smith-pw")]).await;
            let back = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")),
                ("scope", "launch/patient"), ("scope", "patient/Observation.rs"), ("scope", "offline_access"), ("patient", "a"), ("decision", "allow")]).await;
            value(&back.sent_to().1, "code").unwrap_or_else(|| panic!("no code: {:?}", back.location))
        }
    };
    let with_code = |code: &str| vec![("grant_type", "authorization_code".to_string()), ("code", code.to_string()), ("redirect_uri", CALLBACK.to_string()), ("code_verifier", VERIFIER.to_string())];
    let send = |fields: Vec<(&'static str, String)>| {
        let base = base.clone();
        async move {
            let fields: Vec<(&str, &str)> = fields.iter().map(|(n, v)| (*n, v.as_str())).collect();
            let (status, _, body) = exchange(&base, &fields).await;
            (status, serde_json::from_str::<Value>(&body).unwrap_or_else(|_| panic!("not JSON: {body}")))
        }
    };
    let signed = |jti: &str, changes: &[(&str, Value)]| vec![("client_assertion_type", JWT_BEARER.to_string()), ("client_assertion", assertion_of("signed-app", jti, changes))];

    // What gets nothing, each with a code of its own (a code is used up by
    // a showing): the name alone; an assertion of another client, of this
    // server's backend client, for another server, expired, unsigned by the
    // app's key; a `client_id` that isn't the assertion's.
    let other_key = {
        let header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        jsonwebtoken::encode(&header, &json!({"iss": "signed-app", "sub": "signed-app", "aud": format!("{ISSUER}/token"), "exp": now + 120, "jti": "hs"}),
            &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes())).unwrap()
    };
    type Fields = Vec<(&'static str, String)>;
    let refusals: Vec<(&str, Fields, u16)> = vec![
        ("its client_id alone", vec![("client_id", "signed-app".to_string())], 401),
        ("nothing at all", vec![], 400),
        ("another client's assertion", vec![("client_assertion_type", JWT_BEARER.to_string()), ("client_assertion", assertion_of("backend", "r1", &[]))], 400),
        ("an assertion for another server", signed("r2", &[("aud", json!("https://elsewhere.example/token"))]), 400),
        ("an expired assertion", signed("r3", &[("exp", json!(1_700_000_000))]), 400),
        ("an assertion with another sub", signed("r4", &[("sub", json!("growth-chart"))]), 400),
        ("an assertion signed with another key", vec![("client_assertion_type", JWT_BEARER.to_string()), ("client_assertion", other_key)], 400),
        ("an assertion and no type", vec![("client_assertion", assertion_of("signed-app", "r5", &[]))], 400),
        ("a client_id that isn't the assertion's", [signed("r6", &[]), vec![("client_id", "growth-chart".to_string())]].concat(), 400),
    ];
    for (what, more, status) in refusals {
        let code = code_for("signed-app").await;
        let (got, body) = send([with_code(&code), more].concat()).await;
        assert_eq!((got, body["error"].as_str()), (status, Some(if what == "nothing at all" { "invalid_request" } else { "invalid_client" })), "{what}: {body}");
        assert!(body.get("access_token").is_none(), "{what}: {body}");
    }
    // A public app can't stand in for it by naming it in an assertion's
    // place, nor it for a public app's code.
    let code = code_for("growth-chart").await;
    let (status, body) = send([with_code(&code), signed("r7", &[])].concat()).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")), "a public app's code, the signed app authenticated: {body}");

    // Two assertions in one request, where one could be checked and the
    // other believed: refused before either is read.
    let code = code_for("signed-app").await;
    let (status, body) = send([with_code(&code), signed("r8", &[]), vec![("client_assertion", assertion_of("backend", "r9", &[]))]].concat()).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_request")), "{body}");

    // With its assertion: the token, and a refresh token.
    let code = code_for("signed-app").await;
    let (status, first) = send([with_code(&code), signed("ok-1", &[])].concat()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!((first["scope"].as_str(), first["patient"].as_str()), (Some(scope), Some("a")));
    assert_eq!(api(&base, text(&first, "access_token"), "/Observation/of-a").await.0, 200);
    // PKCE is required of it too: the right assertion, a wrong verifier.
    let code = code_for("signed-app").await;
    let mut wrong = with_code(&code);
    wrong[3].1 = "x".repeat(43);
    let (status, body) = send([wrong, signed("ok-2", &[])].concat()).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")), "{body}");
    // An assertion is taken once: the one that got the token gets no other.
    let code = code_for("signed-app").await;
    let (status, body) = send([with_code(&code), signed("ok-1", &[])].concat()).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_client")), "a replayed assertion: {body}");

    // The refresh: by the name alone, nothing, and the token not used up;
    // by a public app naming itself, nothing; with an assertion, the next.
    let refresh_fields = |token: &str| vec![("grant_type", "refresh_token".to_string()), ("refresh_token", token.to_string())];
    let token = text(&first, "refresh_token");
    let (status, body) = send([refresh_fields(token), vec![("client_id", "signed-app".to_string())]].concat()).await;
    assert_eq!((status, body["error"].as_str()), (401, Some("invalid_client")), "{body}");
    let (status, body) = send([refresh_fields(token), vec![("client_id", "growth-chart".to_string())]].concat()).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")), "{body}");
    let (status, next) = send([refresh_fields(token), signed("ok-3", &[])].concat()).await;
    assert_eq!(status, 200, "{next}");
    assert_eq!(next["scope"], first["scope"]);
    assert_eq!(api(&base, text(&next, "access_token"), "/Observation/of-a").await.0, 200);

    // Registered as a public app since (the keys taken out): at the next
    // start the grant made for the signed app is ended, and its name alone
    // refreshes nothing.
    let as_public = yaml.replace(&format!("          auth: asymmetric\n          jwks: {{\"keys\": [{RS384_JWK}]}}\n"), "");
    assert_ne!(as_public, yaml);
    let restarted = start_in(&as_public, dir.path(), true).await;
    let fields = [("grant_type", "refresh_token"), ("refresh_token", text(&next, "refresh_token")), ("client_id", "signed-app")];
    let (status, _, raw) = exchange(&restarted, &fields).await;
    assert!(status == 400 && raw.contains("invalid_grant"), "{raw}");
}

/// What ends a grant, each for the one who may: its app, by giving its
/// refresh token up at `/revoke` (RFC 7009); its user, on their page; a
/// sign-out, for the grants that were for as long as the session lasted.
/// An ended grant refreshes nothing. Nobody ends another's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_grant_is_ended_by_its_app_by_its_user_and_by_a_sign_out() {
    let other_app = "        - client_id: other-app\n          name: \"Other <App>\"\n          redirect_uris: [\"https://other.example/cb\"]\n          \
                     allowed_scopes: [\"patient/*.rs\", \"offline_access\"]\n      users:\n";
    let (base, _dir) = start(&wide_settings().replacen("      users:\n", other_app, 1)).await;
    seed(&base).await;
    let document = well_known(&base).await;
    assert_eq!(document["revocation_endpoint"], format!("{ISSUER}/revoke"));
    let revoke = |fields: Vec<(&'static str, String)>| {
        let base = base.clone();
        async move {
            let resp = reqwest::Client::new().post(format!("{base}/revoke")).form(&fields).send().await.unwrap();
            (resp.status().as_u16(), resp.headers().get("cache-control").map(|v| v.to_str().unwrap().to_string()), resp.text().await.unwrap())
        }
    };
    let offline = "launch/patient patient/Observation.rs offline_access";

    // The app. What ends nothing: another app naming itself, an app nobody
    // registered, no token, an access token (it can't be revoked, and 200
    // would say it was), the same parameter twice.
    let first = token_of(&base, SMITH, offline, None, Some("a")).await;
    let token = text(&first, "refresh_token").to_string();
    let field = |name: &'static str, value: &str| (name, value.to_string());
    let (status, _, body) = revoke(vec![field("token", &token), field("client_id", "other-app")]).await;
    assert_eq!((status, body.as_str()), (200, ""), "another app's: the same answer as for no token of anyone's, and nothing ended");
    assert_eq!(revoke(vec![field("token", "not-a-token"), field("client_id", "growth-chart")]).await.0, 200);
    assert_eq!(revoke(vec![field("token", &token), field("client_id", "stranger")]).await.0, 401);
    assert_eq!(revoke(vec![field("token", &token)]).await.0, 400);
    let (status, _, body) = revoke(vec![field("client_id", "growth-chart")]).await;
    assert!(status == 400 && body.contains("invalid_request"), "{body}");
    let (status, _, body) = revoke(vec![field("token", text(&first, "access_token")), field("client_id", "growth-chart")]).await;
    assert!(status == 400 && body.contains("unsupported_token_type"), "{body}");
    let (status, _, body) = revoke(vec![field("token", &token), field("token", "not-a-token"), field("client_id", "growth-chart")]).await;
    assert!(status == 400 && body.contains("more than once"), "{body}");
    let (status, next) = refresh(&base, &token, &[]).await;
    assert_eq!(status, 200, "none of that ended the grant: {next}");
    // The app itself, by a token it has used already: the grant ends, and
    // the newer token with it. Told twice, the same answer.
    let (status, cache, body) = revoke(vec![field("token", &token), field("client_id", "growth-chart"), field("token_type_hint", "refresh_token")]).await;
    assert_eq!((status, cache.as_deref(), body.as_str()), (200, Some("no-store"), ""));
    assert_eq!(refresh(&base, text(&next, "refresh_token"), &[]).await.0, 400);
    assert_eq!(revoke(vec![field("token", &token), field("client_id", "growth-chart")]).await.0, 200);
    // The access token it had is taken until it expires (the README says so).
    assert_eq!(api(&base, text(&next, "access_token"), "/Observation/of-a").await.0, 200);

    // The user. Three grants of smith's (two apps, one for the session) and
    // one of amy's.
    let mine = token_of(&base, SMITH, offline, None, Some("a")).await;
    let online = token_of(&base, SMITH, "launch/patient patient/Observation.rs online_access", None, Some("b")).await;
    let amy_s = token_of(&base, AMY, offline, None, Some("a")).await;
    // Nobody signed in: the login page, which comes back to the page.
    let mut browser = Browser::new(&base);
    let login = browser.get("/authorize/grants").await;
    assert_eq!(login.status, 200);
    assert!(login.body.contains("<h1>Sign in</h1>") && !login.body.contains("name=\"request\""), "{}", login.body);
    let back = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    assert_eq!((back.status, back.location.as_deref()), (303, Some("/authorize/grants")));
    let page = browser.get("/authorize/grants").await;
    assert_eq!(page.status, 200);
    assert_eq!(page.header("cache-control"), "no-store");
    assert!(page.header("content-security-policy").contains("frame-ancestors 'none'") && page.header("content-security-policy").contains("form-action 'self';"));
    assert!(!page.body.contains("<script"), "{}", page.body);
    // Smith's two live grants, by the app's name and in words; not amy's,
    // and not the one its app gave up.
    assert_eq!(page.body.matches("class=\"grant\"").count(), 2, "{}", page.body);
    assert!(page.body.contains("<h2>Growth Chart</h2>") && page.body.contains("Read and search Observation records of the patient"), "{}", page.body);
    assert!(page.body.contains("For the patient a.") && page.body.contains("For the patient b."));
    assert!(page.body.contains("until you sign out"), "{}", page.body);
    // No token is on the page.
    for body in [&mine, &online, &amy_s] {
        assert!(!page.body.contains(text(body, "refresh_token")) && !page.body.contains(text(body, "access_token")));
    }
    // Each grant's id, by the patient it is for (the offline one is for a,
    // the online one for b).
    let id_for = |patient: &str| {
        let form = page.body.split("class=\"grant\"").skip(1).find(|form| form.contains(&format!("For the patient {patient}."))).expect("a grant for that patient");
        let marker = "name=\"grant\" value=\"";
        form[form.find(marker).unwrap() + marker.len()..].split('"').next().unwrap().to_string()
    };
    let ids = [id_for("b"), id_for("a")];
    let form_token = page.field("form_token");
    // What ends nothing: a form without this session's token (another
    // site's post), a grant that isn't this user's or isn't there.
    let forged = browser.post("/authorize/grants", &[("form_token", "not-the-token"), ("grant", &ids[0])]).await;
    assert_eq!(forged.status, 403);
    let amy_grant = {
        let mut amy = Browser::new(&base);
        let login = amy.get("/authorize/grants").await;
        amy.post("/authorize/login", &[("form_token", &login.field("form_token")), ("username", "amy"), ("password", "amy-pw")]).await;
        let page = amy.get("/authorize/grants").await;
        assert_eq!(page.body.matches("class=\"grant\"").count(), 1, "amy sees her own alone: {}", page.body);
        page.field("grant")
    };
    let not_mine = browser.post("/authorize/grants", &[("form_token", &form_token), ("grant", &amy_grant)]).await;
    assert_eq!(not_mine.status, 404, "{}", not_mine.body);
    assert_eq!(browser.post("/authorize/grants", &[("form_token", &form_token), ("grant", "no-such-grant")]).await.status, 404);
    assert_eq!(refresh(&base, text(&amy_s, "refresh_token"), &[]).await.0, 200, "amy's is untouched");
    // Smith ends the offline one.
    let ended = browser.post("/authorize/grants", &[("form_token", &form_token), ("grant", &ids[1])]).await;
    assert_eq!((ended.status, ended.location.as_deref()), (303, Some("/authorize/grants")));
    assert_eq!(refresh(&base, text(&mine, "refresh_token"), &[]).await.0, 400);
    let page = browser.get("/authorize/grants").await;
    assert_eq!(page.body.matches("class=\"grant\"").count(), 1);
    // A grant for as long as this session lasts: consented to in it (the
    // user is signed in, so the app's request goes straight to consent).
    let consent = browser.get(&authorize_query("launch/patient patient/Observation.rs online_access", &[])).await;
    assert!(consent.body.contains("asks for access"), "{}", consent.body);
    let back = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")),
        ("scope", "launch/patient"), ("scope", "patient/Observation.rs"), ("scope", "online_access"), ("patient", "a"), ("decision", "allow")]).await;
    let (status, _, raw) = exchange(&base, &code_fields(&value(&back.sent_to().1, "code").unwrap())).await;
    assert_eq!(status, 200, "{raw}");
    let here: Value = serde_json::from_str(&raw).unwrap();
    let (status, online_2) = refresh(&base, text(&here, "refresh_token"), &[]).await;
    assert_eq!(status, 200, "{online_2}");
    assert_eq!(browser.post("/authorize/logout", &[("form_token", "not-the-token")]).await.status, 403);
    let signed_in = browser.cookie.clone().expect("the session's cookie");
    let out = browser.post("/authorize/logout", &[("form_token", &form_token)]).await;
    assert_eq!(out.status, 200);
    assert!(out.body.contains("<h1>Signed out</h1>"), "{}", out.body);
    assert!(out.header("set-cookie").contains("Max-Age=0"), "{}", out.header("set-cookie"));
    assert_eq!(refresh(&base, text(&online_2, "refresh_token"), &[]).await.0, 400);
    // The one given in another browser's session is that session's: this
    // sign-out doesn't end it.
    assert_eq!(refresh(&base, text(&online, "refresh_token"), &[]).await.0, 200);
    let after = browser.get("/authorize/grants").await;
    assert!(after.body.contains("<h1>Sign in</h1>"), "signed out: {}", after.body);
    // The session is ended at the server, not only forgotten by the
    // browser: its cookie, kept by someone, opens nothing and posts nothing.
    let mut kept = Browser::new(&base);
    kept.cookie = Some(signed_in);
    let page = kept.get("/authorize/grants").await;
    assert!(page.body.contains("<h1>Sign in</h1>") && !page.body.contains("class=\"grant\""), "{}", page.body);
    let mut kept = Browser::new(&base);
    kept.cookie = browser.cookie.clone().or(kept.cookie);
    assert_eq!(kept.post("/authorize/grants", &[("form_token", &form_token), ("grant", &ids[0])]).await.status, 403);
    // An app's name with markup in it is text on the page.
    let mut browser = Browser::new(&base);
    let login = browser.get(&authorize_query("patient/Observation.rs offline_access", &[("client_id", Some("other-app")), ("redirect_uri", Some("https://other.example/cb"))])).await;
    let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    let back = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")),
        ("scope", "patient/Observation.rs"), ("scope", "offline_access"), ("patient", "a"), ("decision", "allow")]).await;
    let code = value(&back.sent_to().1, "code").unwrap();
    let (status, _, raw) = exchange(&base, &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", "https://other.example/cb"), ("code_verifier", VERIFIER), ("client_id", "other-app")]).await;
    assert_eq!(status, 200, "{raw}");
    let page = browser.get("/authorize/grants").await;
    assert!(page.body.contains("<h2>Other &lt;App&gt;</h2>"), "{}", page.body);
}

/// With the authorization server off, nothing of this is there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_ways_to_end_a_grant_follow_the_switch() {
    let (base, _dir) = start(&settings(false)).await;
    let http = reqwest::Client::new();
    assert_eq!(http.get(format!("{base}/authorize/grants")).send().await.unwrap().status(), 404);
    for path in ["/authorize/grants", "/authorize/logout", "/revoke"] {
        let resp = http.post(format!("{base}{path}")).form(&[("token", "x")]).send().await.unwrap();
        assert_eq!(resp.status(), 404, "{path}");
    }
    assert!(well_known(&base).await.get("revocation_endpoint").is_none());
}

/// The public keys at `jwks_uri`, as the document that names it says.
async fn published_keys(base: &str) -> jsonwebtoken::jwk::JwkSet {
    reqwest::get(format!("{base}/jwks")).await.unwrap().json().await.unwrap()
}

/// An `id_token` checked as an app checks one: RS256, by the key of its
/// `kid` among the published ones, for this issuer and this app.
fn id_claims(id_token: &str, keys: &jsonwebtoken::jwk::JwkSet, client_id: &str) -> Result<Value, jsonwebtoken::errors::Error> {
    let header = jsonwebtoken::decode_header(id_token)?;
    assert_eq!(header.alg, jsonwebtoken::Algorithm::RS256);
    let key = keys.find(header.kid.as_deref().expect("a kid")).expect("the key the token names is published");
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::RS256);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[client_id]);
    validation.set_required_spec_claims(&["iss", "sub", "aud", "exp"]);
    jsonwebtoken::decode::<Value>(id_token, &jsonwebtoken::DecodingKey::from_jwk(key).unwrap(), &validation).map(|d| d.claims)
}

/// `sso-openid-connect` is listed, and is so: the authorization code flow
/// with `openid` gives an `id_token` beside the access token, signed with
/// RSA SHA-256 by a key published as a bare JWK at the `jwks_uri` the SMART
/// document names, for the `issuer` it names.
///
/// requirement: scopes-and-launch-context-200, scopes-and-launch-context-205, scopes-and-launch-context-207, scopes-and-launch-context-210, conformance-381, conformance-382
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn openid_gives_an_id_token_signed_with_a_key_the_server_publishes() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let document = well_known(&base).await;
    assert!(listed(&document, "capabilities").contains(&"sso-openid-connect".to_string()));
    assert_eq!(document["issuer"], ISSUER);
    assert_eq!(document["jwks_uri"], format!("{ISSUER}/jwks"));
    // OpenID Connect's own document, at the issuer: the same endpoints.
    let resp = reqwest::get(format!("{base}/.well-known/openid-configuration")).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.headers()["content-type"].to_str().unwrap().starts_with("application/json"));
    let openid: Value = resp.json().await.unwrap();
    for field in ["issuer", "authorization_endpoint", "token_endpoint", "jwks_uri"] {
        assert_eq!(openid[field], document[field], "{field}");
    }
    assert_eq!(listed(&openid, "response_types_supported"), ["code"]);
    assert_eq!(listed(&openid, "subject_types_supported"), ["public"]);
    assert_eq!(listed(&openid, "id_token_signing_alg_values_supported"), ["RS256"]);
    assert!(listed(&openid, "scopes_supported").contains(&"openid".to_string()));

    // The keys: bare JWKs (no certificate chain), public halves only.
    let raw: Value = reqwest::get(format!("{base}/jwks")).await.unwrap().json().await.unwrap();
    let keys = raw["keys"].as_array().expect("keys");
    assert!(!keys.is_empty());
    for key in keys {
        assert_eq!((&key["kty"], &key["alg"], &key["use"]), (&json!("RSA"), &json!("RS256"), &json!("sig")));
        for not_there in ["d", "p", "q", "dp", "dq", "qi", "x5c", "x5u", "x5t"] {
            assert!(key.get(not_there).is_none(), "{not_there}: {key}");
        }
    }
    let published = published_keys(&base).await;

    // The flow: the request as SMART App Launch has it, with `openid` and a
    // nonce; the token response has both tokens.
    let mut browser = Browser::new(&base);
    let scope = "openid launch/patient patient/Observation.rs";
    let login = browser.get(&authorize_query(scope, &[("nonce", Some("n-0S6_WzA2Mj"))])).await;
    let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    assert!(consent.body.contains("Know that it is you who signed in"), "{}", consent.body);
    let back = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")),
        ("scope", "openid"), ("scope", "launch/patient"), ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    let (status, _, raw) = exchange(&base, &code_fields(&value(&back.sent_to().1, "code").unwrap())).await;
    assert_eq!(status, 200, "{raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["scope"], scope);
    let (access, id_token) = (text(&body, "access_token"), text(&body, "id_token"));
    assert_ne!(access, id_token);
    let claims = id_claims(id_token, &published, "growth-chart").expect("verified with the published key");
    assert_eq!((claims["iss"].as_str(), claims["aud"].as_str(), claims["sub"].as_str()), (Some(ISSUER), Some("growth-chart"), Some("drsmith")));
    assert_eq!(claims["nonce"], "n-0S6_WzA2Mj");
    let (iat, exp) = (claims["iat"].as_u64().unwrap(), claims["exp"].as_u64().unwrap());
    assert_eq!(exp - iat, 300);
    // `fhirUser` wasn't asked for: not said.
    assert!(claims.get("fhirUser").is_none(), "{claims}");
    // The same user again is the same `sub`.
    let again = token_of(&base, SMITH, scope, None, Some("b")).await;
    assert_eq!(id_claims(text(&again, "id_token"), &published, "growth-chart").unwrap()["sub"], "drsmith");
    // Made out to the app: another app's check of it fails.
    assert!(id_claims(id_token, &published, "other-app").is_err());

    // Neither token stands in for the other. The id_token is no access
    // token at the API; and the access token is not signed with the RSA key
    // (it verifies with the server's secret, and with no published key).
    assert_eq!(api(&base, id_token, "/Observation/of-a").await.0, 401);
    assert_eq!(api(&base, access, "/Observation/of-a").await.0, 200);
    assert_eq!(jsonwebtoken::decode_header(access).unwrap().alg, jsonwebtoken::Algorithm::HS256);
    let mut any = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::RS256);
    any.validate_aud = false;
    for key in &published.keys {
        assert!(jsonwebtoken::decode::<Value>(access, &jsonwebtoken::DecodingKey::from_jwk(key).unwrap(), &any).is_err());
    }
    // An access token made to look signed by the published key (RS256 in
    // its header, the key's kid, signed with what anyone has: the public
    // key as an HMAC secret) is refused by the API.
    let forged = {
        let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256);
        header.kid = published.keys[0].common.key_id.clone();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let claims = json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "drsmith", "scope": "user/*.rs", "exp": now + 300, "iat": now});
        let public = serde_json::to_vec(&published.keys[0]).unwrap();
        jsonwebtoken::encode(&header, &claims, &jsonwebtoken::EncodingKey::from_secret(&public)).unwrap()
    };
    assert_eq!(api(&base, &forged, "/Observation/of-a").await.0, 401);

    // Without `openid`: no id_token. At a refresh: none (nobody signed in).
    let body = token_of(&base, SMITH, "launch/patient patient/Observation.rs fhirUser offline_access", None, Some("a")).await;
    assert!(body.get("id_token").is_none(), "{body}");
    let body = token_of(&base, SMITH, "openid launch/patient patient/Observation.rs offline_access", None, Some("a")).await;
    assert!(body.get("id_token").is_some());
    let (status, refreshed) = refresh(&base, text(&body, "refresh_token"), &[]).await;
    assert!(status == 200 && refreshed.get("id_token").is_none(), "{refreshed}");
    // Unticked at consent: not granted, no id_token.
    let body = token_of(&base, SMITH, scope, Some(&["launch/patient", "patient/Observation.rs"]), Some("a")).await;
    assert!(body.get("id_token").is_none() && body["scope"] == "launch/patient patient/Observation.rs", "{body}");
}

/// `fhirUser` with `openid`: the `id_token` names the user's own resource by
/// its URL on this server, a Patient's or a Practitioner's, and the URL
/// reads that resource. Every user has one: a user without is no user.
///
/// requirement: scopes-and-launch-context-197, scopes-and-launch-context-198, scopes-and-launch-context-209, conformance-358
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fhir_user_in_the_id_token_is_the_url_of_the_user_s_own_resource() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    assert!(listed(&well_known(&base).await, "capabilities").contains(&"sso-openid-connect".to_string()));
    let published = published_keys(&base).await;
    for (user, scope, fhir_user) in [
        (SMITH, "openid fhirUser launch/patient patient/Observation.rs user/Practitioner.rs", "Practitioner/smith"),
        (AMY, "openid fhirUser launch/patient patient/Patient.rs", "Patient/a"),
    ] {
        let mut browser = Browser::new(&base);
        let login = browser.get(&authorize_query(scope, &[])).await;
        let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", user.0), ("password", user.1)]).await;
        assert!(consent.body.contains("Know which record in this system is yours as a user"), "{}", consent.body);
        let body = token_of(&base, user, scope, None, Some("a")).await;
        assert_eq!(body["scope"], scope);
        let claims = id_claims(text(&body, "id_token"), &published, "growth-chart").unwrap();
        let url = claims["fhirUser"].as_str().unwrap_or_else(|| panic!("no fhirUser: {claims}"));
        assert_eq!(url, format!("{AUDIENCE}/{fhir_user}"), "the absolute URL, on this server's FHIR base");
        // The instance at that URL (the test's server answers at `base`).
        let (kind, id) = fhir_user.split_once('/').unwrap();
        let (status, resource) = api(&base, text(&body, "access_token"), &format!("/{fhir_user}")).await;
        assert_eq!(status, 200, "{resource}");
        assert_eq!((resource["resourceType"].as_str(), resource["id"].as_str()), (Some(kind), Some(id)));
        assert!(["Patient", "Practitioner", "PractitionerRole", "RelatedPerson", "Person"].contains(&kind));
    }
    // `openid` without `fhirUser`: an id_token that doesn't say; `fhirUser`
    // unticked at consent: the same.
    let body = token_of(&base, SMITH, "openid fhirUser launch/patient patient/Observation.rs", Some(&["openid", "launch/patient", "patient/Observation.rs"]), Some("a")).await;
    assert!(id_claims(text(&body, "id_token"), &published, "growth-chart").unwrap().get("fhirUser").is_none());
    // A user this server can't name in FHIR is not a user: the configuration
    // is refused at start (written to a file and loaded as a start loads
    // it), so `fhirUser` is never asked of one.
    let dir = TempDir::new().unwrap();
    for (what, unnamed) in [
        ("no fhir_user", wide_settings().replace("          fhir_user: \"Patient/a\"\n", "")),
        ("a fhir_user that is no person", wide_settings().replace("fhir_user: \"Patient/a\"", "fhir_user: \"Device/d\"")),
    ] {
        assert_ne!(unnamed, wide_settings());
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, format!("storage:\n  data_dir: data\n{unnamed}")).unwrap();
        let refused = ServerConfig::load(Some(path.to_str().unwrap())).err().unwrap_or_else(|| panic!("{what}: started")).to_string();
        assert!(refused.contains("fhir_user"), "{what}: {refused}");
    }
    std::fs::write(dir.path().join("config.yaml"), format!("storage:\n  data_dir: data\n{}", wide_settings())).unwrap();
    assert!(ServerConfig::load(Some(dir.path().join("config.yaml").to_str().unwrap())).is_ok(), "the same file with the user named starts");
}

/// The key is the data directory's: the same at the next start, so an
/// id_token signed before a restart verifies with the keys published after
/// it; and no route of this is there with the authorization server off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_signing_key_is_kept_across_a_restart_and_the_routes_follow_the_switch() {
    let dir = TempDir::new().unwrap();
    let yaml = wide_settings();
    let first = start_in(&yaml, dir.path(), true).await;
    seed(&first).await;
    let file = dir.path().join("authz-key.pem");
    assert!(file.exists(), "made at a start with the authorization server on");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let pem = std::fs::read_to_string(&file).unwrap();
    let body = token_of(&first, SMITH, "openid launch/patient patient/Observation.rs", None, Some("a")).await;
    let before = published_keys(&first).await;
    let second = start_in(&yaml, dir.path(), true).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), pem, "not made again");
    let after = published_keys(&second).await;
    assert_eq!(serde_json::to_value(&after).unwrap(), serde_json::to_value(&before).unwrap());
    assert!(id_claims(text(&body, "id_token"), &after, "growth-chart").is_ok());
    // The private key is nowhere in what is published.
    let published = reqwest::get(format!("{second}/jwks")).await.unwrap().text().await.unwrap();
    for line in pem.lines().filter(|l| !l.starts_with("-----") && l.len() > 20) {
        assert!(!published.contains(line));
    }
    // Off: no file is made, and neither route is there.
    let off_dir = TempDir::new().unwrap();
    let off = start_in(&settings(false), off_dir.path(), true).await;
    assert!(!off_dir.path().join("authz-key.pem").exists() && !off_dir.path().join("authz.sqlite").exists());
    for path in ["/jwks", "/.well-known/openid-configuration"] {
        assert_eq!(reqwest::get(format!("{off}{path}")).await.unwrap().status(), 404, "{path}");
    }
    let document = well_known(&off).await;
    assert!(document.get("issuer").is_none() && document.get("jwks_uri").is_none(), "{document}");
}

/// The launch page, as a practitioner uses it: signed in (through the login
/// page when nobody is), a patient and the app chosen, then an encounter of
/// that patient or none; the browser is sent to the app's `launch_uri` with
/// `iss` and `launch`. The browser, still signed in, and the launch's id.
async fn ehr_launch(base: &str, user: (&str, &str), patient: &str, encounter: Option<&str>) -> (Browser, String) {
    let mut browser = Browser::new(base);
    let login = browser.get("/launch").await;
    assert!(login.status == 200 && login.body.contains("<h1>Sign in</h1>") && login.body.contains("action=\"/authorize/login?then=launch\""), "{}", login.body);
    let back = browser.post("/authorize/login?then=launch", &[("form_token", &login.field("form_token")), ("username", user.0), ("password", user.1)]).await;
    assert_eq!((back.status, back.location.as_deref()), (303, Some("/launch")), "{}", back.body);
    let page = browser.get("/launch").await;
    assert!(page.status == 200 && page.body.contains("<h1>Open an app for a patient</h1>"), "{}", page.body);
    let form_token = page.field("form_token");
    let next = browser.post("/launch", &[("form_token", &form_token), ("patient", patient), ("app", "growth-chart"), ("step", "encounter")]).await;
    assert_eq!(next.status, 200, "{}", next.body);
    let sent = browser.post("/launch", &[("form_token", &form_token), ("patient", patient), ("app", "growth-chart"), ("encounter", encounter.unwrap_or("")), ("step", "launch")]).await;
    assert_eq!(sent.status, 303, "{}", sent.body);
    let (address, query) = sent.sent_to();
    assert_eq!(address, "https://app.example/launch");
    assert_eq!(value(&query, "iss").as_deref(), Some(AUDIENCE), "iss is the FHIR base URL");
    (browser, value(&query, "launch").expect("a launch"))
}

/// The app's part of an EHR launch, in the browser the launch was made in:
/// the authorization request that names the launch, consent, the exchange.
async fn launched_token(base: &str, browser: &mut Browser, launch: &str, scope: &str) -> Value {
    let consent = browser.get(&authorize_query(scope, &[("launch", Some(launch))])).await;
    assert!(consent.status == 200 && consent.body.contains("asks for access"), "{} {:?}", consent.body, consent.location);
    let offered: Vec<String> = consent.body.match_indices("name=\"scope\" value=\"").map(|(i, m)| consent.body[i + m.len()..].split('"').next().unwrap().to_string()).collect();
    let (form_token, request) = (consent.field("form_token"), consent.field("request"));
    let patient = consent.field("patient");
    let mut fields: Vec<(&str, &str)> = vec![("form_token", &form_token), ("request", &request), ("decision", "allow"), ("patient", &patient)];
    fields.extend(offered.iter().map(|s| ("scope", s.as_str())));
    let back = browser.post("/authorize/consent", &fields).await;
    let code = value(&back.sent_to().1, "code").unwrap_or_else(|| panic!("no code: {:?}", back.location));
    let (status, _, body) = exchange(base, &code_fields(&code)).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

/// `launch-ehr`, `context-ehr-patient` and `context-ehr-encounter` are
/// listed, and are so: an app opened from the launch page for a patient and
/// an encounter gets, for a request that names the launch, a token for that
/// patient with nobody asked for one again, `patient` and `encounter` beside
/// it as plain ids. With them the capabilities of Clinician Access for EHR
/// Launch are all there.
///
/// requirement: scopes-and-launch-context-171, conformance-351, conformance-352, conformance-361, conformance-362
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_opened_from_the_launch_page_gets_the_patient_and_the_encounter() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let capabilities = listed(&well_known(&base).await, "capabilities");
    for capability in ["launch-ehr", "client-public", "context-ehr-patient", "context-ehr-encounter", "permission-user", "permission-patient"] {
        assert!(capabilities.contains(&capability.to_string()), "{capability}: {capabilities:?}");
    }
    // The pages: the patients and the apps that can be opened, then the
    // patient's own encounters and no other patient's.
    let mut browser = Browser::new(&base);
    let login = browser.get("/launch").await;
    browser.post("/authorize/login?then=launch", &[("form_token", &login.field("form_token")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    let page = browser.get("/launch").await;
    assert!(page.body.contains("value=\"a\" required> Amy Shaw (a)") && page.body.contains("Bob &lt;Lee&gt; (b)") && page.body.contains("value=\"growth-chart\" required> Growth Chart"), "{}", page.body);
    assert_eq!(page.header("cache-control"), "no-store");
    assert!(!page.body.contains("<script"));
    let next = browser.post("/launch", &[("form_token", &page.field("form_token")), ("patient", "b"), ("app", "growth-chart"), ("step", "encounter")]).await;
    assert!(next.body.contains("value=\"enc-b\"> IMP (enc-b)") && !next.body.contains("enc-a"), "{}", next.body);
    // The redirect that answers the next post goes to the app: its origin
    // is where this page's form may end.
    assert!(next.header("content-security-policy").contains("form-action 'self' https://app.example;"), "{}", next.header("content-security-policy"));

    // A launch for patient b and b's encounter.
    let (mut browser, launch) = ehr_launch(&base, SMITH, "b", Some("enc-b")).await;
    assert_eq!(launch.len(), 43);
    // The consent page offers the launch's patient, picked, and no other.
    let scope = "launch launch/encounter patient/Observation.rs user/Practitioner.rs openid fhirUser";
    let consent = browser.get(&authorize_query(scope, &[("launch", Some(&launch))])).await;
    assert!(consent.body.contains("name=\"patient\" value=\"b\" checked") && !consent.body.contains("value=\"a\""), "{}", consent.body);
    assert!(consent.body.contains("Know the patient, and the encounter if one was chosen, it was opened for"), "{}", consent.body);
    // (That request used the launch up; a launch is made anew for the rest.)
    let (mut browser, launch) = ehr_launch(&base, SMITH, "b", Some("enc-b")).await;
    let body = launched_token(&base, &mut browser, &launch, scope).await;
    assert_eq!(body["scope"], scope);
    assert_eq!((&body["patient"], &body["encounter"]), (&json!("b"), &json!("enc-b")), "plain ids: {body}");
    // The token is the patient's: b's Observation, and not a's.
    assert_eq!(api(&base, text(&body, "access_token"), "/Observation/of-b").await.0, 200);
    assert_eq!(api(&base, text(&body, "access_token"), "/Observation/of-a").await.0, 404);
    assert!(body.get("id_token").is_some());

    // `launch` alone asks for the context: patient and encounter. With
    // `launch/encounter` and no `launch`: the encounter, and the patient the
    // patient scope needs. A launch with no encounter: none said.
    let (mut browser, launch) = ehr_launch(&base, SMITH, "a", Some("enc-a")).await;
    let body = launched_token(&base, &mut browser, &launch, "launch").await;
    assert_eq!((&body["scope"], &body["patient"], &body["encounter"]), (&json!("launch"), &json!("a"), &json!("enc-a")), "{body}");
    let (mut browser, launch) = ehr_launch(&base, SMITH, "a", Some("enc-a")).await;
    let body = launched_token(&base, &mut browser, &launch, "launch/encounter patient/Observation.rs").await;
    assert_eq!((&body["patient"], &body["encounter"]), (&json!("a"), &json!("enc-a")), "{body}");
    let (mut browser, launch) = ehr_launch(&base, SMITH, "a", None).await;
    let body = launched_token(&base, &mut browser, &launch, "launch patient/Observation.rs offline_access").await;
    assert!(body["patient"] == "a" && body.get("encounter").is_none(), "{body}");
    // The context stays with the grant at a refresh.
    let (mut browser, launch) = ehr_launch(&base, SMITH, "b", Some("enc-b")).await;
    let body = launched_token(&base, &mut browser, &launch, "launch patient/Observation.rs offline_access").await;
    let (status, next) = refresh(&base, text(&body, "refresh_token"), &[]).await;
    assert_eq!((status, &next["patient"], &next["encounter"]), (200, &json!("b"), &json!("enc-b")), "{next}");
    // Standalone, the launch scopes are not offered: nothing to give.
    let body = token_of(&base, SMITH, "launch launch/encounter launch/patient patient/Observation.rs", None, Some("a")).await;
    assert_eq!(body["scope"], "launch/patient patient/Observation.rs");
    assert!(body.get("encounter").is_none());
}

/// What a launch refuses: the launch page to a patient user and to nobody
/// signed in; an encounter of another patient, a patient or an app that
/// isn't there, a forged post; a launch named twice, by another user, or
/// made up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_is_its_user_s_named_once_and_holds_only_what_the_page_offered() {
    // A second app, with no `launch_uri`: not one the page opens.
    let no_launch = "        - client_id: no-launch\n          name: \"Not Opened From Here\"\n          redirect_uris: [\"https://other.example/cb\"]\n          \
                     allowed_scopes: [\"patient/*.rs\"]\n      users:\n";
    let (base, _dir) = start(&wide_settings().replacen("      users:\n", no_launch, 1)).await;
    seed(&base).await;
    // A patient user: no launch page, and no post to it.
    let mut amy = Browser::new(&base);
    let login = amy.get("/launch").await;
    let back = amy.post("/authorize/login?then=launch", &[("form_token", &login.field("form_token")), ("username", "amy"), ("password", "amy-pw")]).await;
    assert_eq!(back.location.as_deref(), Some("/launch"));
    let page = amy.get("/launch").await;
    assert!(page.status == 403 && !page.body.contains("name=\"patient\""), "{}", page.body);
    let grants = amy.get("/authorize/grants").await;
    let posted = amy.post("/launch", &[("form_token", &grants.field("form_token")), ("patient", "a"), ("app", "growth-chart"), ("step", "launch")]).await;
    assert_eq!(posted.status, 403, "{}", posted.body);
    // Nobody signed in posts nothing.
    let mut nobody = Browser::new(&base);
    let login = nobody.get("/launch").await;
    assert_eq!(nobody.post("/launch", &[("form_token", &login.field("form_token")), ("patient", "a"), ("app", "growth-chart"), ("step", "launch")]).await.status, 403);
    // The login's `then` is a word of the server's, not an address.
    let mut elsewhere = Browser::new(&base);
    let login = elsewhere.get("/launch").await;
    let back = elsewhere.post("/authorize/login?then=https://evil.example/", &[("form_token", &login.field("form_token")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    assert_eq!(back.location.as_deref(), Some("/authorize/grants"));

    // The practitioner's posts, held to what the page offers.
    let mut browser = Browser::new(&base);
    let login = browser.get("/launch").await;
    browser.post("/authorize/login?then=launch", &[("form_token", &login.field("form_token")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    let page = browser.get("/launch").await;
    assert!(page.body.contains("Growth Chart") && !page.body.contains("Not Opened From Here"), "{}", page.body);
    let form_token = page.field("form_token");
    for (what, fields) in [
        ("another patient's encounter", vec![("patient", "a"), ("app", "growth-chart"), ("encounter", "enc-b"), ("step", "launch")]),
        ("an encounter that isn't there", vec![("patient", "a"), ("app", "growth-chart"), ("encounter", "none"), ("step", "launch")]),
        ("a patient that isn't there", vec![("patient", "zz"), ("app", "growth-chart"), ("step", "launch")]),
        ("a patient that is no id", vec![("patient", "../Practitioner/smith"), ("app", "growth-chart"), ("step", "launch")]),
        ("an app that isn't there", vec![("patient", "a"), ("app", "stranger"), ("step", "launch")]),
        ("an app with no launch_uri", vec![("patient", "a"), ("app", "no-launch"), ("step", "launch")]),
        ("an app with no launch_uri, at the first step", vec![("patient", "a"), ("app", "no-launch"), ("step", "encounter")]),
        ("no app", vec![("patient", "a"), ("step", "launch")]),
        ("no step", vec![("patient", "a"), ("app", "growth-chart")]),
    ] {
        let mut all = vec![("form_token", form_token.as_str())];
        all.extend(fields);
        let answer = browser.post("/launch", &all).await;
        assert!(answer.status == 400 && answer.location.is_none(), "{what}: {} {:?}", answer.status, answer.location);
    }
    let forged = browser.post("/launch", &[("form_token", "not-the-token"), ("patient", "a"), ("app", "growth-chart"), ("step", "launch")]).await;
    assert_eq!(forged.status, 403);

    // A launch is named once; one made up names nothing: each told to the
    // app, at its redirect_uri.
    let refused = |answer: &Answer| {
        let (address, query) = answer.sent_to();
        (address, value(&query, "error"))
    };
    let (mut browser, launch) = ehr_launch(&base, SMITH, "a", None).await;
    assert_eq!(browser.get(&authorize_query("launch", &[("launch", Some(&launch))])).await.status, 200);
    let again = browser.get(&authorize_query("launch", &[("launch", Some(&launch))])).await;
    assert_eq!(refused(&again), (CALLBACK.to_string(), Some("invalid_request".to_string())));
    let made_up = browser.get(&authorize_query("launch", &[("launch", Some("not-a-launch"))])).await;
    assert_eq!(refused(&made_up), (CALLBACK.to_string(), Some("invalid_request".to_string())));

    // Another user signed in where the launch is named: refused, whether
    // they were signed in before the request or sign in for it.
    let (_, launch) = ehr_launch(&base, SMITH, "a", None).await;
    let mut other = Browser::new(&base);
    let login = other.get(&authorize_query("launch patient/Observation.rs", &[("launch", Some(&launch))])).await;
    assert!(login.body.contains("<h1>Sign in</h1>"), "{}", login.body);
    let back = other.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "amy"), ("password", "amy-pw")]).await;
    assert_eq!(refused(&back), (CALLBACK.to_string(), Some("access_denied".to_string())), "{}", back.body);
    let (_, launch) = ehr_launch(&base, SMITH, "b", None).await;
    let before = other.get(&authorize_query("launch patient/Observation.rs", &[("launch", Some(&launch))])).await;
    assert_eq!(refused(&before), (CALLBACK.to_string(), Some("access_denied".to_string())), "amy, signed in already: {}", before.body);
    // The launch's own user, signing in for it in another browser, goes on.
    let (_, launch) = ehr_launch(&base, SMITH, "b", None).await;
    let mut second = Browser::new(&base);
    let login = second.get(&authorize_query("launch patient/Observation.rs", &[("launch", Some(&launch))])).await;
    let consent = second.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    assert!(consent.body.contains("name=\"patient\" value=\"b\" checked"), "{}", consent.body);
    // The consent form can't be turned to another patient.
    let turned = second.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")),
        ("scope", "launch"), ("scope", "patient/Observation.rs"), ("patient", "a"), ("decision", "allow")]).await;
    assert_eq!(turned.status, 400, "{}", turned.body);
}

/// The launch context sazare gives is a patient and an encounter, as
/// top-level parameters. It sends no `fhirContext`, no `intent` and no
/// `tenant`: what SMART asks of their contents is asked of nothing here, and
/// this test holds that they stay absent (one that appears must meet those
/// rows). A launch scope for another resource type is not granted, so no
/// context that was granted is left unsaid.
///
/// requirement: scopes-and-launch-context-172, scopes-and-launch-context-174, scopes-and-launch-context-176, scopes-and-launch-context-177, scopes-and-launch-context-178, scopes-and-launch-context-188
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_s_context_is_a_patient_and_an_encounter_and_nothing_else() {
    let more = "\"launch\", \"launch/encounter\", \"launch/ImagingStudy\", \"launch/Location\"";
    let yaml = wide_settings().replace("\"launch\", \"launch/encounter\"", more);
    // A scope the server doesn't grant isn't one an app may list.
    assert!(sazare_server::config::read_yaml::<ServerConfig>(&yaml).is_ok(), "the text parses");
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("config.yaml"), format!("storage:\n  data_dir: data\n{yaml}")).unwrap();
    let refused = ServerConfig::load(Some(dir.path().join("config.yaml").to_str().unwrap())).expect_err("launch/ImagingStudy is no scope here").to_string();
    assert!(refused.contains("launch/ImagingStudy") && refused.contains("is not a scope"), "{refused}");

    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    // Asked for with the rest, it is dropped; what is granted is said.
    let (mut browser, launch) = ehr_launch(&base, SMITH, "a", Some("enc-a")).await;
    let scope = "launch launch/encounter launch/ImagingStudy launch/Location patient/Observation.rs offline_access";
    let body = launched_token(&base, &mut browser, &launch, scope).await;
    assert_eq!(body["scope"], "launch launch/encounter patient/Observation.rs offline_access");
    assert_eq!((&body["patient"], &body["encounter"]), (&json!("a"), &json!("enc-a")));
    let context = |body: &Value| {
        let mut keys: Vec<String> = body.as_object().unwrap().keys().filter(|k| !["access_token", "token_type", "expires_in", "scope", "refresh_token", "id_token"].contains(&k.as_str())).cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(context(&body), ["encounter", "patient"], "{body}");
    for absent in ["fhirContext", "intent", "tenant", "need_patient_banner", "smart_style_url"] {
        assert!(body.get(absent).is_none(), "{absent}: {body}");
    }
    // The same at a refresh, and for a standalone launch (a patient alone).
    let (_, next) = refresh(&base, text(&body, "refresh_token"), &[]).await;
    assert_eq!(context(&next), ["encounter", "patient"], "{next}");
    let standalone = token_of(&base, SMITH, "launch/patient patient/Observation.rs", None, Some("a")).await;
    assert_eq!(context(&standalone), ["patient"], "{standalone}");
}

/// The capability sets US Core asks of a certified system, both: Patient
/// Access for Standalone Apps and Clinician Access for EHR Launch, with
/// Patient Access for EHR Launch's capabilities among them; by SMART App
/// Launch's own flow; and every scope US Core requires, granted through an
/// EHR launch. No `intent` is sent, so none has a meaning to agree on.
///
/// requirement: scopes-and-launch-context-194, conformance-349, us-core-scopes-119, us-core-scopes-124, us-core-security-570
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_capability_sets_and_every_us_core_scope_by_an_ehr_launch() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let document = well_known(&base).await;
    let capabilities = listed(&document, "capabilities");
    let sets = [
        ("Patient Access for Standalone Apps", vec!["launch-standalone", "client-public", "context-standalone-patient", "permission-patient"]),
        ("Patient Access for EHR Launch", vec!["launch-ehr", "client-public", "context-ehr-patient", "permission-patient"]),
        ("Clinician Access for EHR Launch", vec!["launch-ehr", "client-public", "context-ehr-patient", "context-ehr-encounter", "permission-user", "permission-patient"]),
    ];
    for (set, needs) in &sets {
        for capability in needs {
            assert!(capabilities.contains(&capability.to_string()), "{set}: {capability}");
        }
    }
    // SMART App Launch's flow, from the EHR's side: `iss` and `launch` to
    // the app (`ehr_launch` holds them), discovery from `iss`, the request
    // with `launch` and `aud`, PKCE, the code, the token; with every scope
    // US Core requires for a patient, each granted and each used.
    let types = us_core_types();
    assert!(types.len() >= 20, "{types:?}");
    let scopes: Vec<String> = types.iter().map(|(_, t)| format!("patient/{t}.rs")).collect();
    let (mut browser, launch) = ehr_launch(&base, SMITH, "a", Some("enc-a")).await;
    let discovered: Value = reqwest::get(format!("{base}/.well-known/smart-configuration")).await.unwrap().json().await.unwrap();
    assert_eq!(discovered["authorization_endpoint"], format!("{ISSUER}/authorize"));
    let scope = format!("launch openid fhirUser {}", scopes.join(" "));
    let body = launched_token(&base, &mut browser, &launch, &scope).await;
    assert_eq!(body["scope"], scope, "every one granted");
    assert_eq!((&body["patient"], &body["encounter"]), (&json!("a"), &json!("enc-a")));
    assert!(body.get("intent").is_none());
    let access = text(&body, "access_token");
    for (_, kind) in &types {
        let (status, bundle) = api(&base, access, &format!("/{kind}?_count=1")).await;
        assert_eq!(status, 200, "{kind}: {bundle}");
    }
    assert_eq!(api(&base, access, "/Observation/of-a").await.0, 200);
    assert_eq!(api(&base, access, "/Observation/of-b").await.0, 404);
}

const OPS_KEY: &str = "ops-key-0123456789-0123456789";

/// `wide_settings` with an operator's API key, the scope `introspect` for
/// the app and for the backend client, and a second backend client that
/// may not introspect.
fn introspection_settings() -> String {
    let yaml = wide_settings();
    let with_key = yaml.replacen("auth:\n  enabled: true\n", "auth:\n  enabled: true\n  api_keys:\n    - name: ops\n      key_sha256: \"1d61d4b751f12626e416ce58813c9e245c3cee2fd13815cdf782ca7bac7bc7f8\"\n", 1);
    assert_ne!(with_key, yaml);
    let with_app = with_key.replace("\"launch\", \"launch/encounter\"", "\"launch\", \"launch/encounter\", \"introspect\"");
    assert_ne!(with_app, with_key);
    let with_backend = with_app.replacen("        allowed_scopes: [\"system/", "        allowed_scopes: [\"introspect\", \"system/", 1);
    assert_ne!(with_backend, with_app);
    with_backend + &format!("      - client_id: reader\n        jwks: {{\"keys\": [{RS384_JWK}]}}\n        allowed_scopes: [\"system/Patient.rs\"]\n")
}

/// A backend client's token for `scope`.
async fn backend_token(base: &str, client: &str, scope: &str, jti: &str) -> Value {
    let assertion = assertion_of(client, jti, &[]);
    let (status, body) = token(base, &[("grant_type", "client_credentials"), ("client_assertion_type", JWT_BEARER), ("client_assertion", &assertion), ("scope", scope)]).await;
    assert_eq!(status, 200, "{body}");
    body
}

/// `POST /introspect` as `caller` (a bearer credential), for `token`.
async fn introspect(base: &str, caller: Option<&str>, fields: &[(&str, &str)]) -> (u16, reqwest::header::HeaderMap, Value) {
    let mut request = reqwest::Client::new().post(format!("{base}/introspect")).form(fields);
    if let Some(caller) = caller {
        request = request.bearer_auth(caller);
    }
    let resp = request.send().await.unwrap();
    let (status, headers) = (resp.status().as_u16(), resp.headers().clone());
    (status, headers, resp.json().await.unwrap_or(Value::Null))
}

/// Token introspection as RFC 7662 has it: a form with `token`, from a
/// caller let in, answered in JSON with `active`, a boolean; and for an
/// active token the scope and the client as the token response had them,
/// and `exp`, an integer that agrees with the response's `expires_in`.
/// For anything that is no active token of this server's, `active: false`
/// and nothing more.
///
/// requirement: token-introspection-271, token-introspection-272, token-introspection-273, token-introspection-274, token-introspection-275, token-introspection-276
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn introspection_says_of_an_active_token_what_the_token_response_said() {
    let (base, _dir) = start(&introspection_settings()).await;
    seed(&base).await;
    let asked = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let scope = "launch/patient patient/Observation.rs offline_access";
    let body = token_of(&base, SMITH, scope, None, Some("a")).await;
    let access = text(&body, "access_token");
    let (status, headers, answer) = introspect(&base, Some(OPS_KEY), &[("token", access)]).await;
    assert_eq!(status, 200, "{answer}");
    assert!(headers["content-type"].to_str().unwrap().starts_with("application/json"));
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(answer["active"], json!(true), "a boolean: {answer}");
    assert_eq!(answer["scope"], body["scope"]);
    assert_eq!(answer["scope"], scope);
    assert_eq!(answer["client_id"], "growth-chart");
    // `exp`: an integer, the moment the response's `expires_in` counted to.
    let exp = answer["exp"].as_u64().unwrap_or_else(|| panic!("exp, an integer: {answer}"));
    let expires_in = body["expires_in"].as_u64().unwrap();
    assert!((asked + expires_in..=asked + expires_in + 5).contains(&exp), "exp {exp}, asked at {asked}, expires_in {expires_in}");
    assert_eq!(answer["iat"].as_u64().unwrap() + expires_in, exp);
    assert_eq!(answer["token_type"], "Bearer");
    // `token_type_hint` is taken, and changes nothing.
    let (_, _, hinted) = introspect(&base, Some(OPS_KEY), &[("token", access), ("token_type_hint", "access_token")]).await;
    assert_eq!(hinted, answer);

    // What is no active token of this server's: one answer, with nothing
    // in it but `active`.
    let inactive = json!({"active": false});
    let mut changed = access.to_string();
    changed.replace_range(changed.len() - 4.., "AAAA");
    let elsewhere = {
        let now = asked;
        let claims = json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "drsmith", "scope": scope, "client_id": "growth-chart", "exp": now + 300, "iat": now});
        jsonwebtoken::encode(&jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256), &claims, &jsonwebtoken::EncodingKey::from_secret(b"another-server-secret-0123456789-0123456789")).unwrap()
    };
    let made = |claims: Value| jsonwebtoken::encode(&jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256), &claims, &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes())).unwrap();
    let expired = made(json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "drsmith", "scope": scope, "exp": asked - 1, "iat": asked - 301}));
    let just_expired = made(json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "drsmith", "scope": scope, "exp": asked, "iat": asked - 300}));
    let for_another = made(json!({"iss": ISSUER, "aud": "https://elsewhere.example/fhir", "sub": "drsmith", "scope": scope, "exp": asked + 300}));
    let by_another = made(json!({"iss": "https://idp.example", "aud": AUDIENCE, "sub": "drsmith", "scope": scope, "exp": asked + 300}));
    let no_exp = made(json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "drsmith", "scope": scope}));
    let not_yet = made(json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "drsmith", "scope": scope, "exp": asked + 900, "nbf": asked + 600}));
    let id_token = token_of(&base, SMITH, "openid launch/patient patient/Observation.rs", None, Some("a")).await;
    for (what, token) in [
        ("text that is no token", "invalid_token_value"),
        ("a token changed after it was signed", changed.as_str()),
        ("a token signed with another secret", elsewhere.as_str()),
        ("an expired token", expired.as_str()),
        ("a token at its last second", just_expired.as_str()),
        ("a token for another server", for_another.as_str()),
        ("a token of another issuer", by_another.as_str()),
        ("a token with no end", no_exp.as_str()),
        ("a token not yet good", not_yet.as_str()),
        ("a refresh token", text(&body, "refresh_token")),
        ("an id_token", text(&id_token, "id_token")),
        ("the operator's key", OPS_KEY),
    ] {
        let (status, _, answer) = introspect(&base, Some(OPS_KEY), &[("token", token)]).await;
        assert_eq!((status, &answer), (200, &inactive), "{what}");
    }
    // The request itself: a token, once, in a form.
    assert_eq!(introspect(&base, Some(OPS_KEY), &[]).await.0, 400);
    assert_eq!(introspect(&base, Some(OPS_KEY), &[("token", "")]).await.0, 400);
    assert_eq!(introspect(&base, Some(OPS_KEY), &[("token", access), ("token", "invalid_token_value")]).await.0, 400);
    let json_body = reqwest::Client::new().post(format!("{base}/introspect")).bearer_auth(OPS_KEY).json(&json!({"token": access})).send().await.unwrap();
    assert_eq!(json_body.status(), 400);
    assert_eq!(reqwest::Client::new().get(format!("{base}/introspect?token={access}")).bearer_auth(OPS_KEY).send().await.unwrap().status(), 405);
}

/// The launch context of the token response comes back at introspection,
/// and the `iss` and `sub` the id_token had. A caller is let in by a bearer
/// token of this server's with the scope for it, a backend service's or an
/// app's, and then introspects the tokens of any client; a token without
/// the scope, and no credentials at all, are let in for nothing. A grant
/// ended makes its token inactive here at once.
///
/// requirement: token-introspection-277, token-introspection-278, token-introspection-279, token-introspection-282, token-introspection-283
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn introspection_gives_the_context_and_is_for_callers_with_the_scope() {
    let (base, _dir) = start(&introspection_settings()).await;
    seed(&base).await;
    // A token from an EHR launch, with an id_token beside it.
    let (mut browser, launch) = ehr_launch(&base, SMITH, "b", Some("enc-b")).await;
    let scope = "launch openid fhirUser patient/Observation.rs offline_access";
    let body = launched_token(&base, &mut browser, &launch, scope).await;
    let (access, id_token) = (text(&body, "access_token"), text(&body, "id_token"));
    let of_id_token = id_claims(id_token, &published_keys(&base).await, "growth-chart").unwrap();

    // The callers: a backend service with the scope, an app's token with
    // it, and the operator. Each is told the same of the same token.
    let service = backend_token(&base, "backend", "introspect", "i-1").await;
    assert_eq!(service["scope"], "introspect");
    let app = token_of(&base, AMY, "launch/patient patient/Observation.rs introspect", None, Some("a")).await;
    assert_eq!(app["scope"], "launch/patient patient/Observation.rs introspect");
    let (status, _, answer) = introspect(&base, Some(text(&service, "access_token")), &[("token", access)]).await;
    assert_eq!((status, &answer["active"]), (200, &json!(true)), "{answer}");
    for caller in [text(&app, "access_token"), OPS_KEY] {
        assert_eq!(introspect(&base, Some(caller), &[("token", access)]).await.2, answer);
    }
    // The context, as the token response had it.
    assert_eq!((&answer["patient"], &answer["encounter"]), (&body["patient"], &body["encounter"]));
    assert_eq!((&answer["patient"], &answer["encounter"]), (&json!("b"), &json!("enc-b")));
    // `iss` and `sub`, the id_token's; and `fhirUser` as it had it.
    assert_eq!((&answer["iss"], &answer["sub"], &answer["fhirUser"]), (&of_id_token["iss"], &of_id_token["sub"], &of_id_token["fhirUser"]));
    assert_eq!(answer["sub"], "drsmith");
    assert_eq!((&answer["scope"], &answer["client_id"]), (&json!(scope), &json!("growth-chart")));
    // Tokens of any client: the backend service's own, the app's (a patient
    // user's, of another client than the caller), another backend client's.
    let reader = backend_token(&base, "reader", "system/Patient.rs", "i-2").await;
    let caller = text(&service, "access_token");
    let (_, _, of_app) = introspect(&base, Some(caller), &[("token", text(&app, "access_token"))]).await;
    assert_eq!((&of_app["active"], &of_app["client_id"], &of_app["sub"], &of_app["patient"]), (&json!(true), &json!("growth-chart"), &json!("amy"), &json!("a")), "{of_app}");
    assert!(of_app.get("encounter").is_none() && of_app.get("fhirUser").is_none(), "nothing the token response didn't have: {of_app}");
    let (_, _, of_reader) = introspect(&base, Some(caller), &[("token", text(&reader, "access_token"))]).await;
    assert_eq!((&of_reader["active"], &of_reader["client_id"], &of_reader["scope"]), (&json!(true), &json!("reader"), &json!("system/Patient.rs")), "{of_reader}");
    assert!(of_reader.get("patient").is_none(), "{of_reader}");
    let (_, _, of_itself) = introspect(&base, Some(caller), &[("token", caller)]).await;
    assert_eq!((&of_itself["active"], &of_itself["client_id"]), (&json!(true), &json!("backend")));

    // Who is not let in, and learns nothing: no credentials; a token of
    // this server's without the scope (the reader's, and the launch's own
    // token asking about itself); a bad key.
    let (status, _, answer) = introspect(&base, None, &[("token", access)]).await;
    assert!(status == 401 && answer.get("active").is_none(), "{answer}");
    for (what, caller) in [("a backend client without the scope", text(&reader, "access_token")), ("the token itself", access)] {
        let (status, _, answer) = introspect(&base, Some(caller), &[("token", access)]).await;
        assert!(status == 403 && answer.get("active").is_none() && answer["error"] == "insufficient_scope", "{what}: {status} {answer}");
    }
    assert_eq!(introspect(&base, Some("not-a-key"), &[("token", access)]).await.0, 401);
    // The scope lets a token ask, and nothing else: it reads no data.
    assert_eq!(api(&base, caller, "/Patient/a").await.0, 403);

    // A grant ended: by its app, the token is inactive at once (the API
    // takes it until it expires, which the README says).
    let (status, _, before) = introspect(&base, Some(OPS_KEY), &[("token", access)]).await;
    assert_eq!((status, &before["active"]), (200, &json!(true)));
    let revoked = reqwest::Client::new().post(format!("{base}/revoke")).form(&[("token", text(&body, "refresh_token")), ("client_id", "growth-chart")]).send().await.unwrap();
    assert_eq!(revoked.status(), 200);
    assert_eq!(introspect(&base, Some(OPS_KEY), &[("token", access)]).await.2, json!({"active": false}));
    assert_eq!(api(&base, access, "/Observation/of-b").await.0, 200);
    // A token of a grant that was never kept (no refresh token) has its time alone.
    let brief = token_of(&base, SMITH, "launch/patient patient/Observation.rs", None, Some("a")).await;
    assert_eq!(introspect(&base, Some(OPS_KEY), &[("token", text(&brief, "access_token"))]).await.2["active"], json!(true));
}

/// US Core: a server supports token introspection as SMART App Launch has
/// it, and says where in its well-known document.
///
/// requirement: us-core-scopes-123, us-core-scopes-173
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_well_known_document_names_the_introspection_endpoint_and_it_answers() {
    let (base, _dir) = start(&introspection_settings()).await;
    seed(&base).await;
    let document = well_known(&base).await;
    assert_eq!(document["introspection_endpoint"], format!("{ISSUER}/introspect"));
    // The endpoint the document names (the test's server is at `base`).
    let path = document["introspection_endpoint"].as_str().unwrap().strip_prefix(ISSUER).unwrap();
    let body = token_of(&base, AMY, "launch/patient patient/Observation.rs", None, Some("a")).await;
    let resp = reqwest::Client::new().post(format!("{base}{path}")).bearer_auth(OPS_KEY).form(&[("token", text(&body, "access_token"))]).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let answer: Value = resp.json().await.unwrap();
    assert_eq!((&answer["active"], &answer["scope"], &answer["client_id"], &answer["patient"]), (&json!(true), &body["scope"], &json!("growth-chart"), &json!("a")), "{answer}");
    // Not open, on a server that asks no credentials of its API either
    // (`auth.enabled: false`): nobody is told apart there, so nobody is let
    // in, and nothing is said of the token.
    let open_api = introspection_settings().replacen("auth:\n  enabled: true\n", "auth:\n  enabled: false\n", 1);
    assert_ne!(open_api, introspection_settings());
    let (open, _dir) = start(&open_api).await;
    seed(&open).await;
    let token = token_of(&open, AMY, "launch/patient patient/Observation.rs", None, Some("a")).await;
    for caller in [None, Some(OPS_KEY)] {
        let (status, _, answer) = introspect(&open, caller, &[("token", text(&token, "access_token"))]).await;
        assert!(status == 401 && answer.get("active").is_none(), "{caller:?}: {status} {answer}");
    }
    // With the authorization server off: not in the document, and not there
    // for a caller with credentials.
    let off_yaml = settings(false).replacen("auth:\n  enabled: true\n", "auth:\n  enabled: true\n  api_keys:\n    - name: ops\n      key_sha256: \"1d61d4b751f12626e416ce58813c9e245c3cee2fd13815cdf782ca7bac7bc7f8\"\n", 1);
    let (off, _dir) = start(&off_yaml).await;
    assert!(well_known(&off).await.get("introspection_endpoint").is_none());
    assert_eq!(introspect(&off, Some(OPS_KEY), &[("token", "x")]).await.0, 404);
}

/// As `wide_settings`, with an app that may also be granted scopes that
/// write.
fn writing_settings() -> String {
    let yaml = wide_settings();
    let writing = yaml.replace("\"patient/*.rs\"", "\"patient/*.cruds\"").replace("\"user/*.rs\"", "\"user/*.cruds\"");
    assert_ne!(writing, yaml);
    writing
}

async fn send(base: &str, method: reqwest::Method, token: Option<&str>, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut request = reqwest::Client::new().request(method, format!("{base}{path}"));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.header("content-type", "application/fhir+json").body(body.to_string());
    }
    let resp = request.send().await.unwrap();
    (resp.status().as_u16(), resp.json().await.unwrap_or(Value::Null))
}

fn observation(patient: &str) -> Value {
    json!({"resourceType": "Observation", "status": "final", "code": {"text": "w"}, "subject": {"reference": format!("Patient/{patient}")}})
}

/// The resource server checks the token and that its scope covers what is
/// asked: a request with none, with one changed or past its time, is not
/// let in, and one whose scope is for another type or another permission is
/// refused. `permission-patient`, `permission-user` and `permission-v1` are
/// listed, and are so: a patient-level scope reaches one patient's data,
/// whichever patient the launch was for; a user-level scope what the user
/// can reach; and the v1 way of writing a scope is read.
///
/// requirement: app-launch-95, conformance-367, conformance-368, conformance-369, scopes-and-launch-context-136, us-core-scopes-128
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_api_holds_a_token_to_its_scopes_patient_level_user_level_and_v1() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let capabilities = listed(&well_known(&base).await, "capabilities");
    for capability in ["permission-patient", "permission-user", "permission-v1"] {
        assert!(capabilities.contains(&capability.to_string()), "{capability}");
    }
    let get = reqwest::Method::GET;
    // A patient-level scope: one patient's data, the one the launch is for.
    let body = token_of(&base, SMITH, "launch/patient patient/Observation.rs", None, Some("a")).await;
    let for_a = text(&body, "access_token").to_string();
    assert_eq!(send(&base, get.clone(), Some(&for_a), "/Observation/of-a", None).await.0, 200);
    assert_eq!(send(&base, get.clone(), Some(&for_a), "/Observation/of-b", None).await.0, 404);
    let (status, found) = send(&base, get.clone(), Some(&for_a), "/Observation", None).await;
    let ids = |bundle: &Value| bundle["entry"].as_array().map(|e| e.iter().map(|e| e["resource"]["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()).unwrap_or_default();
    assert_eq!((status, ids(&found)), (200, vec!["of-a".to_string()]), "{found}");
    // The same scope, a launch for b: b's, and not a's. The scope says what, the launch who.
    let for_b = token_of(&base, SMITH, "launch/patient patient/Observation.rs", None, Some("b")).await;
    let (_, found) = send(&base, get.clone(), Some(text(&for_b, "access_token")), "/Observation", None).await;
    assert_eq!(ids(&found), ["of-b"]);
    // The token is held to its scope: another type, and a write, are refused.
    assert_eq!(send(&base, get.clone(), Some(&for_a), "/Encounter/enc-a", None).await.0, 403);
    assert_eq!(send(&base, get.clone(), Some(&for_a), "/Encounter", None).await.0, 403);
    assert_eq!(send(&base, reqwest::Method::POST, Some(&for_a), "/Observation", Some(observation("a"))).await.0, 403);
    assert_eq!(send(&base, reqwest::Method::DELETE, Some(&for_a), "/Observation/of-a", None).await.0, 403);
    // And is a token of this server's, as it was issued, in its time.
    assert_eq!(send(&base, get.clone(), None, "/Observation/of-a", None).await.0, 401);
    let mut changed = for_a.clone();
    changed.replace_range(changed.len() - 4.., "AAAA");
    assert_eq!(send(&base, get.clone(), Some(&changed), "/Observation/of-a", None).await.0, 401);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let past = jsonwebtoken::encode(&jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "drsmith", "scope": "patient/Observation.rs", "patient": "a", "exp": now - 600}),
        &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes())).unwrap();
    assert_eq!(send(&base, get.clone(), Some(&past), "/Observation/of-a", None).await.0, 401);

    // A user-level scope: what the user can reach, which here is every patient's.
    let by_user = token_of(&base, SMITH, "user/Observation.rs", None, None).await;
    assert!(by_user.get("patient").is_none());
    let (_, found) = send(&base, get.clone(), Some(text(&by_user, "access_token")), "/Observation", None).await;
    let mut all = ids(&found);
    all.sort();
    assert_eq!(all, ["of-a", "of-b"]);
    assert_eq!(send(&base, get.clone(), Some(text(&by_user, "access_token")), "/Encounter", None).await.0, 403);
    // The v1 way of writing a scope: `.read` is read and search.
    let v1 = token_of(&base, SMITH, "launch/patient patient/Observation.read user/Encounter.read", None, Some("a")).await;
    assert_eq!(v1["scope"], "launch/patient patient/Observation.read user/Encounter.read");
    let v1 = text(&v1, "access_token");
    assert_eq!(send(&base, get.clone(), Some(v1), "/Observation/of-a", None).await.0, 200);
    assert_eq!(ids(&send(&base, get.clone(), Some(v1), "/Observation", None).await.1), ["of-a"]);
    assert_eq!(send(&base, get.clone(), Some(v1), "/Encounter/enc-b", None).await.0, 200);
    assert_eq!(send(&base, reqwest::Method::POST, Some(v1), "/Observation", Some(observation("a"))).await.0, 403);
}

/// What a scope grants and what it doesn't override: a scope for every type
/// reaches every type; each request in a batch or a transaction is held to
/// the token as it would be alone; and the server's own rule stands over a
/// scope that would allow more (a patient-level write that names another
/// patient).
///
/// An update where the id is new makes the resource for a token with `c`
/// as well as `u`, and is refused for one with `u` alone: sazare takes a
/// create for a create, however it is asked. SMART's note on it ("some
/// servers allow for an update operation to create a new instance, and this
/// is allowed by the update scope", scopes-and-launch-context #123) is read
/// as leave given to a server, not as a duty (decided 2026-12-16, the
/// maintainer): an update that creates is under the update scope here too,
/// with the create scope beside it.
///
/// requirement: scopes-and-launch-context-119, scopes-and-launch-context-123, scopes-and-launch-context-130, scopes-and-launch-context-140, scopes-and-launch-context-144
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scope_grants_its_types_and_the_server_s_rules_stand_over_it() {
    let (base, _dir) = start(&writing_settings()).await;
    seed(&base).await;
    let (get, post, put) = (reqwest::Method::GET, reqwest::Method::POST, reqwest::Method::PUT);
    // A wildcard: every type there is, the ones nothing is stored of too.
    let wide = token_of(&base, SMITH, "user/*.rs", None, None).await;
    let wide = text(&wide, "access_token");
    for kind in ["Patient", "Observation", "Encounter", "Practitioner", "Condition", "Appointment", "ImagingStudy", "Basic"] {
        assert_eq!(send(&base, get.clone(), Some(wide), &format!("/{kind}"), None).await.0, 200, "{kind}");
    }
    assert_eq!(send(&base, get.clone(), Some(wide), "/Observation/of-b", None).await.0, 200, "data available to the user, not only about the user");
    // ...and what it has no letter for, it doesn't do.
    assert_eq!(send(&base, post.clone(), Some(wide), "/Observation", Some(observation("a"))).await.0, 403);

    // An update of an id that isn't there is a create: with `u` alone it is
    // refused, and says which permission it wants; with `c` and `u` it makes
    // the resource (the comment above, on SMART's #123).
    let updating = token_of(&base, SMITH, "user/Practitioner.u", None, None).await;
    let updating = text(&updating, "access_token");
    let new_one = json!({"resourceType": "Practitioner", "id": "new-one"});
    let (status, refused) = send(&base, put.clone(), Some(updating), "/Practitioner/new-one", Some(new_one.clone())).await;
    assert!(status == 403 && refused.to_string().contains("'c' permission"), "{status} {refused}");
    assert_eq!(send(&base, put.clone(), Some(updating), "/Practitioner/smith", Some(json!({"resourceType": "Practitioner", "id": "smith", "active": true}))).await.0, 200, "an update of one that is there");
    let both = token_of(&base, SMITH, "user/Practitioner.cu", None, None).await;
    let (status, made) = send(&base, put.clone(), Some(text(&both, "access_token")), "/Practitioner/new-one", Some(new_one)).await;
    assert_eq!(status, 201, "{made}");
    assert_eq!(send(&base, post.clone(), Some(updating), "/Practitioner", Some(json!({"resourceType": "Practitioner"}))).await.0, 403, "a create by POST is `c`");

    // A batch and a transaction: each request in them, by the token.
    let writer = token_of(&base, SMITH, "user/Observation.cruds", None, None).await;
    let writer = text(&writer, "access_token");
    let entries = json!([
        {"request": {"method": "POST", "url": "Observation"}, "resource": observation("a")},
        {"request": {"method": "POST", "url": "Encounter"}, "resource": {"resourceType": "Encounter", "status": "finished", "class": {"code": "AMB"}, "subject": {"reference": "Patient/a"}}},
        {"request": {"method": "GET", "url": "Patient/a"}},
    ]);
    // Each kind of Bundle is refused for the one request in it the token
    // may not make, which the answer names; and none of it is done.
    let count = |base: String, token: String| async move { send(&base, reqwest::Method::GET, Some(&token), "/Observation?_summary=count", None).await.1["total"].clone() };
    let before = count(base.clone(), wide.to_string()).await;
    for kind in ["batch", "transaction"] {
        let (status, answer) = send(&base, post.clone(), Some(writer), "/", Some(json!({"resourceType": "Bundle", "type": kind, "entry": entries}))).await;
        assert!(status == 403 && answer.to_string().contains("entry[1]") && answer.to_string().contains("Encounter"), "{kind}: {status} {answer}");
        assert_eq!(count(base.clone(), wide.to_string()).await, before, "{kind}: nothing of it is done");
    }
    // The same Bundles without that request: each of the rest is done, or
    // refused by what it is (the read of a type the token has no scope for
    // is the next one named).
    let (status, answer) = send(&base, post.clone(), Some(writer), "/", Some(json!({"resourceType": "Bundle", "type": "batch",
        "entry": [entries[0].clone(), {"request": {"method": "GET", "url": "Observation/of-b"}}]}))).await;
    assert_eq!(status, 200, "{answer}");
    let statuses: Vec<String> = answer["entry"].as_array().unwrap().iter().map(|e| e["response"]["status"].as_str().unwrap()[..3].to_string()).collect();
    assert_eq!(statuses, ["201", "200"], "{answer}");
    let (status, answer) = send(&base, post.clone(), Some(writer), "/", Some(json!({"resourceType": "Bundle", "type": "transaction", "entry": [entries[0].clone()]}))).await;
    assert!(status == 200 && answer["entry"][0]["response"]["status"].as_str().is_some_and(|s| s.starts_with("201")), "{status} {answer}");
    let no_scope_to_read = json!([entries[0].clone(), entries[2].clone()]);
    let (status, answer) = send(&base, post.clone(), Some(writer), "/", Some(json!({"resourceType": "Bundle", "type": "batch", "entry": no_scope_to_read}))).await;
    assert!(status == 403 && answer.to_string().contains("entry[1]") && answer.to_string().contains("Patient"), "{status} {answer}");

    // The server's rule over the scope: a patient-level scope with every
    // letter, for patient a, writes nothing that names patient b.
    let for_a = token_of(&base, SMITH, "launch/patient patient/Observation.cruds", None, Some("a")).await;
    let for_a = text(&for_a, "access_token");
    assert_eq!(send(&base, post.clone(), Some(for_a), "/Observation", Some(observation("a"))).await.0, 201);
    assert_eq!(send(&base, post.clone(), Some(for_a), "/Observation", Some(observation("b"))).await.0, 403);
    assert_eq!(send(&base, put.clone(), Some(for_a), "/Observation/of-b", Some({ let mut o = observation("a"); o["id"] = json!("of-b"); o })).await.0, 404);
    assert_eq!(send(&base, reqwest::Method::DELETE, Some(for_a), "/Observation/of-b", None).await.0, 204);
    assert_eq!(send(&base, get.clone(), Some(wide), "/Observation/of-b", None).await.0, 200, "b's is still there");
}

/// US Core: the well-known document lists the scopes US Core requires for
/// the profiles the server has, each written out: an app allowed a scope
/// for every type is allowed each of them, and the document says each.
///
/// requirement: us-core-scopes-168
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_well_known_document_lists_each_us_core_scope_an_app_may_have() {
    let (base, _dir) = start(&wide_settings()).await;
    let supported = listed(&well_known(&base).await, "scopes_supported");
    let types = us_core_types();
    assert_eq!(types.len(), 23, "{types:?}");
    for (_, kind) in &types {
        for context in ["patient", "user", "system"] {
            let scope = format!("{context}/{kind}.rs");
            assert!(supported.contains(&scope), "{scope} is not listed");
        }
    }
    // The scopes as the app has them stay, with the others it may have.
    for listed_as_written in ["patient/*.rs", "user/*.rs", "launch/patient", "openid", "fhirUser", "offline_access"] {
        assert!(supported.contains(&listed_as_written.to_string()), "{listed_as_written}");
    }
    // Only what may be granted: an app with `patient/*.rs` and one `user/`
    // scope has every `patient/` scope written out and no other `user/` one.
    let (narrow, _dir) = start(&settings(true)).await;
    let supported = listed(&well_known(&narrow).await, "scopes_supported");
    assert!(supported.contains(&"patient/Observation.rs".to_string()) && supported.contains(&"user/Practitioner.rs".to_string()));
    assert!(!supported.contains(&"user/Observation.rs".to_string()) && !supported.iter().any(|s| s.starts_with("system/")), "{supported:?}");
    // And each one listed is granted when asked (the four tests of US Core's
    // scopes ask each): here, one that only the writing-out names.
    seed(&narrow).await;
    let body = token_of(&narrow, SMITH, "launch/patient patient/Observation.rs", None, Some("a")).await;
    assert_eq!(body["scope"], "launch/patient patient/Observation.rs");
}

/// US Core: audit logs are kept of the transactions. A read, a search, a
/// create and a refusal by a launch's token are each in the audit log, by
/// what was done, to what, and how it ended.
///
/// requirement: us-core-security-562
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_launch_s_token_does_is_in_the_audit_log() {
    let dir = TempDir::new().unwrap();
    let base = start_in(&writing_settings(), dir.path(), false).await;
    seed(&base).await;
    let body = token_of(&base, SMITH, "launch/patient patient/Observation.cruds", None, Some("a")).await;
    let token = text(&body, "access_token");
    assert_eq!(send(&base, reqwest::Method::GET, Some(token), "/Observation/of-a", None).await.0, 200);
    assert_eq!(send(&base, reqwest::Method::GET, Some(token), "/Observation", None).await.0, 200);
    let (status, made) = send(&base, reqwest::Method::POST, Some(token), "/Observation", Some(observation("a"))).await;
    assert_eq!(status, 201, "{made}");
    let made_id = made["id"].as_str().unwrap().to_string();
    assert_eq!(send(&base, reqwest::Method::GET, Some(token), "/Observation/of-b", None).await.0, 404);
    // The store of this server (a directory of its own under the data directory).
    let audit_file = std::fs::read_dir(dir.path()).unwrap().filter_map(|e| e.ok()).map(|e| e.path().join("a.sqlite")).find(|p| p.exists()).expect("the audit log");
    let mut seen = Vec::new();
    for _ in 0..150 {
        let audit = AuditLog::open(&audit_file).unwrap();
        seen = audit.recent_entries(200).unwrap();
        let has = |kind: &str, id: &str, ok: bool| seen.iter().any(|(_, _, rt, rid, result)| rt.as_deref() == Some(kind) && rid.as_deref() == Some(id) && (result == "success") == ok);
        if has("Observation", "of-a", true) && has("Observation", &made_id, true) && has("Observation", "of-b", false) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("not in the audit log: {seen:?}");
}

/// Patient.link, which sazare stores as it stores any element: it joins no
/// two records for authorization. A token for one patient reaches nothing
/// of a patient the first is linked to, and the README says so.
///
/// requirement: scopes-and-launch-context-139
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_between_patients_gives_a_token_nothing_of_the_other() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let exp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 600;
    let system = jsonwebtoken::encode(&jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &json!({"iss": ISSUER, "aud": AUDIENCE, "sub": "seed", "scope": "system/*.cruds", "exp": exp}), &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes())).unwrap();
    for (this, other, kind) in [("a", "b", "seealso"), ("b", "a", "replaced-by")] {
        let patient = json!({"resourceType": "Patient", "id": this, "link": [{"other": {"reference": format!("Patient/{other}")}, "type": kind}]});
        assert_eq!(send(&base, reqwest::Method::PUT, Some(&system), &format!("/Patient/{this}"), Some(patient)).await.0, 200);
    }
    let body = token_of(&base, AMY, "launch/patient patient/Patient.rs patient/Observation.rs", None, Some("a")).await;
    let token = text(&body, "access_token");
    let get = reqwest::Method::GET;
    assert_eq!(send(&base, get.clone(), Some(token), "/Patient/a", None).await.0, 200);
    assert_eq!(send(&base, get.clone(), Some(token), "/Patient/b", None).await.0, 404);
    assert_eq!(send(&base, get.clone(), Some(token), "/Observation/of-b", None).await.0, 404);
    let (_, found) = send(&base, get.clone(), Some(token), "/Observation", None).await;
    assert_eq!(found["entry"].as_array().map(Vec::len), Some(1), "{found}");
    assert_eq!(send(&base, get.clone(), Some(token), "/Patient?link=Patient/a", None).await.1["total"], json!(0), "b, which links to a, is not found either");
    // The documentation says how it is.
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md")).unwrap();
    assert!(readme.contains("`Patient.link`") && readme.contains("joins no two records"), "the README is to say what a link between patients does for authorization");
}

/// A password is checked with Argon2, which is CPU and memory by design:
/// the login page's checks take a place among the server's bound for all
/// of them (four at once), as a Basic login's do. With every place taken, a
/// login waits; it is not run beside them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_takes_a_place_among_the_password_checks_that_may_run_at_once() {
    use sazare_server::auth::credentials::{verify_slot, verify_slots};
    let (base, _dir) = start(&settings(true)).await;
    let mut browser = Browser::new(&base);
    let login = browser.get(&authorize_query("patient/Observation.rs", &[])).await;
    let (form_token, request) = (login.field("form_token"), login.field("request"));
    // Every place taken (as by that many logins being checked).
    let mut held = Vec::new();
    for _ in 0..verify_slots() {
        held.push(verify_slot().await.expect("a place"));
    }
    let attempt = tokio::spawn({
        let (base, cookie) = (base.clone(), browser.cookie.clone().unwrap());
        async move {
            let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
            http.post(format!("{base}/authorize/login")).header("cookie", cookie)
                // (A user of the test's, whose hash is of the lowest cost: checked
                // in a few milliseconds once it has a place.)
                .form(&[("form_token", form_token.as_str()), ("request", request.as_str()), ("username", "drsmith"), ("password", "wrong")])
                .send().await.unwrap().status().as_u16()
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert!(!attempt.is_finished(), "a login was checked with every place taken");
    drop(held);
    assert_eq!(tokio::time::timeout(std::time::Duration::from_secs(10), attempt).await.expect("once a place is free").unwrap(), 401);
}

/// The forms of these routes are small: one longer than 64 KiB is not read
/// (the server's own limit on a body is for Bundles and imports), whatever
/// route of the authorization server it is sent to, and a password in it is
/// not hashed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_form_longer_than_these_pages_have_is_not_read() {
    let (base, _dir) = start(&introspection_settings()).await;
    let mut browser = Browser::new(&base);
    let login = browser.get(&authorize_query("patient/Observation.rs", &[])).await;
    let (form_token, request) = (login.field("form_token"), login.field("request"));
    let long = "x".repeat(sazare_server::authorization::MAX_FORM_BYTES);
    let started = std::time::Instant::now();
    let refused = browser.post("/authorize/login", &[("form_token", &form_token), ("request", &request), ("username", "drsmith"), ("password", &long)]).await;
    assert!(refused.status == 400 && refused.body.contains("The form can&#39;t be read."), "{} {}", refused.status, refused.body);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    // The same login with its real password is as before (the long one was
    // no failed attempt against the name).
    let consent = browser.post("/authorize/login", &[("form_token", &form_token), ("request", &request), ("username", "drsmith"), ("password", "smith-pw")]).await;
    assert!(consent.status == 200 && consent.body.contains("asks for access"), "{}", consent.body);
    // The other routes that read a form.
    let http = reqwest::Client::new();
    for (path, field) in [("/authorize/consent", "scope"), ("/authorize/grants", "grant"), ("/authorize/logout", "x"), ("/launch", "patient"), ("/revoke", "token"), ("/introspect", "token")] {
        let mut request = http.post(format!("{base}{path}")).form(&[(field, long.as_str()), ("client_id", "growth-chart")]);
        if path == "/introspect" {
            request = request.bearer_auth(OPS_KEY);
        }
        assert_eq!(request.send().await.unwrap().status(), 400, "{path}");
    }
    // A form of the size these pages have is read.
    let fits = "y".repeat(8 * 1024);
    let (status, _, answer) = introspect(&base, Some(OPS_KEY), &[("token", &fits)]).await;
    assert_eq!((status, &answer), (200, &json!({"active": false})));
}

/// The authorization server grants no scope the resource server would give
/// nothing for: a type that is no R4 type, a query the API doesn't evaluate
/// (a parameter that is no token parameter of the type, several values in
/// one, a search modifier), a write narrowed by a query. Asked for, each is
/// dropped as a scope this server doesn't know, before consent; listed for
/// an app, it is refused at start. What is granted is then usable.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scope_the_api_would_give_nothing_for_is_not_offered_or_granted() {
    let (base, _dir) = start(&writing_settings()).await;
    seed(&base).await;
    // (`patient/Practitioner.cruds` reads; `user/Practitioner.cud` writes.)
    let good = ["launch/patient", "patient/Observation.rs?category=laboratory", "patient/Encounter.rs", "user/Observation.cud",
        "patient/Practitioner.cruds", "user/Practitioner.cud", "patient/Observation.cud"];
    let nothing = [
        "patient/NotAType.rs",
        "user/Patients.rs",
        "patient/Observation.rs?date=2024",
        "patient/Observation.rs?category=laboratory,vital-signs",
        "patient/Observation.rs?category:not=laboratory",
        "patient/Observation.rs?no-such-parameter=x",
        "patient/Observation.rs?_id=of-a",
        "user/Observation.cud?category=laboratory",
        "patient/Observation.cruds?category=laboratory",
        // A `patient/` scope that only writes what no such scope writes.
        "patient/Practitioner.cud",
        "patient/Subscription.write",
        "patient/Organization.u",
    ];
    let asked: Vec<&str> = good.iter().chain(nothing.iter()).copied().collect();
    let mut browser = Browser::new(&base);
    let login = browser.get(&authorize_query(&asked.join(" "), &[])).await;
    let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    let offered: Vec<String> = consent.body.match_indices("name=\"scope\" value=\"").map(|(i, m)| consent.body[i + m.len()..].split('"').next().unwrap().replace("&amp;", "&")).collect();
    assert_eq!(offered, good, "offered at consent");
    // Ticked in a forged post, one of them is not granted either.
    let forged = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")),
        ("scope", "patient/Encounter.rs"), ("scope", "patient/NotAType.rs"), ("patient", "a"), ("decision", "allow")]).await;
    assert_eq!(forged.status, 400, "{}", forged.body);
    // The token has the ones the API evaluates, and each does something.
    let body = token_of(&base, SMITH, &asked.join(" "), None, Some("a")).await;
    assert_eq!(body["scope"], good.join(" "));
    assert_eq!(api(&base, text(&body, "access_token"), "/Encounter/enc-a").await.0, 200);
    assert_eq!(api(&base, text(&body, "access_token"), "/Observation?category=laboratory").await.0, 200);
    // Nothing but such scopes asked: the app is told, and nobody consents to nothing.
    let mut browser = Browser::new(&base);
    let login = browser.get(&authorize_query("patient/NotAType.rs patient/Observation.rs?date=2024", &[])).await;
    let back = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", "drsmith"), ("password", "smith-pw")]).await;
    assert!(back.status == 200 || back.status == 303, "{}", back.status);
    assert!(!back.body.contains("name=\"scope\""), "no scope to tick: {}", back.body);

    // Listed for an app: refused at start, each for what it is. Its type
    // and its permissions when the configuration is read; its query once
    // the search parameters are loaded (a start stops on either).
    let dir = TempDir::new().unwrap();
    let listing = |scope: &str| {
        let yaml = writing_settings().replace("\"patient/*.cruds\"", &format!("\"patient/*.cruds\", \"{scope}\""));
        assert_ne!(yaml, writing_settings());
        std::fs::write(dir.path().join("config.yaml"), format!("storage:\n  data_dir: data\n{yaml}")).unwrap();
        ServerConfig::load(Some(dir.path().join("config.yaml").to_str().unwrap())).map_err(|e| e.to_string())
    };
    for (scope, said) in [
        ("patient/NotAType.rs", "no resource type"),
        ("user/Observation.cud?category=laboratory", "its other permissions grant nothing"),
        // Its `r` and `s` would read: said, with how to write that.
        ("patient/Observation.cruds?category=laboratory", "what it reads and searches is written `.rs?…`"),
        ("patient/Practitioner.cud", "changes only resources of the patient compartment's types"),
        ("patient/Subscription.cud", "Subscription not among them"),
    ] {
        let refused = listing(scope).expect_err(scope);
        assert!(refused.contains(scope) && refused.contains("would grant nothing") && refused.contains(said), "{scope}: {refused}");
    }
    let registry = SearchParamRegistry::new();
    for (scope, said) in [
        ("patient/Observation.rs?date=2024", "not a token parameter"),
        ("patient/Observation.rs?category=laboratory,vital-signs", "one plain value"),
        ("patient/Observation.rs?no-such-parameter=x", "token parameters of Observation"),
    ] {
        let config = listing(scope).unwrap_or_else(|e| panic!("{scope}: read: {e}"));
        let settings = sazare_server::authorization::settings(&config).unwrap();
        let problems = sazare_server::authorization::scopes_that_grant_nothing(settings, &registry);
        assert!(problems.len() == 1 && problems[0].contains(scope) && problems[0].contains("growth-chart") && problems[0].contains(said), "{scope}: {problems:?}");
    }
    // A scope with a query the API evaluates, and the settings the other
    // tests use: nothing to say.
    let config = listing("patient/Observation.rs?category=laboratory").unwrap();
    assert!(sazare_server::authorization::scopes_that_grant_nothing(sazare_server::authorization::settings(&config).unwrap(), &registry).is_empty());
}

/// A refresh that asks for fewer scopes gets what those scopes are for and
/// no more of the grant: without a scope that names a patient, the patient
/// of the launch is not said, in the answer, in the token, or at
/// introspection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refresh_for_fewer_scopes_says_no_patient_its_scopes_don_t_name() {
    let (base, _dir) = start(&introspection_settings()).await;
    seed(&base).await;
    let granted = "launch/patient patient/Observation.rs user/Practitioner.rs offline_access";
    let first = token_of(&base, SMITH, granted, None, Some("a")).await;
    assert_eq!(first["patient"], "a");
    let (status, fewer) = refresh(&base, text(&first, "refresh_token"), &[("scope", "user/Practitioner.rs")]).await;
    assert_eq!((status, fewer["scope"].as_str()), (200, Some("user/Practitioner.rs")), "{fewer}");
    assert!(fewer.get("patient").is_none(), "{fewer}");
    let claims: Value = {
        use base64::Engine;
        let payload = text(&fewer, "access_token").split('.').nth(1).unwrap();
        serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
    };
    assert!(claims.get("patient").is_none(), "{claims}");
    let (_, _, told) = introspect(&base, Some(OPS_KEY), &[("token", text(&fewer, "access_token"))]).await;
    assert!(told["active"] == true && told.get("patient").is_none(), "{told}");
    // The token still does what its scope says.
    assert_eq!(api(&base, text(&fewer, "access_token"), "/Practitioner/smith").await.0, 200);
    // A scope that names a patient brings the patient back: the grant has it.
    let (_, again) = refresh(&base, text(&fewer, "refresh_token"), &[("scope", "patient/Observation.rs")]).await;
    assert_eq!(again["patient"], "a", "{again}");
    let (_, all) = refresh(&base, text(&again, "refresh_token"), &[]).await;
    assert_eq!((&all["patient"], &all["scope"]), (&json!("a"), &json!(granted)));
    // A scope asked twice is one scope.
    let (status, twice) = refresh(&base, text(&all, "refresh_token"), &[("scope", "patient/Observation.rs patient/Observation.rs launch/patient")]).await;
    assert_eq!((status, twice["scope"].as_str()), (200, Some("patient/Observation.rs launch/patient")), "{twice}");
}

/// Where a grant is given up and where a token is asked about are said in
/// the well-known document wherever the token endpoint is said to be: a
/// token endpoint written otherwise than `<issuer>/token` (a proxy's path)
/// doesn't take them out of the document.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_revocation_and_introspection_endpoints_are_said_whatever_the_token_endpoint_is() {
    let elsewhere = wide_settings().replacen("  smart:\n", "  smart:\n    token_endpoint: \"https://proxy.example/oauth/tok\"\n", 1);
    assert_ne!(elsewhere, wide_settings());
    let (base, _dir) = start(&elsewhere).await;
    let document = well_known(&base).await;
    assert_eq!(document["token_endpoint"], "https://proxy.example/oauth/tok");
    assert_eq!(document["authorization_endpoint"], format!("{ISSUER}/authorize"));
    assert_eq!(document["revocation_endpoint"], format!("{ISSUER}/revoke"));
    assert_eq!(document["introspection_endpoint"], format!("{ISSUER}/introspect"));
}

/// A launch is its user's to the end: a request that names one is consented
/// to by the user who made the launch and nobody else, also when someone
/// else signs in to the same browser after the consent page was shown (the
/// requests a session keeps go on with it through a login). The request is
/// dropped and the app told, as at the two earlier steps.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_s_request_is_consented_to_by_the_launch_s_user_alone() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    // Dr Smith opens the app for patient b, and the consent page is shown.
    let (mut browser, launch) = ehr_launch(&base, SMITH, "b", None).await;
    let consent = browser.get(&authorize_query("launch patient/Observation.rs", &[("launch", Some(&launch))])).await;
    assert!(consent.status == 200 && consent.body.contains("asks for access"), "{}", consent.body);
    let request = consent.field("request");
    // Amy (a patient user, patient a) signs in to the same browser.
    let signed = browser.post("/authorize/login", &[("form_token", &consent.field("form_token")), ("username", AMY.0), ("password", AMY.1)]).await;
    assert_eq!((signed.status, signed.location.as_deref()), (303, Some("/authorize/grants")), "{}", signed.body);
    let page = browser.get("/authorize/grants").await;
    assert!(page.body.contains("amy"), "{}", page.body);
    // The request Dr Smith's launch left waiting, allowed by Amy.
    let back = browser.post("/authorize/consent", &[("form_token", &page.field("form_token")), ("request", &request), ("decision", "allow"),
        ("patient", "b"), ("scope", "launch"), ("scope", "patient/Observation.rs")]).await;
    assert_eq!(back.status, 303, "{}", back.body);
    let (address, query) = back.sent_to();
    assert_eq!(address, CALLBACK);
    assert!(value(&query, "code").is_none(), "a code for patient b, to amy: {query:?}");
    assert_eq!(value(&query, "error").as_deref(), Some("access_denied"), "{query:?}");
    // And it is gone: nobody consents to it later.
    let again = browser.post("/authorize/consent", &[("form_token", &page.field("form_token")), ("request", &request), ("decision", "allow"), ("patient", "b"), ("scope", "launch")]).await;
    assert_eq!(again.status, 400, "{}", again.body);
}

/// A session ends when someone signs in over it, as it does at a sign-out:
/// the `online_access` grants given in it end there. (The session got a new
/// id and its grants kept the old one's mark: no sign-out ended them, and
/// they went on to their eighth hour.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn signing_in_over_a_session_ends_the_grants_given_in_it() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let scope = "launch/patient patient/Observation.rs online_access";
    let mut browser = Browser::new(&base);
    let login = browser.get(&authorize_query(scope, &[])).await;
    let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", SMITH.0), ("password", SMITH.1)]).await;
    assert!(consent.status == 200 && consent.body.contains("asks for access"), "{}", consent.body);
    let back = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")), ("decision", "allow"), ("patient", "a"),
        ("scope", "launch/patient"), ("scope", "patient/Observation.rs"), ("scope", "online_access")]).await;
    let code = value(&back.sent_to().1, "code").unwrap_or_else(|| panic!("no code: {:?}", back.location));
    let (status, _, body) = exchange(&base, &code_fields(&code)).await;
    assert_eq!(status, 200, "{body}");
    let first: Value = serde_json::from_str(&body).unwrap();
    // It refreshes while its session is there.
    let (status, second) = refresh(&base, text(&first, "refresh_token"), &[]).await;
    assert_eq!(status, 200, "{second}");
    // Amy signs in, in the same browser, with nobody signed out.
    let page = browser.get("/authorize/grants").await;
    let signed = browser.post("/authorize/login", &[("form_token", &page.field("form_token")), ("username", AMY.0), ("password", AMY.1)]).await;
    assert_eq!((signed.status, signed.location.as_deref()), (303, Some("/authorize/grants")), "{}", signed.body);
    let (status, refused) = refresh(&base, text(&second, "refresh_token"), &[]).await;
    assert_eq!((status, refused["error"].as_str()), (400, Some("invalid_grant")), "Dr Smith's session is over: {refused}");
}

/// A code is shown up to a minute after its consent, and the session may
/// end between: signed out, or signed in over. The code then stands for
/// nothing: its `online_access` grant would have been made after everything
/// that ends one with its session, and gone on to the session's eighth hour.
#[tokio::test]
async fn a_code_of_a_session_that_ended_is_not_exchanged() {
    let (base, _dir) = start(&wide_settings()).await;
    seed(&base).await;
    let scope = "launch/patient patient/Observation.rs online_access";
    for ending in ["sign-out", "sign-in over"] {
        let mut browser = Browser::new(&base);
        let login = browser.get(&authorize_query(scope, &[])).await;
        let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", SMITH.0), ("password", SMITH.1)]).await;
        assert!(consent.status == 200 && consent.body.contains("asks for access"), "{}", consent.body);
        let back = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")), ("decision", "allow"), ("patient", "a"),
            ("scope", "launch/patient"), ("scope", "patient/Observation.rs"), ("scope", "online_access")]).await;
        let code = value(&back.sent_to().1, "code").unwrap_or_else(|| panic!("no code: {:?}", back.location));
        let page = browser.get("/authorize/grants").await;
        match ending {
            "sign-out" => assert_eq!(browser.post("/authorize/logout", &[("form_token", &page.field("form_token"))]).await.status, 200),
            _ => assert_eq!(browser.post("/authorize/login", &[("form_token", &page.field("form_token")), ("username", SMITH.0), ("password", SMITH.1)]).await.status, 303),
        }
        let (status, _, body) = exchange(&base, &code_fields(&code)).await;
        let answer: Value = serde_json::from_str(&body).unwrap();
        assert_eq!((status, answer["error"].as_str()), (400, Some("invalid_grant")), "after a {ending}: {body}");
        assert!(answer.get("access_token").is_none() && answer.get("refresh_token").is_none(), "{body}");
    }
    // An `offline_access` grant is of no session: its code is exchanged
    // after a sign-out, as it is meant to outlast one.
    let mut browser = Browser::new(&base);
    let login = browser.get(&authorize_query("launch/patient patient/Observation.rs offline_access", &[])).await;
    let consent = browser.post("/authorize/login", &[("form_token", &login.field("form_token")), ("request", &login.field("request")), ("username", SMITH.0), ("password", SMITH.1)]).await;
    let back = browser.post("/authorize/consent", &[("form_token", &consent.field("form_token")), ("request", &consent.field("request")), ("decision", "allow"), ("patient", "a"),
        ("scope", "launch/patient"), ("scope", "patient/Observation.rs"), ("scope", "offline_access")]).await;
    let code = value(&back.sent_to().1, "code").unwrap_or_else(|| panic!("no code: {:?}", back.location));
    let page = browser.get("/authorize/grants").await;
    assert_eq!(browser.post("/authorize/logout", &[("form_token", &page.field("form_token"))]).await.status, 200);
    let (status, _, body) = exchange(&base, &code_fields(&code)).await;
    assert_eq!(status, 200, "{body}");
}
