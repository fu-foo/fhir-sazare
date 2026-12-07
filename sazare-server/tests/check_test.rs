//! `sazare-server check`: stored resources against the checks writes make
//! (R4, declared and default profiles), read-only.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_sazare-server");

#[test]
fn check_lists_what_doesnt_fit_and_leaves_the_store_alone() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let config = dir.path().join("config.yaml");
    std::fs::write(&config, format!("storage:\n  data_dir: \"{}\"\n", data.display())).unwrap();
    {
        // Stored as an older version would have: unchecked.
        let store = sazare_store::SqliteStore::open(data.join("resources.sqlite")).unwrap();
        store.put("Patient", "ok", br#"{"resourceType":"Patient","id":"ok","birthDate":"1990-02-28"}"#).unwrap();
        store.put("Patient", "bad", br#"{"resourceType":"Patient","id":"bad","birthDate":"1990-02-30","name":[{}]}"#).unwrap();
        store.put("Observation", "o", br#"{"resourceType":"Observation","id":"o","code":{"text":"x"}}"#).unwrap();
        store.put("Observation", "c", br#"{"resourceType":"Observation","id":"c","status":"final","code":{"text":"x"},"subject":{"reference":"Patient?identifier=urn:mrn|1"}}"#).unwrap();
    }
    let modified = std::fs::metadata(data.join("resources.sqlite")).unwrap().modified().unwrap();
    let out = Command::new(BIN).args(["check", "--config", config.to_str().unwrap()]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stdout}{stderr}");
    assert!(stdout.contains("Patient/bad: 'Patient.birthDate' is not a valid date"), "{stdout}");
    assert!(stdout.contains("Patient/bad: 'Patient.name[0]' is empty"), "{stdout}");
    assert!(stdout.contains("Observation/o: 'Observation.status' is required"), "{stdout}");
    assert!(stdout.contains("Observation/c: the conditional reference 'Patient?identifier=urn:mrn|1' was stored unresolved"), "{stdout}");
    assert!(!stdout.contains("Patient/ok"), "{stdout}");
    assert!(stderr.contains("3 of 4 resources don't meet the checks writes make"), "{stderr}");
    // Read-only: nothing written.
    assert_eq!(std::fs::metadata(data.join("resources.sqlite")).unwrap().modified().unwrap(), modified);

    // All good: exit 0.
    let good = tempfile::tempdir().unwrap();
    let gdata = good.path().join("data");
    std::fs::create_dir_all(&gdata).unwrap();
    sazare_store::SqliteStore::open(gdata.join("resources.sqlite")).unwrap()
        .put("Patient", "ok", br#"{"resourceType":"Patient","id":"ok"}"#).unwrap();
    let gconfig = good.path().join("config.yaml");
    std::fs::write(&gconfig, format!("storage:\n  data_dir: \"{}\"\n", gdata.display())).unwrap();
    let out = Command::new(BIN).args(["check", "--config", gconfig.to_str().unwrap()]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("The 1 resource meets the checks writes make."));
}

/// What a write checks beyond R4 is listed too: a declared profile (built in,
/// with its value sets), and a default profile from the configuration — the
/// same registries the server loads. A profile that isn't loaded is only a
/// warning on write, so it isn't listed.
#[test]
fn check_lists_what_profiles_refuse() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    const US_CORE: &str = "http://hl7.org/fhir/us/core/StructureDefinition/";
    {
        let store = sazare_store::SqliteStore::open(data.join("resources.sqlite")).unwrap();
        // NullFlavor NI: not one of us-core-documentreference-type's codes.
        let doc = serde_json::json!({
            "resourceType": "DocumentReference", "id": "ni",
            "meta": {"profile": [format!("{US_CORE}us-core-documentreference")]},
            "status": "current",
            "type": {"coding": [{"system": "http://terminology.hl7.org/CodeSystem/v3-NullFlavor", "code": "NI"}]},
            "category": [{"coding": [{"system": "http://hl7.org/fhir/us/core/CodeSystem/us-core-documentreference-category", "code": "clinical-note"}]}],
            "subject": {"reference": "Patient/p"},
            "content": [{"attachment": {"contentType": "text/plain", "url": "http://example.org/a"}}]
        });
        store.put("DocumentReference", "ni", doc.to_string().as_bytes()).unwrap();
        let declared = serde_json::json!({"resourceType": "Patient", "id": "declared",
            "meta": {"profile": [format!("{US_CORE}us-core-patient")]}});
        store.put("Patient", "declared", declared.to_string().as_bytes()).unwrap();
        let unloaded = serde_json::json!({"resourceType": "Patient", "id": "unloaded",
            "meta": {"profile": ["http://example.org/StructureDefinition/not-loaded"]}});
        store.put("Patient", "unloaded", unloaded.to_string().as_bytes()).unwrap();
        store.put("Patient", "plain", br#"{"resourceType":"Patient","id":"plain"}"#).unwrap();
    }
    let check = |yaml: String| {
        let config = dir.path().join("config.yaml");
        std::fs::write(&config, yaml).unwrap();
        let out = Command::new(BIN).args(["check", "--config", config.to_str().unwrap()]).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    let storage = format!("storage:\n  data_dir: \"{}\"\n", data.display());

    let (code, stdout, stderr) = check(storage.clone());
    assert_eq!(code, Some(1), "{stdout}{stderr}");
    assert!(stdout.contains("DocumentReference/ni: ") && stdout.contains("us-core-documentreference-type"), "{stdout}");
    assert!(stdout.contains("Patient/declared: "), "{stdout}");
    assert!(!stdout.contains("Patient/unloaded"), "{stdout}");
    assert!(!stdout.contains("Patient/plain"), "{stdout}");
    assert!(stderr.contains("2 of 4 resources"), "{stderr}");

    // A default profile, enforced: the Patient declaring none is checked with it.
    let (code, stdout, stderr) = check(format!(
        "{storage}validation:\n  default_profiles:\n    Patient: \"{US_CORE}us-core-patient\"\n  default_profile_mode: enforce\n"
    ));
    assert_eq!(code, Some(1), "{stdout}{stderr}");
    assert!(stdout.contains("Patient/plain: "), "{stdout}");
    assert!(stderr.contains("3 of 4 resources"), "{stderr}");

    // Warned, not enforced: accepted on write, so not listed.
    let (_, stdout, stderr) = check(format!(
        "{storage}validation:\n  default_profiles:\n    Patient: \"{US_CORE}us-core-patient\"\n  default_profile_mode: warn\n"
    ));
    assert!(!stdout.contains("Patient/plain"), "{stdout}");
    assert!(stderr.contains("2 of 4 resources"), "{stderr}");

    // A default profile that isn't loaded stops check as it stops the server.
    let (code, _, stderr) = check(format!(
        "{storage}validation:\n  default_profiles:\n    Patient: \"http://example.org/none\"\n"
    ));
    assert_eq!(code, Some(1));
    assert!(stderr.contains("Invalid validation.default_profiles"), "{stderr}");
}

/// `auth hash-key` hashes a key read from stdin as the server compares it, and
/// refuses one that can't arrive as written: spaces around it (a header drops
/// them), a character outside printable ASCII (a header can't carry it).
#[test]
fn hash_key_hashes_a_key_and_refuses_one_with_spaces_around() {
    use std::io::Write;
    let run = |input: &str| {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_sazare-server"))
            .args(["auth", "hash-key", "client"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string())
    };
    let (code, out) = run("abc\n");
    assert_eq!(code, Some(0));
    assert!(out.contains("key_sha256: \"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\""), "{out}");
    for bad in [" abc\n", "abc \n", "\tabc\n", "\n", "鍵abc\n", "a\x01b\n", "a\tb\n"] {
        assert_eq!(run(bad).0, Some(1), "{bad:?}");
    }
}
