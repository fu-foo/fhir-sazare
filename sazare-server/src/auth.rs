use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use jsonwebtoken::{Algorithm, DecodingKey, TokenData, Validation, jwk::JwkSet};
use sazare_core::{OperationOutcome, SearchParamRegistry, SearchParamType, SearchParameter, SearchQuery};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::{audit, config::ServerConfig, AppState};

/// Cached JWK key set fetched from an external IdP.
#[derive(Default)]
pub struct JwkCache {
    jwks: Option<JwkSet>,
    fetched_at: Option<std::time::Instant>,
    /// When a fetch was last tried, and whether it failed.
    tried_at: Option<std::time::Instant>,
    failed: bool,
    /// Held while a fetch runs: one fetch at a time, however many requests
    /// need keys (an IdP that hangs isn't asked once per request, and tokens
    /// with made-up `kid`s can't multiply the requests to it).
    fetching: Arc<tokio::sync::Mutex<()>>,
    /// Time added to every age measured (tests: [`JwkCache::age`]).
    skew: std::time::Duration,
}

/// Cache TTL: 15 minutes
const JWK_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// How long keys are still used when the identity provider can't be reached
/// to fetch them again (stale-if-error): a short outage leaves tokens with
/// known `kid`s working. Past it, nothing is used that old.
const JWK_STALE_LIMIT: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Clock skew allowed on `exp` and `nbf`: a token expired 30 seconds ago
/// still passes, one expired 90 seconds ago doesn't.
pub const JWT_LEEWAY_SECS: u64 = 60;

impl JwkCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn since(&self, t: Option<std::time::Instant>) -> Option<std::time::Duration> {
        t.map(|t| t.elapsed() + self.skew)
    }

    fn is_expired(&self) -> bool {
        self.since(self.fetched_at).is_none_or(|d| d > JWK_CACHE_TTL)
    }

    fn tried_recently(&self) -> bool {
        self.since(self.tried_at).is_some_and(|d| d < JWK_MIN_REFRESH)
    }

    /// The keys held, if they may be used without fetching: fresh, and
    /// (for a forced refresh) fetched just now.
    fn fresh(&self, refresh: bool) -> Option<JwkSet> {
        let ok = !self.is_expired() && (!refresh || (self.tried_recently() && !self.failed));
        self.jwks.clone().filter(|_| ok)
    }

    /// The keys held when they can't be fetched now: younger than
    /// [`JWK_STALE_LIMIT`], and not for a forced refresh (a `kid` they don't
    /// have can't be judged without the IdP).
    fn stale(&self, refresh: bool, why: String) -> Result<JwkSet, String> {
        match (&self.jwks, self.since(self.fetched_at)) {
            (Some(jwks), Some(age)) if !refresh && age < JWK_STALE_LIMIT => Ok(jwks.clone()),
            _ => Err(why),
        }
    }

    /// Seconds since keys were last fetched, if ever (`/metrics`): how old
    /// the keys in use are while the IdP can't be reached.
    pub fn age_secs(&self) -> Option<u64> {
        self.since(self.fetched_at).map(|d| d.as_secs())
    }

    /// Tests: make everything held `by` older, as time passing would. A skew
    /// on the ages measured, not `Instant` arithmetic, which can't go back
    /// past the system's start on macOS and Windows.
    #[cfg(feature = "test-hooks")]
    pub fn age(&mut self, by: std::time::Duration) {
        self.skew += by;
    }
}

/// Fetch or return the cached JWK set from the configured URL. `refresh`
/// forces a fetch (a token named a `kid` the cache doesn't have, e.g. after
/// the IdP rotated keys), at most once per [`JWK_MIN_REFRESH`] so tokens with
/// made-up `kid`s can't make the server hammer the IdP.
///
/// One fetch runs at a time (`fetching`); a request arriving meanwhile uses
/// the keys held (unless it forces a refresh) or waits for that fetch and
/// reads its result. The fetch runs without holding the cache lock, with the
/// shared client's timeouts.
///
/// When a fetch fails (or one failed less than [`JWK_MIN_REFRESH`] ago, so
/// an IdP that is down isn't asked on every request), the keys held are
/// used while younger than [`JWK_STALE_LIMIT`]. A set with no key that
/// verifies signatures (`{"keys": []}`, as some IdPs answer in maintenance)
/// is a failed fetch: it doesn't replace the keys held. The log says when
/// fetching starts failing and when it works again, not on every request.
async fn get_jwks(
    jwk_url: &str,
    cache: &RwLock<JwkCache>,
    refresh: bool,
) -> Result<JwkSet, String> {
    let lock = {
        let c = cache.read().await;
        if let Some(jwks) = c.fresh(refresh) {
            return Ok(jwks);
        }
        c.fetching.clone()
    };
    let _fetching = match lock.try_lock() {
        Ok(g) => g,
        Err(_) => {
            // Another request is fetching.
            if !refresh
                && let Ok(jwks) = cache.read().await.stale(false, String::new())
            {
                return Ok(jwks);
            }
            lock.lock().await
        }
    };
    {
        // What the fetch that ran meanwhile (if any) left.
        let c = cache.read().await;
        if let Some(jwks) = c.fresh(refresh) {
            return Ok(jwks);
        }
        if c.tried_recently() && c.failed {
            return c.stale(refresh, format!("fetching {jwk_url} failed less than {}s ago", JWK_MIN_REFRESH.as_secs()));
        }
    }

    let fetched: Result<JwkSet, String> = async {
        let jwks: JwkSet = crate::http_client()
            .get(jwk_url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("Failed to fetch JWK from {}: {}", jwk_url, e))?
            .json()
            .await
            .map_err(|e| format!("Failed to parse JWK response: {}", e))?;
        if !jwks.keys.iter().any(|k| !crate::smart::allowed_algorithms(k).is_empty()) {
            return Err(format!("{jwk_url} answered a key set with no key that verifies signatures"));
        }
        Ok(jwks)
    }
    .await;

    let mut c = cache.write().await;
    let now = std::time::Instant::now();
    c.tried_at = Some(now);
    match fetched {
        Ok(jwks) => {
            if c.failed {
                tracing::warn!("JWKS from {jwk_url} fetched again");
            }
            c.failed = false;
            c.jwks = Some(jwks.clone());
            c.fetched_at = Some(now);
            c.skew = std::time::Duration::ZERO;
            Ok(jwks)
        }
        Err(e) => {
            if !c.failed {
                match c.age_secs() {
                    Some(age) => tracing::warn!(
                        "JWKS from {jwk_url} can't be fetched ({e}); using the keys fetched {age}s ago \
                         until they are a day old (sazare_jwks_age_seconds)"
                    ),
                    None => tracing::warn!("JWKS from {jwk_url} can't be fetched ({e}); no keys held"),
                }
            }
            c.failed = true;
            c.stale(refresh, e)
        }
    }
}

/// The key in `public_key_file` and the algorithms it verifies, read once
/// (not on every request), and at start (`ServerConfig::load`), so a file
/// that can't be used stops sazare instead of failing every request. An RSA
/// key verifies RS*/PS*, an EC key ES256/ES384 (the curve decides which
/// verifies), an Ed25519 key EdDSA; a certificate is taken for its key: as for a JWK
/// ([`crate::smart::allowed_algorithms`]), from the key's type, never from a
/// token's header.
pub fn public_key(path: &str) -> Result<(DecodingKey, Vec<Algorithm>), String> {
    type Cache = std::collections::HashMap<String, (DecodingKey, Vec<Algorithm>)>;
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Cache>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(k) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
        return Ok(k.clone());
    }
    let pem = std::fs::read(path).map_err(|e| format!("auth.jwt.public_key_file ({path}) can't be read: {e}"))?;
    use Algorithm::*;
    let key = if let Ok(k) = DecodingKey::from_rsa_pem(&pem) {
        (k, vec![RS256, RS384, RS512, PS256, PS384, PS512])
    } else if let Ok(k) = DecodingKey::from_ec_pem(&pem) {
        (k, vec![ES256, ES384])
    } else if let Ok(k) = DecodingKey::from_ed_pem(&pem) {
        (k, vec![EdDSA])
    } else {
        return Err(format!(
            "auth.jwt.public_key_file ({path}) holds no RSA, EC or Ed25519 public key in PEM \
             (-----BEGIN PUBLIC KEY----- or -----BEGIN CERTIFICATE-----)"
        ));
    };
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(path.to_string(), key.clone());
    Ok(key)
}

/// Minimum time between forced JWKS refreshes.
const JWK_MIN_REFRESH: std::time::Duration = std::time::Duration::from_secs(30);

/// Authenticated user information
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: String,
    pub auth_type: AuthType,
    pub scopes: Vec<String>,
    pub patient_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AuthType {
    ApiKey,
    BasicAuth,
    Jwt,
}

impl AuthUser {
    pub fn new(user_id: String, auth_type: AuthType) -> Self {
        Self {
            scopes: Vec::new(),
            user_id,
            auth_type,
            patient_id: None,
        }
    }

    pub fn with_scopes(user_id: String, auth_type: AuthType, scopes: Vec<String>) -> Self {
        Self {
            user_id,
            auth_type,
            scopes,
            patient_id: None,
        }
    }

    /// Returns true if the user has only patient/ scopes (no user/ or system/ scopes).
    pub fn is_patient_scoped(&self) -> bool {
        if self.auth_type != AuthType::Jwt || self.scopes.is_empty() {
            return false;
        }
        let has_patient = self.scopes.iter().any(|s| s.starts_with("patient/"));
        let has_other = self
            .scopes
            .iter()
            .any(|s| s.starts_with("user/") || s.starts_with("system/"));
        has_patient && !has_other
    }

