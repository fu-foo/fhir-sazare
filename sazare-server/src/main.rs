//! fhir-sazare - Lightweight FHIR Server entry point

use sazare_core::{
    profile_loader::ProfileLoader,
    validation::{DefaultProfileMode, ProfileRegistry, TerminologyRegistry},
    CompartmentDef, SearchParamRegistry,
};
use sazare_store::{AuditLog, SearchIndex, SqliteStore};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use sazare_server::{apps, build_router, config::{RebuildMode, ServerConfig}, index_generation, AppState};

mod instance;

const USAGE: &str = "\
sazare-server — a lightweight FHIR R4 server

Usage: sazare-server <command> [options]

Commands:
  start     Start the server in the background and return once it is up
  stop      Stop the background server (waits for in-flight writes)
  restart   Stop it (when running) and start it again, e.g. after changing the configuration
  status    Show whether the server is running, its URL and pid
  run       Run in the foreground (for Docker, systemd, launchd, brew services)
  logs      Print the background server's log (-f to follow, -n <lines>)
  backup    Write a consistent copy of the databases: backup <dir>
  check     List stored resources that don't meet the checks writes make (R4, profiles)
            (they read as before; an update of one is refused until it is fixed)
  auth      Credentials for config.yaml:
              auth hash-password [user]   prompt for a password (12+ characters), print password_hash
              auth new-api-key [name]     generate a key, print it and its key_sha256
              auth hash-key [name]        read a key (stdin or prompt), print its key_sha256
  version   Print the version
  help      Show this help

Options (start, restart, run):
  --config <file>   Configuration file (default: ./config.yaml when present)
  --port <n>        Port to listen on (default 8080; also $SAZARE_PORT, server.port)
  --demo            Load the sample dataset
  --open            Open the dashboard in a browser

Configuration: --config, else $SAZARE_CONFIG, else ./config.yaml, else the user
configuration file (~/.config/sazare/config.yaml; ~/Library/Application Support/
sazare/config.yaml on macOS; %APPDATA%\\sazare\\config.yaml on Windows). Relative paths
in it are relative to the file. Unknown keys are an error.

One server runs per data directory. stop, status, logs and backup find it through
the same configuration.
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (command, rest) = match args.split_first() {
        Some((c, rest)) => (c.as_str(), rest.to_vec()),
        None => {
            eprint!("{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = check_args(command, &rest) {
        eprintln!("{e}\n");
        eprint!("{USAGE}");
        std::process::exit(2);
    }
    let code = match command {
        "run" => {
            init_tracing();
            let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
            runtime.block_on(serve(rest));
            0
        }
        "start" => start_command(rest),
        // Stop (when running) and start with these options: the step after
        // changing the configuration.
        "restart" => match instance::stop(&load_config(&rest)) {
            0 => start_command(rest),
            failed => failed,
        },
        "stop" => instance::stop(&load_config(&rest)),
        "logs" => instance::logs(&load_config(&rest), &rest),
        "auth" => auth_command(&rest),
        "status" => instance::status(&load_config(&rest)),
        "backup" => {
            let dir = rest.iter().enumerate().find(|(i, a)| {
                !a.starts_with("--") && (*i == 0 || rest[i - 1] != "--config")
            });
            let Some((_, dir)) = dir else {
                eprintln!("Usage: sazare-server backup <dir> [--config <file>]");
                std::process::exit(2);
            };
            run_backup(&load_config(&rest), std::path::Path::new(dir))
        }
        "check" => run_check(&load_config(&rest)),
        "version" | "--version" | "-V" => {
            println!("sazare-server {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            0
        }
        other => {
            eprintln!("Unknown command `{other}`.\n");
            if other.starts_with("--") {
                eprintln!("Options go after a command, e.g. `sazare-server start {other}`.\n");
            }
            eprint!("{USAGE}");
            2
        }
    };
    std::process::exit(code);
}

/// The log filter, set from `log.level` once the configuration is read
/// (logging starts before that).
static LOG_FILTER: std::sync::OnceLock<
    tracing_subscriber::reload::Handle<tracing_subscriber::EnvFilter, tracing_subscriber::Registry>,
> = std::sync::OnceLock::new();

/// Apply the configuration's `log.level` (`RUST_LOG`, when set, wins).
fn apply_log_level(level: &str) {
    if std::env::var_os("RUST_LOG").is_some_and(|v| !v.is_empty()) {
        return;
    }
    let Some(handle) = LOG_FILTER.get() else { return };
    match tracing_subscriber::EnvFilter::try_new(level) {
        Ok(filter) => {
            let _ = handle.reload(filter);
        }
        Err(e) => tracing::warn!("log.level '{level}' is not a level (trace, debug, info, warn, error): {e}; using info"),
    }
}

fn init_tracing() {
    use std::io::IsTerminal;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let (filter, handle) = tracing_subscriber::reload::Layer::new(filter);
    let _ = LOG_FILTER.set(handle);
    // A panic's message goes to the log (with where it happened): stderr may
    // point at a log file since turned over, or nowhere a service keeps.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("panic: {info}");
        if std::io::stderr().is_terminal() {
            default_hook(info);
        }
    }));
    // A log file the server writes itself, turning it over: set by `start`,
    // or by a service manager that keeps stdout (launchd, Homebrew). `~/` is
    // the home directory (launchd doesn't expand it).
    let log_file = sazare_server::config::log_file_path().and_then(|path| {
        match instance::RotatingLog::open(&path) {
            Ok(log) => Some(log),
            Err(e) => {
                eprintln!("Cannot open the log file {}: {e}; logging to stdout", path.display());
                None
            }
        }
    });
    match log_file {
        Some(log) => tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(log))
            .init(),
        // Colors only on a terminal.
        None => tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer().with_ansi(std::io::stdout().is_terminal()))
            .init(),
    }
}

