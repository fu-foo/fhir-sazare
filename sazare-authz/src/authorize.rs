//! The authorization request (`/authorize`), checked before anything is shown
//! (design/smart-authorization.md, §5.2): what it must hold, in what order it
//! is looked at, and where a refusal is answered.
//!
//! Until the app and its `redirect_uri` are known to be registered, a refusal
//! is a page of this server's: the address to send the browser back to is
//! the thing not yet trusted (RFC 6749 §4.1.2.1). After that it goes back to
//! the app, as `error=` at its `redirect_uri`.
//!
//! This is the check alone. Nothing here serves a page or keeps a request:
//! no route of the authorization server exists yet (milestone A2 adds them
//! with its settings).

/// An app registered with the authorization server, as far as the request's
/// check needs it.
#[derive(Clone, Copy, Debug)]
pub struct App<'a> {
    /// Its `client_id`.
    pub client_id: &'a str,
    /// Where it may be sent back to: each compared with the request's
    /// `redirect_uri` as a whole string.
    pub redirect_uris: &'a [String],
}

/// An authorization request that passed: what the user logs in for and
/// consents to. Scopes are as asked, not yet cut to what the app may have
/// or the user may grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub client_id: String,
    pub redirect_uri: String,
    /// Given back to the app exactly.
    pub state: String,
    /// The PKCE challenge (S256).
    pub code_challenge: String,
    /// The scopes asked for, in the order asked, each once.
    pub scopes: Vec<String>,
    /// For the `id_token`, when sent.
    pub nonce: Option<String>,
    /// The launch the request named (an EHR launch): the request is for
    /// its patient, and goes on only for the user who made it.
    pub launch: Option<crate::launch::Launch>,
}

/// Why a request is not taken, and where that is said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// On a page of this server's, to the person at the browser: the app or
    /// its `redirect_uri` isn't known, so nothing is sent anywhere.
    Page(String),
    /// Back to the app, at a `redirect_uri` registered for it.
    Redirect {
        redirect_uri: String,
        /// An OAuth error code (RFC 6749 §4.1.2.1, RFC 9101).
        error: &'static str,
        description: String,
        /// The request's `state`, when it had one.
        state: Option<String>,
    },
}

impl Refusal {
    /// Where the browser is sent for a [`Refusal::Redirect`]: the app's
    /// `redirect_uri` with `error`, `error_description` and `state` added to
    /// its query (what the URI already has there is kept). `None` for a page,
    /// and for a `redirect_uri` that isn't a URL, which the settings refuse.
    pub fn location(&self) -> Option<String> {
        let Refusal::Redirect { redirect_uri, error, description, state } = self else { return None };
        let mut url = url::Url::parse(redirect_uri).ok()?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("error", error);
            query.append_pair("error_description", description);
            if let Some(state) = state {
                query.append_pair("state", state);
            }
        }
        Some(url.into())
    }
}

/// The shortest and longest a PKCE challenge or verifier may be (RFC 7636
/// §4.1, §4.2).
const PKCE_LENGTHS: std::ops::RangeInclusive<usize> = 43..=128;

