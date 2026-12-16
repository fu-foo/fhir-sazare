//! The authorization code, and the token it is exchanged for
//! (design/smart-authorization.md, §5.4): a code is 256 random bits, kept
//! as its hash for a minute, for one use, bound to the app, its
//! `redirect_uri`, the PKCE challenge, the user, the scopes consented to and
//! the patient. `POST /token` with `authorization_code` gives an app, once
//! it is known who it is (`CodeExchange::app`: a public app by its name, an
//! asymmetric one by a signed assertion), its access token, and a refresh token when the consent had
//! `offline_access` or `online_access`; with `refresh_token` it gives the
//! next access token and the next refresh token (`grants`).

use crate::authorize::pkce_matches;
use crate::grants::{Grants, Kind, Refresh, Why};
use crate::session::{random_id, same};
use crate::token::{oauth_error, Assertions};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Digest;
use std::collections::HashMap;
use std::sync::Mutex;

/// How long a code may be exchanged, in seconds.
pub const CODE_LIFE_SECS: u64 = 60;
/// How long a code shown once is remembered, to know it when it is shown
/// again: as long as the longest access token made from it lives.
pub const CODE_REMEMBERED_SECS: u64 = crate::token::TOKEN_LIFE_MAX;
/// The codes kept at most; one more drops the oldest.
pub const MAX_CODES: usize = 10_000;

/// What a user consented to: what a code stands for and a token carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// The grant's own id (for the audit log, and to revoke by).
    pub id: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    /// The user who consented, by name.
    pub user: String,
    /// Who that is in FHIR (`Patient/x`, `Practitioner/y`).
    pub fhir_user: String,
    /// The scopes consented to.
    pub scopes: Vec<String>,
    /// The patient in context, when the grant names one.
    pub patient: Option<String>,
    /// The encounter of the launch, when the request named a launch that
    /// had one.
    pub encounter: Option<String>,
    /// The request's `nonce`, given back in the `id_token`.
    pub nonce: Option<String>,
    /// The login session the consent was given in: its mark
    /// (`grants::session_mark`) and its last moment. An `online_access`
    /// grant ends with it.
    pub session: Option<([u8; 32], u64)>,
}

/// Why a code is not exchanged. Each is `invalid_grant` to the app: which
/// one is for the log and for what the server does next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No such code, or its minute has passed.
    Unknown,
    /// The code was shown before. The grant it made is to be revoked: the
    /// code was copied, and one of the two that showed it isn't the app.
    Reused { grant_id: String },
    /// Not the app, the `redirect_uri` or the verifier the code is bound
    /// to. The code is used up by this.
    NotBound,
}

struct Kept {
    grant: Grant,
    issued: u64,
    used: bool,
}

/// The codes issued, by the SHA-256 of each: a code itself is never kept.
#[derive(Default)]
pub struct Codes {
    codes: Mutex<HashMap<[u8; 32], Kept>>,
}

fn hash(code: &str) -> [u8; 32] {
    sha2::Sha256::digest(code.as_bytes()).into()
}

impl Codes {
    pub fn new() -> Self {
        Self::default()
    }

    /// A code for this grant, issued at `now`.
    pub fn issue(&self, grant: Grant, now: u64) -> String {
        let mut codes = self.codes.lock().unwrap();
        codes.retain(|_, k| now < k.issued + if k.used { CODE_REMEMBERED_SECS } else { CODE_LIFE_SECS });
        while codes.len() >= MAX_CODES {
            let Some(oldest) = codes.iter().min_by_key(|(_, k)| k.issued).map(|(h, _)| *h) else { break };
            codes.remove(&oldest);
        }
        let code = random_id();
        codes.insert(hash(&code), Kept { grant, issued: now, used: false });
        code
    }

    /// Exchange a code: the grant it stands for, once, to the app it was
    /// made for, at the `redirect_uri` of its request, with the verifier its
    /// challenge was made from. Showing a code uses it up, whatever comes of
    /// it.
    pub fn redeem(&self, code: &str, client_id: &str, redirect_uri: &str, code_verifier: &str, now: u64) -> Result<Grant, Refused> {
        let mut codes = self.codes.lock().unwrap();
        let Some(kept) = codes.get_mut(&hash(code)) else { return Err(Refused::Unknown) };
        if kept.used {
            return match now < kept.issued + CODE_REMEMBERED_SECS {
                true => Err(Refused::Reused { grant_id: kept.grant.id.clone() }),
                false => Err(Refused::Unknown),
            };
        }
        if now >= kept.issued + CODE_LIFE_SECS {
            return Err(Refused::Unknown);
        }
        kept.used = true;
        let bound = same(&kept.grant.client_id, client_id)
            & same(&kept.grant.redirect_uri, redirect_uri)
            & pkce_matches(&kept.grant.code_challenge, code_verifier);
        if !bound {
            return Err(Refused::NotBound);
        }
        Ok(kept.grant.clone())
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.codes.lock().unwrap().len()
    }
}

