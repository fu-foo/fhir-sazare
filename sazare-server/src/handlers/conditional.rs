use axum::{
    extract::{Path, Request, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use http_body_util::BodyExt;
use sazare_core::{
    operation_outcome::IssueType,
    OperationOutcome, Resource, SearchQuery,
};
use sazare_store::SearchExecutor;
use serde_json::{json, Value};
use std::sync::Arc;

use super::{base_url_from_headers, response_with_etag, response_with_headers, version_location};
use crate::audit::{self, AuditContext};
use crate::auth::AuthUser;
use crate::compartment_check::check_compartment_write;
use crate::AppState;

/// Conditional update (PUT /{resource_type}?params)
///
/// - 0 matches → create new resource (201)
/// - 1 match → update that resource (200)
/// - multiple matches → 412 Precondition Failed
pub async fn conditional_update(
    State(state): State<Arc<AppState>>,
    Path(resource_type): Path<String>,
    request: Request,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();

    let (parts, body) = request.into_parts();
    // Use the raw query string so repeated parameters (AND) survive and values
    // are decoded exactly once.
    let query_string = parts.uri.query().unwrap_or("").to_string();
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
    // Index and store writes happen under the write gate (shared), so an index
    // switch never finds a write between its two steps. Taken once the body
    // is in: a slow upload must not hold up a switch (or, behind a waiting
    // switch, every other write).
    let gate = state.write_gate.read().await;

    let mut body_value: Value = serde_json::from_slice(&bytes).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(IssueType::Invalid, e.to_string()))),
        )
    })?;


    let query = SearchQuery::parse_with_registry(&query_string, Some(&resource_type), &state.search_param_registry).map_err(super::query_refused)?;

    // Search for matching resources
    let (match_id, is_create) = {
        let index = state.index.lock().await;
        let executor = SearchExecutor::new(&state.store, &index);
        // 0 / 1 / many: two matches decide.
        let ids = crate::visible_upto(&state, &executor, &index, auth_user.as_ref(), &resource_type, &query, 2)
            .map_err(crate::MatchError::into_error)?;

        match ids.len() {
            0 => (None, true),
            // The version the criteria found: the write is made against it.
            1 => (Some(found_version(&state, &resource_type, ids.into_iter().next().unwrap())?), false),
            _ => {
                return Err((
                    StatusCode::PRECONDITION_FAILED,
                    Json(json!(OperationOutcome::error(
                        IssueType::MultipleMatches,
                        "Multiple matches found for conditional update"
                    ))),
                ));
            }
        }
    };

    // Conditional references resolved, then validated — as on every write path.
    crate::write::prepare(&state, auth_user.as_ref(), &mut body_value).await.map_err(|r| r.into_error())?;

    // Compartment check, with the id it is stored under: the match's (the body
    // may have none), or for a create the body's (none: a new one).
    let mut as_stored = body_value.clone();
    if let (Some((id, _)), Some(obj)) = (&match_id, as_stored.as_object_mut()) {
        obj.insert("id".into(), Value::String(id.clone()));
    }
    check_compartment_write(auth_user.as_ref(), &state.compartment_def, &resource_type, &as_stored, 'u')?;


    let mut resource: Resource = Resource::from_value(body_value).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(IssueType::Invalid, e.to_string()))),
        )
    })?;

    if resource.resource_type != resource_type {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(
                IssueType::Invalid,
                format!(
                    "The resource in the body is a {}, but the URL is for {}.",
                    resource.resource_type, resource_type
                )
            ))),
        ));
    }

    if is_create {
        // 0 matches → create: not for a patient-scoped token, whatever id the
        // body names (404, as a plain PUT on an id with nothing stored).
        crate::compartment_check::check_put_creates(
            auth_user.as_ref(),
            &state.compartment_def,
            &resource_type,
            resource.id.as_deref().unwrap_or(""),
            None,
        )?;
        let id = resource
            .id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        resource.id = Some(id.clone());

        // A body id naming a resource the criteria didn't match: not this
        // request's to replace (it would overwrite a record nobody asked
        // about — another patient's, say). Refused, as later FHIR versions
        // say: 409.
        let version_id = match state.store.get(&resource_type, &id) {
            Ok(Some(_)) => {
                return Err((
                    StatusCode::CONFLICT,
                    Json(json!(OperationOutcome::error(
                        IssueType::Conflict,
                        format!("No {resource_type} matches the criteria, and the body's id names an existing one ({resource_type}/{id}): a conditional update doesn't replace a resource its criteria don't match")
                    ))),
                ));
            }
            _ => {
                // A deleted resource's id: the one it was must be the caller's.
                if let Some(was) = super::crud::deleted_content(&state, &resource_type, &id) {
                    check_compartment_write(auth_user.as_ref(), &state.compartment_def, &resource_type, &was, 'u')?;
                }
                state.store.next_version(&resource_type, &id).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!(OperationOutcome::storage_error(e.to_string())))))?
            }
        };
        // Preserve caller-provided meta (profile, source, …); only stamp the
        // server-managed versionId/lastUpdated.
        let mut meta = resource.meta.take().unwrap_or_default();
        meta.version_id = Some(version_id.clone());
        meta.last_updated = Some(sazare_core::date::now_instant());
        resource.meta = Some(meta);

        let json_bytes = serde_json::to_vec(&resource).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!(OperationOutcome::storage_error(e.to_string()))),
            )
        })?;

        // Only while nothing is stored under the id (compare-and-swap): two
        // such creates of one id at once, the second is refused as one
        // naming an existing resource is (its history row clashed: a 500).
        crate::test_hooks::before_compare_and_swap(&id).await;
        let written = state
            .store
            .put_with_version_cas(&resource_type, &id, None, &version_id, &json_bytes, "PUT")
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!(OperationOutcome::storage_error(e.to_string()))),
                )
            })?;
        if !written {
            return Err((
                StatusCode::CONFLICT,
                Json(json!(OperationOutcome::error(
                    IssueType::Conflict,
                    format!("No {resource_type} matched the criteria, but {resource_type}/{id}, the body's id, was created meanwhile: a conditional update doesn't replace a resource its criteria didn't match")
                ))),
            ));
        }

        let resource_value = serde_json::to_value(&resource).unwrap_or_default();
        super::index_as_stored(&gate, &state, &resource_type, &id).await;

        audit::log_operation_success(&audit_ctx, "CREATE", &resource_type, &id, &state.audit);
        super::crud::after_write(&state, &resource_type, &id, &resource_value);
        let location = version_location(&base_url_from_headers(&parts.headers), &resource_type, &id, &version_id);
        Ok(response_with_headers(StatusCode::CREATED, resource_value, Some(location)).into_response())
    } else {
        // 1 match → update. A body id naming another resource: R4 says 400
        // (http.html#cond-update), rather than replacing the match silently.
        let (id, found) = match_id.unwrap();
        if let Some(body_id) = resource.id.as_deref()
            && body_id != id
        {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!(OperationOutcome::error(
                    IssueType::Invalid,
                    format!("The criteria match {resource_type}/{id}, but the body's id is {body_id}")
                ))),
            ));
        }

        // The matched resource as found: the caller's to replace, and still the
        // version the criteria found (else a write came in between: 412).
        let existing: Value = match state.store.get(&resource_type, &id) {
            Ok(Some(data)) => serde_json::from_slice(&data).unwrap_or_default(),
            _ => return Err(changed_since_matched(&resource_type, &id)),
        };
        if super::extract_version(&existing).as_deref() != Some(found.as_str()) {
            return Err(changed_since_matched(&resource_type, &id));
        }
        check_compartment_write(auth_user.as_ref(), &state.compartment_def, &resource_type, &existing, 'u')?;
        let new_version = (found.parse::<i64>().unwrap_or(0) + 1).to_string();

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

        crate::test_hooks::before_compare_and_swap(&id).await;
        let written = state
            .store
            .put_with_version_cas(&resource_type, &id, Some(&found), &new_version, &json_bytes, "PUT")
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!(OperationOutcome::storage_error(e.to_string()))),
                )
            })?;
        if !written {
            return Err(changed_since_matched(&resource_type, &id));
        }

        let resource_value = serde_json::to_value(&resource).unwrap_or_default();
        super::index_as_stored(&gate, &state, &resource_type, &id).await;

        audit::log_operation_success(&audit_ctx, "UPDATE", &resource_type, &id, &state.audit);
        super::crud::after_write(&state, &resource_type, &id, &resource_value);
        Ok(response_with_etag(StatusCode::OK, resource_value).into_response())
    }
}

