//! The authorization server's routes (design/smart-authorization.md, §5):
//! `/authorize`, its login and consent forms, at `/token` the code's
//! exchange and the refresh, and what ends a grant: `/revoke` for its app,
//! `/authorize/grants` (a page) for its user, `/authorize/logout`. What answers is `sazare-authz`; this module hands it the
//! settings, the session's cookie and the patients of the store, and keeps
//! the lockout of an address (shared with Basic logins and `/token`).
//!
//! Without `auth.smart.authorization.enabled` none of these routes exists
//! (404).

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{ConnectInfo, RawQuery, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use sazare_authz::authorize::{self, App, Refusal};
use sazare_authz::code::{code_location, AppAuth, CodeExchange, CodeRequest, Codes, Exchanged, Grant, RefreshRequest, Refreshed};
use sazare_authz::grants::{self, Grants};
use sazare_authz::idkey::IdKey;
use sazare_authz::launch::{Launch, Launches};
use sazare_authz::consent::{self, Decision, Offer, PatientChoice};
use sazare_authz::login::{Logins, Outcome, User};
use sazare_authz::scopes::FhirUser;
use sazare_authz::session::{self, Sessions};
use sazare_authz::{oauth_error, pages};

use crate::config::{AppAuthentication, AuthorizationSettings, ServerConfig};
use crate::AppState;

/// What the authorization server remembers. Sessions, the lockout and codes
/// are in memory, so a restart ends every one; the grants that have a
/// refresh token are in a file of the data directory (`authz.sqlite`), and
/// the key that signs `id_token`s in another (`authz-key.pem`).
pub struct Authorization {
    sessions: Sessions,
    logins: Logins,
    codes: Codes,
    /// The launches made at the launch page and not yet named.
    launches: Launches,
    grants: Grants,
    /// The key of the data directory; none for a server built without a
    /// start (`Default`).
    id_key: Option<IdKey>,
}

/// With the grants in memory and a key of the process's own: for a server
/// with the authorization server off (nothing is ever kept or signed), and
/// for tests.
impl Default for Authorization {
    fn default() -> Self {
        Self {
            sessions: Sessions::default(),
            logins: Logins::default(),
            codes: Codes::default(),
            launches: Launches::default(),
            grants: Grants::in_memory(),
            id_key: None,
        }
    }
}

/// How long an `offline_access` grant lives after its consent, by default.
pub const REFRESH_TOKEN_DAYS_DEFAULT: u64 = 30;

impl Authorization {
    /// For a server that starts: with the authorization server on, the
    /// grants' file is opened (made at the first start with it on) and what
    /// a start ends is ended: every `online_access` grant, and each grant
    /// whose user or app is no longer in the configuration, or whose user
    /// is someone else in FHIR now. Off, no file is made or opened.
    pub fn open(config: &ServerConfig) -> Result<Self, String> {
        let Some(settings) = settings(config) else { return Ok(Self::default()) };
        let grants = Grants::open(&config.authz_db_path())?;
        let fhir_user_of = |name: &str| settings.users.iter().find(|u| u.username == name).map(|u| u.fhir_user.clone());
        let apps: Vec<(&str, &str)> = settings.apps.iter().map(|a| (a.client_id.as_str(), app_auth(a.auth).name())).collect();
        let started = grants.start(&fhir_user_of, &apps, now())?;
        if started.online_ended > 0 {
            tracing::info!("{} online_access grant(s) ended with the sessions they were made in (a start ends every session)", started.online_ended);
        }
        for id in &started.user_gone {
            tracing::warn!(grant = %id, "Audit: grant revoked at start: its user is no longer configured, or is someone else in FHIR");
        }
        for id in &started.app_gone {
            tracing::warn!(grant = %id, "Audit: grant revoked at start: its app is no longer configured, or authenticates another way");
        }
        // The key that signs id_tokens: the data directory's, made at the
        // first start that finds none.
        let id_key = IdKey::open(&config.authz_key_path())?;
        Ok(Self { grants, id_key: Some(id_key), ..Self::default() })
    }

    /// The key `id_token`s are signed with.
    pub fn id_key(&self) -> &IdKey {
        // Without a start there is no file: one key for the process, made
        // when first asked for (a test's server).
        static OF_THE_PROCESS: std::sync::LazyLock<IdKey> =
            std::sync::LazyLock::new(|| IdKey::generate().and_then(|pem| IdKey::from_pem(&pem)).expect("an RSA key can be made"));
        self.id_key.as_ref().unwrap_or(&OF_THE_PROCESS)
    }
}

/// The users whose `fhir_user` names a resource the store doesn't have,
/// each as a line to say at start: nothing stops such a user from logging
/// in, and an app that reads the `fhirUser` claim finds nothing there (the
/// name was mistyped, or the resource is yet to be loaded). `exists` says
/// whether the store has a resource of a type and an id.
pub fn users_not_in_the_store(settings: &AuthorizationSettings, exists: &dyn Fn(&str, &str) -> bool) -> Vec<String> {
    settings
        .users
        .iter()
        .enumerate()
        .filter_map(|(i, user)| {
            let (kind, id) = user.fhir_user.split_once('/')?;
            (!exists(kind, id)).then(|| {
                format!(
                    "auth.smart.authorization.users[{i}] (`{}`): fhir_user `{}` is not in the store. The user can log in, and an \
                     app that reads the `fhirUser` claim's address gets a 404: load the resource, or correct the name",
                    user.username, user.fhir_user
                )
            })
        })
        .collect()
}

/// The apps' listed scopes that would grant nothing with the search
/// parameters this server has loaded (a query that names none of a type's
/// token parameters, or more than one value): each as a line that stops the
/// start. Their types and permissions were looked at when the configuration
/// was read.
pub fn scopes_that_grant_nothing(settings: &AuthorizationSettings, registry: &sazare_core::SearchParamRegistry) -> Vec<String> {
    settings
        .apps
        .iter()
        .enumerate()
        .flat_map(|(i, app)| {
            app.allowed_scopes.iter().filter_map(move |scope| {
                let why = crate::auth::scope_grants_nothing(registry, scope)?;
                Some(format!("auth.smart.authorization.apps[{i}] (`{}`): the scope `{scope}` would grant nothing: {why}", app.client_id))
            })
        })
        .collect()
}

fn app_auth(setting: AppAuthentication) -> AppAuth {
    match setting {
        AppAuthentication::Public => AppAuth::Public,
        AppAuthentication::Asymmetric => AppAuth::Asymmetric,
    }
}

/// The patients a practitioner user is offered at consent, at most.
const PATIENTS_OFFERED: usize = 200;

/// The settings, when the authorization server is on.
pub fn settings(config: &ServerConfig) -> Option<&AuthorizationSettings> {
    config.auth.smart.as_ref()?.authorization.as_ref().filter(|a| a.enabled)
}

/// `<issuer>/authorize`: where an app sends the user. `None` when off.
pub fn authorization_endpoint(config: &ServerConfig) -> Option<String> {
    settings(config)?;
    let issuer = config.auth.jwt.as_ref()?.issuer.as_deref()?;
    Some(format!("{}/authorize", issuer.trim_end_matches('/')))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Whether the browser reaches this server over TLS, by the issuer's URL
/// (sazare's own `server.tls`, or a proxy's in front): what the cookie's
/// `Secure` and `__Host-` go by.
fn tls(config: &ServerConfig) -> bool {
    config.auth.jwt.as_ref().and_then(|j| j.issuer.as_deref()).is_some_and(|i| i.starts_with("https://"))
}

fn not_here() -> Response {
    let outcome = sazare_core::OperationOutcome::error(
        sazare_core::operation_outcome::IssueType::NotFound,
        "No authorization server here (auth.smart.authorization is not enabled)",
    );
    (StatusCode::NOT_FOUND, axum::Json(outcome)).into_response()
}

/// A page, with the headers every page has; `form_action` is the
/// `redirect_uri` a consent page's forms end at, `cookie` a session to set.
fn page(status: StatusCode, html: String, form_action: Option<&str>, cookie: Option<String>) -> Response {
    let mut response = (status, html).into_response();
    let headers = response.headers_mut();
    for (name, value) in pages::headers(form_action) {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    if let Some(cookie) = cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        headers.insert(header::SET_COOKIE, cookie);
    }
    response
}

fn refused_page(status: StatusCode, text: &str) -> Response {
    page(status, pages::message("This request can't go on", text), None, None)
}

/// To the app: `303 See Other`, so a post isn't sent again there.
fn see_other(location: &str, cookie: Option<String>) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    let headers = response.headers_mut();
    match HeaderValue::from_str(location) {
        Ok(location) => headers.insert(header::LOCATION, location),
        Err(_) => return refused_page(StatusCode::BAD_REQUEST, "The app's address can't be used."),
    };
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    if let Some(cookie) = cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        headers.insert(header::SET_COOKIE, cookie);
    }
    response
}

