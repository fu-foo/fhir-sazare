use axum::http::StatusCode;
use axum::response::Json;
use sazare_core::compartment::{patient_references, CompartmentDef};
use sazare_core::{OperationOutcome, SearchParamRegistry};
use serde_json::{json, Value};

use crate::auth::{AuthUser, Reach, Term};
use crate::AppState;

tokio::task_local! {
    /// The compartment refusals of the request being handled (see
    /// [`recording`]): what the caller is told stays as it is (a 404, a
    /// delete of nothing), the operator's audit log says what was refused.
    static REFUSED: std::cell::RefCell<Vec<Refusal>>;
}

/// A refused attempt: the type, the id, and the SMART permission it needed
/// (r, u, d, c: what it tried — a Bundle entry's own, not the Bundle's POST).
pub struct Refusal {
    pub resource_type: String,
    pub id: String,
    pub perm: char,
    /// Why, for the operator reading the audit log.
    pub reason: &'static str,
}

/// Another patient's resource, or a type the grant can't change.
pub const OUTSIDE_COMPARTMENT: &str = "refused: outside the token's patient compartment";
/// A resource none of the token's scopes reaches, queries evaluated.
pub const OUTSIDE_REACH: &str = "refused: outside what the token's scopes reach";
/// A resource that names another patient, or a Patient it can't be told which.
pub const NAMES_ANOTHER_PATIENT: &str = "refused: the resource names a patient other than the token's";
/// A PUT that would create, with a patient-scoped token.
pub const NO_PUT_CREATE: &str = "refused: a patient-scoped token can't create by PUT";

/// Run a request's handling, collecting the compartment refusals it meets.
pub async fn recording<F: std::future::Future>(f: F) -> (F::Output, Vec<Refusal>) {
    REFUSED
        .scope(std::cell::RefCell::new(Vec::new()), async {
            let out = f.await;
            (out, REFUSED.with(|r| r.take()))
        })
        .await
}

/// Note a refusal for the request's audit entry (outside [`recording`],
/// nothing to note it in).
fn refused(resource_type: &str, resource: &Value, perm: char) {
    let id = resource.get("id").and_then(|v| v.as_str()).unwrap_or("");
    note(resource_type, id, perm, OUTSIDE_COMPARTMENT);
}

fn note(resource_type: &str, id: &str, perm: char, reason: &'static str) {
    let _ = REFUSED.try_with(|r| {
        r.borrow_mut().push(Refusal { resource_type: resource_type.to_string(), id: id.to_string(), perm, reason })
    });
}

/// Check if a single resource is accessible under compartment rules.
///
/// Returns Ok(()) if access is allowed, Err with 403 response if denied.
///
/// Rules:
/// - No auth user (auth disabled) → allow
/// - Not patient-scoped (user/system/APIKey/Basic) → allow
/// - Patient-scoped but no patient_id → deny
/// - Otherwise → check compartment membership
pub fn check_compartment_access(
    auth_user: Option<&AuthUser>,
    compartment: &CompartmentDef,
    resource_type: &str,
    resource: &Value,
) -> Result<(), (StatusCode, Json<Value>)> {
    check_compartment_access_for(auth_user, compartment, resource_type, resource, 'r')
}

/// [`check_compartment_access`] for a given SMART permission (c, r, u, d, s):
/// the compartment applies when that permission comes only from `patient/`
/// scopes.
pub fn check_compartment_access_for(
    auth_user: Option<&AuthUser>,
    compartment: &CompartmentDef,
    resource_type: &str,
    resource: &Value,
    perm: char,
) -> Result<(), (StatusCode, Json<Value>)> {
    let Some(user) = auth_user else {
        return Ok(());
    };

    if !user.compartment_restricted(resource_type, perm) {
        return Ok(());
    }

    let Some(ref patient_id) = user.patient_id else {
        refused(resource_type, resource, perm);
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!(OperationOutcome::forbidden(
                "Patient-scoped token without patient context"
            ))),
        ));
    };

    // Non-compartment resources (Practitioner, Organization, Bundle) are readable
    // by patient-scoped tokens for reference resolution
    if !compartment.is_in_compartment(resource_type) {
        return Ok(());
    }

    if compartment.resource_belongs_to_patient(resource_type, resource, patient_id) {
        return Ok(());
    }
    refused(resource_type, resource, perm);
    if perm == 'r' {
        // Another patient's resource is not there for this token: the same
        // 404 as a resource that doesn't exist, so a read can't tell which
        // ids exist (patient data).
        let id = resource.get("id").and_then(|v| v.as_str()).unwrap_or("");
        Err((StatusCode::NOT_FOUND, Json(json!(OperationOutcome::not_found(resource_type, id)))))
    } else {
        Err((
            StatusCode::FORBIDDEN,
            Json(json!(OperationOutcome::forbidden(
                "Access denied: resource is not in patient compartment"
            ))),
        ))
    }
}