/// Conditional delete (DELETE /{resource_type}?params)
///
/// - 0 matches → 204 No Content (success, nothing to delete)
/// - 1 match → delete + 204 No Content
/// - multiple matches → 412 Precondition Failed
pub async fn conditional_delete(
    State(state): State<Arc<AppState>>,
    Path(resource_type): Path<String>,
    request: Request,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    // Index and store writes happen under the write gate (shared), so an index
    // switch never finds a write between its two steps.
    let gate = state.write_gate.read().await;
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();

    let query_string = request.uri().query().unwrap_or("").to_string();


    let query = SearchQuery::parse_with_registry(&query_string, Some(&resource_type), &state.search_param_registry).map_err(super::query_refused)?;

    let (ids, resource_to_check) = {
        let index = state.index.lock().await;
        let executor = SearchExecutor::new(&state.store, &index);
        // 0 / 1 / many: two matches decide.
        let ids = crate::visible_upto(&state, &executor, &index, auth_user.as_ref(), &resource_type, &query, 2)
            .map_err(crate::MatchError::into_error)?;

        // Load the resource for compartment check if exactly 1 match
        let resource = if ids.len() == 1 {
            executor.load_resources(&resource_type, &ids).ok().and_then(|r| r.into_iter().next())
        } else {
            None
        };

        (ids, resource)
    };

    match ids.len() {
        0 => Ok(StatusCode::NO_CONTENT),
        1 => {
            let id = &ids[0];

            // Compartment check
            if let Some(ref resource) = resource_to_check {
                check_compartment_write(auth_user.as_ref(), &state.compartment_def, &resource_type, resource, 'd')?;
            }

            // Against the version the criteria found: a write in between is a 412.
            let found = resource_to_check
                .as_ref()
                .and_then(super::extract_version)
                .ok_or_else(|| changed_since_matched(&resource_type, id))?;
            let deleted = state.store.delete_if_version(&resource_type, id, &found).map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!(OperationOutcome::storage_error(e.to_string()))),
                )
            })?;
            if !deleted {
                return Err(changed_since_matched(&resource_type, id));
            }

            super::index_as_stored(&gate, &state, &resource_type, id).await;

            audit::log_operation_success(&audit_ctx, "DELETE", &resource_type, id, &state.audit);
            Ok(StatusCode::NO_CONTENT)
        }
        _ => Err((
            StatusCode::PRECONDITION_FAILED,
            Json(json!(OperationOutcome::error(
                IssueType::MultipleMatches,
                "Multiple matches found for conditional delete"
            ))),
        )),
    }
}

