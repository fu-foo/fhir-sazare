//! `POST /token` with `authorization_code`, for a public app
//! (design/smart-authorization.md, §5.4), asked with no server around it.

use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use sazare_authz::code::{CodeExchange, CodeRequest, Codes, Exchanged, Grant};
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
    }
}

fn exchange<'a>(codes: &'a Codes, ttl: Option<u64>) -> CodeExchange<'a> {
    CodeExchange { public_apps: &["app", "other"], secret: SECRET, issuer: ISSUER, audience: AUDIENCE, token_ttl_secs: ttl, codes }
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
    let (response, outcome) = exchange(&codes, None).token(&request(&code), now + 5);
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
        let (response, _) = exchange(&codes, ttl).token(&request(&code), now);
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
        let (response, outcome) = exchange(&codes, None).token(&with(&code, change), now);
        assert_eq!(outcome, Exchanged::Refused, "{what}");
        let (got, body, cache, _) = read(response).await;
        assert_eq!((got, body["error"].as_str(), cache.as_str()), (*status, Some(*error), "no-store"), "{what}: {body}");
        assert!(body.get("access_token").is_none(), "{what}: {body}");
    }
    // Too late.
    let code = codes.issue(grant(Some("p1")), now);
    let (response, outcome) = exchange(&codes, None).token(&request(&code), now + 60);
    assert_eq!(outcome, Exchanged::Refused);
    assert_eq!(read(response).await.1["error"], "invalid_grant");
    // Twice: the second gets nothing, and the server learns which grant.
    let code = codes.issue(grant(Some("p1")), now);
    assert!(matches!(exchange(&codes, None).token(&request(&code), now).1, Exchanged::Issued(_)));
    let (response, outcome) = exchange(&codes, None).token(&request(&code), now + 1);
    assert_eq!(outcome, Exchanged::Reused { grant_id: "grant-1".into() });
    let (status, body, ..) = read(response).await;
    assert_eq!((status, body["error"].as_str()), (400, Some("invalid_grant")), "{body}");
    assert!(body.get("access_token").is_none(), "{body}");
    // The answers for a code unknown, not this app's and shown twice read
    // the same to the app.
    let description = |b: &Value| b["error_description"].as_str().unwrap().to_string();
    let code = codes.issue(grant(None), now);
    let (unknown, _) = exchange(&codes, None).token(&request("nonsense"), now);
    let (not_bound, _) = exchange(&codes, None).token(&with(&code, &|r| r.client_id = Some("other".into())), now);
    assert_eq!(description(&read(unknown).await.1), description(&body));
    assert_eq!(description(&read(not_bound).await.1), description(&body));
}
