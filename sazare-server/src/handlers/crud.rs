use axum::{
    extract::{Path, Request, State},
    http::{header, StatusCode},
    response::{IntoResponse, Json, Response},
};
use http_body_util::BodyExt;
use sazare_core::{
    operation_outcome::IssueType,
    OperationOutcome, Resource,
};
use serde_json::{json, Value};
use std::sync::Arc;

use crate::audit::{self, AuditContext};
use crate::auth::AuthUser;
use crate::compartment_check::{check_compartment_access, check_compartment_target, check_compartment_write, check_put_creates};
use crate::subscription::SubscriptionManager;
use crate::{AppState, ConditionalResult};
use super::{
    base_url_from_headers, extract_version, response_with_etag, response_with_headers,
    update_search_index, version_location,
};

/// Extract headers and JSON body from a Request
pub(crate) async fn extract_body(request: Request) -> Result<(axum::http::HeaderMap, Value), (StatusCode, Json<Value>)> {
    let (parts, body) = request.into_parts();
    let bytes = body
        .collect()
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!(OperationOutcome::error(IssueType::Invalid, e.to_string()))),
            )
        })?
        .to_bytes();

    let value: Value = serde_json::from_slice(&bytes).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(IssueType::Invalid, e.to_string()))),
        )
    })?;

    Ok((parts.headers, value))
}