/// `auth hash-password [user]` / `auth new-api-key [name]`: print the lines to
/// put in config.yaml. Nothing is written; the file keeps its comments.
fn auth_command(args: &[String]) -> i32 {
    use sazare_server::auth::credentials;
    match args.first().map(String::as_str) {
        Some("hash-password") => {
            let user = args.get(1).cloned().unwrap_or_else(|| "admin".into());
            // The rule is said before the password is typed, and a short or
            // mistyped one is asked again (3 tries) — not after both entries,
            // ending the command.
            const MIN: usize = 12;
            let password = if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                let mut chosen = None;
                for _ in 0..3 {
                    let a = rpassword::prompt_password(format!("Password for {user} (at least {MIN} characters): "))
                        .unwrap_or_default();
                    let n = a.chars().count();
                    if n < MIN {
                        eprintln!("That is {n} characters; use at least {MIN}.");
                        continue;
                    }
                    let b = rpassword::prompt_password("Again: ").unwrap_or_default();
                    if a != b {
                        eprintln!("The two entries differ; once more.");
                        continue;
                    }
                    chosen = Some(a);
                    break;
                }
                let Some(p) = chosen else {
                    eprintln!("No password set.");
                    return 1;
                };
                p
            } else {
                // Piped: the first line of stdin.
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                line.trim_end_matches(['\r', '\n']).to_string()
            };
            if password.chars().count() < MIN {
                eprintln!("Use at least {MIN} characters.");
                return 1;
            }
            let hash = match credentials::hash_password(&password) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("Hashing failed: {e}");
                    return 1;
                }
            };
            // JSON strings are valid YAML scalars: quoting survives any name.
            let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
            eprintln!("Configuration — under `auth:` in config.yaml:");
            println!("  basic_auth:");
            println!("    - username: {}", q(&user));
            println!("      password_hash: {}", q(&hash));
            eprintln!();
            eprintln!("Then restart the server (sazare-server restart).");
            0
        }
        Some("new-api-key") => {
            let name = args.get(1).cloned().unwrap_or_else(|| "client".into());
            let key = credentials::new_api_key();
            // The key alone on its line (nothing to trim off when copied);
            // stdout has only the configuration lines, for scripts.
            eprintln!("API key for {name} (shown once — give it to the client, it is not stored):");
            eprintln!("{key}");
            eprintln!();
            eprintln!("Configuration (its hash, not the key) — under `auth:` in config.yaml:");
            let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
            println!("  api_keys:");
            println!("    - name: {}", q(&name));
            println!("      key_sha256: {}", q(&credentials::sha256_hex(&key)));
            eprintln!();
            eprintln!("Then restart the server (sazare-server restart). Clients send");
            eprintln!("the key as `Authorization: Bearer <key>`.");
            0
        }
        Some("hash-key") => {
            // An existing key, to keep it: read from stdin (the first line, or
            // asked for when typed), never from the command line (it would stay
            // in the shell's history).
            let name = args.get(1).cloned().unwrap_or_else(|| "client".into());
            let key = if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                rpassword::prompt_password(format!("API key for {name}: ")).unwrap_or_default()
            } else {
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                line.trim_end_matches(['\r', '\n']).to_string()
            };
            if key.is_empty() {
                eprintln!("No key read.");
                return 1;
            }
            // A key travels in a header, and a header's value loses the spaces
            // around it: a key with them would hash here and never match there.
            // A header's value is read as visible ASCII (with spaces and tabs
            // inside): a key with any other character can't be sent at all.
            if !key.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
                eprintln!("The key has a character an HTTP header can't carry (only printable ASCII, 0x20-0x7E, can be sent). Use a key without it.");
                return 1;
            }
            if key.trim() != key {
                eprintln!("The key has spaces or tabs at its start or end; an HTTP header drops them, so it would never match. Use the key without them.");
                return 1;
            }
            eprintln!("Configuration (its hash, not the key) — under `auth:` in config.yaml:");
            let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
            println!("  api_keys:");
            println!("    - name: {}", q(&name));
            println!("      key_sha256: {}", q(&credentials::sha256_hex(&key)));
            0
        }
        _ => {
            eprintln!("Usage: sazare-server auth hash-password [user] | auth new-api-key [name] | auth hash-key [name]");
            2
        }
    }
}

/// `start`: in the background, returning once the server is up.
fn start_command(rest: Vec<String>) -> i32 {
    let config = load_config(&rest);
    let open = rest.iter().any(|a| a == "--open");
    let forwarded: Vec<String> = rest.into_iter().filter(|a| a != "--open").collect();
    for note in &config.notes {
        eprintln!("warning: {note}");
    }
    instance::start(&config, &forwarded, open)
}

/// The options `command` takes, and whether each takes a value.
fn command_options(command: &str) -> &'static [(&'static str, bool)] {
    match command {
        "start" | "restart" | "run" => &[("--config", true), ("--port", true), ("--demo", false), ("--open", false)],
        "stop" | "status" => &[("--config", true)],
        "logs" => &[("--config", true), ("-f", false), ("--follow", false), ("-n", true)],
        "backup" => &[("--config", true)],
        "check" => &[("--config", true)],
        _ => &[],
    }
}

