use std::collections::HashMap;

use crate::search_param::SearchParamType;

/// How to extract a value from a FHIR resource JSON
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractionMode {
    /// Simple scalar field: `resource["status"]`
    Simple,
    /// Array of scalar URIs/strings: `resource["meta"]["profile"][*]` → value (system=None)
    UriArray,
    /// Array of Codings: `resource["meta"]["tag"][*]` → code + system
    CodingArray,
    /// `Patient.deceased.exists() and Patient.deceased != false`: a token
    /// `true` or `false` for every Patient (`deceasedBoolean: true` or any
    /// `deceasedDateTime` is deceased).
    Deceased,
    /// A FHIRPath expression evaluated against the resource. Used by custom
    /// search parameters loaded at runtime from a `SearchParameter` resource;
    /// `path` is unused. See [`crate::fhirpath`].
    FhirPath(crate::fhirpath::Expr),
}

/// Definition of a single search parameter
#[derive(Debug, Clone)]
pub struct SearchParamDef {
    /// Search parameter name (e.g. "family", "code")
    pub name: String,
    /// FHIR search parameter type
    pub param_type: SearchParamType,
    /// JSON path segments to navigate (e.g. ["name"] for ArrayField, ["subject"] for Reference)
    pub path: Vec<String>,
    /// How to extract values from the resource
    pub extraction: ExtractionMode,
    /// Alias names that should also be indexed (e.g. "patient" for "subject")
    pub aliases: Vec<String>,
}

impl SearchParamDef {
    /// The type as FHIR declares it, for the CapabilityStatement. A uri
    /// (`_profile`) is matched by the reference kind's exact text, but is
    /// declared a uri, not a reference.
    pub fn fhir_type(&self) -> &'static str {
        if self.extraction == ExtractionMode::UriArray {
            return "uri";
        }
        match self.param_type {
            SearchParamType::Token => "token",
            SearchParamType::String => "string",
            SearchParamType::Date => "date",
            SearchParamType::Reference => "reference",
            SearchParamType::Number => "number",
            SearchParamType::Quantity => "quantity",
        }
    }
}

/// The built-in search parameters (`search-parameters/r4.tsv` and
/// `us-core.tsv`, generated from the R4 `search-parameters.json` and the US
/// Core package) as (base type, definition). Every expression parses but
/// Patient.deceased, which has a dedicated extraction.
fn r4_definitions() -> Vec<(String, SearchParamDef)> {
    static PARSED: std::sync::LazyLock<Vec<(String, SearchParamDef)>> = std::sync::LazyLock::new(parse_r4_definitions);
    PARSED.clone()
}

fn parse_r4_definitions() -> Vec<(String, SearchParamDef)> {
    const R4: &str = include_str!("../search-parameters/r4.tsv");
    // US Core's parameters R4 doesn't define (race, ethnicity...): the US
    // Core profiles are built in.
    const US_CORE: &str = include_str!("../search-parameters/us-core.tsv");
    let mut out = Vec::new();
    for line in R4.lines().chain(US_CORE.lines()).filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let mut cols = line.splitn(4, '\t');
        let (Some(base), Some(code), Some(ty), Some(expr)) = (cols.next(), cols.next(), cols.next(), cols.next()) else {
            continue;
        };
        let param_type = match ty {
            "token" => SearchParamType::Token,
            "string" => SearchParamType::String,
            "date" => SearchParamType::Date,
            "reference" => SearchParamType::Reference,
            "number" => SearchParamType::Number,
            "quantity" => SearchParamType::Quantity,
            _ => continue,
        };
        let extraction = match (base, code) {
            ("Patient", "deceased") => ExtractionMode::Deceased,
            _ => match crate::fhirpath::parse(expr) {
                Ok(e) => ExtractionMode::FhirPath(e),
                Err(_) => continue,
            },
        };
        out.push((
            base.to_string(),
            SearchParamDef { name: code.to_string(), param_type, path: Vec::new(), extraction, aliases: Vec::new() },
        ));
    }
    out
}