fn pairs(text: &[u8]) -> Option<Vec<(String, String)>> {
    serde_urlencoded::from_bytes(text).ok()
}

/// The longest form these routes read: a login, a consent with every scope
/// ticked, a launch, a token to revoke or introspect are a few kilobytes.
/// The server's own limit on a body (`server.max_request_mb`) is for
/// Bundles and imports; a form of that size here is no form of these pages.
pub const MAX_FORM_BYTES: usize = 64 * 1024;

/// The fields of a form post; `None` for a body that isn't a form, or is
/// longer than [`MAX_FORM_BYTES`].
fn form(headers: &HeaderMap, body: &Bytes) -> Option<Vec<(String, String)>> {
    if body.len() > MAX_FORM_BYTES {
        return None;
    }
    let content_type = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    let media_type = content_type.split(';').next().unwrap_or("").trim();
    media_type.eq_ignore_ascii_case("application/x-www-form-urlencoded").then(|| pairs(body)).flatten()
}

fn one<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let mut found = fields.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str());
    let value = found.next()?;
    found.next().is_none().then_some(value)
}

fn session_id(config: &ServerConfig, headers: &HeaderMap) -> Option<String> {
    // More than one Cookie header is read as one (RFC 6265: one is sent).
    let all: Vec<&str> = headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).collect();
    session::cookie_id(&all.join("; "), tls(config)).map(str::to_string)
}

fn apps(settings: &AuthorizationSettings) -> Vec<App<'_>> {
    settings.apps.iter().map(|a| App { client_id: &a.client_id, redirect_uris: &a.redirect_uris }).collect()
}

/// What `user` is offered for `request`, and the app's name.
fn offer_for(state: &AppState, settings: &AuthorizationSettings, request: &authorize::Request, user: &str) -> Option<(Offer, String, FhirUser)> {
    let app = settings.apps.iter().find(|a| a.client_id == request.client_id)?;
    let fhir_user = FhirUser::parse(&settings.users.iter().find(|u| u.username == user)?.fhir_user)?;
    // A scope the API would give nothing for is not one to consent to: it
    // is dropped as a scope this server doesn't know (the design, 5.2, 8).
    let mut request = request.clone();
    request.scopes.retain(|scope| crate::auth::scope_grants_nothing(&state.search_param_registry, scope).is_none());
    let offer = consent::offer(&request, &app.allowed_scopes, &fhir_user, &patients(state, &fhir_user));
    Some((offer, app.name.clone(), fhir_user))
}

/// The patients of the store, with a name to show: a patient user's own, or
/// for a practitioner user the first [`PATIENTS_OFFERED`] by id.
fn patients(state: &AppState, user: &FhirUser) -> Vec<PatientChoice> {
    let named = |id: String, body: Option<Vec<u8>>| {
        let resource = body.and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        PatientChoice { name: resource.as_ref().and_then(patient_name), id }
    };
    match user {
        FhirUser::Patient(own) => vec![named(own.clone(), state.store.get("Patient", own).ok().flatten())],
        // One page of the type, by id: the first of them and no more is
        // read, however many there are.
        FhirUser::Practitioner(_) => {
            state.store.list_page("Patient", "", PATIENTS_OFFERED).unwrap_or_default().into_iter().map(|(id, body)| named(id, Some(body))).collect()
        }
    }
}

