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

/// The security section of the CapabilityStatement: one service for each
/// kind of credential configured. A code of R4's `restful-security-service`
/// where one fits (JWTs are read by their SMART scopes; Basic), with no
/// `display`: it is optional, and written by hand it was wrong ("SMART on
/// FHIR" for `SMART-on-FHIR`, an error to the HL7 validator, seen only once
/// Inferno ran against a server with tokens required). An API key is none of
/// that code system's (it was listed as `OAuth`, which it isn't): text alone,
/// as the binding allows where no code suits.
fn build_security_section(config: &crate::config::ServerConfig, base_url: &str) -> Option<Value> {
    if !config.auth.enabled {
        return None;
    }
    const SYSTEM: &str = "http://terminology.hl7.org/CodeSystem/restful-security-service";
    let mut services = vec![];
    let mut section = json!({});
    if config.auth.jwt.is_some() {
        services.push(json!({"coding": [{"system": SYSTEM, "code": "SMART-on-FHIR"}]}));
        section["description"] = json!(if config.auth.smart.is_some() {
            format!("Bearer JWTs with SMART scopes; this server issues them to Backend Services clients. SMART configuration: {base_url}/.well-known/smart-configuration")
        } else {
            "Bearer JWTs with SMART scopes, issued by the identity provider configured (auth.jwt)".to_string()
        });
        // No `oauth-uris` extension: its definition requires `authorize` and
        // `token` both, and sazare has no authorization endpoint (Backend
        // Services only). With `token` alone it was an error to the HL7
        // validator. A client finds `/token` in the SMART configuration the
        // description names.
    }
    if !config.auth.basic_auth.is_empty() {
        services.push(json!({"coding": [{"system": SYSTEM, "code": "Basic"}]}));
    }
    if !config.auth.api_keys.is_empty() {
        services.push(json!({"text": "API key (Authorization: Bearer)"}));
    }
    if services.is_empty() {
        return None;
    }
    section["service"] = json!(services);
    Some(section)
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
    let mut scopes: Vec<String> = smart.backend_clients.iter().flat_map(|c| c.allowed_scopes.iter().cloned()).collect();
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
        // `permission-v2`: conformance.html defines it as "support for
        // SMARTv2 granular scope syntax", which a read and a search evaluate
        // (`auth::scope_reach`; `granular_scopes_test.rs`).
        "capabilities": ["client-confidential-asymmetric", "permission-v1", "permission-v2"],
    });
    // The authorization server, when it is on: where a user is sent, the
    // grant its codes are exchanged by, PKCE as it is required of every app
    // (S256, never plain), and what a launch can be today: standalone, by a
    // public app, with a patient chosen at consent, and a refresh token
    // (`offline_access`, `online_access`), and OpenID Connect: an
    // `id_token` for `openid`, with `issuer` and `jwks_uri` here, which
    // `sso-openid-connect` requires; and a launch from the EHR's side, made
    // at the launch page for a patient and perhaps an encounter.
    if let (Some(settings), Some(endpoint)) = (crate::authorization::settings(config), crate::authorization::authorization_endpoint(config)) {
        body["authorization_endpoint"] = json!(endpoint);
        body["grant_types_supported"] = json!(["authorization_code", "client_credentials", "refresh_token"]);
        if let (Some(issuer), Some(jwks_uri)) = (config.auth.jwt.as_ref().and_then(|j| j.issuer.as_deref()), crate::authorization::jwks_uri(config)) {
            body["issuer"] = json!(issuer);
            body["jwks_uri"] = json!(jwks_uri);
        }
        // Where an app gives its refresh token up (RFC 7009), beside the
        // token endpoint.
        // Beside the authorization endpoint, at the issuer (wherever
        // `auth.smart.token_endpoint` says the token endpoint is reached):
        // where an app gives its refresh token up (RFC 7009), and token
        // introspection (RFC 7662), which US Core asks to be said here.
        if let Some(base) = endpoint.strip_suffix("/authorize") {
            body["revocation_endpoint"] = json!(format!("{base}/revoke"));
            body["introspection_endpoint"] = json!(format!("{base}/introspect"));
        }
        body["code_challenge_methods_supported"] = json!(["S256"]);
        body["token_endpoint_auth_methods_supported"] = json!(["private_key_jwt", "none"]);
        body["capabilities"] = json!([
            "launch-ehr", "launch-standalone", "client-public", "client-confidential-asymmetric", "sso-openid-connect",
            "context-ehr-patient", "context-ehr-encounter", "context-standalone-patient",
            "permission-patient", "permission-user", "permission-offline", "permission-online", "permission-v1", "permission-v2",
            "authorize-post"
        ]);
        // What an app may be granted: its list as written, less what isn't
        // granted. A listed scope covers narrower ones, so one for every
        // type (`patient/*.rs`) is also, written out, the scope of each type
        // that has a US Core profile here: US Core asks a server to list the
        // scopes it requires for the profiles the server supports, and an
        // app looking for `patient/Observation.rs` finds it. (A backend
        // client's list is as written: it is compared as whole strings, and
        // `system/*.rs` there doesn't grant `system/Observation.rs`.)
        for scope in settings.apps.iter().flat_map(|a| a.allowed_scopes.iter()) {
            let parsed = sazare_authz::scopes::parse(scope);
            if parsed.is_none() && !sazare_authz::scopes::OTHER_SCOPES.contains(&scope.as_str()) {
                continue;
            }
            let mut said = vec![scope.clone()];
            if parsed.is_some_and(|p| p.resource_type == "*") {
                said.extend(us_core_types().iter().map(|kind| scope.replacen("/*.", &format!("/{kind}."), 1)));
            }
            for scope in said {
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
        }
        scopes.sort_unstable();
    }
    // No clients: no scope is granted, and an empty list would say none is
    // supported; the field is left out (it is RECOMMENDED).
    if !scopes.is_empty() {
        body["scopes_supported"] = json!(scopes);
    }
    Json(body).into_response()
}