/// The resource types each R4 reference search parameter may point to
/// (`search-parameters/targets.tsv`, generated from the R4 definitions).
static TARGETS: std::sync::LazyLock<HashMap<String, Vec<&'static str>>> =
    std::sync::LazyLock::new(|| {
        include_str!("../search-parameters/targets.tsv")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .filter_map(|l| {
                let mut c = l.split('\t');
                Some((format!("{}.{}", c.next()?, c.next()?), c.next()?.split(',').collect()))
            })
            .collect()
    });

/// Registry of search parameter definitions per resource type
pub struct SearchParamRegistry {
    definitions: HashMap<String, Vec<SearchParamDef>>,
}

impl SearchParamRegistry {
    /// Create a new registry with default definitions for all supported resource types
    pub fn new() -> Self {
        let mut definitions: HashMap<String, Vec<SearchParamDef>> = HashMap::new();

        // Every R4 resource type is searchable, by every parameter of a type
        // sazare indexes that R4 (or US Core, for what R4 doesn't define)
        // gives it, evaluated as FHIRPath. None is written by hand: a
        // hand-written list once left parts of R4's expressions out
        // (Organization.alias, DocumentReference.masterIdentifier...).
        for rt in crate::r4_types::resource_types() {
            definitions.entry(rt.to_string()).or_default();
        }
        for (base, def) in r4_definitions() {
            if let Some(defs) = definitions.get_mut(base.as_str()) {
                defs.push(def);
            }
        }

        // Append FHIR-common parameters (e.g. _profile) to every resource-specific list
        let common = common_fhir_params();
        for defs in definitions.values_mut() {
            for c in &common {
                defs.push(c.clone());
            }
        }

        Self { definitions }
    }

    /// Get search parameter definitions for a resource type.
    /// Falls back to common parameters if the type is not registered.
    pub fn get_definitions(&self, resource_type: &str) -> &[SearchParamDef] {
        static COMMON: std::sync::LazyLock<Vec<SearchParamDef>> =
            std::sync::LazyLock::new(common_definitions);

        self.definitions
            .get(resource_type)
            .map(|v| v.as_slice())
            .unwrap_or(&COMMON)
    }

    /// A canonical description of every definition (built-in and custom),
    /// stable for the same set of parameters. Stored with the search index so
    /// a changed set (new built-ins after an upgrade, an added or edited
    /// `searchparameters/` file) is noticed and the index rebuilt.
    pub fn fingerprint(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        let describe = |rt: &str, d: &SearchParamDef| {
            format!("{rt}|{}|{:?}|{}|{:?}|{}", d.name, d.param_type, d.path.join("."), d.extraction, d.aliases.join(","))
        };
        for (rt, defs) in &self.definitions {
            lines.extend(defs.iter().map(|d| describe(rt, d)));
        }
        lines.extend(common_definitions().iter().map(|d| describe("*", d)));
        lines.sort();
        lines.join("\n")
    }

    /// Check if a resource type has explicit definitions in the registry.
    /// The resource types with search parameters.
    pub fn resource_types(&self) -> impl Iterator<Item = &str> {
        self.definitions.keys().map(String::as_str)
    }

