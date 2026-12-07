use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Server configuration loaded from YAML file
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct ServerConfig {
    pub server: ServerSettings,
    pub auth: AuthSettings,
    pub storage: StorageSettings,
    pub log: LogSettings,
    pub webhook: WebhookSettings,
    pub apps: AppsSettings,
    /// Where an implementation guide's `profiles/`, `searchparameters/` and
    /// `terminology/` directories are (see `ig_dir`).
    pub ig: IgSettings,
    /// Search-index maintenance.
    pub index: IndexSettings,
    pub validation: ValidationSettings,
    pub subscription: SubscriptionSettings,
    pub audit: AuditSettings,
    /// The configuration file this was loaded from, if any (absolute).
    #[serde(skip)]
    pub source: Option<PathBuf>,
    /// Things worth a warning at startup (legacy locations, plaintext
    /// credentials), collected while loading.
    #[serde(skip)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct AuditSettings {
    /// Delete audit entries older than this many days (checked at startup
    /// and hourly). Unset: keep every entry.
    pub retention_days: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct SubscriptionSettings {
    /// Allow rest-hook endpoints on loopback / private / link-local addresses
    /// (localhost, 10.x, 192.168.x, 169.254.x, fc00::/7, …). Off by default
    /// when auth is enabled, so a client that may create Subscriptions can't
    /// make the server send requests into its own network. With auth
    /// disabled (local development) private endpoints are always allowed.
    pub allow_private_endpoints: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct ServerSettings {
    pub host: String,
    pub port: u16,
    pub tls: Option<TlsSettings>,
    /// Maximum request body size in MiB (bundles, `$import` NDJSON, ...).
    /// Larger requests are rejected with 413.
    pub max_request_mb: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsSettings {
    pub cert_file: String,
    pub key_file: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct AuthSettings {
    pub enabled: bool,
    pub api_keys: Vec<ApiKey>,
    pub basic_auth: Vec<BasicAuthUser>,
    pub jwt: Option<JwtSettings>,
    /// SMART Backend Services (server-to-server) token issuance.
    pub smart: Option<SmartSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartSettings {
    /// Absolute URL of this server's token endpoint; the value a client
    /// assertion's `aud` must match. Defaults to `<issuer>/token` if unset.
    #[serde(default)]
    pub token_endpoint: Option<String>,
    /// Access-token lifetime in seconds (default 300).
    #[serde(default)]
    pub token_ttl_secs: Option<u64>,
    /// Registered backend-services clients allowed to obtain tokens.
    #[serde(default)]
    pub backend_clients: Vec<BackendClient>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendClient {
    /// The `client_id` (also the assertion's `iss`/`sub`).
    pub client_id: String,
    /// URL serving the client's public JWKS (to verify its assertion).
    #[serde(default)]
    pub jwks_url: Option<String>,
    /// Inline public JWKS, as an alternative to `jwks_url`.
    #[serde(default)]
    pub jwks: Option<serde_json::Value>,
    /// Scopes this client may be granted (space- or comma-separated list of
    /// allowed scope patterns). If empty, none is granted.
    #[serde(default)]
    pub allowed_scopes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JwtSettings {
    pub issuer: Option<String>,
    pub audience: Option<String>,
    pub secret: Option<String>,
    pub public_key_file: Option<String>,
    /// JWKS endpoint URL for fetching public keys from an external IdP (e.g. Keycloak).
    /// Example: "https://keycloak.example.com/realms/myrealm/protocol/openid-connect/certs"
    pub jwk_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiKey {
    pub name: String,
    /// The key itself (plaintext; discouraged — use `key_sha256`).
    #[serde(default)]
    pub key: Option<String>,
    /// Hex SHA-256 of the key, as printed by `sazare-server auth new-api-key`.
    #[serde(default)]
    pub key_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasicAuthUser {
    pub username: String,
    /// The password itself (plaintext; discouraged — use `password_hash`).
    #[serde(default)]
    pub password: Option<String>,
    /// Argon2id hash, as printed by `sazare-server auth hash-password`.
    #[serde(default)]
    pub password_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct StorageSettings {
    pub data_dir: PathBuf,
    pub resources_db: String,
    pub search_index_db: String,
    pub audit_db: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct LogSettings {
    pub level: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct WebhookSettings {
    pub enabled: bool,
    pub endpoints: Vec<WebhookEndpoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookEndpoint {
    pub url: String,
    pub events: Vec<String>,
    #[serde(default)]
    pub headers: std::collections::HashMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct ValidationSettings {
    /// Resource type → profile URL applied to resources of that type that
    /// declare no `meta.profile` (e.g. `Patient: http://jpfhir.jp/fhir/core/StructureDefinition/JP_Patient`).
    pub default_profiles: std::collections::BTreeMap<String, String>,
    /// `enforce` (default): reject non-conforming resources, as if they had
    /// declared the profile. `warn`: accept them and report the violations as
    /// warnings (`$validate`, server log) — useful while migrating data.
    pub default_profile_mode: DefaultProfileModeSetting,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefaultProfileModeSetting {
    #[default]
    Enforce,
    Warn,
}

/// Static app hosting under `/apps/<name>/` (see `apps.rs`). Off unless `dir`
/// is set.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct AppsSettings {
    pub dir: Option<PathBuf>,
}

/// How the search index is rebuilt when it has to be (new search parameters,
/// a new index format, a missing index).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct IndexSettings {
    pub rebuild: RebuildMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RebuildMode {
    /// Serve from the current index while a new one is built beside it, then
    /// switch (default).
    #[default]
    Background,
    /// Build before accepting requests.
    Blocking,
    /// Only on `POST /$reindex`; until then searches use the stale index.
    Manual,
}

/// Implementation-guide directories.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct IgSettings {
    /// Directory holding `profiles/`, `searchparameters/`, `terminology/`.
    /// Default: the directory of the configuration file.
    pub dir: Option<PathBuf>,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            // Loopback by default: an unconfigured server (auth off) must not
            // be reachable from the network. Docker sets SAZARE_HOST=0.0.0.0.
            host: "127.0.0.1".to_string(),
            port: 8080,
            tls: None,
            max_request_mb: 64,
        }
    }
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
            resources_db: "resources.sqlite".to_string(),
            search_index_db: "search_index.sqlite".to_string(),
            audit_db: "audit.sqlite".to_string(),
        }
    }
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
        }
    }
}

impl ServerConfig {
    /// Load configuration from a YAML file (as written: no path resolution,
    /// no environment overrides).
    pub fn load_from_file(path: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let content = std::fs::read_to_string(path)?;
        Ok(serde_yaml::from_str(&content)?)
    }

    /// Load the configuration the server runs with.
    ///
    /// The file is the first of: `explicit` (`--config`), `SAZARE_CONFIG`,
    /// `./config.yaml`, the user's configuration file ([`user_config_file`]);
    /// none is fine (defaults). Unknown keys are an error. Relative paths in the
    /// file are relative to the file; in environment variables, to the current
    /// directory. Every path comes out absolute, so `start`, `stop` and `status`
    /// agree whatever directory they are run from.
    ///
    /// Priority: environment variables > file > defaults.
    pub fn load(explicit: Option<&str>) -> Result<Self, Box<dyn std::error::Error>> {
        let cwd = std::env::current_dir()?;
        let absolute = |base: &Path, p: &Path| normalize(&if p.is_absolute() { p.to_path_buf() } else { base.join(p) });

        let found: Option<PathBuf> = explicit
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("SAZARE_CONFIG").filter(|v| !v.is_empty()).map(PathBuf::from))
            .or_else(|| Some(PathBuf::from("config.yaml")).filter(|p| p.is_file()))
            .or_else(|| user_config_file().filter(|p| p.is_file()));

        let (mut config, data_dir_in_file) = match &found {
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                let config: ServerConfig =
                    serde_yaml::from_str(&text).map_err(|e| format!("{}: {e}{}", path.display(), yaml_hint(&e.to_string())))?;
                let raw: serde_yaml::Value = serde_yaml::from_str(&text).unwrap_or_default();
                let in_file = raw.get("storage").and_then(|s| s.get("data_dir")).is_some();
                (config, in_file)
            }
            None => (Self::default(), false),
        };
        let file = found.as_deref().map(|p| absolute(&cwd, p));
        let base = file.as_deref().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_else(|| cwd.clone());

        // Paths written in the file are relative to the file.
        if data_dir_in_file {
            config.storage.data_dir = absolute(&base, &config.storage.data_dir);
        }
        config.apps.dir = config.apps.dir.as_deref().map(|d| absolute(&base, d));
        config.ig.dir = config.ig.dir.as_deref().map(|d| absolute(&base, d));
        if let Some(tls) = config.server.tls.as_mut() {
            tls.cert_file = absolute(&base, Path::new(&tls.cert_file)).display().to_string();
            tls.key_file = absolute(&base, Path::new(&tls.key_file)).display().to_string();
        }
        if let Some(jwt) = config.auth.jwt.as_mut()
            && let Some(f) = jwt.public_key_file.as_mut()
        {
            *f = absolute(&base, Path::new(f.as_str())).display().to_string();
        }

        // Environment variables win; their relative paths are relative to the
        // current directory.
        if let Ok(port) = std::env::var("SAZARE_PORT")
            && let Ok(port_num) = port.parse()
        {
            config.server.port = port_num;
        }
        if let Ok(host) = std::env::var("SAZARE_HOST") {
            config.server.host = host;
        }
        // An empty variable (common in compose files and unit templates) means unset.
        let env_dir = |name: &str| {
            std::env::var_os(name).filter(|v| !v.is_empty()).map(|d| absolute(&cwd, Path::new(&d)))
        };
        let mut data_dir_set = data_dir_in_file;
        if let Some(d) = env_dir("SAZARE_DATA_DIR") {
            config.storage.data_dir = d;
            data_dir_set = true;
        }
        if let Some(d) = env_dir("SAZARE_APPS_DIR") {
            config.apps.dir = Some(d);
        }
        if let Some(d) = env_dir("SAZARE_IG_DIR") {
            config.ig.dir = Some(d);
        }

        // Defaults that don't depend on where the command is run.
        if !data_dir_set {
            let legacy = cwd.join("data");
            config.storage.data_dir = if legacy.join("resources.sqlite").is_file() {
                config.notes.push(format!(
                    "Using {} because it holds data; the default location is now {}. Set \
                     storage.data_dir (or SAZARE_DATA_DIR) to keep using it from anywhere, or move it.",
                    legacy.display(),
                    user_data_dir().map(|d| d.display().to_string()).unwrap_or_else(|| "?".into())
                ));
                legacy
            } else {
                user_data_dir().unwrap_or(legacy)
            };
        }
        if config.ig.dir.is_none() {
            let has_ig = |d: &Path| ["profiles", "searchparameters", "terminology"].iter().any(|n| d.join(n).is_dir());
            config.ig.dir = Some(if file.is_some() {
                base.clone()
            } else if has_ig(&cwd) {
                config.notes.push(format!(
                    "Reading profiles/, searchparameters/ and terminology/ from the current directory \
                     ({}); set ig.dir (or SAZARE_IG_DIR) to make that independent of where sazare starts.",
                    cwd.display()
                ));
                cwd.clone()
            } else {
                config.storage.data_dir.clone()
            });
        }

        // Credentials: exactly one form each, hashed. A key or password written as
        // it is was accepted with a warning; a copy of config.yaml (a backup, a
        // repository, a support ticket) then held a working credential.
        const DOCKER: &str = "with Docker: docker run --rm -i --entrypoint sazare-server ghcr.io/fu-foo/fhir-sazare";
        for k in &config.auth.api_keys {
            match (&k.key, &k.key_sha256) {
                (Some(_), None) => {
                    return Err(format!(
                        "API key `{name}` is written in plaintext (`key:`); replace it with a `key_sha256:` line. \
                         To keep this key: printf '%s\\n' \"$KEY\" | sazare-server auth hash-key {name} ({DOCKER} \
                         auth hash-key {name}); for a new one: sazare-server auth new-api-key {name}.",
                        name = k.name
                    )
                    .into())
                }
                (None, Some(h)) if h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()) => {}
                (None, Some(_)) => return Err(format!("API key `{}`: key_sha256 must be 64 hex digits", k.name).into()),
                _ => return Err(format!("API key `{}`: set exactly one of key, key_sha256", k.name).into()),
            }
        }
        for u in &config.auth.basic_auth {
            match (&u.password, &u.password_hash) {
                (Some(_), None) => {
                    return Err(format!(
                        "The password of `{user}` is written in plaintext (`password:`); replace it with the \
                         `password_hash:` that `sazare-server auth hash-password {user}` prints (it asks for the \
                         password; or echo \"$PASSWORD\" | {DOCKER} auth hash-password {user}).",
                        user = u.username
                    )
                    .into())
                }
                (None, Some(h)) if crate::auth::credentials::is_argon2_hash(h) => {}
                (None, Some(_)) => return Err(format!("user `{}`: password_hash must be an Argon2 hash", u.username).into()),
                _ => return Err(format!("user `{}`: set exactly one of password, password_hash", u.username).into()),
            }
        }

        // An HS256 secret is the key itself: at least 256 bits (RFC 7518, 3.2:
        // "A key of the same size as the hash output (for instance, 256 bits
        // for "HS256") or larger MUST be used").
        if let Some(secret) = config.auth.jwt.as_ref().and_then(|j| j.secret.as_deref())
            && secret.len() < 32
        {
            return Err(format!(
                "auth.jwt.secret is {} bytes: an HS256 key is at least 32 (RFC 7518); e.g. openssl rand -base64 32",
                secret.len()
            )
            .into());
        }

        // A JWT that is verified is verified for this server: without an
        // audience its `aud` wasn't checked, so a token another service's
        // clients got from the same identity provider was accepted here too.
        if let Some(jwt) = &config.auth.jwt
            && (jwt.secret.is_some() || jwt.public_key_file.is_some() || jwt.jwk_url.is_some())
            && jwt.audience.as_deref().is_none_or(str::is_empty)
        {
            return Err("auth.jwt.audience is required (also with auth.enabled: false, when auth.jwt sets a key): \
                        a token's `aud` must name this server (without it, a token issued for another service by \
                        the same identity provider would be accepted)"
                .into());
        }

        config.source = file;

        // Apps are served without credentials, every file below each
        // directory of apps.dir: a directory that holds what only credentials
        // may read (the data, the config file, the TLS key, the log) would
        // serve it to anyone (apps.dir: "" or "." beside data/ served
        // data/resources.sqlite). Refused, wherever the paths came from (the
        // file, the environment, defaults). ig.dir is not served, and is the
        // config file's directory by default.
        if let Some(apps) = &config.apps.dir
            && let Some((what, p)) = config.private_paths().into_iter().find(|(_, p)| is_within(p, apps))
        {
            return Err(format!(
                "apps.dir ({}) holds {what} ({}): apps are served without credentials, so it would be \
                 served to anyone. Give apps a directory of their own.",
                apps.display(),
                p.display()
            )
            .into());
        }

        Ok(config)
    }

    /// What only credentials may read, by where it is: the data directory
    /// (its databases, exports, index, run file), the databases wherever they
    /// were put, the config file, the TLS key, the log file (and the one
    /// before it). Never under apps.dir (checked at load), never served
    /// (`apps::serve_static`), never written there (`backup`).
    pub fn private_paths(&self) -> Vec<(&'static str, PathBuf)> {
        let mut out = vec![
            ("storage.data_dir", self.storage.data_dir.clone()),
            ("storage.resources_db", self.resources_db_path()),
            ("storage.search_index_db", self.search_index_db_path()),
            ("storage.audit_db", self.audit_db_path()),
        ];
        if let Some(f) = &self.source {
            out.push(("the config file", f.clone()));
        }
        if let Some(tls) = &self.server.tls {
            out.push(("server.tls.key_file", PathBuf::from(&tls.key_file)));
        }
        if let Some(log) = log_file_path() {
            out.push(("the log file (SAZARE_LOG_FILE)", log.with_extension("log.1")));
            out.push(("the log file (SAZARE_LOG_FILE)", log));
        }
        out
    }

    /// The directory holding `profiles/`, `searchparameters/`, `terminology/`.
    pub fn ig_dir(&self) -> PathBuf {
        self.ig.dir.clone().unwrap_or_else(|| PathBuf::from("."))
    }

    /// Get the full path to the resources database
    pub fn resources_db_path(&self) -> PathBuf {
        self.storage.data_dir.join(&self.storage.resources_db)
    }

    /// Get the full path to the search index database
    pub fn search_index_db_path(&self) -> PathBuf {
        self.storage.data_dir.join(&self.storage.search_index_db)
    }

    /// Get the full path to the audit database
    pub fn audit_db_path(&self) -> PathBuf {
        self.storage.data_dir.join(&self.storage.audit_db)
    }

    /// The apps directory, if configured and existing. There is no implicit
    /// default: nothing is served unless the operator asks for it.
    pub fn apps_dir(&self) -> Option<PathBuf> {
        self.apps.dir.clone().filter(|d| d.is_dir())
    }
}

/// Where an unconfigured server keeps its data: `$XDG_DATA_HOME/sazare` or
/// `~/.local/share/sazare` (Linux and other Unix), `~/Library/Application
/// Support/sazare/data` (macOS), `%LOCALAPPDATA%\\sazare\\data` (Windows).
pub fn user_data_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        env("LOCALAPPDATA").map(|d| d.join("sazare").join("data"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support/sazare/data"))
    } else {
        env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".local/share")))
            .map(|d| d.join("sazare"))
    }
}

/// The user's configuration file, read when there is no `--config`,
/// `SAZARE_CONFIG` or `./config.yaml`: `$XDG_CONFIG_HOME/sazare/config.yaml` or
/// `~/.config/sazare/config.yaml`, `~/Library/Application
/// Support/sazare/config.yaml` (macOS), `%APPDATA%\\sazare\\config.yaml` (Windows).
pub fn user_config_file() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let dir = if cfg!(windows) {
        env("APPDATA").map(|d| d.join("sazare"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support/sazare"))
    } else {
        env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config"))).map(|d| d.join("sazare"))
    };
    dir.map(|d| d.join("config.yaml"))
}

/// The log file a server writes itself, turning it over (`SAZARE_LOG_FILE`):
/// set by `start`, or by a service manager that keeps stdout (launchd,
/// Homebrew). `~/` is the home directory (launchd doesn't expand it); a
/// relative path is relative to the current directory.
pub const LOG_FILE_ENV: &str = "SAZARE_LOG_FILE";

pub fn log_file_path() -> Option<PathBuf> {
    let p = std::env::var(LOG_FILE_ENV).ok().filter(|p| !p.is_empty())?;
    let path = match (p.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(p),
    };
    Some(if path.is_absolute() { path } else { std::env::current_dir().ok()?.join(path) })
}

/// Whether `path` is `dir` or below it, by file identity (device and inode;
/// on Windows the volume and file index): the deepest part of `path` that
/// exists is resolved, and each directory up from it compared with `dir`. So
/// letter case on a file system that ignores it, symlinks and Windows' path
/// forms don't decide; a part not yet created is below `dir` if where it will
/// be made is. A `dir` that doesn't exist is compared by resolved path.
pub fn is_within(path: &Path, dir: &Path) -> bool {
    let Ok(target) = same_file::Handle::from_path(dir) else {
        return real_path(path).starts_with(real_path(dir));
    };
    let mut cur = normalize(path);
    let real = loop {
        if let Ok(r) = cur.canonicalize() {
            break r;
        }
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p.to_path_buf(),
            _ => return false,
        }
    };
    real.ancestors().any(|a| same_file::Handle::from_path(a).is_ok_and(|h| h == target))
}

/// `p` with symlinks resolved as far as it exists (the rest appended), so a
/// path that doesn't exist yet compares as it will.
fn real_path(p: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut cur = normalize(p);
    loop {
        if let Ok(real) = cur.canonicalize() {
            return rest.iter().rev().fold(real, |acc, c| acc.join(c));
        }
        match (cur.file_name().map(|n| n.to_owned()), cur.parent().map(Path::to_path_buf)) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                cur = parent;
            }
            _ => return normalize(p),
        }
    }
}

