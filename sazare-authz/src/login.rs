//! Login at the authorization server (design/smart-authorization.md, §5.3,
//! §12.13): a user of `auth.smart.authorization.users` and a password,
//! checked at one cost whether the user is known or not, and held back by
//! name with a delay that grows.
//!
//! The lockout by address is the server's (`failed_logins`, shared with
//! Basic logins). Behind a reverse proxy every request has the proxy's
//! address and loopback isn't counted, so a login is also held back by the
//! name it is for: after a failure, the next attempt for that name is
//! answered at once with a time to wait, which doubles with each failure up
//! to a minute. Never a lock: a stranger who keeps failing for a name keeps
//! its user waiting a minute at most between tries. No route uses this yet.

use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// The longest wait after a failure, in seconds.
pub const DELAY_MAX_SECS: u64 = 60;
/// A name's failures are forgotten this long after the last one.
pub const FAILURES_FORGOTTEN_SECS: u64 = 15 * 60;
/// The names remembered at most; one more drops the one failed longest ago.
pub const MAX_NAMES: usize = 10_000;
/// A name longer than this is no user's, and isn't remembered.
pub const NAME_MAX_LEN: usize = 256;

/// A user who can log in.
#[derive(Clone, Copy, Debug)]
pub struct User<'a> {
    pub username: &'a str,
    /// An Argon2 hash (a PHC string), as `auth hash-password` makes.
    pub password_hash: &'a str,
    /// Who the user is in FHIR: `Patient/x` or `Practitioner/y`.
    pub fhir_user: &'a str,
}

/// What a login attempt comes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome<'a> {
    /// The user and the password are right.
    In(&'a str),
    /// They are not: one answer for an unknown user and a wrong password.
    Refused,
    /// Too soon after a failure for this name: nothing was checked. The
    /// seconds to wait (`Retry-After`).
    Wait(u64),
}

/// The failures remembered, by name: (how many in a row, when the next
/// attempt is taken, when the last one failed).
#[derive(Default)]
pub struct Logins {
    failures: Mutex<HashMap<String, (u32, u64, u64)>>,
}

impl Logins {
    pub fn new() -> Self {
        Self::default()
    }

    /// An attempt to log in as `username` at `now` (seconds). Verifying
    /// costs an Argon2 computation: call it off the async threads.
    pub fn attempt<'a>(&self, users: &[User<'a>], username: &str, password: &str, now: u64) -> Outcome<'a> {
        if username.len() > NAME_MAX_LEN {
            return Outcome::Refused;
        }
        if let Some(wait) = self.wait(username, now) {
            return Outcome::Wait(wait);
        }
        let user = users.iter().find(|u| u.username == username);
        // An unknown user costs a verification too, so the time taken
        // doesn't tell the two apart.
        let right = verify(user.map_or(dummy_hash(), |u| u.password_hash), password) && user.is_some();
        let mut failures = self.failures.lock().unwrap();
        match (right, user) {
            (true, Some(user)) => {
                failures.remove(username);
                Outcome::In(user.username)
            }
            _ => {
                failures.retain(|_, (_, _, last)| now < *last + FAILURES_FORGOTTEN_SECS);
                while failures.len() >= MAX_NAMES && !failures.contains_key(username) {
                    let Some(oldest) = failures.iter().min_by_key(|(_, (_, _, last))| *last).map(|(n, _)| n.clone()) else { break };
                    failures.remove(&oldest);
                }
                let entry = failures.entry(username.to_string()).or_insert((0, 0, now));
                entry.0 = entry.0.saturating_add(1);
                entry.1 = now + delay(entry.0);
                entry.2 = now;
                Outcome::Refused
            }
        }
    }

    /// The seconds before an attempt for this name is taken, if any.
    fn wait(&self, username: &str, now: u64) -> Option<u64> {
        let failures = self.failures.lock().unwrap();
        let (_, next, last) = failures.get(username)?;
        (now < *next && now < *last + FAILURES_FORGOTTEN_SECS).then(|| next - now)
    }

    #[cfg(test)]
    fn remembered(&self) -> usize {
        self.failures.lock().unwrap().len()
    }
}

/// The wait after the `n`th failure in a row: 1, 2, 4, … seconds, a minute
/// at most.
fn delay(n: u32) -> u64 {
    1u64.checked_shl(n.saturating_sub(1)).unwrap_or(u64::MAX).min(DELAY_MAX_SECS)
}

fn verify(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
}

/// A hash nobody's password matches, of the cost `auth hash-password` gives
/// a user's: what an attempt for an unknown user is verified against.
fn dummy_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_password(&crate::session::random_id()))
}

