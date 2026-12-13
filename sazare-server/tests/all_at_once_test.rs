//! Writes, rebuilds of the search index, a backup and a stop, all at once.
//!
//! Each was tested alone (a stop during a rebuild, a write whose client
//! leaves, a crash between the store and the index); this runs them
//! together, as a server meets them, and then checks what must hold:
//!
//! - the server exits within the stop's grace, the rebuild it met stopped
//!   and its unfinished generation removed;
//! - after a restart, every write that was answered 2xx is there, and only
//!   writes that were sent (one in flight at the stop may or may not be);
//! - the search index agrees with the store, resource by resource, and the
//!   stop was clean (nothing indexed again at the restart), seeds a rebuild
//!   had read and then saw deleted or changed included;
//! - a conditional create sent again, a conditional update or a conditional
//!   patch matches the
//!   one resource its condition made, before a rebuild's switch or after it,
//!   and never makes a second (each condition written by one writer, one
//!   request at a time: two sent at once may both create, a stated limit),
//!   sent as a request of its own or as a transaction's `ifNoneExist`, in
//!   either way made and in either way sent again;
//! - the backup, taken while writes are answered, starts as a data directory
//!   of its own and holds one moment's copy: every write answered before it
//!   began, none sent after it ended, and of the writes in between, each
//!   writer's up to one point, with every write answered before one it holds
//!   was sent; its index (rebuilt from it) agrees with it, and
//!   `sazare-server check` passes on it.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_sazare-server");

/// The writers, each with resources of its own (so a resource's writes are
/// in order, one at a time), and how many resources each.
const WRITERS: usize = 8;
const PER_WRITER: usize = 12;
/// Resources imported first, so that a rebuild takes a while.
const SEED: usize = 20_000;
/// The writers of conditional writes, each with conditions of its own.
const CONDITIONAL: usize = 2;
/// How many conditions back a conditional create is sent again: made a
/// little before (in a rebuild, say, that has switched since).
const AGAIN: usize = 20;
/// Writes run at least this long before the backup (and until enough are
/// answered): rebuilds are under way by then.
const BEFORE_BACKUP: Duration = Duration::from_secs(2);
const SYSTEM: &str = "urn:sazare-test";
/// At most this many conditions: their resources all fall in a rebuild's
/// first batch (`BATCH` in index_generation.rs, 1,000).
const CONDITIONS: usize = 900;
const _: () = assert!(CONDITIONS < 1000, "a rebuild's first batch holds every condition's resource");

/// The server process, killed if a failed assertion leaves it running.
struct Guard(std::process::Child);