/// `a/b/../c/./d` → `a/c/d`, without touching the file system (the path may
/// not exist yet).
fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = ServerConfig::default();
        assert_eq!(config.server.port, 8080);
        assert_eq!(config.server.host, "127.0.0.1");
        assert!(!config.auth.enabled);
    }

    #[test]
    fn test_db_paths() {
        let config = ServerConfig::default();
        assert_eq!(
            config.resources_db_path(),
            PathBuf::from("data/resources.sqlite")
        );
        assert_eq!(
            config.search_index_db_path(),
            PathBuf::from("data/search_index.sqlite")
        );
        assert_eq!(
            config.audit_db_path(),
            PathBuf::from("data/audit.sqlite")
        );
    }
}

/// The next step for the YAML shape mistakes serde only names: a list
/// (`- secret: …`) where one block goes — easy beside `api_keys` and
/// `basic_auth`, which are lists — and the reverse.
fn yaml_hint(message: &str) -> String {
    let key = message.split(": invalid type").next().filter(|k| *k != message && !k.contains(' '));
    let name = key.and_then(|k| k.rsplit('.').next()).unwrap_or("setting");
    let key = key.map(|k| format!("`{k}`")).unwrap_or_else(|| "This setting".into());
    if message.contains("invalid type: sequence, expected struct") {
        format!("\n{key} is one block of settings, not a list: remove the `- ` before its first line, e.g.\n  {name}:\n    key: value")
    } else if message.contains("invalid type: map, expected a sequence") {
        format!("\n{key} is a list: start each entry with `- `, e.g.\n  {name}:\n    - key: value\n      key: value")
    } else {
        String::new()
    }
}