/// A Patient's name as its first `name` gives it.
fn patient_name(patient: &serde_json::Value) -> Option<String> {
    let name = patient.get("name")?.get(0)?;
    if let Some(text) = name.get("text").and_then(|t| t.as_str()).filter(|t| !t.trim().is_empty()) {
        return Some(text.to_string());
    }
    let given = name.get("given").and_then(|g| g.as_array()).into_iter().flatten().filter_map(|g| g.as_str());
    let parts: Vec<&str> = given.chain(name.get("family").and_then(|f| f.as_str())).collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

const LOGIN_PATH: &str = "/authorize/login";
const CONSENT_PATH: &str = "/authorize/consent";
const GRANTS_PATH: &str = "/authorize/grants";
const LOGOUT_PATH: &str = "/authorize/logout";
const LAUNCH_PATH: &str = "/launch";
/// The login form's action when the login is for the launch page: the
/// query says where the login goes on to (a word of this server's, never an
/// address).
const THEN_LAUNCH: &str = "then=launch";
const LOGIN_THEN_LAUNCH: &str = "/authorize/login?then=launch";
/// The encounters of a patient the launch page offers, at most.
const ENCOUNTERS_OFFERED: usize = 200;

#[allow(clippy::too_many_arguments)]
fn consent_page(form_token: &str, request_id: &str, request: &authorize::Request, app: &str, user: &str, offer: &Offer, message: Option<&str>, cookie: Option<String>) -> Response {
    if offer.scopes.is_empty() {
        // Nothing of what is asked may be granted: said to the app, at once.
        let refusal = Refusal::Redirect {
            redirect_uri: request.redirect_uri.clone(),
            error: "invalid_scope",
            description: "none of the scopes asked for can be granted to this app by this user".into(),
            state: Some(request.state.clone()),
        };
        return match refusal.location() {
            Some(location) => see_other(&location, cookie),
            None => refused_page(StatusCode::BAD_REQUEST, "The app's address can't be used."),
        };
    }
    let html = pages::consent(CONSENT_PATH, form_token, request_id, app, user, offer, message);
    page(StatusCode::OK, html, Some(&request.redirect_uri), cookie)
}

/// `GET` or `POST /authorize`: the request is checked, kept in the
/// browser's session, and answered with the login page, or the consent page
/// for a user already logged in.
pub async fn authorize(State(state): State<Arc<AppState>>, RawQuery(query): RawQuery, headers: HeaderMap, method: axum::http::Method, body: Bytes) -> Response {
    let config = &state.config;
    let Some(settings) = settings(config) else { return not_here() };
    let audience = config.auth.jwt.as_ref().and_then(|j| j.audience.as_deref()).unwrap_or("");
    let Some(mut params) = pairs(query.unwrap_or_default().as_bytes()) else {
        return refused_page(StatusCode::BAD_REQUEST, "The request's parameters can't be read.");
    };
    if method == axum::http::Method::POST {
        match form(&headers, &body) {
            Some(fields) => params.extend(fields),
            None => return refused_page(StatusCode::BAD_REQUEST, "The request's form can't be read."),
        }
    }
    let now = now();
    let request = match authorize::check(&params, &apps(settings), audience, &state.authorization.launches, now) {
        Ok(request) => request,
        Err(Refusal::Page(text)) => return refused_page(StatusCode::BAD_REQUEST, &text),
        Err(refusal) => {
            return match refusal.location() {
                Some(location) => see_other(&location, None),
                None => refused_page(StatusCode::BAD_REQUEST, "The app's address can't be used."),
            }
        }
    };
    let authz = &state.authorization;
    // The session the browser has, or a new one.
    let existing = session_id(config, &headers).filter(|id| authz.sessions.view(id, now).is_some());
    let (id, cookie) = match existing {
        Some(id) => (id, None),
        None => {
            let id = authz.sessions.open(now);
            let cookie = session::set_cookie(&id, tls(config));
            (id, Some(cookie))
        }
    };
    let (Some(view), Some(request_id)) = (authz.sessions.view(&id, now), authz.sessions.keep(&id, request.clone(), now)) else {
        return refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The session couldn't be kept; start again from the app.");
    };
    match &view.user {
        None => page(StatusCode::OK, pages::login(LOGIN_PATH, &view.form_token, Some(&request_id), None), None, cookie),
        Some(user) => {
            if let Some(refusal) = not_the_launch_s_user(&state, &id, &request_id, &request, user, cookie.clone(), now) {
                return refusal;
            }
            match offer_for(&state, settings, &request, user) {
                Some((offer, app, _)) => consent_page(&view.form_token, &request_id, &request, &app, user, &offer, None, cookie),
                None => refused_page(StatusCode::BAD_REQUEST, "This user can't grant access any more; sign in again."),
            }
        }
    }
}

/// A request that names a launch goes on only for the user who made the
/// launch: for anyone else the request is dropped and its app told
/// (`access_denied`). `None` when there is no launch, or it is this user's.
// (`cookie`: the session's, when this answer is the one that must set it:
// the user has just signed in, whatever becomes of the request.)
#[allow(clippy::too_many_arguments)]
fn not_the_launch_s_user(
    state: &AppState,
    session_id: &str,
    request_id: &str,
    request: &authorize::Request,
    user: &str,
    cookie: Option<String>,
    now: u64,
) -> Option<Response> {
    let launch = request.launch.as_ref().filter(|launch| launch.user != user)?;
    state.authorization.sessions.take_request(session_id, request_id, now);
    tracing::warn!(user = %user, client_id = %request.client_id, made_by = %launch.user, "Audit: an authorization request named a launch another user made; refused");
    let refusal = Refusal::Redirect {
        redirect_uri: request.redirect_uri.clone(),
        error: "access_denied",
        description: "the launch was made by another user".to_string(),
        state: Some(request.state.clone()),
    };
    Some(match refusal.location() {
        Some(location) => see_other(&location, cookie),
        None => refused_page(StatusCode::BAD_REQUEST, "The app's address can't be used."),
    })
}

/// A form of this server's: its session and its token, or why not.
// Both arms are full HTTP responses by design.
#[allow(clippy::result_large_err)]
fn own_form(state: &AppState, headers: &HeaderMap, fields: &[(String, String)], now: u64) -> Result<(String, sazare_authz::session::View), Response> {
    let stale = || refused_page(StatusCode::FORBIDDEN, "This page is out of date. Start again from the app.");
    let id = session_id(&state.config, headers).ok_or_else(stale)?;
    let token = one(fields, "form_token").ok_or_else(stale)?;
    if !state.authorization.sessions.form_token_matches(&id, token, now) {
        return Err(stale());
    }
    let view = state.authorization.sessions.view(&id, now).ok_or_else(stale)?;
    Ok((id, view))
}

/// `POST /authorize/login`.
pub async fn login(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    use crate::auth::failed_logins;
    let config = &state.config;
    let Some(settings) = settings(config) else { return not_here() };
    let Some(fields) = form(&headers, &body) else {
        return refused_page(StatusCode::BAD_REQUEST, "The form can't be read.");
    };
    let now = now();
    let (id, view) = match own_form(&state, &headers, &fields, now) {
        Ok(found) => found,
        Err(response) => return response,
    };
    let request_id = one(&fields, "request").map(str::to_string);
    let login_page = |status: StatusCode, message: &str| {
        page(status, pages::login(LOGIN_PATH, &view.form_token, request_id.as_deref(), Some(message)), None, None)
    };
    let ip = addr.ip();
    if failed_logins::is_locked(ip) {
        return login_page(StatusCode::TOO_MANY_REQUESTS, "Too many failed attempts from this address. Try again later.");
    }
    let (Some(username), Some(password)) = (one(&fields, "username"), one(&fields, "password")) else {
        return login_page(StatusCode::BAD_REQUEST, "Give a user and a password.");
    };
    // Argon2 is CPU work, and memory: off the async threads, and no more at
    // once than the server's bound for every password it checks (a burst of
    // logins, each with another name so no name's wait holds it back, would
    // otherwise run as many as there are blocking threads).
    let Some(_slot) = crate::auth::credentials::verify_slot().await else {
        return refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The login couldn't be checked.");
    };
    let outcome = {
        let (state, username, password) = (state.clone(), username.to_string(), password.to_string());
        tokio::task::spawn_blocking(move || {
            let settings = self::settings(&state.config)?;
            let users: Vec<User> =
                settings.users.iter().map(|u| User { username: &u.username, password_hash: &u.password_hash, fhir_user: &u.fhir_user }).collect();
            Some(match state.authorization.logins.attempt(&users, &username, &password, now) {
                Outcome::In(user) => Ok(user.to_string()),
                Outcome::Refused => Err(None),
                Outcome::Wait(seconds) => Err(Some(seconds)),
            })
        })
        .await
        .ok()
        .flatten()
    };
    let user = match outcome {
        Some(Ok(user)) => user,
        Some(Err(Some(seconds))) => {
            let mut response = login_page(StatusCode::TOO_MANY_REQUESTS, &format!("Too soon after a failed attempt. Try again in {seconds} seconds."));
            response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(seconds));
            return response;
        }
        Some(Err(None)) => {
            failed_logins::record(ip);
            crate::audit::log_auth_attempt(&ip.to_string(), None, false);
            return login_page(StatusCode::UNAUTHORIZED, "That user and password don't match.");
        }
        None => return refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The login couldn't be checked."),
    };
    crate::audit::log_auth_attempt(&ip.to_string(), Some(&user), true);
    // Somebody was signed in here: that session ends now, and the grants
    // given for as long as it lasted with it, as at a sign-out (they keep
    // the mark of the id that is about to go, and nothing would end them).
    match state.authorization.grants.end_session_of(view.user.as_deref(), grants::session_mark(&id), now) {
        Ok(ended) => {
            for grant in &ended {
                tracing::info!(user = view.user.as_deref().unwrap_or(""), grant = %grant, "Audit: grant ended with its session (signed in over)");
            }
        }
        Err(_) => return refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The login couldn't be finished. Try again."),
    }
    // A new session id, with what the old one kept; the old one is gone.
    let Some(new_id) = state.authorization.sessions.login(&id, &user, now) else {
        return refused_page(StatusCode::FORBIDDEN, "This page is out of date. Start again from the app.");
    };
    let cookie = Some(session::set_cookie(&new_id, tls(config)));
    let Some(view) = state.authorization.sessions.view(&new_id, now) else {
        return refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The session couldn't be kept; start again from the app.");
    };
    let kept = request_id.as_deref().and_then(|rid| state.authorization.sessions.request(&new_id, rid, now).map(|r| (rid, r)));
    // A login that no app asked for is one for a page of this server's:
    // the launch page when it came from there, the user's own page else.
    let Some((request_id, request)) = kept else {
        return see_other(if query.as_deref() == Some(THEN_LAUNCH) { LAUNCH_PATH } else { GRANTS_PATH }, cookie);
    };
    if let Some(refusal) = not_the_launch_s_user(&state, &new_id, request_id, &request, &user, cookie.clone(), now) {
        return refusal;
    }
    match offer_for(&state, settings, &request, &user) {
        Some((offer, app, _)) => consent_page(&view.form_token, request_id, &request, &app, &user, &offer, None, cookie),
        None => refused_page(StatusCode::BAD_REQUEST, "This user can't grant access."),
    }
}

