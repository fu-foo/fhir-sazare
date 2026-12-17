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
    /// Access-token lifetime in seconds (default 300; 3600 at most, and
    /// over 300 noted at start).
    #[serde(default)]
    pub token_ttl_secs: Option<u64>,
    /// Registered backend-services clients allowed to obtain tokens.
    #[serde(default)]
    #[serde(deserialize_with = "section")]
    pub backend_clients: Vec<BackendClient>,
    /// The authorization server for people at a browser (SMART App Launch):
    /// login, consent, authorization codes. Off unless `enabled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<AuthorizationSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationSettings {
    /// The one line that opens the login and consent pages.
    #[serde(default)]
    pub enabled: bool,
    /// The apps that may ask a user for access.
    #[serde(default)]
    #[serde(deserialize_with = "section")]
    pub apps: Vec<AuthorizationApp>,
    /// The users who may log in and grant it.
    #[serde(default)]
    #[serde(deserialize_with = "section")]
    pub users: Vec<AuthorizationUser>,
    /// How many days after its consent a grant with `offline_access` ends
    /// (default 30; 1 to 365). A refresh doesn't move that end.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token_days: Option<u64>,
}

/// How an app authenticates at the token endpoint.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppAuthentication {
    /// By nothing but its `client_id`, and PKCE.
    #[default]
    Public,
    /// By an assertion signed with a key of `jwks` or `jwks_url`, and PKCE.
    Asymmetric,
}

impl AppAuthentication {
    fn is_public(&self) -> bool {
        *self == AppAuthentication::Public
    }
}

/// An app: public (it authenticates by PKCE alone) unless `auth` says
/// `asymmetric`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationApp {
    pub client_id: String,
    /// `public` (the default) or `asymmetric`.
    #[serde(default)]
    #[serde(skip_serializing_if = "AppAuthentication::is_public")]
    pub auth: AppAuthentication,
    /// For an asymmetric app: the URL serving its public JWKS.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jwks_url: Option<String>,
    /// For an asymmetric app: its public JWKS inline, as an alternative to
    /// `jwks_url`.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jwks: Option<serde_json::Value>,
    /// The name shown at consent.
    pub name: String,
    /// Where the launch page sends the browser to open the app for a
    /// patient (an EHR launch), with `iss` and `launch`. Without it the app
    /// isn't offered there.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_uri: Option<String>,
    /// Where the app may be sent back to: each compared with a request's
    /// `redirect_uri` as a whole string.
    #[serde(deserialize_with = "section")]
    pub redirect_uris: Vec<String>,
    /// The scopes the app may be granted: a listed scope covers a narrower
    /// one (`patient/*.rs` covers `patient/Observation.rs`).
    #[serde(default)]
    #[serde(deserialize_with = "section")]
    pub allowed_scopes: Vec<String>,
}

/// A user of the login page. Not a Basic user: the password opens the login
/// page only, never the API or the dashboard.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationUser {
    pub username: String,
    /// An Argon2 hash (`sazare-server auth hash-password`).
    pub password_hash: String,
    /// Who the user is in FHIR: `Patient/x` or `Practitioner/y`.
    pub fhir_user: String,
}