#[cfg(test)]
mod yaml_hint_tests {
    use super::ServerConfig;

    fn error(yaml: &str) -> String {
        let e = serde_yaml::from_str::<ServerConfig>(yaml).unwrap_err().to_string();
        format!("{e}{}", super::yaml_hint(&e))
    }

    #[test]
    fn a_list_where_a_block_goes_says_remove_the_dash() {
        let e = error("auth:\n  enabled: true\n  jwt:\n    - secret: x\n");
        assert!(e.contains("`auth.jwt` is one block of settings, not a list"), "{e}");
    }

    #[test]
    fn a_block_where_a_list_goes_says_add_the_dash() {
        let e = error("auth:\n  enabled: true\n  api_keys:\n    name: a\n    key_sha256: b\n");
        assert!(e.contains("`auth.api_keys` is a list"), "{e}");
    }
}


#[cfg(test)]
mod plaintext_credential_tests {
    use super::ServerConfig;

    fn load(yaml: &str) -> Result<ServerConfig, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, yaml).unwrap();
        ServerConfig::load(Some(path.to_str().unwrap())).map_err(|e| e.to_string())
    }

    /// A key or password written as it is is refused, and the refusal says
    /// how to write it hashed, Docker included.
    #[test]
    fn plaintext_credentials_are_refused_with_how_to_hash_them() {
        let e = load("auth:\n  enabled: true\n  api_keys:\n    - name: client\n      key: secret-key\n").unwrap_err();
        for part in ["API key `client` is written in plaintext", "auth hash-key client", "auth new-api-key client", "--entrypoint sazare-server"] {
            assert!(e.contains(part), "{part}: {e}");
        }
        let e = load("auth:\n  enabled: true\n  basic_auth:\n    - username: admin\n      password: long-enough-password\n").unwrap_err();
        for part in ["password of `admin` is written in plaintext", "auth hash-password admin", "--entrypoint sazare-server"] {
            assert!(e.contains(part), "{part}: {e}");
        }
        // Hashed, they load.
        let hashed = sazare_server_hash();
        assert!(load(&format!("auth:\n  enabled: true\n  basic_auth:\n    - username: admin\n      password_hash: \"{hashed}\"\n")).is_ok());
        assert!(load("auth:\n  enabled: true\n  api_keys:\n    - name: c\n      key_sha256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n").is_ok());
    }

    fn sazare_server_hash() -> String {
        crate::auth::credentials::hash_password("long-enough-password").unwrap()
    }
}

