//! Batch Bundle processing (each entry independent)

use super::{error_entry, BundleEntry};
use crate::audit::{self, AuditContext};
use crate::{conditional_create_check, ConditionalResult, AppState};

use axum::{
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde_json::{json, Value};
use std::sync::Arc;

/// Process a batch Bundle (each entry independent).
pub(super) async fn process_batch(
    gate: &crate::handlers::Gate<'_>,
    state: &Arc<AppState>,
    audit_ctx: &AuditContext,
    auth_user: Option<&crate::auth::AuthUser>,
    mut entries: Vec<BundleEntry>,
    base_url: &str,
) -> axum::response::Response {
    let mut response_entries: Vec<Value> = Vec::with_capacity(entries.len());

    for (i, entry) in entries.iter_mut().enumerate() {
        if let Some(refused) = entry.refused.take() {
            response_entries.push(refused);
            continue;
        }
        if entry.method == "GET" && entry.id.is_none() {
            response_entries.push(batch_search(state, audit_ctx, auth_user, entry, base_url).await);
            continue;
        }
        let result = process_batch_entry(gate, state, auth_user, entry, i).await;
        response_entries.push(result);
    }

    audit::log_operation_success(
        audit_ctx, "BATCH", "Bundle",
        &format!("{} entries", response_entries.len()),
        &state.audit,
    );

    super::attach_warnings(&entries, &mut response_entries);
    let response_bundle = json!({
        "resourceType": "Bundle",
        "type": "batch-response",
        "entry": response_entries
    });

    (StatusCode::OK, Json(response_bundle)).into_response()
}

/// Fire subscription notifications and lifecycle webhooks for a created/updated
/// resource, matching the single-resource CRUD handlers.
fn notify_change(state: &Arc<AppState>, resource_type: &str, id: &str, resource: &Value) {
    state.webhook.maybe_task_completed(resource);
    let state = state.clone();
    let rt = resource_type.to_string();
    let rid = id.to_string();
    let rv = resource.clone();
    tokio::spawn(async move {
        crate::subscription::SubscriptionManager::notify(&state, &rt, &rid, &rv).await;
    });
}

/// Process a single batch entry independently.
/// A search inside a batch (`GET Patient?gender=female`): the searchset
/// Bundle the same search answers on its own, as the entry's resource.
async fn batch_search(
    state: &Arc<AppState>,
    audit_ctx: &AuditContext,
    auth_user: Option<&crate::auth::AuthUser>,
    entry: &BundleEntry,
    base_url: &str,
) -> Value {
    let result = crate::handlers::search::do_search(
        state.clone(),
        entry.resource_type.clone(),
        entry.query.clone().unwrap_or_default(),
        auth_user.cloned(),
        audit_ctx.clone(),
        base_url.to_string(),
    )
    .await;
    let (status, body) = match result {
        Ok(response) => {
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap_or_default();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(json!({})))
        }
        Err((status, axum::Json(body))) => (status, body),
    };
    let line = format!("{} {}", status.as_u16(), status.canonical_reason().unwrap_or(""));
    if status.is_success() {
        json!({"resource": body, "response": {"status": line}})
    } else {
        json!({"response": {"status": line, "outcome": body}})
    }
}

