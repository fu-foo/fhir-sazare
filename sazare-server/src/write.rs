//! The one way a resource body is made ready to store. Every write path —
//! create, update, patch, conditional update, batch and transaction entries,
//! `$import`, the demo data — passes its body here, so a rule added here holds
//! for all of them (conditional references were resolved on three paths and
//! stored as written on the others).
//!
//! In order: conditional references (`Patient?identifier=…`) become the one
//! resource each finds, searched as the caller; then the resource is checked
//! against R4 and its profiles; then a Subscription's own rules. The caller
//! applies its compartment rules to what comes back, so they judge the
//! references as stored.
//!
//! A body stored with warnings (a declared profile that isn't loaded, a rule
//! the configuration only warns about) isn't stored silently: the warnings
//! are noted for the request ([`noting_warnings`]) and answered with
//! `Prefer: return=OperationOutcome`; a Bundle entry carries them in its
//! `response.outcome`. A profile that isn't loaded is also logged, once.

use axum::http::StatusCode;
use sazare_core::operation_outcome::{IssueType, OperationOutcomeIssue};
use sazare_core::validation::{validate_resource_all_phases, ValidationResult};
use sazare_core::OperationOutcome;
use serde_json::Value;

use crate::auth::AuthUser;
use crate::AppState;

/// Why a body can't be stored, and the status to answer with.
#[derive(Debug)]
pub struct Refused {
    pub status: StatusCode,
    pub outcome: OperationOutcome,
}

impl Refused {
    /// As a handler's error: the status and the outcome.
    pub fn into_error(self) -> (StatusCode, axum::Json<Value>) {
        (self.status, axum::Json(serde_json::json!(self.outcome)))
    }

    fn new(status: StatusCode, code: IssueType, msg: impl Into<String>) -> Self {
        Refused { status, outcome: OperationOutcome::error(code, msg.into()) }
    }
}

tokio::task_local! {
    static WARNINGS: std::cell::RefCell<Vec<OperationOutcomeIssue>>;
}

/// Run `f` (one write of one body), noting the warnings of the body
/// `prepare` last let through.
pub async fn noting_warnings<F: std::future::Future>(f: F) -> (F::Output, Vec<OperationOutcomeIssue>) {
    WARNINGS
        .scope(std::cell::RefCell::new(Vec::new()), async {
            let out = f.await;
            (out, WARNINGS.with(|w| w.take()))
        })
        .await
}

/// The operator learns of a declared profile sazare doesn't have — once per
/// profile, and for a bounded number of them (the URLs come from clients).
fn log_unloaded_profiles(warnings: &[OperationOutcomeIssue]) {
    static SEEN: std::sync::Mutex<Option<std::collections::HashSet<String>>> = std::sync::Mutex::new(None);
    for w in warnings.iter().filter(|w| w.code == IssueType::NotFound && w.expression.iter().flatten().any(|e| e == "meta.profile")) {
        let Some(d) = &w.diagnostics else { continue };
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let seen = seen.get_or_insert_with(Default::default);
        if seen.len() < 1000 && seen.insert(d.clone()) {
            tracing::warn!("{d}");
        }
    }
}

/// Resolve `body`'s conditional references, then validate it.
pub async fn prepare(state: &AppState, auth_user: Option<&AuthUser>, body: &mut Value) -> Result<ValidationResult, Refused> {
    resolve_conditional_references(state, auth_user, body).await?;
    let result = validate_resource_all_phases(body, &state.profile_registry, &state.terminology_registry)
        .map_err(|outcome| Refused { status: StatusCode::BAD_REQUEST, outcome })?;
    log_unloaded_profiles(&result.warnings);
    if body.get("resourceType").and_then(|v| v.as_str()) == Some("Subscription") {
        crate::subscription::validate_subscription(body, &state.search_param_registry)
            .map_err(|e| Refused::new(StatusCode::BAD_REQUEST, IssueType::Invalid, e))?;
        // Its criteria's matches are sent out: only to who may read them all.
        if let Some(user) = auth_user
            && let Some(why) = crate::subscription::criteria_refusal(user, &state.search_param_registry, body)
        {
            return Err(Refused::new(StatusCode::FORBIDDEN, IssueType::Forbidden, why));
        }
    }
    // The body's warnings, not added up: a request writes one body, and a
    // PATCH that retries after a concurrent write prepares it again.
    let _ = WARNINGS.try_with(|w| *w.borrow_mut() = result.warnings.clone());
    Ok(result)
}

/// Conditional references (R4 http.html#trules) replaced by the one resource
/// each search finds; none or several is a 412. The search runs as the caller
/// — whose scope must allow searching the referenced type — so a token
/// resolves only what it could have searched for.
async fn resolve_conditional_references(state: &AppState, auth_user: Option<&AuthUser>, resource: &mut Value) -> Result<(), Refused> {
    let refs = sazare_core::reference::conditional_references(resource);
    if refs.is_empty() {
        return Ok(());
    }
    let mut map = std::collections::HashMap::new();
    for r in refs {
        let (t, q) = r.split_once('?').expect("a conditional reference has a ?");
        if let Some(user) = auth_user
            && user.reach(&state.search_param_registry, t, 's').is_none()
        {
            return Err(Refused::new(
                StatusCode::FORBIDDEN,
                IssueType::Forbidden,
                format!("The conditional reference '{r}' searches {t}, which the token's scope doesn't allow"),
            ));
        }
        let found = match crate::conditional_create_check(state, auth_user, t, q).await {
            crate::ConditionalResult::Exists(existing) => existing.get("id").and_then(|v| v.as_str()).map(|id| format!("{t}/{id}")),
            crate::ConditionalResult::NoMatch => None,
            crate::ConditionalResult::MultipleMatches => {
                return Err(Refused::new(
                    StatusCode::PRECONDITION_FAILED,
                    IssueType::MultipleMatches,
                    format!("The conditional reference '{r}' matches more than one {t}"),
                ));
            }
            crate::ConditionalResult::SearchError(e) => {
                return Err(Refused::new(StatusCode::BAD_REQUEST, IssueType::Invalid, format!("The conditional reference '{r}': {e}")));
            }
            crate::ConditionalResult::NoSearch(e) => {
                return Err(Refused::new(StatusCode::FORBIDDEN, IssueType::Forbidden, format!("The conditional reference '{r}': {e}")));
            }
        };
        let Some(found) = found else {
            return Err(Refused::new(StatusCode::PRECONDITION_FAILED, IssueType::NotFound, format!("The conditional reference '{r}' matches no {t}")));
        };
        map.insert(r, found);
    }
    crate::bundle::resolve_references(resource, &map);
    Ok(())
}
