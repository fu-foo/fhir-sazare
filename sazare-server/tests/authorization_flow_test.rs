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
    let config: ServerConfig = sazare_server::config::read_yaml(yaml).unwrap();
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_router(state);
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
    (format!("http://{addr}"), dir)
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
    // Offered: what the app may have and a practitioner may grant. Not
    // `openid` (no id_token yet) and not a system scope.
    for offered in ["launch/patient", "patient/Observation.rs", "user/Practitioner.rs"] {
        assert!(consent.body.contains(&format!("name=\"scope\" value=\"{offered}\"")), "{offered}: {}", consent.body);
    }
    assert!(!consent.body.contains("openid") && !consent.body.contains("system/"), "{}", consent.body);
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
    assert_eq!(list(&d, "grant_types_supported"), ["authorization_code", "client_credentials"]);
    assert_eq!(list(&d, "code_challenge_methods_supported"), ["S256"]);
    assert_eq!(
        list(&d, "capabilities"),
        ["launch-standalone", "client-public", "client-confidential-asymmetric", "context-standalone-patient",
         "permission-patient", "permission-user", "permission-v1", "permission-v2", "authorize-post"]
    );
    // What an app may be granted, less what isn't granted yet (`openid`).
    assert_eq!(list(&d, "scopes_supported"), ["launch/patient", "patient/*.rs", "user/Practitioner.rs"]);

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