/// Create resource (POST /{resource_type})
pub async fn create(
    State(state): State<Arc<AppState>>,
    Path(resource_type): Path<String>,
    request: Request,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();
    let (headers, mut body) = extract_body(request).await?;
    // Conditional references resolved, then validated — as on every write
    // path; compartments below judge it as stored.
    crate::write::prepare(&state, auth_user.as_ref(), &mut body).await.map_err(|r| r.into_error())?;
    // Index and store writes happen under the write gate (shared), so an index
    // switch never finds a write between its two steps. Taken once the body
    // is in: a slow upload must not hold up a switch (or, behind a waiting
    // switch, every other write).
    let gate = state.write_gate.read().await;

    // Compartment check: patient-scoped tokens can only create resources in
    // their compartment — judged on what is stored: without the body's id,
    // which a create ignores (a Patient "p1" would be stored under a new id).
    let mut as_stored = body.clone();
    if let Some(obj) = as_stored.as_object_mut() {
        obj.remove("id");
    }
    check_compartment_write(auth_user.as_ref(), &state.compartment_def, &resource_type, &as_stored, 'c')?;

    // Conditional create: If-None-Exist header
    if let Some(if_none_exist) = headers.get("If-None-Exist").and_then(|v| v.to_str().ok()) {
        match crate::conditional_create_check(&state, auth_user.as_ref(), &resource_type, if_none_exist).await {
            ConditionalResult::Exists(existing) => {
                return Ok(response_with_etag(StatusCode::OK, existing).into_response());
            }
            ConditionalResult::MultipleMatches => {
                return Err((
                    StatusCode::PRECONDITION_FAILED,
                    Json(json!(OperationOutcome::error(
                        IssueType::MultipleMatches,
                        "Multiple matches for If-None-Exist"
                    ))),
                ));
            }
            ConditionalResult::SearchError(e) => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(json!(OperationOutcome::error(IssueType::Processing, e))),
                ));
            }
            ConditionalResult::NoSearch(e) => {
                return Err((StatusCode::FORBIDDEN, Json(json!(OperationOutcome::forbidden(e)))));
            }
            ConditionalResult::NoMatch => { /* proceed */ }
        }
    }


    let mut resource: Resource = Resource::from_value(body).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(IssueType::Invalid, e.to_string()))),
        )
    })?;

    // Verify resourceType matches
    if resource.resource_type != resource_type {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(
                IssueType::Invalid,
                format!(
                    "The resource in the body is a {}, but the URL is for {}. \
                     Post to /{} instead, or change the body's resourceType.",
                    resource.resource_type, resource_type, resource.resource_type
                )
            ))),
        ));
    }

    // The server assigns the id: one in the body is ignored, as R4 specifies
    // (and as transaction and batch entries always did). To choose the id,
    // PUT to it.
    let id = uuid::Uuid::new_v4().to_string();
    resource.id = Some(id.clone());
    let version_id = "1".to_string();
    let now = sazare_core::date::now_instant();
    let mut meta = resource.meta.take().unwrap_or_default();
    meta.version_id = Some(version_id.clone());
    meta.last_updated = Some(now);
    resource.meta = Some(meta);

    // Save
    let json_bytes = serde_json::to_vec(&resource).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!(OperationOutcome::storage_error(e.to_string()))),
        )
    })?;

    // The search index, then the store. They are separate SQLite databases,
    // so the two writes can't share a transaction; a crash between them, in
    // either order, is put right at the next start (`consistency::catch_up`:
    // the index notes what it wrote, the store numbers its changes; an index
    // from before those records, met only while it is rebuilt from the store,
    // is put right by that rebuild), and a switch of index generations never
    // falls between them (both under the write gate). The order matters only
    // for that moment while running: a search may find the resource by its
    // new contents and return what is stored (an update: the old contents; a
    // create: nothing, the match dropped, though the total still counts it).
    // Conditional update writes the
    // store first (an update: found by its old contents, returned with the
    // new; a create: not found yet).
    let resource_value = serde_json::to_value(&resource).unwrap_or_default();
    {
        let index = state.index.lock().await;
        update_search_index(&gate, &index, &state.search_param_registry, &resource_type, &id, &resource_value);
    }

    // Compare-and-swap on "absent": two creates racing for the same
    // client-chosen id can't both succeed.
    let created = state
        .store
        .put_with_version_cas(&resource_type, &id, None, &version_id, &json_bytes, "POST")
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!(OperationOutcome::storage_error(e.to_string()))),
            )
        })?;
    if !created {
        // Put the index back to what is stored (or nothing, if the winner of
        // the race was since deleted).
        restore_index(&gate, &state, &resource_type, &id).await;
        return Err((
            StatusCode::CONFLICT,
            Json(json!(OperationOutcome::error(
                IssueType::Conflict,
                format!("{}/{} already exists; use PUT to update it", resource_type, id)
            ))),
        ));
    }

    // Audit log
    audit::log_operation_success(&audit_ctx, "CREATE", &resource_type, &id, &state.audit);

    // Subscription notification (background)
    {
        let state = state.clone();
        let rt = resource_type.clone();
        let rid = id.clone();
        let rv = resource_value.clone();
        tokio::spawn(async move {
            SubscriptionManager::notify(&state, &rt, &rid, &rv).await;
        });
    }

    // Lifecycle webhook: fire if this is a completed Task.
    state.webhook.maybe_task_completed(&resource_value);

    let location = version_location(&base_url_from_headers(&headers), &resource_type, &id, &version_id);
    Ok(response_with_headers(StatusCode::CREATED, resource_value, Some(location)).into_response())
}

/// Read resource (GET /{resource_type}/{id})
pub async fn read(
    State(state): State<Arc<AppState>>,
    Path((resource_type, id)): Path<(String, String)>,
    request: Request,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();

    match state.store.get(&resource_type, &id) {
        Ok(Some(data)) => {
            let resource: Value = serde_json::from_slice(&data).map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!(OperationOutcome::storage_error(e.to_string()))),
                )
            })?;

            // Compartment check
            check_compartment_access(auth_user.as_ref(), &state.compartment_def, &resource_type, &resource)?;

            audit::log_operation_success(&audit_ctx, "READ", &resource_type, &id, &state.audit);
            Ok(response_with_etag(StatusCode::OK, resource).into_response())
        }
        Ok(None) => {
            // A previously-deleted resource is Gone (410), not merely Not Found —
            // to whom it belonged: someone else's is a 403 (as it was).
            if let Some(was) = deleted_content(&state, &resource_type, &id) {
                check_compartment_access(auth_user.as_ref(), &state.compartment_def, &resource_type, &was)?;
            }
            if state.store.is_deleted(&resource_type, &id).unwrap_or(false) {
                return Err((
                    StatusCode::GONE,
                    Json(json!(OperationOutcome::error(
                        IssueType::Deleted,
                        format!("{}/{} has been deleted", resource_type, id)
                    ))),
                ));
            }
            Err((
                StatusCode::NOT_FOUND,
                Json(json!(OperationOutcome::not_found(&resource_type, &id))),
            ))
        }
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!(OperationOutcome::storage_error(e.to_string()))),
        )),
    }
}

