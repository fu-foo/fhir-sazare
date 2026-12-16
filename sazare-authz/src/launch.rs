//! A launch from the EHR's side (design/smart-authorization.md, §5.5): what
//! a practitioner user made at the launch page, by picking a patient,
//! perhaps one of the patient's encounters, and an app. The app is sent the
//! launch's id (`launch`), and names it in its authorization request; the
//! request then is for that patient, and nobody is asked for one again.
//!
//! A launch's id is 256 random bits, kept as its hash, for five minutes and
//! one use; it is the launch of one app and one user. Named by another app,
//! it is not used up (the app it was made for has done nothing); named by
//! its app, it is, whatever comes of the request.

use crate::session::random_id;
use sha2::Digest;
use std::collections::HashMap;
use std::sync::Mutex;

/// How long a launch may be named, in seconds.
pub const LAUNCH_LIFE_SECS: u64 = 300;
/// The launches kept at most; one more drops the oldest.
pub const MAX_LAUNCHES: usize = 10_000;

/// What a launch is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// The user who made it, by name: the only one whose login may go on
    /// with it.
    pub user: String,
    /// The app it was made for.
    pub client_id: String,
    /// The patient picked.
    pub patient: String,
    /// The encounter picked, when one was.
    pub encounter: Option<String>,
}

struct Kept {
    launch: Launch,
    made: u64,
}

/// The launches made and not yet named, by the SHA-256 of each id.
#[derive(Default)]
pub struct Launches {
    launches: Mutex<HashMap<[u8; 32], Kept>>,
}

fn hash(id: &str) -> [u8; 32] {
    sha2::Sha256::digest(id.as_bytes()).into()
}

impl Launches {
    pub fn new() -> Self {
        Self::default()
    }

    /// Make a launch at `now`: its id, to send to the app.
    pub fn make(&self, launch: Launch, now: u64) -> String {
        let mut launches = self.launches.lock().unwrap();
        launches.retain(|_, k| now < k.made + LAUNCH_LIFE_SECS);
        while launches.len() >= MAX_LAUNCHES {
            let Some(oldest) = launches.iter().min_by_key(|(_, k)| k.made).map(|(h, _)| *h) else { break };
            launches.remove(&oldest);
        }
        let id = random_id();
        launches.insert(hash(&id), Kept { launch, made: now });
        id
    }

    /// The launch an authorization request names, for the app that makes
    /// the request: once. `None` for an id nobody made, one past its five
    /// minutes, one named before, or another app's (which stays as it was).
    pub fn take(&self, id: &str, client_id: &str, now: u64) -> Option<Launch> {
        let mut launches = self.launches.lock().unwrap();
        let key = hash(id);
        let kept = launches.get(&key)?;
        if now >= kept.made + LAUNCH_LIFE_SECS {
            launches.remove(&key);
            return None;
        }
        if kept.launch.client_id != client_id {
            return None;
        }
        launches.remove(&key).map(|k| k.launch)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.launches.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(app: &str) -> Launch {
        Launch { user: "drsmith".into(), client_id: app.into(), patient: "a".into(), encounter: Some("e1".into()) }
    }

    #[test]
    fn a_launch_is_named_once_by_its_app_within_five_minutes() {
        let launches = Launches::new();
        let id = launches.make(launch("app"), 1000);
        assert_eq!(id.len(), 43, "256 bits");
        // Another app naming it gets nothing, and doesn't use it up.
        assert_eq!(launches.take(&id, "other", 1001), None);
        assert_eq!(launches.take("not-an-id", "app", 1001), None);
        assert_eq!(launches.take(&id, "app", 1002), Some(launch("app")));
        // Once.
        assert_eq!(launches.take(&id, "app", 1003), None);
        // Five minutes, to the second.
        let id = launches.make(launch("app"), 2000);
        let late = launches.make(launch("app"), 2000);
        assert_eq!(launches.take(&id, "app", 2000 + LAUNCH_LIFE_SECS - 1), Some(launch("app")));
        assert_eq!(launches.take(&late, "app", 2000 + LAUNCH_LIFE_SECS), None);
        assert_eq!(launches.len(), 0, "a launch past its time is not kept");
    }

    #[test]
    fn launches_are_kept_as_hashes_and_the_table_is_bounded() {
        let launches = Launches::new();
        let id = launches.make(launch("app"), 0);
        assert!(launches.launches.lock().unwrap().keys().all(|k| k[..] != id.as_bytes()[..32]));
        assert!(launches.launches.lock().unwrap().contains_key(&hash(&id)));
        // Two ids are two.
        assert_ne!(launches.make(launch("app"), 0), id);
        // Old ones go when new ones are made; the table never grows past its bound.
        for n in 0..MAX_LAUNCHES as u64 + 5 {
            launches.make(launch("app"), 1 + n / 100_000);
        }
        assert_eq!(launches.len(), MAX_LAUNCHES);
        launches.make(launch("app"), LAUNCH_LIFE_SECS + 10);
        assert_eq!(launches.len(), 1, "the ones past their time are dropped at the next");
    }
}
