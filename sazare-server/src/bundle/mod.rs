//! Bundle (transaction/batch) processing
//!
//! POST / — accepts a Bundle of type "transaction" or "batch" and processes
//! each entry according to FHIR R4 rules.

mod batch;
mod transaction;

use crate::audit::AuditContext;
use crate::auth::AuthUser;
use crate::AppState;

use axum::{
    extract::{ConnectInfo, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use sazare_core::{
    operation_outcome::IssueType,
    OperationOutcome,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

/// Parsed entry from a Bundle
pub(crate) struct BundleEntry {
    pub method: String,
    pub resource_type: String,
    pub id: Option<String>,
    pub full_url: Option<String>,
    pub resource: Option<Value>,
    /// The query of `request.url` (`Patient?gender=female` → `gender=female`).
    pub query: Option<String>,
    pub if_none_exist: Option<String>,
    /// `request.ifMatch`: the version the entry expects to replace or delete
    /// (`W/"3"` → `3`).
    pub if_match: Option<String>,
    /// A batch entry whose body can't be stored (`write::prepare` refused
    /// it): its response entry.
    pub refused: Option<Value>,
    /// A DELETE of a resource that isn't there for the caller (another
    /// patient's, for a patient-scoped token): nothing is deleted and it
    /// answers as a DELETE of nothing does (204), so it can't tell the id
    /// exists.
    pub nothing_to_delete: bool,
    /// What `write::prepare` let the body through with (a profile not
    /// checked): the entry's `response.outcome` when it succeeds.
    pub warnings: Vec<sazare_core::operation_outcome::OperationOutcomeIssue>,
}

/// Each succeeded entry's response carries the warnings its body was stored
/// with, as the outcome of a single write does (`Prefer:
/// return=OperationOutcome`). One response per entry, in their order.
fn attach_warnings(entries: &[BundleEntry], responses: &mut [Value]) {
    for (e, r) in entries.iter().zip(responses.iter_mut()) {
        let Some(response) = r.get_mut("response").and_then(|v| v.as_object_mut()) else { continue };
        // Stored: a 2xx — but a POST's 200 (its ifNoneExist found a match)
        // stored nothing.
        let status = response.get("status").and_then(|v| v.as_str()).unwrap_or("");
        let ok = status.starts_with('2') && !(e.method == "POST" && status.starts_with("200"));
        if ok && !e.warnings.is_empty() && !response.contains_key("outcome") {
            response.insert("outcome".into(), json!({"resourceType": "OperationOutcome", "issue": e.warnings}));
        }
    }
}

/// The version an ETag names: `W/"3"`, `"3"` or `3` → `3`.
pub(crate) fn etag_version(etag: &str) -> String {
    etag.trim().trim_start_matches("W/").trim_matches('"').to_string()
}

/// The `meta.versionId` of a stored resource.
pub(crate) fn stored_version(data: &[u8]) -> Option<String> {
    serde_json::from_slice::<Value>(data)
        .ok()?
        .pointer("/meta/versionId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// The start of the error a transaction fails with when an entry's
/// `ifMatch` doesn't name the current version (412).
pub(crate) const IF_MATCH_FAILED: &str = "ifMatch failed";

/// Parse request.url to extract resource type and optional id.
/// "Patient" -> ("Patient", None)
/// "Patient/123" -> ("Patient", Some("123"))
fn parse_request_url(url: &str) -> Option<(String, Option<String>)> {
    let url = url.trim_start_matches('/');
    if url.is_empty() {
        return None;
    }
    let parts: Vec<&str> = url.splitn(2, '/').collect();
    let resource_type = parts[0].to_string();
    let id = parts.get(1).map(|s| s.to_string());
    Some((resource_type, id))
}

/// Parse all entries from a Bundle value.
fn parse_entries(bundle: &Value) -> Result<Vec<BundleEntry>, OperationOutcome> {
    let entries = bundle
        .get("entry")
        .and_then(|e| e.as_array())
        .ok_or_else(|| {
            OperationOutcome::error(IssueType::Invalid, "Bundle.entry is missing or not an array")
        })?;

    let mut parsed = Vec::with_capacity(entries.len());
    for (i, entry) in entries.iter().enumerate() {
        let request = entry.get("request").ok_or_else(|| {
            OperationOutcome::error(
                IssueType::Required,
                format!("entry[{}].request is required", i),
            )
        })?;

        let method = request
            .get("method")
            .and_then(|m| m.as_str())
            .ok_or_else(|| {
                OperationOutcome::error(
                    IssueType::Required,
                    format!("entry[{}].request.method is required", i),
                )
            })?
            .to_string();

        let url = request
            .get("url")
            .and_then(|u| u.as_str())
            .ok_or_else(|| {
                OperationOutcome::error(
                    IssueType::Required,
                    format!("entry[{}].request.url is required", i),
                )
            })?;

        let (resource_type, id) = parse_request_url(url).ok_or_else(|| {
            OperationOutcome::error(
                IssueType::Invalid,
                format!("entry[{}].request.url is invalid: '{}'", i, url),
            )
        })?;

        // `Type?query` / `Type/id?query`: the query apart.
        let (resource_type, query) = match resource_type.split_once('?') {
            Some((t, q)) => (t.to_string(), Some(q.to_string())),
            None => (resource_type, None),
        };
        let (id, query) = match id.as_deref().and_then(|i| i.split_once('?')) {
            Some((i, q)) => (Some(i.to_string()).filter(|i| !i.is_empty()), Some(q.to_string())),
            None => (id, query),
        };
        // A write names a FHIR id (`Patient/a/b` would store the id `a/b`).
        if let Some(id) = &id
            && method != "GET"
            && !sazare_core::validation::is_fhir_id(id)
        {
            return Err(OperationOutcome::error(
                IssueType::Invalid,
                format!("entry[{i}].request.url '{url}': '{id}' is not a FHIR id (1 to 64 letters, digits, '-' or '.')"),
            ));
        }
        if query.is_some() && method != "GET" {
            return Err(OperationOutcome::error(
                IssueType::NotSupported,
                format!("entry[{i}].request.url '{url}': a conditional {method} inside a Bundle is not supported (use ifNoneExist for a conditional create)"),
            ));
        }
        let full_url = entry.get("fullUrl").and_then(|f| f.as_str()).map(|s| s.to_string());
        let resource = entry.get("resource").cloned();
        let if_none_exist = request.get("ifNoneExist").and_then(|v| v.as_str()).map(|s| s.to_string());
        let if_match = request.get("ifMatch").and_then(|v| v.as_str()).map(etag_version);

        parsed.push(BundleEntry {
            method,
            resource_type,
            id,
            full_url,
            resource,
            query,
            if_none_exist,
            if_match,
            refused: None,
            warnings: Vec::new(),
            nothing_to_delete: false,
        });
    }
    Ok(parsed)
}

/// The checks a REST create/update applies to its body, for a Bundle entry:
/// the body is of the URL's type, a PUT's body id is the URL's id,
/// and a Subscription passes the Subscription rules.
pub(crate) fn check_entry_body(
    state: &AppState,
    method: &str,
    url_type: &str,
    url_id: Option<&str>,
    resource: &Value,
) -> Result<(), String> {
    let body_type = resource.get("resourceType").and_then(|v| v.as_str()).unwrap_or("");
    if body_type != url_type {
        return Err(format!(
            "resourceType '{}' does not match request URL type '{}'",
            body_type, url_type
        ));
    }
    if method == "PUT"
        && let Some(url_id) = url_id
    {
        crate::handlers::check_put_body_id(url_id, resource.get("id").and_then(|v| v.as_str()))?;
    }
    if url_type == "Subscription" {
        crate::subscription::validate_subscription(resource, &state.search_param_registry)?;
    }
    Ok(())
}

/// The permission an entry needs on its type.
fn entry_permission(e: &BundleEntry) -> char {
    match e.method.as_str() {
        "GET" | "HEAD" if e.id.is_some() => 'r',
        "GET" | "HEAD" => 's',
        "POST" => 'c',
        "PUT" | "PATCH" => 'u',
        "DELETE" => 'd',
        _ => 'c',
    }
}

/// Each entry's type and operation against the token's scopes — nothing of
/// the bodies (those are judged as stored, after `write::prepare`). One entry
/// out of scope refuses the whole Bundle, a batch too: entries of a batch are
/// otherwise independent, but a token sending what it may not is answered
/// as a direct request would be (403), not with a partial result.
fn authorize_scopes(state: &AppState, user: &AuthUser, entries: &[BundleEntry]) -> Result<(), OperationOutcome> {
    for (i, e) in entries.iter().enumerate() {
        let rt = e.resource_type.split('?').next().unwrap_or("");
        entry_scope(state, user, e, rt, entry_permission(e))
            .map_err(|m| OperationOutcome::error(IssueType::Forbidden, format!("entry[{i}]: {m}")))?;
    }
    Ok(())
}

/// Whether an entry is a read of a resource or a search of a type: what a
/// scope's query is evaluated for, as for the same request alone
/// (`auth::evaluates_queries`).
pub(crate) fn evaluates_queries(e: &BundleEntry) -> bool {
    matches!(e.method.as_str(), "GET" | "HEAD") && e.id.as_deref().is_none_or(|id| !id.contains('/') && !id.starts_with(['$', '_']))
}

/// An entry's type and permission against the token's scopes, as the same
/// request alone is checked before its handler: why it is refused.
fn entry_scope(state: &AppState, user: &AuthUser, e: &BundleEntry, rt: &str, perm: char) -> Result<(), String> {
    if evaluates_queries(e) {
        let registry = &state.search_param_registry;
        return match user.reach(registry, rt, perm) {
            None => Err(crate::auth::insufficient_reach(user, registry, rt, perm)),
            Some(crate::auth::Reach::Terms(terms)) if user.patient_id.is_none() && terms.iter().all(|t| t.patient) => {
                Err("Patient-scoped token without patient context".to_string())
            }
            Some(_) => Ok(()),
        };
    }
    if user.grant(rt, perm).is_none() {
        return Err(crate::auth::insufficient_scope(user, rt, perm));
    }
    crate::auth::patient_scope_may(user, &state.compartment_def, rt, perm)
}

/// Apply the per-request authorization rules to each Bundle entry: JWT scopes
/// (and the patient-token restrictions), then the patient compartment for the
/// entry's body (as `write::prepare` made it) and for the existing resource
/// it reads, replaces or deletes.
/// Why a Bundle's entries can't all go ahead.
enum EntryRefusal {
    /// Refused (403).
    Refused(OperationOutcome),
    /// Not there for the caller (404): a transaction entry on another
    /// patient's resource, as the request alone answers.
    NotThere(OperationOutcome),
}
use EntryRefusal::{NotThere, Refused};

impl From<OperationOutcome> for EntryRefusal {
    fn from(o: OperationOutcome) -> Self {
        Refused(o)
    }
}

fn authorize_entries(state: &AppState, user: &AuthUser, entries: &mut [BundleEntry], transaction: bool) -> Result<(), EntryRefusal> {
    use crate::compartment_check::{check_compartment_target, check_compartment_write};

    let deny = |i: usize, why: String| {
        OperationOutcome::error(IssueType::Forbidden, format!("entry[{i}]: {why}"))
    };
    // A body's urn:uuid references to sibling entries, resolved as a
    // transaction will (a batch stores them as they are): a PUT entry is its
    // Type/id; a POST entry gets a new id (so it is nobody's compartment yet).
    // What stands for that id is a reference of R4's form, as the one stored
    // will be (`Observation/new`: the check reads no id but a Patient's);
    // for a Patient it is none (`Patient/(new)`), so a Patient made in the
    // bundle is one the check can't tell, and no patient token names it.
    let refs: HashMap<String, String> = entries
        .iter()
        .filter(|_| transaction)
        .filter_map(|e| {
            let full = e.full_url.clone()?;
            let rt = e.resource_type.clone();
            // The entries a transaction resolves references to, and no
            // other (`named_by_its_full_url`): a DELETE's or a GET's
            // fullUrl stood for `Type/new` here and for nothing when the
            // transaction was written, so `Patient/b` written as a
            // DELETE entry's fullUrl was judged as that and stored as it
            // was.
            if !named_by_its_full_url(e) {
                return None;
            }
            match (e.method.as_str(), &e.id) {
                ("PUT", Some(id)) => Some((full, format!("{rt}/{id}"))),
                _ => {
                    let rt = rt.split('?').next().unwrap_or("");
                    Some((full, if rt == "Patient" { "Patient/(new)".to_string() } else { format!("{rt}/new") }))
                }
            }
        })
        .collect();
    for (i, e) in entries.iter_mut().enumerate().filter(|(_, e)| e.refused.is_none()) {
        // `Type?query` (conditional/search URLs) authorizes as `Type`.
        let rt = e.resource_type.split('?').next().unwrap_or("");
        let perm = entry_permission(e);
        entry_scope(state, user, e, rt, perm).map_err(|m| deny(i, m))?;
        let writes = !matches!(perm, 'r' | 's');

        let to_resp = |_| deny(i, "resource is not in the patient compartment".to_string());
        if let Some(body) = &e.resource
            && matches!(e.method.as_str(), "POST" | "PUT")
        {
            // As stored: references resolved; a POST's body id ignored, a
            // PUT's the URL's.
            let mut as_stored = body.clone();
            resolve_references(&mut as_stored, &refs);
            if let Some(obj) = as_stored.as_object_mut() {
                match (e.method.as_str(), &e.id) {
                    ("PUT", Some(id)) => {
                        obj.insert("id".into(), Value::String(id.clone()));
                    }
                    _ => {
                        obj.remove("id");
                    }
                }
            }
            check_compartment_write(Some(user), &state.compartment_def, rt, &as_stored, perm).map_err(to_resp)?;
        }
        // The resource the entry reads, replaces or deletes — or, deleted,
        // the record of what it was.
        let live = e.id.as_ref().and_then(|id| state.store.get(rt, id).ok().flatten());
        let current = live.clone().or_else(|| e.id.as_ref().and_then(|id| state.store.latest_version(rt, id).ok().flatten()));
        // A PUT that would create: not for a patient-scoped token, as alone
        // (404: a batch entry, or the whole transaction).
        if e.method == "PUT" && live.is_none() {
            let id = e.id.clone().unwrap_or_default();
            let was = current.as_deref().and_then(|d| serde_json::from_slice::<Value>(d).ok());
            if let Err((status, Json(outcome))) = crate::compartment_check::check_put_creates(Some(user), &state.compartment_def, rt, &id, was.as_ref()) {
                // Without `c`: a scope refusal, the whole Bundle's (403).
                if status == StatusCode::FORBIDDEN {
                    return Err(Refused(serde_json::from_value(outcome).unwrap_or_else(|_| {
                        OperationOutcome::forbidden(format!("entry[{i}]: creating {rt} needs the 'c' permission"))
                    })));
                }
                if transaction {
                    return Err(NotThere(serde_json::from_value(outcome).unwrap_or_else(|_| OperationOutcome::not_found(rt, &id))));
                }
                e.refused = Some(json!({"response": {"status": "404 Not Found", "outcome": outcome}}));
                continue;
            }
        }
        if let Some(data) = current
            && let Ok(existing) = serde_json::from_slice::<Value>(&data)
        {
            // Another patient's resource is not there for the caller, as the
            // same request alone answers: a read 404 (in the entry), a delete
            // of it deletes nothing (204), a PUT on it 404 — a batch entry, or
            // the whole transaction. A PUT on an id that *was* another
            // patient's (deleted) is refused (403): it would create there.
            // And one in the caller's patient's compartment and another's
            // too is there for the caller, to read: changing or deleting it
            // is refused as alone (403), not answered as if it weren't there.
            if writes && let Err(refused) = check_compartment_target(Some(user), &state.compartment_def, rt, &existing, perm) {
                if refused.0 == StatusCode::FORBIDDEN {
                    let why = refused.1.0["issue"][0]["diagnostics"].as_str().unwrap_or("resource is not in the patient compartment").to_string();
                    return Err(Refused(deny(i, why)));
                }
                if e.method == "DELETE" {
                    e.nothing_to_delete = true;
                } else if live.is_some() {
                    let id = e.id.clone().unwrap_or_default();
                    let outcome = OperationOutcome::not_found(rt, &id);
                    if transaction {
                        return Err(NotThere(outcome));
                    }
                    e.refused = Some(json!({"response": {"status": "404 Not Found", "outcome": outcome}}));
                } else {
                    return Err(Refused(to_resp(refused)));
                }
            }
        }
    }
    Ok(())
}

/// Recursively resolve urn:uuid references in a JSON value.
/// Whether a transaction resolves references to this entry by its
/// `fullUrl`: one that creates (POST) or writes a resource it names (PUT
/// with an id). The one answer for the transaction and for what judges it
/// beforehand (`authorize_entries`).
pub(crate) fn named_by_its_full_url(entry: &BundleEntry) -> bool {
    match entry.method.as_str() {
        "POST" => true,
        "PUT" => entry.id.is_some(),
        _ => false,
    }
}

pub(crate) fn resolve_references(value: &mut Value, ref_map: &HashMap<String, String>) {
    match value {
        Value::Object(map) => {
            if let Some(reference) = map.get_mut("reference")
                && let Some(ref_str) = reference.as_str()
                && let Some(resolved) = ref_map.get(ref_str)
            {
                *reference = Value::String(resolved.clone());
            }
            for v in map.values_mut() {
                resolve_references(v, ref_map);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                resolve_references(item, ref_map);
            }
        }
        _ => {}
    }
}

/// Build an error response entry for batch-response.
pub(crate) fn error_entry(status: &str, message: &str) -> Value {
    json!({
        "response": {
            "status": status,
            "outcome": OperationOutcome::error(IssueType::Processing, message)
        }
    })
}

/// POST / — process a Bundle (transaction or batch)
pub async fn process_bundle(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    auth_user: Option<axum::extract::Extension<AuthUser>>,
    headers: axum::http::HeaderMap,
    Json(bundle): Json<Value>,
) -> impl IntoResponse {
    let base_url = crate::handlers::base_url_from_headers(&headers);
    // Index and store writes happen under the write gate (shared), so an index
    // switch never finds a write between its two steps.
    let gate = state.write_gate.read().await;
    let auth_user = auth_user.map(|axum::extract::Extension(u)| u);
    let user_id = auth_user.as_ref().map(|u| u.user_id.clone());
    let audit_ctx = AuditContext::new(user_id, addr.ip().to_string());

    // Validate top-level structure
    let rt = bundle.get("resourceType").and_then(|v| v.as_str());
    if rt != Some("Bundle") {
        let outcome =
            OperationOutcome::error(IssueType::Invalid, "resourceType must be 'Bundle'");
        return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
    }

    let bundle_type = match bundle.get("type").and_then(|v| v.as_str()) {
        Some(t @ ("transaction" | "batch")) => t.to_string(),
        _ => {
            let outcome = OperationOutcome::error(
                IssueType::Invalid,
                "Bundle.type must be 'transaction' or 'batch'",
            );
            return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
        }
    };

    // Parse entries
    let mut entries = match parse_entries(&bundle) {
        Ok(e) => e,
        Err(outcome) => {
            return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
        }
    };

    // Scopes first, on every entry: a token that may not write a type is
    // refused the whole Bundle (403) before any body is looked at — a batch
    // entry refused by `prepare` must not answer 400 inside a 200 instead.
    if let Some(user) = auth_user.as_ref()
        && let Err(outcome) = authorize_scopes(&state, user, &entries)
    {
        return (StatusCode::FORBIDDEN, Json(json!(outcome))).into_response();
    }

    // Every body goes the way of any write first — its conditional references
    // resolved (as the caller), then validated — so the authorization below
    // judges it as stored. A transaction fails on the first that can't be; a
    // batch answers that entry with the error.
    for (i, e) in entries.iter_mut().enumerate() {
        if !matches!(e.method.as_str(), "POST" | "PUT") {
            continue;
        }
        let Some(body) = e.resource.as_mut() else { continue };
        match crate::write::prepare(&state, auth_user.as_ref(), body).await {
            Ok(result) => e.warnings = result.warnings,
            Err(r) => {
                let mut outcome = r.outcome;
                for issue in &mut outcome.issue {
                    issue.diagnostics = issue.diagnostics.take().map(|d| format!("entry[{i}]: {d}"));
                }
                if bundle_type == "transaction" {
                    crate::audit::log_operation_error(&audit_ctx, "TRANSACTION", "Bundle", None, "Entry refused", &state.audit);
                    return (r.status, Json(json!(outcome))).into_response();
                }
                let status = format!("{} {}", r.status.as_u16(), r.status.canonical_reason().unwrap_or(""));
                e.refused = Some(json!({"response": {"status": status, "outcome": outcome}}));
            }
        }
    }

    // Every entry is authorized up front, exactly like the equivalent direct
    // request; one refused entry refuses the whole Bundle.
    if let Some(user) = auth_user.as_ref()
        && let Err(refusal) = authorize_entries(&state, user, &mut entries, bundle_type == "transaction")
    {
        return match refusal {
            Refused(outcome) => (StatusCode::FORBIDDEN, Json(json!(outcome))).into_response(),
            NotThere(outcome) => (StatusCode::NOT_FOUND, Json(json!(outcome))).into_response(),
        };
    }

    let response = if bundle_type == "transaction" {
        transaction::process_transaction(&gate, &state, &audit_ctx, auth_user.as_ref(), entries).await
    } else {
        batch::process_batch(&gate, &state, &audit_ctx, auth_user.as_ref(), entries, &base_url).await
    };

    // Fire the BundleCreated lifecycle webhook on a successful bundle.
    if response.status().is_success() {
        state
            .webhook
            .trigger(crate::webhook::WebhookEvent::BundleCreated, bundle);
    }

    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_references_basic() {
        let mut resource = json!({
            "resourceType": "Observation",
            "subject": {
                "reference": "urn:uuid:abc-123"
            }
        });

        let mut ref_map = HashMap::new();
        ref_map.insert(
            "urn:uuid:abc-123".to_string(),
            "Patient/xyz-456".to_string(),
        );

        resolve_references(&mut resource, &ref_map);

        assert_eq!(
            resource["subject"]["reference"].as_str().unwrap(),
            "Patient/xyz-456"
        );
    }

    #[test]
    fn test_resolve_references_nested() {
        let mut resource = json!({
            "resourceType": "Encounter",
            "subject": {
                "reference": "urn:uuid:p1"
            },
            "contained": [{
                "resourceType": "Condition",
                "subject": {
                    "reference": "urn:uuid:p1"
                }
            }]
        });

        let mut ref_map = HashMap::new();
        ref_map.insert("urn:uuid:p1".to_string(), "Patient/real-id".to_string());

        resolve_references(&mut resource, &ref_map);

        assert_eq!(
            resource["subject"]["reference"].as_str().unwrap(),
            "Patient/real-id"
        );
        assert_eq!(
            resource["contained"][0]["subject"]["reference"]
                .as_str()
                .unwrap(),
            "Patient/real-id"
        );
    }

    #[test]
    fn test_resolve_references_no_match() {
        let mut resource = json!({
            "subject": {
                "reference": "Patient/existing-id"
            }
        });

        let ref_map = HashMap::new();
        resolve_references(&mut resource, &ref_map);

        assert_eq!(
            resource["subject"]["reference"].as_str().unwrap(),
            "Patient/existing-id"
        );
    }

    #[test]
    fn test_parse_request_url_post() {
        let (rt, id) = parse_request_url("Patient").unwrap();
        assert_eq!(rt, "Patient");
        assert_eq!(id, None);
    }

    #[test]
    fn test_parse_request_url_put() {
        let (rt, id) = parse_request_url("Patient/123").unwrap();
        assert_eq!(rt, "Patient");
        assert_eq!(id, Some("123".to_string()));
    }

    #[test]
    fn test_parse_request_url_empty() {
        assert!(parse_request_url("").is_none());
    }
}