/// Conditional PATCH (PATCH /{resource_type}?params), as http.html (patch) has it:
///
/// - 0 matches → 404
/// - 1 match → that resource patched, as `PATCH /{resource_type}/{id}`
/// - multiple matches → 412 Precondition Failed
///
/// The match is a search as the caller (`visible_upto`: the type's `s`, and a
/// patient-scoped token's compartment), as for a conditional update or delete.
pub async fn conditional_patch(
    State(state): State<Arc<AppState>>,
    Path(resource_type): Path<String>,
    request: Request,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();
    let query_string = request.uri().query().unwrap_or("").to_string();
    let (headers, patch_body) = super::crud::extract_body(request).await?;
    let query = SearchQuery::parse_with_registry(&query_string, Some(&resource_type), &state.search_param_registry)
        .map_err(super::query_refused)?;
    let ids = {
        let index = state.index.lock().await;
        let executor = SearchExecutor::new(&state.store, &index);
        // 0 / 1 / many: two matches decide.
        crate::visible_upto(&state, &executor, &index, auth_user.as_ref(), &resource_type, &query, 2)
            .map_err(crate::MatchError::into_error)?
    };
    let (id, found) = match ids.as_slice() {
        [] => {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!(OperationOutcome::error(
                    IssueType::NotFound,
                    format!("Conditional patch: no {resource_type} matches {query_string}")
                ))),
            ));
        }
        [id] => found_version(&state, &resource_type, id.clone())?,
        _ => {
            return Err((
                StatusCode::PRECONDITION_FAILED,
                Json(json!(OperationOutcome::error(IssueType::MultipleMatches, "Multiple matches found for conditional patch"))),
            ));
        }
    };
    // Against the version the criteria found, as an If-Match would make it (a
    // client's own If-Match is checked as well).
    let target = super::crud::PatchTarget { resource_type, id, found: Some(found) };
    super::crud::patch_by_id(state, target, headers, patch_body, audit_ctx, auth_user).await
}

/// The version of the one resource a conditional interaction's criteria found,
/// read as it was matched: the write is made against it.
fn found_version(state: &AppState, resource_type: &str, id: String) -> Result<(String, String), (StatusCode, Json<Value>)> {
    let data = state
        .store
        .get(resource_type, &id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!(OperationOutcome::storage_error(e.to_string())))))?
        .ok_or_else(|| changed_since_matched(resource_type, &id))?;
    let resource: Value = serde_json::from_slice(&data).unwrap_or_default();
    let version = super::extract_version(&resource).ok_or_else(|| changed_since_matched(resource_type, &id))?;
    Ok((id, version))
}

/// A write to the match came between the criteria finding it and this write:
/// 412, as for an If-Match no longer current (the criteria may not match it now).
fn changed_since_matched(resource_type: &str, id: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::PRECONDITION_FAILED,
        Json(json!(OperationOutcome::error(
            IssueType::Conflict,
            format!("{resource_type}/{id} changed after the criteria matched it; send the request again")
        ))),
    )
}
