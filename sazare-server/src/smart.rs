//! SMART Backend Services token endpoint.
//!
//! `POST /token` implements the OAuth2 client-credentials grant with
//! `private_key_jwt` client authentication (SMART Backend Services). A client
//! presents a JWT assertion signed by its private key; the server verifies it
//! against the client's registered public JWKS and issues a short-lived bearer
//! access token (HS256, signed with the configured `auth.jwt.secret`) that the
//! normal auth middleware then validates.

use std::sync::Arc;

use axum::{
    extract::{ConnectInfo, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Form, Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::{jwk::JwkSet, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::BackendClient;
use crate::AppState;

const JWT_BEARER: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// Maximum accepted lifetime of a client assertion. SMART Backend Services
/// recommends assertions live no longer than ~5 minutes; a far-future `exp`
/// would widen the replay window, so we reject it.
const ASSERTION_MAX_LIFETIME_SECS: u64 = 300;

/// How long past its `exp` an assertion is still taken, for clocks that
/// differ. Stated, not the library's default left implicit: an assertion is
/// remembered for as long as it would be taken, this included.
const ASSERTION_LEEWAY_SECS: u64 = 60;

/// The client assertions taken, so that none is taken twice (its `jti` → when
/// it expires; pruned as they do), and when this server started.
///
/// The memory doesn't outlive the process, so by itself an assertion taken
/// before a restart would be taken again after it, while it is in time. An
/// assertion is taken only if it expires within `ASSERTION_MAX_LIFETIME_SECS`
/// of the moment it is shown, so everything taken before the start expires
/// no later than that long after it: those are refused, whether seen or not,
/// and nothing has to be kept on disk. What it costs: a client whose
/// assertions live less than the maximum is refused until that long after
/// the start, less its assertions' life (one that lives the full five minutes
/// is never refused for this).
pub struct SeenAssertions {
    started: u64,
    seen: std::sync::Mutex<std::collections::HashMap<String, u64>>,
}

impl SeenAssertions {
    /// For a server starting now.
    pub fn starting_now() -> Self {
        Self::started_at(unix_now())
    }

    /// For a server that started at `secs` (seconds since the epoch): a test
    /// says when.
    pub fn started_at(secs: u64) -> Self {
        Self { started: secs, seen: Default::default() }
    }

    /// Take the assertion with this `jti`, expiring at `exp`, at `now`: false
    /// when it was taken before. Remembered while the assertion would still
    /// be taken, which is until its `exp` and the leeway after it (forgotten
    /// at `exp`, an assertion living the full five minutes was taken a
    /// second time during that minute).
    fn take(&self, jti: &str, exp: u64, now: u64) -> bool {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.retain(|_, &mut until| until > now);
        if seen.contains_key(jti) {
            return false;
        }
        seen.insert(jti.to_string(), exp + ASSERTION_LEEWAY_SECS + 1);
        true
    }

    /// The last expiry an assertion taken before the start can have.
    fn could_be_from_before(&self) -> u64 {
        self.started + ASSERTION_MAX_LIFETIME_SECS
    }
}

impl Default for SeenAssertions {
    fn default() -> Self {
        Self::starting_now()
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Signature algorithms a JWK may verify, derived from the *key type* — never
/// from the attacker-controlled JWT header — and narrowed to the key's `alg`
/// when it names one (RFC 7517 §4.4); nothing for a key not meant to verify. This is the defense against
/// algorithm-confusion: an asymmetric key can only ever verify with its own
/// asymmetric algorithm family, so a forged `alg=HS256` token (HMAC'd with the
/// public key bytes) is rejected because HS* is never in this set. One rule
/// for every key sazare verifies with: a client's assertion here, an access
/// token from `auth.jwt.jwk_url` in `auth`.
pub(crate) fn allowed_algorithms(jwk: &jsonwebtoken::jwk::Jwk) -> Vec<Algorithm> {
    use jsonwebtoken::jwk::{KeyOperations, PublicKeyUse};
    // A key published for another use (`use: enc`), or whose `key_ops`
    // leave out `verify`, verifies nothing (RFC 7517 §4.2, §4.3).
    if jwk.common.public_key_use.as_ref().is_some_and(|u| *u != PublicKeyUse::Signature)
        || jwk.common.key_operations.as_ref().is_some_and(|ops| !ops.contains(&KeyOperations::Verify))
    {
        return Vec::new();
    }
    let by_type = algorithms_of_key_type(jwk);
    match jwk.common.key_algorithm {
        None => by_type,
        // `alg` names one algorithm; one outside the key's family (HS256 on an
        // RSA key, an encryption algorithm) leaves nothing.
        Some(named) => named
            .to_string()
            .parse::<Algorithm>()
            .ok()
            .filter(|a| by_type.contains(a))
            .into_iter()
            .collect(),
    }
}

/// What each type of key verifies: the one list `allowed_algorithms` and
/// what `/.well-known/smart-configuration` advertises are both read from.
const RSA_ALGORITHMS: [Algorithm; 6] =
    [Algorithm::RS256, Algorithm::RS384, Algorithm::RS512, Algorithm::PS256, Algorithm::PS384, Algorithm::PS512];
const P256_ALGORITHMS: [Algorithm; 1] = [Algorithm::ES256];
const P384_ALGORITHMS: [Algorithm; 1] = [Algorithm::ES384];
const ED_ALGORITHMS: [Algorithm; 1] = [Algorithm::EdDSA];

/// Every algorithm a client's assertion may be signed with, some key type's.
pub(crate) fn assertion_algorithms() -> Vec<Algorithm> {
    [&RSA_ALGORITHMS[..], &P256_ALGORITHMS, &P384_ALGORITHMS, &ED_ALGORITHMS].concat()
}

/// The token endpoint as configured: `auth.smart.token_endpoint`, else
/// `<auth.jwt.issuer>/token` (a trailing `/` of the issuer dropped). `None`
/// without `auth.smart` (no `/token`) or without either.
fn configured_token_endpoint(config: &crate::config::ServerConfig) -> Option<String> {
    let smart = config.auth.smart.as_ref()?;
    smart.token_endpoint.clone().or_else(|| {
        config
            .auth
            .jwt
            .as_ref()
            .and_then(|j| j.issuer.as_ref())
            .map(|i| format!("{}/token", i.trim_end_matches('/')))
    })
}

/// The URL of this server's token endpoint, the `aud` a client assertion
/// must name: the configured one ([`configured_token_endpoint`]) in the
/// WHATWG URL's normal form (`HTTPS://Fhir.Example:443/token` is
/// `https://fhir.example/token`), the one published. With `auth.smart`, the
/// configuration is refused at start unless this is an absolute http(s) URL
/// with a host and no query, fragment or credentials
/// ([`token_endpoint_problem`]).
pub fn token_endpoint(config: &crate::config::ServerConfig) -> Option<String> {
    let url = configured_token_endpoint(config)?;
    Some(reqwest::Url::parse(&url).map(String::from).unwrap_or(url))
}

/// The `aud` values an assertion may name: the token endpoint, and through
/// 0.32.x also the form configured when it differs (0.32.0 published and
/// compared that form, and clients may have kept it). 0.33.0 accepts only the
/// normal form: an e2e test fails once the version is 0.33, to remove this.
pub(crate) fn token_endpoint_audiences(config: &crate::config::ServerConfig) -> Vec<String> {
    let mut auds: Vec<String> = token_endpoint(config).into_iter().collect();
    if let Some(raw) = configured_token_endpoint(config).filter(|raw| !auds.contains(raw)) {
        auds.push(raw);
    }
    auds
}

/// The form configured, when a verified assertion's `aud` (a string or an
/// array) leaves out the token endpoint's normal form: it was accepted for
/// that form ([`token_endpoint_audiences`]: the normal form first, the form
/// configured second when it differs).
fn accepted_only_as_configured<'a>(audiences: &'a [String], aud: Option<&Value>) -> Option<&'a str> {
    let [normal, configured] = audiences else { return None };
    let names_normal = match aud {
        Some(Value::String(s)) => s == normal,
        Some(Value::Array(v)) => v.iter().any(|x| x.as_str() == Some(normal.as_str())),
        _ => false,
    };
    (!names_normal).then_some(configured.as_str())
}

/// Why the token endpoint (with `auth.smart`) can't be used, if it can't:
/// unknown, holding credentials (discovery, read without any, would show
/// them), not an absolute http(s) URL (an issuer needn't be a URL: `issuer:
/// sazare` made `sazare/token`), written with no host (`http:///token`, read
/// as host `token`), or with a query or fragment (`/token` added to
/// `https://fhir.example/?a=b` lands in the query).
///
/// What the message shows of the URL is allowed, by character, not cleaned
/// of what looks like a secret: a secret can be written in more ways than
/// can be found (a `/` in a password ends the authority; `%40`, a full-width
/// `＠` or a broken `://` hide the `@`). Text from the URL is shown only when
/// every character of it is allowed ([`shown_if_allowed`]): a URL that
/// doesn't parse whole, else by the kind of parse error, in words of our own;
/// one with a query or fragment up to the `?` or `#`, else without it. One
/// that isn't http(s) is named by a well-known scheme; one with credentials
/// not at all; one with no host by its scheme and separators.
pub fn token_endpoint_problem(config: &crate::config::ServerConfig) -> Option<String> {
    config.auth.smart.as_ref()?;
    let Some(url) = configured_token_endpoint(config) else {
        return Some(
            "auth.smart needs its token endpoint's URL, the `aud` a client's assertion must name: \
             set auth.smart.token_endpoint (or auth.jwt.issuer, which gives <issuer>/token)"
                .to_string(),
        );
    };
    let from = if config.auth.smart.as_ref().is_some_and(|s| s.token_endpoint.is_some()) {
        "auth.smart.token_endpoint"
    } else {
        "auth.jwt.issuer + /token"
    };
    let fix = "set auth.smart.token_endpoint to the URL clients reach /token at (e.g. https://fhir.example.org/token)";
    let not_a_url = |what: String| Some(format!("the token endpoint ({from}{what}) is not an absolute http(s) URL: {fix}"));
    let read = read_as_parser(&url);
    match reqwest::Url::parse(&url) {
        Err(e) => match shown_if_allowed(&read, "") {
            Some(shown) => not_a_url(format!(": {shown}")),
            None => not_a_url(format!(", which doesn't parse: {}", parse_error_in_words(e))),
        },
        Ok(u) if !u.username().is_empty() || u.password().is_some() => Some(format!(
            "the token endpoint ({from}) holds credentials, which discovery would show anyone: {fix}"
        )),
        Ok(u) if !matches!(u.scheme(), "http" | "https") => {
            let named = ["ftp", "file", "ws", "wss", "urn", "mailto", "data", "ldap", "ldaps"];
            match named.contains(&u.scheme()) {
                true => not_a_url(format!(", a {}: URL", u.scheme())),
                false => not_a_url(", another scheme's".to_string()),
            }
        }
        // Not reached: the parser refuses an http(s) URL without a host
        // (`empty host`); kept so that none is ever accepted.
        Ok(u) if u.host().is_none() => not_a_url(", with no host".to_string()),
        // Shown as read (tabs and newlines, and spaces or control characters
        // before and after, dropped): the scheme and the `/` and `\` after it
        // only, letters and those two.
        Ok(u) if separators(&read, u.scheme()).len() >= 3 => Some(format!(
            "the token endpoint ({from}) is written `{}:{}…`, three or more `/` or `\\` with no host between: \
             the URL parser reads the path's first part as the host, which can't be told from a `/` too many: {fix}",
            &read[..u.scheme().len()],
            separators(&read, u.scheme())
        )),
        Ok(u) if u.query().is_some() || u.fragment().is_some() => {
            let cut = read.find(['?', '#']).unwrap_or(read.len());
            let named = shown_if_allowed(&read[..cut], ":")
                .map_or(from.to_string(), |shown| format!("{from}: {shown}{}…", read.get(cut..cut + 1).unwrap_or("")));
            Some(format!("the token endpoint ({named}) has a query or fragment: {fix}"))
        }
        Ok(_) => None,
    }
}

/// The token endpoint as the URL parser reads it: spaces and control
/// characters before and after, and tabs and newlines anywhere, dropped.
fn read_as_parser(url: &str) -> String {
    url.trim_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect()
}

/// The `/` and `\` right after `scheme:` in the URL as read. For an http(s)
/// URL the parser skips them all, however many: `//` is how it is written,
/// two others or fewer are fixed up to the host meant (noted:
/// [`token_endpoint_note`]), three or more leave nothing before the path,
/// whose first part becomes the host (refused: [`token_endpoint_problem`]).
fn separators<'a>(read: &'a str, scheme: &str) -> &'a str {
    let after = read.get(scheme.len()..).and_then(|rest| rest.strip_prefix(':')).unwrap_or("");
    &after[..after.find(|c| !matches!(c, '/' | '\\')).unwrap_or(after.len())]
}

/// `text` if every character of it is an ASCII letter or digit, one of
/// `-._~/` or one of `extra`: what can be shown of a URL without showing a
/// secret, a control character or anything that only looks like ASCII.
fn shown_if_allowed<'a>(text: &'a str, extra: &str) -> Option<&'a str> {
    text.chars().all(|c| c.is_ascii_alphanumeric() || "-._~/".contains(c) || extra.contains(c)).then_some(text)
}

