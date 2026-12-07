//! The config reader against the one it replaced (serde_yaml 0.9, deprecated, on
//! the unmaintained unsafe-libyaml): what a config file means is a promise
//! (STABILITY.md, config keys), so each file of the corpus — the examples, the
//! README's, and YAML's edges (booleans, octal, hex, null, anchors, a BOM, two
//! documents, tabs, duplicate keys…) — must read as it did, to the same
//! `ServerConfig`, or be refused as it was. `serde_yaml-0.9.json` is what
//! serde_yaml made of each (recorded before the switch). A difference is listed
//! in `DIFFERENT` with why, or it fails.

use sazare_server::config::ServerConfig;
use serde_json::Value;

/// Files whose reading changed, each with why it may.
const DIFFERENT: &[(&str, &str)] = &[];

#[test]
fn every_config_reads_as_it_did() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config-yaml");
    let before: serde_json::Map<String, Value> =
        serde_json::from_str(&std::fs::read_to_string(dir.join("serde_yaml-0.9.json")).unwrap()).unwrap();
    let mut wrong = Vec::new();
    let mut seen = 0;
    for (name, was) in &before {
        let text = std::fs::read_to_string(dir.join(format!("{name}.yaml"))).unwrap();
        seen += 1;
        let now = match sazare_server::config::read_yaml::<ServerConfig>(&text) {
            Ok(c) => serde_json::json!({"ok": serde_json::to_value(&c).unwrap()}),
            Err(e) => serde_json::json!({"refused": e.to_string()}),
        };
        let same = match (was.get("ok"), now.get("ok")) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true, // refused both times (the wording may differ)
            _ => false,
        };
        let listed = DIFFERENT.iter().any(|(n, _)| n == name);
        if !same && !listed {
            wrong.push(format!("{name}: was {was}\n  now {now}"));
        }
        if same && listed {
            wrong.push(format!("{name}: listed in DIFFERENT, but reads as it did"));
        }
    }
    assert_eq!(seen, std::fs::read_dir(&dir).unwrap().filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "yaml")).count(),
        "every corpus file has a record");
    assert!(wrong.is_empty(), "{} of {seen}:\n{}", wrong.len(), wrong.join("\n"));
}
