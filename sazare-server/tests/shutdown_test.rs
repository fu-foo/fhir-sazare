//! Stopping the server while it rebuilds the search index in the background:
//! the process must exit promptly (the build stops at its next page), not
//! when the build is done — an hour at 10M resources.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_sazare-server");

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

/// Start a server on the data directory in `dir`, logging to `log`: on a
/// free port, and known to be this process once its run info names its pid
/// (a port taken by another test's server between finding and binding it
/// would otherwise look like a server that is up). Returns it, its port and
/// its configuration file.
async fn start_server(dir: &std::path::Path, log: &std::path::Path) -> (Guard, u16, std::path::PathBuf) {
    let cfg = dir.join("config.yaml");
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
        let out = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
        let mut server = Guard(Command::new(BIN)
            .args(["run", "--config", cfg.to_str().unwrap()])
            .stdout(Stdio::from(out.try_clone().unwrap()))
            .stderr(Stdio::from(out))
            .spawn()
            .unwrap());
        let pid = server.0.id();
        let run = dir.join("data/sazare.run.json");
        for _ in 0..200 {
            if server.0.try_wait().unwrap().is_some() {
                break; // the port was taken: another one
            }
            let ours = std::fs::read_to_string(&run).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).is_some_and(|r| r["pid"] == pid);
            if ours && reqwest::get(format!("http://127.0.0.1:{port}/health")).await.is_ok() {
                return (server, port, cfg);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    panic!("server did not start: {}", std::fs::read_to_string(log).unwrap_or_default());
}

#[tokio::test]
async fn stop_during_a_background_rebuild_exits_promptly() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("server.log");
    let (mut server, port, cfg) = start_server(dir.path(), &log_path).await;
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();

    // Enough resources that a rebuild takes a while.
    for chunk in 0..8 {
        let ndjson: String = (0..5000)
            .map(|i| json!({"resourceType": "Patient", "id": format!("p{chunk}-{i}"), "name": [{"family": "Stop"}]}).to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let r = client.post(format!("{base}/$import")).header("Content-Type", "application/fhir+ndjson").body(ndjson).send().await.unwrap();
        assert_eq!(r.status(), 200);
    }
    let r = client.post(format!("{base}/$reindex")).send().await.unwrap();
    assert_eq!(r.status(), 202);
    let health: Value = client.get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["index"]["state"], "rebuilding", "{health}");

    let started = Instant::now();
    let stop = Command::new(BIN).args(["stop", "--config", cfg.to_str().unwrap()]).output().unwrap();
    assert!(stop.status.success(), "stop: {}", String::from_utf8_lossy(&stop.stderr));
    let mut exited = false;
    for _ in 0..200 {
        if server.0.try_wait().unwrap().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !exited {
        let _ = server.0.kill();
    }
    assert!(exited, "the server was still running 10 s after stop (it waited for the rebuild)");
    assert!(started.elapsed() < Duration::from_secs(10));

    // The build was stopped, not finished (a quick machine can finish a small
    // build within the deadline above; the log tells them apart).
    let log = std::fs::read_to_string(&log_path).unwrap_or_default()
        + &std::fs::read_to_string(dir.path().join("data/logs/sazare.log")).unwrap_or_default();
    assert!(log.contains("Index rebuild stopped"), "the rebuild was not stopped:\n{log}");
    assert!(!log.contains("Switched to search index generation"), "the rebuild ran to the end before exiting");

    // The unfinished generation is gone.
    let left: Vec<String> = std::fs::read_dir(dir.path().join("data"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("search_index.g"))
        .collect();
    assert!(left.is_empty(), "partial generation left: {left:?}");
}

/// A request still running at a stop gets 30 s, then the server stops
/// without it (here: a body announced and never sent).
#[tokio::test]
async fn stop_does_not_wait_for_a_request_forever() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let (mut server, port, cfg) = start_server(dir.path(), &dir.path().join("server.log")).await;

    let mut slow = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(slow, "PUT /Patient/p HTTP/1.1\r\nHost: x\r\nContent-Type: application/fhir+json\r\nContent-Length: 100\r\n\r\n{{").unwrap();
    std::thread::sleep(Duration::from_millis(300));

    let started = Instant::now();
    let stop = std::thread::spawn({
        let cfg = cfg.clone();
        move || Command::new(BIN).args(["stop", "--config", cfg.to_str().unwrap()]).output().unwrap()
    });
    let mut exited = false;
    for _ in 0..1000 {
        if server.0.try_wait().unwrap().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !exited {
        let _ = server.0.kill();
        let _ = server.0.wait();
    }
    assert!(exited, "the server was still waiting for the request after 50 s");
    let took = started.elapsed();
    assert!(took >= Duration::from_secs(25), "the request got its grace period ({took:?})");
    assert!(stop.join().unwrap().status.success());
    drop(slow);
}

/// A client that goes away mid-request doesn't cut the write short: an
/// `$import` whose `curl` is killed while it runs still stores, and indexes,
/// every line. It used to stop at the batch it was in (here at about 63,000
/// of 200,000), the rest silently not imported; and any write could stop
/// between its store and index writes. The log says the answer had no one to
/// go to.
#[tokio::test]
async fn a_write_runs_to_its_end_when_the_client_leaves() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("server.log");
    let (_server, port, _cfg) = start_server(dir.path(), &log_path).await;
    let base = format!("http://127.0.0.1:{port}");

    const N: usize = 200_000;
    let ndjson: String = (0..N)
        .map(|i| json!({"resourceType": "Patient", "name": [{"family": format!("Left{i}")}]}).to_string() + "\n")
        .collect();
    // A real client killed mid-import, and an import large enough that the
    // server notices before it is done (a small one finishes first).
    let file = dir.path().join("left.ndjson");
    std::fs::write(&file, &ndjson).unwrap();
    let Ok(mut curl) = Command::new("curl")
        .args(["-s", "-o", "/dev/null", "-X", "POST", &format!("{base}/$import"), "-H", "Content-Type: application/fhir+ndjson", "--data-binary"])
        .arg(format!("@{}", file.display()))
        .spawn()
    else {
        eprintln!("skipped: no curl");
        return;
    };
    // Killed once the import is under way (its first batches searchable).
    let client = reqwest::Client::new();
    for _ in 0..600 {
        let r: Value = client.get(format!("{base}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
        if r["total"].as_u64().unwrap_or(0) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    curl.kill().unwrap();
    curl.wait().unwrap();

    let mut total = 0;
    for _ in 0..3000 {
        let r: Value = client.get(format!("{base}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
        total = r["total"].as_u64().unwrap_or(0) as usize;
        let log = std::fs::read_to_string(&log_path).unwrap_or_default()
            + &std::fs::read_to_string(dir.path().join("data/logs/sazare.log")).unwrap_or_default();
        if total == N && log.contains("the client left before the answer") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(total, N, "the import stopped when its client left");
    // Searchable too, not only stored.
    let r: Value = client.get(format!("{base}/Patient?family=Left199999")).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["total"], 1, "{r}");
    let log = std::fs::read_to_string(&log_path).unwrap_or_default()
        + &std::fs::read_to_string(dir.path().join("data/logs/sazare.log")).unwrap_or_default();
    assert!(log.contains("POST /$import: the client left before the answer"), "no log line for the lost answer:\n{log}");
}

/// A stop after the client left: the write running apart from its
/// connection gets the stop's grace, then `$import` stops at a batch's end and
/// logs how far it got. What it imported is stored and searchable after the
/// restart, as the log says, and the stop was clean (nothing to index again).
#[tokio::test]
async fn a_stop_after_the_client_left_ends_an_import_where_it_says() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("server.log");
    let (mut server, port, cfg) = start_server(dir.path(), &log_path).await;
    let base = format!("http://127.0.0.1:{port}");

    // Longer than the stop's grace (30 s) in a debug build.
    const N: usize = 400_000;
    let ndjson: String = (0..N)
        .map(|i| json!({"resourceType": "Patient", "name": [{"family": format!("Stop{i}")}]}).to_string() + "\n")
        .collect();
    let file = dir.path().join("stop.ndjson");
    std::fs::write(&file, &ndjson).unwrap();
    let Ok(mut curl) = Command::new("curl")
        .args(["-s", "-o", "/dev/null", "-X", "POST", &format!("{base}/$import"), "-H", "Content-Type: application/fhir+ndjson", "--data-binary"])
        .arg(format!("@{}", file.display()))
        .spawn()
    else {
        eprintln!("skipped: no curl");
        return;
    };
    let client = reqwest::Client::new();
    for _ in 0..600 {
        let r: Value = client.get(format!("{base}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
        if r["total"].as_u64().unwrap_or(0) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    curl.kill().unwrap();
    curl.wait().unwrap();

    let stop = Command::new(BIN).args(["stop", "--config", cfg.to_str().unwrap()]).output().unwrap();
    assert!(stop.status.success(), "stop: {}", String::from_utf8_lossy(&stop.stderr));
    for _ in 0..1200 {
        if server.0.try_wait().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let log = std::fs::read_to_string(&log_path).unwrap_or_default()
        + &std::fs::read_to_string(dir.path().join("data/logs/sazare.log")).unwrap_or_default();
    let said = log
        .lines()
        .find_map(|l| l.split("$import stopped by the server's stop after line ").nth(1))
        .unwrap_or_else(|| panic!("the import's stop was not logged:\n{log}"));
    let imported: usize = said.split(": ").nth(1).and_then(|t| t.split(' ').next()).and_then(|n| n.parse().ok()).unwrap();
    assert!(imported > 0 && imported < N && imported.is_multiple_of(1000), "{said}");

    // Restarted: what the log said is there, and nothing had to be indexed again.
    let (_server, port, _) = start_server(dir.path(), &log_path).await;
    let r: Value = client.get(format!("http://127.0.0.1:{port}/Patient?_summary=count")).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["total"], imported as u64, "{r}");
    let log = std::fs::read_to_string(&log_path).unwrap_or_default()
        + &std::fs::read_to_string(dir.path().join("data/logs/sazare.log")).unwrap_or_default();
    assert!(!log.contains("had not stopped cleanly"), "{log}");
}
