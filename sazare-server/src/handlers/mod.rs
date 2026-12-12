pub mod conditional;
pub mod crud;
pub mod everything;
pub mod history;
pub mod metadata;
pub mod reindex;
pub mod search;
pub mod validate;

use axum::{
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
};
use serde_json::Value;
use sazare_core::SearchParamRegistry;
use sazare_store::{IndexBuilder, SearchIndex};

/// The 400 for a query the parser refused, the same from every path that reads
/// one (a search, a conditional create, update, delete, patch): something this
/// server doesn't do (`_filter`, `:text`, an unknown parameter) is
/// `not-supported`, a malformed value `invalid`. (Classified by the parser's
/// words: its errors are strings.)
pub fn query_refused(e: String) -> (StatusCode, Json<Value>) {
    use sazare_core::operation_outcome::IssueType;
    let code = if e.contains("not supported") || e.contains("not a search parameter") { IssueType::NotSupported } else { IssueType::Invalid };
    (StatusCode::BAD_REQUEST, Json(serde_json::json!(sazare_core::OperationOutcome::error(code, e))))
}

/// A PUT to `Type/id`: its body's id is the URL's (http.html, update: "If no id
/// element is provided, or the id disagrees with the id in the URL, the server
/// SHALL respond with an HTTP 400"). For a REST update and a Bundle entry alike.
pub fn check_put_body_id(url_id: &str, body_id: Option<&str>) -> Result<(), String> {
    match body_id {
        None => Err(format!("The body has no id: a PUT's body carries the id in its URL ({url_id})")),
        Some(b) if b != url_id => Err(format!("The body's id ({b}) differs from the URL's ({url_id})")),
        Some(_) => Ok(()),
    }
}

/// Extract version from meta for ETag
pub fn extract_version(resource: &Value) -> Option<String> {
    resource
        .get("meta")
        .and_then(|m| m.get("versionId"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Build response with ETag + Last-Modified headers.
pub fn response_with_etag(status: StatusCode, resource: Value) -> impl IntoResponse {
    response_with_headers(status, resource, None)
}

/// Convert an RFC3339 `meta.lastUpdated` into an HTTP-date for `Last-Modified`.
fn http_date(resource: &Value) -> Option<String> {
    let raw = resource
        .get("meta")
        .and_then(|m| m.get("lastUpdated"))
        .and_then(|v| v.as_str())?;
    let dt = chrono::DateTime::parse_from_rfc3339(raw).ok()?;
    Some(dt.with_timezone(&chrono::Utc).format("%a, %d %b %Y %H:%M:%S GMT").to_string())
}

/// Build a response carrying `ETag`, `Last-Modified`, FHIR content type, and an
/// optional `Location` header (used on create/update so clients learn the
/// server-assigned id and version URL).
pub fn response_with_headers(
    status: StatusCode,
    resource: Value,
    location: Option<String>,
) -> impl IntoResponse {
    let mut headers = HeaderMap::new();

    if let Some(etag) = extract_version(&resource).map(|v| format!("W/\"{}\"", v))
        && let Ok(val) = etag.parse()
    {
        headers.insert(header::ETAG, val);
    }
    if let Some(lm) = http_date(&resource)
        && let Ok(val) = lm.parse()
    {
        headers.insert(header::LAST_MODIFIED, val);
    }
    if let Some(loc) = location
        && let Ok(val) = loc.parse()
    {
        headers.insert(header::LOCATION, val);
    }
    headers.insert(
        header::CONTENT_TYPE,
        "application/fhir+json; charset=utf-8".parse().unwrap(),
    );

    (status, headers, Json(resource))
}

/// Build the `Location`/`Content-Location` URL for a versioned resource.
pub fn version_location(base_url: &str, resource_type: &str, id: &str, version_id: &str) -> String {
    format!("{base_url}/{resource_type}/{id}/_history/{version_id}")
}

/// Reconstruct the externally-visible base URL (scheme + authority) from request
/// headers, honoring `X-Forwarded-Proto`/`X-Forwarded-Host`.
pub fn base_url_from_headers(headers: &HeaderMap) -> String {
    // Only `http` / `https`, and a host[:port] (no path, space or userinfo):
    // these end up in links and Locations the client follows.
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().to_ascii_lowercase())
        .filter(|s| s == "http" || s == "https")
        .unwrap_or_else(|| "http".to_string());
    let is_host = |h: &&str| {
        !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']' | b'_'))
    };
    let host = headers
        .get("x-forwarded-host")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim())
        .filter(is_host)
        .or_else(|| headers.get(header::HOST).and_then(|v| v.to_str().ok()).map(str::trim).filter(is_host))
        .unwrap_or("localhost");
    format!("{scheme}://{host}")
}

/// Merge versionId + lastUpdated into a resource's `meta` object, preserving
/// any caller-provided fields (profile, tag, security, source, extension).
pub fn merge_version_meta(obj: &mut serde_json::Map<String, Value>, version_id: &str) {
    let now = sazare_core::date::now_instant();
    let meta_entry = obj
        .entry("meta".to_string())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !meta_entry.is_object() {
        *meta_entry = Value::Object(serde_json::Map::new());
    }
    let meta = meta_entry.as_object_mut().unwrap();
    meta.insert("versionId".to_string(), Value::String(version_id.to_string()));
    meta.insert("lastUpdated".to_string(), Value::String(now));
}

