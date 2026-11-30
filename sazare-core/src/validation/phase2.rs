use crate::operation_outcome::{IssueSeverity, IssueType, OperationOutcome, OperationOutcomeIssue};
use crate::validation::registry::ProfileRegistry;
use serde_json::Value;

/// Phase 2: Extension validation + Profile-based validation
pub struct Phase2Validator;

/// FHIR pattern matching: everything the pattern states is in the value —
/// an object's every key matching, an array's every item matched by some
/// item of the value's, a primitive equal.
pub(crate) fn matches_pattern(value: &Value, pattern: &Value) -> bool {
    match pattern {
        Value::Object(p) => {
            let Value::Object(v) = value else { return false };
            p.iter().all(|(k, pv)| v.get(k).is_some_and(|vv| matches_pattern(vv, pv)))
        }
        Value::Array(p) => {
            let Value::Array(v) = value else { return false };
            p.iter().all(|pi| v.iter().any(|vi| matches_pattern(vi, pi)))
        }
        _ => value == pattern,
    }
}

impl Phase2Validator {
    /// Validate extensions and profile constraints.
    ///
    /// Returns `Ok(Vec<OperationOutcomeIssue>)` when there are no errors (may contain warnings),
    /// or `Err(OperationOutcome)` when there are hard errors.
    pub fn validate(
        resource: &Value,
        registry: &ProfileRegistry,
    ) -> Result<Vec<OperationOutcomeIssue>, OperationOutcome> {
        let mut issues: Vec<OperationOutcomeIssue> = Vec::new();

        // --- Existing extension structure validation ---
        Self::validate_extensions(resource)?;

        // --- Profile-based validation (Phase 2 enhancement) ---
        if let Some(profiles) = resource
            .get("meta")
            .and_then(|m| m.get("profile"))
            .and_then(|p| p.as_array())
        {
            let resource_type = resource
                .get("resourceType")
                .and_then(|v| v.as_str())
                .unwrap_or("");

            for profile_url_value in profiles {
                let profile_url = match profile_url_value.as_str() {
                    Some(url) => url,
                    None => continue,
                };

                let profile = match registry.get_profile(profile_url) {
                    Some(p) => p,
                    None => {
                        // Not loaded (another version, an unknown URL): a
                        // warning, as the HL7 validator gives ("has not been
                        // checked"), and the resource is accepted — but said.
                        issues.push(OperationOutcomeIssue {
                            severity: IssueSeverity::Warning,
                            code: IssueType::NotFound,
                            diagnostics: Some(format!(
                                "Profile '{}' is not loaded, so the resource was not checked against it",
                                profile_url
                            )),
                            details: None,
                            expression: Some(vec!["meta.profile".to_string()]),
                        });
                        continue;
                    }
                };

                // Extract elements from snapshot (preferred) or differential
                let elements = profile
                    .get("snapshot")
                    .or_else(|| profile.get("differential"))
                    .and_then(|d| d.get("element"))
                    .and_then(|e| e.as_array());

                if let Some(elements) = elements {
                    Self::validate_profile_elements(
                        resource,
                        resource_type,
                        elements,
                        profile_url,
                        &mut issues,
                    );
                    Self::validate_required_slices(
                        resource,
                        resource_type,
                        elements,
                        profile_url,
                        &mut issues,
                    );
                    Self::validate_fixed_pattern(
                        resource,
                        resource_type,
                        elements,
                        profile_url,
                        &mut issues,
                    );
                }
            }
        }

        // If any issue is an error, return Err
        let has_error = issues
            .iter()
            .any(|i| matches!(i.severity, IssueSeverity::Error | IssueSeverity::Fatal));

        if has_error {
            let mut outcome =
                OperationOutcome::error(IssueType::Invalid, "Profile validation failed");
            // Replace the default issue with our collected issues
            outcome.issue = issues;
            Err(outcome)
        } else {
            Ok(issues)
        }
    }