impl std::fmt::Debug for AuthorizationUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorizationUser").field("username", &self.username).field("fhir_user", &self.fhir_user).finish_non_exhaustive()
    }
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

        // Credentials: exactly one form each, hashed. A key or password written as
        // it is was accepted with a warning; a copy of config.yaml (a backup, a
        // repository, a support ticket) then held a working credential.
        // The image of this version: a hash made by it is one this server reads.
        const DOCKER: &str =
            concat!("with Docker: docker run --rm -i --entrypoint sazare-server ghcr.io/fu-foo/fhir-sazare:", env!("CARGO_PKG_VERSION"));
        for k in &config.auth.api_keys {
            // `key` is no longer read: each answer says what to write instead.
            let key = k.key.as_deref().filter(|v| !v.is_empty());
            match (key, &k.key_sha256) {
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
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "API key `{}` has both `key:` and `key_sha256:`: remove the `key:` line (plaintext is not read)",
                        k.name
                    )
                    .into())
                }
                (None, None) => {
                    return Err(format!(
                        "API key `{name}` has no `key_sha256:`: write the line that `sazare-server auth new-api-key \
                         {name}` prints (a new key), or `auth hash-key {name}` (a key you have; {DOCKER} auth \
                         hash-key {name}).",
                        name = k.name
                    )
                    .into())
                }
            }
        }
        for u in &config.auth.basic_auth {
            let password = u.password.as_deref().filter(|v| !v.is_empty());
            match (password, &u.password_hash) {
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
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "user `{}` has both `password:` and `password_hash:`: remove the `password:` line (plaintext is \
                         not read)",
                        u.username
                    )
                    .into())
                }
                (None, None) => {
                    return Err(format!(
                        "user `{user}` has no `password_hash:`: write the line that `sazare-server auth hash-password \
                         {user}` prints ({DOCKER} auth hash-password {user}).",
                        user = u.username
                    )
                    .into())
                }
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

        // A token is verified with one key. With two set, one was used and
        // the other silently not (jwk_url over secret over public_key_file),
        // so tokens `/token` signed with the secret failed beside a jwk_url.
        if let Some(jwt) = &config.auth.jwt {
            let set: Vec<&str> = [
                ("secret", jwt.secret.is_some()),
                ("public_key_file", jwt.public_key_file.is_some()),
                ("jwk_url", jwt.jwk_url.is_some()),
            ]
            .into_iter()
            .filter_map(|(k, on)| on.then_some(k))
            .collect();
            if set.len() > 1 {
                return Err(format!(
                    "auth.jwt sets {}: a token is verified with one key, so set one (the others would not be read)",
                    set.join(" and ")
                )
                .into());
            }
            if let Some(f) = &jwt.public_key_file {
                crate::auth::public_key(f)?;
            }
        }
        // `/token` signs the tokens it issues with auth.jwt.secret, and they
        // are verified with it: without it, every token request failed.
        if config.auth.smart.is_some() && config.auth.jwt.as_ref().is_none_or(|j| j.secret.is_none()) {
            return Err("auth.smart (the token endpoint, /token) signs the tokens it issues with auth.jwt.secret, \
                        and sazare verifies them with it: set auth.jwt.secret (not public_key_file or jwk_url)"
                .into());
        }
        // A client assertion's `aud` must name the token endpoint: with
        // neither setting giving it, `/token` refused every request (500),
        // and discovery advertised a URL it guessed from the request.
        if let Some(problem) = crate::smart::token_endpoint_problem(&config) {
            return Err(problem.into());
        }
        // One registration for a `client_id`: of two, the first found answered
        // every request and the second's keys and scopes were never read.
        if let Some(smart) = &config.auth.smart {
            let mut seen = std::collections::HashSet::new();
            for (i, c) in smart.backend_clients.iter().enumerate() {
                if !seen.insert(c.client_id.as_str()) {
                    return Err(format!(
                        "auth.smart.backend_clients[{i}] is a second registration of client_id `{}`: one client, one \
                         entry (the first was used and this one never read). Put its keys in the first entry's key \
                         set, or give it a client_id of its own",
                        c.client_id
                    )
                    .into());
                }
            }
        }
        if let Some(problem) = authorization_problem(&mut config) {
            return Err(problem.into());
        }
        // Backend Services tokens "SHALL be short-lived", and a token issued
        // can't be taken back: a life of a day or a year was taken as written.
        if let Some(ttl) = config.auth.smart.as_ref().and_then(|s| s.token_ttl_secs) {
            use sazare_authz::{TOKEN_LIFE_DEFAULT, TOKEN_LIFE_MAX};
            if ttl > TOKEN_LIFE_MAX {
                return Err(format!(
                    "auth.smart.token_ttl_secs is {ttl}: an access token lives {TOKEN_LIFE_MAX} seconds at most \
                     (SMART Backend Services: tokens are short-lived, {TOKEN_LIFE_DEFAULT} seconds or less advised; \
                     a token issued can't be taken back). A client asks for a new one when its token expires"
                )
                .into());
            }
            if ttl > TOKEN_LIFE_DEFAULT {
                config.notes.push(format!(
                    "auth.smart.token_ttl_secs is {ttl}: SMART Backend Services advises {TOKEN_LIFE_DEFAULT} seconds \
                     or less for an access token (one issued can't be taken back before it expires)"
                ));
            }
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

    /// The key the authorization server signs `id_token`s with. There only
    /// once the authorization server has been on.
    pub fn authz_key_path(&self) -> PathBuf {
        self.storage.data_dir.join(sazare_authz::idkey::FILE)
    }

    /// The authorization server's file: the grants that have a refresh
    /// token. There only once the authorization server has been on.
    pub fn authz_db_path(&self) -> PathBuf {
        self.storage.data_dir.join(sazare_authz::grants::FILE)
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
/// Why `auth.smart.authorization` can't be used as written, if it can't
/// (design/smart-authorization.md, §9); what is worth saying at start goes
/// to the configuration's notes.
fn authorization_problem(config: &mut ServerConfig) -> Option<String> {
    let smart = config.auth.smart.as_ref()?;
    let authorization = smart.authorization.as_ref()?;
    let at = "auth.smart.authorization";
    if !authorization.enabled {
        // Written and not switched on: the line forgotten is noticed.
        if !authorization.apps.is_empty() || !authorization.users.is_empty() {
            config.notes.push(format!(
                "{at} has apps or users and `enabled` is not true: the login and consent pages are off, and no app \
                 can ask a user for access (set {at}.enabled: true to open them)"
            ));
        }
        return None;
    }
    if authorization.apps.is_empty() || authorization.users.is_empty() {
        return Some(format!(
            "{at}.enabled is true with no {}: nobody could log in or no app could ask. Add them, or take `enabled` out",
            if authorization.apps.is_empty() { "app (`apps`)" } else { "user (`users`)" }
        ));
    }
    let jwt = config.auth.jwt.as_ref();
    let (Some(issuer), Some(audience)) = (jwt.and_then(|j| j.issuer.as_deref()), jwt.and_then(|j| j.audience.as_deref())) else {
        return Some(format!(
            "{at} needs auth.jwt.issuer (the URL its pages are served at: <issuer>/authorize) and auth.jwt.audience \
             (this server's FHIR base URL, which an authorization request names as `aud`)"
        ));
    };
    if reqwest::Url::parse(issuer).map_or(true, |u| !matches!(u.scheme(), "http" | "https") || u.host().is_none()) {
        return Some(format!("{at} needs auth.jwt.issuer to be the http(s) URL this server is reached at: <issuer>/authorize is where a user logs in"));
    }
    // A page of the operator's apps is the same origin as the login and
    // consent pages: its script could read their forms and post them.
    if config.apps.dir.is_some() {
        return Some(format!(
            "apps.dir and {at}.enabled are both set: apps served from /apps/ would share an origin with the login \
             and consent pages, and their script could read and post those forms. Serve the apps from another \
             server, or turn one of the two off"
        ));
    }
    // The same of a UI served from SAZARE_UI_DIR at /ui/: static pages with
    // scripts of their own, on the login page's origin.
    if std::env::var_os("SAZARE_UI_DIR").is_some_and(|dir| std::path::Path::new(&dir).is_dir()) {
        return Some(format!(
            "SAZARE_UI_DIR and {at}.enabled are both set: pages served from /ui/ would share an origin with the login \
             and consent pages, and their script could read and post those forms. Serve them from another \
             server, or turn one of the two off"
        ));
    }
    if let Some(days) = authorization.refresh_token_days
        && !(1..=365).contains(&days)
    {
        return Some(format!("{at}.refresh_token_days is {days}: a grant with offline_access lives 1 to 365 days after its consent (30 when not set)"));
    }
    let mut ids = std::collections::HashSet::new();
    for (i, app) in authorization.apps.iter().enumerate() {
        let here = format!("{at}.apps[{i}]");
        if app.client_id.trim().is_empty() || app.name.trim().is_empty() {
            return Some(format!("{here} needs a client_id and a name (shown to the user at consent)"));
        }
        if !ids.insert(app.client_id.as_str()) || smart.backend_clients.iter().any(|c| c.client_id == app.client_id) {
            return Some(format!("{here}: client_id `{}` is registered twice (among apps and backend_clients, a client_id names one client)", app.client_id));
        }
        // An id_token for such an app would carry the access tokens' audience.
        if app.client_id.trim_end_matches('/') == audience.trim_end_matches('/') {
            return Some(format!("{here}: a client_id can't be this server's FHIR base URL (auth.jwt.audience)"));
        }
        if app.redirect_uris.is_empty() {
            return Some(format!("{here} (`{}`) needs at least one redirect_uri", app.client_id));
        }
        for uri in &app.redirect_uris {
            if let Some(why) = redirect_uri_problem(uri) {
                return Some(format!("{here} (`{}`): redirect_uri `{uri}` {why}", app.client_id));
            }
        }
        if let Some(uri) = &app.launch_uri
            && let Some(why) = redirect_uri_problem(uri)
        {
            return Some(format!("{here} (`{}`): launch_uri `{uri}` {why}", app.client_id));
        }
        // The keys of an app that signs its requests: one source of them,
        // and none for an app that doesn't (they would never be asked for).
        match (app.auth, &app.jwks_url, &app.jwks) {
            (AppAuthentication::Public, None, None) => {}
            (AppAuthentication::Public, ..) => {
                return Some(format!(
                    "{here} (`{}`) has jwks or jwks_url and is a public app: write `auth: asymmetric` for an app that signs its \
                     token requests, or take the keys out",
                    app.client_id
                ));
            }
            (AppAuthentication::Asymmetric, None, None) => {
                return Some(format!("{here} (`{}`) is `auth: asymmetric` and has no keys: give it jwks_url or jwks", app.client_id));
            }
            (AppAuthentication::Asymmetric, Some(_), Some(_)) => {
                return Some(format!("{here} (`{}`) has both jwks_url and jwks: one says where its keys are", app.client_id));
            }
            (AppAuthentication::Asymmetric, Some(url), None) => {
                if let Some(why) = redirect_uri_problem(url) {
                    return Some(format!("{here} (`{}`): jwks_url `{url}` {why}", app.client_id));
                }
            }
            (AppAuthentication::Asymmetric, None, Some(jwks)) => {
                let keys = serde_json::from_value::<jsonwebtoken::jwk::JwkSet>(jwks.clone()).map(|set| set.keys.len());
                if !matches!(keys, Ok(n) if n > 0) {
                    return Some(format!("{here} (`{}`): jwks is not a JWK Set with a key in it ({{\"keys\": [...]}})", app.client_id));
                }
            }
        }
        for scope in &app.allowed_scopes {
            // A scope no token could use: said at start, not listed and
            // granted for nothing. (A query's parameters are looked at once
            // the server has loaded them: `authorization::scopes_that_grant_nothing`.)
            if let Some(why) = crate::auth::scope_shape_grants_nothing(scope) {
                return Some(format!("{here} (`{}`): the scope `{scope}` would grant nothing: {why}", app.client_id));
            }
            let known_later = ["profile"];
            if sazare_authz::scopes::parse(scope).is_some() || sazare_authz::scopes::OTHER_SCOPES.contains(&scope.as_str()) {
                continue;
            }
            if known_later.contains(&scope.as_str()) {
                // Listed and not granted: said, not dropped unseen.
                config.notes.push(format!(
                    "{here} (`{}`) lists the scope `{scope}`, which this version doesn't grant (an id_token \
                     here says who signed in and nothing of a profile): an app that asks for it gets its other scopes",
                    app.client_id
                ));
                continue;
            }
            return Some(format!("{here} (`{}`): `{scope}` is not a scope (e.g. patient/*.rs, user/Observation.rs, launch/patient)", app.client_id));
        }
    }
    let mut names = std::collections::HashSet::new();
    for (i, user) in authorization.users.iter().enumerate() {
        let here = format!("{at}.users[{i}]");
        if user.username.is_empty() || user.username.len() > sazare_authz::login::NAME_MAX_LEN {
            return Some(format!("{here} needs a username (of {} bytes at most)", sazare_authz::login::NAME_MAX_LEN));
        }
        if !names.insert(user.username.as_str()) {
            return Some(format!("{here}: username `{}` is there twice", user.username));
        }
        if !crate::auth::credentials::is_argon2_hash(&user.password_hash) {
            return Some(format!(
                "{here} (`{0}`): password_hash must be an Argon2 hash, as `sazare-server auth hash-password {0}` prints",
                user.username
            ));
        }
        if sazare_authz::scopes::FhirUser::parse(&user.fhir_user).is_none() {
            return Some(format!("{here} (`{}`): fhir_user must be `Patient/<id>` or `Practitioner/<id>`", user.username));
        }
    }
    // Plain HTTP is served when configured so (a trial on one machine, a
    // proxy that ends TLS in front): said, when the issuer isn't loopback.
    let url = reqwest::Url::parse(issuer).ok()?;
    let loopback = match url.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    };
    if url.scheme() == "http" && !loopback {
        config.notes.push(format!(
            "{at} is on and auth.jwt.issuer is http://: passwords, codes and tokens cross the network unencrypted \
             unless something in front of sazare ends TLS. SMART requires TLS"
        ));
    }
    None
}

/// Why a `redirect_uri` can't be registered: it is `https`, or `http` on a
/// loopback address (a native or local app), an absolute URL without a
/// fragment. No setting loosens this.
fn redirect_uri_problem(uri: &str) -> Option<&'static str> {
    let Ok(url) = reqwest::Url::parse(uri) else { return Some("is not an absolute URL") };
    if url.fragment().is_some() {
        return Some("has a fragment (RFC 6749 §3.1.2)");
    }
    let loopback = match url.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    };
    match url.scheme() {
        "https" if url.host().is_some() => None,
        "http" if loopback => None,
        "http" => Some("is http and not on a loopback address: https is required"),
        _ => Some("is not an https URL (or http on a loopback address)"),
    }
}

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
        // Each other way of writing it says what to write instead, and never
        // names `key`/`password` as something to set.
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for (yaml, want) in [
            (format!("api_keys:\n    - name: a\n      key: k\n      key_sha256: {sha}\n"), "remove the `key:` line"),
            ("api_keys:\n    - name: a\n".to_string(), "has no `key_sha256:`"),
            ("api_keys:\n    - name: a\n      key: \"\"\n".to_string(), "has no `key_sha256:`"),
            (format!("basic_auth:\n    - username: u\n      password: p\n      password_hash: \"{}\"\n", sazare_server_hash()), "remove the `password:` line"),
            ("basic_auth:\n    - username: u\n".to_string(), "has no `password_hash:`"),
        ] {
            let e = load(&format!("auth:\n  enabled: true\n  {yaml}")).unwrap_err();
            assert!(e.contains(want), "{want}: {e}");
            assert!(!e.contains("exactly one of"), "{e}");
        }
        assert!(e.contains(concat!("fhir-sazare:", env!("CARGO_PKG_VERSION"))), "the image of this version: {e}");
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
mod jwt_key_tests {
    use super::ServerConfig;

