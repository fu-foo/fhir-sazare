//! `POST /token` with `authorization_code` and `refresh_token`, for a public app
//! (design/smart-authorization.md, §5.4), asked with no server around it.

use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use sazare_authz::code::{self, CodeExchange, Codes, Exchanged, Grant, Refreshed};
use sazare_authz::token::{Assertions, SeenAssertions};
use sazare_authz::Urls;
use sazare_authz::grants::{session_mark, Grants};
use serde_json::Value;

const SECRET: &str = "code-test-secret-0123456789-0123456789";
const ISSUER: &str = "https://fhir.example";
const AUDIENCE: &str = "https://fhir.example/fhir";
const CALLBACK: &str = "https://app.example/cb";
/// RFC 7636, Appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

fn grant(patient: Option<&str>) -> Grant {
    Grant {
        id: "grant-1".into(),
        client_id: "app".into(),
        redirect_uri: CALLBACK.into(),
        code_challenge: CHALLENGE.into(),
        user: "drsmith".into(),
        fhir_user: "Practitioner/smith".into(),
        scopes: vec!["launch/patient".into(), "patient/Observation.rs".into(), "user/Practitioner.r".into()],
        patient: patient.map(str::to_string),
        encounter: None,
        nonce: None,
        session: Some((session_mark("session-1"), 1_800_000_000 + 8 * 3600)),
    }
}

/// The same grant, consented to with a scope for a refresh token.
fn grant_with(scope: &str) -> Grant {
    let mut grant = grant(Some("p1"));
    grant.scopes.push(scope.to_string());
    grant
}

const OFFLINE_SECS: u64 = 30 * 86_400;

/// A token request as a public app sends it: the form, and the `client_id`
/// it names itself by.
struct CodeRequest {
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    client_id: Option<String>,
}

struct RefreshRequest {
    refresh_token: Option<String>,
    scope: Option<String>,
    client_id: Option<String>,
}

/// The exchange as the token endpoint does it: who the app is, then the code.
async fn exchanged(exchange: &CodeExchange<'_>, req: &CodeRequest, now: u64) -> (axum::response::Response, Exchanged) {
    match exchange.app(req.client_id.as_deref(), None, None).await {
        Ok(app) => {
            let form = code::CodeRequest { code: req.code.clone(), redirect_uri: req.redirect_uri.clone(), code_verifier: req.code_verifier.clone() };
            exchange.token(&form, &app, now)
        }
        Err(refusal) => (refusal, Exchanged::Refused),
    }
}

async fn refreshed(exchange: &CodeExchange<'_>, req: &RefreshRequest, now: u64) -> (axum::response::Response, Refreshed) {
    match exchange.app(req.client_id.as_deref(), None, None).await {
        Ok(app) => exchange.refresh(&code::RefreshRequest { refresh_token: req.refresh_token.clone(), scope: req.scope.clone() }, &app, now),
        Err(refusal) => (refusal, Refreshed::Refused),
    }
}

/// One key for the tests of this file (making one takes a moment).
fn id_key() -> &'static sazare_authz::idkey::IdKey {
    static KEY: std::sync::LazyLock<sazare_authz::idkey::IdKey> =
        std::sync::LazyLock::new(|| sazare_authz::idkey::IdKey::from_pem(&sazare_authz::idkey::IdKey::generate().unwrap()).unwrap());
    &KEY
}

/// No app here signs its requests: nothing an assertion could be of.
fn no_asymmetric_apps() -> Assertions<'static> {
    let seen: &'static SeenAssertions = Box::leak(Box::new(SeenAssertions::started_at(0)));
    let http: &'static reqwest::Client = Box::leak(Box::new(reqwest::Client::new()));
    Assertions { clients: &[], urls: Urls { token_endpoint: None, issuer: Some(ISSUER) }, seen, http }
}

