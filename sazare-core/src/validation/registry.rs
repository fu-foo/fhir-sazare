use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// What happens when a resource fails its *default* profile (one applied
/// because the resource declares no `meta.profile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultProfileMode {
    /// Reject, exactly as if the resource had declared the profile.
    Enforce,
    /// Accept; report the violations as warnings (`$validate`, server log).
    Warn,
}

/// Registry for FHIR profiles (StructureDefinitions)
#[derive(Debug, Clone)]
pub struct ProfileRegistry {
    profiles: HashMap<String, Value>,
    /// resource type → (default profile url, mode)
    defaults: HashMap<String, (String, DefaultProfileMode)>,
}

impl ProfileRegistry {
    pub fn new() -> Self {
        Self {
            profiles: HashMap::new(),
            defaults: HashMap::new(),
        }
    }

    /// Validate resources of `resource_type` that declare no `meta.profile`
    /// against `profile_url`. The profile must be loaded and constrain that
    /// resource type.
    pub fn set_default_profile(
        &mut self,
        resource_type: &str,
        profile_url: &str,
        mode: DefaultProfileMode,
    ) -> Result<(), String> {
        let profile = self
            .get_profile(profile_url)
            .ok_or_else(|| format!("default profile for {resource_type}: '{profile_url}' is not loaded"))?;
        let ty = profile.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if ty != resource_type {
            return Err(format!(
                "default profile for {resource_type}: '{profile_url}' constrains {ty}, not {resource_type}"
            ));
        }
        self.defaults
            .insert(resource_type.to_string(), (profile_url.to_string(), mode));
        Ok(())
    }

    /// The default profile (and mode) for a resource type, if configured.
    pub fn default_profile(&self, resource_type: &str) -> Option<(&str, DefaultProfileMode)> {
        self.defaults
            .get(resource_type)
            .map(|(url, mode)| (url.as_str(), *mode))
    }

    /// Add a profile to the registry
    pub fn add_profile(&mut self, profile: Value) {
        if let Some(url) = profile.get("url").and_then(|v| v.as_str()) {
            self.profiles.insert(url.to_string(), profile);
        }
    }

    /// Get a profile by URL
    /// The profile a canonical names: `url` or `url|version`. A version is
    /// that profile's only when it is the one loaded (another version is not
    /// this profile: not found).
    pub fn get_profile(&self, url: &str) -> Option<&Value> {
        let (url, version) = match url.split_once('|') {
            Some((u, v)) => (u, Some(v)),
            None => (url, None),
        };
        let profile = self.profiles.get(url)?;
        match version {
            Some(v) if profile.get("version").and_then(|x| x.as_str()) != Some(v) => None,
            _ => Some(profile),
        }
    }

    /// Canonical URLs of every loaded profile constraining `resource_type`,
    /// sorted. Used to advertise `supportedProfile` in the CapabilityStatement
    /// directly from what is loaded, so it can't drift from reality.
    pub fn supported_profile_urls(&self, resource_type: &str) -> Vec<String> {
        let mut urls: Vec<String> = self
            .profiles
            .values()
            .filter(|p| p.get("type").and_then(|t| t.as_str()) == Some(resource_type))
            .filter_map(|p| p.get("url").and_then(|u| u.as_str()).map(String::from))
            .collect();
        urls.sort();
        urls
    }

    /// Load multiple profiles
    pub fn load_profiles(&mut self, profiles: Vec<Value>) {
        for profile in profiles {
            self.add_profile(profile);
        }
    }
}

