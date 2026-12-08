use axum::{
    extract::{Query, State},
    response::{IntoResponse, Json},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// Query parameters for `GET /metadata`. `mode=terminology` returns a
/// TerminologyCapabilities resource; anything else (`full` / `normative` /
/// absent) returns the CapabilityStatement.
#[derive(Deserialize, Default)]
pub struct MetadataQuery {
    pub mode: Option<String>,
}

use crate::AppState;
use sazare_core::SearchParamRegistry;

/// Bulk Data `$export` operations declared on a resource type's CapabilityStatement
/// entry, so Inferno's Bulk Data tests see patient/group-level export support.
fn bulk_export_operations_for(resource_type: &str) -> Vec<Value> {
    let def = match resource_type {
        "Patient" => "http://hl7.org/fhir/uv/bulkdata/OperationDefinition/patient-export",
        "Group" => "http://hl7.org/fhir/uv/bulkdata/OperationDefinition/group-export",
        _ => return vec![],
    };
    vec![json!({"name": "export", "definition": def})]
}

/// Health check (GET /health)
pub async fn health_check(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    // `index.state` is "rebuilding" (with progress) while a new index generation
    // is built; the server is up and answering either way.
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "fhirVersion": "4.0.1",
        "index": state.rebuild.to_json()
    }))
}