/// Whether a term of a grant holds for one resource (one version of it):
/// the token's patient's compartment, if the term is a `patient/` scope's,
/// and the scope's query, if it has one. The query is answered from the
/// resource itself, by the values the index is built from
/// (`sazare_store::matches_all`), since only the current version is in the
/// index. What can't be judged doesn't hold.
fn term_holds(registry: &SearchParamRegistry, compartment: &CompartmentDef, user: &AuthUser, resource_type: &str, resource: &Value, term: &Term) -> bool {
    if term.patient {
        let Some(patient_id) = &user.patient_id else { return false };
        // Outside the patient compartment (Practitioner, Organization): readable
        // by a patient-scoped token, for reference resolution.
        if compartment.is_in_compartment(resource_type) && !compartment.resource_belongs_to_patient(resource_type, resource, patient_id)
        {
            return false;
        }
    }
    if term.query.is_empty() {
        return true;
    }
    let entries = sazare_store::IndexBuilder::extract_indices_with_registry(registry, resource_type, resource);
    sazare_store::matches_all(&entries, &term.query) == Ok(true)
}

/// Whether `resource` is within what the caller reaches of its type for
/// `perm` (`r` for a read, `s` for a search's match), scopes with a query
/// evaluated: a term of the grant holds for it.
pub fn within_reach(state: &AppState, auth_user: Option<&AuthUser>, resource_type: &str, resource: &Value, perm: char) -> bool {
    within_reach_by(&state.search_param_registry, &state.compartment_def, auth_user, resource_type, resource, perm)
}

/// [`within_reach`], by the two definitions it reads.
pub fn within_reach_by(
    registry: &SearchParamRegistry,
    compartment: &CompartmentDef,
    auth_user: Option<&AuthUser>,
    resource_type: &str,
    resource: &Value,
    perm: char,
) -> bool {
    let Some(user) = auth_user else { return true };
    match user.reach(registry, resource_type, perm) {
        None => false,
        Some(Reach::Everything) => true,
        Some(Reach::Terms(terms)) => terms.iter().any(|t| term_holds(registry, compartment, user, resource_type, resource, t)),
    }
}

/// The check of a read (`GET /Type/id`): the resource is within what the
/// caller's scopes reach, queries evaluated. Out of reach looks like not
/// there: the same 404 as an id that doesn't exist, whether it is another
/// patient's or outside a scope's query.
pub fn check_read(
    state: &AppState,
    auth_user: Option<&AuthUser>,
    resource_type: &str,
    resource: &Value,
) -> Result<(), (StatusCode, Json<Value>)> {
    let Some(user) = auth_user else { return Ok(()) };
    let reach = user.reach(&state.search_param_registry, resource_type, 'r');
    if !reach.as_ref().is_some_and(Reach::has_queries) {
        // No scope with a query: the compartment check as it was.
        return check_compartment_access(auth_user, &state.compartment_def, resource_type, resource);
    }
    if within_reach(state, auth_user, resource_type, resource, 'r') {
        return Ok(());
    }
    let id = resource.get("id").and_then(|v| v.as_str()).unwrap_or("");
    note(resource_type, id, 'r', OUTSIDE_REACH);
    Err((StatusCode::NOT_FOUND, Json(json!(OperationOutcome::not_found(resource_type, id)))))
}

