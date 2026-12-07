use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Read YAML as config.yaml is read: YAML 1.2's booleans only (`yes`, `on` are
/// strings, so a boolean setting refuses them), no `_` in numbers (`8_080` is a
/// string), leading-zero numbers as strings — as serde_yaml read them, which
/// this reader replaced (`tests/config_yaml_test.rs` holds it to that).
pub fn read_yaml<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, serde_saphyr::Error> {
    let mut options = serde_saphyr::Options::default();
    options.strict_booleans = true;
    options.allow_numeric_underscores = false;
    options.leading_zero_numbers_as_strings = true;
    serde_saphyr::from_str_with_options(text, options)
}

/// A section, a list or a map written with nothing under it (`webhook:`,
/// `api_keys:` with its entries commented out) is empty — the defaults — as
/// an absent one is, at every level.
fn section<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Server configuration loaded from YAML file
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct ServerConfig {
    #[serde(deserialize_with = "section")]
    pub server: ServerSettings,
    #[serde(deserialize_with = "section")]
    pub auth: AuthSettings,
    #[serde(deserialize_with = "section")]
    pub storage: StorageSettings,
    #[serde(deserialize_with = "section")]
    pub log: LogSettings,
    #[serde(deserialize_with = "section")]
    pub webhook: WebhookSettings,
    #[serde(deserialize_with = "section")]
    pub apps: AppsSettings,
    /// Where an implementation guide's `profiles/`, `searchparameters/` and
    /// `terminology/` directories are (see `ig_dir`).
    #[serde(deserialize_with = "section")]
    pub ig: IgSettings,
    /// Search-index maintenance.
    #[serde(deserialize_with = "section")]
    pub index: IndexSettings,
    #[serde(deserialize_with = "section")]
    pub validation: ValidationSettings,
    #[serde(deserialize_with = "section")]
    pub subscription: SubscriptionSettings,
    #[serde(deserialize_with = "section")]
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
    #[serde(deserialize_with = "section")]
    pub api_keys: Vec<ApiKey>,
    #[serde(deserialize_with = "section")]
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
    #[serde(deserialize_with = "section")]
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
    #[serde(deserialize_with = "section")]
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
    #[serde(deserialize_with = "section")]
    pub endpoints: Vec<WebhookEndpoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookEndpoint {
    pub url: String,
    #[serde(deserialize_with = "section")]
    pub events: Vec<String>,
    #[serde(default)]
    #[serde(deserialize_with = "section")]
    pub headers: std::collections::HashMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct ValidationSettings {
    /// Resource type → profile URL applied to resources of that type that
    /// declare no `meta.profile` (e.g. `Patient: http://jpfhir.jp/fhir/core/StructureDefinition/JP_Patient`).
    #[serde(deserialize_with = "section")]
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
        Ok(read_yaml(&content)?)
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
                    read_yaml(&text).map_err(|e| { let m = reader_message(&e); format!("{}: {m}{}", path.display(), yaml_hint(&m, &text)) })?;
                // A setting written as "" where empty means nothing (a key's
                // name, a host, the data directory…) is refused, as one left
                // empty (null) is when read: it would load and then fail, or
                // mean something else unseen (an empty data_dir became this
                // file's directory). Checked as written, before paths resolve.
                let empty = config.empty_texts();
                if !empty.is_empty() {
                    return Err(format!("{}: {} written as \"\": give each a value", path.display(), empty.join(", ")).into());
                }
                let raw: serde_json::Value = read_yaml(&text).unwrap_or_default();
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

        // Credentials: exactly one form each; plaintext is accepted with a warning.
        for k in &config.auth.api_keys {
            match (&k.key, &k.key_sha256) {
                (Some(_), None) => config.notes.push(format!(
                    "API key `{}` is stored in plaintext; replace `key` with the `key_sha256` from \
                     `sazare-server auth new-api-key`.",
                    k.name
                )),
                (None, Some(h)) if h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()) => {}
                (None, Some(_)) => return Err(format!("API key `{}`: key_sha256 must be 64 hex digits", k.name).into()),
                _ => return Err(format!("API key `{}`: set exactly one of key, key_sha256", k.name).into()),
            }
        }
        for u in &config.auth.basic_auth {
            match (&u.password, &u.password_hash) {
                (Some(_), None) => config.notes.push(format!(
                    "Password of `{}` is stored in plaintext; replace `password` with the \
                     `password_hash` from `sazare-server auth hash-password`.",
                    u.username
                )),
                (None, Some(h)) if crate::auth::credentials::is_argon2_hash(h) => {}
                (None, Some(_)) => return Err(format!("user `{}`: password_hash must be an Argon2 hash", u.username).into()),
                _ => return Err(format!("user `{}`: set exactly one of password, password_hash", u.username).into()),
            }
        }

        config.source = file;
        Ok(config)
    }

    /// The settings written as "" that can't be empty.
    fn empty_texts(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut check = |what: String, v: &str| {
            if v.is_empty() {
                out.push(what);
            }
        };
        check("server.host".into(), &self.server.host);
        if let Some(tls) = &self.server.tls {
            check("server.tls.cert_file".into(), &tls.cert_file);
            check("server.tls.key_file".into(), &tls.key_file);
        }
        check("storage.data_dir".into(), &self.storage.data_dir.to_string_lossy());
        check("storage.resources_db".into(), &self.storage.resources_db);
        check("storage.search_index_db".into(), &self.storage.search_index_db);
        check("storage.audit_db".into(), &self.storage.audit_db);
        check("log.level".into(), &self.log.level);
        for (i, k) in self.auth.api_keys.iter().enumerate() {
            check(format!("auth.api_keys[{i}].name"), &k.name);
        }
        for (i, u) in self.auth.basic_auth.iter().enumerate() {
            check(format!("auth.basic_auth[{i}].username"), &u.username);
        }
        // apps.dir "" would be the config file's directory, served to anyone
        // (only "" is this; ig.dir "" is its default, and stays allowed).
        if let Some(d) = &self.apps.dir {
            check("apps.dir".into(), &d.to_string_lossy());
        }
        // Optional settings, written "": the token's issuer unchecked or no
        // key found, silently.
        if let Some(jwt) = &self.auth.jwt {
            for (what, v) in [("issuer", &jwt.issuer), ("public_key_file", &jwt.public_key_file), ("jwk_url", &jwt.jwk_url)] {
                if let Some(v) = v {
                    check(format!("auth.jwt.{what}"), v);
                }
            }
        }
        for (t, url) in &self.validation.default_profiles {
            check(format!("validation.default_profiles.{t}"), url);
        }
        if let Some(smart) = &self.auth.smart {
            if let Some(t) = &smart.token_endpoint {
                check("auth.smart.token_endpoint".into(), t);
            }
            for (i, c) in smart.backend_clients.iter().enumerate() {
                check(format!("auth.smart.backend_clients[{i}].client_id"), &c.client_id);
                if let Some(u) = &c.jwks_url {
                    check(format!("auth.smart.backend_clients[{i}].jwks_url"), u);
                }
                for (j, s) in c.allowed_scopes.iter().enumerate() {
                    check(format!("auth.smart.backend_clients[{i}].allowed_scopes[{j}]"), s);
                }
            }
        }
        for (i, e) in self.webhook.endpoints.iter().enumerate() {
            check(format!("webhook.endpoints[{i}].url"), &e.url);
            for (j, ev) in e.events.iter().enumerate() {
                check(format!("webhook.endpoints[{i}].events[{j}]"), ev);
            }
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
fn yaml_hint(message: &str, text: &str) -> String {
    // The reader names the line, not the setting. An empty value is reported on
    // its own line, a wrong shape on the line after its key.
    let empty = message.contains("cannot deserialize null");
    let Some(line) = message.split("line ").nth(1).and_then(|r| r.split(' ').next()).and_then(|n| n.parse::<usize>().ok()) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let at = if empty { line.checked_sub(1) } else { line.checked_sub(2) };
    let Some(at) = at.filter(|i| *i < lines.len()) else { return String::new() };
    // Flow style ({…}, […]) puts several settings on a line: name none.
    if lines[at].contains(['{', '[']) || lines.get(line - 1).is_some_and(|l| l.contains(['{', '['])) {
        return if empty { format!("\nOn line {line}, a setting is empty: give it a value") } else { String::new() };
    }
    let Some(path) = setting_path(&lines, at) else { return String::new() };
    let key = format!("`{}`", path.join("."));
    let name = path.last().map(|s| s.split('[').next().unwrap_or(s).to_string()).unwrap_or_default();
    if empty {
        // A setting with a default (it is in ServerConfig::default()) may be
        // left out; one without (a key's name, a client's id) needs a value.
        if has_default(&path) {
            format!("\n{key} is empty: give it a value, or remove the line to take its default")
        } else {
            format!("\n{key} is empty: give it a value")
        }
    } else if message.contains("expected mapping start") {
        format!("\n{key} is one block of settings, not a list: remove the `- ` before its first line, e.g.\n  {name}:\n    key: value")
    } else if message.contains("expected sequence start") {
        format!("\n{key} is a list: start each entry with `- `, e.g.\n  {name}:\n    - key: value\n      key: value")
    } else {
        String::new()
    }
}

/// The dotted path of the key on line `at` (block style), a list entry's index
/// with its list (`auth.api_keys[1].name`): up through the less-indented keys,
/// counting the entries (`- `) before the one it is in.
fn setting_path(lines: &[&str], at: usize) -> Option<Vec<String>> {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let is_item = |l: &str| l.trim_start().starts_with("- ");
    let key_col = |l: &str| indent(l) + if is_item(l) { 2 } else { 0 };
    let key_of = |l: &str| l.trim_start().trim_start_matches("- ").split_once(':').map(|(k, _)| k.trim().to_string());
    let skip = |l: &str| l.trim().is_empty() || l.trim_start().starts_with('#');
    let mut segs = vec![key_of(lines[at])?];
    let mut col = key_col(lines[at]);
    let mut item: Option<usize> = is_item(lines[at]).then(|| indent(lines[at]));
    let mut index = 0;
    for j in (0..at).rev() {
        let l = lines[j];
        if skip(l) {
            continue;
        }
        if let Some(dash) = item {
            if is_item(l) && indent(l) == dash {
                index += 1; // an earlier entry of the same list
                continue;
            }
            if key_col(l) <= dash && !is_item(l) || key_col(l) < dash {
                // The list's own key.
                segs.push(format!("{}[{index}]", key_of(l)?));
                col = key_col(l);
                item = is_item(l).then(|| indent(l));
                index = 0;
            }
            continue;
        }
        if is_item(l) && indent(l) + 2 == col {
            item = Some(indent(l)); // the entry our key belongs to
            continue;
        }
        if key_col(l) < col {
            segs.push(key_of(l)?);
            col = key_col(l);
            item = is_item(l).then(|| indent(l));
            index = 0;
        }
    }
    segs.reverse();
    Some(segs)
}

/// Whether the setting at `path` has a default: it is there in
/// `ServerConfig::default()` (a list entry's settings never are).
fn has_default(path: &[String]) -> bool {
    let mut v = serde_json::to_value(ServerConfig::default()).unwrap_or_default();
    for seg in path {
        if seg.contains('[') {
            return false;
        }
        match v.get(seg) {
            Some(next) => v = next.clone(),
            None => return false,
        }
    }
    true
}

/// The reader's message without its advice to Rust code ("use Option<String>").
fn reader_message(e: &serde_saphyr::Error) -> String {
    let mut m = e.to_string();
    while let Some(i) = m.find("; use Option<") {
        let end = m[i..].find('>').map_or(m.len(), |j| i + j + 1);
        m.replace_range(i..end, "");
    }
    m
}

#[cfg(test)]
mod yaml_hint_tests {
    use super::ServerConfig;

    fn error(yaml: &str) -> String {
        let e = super::reader_message(&super::read_yaml::<ServerConfig>(yaml).unwrap_err());
        format!("{e}{}", super::yaml_hint(&e, yaml))
    }

    #[test]
    fn a_list_where_a_block_goes_says_remove_the_dash() {
        let e = error("auth:\n  enabled: true\n  jwt:\n    - secret: x\n");
        assert!(e.contains("`auth.jwt` is one block of settings, not a list"), "{e}");
    }

    #[test]
    fn an_empty_text_setting_says_give_it_a_value() {
        // A setting with a default may be left out.
        let e = error("server:\n  port: 8080\n  host:\n");
        assert!(e.contains("`server.host` is empty: give it a value, or remove the line"), "{e}");
        assert!(!e.contains("Option<"), "Rust's advice left out: {e}");
        // A list entry's setting has none: only "give it a value", with the entry.
        let e = error("auth:\n  api_keys:\n    - name: a\n      key_sha256: x\n    - name: ~\n      key_sha256: y\n");
        assert!(e.contains("`auth.api_keys[1].name` is empty: give it a value\n") || e.ends_with("`auth.api_keys[1].name` is empty: give it a value"), "{e}");
        assert!(!e.contains("remove the line"), "{e}");
        let e = error("auth:\n  smart:\n    backend_clients:\n      - jwks_url: https://x\n        client_id:\n");
        assert!(e.contains("`auth.smart.backend_clients[0].client_id` is empty: give it a value"), "{e}");
        // Flow style: the line, no guessed name.
        let e = error("auth: {api_keys: [{name: , key_sha256: x}]}\n");
        assert!(e.contains("On line 1, a setting is empty") && !e.contains("`auth` is empty"), "{e}");
    }

    #[test]
    fn a_block_where_a_list_goes_says_add_the_dash() {
        let e = error("auth:\n  enabled: true\n  api_keys:\n    name: a\n    key_sha256: b\n");
        assert!(e.contains("`auth.api_keys` is a list"), "{e}");
    }
}

#[cfg(test)]
mod empty_text_tests {
    use super::ServerConfig;

    fn load(yaml: &str) -> Result<ServerConfig, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, yaml).unwrap();
        ServerConfig::load(Some(path.to_str().unwrap())).map_err(|e| e.to_string())
    }

    /// "" where empty means nothing is refused, naming each; null is refused
    /// when read (config_yaml_test); a value loads.
    #[test]
    fn a_setting_written_as_empty_text_is_refused() {
        let e = load("server:\n  host: \"\"\nauth:\n  api_keys:\n    - name: \"\"\n      key_sha256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n").unwrap_err();
        assert!(e.contains("server.host, auth.api_keys[0].name written as \"\""), "{e}");
        assert!(load("storage:\n  data_dir: \"\"\n").unwrap_err().contains("storage.data_dir"));
        assert!(load("webhook:\n  endpoints:\n    - url: https://x\n      events: [\"\"]\n").unwrap_err().contains("webhook.endpoints[0].events[0]"));
        for (yaml, what) in [
            ("apps:\n  dir: \"\"\n", "apps.dir"),
            ("auth:\n  jwt:\n    issuer: \"\"\n", "auth.jwt.issuer"),
            ("auth:\n  jwt:\n    jwk_url: \"\"\n", "auth.jwt.jwk_url"),
            ("auth:\n  jwt:\n    public_key_file: \"\"\n", "auth.jwt.public_key_file"),
            ("auth:\n  smart:\n    token_endpoint: \"\"\n", "auth.smart.token_endpoint"),
            ("auth:\n  smart:\n    backend_clients:\n      - client_id: c\n        jwks_url: \"\"\n", "auth.smart.backend_clients[0].jwks_url"),
            ("validation:\n  default_profiles:\n    Patient: \"\"\n", "validation.default_profiles.Patient"),
        ] {
            let e = load(yaml).unwrap_err();
            assert!(e.contains(&format!("{what} written as")), "{what}: {e}");
        }
        // Where "" means something, it loads: an empty header value, ig.dir
        // (the config file's directory, its default).
        assert!(load("webhook:\n  endpoints:\n    - url: https://x\n      events: [TaskCompleted]\n      headers:\n        X-Empty: \"\"\n").is_ok());
        assert!(load("ig:\n  dir: \"\"\n").is_ok());
        assert!(load("server:\n  host: \"0.0.0.0\"\n").is_ok());
    }
}
