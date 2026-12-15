use axum::{
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
};
use sazare_core::{operation_outcome::IssueType, OperationOutcome};
use serde_json::{json, Value};
use std::sync::Arc;

use crate::auth::AuthUser;
use crate::compartment_check::within_reach;
use crate::AppState;
use super::{base_url_from_headers, response_with_etag};

/// Get history (GET /{resource_type}/{id}/_history)
pub async fn history(
    State(state): State<Arc<AppState>>,
    Path((resource_type, id)): Path<(String, String)>,
    auth_user: Option<axum::extract::Extension<AuthUser>>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let auth_user = auth_user.map(|axum::extract::Extension(u)| u);
    let params = HistoryParams::parse(query.as_deref().unwrap_or(""))
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!(OperationOutcome::error(e.0, e.1)))))?;
    let versions = state
        .store
        .list_versions(&resource_type, &id)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!(OperationOutcome::storage_error(e.to_string()))),
            )
        })?;
    // A resource that never existed has no history: 404, as R4 says (and as
    // another patient's resource answers — an empty 200 told them apart).
    if versions.is_empty() {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!(OperationOutcome::not_found(&resource_type, &id))),
        ));
    }

    let base = base_url_from_headers(&headers);
    // Newest first; a version is a create when it is the first, or the one
    // before it was a delete.
    let mut loaded = Vec::new();
    for ver in versions {
        if let Ok(Some((data, deleted, method))) = state.store.history_entry(&resource_type, &id, &ver)
            && let Ok(resource) = serde_json::from_slice::<Value>(&data)
        {
            // Each version is judged by itself, as a read of it is (vread):
            // by what it was and whose it was (a delete records the content
            // it deleted). A resource's subject or category can change
            // between versions; the ones outside what the caller reaches are
            // left out, and what is said of the others (a create or an
            // update, the time each was current) is still read from them all.
            let shown = within_reach(&state, auth_user.as_ref(), &resource_type, &resource, 'r');
            loaded.push((ver, deleted, resource, method, shown));
        }
    }
    // No version within reach: as a resource that isn't there, refused and
    // noted for the audit log as a read of its newest version is.
    if !loaded.iter().any(|l| l.4) {
        if let Some((_, _, newest, _, _)) = loaded.first() {
            crate::compartment_check::check_read(&state, auth_user.as_ref(), &resource_type, newest)?;
        }
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!(OperationOutcome::not_found(&resource_type, &id))),
        ));
    }
    // When each version was made (newest first): a version is current from
    // its own instant to the next one's.
    let made: Vec<Option<i64>> = loaded
        .iter()
        .map(|(_, _, r, _, _)| r.get("meta").and_then(|m| m.get("lastUpdated")).and_then(|v| v.as_str()).and_then(made_at))
        .collect();
    let mut entries = Vec::new();
    for (i, (ver, deleted, resource, method, shown)) in loaded.iter().enumerate() {
        if !shown {
            continue;
        }
        let from = made[i].unwrap_or(i64::MIN);
        let until = if i == 0 { i64::MAX } else { made[i - 1].unwrap_or(i64::MAX) };
        // _since: "versions that were created at or after the given instant";
        // _at: "versions that were current at some point during the time
        // period specified".
        if params.since.is_some_and(|since| from < since) || params.at.is_some_and(|(s, e)| !(from < e && s < until)) {
            continue;
        }
        let last_updated = resource
            .get("meta")
            .and_then(|m| m.get("lastUpdated"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let url = format!("{resource_type}/{id}");
        if *deleted {
            // entry.response is mandatory in a history bundle (bdl-4); a
            // delete has no resource.
            entries.push(json!({
                "fullUrl": format!("{base}/{url}"),
                "request": {"method": "DELETE", "url": url},
                "response": {"status": "204", "etag": format!("W/\"{ver}\""), "lastModified": last_updated}
            }));
            continue;
        }
        let created = loaded.get(i + 1).is_none_or(|(_, before_deleted, _, _, _)| *before_deleted);
        // The method recorded with the version (since store v5); before
        // that, inferred: a create was a POST.
        let method = method.clone().unwrap_or_else(|| if created { "POST".into() } else { "PUT".into() });
        entries.push(json!({
            "fullUrl": format!("{base}/{url}"),
            "resource": resource,
            // A POST names the type (the server chose the id); PUT and PATCH
            // the resource.
            "request": {"method": method, "url": if method == "POST" { resource_type.clone() } else { url }},
            "response": {
                "status": if created { "201" } else { "200" },
                "etag": format!("W/\"{ver}\""),
                "lastModified": last_updated
            }
        }));
    }

    // Pages of _count, as a search's (http.html: "respect the specified _count
    // across pages").
    let total = entries.len();
    let page_url = |offset: usize| {
        let mut q = params.kept.clone();
        if let Some(n) = params.count {
            q.push(format!("_count={n}"));
            q.push(format!("_offset={offset}"));
        }
        let q = q.join("&");
        format!("{base}/{resource_type}/{id}/_history{}{q}", if q.is_empty() { "" } else { "?" })
    };
    let mut links = vec![json!({"relation": "self", "url": page_url(params.offset)})];
    if let Some(n) = params.count {
        let entries_all = std::mem::take(&mut entries);
        entries = entries_all.into_iter().skip(params.offset).take(n).collect();
        if params.offset + n < total {
            links.push(json!({"relation": "next", "url": page_url(params.offset + n)}));
        }
        if params.offset > 0 {
            links.push(json!({"relation": "previous", "url": page_url(params.offset.saturating_sub(n))}));
        }
    }
    let mut bundle = json!({
        "resourceType": "Bundle",
        "type": "history",
        "total": total,
        "link": links
    });
    // FHIR forbids empty arrays: leave `entry` out when there are none.
    if !entries.is_empty() {
        bundle["entry"] = json!(entries);
    }
    Ok(super::fhir_json(StatusCode::OK, bundle))
}

/// When a version was made, in microseconds.
fn made_at(last_updated: &str) -> Option<i64> {
    sazare_core::date::fhir_date_range(last_updated).map(|(start, _)| start)
}

/// A history's parameters (http.html, history): `_since`, `_at`, `_count` (and
/// `_offset` for its pages), each at most once ("Each of these parameters SHALL
/// NOT appear more than once"). Anything else is refused, never ignored: they
/// all were, and `_count=1` answered every version. `_list` isn't supported.
/// An empty value is no parameter, as in a search.
struct HistoryParams {
    since: Option<i64>,
    at: Option<(i64, i64)>,
    count: Option<usize>,
    offset: usize,
    /// `_since` / `_at` as given, for the page links.
    kept: Vec<String>,
}

impl HistoryParams {
    fn parse(query: &str) -> Result<Self, (IssueType, String)> {
        let pairs: Vec<(String, String)> = serde_urlencoded::from_str(query)
            .map_err(|e| (IssueType::Invalid, format!("The history's query: {e}")))?;
        let mut p = HistoryParams { since: None, at: None, count: None, offset: 0, kept: Vec::new() };
        let mut seen = std::collections::HashSet::new();
        for (name, value) in pairs {
            if value.is_empty() || name == "_format" || name == "_pretty" {
                continue;
            }
            if !seen.insert(name.clone()) {
                return Err((IssueType::Invalid, format!("'{name}' is given twice: a history parameter appears at most once")));
            }
            match name.as_str() {
                "_since" => {
                    // "a full date time with time zone"
                    if !value.contains('T') || !(value.ends_with('Z') || value[value.find('T').unwrap_or(0)..].contains(['+', '-'])) {
                        return Err((IssueType::Invalid, format!("_since={value}: an instant with a time zone (2026-01-02T03:04:05Z)")));
                    }
                    let (start, _) = sazare_core::date::fhir_date_range(&value)
                        .ok_or_else(|| (IssueType::Invalid, format!("_since={value}: not an instant")))?;
                    p.since = Some(start);
                    p.kept.push(format!("_since={}", urlencoding_min(&value)));
                }
                "_at" => {
                    p.at = Some(
                        sazare_core::date::fhir_date_range(&value)
                            .ok_or_else(|| (IssueType::Invalid, format!("_at={value}: not a date or dateTime")))?,
                    );
                    p.kept.push(format!("_at={}", urlencoding_min(&value)));
                }
                "_count" => {
                    let n: usize = value.parse().map_err(|_| (IssueType::Invalid, format!("_count={value}: a number")))?;
                    if n == 0 || n > 1000 {
                        return Err((IssueType::Invalid, format!("_count={value}: 1 to 1000")));
                    }
                    p.count = Some(n);
                }
                "_offset" => {
                    p.offset = value.parse().map_err(|_| (IssueType::Invalid, format!("_offset={value}: a number")))?;
                }
                "_list" => return Err((IssueType::NotSupported, "_list on a history is not supported".into())),
                _ => {
                    return Err((
                        IssueType::NotSupported,
                        format!("'{name}' is not a history parameter (_since, _at, _count)"),
                    ))
                }
            }
        }
        if p.offset > 0 && p.count.is_none() {
            return Err((IssueType::Invalid, "_offset pages a history of _count: give _count too".into()));
        }
        Ok(p)
    }
}

/// `+` and the characters a link's query can't hold as they are.
fn urlencoding_min(v: &str) -> String {
    v.replace('%', "%25").replace('+', "%2B").replace('&', "%26").replace(' ', "%20")
}

/// Read specific version (GET /{resource_type}/{id}/_history/{vid})
pub async fn vread(
    State(state): State<Arc<AppState>>,
    Path((resource_type, id, vid)): Path<(String, String, String)>,
    auth_user: Option<axum::extract::Extension<AuthUser>>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let auth_user = auth_user.map(|axum::extract::Extension(u)| u);
    match state.store.get_history_version(&resource_type, &id, &vid) {
        Ok(Some((data, deleted))) => {
            let resource: Value = serde_json::from_slice(&data).map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!(OperationOutcome::storage_error(e.to_string()))),
                )
            })?;
            // The version by itself: what it was, whose it was, whatever the
            // current one is.
            crate::compartment_check::check_read(&state, auth_user.as_ref(), &resource_type, &resource)?;
            if deleted {
                return Err((
                    StatusCode::GONE,
                    Json(json!(OperationOutcome::error(
                        IssueType::Deleted,
                        format!("{resource_type}/{id}/_history/{vid} is the record of a delete"),
                    ))),
                ));
            }
            Ok(response_with_etag(StatusCode::OK, resource).into_response())
        }
        Ok(None) => Err((
            StatusCode::NOT_FOUND,
            Json(json!(OperationOutcome::error(
                IssueType::NotFound,
                format!("{}/{}/_history/{} not found", resource_type, id, vid),
            ))),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!(OperationOutcome::storage_error(e.to_string()))),
        )),
    }
}