/// Every argument is an option of the command (or `backup`'s directory):
/// `start demo` used to start without the demo data, silently.
fn check_args(command: &str, args: &[String]) -> Result<(), String> {
    let options = command_options(command);
    if options.is_empty() {
        return Ok(()); // auth, help, version: their own arguments
    }
    let mut positional = 0;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let name = arg.split_once('=').map_or(arg.as_str(), |(n, _)| n);
        match options.iter().find(|(o, _)| *o == name) {
            Some((_, takes_value)) => {
                if *takes_value && !arg.contains('=') {
                    if args.get(i + 1).is_none_or(|v| v.starts_with('-')) {
                        return Err(format!("`{name}` needs a value"));
                    }
                    i += 1;
                }
            }
            None if command == "backup" && !arg.starts_with('-') && positional == 0 => positional += 1,
            None => {
                // `demo` for `--demo`, `--demmo` for `--demo`: the nearest name.
                let bare = name.trim_start_matches('-');
                let hint = options
                    .iter()
                    .map(|(o, _)| (edit_distance(o.trim_start_matches('-'), bare), *o))
                    .filter(|(d, _)| *d <= 2)
                    .min()
                    .map(|(_, o)| format!(" Did you mean `{o}`?"))
                    .unwrap_or_default();
                return Err(format!("`{arg}` is not an option of `{command}`.{hint}"));
            }
        }
        i += 1;
    }
    Ok(())
}

/// Levenshtein distance (short option names only).
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for j in 0..b.len() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != b[j])).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// The configuration to run with (see `ServerConfig::load`): `--config <path>`
/// / `--config=<path>`, `SAZARE_CONFIG`, `./config.yaml`, the user's file.
fn load_config(args: &[String]) -> ServerConfig {
    let explicit_config = args.iter().enumerate().find_map(|(i, a)| {
        a.strip_prefix("--config=")
            .map(str::to_string)
            .or_else(|| (a == "--config").then(|| args.get(i + 1).cloned()).flatten())
    });
    if args.iter().any(|a| a == "--config") && explicit_config.is_none() {
        eprintln!("--config requires a path");
        std::process::exit(2);
    }
    // A configuration that doesn't load stops here: running on defaults
    // instead (port, data_dir, auth off) would be a surprise.
    let mut config = ServerConfig::load(explicit_config.as_deref()).unwrap_or_else(|e| {
        eprintln!("Invalid configuration: {e}");
        std::process::exit(1);
    });
    // `--port <n>` / `--port=<n>` over the file and $SAZARE_PORT.
    let port = args.iter().enumerate().find_map(|(i, a)| {
        a.strip_prefix("--port=").map(str::to_string).or_else(|| (a == "--port").then(|| args.get(i + 1).cloned()).flatten())
    });
    if let Some(p) = port {
        match p.parse::<u16>() {
            Ok(n) if n > 0 => config.server.port = n,
            _ => {
                eprintln!("--port {p}: expected a port number from 1 to 65535");
                std::process::exit(2);
            }
        }
    }
    config
}

/// What to tell someone whose port is taken: which, and how to choose another.
pub(crate) fn port_in_use_message(host: &str, port: u16) -> String {
    let other = if port == 8090 { 8091 } else { 8090 };
    format!(
        "Port {port} on {host} is already in use by another program. Start on another port: \
         `sazare-server start --port {other}` (or SAZARE_PORT={other}, or server.port in the configuration)."
    )
}

