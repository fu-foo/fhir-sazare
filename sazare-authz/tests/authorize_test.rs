//! The check of an authorization request (design/smart-authorization.md,
//! §5.2), and the threats of §7 it is there for: an open redirect, a
//! parameter sent twice, PKCE left out or downgraded.

use sazare_authz::authorize::{check, pkce_matches, App, Refusal, Request};

const BASE: &str = "https://fhir.example/fhir";
const CALLBACK: &str = "https://app.example/callback";
/// RFC 7636, Appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

fn uris() -> Vec<String> {
    vec![CALLBACK.to_string(), "https://app.example/other?tenant=1".to_string()]
}

/// A request that passes.
fn good() -> Vec<(String, String)> {
    [
        ("response_type", "code"),
        ("client_id", "app"),
        ("redirect_uri", CALLBACK),
        ("scope", "launch/patient openid fhirUser patient/Observation.rs"),
        ("state", "st-ate"),
        ("aud", BASE),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
    ]
    .iter()
    .map(|(n, v)| (n.to_string(), v.to_string()))
    .collect()
}

/// `good()` with `name` set to `value`, or taken out for `None`.
fn with(name: &str, value: Option<&str>) -> Vec<(String, String)> {
    let mut params: Vec<_> = good().into_iter().filter(|(n, _)| n != name).collect();
    if let Some(value) = value {
        params.push((name.to_string(), value.to_string()));
    }
    params
}

fn ask(params: &[(String, String)]) -> Result<Request, Refusal> {
    let uris = uris();
    let other = vec!["https://other.example/cb".to_string()];
    let apps = [App { client_id: "app", redirect_uris: &uris }, App { client_id: "other", redirect_uris: &other }];
    check(params, &apps, BASE, &sazare_authz::launch::Launches::new(), 1_800_000_000)
}

/// The error code a refusal sends back to the app, or `page` for one shown
/// here.
fn outcome(params: &[(String, String)]) -> String {
    match ask(params) {
        Ok(_) => "ok".into(),
        Err(Refusal::Page(_)) => "page".into(),
        Err(Refusal::Redirect { error, redirect_uri, .. }) => {
            assert!(uris().contains(&redirect_uri), "sent back to an address not registered: {redirect_uri}");
            error.into()
        }
    }
}

#[test]
fn a_request_that_passes_is_kept_as_asked() {
    let request = ask(&good()).unwrap();
    assert_eq!(
        request,
        Request {
            client_id: "app".into(),
            redirect_uri: CALLBACK.into(),
            state: "st-ate".into(),
            code_challenge: CHALLENGE.into(),
            scopes: ["launch/patient", "openid", "fhirUser", "patient/Observation.rs"].map(String::from).to_vec(),
            nonce: None,
            launch: None,
        }
    );
    // In any order, with a nonce, a scope asked twice, more than one space,
    // and the base URL written with its trailing slash.
    let mut params = with("scope", Some("openid  openid patient/Observation.rs "));
    params.push(("nonce".into(), "n-1".into()));
    params.retain(|(n, _)| n != "aud");
    params.push(("aud".into(), format!("{BASE}/")));
    params.reverse();
    let request = ask(&params).unwrap();
    assert_eq!(request.scopes, ["openid", "patient/Observation.rs"]);
    assert_eq!(request.nonce.as_deref(), Some("n-1"));
    // The other address registered for the app, the same string.
    assert_eq!(outcome(&with("redirect_uri", Some("https://app.example/other?tenant=1"))), "ok");
}