impl Default for ProfileRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Registry for FHIR terminologies (ValueSets and CodeSystems)
#[derive(Debug, Clone)]
pub struct TerminologyRegistry {
    /// ValueSet url → its enumerated codes (only fully resolved sets; codes
    /// of whole included systems live in `code_systems`).
    value_sets: HashMap<String, HashSet<String>>,
    /// ValueSet url → code systems it includes *whole* (`include.system` with
    /// no concept list or filter).
    whole_systems: HashMap<String, Vec<String>>,
    /// CodeSystem url → its codes (only `content: complete` systems).
    code_systems: HashMap<String, HashSet<String>>,
    /// ValueSet url → its enumerated codings, system and code (the codes of
    /// `value_sets` with their systems).
    codings: HashMap<String, HashSet<(String, String)>>,
    /// ValueSet url → the code systems it draws on without listing their
    /// codes (a filter on LOINC), for a value set whose codes can't all be
    /// listed: a coding of such a system is taken by its system; one of a
    /// system it lists, by its code (`codings`); one of any other, refused.
    systems: HashMap<String, Vec<String>>,
}

/// Counts from [`TerminologyRegistry::load_resources`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TerminologyLoadSummary {
    pub code_systems: usize,
    pub value_sets: usize,
    /// ValueSets that couldn't be fully resolved (filters, references to
    /// other value sets or to code systems not loaded) — not registered, so
    /// their bindings stay unchecked rather than checked against a partial list.
    pub value_sets_skipped: usize,
}

#[derive(Debug, Clone)]
pub struct ValueSet {
    pub url: String,
    pub codes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CodeSystem {
    pub url: String,
    pub codes: Vec<String>,
}

/// Just the parts of a CodeSystem / ValueSet that validation uses. Parsing
/// into this (instead of a full `Value`) skips designations, properties and
/// narrative, so a 23 MB CodeSystem doesn't balloon into hundreds of MB.
#[derive(serde::Deserialize)]
struct LeanTerm {
    #[serde(rename = "resourceType")]
    resource_type: String,
    url: Option<String>,
    content: Option<String>,
    #[serde(default)]
    concept: Vec<LeanConcept>,
    compose: Option<Value>,
    expansion: Option<Value>,
}

#[derive(serde::Deserialize)]
struct LeanConcept {
    code: Option<String>,
    #[serde(default)]
    concept: Vec<LeanConcept>,
}

/// Streaming terminology load: CodeSystems are registered as they arrive;
/// ValueSets (small) are held until every CodeSystem is in, since a ValueSet
/// may include a whole system that comes later.
#[derive(Default)]
pub struct TerminologyLoader {
    value_sets: Vec<Value>,
    summary: TerminologyLoadSummary,
}

impl TerminologyLoader {
    /// Add one resource given as JSON text. Non-terminology resources and
    /// unparseable files are ignored.
    pub fn add_json(&mut self, registry: &mut TerminologyRegistry, json: &str) {
        let Ok(term) = serde_json::from_str::<LeanTerm>(json) else {
            return;
        };
        match term.resource_type.as_str() {
            "CodeSystem" => {
                if term.content.as_deref() != Some("complete") {
                    return;
                }
                let Some(url) = term.url else { return };
                let mut codes = HashSet::new();
                fn walk(concepts: Vec<LeanConcept>, out: &mut HashSet<String>) {
                    for c in concepts {
                        if let Some(code) = c.code {
                            out.insert(code);
                        }
                        walk(c.concept, out);
                    }
                }
                walk(term.concept, &mut codes);
                if !codes.is_empty() {
                    registry.code_systems.insert(url, codes);
                    self.summary.code_systems += 1;
                }
            }
            "ValueSet" => {
                let mut vs = serde_json::Map::new();
                if let Some(url) = term.url {
                    vs.insert("url".into(), Value::String(url));
                }
                if let Some(c) = term.compose {
                    vs.insert("compose".into(), c);
                }
                if let Some(e) = term.expansion {
                    vs.insert("expansion".into(), e);
                }
                self.value_sets.push(Value::Object(vs));
            }
            _ => {}
        }
    }

    /// Add one already-parsed resource.
    pub fn add(&mut self, registry: &mut TerminologyRegistry, resource: &Value) {
        match resource.get("resourceType").and_then(|v| v.as_str()) {
            Some("CodeSystem") => {
                if registry.load_code_system(resource) {
                    self.summary.code_systems += 1;
                }
            }
            Some("ValueSet") => self.value_sets.push(resource.clone()),
            _ => {}
        }
    }