/// `run`: the server in the foreground.
async fn serve(args: Vec<String>) {

    let want_demo = args.iter().any(|a| a == "--demo");
    let want_open = args.iter().any(|a| a == "--open");
    let config = load_config(&args);
    apply_log_level(&config.log.level);

    // One server per data directory: a second one on the same databases would
    // break the single-writer assumptions. Taken before anything is opened.
    let paths = instance::Paths::new(&config);
    let _instance_lock = match instance::try_lock(&paths.lock) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            eprintln!(
                "Another sazare server is already running on {} (see `sazare-server status`).",
                config.storage.data_dir.display()
            );
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("Cannot lock {}: {e}", paths.lock.display());
            std::process::exit(1);
        }
    };
    // Run info left by a server that crashed names a pid and control port that
    // aren't this server's: drop it now, so `stop` during startup can't act on
    // them (it reports "still starting" until this server publishes its own).
    let _ = std::fs::remove_file(&paths.run);
    tracing::info!("Starting fhir-sazare server...");
    tracing::info!(
        "Config: {}",
        config.source.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none (defaults)".into())
    );
    tracing::info!("Data:   {}", config.storage.data_dir.display());
    tracing::info!("IG:     {} (profiles/, searchparameters/, terminology/)", config.ig_dir().display());
    for note in &config.notes {
        tracing::warn!("{note}");
    }

    // Create data directory
    if let Err(e) = sazare_server::create_private_dir(&config.storage.data_dir) {
        tracing::error!("Failed to create data directory: {}", e);
        std::process::exit(1);
    }

    // Initialize stores
    let store = SqliteStore::open(config.resources_db_path()).unwrap_or_else(|e| {
        tracing::error!("Failed to open resource store: {}", e);
        std::process::exit(1);
    });

    // The newest complete index generation (unfinished ones are removed: a
    // build that didn't finish restarts below).
    let index_path = index_generation::current(&config.search_index_db_path(), true);
    let index = SearchIndex::open(&index_path).unwrap_or_else(|e| {
        tracing::error!("Failed to open search index: {}", e);
        std::process::exit(1);
    });

    let audit_log = AuditLog::open(config.audit_db_path()).unwrap_or_else(|e| {
        tracing::error!("Failed to open audit log: {}", e);
        std::process::exit(1);
    });

    let (profile_registry, terminology_registry) = validation_registries(&config).unwrap_or_else(|e| {
        tracing::error!("{}", e);
        std::process::exit(1);
    });

    // Load custom search parameters from searchparameters/ if it exists. Each is
    // a FHIR SearchParameter resource whose `expression` is compiled by the
    // bounded FHIRPath evaluator; ones outside the supported subset are rejected
    // loudly here rather than producing wrong results later. This is how JP Core
    // (or any IG) search params are supplied now — drop them in alongside the
    // matching profiles in profiles/.
    let search_param_registry = loaded_search_parameters(&config);

    // Auto-reindex if the search index is empty (fresh deploy, or after an index wipe
    // following a schema change like added common params _id/_profile/_tag/etc.)
    // Also rebuild once when the full-text table is empty but the index
    // isn't — an index built before `_text`/`_content` existed.
    // Existence checks only: counting the rows of a large index takes minutes.
    let text_missing = index.has_text().map(|has| !has).unwrap_or(false);
    // Rebuild too when the search parameter definitions changed since the
    // index was built (new built-ins after an upgrade, an edited
    // searchparameters/ directory) — otherwise existing data stays invisible
    // to the new parameters until someone runs $reindex.
    let fingerprint = sazare_server::handlers::reindex::index_fingerprint(&search_param_registry);
    let params_changed = index
        .get_meta(sazare_server::handlers::reindex::FINGERPRINT_KEY)
        .ok()
        .flatten()
        .is_none_or(|stored| stored != fingerprint);
    // Whether the index must be rebuilt, and why. The rebuild itself runs once
    // the server is up (index.rebuild: background), before it (blocking), or
    // on POST /$reindex (manual).
    // A v1 index (sazare 0.15 and before) is always replaced, even with no
    // resources: it keeps serving searches until the v2 index takes over.
    let v1 = index.is_v1();
    let rebuild_reason: Option<&'static str> = match index.is_empty() {
        Ok(empty) if empty || text_missing || params_changed || v1 => {
            // An existence check, not a full load of every resource.
            if v1 {
                Some("the index is in the v1 format")
            } else if store.has_any().unwrap_or(false) {
                Some(if empty {
                    "the index is empty"
                } else if text_missing {
                    "the index has no full text yet"
                } else {
                    "the search parameters or the index format changed"
                })
            } else {
                let _ = index.set_meta(sazare_server::handlers::reindex::FINGERPRINT_KEY, &fingerprint);
                None
            }
        }
        Ok(_) => {
            tracing::info!("Search index is up to date");
            None
        }
        Err(e) => {
            tracing::warn!("Failed to inspect the search index: {}", e);
            None
        }
    };

    let bind_addr = format!("{}:{}", config.server.host, config.server.port);
    let loopback = matches!(config.server.host.as_str(), "127.0.0.1" | "localhost" | "::1");
    if !config.auth.enabled && !loopback {
        tracing::warn!(
            "Listening on {} with authentication DISABLED: anyone who can reach this \
             address can read and change all data. Set auth.enabled: true, or bind \
             to 127.0.0.1 (server.host / SAZARE_HOST).",
            bind_addr
        );
    }

    let app_names = apps::discover_app_names(&config);

    // Read-only index connections for searches (after any startup rebuild, so
    // they open the finished index).
    let readers = std::thread::available_parallelism().map(|n| n.get().clamp(2, 8)).unwrap_or(4);
    let index_readers = sazare_store::IndexReaders::open(&index_path, readers)
        .unwrap_or_else(|e| {
            tracing::warn!("Search index readers unavailable ({e}); searches share the writer connection");
            sazare_store::IndexReaders::none()
        });
    // The authorization server's grants (authz.sqlite), when it is on: a
    // file that can't be opened or is of another version stops the start,
    // as the store's would.
    let authorization = match sazare_server::authorization::Authorization::open(&config) {
        Ok(authorization) => authorization,
        Err(e) => {
            eprintln!("Cannot open the authorization server's grants: {e}");
            std::process::exit(1);
        }
    };
    // An app's scope whose query the API doesn't evaluate, with the search
    // parameters loaded: nothing could be done with it, so the start says so
    // and stops, as it does for the rest of what an app is registered with.
    if let Some(settings) = sazare_server::authorization::settings(&config) {
        let problems = sazare_server::authorization::scopes_that_grant_nothing(settings, &search_param_registry);
        if !problems.is_empty() {
            for problem in &problems {
                eprintln!("Configuration error: {problem}");
            }
            std::process::exit(1);
        }
    }
    // A user of the login page whose FHIR resource isn't in the store:
    // said, not refused (the resource may be loaded after the start).
    if let Some(settings) = sazare_server::authorization::settings(&config) {
        let exists = |kind: &str, id: &str| store.get(kind, id).ok().flatten().is_some();
        for note in sazare_server::authorization::users_not_in_the_store(settings, &exists) {
            tracing::warn!("{note}");
        }
    }
    let state = Arc::new(AppState {
        store,
        index: Mutex::new(index),
        index_readers: sazare_server::Readers::new(index_readers),
        index_file: std::sync::RwLock::new(index_path.clone()),
        write_gate: Default::default(),
        detached: Default::default(),
        rebuild: Default::default(),
        audit: Arc::new(Mutex::new(audit_log)),
        config: config.clone(),
        profile_registry,
        terminology_registry,
        search_param_registry,
        compartment_def: CompartmentDef::patient_compartment(),
        jwk_cache: tokio::sync::RwLock::new(sazare_server::auth::JwkCache::new()),
        app_names,
        ws_registry: Arc::new(sazare_server::websocket::WsRegistry::new()),
        webhook: Arc::new(sazare_server::webhook::WebhookManager::new(
            config.webhook.clone(),
        )),
        export_jobs: Arc::new(sazare_server::bulk_export::ExportJobs::in_dir(config.storage.data_dir.join("exports"))),
        seen_jti: sazare_server::smart::SeenAssertions::starting_now(),
        authorization,
        resource_locks: Default::default(),
        unindexed: Default::default(),
    });

    // Put back what a crash cut in two between the store and the index,
    // before anything reads or writes; then keep recording where they match.
    if let Err(e) = sazare_server::consistency::catch_up(&state).await {
        tracing::error!("Search index: catching up with the store failed: {e} (POST /$reindex rebuilds it)");
    }
    sazare_server::consistency::spawn_marker(state.clone());
    if let Some(days) = config.audit.retention_days {
        spawn_audit_retention(state.clone(), days);
    }

    // `--demo`: load the curated sample dataset so a fresh run has something to
    // explore immediately.
    if want_demo {
        match sazare_server::demo::load_demo_into(&state).await {
            Ok((n, errors)) => {
                tracing::info!("Demo data: {} sample resources loaded", n);
                for e in errors {
                    tracing::warn!("Demo data: {}", e);
                }
            }
            Err(e) => tracing::warn!("Demo data failed to load: {}", e),
        }
    }

    // `SAZARE_SEED_ON_EMPTY=<file>`: on a fresh (empty) store, load an external
    // dataset (Bundle or array) so `docker run` / a bare binary comes up already
    // populated, without baking the data into the binary.
    if let Ok(seed_path) = std::env::var("SAZARE_SEED_ON_EMPTY") {
        match sazare_server::demo::seed_from_file_if_empty(&state, &seed_path).await {
            Ok(Some((n, errors))) => {
                tracing::info!("Seed-on-empty: loaded {} resources from {}", n, seed_path);
                for e in errors {
                    tracing::warn!("Seed-on-empty: {}", e);
                }
            }
            Ok(None) => tracing::info!("Seed-on-empty: store not empty, skipping {}", seed_path),
            Err(e) => tracing::warn!("Seed-on-empty from {} failed: {}", seed_path, e),
        }
    }

    tracing::info!(
        "Auth: {}",
        if config.auth.enabled {
            "enabled"
        } else {
            "disabled"
        }
    );

    if state.app_names.is_empty() {
        tracing::info!("Apps: none (set apps.dir to serve static apps under /apps/)");
    } else {
        tracing::info!(
            "Apps: {} → /apps/{}/",
            state.app_names.len(),
            state.app_names.join("/, /apps/")
        );
    }

    if let Some(reason) = rebuild_reason {
        match config.index.rebuild {
            RebuildMode::Background => {
                tracing::warn!(
                    "Search index needs rebuilding ({reason}); serving from the current index while a new \
                     one is built in the background — searches may be incomplete until it is done \
                     (progress: GET /health)"
                );
                let st = state.clone();
                tokio::spawn(async move {
                    let _ = index_generation::rebuild(st, reason).await;
                });
            }
            RebuildMode::Blocking => {
                tracing::info!("Search index needs rebuilding ({reason}); rebuilding before serving");
                if let Err(e) = index_generation::rebuild(state.clone(), reason).await {
                    tracing::error!("Index rebuild failed: {e}");
                }
            }
            RebuildMode::Manual => tracing::warn!(
                "Search index needs rebuilding ({reason}); index.rebuild is manual — run POST /$reindex"
            ),
        }
    }

    // Build router
    let rebuild = state.clone();
    let state_for_stop = state.clone();
    let app = build_router(state);

    // Bind TCP listener
    let listener = match tokio::net::TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            tracing::error!("{}", port_in_use_message(&config.server.host, config.server.port));
            std::process::exit(1);
        }
        Err(e) => {
            tracing::error!("Failed to bind to {}: {}", bind_addr, e);
            std::process::exit(1);
        }
    };

    // The URL clients on this machine use: a loopback host (0.0.0.0 isn't a
    // connectable address) and the right scheme.
    let local_url = {
        let scheme = if config.server.tls.is_some() { "https" } else { "http" };
        let host = if config.server.host == "0.0.0.0" || config.server.host.is_empty() {
            "127.0.0.1".to_string()
        } else {
            config.server.host.clone()
        };
        format!("{scheme}://{host}:{}", config.server.port)
    };

    // Control port for `sazare-server stop`, and the run info `start`, `stop`
    // and `status` read. Published only now that the port is bound.
    let stop_requested = Arc::new(tokio::sync::Notify::new());
    let token = instance::new_token();
    let control = match instance::serve_control(token.clone(), stop_requested.clone()).await {
        Ok(addr) => addr,
        Err(e) => {
            tracing::error!("Failed to open the control port: {e}");
            std::process::exit(1);
        }
    };
    let _run_info = instance::publish_run_info(
        &paths,
        &instance::RunInfo {
            pid: std::process::id(),
            url: local_url.clone(),
            control: control.to_string(),
            token,
            version: env!("CARGO_PKG_VERSION").to_string(),
            started: chrono::Utc::now().to_rfc3339(),
        },
    )
    .unwrap_or_else(|e| {
        tracing::error!("Cannot write {}: {e}", paths.run.display());
        std::process::exit(1);
    });

    // `--open`: launch the dashboard in the user's browser.
    if want_open {
        open_browser(&local_url);
    }

    // Start server (HTTPS or HTTP). On a stop, requests in flight get
    // `STOP_GRACE` to finish (a large synchronous `$export` could otherwise
    // hold the process indefinitely); then the server stops without them.
    let (stopping_tx, stopping) = tokio::sync::watch::channel(false);
    let shutdown = {
        let stop_requested = stop_requested.clone();
        async move {
            shutdown_signal(stop_requested).await;
            let _ = stopping_tx.send(true);
        }
    };
    let mut grace = Box::pin({
        let mut stopping = stopping.clone();
        async move {
            let _ = stopping.wait_for(|s| *s).await;
            tokio::time::sleep(STOP_GRACE).await;
        }
    });
    let mut graced_out = false;
    if let Some(ref tls_config) = config.server.tls {
        let acceptor = sazare_server::tls::load_tls_acceptor(
            &tls_config.cert_file,
            &tls_config.key_file,
        )
        .unwrap_or_else(|e| {
            tracing::error!("Failed to load TLS config: {}", e);
            std::process::exit(1);
        });

        tracing::info!("Listening on https://{}", bind_addr);

        let tls_listener = sazare_server::tls::TlsListener::new(listener, acceptor);
        let app = app
            .layer(axum::middleware::from_fn(sazare_server::tls::mark_https))
            .layer(axum::middleware::from_fn(
                sazare_server::tls::propagate_connect_info,
            ));
        let server = axum::serve(
            tls_listener,
            app.into_make_service_with_connect_info::<sazare_server::tls::TlsConnectInfo>(),
        )
        .with_graceful_shutdown(shutdown);
        tokio::select! {
            r = server => r.unwrap_or_else(|e| tracing::error!("Server error: {}", e)),
            _ = &mut grace => {
                graced_out = true;
                tracing::warn!("Requests still running {} s after the stop: stopping without them", STOP_GRACE.as_secs());
            }
        }
    } else {
        tracing::info!("Listening on http://{}", bind_addr);

        let server = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown);
        tokio::select! {
            r = server => r.unwrap_or_else(|e| tracing::error!("Server error: {}", e)),
            _ = &mut grace => {
                graced_out = true;
                tracing::warn!("Requests still running {} s after the stop: stopping without them", STOP_GRACE.as_secs());
            }
        }
    }

    // Writes whose clients left run apart from the connections `serve` waited
    // for: they get the rest of the same grace. Then a long one (`$import`) is
    // asked to stop at its next batch's end, and logs how far it got.
    if !graced_out {
        tokio::select! {
            _ = state_for_stop.detached.idle() => {}
            _ = &mut grace => {}
        }
    }
    let mut cut_short = 0;
    if state_for_stop.detached.running() > 0 {
        state_for_stop.detached.stop();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), state_for_stop.detached.idle()).await;
        cut_short = state_for_stop.detached.running();
        if cut_short > 0 {
            tracing::warn!(
                "{cut_short} writes whose clients had left still running after the stop's grace: stopping without them \
                 (the next start indexes again what they stored)"
            );
        }
    }

    // A background index build would otherwise keep the process alive until
    // it is done (an hour at 10M resources): stop it at its next page, and
    // wait for it to clean up (delete the partial index, log) while the
    // runtime still runs it.
    rebuild.rebuild.cancel();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while rebuild.rebuild.is_running() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // Stopped cleanly: the next start has nothing to catch up on.
    if let Err(e) = sazare_server::consistency::mark(&rebuild).await {
        tracing::warn!("Search index: recording the point it matches the store failed: {e}");
    }
    if cut_short == 0 {
        tracing::info!("Server shut down gracefully");
    }
}

