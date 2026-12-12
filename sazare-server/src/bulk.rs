//! Bulk data import
//!
//! POST /$import — import resources from NDJSON body
//!
//! (Bulk Data IG `$export` lives in [`crate::bulk_export`].)

use crate::audit::{self, AuditContext};
use crate::auth::AuthUser;
use crate::handlers::merge_version_meta;
use crate::AppState;

use axum::{
    extract::{ConnectInfo, State},
    http::StatusCode,
    response::IntoResponse,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

/// POST /$import — import resources from NDJSON body
pub async fn import(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    auth_user: Option<axum::extract::Extension<AuthUser>>,
    body: String,
) -> axum::response::Response {
    // Index and store writes happen under the write gate (shared), so an index
    // switch never finds a write between its two steps. Held per batch (from
    // its first store write to its index flush), not for the whole import: a
    // switch — and the writes queued behind it — wait for one batch at most.
    let mut write_gate = Some(state.write_gate.read().await);
    // $import writes the whole dataset — require system-level write scope.
    if let Err(resp) = crate::bulk_export::authorize_bulk(&auth_user, "write") {
        return resp;
    }
    let auth_user = auth_user.map(|axum::extract::Extension(u)| u);
    let user_id = auth_user.as_ref().map(|u| u.user_id.clone());
    let audit_ctx = AuditContext::new(user_id, addr.ip().to_string());

    let mut created: usize = 0;
    let mut errors: Vec<Value> = Vec::new();
    // Lines stored with warnings: (line, resource type, warnings).
    let mut warned: Vec<(usize, String, Vec<sazare_core::operation_outcome::OperationOutcomeIssue>)> = Vec::new();
    // Writes are batched: the store and the index each take one transaction
    // per BATCH resources instead of one per resource (a store commit waits
    // for the disk: one per resource held $import to ~170/s on an SSD).
    const BATCH: usize = 1000;
    let mut staged: Vec<Staged> = Vec::new();
    // The line after which a stop of the server ended the import.
    let mut stopped_at: Option<usize> = None;
    // Versions given in the batch not yet written: the same id twice in a
    // file gets 1, then 2.
    let mut staged_versions: std::collections::HashMap<(String, String), i64> = std::collections::HashMap::new();

    for (line_num, line) in body.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        // Parse JSON
        let mut resource: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                errors.push(json!({
                    "line": line_num + 1,
                    "code": "invalid",
                    "error": format!("Invalid JSON: {}", e)
                }));
                continue;
            }
        };

        // One resource per line: a JSON array (a whole list on one line) or
        // any other non-object isn't one.
        if !resource.is_object() {
            let what = if resource.is_array() { "a JSON array" } else { "not a JSON object" };
            errors.push(json!({
                "line": line_num + 1,
                "code": "invalid",
                "error": format!("{what}; NDJSON has one resource (a JSON object) per line")
            }));
            continue;
        }

        // Extract resourceType
        let resource_type = match resource.get("resourceType").and_then(|v| v.as_str()) {
            Some(rt) => rt.to_string(),
            None => {
                errors.push(json!({
                    "line": line_num + 1,
                    "code": "required",
                    "expression": ["resourceType"],
                    "error": "Missing required field: resourceType"
                }));
                continue;
            }
        };

        // Conditional references resolved, then validated — as on every
        // write path.
        match crate::write::prepare(&state, auth_user.as_ref(), &mut resource).await {
            // What a line is stored with (a profile not loaded, say) is
            // answered too, as a POST's outcome would.
            Ok(result) if !result.warnings.is_empty() => warned.push((line_num + 1, resource_type.clone(), result.warnings)),
            Ok(_) => {}
            Err(r) => {
                // The issues a POST of the line would answer, each kept: the
                // same body gets the same verdict on every path.
                errors.push(json!({
                    "line": line_num + 1,
                    "resourceType": resource_type,
                    "issues": serde_json::to_value(&r.outcome.issue).unwrap_or_default(),
                }));
                continue;
            }
        }

        // Use existing id or assign new one
        let id = resource
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        // Determine version: one past a version given earlier in this batch,
        // or past the stored one.
        let staged_key = (resource_type.clone(), id.clone());
        let version_id = match staged_versions.get(&staged_key) {
            Some(v) => (v + 1).to_string(),
            None => match state.store.get(&resource_type, &id) {
            Ok(Some(existing)) => {
                let existing: Value = serde_json::from_slice(&existing).unwrap_or(json!({}));
                let current: i64 = existing
                    .get("meta")
                    .and_then(|m| m.get("versionId"))
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                (current + 1).to_string()
            }
            _ => match state.store.next_version(&resource_type, &id) {
                Ok(v) => v,
                Err(e) => {
                    errors.push(json!({"line": line_num + 1, "resourceType": resource_type, "id": id,
                                       "code": "exception", "error": format!("Storage error: {}", e)}));
                    continue;
                }
            },
            },
        };

        // Set id and meta (preserve caller-provided meta fields)
        if let Some(obj) = resource.as_object_mut() {
            obj.insert("id".to_string(), json!(id));
            merge_version_meta(obj, &version_id);
        }

        let data = match serde_json::to_vec(&resource) {
            Ok(d) => d,
            Err(e) => {
                errors.push(json!({
                    "line": line_num + 1,
                    "resourceType": resource_type,
                    "id": id,
                    "code": "exception",
                    "error": format!("Serialization error: {}", e)
                }));
                continue;
            }
        };
        staged_versions.insert(staged_key, version_id.parse().unwrap_or(1));
        staged.push(Staged { line: line_num + 1, resource_type, id, version_id, data, resource });
        if staged.len() >= BATCH {
            flush(write_gate.as_ref().expect("held while a batch is staged"), &state, &mut staged, &mut created, &mut errors).await;
            staged_versions.clear();
            write_gate = None;
            // The server is stopping and its grace is over: stop here, at a
            // batch's end, and say how far the file got.
            // (Only when lines are left: a file ending with this batch is done.)
            if state.detached.stopping() && body.lines().skip(line_num + 1).any(|l| !l.trim().is_empty()) {
                stopped_at = Some(line_num + 1);
                break;
            }
            write_gate = Some(state.write_gate.read().await);
        }
    }
    if stopped_at.is_none() {
        flush(write_gate.as_ref().expect("held while a batch is staged"), &state, &mut staged, &mut created, &mut errors).await;
    }
    drop(write_gate);
    // Lines not reached because the server stopped: not imported, so counted
    // with the refused ones (created + errors is every line with a resource).
    let mut not_reached = 0usize;
    // Listed first, apart from the refused lines (the first 100 of which are).
    let mut stop_note: Option<String> = None;
    if let Some(line) = stopped_at {
        let lines = body.lines().count();
        not_reached = body.lines().skip(line).filter(|l| !l.trim().is_empty()).count();
        tracing::warn!(
            "$import stopped by the server's stop after line {line} of {lines}: {created} resources imported, \
             the {not_reached} after line {line} not imported"
        );
        stop_note = Some(format!(
            "the server stopped: lines {} to {lines} ({not_reached} resources) were not imported",
            line + 1
        ));
    }
    // Storage errors are found when their batch is written: back in line order.
    errors.sort_by_key(|e| e.get("line").and_then(|v| v.as_u64()).unwrap_or(0));
    let error_count = errors.len() + not_reached;

    if let Some(line) = stopped_at {
        audit::log_operation_error(
            &audit_ctx,
            "IMPORT",
            "Bundle",
            None,
            &format!(
                "stopped by the server's stop after line {line}: {created} created, {error_count} not imported \
                 ({} refused, {not_reached} not reached)",
                error_count - not_reached
            ),
            &state.audit,
        );
    } else {
        audit::log_operation_success(
            &audit_ctx,
            "IMPORT",
            "Bundle",
            &format!("{} created, {} errors", created, error_count),
            &state.audit,
        );
    }

    // Build a spec-valid OperationOutcome: a summary issue followed by one
    // issue per failed line (the previous root-level `details` element is not a
    // valid OperationOutcome field).
    let mut issues: Vec<Value> = vec![json!({
        "severity": if error_count == 0 { "information" } else { "warning" },
        "code": "informational",
        "diagnostics": format!(
            "{created} resource{} imported, {} error{}",
            if created == 1 { "" } else { "s" },
            error_count,
            if error_count == 1 { "" } else { "s" }
        )
    })];
    if let Some(note) = stop_note {
        // `transient`: these lines need no fix, only sending again (the refused
        // ones need a fix first).
        issues.push(json!({"severity": "error", "code": "transient", "diagnostics": note}));
    }
    // The first errors in full; a file with millions of bad lines would make a
    // response as large as the file. The count above is exact.
    const LISTED: usize = 100;
    for err in errors.iter().take(LISTED) {
        // `line 3 (Patient p1): …` — a sentence, not JSON in a string.
        let what = match (err.get("resourceType").and_then(|v| v.as_str()), err.get("id").and_then(|v| v.as_str())) {
            (Some(t), Some(id)) => format!(" ({t} {id})"),
            (Some(t), None) => format!(" ({t})"),
            _ => String::new(),
        };
        let line = err.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
        // A refused resource: the issues a POST of it answers, as they are
        // (code, expression), each said to be of this line. Other lines: one.
        let line_issues: Vec<Value> = match err.get("issues").and_then(|v| v.as_array()) {
            Some(list) => list.clone(),
            None => vec![json!({
                "severity": "error",
                "code": err.get("code").cloned().unwrap_or(json!("processing")),
                "expression": err.get("expression").cloned(),
                "diagnostics": err.get("error").and_then(|v| v.as_str()).unwrap_or("import error"),
            })],
        };
        for mut issue in line_issues {
            if let Some(o) = issue.as_object_mut() {
                let d = o.get("diagnostics").and_then(|v| v.as_str()).unwrap_or("").to_string();
                o.insert("diagnostics".into(), json!(format!("line {line}{what}: {d}")));
                if o.get("expression").is_some_and(|v| v.is_null()) {
                    o.remove("expression");
                }
            }
            issues.push(issue);
        }
    }
    if errors.len() > LISTED {
        issues.push(json!({
            "severity": "error",
            "code": "too-costly",
            "diagnostics": format!("{} more errors not listed (the first {LISTED} are)", errors.len() - LISTED),
        }));
    }
    // The warnings of the lines stored (a line refused when its batch was
    // written isn't), the first ones; then how many more.
    let failed: std::collections::HashSet<u64> = errors.iter().filter_map(|e| e.get("line").and_then(|v| v.as_u64())).collect();
    let stored_warnings: Vec<(usize, &String, &sazare_core::operation_outcome::OperationOutcomeIssue)> = warned
        .iter()
        .filter(|(line, _, _)| !failed.contains(&(*line as u64)))
        .flat_map(|(line, rt, ws)| ws.iter().map(move |w| (*line, rt, w)))
        .collect();
    for (line, rt, w) in stored_warnings.iter().take(LISTED) {
        let mut issue = json!(w);
        let d = w.diagnostics.as_deref().unwrap_or("");
        issue["diagnostics"] = json!(format!("line {line} ({rt}): {d}"));
        issues.push(issue);
    }
    if stored_warnings.len() > LISTED {
        issues.push(json!({
            "severity": "warning",
            "code": "too-costly",
            "diagnostics": format!("{} more warnings not listed (the first {LISTED} are)", stored_warnings.len() - LISTED),
        }));
    }
    let response = json!({
        "resourceType": "OperationOutcome",
        "issue": issues,
        "extension": [{
            "url": "https://sazare.dev/StructureDefinition/import-result",
            "extension": [
                {"url": "created", "valueInteger": created},
                {"url": "errors", "valueInteger": error_count}
            ]
        }]
    });

    // 200 when anything was imported; nothing imported: 400 when a line was
    // refused (the request needs fixing), 503 when only a stop left lines
    // (nothing to fix: send it again).
    let status = if created > 0 || error_count == 0 {
        StatusCode::OK
    } else if errors.is_empty() {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::BAD_REQUEST
    };

    (status, axum::Json(response)).into_response()
}