/// Check an authorization request: `params` are its parameters as sent, the
/// query's and (for a POST) the body's together, decoded, in any order;
/// `apps` the apps registered; `fhir_base` this server's FHIR base URL, which
/// the request's `aud` must name; `launches` the launches made at the launch
/// page, of which the request may name one (at `now`).
///
/// The order is the design's (§5.2), and it matters: the first three checks
/// answer on a page, and only a request that passed them is ever answered at
/// its `redirect_uri`.
pub fn check(params: &[(String, String)], apps: &[App<'_>], fhir_base: &str, launches: &crate::launch::Launches, now: u64) -> Result<Request, Refusal> {
    // 1. No parameter twice (RFC 6749 §3.1), whichever it is: one check could
    //    read the first and another the second.
    for (i, (name, _)) in params.iter().enumerate() {
        if params[..i].iter().any(|(earlier, _)| earlier == name) {
            return Err(Refusal::Page(format!("The request has the parameter `{}` more than once.", shown(name))));
        }
    }
    let get = |name: &str| params.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());

    // 2. A registered app.
    let Some(client_id) = get("client_id").filter(|v| !v.is_empty()) else {
        return Err(Refusal::Page("The request names no app (`client_id`).".into()));
    };
    let Some(app) = apps.iter().find(|a| a.client_id == client_id) else {
        return Err(Refusal::Page("The request is from an app this server doesn't know (`client_id`).".into()));
    };
    // 3. One of its registered addresses, the same string.
    let Some(redirect_uri) = get("redirect_uri").filter(|v| !v.is_empty()) else {
        return Err(Refusal::Page("The request doesn't say where to return to (`redirect_uri`).".into()));
    };
    if !app.redirect_uris.iter().any(|registered| registered == redirect_uri) {
        return Err(Refusal::Page(
            "The request asks to return to an address that isn't registered for this app (`redirect_uri`).".into(),
        ));
    }

    // From here the app is answered, at that address.
    let state = get("state").filter(|v| !v.is_empty());
    let refuse = |error: &'static str, description: &str| {
        Err(Refusal::Redirect {
            redirect_uri: redirect_uri.to_string(),
            error,
            description: description.to_string(),
            state: state.map(str::to_string),
        })
    };
    // 4. `state`, to give back.
    let Some(state_value) = state else {
        return refuse("invalid_request", "state is required");
    };
    // 5. A code is what is asked for, and by parameters, not by a request
    //    object.
    if get("request").is_some() {
        return refuse("request_not_supported", "a request object (request) is not supported");
    }
    if get("request_uri").is_some() {
        return refuse("request_uri_not_supported", "a request object by reference (request_uri) is not supported");
    }
    match get("response_type") {
        None | Some("") => return refuse("invalid_request", "response_type is required"),
        Some("code") => {}
        Some(_) => return refuse("unsupported_response_type", "response_type must be code"),
    }
    // 6. For this server's FHIR data. A trailing `/` is not part of the base.
    let base = |url: &str| url.strip_suffix('/').unwrap_or(url).to_string();
    match get("aud") {
        None | Some("") => return refuse("invalid_request", "aud is required: this server's FHIR base URL"),
        Some(aud) if base(aud) != base(fhir_base) => {
            return refuse("invalid_request", "aud is not this server's FHIR base URL");
        }
        Some(_) => {}
    }
    // 7. PKCE, S256, of every app.
    let Some(code_challenge) = get("code_challenge").filter(|v| !v.is_empty()) else {
        return refuse("invalid_request", "code_challenge is required (PKCE)");
    };
    if !PKCE_LENGTHS.contains(&code_challenge.len())
        || !code_challenge.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return refuse("invalid_request", "code_challenge must be 43 to 128 characters of base64url");
    }
    match get("code_challenge_method") {
        Some("S256") => {}
        None | Some("") => return refuse("invalid_request", "code_challenge_method is required: S256"),
        Some(_) => return refuse("invalid_request", "code_challenge_method must be S256"),
    }
    // 8. The scopes asked for (cut to what may be granted once the app's
    //    and the user's limits are applied).
    let mut scopes: Vec<String> = Vec::new();
    for scope in get("scope").unwrap_or("").split(' ').filter(|s| !s.is_empty()) {
        if !scopes.iter().any(|s| s == scope) {
            scopes.push(scope.to_string());
        }
    }
    if scopes.is_empty() {
        return refuse("invalid_scope", "scope is required");
    }
    // 9. A launch is one this server made, for this app, within its five
    //    minutes and not named before. It is used up here, by its own app,
    //    whatever comes of the request; that its user is the one logged in
    //    is seen once somebody is.
    let launch = match get("launch") {
        None => None,
        Some(id) => match launches.take(id, client_id, now) {
            Some(launch) => Some(launch),
            None => return refuse("invalid_request", "launch names no launch of this server's for this app (it is named once, within five minutes)"),
        },
    };

    Ok(Request {
        client_id: client_id.to_string(),
        redirect_uri: redirect_uri.to_string(),
        state: state_value.to_string(),
        code_challenge: code_challenge.to_string(),
        scopes,
        nonce: get("nonce").filter(|v| !v.is_empty()).map(str::to_string),
        launch,
    })
}

/// A parameter's name as a page may show it: its letters, digits, `_`, `-`
/// and `.`, 40 at most. It came from the request and goes into HTML.
fn shown(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric() || "_-.".contains(*c)).take(40).collect()
}

/// Whether `verifier` (the token request's `code_verifier`) is the one the
/// challenge was made from: BASE64URL(SHA-256(verifier)), no padding
/// (RFC 7636 §4.6), for a verifier of 43 to 128 unreserved characters
/// (§4.1). Compared without stopping at the first difference.
pub fn pkce_matches(code_challenge: &str, verifier: &str) -> bool {
    use base64::Engine;
    use sha2::Digest;
    if !PKCE_LENGTHS.contains(&verifier.len())
        || !verifier.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
    {
        return false;
    }
    let made = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    made.len() == code_challenge.len() && made.bytes().zip(code_challenge.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}