/// Best-effort: open `url` in the platform's default browser. Failures are
/// non-fatal (the user can always open the URL printed in the log).
pub(crate) fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let cmd = ("open", vec![url]);
    #[cfg(target_os = "windows")]
    let cmd = ("cmd", vec!["/C", "start", url]);
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let cmd = ("xdg-open", vec![url]);

    match std::process::Command::new(cmd.0).args(&cmd.1).spawn() {
        Ok(_) => tracing::info!("Opening {} in your browser…", url),
        Err(e) => tracing::warn!("Couldn't open a browser ({}). Open {} manually.", e, url),
    }
}

/// Graceful shutdown signal handler
/// `audit.retention_days`: at startup and every hour, delete the audit
/// entries older than that, 10,000 at a time (the audit log is free for the
/// requests' entries in between).
fn spawn_audit_retention(state: Arc<AppState>, days: u32) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            every.tick().await;
            let mut total = 0;
            loop {
                let n = match state.audit.lock().await.prune_older_than(days, 10_000) {
                    Ok(n) => n,
                    Err(e) => {
                        tracing::warn!("Audit log: deleting entries older than {days} days failed: {e}");
                        break;
                    }
                };
                total += n;
                if n < 10_000 {
                    break;
                }
                tokio::task::yield_now().await;
            }
            if total > 0 {
                tracing::info!("Audit log: {total} entries older than {days} days deleted (audit.retention_days)");
            }
        }
    });
}