/// Update resource (PUT /{resource_type}/{id})
pub async fn update(
    State(state): State<Arc<AppState>>,
    Path((resource_type, id)): Path<(String, String)>,
    request: Request,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();
    let (headers, mut body) = extract_body(request).await?;
    // Conditional references resolved, then validated — as on every write
    // path; compartments below judge it as stored.
    crate::write::prepare(&state, auth_user.as_ref(), &mut body).await.map_err(|r| r.into_error())?;
    // Index and store writes happen under the write gate (shared), so an index
    // switch never finds a write between its two steps. Taken once the body
    // is in: a slow upload must not hold up a switch (or, behind a waiting
    // switch, every other write).
    let gate = state.write_gate.read().await;

    // The new content must be in the caller's compartment too (the existing
    // version is checked below) — this also covers update-as-create.
    // Judged with the id it is stored under (the URL's).
    let mut as_stored = body.clone();
    if let Some(obj) = as_stored.as_object_mut() {
        obj.insert("id".into(), Value::String(id.clone()));
    }
    check_compartment_write(auth_user.as_ref(), &state.compartment_def, &resource_type, &as_stored, 'u')?;


    let resource: Resource = Resource::from_value(body).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(IssueType::Invalid, e.to_string()))),
        )
    })?;

    // The URL's id is the one stored: a FHIR id.
    if !sazare_core::validation::is_fhir_id(&id) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(
                IssueType::Invalid,
                format!("Invalid id '{id}': an id is 1 to 64 letters, digits, '-' or '.'")
            ))),
        ));
    }

    // The body must be the resource the URL names (FHIR: 400 otherwise).
    if resource.resource_type != resource_type {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(
                IssueType::Invalid,
                format!(
                    "The resource in the body is a {}, but the URL is for {}",
                    resource.resource_type, resource_type
                )
            ))),
        ));
    }
    if let Err(e) = super::check_put_body_id(&id, resource.id.as_deref()) {
        return Err((StatusCode::BAD_REQUEST, Json(json!(OperationOutcome::error(IssueType::Invalid, e)))));
    }

    // If-Match header (optimistic locking)
    let if_match = headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim_matches('"').trim_start_matches("W/\"").trim_end_matches('"').to_string());

    // Without If-Match the last write wins: a write that loses the race to
    // another (compare-and-swap below) reads the new current version and
    // tries again.
    const MAX_ATTEMPTS: usize = 20;
    let _one_at_a_time = state.resource_locks.lock(&resource_type, &id).await;
    let body = resource;
    let mut attempt = 0;
    let (new_version, is_create, resource_value) = loop {
        attempt += 1;
        let mut resource = body.clone();
        // If-Match without a matching resource → 412. Get existing resource and
        // compute the new version, tracking whether this PUT creates a new resource
        // (update-as-create) so we can return the correct 201 vs 200 status.
        let (new_version, is_create, expected_current) = match state.store.get(&resource_type, &id) {
            Ok(Some(data)) => {
                let existing: Value = serde_json::from_slice(&data).unwrap_or_default();

                // Compartment check on existing resource
                check_compartment_target(auth_user.as_ref(), &state.compartment_def, &resource_type, &existing, 'u')?;

                let current_ver_str = existing
                    .get("meta")
                    .and_then(|m| m.get("versionId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("0")
                    .to_string();

                // If-Match check (precondition) → 412 Precondition Failed on mismatch.
                if let Some(ref expected) = if_match
                    && expected != &current_ver_str
                {
                    return Err((
                        StatusCode::PRECONDITION_FAILED,
                        Json(json!(OperationOutcome::error(
                            IssueType::Conflict,
                            format!(
                                "Version conflict: expected {}, current is {}",
                                expected, current_ver_str
                            )
                        ))),
                    ));
                }

                let current_ver: i32 = current_ver_str.parse().unwrap_or(0);
                ((current_ver + 1).to_string(), false, Some(current_ver_str))
            }
            Ok(None) => {
                let was = deleted_content(&state, &resource_type, &id);
                // A patient-scoped token doesn't create by PUT (404, as for
                // another patient's id).
                check_put_creates(auth_user.as_ref(), &state.compartment_def, &resource_type, &id, was.as_ref())?;
                // Created again under a deleted resource's id: the one it was
                // must have been the caller's to write.
                if let Some(was) = was {
                    check_compartment_write(auth_user.as_ref(), &state.compartment_def, &resource_type, &was, 'u')?;
                }
                // If-Match supplied but nothing to match → precondition failed.
                if if_match.is_some() {
                    return Err((
                        StatusCode::PRECONDITION_FAILED,
                        Json(json!(OperationOutcome::error(
                            IssueType::Conflict,
                            "If-Match supplied but resource does not exist"
                        ))),
                    ));
                }
                // Continue the history of a deleted resource rather than
                // overwriting its version 1.
                let next = state.store.next_version(&resource_type, &id).map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!(OperationOutcome::storage_error(e.to_string()))),
                    )
                })?;
                (next, true, None)
            }
            Err(e) => {
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!(OperationOutcome::storage_error(e.to_string()))),
                ))
            }
        };

        resource.id = Some(id.clone());
        let mut meta = resource.meta.take().unwrap_or_default();
        meta.version_id = Some(new_version.clone());
        meta.last_updated = Some(sazare_core::date::now_instant());
        resource.meta = Some(meta);

        let json_bytes = serde_json::to_vec(&resource).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!(OperationOutcome::storage_error(e.to_string()))),
            )
        })?;

        // The index, then the store (see the create handler: either order is
        // put right after a crash).
        let resource_value = serde_json::to_value(&resource).unwrap_or_default();
        {
            let index = state.index.lock().await;
            update_search_index(&gate, &index, &state.search_param_registry, &resource_type, &id, &resource_value);
        }

        // Compare-and-swap on the version we read: if a concurrent writer changed
        // the resource since, the write is refused (no lost update). On refusal,
        // restore the index to reflect the actually-stored resource before returning.
        crate::test_hooks::before_compare_and_swap(&id).await;
        let written = state
            .store
            .put_with_version_cas(&resource_type, &id, expected_current.as_deref(), &new_version, &json_bytes, "PUT")
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!(OperationOutcome::storage_error(e.to_string()))),
                )
            })?;
        if written {
            break (new_version, is_create, resource_value);
        }
        // A concurrent write got there first: put the index back to what is
        // stored, then read again (an If-Match named a version no longer
        // current: 412).
        restore_index(&gate, &state, &resource_type, &id).await;
        if if_match.is_some() {
            return Err((
                StatusCode::PRECONDITION_FAILED,
                Json(json!(OperationOutcome::error(IssueType::Conflict, "Version conflict: the resource changed meanwhile"))),
            ));
        }
        if attempt >= MAX_ATTEMPTS {
            return Err((
                StatusCode::CONFLICT,
                Json(json!(OperationOutcome::error(
                    IssueType::Conflict,
                    "Resource was modified concurrently; retry the update"
                ))),
            ));
        }
    };

    audit::log_operation_success(&audit_ctx, "UPDATE", &resource_type, &id, &state.audit);

    // Subscription notification (background)
    {
        let state = state.clone();
        let rt = resource_type.clone();
        let rid = id.clone();
        let rv = resource_value.clone();
        tokio::spawn(async move {
            SubscriptionManager::notify(&state, &rt, &rid, &rv).await;
        });
    }

    // Lifecycle webhook: fire if this is a completed Task.
    state.webhook.maybe_task_completed(&resource_value);

    let status = if is_create { StatusCode::CREATED } else { StatusCode::OK };
    let location = version_location(&base_url_from_headers(&headers), &resource_type, &id, &new_version);
    Ok(response_with_headers(status, resource_value, Some(location)).into_response())
}

