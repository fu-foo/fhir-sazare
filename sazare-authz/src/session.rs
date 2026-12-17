//! The browser's session with the authorization server, and what is kept in
//! it (design/smart-authorization.md, §5.2 and §5.3): who is logged in, the
//! token its forms carry, and the authorization requests waiting for a
//! login and a consent.
//!
//! A session exists before anyone logs in, so the login form has a token too
//! (a login can't be forged into someone's browser). At login the session
//! gets a new id, and everything it held moves to it: nothing is found by
//! the old one after (no fixation). All in memory: a restart ends every
//! session.

use crate::authorize::Request;
use std::collections::HashMap;
use std::sync::Mutex;

/// How long a session lives without being used, in seconds.
pub const SESSION_IDLE_SECS: u64 = 30 * 60;
/// How long a session lives at most, used or not.
pub const SESSION_MAX_SECS: u64 = 8 * 60 * 60;
/// How long an authorization request waits for its login and consent.
pub const REQUEST_LIFE_SECS: u64 = 10 * 60;
/// The sessions kept at most with nobody signed in; opening one more drops
/// the one of them unused longest, one that keeps no request before one
/// that does. A session somebody signed in to is not among them: anyone
/// can open a session (a request without a cookie does), and ten thousand
/// of those put no user out.
pub const MAX_SESSIONS: usize = 10_000;
/// The sessions kept at most with somebody signed in (each took a
/// password); one more drops the one of them unused longest.
pub const MAX_SIGNED_IN: usize = 10_000;
/// The requests one session keeps at most; one more drops its oldest.
pub const MAX_REQUESTS: usize = 8;

/// 256 random bits, as 43 characters of base64url.
pub fn random_id() -> String {
    use argon2::password_hash::rand_core::{OsRng, RngCore};
    use base64::Engine;
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Whether two strings are the same, looked at to the end either way.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

struct Session {
    user: Option<String>,
    form_token: String,
    opened: u64,
    used: u64,
    /// (id, the request, when it was kept), oldest first.
    requests: Vec<(String, Request, u64)>,
}

impl Session {
    fn alive(&self, now: u64) -> bool {
        now < self.used + SESSION_IDLE_SECS && now < self.opened + SESSION_MAX_SECS
    }
}

/// What a page needs of a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The user logged in, if one is.
    pub user: Option<String>,
    /// The token every form of this session carries.
    pub form_token: String,
    /// The session's last moment, used or not (`SESSION_MAX_SECS` after it
    /// was opened, or after its login).
    pub ends: u64,
}

/// The sessions, by id.
#[derive(Default)]
pub struct Sessions {
    sessions: Mutex<HashMap<String, Session>>,
}

impl Sessions {
    pub fn new() -> Self {
        Self::default()
    }