    pub fn finish(mut self, registry: &mut TerminologyRegistry) -> TerminologyLoadSummary {
        for vs in &self.value_sets {
            if registry.load_value_set(vs) {
                self.summary.value_sets += 1;
            } else {
                self.summary.value_sets_skipped += 1;
            }
        }
        self.summary
    }
}

impl TerminologyRegistry {
    /// R4's own value sets and code systems (`structure/r4-bindings.tsv`,
    /// generated from the definitions): a profile binding one of them is
    /// checked, and an IG's value set may include one of the systems whole.
    pub fn new() -> Self {
        let mut registry = Self {
            value_sets: HashMap::new(),
            whole_systems: HashMap::new(),
            code_systems: HashMap::new(),
            codings: HashMap::new(),
            systems: HashMap::new(),
        };
        let r4 = &*super::structure::R4_TERMINOLOGY;
        for (url, systems) in &r4.value_sets {
            let codes = systems.iter().flat_map(|(_, c)| c.iter().map(|c| c.to_string())).collect();
            registry.value_sets.insert(url.to_string(), codes);
            let pairs = systems.iter().flat_map(|(s, c)| c.iter().map(|c| (s.to_string(), c.to_string()))).collect();
            registry.codings.insert(url.to_string(), pairs);
        }
        for (url, codes) in &r4.code_systems {
            registry.code_systems.insert(url.to_string(), codes.iter().map(|c| c.to_string()).collect());
        }
        // The value sets the built-in US Core profiles bind `required`, and
        // the US Core code systems they include whole (profiles/generate.py).
        let bundle: Value = serde_json::from_str(include_str!("../../profiles/us-core-terminology.json"))
            .expect("the embedded US Core terminology");
        let resources: Vec<Value> = bundle["entry"].as_array().into_iter().flatten().map(|e| e["resource"].clone()).collect();
        registry.load_resources(&resources);
        registry
    }

    /// True if a ValueSet with this URL is known (enumerated) in the registry.
    pub fn has_value_set(&self, url: &str) -> bool {
        self.value_sets.contains_key(url)
    }

    /// Load enumerated codes from a FHIR `ValueSet` resource (JSON). Only
    /// ValueSets whose codes are fully known (enumerated concepts, whole code
    /// systems already loaded, or an expansion) are registered.
    pub fn load_value_set_resource(&mut self, json: &str) {
        if let Ok(vs) = serde_json::from_str::<Value>(json) {
            self.load_value_set(&vs);
        }
    }

    /// Load an IG's terminology: `CodeSystem`s first (so ValueSets can include
    /// them whole), then `ValueSet`s. Other resource types are ignored.
    pub fn load_resources(&mut self, resources: &[Value]) -> TerminologyLoadSummary {
        let mut loader = TerminologyLoader::default();
        for r in resources {
            loader.add(self, r);
        }
        loader.finish(self)
    }

    /// Register a `content: complete` CodeSystem with at least one concept
    /// (nested concepts included). Returns whether it was registered.
    pub fn load_code_system(&mut self, cs: &Value) -> bool {
        let Some(url) = cs.get("url").and_then(|v| v.as_str()) else {
            return false;
        };
        if cs.get("content").and_then(|v| v.as_str()) != Some("complete") {
            return false;
        }
        let mut codes = HashSet::new();
        fn walk(concepts: Option<&Value>, out: &mut HashSet<String>) {
            for c in concepts.and_then(|v| v.as_array()).into_iter().flatten() {
                if let Some(code) = c.get("code").and_then(|v| v.as_str()) {
                    out.insert(code.to_string());
                }
                walk(c.get("concept"), out);
            }
        }
        walk(cs.get("concept"), &mut codes);
        if codes.is_empty() {
            return false;
        }
        self.code_systems.insert(url.to_string(), codes);
        true
    }