/// JSON PATCH (PATCH /{resource_type}/{id})
pub async fn patch_resource(
    State(state): State<Arc<AppState>>,
    Path((resource_type, id)): Path<(String, String)>,
    request: Request,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();
    let (headers, patch_body) = extract_body(request).await?;
    patch_by_id(state, PatchTarget { resource_type, id, found: None }, headers, patch_body, audit_ctx, auth_user).await
}

/// What a JSON Patch applies to: `Type/id`, and for a conditional patch the
/// version its criteria found (applied to that one or refused, 412, as an
/// If-Match would make it).
pub(crate) struct PatchTarget {
    pub resource_type: String,
    pub id: String,
    pub found: Option<String>,
}

/// A JSON Patch applied to `Type/id`: by its id, or by the one a conditional
/// PATCH's search found (`conditional::conditional_patch`).
pub(crate) async fn patch_by_id(
    state: Arc<AppState>,
    target: PatchTarget,
    headers: axum::http::HeaderMap,
    patch_body: Value,
    audit_ctx: AuditContext,
    auth_user: Option<AuthUser>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let PatchTarget { resource_type, id, found } = target;
    // JSON Patch only: a FHIRPath Patch (a Parameters resource,
    // application/fhir+json) would fail as "invalid JSON Patch".
    let media = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or("").trim().to_ascii_lowercase());
    if let Some(media) = media
        && media != "application/json-patch+json"
        && media != "application/json"
    {
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Json(json!(OperationOutcome::error(
                IssueType::NotSupported,
                format!("PATCH takes a JSON Patch (Content-Type: application/json-patch+json), not {media}; FHIRPath Patch is not supported")
            ))),
        ));
    }
    // Index and store writes happen under the write gate (shared), so an index
    // switch never finds a write between its two steps. Taken once the body
    // is in: a slow upload must not hold up a switch (or, behind a waiting
    // switch, every other write).
    let gate = state.write_gate.read().await;

    // A patch applies to the current version: one that loses the race to
    // another write (compare-and-swap below) is applied again to the new one.
    const MAX_ATTEMPTS: usize = 20;
    let _one_at_a_time = state.resource_locks.lock(&resource_type, &id).await;
    let mut attempt = 0;
    let resource = loop {
        attempt += 1;
        // Get existing resource
        let data = match state.store.get(&resource_type, &id) {
            Ok(Some(data)) => data,
            Ok(None) => {
                return Err((
                    StatusCode::NOT_FOUND,
                    Json(json!(OperationOutcome::not_found(&resource_type, &id))),
                ))
            }
            Err(e) => {
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!(OperationOutcome::storage_error(e.to_string()))),
                ))
            }
        };

        let mut resource: Value = serde_json::from_slice(&data).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!(OperationOutcome::storage_error(e.to_string()))),
            )
        })?;

        // Compartment check on existing resource
        check_compartment_target(auth_user.as_ref(), &state.compartment_def, &resource_type, &resource, 'u')?;

        // If-Match check
        let if_match = headers
            .get(header::IF_MATCH)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim_matches('"').trim_start_matches("W/\"").trim_end_matches('"').to_string());

        let current_ver_str = extract_version(&resource).unwrap_or_else(|| "0".to_string());

        if let Some(ref expected) = found
            && expected != &current_ver_str
        {
            return Err((
                StatusCode::PRECONDITION_FAILED,
                Json(json!(OperationOutcome::error(
                    IssueType::Conflict,
                    format!("{resource_type}/{id} changed after the criteria matched it; send the request again")
                ))),
            ));
        }
        if let Some(ref expected) = if_match
            && expected != &current_ver_str
        {
            return Err((
                StatusCode::PRECONDITION_FAILED,
                Json(json!(OperationOutcome::error(
                    IssueType::Conflict,
                    format!("Version conflict: expected {}, current is {}", expected, current_ver_str)
                ))),
            ));
        }

        // Apply JSON Patch
        // From the text, not `from_value`: that re-reads numbers, turning some
        // into floats (see `Resource::from_value`).
        let patch_ops: json_patch::Patch = serde_json::from_str(&patch_body.to_string()).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!(OperationOutcome::error(
                    IssueType::Invalid,
                    format!("Invalid JSON Patch: {}", e)
                ))),
            )
        })?;

        json_patch::patch(&mut resource, &patch_ops).map_err(|e| {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!(OperationOutcome::error(
                    IssueType::Processing,
                    format!("Patch failed: {}", e)
                ))),
            )
        })?;

        // A patch may change content, not identity.
        if resource.get("resourceType").and_then(|v| v.as_str()) != Some(resource_type.as_str())
            || resource.get("id").and_then(|v| v.as_str()) != Some(id.as_str())
        {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!(OperationOutcome::error(
                    IssueType::Processing,
                    "A patch may not change the resource's resourceType or id"
                ))),
            ));
        }

        // The patched result goes the way of every write (its conditional
        // references resolved, then validated) and must stay in the
        // caller's compartment.
        crate::write::prepare(&state, auth_user.as_ref(), &mut resource).await.map_err(|r| r.into_error())?;
        check_compartment_write(auth_user.as_ref(), &state.compartment_def, &resource_type, &resource, 'u')?;

        // Update version
        let current_ver: i32 = current_ver_str.parse().unwrap_or(0);
        let new_version = (current_ver + 1).to_string();

        // Stamp meta even when the patch removed it.
        if let Some(obj) = resource.as_object_mut() {
            super::merge_version_meta(obj, &new_version);
        }

        // Save
        let json_bytes = serde_json::to_vec(&resource).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!(OperationOutcome::storage_error(e.to_string()))),
            )
        })?;

        // The index, then the store, as create and update (see the create
        // handler: either order is put right after a crash).
        {
            let index = state.index.lock().await;
            update_search_index(&gate, &index, &state.search_param_registry, &resource_type, &id, &resource);
        }

        // Compare-and-swap against the version the patch was applied to: a
        // concurrent update in between makes this a 409, not a lost update.
        crate::test_hooks::before_compare_and_swap(&id).await;
        let written = state
            .store
            .put_with_version_cas(&resource_type, &id, Some(&current_ver_str), &new_version, &json_bytes, "PATCH")
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!(OperationOutcome::storage_error(e.to_string()))),
                )
            })?;
        if written {
            break resource;
        }
        // A concurrent write got there first: put the index back to what is
        // stored, then apply the patch to the new current version (an If-Match
        // named one no longer current: 412).
        restore_index(&gate, &state, &resource_type, &id).await;
        if if_match.is_some() || found.is_some() {
            return Err((
                StatusCode::PRECONDITION_FAILED,
                Json(json!(OperationOutcome::error(IssueType::Conflict, "Version conflict: the resource changed meanwhile"))),
            ));
        }
        if attempt >= MAX_ATTEMPTS {
            return Err((
                StatusCode::CONFLICT,
                Json(json!(OperationOutcome::error(
                    IssueType::Conflict,
                    "The resource changed while the patch was applied; retry"
                ))),
            ));
        }
    };

    audit::log_operation_success(&audit_ctx, "PATCH", &resource_type, &id, &state.audit);

    // Subscription notification (background)
    {
        let state = state.clone();
        let rt = resource_type.clone();
        let rid = id.clone();
        let rv = resource.clone();
        tokio::spawn(async move {
            SubscriptionManager::notify(&state, &rt, &rid, &rv).await;
        });
    }

    // Lifecycle webhook: fire if this is a completed Task.
    state.webhook.maybe_task_completed(&resource);

    Ok(response_with_etag(StatusCode::OK, resource).into_response())
}