    fn load_in(dir: &std::path::Path, yaml: &str) -> Result<ServerConfig, String> {
        let path = dir.join("config.yaml");
        std::fs::write(&path, yaml).unwrap();
        ServerConfig::load(Some(path.to_str().unwrap())).map_err(|e| e.to_string())
    }

    const SECRET: &str = "secret: 0123456789abcdef0123456789abcdef";

    fn fixture(name: &str) -> String {
        format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    /// `auth.smart.authorization` (design/smart-authorization.md, §9): what
    /// start refuses, what it notes, and that written without `enabled` it
    /// is off.
    #[test]
    fn the_authorization_server_s_settings_are_checked_at_start() {
        let dir = tempfile::tempdir().unwrap();
        // A real Argon2 hash (`auth hash-password` makes them so).
        let hash = crate::auth::credentials::hash_password("pw").unwrap();
        // The settings with `lines` in place of the marked ones.
        let config = |top: &str, jwt: &str, enabled: &str, app: &str, user: &str| {
            format!(
                "{top}auth:\n  jwt:\n    {jwt}\n    {SECRET}\n  smart:\n    authorization:\n{enabled}      apps:\n{app}      users:\n{user}"
            )
        };
        let jwt = "issuer: \"https://fhir.example\"\n    audience: \"https://fhir.example\"";
        let on = "      enabled: true\n";
        let app = |client_id: &str, uris: &str, scopes: &str| {
            format!("        - client_id: \"{client_id}\"\n          name: \"An App\"\n          redirect_uris: {uris}\n          allowed_scopes: {scopes}\n")
        };
        let good_app = app("growth", "[\"https://app.example/cb\"]", "[\"launch/patient\", \"patient/*.rs\"]");
        let user = |name: &str, hash: &str, fhir_user: &str| {
            format!("        - username: \"{name}\"\n          password_hash: \"{hash}\"\n          fhir_user: \"{fhir_user}\"\n")
        };
        let good_user = user("amy", &hash, "Patient/amy");
        let load = |yaml: String| load_in(dir.path(), &yaml);

        // As the design's example has it: starts, on, nothing to note.
        let c = load(config("", jwt, on, &good_app, &good_user)).unwrap();
        assert!(crate::authorization::settings(&c).is_some());
        assert_eq!(crate::authorization::authorization_endpoint(&c).as_deref(), Some("https://fhir.example/authorize"));
        assert!(c.notes.is_empty(), "{:?}", c.notes);

        // Written without `enabled`, or with it false: starts, off, and says so.
        for enabled in ["", "      enabled: false\n"] {
            let c = load(config("", jwt, enabled, &good_app, &good_user)).unwrap();
            assert!(crate::authorization::settings(&c).is_none() && crate::authorization::authorization_endpoint(&c).is_none());
            assert!(c.notes.iter().any(|n| n.contains("`enabled` is not true") && n.contains("pages are off")), "{:?}", c.notes);
        }
        // Off and empty: nothing to say. And off, nothing of it is checked
        // (apps.dir beside it is fine).
        let c = load(format!("auth:\n  jwt:\n    {jwt}\n    {SECRET}\n  smart:\n    authorization:\n      enabled: false\n")).unwrap();
        assert!(c.notes.is_empty(), "{:?}", c.notes);
        std::fs::create_dir_all(dir.path().join("static")).unwrap();
        let apps_dir = "apps:\n  dir: static\n";
        assert!(load(config(apps_dir, jwt, "", &good_app, &good_user)).is_ok());

        // What start refuses, each by what the error says.
        let two_apps = format!("{good_app}{good_app}");
        let with_endpoint = "  smart:\n    token_endpoint: \"https://fhir.example/token\"\n".to_string();
        let two_users = format!("{good_user}{good_user}");
        let cases: Vec<(&str, String, &str)> = vec![
            ("on with no app", config("", jwt, on, "", &good_user).replace("      apps:\n", "      apps: []\n"), "enabled is true with no app"),
            ("on with no user", config("", jwt, on, &good_app, "").replace("      users:\n", "      users: []\n"), "enabled is true with no user"),
            ("apps.dir with it", config(apps_dir, jwt, on, &good_app, &good_user), "apps.dir and auth.smart.authorization.enabled are both set"),
            // (With the token endpoint given: without it the issuer is asked for that first.)
            ("no issuer", config("", "audience: \"https://fhir.example\"", on, &good_app, &good_user).replace("  smart:\n", &with_endpoint), "needs auth.jwt.issuer"),
            ("an issuer that is no URL", config("", "issuer: sazare\n    audience: \"https://fhir.example\"", on, &good_app, &good_user).replace("  smart:\n", &with_endpoint), "needs auth.jwt.issuer to be the http(s) URL"),
            ("an app twice", config("", jwt, on, &two_apps, &good_user), "client_id `growth` is registered twice"),
            ("a user twice", config("", jwt, on, &good_app, &two_users), "username `amy` is there twice"),
            ("a client_id that is the FHIR base", config("", jwt, on, &app("https://fhir.example/", "[\"https://app.example/cb\"]", "[]"), &good_user), "can't be this server's FHIR base URL"),
            ("no redirect_uri", config("", jwt, on, &app("growth", "[]", "[]"), &good_user), "needs at least one redirect_uri"),
            ("an http redirect_uri", config("", jwt, on, &app("growth", "[\"http://app.example/cb\"]", "[]"), &good_user), "is http and not on a loopback address"),
            ("a redirect_uri with a fragment", config("", jwt, on, &app("growth", "[\"https://app.example/cb#x\"]", "[]"), &good_user), "has a fragment"),
            ("a custom scheme", config("", jwt, on, &app("growth", "[\"com.example.app:/cb\"]", "[]"), &good_user), "is not an https URL"),
            ("a relative redirect_uri", config("", jwt, on, &app("growth", "[\"/cb\"]", "[]"), &good_user), "is not an absolute URL"),
            ("not a scope", config("", jwt, on, &app("growth", "[\"https://app.example/cb\"]", "[\"patient/*.sr\"]"), &good_user), "`patient/*.sr` is not a scope"),
            ("a wildcard with a query", config("", jwt, on, &app("growth", "[\"https://app.example/cb\"]", "[\"patient/*.rs?category=a\"]"), &good_user), "is not a scope"),
            ("a plaintext password", config("", jwt, on, &good_app, &user("amy", "pw", "Patient/amy")), "password_hash must be an Argon2 hash"),
            ("a user who is no patient or practitioner", config("", jwt, on, &good_app, &user("amy", &hash, "RelatedPerson/x")), "fhir_user must be `Patient/<id>` or `Practitioner/<id>`"),
            ("a user who is a URL", config("", jwt, on, &good_app, &user("amy", &hash, "https://fhir.example/Patient/amy")), "fhir_user must be"),
            ("a user with no name", config("", jwt, on, &good_app, &user("", &hash, "Patient/amy")), "username"),
        ];
        for (what, yaml, said) in cases {
            let e = load(yaml).unwrap_err();
            assert!(e.contains(said), "{what}: {e}");
            assert!(!e.contains(&hash), "{what}: the hash in the error: {e}");
        }
        // An app whose client_id is a backend client's too.
        let both = config("", jwt, on, &good_app, &good_user)
            + "    backend_clients:\n      - client_id: growth\n        jwks_url: \"https://c.example/jwks\"\n        allowed_scopes: [\"system/*.rs\"]\n";
        assert!(load(both).unwrap_err().contains("client_id `growth` is registered twice"));
        // With an identity provider's keys: one issuer of people's tokens
        // (auth.smart signs with the secret, and one key is set, not two).
        let with_idp = config("", &format!("{jwt}\n    jwk_url: https://idp.example/certs"), on, &good_app, &good_user);
        assert!(load(with_idp).is_err());

        // Loopback http is a local app's; and what is listed and not
        // granted yet is said, not dropped unseen.
        let local = app("growth", "[\"http://127.0.0.1:4000/cb\", \"http://localhost/cb\", \"http://[::1]:9/cb\"]", "[\"openid\", \"fhirUser\", \"offline_access\", \"online_access\", \"launch\", \"launch/encounter\", \"profile\", \"patient/*.rs\"]");
        let c = load(config("", jwt, on, &local, &good_user)).unwrap();
        // (`openid`, `fhirUser`, `offline_access`, `online_access`, `launch`
        // and `launch/encounter` are granted: nothing to say.)
        assert!(c.notes.iter().any(|n| n.contains("`profile`") && n.contains("doesn't grant")), "{:?}", c.notes);
        assert_eq!(c.notes.len(), 1, "{:?}", c.notes);
        // Where the launch page sends the browser: https, or http on a
        // loopback address, as a redirect_uri.
        let launch = |uri: &str| load(config("", jwt, on, &format!("{good_app}          launch_uri: \"{uri}\"\n"), &good_user));
        assert_eq!(launch("https://app.example/launch").unwrap().auth.smart.unwrap().authorization.unwrap().apps[0].launch_uri.as_deref(), Some("https://app.example/launch"));
        assert!(launch("http://localhost:4567/launch").is_ok());
        for (bad, said) in [("http://app.example/launch", "https is required"), ("launch", "not an absolute URL"), ("https://app.example/launch#x", "fragment")] {
            let e = launch(bad).unwrap_err();
            assert!(e.contains("launch_uri") && e.contains(said), "{bad}: {e}");
        }
        // An app that signs its token requests: one source of keys, and
        // none for an app that doesn't.
        let jwk = r#"{"kty":"RSA","alg":"RS384","kid":"k","n":"2vD05j6ZZjXPw-Z8lc_6xFwfpFGKOjt3d6I-bGNCccA","e":"AQAB"}"#;
        let with = |more: &str| load(config("", jwt, on, &format!("{good_app}{more}"), &good_user));
        let app_of = |c: ServerConfig| c.auth.smart.unwrap().authorization.unwrap().apps.remove(0);
        assert_eq!(app_of(with("").unwrap()).auth, super::AppAuthentication::Public);
        assert_eq!(app_of(with("          auth: public\n").unwrap()).auth, super::AppAuthentication::Public);
        let inline = with(&format!("          auth: asymmetric\n          jwks: {{\"keys\": [{jwk}]}}\n")).unwrap();
        assert_eq!(app_of(inline).auth, super::AppAuthentication::Asymmetric);
        assert!(with("          auth: asymmetric\n          jwks_url: \"https://app.example/jwks.json\"\n").is_ok());
        assert!(with("          auth: asymmetric\n          jwks_url: \"http://localhost:4567/jwks.json\"\n").is_ok());
        for (what, more, said) in [
            ("asymmetric with no keys", "          auth: asymmetric\n".to_string(), "has no keys"),
            ("both sources", format!("          auth: asymmetric\n          jwks_url: \"https://a.example/j\"\n          jwks: {{\"keys\": [{jwk}]}}\n"), "both jwks_url and jwks"),
            ("keys on a public app", "          jwks_url: \"https://a.example/j\"\n".to_string(), "is a public app"),
            ("inline keys on a public app", format!("          auth: public\n          jwks: {{\"keys\": [{jwk}]}}\n"), "is a public app"),
            ("an empty key set", "          auth: asymmetric\n          jwks: {\"keys\": []}\n".to_string(), "not a JWK Set with a key"),
            ("not a key set", "          auth: asymmetric\n          jwks: \"keys\"\n".to_string(), "not a JWK Set with a key"),
            ("keys over plain http", "          auth: asymmetric\n          jwks_url: \"http://app.example/j\"\n".to_string(), "https is required"),
            ("keys at no URL", "          auth: asymmetric\n          jwks_url: \"jwks.json\"\n".to_string(), "not an absolute URL"),
        ] {
            let e = with(&more).unwrap_err();
            assert!(e.contains(said) && e.contains("`growth`"), "{what}: {e}");
        }
        // Another word for `auth` is no setting (a secret is not built).
        assert!(with("          auth: symmetric\n").is_err());
        // How long an offline_access grant lives: 1 to 365 days.
        let days = |n: &str| load(config("", jwt, on, &good_app, &format!("{good_user}      refresh_token_days: {n}\n")));
        for bad in ["0", "366", "100000"] {
            let e = days(bad).unwrap_err();
            assert!(e.contains("refresh_token_days") && e.contains("1 to 365"), "{bad}: {e}");
        }
        for fine in ["1", "30", "365"] {
            assert_eq!(days(fine).unwrap().auth.smart.unwrap().authorization.unwrap().refresh_token_days, fine.parse().ok(), "{fine}");
        }
        assert!(days("-1").is_err() && days("thirty").is_err());
        // An http issuer that isn't this machine: started, and said.
        let http = "issuer: \"http://fhir.example\"\n    audience: \"http://fhir.example\"";
        let c = load(config("", http, on, &good_app, &good_user)).unwrap();
        assert!(c.notes.iter().any(|n| n.contains("unencrypted")), "{:?}", c.notes);
        let local = "issuer: \"http://localhost:8080\"\n    audience: \"http://localhost:8080\"";
        assert!(load(config("", local, on, &good_app, &good_user)).unwrap().notes.is_empty());
    }

    /// One key verifies a token: two were taken in an order (jwk_url, secret,
    /// public_key_file) and the other silently not read.
    #[test]
    fn one_key_is_set_not_two() {
        let dir = tempfile::tempdir().unwrap();
        let pem = format!("public_key_file: \"{}\"", fixture("test-rsa-pub.pem"));
        let url = "jwk_url: https://idp.example/certs";
        for (a, b, names) in [
            (SECRET, url, "secret and jwk_url"),
            (SECRET, pem.as_str(), "secret and public_key_file"),
            (pem.as_str(), url, "public_key_file and jwk_url"),
        ] {
            let e = load_in(dir.path(), &format!("auth:\n  jwt:\n    audience: a\n    {a}\n    {b}\n")).unwrap_err();
            assert!(e.contains(&format!("auth.jwt sets {names}: a token is verified with one key")), "{e}");
        }
        for one in [SECRET, url, pem.as_str()] {
            assert!(load_in(dir.path(), &format!("auth:\n  jwt:\n    audience: a\n    {one}\n")).is_ok(), "{one}");
        }
    }

    /// The key file is read at start: RSA, EC and Ed25519 public keys (or a
    /// certificate) verify; a file
    /// missing or holding no public key stops sazare, instead of every
    /// request answering 500.
    #[test]
    fn the_public_key_file_is_read_at_start() {
        let dir = tempfile::tempdir().unwrap();
        let with = |f: &str| format!("auth:\n  jwt:\n    audience: a\n    public_key_file: \"{f}\"\n");
        // A certificate holds a public key, and is taken for it.
        for ok in ["test-rsa-pub.pem", "test-ec-pub.pem", "test-ed25519-pub.pem", "test-cert.pem"] {
            assert!(load_in(dir.path(), &with(&fixture(ok))).is_ok(), "{ok}");
        }
        let junk = dir.path().join("junk.pem");
        std::fs::write(&junk, "-----BEGIN PUBLIC KEY-----\nbm90IGEga2V5\n-----END PUBLIC KEY-----\n").unwrap();
        let e = load_in(dir.path(), &with(junk.to_str().unwrap())).unwrap_err();
        assert!(e.contains("holds no RSA, EC or Ed25519 public key in PEM"), "{e}");
        let e = load_in(dir.path(), &with("no-such.pem")).unwrap_err();
        assert!(e.contains("auth.jwt.public_key_file") && e.contains("can't be read"), "{e}");
    }

    /// auth.smart without a token endpoint (neither auth.smart.token_endpoint
    /// nor auth.jwt.issuer): `/token` refused every request.
    #[test]
    fn the_token_endpoint_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let e = load_in(dir.path(), &format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_ttl_secs: 60\n")).unwrap_err();
        assert!(e.contains("auth.smart needs its token endpoint's URL"), "{e}");
        let by_issuer = format!("auth:\n  jwt:\n    audience: a\n    issuer: https://fhir.example\n    {SECRET}\n  smart:\n    token_ttl_secs: 60\n");
        let c = load_in(dir.path(), &by_issuer).unwrap();
        assert_eq!(crate::smart::token_endpoint(&c).as_deref(), Some("https://fhir.example/token"));
        // A trailing / of the issuer isn't doubled.
        let c = load_in(dir.path(), &by_issuer.replace("https://fhir.example", "https://fhir.example/")).unwrap();
        assert_eq!(crate::smart::token_endpoint(&c).as_deref(), Some("https://fhir.example/token"));
        // An issuer needn't be a URL, but the token endpoint must be one.
        let e = load_in(dir.path(), &by_issuer.replace("https://fhir.example", "sazare")).unwrap_err();
        assert!(e.contains("the token endpoint (auth.jwt.issuer + /token: sazare/token) is not an absolute http(s) URL"), "{e}");
        for bad in ["/token", "fhir.example/token", "ftp://fhir.example/token"] {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"{bad}\"\n");
            let e = load_in(dir.path(), &yaml).unwrap_err();
            assert!(e.contains("(auth.smart.token_endpoint") && e.contains("is not an absolute http(s) URL"), "{bad}: {e}");
        }
        // `/token` added to an issuer with a query or fragment landed in it,
        // and passed as a URL.
        // Shown up to the query or fragment: what follows may be a key.
        for (issuer, said) in [("https://fhir.example/?a=b", "https://fhir.example/?…)"), ("https://fhir.example#f", "https://fhir.example#…)")] {
            let e = load_in(dir.path(), &by_issuer.replace("https://fhir.example", issuer)).unwrap_err();
            assert!(e.contains(said) && e.contains("has a query or fragment") && !e.contains("a=b"), "{issuer}: {e}");
        }
        // Credentials are refused, whatever else is wrong with the URL (a
        // query, a fragment, another scheme), and never shown.
        for bad in ["https://u:secretpw@fhir.example/token", "https://u:secretpw@fhir.example/token?a=1",
            "https://u:secretpw@fhir.example/token#f", "ftp://u:secretpw@fhir.example/token",
            "https://:secretpw@fhir.example/token", "https://u@fhir.example/token"] {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"{bad}\"\n");
            let e = load_in(dir.path(), &yaml).unwrap_err();
            assert!(e.contains("(auth.smart.token_endpoint) holds credentials") && !e.contains("secretpw"), "{bad}: {e}");
        }
        // A URL that doesn't parse is shown only when it holds none of `:`,
        // `@` and `%`; else the parser's reason, which never quotes it. A
        // secret can be written in more ways than can be found: a `/` in a
        // password (base64) ends the authority, `%40`, `%3A` or a full-width
        // `@` don't parse as credentials, a broken `://` hides them all.
        for (bad, reason) in [("https://u:secretpw@fhir example/token", "a host that isn't a valid domain name"),
            ("https://u:SE/CRETpw@h/token", "a port that isn't a number up to 65535"), ("https://u:SE?CRETpw@h/token", "a port that isn't a number up to 65535"),
            ("https://u:SE#CRETpw@h/token", "a port that isn't a number up to 65535"), ("https://u:SE\\\\CRETpw@h/token", "a port that isn't a number up to 65535"),
            ("https://user:secretpw%40h/token", "a port that isn't a number up to 65535"), ("https://user%3Asecretpw%40h/token", "a host that isn't a valid domain name"),
            ("https://u:secretpw\u{FF20}h/token", "a port that isn't a number up to 65535"), ("https://u:secretpw\u{FE6B}h/token", "a port that isn't a number up to 65535"),
            ("https:/u:secretpw%40h/token", "a port that isn't a number up to 65535"), ("https:\\\\u:secretpw%40h/token", "a port that isn't a number up to 65535"),
            ("https:u:secretpw%40h/token", "a port that isn't a number up to 65535"),
            ("https://fhir.example:99999/token", "a port that isn't a number up to 65535"), ("https://[::1/token", "an invalid IPv6 address")] {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"{bad}\"\n");
            let e = load_in(dir.path(), &yaml).unwrap_err();
            assert!(e.contains("(auth.smart.token_endpoint, which doesn't parse: ") && e.contains(reason)
                && e.contains("is not an absolute http(s) URL") && !e.contains("CRET") && !e.contains("secretpw"), "{bad}: {e}");
        }
        // Shown whole only when every character is an ASCII letter, digit or
        // one of `-._~/`: a full-width `：` or `＠`, or a `:` left out, made
        // these not parse, with a secret or a key in them.
        for bad in ["https\u{FF1A}//u\u{FF1A}secretpw\u{FF20}h/token", "https//h/token?key=secretpw",
            "https\u{FF1A}//h/token?key=secretpw", "//h/token?key=secretpw", "h/token#secretpw"] {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"{bad}\"\n");
            let e = load_in(dir.path(), &yaml).unwrap_err();
            assert!(e.contains("(auth.smart.token_endpoint, which doesn't parse: no scheme (such as https://))")
                && !e.contains("secretpw"), "{bad}: {e}");
        }
        // One that parses but isn't http(s) is named by its scheme only when
        // that is a well-known one: a scheme can be any letters.
        for (bad, said) in [("sazare:secretpw%40x", "another scheme's"), ("u:secretpw@https://h/token", "another scheme's"),
            ("u:secretpw%40h/token", "another scheme's"), ("SECRETpw://h/token", "another scheme's"), ("ftp://fhir.example/token", "a ftp: URL")] {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"{bad}\"\n");
            let e = load_in(dir.path(), &yaml).unwrap_err();
            assert!(e.contains(&format!("(auth.smart.token_endpoint, {said}) is not an absolute http(s) URL"))
                && !e.to_lowercase().contains("secretpw"), "{bad}: {e}");
        }
        // Written with no host (`scheme:///…`): the parser reads the path's
        // first part as the host (`http:///token` was published as
        // `http://token/`). Refused, without echoing that host.
        // Mixed `/` and `\` count alike: three or more leave no host. The
        // message shows them as written (tabs dropped), not as `///`.
        for (bad, shown) in [
            ("http:///token", "http:///"),
            ("https:///\\\\fhir.example/token", "https:///\\"),
            ("https://\\\\fhir.example/token", "https://\\"),
            ("http:///SECRETpw/token", "http:///"),
            ("https:\\\\\\\\\\\\fhir.example/token", "https:\\\\\\"),
            ("https:\\\\//fhir.example/token", "https:\\//"),
            ("https:/\\\\/fhir.example/token", "https:/\\/"),
            ("https:\\\\\\\\/fhir.example/token", "https:\\\\/"),
            ("https:\\t\\\\\\\\\\\\fhir.example/token", "https:\\\\\\"),
            ("http:\\\\\\\\\\\\SECRETpw/token", "http:\\\\\\"),
        ] {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"{bad}\"\n");
            let e = load_in(dir.path(), &yaml).unwrap_err();
            assert!(e.contains(&format!("(auth.smart.token_endpoint) is written `{shown}…`, three or more"))
                && !e.to_lowercase().contains("secretpw"), "{bad}: {e}");
        }
        // Not written scheme://host but fixed up by the parser to the host
        // meant: 0.32.5 to 0.32.x started with these and noted that 0.33.0
        // would refuse them. Two separators other than `//` are among them.
        for bad in ["https:/fhir.example/token", "https:fhir.example/token", "https:\\\\fhir.example/token",
            "https:/\\\\fhir.example/token", "https://fhir.example\\\\token", "https://fhir.example/a\\\\b/token",
            "https:\\\\\\\\fhir.example/token", "https:\\\\/fhir.example/token"] {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"{bad}\"\n");
            let e = load_in(dir.path(), &yaml).unwrap_err();
            assert!(e.contains("(auth.smart.token_endpoint) is not written `https://host/…`")
                && e.contains("reads it as https://fhir.example/"), "{bad}: {e}");
        }
        let c = load_in(dir.path(), &by_issuer).unwrap();
        assert!(!c.notes.iter().any(|n| n.contains("token endpoint")), "{:?}", c.notes);
        // That message shows the URL as read, so it is never the one given
        // for a URL with credentials or a query.
        for bad in ["https:/u:secretpw@fhir.example/token", "https://fhir.example/to\\\\ken?key=secretpw"] {
            let mut c = load_in(dir.path(), &by_issuer).unwrap();
            c.auth.smart.as_mut().unwrap().token_endpoint = Some(bad.replace("\\\\", "\\"));
            let e = crate::smart::token_endpoint_problem(&c).unwrap();
            assert!(!e.contains("secretpw") && !e.contains("is not written"), "{bad}: {e}");
        }
        // A key in the query is not shown either.
        let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"https://h/token?key=secretpw\"\n");
        let e = load_in(dir.path(), &yaml).unwrap_err();
        assert!(e.contains("(auth.smart.token_endpoint: https://h/token?…) has a query or fragment") && !e.contains("secretpw"), "{e}");
        // Up to the query or fragment only if every character there is
        // allowed: a control character (an ESC for the terminal), a DEL or a
        // full-width one leaves the URL out.
        for bad in ["https://h/to\\x01ken?x=1", "https://h/a\\e[31mRED\\e[0m?x=1", "https://h/to\\x7Fken#f",
            "https://h/u:pw\u{FF20}h2?x=1", "https://h/to%41ken?x=1"] {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"{bad}\"\n");
            let e = load_in(dir.path(), &yaml).unwrap_err();
            assert!(e.contains("(auth.smart.token_endpoint) has a query or fragment") && !e.contains("https://h"), "{bad}: {e:?}");
        }
        // Without the tabs and spaces the parser drops.
        let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"\\thttps://h/to\\tken?key=secretpw \"\n");
        let e = load_in(dir.path(), &yaml).unwrap_err();
        assert!(e.contains("(auth.smart.token_endpoint: https://h/token?…) has a query or fragment"), "{e}");
        let e = load_in(dir.path(), &by_issuer.replace("https://fhir.example", "https://u:secretpw@fhir.example")).unwrap_err();
        assert!(e.contains("(auth.jwt.issuer + /token) holds credentials") && !e.contains("secretpw"), "{e}");
        // The message names the URL as written, not its normal form.
        let e = load_in(dir.path(), &by_issuer.replace("https://fhir.example", "HTTPS://Fhir.Example?")).unwrap_err();
        assert!(e.contains("(auth.jwt.issuer + /token: HTTPS://Fhir.Example?…) has a query or fragment"), "{e}");
        // Published and compared in the URL's normal form.
        let c = load_in(dir.path(), &by_issuer.replace("https://fhir.example", "HTTPS://Fhir.Example:443/")).unwrap();
        assert_eq!(crate::smart::token_endpoint(&c).as_deref(), Some("https://fhir.example/token"));
        // The normal form is the WHATWG URL's: each change UPGRADING lists.
        for (written, normal) in [
            ("https://fhir.example/a/../token", "https://fhir.example/token"),
            ("https://fhir.example/./token", "https://fhir.example/token"),
            ("https://\u{30C6}\u{30B9}\u{30C8}.example/token", "https://xn--zckzah.example/token"),
            ("https://[2001:DB8::0001]/token", "https://[2001:db8::1]/token"),
            ("https://127.1/token", "https://127.0.0.1/token"),
            ("https://fhir.example/\u{30C8}", "https://fhir.example/%E3%83%88"),
            ("https://fhir.example/a b/token", "https://fhir.example/a%20b/token"),
            (" https://fhir.example/token ", "https://fhir.example/token"),
            ("https://fhir.example/to\\tken\\n", "https://fhir.example/token"),
        ] {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: \"{written}\"\n");
            let c = load_in(dir.path(), &yaml).unwrap();
            assert_eq!(crate::smart::token_endpoint(&c).as_deref(), Some(normal), "{written}");
        }
    }

    /// A Backend Services token is short-lived: a life over an hour is
    /// refused at start (it was taken as written, a year too), one over
    /// SMART's five minutes is noted.
    ///
    /// requirement: backend-services-261
    #[test]
    fn a_backend_services_token_is_short_lived() {
        let dir = tempfile::tempdir().unwrap();
        let with = |ttl: &str| {
            let yaml = format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n  smart:\n    token_endpoint: https://fhir.example/token\n{ttl}");
            load_in(dir.path(), &yaml)
        };
        let noted = |c: &ServerConfig| c.notes.iter().any(|n| n.contains("auth.smart.token_ttl_secs"));
        for over in ["3601", "86400", "31536000", "18446744073709551615"] {
            let e = with(&format!("    token_ttl_secs: {over}\n")).unwrap_err();
            assert!(e.contains(&format!("auth.smart.token_ttl_secs is {over}")) && e.contains("3600 seconds at most"), "{over}: {e}");
        }
        for advised_against in ["301", "3600"] {
            let c = with(&format!("    token_ttl_secs: {advised_against}\n")).unwrap();
            assert!(noted(&c), "{advised_against}: {:?}", c.notes);
        }
        for fine in ["    token_ttl_secs: 1\n", "    token_ttl_secs: 300\n", ""] {
            assert!(!noted(&with(fine).unwrap()), "{fine}");
        }
    }

    /// `/token` signs with auth.jwt.secret: auth.smart without it answered
    /// every token request with a 500.
    #[test]
    fn the_token_endpoint_needs_the_secret() {
        let dir = tempfile::tempdir().unwrap();
        let smart = "  smart:\n    token_endpoint: https://fhir.example/token\n";
        let e = load_in(dir.path(), &format!("auth:\n{smart}")).unwrap_err();
        assert!(e.contains("auth.smart (the token endpoint, /token) signs the tokens it issues with auth.jwt.secret"), "{e}");
        let e = load_in(dir.path(), &format!("auth:\n  jwt:\n    audience: a\n    jwk_url: https://idp.example/certs\n{smart}")).unwrap_err();
        assert!(e.contains("set auth.jwt.secret"), "{e}");
        assert!(load_in(dir.path(), &format!("auth:\n  jwt:\n    audience: a\n    {SECRET}\n{smart}")).is_ok());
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
        for apps in ["\".\"", d.path().to_str().map(|p| format!("\"{p}\"")).unwrap().as_str()] {
            let e = load_in(d.path(), &format!("storage:\n  data_dir: data\napps:\n  dir: {apps}\n")).unwrap_err();
            assert!(e.contains("holds storage.data_dir"), "{apps}: {e}");
        }
        // "" (the config file's directory) is refused before, as empty.
        let e = load_in(d.path(), "storage:\n  data_dir: data\napps:\n  dir: \"\"\n").unwrap_err();
        assert!(e.contains("apps.dir written as \"\""), "{e}");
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