    /// Resolve and register a ValueSet. All-or-nothing: if any `include`
    /// can't be resolved (filter, nested value set, unknown or incomplete code
    /// system) or there is an `exclude`, nothing is registered — a partial
    /// code list would reject valid codes.
    pub fn load_value_set(&mut self, vs: &Value) -> bool {
        let Some(url) = vs.get("url").and_then(|v| v.as_str()) else {
            return false;
        };
        let mut codes: HashSet<String> = HashSet::new();
        let mut pairs: HashSet<(String, String)> = HashSet::new();
        let mut whole: Vec<String> = Vec::new();

        if let Some(compose) = vs.get("compose") {
            // What it draws on, even where its codes can't all be listed
            // (every include names its system, none includes another value
            // set): each include on its own — the codes it lists, or, by a
            // filter or whole, its system.
            let includes: Vec<&Value> = compose.get("include").and_then(|v| v.as_array()).into_iter().flatten().collect();
            if compose.get("exclude").is_none()
                && includes.iter().all(|i| i.get("valueSet").is_none() && i.get("system").is_some())
            {
                let mut open: Vec<String> = Vec::new();
                let mut listed: HashSet<(String, String)> = HashSet::new();
                for inc in &includes {
                    let system = inc["system"].as_str().unwrap_or_default().to_string();
                    match inc.get("concept").and_then(|v| v.as_array()) {
                        Some(concepts) if inc.get("filter").is_none() => listed.extend(
                            concepts.iter().filter_map(|c| c.get("code").and_then(|v| v.as_str())).map(|c| (system.clone(), c.to_string())),
                        ),
                        _ if !open.contains(&system) => open.push(system),
                        _ => {}
                    }
                }
                self.systems.insert(url.to_string(), open);
                self.codings.insert(url.to_string(), listed);
            }
            if compose.get("exclude").is_some() {
                return false;
            }
            for inc in includes {
                if inc.get("filter").is_some() || inc.get("valueSet").is_some() {
                    return false;
                }
                let Some(system) = inc.get("system").and_then(|v| v.as_str()) else { return false };
                if let Some(concepts) = inc.get("concept").and_then(|v| v.as_array()) {
                    for code in concepts.iter().filter_map(|c| c.get("code").and_then(|v| v.as_str())) {
                        codes.insert(code.to_string());
                        pairs.insert((system.to_string(), code.to_string()));
                    }
                } else {
                    // Referenced, not copied: membership is checked against
                    // the code system itself.
                    if !self.code_systems.contains_key(system) {
                        return false;
                    }
                    whole.push(system.to_string());
                }
            }
        } else {
            fn walk(contains: Option<&Value>, codes: &mut HashSet<String>, pairs: &mut HashSet<(String, String)>) {
                for c in contains.and_then(|v| v.as_array()).into_iter().flatten() {
                    if let Some(code) = c.get("code").and_then(|v| v.as_str()) {
                        codes.insert(code.to_string());
                        if let Some(system) = c.get("system").and_then(|v| v.as_str()) {
                            pairs.insert((system.to_string(), code.to_string()));
                        }
                    }
                    walk(c.get("contains"), codes, pairs);
                }
            }
            walk(vs.get("expansion").and_then(|e| e.get("contains")), &mut codes, &mut pairs);
        }

        if codes.is_empty() && whole.is_empty() {
            return false;
        }
        self.codings.insert(url.to_string(), pairs);
        self.value_sets.insert(url.to_string(), codes);
        if !whole.is_empty() {
            self.whole_systems.insert(url.to_string(), whole);
        }
        true
    }

    pub fn add_value_set(&mut self, value_set: ValueSet) {
        self.value_sets
            .insert(value_set.url, value_set.codes.into_iter().collect());
    }

    pub fn add_code_system(&mut self, code_system: CodeSystem) {
        self.code_systems
            .insert(code_system.url, code_system.codes.into_iter().collect());
    }