    /// What this user may do with `resource_type` for `perm` (a SMART v2
    /// permission letter: c, r, u, d or s). API keys and Basic users are
    /// operators and may do anything.
    pub fn grant(&self, resource_type: &str, perm: char) -> Option<Grant> {
        match self.auth_type {
            AuthType::ApiKey | AuthType::BasicAuth => Some(Grant::Full),
            AuthType::Jwt => scope_grant(&self.scopes, resource_type, perm),
        }
    }

    /// What this user reaches of `resource_type` for `perm`, scopes with a
    /// query evaluated: for a read and a search of the type
    /// ([`evaluates_queries`]).
    pub fn reach(&self, registry: &SearchParamRegistry, resource_type: &str, perm: char) -> Option<Reach> {
        match self.auth_type {
            AuthType::ApiKey | AuthType::BasicAuth => Some(Reach::Everything),
            AuthType::Jwt => scope_reach(&self.scopes, registry, resource_type, perm),
        }
    }

    /// Whether this user's `perm` access to `resource_type` is limited to the
    /// patient compartment: no `user/` or `system/` scope grants exactly that
    /// permission on that type. Decided per type *and* permission, so
    /// `patient/Observation.r user/Observation.c` reads Observations only in
    /// the compartment, and `patient/Observation.rs user/Practitioner.rs`
    /// restricts Observations, not Practitioners. Operators (API key, Basic)
    /// are never restricted.
    pub fn compartment_restricted(&self, resource_type: &str, perm: char) -> bool {
        self.grant(resource_type, perm) != Some(Grant::Full)
    }
}

/// How far a scope reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    /// Any resource of the type (user/ or system/ scope, operators).
    Full,
    /// Only resources in the token's patient compartment (patient/ scope).
    Patient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Context {
    Patient,
    User,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Scope {
    context: Context,
    resource_type: String,
    /// Permission letters out of "cruds".
    perms: String,
    /// What follows a `?` (a SMART v2 granular scope), as written: a search
    /// on the type that narrows the scope. Read by [`scope_reach`] alone;
    /// everywhere else a scope with a query grants nothing.
    query: Option<String>,
}

/// Parse a SMART scope: v1 `ctx/Type.read|write|*` or v2 `ctx/Type.cruds`
/// (any in-order subset), with or without a query (`?category=...`, a SMART
/// v2 granular scope). A wildcard with a query is no scope: a parameter
/// means different things from type to type and is absent from most.
fn parse_scope(scope: &str) -> Option<Scope> {
    let (scope, query) = match scope.split_once('?') {
        Some((base, query)) => (base, Some(query.to_string())),
        None => (scope, None),
    };
    let (ctx, rest) = scope.split_once('/')?;
    let context = match ctx {
        "patient" => Context::Patient,
        "user" => Context::User,
        "system" => Context::System,
        _ => return None,
    };
    let (rt, action) = rest.split_once('.')?;
    if rt.is_empty() || (query.is_some() && rt == "*") {
        return None;
    }
    let perms = match action {
        "read" => "rs".to_string(),
        "write" => "cud".to_string(),
        "*" => "cruds".to_string(),
        v2 if !v2.is_empty() && is_in_order_subset(v2, "cruds") => v2.to_string(),
        _ => return None,
    };
    Some(Scope { context, resource_type: rt.to_string(), perms, query })
}

/// The token's scopes with a query (SMART v2 granular scopes) that name
/// `resource_type` (or `*`) with `perm`.
fn granular_scopes<'a>(user: &'a AuthUser, resource_type: &str, perm: char) -> Vec<&'a str> {
    user.scopes
        .iter()
        .filter(|s| {
            s.split_once('?').is_some_and(|(base, _)| {
                parse_scope(base).is_some_and(|b| {
                    (b.resource_type == "*" || b.resource_type == resource_type) && b.perms.contains(perm)
                })
            })
        })
        .map(String::as_str)
        .collect()
}

/// Why `user` may not use `perm` on `resource_type`, where a scope with a
/// query grants nothing (every interaction but a read and a search of the
/// type): the permission it needs, and the token's scopes that would have
/// given it but for their query, saying they grant nothing here, not leaving
/// the client to guess why a scope it holds didn't count.
pub fn insufficient_scope(user: &AuthUser, resource_type: &str, perm: char) -> String {
    let mut msg = format!("Insufficient scope: {resource_type} needs the '{perm}' permission");
    let granular = granular_scopes(user, resource_type, perm);
    if !granular.is_empty() {
        msg.push_str(&format!(
            "; {} narrow{} access with a query (a SMART v2 granular scope), which sazare evaluates for reading \
             and searching only (not for a write or an operation): here such a scope \
             grants nothing",
            granular.join(", "),
            if granular.len() == 1 { "s" } else { "" }
        ));
    }
    msg
}

/// [`insufficient_scope`] for a read or a search of the type, where a scope
/// with a query is evaluated: each such scope that gave nothing, and why.
pub fn insufficient_reach(user: &AuthUser, registry: &SearchParamRegistry, resource_type: &str, perm: char) -> String {
    let mut msg = format!("Insufficient scope: {resource_type} needs the '{perm}' permission");
    for scope in granular_scopes(user, resource_type, perm) {
        let why = match parse_scope(scope) {
            None => "a wildcard type can't be narrowed with a query".to_string(),
            Some(s) => match scope_query(registry, resource_type, s.query.as_deref().unwrap_or("")) {
                Err(why) => why,
                Ok(_) => continue,
            },
        };
        msg.push_str(&format!("; {scope} grants nothing: {why}"));
    }
    msg
}

fn is_in_order_subset(s: &str, of: &str) -> bool {
    let mut rest = of.chars();
    s.chars().all(|c| rest.by_ref().any(|o| o == c))
}

/// The scopes without a query: what every interaction but a read and a
/// search of a type goes by ([`scope_reach`] is theirs).
fn parsed_scopes(scopes: &[String]) -> Vec<Scope> {
    scopes.iter().filter_map(|s| parse_scope(s)).filter(|s| s.query.is_none()).collect()
}

/// One term of what a token's scopes reach (design/smart-authorization.md,
/// 6.1): the token's patient's compartment, if the scope is `patient/`, AND
/// the scope's query, if it has one. A term with neither is everything.
#[derive(Debug, Clone)]
pub struct Term {
    pub patient: bool,
    pub query: Vec<SearchParameter>,
}

/// How far a token's scopes reach for a type and a permission: everything,
/// or a list of terms joined by OR ("scopes can be combined to represent a
/// union of access").
#[derive(Debug, Clone)]
pub enum Reach {
    Everything,
    Terms(Vec<Term>),
}

impl Reach {
    /// Whether a term narrows by a query (a granular scope's).
    pub fn has_queries(&self) -> bool {
        matches!(self, Reach::Terms(terms) if terms.iter().any(|t| !t.query.is_empty()))
    }
}

/// A granular scope's query, as the parameters a resource must match: only
/// what the one-resource matcher judges and the differential tests compare
/// with the index (`sazare_store::matcher`), which is a token parameter of
/// the type with one plain value, several joined by `&`. Anything else is
/// an error saying what, and the scope grants nothing.
pub fn scope_query(registry: &SearchParamRegistry, resource_type: &str, query: &str) -> Result<Vec<SearchParameter>, String> {
    let outside = |what: String| format!("its query is not one sazare evaluates ({what}; token parameters of {resource_type} with one plain value each)");
    for pair in query.split('&') {
        let name = pair.split('=').next().unwrap_or("");
        if name.is_empty() || name.starts_with('_') || name.contains([':', '.', '%']) {
            return Err(outside(format!("'{name}' is not the plain name of a parameter of the type")));
        }
    }
    let parsed = SearchQuery::parse_with_registry(query, Some(resource_type), registry).map_err(outside)?;
    let only_parameters = parsed.chain_parameters.is_empty()
        && parsed.has_parameters.is_empty()
        && parsed.include.is_empty()
        && parsed.revinclude.is_empty()
        && parsed.count.is_none()
        && parsed.offset.is_none()
        && parsed.summary.is_none()
        && parsed.elements.is_empty()
        && parsed.sort.is_empty()
        && !parsed.omit_total;
    if !only_parameters || parsed.parameters.is_empty() {
        return Err(outside("it holds more, or less, than parameters of the type".to_string()));
    }
    for p in &parsed.parameters {
        if registry.lookup_param_type(resource_type, &p.name) != Some(SearchParamType::Token) {
            return Err(outside(format!("'{}' is not a token parameter of {resource_type}", p.name)));
        }
        sazare_store::judged(p).map_err(outside)?;
    }
    Ok(parsed.parameters)
}

/// R4's patient compartment, for what a scope alone says.
static PATIENT_COMPARTMENT: std::sync::LazyLock<sazare_core::compartment::CompartmentDef> =
    std::sync::LazyLock::new(sazare_core::compartment::CompartmentDef::patient_compartment);

/// Why a resource scope, or a part of it, would give a token nothing here,
/// whatever the token: its type is no R4 type; it has a query and
/// permissions beside `r` and `s` (those permissions grant nothing: a write
/// narrowed by a query, the design 12.6; its `r` and `s` would read, and the
/// scope for that is written `.rs?…`); it is a `patient/` scope that only
/// writes a type no `patient/` scope writes ([`patient_scope_may`]); or its
/// query is not one that is evaluated ([`scope_query`]). `None` for a scope
/// all of which does something, and for one that is no resource scope
/// (`launch/patient`, `openid`: judged by who grants them).
///
/// The authorization server asks this before it offers a scope: granting
/// one the API then refuses every request for is consent to nothing.
pub fn scope_grants_nothing(registry: &SearchParamRegistry, scope: &str) -> Option<String> {
    if let Some(why) = scope_shape_grants_nothing(scope) {
        return Some(why);
    }
    let parsed = parse_scope(scope)?;
    scope_query(registry, &parsed.resource_type, parsed.query.as_deref()?).err()
}

