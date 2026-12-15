//! SMART Backend Services, the server's side of it: the route `/token`, what
//! the configuration says of it, and the lockout. What answers a token
//! request is `sazare-authz` (design/smart-authorization.md, §4), which reads
//! no configuration of the server's: this module hands it over.

use std::sync::Arc;

use axum::{
    extract::{ConnectInfo, State},
    http::StatusCode,
    response::Response,
    Form,
};
use sazare_authz::{endpoint, oauth_error, BackendServices, Client, TokenRequest, Urls};

use crate::config::ServerConfig;
use crate::AppState;

pub use sazare_authz::keys::{allowed_algorithms, assertion_algorithms};
pub use sazare_authz::SeenAssertions;

/// The settings the token endpoint's URL is read from; `None` without
/// `auth.smart` (no `/token`).
fn urls(config: &ServerConfig) -> Option<Urls<'_>> {
    let smart = config.auth.smart.as_ref()?;
    Some(Urls {
        token_endpoint: smart.token_endpoint.as_deref(),
        issuer: config.auth.jwt.as_ref().and_then(|j| j.issuer.as_deref()),
    })
}

/// The URL of this server's token endpoint, the `aud` a client assertion
/// must name and the one published: see [`endpoint::token_endpoint`]. `None`
/// without `auth.smart`.
pub fn token_endpoint(config: &ServerConfig) -> Option<String> {
    endpoint::token_endpoint(urls(config)?)
}

/// Why the token endpoint (with `auth.smart`) can't be used, if it can't:
/// see [`endpoint::token_endpoint_problem`].
pub fn token_endpoint_problem(config: &ServerConfig) -> Option<String> {
    endpoint::token_endpoint_problem(urls(config)?)
}

/// `POST /token`: the client-credentials grant of SMART Backend Services,
/// and, with the authorization server on, an authorization code's exchange
/// and a refresh.
pub async fn token(
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    State(state): State<Arc<AppState>>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    // The same lockout as failed logins: repeated bad client assertions from
    // one address lock it out for a while.
    use crate::auth::failed_logins;
    let ip = addr.ip();
    if failed_logins::is_locked(ip) {
        return oauth_error(StatusCode::TOO_MANY_REQUESTS, "invalid_client", "Too many failed attempts; try again later");
    }
    let grant_type = |wanted: &str| fields.iter().any(|(name, value)| name == "grant_type" && value == wanted);
    let (code_grant, refresh) = (grant_type("authorization_code"), grant_type("refresh_token"));
    let for_an_app = match code_grant || refresh {
        true => crate::authorization::token_for_code(&state, &fields, refresh && !code_grant).await,
        false => None,
    };
    let response = match for_an_app {
        Some(response) => response,
        // As it always was: the fields read as a client-credentials request.
        None => match serde_urlencoded::to_string(&fields).ok().and_then(|text| serde_urlencoded::from_str::<TokenRequest>(&text).ok()) {
            Some(req) => issue_token(&state, req).await,
            None => oauth_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request", "grant_type is required"),
        },
    };
    if sazare_authz::is_failed_attempt(&response) {
        failed_logins::record(ip);
        tracing::warn!("token request from {ip} refused ({})", response.status());
    }
    response
}

/// The token request, answered by `sazare-authz` with this server's settings.
async fn issue_token(state: &AppState, req: TokenRequest) -> Response {
    let config = &state.config;
    let (Some(smart), Some(urls)) = (config.auth.smart.as_ref(), urls(config)) else {
        return oauth_error(
            StatusCode::NOT_FOUND,
            "invalid_request",
            "Backend Services token endpoint is not configured",
        );
    };
    let jwt = config.auth.jwt.as_ref();
    BackendServices {
        clients: smart
            .backend_clients
            .iter()
            .map(|c| Client {
                client_id: &c.client_id,
                jwks_url: c.jwks_url.as_deref(),
                jwks: c.jwks.as_ref(),
                allowed_scopes: &c.allowed_scopes,
            })
            .collect(),
        urls,
        secret: jwt.and_then(|j| j.secret.as_deref()),
        issuer: jwt.and_then(|j| j.issuer.as_deref()),
        audience: jwt.and_then(|j| j.audience.as_deref()),
        token_ttl_secs: smart.token_ttl_secs,
        seen: &state.seen_jti,
        http: crate::http_client(),
    }
    .token(req)
    .await
}
