//! The config reader against the one it replaced (serde_yaml 0.9, deprecated, on
//! the unmaintained unsafe-libyaml): what a config file means is a promise
//! (STABILITY.md, config keys), so each file of the corpus — the examples, the
//! README's, and YAML's edges (booleans, octal, hex, null, anchors, a BOM, two
//! documents, tabs, duplicate keys…) — must read as it did, to the same
//! `ServerConfig`, or be refused as it was. `serde_yaml-0.9.json` is what
//! serde_yaml made of each: `ci/yaml-baseline` (outside the workspace) writes
//! it, and the `enum-*` files — every place of `full.yaml` written empty, `~`,
//! `null`, every list and map emptied — so the corpus is counted, not chosen.
//! A difference is listed in `DIFFERENT` with why, or is of a kind a rule
//! below admits (`empty_text_refused`, `inf_in_jwks_refused`), or it fails.
//! Not counted: `key` and `password` (plaintext, refused at load).

use sazare_server::config::ServerConfig;
use serde_json::Value;

/// Files whose reading changed, each with why it may.
const DIFFERENT: &[(&str, &str)] = &[];

/// A kind of difference, with why: a text setting written empty was text to
/// serde_yaml — blank the empty string, `~` the text "~", `null` the text
/// "null" — so `data_dir:` became the config file's own directory and
/// `host: null` a host named "null". Refused now (the maintainer, after Opus's
/// review). It applies to an enumerated file (`enum-<path>-<blank|tilde|null>`)
/// whose old reading had that text at that path.
fn empty_text_refused(name: &str, was: &Value, now: &Value) -> bool {
    let Some(rest) = name.strip_prefix("enum-") else { return false };
    // enum-rs256@…, enum-jwks@…: from full-rs256.yaml, full-jwks.yaml.
    let rest = rest.split_once('@').map_or(rest, |(_, r)| r);
    let Some((path, variant)) = rest.rsplit_once('-') else { return false };
    if !matches!(variant, "blank" | "tilde" | "null") || now.get("refused").is_none() {
        return false;
    }
    let mut v = match was.get("ok") { Some(v) => v, None => return false };
    for k in path.split('.') {
        v = match v.get(k).or_else(|| k.parse::<usize>().ok().and_then(|i| v.get(i))) { Some(v) => v, None => return false };
    }
    let text = match variant { "blank" => "", "tilde" => "~", _ => "null" };
    v == &Value::String(text.into())
}

/// A second kind, with why: `.inf` inside a backend client's `jwks` (held as
/// JSON, which has no infinity) became `null` silently to serde_yaml — a JWK
/// whose `kid` or `n` was then null; it is refused now. It applies to an
/// enumerated `…jwks…-inf` file whose old reading had null at that path.
fn inf_in_jwks_refused(name: &str, was: &Value, now: &Value) -> bool {
    let Some(rest) = name.strip_prefix("enum-") else { return false };
    let rest = rest.split_once('@').map_or(rest, |(_, r)| r);
    let Some(path) = rest.strip_suffix("-inf") else { return false };
    if !path.contains(".jwks.") || now.get("refused").is_none() {
        return false;
    }
    let mut v = match was.get("ok") { Some(v) => v, None => return false };
    for k in path.split('.') {
        v = match v.get(k).or_else(|| k.parse::<usize>().ok().and_then(|i| v.get(i))) { Some(v) => v, None => return false };
    }
    v.is_null()
}

#[test]
fn every_config_reads_as_it_did() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config-yaml");
    let before: serde_json::Map<String, Value> =
        serde_json::from_str(&std::fs::read_to_string(dir.join("serde_yaml-0.9.json")).unwrap()).unwrap();
    let mut wrong = Vec::new();
    let mut seen = 0;
    let mut empty_text = 0;
    let mut inf_in_jwks = 0;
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
        if !same && empty_text_refused(name, was, &now) {
            empty_text += 1;
            continue;
        }
        if !same && inf_in_jwks_refused(name, was, &now) {
            inf_in_jwks += 1;
            continue;
        }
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
    // The rule applies (else it is stale): every text setting of full.yaml.
    assert!(empty_text > 0, "no empty text setting refused: the rule above is stale");
    assert!(inf_in_jwks > 0, "no .inf in a jwks refused: the rule above is stale");
    eprintln!("{seen} files: {empty_text} empty text settings and {inf_in_jwks} .inf in a jwks refused, the rest as before");
}