#[cfg(test)]
mod jwt_audience_tests {
    use super::ServerConfig;

    fn load(yaml: &str) -> Result<ServerConfig, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, yaml).unwrap();
        ServerConfig::load(Some(path.to_str().unwrap())).map_err(|e| e.to_string())
    }

    /// A verified JWT needs an audience: without one, `aud` wasn't checked.
    #[test]
    fn a_verified_jwt_needs_an_audience() {
        for keys in ["secret: 0123456789abcdef0123456789abcdef", "public_key_file: k.pem", "jwk_url: https://idp.example/certs"] {
            let e = load(&format!("auth:\n  enabled: true\n  jwt:\n    issuer: https://idp.example\n    {keys}\n")).unwrap_err();
            assert!(e.contains("auth.jwt.audience is required"), "{keys}: {e}");
            let e = load(&format!("auth:\n  enabled: true\n  jwt:\n    audience: \"\"\n    {keys}\n")).unwrap_err();
            assert!(e.contains("auth.jwt.audience is required"), "{keys}, empty: {e}");
        }
        assert!(load("auth:\n  enabled: true\n  jwt:\n    secret: 0123456789abcdef0123456789abcdef\n    audience: https://fhir.example\n").is_ok());
        // No JWT, no audience needed.
        assert!(load("auth:\n  enabled: true\n  api_keys:\n    - name: a\n      key_sha256: 0000000000000000000000000000000000000000000000000000000000000000\n").is_ok());
    }
}

