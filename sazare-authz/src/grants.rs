//! Grants that outlive their access token, and their refresh tokens
//! (design/smart-authorization.md, §5.4): a file of the data directory,
//! `authz.sqlite`. A grant is what a user consented to, kept when the consent
//! had `offline_access` or `online_access`; a refresh token is 256 random
//! bits, kept as its SHA-256, and stands for one grant.
//!
//! - **Rotated at each use.** A refresh gives a new token and uses the old
//!   one up. An old one shown again revokes the grant: it was copied, and one
//!   of the two that hold it isn't the app.
//! - **Never more than the grant.** A refresh may ask for fewer scopes, for
//!   the access token it gets; the grant stays what was consented to.
//! - **Bound to its app, and to how the app authenticates.** Another app's
//!   `client_id` with it is refused, and the token is not used up by that
//!   (the app that owns it has done nothing). A grant made for an app that
//!   signs its requests is not one for an app that only names itself: an app
//!   registered another way since ends its grants at the next start.
//! - **An end.** An `offline_access` grant ends a set time after the consent.
//!   An `online_access` grant ends with the login session it was made in: at
//!   the session's last moment, at its logout, and at a start of the server
//!   (sessions are in memory, so a start ends them all).
//! - **One writer.** The file is written through one connection, one
//!   statement or transaction at a time; a transaction that writes takes its
//!   write lock at its start (`BEGIN IMMEDIATE`, as the store's do), so it
//!   never reads first and finds at its write that it can't. A reader of
//!   another connection (a backup's `VACUUM INTO`) holds no write up.
//! - **Revoked** by the app (RFC 7009), by the user, by a token or a code
//!   shown twice, and at start when the grant's user or app is no longer
//!   configured or the user is someone else in FHIR.

use crate::code::Grant;
use crate::session::random_id;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::Digest;
use std::path::Path;
use std::sync::Mutex;

/// The file's name in the data directory.
pub const FILE: &str = "authz.sqlite";
/// The schema this code reads and writes.
pub const SCHEMA: i64 = 1;
/// How long a revoked or ended grant's row is kept, to answer a token of it
/// shown again as what it is: 30 days.
pub const KEPT_AFTER_END_SECS: u64 = 30 * 86_400;

/// Which of the two scopes a grant was kept for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `offline_access`: lives on without the user.
    Offline,
    /// `online_access`: no longer than the login session.
    Online,
}

impl Kind {
    /// What the scopes consented to ask for: `offline_access` before
    /// `online_access` when both are there (the longer one was consented to).
    pub fn of(scopes: &[String]) -> Option<Kind> {
        if scopes.iter().any(|s| s == "offline_access") {
            Some(Kind::Offline)
        } else if scopes.iter().any(|s| s == "online_access") {
            Some(Kind::Online)
        } else {
            None
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Offline => "offline",
            Kind::Online => "online",
        }
    }
}

/// Why a grant ended, for the log and the user's page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Its app gave the token up (`POST /revoke`).
    App,
    /// Its user ended it.
    User,
    /// A refresh token of it was shown a second time.
    TokenReused,
    /// Its authorization code was shown a second time.
    CodeReused,
    /// Its user is no longer configured, or is someone else in FHIR.
    UserGone,
    /// Its app is no longer configured, or authenticates another way.
    AppGone,
    /// The login session it was made in ended (logout).
    SessionEnded,
}

impl Why {
    pub fn name(self) -> &'static str {
        match self {
            Why::App => "app",
            Why::User => "user",
            Why::TokenReused => "token-reused",
            Why::CodeReused => "code-reused",
            Why::UserGone => "user-gone",
            Why::AppGone => "app-gone",
            Why::SessionEnded => "session-ended",
        }
    }
}

/// A grant as kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub id: String,
    pub client_id: String,
    pub user: String,
    pub fhir_user: String,
    pub scopes: Vec<String>,
    pub patient: Option<String>,
    /// The encounter of the launch the grant came from, when it had one.
    pub encounter: Option<String>,
    pub kind: Kind,
    pub created: u64,
    pub expires: u64,
}

/// What a refresh came to.
// One is made a request and looked at once: the grant is not boxed for it.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq, Eq)]
pub enum Refresh {
    /// The grant, the scopes for this access token, and the token that
    /// replaces the one shown.
    Rotated { grant: Kept, scopes: Vec<String>, refresh_token: String },
    /// No such token, or its grant has ended (its time, its session, or
    /// revoked before).
    Unknown,
    /// The token is another app's. Nothing is changed.
    NotThisApp,
    /// A scope asked for is not the grant's. Nothing is changed.
    ScopeNotGranted,
    /// The token was used before: its grant is revoked by this.
    Reused { grant_id: String },
}

/// What a start found and ended.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Started {
    /// `online_access` grants, ended by the start itself.
    pub online_ended: usize,
    /// Grants revoked because their user is gone or someone else.
    pub user_gone: Vec<String>,
    /// Grants revoked because their app is gone.
    pub app_gone: Vec<String>,
}

