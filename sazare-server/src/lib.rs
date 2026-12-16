//! fhir-sazare - Lightweight FHIR Server
//!
//! A portable FHIR R4 server with JP-Core support.

/// Create `path` and its missing parents readable by the owner only (0700 on
/// Unix): they hold patient data. Existing directories keep their mode — an
/// operator's choice.
pub fn create_private_dir(path: &std::path::Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(path)
}

pub mod audit;
pub mod auth;
pub mod bulk;
pub mod bulk_export;
pub mod bundle;
pub mod compartment_check;
pub mod apps;
pub mod config;
pub mod consistency;
pub mod dashboard;
pub mod demo;
pub mod handlers;
pub mod index_generation;
pub mod metrics;
pub mod authorization;
pub mod smart;
pub mod subscription;
pub mod test_hooks;
pub mod tls;
pub mod webhook;
pub mod write;
pub mod websocket;

use axum::{
    http::Method,
    routing::{get, post},
    Router,
};
use sazare_core::{
    validation::{ProfileRegistry, TerminologyRegistry},
    CompartmentDef, SearchParamRegistry, SearchQuery,
};
use sazare_store::{AuditLog, SearchExecutor, SearchIndex, SqliteStore};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::Mutex;
use tower_http::{
    cors::{Any, CorsLayer},
    limit::RequestBodyLimitLayer,
    trace::TraceLayer,
};

/// Application state
pub struct AppState {
    pub store: SqliteStore,
    pub index: Mutex<SearchIndex>,
    /// Read-only connections for searches (empty: searches use `index`).
    pub index_readers: Readers,
    /// The index generation in use (see `index_generation`).
    pub index_file: std::sync::RwLock<std::path::PathBuf>,
    /// Held (shared) by every write across its index and store steps; taken
    /// exclusively by an index switch, so no write is between the two.
    pub write_gate: tokio::sync::RwLock<()>,
    /// Writes running apart from their connection ([`detach_writes`]); a
    /// stop waits for them as for the requests still connected.
    pub detached: Detached,
    /// A background index rebuild, if one runs.
    pub rebuild: index_generation::RebuildStatus,
    pub audit: Arc<Mutex<AuditLog>>,
    pub config: config::ServerConfig,
    pub profile_registry: ProfileRegistry,
    pub terminology_registry: TerminologyRegistry,
    pub search_param_registry: SearchParamRegistry,
    pub compartment_def: CompartmentDef,
    pub jwk_cache: tokio::sync::RwLock<auth::JwkCache>,
    /// Discovered static apps (served under /apps/, without auth)
    pub app_names: Vec<String>,
    /// Live WebSocket clients bound to Subscriptions (R4 websocket channel)
    pub ws_registry: Arc<websocket::WsRegistry>,
    /// Lifecycle webhook dispatcher (BundleCreated / TaskCompleted)
    pub webhook: Arc<webhook::WebhookManager>,
    /// In-flight async Bulk Data export jobs
    pub export_jobs: Arc<bulk_export::ExportJobs>,
    /// The client assertions `/token` has taken, each for one use: see
    /// [`smart::SeenAssertions`].
    pub seen_jti: smart::SeenAssertions,
    /// The authorization server's sessions, logins and codes (in memory).
    pub authorization: authorization::Authorization,
    /// One write at a time per resource (update, patch): see [`ResourceLocks`].
    pub resource_locks: ResourceLocks,
    /// Resources the index couldn't be brought to what the store holds: see
    /// [`Unindexed`].
    pub unindexed: Unindexed,
}

/// The resources whose index entries couldn't be made to follow the store (a
/// read of the store or a write to the index failed): the store has a write
/// the index doesn't hold. Each is indexed again by the next write to it, or
/// by [`consistency::mark`], which doesn't move the point the index matches
/// past them while any is left (else a crash then would leave nothing to find
/// them by). Changed under the index's lock.
#[derive(Default)]
pub struct Unindexed(std::sync::Mutex<std::collections::BTreeSet<(String, String)>>);

impl Unindexed {
    pub(crate) fn set(&self, resource_type: &str, id: &str, unindexed: bool) {
        let mut set = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let key = (resource_type.to_string(), id.to_string());
        if unindexed {
            set.insert(key);
        } else {
            set.remove(&key);
        }
    }

    /// Those left, in order.
    pub fn list(&self) -> Vec<(String, String)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
    }
}

/// A lock per resource (`Type/id`), so concurrent updates of one resource go
/// one after another instead of racing to its compare-and-swap (where all
/// but one lose and retry). Entries go when nobody holds or waits for them.
#[derive(Default)]
pub struct ResourceLocks {
    locks: std::sync::Mutex<std::collections::HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
}

impl ResourceLocks {
    pub async fn lock(&self, resource_type: &str, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(|e| e.into_inner());
            let key = format!("{resource_type}/{id}");
            match locks.get(&key).and_then(std::sync::Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    locks.retain(|_, w| w.strong_count() > 0);
                    let lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));
                    locks.insert(key, std::sync::Arc::downgrade(&lock));
                    lock
                }
            }
        };
        lock.lock_owned().await
    }
}

/// Conditional create result
pub enum ConditionalResult {
    NoMatch,
    Exists(Value),
    MultipleMatches,
    SearchError(String),
    /// The caller may not search the type, so can't match on it (403).
    NoSearch(String),
}

/// The HTTP client for outbound calls to configured services (JWKS, webhooks):
/// bounded connect and total timeouts, so a slow or silent remote can't hold
/// requests — or locks — indefinitely.
pub(crate) fn http_client() -> &'static reqwest::Client {
    static C: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_default()
    })
}