/// [`check_compartment_access`] for a write (create, update, patch, delete).
/// Reading resources outside the compartment (Practitioner, Organization...)
/// is allowed for reference resolution, but a compartment-restricted user may
/// not create or change them.
pub fn check_compartment_write(
    auth_user: Option<&AuthUser>,
    compartment: &CompartmentDef,
    resource_type: &str,
    resource: &Value,
    perm: char,
) -> Result<(), (StatusCode, Json<Value>)> {
    if let Some(user) = auth_user
        && user.compartment_restricted(resource_type, perm)
        && !compartment.is_in_compartment(resource_type)
    {
        refused(resource_type, resource, perm);
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!(OperationOutcome::forbidden(format!(
                "Patient-scoped access may not change {resource_type} resources (outside the patient compartment)"
            )))),
        ));
    }
    // Every Patient the resource names, anywhere and however written, is the
    // token's patient (sazare_core::compartment::patient_references): one
    // compartment field naming it was enough, so a patient-scoped write put a
    // resource into another patient's record (a second field, a list, a
    // field outside the compartment's, an absolute URL), and changed or
    // deleted one shared with it.
    if let Some(user) = auth_user
        && user.compartment_restricted(resource_type, perm)
        && let Some(patient_id) = &user.patient_id
    {
        use sazare_core::compartment::PatientReference;
        let why = patient_references(resource).into_iter().find_map(|found| match found {
            PatientReference::Id(id) if &id == patient_id => None,
            PatientReference::Id(_) => Some(format!("Patient-scoped access may not write a {resource_type} that names another patient")),
            PatientReference::Unclear(what) => {
                Some(format!("Patient-scoped access may not write a {resource_type} with {what}: write a Patient as `Patient/<id>`"))
            }
        });
        if let Some(why) = why {
            let id = resource.get("id").and_then(|v| v.as_str()).unwrap_or("");
            note(resource_type, id, perm, NAMES_ANOTHER_PATIENT);
            return Err((StatusCode::FORBIDDEN, Json(json!(OperationOutcome::forbidden(why)))));
        }
    }
    check_compartment_access_for(auth_user, compartment, resource_type, resource, perm)
}

/// [`check_compartment_write`] for the stored resource a write changes
/// (update, patch, delete): another patient's is not there for this token —
/// the 404 a missing id gets, as for a read — so a write can't tell which
/// ids exist either. (What the caller sends, a body for another patient, is
/// refused as such: [`check_compartment_write`], 403.)
pub fn check_compartment_target(
    auth_user: Option<&AuthUser>,
    compartment: &CompartmentDef,
    resource_type: &str,
    existing: &Value,
    perm: char,
) -> Result<(), (StatusCode, Json<Value>)> {
    if let Some(user) = auth_user
        && user.compartment_restricted(resource_type, perm)
        && compartment.is_in_compartment(resource_type)
        && let Some(patient_id) = &user.patient_id
        && !compartment.resource_belongs_to_patient(resource_type, existing, patient_id)
    {
        refused(resource_type, existing, perm);
        let id = existing.get("id").and_then(|v| v.as_str()).unwrap_or("");
        return Err((StatusCode::NOT_FOUND, Json(json!(OperationOutcome::not_found(resource_type, id)))));
    }
    check_compartment_write(auth_user, compartment, resource_type, existing, perm)
}

/// A PUT that would create (no resource stored under the id) is a create:
/// it needs the `c` permission. And a grant from `patient/` scopes updates
/// the patient's resources, never creates by PUT —
/// a client may choose ids (a hospital's patient numbers), so a PUT that
/// created where nothing is would tell those ids from another patient's.
/// Not there for the token: 404, as for another patient's (create with POST).
/// When the id was another patient's (deleted), the refusal is noted.
pub fn check_put_creates(
    auth_user: Option<&AuthUser>,
    compartment: &CompartmentDef,
    resource_type: &str,
    id: &str,
    deleted: Option<&Value>,
) -> Result<(), (StatusCode, Json<Value>)> {
    let Some(user) = auth_user else { return Ok(()) };
    // Creating by PUT takes a grant that reaches every resource, for `u` and
    // for `c`: a `c` from patient/ scopes only (with `user/Type.u`, say)
    // doesn't create by PUT either — it would create for any patient.
    if user.compartment_restricted(resource_type, 'u')
        || user.grant(resource_type, 'c') == Some(crate::auth::Grant::Patient)
    {
        if let Some(was) = deleted {
            check_compartment_target(auth_user, compartment, resource_type, was, 'u')?;
        }
        note(resource_type, id, 'c', NO_PUT_CREATE);
        return Err((StatusCode::NOT_FOUND, Json(json!(OperationOutcome::not_found(resource_type, id)))));
    }
    // Any other grant: a PUT that creates is a create, and needs `c` (the
    // request was let in for `u`).
    if user.grant(resource_type, 'c').is_none() {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!(OperationOutcome::forbidden(format!(
                "This PUT would create a {resource_type}. {}",
                crate::auth::insufficient_scope(user, resource_type, 'c')
            )))),
        ));
    }
    Ok(())
}

/// Filter a list of resources by compartment membership.
///
/// Returns only resources that belong to the patient's compartment.
/// If no compartment filtering is needed, returns all resources.
pub fn filter_by_compartment(
    auth_user: Option<&AuthUser>,
    compartment: &CompartmentDef,
    resource_type: &str,
    resources: Vec<Value>,
) -> Vec<Value> {
    let Some(user) = auth_user else {
        return resources;
    };

    // Search results: the 's' permission decides.
    if !user.compartment_restricted(resource_type, 's') {
        return resources;
    }

    let Some(ref patient_id) = user.patient_id else {
        return Vec::new();
    };

    // Non-compartment resources pass through
    if !compartment.is_in_compartment(resource_type) {
        return resources;
    }

    resources
        .into_iter()
        .filter(|r| compartment.resource_belongs_to_patient(resource_type, r, patient_id))
        .collect()
}