/// A resource ready to be written by [`flush`].
struct Staged {
    line: usize,
    resource_type: String,
    id: String,
    version_id: String,
    data: Vec<u8>,
    resource: Value,
}

/// Write `staged` to the store in one transaction, then index what was
/// written (one transaction) and notify subscriptions once it is searchable.
async fn flush(gate: &crate::handlers::Gate<'_>, state: &Arc<AppState>, staged: &mut Vec<Staged>, created: &mut usize, errors: &mut Vec<Value>) {
    if staged.is_empty() {
        return;
    }
    let rows: Vec<(&str, &str, &str, &[u8])> = staged
        .iter()
        .map(|s| (s.resource_type.as_str(), s.id.as_str(), s.version_id.as_str(), s.data.as_slice()))
        .collect();
    let results = match state.store.put_versions(&rows) {
        Ok(r) => r.into_iter().map(|r| r.map_err(|e| e.to_string())).collect::<Vec<_>>(),
        Err(e) => vec![Err(e.to_string()); rows.len()],
    };
    drop(rows);
    let mut pending: Vec<(sazare_store::IndexUpdate, Value, Vec<u8>)> = Vec::new();
    for (s, result) in staged.drain(..).zip(results) {
        match result {
            Ok(()) => {
                state.webhook.maybe_task_completed(&s.resource);
                let update = crate::handlers::index_update(&state.search_param_registry, &s.resource_type, &s.id, &s.resource);
                pending.push((update, s.resource, s.data));
                *created += 1;
            }
            Err(e) => errors.push(json!({
                "line": s.line,
                "resourceType": s.resource_type,
                "id": s.id,
                "code": "exception",
                "error": format!("Storage error: {e}")
            })),
        }
    }
    // The index follows the store, as every write's (`index_as_stored`): under
    // the index's lock, each resource still stored as written is indexed from
    // what was prepared, in one transaction; one another write changed since
    // (or deleted) is indexed from what the store holds.
    for (u, _, _) in &pending {
        crate::test_hooks::before_index_write(&u.resource_id).await;
    }
    {
        let index = state.index.lock().await;
        let mut as_written = Vec::with_capacity(pending.len());
        let mut changed = Vec::new();
        for (u, _, data) in &pending {
            match state.store.get(&u.resource_type, &u.resource_id) {
                Ok(Some(stored)) if stored == *data => as_written.push(u.clone()),
                _ => changed.push((u.resource_type.as_str(), u.resource_id.as_str())),
            }
        }
        crate::handlers::replace_search_index_many(gate, &index, state, &as_written);
        for (resource_type, id) in changed {
            crate::handlers::index_as_stored_locked(gate, &index, state, resource_type, id);
        }
    }
    // Subscription criteria are evaluated by searching, so notifications go
    // out only after their batch is indexed.
    if crate::subscription::SubscriptionManager::any(state) {
        for (u, resource, _) in pending {
            let state = state.clone();
            tokio::spawn(async move {
                crate::subscription::SubscriptionManager::notify(&state, &u.resource_type, &u.resource_id, &resource).await;
            });
        }
    }
}