/// Open redirect (§7): until the app and the address are known to be
/// registered, whole-string, the answer is a page, whatever else is wrong or
/// right with the request. Nothing an attacker puts in a link to
/// `/authorize` makes this server send the browser to an address of theirs.
#[test]
fn nothing_is_sent_to_an_address_that_isn_t_registered_for_the_app() {
    for (what, params) in [
        ("no client_id", with("client_id", None)),
        ("an empty client_id", with("client_id", Some(""))),
        ("an unknown app", with("client_id", Some("stranger"))),
        ("a client_id that differs by case", with("client_id", Some("App"))),
        ("no redirect_uri", with("redirect_uri", None)),
        ("an empty redirect_uri", with("redirect_uri", Some(""))),
        ("another site", with("redirect_uri", Some("https://evil.example/callback"))),
        ("another app's address", with("redirect_uri", Some("https://other.example/cb"))),
        ("a path under the registered one", with("redirect_uri", Some("https://app.example/callback/more"))),
        ("the registered one with a query", with("redirect_uri", Some("https://app.example/callback?next=https://evil.example"))),
        ("the registered one with a fragment", with("redirect_uri", Some("https://app.example/callback#x"))),
        ("the registered one with a trailing slash", with("redirect_uri", Some("https://app.example/callback/"))),
        ("the registered one in another case", with("redirect_uri", Some("https://APP.example/callback"))),
        ("the registered one with a port", with("redirect_uri", Some("https://app.example:443/callback"))),
        ("the registered one with user info", with("redirect_uri", Some("https://app.example@evil.example/callback"))),
        ("a prefix of the registered one", with("redirect_uri", Some("https://app.example/call"))),
        ("the registered one, percent-encoded", with("redirect_uri", Some("https://app.example/%63allback"))),
    ] {
        // Whatever else the request holds: also one wrong in every later way.
        let mut worse: Vec<_> = params.iter().filter(|(n, _)| matches!(n.as_str(), "client_id" | "redirect_uri")).cloned().collect();
        worse.push(("response_type".into(), "token".into()));
        for request in [params, worse] {
            let refusal = ask(&request).unwrap_err();
            assert!(matches!(refusal, Refusal::Page(_)), "{what}: {refusal:?}");
            assert_eq!(refusal.location(), None, "{what}");
        }
    }
}

/// A parameter sent twice (§7) is refused before anything else, on a page:
/// any parameter, also one this server doesn't read, with the same value or
/// another, and also when everything else would send the answer to the app.
#[test]
fn a_parameter_sent_twice_is_refused_on_a_page() {
    for name in ["client_id", "redirect_uri", "state", "scope", "response_type", "aud", "code_challenge", "code_challenge_method", "unknown"] {
        for second in ["", "another", CALLBACK, "app", "code", "S256"] {
            let mut params = with(name, Some("first"));
            params.push((name.to_string(), second.to_string()));
            assert_eq!(outcome(&params), "page", "{name} twice, the second `{second}`");
            // The second put first.
            params.rotate_right(1);
            assert_eq!(outcome(&params), "page", "{name} twice, the second `{second}` first");
        }
    }
    // The good request with one parameter said again, the same.
    for (name, value) in good() {
        let mut params = good();
        params.push((name.clone(), value));
        assert_eq!(outcome(&params), "page", "{name} repeated");
    }
    // The page names the parameter, and nothing of it that isn't a name's.
    let mut params = good();
    params.push(("<script>alert(1)</script>".into(), "x".into()));
    params.push(("<script>alert(1)</script>".into(), "x".into()));
    let Err(Refusal::Page(said)) = ask(&params) else { panic!("not a page") };
    assert!(said.contains("scriptalert1script") && !said.contains('<') && !said.contains('('), "{said}");
}