    /// True if the ValueSet includes the whole of `system` — so any code
    /// claiming that system must be one of the system's codes.
    pub fn value_set_includes_whole_system(&self, value_set_url: &str, system: &str) -> bool {
        self.whole_systems
            .get(value_set_url)
            .is_some_and(|systems| systems.iter().any(|s| s == system))
    }

    /// Whether a loaded, complete CodeSystem contains `code`; `None` if the
    /// system isn't loaded.
    pub fn code_system_contains(&self, system: &str, code: &str) -> Option<bool> {
        self.code_systems.get(system).map(|codes| codes.contains(code))
    }

    /// Whether a coding (its system and code) is in a value set bound
    /// `required`: `None` when nothing is known of the value set. Its codes
    /// listed: the pair must be one of them; some taken by a filter (LOINC by
    /// scale): the pair listed, or the system one taken by a filter
    /// on LOINC): the system must be one of them.
    pub fn coding_in_value_set(&self, value_set_url: &str, system: Option<&str>, code: Option<&str>) -> Option<bool> {
        if self.value_sets.contains_key(value_set_url) {
            let Some(pairs) = self.codings.get(value_set_url) else {
                // Added by code alone (add_value_set): by code alone.
                return Some(code.is_some_and(|c| self.validate_code(value_set_url, c)));
            };
            let (Some(system), Some(code)) = (system, code) else { return Some(false) };
            let listed = pairs.contains(&(system.to_string(), code.to_string()));
            let whole = self.value_set_includes_whole_system(value_set_url, system)
                && self.code_systems.get(system).is_some_and(|c| c.contains(code));
            return Some(listed || whole);
        }
        let open = self.systems.get(value_set_url)?;
        let (Some(system), Some(code)) = (system, code) else { return Some(false) };
        let listed = self.codings.get(value_set_url).is_some_and(|p| p.contains(&(system.to_string(), code.to_string())));
        Some(listed || open.iter().any(|s| s == system))
    }

    /// Whether anything is known of a value set: its codes, or its systems.
    pub fn knows_value_set(&self, url: &str) -> bool {
        self.value_sets.contains_key(url) || self.systems.contains_key(url)
    }

    /// Validate a code against a ValueSet
    pub fn validate_code(&self, value_set_url: &str, code: &str) -> bool {
        match self.value_sets.get(value_set_url) {
            Some(codes) => {
                codes.contains(code)
                    || self.whole_systems.get(value_set_url).is_some_and(|systems| {
                        systems
                            .iter()
                            .any(|s| self.code_systems.get(s).is_some_and(|c| c.contains(code)))
                    })
            }
            // If ValueSet is not known, allow the code
            None => true,
        }
    }

    /// Validate a CodeableConcept against a ValueSet
    pub fn validate_codeable_concept(&self, value_set_url: &str, concept: &Value) -> bool {
        if let Some(codings) = concept.get("coding").and_then(|v| v.as_array()) {
            for coding in codings {
                if let Some(code) = coding.get("code").and_then(|v| v.as_str())
                    && self.validate_code(value_set_url, code)
                {
                    return true;
                }
            }
            false
        } else {
            // No coding, check if text is present
            concept.get("text").is_some()
        }
    }
}

impl Default for TerminologyRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_profile_registry() {
        let mut registry = ProfileRegistry::new();