/// How long requests in flight may run on after a stop.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

async fn shutdown_signal(stop_requested: Arc<tokio::sync::Notify>) {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("Failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("Failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => tracing::info!("Received Ctrl+C, shutting down..."),
        _ = terminate => tracing::info!("Received SIGTERM, shutting down..."),
        _ = stop_requested.notified() => tracing::info!("Shutting down..."),
    }
}

/// Back up the databases that hold data — resources and audit, and the
/// authorization server's grants and its signing key where it has been on —
/// into `dir`
/// (created if missing; existing backup files are never overwritten). The
/// search index is left out: derived, rebuilt from the resources on restore
/// (6 GB at 10M resources). Returns the process exit code.
fn run_backup(config: &ServerConfig, dir: &std::path::Path) -> i32 {
    // Apps are served without credentials: a backup written into one would be
    // served to anyone. (Judged as the directory will be, by identity.)
    let dir = &std::env::current_dir().map(|c| c.join(dir)).unwrap_or_else(|_| dir.to_path_buf());
    // An apps.dir that doesn't exist can't be compared by identity, and a
    // backup could create it (in other letters, where case is ignored) with
    // the copy in an app served at the next start: refused until it exists.
    if let Some(apps) = &config.apps.dir
        && !apps.is_dir()
    {
        eprintln!(
            "Refusing to back up: apps.dir ({}) is set but doesn't exist, so where it will be can't be told apart from {}. Create it, or remove apps.dir.",
            apps.display(),
            dir.display()
        );
        return 1;
    }
    if let Some(apps) = &config.apps.dir
        && sazare_server::config::is_within(dir, apps)
    {
        eprintln!(
            "Refusing to back up into {}: it is under apps.dir ({}), served without credentials. Choose a directory outside it.",
            dir.display(),
            apps.display()
        );
        return 1;
    }
    if let Err(e) = sazare_server::create_private_dir(dir) {
        eprintln!("Cannot create backup directory {}: {e}", dir.display());
        return 1;
    }
    let mut dbs = vec![config.resources_db_path(), config.audit_db_path()];
    // The grants and refresh tokens, where the authorization server has
    // been on: without them a restored server refuses every refresh token.
    if config.authz_db_path().exists() {
        dbs.push(config.authz_db_path());
    }
    for src in &dbs {
        let Some(name) = src.file_name() else { continue };
        let dest = dir.join(name);
        if !src.exists() {
            eprintln!("skip {} (not found)", src.display());
            continue;
        }
        if dest.exists() {
            eprintln!("Refusing to overwrite existing {}", dest.display());
            return 1;
        }
        match sazare_store::backup_database(src, &dest) {
            Ok(()) => println!("{} -> {}", src.display(), dest.display()),
            Err(e) => {
                eprintln!("Backup of {} failed: {e}", src.display());
                return 1;
            }
        }
    }
    // The key id_tokens are signed with, where the authorization server has
    // been on: with it a restored server signs with the key apps already
    // have. It is a secret: the copy is for its owner alone, as the key is.
    let key = config.authz_key_path();
    if key.exists()
        && let Some(name) = key.file_name()
    {
        let dest = dir.join(name);
        if dest.exists() {
            eprintln!("Refusing to overwrite existing {}", dest.display());
            return 1;
        }
        let copied = std::fs::read(&key).and_then(|bytes| {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            use std::io::Write;
            let mut file = options.open(&dest)?;
            file.write_all(&bytes)?;
            file.sync_all()
        });
        match copied {
            Ok(()) => println!("{} -> {}", key.display(), dest.display()),
            Err(e) => {
                eprintln!("Backup of {} failed: {e}", key.display());
                return 1;
            }
        }
    }
    0
}

