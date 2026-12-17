//! Token introspection (RFC 7662; design/smart-authorization.md, §5.4):
//! what this server says of a token shown to it by a caller it has let in.
//!
//! For an access token of this server's that is in its time, and whose
//! grant has not been ended: `active: true`, with what the token response
//! said beside it (`scope`, `client_id`, `exp`, the launch context) and who
//! it is of (`iss`, `sub`, `fhirUser`). For anything else (a token of
//! another server's, one changed, one past its time, one whose grant was
//! revoked, a refresh token, an `id_token`, text that is no token):
//! `{"active": false}` and nothing more, so the answer tells nothing of why.
//!
//! A grant that was revoked makes its access tokens inactive here at once.
//! The resource server takes such a token until it expires (it asks nobody):
//! what this answer adds is for a caller that asks.

use crate::grants::Grants;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde_json::{json, Value};

/// What introspection works with: the settings a token of this server's is
/// checked with, and the grants.
pub struct Introspection<'a> {
    /// `auth.jwt.secret`: what an access token is signed with.
    pub secret: &'a str,
    /// `auth.jwt.issuer`: an access token's `iss`.
    pub issuer: &'a str,
    /// `auth.jwt.audience`: an access token's `aud`, and the FHIR base URL.
    pub audience: &'a str,
    pub grants: &'a Grants,
}

/// The scope a caller's own token must have to introspect.
pub const SCOPE: &str = "introspect";

impl Introspection<'_> {
    /// The answer for `token` at `now`.
    pub fn answer(&self, token: Option<&str>, now: u64) -> Value {
        self.active(token.unwrap_or(""), now).unwrap_or_else(|| json!({"active": false}))
    }

    fn active(&self, token: &str, now: u64) -> Option<Value> {
        // Signed by this server (HS256 with its secret: an id_token, signed
        // with the RSA key and made out to an app, is not), for this server,
        // by this issuer. The time is judged here, to the second.
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_issuer(&[self.issuer]);
        validation.set_audience(&[self.audience]);
        validation.set_required_spec_claims(&["exp", "iss", "aud"]);
        validation.validate_exp = false;
        let claims = jsonwebtoken::decode::<Value>(token, &DecodingKey::from_secret(self.secret.as_bytes()), &validation).ok()?.claims;
        let exp = claims.get("exp")?.as_u64()?;
        if now >= exp || claims.get("nbf").and_then(Value::as_u64).is_some_and(|nbf| now < nbf) {
            return None;
        }
        let text = |name: &str| claims.get(name).and_then(Value::as_str);
        // The grant, when the token is of one that was kept (it had a
        // refresh token): ended, the token is not active. A token of a grant
        // that was never kept, or of a backend client, has only its time.
        if let Some(grant) = text("grant")
            && self.grants.is_ended(grant).ok()?
        {
            return None;
        }
        let scope = text("scope").unwrap_or("");
        let sub = text("sub")?;
        let mut answer = json!({
            "active": true,
            "scope": scope,
            // A backend client's token is of the client itself.
            "client_id": text("client_id").unwrap_or(sub),
            "exp": exp,
            "token_type": "Bearer",
            "iss": self.issuer,
            "sub": sub,
        });
        if let Some(iat) = claims.get("iat").and_then(Value::as_u64) {
            answer["iat"] = json!(iat);
        }
        // The launch context, as the token response had it.
        for context in ["patient", "encounter"] {
            if let Some(value) = text(context) {
                answer[context] = json!(value);
            }
        }
        // Who the user is in FHIR, to a token that was granted knowing it:
        // the URL the id_token had.
        let granted = |wanted: &str| scope.split(' ').any(|s| s == wanted);
        if let Some(fhir_user) = text("fhirUser").filter(|_| granted("openid") && granted("fhirUser")) {
            answer["fhirUser"] = json!(format!("{}/{fhir_user}", self.audience.trim_end_matches('/')));
        }
        Some(answer)
    }
}