    /// A new session with nobody logged in: its id, for the cookie.
    pub fn open(&self, now: u64) -> String {
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, s| s.alive(now));
        Self::make_room(&mut sessions, false, MAX_SESSIONS);
        let id = random_id();
        sessions.insert(id.clone(), Session { user: None, form_token: random_id(), opened: now, used: now, requests: Vec::new() });
        id
    }

    /// The session of this id, if it is alive; using it keeps it so.
    pub fn view(&self, id: &str, now: u64) -> Option<View> {
        self.with(id, now, |s| View { user: s.user.clone(), form_token: s.form_token.clone(), ends: s.opened + SESSION_MAX_SECS })
    }

    /// Whether `token` is the one this session's forms carry.
    pub fn form_token_matches(&self, id: &str, token: &str, now: u64) -> bool {
        self.with(id, now, |s| same(&s.form_token, token)).unwrap_or(false)
    }

    /// Keep an authorization request that passed its check: the id the
    /// forms name it by. `None` without the session.
    pub fn keep(&self, id: &str, request: Request, now: u64) -> Option<String> {
        self.with(id, now, |s| {
            s.requests.retain(|(_, _, kept)| now < kept + REQUEST_LIFE_SECS);
            while s.requests.len() >= MAX_REQUESTS {
                s.requests.remove(0);
            }
            let request_id = random_id();
            s.requests.push((request_id.clone(), request, now));
            request_id
        })
    }

    /// A request kept in this session, while it waits.
    pub fn request(&self, id: &str, request_id: &str, now: u64) -> Option<Request> {
        self.with(id, now, |s| {
            s.requests.iter().find(|(rid, _, kept)| same(rid, request_id) && now < kept + REQUEST_LIFE_SECS).map(|(_, r, _)| r.clone())
        })
        .flatten()
    }

    /// The same, taken out: a request is consented to once.
    pub fn take_request(&self, id: &str, request_id: &str, now: u64) -> Option<Request> {
        self.with(id, now, |s| {
            let at = s.requests.iter().position(|(rid, _, kept)| same(rid, request_id) && now < kept + REQUEST_LIFE_SECS)?;
            Some(s.requests.remove(at).1)
        })
        .flatten()
    }

    /// `user` has logged in: the session goes on under a new id, with a new
    /// form token and the requests it kept, and the old id finds nothing.
    /// `None` without the session.
    pub fn login(&self, id: &str, user: &str, now: u64) -> Option<String> {
        let mut sessions = self.sessions.lock().unwrap();
        let old = sessions.remove(id).filter(|s| s.alive(now))?;
        Self::make_room(&mut sessions, true, MAX_SIGNED_IN);
        let new_id = random_id();
        sessions.insert(
            new_id.clone(),
            Session { user: Some(user.to_string()), form_token: random_id(), opened: now, used: now, requests: old.requests },
        );
        Some(new_id)
    }

    /// Room for one more session of its kind (somebody signed in, or
    /// nobody): while there are `most` of the kind, the one unused longest
    /// goes, one that keeps no request first.
    fn make_room(sessions: &mut HashMap<String, Session>, signed_in: bool, most: usize) {
        let of_the_kind = |s: &Session| s.user.is_some() == signed_in;
        let mut there = sessions.values().filter(|s| of_the_kind(s)).count();
        while there >= most {
            let oldest = sessions.iter().filter(|(_, s)| of_the_kind(s)).min_by_key(|(_, s)| (!s.requests.is_empty(), s.used)).map(|(id, _)| id.clone());
            let Some(oldest) = oldest else { break };
            sessions.remove(&oldest);
            there -= 1;
        }
    }

    /// End a session.
    pub fn logout(&self, id: &str) {
        self.sessions.lock().unwrap().remove(id);
    }

    fn with<T>(&self, id: &str, now: u64, f: impl FnOnce(&mut Session) -> T) -> Option<T> {
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.get(id).is_some_and(|s| !s.alive(now)) {
            sessions.remove(id);
        }
        let session = sessions.get_mut(id)?;
        session.used = now;
        Some(f(session))
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }
}

/// The session cookie's name: with the `__Host-` prefix under TLS (the
/// browser then takes it only with `Secure`, path `/` and no `Domain`, so no
/// other host or path can set it).
pub fn cookie_name(tls: bool) -> &'static str {
    if tls { "__Host-sazare-authz" } else { "sazare-authz" }
}

/// The `Set-Cookie` value for a session: not for scripts (`HttpOnly`), not
/// sent with another site's subrequests or posts (`SameSite=Lax`), for the
/// whole origin, gone when the browser closes (no `Max-Age`).
pub fn set_cookie(id: &str, tls: bool) -> String {
    format!("{}={id}; Path=/; HttpOnly; SameSite=Lax{}", cookie_name(tls), if tls { "; Secure" } else { "" })
}

/// The `Set-Cookie` value that takes the session's cookie away.
pub fn clear_cookie(tls: bool) -> String {
    format!("{}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{}", cookie_name(tls), if tls { "; Secure" } else { "" })
}

