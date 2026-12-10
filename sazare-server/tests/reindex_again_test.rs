//! `$reindex` sent again and again, with no pause: one rebuild at a time.
//!
//! A rebuild that had switched once said it was over before it had finished;
//! the next began in that moment, and the first, finishing, ended the second's
//! record, so a third began beside it: two rebuilds of one generation number
//! deleted each other's files, and searches answered 500 (0.32.6 + #211,
//! never released). `all_at_once_test` asks every 300 ms and missed it.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_sazare-server");
const PATIENTS: usize = 4_000;

/// The server process, killed if a failed assertion leaves it running.
struct Guard(std::process::Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn logs(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("server.log")).unwrap_or_default()
        + &std::fs::read_to_string(dir.join("data/logs/sazare.log")).unwrap_or_default()
}

/// Start a server on `dir`/data and wait until its search index is ready.
async fn start(dir: &std::path::Path) -> (Guard, String) {
    let client = reqwest::Client::new();
    for _ in 0..5 {
        let port = free_port();
        let cfg = dir.join("config.yaml");
        std::fs::write(
            &cfg,
            format!(
                "server:\n  host: 127.0.0.1\n  port: {port}\nauth:\n  enabled: false\nstorage:\n  data_dir: {}\nlog:\n  level: info\n",
                dir.join("data").display()
            ),
        )
        .unwrap();
        let out = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("server.log")).unwrap();
        let mut server = Guard(
            Command::new(BIN)
                .args(["run", "--config", cfg.to_str().unwrap()])
                .stdout(Stdio::from(out.try_clone().unwrap()))
                .stderr(Stdio::from(out))
                .spawn()
                .unwrap(),
        );
        let base = format!("http://127.0.0.1:{port}");
        for _ in 0..1200 {
            if server.0.try_wait().unwrap().is_some() {
                break; // the port was taken: another one
            }
            if let Ok(r) = client.get(format!("{base}/health")).send().await
                && let Ok(h) = r.json::<Value>().await
                && h["index"]["state"] == "ready"
            {
                return (server, base);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    panic!("server did not start: {}", logs(dir));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reindex_sent_again_and_again_runs_one_rebuild_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let (_server, base) = start(dir.path()).await;
    let client = reqwest::Client::new();

    let ndjson: String = (0..PATIENTS)
        .map(|i| json!({"resourceType": "Patient", "id": format!("p{i}"), "name": [{"family": format!("P{i}")}]}).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let r = client.post(format!("{base}/$import")).header("Content-Type", "application/fhir+ndjson").body(ndjson).send().await.unwrap();
    assert_eq!(r.status(), 200);

    // Asked for with no pause: each 202 or 409 (one runs).
    let (mut started, mut refused) = (0, 0);
    let asking = Instant::now();
    while asking.elapsed() < Duration::from_secs(10) {
        match client.post(format!("{base}/$reindex")).send().await.unwrap().status().as_u16() {
            202 => started += 1,
            409 => refused += 1,
            other => panic!("$reindex answered {other}"),
        }
    }
    let log = logs(dir.path());
    let switched = log.matches("Switched to search index generation").count();
    eprintln!("{started} rebuilds started, {refused} refused, {switched} switched");
    assert!(started >= 2 && refused > 0, "too few rebuilds to tell");

    // The last one finishes.
    let waited = Instant::now();
    loop {
        let health: Value = client.get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
        if health["index"]["state"] == "ready" {
            break;
        }
        assert!(waited.elapsed() < Duration::from_secs(60), "the last rebuild did not finish: {health}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;

    let log = logs(dir.path());
    assert!(!log.contains("Index rebuild failed"), "a rebuild failed:\n{log}");
    // One generation per rebuild: none built twice.
    let mut numbers: Vec<&str> = log
        .lines()
        .filter_map(|l| l.split("Switched to search index generation ").nth(1))
        .filter_map(|t| t.split(' ').next())
        .collect();
    let all = numbers.len();
    numbers.sort();
    numbers.dedup();
    assert_eq!(numbers.len(), all, "a generation number switched to twice:\n{log}");

    let count: Value = client.get(format!("{base}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
    assert_eq!(count["total"], PATIENTS as u64, "{count}");
    let found: Value = client
        .get(format!("{base}/Patient?family:exact=P{}", PATIENTS - 1))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(found["total"], 1, "{found}");
}
