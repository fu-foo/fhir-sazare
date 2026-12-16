//! The pages of the authorization server (design/smart-authorization.md,
//! §5.3): HTML forms with no script at all, and the headers they are sent
//! with. Nothing on a page comes from a request without being escaped, and
//! the headers leave nothing to inject into: no script runs, nothing frames
//! the page, a form posts only to this server.
//!
//! The login page and the page that says a request was refused are here;
//! the consent page comes with consent. No route serves them yet.

/// Where the pages' one stylesheet is served (`style-src 'self'`: no style
/// is written in a page).
pub const STYLE_PATH: &str = "/authorize/style.css";

/// The stylesheet.
pub const STYLE: &str = "\
body{font-family:system-ui,sans-serif;max-width:28rem;margin:3rem auto;padding:0 1rem;color:#1a1a1a;background:#fff}
h1{font-size:1.3rem}
label{display:block;margin-top:1rem}
input[type=text],input[type=password]{display:block;width:100%;box-sizing:border-box;padding:.5rem;font-size:1rem}
button{margin-top:1.25rem;margin-right:.5rem;padding:.5rem 1.25rem;font-size:1rem}
fieldset{margin-top:1rem}
fieldset label{margin-top:.5rem}
h2{font-size:1.1rem;margin-bottom:.25rem}
.grant{border-top:1px solid #999;margin-top:1.5rem}
.grant button{margin-top:.25rem}
.message{padding:.75rem;border:1px solid #b00020;color:#b00020}
@media (prefers-color-scheme:dark){body{color:#eee;background:#161616}.message{border-color:#ff8a80;color:#ff8a80}}
";

/// The headers every page is sent with. `form_action` is where its forms
/// may post besides this server: none for the login page, and for the
/// consent page the origin of the request's `redirect_uri` (Chromium and
/// WebKit hold the redirect that answers a form post to `form-action`, so
/// without it the consent's redirect to the app would be stopped there).
pub fn headers(form_action: Option<&str>) -> Vec<(&'static str, String)> {
    let form_action = match form_action.and_then(origin) {
        Some(origin) => format!("'self' {origin}"),
        None => "'self'".to_string(),
    };
    vec![
        ("content-type", "text/html; charset=utf-8".to_string()),
        (
            "content-security-policy",
            format!("default-src 'none'; style-src 'self'; form-action {form_action}; frame-ancestors 'none'; base-uri 'none'"),
        ),
        ("referrer-policy", "no-referrer".to_string()),
        ("cache-control", "no-store".to_string()),
        ("x-content-type-options", "nosniff".to_string()),
        ("x-frame-options", "DENY".to_string()),
    ]
}

/// The origin of an http(s) URL (`https://app.example:8443`), as a CSP
/// source: nothing else of the URL, and nothing for what isn't one, so no
/// `;` or space from a `redirect_uri` reaches the header.
fn origin(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    origin.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:/[]".contains(&b)).then_some(origin)
}

/// Text as HTML shows it, in an element or in an attribute's quotes.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title}</title>\n<link rel=\"stylesheet\" href=\"{STYLE_PATH}\">\n</head>\n<body>\n{body}</body>\n</html>\n",
        title = escape(title)
    )
}

/// The login page: user and password, the session's form token, and the id
/// of the authorization request the login is for, when there is one.
/// `action` is this server's path the form posts to; `message` what went
/// wrong the last time (one message for every failure).
pub fn login(action: &str, form_token: &str, request_id: Option<&str>, message: Option<&str>) -> String {
    let mut body = String::from("<h1>Sign in</h1>\n");
    if let Some(message) = message {
        body += &format!("<p class=\"message\" role=\"alert\">{}</p>\n", escape(message));
    }
    body += &format!("<form method=\"post\" action=\"{}\">\n", escape(action));
    body += &format!("<input type=\"hidden\" name=\"form_token\" value=\"{}\">\n", escape(form_token));
    if let Some(request_id) = request_id {
        body += &format!("<input type=\"hidden\" name=\"request\" value=\"{}\">\n", escape(request_id));
    }
    body += "<label>User <input type=\"text\" name=\"username\" autocomplete=\"username\" autocapitalize=\"none\" required autofocus></label>\n\
             <label>Password <input type=\"password\" name=\"password\" autocomplete=\"current-password\" required></label>\n\
             <button type=\"submit\">Sign in</button>\n</form>\n";
    page("Sign in", &body)
}

/// The consent page: the app by its registered name, the user, each scope
/// offered as a checkbox in words (ticked: a subset is given by unticking),
/// the patients to pick from when the grant may name one, and two buttons.
/// The form carries the session's token and the request's id, and nothing
/// else of the request.
pub fn consent(
    action: &str,
    form_token: &str,
    request_id: &str,
    app_name: &str,
    user: &str,
    offer: &crate::consent::Offer,
    message: Option<&str>,
) -> String {
    let mut body = format!("<h1>{} asks for access</h1>\n", escape(app_name));
    body += &format!("<p>Signed in as {}.</p>\n", escape(user));
    if let Some(message) = message {
        body += &format!("<p class=\"message\" role=\"alert\">{}</p>\n", escape(message));
    }
    body += &format!("<form method=\"post\" action=\"{}\">\n", escape(action));
    body += &format!("<input type=\"hidden\" name=\"form_token\" value=\"{}\">\n", escape(form_token));
    body += &format!("<input type=\"hidden\" name=\"request\" value=\"{}\">\n", escape(request_id));
    body += "<fieldset>\n<legend>It may</legend>\n";
    for scope in &offer.scopes {
        body += &format!(
            "<label><input type=\"checkbox\" name=\"scope\" value=\"{}\" checked> {}</label>\n",
            escape(scope),
            escape(&crate::consent::describe(scope))
        );
    }
    body += "</fieldset>\n";
    if crate::scopes::needs_patient(&offer.scopes) {
        body += "<fieldset>\n<legend>For the patient</legend>\n";
        for (i, patient) in offer.patients.iter().enumerate() {
            let shown = match &patient.name {
                Some(name) => format!("{} ({})", escape(name), escape(&patient.id)),
                None => escape(&patient.id),
            };
            // The only one offered is picked already.
            let checked = if offer.patients.len() == 1 && i == 0 { " checked" } else { "" };
            body += &format!("<label><input type=\"radio\" name=\"patient\" value=\"{}\"{checked}> {shown}</label>\n", escape(&patient.id));
        }
        if offer.patients.is_empty() {
            body += "<p>No patient to choose.</p>\n";
        }
        body += "</fieldset>\n";
    }
    body += "<button type=\"submit\" name=\"decision\" value=\"allow\">Allow</button>\n\
             <button type=\"submit\" name=\"decision\" value=\"deny\">Deny</button>\n</form>\n";
    page("Allow access", &body)
}

/// An app the launch page offers.
pub struct AppChoice {
    pub client_id: String,
    pub name: String,
}

/// An encounter the launch page offers: its id, and what the directory has
/// to tell it by (its period's start, its class or type).
pub struct EncounterChoice {
    pub id: String,
    pub label: Option<String>,
}

/// The launch page's first step: the patient the app is to be opened for,
/// and the app. `action` is this server's path the form posts to.
pub fn launch(action: &str, form_token: &str, user: &str, patients: &[crate::consent::PatientChoice], apps: &[AppChoice], message: Option<&str>) -> String {
    let mut body = String::from("<h1>Open an app for a patient</h1>\n");
    body += &format!("<p>Signed in as {}.</p>\n", escape(user));
    if let Some(message) = message {
        body += &format!("<p class=\"message\" role=\"alert\">{}</p>\n", escape(message));
    }
    body += &format!("<form method=\"post\" action=\"{}\">\n", escape(action));
    body += &format!("<input type=\"hidden\" name=\"form_token\" value=\"{}\">\n", escape(form_token));
    body += "<fieldset>\n<legend>The patient</legend>\n";
    for patient in patients {
        let shown = match &patient.name {
            Some(name) => format!("{} ({})", escape(name), escape(&patient.id)),
            None => escape(&patient.id),
        };
        body += &format!("<label><input type=\"radio\" name=\"patient\" value=\"{}\" required> {shown}</label>\n", escape(&patient.id));
    }
    if patients.is_empty() {
        body += "<p>No patient to choose.</p>\n";
    }
    body += "</fieldset>\n<fieldset>\n<legend>The app</legend>\n";
    for app in apps {
        body += &format!("<label><input type=\"radio\" name=\"app\" value=\"{}\" required> {}</label>\n", escape(&app.client_id), escape(&app.name));
    }
    if apps.is_empty() {
        body += "<p>No app can be opened from here (none has a launch_uri).</p>\n";
    }
    body += "</fieldset>\n<button type=\"submit\" name=\"step\" value=\"encounter\">Next</button>\n</form>\n";
    page("Open an app", &body)
}

/// The launch page's second step: the patient and the app as chosen (kept
/// in the form, and checked again when it is posted), and the encounter:
/// none, or one of the patient's.
pub fn launch_encounter(
    action: &str,
    form_token: &str,
    patient: &crate::consent::PatientChoice,
    app: &AppChoice,
    encounters: &[EncounterChoice],
) -> String {
    let patient_shown = match &patient.name {
        Some(name) => format!("{} ({})", escape(name), escape(&patient.id)),
        None => escape(&patient.id),
    };
    let mut body = format!("<h1>Open {} for {patient_shown}</h1>\n", escape(&app.name));
    body += &format!("<form method=\"post\" action=\"{}\">\n", escape(action));
    body += &format!("<input type=\"hidden\" name=\"form_token\" value=\"{}\">\n", escape(form_token));
    body += &format!("<input type=\"hidden\" name=\"patient\" value=\"{}\">\n", escape(&patient.id));
    body += &format!("<input type=\"hidden\" name=\"app\" value=\"{}\">\n", escape(&app.client_id));
    body += "<fieldset>\n<legend>The encounter</legend>\n<label><input type=\"radio\" name=\"encounter\" value=\"\" checked> None</label>\n";
    for encounter in encounters {
        let shown = match &encounter.label {
            Some(label) => format!("{} ({})", escape(label), escape(&encounter.id)),
            None => escape(&encounter.id),
        };
        body += &format!("<label><input type=\"radio\" name=\"encounter\" value=\"{}\"> {shown}</label>\n", escape(&encounter.id));
    }
    body += "</fieldset>\n<button type=\"submit\" name=\"step\" value=\"launch\">Open the app</button>\n</form>\n";
    page("Open an app", &body)
}

/// One grant on the user's page.
pub struct GrantRow {
    pub id: String,
    /// The app, by its registered name (its `client_id` when it is no
    /// longer registered under one).
    pub app_name: String,
    /// What it may do, in the words of the consent page.
    pub may: Vec<String>,
    pub patient: Option<String>,
    /// When it was given and when it ends: seconds since 1970.
    pub given: u64,
    pub ends: u64,
    /// Whether it ends with the login session (`online_access`).
    pub with_the_session: bool,
}

/// A day as `2026-12-16`, UTC: the pages hold no script to say it in the
/// reader's own time, and a day is what a grant's end is read by.
pub fn day(secs: u64) -> String {
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The user's page: the access they have given that is still live, each
/// with a button to end it, and a button to sign out. `action` ends a
/// grant, `logout_action` the session; both forms carry the session's token.
pub fn grants(action: &str, logout_action: &str, form_token: &str, user: &str, rows: &[GrantRow], message: Option<&str>) -> String {
    let mut body = String::from("<h1>Access you have given</h1>\n");
    body += &format!("<p>Signed in as {}.</p>\n", escape(user));
    if let Some(message) = message {
        body += &format!("<p class=\"message\" role=\"alert\">{}</p>\n", escape(message));
    }
    if rows.is_empty() {
        body += "<p>No app has access that lasts beyond a few minutes.</p>\n";
    }
    for row in rows {
        body += &format!("<form method=\"post\" action=\"{}\" class=\"grant\">\n", escape(action));
        body += &format!("<input type=\"hidden\" name=\"form_token\" value=\"{}\">\n", escape(form_token));
        body += &format!("<input type=\"hidden\" name=\"grant\" value=\"{}\">\n", escape(&row.id));
        body += &format!("<h2>{}</h2>\n<ul>\n", escape(&row.app_name));
        for line in &row.may {
            body += &format!("<li>{}</li>\n", escape(line));
        }
        body += "</ul>\n";
        if let Some(patient) = &row.patient {
            body += &format!("<p>For the patient {}.</p>\n", escape(patient));
        }
        let ends = match row.with_the_session {
            true => "until you sign out, and eight hours after you signed in at most".to_string(),
            false => format!("until {} (UTC)", day(row.ends)),
        };
        body += &format!("<p>Given {} (UTC), {ends}.</p>\n", day(row.given));
        body += "<button type=\"submit\">End this access</button>\n</form>\n";
    }
    body += &format!("<form method=\"post\" action=\"{}\">\n", escape(logout_action));
    body += &format!("<input type=\"hidden\" name=\"form_token\" value=\"{}\">\n", escape(form_token));
    body += "<button type=\"submit\">Sign out</button>\n</form>\n";
    page("Access you have given", &body)
}

/// A page that says something to the person at the browser and offers
/// nothing to do: a request refused before its app was known, a form whose
/// token wasn't this session's.
pub fn message(title: &str, text: &str) -> String {
    page(title, &format!("<h1>{}</h1>\n<p>{}</p>\n", escape(title), escape(text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launch_pages_offer_patients_apps_and_encounters_escaped() {
        use crate::consent::PatientChoice;
        let patients = [PatientChoice { id: "a".into(), name: Some("Amy <Shaw>".into()) }, PatientChoice { id: "b\"c".into(), name: None }];
        let apps = [AppChoice { client_id: "growth".into(), name: "Growth & Chart".into() }];
        let html = launch("/launch", "tok", "dr<smith>", &patients, &apps, Some("a <message>"));
        assert!(html.contains("<form method=\"post\" action=\"/launch\">") && html.contains("name=\"form_token\" value=\"tok\""), "{html}");
        assert!(html.contains("value=\"a\" required> Amy &lt;Shaw&gt; (a)") && html.contains("value=\"b&quot;c\" required> b&quot;c"), "{html}");
        assert!(html.contains("value=\"growth\" required> Growth &amp; Chart"), "{html}");
        assert!(html.contains("Signed in as dr&lt;smith&gt;.") && html.contains("a &lt;message&gt;") && !html.contains("<script"));
        let none = launch("/launch", "tok", "u", &[], &[], None);
        assert!(none.contains("No patient to choose.") && none.contains("No app can be opened from here"));

        let encounters = [EncounterChoice { id: "e1".into(), label: Some("2026-12-01 <AMB>".into()) }, EncounterChoice { id: "e2".into(), label: None }];
        let html = launch_encounter("/launch", "tok", &patients[0], &apps[0], &encounters);
        assert!(html.contains("<h1>Open Growth &amp; Chart for Amy &lt;Shaw&gt; (a)</h1>"), "{html}");
        assert!(html.contains("name=\"patient\" value=\"a\"") && html.contains("name=\"app\" value=\"growth\""));
        assert!(html.contains("name=\"encounter\" value=\"\" checked> None"), "no encounter unless one is picked: {html}");
        assert!(html.contains("value=\"e1\"> 2026-12-01 &lt;AMB&gt; (e1)") && html.contains("value=\"e2\"> e2"), "{html}");
        assert!(html.contains("name=\"step\" value=\"launch\""));
    }

    #[test]
    fn a_day_is_the_civil_date_in_utc() {
        for (secs, want) in [
            (0, "1970-01-01"),
            (86_399, "1970-01-01"),
            (86_400, "1970-01-02"),
            (951_782_400, "2000-02-29"),
            (951_868_800, "2000-03-01"),
            (1_797_379_200, "2026-12-16"),
            (1_798_761_599, "2026-12-31"),
            (1_798_761_600, "2027-01-01"),
            (4_107_542_400, "2100-03-01"),
        ] {
            assert_eq!(day(secs), want, "{secs}");
        }
    }

    #[test]
    fn the_page_of_grants_lists_each_with_its_own_form_and_escapes_what_it_shows() {
        let row = |id: &str, with_the_session| GrantRow {
            id: id.to_string(),
            app_name: "Growth <Chart>".to_string(),
            may: vec!["Read & search".to_string()],
            patient: Some("a\"b".to_string()),
            given: 1_797_379_200,
            ends: 1_797_379_200 + 30 * 86_400,
            with_the_session,
        };
        let html = grants("/authorize/grants", "/authorize/logout", "tok\"1", "dr<smith>", &[row("g1", false), row("g2", true)], Some("a <message>"));
        assert!(html.contains("<p>Signed in as dr&lt;smith&gt;.</p>"), "{html}");
        assert!(html.contains("<p class=\"message\" role=\"alert\">a &lt;message&gt;</p>"), "{html}");
        assert_eq!(html.matches("<form method=\"post\" action=\"/authorize/grants\" class=\"grant\">").count(), 2);
        assert_eq!(html.matches("<input type=\"hidden\" name=\"form_token\" value=\"tok&quot;1\">").count(), 3, "each form, and the sign-out: {html}");
        assert!(html.contains("<input type=\"hidden\" name=\"grant\" value=\"g1\">") && html.contains("value=\"g2\""));
        assert!(html.contains("<h2>Growth &lt;Chart&gt;</h2>") && html.contains("<li>Read &amp; search</li>") && html.contains("For the patient a&quot;b."));
        assert!(html.contains("<p>Given 2026-12-16 (UTC), until 2027-01-15 (UTC).</p>"), "{html}");
        assert!(html.contains("until you sign out, and eight hours after you signed in at most."), "{html}");
        assert!(html.contains("<form method=\"post\" action=\"/authorize/logout\">"));
        assert!(!html.contains("<script"));
        // Nothing given: said, and the sign-out is there all the same.
        let none = grants("/authorize/grants", "/authorize/logout", "t", "amy", &[], None);
        assert!(none.contains("No app has access that lasts") && !none.contains("class=\"grant\"") && none.contains("Sign out"));
    }

    fn header(headers: &[(&'static str, String)], name: &str) -> String {
        let mut found = headers.iter().filter(|(n, _)| *n == name);
        let value = found.next().unwrap_or_else(|| panic!("no {name}")).1.clone();
        assert!(found.next().is_none(), "{name} twice");
        value
    }

    /// The pages framed, scripted, cached or leaking where they were (§7):
    /// what each header says.
    #[test]
    fn the_headers_leave_nothing_to_run_frame_or_keep() {
        let h = headers(None);
        let csp = header(&h, "content-security-policy");
        let directives: Vec<&str> = csp.split("; ").collect();
        assert_eq!(directives, ["default-src 'none'", "style-src 'self'", "form-action 'self'", "frame-ancestors 'none'", "base-uri 'none'"]);
        // No directive lets a script run: none names script-src, and
        // default-src is 'none'.
        assert!(!csp.contains("script") && !csp.contains("unsafe") && !csp.contains('*'), "{csp}");
        assert_eq!(header(&h, "referrer-policy"), "no-referrer");
        assert_eq!(header(&h, "cache-control"), "no-store");
        assert_eq!(header(&h, "x-content-type-options"), "nosniff");
        assert_eq!(header(&h, "x-frame-options"), "DENY");
        assert_eq!(header(&h, "content-type"), "text/html; charset=utf-8");
    }

    /// The consent page's forms may also post to where the app is: the
    /// origin of its `redirect_uri` and nothing else of it, and nothing at
    /// all for what isn't an http(s) URL.
    #[test]
    fn form_action_names_the_redirect_s_origin_and_nothing_else_of_it() {
        let action = |uri: &str| {
            let csp = header(&headers(Some(uri)), "content-security-policy");
            let directive = csp.split("; ").find(|d| d.starts_with("form-action ")).unwrap().to_string();
            assert_eq!(csp.split("; ").count(), 5, "{csp}");
            directive
        };
        assert_eq!(action("https://app.example/callback?x=1#f"), "form-action 'self' https://app.example");
        assert_eq!(action("https://app.example:8443/cb"), "form-action 'self' https://app.example:8443");
        assert_eq!(action("http://127.0.0.1:4000/cb"), "form-action 'self' http://127.0.0.1:4000");
        assert_eq!(action("http://[::1]:4000/cb"), "form-action 'self' http://[::1]:4000");
        assert_eq!(action("https://user:pw@app.example/cb"), "form-action 'self' https://app.example");
        assert_eq!(action("HTTPS://APP.example/cb"), "form-action 'self' https://app.example");
        // What could add a directive or a source of its own adds nothing.
        for uri in [
            "https://app.example/cb; script-src *",
            "https://app.example; script-src 'unsafe-inline'",
            "https://app.example 'unsafe-inline'",
            "javascript:alert(1)",
            "data:text/html,x",
            "com.example.app:/callback",
            "not a url",
            "",
        ] {
            let got = action(uri);
            assert!(got == "form-action 'self'" || got == "form-action 'self' https://app.example", "{uri}: {got}");
            assert!(!got.contains("script") && !got.contains("unsafe") && !got.contains(';'), "{uri}: {got}");
        }
    }

    /// Nothing from a request reaches a page unescaped: in an element, in an
    /// attribute, in the title.
    #[test]
    fn what_a_page_is_given_is_escaped_wherever_it_goes() {
        assert_eq!(escape(r#"<a href="x" on='y'>&</a>"#), "&lt;a href=&quot;x&quot; on=&#39;y&#39;&gt;&amp;&lt;/a&gt;");
        let hostile = r#""><script>alert(1)</script><img src=x onerror='alert(2)'>&"#;
        for html in [
            login(hostile, hostile, Some(hostile), Some(hostile)),
            message(hostile, hostile),
        ] {
            assert!(!html.contains("<script") && !html.contains("<img") && !html.contains("onerror='"), "{html}");
            assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{html}");
            // Every `"` that is left closes an attribute this file wrote:
            // none from the hostile text.
            assert!(!html.contains("\"\">") && !html.contains("value=\"\""), "{html}");
        }
    }

    /// The consent page carries the request's id and the session's token,
    /// and nothing of the request that the server keeps itself (§5.3): no
    /// client_id, redirect_uri, state or challenge to change in the form.
    #[test]
    fn the_consent_page_carries_the_request_s_id_and_nothing_else_of_it() {
        use crate::consent::{Offer, PatientChoice};
        let offer = Offer {
            scopes: vec!["launch/patient".into(), "patient/Observation.rs".into(), "user/Practitioner.r".into()],
            patients: vec![
                PatientChoice { id: "amy".into(), name: Some("Amy <Shaw>".into()) },
                PatientChoice { id: "bob".into(), name: None },
            ],
        };
        let html = consent("/authorize/consent", "tok-1", "req-1", "Growth <Chart>", "dr\"smith", &offer, None);
        assert!(html.contains("<h1>Growth &lt;Chart&gt; asks for access</h1>"), "{html}");
        assert!(html.contains("Signed in as dr&quot;smith."), "{html}");
        assert!(html.contains("<form method=\"post\" action=\"/authorize/consent\">"), "{html}");
        // What the form posts: its fields' names, each as many times as there
        // is something to say.
        let names: Vec<&str> = html.match_indices(" name=\"").map(|(i, _)| html[i + 7..].split('"').next().unwrap()).collect();
        assert_eq!(names, ["viewport", "form_token", "request", "scope", "scope", "scope", "patient", "patient", "decision", "decision"]);
        for kept_by_the_server in ["client_id", "redirect_uri", "state", "code_challenge", "aud", "nonce"] {
            assert!(!html.contains(kept_by_the_server), "`{kept_by_the_server}` in the form: {html}");
        }
        assert!(html.contains("<input type=\"checkbox\" name=\"scope\" value=\"patient/Observation.rs\" checked> Read and search Observation records of the patient</label>"), "{html}");
        assert!(html.contains("<input type=\"radio\" name=\"patient\" value=\"amy\"> Amy &lt;Shaw&gt; (amy)</label>"), "{html}");
        assert!(html.contains("<input type=\"radio\" name=\"patient\" value=\"bob\"> bob</label>"), "{html}");
        assert!(html.contains("name=\"decision\" value=\"allow\"") && html.contains("name=\"decision\" value=\"deny\""), "{html}");
        assert!(!html.to_lowercase().contains("<script") && !html.contains(" style=") && !html.contains("https://"), "{html}");

        // One patient offered: picked already. No patient's scope: no picker.
        let own = Offer { scopes: vec!["patient/Observation.rs".into()], patients: vec![PatientChoice { id: "amy".into(), name: None }] };
        let html = consent("/a", "t", "r", "App", "amy", &own, Some("Choose a patient."));
        assert!(html.contains("name=\"patient\" value=\"amy\" checked>"), "{html}");
        assert!(html.contains("<p class=\"message\" role=\"alert\">Choose a patient.</p>"), "{html}");
        let no_patient = Offer { scopes: vec!["user/Practitioner.r".into()], patients: offer.patients.clone() };
        assert!(!consent("/a", "t", "r", "App", "smith", &no_patient, None).contains("name=\"patient\""));
        // Hostile text wherever it can come from: a scope, a patient's id or
        // name, the ids.
        let hostile = "\"><script>alert(1)</script>";
        let bad = Offer { scopes: vec![hostile.into(), "launch/patient".into()], patients: vec![PatientChoice { id: hostile.into(), name: Some(hostile.into()) }] };
        let html = consent(hostile, hostile, hostile, hostile, hostile, &bad, Some(hostile));
        assert!(!html.contains("<script") && !html.contains("\"\">"), "{html}");
    }

    /// The login page: a form that posts to this server with the session's
    /// token and the request it is for, no script, no style of its own, and
    /// nothing loaded from elsewhere.
    #[test]
    fn the_login_page_is_a_form_with_its_token_and_no_script() {
        let html = login("/authorize/login", "tok-1", Some("req-1"), None);
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("<form method=\"post\" action=\"/authorize/login\">"), "{html}");
        assert!(html.contains("<input type=\"hidden\" name=\"form_token\" value=\"tok-1\">"), "{html}");
        assert!(html.contains("<input type=\"hidden\" name=\"request\" value=\"req-1\">"), "{html}");
        assert!(html.contains("name=\"username\"") && html.contains("type=\"password\" name=\"password\""), "{html}");
        assert!(!html.contains("class=\"message\""), "no message without a failure: {html}");
        for none in ["<script", "javascript:", " style=", "<style", "http://", "https://", " on"] {
            let found = html.to_lowercase().matches(none).count();
            // " on" is in the text of no attribute this page has.
            assert_eq!(found, 0, "`{none}` in the page: {html}");
        }
        assert_eq!(html.matches("<link ").count(), 1);
        assert!(html.contains(&format!("<link rel=\"stylesheet\" href=\"{STYLE_PATH}\">")), "{html}");
        // Without a request, and with a message.
        let html = login("/authorize/login", "tok-1", None, Some("That user and password don't match."));
        assert!(!html.contains("name=\"request\""), "{html}");
        assert!(html.contains("<p class=\"message\" role=\"alert\">That user and password don&#39;t match.</p>"), "{html}");
        // The stylesheet loads nothing either.
        assert!(!STYLE.contains("url(") && !STYLE.contains("@import") && !STYLE.contains("expression"), "{STYLE}");
    }
}