impl Drop for Guard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Start a server on `dir`/data, logging to `dir`/server.log, and wait until
/// it answers and its search index is ready. Returns it, its base URL and
/// its configuration file.
async fn start(dir: &std::path::Path) -> (Guard, String, std::path::PathBuf) {
    let cfg = dir.join("config.yaml");
    let log = dir.join("server.log");
    let client = reqwest::Client::new();
    for _ in 0..5 {
        let port = free_port();
        std::fs::write(
            &cfg,
            format!(
                "server:\n  host: 127.0.0.1\n  port: {port}\nauth:\n  enabled: false\nstorage:\n  data_dir: {}\nlog:\n  level: info\n",
                dir.join("data").display()
            ),
        )
        .unwrap();
        let out = std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap();
        let mut server = Guard(
            Command::new(BIN)
                .args(["run", "--config", cfg.to_str().unwrap()])
                .stdout(Stdio::from(out.try_clone().unwrap()))
                .stderr(Stdio::from(out))
                .spawn()
                .unwrap(),
        );
        let pid = server.0.id();
        let run = dir.join("data/sazare.run.json");
        let base = format!("http://127.0.0.1:{port}");
        for _ in 0..1200 {
            if server.0.try_wait().unwrap().is_some() {
                break; // the port was taken: another one
            }
            let ours = std::fs::read_to_string(&run)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .is_some_and(|r| r["pid"] == pid);
            if ours
                && let Ok(r) = client.get(format!("{base}/health")).send().await
                && let Ok(h) = r.json::<Value>().await
                && h["index"]["state"] == "ready"
            {
                return (server, base, cfg);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    panic!("server did not start: {}", std::fs::read_to_string(&log).unwrap_or_default());
}

fn logs(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("server.log")).unwrap_or_default()
        + &std::fs::read_to_string(dir.join("data/logs/sazare.log")).unwrap_or_default()
}

/// What a resource holds: its family name, or nothing (deleted, or never
/// written).
type State = Option<String>;

/// A resource's writes, in the order its writer sent them.
struct Writes {
    /// The state of the last write answered 2xx (at first, what it held
    /// before any: nothing, or a seed's import).
    acked: State,
    /// A write sent whose answer never came (the server stopping): it may
    /// have been made or not. At most one, its writer stopping after it.
    unknown: Option<State>,
    /// What it held before any write, then every state a write was sent to
    /// give it, answered or not.
    sent: Vec<State>,
    /// Where in `sent` the last write answered 2xx is (0: none was).
    acked_at: usize,
}

impl Writes {
    fn new(initial: State) -> Self {
        Writes { acked: initial.clone(), unknown: None, sent: vec![initial], acked_at: 0 }
    }
}

fn id(writer: usize, k: usize) -> String {
    format!("w{writer}-{k}")
}

fn seed(i: usize) -> (String, State) {
    (format!("s{i}"), Some(format!("Seed{i}")))
}

/// A write as sent, in the order of all writes: who sent it, to what, and
/// when it was sent and answered 2xx on one clock shared by all writers.
struct Sent {
    writer: usize,
    rid: String,
    state: State,
    sent: usize,
    acked: Option<usize>,
}

/// What the writers share.
#[derive(Default)]
struct Shared {
    ledger: Mutex<HashMap<String, Writes>>,
    /// Every write, in the order sent (a writer's own in its order).
    order: Mutex<Vec<Sent>>,
    clock: AtomicUsize,
    /// Writes answered 2xx.
    acked: AtomicUsize,
    /// Deletes of a resource that existed, answered 2xx.
    deletes: AtomicUsize,
    /// PUTs of a resource deleted before, answered 2xx.
    recreations: AtomicUsize,
    /// Seeds deleted or changed, answered 2xx, after a rebuild had read them
    /// and before it ended, in rebuilds that then switched (not stopped).
    read_then_changed: AtomicUsize,
    stop_sent: AtomicBool,
    /// The conditions, by identifier value.
    conditions: Mutex<HashMap<String, Condition>>,
    /// Matches that may be across a rebuild's switch (see `Across`).
    across: Mutex<Vec<(Across, usize, Instant)>>,
    /// Rebuilds seen started (the one running, if any), and whether one
    /// runs.
    rebuild: AtomicUsize,
    rebuilding: AtomicBool,
    /// What the watcher saw of each rebuild.
    seen: Mutex<HashMap<usize, Seen>>,
}

/// A match across rebuild `r`'s switch: of a resource made (or a delete
/// made) through `r`'s replay, by a request sent after `r` switched and
/// answered before the next rebuild switched, so answered by `r`'s generation
/// (the next one, reading the store anew, would not test `r`'s replay).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Across {
    /// A conditional create sent again, update or patch.
    Again,
    Updated,
    Patched,
    /// A conditional create sent again after the condition was deleted
    /// through the replay and made again: it matches the one made again only
    /// (an index row the delete left would be a second match).
    Deleted,
    /// Of those: made by a transaction (then sent again, updated or patched);
    /// sent again in a transaction.
    MadeInTransaction,
    SentInTransaction,
}

/// One rebuild, as /health answered. What the server answered held at some
/// point between the request's sending and its answer: a bound that holds
/// after it is taken at the answer, one that holds until it at the sending.
struct Seen {
    /// The first answer with `done > 0` (when it was received): the rebuild
    /// had read its first batch by then.
    read_first_batch: Option<Instant>,
    /// The last request answered "rebuilding" (when it was sent): it had not
    /// switched by then (the server ends "rebuilding" at the switch, under
    /// the write gate, before any write after it is stored).
    last_rebuilding: Instant,
    /// Seen to end before the stop (switched).
    switched: bool,
    /// The first answer saying it was over (when it was received): it had
    /// switched by then.
    over_at: Option<Instant>,
}

/// A condition (an identifier) and the one resource it must match.
#[derive(Clone)]
struct Condition {
    /// The resource the conditional create made, or made again after a
    /// delete (none: not answered yet), and every one it made.
    id: Option<String>,
    ids: Vec<String>,
    /// The rebuild running when it was made, if one was, and when its
    /// making was sent and answered.
    made_in: Option<usize>,
    made_between: Option<(Instant, Instant)>,
    /// Made by a transaction's `ifNoneExist` (the last time it was made).
    made_by_transaction: bool,
    /// What the last write answered 2xx gave it: a family, or nothing
    /// (deleted; or, with no `id`, not made yet).
    acked: State,
    /// A write whose answer never came: what it would give (the create's or
    /// an update's family, nothing for a delete).
    unknown: Option<State>,
    /// What it held before any write (nothing), then what every write was
    /// sent to give it; and where in it the last answered write is.
    sent: Vec<State>,
    acked_at: usize,
    /// Its delete: in which rebuild, sent and answered when.
    deleted: Option<(Option<usize>, (Instant, Instant))>,
}

impl Default for Condition {
    fn default() -> Self {
        Condition {
            id: None,
            ids: Vec::new(),
            made_in: None,
            made_between: None,
            made_by_transaction: false,
            acked: None,
            unknown: None,
            sent: vec![None],
            acked_at: 0,
            deleted: None,
        }
    }
}

/// A write recorded as sent, its answer awaited.
struct Pending {
    rid: String,
    state: State,
    /// Where it is in its resource's `sent`, and in `order`.
    at: usize,
    in_order: usize,
    existed: bool,
    ever: bool,
}

impl Shared {
    fn stopping(&self) -> bool {
        self.stop_sent.load(SeqCst)
    }

    /// Whether a write, sent and answered at `made`, while rebuild `r` ran,
    /// reached `r`'s generation through the replay, `r` having switched since:
    /// sent after an answer said `r` had read its first batch, answered
    /// before a request still answered "rebuilding". Bounded by what the
    /// server answered, not by how soon the watcher saw it.
    ///
    /// (It relies on the store holding Patients only: a rebuild reads type by
    /// type, and `done > 0` would then say only that the first type's first
    /// batch was read.)
    fn through_replay(&self, r: usize, (sent, answered): (Instant, Instant)) -> bool {
        self.seen.lock().unwrap().get(&r).is_some_and(|seen| {
            seen.switched && seen.read_first_batch.is_some_and(|read| read <= sent) && answered < seen.last_rebuilding
        })
    }

    /// Whether a request sent at `sent` was sent after rebuild `r` switched
    /// (an answer saying it was over had been received).
    fn after_switch(&self, r: usize, sent: Instant) -> bool {
        self.seen.lock().unwrap().get(&r).and_then(|seen| seen.over_at).is_some_and(|over| over <= sent)
    }

    /// Record a match that is across `r`'s switch if it was answered (at
    /// `answered`) before the next rebuild switched: known once a request
    /// still answered "rebuilding" for it was sent later, or if none has been
    /// seen (one is seen rebuilding, asked every 10 ms, long before it can
    /// switch: a rebuild of the `SEED` resources takes seconds). Counted by
    /// `across`, when it is known.
    fn maybe_across(&self, what: Across, r: usize, answered: Instant) {
        self.across.lock().unwrap().push((what, r, answered));
    }

    /// The matches of a kind known to be across a switch.
    fn across(&self, what: Across) -> usize {
        let seen = self.seen.lock().unwrap();
        let across = self.across.lock().unwrap();
        across
            .iter()
            .filter(|(w, r, answered)| *w == what && seen.get(&(r + 1)).is_none_or(|next| *answered < next.last_rebuilding))
            .count()
    }

    /// Record a write by `writer` to `rid` (holding `initial` before any
    /// write) as sent; `choose` picks its state from how many writes the
    /// resource has had.
    fn sending(&self, writer: usize, rid: String, initial: State, choose: impl FnOnce(usize) -> State) -> Pending {
        let mut ledger = self.ledger.lock().unwrap();
        let writes = ledger.entry(rid.clone()).or_insert_with(|| Writes::new(initial));
        let state = choose(writes.sent.len() - 1);
        let (existed, ever) = (writes.acked.is_some(), writes.sent.len() > 1);
        writes.sent.push(state.clone());
        let mut order = self.order.lock().unwrap();
        order.push(Sent { writer, rid: rid.clone(), state: state.clone(), sent: self.clock.fetch_add(1, SeqCst), acked: None });
        Pending { rid, state, at: writes.sent.len() - 1, in_order: order.len() - 1, existed, ever }
    }

    /// Send it and record the answer: `false` when the writer must stop (no
    /// 2xx, which only the stop may cause).
    async fn send(&self, client: &reqwest::Client, base: &str, p: Pending) -> bool {
        let url = format!("{base}/Patient/{}", p.rid);
        let answer = match &p.state {
            Some(family) => client
                .put(&url)
                .header("Content-Type", "application/fhir+json")
                .body(json!({"resourceType": "Patient", "id": p.rid, "name": [{"family": family}]}).to_string())
                .send()
                .await,
            None => client.delete(&url).send().await,
        };
        let stopping = self.stopping();
        let answer = match answer {
            Ok(r) => {
                let code = r.status().as_u16();
                Ok((code, r.text().await.unwrap_or_default()))
            }
            Err(e) => Err(e),
        };
        // (Checked holding no lock: a failure here is the one reported.)
        if !matches!(answer, Ok((code, _)) if (200..300).contains(&code)) {
            assert!(stopping, "{}: write {:?} answered {answer:?} before the stop", p.rid, p.state);
        }
        let mut ledger = self.ledger.lock().unwrap();
        let writes = ledger.get_mut(&p.rid).unwrap();
        match answer.map(|(code, _)| code) {
            Ok(code) if (200..300).contains(&code) => {
                writes.acked = p.state.clone();
                writes.acked_at = p.at;
                self.order.lock().unwrap()[p.in_order].acked = Some(self.clock.fetch_add(1, SeqCst));
                self.acked.fetch_add(1, SeqCst);
                match (&p.state, p.existed, p.ever) {
                    (None, true, _) => self.deletes.fetch_add(1, SeqCst),
                    (Some(_), false, true) => self.recreations.fetch_add(1, SeqCst),
                    _ => 0,
                };
                true
            }
            _ => {
                // Refused at the stop (503) or cut off: may or may not be made.
                writes.unknown = Some(p.state);
                false
            }
        }
    }
}

/// One writer, until the stop is sent and a write fails; before the stop,
/// every write must be answered 2xx. Its own resources are written again and
/// again, each fourth write to one a DELETE (so each is made, deleted, made
/// again); every third write goes to a new resource instead, written once
/// (a write lost from the index, say made during a rebuild and missing from
/// the new generation, stays lost there, not repaired by the next write).
async fn writer(base: String, w: usize, sh: Arc<Shared>) {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(90)).build().unwrap();
    for n in 0.. {
        let family = format!("F{w}x{n}");
        let p = if n % 3 == 2 {
            sh.sending(w, format!("w{w}-once{n}"), None, |_| Some(family))
        } else {
            sh.sending(w, id(w, n % PER_WRITER), None, |c| (c % 4 != 3).then_some(family))
        };
        if !sh.send(&client, &base, p).await {
            return;
        }
    }
}