async fn process_batch_entry(
    gate: &crate::handlers::Gate<'_>,
    state: &Arc<AppState>,
    auth_user: Option<&crate::auth::AuthUser>,
    entry: &mut BundleEntry,
    index: usize,
) -> Value {
    match entry.method.as_str() {
        "POST" => {
            // Check ifNoneExist (conditional create)
            if let Some(ref query) = entry.if_none_exist {
                match conditional_create_check(state, auth_user, &entry.resource_type, query).await {
                    ConditionalResult::Exists(existing) => {
                        let existing_id = existing.get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        return json!({
                            "response": {
                                "status": "200 OK",
                                "location": format!("{}/{}", entry.resource_type, existing_id)
                            }
                        });
                    }
                    ConditionalResult::MultipleMatches => {
                        return error_entry(
                            "412 Precondition Failed",
                            &format!("entry[{}]: Multiple matches for ifNoneExist: {}", index, query),
                        );
                    }
                    ConditionalResult::SearchError(e) => {
                        return error_entry(
                            "400 Bad Request",
                            &format!("entry[{}]: ifNoneExist search failed: {}", index, e),
                        );
                    }
                    ConditionalResult::NoSearch(e) => {
                        return error_entry("403 Forbidden", &format!("entry[{}]: {}", index, e));
                    }
                    ConditionalResult::NoMatch => { /* proceed to create */ }
                }
            }

            let (method, url_type, url_id) = (entry.method.clone(), entry.resource_type.clone(), entry.id.clone());
            let resource = match &mut entry.resource {
                Some(r) => r,
                None => {
                    return error_entry(
                        "400 Bad Request",
                        &format!("entry[{}].resource is required for POST", index),
                    );
                }
            };

            if let Err(e) = super::check_entry_body(state, &method, &url_type, url_id.as_deref(), resource) {
                return error_entry("400 Bad Request", &format!("entry[{index}]: {e}"));
            }

            // Validated (with its conditional references resolved) by
            // `write::prepare` before the entries were authorized.

            let id = uuid::Uuid::new_v4().to_string();
            let version_id = "1".to_string();

            if let Some(obj) = resource.as_object_mut() {
                obj.insert("id".to_string(), json!(id));
                crate::handlers::merge_version_meta(obj, &version_id);
            }

            let data = serde_json::to_vec(&resource).unwrap();
            match state
                .store
                .put_with_version(&entry.resource_type, &id, &version_id, &data, "POST")
            {
                Ok(()) => {
                    crate::handlers::index_as_stored(gate, state, &entry.resource_type, &id).await;

                    notify_change(state, &entry.resource_type, &id, resource);
                    json!({
                        "response": {
                            "status": "201 Created",
                            "location": format!("{}/{}/_history/1", entry.resource_type, id)
                        }
                    })
                }
                Err(e) => error_entry("500 Internal Server Error", &e.to_string()),
            }
        }
        "PUT" => {
            let id = match &entry.id {
                Some(id) => id.clone(),
                None => {
                    return error_entry(
                        "400 Bad Request",
                        &format!(
                            "entry[{}].request.url must include id for PUT",
                            index
                        ),
                    );
                }
            };

            let (method, url_type, url_id) = (entry.method.clone(), entry.resource_type.clone(), entry.id.clone());
            let resource = match &mut entry.resource {
                Some(r) => r,
                None => {
                    return error_entry(
                        "400 Bad Request",
                        &format!("entry[{}].resource is required for PUT", index),
                    );
                }
            };

            if let Err(e) = super::check_entry_body(state, &method, &url_type, url_id.as_deref(), resource) {
                return error_entry("400 Bad Request", &format!("entry[{index}]: {e}"));
            }

            // Validated (with its conditional references resolved) by
            // `write::prepare` before the entries were authorized.

            // Each write against the version it read (compare-and-swap): one
            // another write stored meanwhile is read again, as an update by
            // id does (two writing one version: the second's history row
            // clashed, a 500); `ifMatch` replaces only that version.
            const MAX_ATTEMPTS: usize = 20;
            let mut attempt = 0;
            let (is_create, version_id, written) = loop {
                attempt += 1;
                let (is_create, version_id, current) = match state.store.get(&entry.resource_type, &id) {
                    Ok(Some(existing)) => {
                        let current = super::stored_version(&existing);
                        let n: i64 = current.as_deref().and_then(|s| s.parse().ok()).unwrap_or(0);
                        (false, (n + 1).to_string(), Some(current.unwrap_or_else(|| "0".to_string())))
                    }
                    Ok(None) => match state.store.next_version(&entry.resource_type, &id) {
                        Ok(v) => (true, v, None),
                        Err(e) => return error_entry("500 Internal Server Error", &e.to_string()),
                    },
                    Err(e) => {
                        return error_entry("500 Internal Server Error", &e.to_string());
                    }
                };
                if let Some(want) = &entry.if_match
                    && current.as_deref() != Some(want.as_str())
                {
                    return error_entry(
                        "412 Precondition Failed",
                        &format!("entry[{index}]: {}/{id} is not at version {want}", entry.resource_type),
                    );
                }

                if let Some(obj) = resource.as_object_mut() {
                    obj.insert("id".to_string(), json!(id));
                    crate::handlers::merge_version_meta(obj, &version_id);
                }

                let data = serde_json::to_vec(&resource).unwrap();
                crate::test_hooks::before_compare_and_swap(&id).await;
                match state.store.put_with_version_cas(&entry.resource_type, &id, current.as_deref(), &version_id, &data, "PUT") {
                    Ok(true) => break (is_create, version_id, Ok(())),
                    Ok(false) if entry.if_match.is_some() => {
                        return error_entry(
                            "412 Precondition Failed",
                            &format!("entry[{index}]: {}/{id} changed meanwhile", entry.resource_type),
                        );
                    }
                    Ok(false) if attempt >= MAX_ATTEMPTS => {
                        return error_entry(
                            "409 Conflict",
                            &format!("entry[{index}]: {}/{id} was modified concurrently; retry the update", entry.resource_type),
                        );
                    }
                    Ok(false) => continue,
                    Err(e) => break (is_create, version_id, Err(e)),
                }
            };
            match written {
                Ok(()) => {
                    crate::handlers::index_as_stored(gate, state, &entry.resource_type, &id).await;

                    notify_change(state, &entry.resource_type, &id, resource);
                    let status = if is_create {
                        "201 Created"
                    } else {
                        "200 OK"
                    };
                    json!({
                        "response": {
                            "status": status,
                            "location": format!("{}/{}/_history/{}", entry.resource_type, id, version_id)
                        }
                    })
                }
                Err(e) => error_entry("500 Internal Server Error", &e.to_string()),
            }
        }
        "DELETE" => {
            let id = match &entry.id {
                Some(id) => id.clone(),
                None => {
                    return error_entry(
                        "400 Bad Request",
                        &format!(
                            "entry[{}].request.url must include id for DELETE",
                            index
                        ),
                    );
                }
            };

            if let Some(want) = &entry.if_match {
                // Nothing there for the caller: no version to match.
                let current = if entry.nothing_to_delete { None } else { state.store.get(&entry.resource_type, &id).ok().flatten() };
                if current.as_deref().and_then(super::stored_version).as_deref() != Some(want.as_str()) {
                    return error_entry(
                        "412 Precondition Failed",
                        &format!("entry[{index}]: {}/{id} is not at version {want}", entry.resource_type),
                    );
                }
            }
            if entry.nothing_to_delete {
                return json!({"response": { "status": "204 No Content" }});
            }
            match state.store.delete(&entry.resource_type, &id) {
                Ok(_) => {
                    crate::handlers::index_as_stored(gate, state, &entry.resource_type, &id).await;

                    json!({
                        "response": { "status": "204 No Content" }
                    })
                }
                Err(e) => error_entry("500 Internal Server Error", &e.to_string()),
            }
        }
        "GET" => {
            // Read by id (Type/id). FHIR also allows search GETs in a batch;
            // those are not supported yet and fall through to the id check.
            let id = match &entry.id {
                Some(id) => id.clone(),
                None => {
                    return error_entry(
                        "400 Bad Request",
                        &format!("entry[{}].request.url must include id for GET", index),
                    );
                }
            };

            match state.store.get(&entry.resource_type, &id) {
                Ok(Some(data)) => {
                    let resource: Value = serde_json::from_slice(&data).unwrap_or(json!({}));
                    // Out of what the caller's scopes reach (another patient's,
                    // outside a scope's query): as if there were none.
                    if crate::compartment_check::check_read(state, auth_user, &entry.resource_type, &resource).is_err() {
                        return json!({"response": { "status": "404 Not Found" }});
                    }
                    json!({
                        "resource": resource,
                        "response": { "status": "200 OK" }
                    })
                }
                // Deleted: 410, as a read of it answers — when it was the
                // caller's to read (another patient's: as if there were none).
                Ok(None) => match crate::handlers::crud::deleted_content(state, &entry.resource_type, &id) {
                    Some(was)
                        if crate::compartment_check::check_read(state, auth_user, &entry.resource_type, &was).is_ok() =>
                    {
                        json!({"response": { "status": "410 Gone" }})
                    }
                    _ => json!({"response": { "status": "404 Not Found" }}),
                },
                Err(e) => error_entry("500 Internal Server Error", &e.to_string()),
            }
        }
        other => error_entry(
            "400 Bad Request",
            &format!(
                "entry[{}].request.method '{}' is not supported",
                index, other
            ),
        ),
    }
}