/// [`filter_by_compartment`] for a mixed list (e.g. `_include` /
/// `_revinclude` / `$everything` results), judging each resource by its own
/// `resourceType` — and dropping types the user's scopes don't let them read.
pub fn filter_mixed_by_compartment(
    registry: &SearchParamRegistry,
    compartment: &CompartmentDef,
    auth_user: Option<&AuthUser>,
    resources: Vec<Value>,
) -> Vec<Value> {
    // Leaving another patient's resources out of what comes with a search
    // is the search answering, not a refusal: not in the audit log (one
    // `_revinclude` could otherwise log hundreds), as for the matches.
    without_recording(|| {
        resources
            .into_iter()
            .filter(|r| {
                let rt = r.get("resourceType").and_then(|v| v.as_str()).unwrap_or("");
                // What the caller's scopes reach of the type, to read: the
                // type at all, the compartment, a scope's query.
                within_reach_by(registry, compartment, auth_user, rt, r, 'r')
            })
            .collect()
    })
}

/// Run `f` with the refusals it notes dropped, the request's kept.
fn without_recording<T>(f: impl FnOnce() -> T) -> T {
    let before = REFUSED.try_with(|r| r.take()).ok();
    let out = f();
    if let Some(before) = before {
        let _ = REFUSED.try_with(|r| r.replace(before));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Leaving another patient's resource out of what comes with a search
    /// notes no refusal; refusing a read of it does (the control).
    #[tokio::test]
    async fn leaving_out_is_not_a_refusal() {
        let comp = CompartmentDef::patient_compartment();
        let user = patient_scoped_user("p1");
        let other = json!({"resourceType": "Observation", "id": "o2", "subject": {"reference": "Patient/p2"}});
        let (kept, noted) = recording(async { filter_mixed_by_compartment(&SearchParamRegistry::new(), &comp, Some(&user), vec![other.clone()]) }).await;
        assert!(kept.is_empty());
        assert!(noted.is_empty(), "a search's leaving out was noted as a refusal");
        let (_, noted) = recording(async { check_compartment_access(Some(&user), &comp, "Observation", &other).is_err() }).await;
        assert_eq!(noted.len(), 1);
        assert_eq!((noted[0].resource_type.as_str(), noted[0].id.as_str(), noted[0].perm), ("Observation", "o2", 'r'));
    }
    use crate::auth::AuthType;
    use serde_json::json;

    fn patient_scoped_user(patient_id: &str) -> AuthUser {
        AuthUser {
            user_id: "test-user".to_string(),
            auth_type: AuthType::Jwt,
            scopes: vec!["patient/Observation.read".to_string()],
            patient_id: Some(patient_id.to_string()),
        }
    }

    fn system_user() -> AuthUser {
        AuthUser {
            user_id: "system".to_string(),
            auth_type: AuthType::Jwt,
            scopes: vec!["system/*.*".to_string()],
            patient_id: None,
        }
    }

    fn api_key_user() -> AuthUser {
        AuthUser {
            user_id: "api-client".to_string(),
            auth_type: AuthType::ApiKey,
            scopes: vec![],
            patient_id: None,
        }
    }

    #[test]
    fn test_no_auth_allows_all() {
        let comp = CompartmentDef::patient_compartment();
        let obs = json!({"resourceType": "Observation", "subject": {"reference": "Patient/other"}});
        assert!(check_compartment_access(None, &comp, "Observation", &obs).is_ok());
    }

    #[test]
    fn test_system_scope_allows_all() {
        let comp = CompartmentDef::patient_compartment();
        let user = system_user();
        let obs = json!({"resourceType": "Observation", "subject": {"reference": "Patient/other"}});
        assert!(check_compartment_access(Some(&user), &comp, "Observation", &obs).is_ok());
    }

    #[test]
    fn test_api_key_allows_all() {
        let comp = CompartmentDef::patient_compartment();
        let user = api_key_user();
        let obs = json!({"resourceType": "Observation", "subject": {"reference": "Patient/other"}});
        assert!(check_compartment_access(Some(&user), &comp, "Observation", &obs).is_ok());
    }

    #[test]
    fn test_patient_scoped_allows_own_data() {
        let comp = CompartmentDef::patient_compartment();
        let user = patient_scoped_user("p123");
        let obs = json!({"resourceType": "Observation", "subject": {"reference": "Patient/p123"}});
        assert!(check_compartment_access(Some(&user), &comp, "Observation", &obs).is_ok());
    }

    #[test]
    fn test_patient_scoped_denies_other_data() {
        let comp = CompartmentDef::patient_compartment();
        let user = patient_scoped_user("p123");
        let obs = json!({"resourceType": "Observation", "subject": {"reference": "Patient/other"}});
        assert!(check_compartment_access(Some(&user), &comp, "Observation", &obs).is_err());
    }

    #[test]
    fn test_patient_scoped_allows_non_compartment_resource() {
        let comp = CompartmentDef::patient_compartment();
        let user = patient_scoped_user("p123");
        let org = json!({"resourceType": "Organization", "id": "org1"});
        assert!(check_compartment_access(Some(&user), &comp, "Organization", &org).is_ok());
    }

    #[test]
    fn test_patient_scoped_no_patient_id_denied() {
        let comp = CompartmentDef::patient_compartment();
        let user = AuthUser {
            user_id: "test".to_string(),
            auth_type: AuthType::Jwt,
            scopes: vec!["patient/Observation.read".to_string()],
            patient_id: None,
        };
        let obs = json!({"resourceType": "Observation", "subject": {"reference": "Patient/p123"}});
        assert!(check_compartment_access(Some(&user), &comp, "Observation", &obs).is_err());
    }

    #[test]
    fn test_filter_by_compartment() {
        let comp = CompartmentDef::patient_compartment();
        let user = patient_scoped_user("p123");

        let resources = vec![
            json!({"resourceType": "Observation", "subject": {"reference": "Patient/p123"}}),
            json!({"resourceType": "Observation", "subject": {"reference": "Patient/other"}}),
            json!({"resourceType": "Observation", "subject": {"reference": "Patient/p123"}}),
        ];

        let filtered = filter_by_compartment(Some(&user), &comp, "Observation", resources);
        assert_eq!(filtered.len(), 2);
    }

    #[test]
    fn test_filter_mixed_by_compartment_judges_each_type() {
        let comp = CompartmentDef::patient_compartment();
        let mut user = patient_scoped_user("p123");
        user.scopes = vec!["patient/*.read".to_string()];
        let mixed = vec![
            json!({"resourceType": "Practitioner", "id": "dr"}),
            json!({"resourceType": "MedicationRequest", "id": "mine", "subject": {"reference": "Patient/p123"}}),
            json!({"resourceType": "MedicationRequest", "id": "theirs", "subject": {"reference": "Patient/other"}}),
            json!({"resourceType": "Patient", "id": "other"}),
        ];
        let kept: Vec<String> = filter_mixed_by_compartment(&SearchParamRegistry::new(), &comp, Some(&user), mixed)
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kept, vec!["dr", "mine"]);
        // Types the scopes don't cover are dropped even inside the compartment.
        let only_obs = patient_scoped_user("p123");
        let mixed = vec![
            json!({"resourceType": "Observation", "id": "o", "subject": {"reference": "Patient/p123"}}),
            json!({"resourceType": "MedicationRequest", "id": "m", "subject": {"reference": "Patient/p123"}}),
        ];
        let kept = filter_mixed_by_compartment(&SearchParamRegistry::new(), &comp, Some(&only_obs), mixed);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["id"], "o");
        // Not patient-scoped: everything passes.
        let all = vec![json!({"resourceType": "Patient", "id": "other"})];
        assert_eq!(filter_mixed_by_compartment(&SearchParamRegistry::new(), &comp, None, all).len(), 1);
    }

    #[test]
    fn test_filter_no_auth_returns_all() {
        let comp = CompartmentDef::patient_compartment();
        let resources = vec![
            json!({"resourceType": "Observation", "subject": {"reference": "Patient/other"}}),
        ];
        let filtered = filter_by_compartment(None, &comp, "Observation", resources);
        assert_eq!(filtered.len(), 1);
    }

    #[test]
    fn test_filter_patient_scoped_no_patient_id_returns_empty() {
        let comp = CompartmentDef::patient_compartment();
        let user = AuthUser {
            user_id: "test".to_string(),
            auth_type: AuthType::Jwt,
            scopes: vec!["patient/*.read".to_string()],
            patient_id: None,
        };
        let resources = vec![
            json!({"resourceType": "Observation", "subject": {"reference": "Patient/p123"}}),
        ];
        let filtered = filter_by_compartment(Some(&user), &comp, "Observation", resources);
        assert_eq!(filtered.len(), 0);
    }
}
