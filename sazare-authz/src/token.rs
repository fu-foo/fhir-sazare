//! SMART Backend Services token endpoint.
//!
//! [`BackendServices::token`] answers `POST /token`: it implements the OAuth2 client-credentials grant with
//! `private_key_jwt` client authentication (SMART Backend Services). A client
//! presents a JWT assertion signed by its private key; the server verifies it
//! against the client's registered public JWKS and issues a short-lived bearer
//! access token (HS256, signed with the configured `auth.jwt.secret`) that the
//! resource server's auth middleware then validates.
//!
//! The server hands over what it is configured with ([`BackendServices`]) and
//! keeps what is its own: the route, and the lockout of an address after
//! repeated refusals ([`is_failed_attempt`] says which answers count).


use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::{jwk::JwkSet, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::endpoint::{token_endpoint_audiences, Urls};
use crate::keys::{algorithms_of_key_type, allowed_algorithms};

const JWT_BEARER: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// Maximum accepted lifetime of a client assertion. SMART Backend Services
/// recommends assertions live no longer than ~5 minutes; a far-future `exp`
/// would widen the replay window, so we reject it.
const ASSERTION_MAX_LIFETIME_SECS: u64 = 300;

/// How long past its `exp` an assertion is still taken, for clocks that
/// differ. Stated, not the library's default left implicit: an assertion is
/// remembered for as long as it would be taken, this included.
const ASSERTION_LEEWAY_SECS: u64 = 60;

/// An access token's life when the server names none, and the longest SMART
/// says one should have (backend-services.html: "expires_in ... SHOULD NOT
/// exceed 300").
pub const TOKEN_LIFE_DEFAULT: u64 = 300;
/// The longest life an access token is given: Backend Services tokens "SHALL
/// be short-lived", and one can't be taken back once issued.
pub const TOKEN_LIFE_MAX: u64 = 3600;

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

/// An OAuth error answer (RFC 6749 §5.2): the code and why, as JSON.
pub fn oauth_error(status: StatusCode, error: &str, desc: &str) -> Response {
    (status, Json(json!({"error": error, "error_description": desc}))).into_response()
}

/// Decode a JWT payload without verifying the signature (to read `iss`/`kid`).
fn unverified_payload(jwt: &str) -> Option<Value> {
    let payload = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The one key an assertion with this header is verified with: the key whose
/// `kid` is the header's and whose type goes with the header's `alg` (an RSA
/// key for RS384, a P-384 key for ES384). None, or more than one, and nothing
/// verifies it: so a header with no `kid` verifies with no key, even a
/// client's only one, and of two keys under one `kid` neither is picked.
fn candidate_key<'a>(jwks: &'a JwkSet, header: &Header) -> Result<&'a jsonwebtoken::jwk::Jwk, &'static str> {
    let Some(kid) = header.kid.as_deref() else {
        return Err("The assertion's header has no `kid`: it must name the key that signed it");
    };
    let mut matching = jwks
        .keys
        .iter()
        .filter(|k| k.common.key_id.as_deref() == Some(kid) && algorithms_of_key_type(k).contains(&header.alg));
    match (matching.next(), matching.next()) {
        (Some(key), None) => Ok(key),
        (None, _) => Err("No key of this client's has the assertion's `kid` and a type its `alg` goes with"),
        (Some(_), Some(_)) => Err("More than one key of this client's has the assertion's `kid`: it names none"),
    }
}

/// The longest a key set fetched from a client's URL is used, whatever its
/// response allows: what it was before the response was read.
const JWKS_MAX_LIFE: std::time::Duration = std::time::Duration::from_secs(300);

/// How long a fetch that failed (or didn't give a key set) isn't tried again.
const JWKS_FAILED_LIFE: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a key set may be used, by its response's headers: never longer
/// than the client's `Cache-Control` says (SMART, client-confidential-
/// asymmetric: SHALL NOT), and [`JWKS_MAX_LIFE`] at most.
///
/// `no-store` and `no-cache`: not kept. `max-age=N`: N seconds, less the
/// response's `Age`; the smallest when it is said more than once, and none
/// when it isn't a number (HTTP reads that as stale). Without `max-age`, an
/// `Expires` header also says a time, which isn't worked out: not kept.
/// Nothing said: [`JWKS_MAX_LIFE`]. `s-maxage` is for a cache shared between
/// users, which this isn't.
fn jwks_life(headers: &reqwest::header::HeaderMap) -> std::time::Duration {
    use reqwest::header::{AGE, CACHE_CONTROL, EXPIRES};
    let none = std::time::Duration::ZERO;
    let mut max_age: Option<u64> = None;
    for value in headers.get_all(CACHE_CONTROL) {
        // A value that isn't text can't be read: nothing is taken from it
        // as leave to keep.
        let Ok(value) = value.to_str() else { return none };
        for directive in value.split(',') {
            let (name, argument) = match directive.split_once('=') {
                Some((name, argument)) => (name.trim(), Some(argument.trim().trim_matches('"'))),
                None => (directive.trim(), None),
            };
            match name.to_ascii_lowercase().as_str() {
                "no-store" | "no-cache" => return none,
                "max-age" => {
                    let said = argument.and_then(|a| a.parse::<u64>().ok()).unwrap_or(0);
                    max_age = Some(max_age.map_or(said, |before| before.min(said)));
                }
                _ => {}
            }
        }
    }
    match max_age {
        Some(max_age) => {
            let age = headers.get(AGE).and_then(|a| a.to_str().ok()).and_then(|a| a.trim().parse::<u64>().ok()).unwrap_or(0);
            std::time::Duration::from_secs(max_age.saturating_sub(age)).min(JWKS_MAX_LIFE)
        }
        None if headers.contains_key(EXPIRES) => none,
        None => JWKS_MAX_LIFE,
    }
}

/// A client's public keys: those registered inline, else those at the URL
/// registered; with `from_url` (the assertion named that URL, `jku`) those
/// at the URL, whatever is inline.
async fn client_jwks(client: &Client<'_>, from_url: bool, http: &reqwest::Client) -> Result<JwkSet, String> {
    if let Some(inline) = client.jwks.filter(|_| !from_url) {
        return serde_json::from_value(inline.clone()).map_err(|e| format!("bad inline jwks: {e}"));
    }
    if let Some(url) = client.jwks_url {
        // Cached: a key set fetched is used for as long as its response said
        // it may be ([`jwks_life`]: five minutes at most), a failed fetch is
        // not retried for 10 s — each (even forged) assertion naming a client
        // doesn't make this server fetch its JWKS again, unless the client
        // said its keys aren't to be kept.
        type Cached = (std::time::Instant, std::time::Duration, Result<JwkSet, String>);
        static CACHE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Cached>>> =
            std::sync::LazyLock::new(Default::default);
        if let Some((at, life, result)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(url)
            && at.elapsed() < *life
        {
            return result.clone();
        }
        let (life, fetched) = match http.get(url).send().await {
            Ok(resp) => {
                let life = jwks_life(resp.headers());
                (life, resp.json::<JwkSet>().await.map_err(|e| format!("bad jwks json: {e}")))
            }
            Err(e) => (JWKS_FAILED_LIFE, Err(format!("jwks fetch failed: {e}"))),
        };
        let life = if fetched.is_ok() { life } else { JWKS_FAILED_LIFE };
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        match life.is_zero() {
            // Not to be kept: nor is an older answer.
            true => cache.remove(url),
            false => cache.insert(url.to_string(), (std::time::Instant::now(), life, fetched.clone())),
        };
        return fetched;
    }
    Err("client has no jwks or jwks_url".into())
}

/// Grant the requested scopes that are on the client's allowlist. A client
/// without `allowed_scopes` is granted nothing (fail closed): an empty list
/// must not mean "anything, including system/*.*".
fn grant_scopes(requested: &str, client: &Client<'_>) -> String {
    requested
        .split_whitespace()
        .filter(|s| client.allowed_scopes.iter().any(|a| a == s))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether an answer of `/token` counts towards the lockout: a refusal, but
/// one that says when to come back (`Retry-After`: an assertion from around a
/// restart, whose client did authenticate). Counted, a server's restart
/// would lock out its own clients as they try again.
pub fn is_failed_attempt(response: &Response) -> bool {
    (response.status() == StatusCode::BAD_REQUEST || response.status() == StatusCode::UNAUTHORIZED)
        && !response.headers().contains_key(axum::http::header::RETRY_AFTER)
}

/// A client registered for Backend Services (`auth.smart.backend_clients`).
pub struct Client<'a> {
    /// The `client_id` (also the assertion's `iss`/`sub`).
    pub client_id: &'a str,
    /// URL serving the client's public JWKS (to verify its assertion).
    pub jwks_url: Option<&'a str>,
    /// Inline public JWKS, as an alternative to `jwks_url`.
    pub jwks: Option<&'a Value>,
    /// Scopes this client may be granted. If empty, none is granted.
    pub allowed_scopes: &'a [String],
}

/// What the token endpoint works with: the server's settings for it, its
/// memory of assertions taken and the HTTP client key sets are fetched with.
pub struct BackendServices<'a> {
    /// The clients registered.
    pub clients: Vec<Client<'a>>,
    /// What the token endpoint's URL is read from.
    pub urls: Urls<'a>,
    /// `auth.jwt.secret`: what an access token is signed with.
    pub secret: Option<&'a str>,
    /// `auth.jwt.issuer`: an access token's `iss`.
    pub issuer: Option<&'a str>,
    /// `auth.jwt.audience`: an access token's `aud`.
    pub audience: Option<&'a str>,
    /// `auth.smart.token_ttl_secs`: an access token's life, `TOKEN_LIFE_MAX`
    /// at most whatever this says.
    pub token_ttl_secs: Option<u64>,
    /// The assertions taken.
    pub seen: &'a SeenAssertions,
    /// For a client's `jwks_url`.
    pub http: &'a reqwest::Client,
}

impl BackendServices<'_> {
    /// `POST /token`: the client-credentials grant.
    pub async fn token(&self, req: TokenRequest) -> Response {
        let Some(secret) = self.secret else {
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
        let Some(client) = self.clients.iter().find(|c| c.client_id == client_id) else {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "Unknown client");
        };

        // The key to verify with, as SMART resolves it (client-confidential-
        // asymmetric, signature verification). Steps 1 and 2, which keys: a
        // `jku` must be the JWKS URL registered for this client, and then the
        // keys are that URL's; without one, the keys registered.
        let header = match jsonwebtoken::decode_header(assertion) {
            Ok(h) => h,
            Err(_) => {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "Bad assertion header")
            }
        };
        let from_url = match header.jku.as_deref() {
            None => false,
            Some(jku) if client.jwks_url == Some(jku) => true,
            Some(_) => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_client",
                    "The assertion's `jku` is not the JWKS URL registered for this client",
                )
            }
        };
        let jwks = match client_jwks(client, from_url, self.http).await {
            Ok(j) => j,
            Err(e) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", &e),
        };
        // Step 3, which of them.
        let jwk = match candidate_key(&jwks, &header) {
            Ok(k) => k,
            Err(why) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", why),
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
        let audiences = token_endpoint_audiences(self.urls);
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
        let now = unix_now();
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
        let from_before = self.seen.could_be_from_before();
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
        if !self.seen.take(jti, exp, now) {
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

        let ttl = self.token_ttl_secs.unwrap_or(TOKEN_LIFE_DEFAULT).min(TOKEN_LIFE_MAX);
        let iat = unix_now();
        let claims = AccessTokenClaims {
            iss: self.issuer.unwrap_or("sazare"),
            sub: client_id,
            scope: &granted,
            iat,
            exp: iat + ttl,
            aud: self.audience,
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut client = Client { client_id: "c", jwks_url: None, jwks: None, allowed_scopes: &[] };
        // No allowlist: nothing is granted, not "whatever was asked".
        assert_eq!(grant_scopes("system/*.*", &client), "");
        let allowed = ["system/*.read".to_string()];
        client.allowed_scopes = &allowed;
        assert_eq!(grant_scopes("system/*.read system/*.write", &client), "system/*.read");
    }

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

    /// A key set is used no longer than its response's `Cache-Control` says,
    /// and five minutes at most.
    #[test]
    fn a_key_set_lives_as_long_as_its_response_says() {
        use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
        let life = |headers: &[(&str, &str)]| {
            let mut map = HeaderMap::new();
            for (name, value) in headers {
                map.append(HeaderName::from_bytes(name.as_bytes()).unwrap(), HeaderValue::from_str(value).unwrap());
            }
            jwks_life(&map).as_secs()
        };
        let cc = |value: &str| life(&[("cache-control", value)]);
        assert_eq!(life(&[]), 300, "nothing said");
        assert_eq!(cc("max-age=60"), 60);
        assert_eq!(cc("public, max-age=60, must-revalidate"), 60);
        assert_eq!(cc("MAX-AGE = \"60\""), 60, "any case, spaces, quoted");
        assert_eq!(cc("max-age=86400"), 300, "never longer than before");
        assert_eq!(cc("max-age=0"), 0);
        for none in ["no-store", "no-cache", "No-Store", "max-age=600, no-store", "private, no-cache", "max-age=soon", "max-age", "max-age=-1"] {
            assert_eq!(cc(none), 0, "{none}");
        }
        assert_eq!(cc("max-age=60, max-age=30"), 30, "said twice: the smaller");
        assert_eq!(life(&[("cache-control", "max-age=60"), ("cache-control", "no-store")]), 0, "in two headers");
        assert_eq!(life(&[("cache-control", "max-age=60"), ("cache-control", "max-age=20")]), 20);
        assert_eq!(cc("s-maxage=5"), 300, "for a shared cache");
        assert_eq!(cc("s-maxage=5, max-age=60"), 60);
        assert_eq!(life(&[("cache-control", "max-age=60"), ("age", "45")]), 15, "less its age");
        assert_eq!(life(&[("cache-control", "max-age=60"), ("age", "90")]), 0);
        assert_eq!(life(&[("expires", "Thu, 01 Dec 2026 16:00:00 GMT")]), 0, "a time not worked out");
        assert_eq!(life(&[("expires", "Thu, 01 Dec 2026 16:00:00 GMT"), ("cache-control", "max-age=60")]), 60, "max-age over Expires");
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
}