fn exchange_with<'a>(codes: &'a Codes, grants: &'a Grants, ttl: Option<u64>) -> CodeExchange<'a> {
    CodeExchange {
        public_apps: &["app", "other"],
        asymmetric_apps: no_asymmetric_apps(),
        secret: SECRET,
        issuer: ISSUER,
        audience: AUDIENCE,
        token_ttl_secs: ttl,
        codes,
        grants,
        offline_secs: OFFLINE_SECS,
        id_key: id_key(),
    }
}

/// With a store of grants nothing else looks at: for the tests of a grant
/// with no refresh token, which keeps nothing.
fn exchange<'a>(codes: &'a Codes, ttl: Option<u64>) -> CodeExchange<'a> {
    exchange_with(codes, Box::leak(Box::new(Grants::in_memory())), ttl)
}

fn refresh(token: &str) -> RefreshRequest {
    RefreshRequest { refresh_token: Some(token.into()), scope: None, client_id: Some("app".into()) }
}

fn request(code: &str) -> CodeRequest {
    CodeRequest {
        code: Some(code.into()),
        redirect_uri: Some(CALLBACK.into()),
        code_verifier: Some(VERIFIER.into()),
        client_id: Some("app".into()),
    }
}

async fn read(response: axum::response::Response) -> (u16, Value, String, String) {
    let status = response.status().as_u16();
    let header = |name: &str| response.headers().get(name).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    let (cache, pragma) = (header("cache-control"), header("pragma"));
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap(), cache, pragma)
}

/// The answer to a code: the token, its type, its life, the scopes granted
/// and the patient, not to be stored; and the token says who, for what,
/// for whom, and for which server.
#[tokio::test]
async fn a_code_is_exchanged_for_a_token_that_says_what_was_granted() {
    let codes = Codes::new();
    let now = 1_800_000_000;
    let code = codes.issue(grant(Some("p1")), now);
    let (response, outcome) = exchanged(&exchange(&codes, None), &request(&code), now + 5).await;
    assert_eq!(outcome, Exchanged::Issued(grant(Some("p1"))));
    let (status, body, cache, pragma) = read(response).await;
    assert_eq!((status, cache.as_str(), pragma.as_str()), (200, "no-store", "no-cache"), "{body}");
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["expires_in"], 300);
    assert_eq!(body["scope"], "launch/patient patient/Observation.rs user/Practitioner.r");
    assert_eq!(body["patient"], "p1");
    let mut keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["access_token", "expires_in", "patient", "scope", "token_type"], "nothing a later milestone makes: {body}");

    // The token, as the resource server will check it: HS256 with the
    // server's secret, for its audience.
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_audience(&[AUDIENCE]);
    validation.set_issuer(&[ISSUER]);
    validation.validate_exp = false;
    let token = body["access_token"].as_str().unwrap();
    let claims = decode::<Value>(token, &DecodingKey::from_secret(SECRET.as_bytes()), &validation).unwrap().claims;
    assert_eq!(claims["sub"], "drsmith");
    assert_eq!(claims["scope"], body["scope"]);
    assert_eq!(claims["patient"], "p1");
    assert_eq!(claims["fhirUser"], "Practitioner/smith");
    assert_eq!(claims["client_id"], "app");
    assert_eq!(claims["grant"], "grant-1");
    assert_eq!((claims["iat"].as_u64(), claims["exp"].as_u64()), (Some(now + 5), Some(now + 305)));
    assert!(decode::<Value>(token, &DecodingKey::from_secret(b"another-secret-0123456789-0123456789"), &validation).is_err());

    // A grant with no patient: none in the answer or in the token; and the
    // token's life is the setting's, an hour at most.
    for (ttl, want) in [(Some(60), 60), (Some(3600), 3600), (Some(86_400), 3600)] {
        let code = codes.issue(grant(None), now);
        let (response, _) = exchanged(&exchange(&codes, ttl), &request(&code), now).await;
        let (status, body, ..) = read(response).await;
        assert_eq!((status, &body["expires_in"]), (200, &serde_json::json!(want)), "{body}");
        assert!(body.get("patient").is_none(), "{body}");
        let claims = decode::<Value>(body["access_token"].as_str().unwrap(), &DecodingKey::from_secret(SECRET.as_bytes()), &validation).unwrap().claims;
        assert!(claims.get("patient").is_none(), "{claims}");
        assert_eq!(claims["exp"].as_u64(), Some(now + want));
    }
}

