//! Transaction Bundle processing (all-or-nothing)

use super::{resolve_references, BundleEntry};
use crate::audit::{self, AuditContext};
use crate::{conditional_create_check, ConditionalResult, AppState};

use axum::{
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
use std::sync::Arc;

/// Process a transaction Bundle (all-or-nothing).
pub(super) async fn process_transaction(
    gate: &crate::handlers::Gate<'_>,
    state: &Arc<AppState>,
    audit_ctx: &AuditContext,
    auth_user: Option<&crate::auth::AuthUser>,
    mut entries: Vec<BundleEntry>,
) -> axum::response::Response {
    // Phase 1: Validate all resources that will be created/updated
    for (i, entry) in entries.iter().enumerate() {
        match entry.method.as_str() {
            "POST" | "PUT" => {
                let resource = match &entry.resource {
                    Some(r) => r,
                    None => {
                        let outcome = OperationOutcome::error(
                            IssueType::Required,
                            format!("entry[{}].resource is required for {}", i, entry.method),
                        );
                        audit::log_operation_error(
                            audit_ctx, "TRANSACTION", "Bundle", None,
                            "Missing resource in entry", &state.audit,
                        );
                        return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
                    }
                };
                // The body's resourceType must match the request URL's type — a
                // REST create checks this, so a bundle entry must too (otherwise
                // an Observation could be stored under type Patient).
                if let Err(e) = super::check_entry_body(state, &entry.method, &entry.resource_type, entry.id.as_deref(), resource) {
                    let outcome = OperationOutcome::error(IssueType::Invalid, format!("entry[{i}]: {e}"));
                    return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
                }
                // Validated (with its conditional references resolved) by
                // `write::prepare` before the entries were authorized.
            }
            "DELETE" => {}
            _ => {
                let outcome = OperationOutcome::error(
                    IssueType::NotSupported,
                    format!(
                        "entry[{}].request.method '{}' is not supported (use POST, PUT, or DELETE)",
                        i, entry.method
                    ),
                );
                return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
            }
        }
    }

    // Two conditional creates with one condition: finding nothing, both were
    // created, a duplicate where the condition was there to prevent one. http.html
    // says nothing of it; refused whether or not they find something, as HAPI
    // FHIR (8.12) does, so the answer doesn't depend on what is stored.
    let mut conditions: HashMap<(&str, &str), usize> = HashMap::new();
    for (i, entry) in entries.iter().enumerate() {
        if entry.method == "POST"
            && let Some(query) = &entry.if_none_exist
            && let Some(first) = conditions.insert((entry.resource_type.as_str(), query.as_str()), i)
        {
            let outcome = OperationOutcome::error(
                IssueType::Invalid,
                format!(
                    "entry[{first}] and entry[{i}] are conditional creates of {}?{query}: one condition in a transaction once (else the resource is created twice)",
                    entry.resource_type
                ),
            );
            audit::log_operation_error(audit_ctx, "TRANSACTION", "Bundle", None, "One conditional create twice in a transaction", &state.audit);
            return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
        }
    }

    // Phase 2: Assign IDs for POST entries and build reference map
    let mut ref_map: HashMap<String, String> = HashMap::new();
    let mut assigned: Vec<(String, String)> = Vec::with_capacity(entries.len());
    let mut conditional_existing: Vec<Option<Value>> = vec![None; entries.len()];

    for (i, entry) in entries.iter_mut().enumerate() {
        let id = match entry.method.as_str() {
            "POST" => {
                // Check ifNoneExist before assigning a new ID
                if let Some(ref query) = entry.if_none_exist {
                    match conditional_create_check(state, auth_user, &entry.resource_type, query).await {
                        ConditionalResult::Exists(existing) => {
                            let existing_id = existing.get("id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            if let Some(ref full_url) = entry.full_url {
                                ref_map.insert(
                                    full_url.clone(),
                                    format!("{}/{}", entry.resource_type, existing_id),
                                );
                            }
                            conditional_existing[i] = Some(existing);
                            assigned.push((entry.resource_type.clone(), existing_id));
                            continue;
                        }
                        ConditionalResult::MultipleMatches => {
                            let outcome = OperationOutcome::error(
                                IssueType::MultipleMatches,
                                format!(
                                    "entry[{}]: Multiple matches for ifNoneExist: {}",
                                    i, query
                                ),
                            );
                            audit::log_operation_error(
                                audit_ctx, "TRANSACTION", "Bundle", None,
                                "Multiple matches for ifNoneExist", &state.audit,
                            );
                            return (StatusCode::PRECONDITION_FAILED, Json(json!(outcome))).into_response();
                        }
                        ConditionalResult::SearchError(e) => {
                            let outcome = OperationOutcome::error(
                                IssueType::Processing,
                                format!("entry[{}]: ifNoneExist search failed: {}", i, e),
                            );
                            return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
                        }
                        ConditionalResult::NoSearch(e) => {
                            let outcome = OperationOutcome::error(IssueType::Forbidden, format!("entry[{i}]: {e}"));
                            return (StatusCode::FORBIDDEN, Json(json!(outcome))).into_response();
                        }
                        ConditionalResult::NoMatch => { /* proceed to create */ }
                    }
                }

                let new_id = uuid::Uuid::new_v4().to_string();
                if let Some(ref full_url) = entry.full_url {
                    ref_map.insert(
                        full_url.clone(),
                        format!("{}/{}", entry.resource_type, new_id),
                    );
                }
                new_id
            }
            "PUT" | "DELETE" => match &entry.id {
                Some(id) => {
                    // A PUT entry may be referenced by sibling entries via its
                    // urn:uuid fullUrl — register it so those references resolve
                    // (previously only POST entries were added to the map).
                    if entry.method == "PUT"
                        && let Some(ref full_url) = entry.full_url
                    {
                        ref_map.insert(
                            full_url.clone(),
                            format!("{}/{}", entry.resource_type, id),
                        );
                    }
                    id.clone()
                }
                None => {
                    let outcome = OperationOutcome::error(
                        IssueType::Required,
                        format!(
                            "request.url must include resource id for {} (e.g. 'Patient/123')",
                            entry.method
                        ),
                    );
                    return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
                }
            },
            _ => unreachable!(),
        };
        assigned.push((entry.resource_type.clone(), id));
    }

    // A resource appears in a transaction once (http.html: "If any resource
    // identities (including resolved identities from conditional update/delete)
    // overlap in steps 1-3, then the transaction SHALL fail"): two PUTs of one
    // id were stored as two versions, the last one winning. Each entry that
    // writes (PUT, DELETE) is counted, a DELETE of what the caller can't see
    // too: counted only when visible, two DELETEs of one id would answer 400 or
    // 200 by whether another patient's resource is there. A conditional create
    // that matched writes nothing: what it found is counted against the PUTs and
    // DELETEs (one of them would change it), not against another create that
    // found the same (that names it twice, and writes it no times).
    let mut written: HashMap<(&str, &str), usize> = HashMap::new();
    let mut found: Vec<(usize, (&str, &str))> = Vec::new();
    for (i, (rt, id)) in assigned.iter().enumerate() {
        let key = (rt.as_str(), id.as_str());
        let clash = if conditional_existing[i].is_some() {
            found.push((i, key));
            written.get(&key).copied()
        } else {
            written.insert(key, i).or_else(|| found.iter().find(|(_, k)| *k == key).map(|(f, _)| *f))
        };
        if let Some(first) = clash {
            let outcome = OperationOutcome::error(
                IssueType::Invalid,
                format!("entry[{first}] and entry[{i}] are both {rt}/{id}: a resource may appear in a transaction once"),
            );
            audit::log_operation_error(audit_ctx, "TRANSACTION", "Bundle", None, "A resource twice in a transaction", &state.audit);
            return (StatusCode::BAD_REQUEST, Json(json!(outcome))).into_response();
        }
    }

    // Phase 3: Resolve urn:uuid references in all resources (conditional
    // ones were resolved with the rest of `write::prepare`, before the
    // entries were authorized).
    for entry in entries.iter_mut() {
        if let Some(ref mut resource) = entry.resource {
            resolve_references(resource, &ref_map);
        }
    }

    // Phase 4: Execute all operations in a single SQLite transaction
    let mut resources_for_index: Vec<(String, String, Value)> = Vec::new();
    let mut deleted_for_index: Vec<(String, String)> = Vec::new();
    let mut response_entries: Vec<Value> = Vec::with_capacity(entries.len());

    #[allow(clippy::result_large_err)]
    let tx_result = state.store.in_transaction(|ops| {
        for (i, entry) in entries.iter_mut().enumerate() {
            // Skip conditional-existing entries (ifNoneExist matched)
            if conditional_existing[i].is_some() {
                let (ref resource_type, ref id) = assigned[i];
                response_entries.push(json!({
                    "response": {
                        "status": "200 OK",
                        "location": format!("{}/{}", resource_type, id)
                    }
                }));
                continue;
            }

            let (ref resource_type, ref id) = assigned[i];
            // `ifMatch`: the version the entry expects (checked in the
            // transaction, so nothing changes in between).
            if let Some(want) = &entry.if_match {
                // Nothing there for the caller: no version to match.
                let current = if entry.nothing_to_delete { None } else { ops.get(resource_type, id)?.as_deref().and_then(super::stored_version) };
                if current.as_deref() != Some(want.as_str()) {
                    return Err(sazare_store::StoreError::Other(format!(
                        "{}: entry[{i}] {resource_type}/{id} expects version {want}, the current one is {}",
                        super::IF_MATCH_FAILED,
                        current.as_deref().unwrap_or("none (not found)")
                    )));
                }
            }
            match entry.method.as_str() {
                "POST" => {
                    let resource = entry.resource.as_mut().unwrap();
                    let version_id = "1".to_string();

                    if let Some(obj) = resource.as_object_mut() {
                        obj.insert("id".to_string(), json!(id));
                        crate::handlers::merge_version_meta(obj, &version_id);
                    }

                    let data = serde_json::to_vec(&resource).map_err(|e| {
                        sazare_store::StoreError::Other(format!("serialize failed: {e}"))
                    })?;
                    ops.put_with_version(resource_type, id, &version_id, &data, "POST")?;

                    resources_for_index.push((
                        resource_type.clone(),
                        id.clone(),
                        resource.clone(),
                    ));
                    response_entries.push(json!({
                        "response": {
                            "status": "201 Created",
                            "location": format!("{}/{}/_history/1", resource_type, id)
                        }
                    }));
                }
                "PUT" => {
                    let resource = entry.resource.as_mut().unwrap();

                    // Determine version from existing resource
                    let existing = ops.get(resource_type, id)?;
                    let is_create = existing.is_none();
                    let version_id = match existing {
                        Some(existing) => {
                            let existing: Value =
                                serde_json::from_slice(&existing).unwrap_or(json!({}));
                            let current: i64 = existing
                                .get("meta")
                                .and_then(|m| m.get("versionId"))
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            (current + 1).to_string()
                        }
                        // Continue a deleted resource's history.
                        None => ops.next_version(resource_type, id)?,
                    };

                    if let Some(obj) = resource.as_object_mut() {
                        obj.insert("id".to_string(), json!(id));
                        crate::handlers::merge_version_meta(obj, &version_id);
                    }

                    let data = serde_json::to_vec(&resource).map_err(|e| {
                        sazare_store::StoreError::Other(format!("serialize failed: {e}"))
                    })?;
                    ops.put_with_version(resource_type, id, &version_id, &data, "PUT")?;

                    resources_for_index.push((
                        resource_type.clone(),
                        id.clone(),
                        resource.clone(),
                    ));

                    let status = if is_create {
                        "201 Created"
                    } else {
                        "200 OK"
                    };
                    response_entries.push(json!({
                        "response": {
                            "status": status,
                            "location": format!("{}/{}/_history/{}", resource_type, id, version_id)
                        }
                    }));
                }
                "DELETE" => {
                    // Another patient's, for a patient-scoped token: nothing
                    // to delete, as for an id that isn't there.
                    if !entry.nothing_to_delete {
                        let _existed = ops.delete(resource_type, id)?;
                        deleted_for_index.push((resource_type.clone(), id.clone()));
                    }
                    response_entries.push(json!({
                        "response": { "status": "204 No Content" }
                    }));
                }
                _ => unreachable!(),
            }
        }
        Ok(())
    });

    if let Err(e) = tx_result {
        if let sazare_store::StoreError::Other(msg) = &e
            && msg.starts_with(super::IF_MATCH_FAILED)
        {
            audit::log_operation_error(audit_ctx, "TRANSACTION", "Bundle", None, msg, &state.audit);
            return (
                StatusCode::PRECONDITION_FAILED,
                Json(json!(OperationOutcome::error(IssueType::Conflict, format!("Transaction failed: {msg}")))),
            )
                .into_response();
        }
        let outcome = OperationOutcome::storage_error(format!("Transaction failed: {}", e));
        audit::log_operation_error(
            audit_ctx, "TRANSACTION", "Bundle", None,
            &e.to_string(), &state.audit,
        );
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!(outcome))).into_response();
    }

    // Phase 5: Update indices (outside SQLite transaction — separate DB)
    // Each resource the transaction touched gets the index of what is now
    // stored (a resource appears once, checked above; read from the store
    // all the same, so the index can only follow what was written).
    {
        let mut touched: Vec<(&String, &String)> = Vec::new();
        for (rt, id) in deleted_for_index.iter().map(|(r, i)| (r, i)).chain(resources_for_index.iter().map(|(r, i, _)| (r, i))) {
            if !touched.contains(&(rt, id)) {
                touched.push((rt, id));
            }
        }
        let index = state.index.lock().await;
        for (resource_type, id) in touched {
            let stored = state.store.get(resource_type, id).ok().flatten().and_then(|d| serde_json::from_slice::<Value>(&d).ok());
            match stored {
                Some(resource) => crate::handlers::update_search_index(gate, &index, &state.search_param_registry, resource_type, id, &resource),
                None => {
                    crate::handlers::remove_search_index(gate, &index, resource_type, id);
                }
            }
        }
    }

    // Fire subscription notifications and lifecycle webhooks for every created
    // or updated resource — transaction is the most common ingestion path, and
    // these were previously only triggered by the single-resource CRUD handlers.
    for (resource_type, id, resource) in &resources_for_index {
        state.webhook.maybe_task_completed(resource);
        let state = state.clone();
        let rt = resource_type.clone();
        let rid = id.clone();
        let rv = resource.clone();
        tokio::spawn(async move {
            crate::subscription::SubscriptionManager::notify(&state, &rt, &rid, &rv).await;
        });
    }

    audit::log_operation_success(
        audit_ctx, "TRANSACTION", "Bundle",
        &format!("{} entries", response_entries.len()),
        &state.audit,
    );

    super::attach_warnings(&entries, &mut response_entries);
    let response_bundle = json!({
        "resourceType": "Bundle",
        "type": "transaction-response",
        "entry": response_entries
    });

    (StatusCode::OK, Json(response_bundle)).into_response()
}