/// How an app authenticates at the token endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppAuth {
    /// By nothing but its `client_id` (and PKCE, for a code).
    Public,
    /// By an assertion signed with a key registered for it.
    Asymmetric,
}

impl AppAuth {
    pub fn name(self) -> &'static str {
        match self {
            AppAuth::Public => "public",
            AppAuth::Asymmetric => "asymmetric",
        }
    }
}

/// The app at the token endpoint, once it is known who it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppClient {
    pub client_id: String,
    pub auth: AppAuth,
}

/// The form of `POST /token` for `grant_type=refresh_token`.
#[derive(Debug, Default, Deserialize)]
pub struct RefreshRequest {
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

/// The form of `POST /token` for `grant_type=authorization_code`.
#[derive(Debug, Default, Deserialize)]
pub struct CodeRequest {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub redirect_uri: Option<String>,
    #[serde(default)]
    pub code_verifier: Option<String>,
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    sub: &'a str,
    aud: &'a str,
    scope: &'a str,
    client_id: &'a str,
    #[serde(rename = "fhirUser")]
    fhir_user: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    patient: Option<&'a str>,
    /// The launch's encounter, when the token response says it.
    #[serde(skip_serializing_if = "Option::is_none")]
    encounter: Option<&'a str>,
    /// The grant's id.
    grant: &'a str,
    /// This token's own id: two tokens of one grant made in the same second
    /// are two tokens.
    jti: &'a str,
    iat: u64,
    exp: u64,
}

/// What the token endpoint works with for a code: the settings the server
/// hands over, and the codes.
pub struct CodeExchange<'a> {
    /// The `client_id`s of the public apps: the ones that authenticate with
    /// PKCE alone, by naming themselves.
    pub public_apps: &'a [&'a str],
    /// The apps that sign their requests, with their keys, and what an
    /// assertion is checked with.
    pub asymmetric_apps: Assertions<'a>,
    /// `auth.jwt.secret`: what an access token is signed with.
    pub secret: &'a str,
    /// `auth.jwt.issuer`: an access token's `iss`.
    pub issuer: &'a str,
    /// `auth.jwt.audience`: an access token's `aud`.
    pub audience: &'a str,
    /// `auth.smart.token_ttl_secs`.
    pub token_ttl_secs: Option<u64>,
    pub codes: &'a Codes,
    /// Where a grant with a refresh token is kept.
    pub grants: &'a Grants,
    /// How long an `offline_access` grant lives after its consent
    /// (`refresh_token_days`), in seconds.
    pub offline_secs: u64,
    /// The key an `id_token` is signed with.
    pub id_key: &'a crate::idkey::IdKey,
}

/// What the exchange came to, beside the answer: for the audit log, and to
/// revoke by.
// One is made a request and looked at once: the grant is not boxed for it.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq, Eq)]
pub enum Exchanged {
    /// A token was issued for this grant.
    Issued(Grant),
    /// A code was shown a second time. `revoked`: the grant was kept (it
    /// had a refresh token) and is ended by this; without, the access token
    /// made from the code lives to its end and nothing can cut it short.
    Reused { grant_id: String, revoked: bool },
    /// Refused otherwise.
    Refused,
}

/// What a refresh came to, beside the answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Refreshed {
    /// The next tokens were issued for this grant.
    Issued { grant_id: String, user: String, client_id: String },
    /// A refresh token was shown a second time: its grant is ended by this.
    Reused { grant_id: String },
    /// Refused otherwise.
    Refused,
}

/// What an access token says, whichever grant type made it.
struct Access<'a> {
    user: &'a str,
    client_id: &'a str,
    fhir_user: &'a str,
    scopes: &'a [String],
    patient: Option<&'a str>,
    /// The launch's encounter, said in the answer when a scope asks for it.
    encounter: Option<&'a str>,
    grant_id: &'a str,
}