/// What is refused, how, and that a refusal gives nothing: no token, and
/// the answer not to be stored either.
#[tokio::test]
async fn a_code_not_this_app_s_or_shown_twice_gets_no_token() {
    let codes = Codes::new();
    let now = 1_800_000_000;
    let with = |code: &str, change: &dyn Fn(&mut CodeRequest)| {
        let mut req = request(code);
        change(&mut req);
        req
    };
    type Change = Box<dyn Fn(&mut CodeRequest)>;
    let cases: Vec<(&str, u16, &str, Change)> = vec![
        ("no code", 400, "invalid_request", Box::new(|r| r.code = None)),
        ("an empty code", 400, "invalid_request", Box::new(|r| r.code = Some(String::new()))),
        ("no redirect_uri", 400, "invalid_request", Box::new(|r| r.redirect_uri = None)),
        ("no code_verifier", 400, "invalid_request", Box::new(|r| r.code_verifier = None)),
        ("no client_id", 400, "invalid_request", Box::new(|r| r.client_id = None)),
        ("an app nobody registered", 401, "invalid_client", Box::new(|r| r.client_id = Some("stranger".into()))),
        ("another registered app", 400, "invalid_grant", Box::new(|r| r.client_id = Some("other".into()))),
        ("another redirect_uri", 400, "invalid_grant", Box::new(|r| r.redirect_uri = Some("https://app.example/other".into()))),
        ("another verifier", 400, "invalid_grant", Box::new(|r| r.code_verifier = Some("x".repeat(43)))),
        ("the challenge as the verifier", 400, "invalid_grant", Box::new(|r| r.code_verifier = Some(CHALLENGE.into()))),
        ("not a code", 400, "invalid_grant", Box::new(|r| r.code = Some("nonsense".into()))),
    ];
    for (what, status, error, change) in &cases {
        let code = codes.issue(grant(Some("p1")), now);
        let (response, outcome) = exchanged(&exchange(&codes, None), &with(&code, change), now).await;
        assert_eq!(outcome, Exchanged::Refused, "{what}");
        let (got, body, cache, _) = read(response).await;
        assert_eq!((got, body["error"].as_str(), cache.as_str()), (*status, Some(*error), "no-store"), "{what}: {body}");
        assert!(body.get("access_token").is_none(), "{what}: {body}");
    }
    // Too late.
    let code = codes.issue(grant(Some("p1")), now);
    let (response, outcome) = exchanged(&exchange(&codes, None), &request(&code), now + 60).await;
    assert_eq!(outcome, Exchanged::Refused);
    assert_eq!(read(response).await.1["error"], "invalid_grant");
    // Twice: the second gets nothing, and the server learns which grant.
    let code = codes.issue(grant(Some("p1")), now);
    assert!(matches!(exchanged(&exchange(&codes, None), &request(&code), now).await.1, Exchanged::Issued(_)));
    let (response, outcome) = exchanged(&exchange(&codes, None), &request(&code), now + 1).await;
    assert_eq!(outcome, Exchanged::Reused { grant_id: "grant-1".into(), revoked: false }, "no refresh token: nothing kept to revoke");
    let (status, body, ..) = read(response).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")), "{body}");
    assert!(body.get("access_token").is_none(), "{body}");
    // The answers for a code unknown, not this app's and shown twice read
    // the same to the app.
    let description = |b: &Value| b["error_description"].as_str().unwrap().to_string();
    let code = codes.issue(grant(None), now);
    let (unknown, _) = exchanged(&exchange(&codes, None), &request("nonsense"), now).await;
    let (not_bound, _) = exchanged(&exchange(&codes, None), &with(&code, &|r| r.client_id = Some("other".into())), now).await;
    assert_eq!(description(&read(unknown).await.1), description(&body));
    assert_eq!(description(&read(not_bound).await.1), description(&body));
}