/// The part of [`scope_grants_nothing`] that needs no search parameters:
/// the scope's type and, with a query, its permissions. What the
/// configuration is checked with when it is read (the parameters a query
/// may name are known once the server has loaded them).
pub fn scope_shape_grants_nothing(scope: &str) -> Option<String> {
    let parsed = parse_scope(scope)?;
    if parsed.resource_type != "*" && !sazare_core::r4_types::is_resource_type(&parsed.resource_type) {
        return Some(format!("`{}` is no resource type (FHIR R4)", parsed.resource_type));
    }
    let reads = |p: char| matches!(p, 'r' | 's');
    if parsed.query.is_some() && !parsed.perms.chars().all(reads) {
        let read_part = if parsed.perms.chars().any(reads) { " (what it reads and searches is written `.rs?…`)" } else { "" };
        return Some(format!("a scope with a query reads and searches (`r`, `s`): its other permissions grant nothing, a write narrowed by a query being refused{read_part}"));
    }
    // What `patient_scope_may` refuses whatever the patient: a write of a
    // Subscription, or of a type outside the patient compartment. A scope
    // that also reads such a type does that.
    if parsed.context == Context::Patient
        && parsed.resource_type != "*"
        && !parsed.perms.chars().any(reads)
        && (parsed.resource_type == "Subscription" || !PATIENT_COMPARTMENT.is_in_compartment(&parsed.resource_type))
    {
        return Some(format!(
            "a `patient/` scope changes only resources of the patient compartment's types, Subscription not among them: {} is written by a `user/` or `system/` scope",
            parsed.resource_type
        ));
    }
    None
}

/// What `scopes` reach for `perm` on `resource_type`, queries evaluated: for
/// a read and a search of the type. Each scope naming the type (or `*`) with
/// the permission gives one term; a scope whose query is outside what is
/// evaluated gives none ([`scope_query`]). `None`: no term at all.
pub fn scope_reach(scopes: &[String], registry: &SearchParamRegistry, resource_type: &str, perm: char) -> Option<Reach> {
    let mut terms = Vec::new();
    for s in scopes.iter().filter_map(|s| parse_scope(s)) {
        if !((s.resource_type == "*" || s.resource_type == resource_type) && s.perms.contains(perm)) {
            continue;
        }
        let query = match &s.query {
            None => Vec::new(),
            // Read and search only: a write narrowed by a query grants
            // nothing until its rule is built and tested (the design, 12.6).
            Some(q) if matches!(perm, 'r' | 's') => match scope_query(registry, resource_type, q) {
                Ok(parameters) => parameters,
                Err(_) => continue,
            },
            Some(_) => continue,
        };
        let patient = s.context == Context::Patient;
        if !patient && query.is_empty() {
            return Some(Reach::Everything);
        }
        terms.push(Term { patient, query });
    }
    (!terms.is_empty()).then_some(Reach::Terms(terms))
}

/// The types a search goes through beside its own: the resources a chain
/// follows a reference to, at each hop, and the resources a `_has` looks
/// back from. What matches tells of them.
pub fn through_types(query: &SearchQuery) -> Vec<&str> {
    let mut types: Vec<&str> = query
        .chain_parameters
        .iter()
        .flat_map(|c| c.links.iter().map(|l| l.target_type.as_str()))
        .chain(query.has_parameters.iter().map(|h| h.source_type.as_str()))
        .collect();
    types.sort_unstable();
    types.dedup();
    types
}

/// Why `user` may not make a search with these chained and `_has`
/// parameters, if so: each type one goes through is searched, so it needs
/// the type's `s` as a search of it does (what matched would tell of
/// resources the token has no scope for); and through a type the token's
/// scopes narrow with a query it is refused. A type reached only as the
/// token's patient's is gone through within that compartment
/// (`through_limits`).
pub fn through_refusal(user: &AuthUser, registry: &SearchParamRegistry, query: &SearchQuery) -> Option<String> {
    for t in through_types(query) {
        match user.reach(registry, t, 's') {
            None => {
                return Some(format!(
                    "A chained or _has parameter through {t} searches {t}. {}",
                    insufficient_reach(user, registry, t, 's')
                ));
            }
            Some(reach) if reach.has_queries() => {
                return Some(format!(
                    "A chained or _has parameter through {t} is refused: the token's scopes narrow {t} with a query \
                     (a SMART v2 granular scope), and what matched would tell of resources outside it"
                ));
            }
            Some(_) => {}
        }
    }
    None
}

/// Whether a request is one a scope's query is evaluated for, by its type
/// and permission: a read of a resource, of one version of it or of its
/// history (`GET /Type/id`, `GET /Type/id/_history/v`,
/// `GET /Type/id/_history`) or a search of a type (`GET /Type`,
/// `POST /Type/_search`). The middleware and the handlers go by
/// [`AuthUser::reach`] there; every other request is let in by
/// [`AuthUser::grant`], where a scope with a query grants nothing (a write,
/// `$everything` of a Patient), and what such a
/// request finds or brings of other resources is again held to `reach`
/// (a conditional interaction's match, what comes with a search).
pub fn evaluates_queries(method: &Method, path: &str) -> bool {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let resource_type = |t: &str| t.starts_with(|c: char| c.is_ascii_uppercase()) && t.chars().all(|c| c.is_ascii_alphanumeric());
    match (method, segments.as_slice()) {
        (&Method::GET | &Method::HEAD, [t]) => resource_type(t),
        (&Method::POST, [t, "_search"]) => resource_type(t),
        (&Method::GET | &Method::HEAD, [t, id]) => resource_type(t) && !id.starts_with(['$', '_']),
        // A version of a resource: judged by itself, as the read of one.
        (&Method::GET | &Method::HEAD, [t, id, "_history", _version]) => resource_type(t) && !id.starts_with(['$', '_']),
        // Its history: each version judged so, the ones outside left out.
        (&Method::GET | &Method::HEAD, [t, id, "_history"]) => resource_type(t) && !id.starts_with(['$', '_']),
        _ => false,
    }
}

/// The widest grant `scopes` give for `perm` on `resource_type`, of the
/// scopes without a query.
pub fn scope_grant(scopes: &[String], resource_type: &str, perm: char) -> Option<Grant> {
    let mut best = None;
    for s in parsed_scopes(scopes) {
        if (s.resource_type == "*" || s.resource_type == resource_type) && s.perms.contains(perm) {
            if s.context != Context::Patient {
                return Some(Grant::Full);
            }
            best = Some(Grant::Patient);
        }
    }
    best
}

/// Whether `scopes` include a `system/` scope on all resource types with
/// every permission in `perms` — what Bulk Data and administration need.
pub fn has_system_scope(scopes: &[String], perms: &str) -> bool {
    parsed_scopes(scopes).iter().any(|s| {
        s.context == Context::System && s.resource_type == "*" && perms.chars().all(|p| s.perms.contains(p))
    })
}

/// JWT claims structure
#[derive(Debug, Serialize, Deserialize)]
struct JwtClaims {
    sub: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    iss: Option<String>,
    aud: Option<serde_json::Value>,
    exp: Option<u64>,
    iat: Option<u64>,
    /// SMART launch context: patient ID
    #[serde(default)]
    patient: Option<String>,
}