    /// The types a reference parameter of R4 may point to (`None`: not an R4
    /// reference parameter, e.g. a custom one).
    pub fn reference_targets(&self, resource_type: &str, param: &str) -> Option<&'static [&'static str]> {
        TARGETS.get(&format!("{resource_type}.{param}")).map(Vec::as_slice)
    }

    pub fn has_resource_type(&self, resource_type: &str) -> bool {
        self.definitions.contains_key(resource_type)
    }

    /// Register a custom search parameter from a FHIR `SearchParameter` resource
    /// (loaded at runtime). The `expression` is compiled with the bounded
    /// FHIRPath evaluator; an expression outside the supported subset is
    /// rejected here, at load time, rather than producing wrong results at query
    /// time. The parameter is added to every `base` resource type it declares.
    pub fn register_search_parameter(&mut self, sp: &serde_json::Value) -> Result<(), String> {
        let code = sp
            .get("code")
            .and_then(|v| v.as_str())
            .ok_or("SearchParameter has no code")?;
        let type_str = sp
            .get("type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{code}: SearchParameter has no type"))?;
        let param_type = match type_str {
            "token" => SearchParamType::Token,
            "string" => SearchParamType::String,
            "date" => SearchParamType::Date,
            "reference" => SearchParamType::Reference,
            "number" => SearchParamType::Number,
            "quantity" => SearchParamType::Quantity,
            other => return Err(format!("{code}: unsupported search parameter type '{other}'")),
        };
        let expr_str = sp
            .get("expression")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{code}: SearchParameter has no expression"))?;
        let expr = crate::fhirpath::parse(expr_str).map_err(|e| format!("{code}: {e}"))?;
        let bases: Vec<String> = sp
            .get("base")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|b| b.as_str().map(String::from)).collect())
            .unwrap_or_default();
        if bases.is_empty() {
            return Err(format!("{code}: SearchParameter has no base resource type"));
        }
        let def = SearchParamDef {
            name: code.to_string(),
            param_type,
            path: Vec::new(),
            extraction: ExtractionMode::FhirPath(expr),
            aliases: Vec::new(),
        };
        for base in bases {
            self.definitions.entry(base).or_default().push(def.clone());
        }
        Ok(())
    }

    /// Look up the SearchParamType for a given resource type and parameter name.
    /// Checks aliases as well. Returns None if not found.
    pub fn lookup_param_type(
        &self,
        resource_type: &str,
        param_name: &str,
    ) -> Option<SearchParamType> {
        let defs = self.get_definitions(resource_type);
        for def in defs {
            if def.name == param_name {
                return Some(def.param_type.clone());
            }
            if def.aliases.iter().any(|a| a == param_name) {
                return Some(def.param_type.clone());
            }
        }
        None
    }
}

impl Default for SearchParamRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// --- Per-resource definitions ---

/// Fallback for resource types without explicit definitions. Kept minimal
/// to avoid indexing non-existent fields on arbitrary resources.
fn common_definitions() -> Vec<SearchParamDef> {
    common_fhir_params()
}

