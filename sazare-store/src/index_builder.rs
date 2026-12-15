use sazare_core::search_param_registry::{ExtractionMode, SearchParamDef, SearchParamRegistry};
use serde_json::Value;

/// Extract search indices from a FHIR resource
pub struct IndexBuilder;

/// A Quantity (or Age, Duration, Distance, Count, SimpleQuantity) or Money
/// as an index row: `"<number>␟<code>␟<unit>"` (U+001F between; the number's JSON text, so
/// its precision survives) and the system. Money's currency is its code, in
/// the ISO 4217 system. `None` without a numeric value.
pub fn quantity_row(node: &Value) -> Option<(String, Option<String>)> {
    let value = node.get("value").filter(|v| v.is_number())?;
    if let Some(currency) = node.get("currency").and_then(Value::as_str) {
        return Some((format!("{value}{QUANTITY_SEP}{currency}{QUANTITY_SEP}{currency}"), Some("urn:iso:std:iso:4217".to_string())));
    }
    let text = |k: &str| node.get(k).and_then(Value::as_str).unwrap_or("");
    let system = node.get("system").and_then(Value::as_str).map(str::to_string);
    Some((format!("{value}{QUANTITY_SEP}{}{QUANTITY_SEP}{}", text("code"), text("unit")), system))
}

/// Between the parts of a quantity index row: a control character no code or
/// unit contains (a `|` could be part of a local code).
pub const QUANTITY_SEP: char = '\u{1F}';

/// Bump when the way resources are turned into index rows changes (not just
/// the parameter set), so existing indexes are rebuilt on upgrade.
/// 3: index v2 (integer keys, a table per value kind). 4: `_compartment`, quantities.
/// 5: strings folded for accents as well as case. 6: a date parameter takes
/// only date types of a choice, a Timing by its outer limits, a Period's
/// missing start as open. 7: dates as written too (`v_wdate`), zones dropped.
/// 8: a fraction spans its last digit, an instant is a point. 9: strings
/// case-folded, punctuation and extra whitespace out. 10: a `code` with the
/// system of its required value set. 11: `_compartment` for every type of
/// R4's Patient compartment ([`COMPARTMENT_SINCE_11`]).
pub const INDEX_FORMAT: u32 = 11;

/// The types whose patient compartments (`_compartment`) an index holds
/// only from format 11: the six that were outside sazare's compartment, and
/// SupplyRequest, whose element changed. An index of an older format,
/// serving while its replacement is built, can't narrow a search of these
/// to a patient (`SearchIndex::has_compartments`).
pub const COMPARTMENT_SINCE_11: [&str; 7] = ["Appointment", "AppointmentResponse", "AuditEvent", "ClaimResponse", "Group", "Schedule", "SupplyRequest"];

/// The index parameter holding a resource's patient compartments
/// (`Patient/<id>`); not a search parameter clients can use.
pub const COMPARTMENT_PARAM: &str = "_compartment";

impl IndexBuilder {
    /// Extract all searchable indices from a resource using a registry.
    /// Returns Vec<(param_name, param_type, value, system)>
    pub fn extract_indices_with_registry(
        registry: &SearchParamRegistry,
        resource_type: &str,
        resource: &Value,
    ) -> Vec<(String, String, String, Option<String>)> {
        let mut indices = Vec::new();
        let defs = registry.get_definitions(resource_type);
        for def in defs {
            Self::extract_by_definition(resource, def, &mut indices);
        }
        // The patient compartments the resource is in, for patient-scoped
        // searches (`CompartmentDef::patients_of`, the same test the access
        // check applies). Ids with a `/` (`Patient/1/_history/2`) are no
        // patient's id.
        static COMPARTMENT: std::sync::LazyLock<sazare_core::CompartmentDef> =
            std::sync::LazyLock::new(sazare_core::CompartmentDef::patient_compartment);
        for id in COMPARTMENT.patients_of(resource_type, resource) {
            if !id.is_empty() && !id.contains('/') {
                indices.push((COMPARTMENT_PARAM.to_string(), "reference".to_string(), format!("Patient/{id}"), None));
            }
        }
        indices
    }

    /// The index rows of one parameter (by name or alias) of a resource:
    /// only its definitions are evaluated.
    pub fn extract_param(
        registry: &SearchParamRegistry,
        resource_type: &str,
        resource: &Value,
        name: &str,
    ) -> Vec<(String, String, String, Option<String>)> {
        let mut indices = Vec::new();
        for def in registry.get_definitions(resource_type) {
            if def.name == name || def.aliases.iter().any(|a| a == name) {
                Self::extract_by_definition(resource, def, &mut indices);
            }
        }
        indices.retain(|(n, _, _, _)| n == name);
        indices
    }

    /// Extract all searchable indices using a default registry (backward compatible).
    /// Returns Vec<(param_name, param_type, value, system)>
    pub fn extract_indices(
        resource_type: &str,
        resource: &Value,
    ) -> Vec<(String, String, String, Option<String>)> {
        static DEFAULT_REGISTRY: std::sync::LazyLock<SearchParamRegistry> =
            std::sync::LazyLock::new(SearchParamRegistry::new);
        Self::extract_indices_with_registry(&DEFAULT_REGISTRY, resource_type, resource)
    }

    /// Extract indices according to a single SearchParamDef
    fn extract_by_definition(
        resource: &Value,
        def: &SearchParamDef,
        indices: &mut Vec<(String, String, String, Option<String>)>,
    ) {
        let param_type_str = match def.param_type {
            sazare_core::SearchParamType::Token => "token",
            sazare_core::SearchParamType::String => "string",
            sazare_core::SearchParamType::Date => "date",
            sazare_core::SearchParamType::Reference => "reference",
            sazare_core::SearchParamType::Number => "number",
            sazare_core::SearchParamType::Quantity => "quantity",
        };

        match &def.extraction {
            ExtractionMode::Simple => {
                let from = indices.len();
                Self::extract_simple(resource, &def.path, &def.name, param_type_str, &def.aliases, indices);
                if def.param_type == sazare_core::SearchParamType::Date {
                    // `_lastUpdated` (meta.lastUpdated, an instant): a point.
                    let resource_type = resource.get("resourceType").and_then(Value::as_str).unwrap_or("");
                    let keys: Vec<&str> = def.path.iter().map(String::as_str).collect();
                    for row in &mut indices[from..] {
                        row.2 = date_value(resource_type, &keys, &row.2);
                    }
                }
            }
            ExtractionMode::UriArray => {
                Self::extract_uri_array(resource, &def.path, &def.name, param_type_str, indices);
            }
            ExtractionMode::CodingArray => {
                Self::extract_coding_array(resource, &def.path, &def.name, param_type_str, indices);
            }
            ExtractionMode::FhirPath(expr) => {
                Self::extract_fhirpath(resource, expr, def, param_type_str, indices);
            }
            ExtractionMode::Deceased => {
                let deceased = resource.get("deceasedBoolean").and_then(Value::as_bool) == Some(true)
                    || resource.get("deceasedDateTime").and_then(Value::as_str).is_some();
                indices.push((def.name.clone(), param_type_str.to_string(), deceased.to_string(), None));
            }
        }
    }