fn claims_of(body: &Value) -> Value {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_audience(&[AUDIENCE]);
    validation.set_issuer(&[ISSUER]);
    validation.validate_exp = false;
    decode::<Value>(body["access_token"].as_str().unwrap(), &DecodingKey::from_secret(SECRET.as_bytes()), &validation).unwrap().claims
}

/// A consent with `offline_access` gives a refresh token with the access
/// token; without the scope there is none. A refresh gives the next access
/// token, as the first was (the patient, the user, the grant) and for the
/// same scopes when none is asked, with the refresh token that replaces the
/// one shown.
#[tokio::test]
async fn a_refresh_token_comes_with_its_scope_and_gets_the_next_tokens() {
    let (codes, grants) = (Codes::new(), Grants::in_memory());
    let now = 1_800_000_000;
    let exchange = exchange_with(&codes, &grants, None);
    // Without the scope: no refresh token, and nothing kept.
    let code = codes.issue(grant(Some("p1")), now);
    let (_, body, ..) = read(exchanged(&exchange, &request(&code), now).await.0).await;
    assert!(body.get("refresh_token").is_none(), "{body}");
    assert!(!grants.is_live("grant-1", now).unwrap());

    let code = codes.issue(grant_with("offline_access"), now);
    let (status, first, ..) = read(exchanged(&exchange, &request(&code), now).await.0).await;
    assert_eq!(status, 200, "{first}");
    let token = first["refresh_token"].as_str().expect("a refresh token").to_string();
    assert_eq!(token.len(), 43, "256 bits");
    assert!(!first["access_token"].as_str().unwrap().contains(&token));
    assert!(grants.is_live("grant-1", now).unwrap());

    let (response, outcome) = refreshed(&exchange, &refresh(&token), now + 1000).await;
    assert_eq!(outcome, Refreshed::Issued { grant_id: "grant-1".into(), user: "drsmith".into(), client_id: "app".into() });
    let (status, body, cache, pragma) = read(response).await;
    assert_eq!((status, cache.as_str(), pragma.as_str()), (200, "no-store", "no-cache"), "{body}");
    assert_eq!((&body["token_type"], &body["expires_in"], &body["patient"]), (&first["token_type"], &first["expires_in"], &first["patient"]));
    assert_eq!(body["scope"], first["scope"], "no scope asked: the same as the first token's");
    let next = body["refresh_token"].as_str().expect("the next refresh token");
    assert_ne!(next, token);
    assert_ne!(body["access_token"], first["access_token"]);
    let (was, is) = (claims_of(&first), claims_of(&body));
    for claim in ["sub", "client_id", "fhirUser", "patient", "grant", "scope", "aud", "iss"] {
        assert_eq!(is[claim], was[claim], "{claim}");
    }
    assert_eq!((is["iat"].as_u64(), is["exp"].as_u64()), (Some(now + 1000), Some(now + 1300)));

    // Fewer scopes asked: that access token has them, and the answer says so.
    let mut fewer = refresh(next);
    fewer.scope = Some("patient/Observation.rs".into());
    let (status, body, ..) = read(refreshed(&exchange, &fewer, now + 2000).await.0).await;
    assert_eq!((status, body["scope"].as_str()), (200, Some("patient/Observation.rs")), "{body}");
    assert_eq!(claims_of(&body)["scope"], "patient/Observation.rs");
    // The one after, asking nothing, has the grant's again.
    let (_, body, ..) = read(refreshed(&exchange, &refresh(body["refresh_token"].as_str().unwrap()), now + 3000).await.0).await;
    assert_eq!(body["scope"], first["scope"]);
    // Thirty days after the consent, and not after the last refresh, it ends.
    let last = body["refresh_token"].as_str().unwrap();
    let (response, outcome) = refreshed(&exchange, &refresh(last), now + OFFLINE_SECS).await;
    assert_eq!(outcome, Refreshed::Refused);
    assert_eq!(read(response).await.1["error"], "invalid_grant");
}