/// What writes are validated with: the built-in US Core profiles, the IG's
/// profiles and terminology (`ig_dir`), and the default profiles. The server
/// and `check` both load it here, so `check` lists what a write refuses.
fn validation_registries(config: &ServerConfig) -> Result<(ProfileRegistry, TerminologyRegistry), String> {
    // Load profiles
    let mut profile_registry = ProfileRegistry::new();
    let us_core_profiles = ProfileLoader::get_embedded_us_core_profiles();
    profile_registry.load_profiles(us_core_profiles);

    // Load custom profiles from profiles/ directory if it exists (this is how
    // JP Core or any other IG is supplied now — drop the package's profiles in).
    // Validation against US Core remains the only built-in conformance claim.
    match ProfileLoader::load_from_directory(config.ig_dir().join("profiles")) {
        Ok(custom_profiles) if !custom_profiles.is_empty() => {
            tracing::info!("Loading {} custom profiles", custom_profiles.len());
            profile_registry.load_profiles(custom_profiles);
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!("Failed to load custom profiles: {}", e);
        }
    }

    // Default profiles: validate resources that declare no meta.profile
    // against a configured profile (e.g. JP Core's JP_Patient). A profile that
    // isn't loaded is a configuration error — fail loudly rather than silently
    // skipping the validation the operator asked for.
    let mode = match config.validation.default_profile_mode {
        sazare_server::config::DefaultProfileModeSetting::Enforce => DefaultProfileMode::Enforce,
        sazare_server::config::DefaultProfileModeSetting::Warn => DefaultProfileMode::Warn,
    };
    for (resource_type, url) in &config.validation.default_profiles {
        if let Err(e) = profile_registry.set_default_profile(resource_type, url, mode) {
            return Err(format!("Invalid validation.default_profiles: {e}"));
        }
        tracing::info!("Default profile for {}: {} ({:?})", resource_type, url, mode);
    }

    // Load IG terminology from terminology/ if it exists (CodeSystems and
    // ValueSets, e.g. JP Core's package plus jpfhir-terminology). Only fully
    // resolvable ValueSets are registered; bindings to the rest stay unchecked.
    let mut terminology_registry = TerminologyRegistry::new();
    match ProfileLoader::load_terminology_directory(config.ig_dir().join("terminology"), &mut terminology_registry) {
        Ok(Some(s)) => tracing::info!(
            "Terminology: {} code systems, {} value sets loaded ({} value sets not fully resolvable, left unchecked)",
            s.code_systems,
            s.value_sets,
            s.value_sets_skipped
        ),
        Ok(None) => {}
        Err(e) => tracing::warn!("Failed to load terminology: {}", e),
    }

    Ok((profile_registry, terminology_registry))
}