/// The swappable pool of read-only index connections: an index switch
/// replaces it; searches in flight keep the pool they started with.
pub struct Readers {
    current: std::sync::RwLock<Arc<sazare_store::IndexReaders>>,
    capacity: usize,
    /// One permit per reader: a search waits here (async) for a free reader
    /// before it takes a blocking thread, so a long search on one reader
    /// doesn't hold up a short one that another free reader could serve, and
    /// blocked searches don't pile up on the blocking thread pool.
    permits: tokio::sync::Semaphore,
}

impl Readers {
    pub fn new(readers: sazare_store::IndexReaders) -> Self {
        let capacity = readers.len().max(2);
        let permits = tokio::sync::Semaphore::new(readers.len().max(1));
        Self { current: std::sync::RwLock::new(Arc::new(readers)), capacity, permits }
    }
    pub fn current(&self) -> Arc<sazare_store::IndexReaders> {
        self.current.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// Install `new`; returns the previous pool (still used by searches in flight).
    pub fn replace(&self, new: sazare_store::IndexReaders) -> Arc<sazare_store::IndexReaders> {
        std::mem::replace(&mut *self.current.write().unwrap_or_else(|e| e.into_inner()), Arc::new(new))
    }
    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

impl AppState {
    /// The index file in use.
    pub fn index_path(&self) -> std::path::PathBuf {
        self.index_file.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn set_index_path(&self, path: std::path::PathBuf) {
        *self.index_file.write().unwrap_or_else(|e| e.into_inner()) = path;
    }
}

/// Run a search-side closure on a read-only index connection, off the async
/// workers: SQLite calls block, and a long one (an exact total over millions
/// of matches) must not hold up other requests — nor, with a reader, the
/// writer. Without readers (in-memory index) the writer connection is used.
pub async fn with_index_reader<T, F>(state: &Arc<AppState>, f: F) -> T
where
    T: Send + 'static,
    F: FnOnce(&AppState, &SearchIndex) -> T + Send + 'static,
{
    let permit = state.index_readers.permits.acquire().await.expect("reader permits");
    let st = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let readers = st.index_readers.current();
        match readers.get() {
            Some(reader) => f(&st, &reader),
            None => {
                let writer = st.index.blocking_lock();
                f(&st, &writer)
            }
        }
    })
    .await
    .expect("search task panicked");
    drop(permit);
    result
}

/// The subset of `ids` (matches of a conditional interaction) the caller may
/// see. A compartment-restricted user must not learn about — let alone get
/// back — another patient's resources through If-None-Exist or a conditional
/// update/delete, so matches outside the compartment don't count.
pub fn visible_matches(
    state: &AppState,
    executor: &SearchExecutor<'_>,
    auth_user: Option<&auth::AuthUser>,
    resource_type: &str,
    ids: Vec<String>,
) -> Result<Vec<String>, String> {
    if !auth_user.is_some_and(|u| u.compartment_restricted(resource_type, 's')) {
        return Ok(ids);
    }
    // In chunks, keeping only ids, so a broad match set isn't held in memory.
    let mut visible = Vec::new();
    for chunk in ids.chunks(500) {
        let resources = executor.load_resources(resource_type, chunk)?;
        visible.extend(
            compartment_check::filter_by_compartment(auth_user, &state.compartment_def, resource_type, resources)
                .iter()
                .filter_map(|r| r.get("id").and_then(|v| v.as_str()).map(str::to_string)),
        );
    }
    // Keep the caller's order (e.g. `_sort`).
    let keep: std::collections::HashSet<&str> = visible.iter().map(String::as_str).collect();
    Ok(ids.iter().filter(|id| keep.contains(id.as_str())).cloned().collect())
}

/// A search by a compartment-restricted user: the page `query` asks for and
/// the total, of the matches they may see. On a v2 index the patient's
/// compartment is one more criterion (`_compartment`, indexed with the same
/// test the access check applies), so the index pages it; an index without
/// compartments (v1, or v2 from 0.16 — only while its replacement is built)
/// reads every match to filter it.
/// The ids of `comp_type` resources in `patient_id`'s compartment: from the
/// index's `_compartment` rows (the compartment definition's own test, any
/// field name), or — on an index from before them — through each
/// compartment field that is also a reference search parameter.
pub fn compartment_members(state: &AppState, index: &SearchIndex, comp_type: &str, patient_id: &str) -> Vec<String> {
    let reference = format!("Patient/{patient_id}");
    if index.has_compartments(comp_type) {
        return index.search_reference(comp_type, sazare_store::COMPARTMENT_PARAM, &reference).unwrap_or_default();
    }
    let mut ids = Vec::new();
    for field in state.compartment_def.get_reference_fields(comp_type).unwrap_or_default() {
        for id in index.search_reference(comp_type, field, &reference).unwrap_or_default() {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

pub fn compartment_search(
    state: &AppState,
    executor: &SearchExecutor<'_>,
    index: &SearchIndex,
    auth_user: Option<&auth::AuthUser>,
    resource_type: &str,
    query: &sazare_core::SearchQuery,
) -> Result<(Vec<String>, usize), String> {
    let Some(patient_id) = auth_user.and_then(|u| u.patient_id.clone()) else {
        return Ok((Vec::new(), 0));
    };
    if !state.compartment_def.is_in_compartment(resource_type) {
        // Not a compartment type: the access check lets every match through.
        return executor.search_with_total(resource_type, query);
    }
    if index.has_compartments(resource_type) {
        let mut q = query.clone();
        q.parameters.push(sazare_core::SearchParameter {
            name: sazare_store::COMPARTMENT_PARAM.to_string(),
            value: format!("Patient/{patient_id}"),
            modifier: None,
            prefix: None,
            param_type: sazare_core::SearchParamType::Reference,
        });
        return executor.search_with_total(resource_type, &q);
    }
    let mut all = query.clone();
    all.count = None;
    all.offset = None;
    let (ids, _) = executor.search_with_total(resource_type, &all)?;
    let mut ids = visible_matches(state, executor, auth_user, resource_type, ids)?;
    let total = ids.len();
    ids.drain(..query.offset.unwrap_or(0).min(ids.len()));
    if let Some(n) = query.count {
        ids.truncate(n);
    }
    Ok((ids, total))
}

/// A grant's terms for a type as the groups of a limit on a search
/// (`SearchQuery::any_of`): a term's patient as the compartment's criterion,
/// then its query.
fn reach_groups(state: &AppState, user: &auth::AuthUser, resource_type: &str, terms: &[auth::Term]) -> Vec<Vec<sazare_core::SearchParameter>> {
    let in_compartment = state.compartment_def.is_in_compartment(resource_type);
    let mut groups = Vec::new();
    for term in terms {
        let mut group = Vec::new();
        if term.patient {
            // Without a patient in the token a `patient/` scope reaches nothing.
            let Some(patient_id) = &user.patient_id else { continue };
            if in_compartment {
                group.push(sazare_core::SearchParameter {
                    name: sazare_store::COMPARTMENT_PARAM.to_string(),
                    value: format!("Patient/{patient_id}"),
                    modifier: None,
                    prefix: None,
                    param_type: sazare_core::SearchParamType::Reference,
                });
            }
        }
        group.extend(term.query.iter().cloned());
        groups.push(group);
    }
    groups
}

/// The limits on what a search's chained and `_has` parameters go through
/// (`SearchQuery::through`): of each such type, what the caller reaches for
/// a search of it. A chain or a `_has` matched on any resource of the type
/// it goes through, so a patient's token learned of other patients'
/// resources by what a search of a type outside the compartment
/// (Practitioner) returned. A type the caller reaches nothing of has the
/// limit of no group (`auth::through_refusal` refuses the request before).
pub fn through_limits(
    state: &AppState,
    index: &SearchIndex,
    user: &auth::AuthUser,
    query: &sazare_core::SearchQuery,
) -> Result<std::collections::HashMap<String, Vec<Vec<sazare_core::SearchParameter>>>, String> {
    let mut limits = std::collections::HashMap::new();
    for t in auth::through_types(query) {
        let groups = match user.reach(&state.search_param_registry, t, 's') {
            Some(auth::Reach::Everything) => continue,
            Some(auth::Reach::Terms(terms)) => reach_groups(state, user, t, &terms),
            None => Vec::new(),
        };
        if !index.has_compartments(t) && groups.iter().flatten().any(|p| p.name == sazare_store::COMPARTMENT_PARAM) {
            // An index from before compartments, while its replacement is built.
            return Err(format!(
                "{}: a chained or _has parameter through {t} with a patient's token needs it (GET /health shows the progress)",
                sazare_store::INDEX_NOT_READY
            ));
        }
        limits.insert(t.to_string(), groups);
    }
    Ok(limits)
}

/// A search of a type as the caller's scopes reach it, scopes with a query
/// evaluated (design/smart-authorization.md, 6.1): the page `query` asks for
/// and the total, of the matches within a term of the grant. The terms go
/// into the search itself (`SearchQuery::any_of`), where the patient
/// compartment alone went before, so totals, pages and counts are of what
/// the token may see.
pub fn search_within_reach(
    state: &AppState,
    executor: &SearchExecutor<'_>,
    index: &SearchIndex,
    auth_user: Option<&auth::AuthUser>,
    resource_type: &str,
    query: &sazare_core::SearchQuery,
) -> Result<(Vec<String>, usize), String> {
    let Some(user) = auth_user else {
        return executor.search_with_total(resource_type, query);
    };
    let mut held = query.clone();
    held.through = through_limits(state, index, user, query)?;
    let query = &held;
    let terms = match user.reach(&state.search_param_registry, resource_type, 's') {
        // Nothing reached (the middleware refuses before this).
        None => return Ok((Vec::new(), 0)),
        Some(auth::Reach::Everything) => return executor.search_with_total(resource_type, query),
        Some(reach) if !reach.has_queries() => {
            // `patient/` scopes without a query: the compartment, as it was.
            return compartment_search(state, executor, index, auth_user, resource_type, query);
        }
        Some(auth::Reach::Terms(terms)) => terms,
    };
    let groups = reach_groups(state, user, resource_type, &terms);
    if index.has_compartments(resource_type) || !groups.iter().flatten().any(|p| p.name == sazare_store::COMPARTMENT_PARAM) {
        let mut q = query.clone();
        q.any_of = Some(groups);
        return executor.search_with_total(resource_type, &q);
    }
    // An index without compartments (only while its replacement is built):
    // every match is read and judged by itself.
    let mut all = query.clone();
    all.count = None;
    all.offset = None;
    let (ids, _) = executor.search_with_total(resource_type, &all)?;
    let mut visible = Vec::new();
    for chunk in ids.chunks(500) {
        for r in executor.load_resources(resource_type, chunk)? {
            if compartment_check::within_reach(state, auth_user, resource_type, &r, 's')
                && let Some(id) = r.get("id").and_then(|v| v.as_str())
            {
                visible.push(id.to_string());
            }
        }
    }
    let keep: std::collections::HashSet<&str> = visible.iter().map(String::as_str).collect();
    let mut ids: Vec<String> = ids.iter().filter(|id| keep.contains(id.as_str())).cloned().collect();
    let total = ids.len();
    ids.drain(..query.offset.unwrap_or(0).min(ids.len()));
    if let Some(n) = query.count {
        ids.truncate(n);
    }
    Ok((ids, total))
}

/// The first `n` matches of `query` the user may see (paging, sorting and the
/// total aside): enough for the 0 / 1 / many decisions of conditional
/// operations without reading every match.
pub fn visible_upto(
    state: &AppState,
    executor: &SearchExecutor<'_>,
    index: &SearchIndex,
    auth_user: Option<&auth::AuthUser>,
    resource_type: &str,
    query: &sazare_core::SearchQuery,
    n: usize,
) -> Result<Vec<String>, MatchError> {
    // Matching is a search, as the caller: without the type's `s` nothing
    // would be found, and a conditional create or update would make a
    // duplicate of what exists — the one thing it is used to prevent.
    if let Some(user) = auth_user
        && user.reach(&state.search_param_registry, resource_type, 's').is_none()
    {
        return Err(MatchError::NoSearch(format!(
            "A conditional interaction searches {resource_type}. {}",
            auth::insufficient_reach(user, &state.search_param_registry, resource_type, 's')
        )));
    }
    // What the criteria go through (a chain, a `_has`) is searched too.
    if let Some(user) = auth_user
        && let Some(why) = auth::through_refusal(user, &state.search_param_registry, query)
    {
        return Err(MatchError::NoSearch(why));
    }
    // A match needs a criterion: a query of result parameters only (`_count`,
    // `_sort`, `_format`, `_summary` …) holds none, and matched everything (a
    // conditional delete deleted the one resource of a type). The empty query
    // was refused by each handler as a string; this sees what was parsed.
    if query.parameters.is_empty() && query.chain_parameters.is_empty() && query.has_parameters.is_empty() {
        return Err(MatchError::NoCriteria(format!(
            "A conditional interaction needs search criteria to match {resource_type} by: a parameter of the type, \
             not only ones that shape a result (_count, _sort, _format, _summary, …)"
        )));
    }
    let mut q = query.clone();
    q.count = Some(n);
    q.offset = None;
    q.sort.clear();
    q.omit_total = true;
    // As a search of the type by the caller: what its scopes reach (the
    // compartment, a scope's query), and what the criteria go through.
    search_within_reach(state, executor, index, auth_user, resource_type, &q).map(|(ids, _)| ids).map_err(MatchError::Failed)
}

/// Why a conditional interaction's match couldn't be made.
#[derive(Debug)]
pub enum MatchError {
    /// The query has no criterion to match by (400).
    NoCriteria(String),
    /// The caller may not search the type (403).
    NoSearch(String),
    /// The search failed.
    Failed(String),
}

impl MatchError {
    /// The answer to the request whose match it was.
    pub fn into_error(self) -> (axum::http::StatusCode, axum::Json<serde_json::Value>) {
        match self {
            MatchError::NoCriteria(e) => (
                axum::http::StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!(sazare_core::OperationOutcome::error(sazare_core::operation_outcome::IssueType::Invalid, e))),
            ),
            MatchError::NoSearch(e) => (axum::http::StatusCode::FORBIDDEN, axum::Json(serde_json::json!(sazare_core::OperationOutcome::forbidden(e)))),
            MatchError::Failed(e) => (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!(sazare_core::OperationOutcome::storage_error(e))),
            ),
        }
    }
}

/// Conditional create check
pub async fn conditional_create_check(
    state: &AppState,
    auth_user: Option<&auth::AuthUser>,
    resource_type: &str,
    query_string: &str,
) -> ConditionalResult {
    let query = match SearchQuery::parse_with_registry(query_string, Some(resource_type), &state.search_param_registry) {
        Ok(q) => q,
        Err(e) => return ConditionalResult::SearchError(e),
    };

    let index = state.index.lock().await;
    let executor = SearchExecutor::new(&state.store, &index);

    let ids = match visible_upto(state, &executor, &index, auth_user, resource_type, &query, 2) {
        Ok(ids) => ids,
        Err(MatchError::NoSearch(e)) => return ConditionalResult::NoSearch(e),
        Err(MatchError::Failed(e) | MatchError::NoCriteria(e)) => return ConditionalResult::SearchError(e),
    };
    match ids.len() {
        0 => ConditionalResult::NoMatch,
        1 => match executor.load_resources(resource_type, &ids) {
            Ok(resources) if !resources.is_empty() => {
                ConditionalResult::Exists(resources.into_iter().next().unwrap())
            }
            _ => ConditionalResult::NoMatch,
        },
        _ => ConditionalResult::MultipleMatches,
    }
}

/// The response headers a cross-origin page may read beyond the safelisted
/// ones (Cache-Control, Content-Language, Content-Length, Content-Type,
/// Expires, Last-Modified, Pragma).
/// `WWW-Authenticate` too: what a 401 asks for.
pub const CORS_EXPOSED: [&str; 7] =
    ["location", "etag", "last-modified", "content-location", "retry-after", "x-progress", "www-authenticate"];

/// Build the application router with all routes and middleware
pub fn build_router(state: Arc<AppState>) -> Router {
    metrics::mark_start();
    let max_request_bytes = state.config.server.max_request_mb.saturating_mul(1024 * 1024);
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any)
        // What a browser app on another origin needs to read: the id and
        // version of what it wrote (Location, ETag, Last-Modified), an async
        // operation's status URL and pacing (Content-Location, Retry-After,
        // X-Progress). CORS lets a page read only the safelisted headers
        // otherwise. Every header an answer carries is one or the other
        // (`test_cors_exposes_what_answers_carry`).
        .expose_headers(CORS_EXPOSED.map(axum::http::HeaderName::from_static));

    // Static apps under /apps/<name>/
    let app_router = apps::app_routes();

    // Optional UI: served from SAZARE_UI_DIR if set and exists
    let ui_dir = std::env::var("SAZARE_UI_DIR").ok().filter(|p| std::path::Path::new(p).is_dir());
    let mut router = app_router;
    if let Some(dir) = ui_dir.as_ref().and_then(|d| std::path::Path::new(d).canonicalize().ok()) {
        tracing::info!("UI: serving static files from {} at /ui", dir.display());
        // The same rules as /apps: nothing outside the directory, no symlinks.
        let root = dir.clone();
        let sub = dir;
        let private: Vec<std::path::PathBuf> = state.config.private_paths().into_iter().map(|(_, p)| p).collect();
        let private2 = private.clone();
        router = router
            .route("/ui", get(|| async { axum::response::Redirect::permanent("/ui/") }))
            .route("/ui/", get(move || apps::serve_static(root.clone(), String::new(), private.clone())))
            .route(
                "/ui/{*path}",
                get(move |axum::extract::Path(p): axum::extract::Path<String>| apps::serve_static(sub.clone(), p, private2.clone())),
            );
    }

    router
        .merge(Router::new()
        // Health check
        .route("/health", get(handlers::metadata::health_check))
        // Prometheus metrics (operators only when auth is enabled)
        .route("/metrics", get(metrics::metrics))
        // Dashboard
        .route("/", get(dashboard::dashboard_page).post(bundle::process_bundle))
        .route("/$status", get(dashboard::status_api))
        .route("/favicon.svg", get(dashboard::favicon))
        .route("/favicon.ico", get(dashboard::favicon))
        // Dashboard browse (Basic auth only when auth is enabled — operators)
        .route("/$browse/{resource_type}", get(dashboard::browse_list))
        .route("/$browse/{resource_type}/{id}", get(dashboard::browse_read))
        // One-click sample data for first-run exploration. Writes data, so it is
        // NOT auth-exempt — when auth is enabled it requires a credential like
        // any other write; in the default (auth-off) local mode it just works.
        .route("/$demo", post(demo::load_demo))
        // Static app listing
        .route("/$apps", get(apps::list_apps))
        // Bulk operations — async Bulk Data IG export (with sync fallback) + import
        .route("/$export", get(bulk_export::export))
        // The paths the authorization exempts from per-resource scopes: one list.
        .route(auth::TYPE_LEVEL_EXPORT_ROUTES[0], get(bulk_export::patient_export))
        .route(auth::TYPE_LEVEL_EXPORT_ROUTES[1], get(bulk_export::group_export))
        .route(
            "/$export-status/{job_id}",
            get(bulk_export::export_status).delete(bulk_export::export_delete),
        )
        .route("/$export-file/{job_id}/{resource_type}", get(bulk_export::export_file))
        .route("/$import", post(bulk::import))
        // Admin: rebuild search index
        .route("/$reindex", post(handlers::reindex::reindex))
        // Metadata
        .route("/metadata", get(handlers::metadata::capability_statement))
        // SMART on FHIR configuration
        .route("/.well-known/smart-configuration", get(handlers::metadata::smart_configuration))
        .route("/token", post(smart::token))
        .route("/authorize", get(authorization::authorize).post(authorization::authorize))
        .route("/authorize/login", post(authorization::login))
        .route("/authorize/consent", post(authorization::consent))
        .route("/authorize/style.css", get(authorization::style))
        .route("/authorize/grants", get(authorization::grants_page).post(authorization::end_grant))
        .route("/authorize/logout", post(authorization::logout))
        .route("/revoke", post(authorization::revoke))
        .route("/introspect", post(authorization::introspect))
        .route("/jwks", get(authorization::jwks))
        .route("/launch", get(authorization::launch_page).post(authorization::launch))
        .route("/.well-known/openid-configuration", get(authorization::openid_configuration))
        .route("/ws", get(websocket::ws_handler))
        // Operations (must be before /{resource_type}/{id} to avoid matching as {id})
        .route("/{resource_type}/$validate", post(handlers::validate::validate))
        .route("/{resource_type}/{id}/$everything", get(handlers::everything::patient_everything))
        // FHIR search-via-POST (alternative to GET search; body is form-encoded params)
        .route("/{resource_type}/_search", post(handlers::search::search_post))
        // CRUD + Search + Conditional
        .route(
            "/{resource_type}",
            get(handlers::search::search)
                .post(handlers::crud::create)
                .put(handlers::conditional::conditional_update)
                .patch(handlers::conditional::conditional_patch)
                .delete(handlers::conditional::conditional_delete),
        )
        .route(
            "/{resource_type}/{id}",
            get(handlers::crud::read)
                .put(handlers::crud::update)
                .patch(handlers::crud::patch_resource)
                .delete(handlers::crud::delete_resource),
        )
        // History
        .route("/{resource_type}/{id}/_history", get(handlers::history::history))
        .route("/{resource_type}/{id}/_history/{vid}", get(handlers::history::vread))
        )
        // Middleware
        // A handler that panics answers 500 (counted by `metrics::track`)
        // instead of dropping the connection.
        .layer(axum::middleware::from_fn_with_state(state.clone(), audit_refusals))
        .layer(axum::middleware::from_fn(prefer_return))
        .layer(axum::middleware::from_fn(known_resource_type))
        .layer(axum::middleware::from_fn(json_only))
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(panic_response))
        .layer(axum::middleware::from_fn_with_state(state.clone(), detach_writes))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        // Outside auth, so its 401 / 403 are FHIR too.
        .layer(axum::middleware::from_fn(fhir_content_type))
        // Outside auth, so refused requests are counted too.
        .layer(axum::middleware::from_fn(metrics::track))
        // One configurable cap for every request body. axum's extractors also
        // enforce their own 2MB default, which silently overrode this layer
        // (Synthea bundles and $import NDJSON routinely exceed 2MB), so that
        // default is disabled in favour of the explicit limit.
        .layer(RequestBodyLimitLayer::new(max_request_bytes))
        .layer(axum::extract::DefaultBodyLimit::disable())
        // Outermost but CORS and tracing: every answer, refusals included.
        .layer(axum::middleware::from_fn(security_headers))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// The dashboard's Content-Security-Policy: nothing from elsewhere — no script,
/// style, image, connection, plugin, base or form target outside this server —
/// and no framing (clickjacking). The page's own inline script and styles stay
/// allowed (`'unsafe-inline'`): it is written that way.
pub const DASHBOARD_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; object-src 'none'; \
    base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Headers on every answer: `X-Content-Type-Options: nosniff` (a browser takes
/// the declared type, so a JSON or text answer isn't run as a script). The
/// dashboard (`GET /`) gets [`DASHBOARD_CSP`]; a static app (`/apps/`, `/ui/`),
/// the operator's own pages, gets only `frame-ancestors 'self'` (no framing by
/// another site), its scripts its own. They had none of these.
async fn security_headers(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::http::{header, HeaderValue};
    let path = req.uri().path().to_string();
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    let csp = if path == "/" {
        Some(DASHBOARD_CSP)
    } else if path.starts_with("/apps/") || path == "/ui" || path.starts_with("/ui/") {
        Some("frame-ancestors 'self'")
    } else {
        None
    };
    if let Some(csp) = csp
        && !h.contains_key(header::CONTENT_SECURITY_POLICY)
    {
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(csp));
    }
    resp
}

/// Compartment refusals in the audit log. A patient-scoped token is told
/// another patient's resource isn't there (a 404, a delete of nothing): it
/// must not learn the id exists. The operator is told what was refused: an
/// audit entry per refusal, as an error with who, from where, on what. Every
/// compartment check notes its refusals ([`compartment_check::recording`]),
/// so every path that checks — reads, writes, history, `$everything`,
/// Bundle entries — is recorded alike.
async fn audit_refusals(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let ctx = audit::AuditContext::from_request(&req);
    let (response, refused) = compartment_check::recording(next.run(req)).await;
    for r in refused {
        // What was tried, from the permission it needed (in a Bundle, the
        // entry's, not the Bundle's POST).
        let operation = match r.perm {
            'r' => "READ",
            's' => "SEARCH",
            'u' => "UPDATE",
            'd' => "DELETE",
            _ => "CREATE",
        };
        audit::log_operation_error(
            &ctx,
            operation,
            &r.resource_type,
            Some(&r.id),
            r.reason,
            &state.audit,
        );
    }
    response
}

/// A request that may write runs to its end even when its client goes away
/// (once its body is in: a body cut short is refused before anything is
/// written). A handler is otherwise dropped where it waits when the
/// connection closes: an `$import` stopped at the batch it was in (the rest
/// silently not imported), and any write could stop between its store and
/// index writes, a resource stored that searches don't find. Run apart from
/// the connection, the write finishes; an answer no one is left to receive is
/// logged. Searches and `$validate`, which write nothing, stay with their
/// connection: a client that gives up frees them.
async fn detach_writes(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::Method;
    let path = req.uri().path();
    let reads_only = path.ends_with("/_search") || path.ends_with("/$validate");
    if reads_only || !matches!(*req.method(), Method::POST | Method::PUT | Method::PATCH | Method::DELETE) {
        return next.run(req).await;
    }
    let what = format!("{} {}", req.method(), path);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let running = state.detached.enter(state.clone());
    tokio::spawn(async move {
        let _running = running;
        let started = std::time::Instant::now();
        let resp = next.run(req).await;
        // How long a write took to fail, waits for the gate and the locks
        // included (near `busy_timeout`, 5 s, or past it: likely a lock wait
        // that ran out).
        if resp.status() == axum::http::StatusCode::INTERNAL_SERVER_ERROR {
            tracing::warn!("{what}: answered 500 after {:?}", started.elapsed());
        }
        if let Err(resp) = tx.send(resp) {
            tracing::warn!("{what}: the client left before the answer (status {})", resp.status());
        }
    });
    // The panic layer runs inside the task, so a panic is answered there; one
    // ending without an answer otherwise (the runtime shutting down) is a 500.
    rx.await.unwrap_or_else(|_| panic_response(Box::new(())))
}

/// The count of writes running apart from their connections.
#[derive(Default)]
pub struct Detached {
    running: std::sync::atomic::AtomicUsize,
    idle: tokio::sync::Notify,
    stopping: std::sync::atomic::AtomicBool,
}

impl Detached {
    fn enter(&self, state: Arc<AppState>) -> DetachedWrite {
        self.running.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        DetachedWrite(state)
    }