/// What a refresh refuses, and that each refusal gives no token; a refresh
/// token shown twice ends its grant, and so does its code shown twice.
#[tokio::test]
async fn a_refresh_token_not_this_app_s_widened_or_shown_twice_gets_nothing() {
    let (codes, grants) = (Codes::new(), Grants::in_memory());
    let now = 1_800_000_000;
    let exchange = exchange_with(&codes, &grants, None);
    let issue = |id: &str| {
        let mut grant = grant_with("offline_access");
        grant.id = id.to_string();
        codes.issue(grant, now)
    };
    let (response, _) = exchanged(&exchange, &request(&issue("g1")), now).await;
    let token = read(response).await.1["refresh_token"].as_str().unwrap().to_string();
    type Change = Box<dyn Fn(&mut RefreshRequest)>;
    let cases: Vec<(&str, u16, &str, Change)> = vec![
        ("no refresh_token", 400, "invalid_request", Box::new(|r| r.refresh_token = None)),
        ("no client_id", 400, "invalid_request", Box::new(|r| r.client_id = None)),
        ("an app nobody registered", 401, "invalid_client", Box::new(|r| r.client_id = Some("stranger".into()))),
        ("another registered app", 400, "invalid_grant", Box::new(|r| r.client_id = Some("other".into()))),
        ("not a token", 400, "invalid_grant", Box::new(|r| r.refresh_token = Some("nonsense".into()))),
        ("a scope not granted", 400, "invalid_scope", Box::new(|r| r.scope = Some("patient/Observation.rs patient/Patient.rs".into()))),
        ("a wider scope", 400, "invalid_scope", Box::new(|r| r.scope = Some("patient/*.rs".into()))),
    ];
    for (what, status, error, change) in &cases {
        let mut req = refresh(&token);
        change(&mut req);
        let (response, outcome) = refreshed(&exchange, &req, now + 10).await;
        assert_eq!(outcome, Refreshed::Refused, "{what}");
        let (got, body, cache, _) = read(response).await;
        assert_eq!((got, body["error"].as_str(), cache.as_str()), (*status, Some(*error), "no-store"), "{what}: {body}");
        assert!(body.get("access_token").is_none() && body.get("refresh_token").is_none(), "{what}: {body}");
    }
    // None of those used the token up.
    let (_, body, ..) = read(refreshed(&exchange, &refresh(&token), now + 20).await.0).await;
    let next = body["refresh_token"].as_str().expect("still good").to_string();
    // Shown a second time: nothing, the grant ended, and the next token with it.
    let (response, outcome) = refreshed(&exchange, &refresh(&token), now + 30).await;
    assert_eq!(outcome, Refreshed::Reused { grant_id: "g1".into() });
    let (status, body, ..) = read(response).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")), "{body}");
    let (response, outcome) = refreshed(&exchange, &refresh(&next), now + 40).await;
    assert_eq!(outcome, Refreshed::Refused);
    // Unknown, ended and shown twice read the same to the app.
    assert_eq!(read(response).await.1, body);
    assert_eq!(read(refreshed(&exchange, &refresh("nonsense"), now + 40).await.0).await.1, body);

    // A code shown twice ends the grant it made: the refresh token the
    // first showing got is no good after the second.
    let code = issue("g2");
    let (response, _) = exchanged(&exchange, &request(&code), now).await;
    let token = read(response).await.1["refresh_token"].as_str().unwrap().to_string();
    let (_, outcome) = exchanged(&exchange, &request(&code), now + 1).await;
    assert_eq!(outcome, Exchanged::Reused { grant_id: "g2".into(), revoked: true });
    assert_eq!(refreshed(&exchange, &refresh(&token), now + 2).await.1, Refreshed::Refused);
    assert_eq!(grants.ended_why("g2").unwrap().as_deref(), Some("code-reused"));
}