    /// Evaluate a FHIRPath expression and index its result nodes according to
    /// the parameter's type — the runtime counterpart of the hardcoded
    /// extractors above, used by search params loaded from `searchparameters/`.
    ///
    /// Result nodes are shaped per FHIR's search-type rules, matching what the
    /// hardcoded extractors store for the same datatypes:
    /// - string: a primitive, or every text part of a HumanName / Address
    /// - date: a primitive date/dateTime/instant, or a Period as `start/end`
    /// - reference: the reference string plus its bare id
    /// - token: CodeableConcept / Coding / Identifier / ContactPoint, or a
    ///   code / boolean primitive
    fn extract_fhirpath(
        resource: &Value,
        expr: &sazare_core::fhirpath::Expr,
        def: &SearchParamDef,
        param_type: &str,
        indices: &mut Vec<(String, String, String, Option<String>)>,
    ) {
        use sazare_core::SearchParamType;
        let name = &def.name;
        // Rows for every shape except token objects, which push_token_node
        // writes straight into `indices`.
        let mut rows: Vec<(String, Option<String>)> = Vec::new();
        let mut push = |value: String, system: Option<String>| rows.push((value, system));
        // The datatypes a date parameter covers (search.html, "date"): a
        // choice named without its type is taken only in these.
        const DATE_TYPES: &[&str] = &["Date", "DateTime", "Instant", "Period", "Timing"];
        let types = (def.param_type == SearchParamType::Date).then_some(DATE_TYPES);
        let resource_type = resource.get("resourceType").and_then(Value::as_str).unwrap_or("");
        for (node, keys) in sazare_core::fhirpath::evaluate_keyed(expr, resource, types) {
            match def.param_type {
                SearchParamType::String => {
                    let mut parts = Vec::new();
                    string_parts(node, &mut parts);
                    for s in parts {
                        push(s.to_string(), None);
                    }
                }
                SearchParamType::Date => {
                    if let Some(s) = node.as_str() {
                        push(date_value(resource_type, &keys, s), None);
                    } else if let Some(range) = timing_limits(node) {
                        push(range, None);
                    } else if node.is_object() {
                        // Period → "start/end" (either side may be open).
                        let start = node.get("start").and_then(|v| v.as_str());
                        let end = node.get("end").and_then(|v| v.as_str());
                        if start.is_some() || end.is_some() {
                            push(format!("{}/{}", start.unwrap_or(""), end.unwrap_or("")), None);
                        }
                    }
                }
                SearchParamType::Reference => {
                    // An embedded resource (`Bundle.entry[0].resource`) is
                    // referenced by its type and id.
                    let embedded = match (node.get("resourceType").and_then(Value::as_str), node.get("id").and_then(Value::as_str)) {
                        (Some(t), Some(id)) => Some(format!("{t}/{id}")),
                        _ => None,
                    };
                    let r = node
                        .get("reference")
                        .and_then(|v| v.as_str())
                        .or_else(|| node.as_str())
                        .or(embedded.as_deref());
                    if let Some(r) = r {
                        push(r.to_string(), None);
                        // Bare id too (ignoring /_history/..), so `?param=123`
                        // matches "Patient/123" as with built-in references.
                        let trimmed = r.split("/_history/").next().unwrap_or(r);
                        let bare = trimmed.rsplit('/').next().unwrap_or("");
                        if !bare.is_empty() && bare != r {
                            push(bare.to_string(), None);
                        }
                    }
                }
                SearchParamType::Token => {
                    if let Some(b) = node.as_bool() {
                        push(b.to_string(), None);
                    } else if let Some(system) =
                        node.as_str().and_then(|c| sazare_core::validation::structure::implicit_system(resource_type, &keys, c))
                    {
                        // A `code` has the system of its required value set
                        // (search.html, token: "the system is defined in the
                        // value set"): `status=http://hl7.org/fhir/account-status|active`
                        // finds it, `status=|active` doesn't.
                        push(node.as_str().unwrap_or_default().to_string(), Some(system.to_string()));
                    } else {
                        Self::push_token_node(node, name, param_type, indices);
                    }
                }
                SearchParamType::Number => {
                    // Keep the JSON text (e.g. "0.80") so precision survives.
                    if node.is_number() {
                        push(node.to_string(), None);
                    }
                }
                SearchParamType::Quantity => {
                    if let Some((value, system)) = quantity_row(node) {
                        push(value, system);
                    }
                }
            }
        }
        indices.extend(
            rows.into_iter()
                .map(|(v, sys)| (name.clone(), param_type.to_string(), v, sys)),
        );
    }

    /// Shape a FHIRPath result node into token index rows: CodeableConcept,
    /// Coding, Identifier, or a bare code string.
    fn push_token_node(
        node: &Value,
        name: &str,
        param_type: &str,
        indices: &mut Vec<(String, String, String, Option<String>)>,
    ) {
        if let Some(codings) = node.get("coding").and_then(|v| v.as_array()) {
            for c in codings {
                if let Some(code) = c.get("code").and_then(|v| v.as_str()) {
                    let system = c.get("system").and_then(|v| v.as_str()).map(str::to_string);
                    indices.push((name.to_string(), param_type.to_string(), code.to_string(), system));
                }
            }
        } else if let Some(code) = node.get("code").and_then(|v| v.as_str()) {
            let system = node.get("system").and_then(|v| v.as_str()).map(str::to_string);
            indices.push((name.to_string(), param_type.to_string(), code.to_string(), system));
        } else if let Some(value) = node.get("value").and_then(|v| v.as_str()) {
            let system = node.get("system").and_then(|v| v.as_str()).map(str::to_string);
            indices.push((name.to_string(), param_type.to_string(), value.to_string(), system));
        } else if let Some(s) = node.as_str() {
            indices.push((name.to_string(), param_type.to_string(), s.to_string(), None));
        }
    }

    /// CodingArray: navigate path to an array of Coding objects (e.g. meta.tag).
    fn extract_coding_array(
        resource: &Value,
        path: &[String],
        name: &str,
        param_type: &str,
        indices: &mut Vec<(String, String, String, Option<String>)>,
    ) {
        let mut current = resource;
        for segment in path {
            match current.get(segment.as_str()) {
                Some(v) => current = v,
                None => return,
            }
        }
        if let Some(arr) = current.as_array() {
            for coding in arr {
                if let Some(code) = coding.get("code").and_then(|v| v.as_str()) {
                    let system = coding.get("system").and_then(|v| v.as_str()).map(|s| s.to_string());
                    indices.push((name.to_string(), param_type.to_string(), code.to_string(), system));
                }
            }
        }
    }