    /// Validate that required slices (a sliced element with `min >= 1`) are
    /// present in the resource.
    ///
    /// We can't do full discriminator matching, but for the common case — a
    /// slice discriminated by `value`/`pattern` on a simple child field
    /// (`system`, `url`, `code`) whose fixed value is known from the profile —
    /// we check that the resource has at least one matching entry. JP Core uses
    /// this heavily (e.g. `MedicationRequest.identifier:rpNumber` fixes
    /// `identifier.system`). When the fixed value can't be determined we skip,
    /// so this never rejects conforming data (guarded by the JP example tests).
    fn validate_required_slices(
        resource: &Value,
        resource_type: &str,
        elements: &[Value],
        profile_url: &str,
        issues: &mut Vec<OperationOutcomeIssue>,
    ) {
        use std::collections::HashMap;
        let by_id: HashMap<&str, &Value> = elements
            .iter()
            .filter_map(|e| e.get("id").and_then(|v| v.as_str()).map(|id| (id, e)))
            .collect();

        let prefix = format!("{}.", resource_type);
        for element in elements {
            let id = match element.get("id").and_then(|v| v.as_str()) {
                Some(i) => i,
                None => continue,
            };
            let min = element.get("min").and_then(|v| v.as_u64()).unwrap_or(0);
            if min < 1 {
                continue;
            }
            // Slice root: "<Type>.<base>:<slice>" with no '.' after the slice
            // name (that would be a child element) and a single-level base.
            let rel = match id.strip_prefix(&prefix) {
                Some(r) => r,
                None => continue,
            };
            let (base, slice) = match rel.split_once(':') {
                Some(x) => x,
                None => continue,
            };
            if base.is_empty() || base.contains('.') || slice.contains('.') || slice.contains(':') {
                continue;
            }

            // Discriminator path from the parent (sliced) element.
            let disc_path = by_id
                .get(format!("{}{}", prefix, base).as_str())
                .and_then(|p| p.get("slicing"))
                .and_then(|s| s.get("discriminator"))
                .and_then(|d| d.as_array())
                .and_then(|arr| {
                    arr.iter().find_map(|d| {
                        let t = d.get("type").and_then(|v| v.as_str())?;
                        if t == "value" || t == "pattern" {
                            d.get("path").and_then(|v| v.as_str())
                        } else {
                            None
                        }
                    })
                });
            // `$this`: the slice is told apart by a pattern (or fixed value)
            // on the entry itself — `Observation.category:us-core` is the
            // entries matching its patternCodeableConcept.
            if disc_path == Some("$this") {
                let Some(pattern) = element
                    .as_object()
                    .and_then(|o| o.iter().find(|(k, _)| k.starts_with("pattern") || k.starts_with("fixed")))
                    .map(|(_, v)| v)
                else {
                    continue;
                };
                let present = resource
                    .get(base)
                    .map(|v| match v {
                        Value::Array(items) => items.iter().any(|item| matches_pattern(item, pattern)),
                        one => matches_pattern(one, pattern),
                    })
                    .unwrap_or(false);
                if !present {
                    issues.push(OperationOutcomeIssue {
                        severity: IssueSeverity::Error,
                        code: IssueType::Required,
                        diagnostics: Some(format!(
                            "Profile '{}' requires slice '{}' on '{}': an entry matching {}",
                            profile_url, slice, base, pattern
                        )),
                        details: None,
                        expression: Some(vec![format!("{}.{}", resource_type, base)]),
                    });
                }
                continue;
            }
            let disc_path = match disc_path {
                Some(p) if !p.contains('.') => p,
                _ => continue,
            };

            // Fixed value of the discriminator for this slice: from the child
            // element `<slice>.<disc>` or a pattern on the slice root.
            let fixed = by_id
                .get(format!("{}.{}", id, disc_path).as_str())
                .and_then(|c| {
                    ["fixedUri", "fixedCode", "fixedString", "fixedCanonical", "patternUri"]
                        .iter()
                        .find_map(|k| c.get(*k).and_then(|v| v.as_str()))
                })
                .or_else(|| {
                    ["patternIdentifier", "patternCoding"]
                        .iter()
                        .find_map(|k| element.get(*k).and_then(|p| p.get(disc_path)).and_then(|v| v.as_str()))
                });
            let fixed = match fixed {
                Some(f) => f,
                None => continue,
            };

            let present = resource
                .get(base)
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .any(|item| item.get(disc_path).and_then(|v| v.as_str()) == Some(fixed))
                })
                .unwrap_or(false);