/// What goes back to the app, each with its code, and in the design's order
/// where two things are wrong.
#[test]
fn what_is_wrong_past_the_address_goes_back_to_the_app_as_an_error() {
    for (want, what, params) in [
        ("invalid_request", "no state", with("state", None)),
        ("invalid_request", "an empty state", with("state", Some(""))),
        ("invalid_request", "no response_type", with("response_type", None)),
        ("unsupported_response_type", "the implicit flow", with("response_type", Some("token"))),
        ("unsupported_response_type", "a hybrid flow", with("response_type", Some("code id_token"))),
        ("unsupported_response_type", "Code", with("response_type", Some("Code"))),
        ("request_not_supported", "a request object", with("request", Some("eyJ"))),
        ("request_uri_not_supported", "a request object by reference", with("request_uri", Some("https://app.example/r"))),
        ("invalid_request", "no aud", with("aud", None)),
        ("invalid_request", "another server's aud", with("aud", Some("https://other.example/fhir"))),
        ("invalid_request", "the aud's host alone", with("aud", Some("https://fhir.example"))),
        ("invalid_request", "a longer aud", with("aud", Some("https://fhir.example/fhir/Patient"))),
        ("invalid_request", "two trailing slashes", with("aud", Some("https://fhir.example/fhir//"))),
        ("invalid_request", "no code_challenge", with("code_challenge", None)),
        ("invalid_request", "an empty code_challenge", with("code_challenge", Some(""))),
        ("invalid_request", "a short code_challenge", with("code_challenge", Some(&CHALLENGE[..42]))),
        ("invalid_request", "a long code_challenge", with("code_challenge", Some(&"a".repeat(129)))),
        ("invalid_request", "a code_challenge with padding", with("code_challenge", Some(&format!("{}=", &CHALLENGE[..43])))),
        ("invalid_request", "a code_challenge in base64, not base64url", with("code_challenge", Some(&CHALLENGE.replace('-', "+")))),
        ("invalid_request", "no code_challenge_method", with("code_challenge_method", None)),
        ("invalid_request", "plain", with("code_challenge_method", Some("plain"))),
        ("invalid_request", "s256", with("code_challenge_method", Some("s256"))),
        ("invalid_scope", "no scope", with("scope", None)),
        ("invalid_scope", "an empty scope", with("scope", Some("  "))),
        ("invalid_request", "a launch this server didn't make", with("launch", Some("xyz"))),
        ("invalid_request", "an empty launch", with("launch", Some(""))),
    ] {
        assert_eq!(outcome(&params), want, "{what}");
    }
    // The order: the state before the rest, a request object before the
    // response type, and so on down the list.
    let both = |a: (&str, Option<&str>), b: (&str, Option<&str>)| {
        let mut params: Vec<_> = good().into_iter().filter(|(n, _)| n != a.0 && n != b.0).collect();
        for (name, value) in [a, b] {
            if let Some(value) = value {
                params.push((name.to_string(), value.to_string()));
            }
        }
        params
    };
    let Err(Refusal::Redirect { description, .. }) = ask(&both(("state", None), ("response_type", Some("token")))) else { panic!() };
    assert_eq!(description, "state is required");
    assert_eq!(outcome(&both(("request", Some("x")), ("response_type", Some("token")))), "request_not_supported");
    assert_eq!(outcome(&both(("response_type", Some("token")), ("code_challenge", None))), "unsupported_response_type");
    assert_eq!(outcome(&both(("code_challenge_method", Some("plain")), ("scope", None))), "invalid_request");
}

/// The answer to the app is at its registered address, with the error, and
/// its `state` exactly as sent; a query the address already has is kept.
#[test]
fn an_error_comes_back_at_the_registered_address_with_the_state_exact() {
    let state = "a b&c=d#e%20f+g/日本";
    let mut params = with("state", Some(state));
    params.retain(|(n, _)| n != "response_type");
    params.push(("response_type".into(), "token".into()));
    let refusal = ask(&params).unwrap_err();
    let location = refusal.location().unwrap();
    let url = url::Url::parse(&location).unwrap();
    assert_eq!(format!("{}://{}{}", url.scheme(), url.host_str().unwrap(), url.path()), CALLBACK);
    let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    assert_eq!(pairs[0], ("error".into(), "unsupported_response_type".into()));
    assert_eq!(pairs[1].0, "error_description");
    assert_eq!(pairs[2], ("state".into(), state.into()));
    assert_eq!((pairs.len(), url.fragment()), (3, None), "{location}");

    // An address registered with a query: kept, the error after it.
    params.retain(|(n, _)| n != "redirect_uri");
    params.push(("redirect_uri".into(), "https://app.example/other?tenant=1".into()));
    let location = ask(&params).unwrap_err().location().unwrap();
    assert!(location.starts_with("https://app.example/other?tenant=1&error=unsupported_response_type&"), "{location}");

    // Without a state none is sent back.
    let location = ask(&with("state", None)).unwrap_err().location().unwrap();
    assert!(location.contains("error=invalid_request") && !location.contains("state="), "{location}");
}