/// `POST /authorize/consent`.
pub async fn consent(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    let config = &state.config;
    let Some(settings) = settings(config) else { return not_here() };
    let Some(fields) = form(&headers, &body) else {
        return refused_page(StatusCode::BAD_REQUEST, "The form can't be read.");
    };
    let now = now();
    let (id, view) = match own_form(&state, &headers, &fields, now) {
        Ok(found) => found,
        Err(response) => return response,
    };
    let sessions = &state.authorization.sessions;
    let Some(user) = view.user.clone() else {
        return refused_page(StatusCode::FORBIDDEN, "Nobody is signed in. Start again from the app.");
    };
    let gone = || refused_page(StatusCode::BAD_REQUEST, "This request is no longer waiting. Start again from the app.");
    let Some(request_id) = one(&fields, "request") else { return gone() };
    let Some(request) = sessions.request(&id, request_id, now) else { return gone() };
    // Asked again here, where the grant is made: the requests a session
    // keeps go on with it through a login, so the user consenting may be
    // another than the one the page was shown to.
    if let Some(refusal) = not_the_launch_s_user(&state, &id, request_id, &request, &user, None, now) {
        return refusal;
    }
    let Some((offer, app, fhir_user)) = offer_for(&state, settings, &request, &user) else {
        return refused_page(StatusCode::BAD_REQUEST, "This user can't grant access.");
    };
    let back = |error: &'static str, description: &str| {
        let refusal = Refusal::Redirect {
            redirect_uri: request.redirect_uri.clone(),
            error,
            description: description.to_string(),
            state: Some(request.state.clone()),
        };
        match refusal.location() {
            Some(location) => see_other(&location, None),
            None => refused_page(StatusCode::BAD_REQUEST, "The app's address can't be used."),
        }
    };
    let ticked: Vec<String> = fields.iter().filter(|(n, _)| n == "scope").map(|(_, v)| v.clone()).collect();
    let decision = match one(&fields, "decision") {
        Some("allow") => consent::decide(&offer, &ticked, one(&fields, "patient")),
        Some("deny") => Decision::Nothing,
        _ => Decision::Tampered,
    };
    match decision {
        Decision::PickAPatient => consent_page(&view.form_token, request_id, &request, &app, &user, &offer, Some("Choose the patient this is for."), None),
        Decision::Tampered => {
            sessions.take_request(&id, request_id, now);
            tracing::warn!(user = %user, client_id = %request.client_id, "Audit: a consent form held what wasn't offered; refused");
            refused_page(StatusCode::BAD_REQUEST, "The form held something that wasn't offered. Start again from the app.")
        }
        Decision::Nothing => {
            sessions.take_request(&id, request_id, now);
            tracing::info!(user = %user, client_id = %request.client_id, "Audit: access denied at consent");
            back("access_denied", "the user did not grant access")
        }
        Decision::Granted { scopes, patient } => {
            // Consented to once.
            if sessions.take_request(&id, request_id, now).is_none() {
                return gone();
            }
            let fhir_user = match fhir_user {
                FhirUser::Patient(id) => format!("Patient/{id}"),
                FhirUser::Practitioner(id) => format!("Practitioner/{id}"),
            };
            let grant = Grant {
                id: session::random_id(),
                client_id: request.client_id.clone(),
                redirect_uri: request.redirect_uri.clone(),
                code_challenge: request.code_challenge.clone(),
                user: user.clone(),
                fhir_user,
                scopes,
                patient,
                encounter: request.launch.as_ref().and_then(|launch| launch.encounter.clone()),
                nonce: request.nonce.clone(),
                session: Some((grants::session_mark(&id), view.ends)),
            };
            tracing::info!(
                user = %user, client_id = %grant.client_id, grant = %grant.id, scope = %grant.scopes.join(" "),
                patient = grant.patient.as_deref().unwrap_or(""), "Audit: access granted at consent"
            );
            let code = state.authorization.codes.issue(grant, now);
            match code_location(&request.redirect_uri, &code, &request.state) {
                Some(location) => see_other(&location, None),
                None => refused_page(StatusCode::BAD_REQUEST, "The app's address can't be used."),
            }
        }
    }
}