    /// How many are running.
    pub fn running(&self) -> usize {
        self.running.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Ask the long ones (`$import`) to stop at their next safe point: the
    /// server is stopping and its grace is over.
    pub fn stop(&self) {
        self.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether [`Detached::stop`] was asked.
    pub fn stopping(&self) -> bool {
        self.stopping.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns once none is running.
    pub async fn idle(&self) {
        loop {
            let notified = self.idle.notified();
            if self.running.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                return;
            }
            notified.await;
        }
    }
}

/// One running detached write; its end is counted when dropped.
struct DetachedWrite(Arc<AppState>);

impl Drop for DetachedWrite {
    fn drop(&mut self) {
        let d = &self.0.detached;
        if d.running.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            d.idle.notify_waiters();
        }
    }
}

/// The 500 for a handler that panicked: an OperationOutcome, the details in
/// the log only (the panic hook logs the message and where).
fn panic_response(_panic: Box<dyn std::any::Any + Send + 'static>) -> axum::response::Response {
    tracing::error!("request handler panicked; answered 500");
    handlers::fhir_json(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        serde_json::json!(sazare_core::OperationOutcome::error(
            sazare_core::operation_outcome::IssueType::Exception,
            "Internal server error (the server log has the details)"
        )),
    )
}

/// `Prefer: return=minimal | OperationOutcome | representation` on a create,
/// update or patch (R4 http.html#ops): minimal is no body, OperationOutcome
/// an outcome instead of the resource; the headers (Location, ETag,
/// Last-Modified) stay. Errors, searches, operations and Bundles at `/` are
/// untouched. The resource was always returned. The outcome carries the
/// warnings the body was stored with ([`write::noting_warnings`]).
async fn prefer_return(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::http::{header, Method, StatusCode};
    let wants = req
        .headers()
        .get_all("prefer")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split([',', ';']))
        .filter_map(|p| p.trim().strip_prefix("return="))
        .map(|r| r.trim_matches('"').to_string())
        .next();
    let path = req.uri().path();
    let write = matches!(*req.method(), Method::POST | Method::PUT | Method::PATCH);
    let resource_path = path != "/" && !path.contains("/$") && !path.ends_with("/_search");
    let Some(wants) = wants.filter(|w| (w == "minimal" || w == "OperationOutcome") && write && resource_path) else {
        return next.run(req).await;
    };
    let method = req.method().clone();
    let (resp, warnings) = write::noting_warnings(next.run(req)).await;
    let status = resp.status();
    if status != StatusCode::OK && status != StatusCode::CREATED {
        return resp;
    }
    let (mut parts, _) = resp.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    let body = if wants == "OperationOutcome" {
        let what = if status == StatusCode::CREATED { "Created" } else { "Updated" };
        let at = parts.headers.get(header::LOCATION).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let mut issue = vec![serde_json::json!({"severity": "information", "code": "informational",
                       "diagnostics": if at.is_empty() { what.to_string() } else { format!("{what}: {at}") }})];
        // What the body was stored with: a profile not checked, say. A POST
        // answered 200 stored nothing (a conditional create that found its
        // match): its body's warnings aren't the answer's.
        if !(method == Method::POST && status == StatusCode::OK) {
            issue.extend(warnings.iter().map(|w| serde_json::json!(w)));
        }
        let outcome = serde_json::json!({"resourceType": "OperationOutcome", "issue": issue});
        parts.headers.insert(header::CONTENT_TYPE, header::HeaderValue::from_static("application/fhir+json"));
        axum::body::Body::from(outcome.to_string())
    } else {
        // minimal: no body.
        parts.headers.remove(header::CONTENT_TYPE);
        axum::body::Body::empty()
    };
    axum::response::Response::from_parts(parts, body)
}

/// Endpoints that aren't FHIR (they keep their own content types).
const NOT_FHIR: [&str; 16] = [
    "/health",
    "/favicon.svg",
    "/favicon.ico",
    "/$status",
    "/$browse/",
    "/$apps",
    "/$export-status/",
    "/.well-known/",
    "/token",
    "/revoke",
    "/introspect",
    "/jwks",
    "/launch",
    "/authorize",
    "/ui/",
    "/apps/",
];

/// JSON is the one format: a request for another (`_format=xml`, an `Accept`
/// that takes no JSON) is a 406, and a body in another (`Content-Type:
/// text/plain`, or XML) a 415 — instead of JSON back, or a body read as JSON
/// whatever it claimed to be. Forms are accepted for `_search`.
async fn json_only(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::http::{header, Method, StatusCode};
    let path = req.uri().path();
    let not_fhir = NOT_FHIR.iter().any(|p| path == p.trim_end_matches('/') || path.starts_with(p));
    // `GET /` is the dashboard; `POST /` a Bundle.
    let fhir = !not_fhir && path != "/";
    let refuse = |status: StatusCode, msg: String| {
        handlers::fhir_json(
            status,
            serde_json::json!(sazare_core::OperationOutcome::error(sazare_core::operation_outcome::IssueType::NotSupported, msg)),
        )
    };
    if fhir {
        let format = req.uri().query().and_then(|q| {
            serde_urlencoded::from_str::<Vec<(String, String)>>(q).ok()?.into_iter().find(|(k, _)| k == "_format").map(|(_, v)| v)
        });
        // `application/fhir+json` arrives with its `+` as a space when not
        // percent-encoded; parameters (`;charset=…`) and case don't matter.
        if let Some(f) = format
            && !matches!(
                f.split(';').next().unwrap_or("").trim().replace(' ', "+").to_ascii_lowercase().as_str(),
                "json" | "application/json" | "application/fhir+json" | "application/json+fhir"
            )
        {
            return refuse(StatusCode::NOT_ACCEPTABLE, format!("_format={f}: this server answers in JSON only (_format=json)"));
        }
        if let Some(accept) = req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok()) {
            let accept_lower = accept.to_ascii_lowercase();
            let takes_json = accept_lower.split(',').map(|m| m.split(';').next().unwrap_or("").trim()).any(|m| {
                m.is_empty() || m.contains("json") || m == "*/*" || m == "application/*"
            });
            if !takes_json {
                return refuse(StatusCode::NOT_ACCEPTABLE, format!("Accept: {accept}: this server answers in JSON only (application/fhir+json)"));
            }
        }
    }
    // A body says what it is. One without Content-Type was read as JSON: a
    // "simple request" a browser sends from any page with no preflight, so a
    // page could write with credentials the browser adds on its own (#181).
    // A request without a body (POST $reindex, an empty _search) needs none.
    let has_body = req.headers().get(header::TRANSFER_ENCODING).is_some()
        || req
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .is_some_and(|n| n > 0);
    if !not_fhir
        && matches!(*req.method(), Method::POST | Method::PUT | Method::PATCH)
        && has_body
        && req.headers().get(header::CONTENT_TYPE).is_none()
    {
        return refuse(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "No Content-Type: send one, Content-Type: application/fhir+json (a JSON Patch: \
             application/json-patch+json; $import: application/fhir+ndjson; a _search form: \
             application/x-www-form-urlencoded)"
                .into(),
        );
    }
    if !not_fhir
        && matches!(*req.method(), Method::POST | Method::PUT | Method::PATCH)
        && let Some(ct) = req.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok())
    {
        let media = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let form = media == "application/x-www-form-urlencoded";
        // A search's POST body is a form (http.html, search): a JSON one was read
        // as a query string and its criteria lost.
        if path.ends_with("/_search") && !form {
            return refuse(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                format!("Content-Type: {ct}: a POST _search takes its parameters as a form (application/x-www-form-urlencoded) or in the URL"),
            );
        }
        // A form is a search's body and nothing else's: elsewhere it was read as
        // JSON, a "simple request" (no preflight) a page could write with.
        let search = *req.method() == Method::POST && path.ends_with("/_search");
        if !media.contains("json") && !(form && search) {
            return refuse(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                format!("Content-Type: {ct}: send JSON (application/fhir+json; JSON Patch for PATCH; NDJSON for $import)"),
            );
        }
    }
    next.run(req).await
}