/// PKCE (§7): the verifier is the one the challenge was made from, by S256
/// and nothing else.
#[test]
fn the_verifier_is_the_one_the_challenge_was_made_from() {
    assert!(pkce_matches(CHALLENGE, VERIFIER), "RFC 7636's example");
    let other = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXl";
    for (what, challenge, verifier) in [
        ("another verifier", CHALLENGE, other),
        // `plain`: the challenge is the verifier itself.
        ("the challenge as its own verifier", CHALLENGE, CHALLENGE),
        ("the verifier as its own challenge", VERIFIER, VERIFIER),
        ("an empty verifier", CHALLENGE, ""),
        ("an empty challenge", "", VERIFIER),
        ("both empty", "", ""),
        ("a verifier cut short", CHALLENGE, &VERIFIER[..42]),
        ("a challenge cut short", &CHALLENGE[..42], VERIFIER),
        ("a challenge with padding", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM=", VERIFIER),
        ("a challenge in another case", "e9melhoa2owvfremtjguchaoek1t8urwbugjsstw-cm", VERIFIER),
        ("a verifier with a space after it", CHALLENGE, "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk "),
    ] {
        assert!(!pkce_matches(challenge, verifier), "{what}");
    }
    // A verifier of the longest length, and one past it or with a character
    // a verifier can't hold, whose challenge is otherwise right.
    use base64::Engine;
    use sha2::Digest;
    let challenge_of = |v: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(v.as_bytes()));
    let longest = "a-._~".repeat(26)[..128].to_string();
    assert!(pkce_matches(&challenge_of(&longest), &longest));
    let too_long = "a".repeat(129);
    assert!(!pkce_matches(&challenge_of(&too_long), &too_long));
    let with_slash = format!("{}/", &VERIFIER[..42]);
    assert!(!pkce_matches(&challenge_of(&with_slash), &with_slash));
}

/// A request that names a launch: one this server made, for this app,
/// within its five minutes, once. The request then carries what the launch
/// is for. Named by another app it is refused and the launch stays for its
/// own; every refusal goes to the app's `redirect_uri`.
#[test]
fn a_launch_is_named_by_its_app_once_and_the_request_is_for_what_it_holds() {
    use sazare_authz::launch::{Launch, Launches, LAUNCH_LIFE_SECS};
    let (uris, other) = (uris(), vec!["https://other.example/cb".to_string()]);
    let apps = [App { client_id: "app", redirect_uris: &uris }, App { client_id: "other", redirect_uris: &other }];
    let launches = Launches::new();
    let now = 1_800_000_000;
    let made = Launch { user: "drsmith".into(), client_id: "app".into(), patient: "a".into(), encounter: Some("e1".into()) };
    let id = launches.make(made.clone(), now);
    let naming = |id: &str| with("launch", Some(id));
    // Another app names it: refused, at that app's own address.
    let mut theirs = naming(&id);
    for (name, value) in theirs.iter_mut() {
        match name.as_str() {
            "client_id" => *value = "other".into(),
            "redirect_uri" => *value = "https://other.example/cb".into(),
            _ => {}
        }
    }
    match check(&theirs, &apps, BASE, &launches, now + 1) {
        Err(Refusal::Redirect { redirect_uri, error, .. }) => assert_eq!((redirect_uri.as_str(), error), ("https://other.example/cb", "invalid_request")),
        other => panic!("another app's: {other:?}"),
    }
    // Its own app: the request is for the launch's patient and encounter.
    let request = check(&naming(&id), &apps, BASE, &launches, now + 2).expect("its own app");
    assert_eq!(request.launch, Some(made.clone()));
    // Once.
    assert!(matches!(check(&naming(&id), &apps, BASE, &launches, now + 3), Err(Refusal::Redirect { error: "invalid_request", .. })));
    // A request refused before the launch is looked at (step 7) leaves it.
    let id = launches.make(made.clone(), now);
    let mut no_pkce = naming(&id);
    no_pkce.retain(|(n, _)| n != "code_challenge");
    assert!(check(&no_pkce, &apps, BASE, &launches, now).is_err());
    assert_eq!(check(&naming(&id), &apps, BASE, &launches, now).unwrap().launch, Some(made.clone()));
    // Past its five minutes.
    let id = launches.make(made, now);
    assert!(check(&naming(&id), &apps, BASE, &launches, now + LAUNCH_LIFE_SECS).is_err());
    // No launch named: none in the request.
    assert_eq!(check(&good(), &apps, BASE, &launches, now).unwrap().launch, None);
}
