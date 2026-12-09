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
//!   stop was clean (nothing indexed again at the restart);
//! - the backup, taken mid-storm, starts as a data directory of its own and
//!   holds, for each resource, a state some write gave it, its index (rebuilt
//!   from it) agreeing with it, and `sazare-server check` passes on it.

use std::collections::HashMap;
use std::process::{Command, Stdio};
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
#[derive(Default)]
struct Writes {
    /// The state of the last write answered 2xx (none: never written).
    acked: State,
    /// A write sent whose answer never came (the server stopping): it may
    /// have been made or not. At most one, its writer stopping after it.
    unknown: Option<State>,
    /// Every state a write was sent to give it, answered or not.
    sent: Vec<State>,
    /// Where in `sent` the last write answered 2xx is.
    acked_at: Option<usize>,
}

fn id(writer: usize, k: usize) -> String {
    format!("w{writer}-{k}")
}

/// One writer: round its resources, each write a PUT with a family name of
/// its own or (every fourth) a DELETE, and create new ones, until the stop
/// is sent and a write fails. Before the stop, every write must be answered
/// 2xx.
async fn writer(
    base: String,
    w: usize,
    ledger: Arc<Mutex<HashMap<String, Writes>>>,
    stop_sent: Arc<std::sync::atomic::AtomicBool>,
) {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(90)).build().unwrap();
    for n in 0.. {
        // Mostly the writer's own resources, written again and again; every
        // third write a new one, written once: a write lost from the index
        // (say, made during a rebuild and missing from the new generation)
        // stays lost there, not repaired by the next write.
        let (rid, state): (String, State) = if n % 3 == 2 {
            (format!("w{w}-once{n}"), Some(format!("F{w}x{n}")))
        } else {
            (id(w, n % PER_WRITER), (n % 4 != 3).then(|| format!("F{w}x{n}")))
        };
        let at = {
            let mut ledger = ledger.lock().unwrap();
            let writes = ledger.entry(rid.clone()).or_default();
            writes.sent.push(state.clone());
            writes.sent.len() - 1
        };
        let url = format!("{base}/Patient/{rid}");
        let sent = match &state {
            Some(family) => client
                .put(&url)
                .header("Content-Type", "application/fhir+json")
                .body(json!({"resourceType": "Patient", "id": rid, "name": [{"family": family}]}).to_string())
                .send()
                .await,
            None => client.delete(&url).send().await,
        };
        let stopping = stop_sent.load(std::sync::atomic::Ordering::SeqCst);
        match sent.map(|r| r.status().as_u16()) {
            // (A 404 only for a DELETE of one deleted already.)
            Ok(code) if (200..300).contains(&code) || (code == 404 && state.is_none()) => {
                let mut ledger = ledger.lock().unwrap();
                let writes = ledger.get_mut(&rid).unwrap();
                writes.acked = state;
                writes.acked_at = Some(at);
            }
            other => {
                assert!(stopping, "{rid}: write {state:?} answered {other:?} before the stop");
                // Refused at the stop (503) or cut off: may or may not be made.
                ledger.lock().unwrap().get_mut(&rid).unwrap().unknown = Some(state);
                return;
            }
        }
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
        .map(|i| json!({"resourceType": "Patient", "id": format!("s{i}"), "name": [{"family": "Seed"}]}).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let r = client.post(format!("{base}/$import")).header("Content-Type", "application/fhir+ndjson").body(ndjson).send().await.unwrap();
    assert_eq!(r.status(), 200);

    // The storm: writers, and rebuilds asked for again and again.
    let ledger: Arc<Mutex<HashMap<String, Writes>>> = Arc::default();
    let stop_sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writers: Vec<_> = (0..WRITERS)
        .map(|w| tokio::spawn(writer(base.clone(), w, ledger.clone(), stop_sent.clone())))
        .collect();
    let rebuilds = tokio::spawn({
        let (base, stop_sent) = (base.clone(), stop_sent.clone());
        async move {
            let client = reqwest::Client::new();
            let mut started = 0;
            while !stop_sent.load(std::sync::atomic::Ordering::SeqCst) {
                match client.post(format!("{base}/$reindex")).send().await.map(|r| r.status().as_u16()) {
                    Ok(202) => started += 1,
                    Ok(409) => {} // one is running
                    other if stop_sent.load(std::sync::atomic::Ordering::SeqCst) => drop(other),
                    other => panic!("$reindex answered {other:?} before the stop"),
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            started
        }
    });

    // A backup, mid-storm. It must hold every write answered before it
    // began: where each resource's writes stood then.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let before_backup: HashMap<String, Option<usize>> =
        ledger.lock().unwrap().iter().map(|(rid, w)| (rid.clone(), w.acked_at)).collect();
    let backup_dir = dir.path().join("backup");
    let backup = tokio::task::spawn_blocking({
        let (cfg, backup_dir) = (cfg.clone(), backup_dir.clone());
        move || {
            Command::new(BIN).args(["backup", backup_dir.to_str().unwrap(), "--config", cfg.to_str().unwrap()]).output().unwrap()
        }
    })
    .await
    .unwrap();
    assert!(backup.status.success(), "backup: {}", String::from_utf8_lossy(&backup.stderr));

    // The stop, writes still running and a rebuild under way (less than half
    // done: a new one starts within 300 ms of the last one's end), after one
    // has switched (the writes made while it was built caught up).
    let waited = Instant::now();
    while !logs(dir.path()).contains("Switched to search index generation") {
        assert!(waited.elapsed() < Duration::from_secs(120), "no rebuild finished:\n{}", logs(dir.path()));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    loop {
        let health: Value = client.get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
        let index = &health["index"];
        if index["state"] == "rebuilding" && index["done"].as_u64().unwrap() * 2 < index["total"].as_u64().unwrap() {
            eprintln!("at the stop: index {index}");
            break;
        }
        assert!(waited.elapsed() < Duration::from_secs(60), "no rebuild under way to stop: {index}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop_sent.store(true, std::sync::atomic::Ordering::SeqCst);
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
    assert!(rebuilt > 0, "no rebuild was started");
    drop(server);

    // The rebuild was stopped, not finished, and left no partial generation.
    let log = logs(dir.path());
    assert!(log.contains("Index rebuild stopped"), "the rebuild was not stopped:\n{log}");
    // (One generation is left: the one in use, from a rebuild that finished.)
    let generations: std::collections::BTreeSet<String> = std::fs::read_dir(dir.path().join("data"))
        .unwrap()
        .filter_map(|e| {
            let name = e.unwrap().file_name().to_string_lossy().into_owned();
            name.strip_prefix("search_index.g").map(|rest| rest.split('.').next().unwrap().to_string())
        })
        .collect();
    assert!(generations.len() <= 1, "generations left: {generations:?}");

    let ledger = std::mem::take(&mut *ledger.lock().unwrap());
    let writes: usize = ledger.values().map(|w| w.sent.len()).sum();
    assert!(writes > WRITERS * PER_WRITER, "too few writes to tell anything ({writes})");
    eprintln!("{writes} writes, {rebuilt} rebuilds started");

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
    assert_eq!(total(&client, &base).await, SEED as u64 + present);
    drop(server);

    // The backup is a data directory of its own: each resource holds the
    // state of the last write answered before it began or of one sent since
    // (or none, if none was answered before), and its index, rebuilt, agrees.
    let restored = dir.path().join("restored");
    std::fs::create_dir_all(restored.join("data")).unwrap();
    for f in std::fs::read_dir(&backup_dir).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), restored.join("data").join(f.file_name())).unwrap();
    }
    let (server, base, restored_cfg) = start(&restored).await;
    let mut present = 0;
    for (rid, w) in &ledger {
        let state = held(&client, &base, rid).await;
        let since = match before_backup.get(rid).copied().flatten() {
            Some(at) => &w.sent[at..],
            None => &w.sent[..],
        };
        assert!(
            since.contains(&state) || (state.is_none() && before_backup.get(rid).copied().flatten().is_none()),
            "{rid} holds {state:?} in the backup: not the last write answered before it began ({:?}) nor one sent since",
            before_backup.get(rid).copied().flatten().map(|at| &w.sent[at])
        );
        present += state.is_some() as u64;
    }
    assert_eq!(total(&client, &base).await, SEED as u64 + present, "the backup holds a resource no write made");
    drop(server);
    let check = Command::new(BIN).args(["check", "--config", restored_cfg.to_str().unwrap()]).output().unwrap();
    assert!(check.status.success(), "check on the backup: {}", String::from_utf8_lossy(&check.stderr));
}