/// Wrap a JSON body (Bundle, OperationOutcome, …) in a response carrying the
/// FHIR media type `application/fhir+json` rather than bare `application/json`.
pub fn fhir_json(status: StatusCode, body: Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        "application/fhir+json; charset=utf-8".parse().unwrap(),
    );
    (status, headers, Json(body)).into_response()
}

/// Index rows for one resource, to write later in a batch
/// ([`SearchIndex::replace_many`]).
pub fn index_update(
    registry: &SearchParamRegistry,
    resource_type: &str,
    id: &str,
    resource: &Value,
) -> sazare_store::IndexUpdate {
    sazare_store::IndexUpdate {
        resource_type: resource_type.to_string(),
        resource_id: id.to_string(),
        entries: IndexBuilder::extract_indices_with_registry(registry, resource_type, resource),
        text: sazare_store::resource_text(resource),
    }
}

/// The write gate, held shared: the proof every index write of a resource
/// asks for, so that letting the gate go before the index is written doesn't
/// compile. (Held across both writes, store and index, a switch never falls
/// between them; let go between them, one could, and mark the index as
/// matching the store up to a write it doesn't hold yet: lost after a crash,
/// until the next rebuild.)
pub type Gate<'a> = tokio::sync::RwLockReadGuard<'a, ()>;

/// Make the index hold what the store holds for one resource, once a write
/// to the store has committed: every write of a resource calls it after its
/// store write. The store is read under the index's lock, so of the writes to
/// one resource the last to take the lock indexes the last version stored,
/// whatever order their writes to the store and to the index came in. (A
/// write that indexed what it had written put back an earlier version when
/// another write stored a later one between its two writes, or took a
/// resource a PUT had just made again out of the index: so until a rebuild.)
pub(crate) async fn index_as_stored(gate: &Gate<'_>, state: &crate::AppState, resource_type: &str, id: &str) {
    crate::test_hooks::before_index_write(id).await;
    let index = state.index.lock().await;
    index_as_stored_locked(gate, &index, state, resource_type, id);
}

/// [`index_as_stored`], the index's lock held by the caller. One that can't
/// be done (the store unreadable, the index refusing the write) is noted in
/// [`crate::Unindexed`], to be done again; one done is no longer.
pub(crate) fn index_as_stored_locked(gate: &Gate<'_>, index: &SearchIndex, state: &crate::AppState, resource_type: &str, id: &str) {
    let done = match crate::test_hooks::index_write_fails(id) {
        true => Err("failed by a test".to_string()),
        false => match state.store.get(resource_type, id) {
            Ok(Some(data)) => match serde_json::from_slice::<Value>(&data) {
                Ok(resource) => update_search_index(gate, index, &state.search_param_registry, resource_type, id, &resource),
                Err(e) => Err(format!("stored resource unreadable: {e}")),
            },
            Ok(None) => remove_search_index(gate, index, resource_type, id),
            // Left as it was: a store that can't be read says nothing of the resource.
            Err(e) => Err(e.to_string()),
        },
    };
    if let Err(e) = &done {
        tracing::warn!("search index not updated for {resource_type}/{id} (tried again each minute): {e}");
    }
    state.unindexed.set(resource_type, id, done.is_err());
}

/// Update search index for a resource (synchronous — must not be async).
/// Only from what the store holds (`index_as_stored`): private, so that a
/// write path can't index the copy it has.
fn update_search_index(
    _gate: &Gate<'_>,
    index: &SearchIndex,
    registry: &SearchParamRegistry,
    resource_type: &str,
    id: &str,
    resource: &Value,
) -> Result<(), String> {
    let indices = IndexBuilder::extract_indices_with_registry(registry, resource_type, resource);
    let text = sazare_store::resource_text(resource);
    index.replace_resource_index(resource_type, id, &indices, &text).map_err(|e| e.to_string())
}

/// Index many resources at once (the gate held, as for
/// `update_search_index`). Only for updates checked against the store under
/// the same lock, as `$import` does.
pub(crate) fn replace_search_index_many(_gate: &Gate<'_>, index: &SearchIndex, state: &crate::AppState, updates: &[sazare_store::IndexUpdate]) {
    let done = index.replace_many(updates);
    if let Err(e) = &done {
        tracing::warn!("search index update failed for {} resources (tried again each minute): {e}", updates.len());
    }
    for u in updates {
        state.unindexed.set(&u.resource_type, &u.resource_id, done.is_err());
    }
}

/// Remove a resource from the search index (the gate held, as for
/// `update_search_index`).
fn remove_search_index(_gate: &Gate<'_>, index: &SearchIndex, resource_type: &str, id: &str) -> Result<(), String> {
    index.remove_index(resource_type, id).map_err(|e| e.to_string())
}