impl CodeExchange<'_> {
    /// Who the app at the token endpoint is, for a code or a refresh. An
    /// app registered as asymmetric is known by its assertion and by
    /// nothing less: its `client_id` alone gets nothing. A public app is
    /// the one it names. A `client_id` beside an assertion must be the
    /// assertion's.
    // The refusal is the answer to send, whole: made once a request.
    #[allow(clippy::result_large_err)]
    pub async fn app(&self, client_id: Option<&str>, assertion_type: Option<&str>, assertion: Option<&str>) -> Result<AppClient, Response> {
        let refused = |status, description: &str| Err(no_store(oauth_error(status, "invalid_client", description)));
        let client_id = client_id.filter(|v| !v.is_empty());
        if assertion_type.is_some() || assertion.is_some() {
            let client = self.asymmetric_apps.authenticate(assertion_type, assertion).await.map_err(no_store)?;
            if client_id.is_some_and(|named| named != client.client_id) {
                return refused(StatusCode::BAD_REQUEST, "client_id is not the client the assertion is of");
            }
            return Ok(AppClient { client_id: client.client_id.to_string(), auth: AppAuth::Asymmetric });
        }
        let Some(client_id) = client_id else {
            return Err(no_store(oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "client_id is required of a public app")));
        };
        if self.public_apps.contains(&client_id) {
            return Ok(AppClient { client_id: client_id.to_string(), auth: AppAuth::Public });
        }
        if self.asymmetric_apps.clients.iter().any(|c| c.client_id == client_id) {
            return refused(StatusCode::UNAUTHORIZED, "this app authenticates with a signed assertion (client_assertion)");
        }
        refused(StatusCode::UNAUTHORIZED, "not an app registered with this server")
    }

    /// `POST /token`, `grant_type=authorization_code`, for the app `app`.
    pub fn token(&self, req: &CodeRequest, app: &AppClient, now: u64) -> (Response, Exchanged) {
        let refused = |status, error: &str, description: &str| (no_store(oauth_error(status, error, description)), Exchanged::Refused);
        let field = |value: &Option<String>| value.as_deref().filter(|v| !v.is_empty()).map(str::to_string);
        let (Some(code), Some(redirect_uri), Some(code_verifier)) = (field(&req.code), field(&req.redirect_uri), field(&req.code_verifier))
        else {
            return refused(StatusCode::BAD_REQUEST, "invalid_request", "code, redirect_uri and code_verifier are required");
        };
        // A public app has only named itself: the code's binding to the
        // verifier is what stands in for the rest. PKCE is required of an
        // app that signs its requests too.
        let client_id = &app.client_id;
        let grant = match self.codes.redeem(&code, client_id, &redirect_uri, &code_verifier, now) {
            Ok(grant) => grant,
            Err(Refused::Reused { grant_id }) => {
                // The grant, if it was kept: whoever holds its refresh token
                // can't go on. A failure to write that is said as one.
                let revoked = match self.grants.revoke(&grant_id, Why::CodeReused, now) {
                    Ok(revoked) => revoked,
                    Err(_) => return refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the grant could not be revoked"),
                };
                let answer = oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the code is not valid");
                return (no_store(answer), Exchanged::Reused { grant_id, revoked });
            }
            // One answer for a code unknown, expired, or not this app's.
            Err(Refused::Unknown | Refused::NotBound) => return refused(StatusCode::BAD_REQUEST, "invalid_grant", "the code is not valid"),
        };
        // A refresh token, when the consent had the scope for one: the
        // grant is kept before anything is answered, so a token is never out
        // for a grant that isn't there to be revoked.
        let refresh_token = match Kind::of(&grant.scopes) {
            None => None,
            Some(kind) => {
                let (session, expires) = match (kind, grant.session) {
                    (Kind::Offline, _) => (None, now + self.offline_secs),
                    (Kind::Online, Some((mark, ends))) => (Some(mark), ends),
                    // No session to end with: nothing to keep it for.
                    (Kind::Online, None) => return refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the grant has no session"),
                };
                match self.grants.keep(&grant, kind, session, expires, app.auth.name(), now) {
                    Ok(token) => Some(token),
                    // Signed out (or signed in over) between the consent
                    // and now: the code stands for nothing any more, and no
                    // access token is given for it either.
                    Err(crate::grants::NotKept::SessionEnded) => return refused(StatusCode::BAD_REQUEST, "invalid_grant", "the code is not valid"),
                    Err(crate::grants::NotKept::Failed(_)) => return refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the grant could not be kept"),
                }
            }
        };
        let access = Access {
            user: &grant.user,
            client_id: &grant.client_id,
            fhir_user: &grant.fhir_user,
            scopes: &grant.scopes,
            patient: grant.patient.as_deref(),
            encounter: grant.encounter.as_deref(),
            grant_id: &grant.id,
        };
        // Who signed in, for an app granted `openid`: a token of its own,
        // signed with the RSA key and made out to the app, never to this
        // server (so it is no access token), with the user's FHIR resource
        // when `fhirUser` was granted too.
        let id_token = match grant.scopes.iter().any(|s| s == "openid") {
            false => None,
            true => {
                let ttl = self.token_ttl_secs.unwrap_or(crate::token::TOKEN_LIFE_DEFAULT).min(crate::token::TOKEN_LIFE_MAX);
                let mut claims = json!({"iss": self.issuer, "sub": grant.user, "aud": grant.client_id, "iat": now, "exp": now + ttl});
                if let Some(nonce) = &grant.nonce {
                    claims["nonce"] = json!(nonce);
                }
                if grant.scopes.iter().any(|s| s == "fhirUser") {
                    claims["fhirUser"] = json!(format!("{}/{}", self.audience.trim_end_matches('/'), grant.fhir_user));
                }
                match self.id_key.sign(&claims) {
                    Some(token) => Some(token),
                    None => return refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the id_token could not be signed"),
                }
            }
        };
        match self.answer(&access, refresh_token.as_deref(), id_token.as_deref(), now) {
            Some(response) => (response, Exchanged::Issued(grant)),
            None => refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the token could not be signed"),
        }
    }

    /// `POST /token`, `grant_type=refresh_token`, for the app `app`: the next
    /// access token, for the grant's scopes or the fewer asked for, and the
    /// refresh token that replaces the one shown.
    pub fn refresh(&self, req: &RefreshRequest, app: &AppClient, now: u64) -> (Response, Refreshed) {
        let refused = |status, error: &str, description: &str| (no_store(oauth_error(status, error, description)), Refreshed::Refused);
        let field = |value: &Option<String>| value.as_deref().filter(|v| !v.is_empty()).map(str::to_string);
        let Some(token) = field(&req.refresh_token) else {
            return refused(StatusCode::BAD_REQUEST, "invalid_request", "refresh_token is required");
        };
        let not_valid = || oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the refresh token is not valid");
        let (grant, scopes, refresh_token) = match self.grants.refresh(&token, &app.client_id, app.auth.name(), req.scope.as_deref(), now) {
            Ok(Refresh::Rotated { grant, scopes, refresh_token }) => (grant, scopes, refresh_token),
            // One answer for a token unknown, ended, or another app's.
            Ok(Refresh::Unknown | Refresh::NotThisApp) => return (no_store(not_valid()), Refreshed::Refused),
            Ok(Refresh::Reused { grant_id }) => return (no_store(not_valid()), Refreshed::Reused { grant_id }),
            Ok(Refresh::ScopeNotGranted) => return refused(StatusCode::BAD_REQUEST, "invalid_scope", "a scope asked for is not one this refresh token was granted"),
            Err(_) => return refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the refresh token could not be looked up"),
        };
        let access = Access {
            user: &grant.user,
            client_id: &grant.client_id,
            fhir_user: &grant.fhir_user,
            scopes: &scopes,
            patient: grant.patient.as_deref(),
            encounter: grant.encounter.as_deref(),
            grant_id: &grant.id,
        };
        // No `id_token` at a refresh: nobody signed in again.
        match self.answer(&access, Some(&refresh_token), None, now) {
            Some(response) => (response, Refreshed::Issued { grant_id: grant.id, user: grant.user, client_id: grant.client_id }),
            None => refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the token could not be signed"),
        }
    }

    /// `POST /revoke` (RFC 7009), for the app `app`: its refresh token given
    /// up, and the grant with it. The answer is 200 for a token that is the
    /// app's and for one that isn't a token of anyone's (the app has nothing
    /// to do either way); the grant's id when one ended by this. An access
    /// token is not revoked by anything (it lives to its end): saying 200
    /// to one would say it was, so it is refused as a kind not revoked here.
    pub fn revoke(&self, token: Option<&str>, app: &AppClient, now: u64) -> (Response, Option<String>) {
        let Some(token) = token.filter(|t| !t.is_empty()) else {
            return (no_store(oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "token is required")), None);
        };
        // What this server signs has two dots; a refresh token has none.
        if token.matches('.').count() == 2 {
            let description = "an access token can't be revoked: it ends when it expires. Give the refresh token up to end the grant";
            return (no_store(oauth_error(StatusCode::BAD_REQUEST, "unsupported_token_type", description)), None);
        }
        match self.grants.revoke_by_token(token, &app.client_id, now) {
            Ok(grant_id) => (no_store(StatusCode::OK.into_response()), grant_id),
            Err(_) => (no_store(oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "the grant could not be revoked")), None),
        }
    }

    /// The token response: an access token signed here, what it carries
    /// said beside it, and the refresh token when there is one. `None` when
    /// the token can't be signed.
    fn answer(&self, access: &Access<'_>, refresh_token: Option<&str>, id_token: Option<&str>, now: u64) -> Option<Response> {
        let ttl = self.token_ttl_secs.unwrap_or(crate::token::TOKEN_LIFE_DEFAULT).min(crate::token::TOKEN_LIFE_MAX);
        let scope = access.scopes.join(" ");
        // The encounter of the launch, to a token that has a scope for it.
        let encounter = access.encounter.filter(|_| access.scopes.iter().any(|s| s == "launch" || s == "launch/encounter"));
        // And the patient, to one whose scopes name a patient: a refresh
        // for fewer scopes (a `user/` scope alone, say) is told of none.
        let patient = access.patient.filter(|_| crate::scopes::needs_patient(access.scopes));
        let claims = Claims {
            iss: self.issuer,
            sub: access.user,
            aud: self.audience,
            scope: &scope,
            client_id: access.client_id,
            fhir_user: access.fhir_user,
            patient,
            encounter,
            grant: access.grant_id,
            jti: &random_id(),
            iat: now,
            exp: now + ttl,
        };
        let access_token = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, &EncodingKey::from_secret(self.secret.as_bytes())).ok()?;
        let mut body = json!({"access_token": access_token, "token_type": "Bearer", "expires_in": ttl, "scope": scope});
        if let Some(patient) = patient {
            body["patient"] = json!(patient);
        }
        if let Some(encounter) = encounter {
            body["encounter"] = json!(encounter);
        }
        if let Some(refresh_token) = refresh_token {
            body["refresh_token"] = json!(refresh_token);
        }
        if let Some(id_token) = id_token {
            body["id_token"] = json!(id_token);
        }
        Some(no_store(Json(body).into_response()))
    }
}