/// `GET /authorize/grants`: the user's page of the access they have given
/// that is still live. Nobody signed in: the login page, which comes back
/// here.
pub async fn grants_page(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let config = &state.config;
    let Some(settings) = settings(config) else { return not_here() };
    let authz = &state.authorization;
    let now = now();
    let existing = session_id(config, &headers).filter(|id| authz.sessions.view(id, now).is_some());
    let (id, cookie) = match existing {
        Some(id) => (id, None),
        None => {
            let id = authz.sessions.open(now);
            let cookie = session::set_cookie(&id, tls(config));
            (id, Some(cookie))
        }
    };
    let Some(view) = authz.sessions.view(&id, now) else {
        return refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The session couldn't be kept; try again.");
    };
    match &view.user {
        None => page(StatusCode::OK, pages::login(LOGIN_PATH, &view.form_token, None, None), None, cookie),
        Some(user) => grants_of(&state, settings, &view.form_token, user, None, StatusCode::OK),
    }
}

fn grants_of(state: &AppState, settings: &AuthorizationSettings, form_token: &str, user: &str, message: Option<&str>, status: StatusCode) -> Response {
    let now = now();
    let Ok(kept) = state.authorization.grants.of_user(user, now) else {
        return refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The access you have given couldn't be read.");
    };
    let rows: Vec<pages::GrantRow> = kept
        .into_iter()
        .map(|g| pages::GrantRow {
            app_name: settings.apps.iter().find(|a| a.client_id == g.client_id).map_or_else(|| g.client_id.clone(), |a| a.name.clone()),
            may: g.scopes.iter().map(|s| consent::describe(s)).collect(),
            id: g.id,
            patient: g.patient,
            given: g.created,
            ends: g.expires,
            with_the_session: g.kind == grants::Kind::Online,
        })
        .collect();
    page(status, pages::grants(GRANTS_PATH, LOGOUT_PATH, form_token, user, &rows, message), None, None)
}

/// `POST /authorize/grants`: the user ends one of their grants.
pub async fn end_grant(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(settings) = settings(&state.config) else { return not_here() };
    let Some(fields) = form(&headers, &body) else {
        return refused_page(StatusCode::BAD_REQUEST, "The form can't be read.");
    };
    let now = now();
    let (_, view) = match own_form(&state, &headers, &fields, now) {
        Ok(found) => found,
        Err(response) => return response,
    };
    let Some(user) = view.user.clone() else {
        return refused_page(StatusCode::FORBIDDEN, "Nobody is signed in.");
    };
    let Some(grant_id) = one(&fields, "grant") else {
        return grants_of(&state, settings, &view.form_token, &user, Some("Nothing was chosen to end."), StatusCode::BAD_REQUEST);
    };
    match state.authorization.grants.revoke_of_user(grant_id, &user, now) {
        Ok(true) => {
            tracing::info!(user = %user, grant = %grant_id, "Audit: grant revoked by its user");
            // To the page by GET, so a reload doesn't post again.
            see_other(GRANTS_PATH, None)
        }
        // Not this user's, ended already, or never there: one answer.
        Ok(false) => grants_of(&state, settings, &view.form_token, &user, Some("That access is not there to end; it may have ended already."), StatusCode::NOT_FOUND),
        Err(_) => refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The access couldn't be ended. Try again."),
    }
}

/// `POST /authorize/logout`: the session ends, and with it the grants that
/// were for as long as it lasted (`online_access`).
pub async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    let config = &state.config;
    if settings(config).is_none() {
        return not_here();
    }
    let Some(fields) = form(&headers, &body) else {
        return refused_page(StatusCode::BAD_REQUEST, "The form can't be read.");
    };
    let now = now();
    let (id, view) = match own_form(&state, &headers, &fields, now) {
        Ok(found) => found,
        Err(response) => return response,
    };
    // The grants first: a session gone with its grants left would leave
    // them to their eighth hour.
    // (Nobody signed in: nothing to end, as at a sign-in over the session.)
    let ended = match state.authorization.grants.end_session_of(view.user.as_deref(), grants::session_mark(&id), now) {
        Ok(ended) => ended,
        Err(_) => return refused_page(StatusCode::INTERNAL_SERVER_ERROR, "Signing out couldn't be finished. Try again."),
    };
    state.authorization.sessions.logout(&id);
    for grant in &ended {
        tracing::info!(user = view.user.as_deref().unwrap_or(""), grant = %grant, "Audit: grant ended with its session (signed out)");
    }
    let cookie = session::clear_cookie(tls(config));
    page(StatusCode::OK, pages::message("Signed out", "Access given for as long as you stayed signed in has ended with it."), None, Some(cookie))
}