    /// UriArray: navigate path to an array of scalar strings (e.g. meta.profile).
    fn extract_uri_array(
        resource: &Value,
        path: &[String],
        name: &str,
        param_type: &str,
        indices: &mut Vec<(String, String, String, Option<String>)>,
    ) {
        let mut current = resource;
        for segment in path {
            match current.get(segment.as_str()) {
                Some(v) => current = v,
                None => return,
            }
        }
        if let Some(arr) = current.as_array() {
            for v in arr {
                if let Some(s) = v.as_str() {
                    indices.push((name.to_string(), param_type.to_string(), s.to_string(), None));
                }
            }
        }
    }

    /// Simple: navigate path to a scalar value
    fn extract_simple(
        resource: &Value,
        path: &[String],
        name: &str,
        param_type: &str,
        aliases: &[String],
        indices: &mut Vec<(String, String, String, Option<String>)>,
    ) {
        let mut current = resource;
        for segment in path {
            match current.get(segment.as_str()) {
                Some(v) => current = v,
                None => return,
            }
        }
        if let Some(s) = current.as_str() {
            let value = s.to_string();
            indices.push((name.to_string(), param_type.to_string(), value.clone(), None));
            for alias in aliases {
                indices.push((alias.to_string(), param_type.to_string(), value.clone(), None));
            }
        }
    }

}

/// Text parts a string search parameter indexes for a FHIRPath result node:
/// the string itself, or each text component of a HumanName (family, given,
/// prefix, suffix, text) or Address (line, city, district, state, postalCode,
/// country, text). Other complex types contribute nothing.
/// Full text of a resource for `_text` / `_content`: the narrative as plain
/// text, and every string value (narrative markup replaced by its text).
pub fn resource_text(resource: &Value) -> crate::ResourceText {
    let narrative = resource
        .get("text")
        .and_then(|t| t.get("div"))
        .and_then(|d| d.as_str())
        .map(xhtml_to_text)
        .unwrap_or_default();
    let mut parts: Vec<&str> = Vec::new();
    fn walk<'a>(v: &'a Value, key: Option<&str>, parent: Option<&str>, out: &mut Vec<&'a str>) {
        match v {
            // The narrative is added once, as text, below; ids/urls/meta are
            // identifiers, not prose.
            Value::String(s) => {
                let skip = matches!(key, Some("div") if parent == Some("text"))
                    || matches!(key, Some("resourceType" | "id" | "url" | "reference" | "fullUrl"));
                if !skip && !s.is_empty() {
                    out.push(s);
                }
            }
            Value::Array(items) => items.iter().for_each(|i| walk(i, key, parent, out)),
            Value::Object(map) => {
                for (k, child) in map {
                    if k == "meta" {
                        continue;
                    }
                    walk(child, Some(k), key, out);
                }
            }
            _ => {}
        }
    }
    walk(resource, None, None, &mut parts);
    let mut content = parts.join("\n");
    if !narrative.is_empty() {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(&narrative);
    }
    crate::ResourceText { narrative, content }
}