/// Delete resource (DELETE /{resource_type}/{id})
pub async fn delete_resource(
    State(state): State<Arc<AppState>>,
    Path((resource_type, id)): Path<(String, String)>,
    request: Request,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    // Index and store writes happen under the write gate (shared), so an index
    // switch never finds a write between its two steps.
    let gate = state.write_gate.read().await;
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();

    // Another patient's resource is not there for a patient-scoped token:
    // nothing is deleted, and the answer is a delete of nothing's.
    if let Ok(Some(data)) = state.store.get(&resource_type, &id)
        && let Ok(resource) = serde_json::from_slice::<Value>(&data)
    {
        match check_compartment_target(auth_user.as_ref(), &state.compartment_def, &resource_type, &resource, 'd') {
            Err((StatusCode::NOT_FOUND, _)) => return Ok(StatusCode::NO_CONTENT),
            other => other?,
        }
    }

    match state.store.delete(&resource_type, &id) {
        Ok(true) => {
            // Remove search index
            let index = state.index.lock().await;
            crate::handlers::remove_search_index(&gate, &index, &resource_type, &id);
            drop(index);

            audit::log_operation_success(&audit_ctx, "DELETE", &resource_type, &id, &state.audit);
            Ok(StatusCode::NO_CONTENT)
        }
        // Nothing there (never was, or already deleted): R4 answers a delete
        // of it as a successful one, 200 or 204 (http.html#delete).
        Ok(false) => Ok(StatusCode::NO_CONTENT),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!(OperationOutcome::storage_error(e.to_string()))),
        )),
    }
}

