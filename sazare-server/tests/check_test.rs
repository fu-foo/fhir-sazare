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

/// What only credentials may read never goes where apps are served without
/// them: `backup` refuses a directory under apps.dir (an existing app's, one
/// not yet made, one written in other letters where case is ignored) and any
/// while apps.dir is set but missing, and a
/// log file there (SAZARE_LOG_FILE) stops the server at load. Outside, both
/// work.
#[test]
fn nothing_private_is_written_under_apps_dir() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("apps/myapp")).unwrap();
    std::fs::write(dir.path().join("apps/myapp/index.html"), "app").unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    let config = dir.path().join("config.yaml");
    std::fs::write(&config, "storage:\n  data_dir: data\napps:\n  dir: apps\n").unwrap();
    {
        let store = sazare_store::SqliteStore::open(dir.path().join("data/resources.sqlite")).unwrap();
        store.put("Patient", "p", br#"{"resourceType":"Patient","id":"p"}"#).unwrap();
    }
    let run = |args: &[&str], log: Option<&std::path::Path>| {
        let mut c = Command::new(BIN);
        c.args(args).args(["--config", config.to_str().unwrap()]).env_remove("SAZARE_LOG_FILE");
        if let Some(l) = log {
            c.env("SAZARE_LOG_FILE", l);
        }
        let out = c.output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    let ignores_case = dir.path().join("APPS").is_dir();
    let mut under = vec![dir.path().join("apps/myapp/bk"), dir.path().join("apps/new/bk")];
    if ignores_case {
        under.push(dir.path().join("APPS/myapp/bk2"));
    }
    for bk in &under {
        let (code, err) = run(&["backup", bk.to_str().unwrap()], None);
        assert_eq!(code, Some(1), "{}: {err}", bk.display());
        assert!(err.contains("under apps.dir"), "{err}");
        assert!(!bk.exists(), "nothing written: {}", bk.display());
    }
    let (code, err) = run(&["backup", dir.path().join("bk").to_str().unwrap()], None);
    assert_eq!(code, Some(0), "{err}");
    assert!(dir.path().join("bk/resources.sqlite").is_file());
    // The authorization server's file isn't there (it was never on):
    // nothing of it in the backup, and nothing said of it.
    assert!(!dir.path().join("bk/authz.sqlite").exists() && !err.contains("authz"), "{err}");
    // Where it is, the backup takes it, and the copy opens as the original.
    let kept = sazare_authz::code::Grant {
        id: "g1".into(),
        client_id: "app".into(),
        redirect_uri: "https://app.example/cb".into(),
        code_challenge: "c".into(),
        user: "smith".into(),
        fhir_user: "Practitioner/smith".into(),
        scopes: vec!["offline_access".into()],
        patient: None,
        encounter: None,
        nonce: None,
        session: None,
    };
    let token = {
        let grants = sazare_authz::grants::Grants::open(&dir.path().join("data/authz.sqlite")).unwrap();
        grants.keep(&kept, sazare_authz::grants::Kind::Offline, None, 2_000_000_000, "public", 1_800_000_000).unwrap()
    };
    let (code, err) = run(&["backup", dir.path().join("bk2").to_str().unwrap()], None);
    assert_eq!(code, Some(0), "{err}");
    assert!(!dir.path().join("bk2/authz-key.pem").exists(), "no key in the data directory, none in the backup");
    // The key id_tokens are signed with: copied as it is, for its owner
    // alone, and never over one that is there.
    let key = sazare_authz::idkey::IdKey::open(&dir.path().join("data/authz-key.pem")).unwrap();
    let (code, err) = run(&["backup", dir.path().join("bk3").to_str().unwrap()], None);
    assert_eq!(code, Some(0), "{err}");
    let copied = dir.path().join("bk3/authz-key.pem");
    assert_eq!(std::fs::read(&copied).unwrap(), std::fs::read(dir.path().join("data/authz-key.pem")).unwrap());
    assert_eq!(sazare_authz::idkey::IdKey::open(&copied).unwrap().kid(), key.kid());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&copied).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let (code, err) = run(&["backup", dir.path().join("bk3").to_str().unwrap()], None);
    assert_eq!(code, Some(1), "a second backup into the same directory: {err}");
    let copy = sazare_authz::grants::Grants::open(&dir.path().join("bk2/authz.sqlite")).unwrap();
    assert!(matches!(copy.refresh(&token, "app", "public", None, 1_800_000_001).unwrap(), sazare_authz::grants::Refresh::Rotated { .. }));

    // apps.dir set but missing: refused, nothing written (it can't be
    // compared by identity, and the backup could create it).
    let missing = dir.path().join("config-missing.yaml");
    std::fs::write(&missing, "storage:\n  data_dir: data\napps:\n  dir: noapps\n").unwrap();
    let out = Command::new(BIN)
        .args(["backup", dir.path().join("NOAPPS/x/bk").to_str().unwrap(), "--config", missing.to_str().unwrap()])
        .env_remove("SAZARE_LOG_FILE")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("doesn't exist"));
    assert!(!dir.path().join("NOAPPS").exists() && !dir.path().join("noapps").exists());

    let (code, err) = run(&["check"], Some(&dir.path().join("apps/myapp/s.log")));
    assert_ne!(code, Some(0));
    assert!(err.contains("holds the log file"), "{err}");
    let (code, err) = run(&["check"], Some(&dir.path().join("logs/s.log")));
    assert_eq!(code, Some(0), "{err}");
}