/// Follows /health: which rebuild runs, and which have ended (switched)
/// before the stop.
async fn watch_rebuilds(base: String, sh: Arc<Shared>) {
    let client = reqwest::Client::new();
    let (mut was, mut last_done) = (false, 0u64);
    while !sh.stopping() {
        let asked = Instant::now();
        let index = match client.get(format!("{base}/health")).send().await {
            Ok(r) => match r.json::<Value>().await {
                Ok(health) => health["index"].clone(),
                Err(e) if sh.stopping() => return drop(e),
                Err(e) => panic!("/health: {e}"),
            },
            Err(e) if sh.stopping() => return drop(e),
            Err(e) => panic!("/health: {e}"),
        };
        let answered = Instant::now();
        let now = index["state"] == "rebuilding";
        let done = index["done"].as_u64().unwrap_or(0);
        if was && (!now || done < last_done) && !sh.stopping() {
            let ended = sh.rebuild.load(SeqCst);
            let mut seen = sh.seen.lock().unwrap();
            let ended = seen.get_mut(&ended).unwrap();
            (ended.switched, ended.over_at) = (true, Some(answered));
        }
        if now && (!was || done < last_done) {
            sh.rebuild.fetch_add(1, SeqCst);
        }
        if now {
            let mut seen = sh.seen.lock().unwrap();
            let this = seen.entry(sh.rebuild.load(SeqCst)).or_insert(Seen {
                read_first_batch: None,
                last_rebuilding: asked,
                switched: false,
                over_at: None,
            });
            this.last_rebuilding = asked;
            if done > 0 && this.read_first_batch.is_none() {
                this.read_first_batch = Some(answered);
            }
        }
        sh.rebuilding.store(now, SeqCst);
        (was, last_done) = (now, done);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Conditional {
    /// A conditional create of a new condition: it creates (201).
    Create,
    /// One sent again: it matches what the first made (200, the same id).
    CreateAgain,
    /// A conditional update: it matches and updates it (200, the same id).
    Update,
    /// A conditional patch (a JSON Patch of the family): it matches and
    /// patches it (200, the same id, the family patched).
    Patch,
    /// A conditional update of a new condition: it creates (201).
    UpdateCreate,
    /// A conditional delete: it matches and deletes it (204), and then
    /// nothing is found by the condition or under the id. (With no match it
    /// would also answer 204, doing nothing: the read after it tells.)
    Delete,
    /// A conditional create of a deleted condition: it creates (201), a new
    /// resource; sent again after, it matches that one only.
    Recreate,
}

/// One writer of conditional writes, on conditions of its own, one at a
/// time: a condition is never written by two requests at once (two
/// conditional creates sent at once may both create, a limit STABILITY.md
/// states). In turn, a conditional create of a new condition, one sent
/// again for the condition made `AGAIN` before, and a conditional update,
/// delete or patch of one made `AGAIN` before (or a conditional update that
/// creates): each must match the one resource made, whatever rebuild ran or
/// switched in between, never create a second nor miss it. (`AGAIN` back, not
/// further: a match sent after the next rebuild switched is not counted as
/// testing the replay, the next generation having read the store anew.)
///
/// A conditional create is sent as a transaction's entry with `ifNoneExist`
/// instead (one entry: the transaction's own way, the store written before the
/// index, under the gate for the whole Bundle) for half the new conditions
/// sent again and then updated or patched, and a quarter of those made again
/// (by `k`), and, by writer 1, every one sent again: each kind made one way is
/// sent again both ways.
async fn conditional_writer(base: String, c: usize, sh: Arc<Shared>) {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(90)).build().unwrap();
    for n in 0usize.. {
        // No more than a rebuild's first batch (see below): stopped near it,
        // whatever the pace (a server less busy elsewhere makes them faster).
        if sh.conditions.lock().unwrap().len() >= CONDITIONS {
            return;
        }
        let k = n / 3;
        // One in four slots of the second and third kinds (`k` ≡ 3 mod 4) go
        // to conditions a conditional update made (`u`): made by it, then sent
        // again.
        // A condition `j` ≡ 0 mod 4 is sent again and updated at `j + AGAIN`,
        // deleted right after (at `k` ≡ 1 mod 4), made again `REMADE` later
        // and sent again right after that; one ≡ 2 mod 4, sent again and
        // patched at `j + AGAIN`.
        const REMADE: usize = 40;
        let back = |by: usize| format!("c{c}-{}", k - by);
        let (key, op) = match (n % 3, k % 4) {
            (0, _) => (format!("c{c}-{k}"), Conditional::Create),
            (1, 3) if k >= AGAIN => (format!("c{c}-u{}", k - AGAIN), Conditional::CreateAgain),
            (1, 1) if k > AGAIN + REMADE => (back(1 + AGAIN + REMADE), Conditional::Recreate),
            (1, 2) if k > 1 + AGAIN + REMADE => (back(2 + AGAIN + REMADE), Conditional::CreateAgain),
            (1, _) => (back(k.min(AGAIN)), Conditional::CreateAgain),
            (_, 3) => (format!("c{c}-u{k}"), Conditional::UpdateCreate),
            (_, 0) if k >= AGAIN => (back(AGAIN), Conditional::Update),
            (_, 1) if k > AGAIN => (back(1 + AGAIN), Conditional::Delete),
            (_, 2) if k >= AGAIN => (back(AGAIN), Conditional::Patch),
            // (The first ones: the condition just made.)
            _ => (format!("c{c}-{k}"), Conditional::Update),
        };
        let family = format!("C{c}x{n}");
        let in_transaction = match op {
            // Half those updated (≡ 0 mod 4) and half those patched (≡ 2).
            Conditional::Create => k % 8 == 2 || k % 8 == 4,
            Conditional::Recreate => k % 8 == 5,
            Conditional::CreateAgain => c == 1,
            _ => false,
        };
        let known = {
            let mut conditions = sh.conditions.lock().unwrap();
            let condition = conditions.entry(key.clone()).or_default();
            match op {
                Conditional::CreateAgain => {}
                Conditional::Delete => condition.sent.push(None),
                _ => condition.sent.push(Some(family.clone())),
            }
            let mut known = condition.clone();
            // (`acked_at` below: where this write is in `sent`.)
            known.acked_at = condition.sent.len() - 1;
            known
        };
        let body = json!({
            "resourceType": "Patient",
            "identifier": [{"system": SYSTEM, "value": key}],
            "name": [{"family": family}],
        })
        .to_string();
        let condition = format!("identifier={SYSTEM}|{key}");
        let request = match op {
            _ if in_transaction => client.post(&base).header("Content-Type", "application/fhir+json").body(
                json!({
                    "resourceType": "Bundle",
                    "type": "transaction",
                    "entry": [{
                        "fullUrl": format!("urn:uuid:{}", uuid::Uuid::new_v4()),
                        "resource": serde_json::from_str::<Value>(&body).unwrap(),
                        "request": {"method": "POST", "url": "Patient", "ifNoneExist": condition},
                    }],
                })
                .to_string(),
            ),
            Conditional::Create | Conditional::CreateAgain | Conditional::Recreate => client
                .post(format!("{base}/Patient"))
                .header("If-None-Exist", &condition),
            Conditional::Update | Conditional::UpdateCreate => {
                client.put(format!("{base}/Patient?identifier={SYSTEM}|{key}"))
            }
            Conditional::Delete => client.delete(format!("{base}/Patient?identifier={SYSTEM}|{key}")),
            Conditional::Patch => client
                .patch(format!("{base}/Patient?identifier={SYSTEM}|{key}"))
                .header("Content-Type", "application/json-patch+json")
                .body(json!([{"op": "replace", "path": "/name/0/family", "value": family}]).to_string()),
        };
        let request = match op {
            _ if in_transaction => request,
            Conditional::Patch => request,
            Conditional::Delete => request,
            _ => request.header("Content-Type", "application/fhir+json").body(body),
        };
        let sent_at = Instant::now();
        let answer = request.send().await;
        let stopping = sh.stopping();
        let (mut code, mut got) = match answer {
            Ok(r) => {
                let code = r.status().as_u16();
                (code, r.json::<Value>().await.ok())
            }
            Err(_) => (0, None),
        };
        let answered_at = Instant::now();
        // A transaction's answer: its one entry's status, and the resource it
        // names (`location`: the id; the family isn't answered, so not checked
        // here, but after the restart and in the backup).
        if in_transaction && code == 200 {
            let response = got.as_ref().map(|b| b["entry"][0]["response"].clone()).unwrap_or_default();
            let status = response["status"].as_str().unwrap_or_else(|| panic!("{key}: a transaction answered {got:?}"));
            code = status.split(' ').next().unwrap().parse().unwrap();
            let location = response["location"].as_str().unwrap_or_else(|| panic!("{key}: no location: {got:?}"));
            let id = location.split('/').nth(1).unwrap();
            got = Some(json!({"id": id}));
        }
        if !(200..300).contains(&code) {
            assert!(stopping, "{key}: {op:?} answered {code} before the stop: {got:?}");
            if op != Conditional::CreateAgain {
                let state = (op != Conditional::Delete).then_some(family);
                sh.conditions.lock().unwrap().get_mut(&key).unwrap().unknown = Some(state);
            }
            return;
        }
        if op == Conditional::Delete {
            let (made, made_in) = (known.id.clone().unwrap(), known.made_in);
            assert_eq!(code, 204, "{key} ({made}): the conditional delete answered {code}: {got:?}");
            let deleted_in = sh.rebuilding.load(SeqCst).then(|| sh.rebuild.load(SeqCst));
            {
                let mut conditions = sh.conditions.lock().unwrap();
                let condition = conditions.get_mut(&key).unwrap();
                (condition.acked, condition.acked_at) = (None, known.acked_at);
                condition.deleted = Some((deleted_in, (sent_at, Instant::now())));
            }
            // It deleted what it matched: nothing is left (a 204 matching
            // nothing would leave it).
            let read = client.get(format!("{base}/Patient/{made}")).send().await;
            let found = client.get(format!("{base}/Patient?identifier={SYSTEM}|{key}")).send().await;
            let (Ok(read), Ok(found)) = (read, found) else {
                assert!(sh.stopping(), "{key}: reading after the delete failed before the stop");
                return;
            };
            let (read, searched) = (read.status().as_u16(), found.status().as_u16());
            if (read == 503 || searched == 503) && sh.stopping() {
                return;
            }
            let Ok(found) = found.json::<Value>().await else {
                assert!(sh.stopping(), "{key}: searching after the delete failed before the stop");
                return;
            };
            assert_eq!(read, 410, "{key}: {made}, made in rebuild {made_in:?}, is still there after its conditional delete");
            assert_eq!(found["total"], 0, "{key}: still found after its conditional delete: {found}");
            continue;
        }
        let got = got.unwrap_or_else(|| panic!("{key}: {op:?} answered {code} without a resource"));
        let id = got["id"].as_str().unwrap().to_string();
        let got_family = match got["name"][0]["family"].as_str() {
            Some(family) => family.to_string(),
            None if in_transaction => String::new(),
            None => panic!("{key}: {op:?} answered no family: {got}"),
        };
        if matches!(op, Conditional::Create | Conditional::UpdateCreate | Conditional::Recreate) {
            assert_eq!(code, 201, "{key}: {op:?} of a condition matching nothing answered {code}: {got}");
            assert!(in_transaction || got_family == family, "{key}: {op:?} answered another state: {got}");
            assert!(!known.ids.contains(&id), "{key}: made again, it answered the deleted resource {id}");
            let made_in = sh.rebuilding.load(SeqCst).then(|| sh.rebuild.load(SeqCst));
            let mut conditions = sh.conditions.lock().unwrap();
            let condition = conditions.get_mut(&key).unwrap();
            condition.ids.push(id.clone());
            (condition.id, condition.acked, condition.acked_at) = (Some(id), Some(family), known.acked_at);
            (condition.made_in, condition.made_between) = (made_in, Some((sent_at, Instant::now())));
            condition.made_by_transaction = in_transaction;
            continue;
        }
        // (Checked holding no lock: a failure here is the one reported.)
        let (made, made_in) = (known.id.clone().unwrap(), known.made_in);
        assert_eq!(code, 200, "{key} ({made}, made in rebuild {made_in:?}): {op:?} answered {code}, made another: {got}");
        assert_eq!(id, made, "{key}: {op:?} matched another resource than the one made");
        // Made through `r`'s replay, and matched by a request sent after `r`
        // switched (so it searched the new generation; one sent before searched
        // the old, where the making was indexed as any write).
        let across = made_in.zip(known.made_between).filter(|(r, made)| sh.through_replay(*r, *made) && sh.after_switch(*r, sent_at));
        if let Some((r, _)) = across
            && known.made_by_transaction
        {
            sh.maybe_across(Across::MadeInTransaction, r, answered_at);
        }
        match op {
            Conditional::CreateAgain => {
                assert!(
                    in_transaction || Some(&got_family) == known.acked.as_ref(),
                    "{key}: sent again, it answered another state than {:?}: {got}",
                    known.acked
                );
                if let Some((r, _)) = across {
                    sh.maybe_across(Across::Again, r, answered_at);
                    if in_transaction {
                        sh.maybe_across(Across::SentInTransaction, r, answered_at);
                    }
                }
                // Made again after a delete made through a rebuild's replay,
                // and sent again after that rebuild switched.
                if let Some((Some(r), deleted)) = known.deleted
                    && sh.through_replay(r, deleted)
                    && sh.after_switch(r, sent_at)
                {
                    sh.maybe_across(Across::Deleted, r, answered_at);
                }
            }
            _ => {
                assert_eq!(got_family, family, "{key}: the {op:?} answered another state");
                // (A patch changes the family only.)
                assert_eq!(got["identifier"][0]["value"], key.as_str(), "{key}: the {op:?} answered another identifier: {got}");
                let mut conditions = sh.conditions.lock().unwrap();
                let condition = conditions.get_mut(&key).unwrap();
                (condition.acked, condition.acked_at) = (Some(family), known.acked_at);
                drop(conditions);
                if let Some((r, _)) = across {
                    let what = if op == Conditional::Patch { Across::Patched } else { Across::Updated };
                    sh.maybe_across(what, r, answered_at);
                }
            }
        }
    }
}

// (Why a match across a switch tests the replay: a conditional create's id is
// a UUID, lowercase hex, which sorts before the seeds' `s…` and the writers'
// `w…`; a rebuild reads ids in order, so it has read them all within its first
// batch (`BATCH` in index_generation.rs, 1,000: more than the conditions made,
// asserted), and one made after that
// reaches the new generation only through the replay. Ids that sort after the
// seeds, or more conditions than a batch, would weaken this.)

/// What a server holds for a condition: the resources its identifier finds
/// (at most one), each also read and searched as `held` does.
async fn held_by_condition(client: &reqwest::Client, base: &str, key: &str) -> Option<(String, String)> {
    let found: Value =
        client.get(format!("{base}/Patient?identifier={SYSTEM}|{key}")).send().await.unwrap().json().await.unwrap();
    let total = found["total"].as_u64().unwrap();
    assert!(total <= 1, "{key} matches {total} resources: {found}");
    if total == 0 {
        return None;
    }
    let id = found["entry"][0]["resource"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{key}: found by the index ({total}), not stored: {found}"))
        .to_string();
    let family = held(client, base, &id).await.unwrap_or_else(|| panic!("{key}: found {id}, which is not stored"));
    Some((id, family))
}

/// The writer of seeds: while a rebuild runs, it deletes or changes a seed
/// the rebuild has already read (one never written since: nothing repairs
/// it), each seed once. The rebuild reads ids in order, and the seeds' come
/// first; what it read and then saw deleted or changed must not stay in the
/// new generation as read. Counted when answered within the rebuild, in one
/// that then switched.
async fn seed_writer(base: String, sh: Arc<Shared>) {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(90)).build().unwrap();
    // In the order the rebuild reads them; a seed's place among the ids the
    // store holds is at most its place here (some deleted), so one placed
    // below `done` here has been read.
    let mut seeds: Vec<(String, State)> = (0..SEED).map(seed).collect();
    seeds.sort();
    let mut used = vec![false; SEED];
    // The rebuild under way when last asked, how far, and its seeds changed.
    let (mut rebuilding, mut last_done, mut changed) = (false, 0u64, 0usize);
    let mut answered_in: Option<u64> = None;
    for k in 0.. {
        let index = match client.get(format!("{base}/health")).send().await {
            Ok(r) => match r.json::<Value>().await {
                Ok(health) => health["index"].clone(),
                Err(e) if sh.stopping() => return drop(e),
                Err(e) => panic!("/health: {e}"),
            },
            Err(e) if sh.stopping() => return drop(e),
            Err(e) => panic!("/health: {e}"),
        };
        let now = index["state"] == "rebuilding";
        let done = index["done"].as_u64().unwrap_or(0);
        // The last write was answered within the rebuild it was sent in.
        if let Some(before) = answered_in.take()
            && now
            && done >= before
        {
            changed += 1;
        }
        if rebuilding && (!now || done < last_done) {
            // That rebuild ended: it switched, unless stopped.
            if !sh.stopping() {
                sh.read_then_changed.fetch_add(changed, SeqCst);
            }
            changed = 0;
        }
        (rebuilding, last_done) = (now, done);
        if sh.stopping() {
            return;
        }
        let Some(place) = (0..(done as usize).min(SEED)).rev().find(|&i| !used[i]).filter(|_| now) else {
            tokio::time::sleep(Duration::from_millis(10)).await;
            continue;
        };
        used[place] = true;
        let (rid, initial) = seeds[place].clone();
        let state = (k % 2 == 1).then(|| format!("S{k}"));
        let p = sh.sending(WRITERS, rid, initial, |_| state);
        if !sh.send(&client, &base, p).await {
            return;
        }
        answered_in = Some(done);
    }
}

/// What the server on `base` holds for `rid`, read and searched: the search
/// by id and by exact family must agree with the read.
async fn held(client: &reqwest::Client, base: &str, rid: &str) -> State {
    let read = client.get(format!("{base}/Patient/{rid}")).send().await.unwrap();
    let state: State = match read.status().as_u16() {
        200 => {
            let r: Value = read.json().await.unwrap();
            Some(r["name"][0]["family"].as_str().unwrap().to_string())
        }
        404 | 410 => None,
        s => panic!("{rid}: read answered {s}"),
    };
    let by_id: Value = client.get(format!("{base}/Patient?_id={rid}")).send().await.unwrap().json().await.unwrap();
    match &state {
        Some(family) => {
            assert_eq!(by_id["total"], 1, "{rid} is stored but not found by _id: {by_id}");
            assert_eq!(by_id["entry"][0]["resource"]["name"][0]["family"], family.as_str(), "{rid}: {by_id}");
            let by_family: Value = client
                .get(format!("{base}/Patient?family:exact={family}"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(by_family["total"], 1, "{rid}: family {family} is stored but not found by it: {by_family}");
        }
        None => assert_eq!(by_id["total"], 0, "{rid} is not stored but found by _id: {by_id}"),
    }
    state
}

async fn total(client: &reqwest::Client, base: &str) -> u64 {
    let r: Value = client.get(format!("{base}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
    r["total"].as_u64().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_rebuilds_a_backup_and_a_stop_at_once_leave_the_store_and_the_index_agreeing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut server, base, cfg) = start(dir.path()).await;
    let client = reqwest::Client::new();

    let ndjson: String = (0..SEED)
        .map(|i| {
            let (rid, family) = seed(i);
            json!({"resourceType": "Patient", "id": rid, "name": [{"family": family}]}).to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let r = client.post(format!("{base}/$import")).header("Content-Type", "application/fhir+ndjson").body(ndjson).send().await.unwrap();
    assert_eq!(r.status(), 200);

    // The storm: writers, and a rebuild asked for every 300 ms (one starts
    // whenever none runs).
    let sh: Arc<Shared> = Arc::default();
    let mut writers: Vec<_> = (0..WRITERS).map(|w| tokio::spawn(writer(base.clone(), w, sh.clone()))).collect();
    writers.push(tokio::spawn(seed_writer(base.clone(), sh.clone())));
    writers.extend((0..CONDITIONAL).map(|c| tokio::spawn(conditional_writer(base.clone(), c, sh.clone()))));
    writers.push(tokio::spawn(watch_rebuilds(base.clone(), sh.clone())));
    let rebuilds = tokio::spawn({
        let (base, sh) = (base.clone(), sh.clone());
        async move {
            let client = reqwest::Client::new();
            let mut started = 0;
            while !sh.stopping() {
                match client.post(format!("{base}/$reindex")).send().await.map(|r| r.status().as_u16()) {
                    Ok(202) => started += 1,
                    Ok(409) => {} // one is running
                    other if sh.stopping() => drop(other),
                    other => panic!("$reindex answered {other:?} before the stop"),
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            started
        }
    });

    // A backup, while writes are answered. It must hold every write answered
    // before it began and none sent after it ended: where each resource's
    // writes stood at each end.
    // It begins once enough writes are answered to tell something (on a slow
    // machine that takes longer, not fails: a fixed 2 s saw 14 of them once).
    tokio::time::sleep(BEFORE_BACKUP).await;
    let waited = Instant::now();
    while sh.acked.load(SeqCst) < WRITERS * PER_WRITER && waited.elapsed() < Duration::from_secs(120) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let where_writes_stand = || -> HashMap<String, (usize, usize)> {
        sh.ledger.lock().unwrap().iter().map(|(rid, w)| (rid.clone(), (w.acked_at, w.sent.len()))).collect()
    };
    let acked_before = sh.acked.load(SeqCst);
    let before_backup = where_writes_stand();
    // And each condition's: where its writes stood at each end.
    let where_conditions_stand = || -> HashMap<String, (usize, usize)> {
        sh.conditions.lock().unwrap().iter().map(|(key, c)| (key.clone(), (c.acked_at, c.sent.len()))).collect()
    };
    let conditions_before_backup = where_conditions_stand();
    let health: Value = client.get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
    eprintln!("at the backup: {acked_before} writes answered, index {}", health["index"]);
    let backup_dir = dir.path().join("backup");
    let backup = tokio::task::spawn_blocking({
        let (cfg, backup_dir) = (cfg.clone(), backup_dir.clone());
        move || {
            Command::new(BIN).args(["backup", backup_dir.to_str().unwrap(), "--config", cfg.to_str().unwrap()]).output().unwrap()
        }
    })
    .await
    .unwrap();
    let after_backup = where_writes_stand();
    let conditions_after_backup = where_conditions_stand();
    let acked_after = sh.acked.load(SeqCst);
    assert!(backup.status.success(), "backup: {}", String::from_utf8_lossy(&backup.stderr));
    eprintln!("after the backup: {acked_after} writes answered");
    assert!(acked_before >= WRITERS * PER_WRITER, "only {acked_before} writes answered before the backup: it tells little");
    assert!(acked_after > acked_before, "no write answered while the backup ran: not a backup mid-storm");

    // The stop, writes still running and a rebuild under way (begun, less
    // than half done: a new one starts within 300 ms of the last one's end),
    // after one has switched (the writes made while it was built caught up).
    // Also once what the checks count has happened (on a slow machine, it
    // takes longer, not fails).
    let waited = Instant::now();
    let counted = || {
        sh.read_then_changed.load(SeqCst) > 0
            && [Across::Again, Across::Updated, Across::Patched, Across::Deleted, Across::MadeInTransaction, Across::SentInTransaction]
                .into_iter()
                .all(|what| sh.across(what) > 0)
    };
    while !(logs(dir.path()).contains("Switched to search index generation") && counted()) {
        // The conditional writers have stopped (`CONDITIONS`): the counts
        // below say which never came.
        let conditions = sh.conditions.lock().unwrap().len();
        if conditions >= CONDITIONS {
            eprintln!("waited {:?}, until {conditions} conditions, as many as the conditional writers make", waited.elapsed());
            break;
        }
        if waited.elapsed() > Duration::from_secs(120) {
            // Said by the checks below, if a rebuild has switched.
            assert!(logs(dir.path()).contains("Switched to search index generation"), "no rebuild finished:\n{}", logs(dir.path()));
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let waited = Instant::now();
    // When this rebuild was first seen, and how far it was then.
    let mut first: Option<(u64, Instant)> = None;
    let at_the_stop = loop {
        let health: Value = client.get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
        let index = &health["index"];
        let (built, total) = (index["done"].as_u64().unwrap_or(0), index["total"].as_u64().unwrap_or(0));
        let now = Instant::now();
        let rebuilding = index["state"] == "rebuilding";
        if !rebuilding || first.is_some_and(|(was, _)| built < was) {
            first = None; // a new one, or none
        }
        if rebuilding && first.is_none() {
            first = Some((built, now));
        }
        if rebuilding && built > 0 && built * 2 < total {
            // How long the rest would take at its pace so far: the stop must
            // arrive well within it.
            let left = first
                .filter(|(was, _)| *was < built)
                .map(|(was, then)| now.duration_since(then).mul_f64((total - built) as f64 / (built - was) as f64));
            break format!("index {index}, about {left:?} left");
        }
        assert!(waited.elapsed() < Duration::from_secs(60), "no rebuild under way to stop: {index}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    eprintln!("at the stop: {at_the_stop}");
    sh.stop_sent.store(true, SeqCst);
    let started = Instant::now();
    let stop = tokio::task::spawn_blocking({
        let cfg = cfg.clone();
        move || Command::new(BIN).args(["stop", "--config", cfg.to_str().unwrap()]).output().unwrap()
    });
    let mut exited = false;
    for _ in 0..900 {
        if server.0.try_wait().unwrap().is_some() {
            exited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(exited, "the server was still running 45 s after the stop:\n{}", logs(dir.path()));
    eprintln!("stopped in {:?}", started.elapsed());
    let stop = stop.await.unwrap();
    assert!(stop.status.success(), "stop: {}", String::from_utf8_lossy(&stop.stderr));
    for w in writers {
        w.await.unwrap();
    }
    let rebuilt = rebuilds.await.unwrap();
    // One that switched, and the one the stop met.
    assert!(rebuilt >= 2, "{rebuilt} rebuilds started");
    drop(server);

    // The rebuild was stopped, not finished, and left no partial generation.
    let log = logs(dir.path());
    // Every rebuild seen to end switched (one that failed also ends, in
    // "ready", and what was made in it would be counted as through a replay).
    assert!(!log.contains("Index rebuild failed"), "a rebuild failed:\n{log}");
    let stopped_after: u64 = log
        .lines()
        .find_map(|l| l.split("Index rebuild stopped after ").nth(1))
        .and_then(|t| t.split(' ').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("the rebuild was not stopped (at the stop: {at_the_stop}):\n{log}"));
    assert!(stopped_after > 0, "the rebuild was stopped before it had built anything");
    // (One generation is left: the one in use, from a rebuild that finished.)
    let generations: std::collections::BTreeSet<String> = std::fs::read_dir(dir.path().join("data"))
        .unwrap()
        .filter_map(|e| {
            let name = e.unwrap().file_name().to_string_lossy().into_owned();
            name.strip_prefix("search_index.g").map(|rest| rest.split('.').next().unwrap().to_string())
        })
        .collect();
    assert!(generations.len() <= 1, "generations left: {generations:?}");

    let ledger = std::mem::take(&mut *sh.ledger.lock().unwrap());
    let writes: usize = ledger.values().map(|w| w.sent.len() - 1).sum();
    assert!(writes > WRITERS * PER_WRITER, "too few writes to tell anything ({writes})");
    let (deletes, recreations, read_then_changed) =
        (sh.deletes.load(SeqCst), sh.recreations.load(SeqCst), sh.read_then_changed.load(SeqCst));
    eprintln!(
        "{writes} writes ({deletes} deletes, {recreations} made again, {read_then_changed} seeds changed after a rebuild read them), {rebuilt} rebuilds started"
    );
    assert!(deletes > 0 && recreations > 0, "no resource was deleted, or none made again: the writes test less than they say");
    assert!(read_then_changed > 0, "no seed was deleted or changed after a rebuild that switched had read it");
    let order = std::mem::take(&mut *sh.order.lock().unwrap());
    let conditions = std::mem::take(&mut *sh.conditions.lock().unwrap());
    let (again_across, updated_across, patched_across, deleted_across) =
        (sh.across(Across::Again), sh.across(Across::Updated), sh.across(Across::Patched), sh.across(Across::Deleted));
    let switched = sh.seen.lock().unwrap().values().filter(|s| s.switched).count();
    // A rebuild's first batch (the server's `BATCH`) holds every condition's
    // resource: else one made after it may be read later, not replayed, and
    // still be counted as across a switch.
    // (At most one more than `CONDITIONS`: each conditional writer checks,
    // then makes one.)
    assert!(
        conditions.len() <= CONDITIONS + CONDITIONAL,
        "{} conditions: more than CONDITIONS (+1 per conditional writer), so possibly more than a rebuild's first batch",
        conditions.len()
    );
    eprintln!(
        "{} conditions; matched after the rebuild they were made in switched: {again_across} sent again, {updated_across} updated, {patched_across} patched, {deleted_across} deleted; {switched} rebuilds switched",
        conditions.len()
    );
    assert!(
        again_across > 0 && updated_across > 0 && patched_across > 0 && deleted_across > 0,
        "no conditional create sent again, conditional update, conditional patch or conditional delete matched across a switch"
    );
    let (made_in_transaction, sent_in_transaction) =
        (sh.across(Across::MadeInTransaction), sh.across(Across::SentInTransaction));
    eprintln!("of those: {made_in_transaction} made by a transaction, {sent_in_transaction} sent again in one");
    assert!(
        made_in_transaction > 0 && sent_in_transaction > 0,
        "no condition made by a transaction, or none sent again in one, matched across a switch"
    );
    // The seeds written; the others hold what they were imported as.
    let seeds_written = ledger.keys().filter(|rid| rid.starts_with('s')).count() as u64;

    // Restarted: every answered write is there, the index agrees, and the stop
    // was clean.
    let before = logs(dir.path()).len();
    let (server, base, _) = start(dir.path()).await;
    let after = logs(dir.path())[before..].to_string();
    assert!(!after.contains("had not stopped cleanly"), "{after}");
    assert!(!after.contains("indexed again from the store"), "{after}");
    let mut present = 0;
    for (rid, w) in &ledger {
        let state = held(&client, &base, rid).await;
        assert!(
            state == w.acked || w.unknown.as_ref() == Some(&state),
            "{rid} holds {state:?}: the last answered write gave {:?}, the one in flight {:?}",
            w.acked,
            w.unknown
        );
        present += state.is_some() as u64;
    }
    for (key, c) in &conditions {
        let held = held_by_condition(&client, &base, key).await;
        let state: State = held.as_ref().map(|(_, family)| family.clone());
        match (&c.id, &held) {
            (Some(id), _) => {
                // (A create in flight at the stop, made again after a delete,
                // made one whose id was never answered.)
                if let Some((found, _)) = &held
                    && c.unknown.as_ref() != Some(&state)
                {
                    assert_eq!(found, id, "{key}: another resource than the one made");
                }
                assert!(
                    state == c.acked || c.unknown.as_ref() == Some(&state),
                    "{key} ({id}) holds {state:?}: the last answered write gave {:?}, the one in flight {:?}",
                    c.acked,
                    c.unknown
                );
            }
            // The create in flight at the stop: made or not.
            (None, _) => assert!(c.unknown.is_some(), "{key}: never answered nor in flight"),
        }
        present += held.is_some() as u64;
    }
    assert_eq!(total(&client, &base).await, SEED as u64 - seeds_written + present);
    drop(server);

    // The backup is a data directory of its own: each resource holds the
    // state of the last write answered before it began or of one sent before
    // it ended, and its index, rebuilt, agrees.
    let restored = dir.path().join("restored");
    std::fs::create_dir_all(restored.join("data")).unwrap();
    for f in std::fs::read_dir(&backup_dir).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), restored.join("data").join(f.file_name())).unwrap();
    }
    let (server, base, restored_cfg) = start(&restored).await;
    let mut present = 0;
    let mut in_backup: HashMap<String, State> = HashMap::new();
    for (rid, w) in &ledger {
        let state = held(&client, &base, rid).await;
        in_backup.insert(rid.clone(), state.clone());
        // Not yet written at either end: what it held before any write.
        let from = before_backup.get(rid).map_or(0, |(acked_at, _)| *acked_at);
        let to = after_backup.get(rid).map_or(1, |(_, sent)| *sent);
        assert!(
            w.sent[from..to].contains(&state),
            "{rid} holds {state:?} in the backup: not the last write answered before it began ({:?}) nor one sent before it ended ({:?})",
            w.sent[from],
            &w.sent[from + 1..to]
        );
        present += state.is_some() as u64;
    }
    // Each condition: its resource, if made before the backup began; the one
    // made (if any), holding a family a write was sent to give it.
    for (key, c) in &conditions {
        let held = held_by_condition(&client, &base, key).await;
        // As for the other resources: the state of the last write answered
        // before it began, or of one sent before it ended (not yet written at
        // either end: nothing).
        let state: State = held.as_ref().map(|(_, family)| family.clone());
        let from = conditions_before_backup.get(key).map_or(0, |(acked_at, _)| *acked_at);
        let to = conditions_after_backup.get(key).map_or(1, |(_, sent)| *sent);
        assert!(
            c.sent[from..to].contains(&state),
            "{key} holds {state:?} in the backup: not the last write answered before it began ({:?}) nor one sent before it ended ({:?})",
            c.sent[from],
            &c.sent[from + 1..to]
        );
        if let Some((found, _)) = &held {
            assert!(c.ids.is_empty() || c.ids.contains(found), "{key}: the backup holds {found}, not a resource it made");
        }
        present += held.is_some() as u64;
    }
    assert_eq!(total(&client, &base).await, SEED as u64 - seeds_written + present, "the backup holds a resource no write made");
    // One moment's copy. Each writer sends one write at a time, in order: the
    // backup holds its writes up to some point and none after (a cut; where a
    // write left a resource as it was before, more than one point fits).
    let cuts: Vec<(usize, usize)> = (0..=WRITERS)
        .map(|w| {
            let mine: Vec<&Sent> = order.iter().filter(|s| s.writer == w).collect();
            let initial = |rid: &str| &ledger[rid].sent[0];
            let mut expected: HashMap<&str, &State> = HashMap::new();
            let differs = |rid: &str, expected: &HashMap<&str, &State>| {
                &in_backup[rid] != expected.get(rid).copied().unwrap_or_else(|| initial(rid))
            };
            let rids: std::collections::HashSet<&str> = mine.iter().map(|s| s.rid.as_str()).collect();
            let mut mismatched = rids.iter().filter(|rid| differs(rid, &expected)).count();
            let mut fit = Vec::new();
            if mismatched == 0 {
                fit.push(0);
            }
            for (i, s) in mine.iter().enumerate() {
                let was = differs(&s.rid, &expected);
                expected.insert(s.rid.as_str(), &s.state);
                let is = differs(&s.rid, &expected);
                mismatched = mismatched + is as usize - was as usize;
                if mismatched == 0 {
                    fit.push(i + 1);
                }
            }
            let (Some(&lo), Some(&hi)) = (fit.first(), fit.last()) else {
                panic!("writer {w}: the backup holds no single point of its writes (some later write without an earlier one)")
            };
            (lo, hi)
        })
        .collect();
    // And across writers: a write answered before another was sent is held
    // if that one is (checked at each writer's least point against the
    // others' greatest, which no moment's copy fails).
    for (b, &(lo, _)) in cuts.iter().enumerate() {
        let Some(last_held) = order.iter().filter(|s| s.writer == b).nth(lo.wrapping_sub(1)) else { continue };
        for (a, &(_, hi)) in cuts.iter().enumerate() {
            let answered_before = order.iter().filter(|s| s.writer == a && s.acked.is_some_and(|t| t < last_held.sent)).count();
            assert!(
                answered_before <= hi,
                "the backup holds writer {b}'s write to {} but not all {answered_before} of writer {a}'s answered before it was sent (at most {hi})",
                last_held.rid
            );
        }
    }
    drop(server);
    let check = Command::new(BIN).args(["check", "--config", restored_cfg.to_str().unwrap()]).output().unwrap();
    assert!(check.status.success(), "check on the backup: {}", String::from_utf8_lossy(&check.stderr));
}