/// Authentication middleware
// Both arms are full HTTP responses by design (axum middleware convention).
#[allow(clippy::result_large_err)]
pub async fn auth_middleware(
    State(state): State<Arc<AppState>>,
    mut request: Request<Body>,
    next: Next,
) -> Result<Response, Response> {
    // Skip auth if disabled
    if !state.config.auth.enabled {
        return Ok(next.run(request).await);
    }

    // Allow public endpoints without auth (FHIR spec requirements)
    let path = request.uri().path();
    if path == "/health" || path == "/metadata" || path == "/$apps"
        || path == "/token"
        || path == "/revoke"
        || path == "/jwks"
        || path == "/launch"
        || path == "/authorize" || path.starts_with("/authorize/")
        || path == "/favicon.svg" || path == "/favicon.ico"
        || path.starts_with("/.well-known/")
        || crate::apps::is_app_path(&state, path)
    {
        return Ok(next.run(request).await);
    }

    // `GET /` is the dashboard page; `POST /` is the FHIR system endpoint
    // (transaction/batch Bundles) and takes the same credentials as any API call.
    let is_dashboard = (path == "/" && request.method() == Method::GET)
        || path == "/$status" || path.starts_with("/$browse")
        || path == "/ui" || path.starts_with("/ui/");

    let client_ip = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip());

    // Brute-force guard: an address with too many recent failed logins is
    // refused for the rest of the window.
    if let Some(ip) = client_ip
        && failed_logins::is_locked(ip)
    {
        let outcome = OperationOutcome::new(
            sazare_core::operation_outcome::IssueSeverity::Error,
            sazare_core::operation_outcome::IssueType::Throttled,
            "Too many failed authentication attempts; try again later",
        );
        return Err((StatusCode::TOO_MANY_REQUESTS, axum::Json(outcome)).into_response());
    }
    let ip_str = client_ip.map(|ip| ip.to_string()).unwrap_or_else(|| "unknown".to_string());
    // A credential refused counts toward the lockout. One that couldn't be
    // judged (5xx: the identity provider unreachable, the key file
    // unreadable) doesn't, and isn't logged as a failed login: it is no
    // sign of guessing, and counting it locked out every user behind one
    // proxy address, valid tokens and all, while the IdP was down.
    let fail = |resp: Response| -> Response {
        if resp.status().is_server_error() {
            audit::log_auth_undecided(&ip_str, resp.status().as_u16());
            return resp;
        }
        audit::log_auth_attempt(&ip_str, None, false);
        if let Some(ip) = client_ip {
            failed_logins::record(ip);
        }
        resp
    };

    // One Authorization header: with two, a proxy in front might check one
    // credential and this server another.
    if request.headers().get_all(header::AUTHORIZATION).iter().nth(1).is_some() {
        let outcome = OperationOutcome::error(
            sazare_core::operation_outcome::IssueType::Invalid,
            "More than one Authorization header; send one",
        );
        return Err(fail((StatusCode::BAD_REQUEST, axum::Json(outcome)).into_response()));
    }

    // Extract authorization header
    let auth_header = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok());

    let Some(auth_header) = auth_header else {
        if is_dashboard {
            // Browser will show native login dialog
            return Err(Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header(header::WWW_AUTHENTICATE, "Basic realm=\"sazare\"")
                .body(Body::empty())
                .unwrap());
        }
        let outcome = OperationOutcome::unauthorized("Missing Authorization header");
        return Err((StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response());
    };

    // Attempt to authenticate
    let auth_user = if is_dashboard {
        // Dashboard only accepts Basic auth (browser dialog)
        if auth_header.starts_with("Basic ") {
            authenticate_basic(&state.config, auth_header).await.map_err(|_| {
                fail(
                    Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .header(header::WWW_AUTHENTICATE, "Basic realm=\"sazare\"")
                        .body(Body::empty())
                        .unwrap(),
                )
            })?
        } else {
            return Err(Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header(header::WWW_AUTHENTICATE, "Basic realm=\"sazare\"")
                .body(Body::empty())
                .unwrap());
        }
    } else if auth_header.starts_with("Bearer ") {
        authenticate_bearer(&state, auth_header).await.map_err(fail)?
    } else if auth_header.starts_with("Basic ") {
        authenticate_basic(&state.config, auth_header).await.map_err(fail)?
    } else {
        let outcome =
            OperationOutcome::unauthorized("Invalid Authorization header format. Use 'Bearer <token>' or 'Basic <credentials>'");
        return Err((StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response());
    };

    // CSRF: browsers resend cached Basic credentials automatically, even on a
    // request another page triggers. CORS stops the page reading an answer,
    // not the request being sent, and doesn't apply to a WebSocket at all
    // (the page reads what comes back). So whatever the method, Basic
    // credentials are taken only from a request no other page can have made
    // (`basic_auth_from_another_page`). Writes alone were checked: a page
    // could open /ws with them (learning when subscribed resources change) or
    // start `$export` jobs with a GET.
    if auth_user.auth_type == AuthType::BasicAuth && basic_auth_from_another_page(&request) {
        let outcome = OperationOutcome::forbidden(
            "Request from another page refused: with Basic credentials, a browser request must come from this \
             server's own pages (a UI on another origin uses an API key or a bearer token)",
        );
        return Err((StatusCode::FORBIDDEN, axum::Json(outcome)).into_response());
    }

    // Server administration (rebuilding the index, loading sample data) is
    // for operators, not for app tokens.
    if matches!(path, "/$reindex" | "/$demo" | "/metrics") && !is_admin(&auth_user) {
        let outcome = OperationOutcome::forbidden(
            "This operation requires an API key, Basic auth, or a token with a system/*.write scope",
        );
        return Err((StatusCode::FORBIDDEN, axum::Json(outcome)).into_response());
    }

    // Scope check for JWT users
    if auth_user.auth_type == AuthType::Jwt {
        let method = request.method().clone();
        let path = request.uri().path().to_string();
        if let Some((resource_type, perm)) = extract_resource_action(&method, &path) {
            if evaluates_queries(&method, &path) {
                // A read or a search of a type: scopes with a query count,
                // and the handler holds the answer to what they reach.
                let registry = &state.search_param_registry;
                match auth_user.reach(registry, &resource_type, perm) {
                    None => {
                        let outcome = OperationOutcome::forbidden(insufficient_reach(&auth_user, registry, &resource_type, perm));
                        return Err((StatusCode::FORBIDDEN, axum::Json(outcome)).into_response());
                    }
                    Some(Reach::Terms(terms)) if auth_user.patient_id.is_none() && terms.iter().all(|t| t.patient) => {
                        let outcome = OperationOutcome::forbidden("Patient-scoped token without patient context");
                        return Err((StatusCode::FORBIDDEN, axum::Json(outcome)).into_response());
                    }
                    Some(_) => {}
                }
            } else if auth_user.grant(&resource_type, perm).is_none() {
                let outcome = OperationOutcome::forbidden(insufficient_scope(&auth_user, &resource_type, perm));
                return Err((StatusCode::FORBIDDEN, axum::Json(outcome)).into_response());
            } else if let Err(msg) = patient_scope_may(&auth_user, &state.compartment_def, &resource_type, perm) {
                let outcome = OperationOutcome::forbidden(msg);
                return Err((StatusCode::FORBIDDEN, axum::Json(outcome)).into_response());
            }
        }
    }

    // Log successful authentication
    audit::log_auth_attempt(&ip_str, Some(&auth_user.user_id), true);

    // Insert auth user into request extensions
    request.extensions_mut().insert(auth_user);

    Ok(next.run(request).await)
}

/// Authenticate using Bearer token (API key first, then JWT fallback)
#[allow(clippy::result_large_err)]
async fn authenticate_bearer(state: &Arc<AppState>, auth_header: &str) -> Result<AuthUser, Response> {
    let token = auth_header.trim_start_matches("Bearer ").trim();

    // Try API key match first
    // Keys are compared as SHA-256 digests (`key_sha256`), or as stored when
    // a plaintext `key` is configured. API keys are long random values, so a
    // fast hash is the right tool (unlike passwords).
    let token_digest = credentials::sha256_hex(token);
    for api_key in &state.config.auth.api_keys {
        let ok = match (&api_key.key, &api_key.key_sha256) {
            (_, Some(digest)) => ct_eq(&digest.to_ascii_lowercase(), &token_digest),
            (Some(key), None) => ct_eq(key, token),
            (None, None) => false,
        };
        if ok {
            return Ok(AuthUser::new(api_key.name.clone(), AuthType::ApiKey));
        }
    }

    // Try JWT decode if JWT settings are configured
    if let Some(ref jwt_settings) = state.config.auth.jwt {
        return authenticate_jwt(jwt_settings, token, &state.jwk_cache).await;
    }

    let outcome = OperationOutcome::unauthorized("Invalid API key");
    Err((StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response())
}

/// Authenticate using JWT token
#[allow(clippy::result_large_err)]
async fn authenticate_jwt(
    jwt_settings: &crate::config::JwtSettings,
    token: &str,
    jwk_cache: &RwLock<JwkCache>,
) -> Result<AuthUser, Response> {
    // What the token is, before any key is fetched: a string that isn't a
    // JWT (an API key guessed, say) is refused (401, counted toward the
    // lockout) whether or not the identity provider can be reached.
    let header = jwt_header(token)?;

    // Determine decoding key and algorithm
    let (decoding_key, algorithms) = if let Some(ref jwk_url) = jwt_settings.jwk_url {
        // JWK URL mode: fetch keys from external IdP
        // The identity provider can't be reached: the token can't be judged
        // now, which is neither the token's fault (401) nor sazare's (500).
        let fetch_failed = |e: String| {
            let outcome = OperationOutcome::error(
                sazare_core::operation_outcome::IssueType::Transient,
                format!("The token's keys (auth.jwt.jwk_url) can't be had now: {e}"),
            );
            (StatusCode::SERVICE_UNAVAILABLE, axum::Json(outcome)).into_response()
        };
        let mut jwks = get_jwks(jwk_url, jwk_cache, false).await.map_err(fetch_failed)?;

        // A token naming a kid gets exactly that key — refetching once if the
        // cache predates a key rotation. Only a token without a kid may use
        // the set's single key.
        let jwk = match header.kid.as_deref() {
            Some(kid) => {
                if !jwks.keys.iter().any(|k| k.common.key_id.as_deref() == Some(kid)) {
                    jwks = get_jwks(jwk_url, jwk_cache, true).await.map_err(fetch_failed)?;
                }
                jwks.keys.iter().find(|k| k.common.key_id.as_deref() == Some(kid))
            }
            None if jwks.keys.len() == 1 => jwks.keys.first(),
            None => None,
        }
        .ok_or_else(|| {
            let outcome = OperationOutcome::unauthorized("No matching JWK found for the token's kid");
            (StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response()
        })?;

        let key = DecodingKey::from_jwk(jwk).map_err(|e| {
            let outcome = OperationOutcome::unauthorized(format!("Invalid JWK: {}", e));
            (StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response()
        })?;

        // From the key's type (and its `alg`), as for a client's assertion:
        // an EC key without `alg` verifies ES256, not RS256 as assumed before.
        let algs = crate::smart::allowed_algorithms(jwk);
        if algs.is_empty() {
            let outcome = OperationOutcome::unauthorized(
                "The JWK for the token's kid verifies no signature algorithm sazare accepts \
                 (a symmetric key, an unsupported curve, or an `alg` outside the key's type)",
            );
            return Err((StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response());
        }
        (key, algs)
    } else if let Some(ref secret) = jwt_settings.secret {
        (DecodingKey::from_secret(secret.as_bytes()), vec![Algorithm::HS256])
    } else if let Some(ref key_file) = jwt_settings.public_key_file {
        public_key(key_file).map_err(|e| {
            let outcome = OperationOutcome::storage_error(e);
            (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(outcome)).into_response()
        })?
    } else {
        let outcome = OperationOutcome::storage_error(
            "JWT is configured but no secret, public_key_file, or jwk_url is set",
        );
        return Err((StatusCode::INTERNAL_SERVER_ERROR, axum::Json(outcome)).into_response());
    };

    // Build validation
    // The token's `alg` must be one of these (`decode` refuses others).
    let mut validation = Validation::new(algorithms[0]);
    validation.algorithms = algorithms;
    // A token not yet valid (`nbf` in the future) is refused too; both with
    // the leeway stated, not the library's default left implicit.
    validation.validate_nbf = true;
    validation.leeway = JWT_LEEWAY_SECS;

    // `iss` and `aud`, when set, are required, not only checked when there:
    // the library compares a claim a token carries and passes one it
    // leaves out, so a token without `aud` (issued for no service in
    // particular, or for another by an IdP that leaves it out) was accepted.
    let mut required = vec!["exp"];
    if let Some(ref issuer) = jwt_settings.issuer {
        validation.set_issuer(&[issuer]);
        required.push("iss");
    }

    if let Some(ref audience) = jwt_settings.audience {
        validation.set_audience(&[audience]);
        required.push("aud");
    } else {
        validation.validate_aud = false;
    }
    validation.set_required_spec_claims(&required);

    let token_data: TokenData<JwtClaims> =
        jsonwebtoken::decode(token, &decoding_key, &validation).map_err(|e| {
            let outcome =
                OperationOutcome::unauthorized(format!("Invalid JWT: {}", e));
            (StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response()
        })?;

    let user_id = token_data
        .claims
        .sub
        .unwrap_or_else(|| "anonymous".to_string());

    let scopes: Vec<String> = token_data
        .claims
        .scope
        .map(|s| s.split_whitespace().map(String::from).collect())
        .unwrap_or_default();

    let mut auth_user = AuthUser::with_scopes(user_id, AuthType::Jwt, scopes);
    auth_user.patient_id = token_data.claims.patient;
    Ok(auth_user)
}

/// The header of a signed JWT (three parts: a JWE's five, or anything else,
/// is not one), read once. A header naming critical extensions (`crit`) is
/// refused: RFC 7515 §4.1.11 says a recipient that doesn't understand one
/// MUST refuse the token, and sazare understands none (the library ignores
/// the header). Keys a header carries (`jwk`, `jku`, `x5u`, `x5c`) are never
/// used: the key is the configured one.
#[allow(clippy::result_large_err)]
fn jwt_header(token: &str) -> Result<jsonwebtoken::Header, Response> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let refuse = |why: String| {
        let outcome = OperationOutcome::unauthorized(why);
        (StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response()
    };
    if token.split('.').count() != 3 {
        return Err(refuse("Not a signed JWT (three parts separated by '.')".to_string()));
    }
    let raw: Option<serde_json::Value> = token
        .split('.')
        .next()
        .and_then(|h| URL_SAFE_NO_PAD.decode(h).ok())
        .and_then(|b| serde_json::from_slice(&b).ok());
    if raw.as_ref().is_some_and(|h| h.get("crit").is_some()) {
        return Err(refuse(
            "The token's header names critical extensions (crit), which sazare doesn't understand (RFC 7515 §4.1.11)"
                .to_string(),
        ));
    }
    jsonwebtoken::decode_header(token).map_err(|e| refuse(format!("Invalid JWT header: {e}")))
}

/// Whether a request carrying Basic credentials may be another page's doing,
/// judged from what the browser says and a page can't change:
/// - `Sec-Fetch-Site: same-origin` (the dashboard) or `none` (typed by the
///   user): not.
/// - any other `Sec-Fetch-Site` (`cross-site`, `same-site` — another port of
///   the host, another subdomain): it is, except a top-level navigation (a
///   link to the dashboard from elsewhere: `GET`, `Sec-Fetch-Mode: navigate`,
///   `Sec-Fetch-Dest: document`) to a page a link opens (`/`, `/ui/…`,
///   `$browse`), which shows the answer to the user, not to the page. Not to
///   the API: a page could send the browser to `/$export` again and again,
///   each a synchronous export of everything (nothing leaks, but the load). A WebSocket is `Sec-Fetch-Mode: websocket`, a form or
///   `no-cors` fetch `navigate` into a frame or `no-cors`: all refused.
/// - no `Sec-Fetch-Site` (no browser, or one too old to send it): an
///   `Origin`, which a browser sends on a WebSocket and on every
///   cross-origin write, must name this server's host (`Host`).
fn basic_auth_from_another_page(request: &Request) -> bool {
    let h = request.headers();
    let get = |name: &str| h.get(name).and_then(|v| v.to_str().ok());
    match get("sec-fetch-site") {
        Some("same-origin") | Some("none") => false,
        Some(_) => {
            let path = request.uri().path();
            let link_target = path == "/" || path == "/ui" || path.starts_with("/ui/") || path.starts_with("/$browse/");
            !(*request.method() == Method::GET
                && link_target
                && get("sec-fetch-mode") == Some("navigate")
                && get("sec-fetch-dest") == Some("document"))
        }
        None => match get("origin") {
            None => false,
            Some(origin) => !origin_is_host(origin, get("host")),
        },
    }
}

/// Whether `origin` (`scheme://host[:port]`) names `host` (the `Host`
/// header), a default port written or not.
fn origin_is_host(origin: &str, host: Option<&str>) -> bool {
    let Some(host) = host else { return false };
    let Some((scheme, rest)) = origin.split_once("://") else { return false };
    let default = match scheme {
        "http" => ":80",
        "https" => ":443",
        _ => return false,
    };
    let norm = |s: &str| s.strip_suffix(default).unwrap_or(s).to_ascii_lowercase();
    norm(rest) == norm(host)
}

/// Authenticate using Basic authentication
#[allow(clippy::result_large_err)]
async fn authenticate_basic(config: &ServerConfig, auth_header: &str) -> Result<AuthUser, Response> {
    let credentials = auth_header.trim_start_matches("Basic ").trim();

    // Decode base64 credentials
    let decoded = STANDARD.decode(credentials).map_err(|_| {
        let outcome = OperationOutcome::unauthorized("Invalid Base64 encoding in Basic auth");
        (StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response()
    })?;

    let credentials_str = String::from_utf8(decoded).map_err(|_| {
        let outcome = OperationOutcome::unauthorized("Invalid UTF-8 in Basic auth credentials");
        (StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response()
    })?;

    // Split username:password
    let parts: Vec<&str> = credentials_str.splitn(2, ':').collect();
    if parts.len() != 2 {
        let outcome =
            OperationOutcome::unauthorized("Invalid Basic auth format. Expected 'username:password'");
        return Err((StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response());
    }

    let (username, password) = (parts[0], parts[1]);

    // Validate credentials
    for user in &config.auth.basic_auth {
        if user.username != username {
            continue;
        }
        let ok = match (&user.password, &user.password_hash) {
            (_, Some(hash)) => credentials::verify_password_async(username, password, hash).await,
            (Some(plain), None) => ct_eq(plain, password),
            (None, None) => false,
        };
        if ok {
            return Ok(AuthUser::new(username.to_string(), AuthType::BasicAuth));
        }
    }

    let outcome = OperationOutcome::unauthorized("Invalid username or password");
    Err((StatusCode::UNAUTHORIZED, axum::Json(outcome)).into_response())
}

/// Hashed credentials: Argon2id for passwords, SHA-256 for API keys.
pub mod credentials {
    use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
    use argon2::Argon2;
    use sha2::{Digest, Sha256};
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    pub fn sha256_hex(s: &str) -> String {
        Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// An Argon2id hash (PHC string) of `password`, for `password_hash`.
    pub fn hash_password(password: &str) -> Result<String, String> {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|e| e.to_string())
    }

    /// Whether `hash` is a well-formed Argon2 PHC string (checked at startup, so
    /// a truncated hash fails there rather than at every login).
    pub fn is_argon2_hash(hash: &str) -> bool {
        PasswordHash::new(hash).is_ok_and(|h| {
            h.algorithm.as_str().starts_with("argon2") && h.salt.is_some() && h.hash.is_some_and(|o| o.len() >= 16)
        })
    }

    /// Argon2 verifications running at once. Each takes tens of milliseconds of
    /// CPU and ~19 MB of memory; unbounded, a burst of bad logins could
    /// exhaust both.
    const MAX_CONCURRENT_VERIFY: usize = 4;

    /// [`verify_password`] off the async worker threads (Argon2 is CPU-bound on
    /// purpose), at most [`MAX_CONCURRENT_VERIFY`] at a time.
    /// A place among the Argon2 verifications that may run at once: held
    /// while one runs, by whatever checks a password (a Basic login here, a
    /// login at the authorization server's page). One bound for all of them,
    /// since it is one machine's CPU and memory they would exhaust.
    pub async fn verify_slot() -> Option<tokio::sync::SemaphorePermit<'static>> {
        static SLOTS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
        SLOTS.get_or_init(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_VERIFY)).acquire().await.ok()
    }

    /// How many verifications may run at once.
    pub const fn verify_slots() -> usize {
        MAX_CONCURRENT_VERIFY
    }

    pub async fn verify_password_async(user: &str, password: &str, hash: &str) -> bool {
        let (user, password, hash) = (user.to_string(), password.to_string(), hash.to_string());
        if remembered(&user, &password, &hash) {
            return true;
        }
        let Some(_slot) = verify_slot().await else {
            return false;
        };
        tokio::task::spawn_blocking(move || verify_password(&user, &password, &hash))
            .await
            .unwrap_or(false)
    }

    fn cache_key(user: &str, password: &str, hash: &str) -> (String, String) {
        (user.to_string(), sha256_hex(&format!("{hash}\0{password}")))
    }

    fn remembered(user: &str, password: &str, hash: &str) -> bool {
        let c = cache().lock().unwrap_or_else(|e| e.into_inner());
        c.get(&cache_key(user, password, hash)).is_some_and(|t| t.elapsed() < REMEMBER)
    }

    /// A new random API key (256 bits, hex).
    pub fn new_api_key() -> String {
        use argon2::password_hash::rand_core::RngCore;
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// How long a successful password check is remembered: Argon2 is slow on
    /// purpose (tens of ms), and Basic auth sends the password with every
    /// request.
    const REMEMBER: Duration = Duration::from_secs(300);

    fn cache() -> &'static Mutex<HashMap<(String, String), Instant>> {
        static C: OnceLock<Mutex<HashMap<(String, String), Instant>>> = OnceLock::new();
        C.get_or_init(Default::default)
    }

    /// Check `password` against an Argon2 `hash`. Successful checks are cached
    /// (keyed by user and a SHA-256 of hash+password, never the password) for
    /// [`REMEMBER`]; failures are not.
    pub fn verify_password(user: &str, password: &str, hash: &str) -> bool {
        let key = cache_key(user, password, hash);
        if remembered(user, password, hash) {
            return true;
        }
        let ok = PasswordHash::new(hash)
            .map(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
            .unwrap_or(false);
        if ok {
            let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
            if c.len() > 1000 {
                c.retain(|_, t| t.elapsed() < REMEMBER);
            }
            c.insert(key, Instant::now());
        }
        ok
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn password_hash_round_trip() {
            let h = hash_password("correct horse").unwrap();
            assert!(is_argon2_hash(&h));
            assert!(!is_argon2_hash("$argon2id$garbage"));
            assert!(!is_argon2_hash("$argon2id$v=19$broken"));
            assert!(!is_argon2_hash("$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ"));
            assert!(h.starts_with("$argon2id$"));
            assert!(verify_password("u", "correct horse", &h));
            assert!(verify_password("u", "correct horse", &h)); // cached
            assert!(!verify_password("u", "wrong", &h));
            assert!(!verify_password("u", "correct horse", "not a hash"));
        }

        #[tokio::test]
        async fn async_verification_is_off_thread_and_correct() {
            let h = hash_password("another password").unwrap();
            // Many concurrent bad attempts: all refused, none blocks the runtime.
            let bad: Vec<_> = (0..8).map(|i| {
                let h = h.clone();
                tokio::spawn(async move { verify_password_async("v", &format!("wrong{i}"), &h).await })
            }).collect();
            for t in bad {
                assert!(!t.await.unwrap());
            }
            assert!(verify_password_async("v", "another password", &h).await);
        }

        #[test]
        fn api_key_digest() {
            let k = new_api_key();
            assert_eq!(k.len(), 64);
            assert_eq!(sha256_hex("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        }
    }
}

/// Per-address failed-login counter: `MAX_FAILURES` failures within `WINDOW`
/// lock the address out until the window ends. In memory, per process.
///
/// Loopback is never locked: behind a reverse proxy every request comes from
/// 127.0.0.1, and locking it would lock out every user (rate-limit at the
/// proxy instead). Failures are still audit-logged.
pub(crate) mod failed_logins {
    use std::collections::HashMap;
    use std::net::IpAddr;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    pub const MAX_FAILURES: u32 = 10;
    pub const WINDOW: Duration = Duration::from_secs(60);

    fn table() -> &'static Mutex<HashMap<IpAddr, (u32, Instant)>> {
        static T: OnceLock<Mutex<HashMap<IpAddr, (u32, Instant)>>> = OnceLock::new();
        T.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub fn record(ip: IpAddr) {
        if ip.is_loopback() {
            return;
        }
        let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        // Keep the table bounded: drop expired windows when it grows.
        if t.len() > 10_000 {
            t.retain(|_, (_, start)| now.duration_since(*start) < WINDOW);
        }
        let e = t.entry(ip).or_insert((0, now));
        if now.duration_since(e.1) >= WINDOW {
            *e = (0, now);
        }
        e.0 += 1;
    }

    pub fn is_locked(ip: IpAddr) -> bool {
        let t = table().lock().unwrap_or_else(|e| e.into_inner());
        t.get(&ip)
            .is_some_and(|(n, start)| *n >= MAX_FAILURES && start.elapsed() < WINDOW)
    }
}

/// Operators: API keys and Basic users (configured by the operator), or a JWT
/// with a system-level write scope on all resources (`system/*.write`,
/// `system/*.*`, `system/*.cud`, `system/*.cruds`).
pub fn is_admin(user: &AuthUser) -> bool {
    match user.auth_type {
        AuthType::ApiKey | AuthType::BasicAuth => true,
        AuthType::Jwt => has_system_scope(&user.scopes, "cud"),
    }
}

/// What a grant from `patient/` scopes can't do, decided by the request's
/// type and permission alone — before any resource is looked up, so the
/// answer doesn't depend on whether one exists (it would tell which ids do):
/// - without a patient in the token, nothing;
/// - write a type outside the patient compartment (Practitioner, …): read
///   for reference resolution, never changed;
/// - write a Subscription: it fires for every patient's data.
pub fn patient_scope_may(user: &AuthUser, compartment: &sazare_core::compartment::CompartmentDef, resource_type: &str, perm: char) -> Result<(), String> {
    if !user.compartment_restricted(resource_type, perm) {
        return Ok(());
    }
    if user.patient_id.is_none() {
        return Err("Patient-scoped token without patient context".to_string());
    }
    let write = matches!(perm, 'c' | 'u' | 'd');
    if resource_type == "Subscription" && write {
        return Err("Patient-scoped tokens may not create or change Subscriptions".to_string());
    }
    if write && !compartment.is_in_compartment(resource_type) {
        return Err(format!(
            "Patient-scoped access may not change {resource_type} resources (outside the patient compartment)"
        ));
    }
    Ok(())
}

/// The resource type and SMART permission (c, r, u, d, s) a request needs.
/// `None` for paths that are not resource interactions (authorized elsewhere).
fn extract_resource_action(method: &Method, path: &str) -> Option<(String, char)> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let first = *segments.first()?;

    // Skip non-resource paths. The Bulk Data operation endpoints ($export and
    // its async status/file/cancel paths) are gated by token presence + system
    // scope at the operation level, not by per-resource CRUD scope.
    if matches!(
        first,
        "health"
            | "metadata"
            | "$export"
            | "$export-status"
            | "$export-file"
            | "$import"
            | "$status"
            | ".well-known"
            | "apps"
            | "$apps"
            // Token introspection: its caller is let in by the handler, by
            // the scope `introspect` or an operator's credentials.
            | "introspect"
    ) {
        return None;
    }
    // Operation-level bulk export on a resource type: exactly the routes there
    // are (GET Patient/$export, GET Group/{id}/$export; `export_routes_match`
    // checks them against the router). Not any path ending in $export: GET or
    // DELETE Observation/$export is a read or delete of the resource with
    // that id, scope-checked like any other.
    if is_type_level_export(method, path) {
        return None;
    }
    // The WebSocket channel delivers Subscription notifications.
    if first == "ws" {
        return Some(("Subscription".to_string(), 'r'));
    }

    let second = segments.get(1).copied();
    let last = segments.last().copied().unwrap_or("");
    let perm = match *method {
        Method::GET | Method::HEAD => match (segments.len(), second) {
            (1, _) | (2, Some("_history")) | (2, Some("_search")) => 's',
            _ => 'r',
        },
        Method::POST => {
            if second == Some("_search") {
                's'
            } else if matches!(last, "$validate" | "$everything") {
                'r'
            } else {
                'c'
            }
        }
        Method::PUT | Method::PATCH => 'u',
        Method::DELETE => 'd',
        _ => return None,
    };
    Some((first.to_string(), perm))
}

/// The bulk export routes under a resource type, authorized by the operation
/// (token and system scope) instead of per-resource scopes.
pub(crate) const TYPE_LEVEL_EXPORT_ROUTES: [&str; 2] = ["/Patient/$export", "/Group/{id}/$export"];

/// Matched on the path as written, empty segments too: `/Patient//$export` or
/// `/Patient/$export/` is not the route (the router finds nothing there
/// today; a layer that tidied paths later must not make them exempt).
fn is_type_level_export(method: &Method, path: &str) -> bool {
    let segments: Vec<&str> = path.split('/').collect();
    *method == Method::GET
        && TYPE_LEVEL_EXPORT_ROUTES.iter().any(|route| {
            let pattern: Vec<&str> = route.split('/').collect();
            pattern.len() == segments.len()
                && pattern.iter().zip(&segments).all(|(p, s)| if p.starts_with('{') { !s.is_empty() } else { p == s })
        })
}

/// Constant-time byte comparison for secrets, to avoid leaking how many leading
/// bytes of an API key / password matched via response timing. (Length is not
/// hidden, which is acceptable for these credentials.)
fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    /// The authorization server reads a scope as this file does: what it
    /// may grant (`sazare_authz::scopes`) is judged on the same reading the
    /// token is then held to. Every scope made of these parts, well formed
    /// or not.
    #[test]
    fn the_authorization_server_reads_a_scope_as_the_resource_server_does() {
        let contexts = ["patient", "user", "system", "Patient", "launch", ""];
        let types = ["*", "Observation", "Condition", "", "observation"];
        let actions = ["read", "write", "*", "c", "r", "s", "rs", "cruds", "cud", "sr", "rr", "x", "", "Read", "crudsx", "ds"];
        let queries = ["", "?category=a", "?category=a&status=final", "?", "?a=b?c=d"];
        let (mut read, mut not) = (0, 0);
        for context in contexts {
            for resource_type in types {
                for action in actions {
                    for query in queries {
                        for scope in [
                            format!("{context}/{resource_type}.{action}{query}"),
                            format!("{context}/{resource_type}{query}"),
                            format!("{context}.{action}{query}"),
                            format!("{context}/{resource_type}.{action}.{action}{query}"),
                        ] {
                            let here = super::parse_scope(&scope).map(|s| {
                                let context = match s.context {
                                    super::Context::Patient => "patient",
                                    super::Context::User => "user",
                                    super::Context::System => "system",
                                };
                                (context, s.resource_type, s.perms, s.query)
                            });
                            let there = sazare_authz::scopes::parse(&scope).map(|s| {
                                let context = match s.context {
                                    sazare_authz::scopes::Context::Patient => "patient",
                                    sazare_authz::scopes::Context::User => "user",
                                    sazare_authz::scopes::Context::System => "system",
                                };
                                (context, s.resource_type, s.perms, s.query)
                            });
                            assert_eq!(here, there, "`{scope}`");
                            if here.is_some() { read += 1 } else { not += 1 }
                        }
                    }
                }
            }
        }
        assert!(read > 200 && not > 2000, "{read} read, {not} not");
        for scope in ["openid", "launch/patient", "fhirUser", "offline_access", "patient/Observation.rs ", " patient/Observation.rs"] {
            assert_eq!(super::parse_scope(scope).is_some(), sazare_authz::scopes::parse(scope).is_some(), "`{scope}`");
        }
    }

    /// A link followed from another site opens the dashboard's pages (`/`,
    /// `/ui/…` when served, `$browse`), and nothing else: the API answers it
    /// 403 (the integration test checks `/` and `$browse` on a server; `/ui`
    /// is served only with SAZARE_UI_DIR, so it is checked here).
    #[test]
    fn a_link_from_another_site_opens_only_the_dashboards_pages() {
        let nav = |path: &str| {
            let req = axum::http::Request::get(path)
                .header("sec-fetch-site", "cross-site")
                .header("sec-fetch-mode", "navigate")
                .header("sec-fetch-dest", "document")
                .body(Body::empty())
                .unwrap();
            basic_auth_from_another_page(&req)
        };
        for page in ["/", "/ui", "/ui/", "/ui/index.html", "/$browse/Patient"] {
            assert!(!nav(page), "{page}");
        }
        for api in ["/Patient", "/$export", "/$status", "/metrics", "/uix", "/$browse", "/ws"] {
            assert!(nav(api), "{api}");
        }
    }

    #[test]
    fn origin_is_host_with_or_without_the_default_port() {
        use super::origin_is_host as same;
        assert!(same("http://localhost:8080", Some("localhost:8080")));
        assert!(same("https://Fhir.Example", Some("fhir.example:443")));
        assert!(same("http://fhir.example:80", Some("fhir.example")));
        assert!(!same("http://fhir.example:8080", Some("fhir.example")));
        assert!(!same("http://evil.example", Some("fhir.example")));
        assert!(!same("null", Some("fhir.example")));
        assert!(!same("http://fhir.example", None));
    }

    use super::*;

    #[test]
    fn test_failed_logins_lock_after_limit_but_never_loopback() {
        let ip: std::net::IpAddr = "203.0.113.77".parse().unwrap();
        for _ in 0..failed_logins::MAX_FAILURES - 1 {
            failed_logins::record(ip);
        }
        assert!(!failed_logins::is_locked(ip));
        failed_logins::record(ip);
        assert!(failed_logins::is_locked(ip));

        let lo: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        for _ in 0..failed_logins::MAX_FAILURES * 2 {
            failed_logins::record(lo);
        }
        assert!(!failed_logins::is_locked(lo));
    }
    use crate::config::{ApiKey, AuthSettings, BasicAuthUser, JwtSettings};

    fn test_config() -> ServerConfig {
        ServerConfig {
            auth: AuthSettings {
                enabled: true,
                api_keys: vec![ApiKey {
                    name: "test-client".to_string(),
                    key: Some("test-api-key-12345".to_string()),
                    key_sha256: None,
                }],
                basic_auth: vec![BasicAuthUser {
                    username: "admin".to_string(),
                    password: Some("admin123".to_string()),
                    password_hash: None,
                }],
                jwt: None,
                smart: None,
            },
            ..ServerConfig::default()
        }
    }

    fn test_config_with_jwt() -> ServerConfig {
        let mut config = test_config();
        config.auth.jwt = Some(JwtSettings {
            issuer: Some("test-issuer".to_string()),
            audience: Some("test-audience".to_string()),
            secret: Some("super-secret-key-for-testing-only-1234567890".to_string()),
            public_key_file: None,
            jwk_url: None,
        });
        config
    }

    /// Build a minimal AppState for auth tests (temp dir for SQLite)
    fn test_app_state(config: ServerConfig) -> Arc<AppState> {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.sqlite");
        let idx_path = dir.path().join("idx.sqlite");
        let audit_path = dir.path().join("audit.sqlite");
        Arc::new(AppState {
            store: sazare_store::SqliteStore::open(&db_path).unwrap(),
            index: tokio::sync::Mutex::new(
                sazare_store::SearchIndex::open(&idx_path).unwrap(),
            ),
            index_readers: crate::Readers::new(sazare_store::IndexReaders::open(&idx_path, 1).unwrap()),
        index_file: std::sync::RwLock::new(std::path::PathBuf::from(&idx_path)),
        write_gate: Default::default(),
        detached: Default::default(),
        rebuild: Default::default(),
            audit: Arc::new(tokio::sync::Mutex::new(
                sazare_store::AuditLog::open(&audit_path).unwrap(),
            )),
            config,
            profile_registry: sazare_core::validation::ProfileRegistry::new(),
            terminology_registry: sazare_core::validation::TerminologyRegistry::new(),
            search_param_registry: sazare_core::SearchParamRegistry::new(),
            compartment_def: sazare_core::CompartmentDef::patient_compartment(),
            jwk_cache: RwLock::new(JwkCache::new()),
            app_names: Vec::new(),
            ws_registry: Arc::new(crate::websocket::WsRegistry::new()),
            webhook: Arc::new(crate::webhook::WebhookManager::new(Default::default())),
            export_jobs: Arc::new(crate::bulk_export::ExportJobs::new()),
            seen_jti: Default::default(),
            authorization: Default::default(),
        resource_locks: Default::default(),
        unindexed: Default::default(),
        })
    }

    #[tokio::test]
    async fn test_authenticate_bearer_valid() {
        let state = test_app_state(test_config());
        let result = authenticate_bearer(&state, "Bearer test-api-key-12345").await;
        assert!(result.is_ok());
        let auth_user = result.unwrap();
        assert_eq!(auth_user.user_id, "test-client");
        assert_eq!(auth_user.auth_type, AuthType::ApiKey);
    }

    #[tokio::test]
    async fn test_authenticate_bearer_invalid() {
        let state = test_app_state(test_config());
        let result = authenticate_bearer(&state, "Bearer invalid-key").await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_authenticate_basic_valid() {
        let config = test_config();
        let credentials = STANDARD.encode("admin:admin123");
        let result = authenticate_basic(&config, &format!("Basic {}", credentials)).await;
        assert!(result.is_ok());
        let auth_user = result.unwrap();
        assert_eq!(auth_user.user_id, "admin");
        assert_eq!(auth_user.auth_type, AuthType::BasicAuth);
    }

    #[tokio::test]
    async fn test_authenticate_basic_invalid() {
        let config = test_config();
        let credentials = STANDARD.encode("admin:wrongpass");
        let result = authenticate_basic(&config, &format!("Basic {}", credentials)).await;
        assert!(result.is_err());
    }

    // --- JWT tests ---

    fn create_test_jwt(sub: &str, scope: &str, issuer: &str, audience: &str) -> String {
        use jsonwebtoken::{encode, EncodingKey, Header};

        let claims = serde_json::json!({
            "sub": sub,
            "scope": scope,
            "iss": issuer,
            "aud": audience,
            "exp": chrono::Utc::now().timestamp() as u64 + 3600,
            "iat": chrono::Utc::now().timestamp() as u64,
        });

        encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(
                "super-secret-key-for-testing-only-1234567890".as_bytes(),
            ),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn test_jwt_authentication_valid() {
        let state = test_app_state(test_config_with_jwt());
        let token = create_test_jwt(
            "user-1",
            "user/Patient.read user/Observation.read",
            "test-issuer",
            "test-audience",
        );
        let result = authenticate_bearer(&state, &format!("Bearer {}", token)).await;
        assert!(result.is_ok());
        let auth_user = result.unwrap();
        assert_eq!(auth_user.user_id, "user-1");
        assert_eq!(auth_user.auth_type, AuthType::Jwt);
        assert_eq!(auth_user.scopes, vec!["user/Patient.read", "user/Observation.read"]);
    }

    #[tokio::test]
    async fn test_jwt_authentication_invalid_token() {
        let state = test_app_state(test_config_with_jwt());
        let result = authenticate_bearer(&state, "Bearer not-a-valid-jwt").await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_jwt_authentication_wrong_issuer() {
        let state = test_app_state(test_config_with_jwt());
        let token = create_test_jwt("user-1", "user/Patient.read", "wrong-issuer", "test-audience");
        let result = authenticate_bearer(&state, &format!("Bearer {}", token)).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_jwt_authentication_wrong_audience() {
        let state = test_app_state(test_config_with_jwt());
        let token = create_test_jwt("user-1", "user/Patient.read", "test-issuer", "wrong-audience");
        let result = authenticate_bearer(&state, &format!("Bearer {}", token)).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_api_key_takes_priority_over_jwt() {
        let state = test_app_state(test_config_with_jwt());
        let result = authenticate_bearer(&state, "Bearer test-api-key-12345").await;
        assert!(result.is_ok());
        let auth_user = result.unwrap();
        assert_eq!(auth_user.auth_type, AuthType::ApiKey);
    }

    // --- Scope tests ---

    fn sc(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_scope_v1_forms() {
        let s = sc(&["user/Patient.read"]);
        assert_eq!(scope_grant(&s, "Patient", 'r'), Some(Grant::Full));
        assert_eq!(scope_grant(&s, "Patient", 's'), Some(Grant::Full));
        assert_eq!(scope_grant(&s, "Patient", 'c'), None);
        assert_eq!(scope_grant(&s, "Observation", 'r'), None);
        let s = sc(&["user/*.write"]);
        for p in ['c', 'u', 'd'] {
            assert_eq!(scope_grant(&s, "Observation", p), Some(Grant::Full));
        }
        assert_eq!(scope_grant(&s, "Observation", 'r'), None);
        let s = sc(&["system/*.*"]);
        for p in "cruds".chars() {
            assert_eq!(scope_grant(&s, "Anything", p), Some(Grant::Full));
        }
        assert_eq!(scope_grant(&[], "Patient", 'r'), None);
    }

    #[test]
    fn test_scope_v2_forms() {
        let s = sc(&["patient/Observation.rs"]);
        assert_eq!(scope_grant(&s, "Observation", 'r'), Some(Grant::Patient));
        assert_eq!(scope_grant(&s, "Observation", 's'), Some(Grant::Patient));
        assert_eq!(scope_grant(&s, "Observation", 'c'), None);
        let s = sc(&["user/Patient.cruds"]);
        assert_eq!(scope_grant(&s, "Patient", 'd'), Some(Grant::Full));
        // Out of order, unknown letters, granular (query) scopes grant nothing.
        assert_eq!(scope_grant(&sc(&["user/Patient.sr"]), "Patient", 'r'), None);
        assert_eq!(scope_grant(&sc(&["user/Patient.rx"]), "Patient", 'r'), None);
        assert_eq!(scope_grant(&sc(&["user/Observation.rs?category=laboratory"]), "Observation", 'r'), None);
        assert_eq!(scope_grant(&sc(&["admin/*.*"]), "Patient", 'r'), None);
    }

    #[test]
    fn test_system_scope_and_admin() {
        assert!(has_system_scope(&sc(&["system/*.read"]), "r"));
        assert!(!has_system_scope(&sc(&["user/*.read"]), "r"));
        assert!(!has_system_scope(&sc(&["system/Patient.read"]), "r"));
        let jwt = |s: &[&str]| AuthUser::with_scopes("t".into(), AuthType::Jwt, sc(s));
        assert!(is_admin(&jwt(&["system/*.write"])));
        assert!(is_admin(&jwt(&["system/*.cruds"])));
        assert!(is_admin(&jwt(&["system/*.cud"])));
        assert!(!is_admin(&jwt(&["user/*.write"])));
        assert!(!is_admin(&jwt(&["system/*.read"])));
    }

    #[test]
    fn test_compartment_restriction_is_per_type_and_permission() {
        let u = AuthUser::with_scopes(
            "t".into(),
            AuthType::Jwt,
            sc(&["patient/Observation.rs", "user/Practitioner.rs"]),
        );
        assert!(u.compartment_restricted("Observation", 'r'));
        assert!(!u.compartment_restricted("Practitioner", 'r'));
        // A type no scope covers stays restricted.
        assert!(u.compartment_restricted("Encounter", 'r'));
        let u = AuthUser::with_scopes("t".into(), AuthType::Jwt, sc(&["patient/*.rs", "user/*.rs"]));
        assert!(!u.compartment_restricted("Observation", 'r'));
        // Mixed per permission on one type: user/ create doesn't lift the
        // patient/ restriction on reading.
        let u = AuthUser::with_scopes(
            "t".into(),
            AuthType::Jwt,
            sc(&["patient/Observation.r", "user/Observation.c"]),
        );
        assert!(u.compartment_restricted("Observation", 'r'));
        assert!(!u.compartment_restricted("Observation", 'c'));
        let u = AuthUser::new("k".into(), AuthType::ApiKey);
        assert!(!u.compartment_restricted("Observation", 'r'));
    }

    // --- extract_resource_action tests ---

    fn act(m: Method, p: &str) -> Option<(String, char)> {
        extract_resource_action(&m, p)
    }

    #[test]
    fn test_extract_resource_action() {
        let pa = |c| Some(("Patient".to_string(), c));
        assert_eq!(act(Method::GET, "/Patient/123"), pa('r'));
        assert_eq!(act(Method::GET, "/Patient/123/_history/2"), pa('r'));
        assert_eq!(act(Method::GET, "/Patient"), pa('s'));
        assert_eq!(act(Method::GET, "/Patient/_history"), pa('s'));
        assert_eq!(act(Method::POST, "/Patient/_search"), pa('s'));
        assert_eq!(act(Method::POST, "/Patient/$validate"), pa('r'));
        assert_eq!(act(Method::POST, "/Patient"), pa('c'));
        assert_eq!(act(Method::PUT, "/Patient/123"), pa('u'));
        assert_eq!(act(Method::PATCH, "/Patient/123"), pa('u'));
        assert_eq!(act(Method::DELETE, "/Patient/123"), pa('d'));
        assert_eq!(act(Method::GET, "/ws"), Some(("Subscription".to_string(), 'r')));
        assert!(act(Method::GET, "/metadata").is_none());
        assert!(act(Method::GET, "/health").is_none());
        // The type-level export routes are the operation's to authorize...
        assert!(act(Method::GET, "/Patient/$export").is_none());
        assert!(act(Method::GET, "/Group/g1/$export").is_none());
        // As written: an extra or trailing slash, or an empty id, isn't the route.
        for odd in ["/Patient//$export", "/Patient/$export/", "//Patient/$export", "/Group//$export", "/Group/g1/$export/"] {
            assert!(act(Method::GET, odd).is_some(), "{odd} exempt");
        }
        // ...and nothing else ending in $export: a resource with that id
        // (writable before 0.18) is read and deleted under its type's scopes.
        let ob = |c| Some(("Observation".to_string(), c));
        assert_eq!(act(Method::GET, "/Observation/$export"), ob('r'));
        assert_eq!(act(Method::DELETE, "/Observation/$export"), ob('d'));
        assert_eq!(act(Method::PUT, "/Observation/$export"), ob('u'));
        assert_eq!(act(Method::DELETE, "/Patient/$export"), pa('d'));
        assert_eq!(act(Method::GET, "/Group/g1/_history/$export"), Some(("Group".to_string(), 'r')));
    }

    // --- is_patient_scoped tests ---

    #[test]
    fn test_is_patient_scoped_true() {
        let user = AuthUser {
            user_id: "test".to_string(),
            auth_type: AuthType::Jwt,
            scopes: vec!["patient/Observation.read".to_string(), "patient/Patient.read".to_string()],
            patient_id: Some("p123".to_string()),
        };
        assert!(user.is_patient_scoped());
    }

    #[test]
    fn test_is_patient_scoped_false_with_user_scope() {
        let user = AuthUser {
            user_id: "test".to_string(),
            auth_type: AuthType::Jwt,
            scopes: vec!["patient/Observation.read".to_string(), "user/Patient.read".to_string()],
            patient_id: Some("p123".to_string()),
        };
        assert!(!user.is_patient_scoped());
    }

    #[test]
    fn test_is_patient_scoped_false_empty_scopes() {
        let user = AuthUser::new("test".to_string(), AuthType::ApiKey);
        assert!(!user.is_patient_scoped());
    }

    #[test]
    fn test_is_patient_scoped_false_system_scope() {
        let user = AuthUser::with_scopes(
            "system".to_string(),
            AuthType::Jwt,
            vec!["system/*.*".to_string()],
        );
        assert!(!user.is_patient_scoped());
    }

    // --- JWT patient claim test ---

    #[tokio::test]
    async fn test_jwt_with_patient_claim() {
        use jsonwebtoken::{encode, EncodingKey, Header};

        let state = test_app_state(test_config_with_jwt());
        let claims = serde_json::json!({
            "sub": "patient-user",
            "scope": "patient/Observation.read patient/Patient.read",
            "iss": "test-issuer",
            "aud": "test-audience",
            "exp": chrono::Utc::now().timestamp() as u64 + 3600,
            "iat": chrono::Utc::now().timestamp() as u64,
            "patient": "p456"
        });

        let token = encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret("super-secret-key-for-testing-only-1234567890".as_bytes()),
        )
        .unwrap();

        let result = authenticate_bearer(&state, &format!("Bearer {}", token)).await;
        assert!(result.is_ok());
        let auth_user = result.unwrap();
        assert_eq!(auth_user.patient_id, Some("p456".to_string()));
        assert!(auth_user.is_patient_scoped());
    }

    #[tokio::test]
    async fn test_jwt_without_patient_claim() {
        let state = test_app_state(test_config_with_jwt());
        let token = create_test_jwt(
            "user-1",
            "user/Patient.read",
            "test-issuer",
            "test-audience",
        );
        let result = authenticate_bearer(&state, &format!("Bearer {}", token)).await;
        assert!(result.is_ok());
        let auth_user = result.unwrap();
        assert_eq!(auth_user.patient_id, None);
        assert!(!auth_user.is_patient_scoped());
    }
}