/// The answer, not to be kept by anything between (RFC 6749 §5.1).
fn no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, header::HeaderValue::from_static("no-cache"));
    response
}

/// Where the browser is sent with a code: the request's `redirect_uri`,
/// what its query already has kept, with `code` and the `state` exactly as
/// the request had it.
pub fn code_location(redirect_uri: &str, code: &str, state: &str) -> Option<String> {
    let mut url = url::Url::parse(redirect_uri).ok()?;
    url.query_pairs_mut().append_pair("code", code).append_pair("state", state);
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 7636, Appendix B.
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    const CALLBACK: &str = "https://app.example/cb";

    fn grant(id: &str) -> Grant {
        Grant {
            id: id.into(),
            client_id: "app".into(),
            redirect_uri: CALLBACK.into(),
            code_challenge: CHALLENGE.into(),
            user: "amy".into(),
            fhir_user: "Patient/amy".into(),
            scopes: vec!["launch/patient".into(), "patient/Observation.rs".into()],
            patient: Some("amy".into()),
            encounter: None,
            nonce: None,
            session: None,
        }
    }

    /// A stolen authorization code used by another app or twice (§7).
    #[test]
    fn a_code_is_for_its_app_address_and_verifier_once_for_a_minute() {
        let codes = Codes::new();
        // The exchange it was made for.
        let code = codes.issue(grant("g1"), 100);
        assert_eq!(code.len(), 43);
        assert_eq!(codes.redeem(&code, "app", CALLBACK, VERIFIER, 100 + CODE_LIFE_SECS - 1), Ok(grant("g1")));
        // Shown again: refused, and the grant named, as long as a token of
        // it may live; then it is no code at all.
        assert_eq!(codes.redeem(&code, "app", CALLBACK, VERIFIER, 101), Err(Refused::Reused { grant_id: "g1".into() }));
        assert_eq!(codes.redeem(&code, "other", "x", "y", 100 + CODE_REMEMBERED_SECS - 1), Err(Refused::Reused { grant_id: "g1".into() }));
        assert_eq!(codes.redeem(&code, "app", CALLBACK, VERIFIER, 100 + CODE_REMEMBERED_SECS), Err(Refused::Unknown));

        // Each thing it is bound to: another one uses the code up.
        let other_verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXl";
        for (what, client, uri, verifier) in [
            ("another app", "other", CALLBACK, VERIFIER),
            ("another address", "app", "https://app.example/cb2", VERIFIER),
            ("another verifier", "app", CALLBACK, other_verifier),
            ("the challenge as the verifier", "app", CALLBACK, CHALLENGE),
            ("no verifier", "app", CALLBACK, ""),
            ("nothing right", "", "", ""),
        ] {
            let code = codes.issue(grant("g2"), 200);
            assert_eq!(codes.redeem(&code, client, uri, verifier, 201), Err(Refused::NotBound), "{what}");
            assert_eq!(codes.redeem(&code, "app", CALLBACK, VERIFIER, 202), Err(Refused::Reused { grant_id: "g2".into() }), "{what}: then the app");
        }
        // Its minute over, unused: no code.
        let code = codes.issue(grant("g3"), 300);
        assert_eq!(codes.redeem(&code, "app", CALLBACK, VERIFIER, 300 + CODE_LIFE_SECS), Err(Refused::Unknown));
        // Not a code, and a code with one character changed.
        let code = codes.issue(grant("g4"), 400);
        let mut changed = code.clone().into_bytes();
        changed[0] = if changed[0] == b'A' { b'B' } else { b'A' };
        for not in ["", "x", &String::from_utf8(changed).unwrap(), &code[..42]] {
            assert_eq!(codes.redeem(not, "app", CALLBACK, VERIFIER, 401), Err(Refused::Unknown), "`{not}`");
        }
        assert_eq!(codes.redeem(&code, "app", CALLBACK, VERIFIER, 401), Ok(grant("g4")), "untouched by those");
    }

    /// The code itself is not kept, and the table is bounded and swept.
    #[test]
    fn codes_are_kept_as_hashes_and_the_table_is_bounded() {
        let codes = Codes::new();
        let code = codes.issue(grant("g1"), 0);
        {
            let kept = codes.codes.lock().unwrap();
            assert!(kept.contains_key(&hash(&code)));
            assert!(!kept.keys().any(|k| k.as_slice() == code.as_bytes()));
        }
        let first = codes.issue(grant("first"), 1);
        for i in 2..MAX_CODES {
            codes.issue(grant("g"), 1 + (i as u64 % 2));
        }
        assert_eq!(codes.len(), MAX_CODES);
        codes.issue(grant("one-more"), 2);
        assert_eq!(codes.len(), MAX_CODES, "the oldest went");
        assert_eq!(codes.redeem(&code, "app", CALLBACK, VERIFIER, 2), Err(Refused::Unknown));
        assert_eq!(codes.redeem(&first, "app", CALLBACK, VERIFIER, 2), Ok(grant("first")));
        // A minute on, the unused ones are swept; the used one is kept to be
        // known again.
        codes.issue(grant("later"), 2 + CODE_LIFE_SECS);
        assert_eq!(codes.len(), 2);
        assert_eq!(codes.redeem(&first, "app", CALLBACK, VERIFIER, 2 + CODE_LIFE_SECS), Err(Refused::Reused { grant_id: "first".into() }));
    }

    #[test]
    fn the_code_goes_back_at_the_address_with_the_state_exact() {
        let state = "a b&c=d#e%20f+g/日本";
        let location = code_location("https://app.example/cb?tenant=1", "the-code", state).unwrap();
        assert!(location.starts_with("https://app.example/cb?tenant=1&code=the-code&state="), "{location}");
        let url = url::Url::parse(&location).unwrap();
        let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs, [("tenant".into(), "1".into()), ("code".into(), "the-code".into()), ("state".into(), state.into())]);
        assert_eq!(url.fragment(), None);
        assert_eq!(code_location("not a url", "c", "s"), None);
    }
}