/// `POST /revoke` (RFC 7009): an app gives its refresh token up. The app
/// authenticates as at `/token`.
pub async fn revoke(State(state): State<Arc<AppState>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    use crate::auth::failed_logins;
    let config = &state.config;
    let Some(settings) = settings(config) else { return not_here() };
    let ip = addr.ip();
    if failed_logins::is_locked(ip) {
        return oauth_error(StatusCode::TOO_MANY_REQUESTS, "invalid_client", "Too many failed attempts; try again later");
    }
    let Some(fields) = form(&headers, &body) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "the body is not a form (application/x-www-form-urlencoded)");
    };
    let response = with_exchange(&state, settings, &fields, |exchange, app, field| {
        let (response, ended) = exchange.revoke(field("token").as_deref(), app, now());
        if let Some(grant_id) = ended {
            tracing::info!(client_id = %app.client_id, grant = %grant_id, "Audit: grant revoked by its app");
        }
        response
    })
    .await;
    // Counted as `/token` counts them.
    if sazare_authz::is_failed_attempt(&response) {
        failed_logins::record(ip);
    }
    response
}

/// The apps the launch page offers: the ones with a `launch_uri`.
fn launchable(settings: &AuthorizationSettings) -> Vec<pages::AppChoice> {
    settings.apps.iter().filter(|a| a.launch_uri.is_some()).map(|a| pages::AppChoice { client_id: a.client_id.clone(), name: a.name.clone() }).collect()
}

/// Who may use the launch page: a practitioner user, signed in. A patient
/// user is refused (a launch names a patient, and theirs to name is their
/// own: they start from the app).
// Both arms are full HTTP responses by design.
#[allow(clippy::result_large_err)]
fn launch_user(settings: &AuthorizationSettings, user: &str) -> Result<FhirUser, Response> {
    match settings.users.iter().find(|u| u.username == user).and_then(|u| FhirUser::parse(&u.fhir_user)) {
        Some(practitioner @ FhirUser::Practitioner(_)) => Ok(practitioner),
        Some(FhirUser::Patient(_)) => Err(refused_page(StatusCode::FORBIDDEN, "This page is for staff who open an app for a patient. To use an app with your own record, start from the app.")),
        None => Err(refused_page(StatusCode::FORBIDDEN, "This user can't open an app; sign in again.")),
    }
}

/// `GET /launch`: the page an app is opened from for a patient (an EHR
/// launch, §5.5). Nobody signed in: the login page, which comes back here.
pub async fn launch_page(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let config = &state.config;
    let Some(settings) = settings(config) else { return not_here() };
    let authz = &state.authorization;
    let now = now();
    let existing = session_id(config, &headers).filter(|id| authz.sessions.view(id, now).is_some());
    let (id, cookie) = match existing {
        Some(id) => (id, None),
        None => {
            let id = authz.sessions.open(now);
            let cookie = session::set_cookie(&id, tls(config));
            (id, Some(cookie))
        }
    };
    let Some(view) = authz.sessions.view(&id, now) else {
        return refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The session couldn't be kept; try again.");
    };
    let Some(user) = &view.user else {
        return page(StatusCode::OK, pages::login(LOGIN_THEN_LAUNCH, &view.form_token, None, None), None, cookie);
    };
    let practitioner = match launch_user(settings, user) {
        Ok(practitioner) => practitioner,
        Err(refusal) => return refusal,
    };
    page(StatusCode::OK, pages::launch(LAUNCH_PATH, &view.form_token, user, &patients(&state, &practitioner), &launchable(settings), None), None, None)
}

/// What an Encounter is told by on the page: when it began, and its class.
fn encounter_label(encounter: &serde_json::Value) -> Option<String> {
    let start = encounter.pointer("/period/start").and_then(|v| v.as_str());
    let class = encounter.pointer("/class/code").and_then(|v| v.as_str());
    match (start, class) {
        (None, None) => None,
        (start, class) => Some([start, class].into_iter().flatten().collect::<Vec<_>>().join(", ")),
    }
}

/// `POST /launch`: the patient and the app chosen (`step=encounter`: the
/// page to choose an encounter on), then the launch made (`step=launch`)
/// and the browser sent to the app's `launch_uri` with `iss` and `launch`.
/// What the form holds is checked at each step against what the page
/// offered: a patient of the store, an app with a `launch_uri`, an
/// encounter of that patient.
pub async fn launch(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    let config = &state.config;
    let Some(settings) = settings(config) else { return not_here() };
    let Some(fields) = form(&headers, &body) else {
        return refused_page(StatusCode::BAD_REQUEST, "The form can't be read.");
    };
    let now = now();
    let (_, view) = match own_form(&state, &headers, &fields, now) {
        Ok(found) => found,
        Err(response) => return response,
    };
    let Some(user) = view.user.clone() else {
        return refused_page(StatusCode::FORBIDDEN, "Nobody is signed in.");
    };
    let practitioner = match launch_user(settings, &user) {
        Ok(practitioner) => practitioner,
        Err(refusal) => return refusal,
    };
    let offered = patients(&state, &practitioner);
    let again = |message: &str| {
        page(StatusCode::BAD_REQUEST, pages::launch(LAUNCH_PATH, &view.form_token, &user, &offered, &launchable(settings), Some(message)), None, None)
    };
    let (Some(patient_id), Some(client_id)) = (one(&fields, "patient"), one(&fields, "app")) else {
        return again("Choose a patient and an app.");
    };
    // The patient is one of the store's, by its id, whether or not the page
    // listed it (the page lists a first part of them).
    let patient = match offered.iter().find(|p| p.id == patient_id) {
        Some(patient) => patient.clone(),
        None => match FhirUser::parse(&format!("Patient/{patient_id}")).and_then(|p| patients(&state, &p).into_iter().next()) {
            Some(patient) if state.store.get("Patient", patient_id).ok().flatten().is_some() => patient,
            _ => return again("That patient is not in this server."),
        },
    };
    let Some((app, launch_uri)) = settings.apps.iter().find(|a| a.client_id == client_id).and_then(|a| Some((a, a.launch_uri.as_deref()?))) else {
        return again("That app can't be opened from here.");
    };
    let app_choice = pages::AppChoice { client_id: app.client_id.clone(), name: app.name.clone() };
    // The patient's encounters: the ones of the patient's compartment.
    let of_patient = {
        let patient_id = patient.id.clone();
        let mut ids = crate::with_index_reader(&state, move |st, index| crate::compartment_members(st, index, "Encounter", &patient_id)).await;
        ids.sort();
        ids
    };
    match one(&fields, "step") {
        Some("encounter") => {
            let encounters: Vec<pages::EncounterChoice> = of_patient
                .iter()
                .take(ENCOUNTERS_OFFERED)
                .map(|id| {
                    let resource = state.store.get("Encounter", id).ok().flatten().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
                    pages::EncounterChoice { id: id.clone(), label: resource.as_ref().and_then(encounter_label) }
                })
                .collect();
            // The next post ends in a redirect to the app: its origin is
            // where this page's form may end (Chromium holds the redirect
            // after a post to `form-action`).
            page(StatusCode::OK, pages::launch_encounter(LAUNCH_PATH, &view.form_token, &patient, &app_choice, &encounters), Some(launch_uri), None)
        }
        Some("launch") => {
            let encounter = one(&fields, "encounter").filter(|e| !e.is_empty());
            if encounter.is_some_and(|e| !of_patient.iter().any(|id| id == e)) {
                return again("That encounter is not one of this patient's.");
            }
            let launch = Launch { user: user.clone(), client_id: app.client_id.clone(), patient: patient.id.clone(), encounter: encounter.map(str::to_string) };
            tracing::info!(
                user = %user, client_id = %launch.client_id, patient = %launch.patient, encounter = launch.encounter.as_deref().unwrap_or(""),
                "Audit: a launch was made at the launch page"
            );
            let id = state.authorization.launches.make(launch, now);
            let iss = config.auth.jwt.as_ref().and_then(|j| j.audience.as_deref()).unwrap_or("");
            match url::Url::parse(launch_uri) {
                Ok(mut url) => {
                    url.query_pairs_mut().append_pair("iss", iss).append_pair("launch", &id);
                    see_other(url.as_str(), None)
                }
                Err(_) => refused_page(StatusCode::INTERNAL_SERVER_ERROR, "The app's launch address can't be used."),
            }
        }
        _ => again("Choose a patient and an app."),
    }
}

