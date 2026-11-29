use axum::http::StatusCode;
use axum::response::Json;
use sazare_core::compartment::CompartmentDef;
use sazare_core::OperationOutcome;
use serde_json::{json, Value};

use crate::auth::AuthUser;

tokio::task_local! {
    /// The compartment refusals of the request being handled (see
    /// [`recording`]): what the caller is told stays as it is (a 404, a
    /// delete of nothing), the operator's audit log says what was refused.
    static REFUSED: std::cell::RefCell<Vec<(String, String)>>;
}

/// Run a request's handling, collecting the compartment refusals it meets
/// (as `(resource type, id)`).
pub async fn recording<F: std::future::Future>(f: F) -> (F::Output, Vec<(String, String)>) {
    REFUSED
        .scope(std::cell::RefCell::new(Vec::new()), async {
            let out = f.await;
            (out, REFUSED.with(|r| r.take()))
        })
        .await
}

/// Note a refusal for the request's audit entry (outside [`recording`],
/// nothing to note it in).
fn refused(resource_type: &str, resource: &Value) {
    let id = resource.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let _ = REFUSED.try_with(|r| r.borrow_mut().push((resource_type.to_string(), id)));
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
        refused(resource_type, resource);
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
    refused(resource_type, resource);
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
        refused(resource_type, resource);
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!(OperationOutcome::forbidden(format!(
                "Patient-scoped access may not change {resource_type} resources (outside the patient compartment)"
            )))),
        ));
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
        refused(resource_type, existing);
        let id = existing.get("id").and_then(|v| v.as_str()).unwrap_or("");
        return Err((StatusCode::NOT_FOUND, Json(json!(OperationOutcome::not_found(resource_type, id)))));
    }
    check_compartment_write(auth_user, compartment, resource_type, existing, perm)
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
    auth_user: Option<&AuthUser>,
    compartment: &CompartmentDef,
    resources: Vec<Value>,
) -> Vec<Value> {
    resources
        .into_iter()
        .filter(|r| {
            let rt = r.get("resourceType").and_then(|v| v.as_str()).unwrap_or("");
            // The user's scopes must allow reading the included type at all.
            auth_user.is_none_or(|u| u.grant(rt, 'r').is_some())
                && check_compartment_access(auth_user, compartment, rt, r).is_ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let kept: Vec<String> = filter_mixed_by_compartment(Some(&user), &comp, mixed)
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
        let kept = filter_mixed_by_compartment(Some(&only_obs), &comp, mixed);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["id"], "o");
        // Not patient-scoped: everything passes.
        let all = vec![json!({"resourceType": "Patient", "id": "other"})];
        assert_eq!(filter_mixed_by_compartment(None, &comp, all).len(), 1);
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