/// A token endpoint sazare starts with but will refuse from 0.33.0: an
/// http(s) URL not written `scheme://host/…` (`https:/h`, `https:h`, two
/// separators other than `//`, a `\` anywhere), which the URL parser fixes up
/// to the host meant. Refusing it in 0.32.x would stop a configuration that
/// works; a test fails at 0.33 to make that change.
///
/// Nothing for a token endpoint [`token_endpoint_problem`] refuses: the
/// message shows the URL, which is safe to show only once that has passed (no
/// credentials, query or fragment).
pub fn token_endpoint_note(config: &crate::config::ServerConfig) -> Option<String> {
    if token_endpoint_problem(config).is_some() {
        return None;
    }
    let url = configured_token_endpoint(config)?;
    let u = reqwest::Url::parse(&url).ok()?;
    let read = read_as_parser(&url);
    let fixed_up = separators(&read, u.scheme()) != "//" || read.contains('\\');
    (matches!(u.scheme(), "http" | "https") && fixed_up).then(|| {
        format!(
            "the token endpoint is not written `{}://host/…` (a `:/`, a missing `//` or a `\\`); \
             sazare uses it as the URL parser reads it, {}, and 0.33.0 will refuse it: write it so",
            u.scheme(),
            u.as_str()
        )
    })
}