/// An Argon2id hash of `password` with the default cost.
pub fn hash_password(password: &str) -> String {
    Argon2::default()
        .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
        .expect("Argon2 with its default parameters hashes any password")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hash of the lowest cost, so the tests of the delays don't wait on
    /// Argon2 (the verifier reads the cost from the hash).
    fn cheap(password: &str) -> String {
        let params = argon2::Params::new(8, 1, 1, None).unwrap();
        Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .unwrap()
            .to_string()
    }

    #[test]
    fn the_delay_doubles_to_a_minute() {
        assert_eq!((1..=9).map(delay).collect::<Vec<_>>(), [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!((delay(0), delay(64), delay(65), delay(u32::MAX)), (1, 60, 60, 60));
    }

    /// Login guessed; users told apart (§7): the right password logs in, and
    /// a wrong one and an unknown user get one answer.
    #[test]
    fn a_wrong_password_and_an_unknown_user_are_one_answer() {
        let hash = cheap("correct horse");
        let users = [User { username: "amy", password_hash: &hash, fhir_user: "Patient/amy" }];
        let logins = Logins::new();
        assert_eq!(logins.attempt(&users, "amy", "correct horse", 0), Outcome::In("amy"));
        assert_eq!(logins.attempt(&users, "amy", "wrong", 0), Outcome::Refused);
        assert_eq!(logins.attempt(&users, "nobody", "correct horse", 0), Outcome::Refused);
        assert_eq!(logins.attempt(&users, "", "", 0), Outcome::Refused);
        assert_eq!(logins.attempt(&users, "Amy", "correct horse", 0), Outcome::Refused, "a name is as written");
        // A user whose hash isn't one logs nobody in.
        let broken = [User { username: "bob", password_hash: "not a hash", fhir_user: "Patient/bob" }];
        assert_eq!(logins.attempt(&broken, "bob", "not a hash", 0), Outcome::Refused);
        // A name no user could have is refused and not remembered.
        let long = "n".repeat(NAME_MAX_LEN + 1);
        let before = logins.remembered();
        assert_eq!(logins.attempt(&users, &long, "x", 0), Outcome::Refused);
        assert_eq!(logins.remembered(), before);
    }

    /// After a failure the name waits, longer each time, a minute at most;
    /// an attempt made too soon is answered at once and changes nothing,
    /// right password or not; the right one in time clears it; and one
    /// name's failures don't hold another back.
    #[test]
    fn a_name_waits_longer_after_each_failure_and_never_more_than_a_minute() {
        let hash = cheap("pw");
        let other = cheap("pw2");
        let users = [
            User { username: "amy", password_hash: &hash, fhir_user: "Patient/amy" },
            User { username: "bob", password_hash: &other, fhir_user: "Practitioner/bob" },
        ];
        let logins = Logins::new();
        let mut now = 1000;
        for wait in [1, 2, 4, 8, 16, 32, 60, 60, 60] {
            assert_eq!(logins.attempt(&users, "amy", "wrong", now), Outcome::Refused, "at {now}");
            // Too soon: told how long, whatever the password, and it
            // doesn't count as another failure.
            assert_eq!(logins.attempt(&users, "amy", "pw", now), Outcome::Wait(wait));
            assert_eq!(logins.attempt(&users, "amy", "wrong", now + wait - 1), Outcome::Wait(1));
            // Another name is not held back by this one's failures.
            assert_eq!(logins.attempt(&users, "bob", "pw2", now), Outcome::In("bob"));
            now += wait;
        }
        // In time, the right password logs in, and the count starts again.
        assert_eq!(logins.attempt(&users, "amy", "pw", now), Outcome::In("amy"));
        assert_eq!(logins.attempt(&users, "amy", "wrong", now), Outcome::Refused);
        assert_eq!(logins.attempt(&users, "amy", "pw", now), Outcome::Wait(1));
        // An unknown name waits as a known one does: the wait tells nothing.
        assert_eq!(logins.attempt(&users, "nobody", "x", now), Outcome::Refused);
        assert_eq!(logins.attempt(&users, "nobody", "x", now), Outcome::Wait(1));
    }

    /// Failures are forgotten after a while, and the names remembered are
    /// bounded (the names are whatever is typed).
    #[test]
    fn failures_are_forgotten_and_the_names_are_bounded() {
        let hash = cheap("pw");
        let users = [User { username: "amy", password_hash: &hash, fhir_user: "Patient/amy" }];
        let logins = Logins::new();
        for _ in 0..3 {
            logins.attempt(&users, "amy", "wrong", 0);
        }
        logins.attempt(&users, "amy", "wrong", 100);
        assert_eq!(logins.attempt(&users, "amy", "pw", 100), Outcome::Wait(2), "two failures counted: the others came too soon");
        // Long after the last one the count starts again.
        let later = 100 + FAILURES_FORGOTTEN_SECS;
        assert_eq!(logins.attempt(&users, "amy", "wrong", later), Outcome::Refused);
        assert_eq!(logins.attempt(&users, "amy", "pw", later), Outcome::Wait(1));

        // Many names: bounded, the one failed longest ago dropped first.
        let logins = Logins::new();
        let none: [User; 0] = [];
        // Entries are made without Argon2's default cost: straight into the table.
        {
            let mut failures = logins.failures.lock().unwrap();
            for i in 0..MAX_NAMES {
                failures.insert(format!("name-{i}"), (1, 5000 + 1, 5000 + (i as u64 % 2)));
            }
        }
        assert_eq!(logins.remembered(), MAX_NAMES);
        assert_eq!(logins.attempt(&none, "one-more", "x", 5002), Outcome::Refused);
        assert_eq!(logins.remembered(), MAX_NAMES);
        assert_eq!(logins.attempt(&none, "one-more", "x", 5002), Outcome::Wait(1));
        let failures = logins.failures.lock().unwrap();
        assert_eq!(failures.values().filter(|(_, _, last)| *last == 5000).count(), MAX_NAMES / 2 - 1, "one of the oldest went");
    }

    /// The hash an unknown user is verified against is a real one, of the
    /// default cost, that no password given matches.
    #[test]
    fn an_unknown_user_is_verified_against_a_real_hash() {
        let hash = dummy_hash();
        let parsed = PasswordHash::new(hash).unwrap();
        assert_eq!(parsed.algorithm.as_str(), "argon2id");
        let default = PasswordHash::new(&hash_password("x")).unwrap().params.to_string();
        assert_eq!(parsed.params.to_string(), default);
        assert!(!verify(hash, "") && !verify(hash, "password"));
        assert!(verify(&hash_password("pw"), "pw"));
    }
}