/// `check`: every stored resource against what a write is validated with —
/// the R4 rules (elements, types, required elements, primitive formats,
/// choices, empty values, required bindings) and its declared or default
/// profile — and conditional references stored unresolved. Read-only,
/// safe while the server runs, and before an upgrade (no migration). Exit 1
/// when any doesn't fit.
/// The search parameters a server with this configuration has: R4's and US
/// Core's, and the ones in the IG directory (one that can't be registered
/// is said and left out).
fn loaded_search_parameters(config: &ServerConfig) -> SearchParamRegistry {
    let mut search_param_registry = SearchParamRegistry::new();
    match ProfileLoader::load_resources_from_directory(config.ig_dir().join("searchparameters"), "SearchParameter") {
        Ok(sps) => {
            for sp in &sps {
                match search_param_registry.register_search_parameter(sp) {
                    Ok(()) => {}
                    Err(e) => tracing::warn!("Skipping custom search parameter: {}", e),
                }
            }
        }
        Err(e) => tracing::warn!("Failed to load custom search parameters: {}", e),
    }
    search_param_registry
}

fn run_check(config: &ServerConfig) -> i32 {
    // What `start` would warn of, such as a setting a later version refuses.
    for note in &config.notes {
        eprintln!("warning: {note}");
    }
    // What stops a start once the search parameters are loaded: an app's
    // scope whose query the API doesn't evaluate.
    if let Some(settings) = sazare_server::authorization::settings(config) {
        let problems = sazare_server::authorization::scopes_that_grant_nothing(settings, &loaded_search_parameters(config));
        if !problems.is_empty() {
            for problem in &problems {
                eprintln!("Configuration error: {problem}");
            }
            return 1;
        }
    }
    let path = config.resources_db_path();
    if !path.exists() {
        eprintln!("No store at {}", path.display());
        return 1;
    }
    let (profiles, terminology) = match validation_registries(config) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let (mut checked, mut failing) = (0usize, 0usize);
    let scanned = sazare_store::scan_resources(&path, |rt, id, value| {
        checked += 1;
        let problems = match serde_json::from_str::<serde_json::Value>(value) {
            Ok(v) => {
                let mut p = match sazare_core::validation::validate_resource_all_phases(&v, &profiles, &terminology) {
                    Ok(_) => vec![],
                    Err(o) => o.issue.into_iter().filter_map(|i| i.diagnostics).collect::<Vec<_>>(),
                };
                // Stored before writes resolved them: a reference nothing follows.
                for r in sazare_core::reference::conditional_references(&v) {
                    p.push(format!("the conditional reference '{r}' was stored unresolved (a write now resolves it)"));
                }
                if p.is_empty() {
                    return;
                }
                p
            }
            Err(e) => vec![format!("not JSON: {e}")],
        };
        failing += 1;
        for p in problems {
            println!("{rt}/{id}: {p}");
        }
    });
    if let Err(e) = scanned {
        eprintln!("Cannot read {}: {e}", path.display());
        return 1;
    }
    if failing == 0 {
        if checked == 1 {
            eprintln!("The 1 resource meets the checks writes make.");
        } else {
            eprintln!("All {checked} resources meet the checks writes make.");
        }
        0
    } else {
        eprintln!(
            "{failing} of {checked} resources don't meet the checks writes make. They read as before; an update of one is \
             refused until it is fixed."
        );
        1
    }
}

#[cfg(test)]
mod cli_tests {
    use super::{check_args, edit_distance};

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn logs_takes_follow_spelled_out() {
        assert!(check_args("logs", &args(&["--follow"])).is_ok());
        assert!(check_args("logs", &args(&["-f", "-n", "20"])).is_ok());
    }

    #[test]
    fn arguments_a_command_takes() {
        for ok in [
            &["--demo", "--open"][..],
            &["--port", "8090", "--config", "c.yaml"],
            &["--port=8090", "--config=c.yaml"],
        ] {
            assert!(check_args("start", &args(ok)).is_ok(), "{ok:?}");
        }
        assert!(check_args("logs", &args(&["-f", "-n", "50"])).is_ok());
        assert!(check_args("backup", &args(&["dir", "--config", "c.yaml"])).is_ok());
        assert!(check_args("auth", &args(&["hash-password", "admin"])).is_ok());
    }

    #[test]
    fn a_mistyped_argument_is_named_with_the_one_meant() {
        let err = |a: &[&str]| check_args("start", &args(a)).unwrap_err();
        assert!(err(&["demo"]).contains("Did you mean `--demo`?"));
        assert!(err(&["--demmo"]).contains("Did you mean `--demo`?"));
        assert!(err(&["--opn"]).contains("Did you mean `--open`?"));
        assert!(!err(&["--xyz"]).contains("Did you mean"));
        assert!(err(&["--port"]).contains("needs a value"));
        assert!(check_args("status", &args(&["--demo"])).is_err());
        assert!(check_args("backup", &args(&["a", "b"])).is_err());
        assert_eq!(edit_distance("demo", "demmo"), 1);
    }
}