            if !present {
                issues.push(OperationOutcomeIssue {
                    severity: IssueSeverity::Error,
                    code: IssueType::Required,
                    diagnostics: Some(format!(
                        "Profile '{}' requires slice '{}' on '{}' ({}={})",
                        profile_url, slice, base, disc_path, fixed
                    )),
                    details: None,
                    expression: Some(vec![format!("{}.{}", resource_type, base)]),
                });
            }
        }
    }

    /// Validate `fixed[x]` / `pattern[x]` constraints on plain (non-slice)
    /// elements: when the resource carries a value at the element's path, it
    /// must match the profile's fixed/pattern value. Handles fixed scalars
    /// (Uri/Code/String/Canonical) and `patternCodeableConcept` /
    /// `patternCoding` (the resource coding must contain the pattern's
    /// system+code). Constraints we don't understand are skipped, so conforming
    /// data is never rejected (guarded in CI by loading every JP Core example).
    fn validate_fixed_pattern(
        resource: &Value,
        resource_type: &str,
        elements: &[Value],
        profile_url: &str,
        issues: &mut Vec<OperationOutcomeIssue>,
    ) {
        let prefix = format!("{}.", resource_type);
        for element in elements {
            let id = element.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.contains(':') {
                continue; // plain elements only; slices handled elsewhere
            }
            let path = match element.get("path").and_then(|v| v.as_str()) {
                Some(p) => p,
                None => continue,
            };
            let rel = match path.strip_prefix(&prefix) {
                Some(r) if !r.is_empty() => r,
                _ => continue,
            };
            let parts: Vec<&str> = rel.split('.').collect();
            let mut values: Vec<&Value> = Vec::new();
            Self::collect_at_path(resource, &parts, &mut values);
            if values.is_empty() {
                continue; // absent → cardinality (not this check) governs it
            }

            let mismatch = |issues: &mut Vec<OperationOutcomeIssue>, expected: &str| {
                issues.push(OperationOutcomeIssue {
                    severity: IssueSeverity::Error,
                    code: IssueType::Value,
                    diagnostics: Some(format!(
                        "Profile '{}': element '{}' must match the fixed/pattern value ({})",
                        profile_url, path, expected
                    )),
                    details: None,
                    expression: Some(vec![path.to_string()]),
                });
            };

            // Fixed scalar value: every present value must equal it exactly.
            if let Some(expected) = ["fixedUri", "fixedCode", "fixedString", "fixedCanonical"]
                .iter()
                .find_map(|k| element.get(*k).and_then(|v| v.as_str()))
            {
                if values.iter().any(|v| v.as_str() != Some(expected)) {
                    mismatch(issues, expected);
                }
                continue;
            }

            // patternCodeableConcept / patternCoding: the resource value must
            // contain a coding matching the pattern's system+code.
            let pattern_codings: Vec<&Value> = if let Some(cc) = element.get("patternCodeableConcept")
            {
                cc.get("coding")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().collect())
                    .unwrap_or_default()
            } else if let Some(coding) = element.get("patternCoding") {
                vec![coding]
            } else {
                continue;
            };
            if pattern_codings.is_empty() {
                continue;
            }
            for value in &values {
                let codings: Vec<&Value> = match value.get("coding").and_then(|v| v.as_array()) {
                    Some(arr) => arr.iter().collect(),
                    None => vec![*value], // value itself may be a Coding
                };
                let matches_all = pattern_codings.iter().all(|pc| {
                    let psys = pc.get("system").and_then(|v| v.as_str());
                    let pcode = pc.get("code").and_then(|v| v.as_str());
                    codings.iter().any(|c| {
                        (psys.is_none() || c.get("system").and_then(|v| v.as_str()) == psys)
                            && (pcode.is_none() || c.get("code").and_then(|v| v.as_str()) == pcode)
                    })
                });
                if !matches_all {
                    let desc = pattern_codings
                        .iter()
                        .filter_map(|c| c.get("code").and_then(|v| v.as_str()))
                        .collect::<Vec<_>>()
                        .join(",");
                    mismatch(issues, &desc);
                    break;
                }
            }
        }
    }

    /// Collect every leaf value found at `parts` under `value`, descending into
    /// arrays and handling `[x]` choice fields (mirrors `count_at_path`).
    fn collect_at_path<'a>(value: &'a Value, parts: &[&str], out: &mut Vec<&'a Value>) {
        if parts.is_empty() {
            match value {
                Value::Array(arr) => out.extend(arr.iter()),
                Value::Null => {}
                _ => out.push(value),
            }
            return;
        }
        let field = parts[0];
        let remaining = &parts[1..];

        if let Some(prefix) = field.strip_suffix("[x]")
            && let Value::Object(map) = value
        {
            for (_, v) in map.iter().filter(|(k, _)| Self::is_choice_field(k, prefix)) {
                Self::collect_at_path(v, remaining, out);
            }
            return;
        }

        match value.get(field) {
            None => {}
            Some(child) => {
                if remaining.is_empty() {
                    match child {
                        Value::Array(arr) => out.extend(arr.iter()),
                        Value::Null => {}
                        _ => out.push(child),
                    }
                } else {
                    match child {
                        Value::Array(arr) => {
                            for item in arr {
                                Self::collect_at_path(item, remaining, out);
                            }
                        }
                        Value::Object(_) => Self::collect_at_path(child, remaining, out),
                        _ => {}
                    }
                }
            }
        }
    }

    /// Per-parent minimum leaf count for a required element.
    ///
    /// Returns `None` when no instance of the element's parent chain exists (so
    /// the required-child constraint does not apply), otherwise `Some(n)` where
    /// `n` is the *smallest* number of leaf occurrences found in any single
    /// parent instance — the value to compare against `min`.
    fn per_parent_min_count(value: &Value, parts: &[&str]) -> Option<u64> {
        let field = parts[0];
        let is_last = parts.len() == 1;

        // Choice element (`value[x]`): match concrete typed fields on this object.
        if let Some(prefix) = field.strip_suffix("[x]") {
            let Value::Object(map) = value else {
                return None;
            };
            let matched: Vec<&Value> = map
                .iter()
                .filter(|(k, _)| Self::is_choice_field(k, prefix))
                .map(|(_, v)| v)
                .collect();
            if is_last {
                return Some(matched.len() as u64);
            }
            return matched
                .iter()
                .filter_map(|c| Self::per_parent_min_count(c, &parts[1..]))
                .min();
        }

        match value.get(field) {
            // Leaf field absent on an existing parent → 0 occurrences here.
            None if is_last => Some(0),
            // Intermediate parent absent → no applicable parent context.
            None => None,
            Some(child) => {
                if is_last {
                    Some(match child {
                        Value::Array(arr) => arr.len() as u64,
                        Value::Null => 0,
                        _ => 1,
                    })
                } else {
                    match child {
                        Value::Array(arr) => arr
                            .iter()
                            .filter_map(|item| Self::per_parent_min_count(item, &parts[1..]))
                            .min(),
                        Value::Object(_) => Self::per_parent_min_count(child, &parts[1..]),
                        _ => None,
                    }
                }
            }
        }
    }

    /// Validate extension structure (existing Phase 2 logic).
    fn validate_extensions(resource: &Value) -> Result<(), OperationOutcome> {
        if let Some(extensions) = resource.get("extension").and_then(|e| e.as_array()) {
            for (idx, extension) in extensions.iter().enumerate() {
                // Each extension must have a 'url'
                if extension.get("url").is_none() {
                    return Err(OperationOutcome::validation_error(format!(
                        "Extension at index {} is missing required 'url' field",
                        idx
                    ))
                    .with_expression(vec![format!("extension[{}].url", idx)]));
                }

                // Extension must have at least one value[x] or extension
                let has_value = extension
                    .as_object()
                    .map(|obj| {
                        obj.keys()
                            .any(|k| k.starts_with("value") || k == "extension")
                    })
                    .unwrap_or(false);

                if !has_value {
                    return Err(OperationOutcome::validation_error(format!(
                        "Extension at index {} must have either a value or nested extensions",
                        idx
                    ))
                    .with_expression(vec![format!("extension[{}]", idx)]));
                }
            }
        }
        Ok(())
    }

    /// Validate resource against profile element definitions.
    fn validate_profile_elements(
        resource: &Value,
        resource_type: &str,
        elements: &[Value],
        profile_url: &str,
        issues: &mut Vec<OperationOutcomeIssue>,
    ) {
        for element in elements {
            // Skip sliced element definitions (id like "Type.field:sliceName...").
            // We have no slice discrimination here, so applying a slice's min/max
            // to the aggregate count of the base path is wrong — e.g. a slice with
            // max=1 would falsely reject an element that legitimately repeats
            // (`identifier` with 3 entries vs. an `identifier:rpNumber` slice).
            // Only plain (non-sliced) elements are checked.
            if element
                .get("id")
                .and_then(|v| v.as_str())
                .map(|id| id.contains(':'))
                .unwrap_or(false)
            {
                continue;
            }

            let path = match element.get("path").and_then(|v| v.as_str()) {
                Some(p) => p,
                None => continue,
            };

            // Skip the root element (e.g., "Observation")
            if path == resource_type || !path.contains('.') {
                continue;
            }

            // Extract the relative path after the resource type prefix
            let relative_path = match path.strip_prefix(&format!("{}.", resource_type)) {
                Some(rp) => rp,
                None => continue,
            };

            let min = element.get("min").and_then(|v| v.as_u64());
            let max_str = element.get("max").and_then(|v| v.as_str());
            let must_support = element
                .get("mustSupport")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            // --- Required element validation (min >= 1) ---
            //
            // Cardinality applies *per parent instance*: a required child under
            // an optional/repeating parent is only required when that parent is
            // present, and each parent instance must independently satisfy `min`.
            // Summing leaf counts across all parents (the old behaviour) wrongly
            // rejected conforming data — e.g. `Patient.telecom.system min=1` when
            // the resource has no `telecom` at all. `per_parent_min_count` returns
            // None when no parent context exists (constraint vacuously satisfied),
            // or the smallest leaf count among the parent instances that do exist.
            if let Some(min_val) = min
                && min_val >= 1
            {
                let parts: Vec<&str> = relative_path.split('.').collect();
                if let Some(count) = Self::per_parent_min_count(resource, &parts)
                    && count < min_val
                {
                    issues.push(OperationOutcomeIssue {
                        severity: IssueSeverity::Error,
                        code: IssueType::Required,
                        diagnostics: Some(format!(
                            "Profile '{}' requires element '{}' (min={}) but a parent instance has {} occurrence(s)",
                            profile_url, path, min_val, count
                        )),
                        details: None,
                        expression: Some(vec![path.to_string()]),
                    });
                }
            }

            // --- Max cardinality validation ---
            if let Some(max) = max_str
                && max != "*"
                && let Ok(max_val) = max.parse::<u64>()
            {
                // Max cardinality applies per parent instance: for a path like
                // `item.linkId` where `item` repeats, each `item` may have at most
                // `max` linkIds. Use the per-branch maximum, not the sum across
                // all parents (which would falsely flag e.g. two items that each
                // carry one linkId).
                let count = Self::max_count_at_path(resource, relative_path);
                if count > max_val {
                    issues.push(OperationOutcomeIssue {
                        severity: IssueSeverity::Error,
                        code: IssueType::BusinessRule,
                        diagnostics: Some(format!(
                            "Profile '{}': element '{}' exceeds max cardinality (max={}, found={})",
                            profile_url, path, max_val, count
                        )),
                        details: None,
                        expression: Some(vec![path.to_string()]),
                    });
                }
            }

            // --- A choice the profile narrows (value[x] to CodeableConcept) ---
            if let Some(stem) = relative_path.rsplit('.').next().and_then(|last| last.strip_suffix("[x]"))
                && let Some(types) = element.get("type").and_then(|t| t.as_array())
                && !types.is_empty()
            {
                let allowed: Vec<&str> = types.iter().filter_map(|t| t.get("code").and_then(|c| c.as_str())).collect();
                let parent_parts: Vec<&str> = relative_path.split('.').collect::<Vec<_>>()[..relative_path.matches('.').count()].to_vec();
                let mut parents = Vec::new();
                if parent_parts.is_empty() {
                    parents.push(resource);
                } else {
                    Self::collect_at_path(resource, &parent_parts, &mut parents);
                }
                for parent in parents {
                    let Some(map) = parent.as_object() else { continue };
                    for key in map.keys().filter(|k| Self::is_choice_field(k, stem)) {
                        let suffix = &key[stem.len()..];
                        let ty = if allowed.contains(&suffix) {
                            suffix.to_string()
                        } else {
                            let mut c = suffix.chars();
                            c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
                        };
                        if !allowed.contains(&ty.as_str()) {
                            issues.push(OperationOutcomeIssue {
                                severity: IssueSeverity::Error,
                                code: IssueType::Structure,
                                diagnostics: Some(format!(
                                    "Profile '{}': '{}' is a {} here: the profile allows {}",
                                    profile_url,
                                    path,
                                    ty,
                                    allowed.join(", ")
                                )),
                                details: None,
                                expression: Some(vec![format!("{}.{}", resource_type, key)]),
                            });
                        }
                    }
                }
            }

            // --- Must-Support validation (warning level) ---
            if must_support {
                let count = Self::count_element(resource, relative_path);
                if count == 0 {
                    issues.push(OperationOutcomeIssue {
                        severity: IssueSeverity::Warning,
                        code: IssueType::BusinessRule,
                        diagnostics: Some(format!(
                            "Profile '{}': must-support element '{}' is not present",
                            profile_url, path
                        )),
                        details: None,
                        expression: Some(vec![path.to_string()]),
                    });
                }
            }
        }
    }

    /// Count occurrences of an element at a given relative path in the resource.
    ///
    /// Handles simple paths like "status", "code", "subject" as well as
    /// dotted paths like "code.coding" by walking into nested objects.
    /// Arrays count as the number of items.
    fn count_element(resource: &Value, relative_path: &str) -> u64 {
        let parts: Vec<&str> = relative_path.split('.').collect();
        Self::count_at_path(resource, &parts)
    }

    /// True if `key` is a concrete choice element for the `name[x]` prefix
    /// (e.g. prefix "value" matches "valueQuantity", "valueCodeableConcept").
    fn is_choice_field(key: &str, prefix: &str) -> bool {
        key.strip_prefix(prefix)
            .and_then(|rest| rest.chars().next())
            .is_some_and(|c| c.is_ascii_uppercase())
    }

    fn count_at_path(value: &Value, parts: &[&str]) -> u64 {
        if parts.is_empty() {
            return match value {
                Value::Array(arr) => arr.len() as u64,
                Value::Null => 0,
                _ => 1,
            };
        }

        let field = parts[0];
        let remaining = &parts[1..];

        // Choice element (e.g. `value[x]`): match any present concrete type field.
        if let Some(prefix) = field.strip_suffix("[x]")
            && let Value::Object(map) = value
        {
            let matched: Vec<&Value> = map
                .iter()
                .filter(|(k, _)| Self::is_choice_field(k, prefix))
                .map(|(_, v)| v)
                .collect();
            if remaining.is_empty() {
                return matched.len() as u64;
            }
            return matched.iter().map(|c| Self::count_at_path(c, remaining)).sum();
        }

        match value.get(field) {
            None => 0,
            Some(child) => {
                if remaining.is_empty() {
                    // Final segment: count this element
                    match child {
                        Value::Array(arr) => arr.len() as u64,
                        Value::Null => 0,
                        _ => 1,
                    }
                } else {
                    // Intermediate segment: recurse
                    match child {
                        Value::Array(arr) => {
                            // Sum counts across all array items
                            arr.iter().map(|item| Self::count_at_path(item, remaining)).sum()
                        }
                        Value::Object(_) => Self::count_at_path(child, remaining),
                        _ => 0,
                    }
                }
            }
        }
    }

    /// Like `count_at_path`, but for max-cardinality checks: when the path
    /// crosses a repeating element, the constraint applies independently to each
    /// instance, so return the largest leaf count found along any single branch
    /// rather than the sum across all branches.
    fn max_count_at_path(value: &Value, relative_path: &str) -> u64 {
        Self::max_count_parts(value, &relative_path.split('.').collect::<Vec<_>>())
    }

    fn max_count_parts(value: &Value, parts: &[&str]) -> u64 {
        if parts.is_empty() {
            return match value {
                Value::Array(arr) => arr.len() as u64,
                Value::Null => 0,
                _ => 1,
            };
        }

        let field = parts[0];
        let remaining = &parts[1..];

        if let Some(prefix) = field.strip_suffix("[x]")
            && let Value::Object(map) = value
        {
            let matched: Vec<&Value> = map
                .iter()
                .filter(|(k, _)| Self::is_choice_field(k, prefix))
                .map(|(_, v)| v)
                .collect();
            if remaining.is_empty() {
                return matched.len() as u64;
            }
            return matched
                .iter()
                .map(|c| Self::max_count_parts(c, remaining))
                .max()
                .unwrap_or(0);
        }

        match value.get(field) {
            None => 0,
            Some(child) => {
                if remaining.is_empty() {
                    match child {
                        Value::Array(arr) => arr.len() as u64,
                        Value::Null => 0,
                        _ => 1,
                    }
                } else {
                    match child {
                        Value::Array(arr) => arr
                            .iter()
                            .map(|item| Self::max_count_parts(item, remaining))
                            .max()
                            .unwrap_or(0),
                        Value::Object(_) => Self::max_count_parts(child, remaining),
                        _ => 0,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_valid_extension() {
        let resource = json!({
            "resourceType": "Patient",
            "extension": [{
                "url": "http://example.com/extension",
                "valueString": "test"
            }]
        });

        let registry = ProfileRegistry::new();
        assert!(Phase2Validator::validate(&resource, &registry).is_ok());
    }

    #[test]
    fn test_extension_without_url() {
        let resource = json!({
            "resourceType": "Patient",
            "extension": [{
                "valueString": "test"
            }]
        });

        let registry = ProfileRegistry::new();
        assert!(Phase2Validator::validate(&resource, &registry).is_err());
    }

    #[test]
    fn test_extension_without_value() {
        let resource = json!({
            "resourceType": "Patient",
            "extension": [{
                "url": "http://example.com/extension"
            }]
        });

        let registry = ProfileRegistry::new();
        assert!(Phase2Validator::validate(&resource, &registry).is_err());
    }

    #[test]
    fn test_profile_not_found_returns_warning() {
        let resource = json!({
            "resourceType": "Observation",
            "meta": {
                "profile": ["http://example.com/StructureDefinition/Unknown"]
            },
            "status": "final",
            "code": {"coding": [{"system": "http://loinc.org", "code": "12345-6"}]}
        });

        let registry = ProfileRegistry::new();
        let result = Phase2Validator::validate(&resource, &registry);
        assert!(result.is_ok());
        let warnings = result.unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].severity, IssueSeverity::Warning);
    }

    #[test]
    fn test_profile_required_element_missing() {
        let resource = json!({
            "resourceType": "Observation",
            "meta": {
                "profile": ["http://example.com/StructureDefinition/TestProfile"]
            },
            "status": "final",
            "code": {"coding": [{"system": "http://loinc.org", "code": "12345-6"}]}
        });

        let mut registry = ProfileRegistry::new();
        registry.add_profile(json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/TestProfile",
            "snapshot": {
                "element": [
                    {"path": "Observation", "min": 0, "max": "*"},
                    {"path": "Observation.status", "min": 1, "max": "1"},
                    {"path": "Observation.code", "min": 1, "max": "1"},
                    {"path": "Observation.subject", "min": 1, "max": "1"},
                    {"path": "Observation.valueQuantity", "min": 1, "max": "1"}
                ]
            }
        }));

        let result = Phase2Validator::validate(&resource, &registry);
        assert!(result.is_err());
        let outcome = result.unwrap_err();
        // Should have errors for missing subject and valueQuantity
        let errors: Vec<_> = outcome
            .issue
            .iter()
            .filter(|i| i.severity == IssueSeverity::Error)
            .collect();
        assert_eq!(errors.len(), 2);
    }

    #[test]
    fn test_profile_max_cardinality_exceeded() {
        let resource = json!({
            "resourceType": "Observation",
            "meta": {
                "profile": ["http://example.com/StructureDefinition/TestProfile"]
            },
            "status": "final",
            "code": {"coding": [{"system": "http://loinc.org", "code": "12345-6"}]},
            "category": [
                {"coding": [{"code": "a"}]},
                {"coding": [{"code": "b"}]},
                {"coding": [{"code": "c"}]}
            ]
        });

        let mut registry = ProfileRegistry::new();
        registry.add_profile(json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/TestProfile",
            "snapshot": {
                "element": [
                    {"path": "Observation", "min": 0, "max": "*"},
                    {"path": "Observation.status", "min": 1, "max": "1"},
                    {"path": "Observation.code", "min": 1, "max": "1"},
                    {"path": "Observation.category", "min": 0, "max": "2"}
                ]
            }
        }));

        let result = Phase2Validator::validate(&resource, &registry);
        assert!(result.is_err());
        let outcome = result.unwrap_err();
        let cardinality_errors: Vec<_> = outcome
            .issue
            .iter()
            .filter(|i| {
                i.diagnostics
                    .as_ref()
                    .map(|d| d.contains("max cardinality"))
                    .unwrap_or(false)
            })
            .collect();
        assert_eq!(cardinality_errors.len(), 1);
    }

    #[test]
    fn test_nested_max_cardinality_is_per_parent() {
        // Two sibling items, each carrying exactly one linkId, must NOT be flagged
        // as exceeding `item.linkId` max=1 — the constraint applies per item, not
        // to the sum across items.
        let resource = json!({
            "resourceType": "QuestionnaireResponse",
            "meta": {
                "profile": ["http://example.com/StructureDefinition/QRProfile"]
            },
            "status": "completed",
            "item": [
                {"linkId": "1", "text": "Q1"},
                {"linkId": "2", "text": "Q2"}
            ]
        });

        let mut registry = ProfileRegistry::new();
        registry.add_profile(json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/QRProfile",
            "snapshot": {
                "element": [
                    {"path": "QuestionnaireResponse", "min": 0, "max": "*"},
                    {"path": "QuestionnaireResponse.status", "min": 1, "max": "1"},
                    {"path": "QuestionnaireResponse.item", "min": 0, "max": "*"},
                    {"path": "QuestionnaireResponse.item.linkId", "min": 1, "max": "1"},
                    {"path": "QuestionnaireResponse.item.text", "min": 0, "max": "1"}
                ]
            }
        }));

        let result = Phase2Validator::validate(&resource, &registry);
        if let Err(outcome) = result {
            let cardinality_errors: Vec<_> = outcome
                .issue
                .iter()
                .filter(|i| {
                    i.diagnostics
                        .as_ref()
                        .map(|d| d.contains("max cardinality"))
                        .unwrap_or(false)
                })
                .collect();
            assert!(
                cardinality_errors.is_empty(),
                "per-parent max cardinality should not be summed across siblings: {:?}",
                cardinality_errors
            );
        }
    }

    #[test]
    fn test_required_child_under_absent_optional_parent_is_ok() {
        // US Core Patient pattern: telecom is optional (min 0) but telecom.system
        // is min 1. A Patient with no telecom at all must NOT be rejected.
        let resource = json!({
            "resourceType": "Patient",
            "meta": {"profile": ["http://example.com/StructureDefinition/PatientProfile"]},
            "name": [{"family": "Moreau"}]
        });
        let mut registry = ProfileRegistry::new();
        registry.add_profile(json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/PatientProfile",
            "snapshot": {"element": [
                {"path": "Patient", "min": 0, "max": "*"},
                {"path": "Patient.telecom", "min": 0, "max": "*"},
                {"path": "Patient.telecom.system", "min": 1, "max": "1"},
                {"path": "Patient.telecom.value", "min": 1, "max": "1"}
            ]}
        }));
        let result = Phase2Validator::validate(&resource, &registry);
        assert!(result.is_ok(), "absent optional parent must not trigger child min: {:?}", result.err());
    }

    #[test]
    fn test_required_child_present_but_incomplete_is_rejected() {
        // When telecom IS present, each instance must carry system+value.
        let resource = json!({
            "resourceType": "Patient",
            "meta": {"profile": ["http://example.com/StructureDefinition/PatientProfile"]},
            "telecom": [{"value": "555-1234"}]  // missing required `system`
        });
        let mut registry = ProfileRegistry::new();
        registry.add_profile(json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/PatientProfile",
            "snapshot": {"element": [
                {"path": "Patient", "min": 0, "max": "*"},
                {"path": "Patient.telecom", "min": 0, "max": "*"},
                {"path": "Patient.telecom.system", "min": 1, "max": "1"}
            ]}
        }));
        let result = Phase2Validator::validate(&resource, &registry);
        assert!(result.is_err(), "present parent missing a required child must be rejected");
    }

    #[test]
    fn test_per_parent_min_flags_only_the_deficient_instance() {
        // Two telecoms, one missing system → still a violation (per-parent).
        let resource = json!({
            "resourceType": "Patient",
            "meta": {"profile": ["http://example.com/StructureDefinition/PatientProfile"]},
            "telecom": [
                {"system": "phone", "value": "1"},
                {"value": "2"}
            ]
        });
        let mut registry = ProfileRegistry::new();
        registry.add_profile(json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/PatientProfile",
            "snapshot": {"element": [
                {"path": "Patient", "min": 0, "max": "*"},
                {"path": "Patient.telecom", "min": 0, "max": "*"},
                {"path": "Patient.telecom.system", "min": 1, "max": "1"}
            ]}
        }));
        assert!(Phase2Validator::validate(&resource, &registry).is_err());
    }

    #[test]
    fn test_choice_element_cardinality() {
        // A required `value[x]` satisfied by a concrete type (valueQuantity)
        // must count as present, not be reported missing.
        let resource = json!({
            "resourceType": "Observation",
            "meta": {"profile": ["http://example.com/StructureDefinition/ValueProfile"]},
            "status": "final",
            "valueQuantity": {"value": 10, "unit": "mg"}
        });

        let mut registry = ProfileRegistry::new();
        registry.add_profile(json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/ValueProfile",
            "snapshot": {
                "element": [
                    {"path": "Observation", "min": 0, "max": "*"},
                    {"path": "Observation.status", "min": 1, "max": "1"},
                    {"path": "Observation.value[x]", "min": 1, "max": "1"}
                ]
            }
        }));

        let result = Phase2Validator::validate(&resource, &registry);
        if let Err(outcome) = result {
            let errs: Vec<_> = outcome
                .issue
                .iter()
                .filter(|i| i.severity == IssueSeverity::Error)
                .collect();
            assert!(errs.is_empty(), "value[x] satisfied by valueQuantity should not error: {:?}", errs);
        }
    }

    #[test]
    fn test_profile_must_support_warning() {
        let resource = json!({
            "resourceType": "Observation",
            "meta": {
                "profile": ["http://example.com/StructureDefinition/TestProfile"]
            },
            "status": "final",
            "code": {"coding": [{"system": "http://loinc.org", "code": "12345-6"}]}
        });

        let mut registry = ProfileRegistry::new();
        registry.add_profile(json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/TestProfile",
            "snapshot": {
                "element": [
                    {"path": "Observation", "min": 0, "max": "*"},
                    {"path": "Observation.status", "min": 1, "max": "1"},
                    {"path": "Observation.code", "min": 1, "max": "1"},
                    {"path": "Observation.category", "min": 0, "max": "*", "mustSupport": true}
                ]
            }
        }));

        let result = Phase2Validator::validate(&resource, &registry);
        // Should be Ok since mustSupport is only a warning
        assert!(result.is_ok());
        let warnings = result.unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].severity, IssueSeverity::Warning);
        assert!(warnings[0]
            .diagnostics
            .as_ref()
            .unwrap()
            .contains("must-support"));
    }

    #[test]
    fn test_profile_all_required_present() {
        let resource = json!({
            "resourceType": "Observation",
            "meta": {
                "profile": ["http://example.com/StructureDefinition/TestProfile"]
            },
            "status": "final",
            "code": {"coding": [{"system": "http://loinc.org", "code": "12345-6"}]},
            "subject": {"reference": "Patient/123"}
        });

        let mut registry = ProfileRegistry::new();
        registry.add_profile(json!({
            "resourceType": "StructureDefinition",
            "url": "http://example.com/StructureDefinition/TestProfile",
            "snapshot": {
                "element": [
                    {"path": "Observation", "min": 0, "max": "*"},
                    {"path": "Observation.status", "min": 1, "max": "1"},
                    {"path": "Observation.code", "min": 1, "max": "1"},
                    {"path": "Observation.subject", "min": 1, "max": "1"}
                ]
            }
        }));

        let result = Phase2Validator::validate(&resource, &registry);
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    #[test]
    fn test_count_nested_path() {
        let resource = json!({
            "code": {
                "coding": [
                    {"system": "http://loinc.org", "code": "12345-6"}
                ]
            }
        });

        assert_eq!(Phase2Validator::count_element(&resource, "code.coding"), 1);
        assert_eq!(Phase2Validator::count_element(&resource, "code"), 1);
        assert_eq!(Phase2Validator::count_element(&resource, "subject"), 0);
    }
}
