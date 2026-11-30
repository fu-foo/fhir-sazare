use axum::{
    extract::{Path, Request, State},
    http::StatusCode,
    response::{Json, Response},
};
use sazare_core::{
    operation_outcome::IssueType,
    resource_filter::{apply_elements, apply_summary},
    OperationOutcome, SearchQuery,
};
use sazare_core::search_param::split_unescaped;
use sazare_store::SearchExecutor;
use serde_json::{json, Value};
use std::sync::Arc;

use crate::audit::{self, AuditContext};
use crate::auth::AuthUser;
use crate::compartment_check::{filter_by_compartment, filter_mixed_by_compartment};
use crate::AppState;

/// Default page size per FHIR spec
const DEFAULT_COUNT: usize = 100;
/// Upper bound for `_count`, so one request can't load the whole store.
const MAX_COUNT: usize = 1000;

/// Search (GET /{resource_type}?...)
pub async fn search(
    State(state): State<Arc<AppState>>,
    Path(resource_type): Path<String>,
    request: Request,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();
    let base_url = super::base_url_from_headers(request.headers());
    // Use the raw (still percent-encoded) query string so that repeated
    // parameters (AND semantics, e.g. `date=ge..&date=le..`) are preserved and
    // values are decoded exactly once by the parser. Going through a
    // HashMap<String,String> would collapse duplicates (last-wins) and a
    // pre-decoded map would be decoded a second time.
    let raw_query = request.uri().query().unwrap_or("").to_string();
    do_search(state, resource_type, raw_query, auth_user, audit_ctx, base_url).await
}

/// Search via POST (POST /{resource_type}/_search) — FHIR alternative to GET search.
/// Body is `application/x-www-form-urlencoded` with the same params as the query string.
pub async fn search_post(
    State(state): State<Arc<AppState>>,
    Path(resource_type): Path<String>,
    request: Request,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let audit_ctx = AuditContext::from_request(&request);
    let auth_user = request.extensions().get::<AuthUser>().cloned();
    let base_url = super::base_url_from_headers(request.headers());
    // FHIR lets a POST search carry parameters in the URL too (`?_count=10`).
    let url_query = request.uri().query().unwrap_or("").to_string();

    let body = request.into_body();
    let bytes = axum::body::to_bytes(body, 16 * 1024 * 1024).await.map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(
                IssueType::Invalid,
                format!("Failed to read body: {e}")
            ))),
        )
    })?;
    // The form-encoded body has the same grammar as a query string; pass it
    // through verbatim to preserve repeated parameters and single-decode values.
    let raw_query = String::from_utf8(bytes.to_vec()).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!(OperationOutcome::error(
                IssueType::Invalid,
                format!("Body is not valid UTF-8: {e}")
            ))),
        )
    })?;

    let raw_query = [url_query.as_str(), raw_query.trim()].iter().filter(|q| !q.is_empty()).copied().collect::<Vec<_>>().join("&");
    do_search(state, resource_type, raw_query, auth_user, audit_ctx, base_url).await
}

