//! The token endpoint's URL: the `aud` a client's assertion must name, and
//! what discovery publishes. From two settings, which the server hands over
//! ([`Urls`]); this crate reads no configuration file.

/// The two settings the token endpoint's URL is read from, of a server with
/// `auth.smart` (without it there is no `/token`, and nothing here is asked).
#[derive(Clone, Copy)]
pub struct Urls<'a> {
    /// `auth.smart.token_endpoint`.
    pub token_endpoint: Option<&'a str>,
    /// `auth.jwt.issuer`.
    pub issuer: Option<&'a str>,
}

/// The token endpoint as configured: `auth.smart.token_endpoint`, else
/// `<auth.jwt.issuer>/token` (a trailing `/` of the issuer dropped). `None`
/// without either.
fn configured_token_endpoint(urls: Urls) -> Option<String> {
    urls.token_endpoint
        .map(str::to_string)
        .or_else(|| urls.issuer.map(|i| format!("{}/token", i.trim_end_matches('/'))))
}

/// The URL of this server's token endpoint, the `aud` a client assertion
/// must name: the configured one ([`configured_token_endpoint`]) in the
/// WHATWG URL's normal form (`HTTPS://Fhir.Example:443/token` is
/// `https://fhir.example/token`), the one published. With `auth.smart`, the
/// configuration is refused at start unless this is an absolute http(s) URL
/// with a host and no query, fragment or credentials
/// ([`token_endpoint_problem`]).
pub fn token_endpoint(urls: Urls) -> Option<String> {
    let url = configured_token_endpoint(urls)?;
    Some(reqwest::Url::parse(&url).map(String::from).unwrap_or(url))
}

/// The `aud` values an assertion may name: the token endpoint, and through
/// 0.32.x also the form configured when it differs (0.32.0 published and
/// compared that form, and clients may have kept it). 0.33.0 accepts only the
/// normal form: an e2e test fails once the version is 0.33, to remove this.
pub fn token_endpoint_audiences(urls: Urls) -> Vec<String> {
    let mut auds: Vec<String> = token_endpoint(urls).into_iter().collect();
    if let Some(raw) = configured_token_endpoint(urls).filter(|raw| !auds.contains(raw)) {
        auds.push(raw);
    }
    auds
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
pub fn token_endpoint_problem(urls: Urls) -> Option<String> {
    let Some(url) = configured_token_endpoint(urls) else {
        return Some(
            "auth.smart needs its token endpoint's URL, the `aud` a client's assertion must name: \
             set auth.smart.token_endpoint (or auth.jwt.issuer, which gives <issuer>/token)"
                .to_string(),
        );
    };
    let from = if urls.token_endpoint.is_some() {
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
pub fn token_endpoint_note(urls: Urls) -> Option<String> {
    if token_endpoint_problem(urls).is_some() {
        return None;
    }
    let url = configured_token_endpoint(urls)?;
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