/// The resource types the built-in US Core profiles are of (the profiles
/// generated from the US Core package: `sazare-core/profiles/generate.py`),
/// in order, each once.
fn us_core_types() -> &'static [String] {
    static TYPES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        let mut types: Vec<String> = sazare_core::profile_loader::ProfileLoader::get_embedded_us_core_profiles()
            .iter()
            .filter_map(|profile| profile.get("type").and_then(|t| t.as_str()).map(str::to_string))
            .collect();
        types.sort_unstable();
        types.dedup();
        types
    });
    &TYPES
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

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: &str = "http://terminology.hl7.org/CodeSystem/restful-security-service";

    /// The codes of `system`, from the generated list writes are checked with.
    fn codes_of(system: &str) -> Vec<&'static str> {
        include_str!("../../../sazare-core/structure/code-systems.tsv")
            .lines()
            .find_map(|l| l.strip_prefix(&format!("cs\t{system}\t")))
            .map(|rest| rest.split('\t').skip(1).collect())
            .unwrap_or_default()
    }

    fn any_display(v: &Value) -> bool {
        match v {
            Value::Object(o) => o.contains_key("display") || o.values().any(any_display),
            Value::Array(a) => a.iter().any(any_display),
            _ => false,
        }
    }

    /// One service for each kind of credential configured, in every
    /// combination: a code of R4's code system or text alone, and no display
    /// written by hand ("SMART on FHIR" was an error to the HL7 validator;
    /// an API key was called `OAuth`).
    #[test]
    fn security_names_each_credential_configured_by_a_code_that_exists() {
        let known = codes_of(SYSTEM);
        assert!(known.contains(&"Basic") && known.contains(&"OAuth"), "the list is read: {known:?}");
        let jwt = "  jwt:\n    audience: a\n    secret: \"0123456789abcdef0123456789abcdef\"\n";
        let basic = "  basic_auth:\n    - username: u\n      password: p\n";
        let key = "  api_keys:\n    - name: k\n      key: 0123456789abcdef\n";
        for mask in 1..8u8 {
            let (j, b, k) = (mask & 1 != 0, mask & 2 != 0, mask & 4 != 0);
            let yaml = format!(
                "auth:\n  enabled: true\n{}{}{}",
                if j { jwt } else { "" },
                if b { basic } else { "" },
                if k { key } else { "" }
            );
            let config = crate::config::read_yaml(&yaml).unwrap_or_else(|e| panic!("{yaml}: {e}"));
            let section = build_security_section(&config, "http://x").unwrap_or_else(|| panic!("{yaml}"));
            assert!(!any_display(&section), "{section}");
            let services = section["service"].as_array().unwrap();
            let mut codes = vec![];
            let mut texts = 0;
            for s in services {
                match s["coding"].as_array() {
                    Some(c) => {
                        assert_eq!(c.len(), 1, "{s}");
                        assert_eq!(c[0]["system"], SYSTEM, "{s}");
                        let code = c[0]["code"].as_str().unwrap();
                        assert!(known.contains(&code), "{code} is not in {known:?}");
                        codes.push(code);
                    }
                    None => {
                        assert!(s["text"].as_str().is_some_and(|t| t.contains("API key")), "{s}");
                        texts += 1;
                    }
                }
            }
            let mut want = vec![];
            if j {
                want.push("SMART-on-FHIR");
            }
            if b {
                want.push("Basic");
            }
            assert_eq!(codes, want, "{yaml}");
            assert_eq!(texts, usize::from(k), "an API key is text, never a code (it is no OAuth): {section}");
        }
        // With `/token` too: no `oauth-uris` (it needs an authorization
        // endpoint beside the token's, and there is none); the description
        // names the SMART configuration, where `/token` is.
        let smart = format!("auth:\n  enabled: true\n{jwt}  smart:\n    token_endpoint: \"https://sazare.test/token\"\n");
        let section = build_security_section(&crate::config::read_yaml(&smart).unwrap(), "http://x").unwrap();
        assert!(section.get("extension").is_none(), "{section}");
        assert!(section["description"].as_str().unwrap().contains("http://x/.well-known/smart-configuration"), "{section}");
        // Nothing configured, or auth off: no section.
        assert!(build_security_section(&crate::config::read_yaml("auth:\n  enabled: true\n").unwrap(), "http://x").is_none());
        let off = crate::config::read_yaml(&format!("auth:\n  enabled: false\n{basic}")).unwrap();
        assert!(build_security_section(&off, "http://x").is_none());
    }
}