/// Minimal TerminologyCapabilities for `GET /metadata?mode=terminology`. sazare
/// uses terminology only for required-binding validation of resources — it is
/// not a terminology server, so this declares no `$expand` / `$validate-code` /
/// `$translate` operations (their absence is the honest signal that they are
/// not offered).
fn terminology_capabilities() -> Value {
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    json!({
        "resourceType": "TerminologyCapabilities",
        "status": "active",
        "date": date,
        "kind": "instance",
        "software": {
            "name": "sazare",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "description": "sazare uses terminology only for required-binding validation of resources. It is not a terminology server: $expand, $validate-code and $translate are not offered."
    })
}

/// Dynamic CapabilityStatement (GET /metadata). `?mode=terminology` returns a
/// TerminologyCapabilities instead (a different resource type, per the spec).
pub async fn capability_statement(
    State(state): State<Arc<AppState>>,
    Query(query): Query<MetadataQuery>,
    headers: axum::http::HeaderMap,
) -> Json<Value> {
    // The address clients reach this server at (proxy headers honored; https
    // under the built-in TLS), not the bind address (0.0.0.0 in Docker).
    let base = super::base_url_from_headers(&headers);
    if query.mode.as_deref() == Some("terminology") {
        return Json(terminology_capabilities());
    }

    let interactions = vec![
        json!({"code": "read"}),
        json!({"code": "vread"}),
        json!({"code": "create"}),
        json!({"code": "update"}),
        json!({"code": "patch"}),
        json!({"code": "delete"}),
        json!({"code": "search-type"}),
        json!({"code": "history-instance"}),
    ];

    // Every R4 resource type: each can be stored and searched.
    let resources: Vec<Value> = sazare_core::r4_types::resource_types()
        .map(|rt| {
            let mut entry = json!({
                "type": rt,
                "versioning": "versioned",
                "readHistory": true,
                // A PUT to an id with nothing stored creates it (http.html,
                // Update as Create); a patient-scoped token's doesn't (404).
                "updateCreate": true,
                // If-None-Match / If-Modified-Since are answered with the
                // resource (no 304): not promised (STABILITY.md), so a 304 may
                // come later.
                "conditionalRead": "not-supported",
                "conditionalCreate": true,
                "conditionalUpdate": true,
                "conditionalDelete": "single",
                "searchInclude": include_values(&state.search_param_registry, rt),
                "interaction": interactions,
                "searchParam": get_search_params_from_registry(&state.search_param_registry, rt),
            });
            let profiles = state.profile_registry.supported_profile_urls(rt);
            if !profiles.is_empty() {
                entry["supportedProfile"] = json!(profiles);
            }
            // Every type has $validate; Patient $everything; Patient and Group
            // the Bulk Data exports.
            let mut ops = vec![json!({"name": "validate", "definition": "http://hl7.org/fhir/OperationDefinition/Resource-validate"})];
            if rt == "Patient" {
                ops.push(json!({"name": "everything", "definition": "http://hl7.org/fhir/OperationDefinition/Patient-everything"}));
            }
            ops.extend(bulk_export_operations_for(rt));
            entry["operation"] = json!(ops);
            entry
        })
        .collect();

    // Build security section
    let security = build_security_section(&state.config, &base);

    let mut rest = json!({
        "mode": "server",
        // Advertise the R4 Subscription websocket endpoint so clients can discover it.
        "extension": [{
            "url": "http://hl7.org/fhir/StructureDefinition/capabilitystatement-websocket",
            "valueUri": "/ws"
        }],
        "resource": resources,
        "interaction": [
            {"code": "transaction"},
            {"code": "batch"},
        ],
        "operation": [
            {"name": "export", "definition": "http://hl7.org/fhir/uv/bulkdata/OperationDefinition/export"},
            {"name": "import", "definition": "https://sazare.dev/OperationDefinition/import"},
        ]
    });
    if let Some(sec) = security {
        rest["security"] = sec;
    }

    // `date` is required by the base CapabilityStatement profile. Use the build
    // timestamp's date portion as a stable per-deploy value.
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();

    Json(json!({
        "resourceType": "CapabilityStatement",
        "status": "active",
        "date": date,
        "kind": "instance",
        "fhirVersion": "4.0.1",
        "format": ["json"],
        "instantiates": [
            "http://hl7.org/fhir/us/core/CapabilityStatement/us-core-server"
        ],
        "software": {
            "name": "sazare",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "implementation": {
            "description": "fhir-sazare - Lightweight FHIR R4 Server",
            "url": base,
        },
        "rest": [rest]
    }))
}

/// Build the security section for CapabilityStatement based on auth config
fn build_security_section(config: &crate::config::ServerConfig, base_url: &str) -> Option<Value> {
    if !config.auth.enabled {
        return None;
    }

    if config.auth.jwt.is_some() {
        // SMART on FHIR scopes. The one OAuth endpoint sazare knows is its
        // own /token (Backend Services); an identity provider's endpoints are
        // its own to publish, not guessed from its issuer.
        let mut uris = Vec::new();
        if let Some(t) = crate::smart::token_endpoint(config) {
            uris.push(json!({"url": "token", "valueUri": t}));
        }
        let mut section = json!({
            "service": [
                {
                    "coding": [{
                        "system": "http://terminology.hl7.org/CodeSystem/restful-security-service",
                        "code": "SMART-on-FHIR",
                        "display": "SMART on FHIR"
                    }]
                }
            ],
            "description": if config.auth.smart.is_some() {
                format!("Bearer JWTs with SMART scopes; this server issues them to Backend Services clients. SMART configuration: {base_url}/.well-known/smart-configuration")
            } else {
                "Bearer JWTs with SMART scopes, issued by the identity provider configured (auth.jwt)".to_string()
            }
        });
        if !uris.is_empty() {
            section["extension"] = json!([{
                "url": "http://fhir-registry.smarthealthit.org/StructureDefinition/oauth-uris",
                "extension": uris
            }]);
        }
        Some(section)
    } else {
        // Basic/API Key only
        let mut services = vec![];
        if !config.auth.basic_auth.is_empty() {
            services.push(json!({
                "coding": [{
                    "system": "http://terminology.hl7.org/CodeSystem/restful-security-service",
                    "code": "Basic",
                    "display": "Basic Authentication"
                }]
            }));
        }
        if !config.auth.api_keys.is_empty() {
            services.push(json!({
                "coding": [{
                    "system": "http://terminology.hl7.org/CodeSystem/restful-security-service",
                    "code": "OAuth",
                    "display": "API Key (Bearer Token)"
                }]
            }));
        }
        if services.is_empty() {
            return None;
        }
        Some(json!({
            "service": services
        }))
    }
}


/// SMART on FHIR configuration endpoint (GET /.well-known/smart-configuration).
///
/// What sazare itself does, nothing guessed: with `auth.smart`, its own
/// `/token` (SMART Backend Services: `client_credentials`, a client's signed
/// assertion, the algorithms `allowed_algorithms` accepts, the scopes the
/// clients may be granted). Otherwise 404: tokens from an identity provider
/// (`auth.jwt.jwk_url`) come with what that provider publishes, which sazare
/// can't vouch for (what it launches, PKCE, its endpoints), and a client that
/// finds nothing here uses the provider's own configuration.
pub async fn smart_configuration(State(state): State<Arc<AppState>>) -> axum::response::Response {
    let config = &state.config;
    let (Some(token_endpoint), Some(smart)) = (crate::smart::token_endpoint(config), config.auth.smart.as_ref()) else {
        let outcome = sazare_core::OperationOutcome::error(
            sazare_core::operation_outcome::IssueType::NotFound,
            "No SMART configuration here: this server issues no tokens (auth.smart is not set). \
             Tokens from an identity provider come with its own configuration.",
        );
        return (axum::http::StatusCode::NOT_FOUND, Json(outcome)).into_response();
    };
    let mut scopes: Vec<&str> = smart.backend_clients.iter().flat_map(|c| c.allowed_scopes.iter().map(String::as_str)).collect();
    scopes.sort_unstable();
    scopes.dedup();
    let algorithms: Vec<String> = crate::smart::assertion_algorithms().iter().map(|a| format!("{a:?}")).collect();
    // No `code_challenge_methods_supported`: SMART 2.2 lists it as required,
    // but it is PKCE for an authorization flow sazare doesn't have; listing
    // S256 would claim one (README, SMART).
    let mut body = json!({
        "token_endpoint": token_endpoint,
        "grant_types_supported": ["client_credentials"],
        "token_endpoint_auth_methods_supported": ["private_key_jwt"],
        "token_endpoint_auth_signing_alg_values_supported": algorithms,
        "capabilities": ["client-confidential-asymmetric", "permission-v1", "permission-v2"],
    });
    // No clients: no scope is granted, and an empty list would say none is
    // supported; the field is left out (it is RECOMMENDED).
    if !scopes.is_empty() {
        body["scopes_supported"] = json!(scopes);
    }
    Json(body).into_response()
}

/// Generate search parameter metadata from the registry
/// `_include` values for a type: each of its reference parameters.
fn include_values(registry: &SearchParamRegistry, resource_type: &str) -> Vec<String> {
    let mut values: Vec<String> = registry
        .get_definitions(resource_type)
        .iter()
        .filter(|d| d.param_type == sazare_core::SearchParamType::Reference)
        .map(|d| format!("{resource_type}:{}", d.name))
        .collect();
    values.sort();
    values.dedup();
    values
}

fn get_search_params_from_registry(registry: &SearchParamRegistry, resource_type: &str) -> Vec<Value> {
    let defs = registry.get_definitions(resource_type);
    let mut params: Vec<Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for def in defs {
        let type_str = def.fhir_type();
        if seen.insert(def.name.clone()) {
            params.push(json!({"name": def.name, "type": type_str}));
        }
        for alias in &def.aliases {
            if seen.insert(alias.clone()) {
                params.push(json!({"name": alias, "type": type_str}));
            }
        }
    }
    params
}

#[cfg(test)]
mod capability_tests {
    /// Every type with search parameters is an R4 type, and every R4 type has
    /// some (Appointment, Subscription, Medication, … included).
    #[test]
    fn every_r4_type_is_searchable() {
        let registry = sazare_core::SearchParamRegistry::new();
        let not_r4: Vec<&str> = registry.resource_types().filter(|t| !sazare_core::r4_types::is_resource_type(t)).collect();
        assert!(not_r4.is_empty(), "{not_r4:?}");
        for t in ["Appointment", "Subscription", "Medication", "Group"] {
            assert!(registry.has_resource_type(t), "{t}");
        }
        assert!(registry.lookup_param_type("Subscription", "status").is_some());
    }

    /// Each parameter is declared with R4's type: `_profile` a uri (it is
    /// matched like a reference, as written, but a reference it is not).
    #[test]
    fn parameters_are_declared_with_r4_types() {
        let registry = sazare_core::SearchParamRegistry::new();
        let params = super::get_search_params_from_registry(&registry, "Patient");
        let ty = |name: &str| params.iter().find(|p| p["name"] == name).map(|p| p["type"].clone());
        assert_eq!(ty("_profile"), Some("uri".into()));
        assert_eq!(ty("_tag"), Some("token".into()));
        assert_eq!(ty("general-practitioner"), Some("reference".into()));
    }
}