/// Reconstruct the query string without `_count`/`_offset`, preserving the
/// original percent-encoding and the order/multiplicity of every other
/// parameter (so pagination links round-trip exactly).
fn base_params_without_paging(raw_query: &str) -> String {
    raw_query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter(|pair| {
            // `_count`/`_offset` are never percent-encoded by clients, so a raw
            // key comparison is sufficient and avoids a decode dependency.
            let key = pair.split('=').next().unwrap_or("");
            key != "_count" && key != "_offset"
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// Shared search execution path used by both GET and POST search handlers.
pub(crate) async fn do_search(
    state: Arc<AppState>,
    resource_type: String,
    raw_query: String,
    auth_user: Option<AuthUser>,
    audit_ctx: AuditContext,
    base_url: String,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let mut query = SearchQuery::parse_with_registry(&raw_query, Some(&resource_type), &state.search_param_registry).map_err(|e| {
        // Something this server doesn't do (`_filter`, `:text`, …) is
        // `not-supported`, as an unknown parameter is; a malformed value
        // `invalid`.
        let code = if e.contains("not supported") { IssueType::NotSupported } else { IssueType::Invalid };
        (StatusCode::BAD_REQUEST, Json(json!(OperationOutcome::error(code, e))))
    })?;

    // A reference to this server by its absolute URL is the local reference:
    // `subject=http://host/fhir/Patient/1` is `subject=Patient/1`.
    let own = format!("{}/", base_url.trim_end_matches('/'));
    for p in query.parameters.iter_mut().filter(|p| p.param_type == sazare_core::SearchParamType::Reference) {
        if p.value.contains(&own) {
            p.value = split_unescaped(&p.value, ',').into_iter().map(|v| v.strip_prefix(&own).unwrap_or(v)).collect::<Vec<_>>().join(",");
        }
    }
    for c in query.chain_parameters.iter_mut().filter(|c| c.target_param_type == sazare_core::SearchParamType::Reference) {
        if c.value.contains(&own) {
            c.value = split_unescaped(&c.value, ',').into_iter().map(|v| v.strip_prefix(&own).unwrap_or(v)).collect::<Vec<_>>().join(",");
        }
    }
    for h in query.has_parameters.iter_mut().filter(|h| h.target_param_type == sazare_core::SearchParamType::Reference) {
        if h.value.contains(&own) {
            h.value = split_unescaped(&h.value, ',').into_iter().map(|v| v.strip_prefix(&own).unwrap_or(v)).collect::<Vec<_>>().join(",");
        }
    }

    // Reject unknown search parameters (FHIR strict handling) rather than
    // silently returning an empty set — but only for resource types we have an
    // explicit parameter registry for, so unmodelled types stay lenient.
    // Underscore result params (`_id`, `_lastUpdated`, …) are already validated
    // by the parser and pass through here.
    if state.search_param_registry.has_resource_type(&resource_type) {
        for p in &query.parameters {
            if p.name.starts_with('_') {
                continue;
            }
            if state
                .search_param_registry
                .lookup_param_type(&resource_type, &p.name)
                .is_none()
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(json!(OperationOutcome::error(
                        IssueType::NotSupported,
                        format!(
                            "'{}' is not a search parameter this server understands for {}. \
                             Check the spelling, or open GET /metadata to see the search \
                             parameters {} supports.",
                            p.name, resource_type, resource_type
                        )
                    ))),
                ));
            }
        }
    }

    // `_include` / `_revinclude` must name a reference parameter this server
    // indexes — otherwise they silently included nothing.
    let registry = &state.search_param_registry;
    let specs = query.include.iter().map(|s| ("_include", s)).chain(query.revinclude.iter().map(|s| ("_revinclude", s)));
    for (kind, spec) in specs {
        let mut parts = spec.split(':');
        let (Some(source), Some(param)) = (parts.next(), parts.next()) else {
            return Err(bad_request(format!("{kind}={spec}: expected Type:param[:TargetType]")));
        };
        if param == "*" || !registry.has_resource_type(source) {
            continue; // wildcard, or a type without a built-in parameter list
        }
        if registry.lookup_param_type(source, param) != Some(sazare_core::SearchParamType::Reference) {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!(OperationOutcome::error(
                    IssueType::NotSupported,
                    format!(
                        "{kind}={spec}: '{param}' is not a reference search parameter of {source}. \
                         Open GET /metadata to see the parameters {source} supports."
                    )
                ))),
            ));
        }
    }

    // `_sort` keys must be sortable: `_id`, `_lastUpdated`, or a search
    // parameter of this type (an unknown key would silently not sort).
    for key in &query.sort {
        let known = key.name == "_id"
            || key.name == "_lastUpdated"
            || state
                .search_param_registry
                .lookup_param_type(&resource_type, &key.name)
                .is_some();
        if !known {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!(OperationOutcome::error(
                    IssueType::NotSupported,
                    format!(
                        "Cannot _sort by '{}': not a search parameter of {}. \
                         Use _id, _lastUpdated or a search parameter listed in GET /metadata.",
                        key.name, resource_type
                    )
                ))),
            ));
        }
    }

    // If _summary=count, return only the count
    if query.summary == Some(sazare_core::SummaryMode::Count) {
        let (q, rt, au) = (query.clone(), resource_type.clone(), auth_user.clone());
        let total = crate::with_index_reader(&state, move |st, index| {
            let executor = SearchExecutor::new(&st.store, index);
            // The count only: no page, no order, and the total always (a
            // `_total=none` here would make it a bound, not a count).
            let mut q = q;
            q.count = Some(0);
            q.offset = None;
            q.sort.clear();
            q.omit_total = false;
            // A compartment-restricted user counts only what they may see.
            if au.as_ref().is_some_and(|u| u.compartment_restricted(&rt, 's')) {
                return crate::compartment_search(st, &executor, index, au.as_ref(), &rt, &q).map(|(_, total)| total);
            }
            executor.search_with_total(&rt, &q).map(|(_, total)| total)
        })
        .await
        .map_err(search_error)?;

        return Ok(super::fhir_json(StatusCode::OK, json!({
            "resourceType": "Bundle",
            "type": "searchset",
            "total": total
        })));
    }

    // Page size: the default applies when _count is absent (the links always
    // advertised it, but every match used to be returned), capped at MAX_COUNT.
    query.count = Some(query.count.unwrap_or(DEFAULT_COUNT).min(MAX_COUNT));

    let (q, rt, au) = (query.clone(), resource_type.clone(), auth_user.clone());
    let (mut resources, total, included, revincluded) =
        crate::with_index_reader(&state, move |st, index| run_search(st, index, &rt, &q, au.as_ref()))
            .await
            .map_err(search_error)?;

    // Apply _summary / _elements filtering
    for resource in &mut resources {
        if let Some(ref mode) = query.summary {
            apply_summary(resource, mode);
        }
        if !query.elements.is_empty() {
            apply_elements(resource, &query.elements);
        }
    }

    // Build Bundle
    let mut entries: Vec<Value> = resources
        .into_iter()
        .map(|r| {
            let full_url = format!(
                "{}/{}/{}",
                base_url,
                resource_type,
                r.get("id").and_then(|v| v.as_str()).unwrap_or("")
            );
            json!({
                "fullUrl": full_url,
                "resource": r,
                "search": {"mode": "match"}
            })
        })
        .collect();

    // Include entries
    for inc in included {
        let inc_type = inc
            .get("resourceType")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let inc_id = inc.get("id").and_then(|v| v.as_str()).unwrap_or("");
        entries.push(json!({
            "fullUrl": format!("{}/{}/{}", base_url, inc_type, inc_id),
            "resource": inc,
            "search": {"mode": "include"}
        }));
    }

    // Revinclude entries
    for inc in revincluded {
        let inc_type = inc
            .get("resourceType")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let inc_id = inc.get("id").and_then(|v| v.as_str()).unwrap_or("");
        entries.push(json!({
            "fullUrl": format!("{}/{}/{}", base_url, inc_type, inc_id),
            "resource": inc,
            "search": {"mode": "include"}
        }));
    }

    // Pagination links
    let count = query.count.unwrap_or(DEFAULT_COUNT);
    let offset = query.offset.unwrap_or(0);
    let mut links: Vec<Value> = Vec::new();

    // Build base query without _count and _offset (encoding preserved).
    let base_params = base_params_without_paging(&raw_query);

    let base = if base_params.is_empty() {
        format!("{}/{}?_count={}", base_url, resource_type, count)
    } else {
        format!("{base_url}/{resource_type}?{base_params}&_count={count}")
    };

    // self link
    links.push(json!({
        "relation": "self",
        "url": format!("{}&_offset={}", base, offset)
    }));

    // next link (none for `_count=0`, which asks only for the total)
    if count > 0 && offset + count < total {
        links.push(json!({
            "relation": "next",
            "url": format!("{}&_offset={}", base, offset + count)
        }));
    }

    // previous link
    if offset > 0 {
        let prev_offset = offset.saturating_sub(count);
        links.push(json!({
            "relation": "previous",
            "url": format!("{}&_offset={}", base, prev_offset)
        }));
    }

    audit::log_operation_success(
        &audit_ctx,
        "SEARCH",
        &resource_type,
        &format!("{} results", total),
        &state.audit,
    );

    // Omit `entry` entirely when empty — FHIR JSON forbids empty arrays.
    let mut bundle = json!({
        "resourceType": "Bundle",
        "type": "searchset",
        "total": total,
        "link": links,
    });
    if !entries.is_empty() {
        bundle["entry"] = json!(entries);
    }
    if query.omit_total
        && let Some(obj) = bundle.as_object_mut()
    {
        obj.remove("total");
    }
    Ok(super::fhir_json(StatusCode::OK, bundle))
}