/// `POST /introspect` (RFC 7662): what this server says of a token. The
/// caller is one this server has let in for it: an operator (an API key or
/// a Basic user), or a token of this server's with the scope `introspect`
/// (a backend service's, or an app's). Not open: any other caller is
/// refused, and learns nothing of the token it shows.
pub async fn introspect(
    State(state): State<Arc<AppState>>,
    caller: Option<axum::extract::Extension<crate::auth::AuthUser>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    use crate::auth::AuthType;
    let config = &state.config;
    if settings(config).is_none() {
        return not_here();
    }
    let no_store = |mut response: Response| {
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    };
    // Without `auth.enabled` nobody is told apart, so nobody is let in.
    let Some(axum::extract::Extension(caller)) = caller else {
        return no_store(oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "token introspection needs the caller's credentials (auth.enabled)"));
    };
    let allowed = match caller.auth_type {
        AuthType::ApiKey | AuthType::BasicAuth => true,
        AuthType::Jwt => caller.scopes.iter().any(|s| s == sazare_authz::introspect::SCOPE),
    };
    if !allowed {
        tracing::warn!(caller = %caller.user_id, "Audit: token introspection refused: the caller's token has no `introspect` scope");
        return no_store(oauth_error(StatusCode::FORBIDDEN, "insufficient_scope", "the caller's token needs the scope `introspect`"));
    }
    let Some(fields) = form(&headers, &body) else {
        return no_store(oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "the body is not a form (application/x-www-form-urlencoded)"));
    };
    let tokens: Vec<&str> = fields.iter().filter(|(name, _)| name == "token").map(|(_, value)| value.as_str()).collect();
    let token = match tokens.as_slice() {
        [one] if !one.is_empty() => *one,
        [] | [_] => return no_store(oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "token is required")),
        _ => return no_store(oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "token is there more than once")),
    };
    let jwt = config.auth.jwt.as_ref();
    let (Some(secret), Some(issuer), Some(audience)) =
        (jwt.and_then(|j| j.secret.as_deref()), jwt.and_then(|j| j.issuer.as_deref()), jwt.and_then(|j| j.audience.as_deref()))
    else {
        return no_store(oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the token endpoint is not configured"));
    };
    let answer = sazare_authz::introspect::Introspection { secret, issuer, audience, grants: &state.authorization.grants }.answer(Some(token), now());
    // Who asked, and what was said; never the token.
    tracing::info!(
        caller = %caller.user_id, active = answer["active"].as_bool().unwrap_or(false), client_id = answer["client_id"].as_str().unwrap_or(""),
        "Audit: a token was introspected"
    );
    no_store(axum::Json(answer).into_response())
}

/// `GET /jwks`: the public half of the key that signs `id_token`s, as a JWK
/// Set (bare keys, as SMART's sso-openid-connect asks).
pub async fn jwks(State(state): State<Arc<AppState>>) -> Response {
    if settings(&state.config).is_none() {
        return not_here();
    }
    // Five minutes: a key put back from a backup is seen soon after.
    ([(header::CACHE_CONTROL, "max-age=300")], axum::Json(state.authorization.id_key().jwks())).into_response()
}

/// The issuer's URL without a slash at its end: what the endpoints are
/// written after.
fn issuer_base(config: &ServerConfig) -> Option<&str> {
    settings(config)?;
    Some(config.auth.jwt.as_ref()?.issuer.as_deref()?.trim_end_matches('/'))
}

/// `<issuer>/jwks`. `None` when off.
pub fn jwks_uri(config: &ServerConfig) -> Option<String> {
    Some(format!("{}/jwks", issuer_base(config)?))
}

/// `GET /.well-known/openid-configuration` (OpenID Connect Discovery): what
/// an app checks an `id_token` with. `issuer` is `auth.jwt.issuer` as it is
/// written, which is the `iss` of every `id_token`.
pub async fn openid_configuration(State(state): State<Arc<AppState>>) -> Response {
    let config = &state.config;
    let (Some(settings), Some(base), Some(issuer)) = (settings(config), issuer_base(config), config.auth.jwt.as_ref().and_then(|j| j.issuer.as_deref())) else {
        return not_here();
    };
    let mut scopes: Vec<&str> = settings
        .apps
        .iter()
        .flat_map(|a| a.allowed_scopes.iter().map(String::as_str))
        .filter(|s| sazare_authz::scopes::parse(s).is_some() || sazare_authz::scopes::OTHER_SCOPES.contains(s))
        .collect();
    scopes.sort_unstable();
    scopes.dedup();
    let token_endpoint = crate::smart::token_endpoint(config).unwrap_or_else(|| format!("{base}/token"));
    axum::Json(serde_json::json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": token_endpoint,
        "jwks_uri": format!("{base}/jwks"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["RS256"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["private_key_jwt", "none"],
        "scopes_supported": scopes,
        "claims_supported": ["iss", "sub", "aud", "exp", "iat", "nonce", "fhirUser"],
    }))
    .into_response()
}

