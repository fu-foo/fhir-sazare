//! The boundary (design/smart-authorization.md, §4): the token endpoint
//! answers with no server around it, from what it is handed.

use axum::http::StatusCode;
use jsonwebtoken::{encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use sazare_authz::{is_failed_attempt, BackendServices, Client, SeenAssertions, TokenRequest, Urls};
use serde_json::{json, Value};

const PEM: &str = include_str!("fixtures/client_es384.pem");
const JWK: &str = r#"{"kty":"EC","crv":"P-384","use":"sig","kid":"es384-1","x":"r4-nChV_f45qrceprdYaqB7h0TVyACPIKLxCgprXwvJ4RXrxy_X6ge1PGzxx_NEy","y":"lOffMoO9-uE_bFJNQxh58huqRErZaTtbJNsdDi1hi9mrELbBYa0oY21f1PNMM-eK"}"#;
const SECRET: &str = "authz-boundary-test-secret-0123456789abcdef";
const TOKEN_ENDPOINT: &str = "https://authz.test/token";

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

fn assertion(client_id: &str, jti: &str) -> String {
    let mut header = Header::new(Algorithm::ES384);
    header.kid = Some("es384-1".into());
    let claims = json!({"iss": client_id, "sub": client_id, "aud": TOKEN_ENDPOINT, "exp": now() + 300, "jti": jti});
    encode(&header, &claims, &EncodingKey::from_ec_pem(PEM.as_bytes()).unwrap()).unwrap()
}

fn request(assertion: &str) -> TokenRequest {
    serde_json::from_value(json!({
        "grant_type": "client_credentials",
        "client_assertion_type": "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
        "client_assertion": assertion,
        "scope": "system/Patient.read system/Observation.read",
    }))
    .unwrap()
}

async fn answer(response: axum::response::Response) -> (StatusCode, Value) {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn the_token_endpoint_answers_without_a_server() {
    let jwks = json!({"keys": [serde_json::from_str::<Value>(JWK).unwrap()]});
    let allowed = ["system/Patient.read".to_string()];
    let seen = SeenAssertions::started_at(now() - 3600);
    let http = reqwest::Client::new();
    let endpoint = |secret| BackendServices {
        clients: vec![Client { client_id: "backend", jwks_url: None, jwks: Some(&jwks), allowed_scopes: &allowed }],
        urls: Urls { token_endpoint: None, issuer: Some("https://authz.test") },
        secret,
        issuer: Some("https://authz.test"),
        audience: Some("https://authz.test/fhir"),
        token_ttl_secs: Some(120),
        seen: &seen,
        http: &http,
    };
    // Whatever life is handed over, a token lives an hour at most.
    let long = BackendServices { token_ttl_secs: Some(86_400), ..endpoint(Some(SECRET)) };
    let (status, body) = answer(long.token(request(&assertion("backend", "long"))).await).await;
    assert_eq!((status, body["expires_in"].as_u64()), (StatusCode::OK, Some(sazare_authz::TOKEN_LIFE_MAX)), "{body}");
    let unsaid = BackendServices { token_ttl_secs: None, ..endpoint(Some(SECRET)) };
    let (status, body) = answer(unsaid.token(request(&assertion("backend", "unsaid"))).await).await;
    assert_eq!((status, body["expires_in"].as_u64()), (StatusCode::OK, Some(sazare_authz::TOKEN_LIFE_DEFAULT)), "{body}");

    // A token: what was asked within what the client may have, signed with
    // the secret handed over, for the issuer and audience handed over.
    let first = assertion("backend", "one");
    let (status, body) = answer(endpoint(Some(SECRET)).token(request(&first)).await).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((body["scope"].as_str(), body["expires_in"].as_u64()), (Some("system/Patient.read"), Some(120)), "{body}");
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_audience(&["https://authz.test/fhir"]);
    validation.set_issuer(&["https://authz.test"]);
    let token = jsonwebtoken::decode::<Value>(
        body["access_token"].as_str().unwrap(),
        &DecodingKey::from_secret(SECRET.as_bytes()),
        &validation,
    )
    .expect("signed with the secret, for the issuer and audience")
    .claims;
    assert_eq!((token["sub"].as_str(), token["scope"].as_str()), (Some("backend"), Some("system/Patient.read")), "{token}");

    // The same assertion again: the memory handed over is what refuses it.
    let again = endpoint(Some(SECRET)).token(request(&first)).await;
    assert!(is_failed_attempt(&again));
    let (status, body) = answer(again).await;
    assert_eq!((status, body["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_client")), "{body}");

    // A client not handed over is unknown.
    let (status, body) = answer(endpoint(Some(SECRET)).token(request(&assertion("other", "two"))).await).await;
    assert_eq!((status, body["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_client")), "{body}");

    // No secret, no token: said as the server's fault, and not counted
    // against the client.
    let unsigned = endpoint(None).token(request(&assertion("backend", "three"))).await;
    assert!(!is_failed_attempt(&unsigned));
    let (status, body) = answer(unsigned).await;
    assert_eq!((status, body["error"].as_str()), (StatusCode::INTERNAL_SERVER_ERROR, Some("server_error")), "{body}");
}