/// A URL parse error in words of our own: the parser's own text doesn't
/// quote the input today, but nothing promises it never will.
fn parse_error_in_words(e: url::ParseError) -> &'static str {
    use url::ParseError::*;
    match e {
        EmptyHost => "no host",
        IdnaError => "a host that isn't a valid domain name",
        InvalidPort => "a port that isn't a number up to 65535",
        InvalidIpv4Address => "an invalid IPv4 address",
        InvalidIpv6Address => "an invalid IPv6 address",
        InvalidDomainCharacter => "a character a host can't hold",
        RelativeUrlWithoutBase => "no scheme (such as https://)",
        _ => "not a URL",
    }
}

fn algorithms_of_key_type(jwk: &jsonwebtoken::jwk::Jwk) -> Vec<Algorithm> {
    use jsonwebtoken::jwk::{AlgorithmParameters, EllipticCurve};
    match &jwk.algorithm {
        AlgorithmParameters::RSA(_) => RSA_ALGORITHMS.to_vec(),
        AlgorithmParameters::EllipticCurve(ec) => match ec.curve {
            EllipticCurve::P256 => P256_ALGORITHMS.to_vec(),
            EllipticCurve::P384 => P384_ALGORITHMS.to_vec(),
            _ => vec![],
        },
        AlgorithmParameters::OctetKeyPair(_) => ED_ALGORITHMS.to_vec(),
        // Symmetric keys must not appear in a published client JWKS used to
        // verify assertions — refuse rather than enable an HMAC bypass.
        AlgorithmParameters::OctetKey(_) => vec![],
    }
}