/// XHTML narrative → plain text: tags dropped (block tags become line
/// breaks), common entities decoded, whitespace collapsed.
fn xhtml_to_text(div: &str) -> String {
    let mut out = String::with_capacity(div.len());
    let mut in_tag = false;
    for c in div.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let decoded = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn string_parts<'a>(node: &'a Value, out: &mut Vec<&'a str>) {
    const PARTS: &[&str] = &[
        "family", "given", "prefix", "suffix", "text",
        "line", "city", "district", "state", "postalCode", "country",
    ];
    match node {
        Value::String(s) => out.push(s),
        Value::Object(obj) => {
            for key in PARTS {
                match obj.get(*key) {
                    Some(Value::String(s)) => out.push(s),
                    Some(Value::Array(items)) => {
                        out.extend(items.iter().filter_map(|v| v.as_str()));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}


/// A date parameter's value as indexed: an instant ("an interval with an
/// effective width of 0", search.html) written to the microsecond, so its
/// range is a point; a date or dateTime as written. Which one an element is
/// comes from the R4 definitions, by the keys that reached it.
fn date_value(resource_type: &str, keys: &[&str], value: &str) -> String {
    let instant = sazare_core::validation::structure::element_type(resource_type, keys) == Some("instant");
    match instant.then(|| sazare_core::date::instant_as_point(value)).flatten() {
        Some(point) => point,
        None => value.to_string(),
    }
}

/// A Timing as a date: "only the outer limits matter" (search.html, "date"),
/// from the earliest of its events and its bounds' start to the latest of its
/// events and its bounds' end, as `start/end`. A bounds Period without a start
/// or end leaves that side open; with no bounds, the events alone. `None`:
/// not a Timing, or one with neither.
fn timing_limits(node: &Value) -> Option<String> {
    let events: Vec<&str> = node.get("event").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let bounds = node.get("repeat").and_then(|r| r.get("boundsPeriod"));
    if events.is_empty() && bounds.is_none() {
        return None;
    }
    let range = crate::sqlite_index::fhir_date_range;
    // (text, its range) for each side's candidates.
    let mut lows: Vec<(&str, (i64, i64))> = events.iter().filter_map(|e| Some((*e, range(e)?))).collect();
    let mut highs = lows.clone();
    let (mut open_lo, mut open_hi) = (false, false);
    if let Some(b) = bounds {
        match b.get("start").and_then(Value::as_str) {
            Some(s) => lows.extend(range(s).map(|r| (s, r))),
            None => open_lo = true,
        }
        match b.get("end").and_then(Value::as_str) {
            Some(e) => highs.extend(range(e).map(|r| (e, r))),
            None => open_hi = true,
        }
    }
    let l = if open_lo { "" } else { lows.iter().min_by_key(|(_, r)| r.0).map_or("", |(t, _)| *t) };
    let h = if open_hi { "" } else { highs.iter().max_by_key(|(_, r)| r.1).map_or("", |(t, _)| *t) };
    (!l.is_empty() || !h.is_empty()).then(|| format!("{l}/{h}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_custom_fhirpath_search_parameter() {
        // A runtime-loaded SearchParameter — here the kana-name search expressed
        // as FHIRPath, proving the loadable path can do what was hardcoded.
        let mut reg = SearchParamRegistry::new();
        let sp = json!({
            "resourceType": "SearchParameter",
            "code": "name-phonetic",
            "base": ["Patient"],
            "type": "string",
            "expression": "Patient.name.where(extension('http://hl7.org/fhir/StructureDefinition/iso21090-EN-representation').value.ofType(code)='SYL').text"
        });
        reg.register_search_parameter(&sp).unwrap();

        let patient = json!({
            "resourceType": "Patient",
            "name": [
                {"text": "Moreau Camille"},
                {"text": "ミホン ハジメ", "extension": [{
                    "url": "http://hl7.org/fhir/StructureDefinition/iso21090-EN-representation",
                    "valueCode": "SYL"
                }]}
            ]
        });
        let idx = IndexBuilder::extract_indices_with_registry(&reg, "Patient", &patient);
        // Only the SYL (kana) name is indexed under name-kana, not the plain one.
        let kana: Vec<&String> = idx
            .iter()
            .filter(|(n, t, _, _)| n == "name-phonetic" && t == "string")
            .map(|(_, _, v, _)| v)
            .collect();
        assert_eq!(kana, vec![&"ミホン ハジメ".to_lowercase()]);
    }

    /// Register one custom SearchParameter and return the `(value, system)`
    /// rows it produced for `resource`.
    fn custom_rows(
        code: &str,
        ty: &str,
        expression: &str,
        resource: &Value,
    ) -> Vec<(String, Option<String>)> {
        let mut reg = SearchParamRegistry::new();
        let rt = resource["resourceType"].as_str().unwrap();
        reg.register_search_parameter(&json!({
            "resourceType": "SearchParameter", "code": code, "base": [rt],
            "type": ty, "expression": expression
        }))
        .unwrap();
        let mut rows: Vec<(String, Option<String>)> =
            IndexBuilder::extract_indices_with_registry(&reg, rt, resource)
                .into_iter()
                .filter(|(n, _, _, _)| n == code)
                .map(|(_, _, v, s)| (v, s))
                .collect();
        rows.sort();
        rows
    }

    fn vals(rows: &[(String, Option<String>)]) -> Vec<&str> {
        rows.iter().map(|(v, _)| v.as_str()).collect()
    }

    #[test]
    fn test_fhirpath_string_on_humanname_and_address() {
        let p = json!({"resourceType": "Patient",
            "name": [{"family": "Moreau", "given": ["Camille", "C"], "text": "Moreau Camille"}],
            "address": [{"line": ["12 Main St"], "city": "Springfield", "postalCode": "62701"}]});
        assert_eq!(
            vals(&custom_rows("x-name", "string", "Patient.name", &p)),
            vec!["C", "Camille", "Moreau", "Moreau Camille"]
        );
        assert_eq!(
            vals(&custom_rows("x-addr", "string", "Patient.address", &p)),
            vec!["12 Main St", "62701", "Springfield"]
        );
    }

    #[test]
    fn test_fhirpath_date_on_period_and_choice() {
        let o = json!({"resourceType": "Observation",
            "effectivePeriod": {"start": "2024-01-01", "end": "2024-01-31"}});
        let expr = "(Observation.effective as dateTime) | (Observation.effective as Period)";
        assert_eq!(vals(&custom_rows("x-date", "date", expr, &o)), vec!["2024-01-01/2024-01-31"]);
        let o = json!({"resourceType": "Observation", "effectiveDateTime": "2024-02-03"});
        assert_eq!(vals(&custom_rows("x-date", "date", expr, &o)), vec!["2024-02-03"]);
        let open = json!({"resourceType": "Observation", "effectivePeriod": {"start": "2024-01-01"}});
        assert_eq!(vals(&custom_rows("x-date", "date", expr, &open)), vec!["2024-01-01/"]);
    }

    #[test]
    fn test_fhirpath_reference_indexes_bare_id() {
        let o = json!({"resourceType": "Observation",
            "subject": {"reference": "Patient/p1/_history/2"}});
        assert_eq!(
            vals(&custom_rows("x-subj", "reference", "Observation.subject", &o)),
            vec!["Patient/p1/_history/2", "p1"]
        );
    }

    #[test]
    fn test_fhirpath_token_on_boolean_and_contactpoint() {
        let p = json!({"resourceType": "Patient", "active": true,
            "telecom": [{"system": "phone", "value": "03-1234"}]});
        assert_eq!(vals(&custom_rows("x-active", "token", "Patient.active", &p)), vec!["true"]);
        assert_eq!(
            custom_rows("x-tel", "token", "Patient.telecom", &p),
            vec![("03-1234".to_string(), Some("phone".to_string()))]
        );
    }

    #[test]
    fn test_register_rejects_out_of_subset_expression() {
        let mut reg = SearchParamRegistry::new();
        let sp = json!({
            "resourceType": "SearchParameter",
            "code": "bad", "base": ["Patient"], "type": "reference",
            "expression": "Patient.link.other.where(resolve().active = 'true')"
        });
        assert!(reg.register_search_parameter(&sp).is_err());
    }

    #[test]
    fn test_extract_patient_indices() {
        let patient = json!({
            "resourceType": "Patient",
            "identifier": [{"system": "urn:oid:1.2.3", "value": "12345"}],
            "name": [{"family": "Smith", "given": ["John"]}],
            "birthDate": "1990-01-01",
            "gender": "male"
        });

        let indices = IndexBuilder::extract_indices("Patient", &patient);
        assert!(indices.len() >= 4);

        assert!(indices.iter().any(|(name, _, _, _)| name == "identifier"));
        assert!(indices.iter().any(|(name, _, _, _)| name == "family"));
        assert!(indices.iter().any(|(name, _, _, _)| name == "given"));
        assert!(indices.iter().any(|(name, _, _, _)| name == "birthdate"));
        assert!(indices.iter().any(|(name, _, _, _)| name == "gender"));

        // Check system is captured
        let id_idx = indices.iter().find(|(name, _, _, _)| name == "identifier").unwrap();
        assert_eq!(id_idx.3, Some("urn:oid:1.2.3".to_string()));
    }

    #[test]
    fn test_extract_patient_name_combined() {
        // US Core `name` indexes against every HumanName component
        let patient = json!({
            "resourceType": "Patient",
            "name": [{
                "family": "Smith",
                "given": ["Amy", "V."],
                "prefix": ["Mrs."]
            }]
        });

        let indices = IndexBuilder::extract_indices("Patient", &patient);

        // String values are indexed as written (search lower-cases them itself).
        assert!(indices.iter().any(|(n, _, v, _)| n == "name" && v == "Smith"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "name" && v == "Amy"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "name" && v == "V."));
        assert!(indices.iter().any(|(n, _, v, _)| n == "name" && v == "Mrs."));

        // Existing family/given index entries still present
        assert!(indices.iter().any(|(n, _, v, _)| n == "family" && v == "Smith"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "given" && v == "Amy"));
    }

    #[test]
    fn test_extract_service_request_based_on() {
        // A LabItem ServiceRequest pointing at its parent LabOrder via basedOn.
        let item = json!({
            "resourceType": "ServiceRequest",
            "status": "active",
            "intent": "order",
            "basedOn": [{"reference": "ServiceRequest/order-123"}]
        });

        let indices = IndexBuilder::extract_indices("ServiceRequest", &item);

        // Full reference and bare id are both indexed (powers _revinclude and
        // ?based-on=ServiceRequest/order-123 / ?based-on=order-123).
        assert!(indices
            .iter()
            .any(|(n, t, v, _)| n == "based-on" && t == "reference" && v == "ServiceRequest/order-123"));
        assert!(indices
            .iter()
            .any(|(n, _, v, _)| n == "based-on" && v == "order-123"));
    }

    #[test]
    fn test_extract_observation_indices() {
        let observation = json!({
            "resourceType": "Observation",
            "status": "final",
            "code": {"coding": [{"code": "8310-5"}]},
            "subject": {"reference": "Patient/123"}
        });

        let indices = IndexBuilder::extract_indices("Observation", &observation);
        assert!(indices.iter().any(|(name, _, _, _)| name == "status"));
        assert!(indices.iter().any(|(name, _, _, _)| name == "code"));
        assert!(indices.iter().any(|(name, _, _, _)| name == "subject"));
    }

    #[test]
    fn test_observation_subject_patient_alias() {
        let observation = json!({
            "resourceType": "Observation",
            "status": "final",
            "code": {"coding": [{"code": "8310-5"}]},
            "subject": {"reference": "Patient/123"}
        });

        let indices = IndexBuilder::extract_indices("Observation", &observation);
        assert!(indices.iter().any(|(name, _, _, _)| name == "patient"));
        let patient_idx = indices.iter().find(|(name, _, _, _)| name == "patient").unwrap();
        assert_eq!(patient_idx.2, "Patient/123");
    }

    #[test]
    fn test_extract_medication_request_indices() {
        let med_req = json!({
            "resourceType": "MedicationRequest",
            "status": "active",
            "intent": "order",
            "subject": {"reference": "Patient/456"},
            "identifier": [{"system": "http://example.org", "value": "MR-001"}]
        });

        let indices = IndexBuilder::extract_indices("MedicationRequest", &med_req);
        assert!(indices.iter().any(|(name, _, val, _)| name == "status" && val == "active"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "intent" && val == "order"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "subject" && val == "Patient/456"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "patient" && val == "Patient/456"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "identifier" && val == "MR-001"));
    }

    #[test]
    fn test_extract_task_indices() {
        let task = json!({
            "resourceType": "Task",
            "status": "in-progress",
            "for": {"reference": "Patient/789"},
            "owner": {"reference": "Practitioner/001"},
            "code": {"coding": [{"system": "http://example.org", "code": "fulfill"}]},
            "identifier": [{"value": "TASK-001"}]
        });

        let indices = IndexBuilder::extract_indices("Task", &task);
        assert!(indices.iter().any(|(name, _, val, _)| name == "status" && val == "in-progress"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "subject" && val == "Patient/789"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "patient" && val == "Patient/789"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "owner" && val == "Practitioner/001"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "code" && val == "fulfill"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "identifier" && val == "TASK-001"));
    }

    #[test]
    fn test_reference_indexed_with_bare_id() {
        // FHIR clients search references as either "Patient/123" or "123";
        // both forms must be retrievable from the index.
        let observation = json!({
            "resourceType": "Observation",
            "status": "final",
            "code": {"coding": [{"code": "8310-5"}]},
            "subject": {"reference": "Patient/abc-123"}
        });

        let indices = IndexBuilder::extract_indices("Observation", &observation);

        // Full reference present
        assert!(indices.iter().any(|(n, _, v, _)| n == "subject" && v == "Patient/abc-123"));
        // Bare id also indexed under same param name
        assert!(indices.iter().any(|(n, _, v, _)| n == "subject" && v == "abc-123"));
        // Same for the alias
        assert!(indices.iter().any(|(n, _, v, _)| n == "patient" && v == "Patient/abc-123"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "patient" && v == "abc-123"));
    }

    #[test]
    fn test_reference_with_history_strips_version() {
        // `Patient/123/_history/4` should still yield bare id "123", not "4".
        let observation = json!({
            "resourceType": "Observation",
            "status": "final",
            "code": {"coding": [{"code": "8310-5"}]},
            "subject": {"reference": "Patient/123/_history/4"}
        });

        let indices = IndexBuilder::extract_indices("Observation", &observation);
        assert!(indices.iter().any(|(n, _, v, _)| n == "subject" && v == "123"));
        // Should NOT extract "4" as a bare id
        assert!(!indices.iter().any(|(n, _, v, _)| n == "subject" && v == "4"));
    }

    #[test]
    fn test_reference_array_indexed() {
        // Provenance.target is an array of References; each element should be indexed.
        let provenance = json!({
            "resourceType": "Provenance",
            "target": [
                {"reference": "Patient/patient-example"},
                {"reference": "Encounter/enc-example"}
            ],
            "recorded": "2025-12-01T10:00:00Z"
        });

        let indices = IndexBuilder::extract_indices("Provenance", &provenance);
        // Both full and bare forms for both targets
        assert!(indices.iter().any(|(n, _, v, _)| n == "target" && v == "Patient/patient-example"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "target" && v == "patient-example"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "target" && v == "Encounter/enc-example"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "target" && v == "enc-example"));
        // Alias `patient` works too
        assert!(indices.iter().any(|(n, _, v, _)| n == "patient" && v == "Patient/patient-example"));
    }

    #[test]
    fn test_reference_already_bare_no_duplicate() {
        // If the reference has no "/", the bare form equals the canonical form
        // and we should not push duplicate entries.
        let observation = json!({
            "resourceType": "Observation",
            "status": "final",
            "code": {"coding": [{"code": "8310-5"}]},
            "subject": {"reference": "abc-123"}
        });

        let indices = IndexBuilder::extract_indices("Observation", &observation);
        let subject_count = indices.iter().filter(|(n, _, v, _)| n == "subject" && v == "abc-123").count();
        assert_eq!(subject_count, 1, "bare-only reference must not be indexed twice");
    }

    #[test]
    fn test_extract_unknown_resource_common_indices() {
        // Unknown resource types fall back to FHIR-common params only (_profile).
        let resource = json!({
            "resourceType": "CustomResource",
            "meta": {"profile": ["http://example.org/StructureDefinition/Custom"]}
        });

        let indices = IndexBuilder::extract_indices("CustomResource", &resource);
        assert!(indices.iter().any(|(name, _, val, _)|
            name == "_profile" && val == "http://example.org/StructureDefinition/Custom"
        ));
    }

    #[test]
    fn test_extract_common_fhir_params() {
        let patient = json!({
            "resourceType": "Patient",
            "id": "p-1",
            "meta": {
                "lastUpdated": "2024-06-01T12:00:00Z",
                "tag": [{"system": "http://example.org/tag", "code": "vip"}],
                "security": [{"system": "http://hl7.org/fhir/v3/Confidentiality", "code": "R"}]
            }
        });

        let indices = IndexBuilder::extract_indices("Patient", &patient);
        assert!(indices.iter().any(|(n, _, v, _)| n == "_id" && v == "p-1"));
        // meta.lastUpdated is an instant: a point, written to the microsecond.
        assert!(indices.iter().any(|(n, _, v, _)| n == "_lastUpdated" && v == "2024-06-01T12:00:00.000000Z"));
        assert!(indices.iter().any(|(n, _, v, s)|
            n == "_tag" && v == "vip" && s.as_deref() == Some("http://example.org/tag")
        ));
        assert!(indices.iter().any(|(n, _, v, s)|
            n == "_security" && v == "R" && s.as_deref() == Some("http://hl7.org/fhir/v3/Confidentiality")
        ));
    }

    #[test]
    fn test_extract_profile_on_registered_resource() {
        let sr = json!({
            "resourceType": "ServiceRequest",
            "status": "active",
            "intent": "order",
            "meta": {"profile": [
                "http://example.org/StructureDefinition/ServiceRequestA",
                "http://example.org/StructureDefinition/Common"
            ]}
        });

        let indices = IndexBuilder::extract_indices("ServiceRequest", &sr);
        assert!(indices.iter().any(|(name, _, val, _)|
            name == "_profile" && val == "http://example.org/StructureDefinition/ServiceRequestA"
        ));
        assert!(indices.iter().any(|(name, _, val, _)|
            name == "_profile" && val == "http://example.org/StructureDefinition/Common"
        ));
    }

    // R4: Encounter.date is Encounter.period, a range (a hand-written
    // definition once indexed only its start, as a point).
    #[test]
    fn test_extract_encounter_period() {
        let encounter = json!({
            "resourceType": "Encounter",
            "status": "finished",
            "subject": {"reference": "Patient/123"},
            "period": {"start": "2024-01-15T10:00:00Z"}
        });

        let indices = IndexBuilder::extract_indices("Encounter", &encounter);
        assert!(indices.iter().any(|(name, _, val, _)| name == "date" && val == "2024-01-15T10:00:00Z/"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "patient" && val == "Patient/123"));
    }

    /// A date parameter covers date, dateTime, instant, Period and Timing
    /// (search.html): a Timing by its outer limits, and a choice named
    /// without its type (`CarePlan.activity.detail.scheduled`) not as a
    /// string, even one that reads as a date.
    #[test]
    fn date_parameters_take_date_types_and_timings_by_their_limits() {
        let dates = |r: &Value| -> Vec<String> {
            IndexBuilder::extract_indices("CarePlan", r).into_iter().filter(|(n, ..)| n == "activity-date").map(|(_, _, v, _)| v).collect()
        };
        let plan = |scheduled: Value| json!({"resourceType": "CarePlan", "status": "active", "intent": "plan",
            "subject": {"reference": "Patient/p"}, "activity": [{"detail": scheduled}]});
        assert_eq!(dates(&plan(json!({"status": "scheduled", "scheduledString": "2011-06-27T09:30:10+01:00"}))), Vec::<String>::new());
        assert_eq!(dates(&plan(json!({"status": "scheduled", "scheduledPeriod": {"end": "2012-01-01"}}))), ["/2012-01-01"]);
        // Events and bounds: the earliest start, the latest end.
        let timing = json!({"status": "scheduled", "scheduledTiming": {
            "event": ["2012-03-01", "2011-12-31T10:00:00Z"],
            "repeat": {"boundsPeriod": {"start": "2012-01-01", "end": "2012-06-30"}, "frequency": 1, "period": 1, "periodUnit": "d"}}});
        assert_eq!(dates(&plan(timing)), ["2011-12-31T10:00:00Z/2012-06-30"]);
        // Bounds without an end: open after.
        let open = json!({"status": "scheduled", "scheduledTiming": {"repeat": {"boundsPeriod": {"start": "2012-07-23"}}}});
        assert_eq!(dates(&plan(open)), ["2012-07-23/"]);
        // No events, no bounds: nothing to search by.
        let none = json!({"status": "scheduled", "scheduledTiming": {"repeat": {"frequency": 1, "period": 1, "periodUnit": "d"}}});
        assert_eq!(dates(&plan(none)), Vec::<String>::new());
        assert_eq!(crate::sqlite_index::indexed_date_range("/2012-01-01").map(|r| r.0), Some(i64::MIN));
        assert_eq!(crate::sqlite_index::indexed_date_range("/"), None);
        // In order in time, out of order as written (two zones): as written,
        // the span of both, not an inverted range.
        let w = crate::sqlite_index::indexed_date_range_as_written("2022-01-01T08:00:00+09:00/2021-12-31T23:30:00-05:00").unwrap();
        let r = |v| sazare_core::date::fhir_date_range(v).unwrap();
        assert_eq!(w, (r("2021-12-31T23:30:00Z").0, r("2022-01-01T08:00:00Z").1));
        let t = crate::sqlite_index::indexed_date_range("2022-01-01T08:00:00+09:00/2021-12-31T23:30:00-05:00").unwrap();
        assert_eq!(t, (r("2021-12-31T23:00:00Z").0, r("2022-01-01T04:30:00Z").1));
    }

    #[test]
    fn test_extract_encounter_class_type_identifier() {
        let encounter = json!({
            "resourceType": "Encounter",
            "status": "finished",
            "class": {
                "system": "http://terminology.hl7.org/CodeSystem/v3-ActCode",
                "code": "AMB"
            },
            "type": [{
                "coding": [{"system": "http://www.ama-assn.org/go/cpt", "code": "99213"}]
            }],
            "identifier": [{"system": "http://hospital.example/encs", "value": "ENC-1"}]
        });

        let indices = IndexBuilder::extract_indices("Encounter", &encounter);
        assert!(indices.iter().any(|(n, _, v, s)|
            n == "class" && v == "AMB" && s.as_deref() == Some("http://terminology.hl7.org/CodeSystem/v3-ActCode")
        ));
        assert!(indices.iter().any(|(n, _, v, _)| n == "type" && v == "99213"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "identifier" && v == "ENC-1"));
    }

    #[test]
    fn test_extract_condition_category_status_onset() {
        let condition = json!({
            "resourceType": "Condition",
            "category": [{
                "coding": [{"system": "http://terminology.hl7.org/CodeSystem/condition-category", "code": "problem-list-item"}]
            }],
            "clinicalStatus": {
                "coding": [{"system": "http://terminology.hl7.org/CodeSystem/condition-clinical", "code": "active"}]
            },
            "subject": {"reference": "Patient/123"},
            "onsetDateTime": "2020-05-15"
        });

        let indices = IndexBuilder::extract_indices("Condition", &condition);
        assert!(indices.iter().any(|(n, _, v, _)| n == "category" && v == "problem-list-item"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "clinical-status" && v == "active"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "onset-date" && v == "2020-05-15"));
    }

    #[test]
    fn test_extract_patient_death_date() {
        let patient = json!({
            "resourceType": "Patient",
            "name": [{"family": "X"}],
            "deceasedDateTime": "2024-09-01"
        });
        let indices = IndexBuilder::extract_indices("Patient", &patient);
        assert!(indices.iter().any(|(n, _, v, _)| n == "death-date" && v == "2024-09-01"));
    }

    #[test]
    fn test_extract_observation_combo_code() {
        let observation = json!({
            "resourceType": "Observation",
            "status": "final",
            "code": {"coding": [{"system": "http://loinc.org", "code": "85354-9"}]},
            "subject": {"reference": "Patient/123"}
        });
        let indices = IndexBuilder::extract_indices("Observation", &observation);
        // combo-code mirrors `code` for top-level; component access tracked separately
        assert!(indices.iter().any(|(n, _, v, _)| n == "combo-code" && v == "85354-9"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "code" && v == "85354-9"));
    }

    #[test]
    fn test_extract_immunization_indices() {
        let immunization = json!({
            "resourceType": "Immunization",
            "status": "completed",
            "patient": {"reference": "Patient/123"},
            "occurrenceDateTime": "2024-03-15",
            "vaccineCode": {"coding": [{"system": "http://hl7.org/fhir/sid/cvx", "code": "08"}]},
            "identifier": [{"value": "IMM-001"}]
        });

        let indices = IndexBuilder::extract_indices("Immunization", &immunization);
        assert!(indices.iter().any(|(name, _, val, _)| name == "status" && val == "completed"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "patient" && val == "Patient/123"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "date" && val == "2024-03-15"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "vaccine-code" && val == "08"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "identifier" && val == "IMM-001"));
    }

    #[test]
    fn test_extract_with_registry() {
        let registry = SearchParamRegistry::new();
        let patient = json!({
            "resourceType": "Patient",
            "identifier": [{"system": "urn:oid:1.2.3", "value": "12345"}],
            "name": [{"family": "Smith", "given": ["John"]}],
            "birthDate": "1990-01-01",
            "gender": "male"
        });

        let indices = IndexBuilder::extract_indices_with_registry(&registry, "Patient", &patient);
        assert!(indices.len() >= 4);
        assert!(indices.iter().any(|(name, _, _, _)| name == "family"));
    }

    #[test]
    fn test_extract_observation_category() {
        let observation = json!({
            "resourceType": "Observation",
            "status": "final",
            "category": [{
                "coding": [{
                    "system": "http://terminology.hl7.org/CodeSystem/observation-category",
                    "code": "laboratory"
                }]
            }],
            "code": {"coding": [{"code": "8310-5"}]},
            "subject": {"reference": "Patient/123"}
        });

        let indices = IndexBuilder::extract_indices("Observation", &observation);
        assert!(indices.iter().any(|(name, _, val, _)| name == "category" && val == "laboratory"));
    }

    #[test]
    fn test_extract_service_request_indices() {
        let sr = json!({
            "resourceType": "ServiceRequest",
            "status": "active",
            "intent": "order",
            "priority": "routine",
            "subject": {"reference": "Patient/123"},
            "encounter": {"reference": "Encounter/456"},
            "requester": {"reference": "Practitioner/789"},
            "code": {"coding": [{"system": "urn:oid:1.2.392.200119.4.504", "code": "3D010"}]},
            "identifier": [{"value": "SR-001"}],
            "requisition": {"system": "urn:demo:requisition", "value": "ORD-001"}
        });

        let indices = IndexBuilder::extract_indices("ServiceRequest", &sr);
        assert!(indices.iter().any(|(name, _, val, _)| name == "status" && val == "active"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "intent" && val == "order"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "priority" && val == "routine"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "subject" && val == "Patient/123"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "patient" && val == "Patient/123"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "encounter" && val == "Encounter/456"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "requester" && val == "Practitioner/789"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "code" && val == "3D010"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "identifier" && val == "SR-001"));
        // Single Identifier object (not array)
        assert!(indices.iter().any(|(name, _, val, sys)|
            name == "requisition" && val == "ORD-001" && *sys == Some("urn:demo:requisition".to_string())
        ));
    }

    #[test]
    fn test_extract_specimen_indices() {
        let specimen = json!({
            "resourceType": "Specimen",
            "status": "available",
            "subject": {"reference": "Patient/123"},
            "type": {"coding": [{"system": "http://terminology.hl7.org/CodeSystem/v2-0487", "code": "BLD"}]},
            "identifier": [{"value": "SP-001"}]
        });

        let indices = IndexBuilder::extract_indices("Specimen", &specimen);
        assert!(indices.iter().any(|(name, _, val, _)| name == "status" && val == "available"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "subject" && val == "Patient/123"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "patient" && val == "Patient/123"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "type" && val == "BLD"));
        assert!(indices.iter().any(|(name, _, val, _)| name == "identifier" && val == "SP-001"));
    }

    #[test]
    fn test_extract_location_address() {
        // Location.address is a single Address object (not an array).
        let location = json!({
            "resourceType": "Location",
            "name": "Health Clinic",
            "address": {
                "line": ["100 Health Way"],
                "city": "Boston",
                "state": "MA",
                "postalCode": "02115",
                "country": "US"
            }
        });

        let indices = IndexBuilder::extract_indices("Location", &location);
        // Whole-address param matches any component.
        assert!(indices.iter().any(|(n, t, v, _)| n == "address" && t == "string" && v == "Boston"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "address" && v == "MA"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "address" && v == "100 Health Way"));
        // Granular params index only their component.
        assert!(indices.iter().any(|(n, _, v, _)| n == "address-city" && v == "Boston"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "address-state" && v == "MA"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "address-postalcode" && v == "02115"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "address-country" && v == "US"));
        assert!(!indices.iter().any(|(n, _, v, _)| n == "address-city" && v == "ma"));
    }

    #[test]
    fn test_extract_organization_address_array() {
        // Organization.address is an array of Address objects.
        let org = json!({
            "resourceType": "Organization",
            "name": "Acme Health",
            "address": [{"city": "Tulsa", "state": "OK"}]
        });

        let indices = IndexBuilder::extract_indices("Organization", &org);
        assert!(indices.iter().any(|(n, _, v, _)| n == "address" && v == "Tulsa"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "name" && v == "Acme Health"));
    }

    #[test]
    fn test_extract_care_team_role() {
        // CareTeam.participant.role — role reached through the participant array.
        let care_team = json!({
            "resourceType": "CareTeam",
            "status": "active",
            "subject": {"reference": "Patient/123"},
            "participant": [
                {"role": [{"coding": [{"system": "http://nucc.org/provider-taxonomy", "code": "207Q00000X"}]}]},
                {"role": [{"coding": [{"system": "http://terminology.hl7.org/CodeSystem/v3-RoleCode", "code": "MTH"}]}]}
            ]
        });

        let indices = IndexBuilder::extract_indices("CareTeam", &care_team);
        assert!(indices.iter().any(|(n, t, v, sys)|
            n == "role" && t == "token" && v == "207Q00000X"
                && *sys == Some("http://nucc.org/provider-taxonomy".to_string())
        ));
        assert!(indices.iter().any(|(n, _, v, _)| n == "role" && v == "MTH"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "patient" && v == "Patient/123"));
    }

    #[test]
    fn test_extract_related_person_name() {
        let rp = json!({
            "resourceType": "RelatedPerson",
            "patient": {"reference": "Patient/123"},
            "name": [{"family": "Smith", "given": ["Jane"]}]
        });

        let indices = IndexBuilder::extract_indices("RelatedPerson", &rp);
        assert!(indices.iter().any(|(n, t, v, _)| n == "name" && t == "string" && v == "Smith"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "name" && v == "Jane"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "patient" && v == "Patient/123"));
    }

    #[test]
    fn test_extract_goal_target_date() {
        // Goal.target.dueDate — dueDate reached through the target array.
        let goal = json!({
            "resourceType": "Goal",
            "lifecycleStatus": "active",
            "subject": {"reference": "Patient/123"},
            "description": {"text": "Maintain HbA1c below 7%"},
            "target": [{"dueDate": "2026-06-01"}]
        });

        let indices = IndexBuilder::extract_indices("Goal", &goal);
        assert!(indices.iter().any(|(n, t, v, _)| n == "target-date" && t == "date" && v == "2026-06-01"));
    }

    #[test]
    fn test_extract_encounter_location_and_discharge() {
        let enc = json!({
            "resourceType": "Encounter",
            "status": "finished",
            "subject": {"reference": "Patient/123"},
            "hospitalization": {
                "dischargeDisposition": {
                    "coding": [{"system": "http://terminology.hl7.org/CodeSystem/discharge-disposition", "code": "home"}]
                }
            },
            "location": [{"location": {"reference": "Location/loc-1"}}]
        });

        let indices = IndexBuilder::extract_indices("Encounter", &enc);
        // discharge-disposition (CodeableConcept under an object path)
        assert!(indices.iter().any(|(n, t, v, _)| n == "discharge-disposition" && t == "token" && v == "home"));
        // location reached through the location array — full ref and bare id
        assert!(indices.iter().any(|(n, t, v, _)| n == "location" && t == "reference" && v == "Location/loc-1"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "location" && v == "loc-1"));
    }

    #[test]
    fn test_extract_condition_recorded_abatement_encounter() {
        let cond = json!({
            "resourceType": "Condition",
            "subject": {"reference": "Patient/123"},
            "encounter": {"reference": "Encounter/enc-1"},
            "onsetDateTime": "2025-12-01",
            "abatementDateTime": "2025-12-15",
            "recordedDate": "2025-12-01T09:15:00-05:00"
        });

        let indices = IndexBuilder::extract_indices("Condition", &cond);
        assert!(indices.iter().any(|(n, t, _, _)| n == "recorded-date" && t == "date"));
        assert!(indices.iter().any(|(n, t, v, _)| n == "abatement-date" && t == "date" && v == "2025-12-15"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "encounter" && v == "Encounter/enc-1"));
        assert!(indices.iter().any(|(n, _, v, _)| n == "encounter" && v == "enc-1"));
    }

    #[test]
    fn test_extract_service_request_category_authored() {
        let sr = json!({
            "resourceType": "ServiceRequest",
            "status": "active",
            "intent": "order",
            "subject": {"reference": "Patient/123"},
            "category": [{"coding": [{"system": "http://snomed.info/sct", "code": "108252007"}]}],
            "authoredOn": "2025-12-01T09:30:00-05:00"
        });

        let indices = IndexBuilder::extract_indices("ServiceRequest", &sr);
        assert!(indices.iter().any(|(n, t, v, _)| n == "category" && t == "token" && v == "108252007"));
        assert!(indices.iter().any(|(n, t, _, _)| n == "authored" && t == "date"));
    }

    #[test]
    fn test_extract_condition_asserted_date_extension() {
        let cond = json!({
            "resourceType": "Condition",
            "extension": [
                {"url": "http://hl7.org/fhir/StructureDefinition/condition-assertedDate", "valueDateTime": "2020-05-15"}
            ],
            "subject": {"reference": "Patient/123"}
        });

        let indices = IndexBuilder::extract_indices("Condition", &cond);
        assert!(indices.iter().any(|(n, t, v, _)| n == "asserted-date" && t == "date" && v == "2020-05-15"));
    }

    #[test]
    fn test_resource_text_narrative_and_content() {
        let r = json!({
            "resourceType": "Condition",
            "id": "c1",
            "meta": {"versionId": "3", "profile": ["http://example.org/p"]},
            "text": {"status": "generated",
                     "div": "<div xmlns=\"http://www.w3.org/1999/xhtml\"><p>2型糖尿病 &amp; 高血圧</p><p>HbA1c&nbsp;8.2</p></div>"},
            "code": {"coding": [{"system": "http://hl7.org/fhir/sid/icd-10", "code": "E11", "display": "2型糖尿病"}]},
            "subject": {"reference": "Patient/p1", "display": "見本 患者"}
        });
        let t = resource_text(&r);
        assert_eq!(t.narrative, "2型糖尿病 & 高血圧 HbA1c 8.2");
        for want in ["E11", "2型糖尿病", "見本 患者", "generated", "2型糖尿病 & 高血圧"] {
            assert!(t.content.contains(want), "{want} missing from {:?}", t.content);
        }
        // Markup, ids, references and meta are not content.
        for not in ["<p>", "xhtml", "Patient/p1", "example.org/p", "Condition"] {
            assert!(!t.content.contains(not), "{not} should not be in {:?}", t.content);
        }
        assert!(resource_text(&json!({"resourceType": "Patient"})).narrative.is_empty());
    }
}