#[cfg(test)]
mod jwt_secret_tests {
    use super::ServerConfig;

    /// An HS256 secret shorter than 32 bytes is refused (RFC 7518).
    #[test]
    fn a_short_hs256_secret_is_refused() {
        let load = |secret: &str| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.yaml");
            std::fs::write(&path, format!("auth:\n  enabled: true\n  jwt:\n    audience: a\n    secret: \"{secret}\"\n")).unwrap();
            ServerConfig::load(Some(path.to_str().unwrap())).map_err(|e| e.to_string())
        };
        let e = load("short").unwrap_err();
        assert!(e.contains("auth.jwt.secret is 5 bytes"), "{e}");
        assert!(load(&"x".repeat(31)).is_err());
        assert!(load(&"x".repeat(32)).is_ok());
    }
}

#[cfg(test)]
mod apps_dir_tests {
    use super::ServerConfig;

    fn load_in(dir: &std::path::Path, yaml: &str) -> Result<ServerConfig, String> {
        let path = dir.join("config.yaml");
        std::fs::write(&path, yaml).unwrap();
        ServerConfig::load(Some(path.to_str().unwrap())).map_err(|e| e.to_string())
    }

    /// apps.dir must not hold what is served only with credentials: the data,
    /// the config file, the TLS key. Each is refused, named; a directory of
    /// its own loads.
    #[test]
    fn apps_dir_holding_data_or_secrets_is_refused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("data")).unwrap();
        std::fs::create_dir_all(d.path().join("apps")).unwrap();
        for apps in ["\".\"", "\"\"", d.path().to_str().map(|p| format!("\"{p}\"")).unwrap().as_str()] {
            let e = load_in(d.path(), &format!("storage:\n  data_dir: data\napps:\n  dir: {apps}\n")).unwrap_err();
            assert!(e.contains("holds storage.data_dir"), "{apps}: {e}");
        }
        // The data elsewhere, the config file still inside.
        let e = load_in(d.path(), "storage:\n  data_dir: /tmp/sazare-elsewhere-data\napps:\n  dir: .\n").unwrap_err();
        assert!(e.contains("holds the config file"), "{e}");
        // The data under apps/ (not yet created).
        let e = load_in(d.path(), "storage:\n  data_dir: apps/x/data\napps:\n  dir: apps\n").unwrap_err();
        assert!(e.contains("holds storage.data_dir"), "{e}");
        // A database file put inside apps by an absolute name.
        let db = d.path().join("apps/a/r.sqlite");
        let e = load_in(d.path(), &format!("storage:\n  data_dir: data\n  resources_db: \"{}\"\napps:\n  dir: apps\n", db.display())).unwrap_err();
        assert!(e.contains("holds storage.resources_db"), "{e}");
        // The TLS key.
        let e = load_in(d.path(), "storage:\n  data_dir: data\nserver:\n  tls:\n    cert_file: c.pem\n    key_file: apps/k.pem\napps:\n  dir: apps\n").unwrap_err();
        assert!(e.contains("holds server.tls.key_file"), "{e}");
        // Through a symlink to the data's parent.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(d.path(), d.path().join("link")).unwrap();
            let e = load_in(d.path(), "storage:\n  data_dir: data\napps:\n  dir: link\n").unwrap_err();
            assert!(e.contains("holds"), "{e}");
        }
        // A directory of its own.
        assert!(load_in(d.path(), "storage:\n  data_dir: data\napps:\n  dir: apps\n").is_ok());
    }

    /// The comparison is by identity: on a file system that ignores letter
    /// case (Windows, macOS by default), apps.dir written in other letters is
    /// the same directory. Where letter case counts, the two are different
    /// directories and both load.
    #[test]
    fn apps_dir_is_compared_by_identity_not_spelling() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("srv/data")).unwrap();
        let ignores_case = d.path().join("SRV").is_dir();
        let r = load_in(d.path(), "storage:\n  data_dir: srv/data\napps:\n  dir: SRV\n");
        if ignores_case {
            assert!(r.unwrap_err().contains("holds storage.data_dir"));
        } else {
            assert!(r.is_ok(), "{r:?}");
        }
        // Not yet created, under a parent that exists: below apps.dir.
        assert!(super::is_within(&d.path().join("srv/new/x"), &d.path().join("srv")));
        assert!(!super::is_within(&d.path().join("srvx/new"), &d.path().join("srv")));
    }
}