/// After a lost compare-and-swap: make the index match what is stored again —
/// the stored resource's entries, or none if it no longer exists.
/// After a resource was written: Subscription notifications (in the
/// background) and the lifecycle webhook. Every write path calls it.
pub(crate) fn after_write(state: &Arc<AppState>, resource_type: &str, id: &str, resource: &Value) {
    {
        let state = state.clone();
        let rt = resource_type.to_string();
        let rid = id.to_string();
        let rv = resource.clone();
        tokio::spawn(async move {
            SubscriptionManager::notify(&state, &rt, &rid, &rv).await;
        });
    }
    state.webhook.maybe_task_completed(resource);
}

/// What a resource that is no longer stored was, from the record of its
/// delete: compartment checks hold for it as for the resource (reading it,
/// or creating it again under the same id, would cross the compartment).
pub(crate) fn deleted_content(state: &AppState, resource_type: &str, id: &str) -> Option<Value> {
    if state.store.get(resource_type, id).ok().flatten().is_some() {
        return None;
    }
    let data = state.store.latest_version(resource_type, id).ok().flatten()?;
    serde_json::from_slice(&data).ok()
}

pub(crate) async fn restore_index(gate: &super::Gate<'_>, state: &Arc<AppState>, resource_type: &str, id: &str) {
    let stored = state
        .store
        .get(resource_type, id)
        .ok()
        .flatten()
        .and_then(|data| serde_json::from_slice::<Value>(&data).ok());
    let index = state.index.lock().await;
    match stored {
        Some(current) => update_search_index(gate, &index, &state.search_param_registry, resource_type, id, &current),
        None => {
            crate::handlers::remove_search_index(gate, &index, resource_type, id);
        }
    }
}
