//! See Cargo.toml.
use serde_yaml::Value;
use std::path::{Path, PathBuf};

/// A value written as it is, not quoted: `yes`, `0123`, `8_080`…
const RAW: &str = "\u{0}raw:";

/// Values that look like another type, for a text place and a number place
/// (each as written, unquoted unless the quotes are the point).
const LOOKS_LIKE_TEXT: [(&str, &str); 5] = [("yes", "yes"), ("leading-zero", "0123"), ("decimal", "1.50"), ("hex", "0x1F"), ("inf", ".inf")];
const LOOKS_LIKE_NUMBER: [(&str, &str); 3] = [("quoted", "\"8080\""), ("underscore", "8_080"), ("octal", "0o17")];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sazare-server/tests/fixtures/config-yaml")
}

/// YAML text for a value, with `null` written as the variant asks (`""` for
/// nothing after the colon, `~`, `null`), so every spelling of empty is tried.
fn emit(v: &Value, indent: usize, null: &str, out: &mut String) {
    let pad = " ".repeat(indent);
    match v {
        Value::Mapping(m) if m.is_empty() => out.push_str(" {}\n"),
        Value::Mapping(m) => {
            out.push('\n');
            for (k, val) in m {
                out.push_str(&format!("{pad}{}:", k.as_str().unwrap()));
                emit(val, indent + 2, null, out);
            }
        }
        Value::Sequence(s) if s.is_empty() => out.push_str(" []\n"),
        Value::Sequence(s) => {
            out.push('\n');
            for item in s {
                out.push_str(&format!("{pad}-"));
                match item {
                    Value::Mapping(_) => {
                        let mut inner = String::new();
                        emit(item, indent + 2, null, &mut inner);
                        // "- " then the first key on the same line
                        let inner = inner.trim_start_matches('\n');
                        out.push(' ');
                        out.push_str(inner.trim_start());
                    }
                    _ => emit(item, indent + 2, null, out),
                }
            }
        }
        Value::Null => {
            if null.is_empty() {
                out.push('\n')
            } else {
                out.push_str(&format!(" {null}\n"))
            }
        }
        Value::String(s) if s.starts_with(RAW) => out.push_str(&format!(" {}\n", &s[RAW.len()..])),
        Value::String(s) => out.push_str(&format!(" {}\n", serde_json::to_string(s).unwrap())),
        Value::Bool(b) => out.push_str(&format!(" {b}\n")),
        Value::Number(n) => out.push_str(&format!(" {n}\n")),
        Value::Tagged(_) => unreachable!(),
    }
}

/// Every place in the document: (path for the file name, the document with
/// that place replaced).
fn places(doc: &Value) -> Vec<(String, Value, &'static str)> {
    fn walk(v: &Value, path: Vec<String>, out: &mut Vec<Vec<String>>) {
        out.push(path.clone());
        match v {
            Value::Mapping(m) => {
                for (k, val) in m {
                    let mut p = path.clone();
                    p.push(k.as_str().unwrap().to_string());
                    walk(val, p, out);
                }
            }
            Value::Sequence(s) => {
                for (i, val) in s.iter().enumerate() {
                    let mut p = path.clone();
                    p.push(i.to_string());
                    walk(val, p, out);
                }
            }
            _ => {}
        }
    }
    let mut paths = Vec::new();
    walk(doc, vec![], &mut paths);
    let mut out = Vec::new();
    for p in paths.into_iter().filter(|p| !p.is_empty()) {
        let node = get(doc, &p);
        let name = p.join(".");
        // Written empty, three ways (the variant picks how null is written).
        for v in ["blank", "tilde", "null"] {
            out.push((format!("{name}-{v}"), replace(doc, &p, Value::Null), v));
        }
        match node {
            Value::Mapping(_) => out.push((format!("{name}-emptied"), replace(doc, &p, Value::Mapping(Default::default())), "")),
            Value::Sequence(_) => out.push((format!("{name}-emptied"), replace(doc, &p, Value::Sequence(vec![])), "")),
            Value::String(_) => {
                for (tag, raw) in LOOKS_LIKE_TEXT {
                    out.push((format!("{name}-{tag}"), replace(doc, &p, Value::String(format!("{RAW}{raw}"))), ""));
                }
            }
            Value::Number(_) => {
                for (tag, raw) in LOOKS_LIKE_NUMBER {
                    out.push((format!("{name}-{tag}"), replace(doc, &p, Value::String(format!("{RAW}{raw}"))), ""));
                }
            }
            _ => {}
        }
    }
    out
}

fn get<'a>(v: &'a Value, p: &[String]) -> &'a Value {
    p.iter().fold(v, |v, k| match v {
        Value::Mapping(m) => &m[k.as_str()],
        Value::Sequence(s) => &s[k.parse::<usize>().unwrap()],
        _ => unreachable!(),
    })
}

fn replace(v: &Value, p: &[String], with: Value) -> Value {
    let mut v = v.clone();
    let mut node = &mut v;
    for k in p {
        node = match node {
            Value::Mapping(m) => m.get_mut(k.as_str()).unwrap(),
            Value::Sequence(s) => &mut s[k.parse::<usize>().unwrap()],
            _ => unreachable!(),
        };
    }
    *node = with;
    v
}

/// The sources: full.yaml (every section, the JWT by secret), and two that set
/// what can't be set beside it — an RS256 key file, a JWKS URL and a client's
/// own JWKS. Not counted: `key` and `password` (plaintext, refused at load).
const SOURCES: [(&str, &str); 3] = [("full.yaml", ""), ("full-rs256.yaml", "rs256@"), ("full-jwks.yaml", "jwks@")];

fn corpus() {
    let dir = fixtures();
    for old in std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()) {
        if old.file_name().unwrap().to_str().unwrap().starts_with("enum-") {
            std::fs::remove_file(old).unwrap();
        }
    }
    let mut n = 0;
    for (source, prefix) in SOURCES {
        let full: Value = serde_yaml::from_str(&std::fs::read_to_string(dir.join(source)).unwrap()).unwrap();
        for (name, doc, variant) in places(&full) {
            let null = match variant { "tilde" => "~", "null" => "null", _ => "" };
            let mut text = String::new();
            emit(&doc, 0, null, &mut text);
            std::fs::write(dir.join(format!("enum-{prefix}{name}.yaml")), text.trim_start_matches('\n')).unwrap();
            n += 1;
        }
    }
    eprintln!("{n} files");
}

fn record() {
    let dir = fixtures();
    let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "yaml")).collect();
    names.sort();
    let mut out = serde_json::Map::new();
    for p in names {
        let text = std::fs::read_to_string(&p).unwrap();
        let v = match serde_yaml::from_str::<sazare_server::config::ServerConfig>(&text) {
            Ok(c) => serde_json::json!({"ok": serde_json::to_value(&c).unwrap()}),
            Err(e) => serde_json::json!({"refused": e.to_string()}),
        };
        out.insert(p.file_stem().unwrap().to_str().unwrap().to_string(), v);
    }
    std::fs::write(dir.join("serde_yaml-0.9.json"), serde_json::to_string_pretty(&out).unwrap() + "\n").unwrap();
    eprintln!("{} files recorded", out.len());
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("corpus") => corpus(),
        Some("record") => record(),
        _ => {
            eprintln!("usage: yaml-baseline corpus | record");
            std::process::exit(2);
        }
    }
}