/// `/{Type}/…` names an R4 resource type, or the answer is 404: a made-up
/// type was stored, and searched as if it existed, with every search empty.
async fn known_resource_type(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    // The server's own top-level paths; anything else first is a type.
    const ROUTES: [&str; 15] = ["", "health", "metrics", "metadata", "token", "revoke", "introspect", "jwks", "launch", "authorize", "ws", "ui", "apps", "favicon.ico", "favicon.svg"];
    let mut segments = req.uri().path().trim_start_matches('/').split('/');
    let first = segments.next().unwrap_or("");
    let not_found = |msg: String| {
        handlers::fhir_json(
            axum::http::StatusCode::NOT_FOUND,
            serde_json::json!(sazare_core::OperationOutcome::error(sazare_core::operation_outcome::IssueType::NotSupported, msg)),
        )
    };
    let own = ROUTES.contains(&first) || first.starts_with('$') || first.starts_with('.');
    if !own && !sazare_core::r4_types::is_resource_type(first) {
        return not_found(if first == "_history" || first == "_search" {
            if first == "_history" {
                "/_history across all types is not supported; a resource's history is /{Type}/{id}/_history".to_string()
            } else {
                format!("/{first} across all types is not supported; use /{{Type}}/{first}")
            }
        } else {
            format!("'{first}' is not a FHIR R4 resource type (GET /metadata lists them)")
        });
    }
    // `/{Type}/_history`: not a resource called _history.
    if !own && segments.next() == Some("_history") && segments.next().is_none() {
        return not_found(format!("History of a whole type (/{first}/_history) is not supported; use /{first}/{{id}}/_history"));
    }
    next.run(req).await
}

/// FHIR responses are `application/fhir+json`, errors and `/metadata`
/// included: handlers answer with axum's `Json` (`application/json`), and
/// strict clients refuse that. Endpoints that aren't FHIR keep theirs: the
/// Bulk Data export manifest (`application/json` by the IG; no
/// `resourceType`), OAuth / SMART, the dashboard, and static files.
async fn fhir_content_type(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    let path = req.uri().path();
    let fhir = !NOT_FHIR.iter().any(|p| path == p.trim_end_matches('/') || path.starts_with(p));
    let mut res = next.run(req).await;
    if fhir
        && res
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes() == b"application/json")
    {
        res.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/fhir+json; charset=utf-8"),
        );
    }
    res
}

#[cfg(test)]
mod panic_tests {
    #[test]
    fn a_panic_answers_500_with_an_operation_outcome() {
        let r = super::panic_response(Box::new("boom"));
        assert_eq!(r.status(), axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(r.headers()["content-type"], "application/fhir+json; charset=utf-8");
    }
}