fn bad_request(msg: String) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_REQUEST, Json(json!(OperationOutcome::error(IssueType::Invalid, msg))))
}

/// A search that failed: 503 when only the index being built can answer it
/// (a quantity search on a v1 index during the upgrade), else 500.
fn search_error(e: String) -> (StatusCode, Json<Value>) {
    if e.starts_with(sazare_store::INDEX_NOT_READY) {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!(OperationOutcome::error(IssueType::Transient, e))));
    }
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!(OperationOutcome::storage_error(e))))
}

/// The index-side part of a search: the page of matches, the total, and the
/// included / revincluded resources — each already held to the caller's
/// compartment and scopes. Synchronous: runs on a reader in `spawn_blocking`.
#[allow(clippy::type_complexity)]
fn run_search(
    state: &AppState,
    index: &sazare_store::SearchIndex,
    resource_type: &str,
    query: &sazare_core::SearchQuery,
    auth_user: Option<&AuthUser>,
) -> Result<(Vec<Value>, usize, Vec<Value>, Vec<Value>), String> {
    let executor = SearchExecutor::new(&state.store, index);
    // A compartment-restricted user's matches are narrowed to the compartment
    // *before* paging, so `total`, the page and the `next` link describe what
    // they may see (filtering a page afterwards loses later matches).
    let (ids, total) = if auth_user.is_some_and(|u| u.compartment_restricted(resource_type, 's')) {
        crate::compartment_search(state, &executor, index, auth_user, resource_type, query)?
    } else {
        executor.search_with_total(resource_type, query)?
    };

    let resources = executor.load_resources(resource_type, &ids)?;
    // Compartment filtering (already applied above; kept as a safety net).
    let resources = filter_by_compartment(auth_user, &state.compartment_def, resource_type, resources);

    // Included resources are held to the same compartment rule as matches —
    // a resource outside the compartment can't be reached through a
    // reference (or reverse reference) from one inside it.
    let included = if !query.include.is_empty() {
        executor
            .process_includes(&resources, &query.include, &state.search_param_registry)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let revincluded = if !query.revinclude.is_empty() {
        executor
            .process_revincludes(&resources, resource_type, &query.revinclude)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let included = filter_mixed_by_compartment(auth_user, &state.compartment_def, included);
    let revincluded = filter_mixed_by_compartment(auth_user, &state.compartment_def, revincluded);
    Ok((resources, total, included, revincluded))
}