/// The session id a request's `Cookie` header carries. With the name there
/// more than once, none: which one a browser sends first is not this
/// server's to choose.
pub fn cookie_id(header: &str, tls: bool) -> Option<&str> {
    let name = cookie_name(tls);
    let mut found = header.split(';').filter_map(|pair| pair.trim().split_once('=')).filter(|(n, _)| *n == name).map(|(_, v)| v);
    let id = found.next()?;
    (found.next().is_none() && !id.is_empty()).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(state: &str) -> Request {
        Request {
            client_id: "app".into(),
            redirect_uri: "https://app.example/cb".into(),
            state: state.into(),
            code_challenge: "c".repeat(43),
            scopes: vec!["openid".into()],
            nonce: None,
            launch: None,
        }
    }

    #[test]
    fn ids_are_256_random_bits() {
        let ids: std::collections::HashSet<String> = (0..200).map(|_| random_id()).collect();
        assert_eq!(ids.len(), 200);
        assert!(ids.iter().all(|id| id.len() == 43 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')));
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab") && !same("", "a") && same("", ""));
    }

    /// Session fixation (§7): at login the id changes, the requests kept
    /// move to the new one, the form token changes, and the old id finds
    /// nothing, not the session, not the request, not the token.
    #[test]
    fn at_login_the_session_moves_to_a_new_id_and_nothing_stays_under_the_old() {
        let sessions = Sessions::new();
        let before = sessions.open(0);
        let token_before = sessions.view(&before, 1).unwrap().form_token;
        assert_eq!(sessions.view(&before, 1).unwrap().user, None);
        let request_id = sessions.keep(&before, request("s1"), 2).unwrap();

        let after = sessions.login(&before, "amy", 3).unwrap();
        assert_ne!(after, before);
        let view = sessions.view(&after, 4).unwrap();
        assert_eq!(view.user.as_deref(), Some("amy"));
        assert_ne!(view.form_token, token_before);
        assert_eq!(sessions.request(&after, &request_id, 4), Some(request("s1")));
        // Under the old id: nothing.
        assert_eq!(sessions.view(&before, 4), None);
        assert_eq!(sessions.request(&before, &request_id, 4), None);
        assert!(!sessions.form_token_matches(&before, &token_before, 4));
        assert!(!sessions.form_token_matches(&after, &token_before, 4));
        assert!(sessions.form_token_matches(&after, &view.form_token, 4));
        assert_eq!(sessions.login(&before, "amy", 4), None, "a login on the old id");
        assert_eq!(sessions.keep(&before, request("s2"), 4), None);
        assert_eq!(sessions.len(), 1);
        // And logging out ends it.
        sessions.logout(&after);
        assert_eq!(sessions.view(&after, 5), None);
    }

    /// A form's token is its session's and no other's (CSRF, §7).
    #[test]
    fn a_form_token_is_its_session_s_alone() {
        let sessions = Sessions::new();
        let (a, b) = (sessions.open(0), sessions.open(0));
        let (ta, tb) = (sessions.view(&a, 0).unwrap().form_token, sessions.view(&b, 0).unwrap().form_token);
        assert_ne!(ta, tb);
        assert!(sessions.form_token_matches(&a, &ta, 0) && sessions.form_token_matches(&b, &tb, 0));
        for (session, token) in [(a.as_str(), tb.as_str()), (a.as_str(), ""), (a.as_str(), &ta[..42]), ("", ta.as_str()), ("no-such", ta.as_str())] {
            assert!(!sessions.form_token_matches(session, token, 0), "{session} {token}");
        }
    }

    /// A request is found in the session that kept it, by its id, while it
    /// waits; taken once; and not from another session.
    #[test]
    fn a_request_is_its_session_s_for_a_time_and_taken_once() {
        let sessions = Sessions::new();
        let (a, b) = (sessions.open(0), sessions.open(0));
        let id = sessions.keep(&a, request("s1"), 100).unwrap();
        assert_eq!(sessions.request(&a, &id, 100 + REQUEST_LIFE_SECS - 1), Some(request("s1")));
        assert_eq!(sessions.request(&b, &id, 101), None, "another session");
        assert_eq!(sessions.request(&a, "other", 101), None);
        assert_eq!(sessions.request(&a, &id, 100 + REQUEST_LIFE_SECS), None, "waited too long");
        assert_eq!(sessions.take_request(&a, &id, 100 + REQUEST_LIFE_SECS), None);
        let id = sessions.keep(&a, request("s2"), 200).unwrap();
        assert_eq!(sessions.take_request(&b, &id, 201), None);
        assert_eq!(sessions.take_request(&a, &id, 201), Some(request("s2")));
        assert_eq!(sessions.take_request(&a, &id, 201), None, "taken once");
        assert_eq!(sessions.request(&a, &id, 201), None);
    }

    /// Sessions end by time, used or not, and the tables are bounded
    /// (memory filled with pending authorizations, §7).
    #[test]
    fn sessions_end_by_time_and_the_tables_are_bounded() {
        let sessions = Sessions::new();
        let id = sessions.open(0);
        assert!(sessions.view(&id, SESSION_IDLE_SECS - 1).is_some());
        // Used, it lives on, to the longest a session lives.
        let mut now = SESSION_IDLE_SECS - 1;
        while now + SESSION_IDLE_SECS - 1 < SESSION_MAX_SECS {
            now += SESSION_IDLE_SECS - 1;
            assert!(sessions.view(&id, now).is_some(), "at {now}");
        }
        assert!(sessions.view(&id, SESSION_MAX_SECS).is_none(), "past the longest");
        assert_eq!(sessions.len(), 0);
        let idle = sessions.open(0);
        assert!(sessions.view(&idle, SESSION_IDLE_SECS).is_none(), "unused");
        assert_eq!(sessions.login(&sessions.open(0), "amy", SESSION_IDLE_SECS), None, "a login on a session that ended");

        // One session keeps MAX_REQUESTS: one more drops its oldest.
        let id = sessions.open(0);
        let ids: Vec<String> = (0..=MAX_REQUESTS).map(|i| sessions.keep(&id, request(&i.to_string()), 1).unwrap()).collect();
        assert_eq!(sessions.request(&id, &ids[0], 1), None);
        assert_eq!(sessions.request(&id, &ids[1], 1), Some(request("1")));
        assert_eq!(sessions.request(&id, &ids[MAX_REQUESTS], 1), Some(request(&MAX_REQUESTS.to_string())));

        // MAX_SESSIONS sessions: one more drops the one unused longest, and
        // opening one sweeps those that ended.
        let sessions = Sessions::new();
        let first = sessions.open(10);
        let second = sessions.open(11);
        for _ in 2..MAX_SESSIONS {
            sessions.open(12);
        }
        assert_eq!(sessions.len(), MAX_SESSIONS);
        assert!(sessions.view(&first, 13).is_some(), "used: the second is now the one unused longest");
        sessions.open(13);
        assert_eq!(sessions.len(), MAX_SESSIONS);
        assert!(sessions.view(&second, 13).is_none() && sessions.view(&first, 13).is_some());
        sessions.open(13 + SESSION_MAX_SECS);
        assert_eq!(sessions.len(), 1, "the ended ones are swept");

        // Somebody signed in is not put out by sessions anyone can open:
        // the oldest of all here, and the request it keeps, stay through
        // more than MAX_SESSIONS of them. Of those, one waiting with a
        // request outlasts the ones that keep none.
        let sessions = Sessions::new();
        let opened = sessions.open(10);
        let signed_in = sessions.login(&opened, "drsmith", 10).unwrap();
        let kept = sessions.keep(&signed_in, request("a"), 10).unwrap();
        let waiting = sessions.open(11);
        let asked = sessions.keep(&waiting, request("b"), 11).unwrap();
        for _ in 0..MAX_SESSIONS + 50 {
            sessions.open(12);
        }
        assert_eq!(sessions.len(), MAX_SESSIONS + 1);
        assert_eq!(sessions.view(&signed_in, 13).and_then(|v| v.user).as_deref(), Some("drsmith"));
        assert_eq!(sessions.request(&signed_in, &kept, 13), Some(request("a")));
        assert_eq!(sessions.request(&waiting, &asked, 13), Some(request("b")));
        // The signed in have a limit of their own, the one unused longest going.
        let sessions = Sessions::new();
        let mut ids = Vec::new();
        for i in 0..MAX_SIGNED_IN + 1 {
            let opened = sessions.open(20);
            ids.push(sessions.login(&opened, "amy", 20 + (i as u64).min(1)).unwrap());
        }
        assert_eq!(sessions.len(), MAX_SIGNED_IN);
        assert!(sessions.view(&ids[0], 22).is_none() && sessions.view(&ids[1], 22).is_some() && sessions.view(&ids[MAX_SIGNED_IN], 22).is_some());
    }

    #[test]
    fn the_cookie_is_for_this_host_alone_and_not_for_scripts() {
        assert_eq!(set_cookie("abc", true), "__Host-sazare-authz=abc; Path=/; HttpOnly; SameSite=Lax; Secure");
        assert_eq!(set_cookie("abc", false), "sazare-authz=abc; Path=/; HttpOnly; SameSite=Lax");
        assert!(clear_cookie(true).contains("Max-Age=0") && clear_cookie(true).starts_with("__Host-sazare-authz=;"));
        // No Domain (the `__Host-` prefix forbids it) and no lifetime.
        assert!(!set_cookie("abc", true).contains("Domain") && !set_cookie("abc", true).contains("Max-Age"));

        assert_eq!(cookie_id("__Host-sazare-authz=abc", true), Some("abc"));
        assert_eq!(cookie_id("a=1; __Host-sazare-authz=abc ;b=2", true), Some("abc"));
        assert_eq!(cookie_id("sazare-authz=abc", false), Some("abc"));
        // The name of the other kind of connection is not this one's.
        assert_eq!(cookie_id("sazare-authz=abc", true), None);
        assert_eq!(cookie_id("__Host-sazare-authz=abc", false), None);
        // Twice, empty, or as part of another name: none.
        assert_eq!(cookie_id("__Host-sazare-authz=abc; __Host-sazare-authz=def", true), None);
        assert_eq!(cookie_id("__Host-sazare-authz=", true), None);
        assert_eq!(cookie_id("x__Host-sazare-authz=abc", true), None);
        assert_eq!(cookie_id("", true), None);
    }
}