        let profile = json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/TestProfile",
            "name": "TestProfile"
        });

        registry.add_profile(profile.clone());

        assert!(registry
            .get_profile("http://example.com/StructureDefinition/TestProfile")
            .is_some());
    }

    #[test]
    fn test_terminology_registry_gender() {
        let registry = TerminologyRegistry::new();

        assert!(registry.validate_code(
            "http://hl7.org/fhir/ValueSet/administrative-gender",
            "male"
        ));
        assert!(registry.validate_code(
            "http://hl7.org/fhir/ValueSet/administrative-gender",
            "female"
        ));
        assert!(!registry.validate_code(
            "http://hl7.org/fhir/ValueSet/administrative-gender",
            "invalid"
        ));
    }

    #[test]
    fn test_validate_codeable_concept() {
        let registry = TerminologyRegistry::new();

        let concept = json!({
            "coding": [{
                "system": "http://hl7.org/fhir/administrative-gender",
                "code": "male"
            }]
        });

        assert!(registry.validate_codeable_concept(
            "http://hl7.org/fhir/ValueSet/administrative-gender",
            &concept
        ));
    }

    fn ig_terms() -> TerminologyRegistry {
        let mut reg = TerminologyRegistry::new();
        let mut loader = TerminologyLoader::default();
        let resources = [
            // ValueSet before its CodeSystem: the loader must still resolve it.
            json!({"resourceType": "ValueSet", "url": "http://x/vs/whole",
                   "compose": {"include": [{"system": "http://x/cs/a"}]}}),
            json!({"resourceType": "CodeSystem", "url": "http://x/cs/a", "content": "complete",
                   "concept": [{"code": "a1", "concept": [{"code": "a1.1"}]}, {"code": "a2"}]}),
            json!({"resourceType": "CodeSystem", "url": "http://x/cs/frag", "content": "fragment",
                   "concept": [{"code": "f1"}]}),
            json!({"resourceType": "CodeSystem", "url": "http://x/cs/empty", "content": "complete"}),
            json!({"resourceType": "ValueSet", "url": "http://x/vs/enum",
                   "compose": {"include": [{"system": "http://x/any", "concept": [{"code": "e1"}]}]}}),
            json!({"resourceType": "ValueSet", "url": "http://x/vs/filter",
                   "compose": {"include": [{"system": "http://x/cs/a", "filter": [{"property": "concept", "op": "is-a", "value": "a1"}]}]}}),
            json!({"resourceType": "ValueSet", "url": "http://x/vs/frag",
                   "compose": {"include": [{"system": "http://x/cs/frag"}]}}),
            json!({"resourceType": "ValueSet", "url": "http://x/vs/empty",
                   "compose": {"include": [{"system": "http://x/cs/empty"}]}}),
            json!({"resourceType": "ValueSet", "url": "http://x/vs/excl",
                   "compose": {"include": [{"system": "http://x/cs/a"}],
                               "exclude": [{"system": "http://x/cs/a", "concept": [{"code": "a2"}]}]}}),
        ];
        for r in &resources {
            loader.add_json(&mut reg, &r.to_string());
        }
        let summary = loader.finish(&mut reg);
        assert_eq!(summary.code_systems, 1, "only the complete, non-empty system");
        assert_eq!(summary.value_sets, 2, "whole + enum");
        assert_eq!(summary.value_sets_skipped, 4, "filter, fragment, empty, exclude");
        reg
    }

    #[test]
    fn test_ig_terminology_resolves_only_complete_value_sets() {
        let reg = ig_terms();
        // Whole-system include: nested concepts count, others don't.
        assert!(reg.validate_code("http://x/vs/whole", "a1.1"));
        assert!(!reg.validate_code("http://x/vs/whole", "zz"));
        assert!(reg.value_set_includes_whole_system("http://x/vs/whole", "http://x/cs/a"));
        assert!(reg.validate_code("http://x/vs/enum", "e1"));
        assert!(!reg.value_set_includes_whole_system("http://x/vs/enum", "http://x/any"));
        // Unresolvable value sets aren't registered, so they never reject.
        for vs in ["http://x/vs/filter", "http://x/vs/frag", "http://x/vs/empty", "http://x/vs/excl"] {
            assert!(!reg.has_value_set(vs), "{vs}");
            assert!(reg.validate_code(vs, "anything"));
        }
        assert_eq!(reg.code_system_contains("http://x/cs/a", "a2"), Some(true));
        assert_eq!(reg.code_system_contains("http://x/cs/a", "zz"), Some(false));
        assert_eq!(reg.code_system_contains("http://x/cs/frag", "f1"), None);
    }
}