/// The grants and their refresh tokens.
pub struct Grants {
    conn: Mutex<Connection>,
}

fn hash(token: &str) -> [u8; 32] {
    sha2::Sha256::digest(token.as_bytes()).into()
}

/// Why `Grants::keep` kept nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum NotKept {
    /// The login session the grant was made in has ended since.
    SessionEnded,
    /// The grants' file couldn't be written.
    Failed(String),
}

/// A login session's id as a grant names it: its hash, never the id.
pub fn session_mark(session_id: &str) -> [u8; 32] {
    hash(session_id)
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Kept> {
    let scopes: String = r.get(4)?;
    let kind: String = r.get(6)?;
    Ok(Kept {
        id: r.get(0)?,
        client_id: r.get(1)?,
        user: r.get(2)?,
        fhir_user: r.get(3)?,
        scopes: scopes.split(' ').filter(|s| !s.is_empty()).map(str::to_string).collect(),
        patient: r.get(5)?,
        kind: if kind == "online" { Kind::Online } else { Kind::Offline },
        created: r.get::<_, i64>(7)? as u64,
        expires: r.get::<_, i64>(8)? as u64,
        encounter: r.get(9)?,
    })
}

const COLUMNS: &str = "id, client_id, user, fhir_user, scopes, patient, kind, created, expires, encounter";

impl Grants {
    /// Open the file, made if it isn't there (for its owner alone, as the
    /// store's files are). A file of a schema this code doesn't know is an
    /// error: it is not read as if it were this one.
    pub fn open(path: &Path) -> Result<Self, String> {
        #[cfg(unix)]
        if !path.exists() {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let conn = Connection::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
        // As the store's files: WAL, its file kept to 64 MB at most.
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA journal_size_limit=67108864;").map_err(|e| format!("{}: {e}", path.display()))?;
        Self::with(conn).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// In memory: for tests, and gone with the process.
    pub fn in_memory() -> Self {
        Self::with(Connection::open_in_memory().expect("an in-memory database")).expect("its schema")
    }

    fn with(conn: Connection) -> Result<Self, String> {
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| e.to_string())?;
        match version {
            0 => conn
                .execute_batch(&format!(
                    "BEGIN IMMEDIATE;
                     CREATE TABLE grants (
                       id TEXT PRIMARY KEY, client_id TEXT NOT NULL, user TEXT NOT NULL, fhir_user TEXT NOT NULL,
                       scopes TEXT NOT NULL, patient TEXT, encounter TEXT, kind TEXT NOT NULL, session BLOB, app_auth TEXT NOT NULL,
                       created INTEGER NOT NULL, expires INTEGER NOT NULL, ended INTEGER, why TEXT);
                     CREATE TABLE refresh_tokens (
                       hash BLOB PRIMARY KEY, grant_id TEXT NOT NULL REFERENCES grants(id) ON DELETE CASCADE,
                       issued INTEGER NOT NULL, used INTEGER);
                     CREATE INDEX refresh_tokens_grant ON refresh_tokens(grant_id);
                     CREATE INDEX grants_user ON grants(user);
                     PRAGMA user_version = {SCHEMA};
                     COMMIT;"
                ))
                .map_err(|e| e.to_string())?,
            SCHEMA => {}
            other => return Err(format!("schema {other}, and this version of sazare reads schema {SCHEMA}")),
        }
        conn.execute_batch("PRAGMA foreign_keys = ON;").map_err(|e| e.to_string())?;
        // The login sessions that ended while this process ran, so a grant
        // made in one is not kept after it (a code is exchanged up to a
        // minute after its consent, and the sign-out may come between). Of
        // this connection and gone with it, as the sessions are: no schema.
        conn.execute_batch("CREATE TEMP TABLE sessions_ended (session BLOB PRIMARY KEY, ended INTEGER NOT NULL);").map_err(|e| e.to_string())?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    /// At a start of the server: `online_access` grants end (their sessions
    /// are gone), a grant whose user or app is no longer configured is
    /// revoked, and one whose user is someone else in FHIR; rows ended long
    /// ago are dropped. `fhir_user_of` is the configuration's answer for a
    /// user's name, `apps` its apps: each `client_id` with how it
    /// authenticates (`AppAuth::name`).
    pub fn start(&self, fhir_user_of: &dyn Fn(&str) -> Option<String>, apps: &[(&str, &str)], now: u64) -> Result<Started, String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        let mut started = Started::default();
        let now_i = now as i64;
        tx.execute("DELETE FROM grants WHERE COALESCE(ended, expires) + ?1 <= ?2", params![KEPT_AFTER_END_SECS as i64, now_i]).map_err(|e| e.to_string())?;
        started.online_ended = tx
            .execute("UPDATE grants SET ended = ?1, why = ?2 WHERE kind = 'online' AND ended IS NULL", params![now_i, Why::SessionEnded.name()])
            .map_err(|e| e.to_string())?;
        let live: Vec<(String, String, String, String, String)> = {
            let mut q = tx.prepare("SELECT id, client_id, user, fhir_user, app_auth FROM grants WHERE ended IS NULL").map_err(|e| e.to_string())?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(|e| e.to_string())?;
            rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
        };
        for (id, client_id, user, fhir_user, app_auth) in live {
            let why = if fhir_user_of(&user).as_deref() != Some(fhir_user.as_str()) {
                Why::UserGone
            } else if !apps.contains(&(client_id.as_str(), app_auth.as_str())) {
                Why::AppGone
            } else {
                continue;
            };
            tx.execute("UPDATE grants SET ended = ?1, why = ?2 WHERE id = ?3", params![now_i, why.name(), id]).map_err(|e| e.to_string())?;
            match why {
                Why::UserGone => started.user_gone.push(id),
                _ => started.app_gone.push(id),
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(started)
    }

    /// Keep a grant and give its first refresh token. `expires` is the
    /// grant's last moment; `session` the login session an `online_access`
    /// grant was made in; `app_auth` how the app authenticated when it got
    /// it (`AppAuth::name`). A grant of a session that has ended is not
    /// kept: its code was given before the sign-out and shown after it, and
    /// nothing would end the grant before the session's last moment.
    pub fn keep(&self, grant: &Grant, kind: Kind, session: Option<[u8; 32]>, expires: u64, app_auth: &str, now: u64) -> Result<String, NotKept> {
        let failed = |e: rusqlite::Error| NotKept::Failed(e.to_string());
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(failed)?;
        if let Some(mark) = session {
            let ended: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM temp.sessions_ended WHERE session = ?1)", params![mark.to_vec()], |r| r.get(0)).map_err(failed)?;
            if ended {
                return Err(NotKept::SessionEnded);
            }
        }
        tx.execute(
            "INSERT INTO grants (id, client_id, user, fhir_user, scopes, patient, kind, session, created, expires, app_auth, encounter)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                grant.id,
                grant.client_id,
                grant.user,
                grant.fhir_user,
                grant.scopes.join(" "),
                grant.patient,
                kind.name(),
                session.map(|s| s.to_vec()),
                now as i64,
                expires as i64,
                app_auth,
                grant.encounter
            ],
        )
        .map_err(failed)?;
        let token = random_id();
        tx.execute("INSERT INTO refresh_tokens (hash, grant_id, issued) VALUES (?1, ?2, ?3)", params![hash(&token).to_vec(), grant.id, now as i64])
            .map_err(failed)?;
        tx.commit().map_err(failed)?;
        Ok(token)
    }

    /// `POST /token` with `refresh_token`: the app is the one the server has
    /// authenticated (or, for a public app, the one named), `app_auth` how.
    /// `scope` is what the request asks for, none meaning the grant's.
    pub fn refresh(&self, token: &str, client_id: &str, app_auth: &str, scope: Option<&str>, now: u64) -> Result<Refresh, String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        let found: Option<(String, Option<i64>)> = tx
            .query_row("SELECT grant_id, used FROM refresh_tokens WHERE hash = ?1", params![hash(token).to_vec()], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((grant_id, used)) = found else { return Ok(Refresh::Unknown) };
        let (grant, ended, made_for): (Kept, Option<i64>, String) = tx
            .query_row(&format!("SELECT {COLUMNS}, ended, app_auth FROM grants WHERE id = ?1"), params![grant_id], |r| Ok((row(r)?, r.get(10)?, r.get(11)?)))
            .map_err(|e| e.to_string())?;
        // Whose token it is comes first: another app learns nothing of it,
        // and changes nothing. Nor does the app itself authenticated another
        // way than when it was given the grant.
        if grant.client_id != client_id || made_for != app_auth {
            return Ok(Refresh::NotThisApp);
        }
        if used.is_some() {
            if ended.is_none() {
                tx.execute("UPDATE grants SET ended = ?1, why = ?2 WHERE id = ?3", params![now as i64, Why::TokenReused.name(), grant_id])
                    .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
            }
            return Ok(Refresh::Reused { grant_id });
        }
        if ended.is_some() || now >= grant.expires {
            return Ok(Refresh::Unknown);
        }
        let scopes = match scope {
            None => grant.scopes.clone(),
            Some(asked) => {
                // Each once, in the order asked (as an authorization request's).
                let mut asked_once: Vec<String> = Vec::new();
                for scope in asked.split(' ').filter(|s| !s.is_empty()) {
                    if !asked_once.iter().any(|s| s == scope) {
                        asked_once.push(scope.to_string());
                    }
                }
                let asked = asked_once;
                if asked.is_empty() || asked.iter().any(|s| !grant.scopes.contains(s)) {
                    return Ok(Refresh::ScopeNotGranted);
                }
                asked
            }
        };
        tx.execute("UPDATE refresh_tokens SET used = ?1 WHERE hash = ?2", params![now as i64, hash(token).to_vec()]).map_err(|e| e.to_string())?;
        let refresh_token = random_id();
        tx.execute("INSERT INTO refresh_tokens (hash, grant_id, issued) VALUES (?1, ?2, ?3)", params![hash(&refresh_token).to_vec(), grant_id, now as i64])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(Refresh::Rotated { grant, scopes, refresh_token })
    }

    /// End a grant. False when there is none live of that id.
    pub fn revoke(&self, grant_id: &str, why: Why, now: u64) -> Result<bool, String> {
        let conn = self.conn.lock().unwrap();
        let changed = conn
            .execute("UPDATE grants SET ended = ?1, why = ?2 WHERE id = ?3 AND ended IS NULL", params![now as i64, why.name(), grant_id])
            .map_err(|e| e.to_string())?;
        Ok(changed == 1)
    }

    /// A user ends a grant of their own. False when there is none live of
    /// that id that is this user's: another's is not ended, nor told apart
    /// from one that isn't there.
    pub fn revoke_of_user(&self, grant_id: &str, user: &str, now: u64) -> Result<bool, String> {
        let conn = self.conn.lock().unwrap();
        let changed = conn
            .execute(
                "UPDATE grants SET ended = ?1, why = ?2 WHERE id = ?3 AND user = ?4 AND ended IS NULL",
                params![now as i64, Why::User.name(), grant_id, user],
            )
            .map_err(|e| e.to_string())?;
        Ok(changed == 1)
    }

    /// `POST /revoke` (RFC 7009): the app gives a refresh token up, used or
    /// not, and its grant ends. The grant's id when one ended by this; none
    /// for a token unknown, another app's, or of a grant ended already (to
    /// the app each is the same answer).
    pub fn revoke_by_token(&self, token: &str, client_id: &str, now: u64) -> Result<Option<String>, String> {
        let conn = self.conn.lock().unwrap();
        let grant_id: Option<String> = conn
            .query_row(
                "SELECT g.id FROM refresh_tokens t JOIN grants g ON g.id = t.grant_id
                 WHERE t.hash = ?1 AND g.client_id = ?2 AND g.ended IS NULL",
                params![hash(token).to_vec(), client_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(grant_id) = grant_id else { return Ok(None) };
        conn.execute("UPDATE grants SET ended = ?1, why = ?2 WHERE id = ?3", params![now as i64, Why::App.name(), grant_id]).map_err(|e| e.to_string())?;
        Ok(Some(grant_id))
    }

    /// A login session ended (a sign-out, or a sign-in over it): its
    /// `online_access` grants end, the ones kept already (their ids) and
    /// the ones a code of that session would still make.
    pub fn end_session(&self, session: [u8; 32], now: u64) -> Result<Vec<String>, String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        let ids: Vec<String> = {
            let mut q = tx.prepare("SELECT id FROM grants WHERE session = ?1 AND ended IS NULL").map_err(|e| e.to_string())?;
            let rows = q.query_map(params![session.to_vec()], |r| r.get(0)).map_err(|e| e.to_string())?;
            rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
        };
        tx.execute("UPDATE grants SET ended = ?1, why = ?2 WHERE session = ?3 AND ended IS NULL", params![now as i64, Why::SessionEnded.name(), session.to_vec()])
            .map_err(|e| e.to_string())?;
        // And the ones not kept yet (`keep`). A session's mark is remembered
        // for as long as a session lasts at most: no grant made in it would
        // have gone on after that.
        tx.execute("DELETE FROM temp.sessions_ended WHERE ended + ?1 <= ?2", params![crate::session::SESSION_MAX_SECS as i64, now as i64]).map_err(|e| e.to_string())?;
        tx.execute("INSERT OR REPLACE INTO temp.sessions_ended (session, ended) VALUES (?1, ?2)", params![session.to_vec(), now as i64]).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(ids)
    }

    /// A session's end at these pages, a sign-out or a sign-in over it:
    /// its grants end when somebody (`user`) was signed in to it. A session
    /// nobody signed in to has no grant and no code (a consent needs a user,
    /// and a sign-in gives the session a new id), and is not remembered: such
    /// a session costs no password to open, and each remembered one is a row
    /// for eight hours.
    pub fn end_session_of(&self, user: Option<&str>, session: [u8; 32], now: u64) -> Result<Vec<String>, String> {
        match user {
            Some(_) => self.end_session(session, now),
            None => Ok(Vec::new()),
        }
    }

    #[cfg(test)]
    fn sessions_remembered(&self) -> i64 {
        self.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM temp.sessions_ended", [], |r| r.get(0)).unwrap()
    }

    /// A user's live grants, newest first: what their page lists.
    pub fn of_user(&self, user: &str, now: u64) -> Result<Vec<Kept>, String> {
        let conn = self.conn.lock().unwrap();
        let mut q = conn
            .prepare(&format!("SELECT {COLUMNS} FROM grants WHERE user = ?1 AND ended IS NULL AND expires > ?2 ORDER BY created DESC, id"))
            .map_err(|e| e.to_string())?;
        let rows = q.query_map(params![user, now as i64], row).map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    /// Whether a grant of this id is live: kept, not ended, in its time.
    pub fn is_live(&self, grant_id: &str, now: u64) -> Result<bool, String> {
        let conn = self.conn.lock().unwrap();
        let found: Option<i64> = conn
            .query_row("SELECT 1 FROM grants WHERE id = ?1 AND ended IS NULL AND expires > ?2", params![grant_id, now as i64], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(found.is_some())
    }

    /// Whether a grant of this id was kept and has been ended (revoked, or
    /// ended with its session). False for one that is live, and for an id
    /// that was never kept (a grant with no refresh token).
    pub fn is_ended(&self, grant_id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().unwrap();
        let ended: Option<Option<i64>> = conn.query_row("SELECT ended FROM grants WHERE id = ?1", params![grant_id], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        Ok(ended.flatten().is_some())
    }

    /// Why a grant ended, when it has.
    pub fn ended_why(&self, grant_id: &str) -> Result<Option<String>, String> {
        let conn = self.conn.lock().unwrap();
        let why: Option<Option<String>> = conn.query_row("SELECT why FROM grants WHERE id = ?1", params![grant_id], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        Ok(why.flatten())
    }

    #[cfg(test)]
    fn count(&self, table: &str) -> i64 {
        self.conn.lock().unwrap().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(id: &str, app: &str, user: &str) -> Grant {
        Grant {
            id: id.to_string(),
            client_id: app.to_string(),
            redirect_uri: "https://app.example/cb".to_string(),
            code_challenge: "c".to_string(),
            user: user.to_string(),
            fhir_user: format!("Practitioner/{user}"),
            scopes: ["launch/patient", "offline_access", "patient/Observation.rs", "patient/Condition.rs"].map(String::from).to_vec(),
            patient: Some("a".to_string()),
            encounter: None,
            nonce: None,
            session: None,
        }
    }

    fn rotated(r: Refresh) -> (Kept, Vec<String>, String) {
        match r {
            Refresh::Rotated { grant, scopes, refresh_token } => (grant, scopes, refresh_token),
            other => panic!("not rotated: {other:?}"),
        }
    }

    #[test]
    fn a_refresh_rotates_the_token_and_an_old_one_shown_again_revokes_the_grant() {
        let grants = Grants::in_memory();
        let first = grants.keep(&grant("g1", "app", "smith"), Kind::Offline, None, 10_000, "public", 100).unwrap();
        assert_eq!(first.len(), 43, "256 bits, base64url");
        let (kept, scopes, second) = rotated(grants.refresh(&first, "app", "public", None, 200).unwrap());
        assert_eq!((kept.id.as_str(), kept.patient.as_deref(), kept.fhir_user.as_str()), ("g1", Some("a"), "Practitioner/smith"));
        assert_eq!(scopes, kept.scopes, "no scope asked: the grant's");
        assert_ne!(second, first);
        let (_, _, third) = rotated(grants.refresh(&second, "app", "public", None, 300).unwrap());
        assert!(grants.is_live("g1", 300).unwrap());
        // The first, used at 200, comes again: a copy is out.
        assert_eq!(grants.refresh(&first, "app", "public", None, 400).unwrap(), Refresh::Reused { grant_id: "g1".to_string() });
        assert!(!grants.is_live("g1", 400).unwrap());
        assert_eq!(grants.ended_why("g1").unwrap().as_deref(), Some("token-reused"));
        // The newest token, never used, is no good either now.
        assert_eq!(grants.refresh(&third, "app", "public", None, 500).unwrap(), Refresh::Unknown);
        // And the old one says the same thing again, changing nothing.
        assert_eq!(grants.refresh(&first, "app", "public", None, 600).unwrap(), Refresh::Reused { grant_id: "g1".to_string() });
    }

    #[test]
    fn a_token_is_kept_as_its_hash_alone() {
        let grants = Grants::in_memory();
        let token = grants.keep(&grant("g1", "app", "smith"), Kind::Offline, None, 10_000, "public", 100).unwrap();
        let conn = grants.conn.lock().unwrap();
        let kept: Vec<u8> = conn.query_row("SELECT hash FROM refresh_tokens", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, hash(&token).to_vec());
        let dump: String = conn
            .query_row("SELECT group_concat(id || client_id || user || fhir_user || scopes || COALESCE(patient, '') || kind) FROM grants", [], |r| r.get(0))
            .unwrap();
        assert!(!dump.contains(&token));
    }

    #[test]
    fn a_refresh_never_gets_more_than_the_grant() {
        let grants = Grants::in_memory();
        let token = grants.keep(&grant("g1", "app", "smith"), Kind::Offline, None, 10_000, "public", 100).unwrap();
        for more in ["patient/Observation.rs patient/Patient.rs", "user/*.rs", "patient/*.rs", "patient/Observation.cruds", " "] {
            assert_eq!(grants.refresh(&token, "app", "public", Some(more), 200).unwrap(), Refresh::ScopeNotGranted, "{more:?}");
        }
        // Refused so, the token is not used up.
        let (kept, scopes, next) = rotated(grants.refresh(&token, "app", "public", Some("patient/Observation.rs launch/patient"), 200).unwrap());
        assert_eq!(scopes, ["patient/Observation.rs", "launch/patient"]);
        // Fewer for one access token; the grant is what was consented to.
        assert_eq!(kept.scopes.len(), 4);
        let (_, scopes, _) = rotated(grants.refresh(&next, "app", "public", None, 300).unwrap());
        assert_eq!(scopes.len(), 4);
    }

    #[test]
    fn a_token_is_its_app_s_alone() {
        let grants = Grants::in_memory();
        let token = grants.keep(&grant("g1", "app", "smith"), Kind::Offline, None, 10_000, "public", 100).unwrap();
        assert_eq!(grants.refresh(&token, "other", "public", None, 200).unwrap(), Refresh::NotThisApp);
        assert_eq!(grants.revoke_by_token(&token, "other", 200).unwrap(), None);
        // Neither used the token up nor ended the grant.
        let (_, _, next) = rotated(grants.refresh(&token, "app", "public", None, 300).unwrap());
        // A used token in another app's hands doesn't revoke either.
        assert_eq!(grants.refresh(&token, "other", "public", None, 400).unwrap(), Refresh::NotThisApp);
        assert!(grants.is_live("g1", 400).unwrap());
        rotated(grants.refresh(&next, "app", "public", None, 500).unwrap());
    }

    #[test]
    fn a_grant_is_for_the_way_its_app_authenticated() {
        let grants = Grants::in_memory();
        let signed = grants.keep(&grant("g1", "app", "smith"), Kind::Offline, None, 10_000, "asymmetric", 100).unwrap();
        // The app's client_id alone, with nothing signed: not this grant's app.
        assert_eq!(grants.refresh(&signed, "app", "public", None, 200).unwrap(), Refresh::NotThisApp);
        let (_, _, next) = rotated(grants.refresh(&signed, "app", "asymmetric", None, 300).unwrap());
        // Registered as a public app since: the grant ends at the start.
        let known = |user: &str| Some(format!("Practitioner/{user}"));
        let started = grants.start(&known, &[("app", "public")], 400).unwrap();
        assert_eq!(started.app_gone, ["g1"]);
        // Neither way of authenticating gets anything of it now.
        assert_eq!(grants.refresh(&next, "app", "public", None, 500).unwrap(), Refresh::NotThisApp);
        assert_eq!(grants.refresh(&next, "app", "asymmetric", None, 500).unwrap(), Refresh::Unknown);
        assert!(!grants.is_live("g1", 500).unwrap());
    }

    #[test]
    fn a_grant_ends_at_its_time() {
        let grants = Grants::in_memory();
        let token = grants.keep(&grant("g1", "app", "smith"), Kind::Offline, None, 1_000, "public", 100).unwrap();
        let (_, _, next) = rotated(grants.refresh(&token, "app", "public", None, 999).unwrap());
        assert_eq!(grants.refresh(&next, "app", "public", None, 1_000).unwrap(), Refresh::Unknown);
        assert!(!grants.is_live("g1", 1_000).unwrap());
        assert!(grants.of_user("smith", 1_000).unwrap().is_empty());
    }

    #[test]
    fn revoking_ends_a_grant_for_every_token_of_it() {
        let grants = Grants::in_memory();
        let a = grants.keep(&grant("g1", "app", "smith"), Kind::Offline, None, 10_000, "public", 100).unwrap();
        let b = grants.keep(&grant("g2", "app", "smith"), Kind::Offline, None, 10_000, "public", 101).unwrap();
        assert_eq!(grants.of_user("smith", 150).unwrap().iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["g2", "g1"]);
        // The user ends one.
        assert!(grants.revoke("g1", Why::User, 200).unwrap());
        assert!(!grants.revoke("g1", Why::User, 201).unwrap(), "once");
        assert!(!grants.revoke("none", Why::User, 201).unwrap());
        assert_eq!(grants.refresh(&a, "app", "public", None, 300).unwrap(), Refresh::Unknown);
        assert_eq!(grants.ended_why("g1").unwrap().as_deref(), Some("user"));
        // The app gives the other up, by a token it has used already.
        let (_, _, b2) = rotated(grants.refresh(&b, "app", "public", None, 300).unwrap());
        assert_eq!(grants.revoke_by_token(&b, "app", 400).unwrap().as_deref(), Some("g2"));
        assert_eq!(grants.revoke_by_token(&b, "app", 401).unwrap(), None, "ended already");
        assert_eq!(grants.revoke_by_token("no-such-token", "app", 401).unwrap(), None);
        assert_eq!(grants.refresh(&b2, "app", "public", None, 500).unwrap(), Refresh::Unknown);
        assert!(grants.of_user("smith", 500).unwrap().is_empty());
    }

    #[test]
    fn a_user_ends_their_own_grants_and_nobody_else_s() {
        let grants = Grants::in_memory();
        let smith = grants.keep(&grant("g1", "app", "smith"), Kind::Offline, None, 10_000, "public", 100).unwrap();
        let jones = grants.keep(&grant("g2", "app", "jones"), Kind::Offline, None, 10_000, "public", 100).unwrap();
        assert!(!grants.revoke_of_user("g2", "smith", 200).unwrap(), "another user's");
        assert!(!grants.revoke_of_user("none", "smith", 200).unwrap());
        rotated(grants.refresh(&jones, "app", "public", None, 300).unwrap());
        assert!(grants.revoke_of_user("g1", "smith", 300).unwrap());
        assert!(!grants.revoke_of_user("g1", "smith", 301).unwrap(), "once");
        assert_eq!(grants.refresh(&smith, "app", "public", None, 400).unwrap(), Refresh::Unknown);
        assert_eq!(grants.ended_why("g1").unwrap().as_deref(), Some("user"));
        assert_eq!(grants.ended_why("g2").unwrap(), None);
    }

    #[test]
    fn an_online_grant_ends_with_its_session_and_at_a_start() {
        let grants = Grants::in_memory();
        let s1 = session_mark("session-1");
        let on1 = grants.keep(&grant("on1", "app", "smith"), Kind::Online, Some(s1), 10_000, "public", 100).unwrap();
        let on2 = grants.keep(&grant("on2", "app", "smith"), Kind::Online, Some(session_mark("session-2")), 10_000, "public", 100).unwrap();
        let off = grants.keep(&grant("off", "app", "smith"), Kind::Offline, None, 10_000, "public", 100).unwrap();
        assert_eq!(grants.end_session(s1, 200).unwrap(), ["on1"]);
        assert_eq!(grants.end_session(s1, 201).unwrap(), Vec::<String>::new());
        // A grant of the ended session isn't kept after it (its code was
        // given before the end).
        assert_eq!(grants.keep(&grant("late", "app", "smith"), Kind::Online, Some(s1), 10_000, "public", 202), Err(NotKept::SessionEnded));
        // The end of a session nobody signed in to ends nothing and is not
        // remembered; one somebody signed in to is, once.
        assert_eq!(grants.sessions_remembered(), 1);
        assert_eq!(grants.end_session_of(None, session_mark("anonymous"), 202).unwrap(), Vec::<String>::new());
        assert_eq!(grants.sessions_remembered(), 1);
        grants.end_session_of(Some("smith"), session_mark("session-3"), 202).unwrap();
        grants.end_session_of(Some("smith"), session_mark("session-3"), 203).unwrap();
        assert_eq!(grants.sessions_remembered(), 2);
        // And for as long as a session lasts at most.
        grants.end_session_of(Some("smith"), session_mark("session-4"), 202 + crate::session::SESSION_MAX_SECS).unwrap();
        assert_eq!(grants.sessions_remembered(), 2, "session-3 (ended at 203) and session-4");
        grants.end_session_of(Some("smith"), session_mark("session-5"), 203 + crate::session::SESSION_MAX_SECS).unwrap();
        assert_eq!(grants.sessions_remembered(), 2, "session-4 and session-5");
        assert_eq!(grants.of_user("smith", 203).unwrap().iter().filter(|k| k.id == "late").count(), 0);
        assert_eq!(grants.refresh(&on1, "app", "public", None, 300).unwrap(), Refresh::Unknown);
        let (_, _, on2) = rotated(grants.refresh(&on2, "app", "public", None, 300).unwrap());
        // A start: the sessions are gone, and the online grants with them.
        let known = |user: &str| (user == "smith").then(|| "Practitioner/smith".to_string());
        let started = grants.start(&known, &[("app", "public")], 400).unwrap();
        assert_eq!(started, Started { online_ended: 1, user_gone: vec![], app_gone: vec![] });
        assert_eq!(grants.refresh(&on2, "app", "public", None, 500).unwrap(), Refresh::Unknown);
        rotated(grants.refresh(&off, "app", "public", None, 500).unwrap());
    }

    #[test]
    fn a_start_revokes_what_has_lost_its_user_or_its_app() {
        let grants = Grants::in_memory();
        let stays = grants.keep(&grant("stays", "app", "smith"), Kind::Offline, None, 10_000_000, "public", 100).unwrap();
        let user_gone = grants.keep(&grant("user-gone", "app", "jones"), Kind::Offline, None, 10_000_000, "public", 100).unwrap();
        let user_other = grants.keep(&grant("user-other", "app", "amy"), Kind::Offline, None, 10_000_000, "public", 100).unwrap();
        let app_gone = grants.keep(&grant("app-gone", "old-app", "smith"), Kind::Offline, None, 10_000_000, "public", 100).unwrap();
        // jones is gone; amy is still a user, and is a patient now.
        let known = |user: &str| match user {
            "smith" => Some("Practitioner/smith".to_string()),
            "amy" => Some("Patient/amy".to_string()),
            _ => None,
        };
        let mut started = grants.start(&known, &[("app", "public")], 200).unwrap();
        started.user_gone.sort();
        assert_eq!(started, Started { online_ended: 0, user_gone: vec!["user-gone".to_string(), "user-other".to_string()], app_gone: vec!["app-gone".to_string()] });
        rotated(grants.refresh(&stays, "app", "public", None, 300).unwrap());
        for (token, app) in [(&user_gone, "app"), (&user_other, "app"), (&app_gone, "old-app")] {
            assert_eq!(grants.refresh(token, app, "public", None, 300).unwrap(), Refresh::Unknown);
        }
        // Back in the configuration, a revoked grant stays revoked.
        let all = |user: &str| Some(format!("Practitioner/{user}"));
        assert_eq!(grants.start(&all, &[("app", "public"), ("old-app", "public")], 400).unwrap(), Started::default());
        assert_eq!(grants.refresh(&app_gone, "old-app", "public", None, 500).unwrap(), Refresh::Unknown);
        // Rows ended long ago are dropped, their tokens with them; the live one stays.
        assert_eq!((grants.count("grants"), grants.count("refresh_tokens")), (4, 5));
        grants.start(&known, &[("app", "public")], 200 + KEPT_AFTER_END_SECS).unwrap();
        assert_eq!((grants.count("grants"), grants.count("refresh_tokens")), (1, 2));
    }

    #[test]
    fn the_file_is_its_owner_s_and_reopens_with_what_it_held() {
        let dir = std::env::temp_dir().join(format!("sazare-authz-grants-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let token = {
            let grants = Grants::open(&path).unwrap();
            grants.keep(&grant("g1", "app", "smith"), Kind::Offline, None, 10_000, "public", 100).unwrap()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let grants = Grants::open(&path).unwrap();
        rotated(grants.refresh(&token, "app", "public", None, 200).unwrap());
        drop(grants);
        // A file of another schema is not read as this one.
        Connection::open(&path).unwrap().execute_batch("PRAGMA user_version = 99;").unwrap();
        let refused = Grants::open(&path).err().expect("refused");
        assert!(refused.contains("schema 99"), "{refused}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn which_scope_a_grant_is_kept_for() {
        let s = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(Kind::of(&s(&["launch/patient", "patient/*.rs"])), None);
        assert_eq!(Kind::of(&s(&["online_access"])), Some(Kind::Online));
        assert_eq!(Kind::of(&s(&["online_access", "offline_access"])), Some(Kind::Offline));
    }
}

#[cfg(test)]
mod with_a_reader {
    use super::*;

    /// A backup reads the file while the server writes it (`VACUUM INTO`, a
    /// read transaction of another connection). In WAL a reader doesn't hold
    /// a writer up: a refresh, a keep and a revoke go on while one is open.
    #[test]
    fn a_read_transaction_of_another_connection_holds_no_write_up() {
        let dir = std::env::temp_dir().join(format!("sazare-authz-reader-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let grants = Grants::open(&path).unwrap();
        let grant = |id: &str| Grant {
            id: id.into(), client_id: "app".into(), redirect_uri: "https://a/cb".into(), code_challenge: "c".into(), user: "u".into(),
            fhir_user: "Practitioner/u".into(), scopes: vec!["offline_access".into()], patient: None, encounter: None, nonce: None, session: None,
        };
        let token = grants.keep(&grant("g1"), Kind::Offline, None, 10_000, "public", 100).unwrap();
        // The reader: a transaction that has read, and stays open.
        let reader = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let seen: i64 = reader.query_row("SELECT COUNT(*) FROM grants", [], |r| r.get(0)).unwrap();
        assert_eq!(seen, 1);
        let started = std::time::Instant::now();
        let next = match grants.refresh(&token, "app", "public", None, 200).unwrap() {
            Refresh::Rotated { refresh_token, .. } => refresh_token,
            other => panic!("{other:?}"),
        };
        grants.keep(&grant("g2"), Kind::Offline, None, 10_000, "public", 200).unwrap();
        assert!(grants.revoke("g2", Why::User, 300).unwrap());
        assert_eq!(grants.end_session(session_mark("none"), 300).unwrap(), Vec::<String>::new());
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "no wait for the reader: {:?}", started.elapsed());
        // The reader still sees what it saw; a backup taken now (as `backup`
        // takes it) has the writes.
        assert_eq!(reader.query_row("SELECT COUNT(*) FROM grants", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let copy = dir.join("copy.sqlite");
        Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap().execute("VACUUM INTO ?1", [copy.to_str().unwrap()]).unwrap();
        let copied = Grants::open(&copy).unwrap();
        assert!(matches!(copied.refresh(&next, "app", "public", None, 400).unwrap(), Refresh::Rotated { .. }));
        // And a backup running through a write: a VACUUM INTO while a
        // refresh is made, the other way round.
        drop(reader);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