/// A UI served from SAZARE_UI_DIR is on the login page's origin, with
/// scripts of its own, as apps under `apps.dir` are: with the authorization
/// server on, a start is refused for it as for `apps.dir`. Without the
/// authorization server, and with a directory that isn't there, it starts.
#[test]
fn a_ui_directory_and_the_authorization_server_are_not_served_together() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::create_dir_all(dir.path().join("ui")).unwrap();
    {
        let store = sazare_store::SqliteStore::open(dir.path().join("data/resources.sqlite")).unwrap();
        store.put("Patient", "p", br#"{"resourceType":"Patient","id":"p"}"#).unwrap();
    }
    let hash = {
        use argon2::password_hash::{rand_core::OsRng, PasswordHasher, SaltString};
        let params = argon2::Params::new(8, 1, 1, None).unwrap();
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
            .hash_password(b"a-password-of-the-test", &SaltString::generate(&mut OsRng))
            .unwrap()
            .to_string()
    };
    let storage = "storage:\n  data_dir: data\n";
    let authorization = |enabled: bool| {
        format!(
            "{storage}auth:\n  enabled: true\n  jwt:\n    issuer: \"https://fhir.example\"\n    audience: \"https://fhir.example\"\n    \
             secret: \"0123456789abcdef0123456789abcdef\"\n  smart:\n    authorization:\n      enabled: {enabled}\n      apps:\n        \
             - client_id: app\n          name: \"App\"\n          redirect_uris: [\"https://app.example/cb\"]\n          allowed_scopes: [\"patient/*.rs\"]\n      \
             users:\n        - username: amy\n          password_hash: \"{hash}\"\n          fhir_user: \"Patient/p\"\n"
        )
    };
    let check = |yaml: &str, ui: Option<&std::path::Path>| {
        let config = dir.path().join("config.yaml");
        std::fs::write(&config, yaml).unwrap();
        let mut command = Command::new(BIN);
        command.args(["check", "--config", config.to_str().unwrap()]).env_remove("SAZARE_UI_DIR");
        if let Some(ui) = ui {
            command.env("SAZARE_UI_DIR", ui);
        }
        let out = command.output().unwrap();
        (out.status.code(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    };
    let ui = dir.path().join("ui");
    // Both: refused, and it says which two.
    let (code, said) = check(&authorization(true), Some(&ui));
    assert!(code != Some(0) && said.contains("SAZARE_UI_DIR") && said.contains("auth.smart.authorization.enabled") && said.contains("/ui/"), "{code:?} {said}");
    // Either alone, and a UI directory that isn't there (nothing is served
    // from it): the configuration is taken.
    for (what, yaml, ui) in [
        ("the authorization server alone", authorization(true), None),
        ("a UI alone", storage.to_string(), Some(ui.clone())),
        ("the authorization server off", authorization(false), Some(ui.clone())),
        ("a UI directory that isn't there", authorization(true), Some(dir.path().join("no-such-ui"))),
    ] {
        let (code, said) = check(&yaml, ui.as_deref());
        assert_eq!(code, Some(0), "{what}: {said}");
        assert!(!said.contains("SAZARE_UI_DIR and"), "{what}: {said}");
    }
}

/// `check` says what a start would stop on, also what a start can only say
/// with the search parameters loaded: an app's scope whose query the API
/// doesn't evaluate. (It answered 0, and the start that followed stopped.)
#[test]
fn check_says_an_app_s_scope_that_would_grant_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::create_dir_all(dir.path().join("ui")).unwrap();
    {
        let store = sazare_store::SqliteStore::open(dir.path().join("data/resources.sqlite")).unwrap();
        store.put("Patient", "p", br#"{"resourceType":"Patient","id":"p"}"#).unwrap();
    }
    let hash = {
        use argon2::password_hash::{rand_core::OsRng, PasswordHasher, SaltString};
        let params = argon2::Params::new(8, 1, 1, None).unwrap();
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
            .hash_password(b"a-password-of-the-test", &SaltString::generate(&mut OsRng))
            .unwrap()
            .to_string()
    };
    let storage = "storage:\n  data_dir: data\n";
    let authorization = |enabled: bool| {
        format!(
            "{storage}auth:\n  enabled: true\n  jwt:\n    issuer: \"https://fhir.example\"\n    audience: \"https://fhir.example\"\n    \
             secret: \"0123456789abcdef0123456789abcdef\"\n  smart:\n    authorization:\n      enabled: {enabled}\n      apps:\n        \
             - client_id: app\n          name: \"App\"\n          redirect_uris: [\"https://app.example/cb\"]\n          allowed_scopes: [\"patient/*.rs\"]\n      \
             users:\n        - username: amy\n          password_hash: \"{hash}\"\n          fhir_user: \"Patient/p\"\n"
        )
    };
    let check = |yaml: &str, ui: Option<&std::path::Path>| {
        let config = dir.path().join("config.yaml");
        std::fs::write(&config, yaml).unwrap();
        let mut command = Command::new(BIN);
        command.args(["check", "--config", config.to_str().unwrap()]).env_remove("SAZARE_UI_DIR");
        if let Some(ui) = ui {
            command.env("SAZARE_UI_DIR", ui);
        }
        let out = command.output().unwrap();
        (out.status.code(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    };
    let (code, said) = check(&authorization(true), None);
    assert_eq!(code, Some(0), "{said}");
    for (scope, why) in [("patient/Observation.rs?date=2024", "not a token parameter"), ("patient/Observation.rs?category=a,b", "one plain value")] {
        let yaml = authorization(true).replace("[\"patient/*.rs\"]", &format!("[\"patient/*.rs\", \"{scope}\"]"));
        let (code, said) = check(&yaml, None);
        assert!(code == Some(1) && said.contains(scope) && said.contains("would grant nothing") && said.contains(why), "{scope}: {code:?} {said}");
    }
    let (code, said) = check(&authorization(true).replace("[\"patient/*.rs\"]", "[\"patient/Observation.rs?category=laboratory\"]"), None);
    assert_eq!(code, Some(0), "{said}");
}