/// Parameters defined by the base FHIR spec that apply to every resource
/// (`_id`, `_lastUpdated`, `_profile`, `_tag`, `_security`).
/// Appended to every resource-specific list.
fn common_fhir_params() -> Vec<SearchParamDef> {
    vec![
        SearchParamDef {
            name: "_id".to_string(),
            param_type: SearchParamType::Token,
            path: vec!["id".to_string()],
            extraction: ExtractionMode::Simple,
            aliases: vec![],
        },
        SearchParamDef {
            name: "_lastUpdated".to_string(),
            param_type: SearchParamType::Date,
            path: vec!["meta".to_string(), "lastUpdated".to_string()],
            extraction: ExtractionMode::Simple,
            aliases: vec![],
        },
        SearchParamDef {
            name: "_profile".to_string(),
            // A uri (R4): matched as the text written, `url|version` with
            // it — the reference kind's exact match for an absolute URL. As
            // a token, the `|` of a version was taken for `system|code`.
            param_type: SearchParamType::Reference,
            path: vec!["meta".to_string(), "profile".to_string()],
            extraction: ExtractionMode::UriArray,
            aliases: vec![],
        },
        SearchParamDef {
            name: "_tag".to_string(),
            param_type: SearchParamType::Token,
            path: vec!["meta".to_string(), "tag".to_string()],
            extraction: ExtractionMode::CodingArray,
            aliases: vec![],
        },
        SearchParamDef {
            name: "_security".to_string(),
            param_type: SearchParamType::Token,
            path: vec!["meta".to_string(), "security".to_string()],
            extraction: ExtractionMode::CodingArray,
            aliases: vec![],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_r4_parameter_of_a_registered_type_is_defined() {
        // Of the types sazare indexes (token, string, date, reference,
        // number): the R4 definitions fill what the hand-written lists miss.
        let r = SearchParamRegistry::new();
        let mut missing = Vec::new();
        let mut checked = 0;
        for (base, def) in r4_definitions() {
            if !r.has_resource_type(&base) {
                continue;
            }
            checked += 1;
            let defs = r.get_definitions(&base);
            if !defs.iter().any(|d| d.name == def.name || d.aliases.contains(&def.name)) {
                missing.push(format!("{base}.{}", def.name));
            }
        }
        assert!(checked > 400, "R4 definitions not loaded ({checked})");
        assert!(missing.is_empty(), "missing: {missing:?}");
        // Every row of a supported type compiled (none silently dropped).
        let rows = include_str!("../search-parameters/r4.tsv")
            .lines()
            .chain(include_str!("../search-parameters/us-core.tsv").lines())
            .filter(|l| !l.starts_with('#') && ["token", "string", "date", "reference", "number", "quantity"].contains(&l.split('\t').nth(2).unwrap_or("")))
            .count();
        assert_eq!(r4_definitions().len(), rows, "an R4 expression failed to compile");
    }

    #[test]
    fn test_registry_has_all_resource_types() {
        let registry = SearchParamRegistry::new();
        let types = [
            "Patient", "Observation", "Encounter", "Condition",
            "MedicationRequest", "Procedure", "AllergyIntolerance",
            "DiagnosticReport", "Immunization", "Task",
            "Practitioner", "Organization", "Bundle",
            "ServiceRequest", "Appointment", "Specimen",
            "Provenance",
        ];
        for rt in &types {
            assert!(
                !registry.get_definitions(rt).is_empty(),
                "Missing definitions for {}",
                rt
            );
        }
    }

    #[test]
    fn test_provenance_target_param() {
        let registry = SearchParamRegistry::new();
        assert_eq!(
            registry.lookup_param_type("Provenance", "target"),
            Some(SearchParamType::Reference)
        );
        // Alias `patient` for compartment-style searches
        assert_eq!(
            registry.lookup_param_type("Provenance", "patient"),
            Some(SearchParamType::Reference)
        );
    }

    #[test]
    fn test_fallback_for_unknown_resource() {
        let registry = SearchParamRegistry::new();
        let defs = registry.get_definitions("UnknownResource");
        // Fallback exposes FHIR-common params only.
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert!(names.contains(&"_id"));
        assert!(names.contains(&"_lastUpdated"));
        assert!(names.contains(&"_profile"));
        assert!(names.contains(&"_tag"));
        assert!(names.contains(&"_security"));
    }

    #[test]
    fn test_lookup_param_type() {
        let registry = SearchParamRegistry::new();

        // Direct name
        assert_eq!(
            registry.lookup_param_type("Patient", "family"),
            Some(SearchParamType::String)
        );
        assert_eq!(
            registry.lookup_param_type("Observation", "code"),
            Some(SearchParamType::Token)
        );
        assert_eq!(
            registry.lookup_param_type("Observation", "subject"),
            Some(SearchParamType::Reference)
        );

        // Alias lookup
        assert_eq!(
            registry.lookup_param_type("Observation", "patient"),
            Some(SearchParamType::Reference)
        );

        // Not found
        assert_eq!(
            registry.lookup_param_type("Patient", "nonexistent"),
            None
        );
    }

    /// The parameters are R4's, as R4 defines them: `patient` is not another
    /// name for `subject` (it is `subject.where(resolve() is Patient)`), and a
    /// name R4 doesn't give a type is unknown (a 400), not an alias.
    #[test]
    fn parameters_are_r4s_not_aliases() {
        let registry = SearchParamRegistry::new();
        let task = registry.get_definitions("Task");
        assert!(task.iter().any(|d| d.name == "subject"));
        assert!(task.iter().any(|d| d.name == "patient"));
        assert!(task.iter().all(|d| d.aliases.is_empty()));
        assert_eq!(registry.lookup_param_type("AllergyIntolerance", "clinical-status"), Some(SearchParamType::Token));
        assert_eq!(registry.lookup_param_type("AllergyIntolerance", "status"), None);
        // US Core's own, where R4 has none.
        assert_eq!(registry.lookup_param_type("Patient", "race"), Some(SearchParamType::Token));
        assert_eq!(registry.lookup_param_type("Goal", "description"), Some(SearchParamType::Token));
    }

    #[test]
    fn test_patient_name_param_registered() {
        let registry = SearchParamRegistry::new();
        assert_eq!(
            registry.lookup_param_type("Patient", "name"),
            Some(SearchParamType::String)
        );
        // Existing family/given still work
        assert_eq!(
            registry.lookup_param_type("Patient", "family"),
            Some(SearchParamType::String)
        );
        assert_eq!(
            registry.lookup_param_type("Patient", "given"),
            Some(SearchParamType::String)
        );
    }

    #[test]
    fn test_practitioner_name_param_registered() {
        let registry = SearchParamRegistry::new();
        assert_eq!(
            registry.lookup_param_type("Practitioner", "name"),
            Some(SearchParamType::String)
        );
    }

    #[test]
    fn test_observation_category_search_param() {
        let registry = SearchParamRegistry::new();
        assert_eq!(
            registry.lookup_param_type("Observation", "category"),
            Some(SearchParamType::Token)
        );
    }

    #[test]
    fn test_service_request_definitions() {
        let registry = SearchParamRegistry::new();
        let defs = registry.get_definitions("ServiceRequest");
        assert!(defs.iter().any(|d| d.name == "status"));
        assert!(defs.iter().any(|d| d.name == "subject"));
        assert!(defs.iter().any(|d| d.name == "code"));
        assert!(defs.iter().any(|d| d.name == "requisition"));
        assert!(defs.iter().any(|d| d.name == "priority"));
        assert!(defs.iter().any(|d| d.name == "encounter"));
        assert!(defs.iter().any(|d| d.name == "based-on"));
        assert_eq!(
            registry.lookup_param_type("ServiceRequest", "based-on"),
            Some(SearchParamType::Reference)
        );
        // patient alias on subject
        assert_eq!(
            registry.lookup_param_type("ServiceRequest", "patient"),
            Some(SearchParamType::Reference)
        );
    }

    #[test]
    fn test_specimen_definitions() {
        let registry = SearchParamRegistry::new();
        let defs = registry.get_definitions("Specimen");
        assert!(defs.iter().any(|d| d.name == "status"));
        assert!(defs.iter().any(|d| d.name == "subject"));
        assert!(defs.iter().any(|d| d.name == "type"));
        assert_eq!(
            registry.lookup_param_type("Specimen", "patient"),
            Some(SearchParamType::Reference)
        );
    }

    #[test]
    fn test_standard_reference_params_registered_once() {
        let reg = SearchParamRegistry::new();
        for (rt, name) in [("Observation", "performer"), ("MedicationRequest", "medication"),
                           ("Patient", "general-practitioner"), ("Encounter", "participant")] {
            assert_eq!(reg.lookup_param_type(rt, name), Some(SearchParamType::Reference), "{rt}.{name}");
        }
        // Existing definitions are not duplicated (e.g. ServiceRequest.requester).
        let n = reg.get_definitions("ServiceRequest").iter().filter(|d| d.name == "requester").count();
        assert_eq!(n, 1);
    }

    #[test]
    fn test_fingerprint_changes_with_custom_params() {
        let a = SearchParamRegistry::new();
        let mut b = SearchParamRegistry::new();
        assert_eq!(a.fingerprint(), b.fingerprint());
        b.register_search_parameter(&serde_json::json!({
            "resourceType": "SearchParameter", "code": "x", "base": ["Patient"], "type": "token",
            "expression": "Patient.gender"
        })).unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
    }
}