/// `online_access`: a refresh token that ends with the login session the
/// consent was given in, whatever `refresh_token_days` is.
#[tokio::test]
async fn an_online_refresh_token_ends_with_the_session() {
    let (codes, grants) = (Codes::new(), Grants::in_memory());
    let now = 1_800_000_000;
    let exchange = exchange_with(&codes, &grants, None);
    let code = codes.issue(grant_with("online_access"), now);
    let (_, body, ..) = read(exchanged(&exchange, &request(&code), now).await.0).await;
    let token = body["refresh_token"].as_str().expect("a refresh token").to_string();
    let session_ends = now + 8 * 3600;
    let (_, body, ..) = read(refreshed(&exchange, &refresh(&token), session_ends - 1).await.0).await;
    let next = body["refresh_token"].as_str().expect("within the session").to_string();
    assert_eq!(refreshed(&exchange, &refresh(&next), session_ends).await.1, Refreshed::Refused);
    // And at a logout.
    let mut grant = grant_with("online_access");
    grant.id = "g2".into();
    let code = codes.issue(grant, now);
    let (_, body, ..) = read(exchanged(&exchange, &request(&code), now).await.0).await;
    // (The first grant is of the same session, and is live at this moment.)
    assert_eq!(grants.end_session(session_mark("session-1"), now + 60).unwrap(), ["grant-1", "g2"]);
    assert_eq!(refreshed(&exchange, &refresh(body["refresh_token"].as_str().unwrap()), now + 61).await.1, Refreshed::Refused);
    // A grant with both scopes is the longer one's.
    let mut grant = grant_with("online_access");
    grant.scopes.push("offline_access".into());
    grant.id = "g3".into();
    let code = codes.issue(grant, now);
    let (_, body, ..) = read(exchanged(&exchange, &request(&code), now).await.0).await;
    assert!(matches!(refreshed(&exchange, &refresh(body["refresh_token"].as_str().unwrap()), session_ends + 1).await.1, Refreshed::Issued { .. }));
}

/// The encounter of a launch is said in the token response to a grant that
/// has a scope for it (`launch` or `launch/encounter`), at the exchange and
/// at a refresh, and not to one without.
#[tokio::test]
async fn the_encounter_of_a_launch_comes_with_a_scope_that_asks_for_it() {
    let (codes, grants) = (Codes::new(), Grants::in_memory());
    let now = 1_800_000_000;
    let exchange = exchange_with(&codes, &grants, None);
    for (n, (scopes, said)) in [(vec!["launch"], true), (vec!["launch/encounter", "patient/Observation.rs"], true), (vec!["launch/patient", "patient/Observation.rs"], false)].into_iter().enumerate() {
        let mut grant = grant(Some("p1"));
        grant.id = format!("g{n}");
        grant.encounter = Some("e1".into());
        grant.scopes = scopes.iter().map(|s| s.to_string()).chain(["offline_access".to_string()]).collect();
        let code = codes.issue(grant, now);
        let (status, body, ..) = read(exchanged(&exchange, &request(&code), now).await.0).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body.get("encounter").and_then(Value::as_str), said.then_some("e1"), "{scopes:?}: {body}");
        assert_eq!(body["patient"], "p1");
        let (_, body, ..) = read(refreshed(&exchange, &refresh(body["refresh_token"].as_str().unwrap()), now + 10).await.0).await;
        assert_eq!(body.get("encounter").and_then(Value::as_str), said.then_some("e1"), "at a refresh, {scopes:?}: {body}");
    }
    // A launch with no encounter: none said, whatever the scope.
    let mut grant = grant(Some("p1"));
    grant.scopes = vec!["launch".into()];
    let code = codes.issue(grant, now);
    let (_, body, ..) = read(exchanged(&exchange, &request(&code), now).await.0).await;
    assert!(body.get("encounter").is_none(), "{body}");
}