/// `GET /authorize/style.css`.
pub async fn style(State(state): State<Arc<AppState>>) -> Response {
    if settings(&state.config).is_none() {
        return not_here();
    }
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], pages::STYLE).into_response()
}

/// What `/token` and `/revoke` share: no parameter twice, the exchange made
/// of the settings, and the app known for who it is; then `then`, with the
/// exchange, the app, and a reader of the form's fields.
async fn with_exchange(
    state: &AppState,
    settings: &AuthorizationSettings,
    fields: &[(String, String)],
    then: impl FnOnce(&CodeExchange<'_>, &sazare_authz::code::AppClient, &dyn Fn(&str) -> Option<String>) -> Response,
) -> Response {
    let config = &state.config;
    let jwt = config.auth.jwt.as_ref();
    let (Some(secret), Some(issuer), Some(audience), Some(smart)) = (
        jwt.and_then(|j| j.secret.as_deref()),
        jwt.and_then(|j| j.issuer.as_deref()),
        jwt.and_then(|j| j.audience.as_deref()),
        config.auth.smart.as_ref(),
    ) else {
        return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the token endpoint is not configured");
    };
    // A parameter twice is refused, as at /authorize (RFC 6749 §3.1).
    let all = |name: &str| fields.iter().filter(|(n, _)| n == name).map(|(_, v)| v.clone()).collect::<Vec<_>>();
    for name in ["code", "redirect_uri", "code_verifier", "client_id", "grant_type", "refresh_token", "scope", "client_assertion", "client_assertion_type", "token", "token_type_hint"] {
        if all(name).len() > 1 {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", &format!("{name} is there more than once"));
        }
    }
    let field = |name: &str| all(name).pop();
    let offline_secs = settings.refresh_token_days.unwrap_or(REFRESH_TOKEN_DAYS_DEFAULT) * 86_400;
    let public_apps: Vec<&str> = settings.apps.iter().filter(|a| a.auth == AppAuthentication::Public).map(|a| a.client_id.as_str()).collect();
    // The apps that sign their requests, with their keys: checked as a
    // backend client's assertion is, with the same memory of those taken.
    let asymmetric: Vec<sazare_authz::Client<'_>> = settings
        .apps
        .iter()
        .filter(|a| a.auth == AppAuthentication::Asymmetric)
        .map(|a| sazare_authz::Client { client_id: &a.client_id, jwks_url: a.jwks_url.as_deref(), jwks: a.jwks.as_ref(), allowed_scopes: &a.allowed_scopes })
        .collect();
    let urls = sazare_authz::Urls { token_endpoint: smart.token_endpoint.as_deref(), issuer: Some(issuer) };
    let exchange = CodeExchange {
        public_apps: &public_apps,
        asymmetric_apps: sazare_authz::token::Assertions { clients: &asymmetric, urls, seen: &state.seen_jti, http: crate::http_client() },
        secret,
        issuer,
        audience,
        token_ttl_secs: smart.token_ttl_secs,
        codes: &state.authorization.codes,
        grants: &state.authorization.grants,
        offline_secs,
        id_key: state.authorization.id_key(),
    };
    let app = match exchange.app(field("client_id").as_deref(), field("client_assertion_type").as_deref(), field("client_assertion").as_deref()).await {
        Ok(app) => app,
        Err(refusal) => return refusal,
    };
    then(&exchange, &app, &field)
}

/// `POST /token` with `grant_type=authorization_code` or `refresh_token`
/// (`refresh`): `None` when the authorization server is off (the token
/// endpoint then answers as it always did).
pub async fn token_for_code(state: &AppState, fields: &[(String, String)], refresh: bool) -> Option<Response> {
    let settings = settings(&state.config)?;
    Some(
        with_exchange(state, settings, fields, |exchange, app, field| {
            if refresh {
                let request = RefreshRequest { refresh_token: field("refresh_token"), scope: field("scope") };
                let (response, outcome) = exchange.refresh(&request, app, now());
                match outcome {
                    Refreshed::Issued { grant_id, user, client_id } => {
                        tracing::info!(user = %user, client_id = %client_id, grant = %grant_id, "Audit: access token issued for a refresh token");
                    }
                    Refreshed::Reused { grant_id } => {
                        tracing::warn!(grant = %grant_id, "Audit: a refresh token was shown a second time; its grant is revoked");
                    }
                    Refreshed::Refused => {}
                }
                return response;
            }
            let request = CodeRequest { code: field("code"), redirect_uri: field("redirect_uri"), code_verifier: field("code_verifier") };
            let (response, outcome) = exchange.token(&request, app, now());
            match outcome {
                Exchanged::Issued(grant) => {
                    tracing::info!(user = %grant.user, client_id = %grant.client_id, grant = %grant.id, "Audit: access token issued for an authorization code");
                }
                Exchanged::Reused { grant_id, revoked: true } => {
                    tracing::warn!(grant = %grant_id, "Audit: an authorization code was shown a second time; its grant is revoked, and its access token lives until it expires");
                }
                Exchanged::Reused { grant_id, revoked: false } => {
                    // No refresh token was given for it, so nothing is kept to
                    // revoke: the token made from the code lives to its end.
                    tracing::warn!(grant = %grant_id, "Audit: an authorization code was shown a second time; its access token lives until it expires");
                }
                Exchanged::Refused => {}
            }
            response
        })
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_whose_fhir_resource_is_not_in_the_store_is_said_at_start() {
        let settings: AuthorizationSettings = crate::config::read_yaml(
            "enabled: true\napps: []\nusers:\n  - {username: drsmith, password_hash: x, fhir_user: Practitioner/smith}\n  \
             - {username: amy, password_hash: x, fhir_user: Patient/a}\n  - {username: jones, password_hash: x, fhir_user: Practitioner/pract-example}\n",
        )
        .unwrap();
        let in_store = |kind: &str, id: &str| matches!((kind, id), ("Practitioner", "smith") | ("Patient", "a") | ("Patient", "pract-example"));
        let said = users_not_in_the_store(&settings, &in_store);
        // One line, for the one whose resource isn't there (a Patient of
        // the same id is another resource): who, what, and what to do.
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("users[2] (`jones`)") && said[0].contains("`Practitioner/pract-example` is not in the store") && said[0].contains("404"), "{}", said[0]);
        // Nothing in the store: everyone is said; everything there: nobody.
        assert_eq!(users_not_in_the_store(&settings, &|_, _| false).len(), 3);
        assert!(users_not_in_the_store(&settings, &|_, _| true).is_empty());
    }
}