#[derive(Deserialize)]
pub struct TokenRequest {
    grant_type: String,
    #[serde(default)]
    client_assertion_type: Option<String>,
    #[serde(default)]
    client_assertion: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Serialize)]
struct AccessTokenClaims<'a> {
    iss: &'a str,
    sub: &'a str,
    scope: &'a str,
    exp: u64,
    iat: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    aud: Option<&'a str>,
}

fn oauth_error(status: StatusCode, error: &str, desc: &str) -> Response {
    (status, Json(json!({"error": error, "error_description": desc}))).into_response()
}

/// Decode a JWT payload without verifying the signature (to read `iss`/`kid`).
fn unverified_payload(jwt: &str) -> Option<Value> {
    let payload = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Fetch a client's public JWKS, preferring the inline value over the URL.
async fn client_jwks(client: &BackendClient) -> Result<JwkSet, String> {
    if let Some(inline) = &client.jwks {
        return serde_json::from_value(inline.clone()).map_err(|e| format!("bad inline jwks: {e}"));
    }
    if let Some(url) = &client.jwks_url {
        // Cached: a key set fetched is used for 5 minutes, a failed fetch is
        // not retried for 10 s — each (even forged) assertion naming a client
        // no longer makes this server fetch its JWKS again.
        type Cached = (std::time::Instant, Result<JwkSet, String>);
        static CACHE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Cached>>> =
            std::sync::LazyLock::new(Default::default);
        if let Some((at, result)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(url) {
            let fresh = match result {
                Ok(_) => at.elapsed() < std::time::Duration::from_secs(300),
                Err(_) => at.elapsed() < std::time::Duration::from_secs(10),
            };
            if fresh {
                return result.clone();
            }
        }
        let fetched = match crate::http_client().get(url).send().await {
            Ok(resp) => resp.json::<JwkSet>().await.map_err(|e| format!("bad jwks json: {e}")),
            Err(e) => Err(format!("jwks fetch failed: {e}")),
        };
        CACHE.lock().unwrap_or_else(|e| e.into_inner()).insert(url.clone(), (std::time::Instant::now(), fetched.clone()));
        return fetched;
    }
    Err("client has no jwks or jwks_url".into())
}

fn now_secs(state: &AppState) -> u64 {
    let _ = state;
    unix_now()
}

/// Grant the requested scopes that are on the client's allowlist. A client
/// without `allowed_scopes` is granted nothing (fail closed): an empty list
/// must not mean "anything, including system/*.*".
fn grant_scopes(requested: &str, client: &BackendClient) -> String {
    requested
        .split_whitespace()
        .filter(|s| client.allowed_scopes.iter().any(|a| a == s))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `POST /token` — SMART Backend Services client-credentials grant.
pub async fn token(
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    State(state): State<Arc<AppState>>,
    Form(req): Form<TokenRequest>,
) -> Response {
    // The same lockout as failed logins: repeated bad client assertions from
    // one address lock it out for a while.
    use crate::auth::failed_logins;
    let ip = addr.ip();
    if failed_logins::is_locked(ip) {
        return oauth_error(StatusCode::TOO_MANY_REQUESTS, "invalid_client", "Too many failed attempts; try again later");
    }
    let response = issue_token(state, req).await;
    if is_failed_attempt(&response) {
        failed_logins::record(ip);
        tracing::warn!("token request from {ip} refused ({})", response.status());
    }
    response
}

/// Whether an answer of `/token` counts towards the lockout: a refusal, but
/// one that says when to come back (`Retry-After`: an assertion from around a
/// restart, whose client did authenticate). Counted, a server's restart
/// would lock out its own clients as they try again.
fn is_failed_attempt(response: &Response) -> bool {
    (response.status() == StatusCode::BAD_REQUEST || response.status() == StatusCode::UNAUTHORIZED)
        && !response.headers().contains_key(axum::http::header::RETRY_AFTER)
}

async fn issue_token(state: Arc<AppState>, req: TokenRequest) -> Response {
    let Some(smart) = state.config.auth.smart.as_ref() else {
        return oauth_error(
            StatusCode::NOT_FOUND,
            "invalid_request",
            "Backend Services token endpoint is not configured",
        );
    };
    let Some(jwt_cfg) = state.config.auth.jwt.as_ref() else {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "No JWT signing secret configured",
        );
    };
    let Some(secret) = jwt_cfg.secret.as_ref() else {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "No JWT signing secret configured",
        );
    };

    if req.grant_type != "client_credentials" {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "Only client_credentials is supported",
        );
    }
    if req.client_assertion_type.as_deref() != Some(JWT_BEARER) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "client_assertion_type must be jwt-bearer",
        );
    }
    let Some(assertion) = req.client_assertion.as_deref() else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "client_assertion is required",
        );
    };

    // Identify the client from the (unverified) assertion `iss`.
    let Some(payload) = unverified_payload(assertion) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "Malformed assertion");
    };
    let client_id = payload.get("iss").and_then(|v| v.as_str()).unwrap_or("");
    let Some(client) = smart.backend_clients.iter().find(|c| c.client_id == client_id) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "Unknown client");
    };

    // Resolve the client's signing key (by kid) from its JWKS.
    let jwks = match client_jwks(client).await {
        Ok(j) => j,
        Err(e) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", &e),
    };
    let header = match jsonwebtoken::decode_header(assertion) {
        Ok(h) => h,
        Err(_) => {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "Bad assertion header")
        }
    };
    // When the header names a `kid`, require an exact match — never silently
    // fall back to an arbitrary key. Only when no `kid` is given do we accept a
    // sole key from the set.
    let jwk = match header.kid.as_ref() {
        Some(kid) => jwks.keys.iter().find(|k| k.common.key_id.as_deref() == Some(kid)),
        None if jwks.keys.len() == 1 => jwks.keys.first(),
        None => None,
    };
    let Some(jwk) = jwk else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "No matching key in JWKS");
    };
    let decoding_key = match DecodingKey::from_jwk(jwk) {
        Ok(k) => k,
        Err(e) => {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", &format!("Bad JWK: {e}"))
        }
    };

    // Verify the assertion: signature, audience (= token endpoint), and expiry.
    // The accepted algorithm is pinned to the JWK's key type — NOT taken from the
    // attacker-supplied `header.alg` — to prevent algorithm-confusion bypass.
    let algs = allowed_algorithms(jwk);
    if algs.is_empty() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "Unsupported client key type for assertion verification",
        );
    }
    if !algs.contains(&header.alg) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "Assertion algorithm does not match the registered client key",
        );
    }
    let mut validation = Validation::new(algs[0]);
    validation.algorithms = algs;
    let audiences = token_endpoint_audiences(&state.config);
    // The assertion's `aud` must be this token endpoint; without a known
    // endpoint an assertion made for any other server would be accepted, so
    // refuse instead of skipping the check.
    if audiences.is_empty() {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "Token endpoint URL unknown: set auth.smart.token_endpoint or auth.jwt.issuer",
        );
    }
    validation.set_audience(&audiences);
    // Required, not only compared when there: an assertion without `aud`
    // (made for no server in particular) was accepted.
    validation.set_required_spec_claims(&["exp", "aud"]);
    validation.validate_nbf = true;
    validation.leeway = ASSERTION_LEEWAY_SECS;
    let assertion_claims = match jsonwebtoken::decode::<Value>(assertion, &decoding_key, &validation) {
        Ok(data) => data.claims,
        Err(e) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client",
                &format!("Assertion verification failed: {e}"),
            )
        }
    };

    // SMART Backend Services: `sub` and `iss` must both equal the client_id.
    if assertion_claims.get("sub").and_then(|v| v.as_str()) != Some(client_id) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "Assertion 'sub' must equal the client_id",
        );
    }

    // Bound the assertion lifetime to limit the replay window.
    let now = now_secs(&state);
    let exp = assertion_claims.get("exp").and_then(|v| v.as_u64()).unwrap_or(0);
    if exp > now + ASSERTION_MAX_LIFETIME_SECS {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "Assertion expiry is too far in the future",
        );
    }

    // One it could have taken before it started (it doesn't remember): refused,
    // with when to come back. See `SeenAssertions`.
    let from_before = state.seen_jti.could_be_from_before();
    if exp <= from_before {
        let wait = from_before - exp + 1;
        let mut response = oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            &format!(
                "This server started less than {ASSERTION_MAX_LIFETIME_SECS} s before this assertion expires, and can't tell \
                 whether it took it before starting: send one that expires later (in {wait} s one made as this was will do)"
            ),
        );
        if let Ok(value) = axum::http::HeaderValue::from_str(&wait.to_string()) {
            response.headers_mut().insert(axum::http::header::RETRY_AFTER, value);
        }
        return response;
    }

    // One-time use: reject a replayed `jti` and record this one until it expires.
    let Some(jti) = assertion_claims.get("jti").and_then(|v| v.as_str()) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "Assertion is missing the required 'jti' claim",
        );
    };
    if !state.seen_jti.take(jti, exp, now) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "Assertion 'jti' has already been used (replay)",
        );
    }

    // Issue the access token.
    let requested_scope = req.scope.as_deref().unwrap_or("system/*.read");
    let granted = grant_scopes(requested_scope, client);
    if granted.is_empty() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "None of the requested scopes are allowed for this client",
        );
    }

    let ttl = smart.token_ttl_secs.unwrap_or(300);
    let iat = now_secs(&state);
    let claims = AccessTokenClaims {
        iss: jwt_cfg.issuer.as_deref().unwrap_or("sazare"),
        sub: client_id,
        scope: &granted,
        iat,
        exp: iat + ttl,
        aud: jwt_cfg.audience.as_deref(),
    };
    let access_token = match jsonwebtoken::encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    ) {
        Ok(t) => t,
        Err(e) => {
            return oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                &format!("Token signing failed: {e}"),
            )
        }
    };

    // A token is issued: if the assertion named the token endpoint only as
    // configured, not in its normal form (accepted through 0.32.x), say which
    // client and what to send instead, so it can change before 0.33.0.
    if let Some(configured) = accepted_only_as_configured(&audiences, assertion_claims.get("aud")) {
        tracing::warn!(
            client_id,
            sent = %configured,
            expected = %audiences[0],
            "client assertion names the token endpoint as configured, not in its normal form; \
             accepted through 0.32.x, refused from 0.33.0: change the client's aud to the normal form"
        );
    }

    Json(json!({
        "access_token": access_token,
        "token_type": "bearer",
        "expires_in": ttl,
        "scope": granted,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {

    /// The warning that names a client still using the form configured:
    /// for `aud` a string or an array, with or without the normal form, and
    /// never when the two forms are one.
    #[test]
    fn an_aud_naming_only_the_form_configured_is_told() {
        use serde_json::json;
        let normal = "https://fhir.example/token";
        let configured = "HTTPS://Fhir.Example/token";
        let both = [normal.to_string(), configured.to_string()];
        let told = |aud| super::accepted_only_as_configured(&both, Some(&aud));
        assert_eq!(told(json!(normal)), None);
        assert_eq!(told(json!(configured)), Some(configured));
        assert_eq!(told(json!([configured, normal])), None);
        assert_eq!(told(json!([configured])), Some(configured));
        assert_eq!(super::accepted_only_as_configured(&both[..1], Some(&json!(configured))), None);
    }

    #[test]
    fn grant_scopes_fails_closed() {
        let mut client = crate::config::BackendClient {
            client_id: "c".into(),
            jwks_url: None,
            jwks: None,
            allowed_scopes: vec![],
        };
        // No allowlist: nothing is granted, not "whatever was asked".
        assert_eq!(grant_scopes("system/*.*", &client), "");
        client.allowed_scopes = vec!["system/*.read".into()];
        assert_eq!(grant_scopes("system/*.read system/*.write", &client), "system/*.read");
    }

    use super::*;
    use jsonwebtoken::jwk::Jwk;

    /// An assertion is remembered for as long as it would be taken: to its
    /// `exp` and through the leeway after it, and no longer.
    #[test]
    fn an_assertion_is_remembered_while_it_would_be_taken() {
        let seen = super::SeenAssertions::started_at(0);
        let (shown, exp) = (1000, 1000 + super::ASSERTION_MAX_LIFETIME_SECS);
        assert!(seen.take("a", exp, shown));
        for now in [shown, shown + 1, exp - 1, exp, exp + 1, exp + super::ASSERTION_LEEWAY_SECS] {
            assert!(!seen.take("a", exp, now), "taken again at {now} (expires {exp})");
            assert!(seen.take(&format!("other-{now}"), exp, now), "another one at {now}");
        }
        // Past the leeway the assertion itself is refused as expired, and the
        // memory lets go of it.
        let after = exp + super::ASSERTION_LEEWAY_SECS + 1;
        assert!(seen.take("b", after + 300, after));
        assert_eq!(seen.seen.lock().unwrap().keys().collect::<Vec<_>>(), ["b"]);
    }

    /// A refusal counts towards the lockout, one that says when to come back
    /// doesn't, and neither does a token.
    #[test]
    fn a_refusal_with_retry_after_is_no_failed_attempt() {
        use axum::http::StatusCode;
        let refusal = super::oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "x");
        assert!(super::is_failed_attempt(&refusal));
        assert!(super::is_failed_attempt(&super::oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "x")));
        let mut come_back = super::oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "x");
        come_back.headers_mut().insert(axum::http::header::RETRY_AFTER, axum::http::HeaderValue::from_static("5"));
        assert!(!super::is_failed_attempt(&come_back));
        assert!(!super::is_failed_attempt(&super::oauth_error(StatusCode::OK, "", "")));
    }

    fn jwk_from(json: serde_json::Value) -> Jwk {
        serde_json::from_value(json).expect("valid jwk")
    }

    #[test]
    fn ec_p256_key_never_allows_hmac() {
        // An EC public key must only ever verify with ES256 — never an HMAC
        // algorithm, which is the algorithm-confusion bypass we defend against.
        let jwk = jwk_from(json!({
            "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": "k1",
            "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU",
            "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"
        }));
        let algs = allowed_algorithms(&jwk);
        assert_eq!(algs, vec![Algorithm::ES256]);
        assert!(!algs.contains(&Algorithm::HS256));
    }

    #[test]
    fn rsa_key_allows_only_rsa_family() {
        let jwk = jwk_from(json!({
            "kty": "RSA", "alg": "RS256", "use": "sig", "kid": "r1",
            "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
            "e": "AQAB"
        }));
        let algs = allowed_algorithms(&jwk);
        assert!(algs.contains(&Algorithm::RS256));
        assert!(!algs.contains(&Algorithm::HS256));
        assert!(!algs.contains(&Algorithm::ES256));
    }

    /// What discovery advertises is exactly what some key type verifies:
    /// the union of `allowed_algorithms` over an RSA, a P-256, a P-384 and an
    /// Ed25519 key (no more, no fewer).
    #[test]
    fn advertised_algorithms_are_those_keys_verify() {
        let keys = [
            json!({"kty": "RSA", "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw", "e": "AQAB"}),
            json!({"kty": "EC", "crv": "P-256", "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU", "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}),
            json!({"kty": "EC", "crv": "P-384", "x": "4cdKzcrecWFdm2-rIAdHDpsWu0PDPsBxP_jkfcHOjma49MN81c7HL9RGtMQl7Vwn", "y": "uVAPJyUDf25FW0w30bFpBEXOtwydNe2BQooAHorStkazhD7ihq0LpFuI-ZyZqdpn"}),
            json!({"kty": "OKP", "crv": "Ed25519", "x": "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"}),
        ];
        let mut verified: Vec<String> = keys.iter().flat_map(|k| allowed_algorithms(&jwk_from(k.clone()))).map(|a| format!("{a:?}")).collect();
        let mut advertised: Vec<String> = assertion_algorithms().iter().map(|a| format!("{a:?}")).collect();
        verified.sort();
        advertised.sort();
        assert_eq!(advertised, verified);
    }

    #[test]
    fn symmetric_key_is_rejected() {
        // A symmetric key in a published client JWKS must never be usable.
        let jwk = jwk_from(json!({
            "kty": "oct", "alg": "HS256", "use": "sig", "kid": "s1",
            "k": "GawgguFyGrWKav7AX4VKUg"
        }));
        assert!(allowed_algorithms(&jwk).is_empty());
    }
}
