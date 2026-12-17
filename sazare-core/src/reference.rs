//! References in a resource.

use serde_json::Value;

/// The conditional references in `resource` (`Patient?identifier=urn:mrn|42`,
/// R4 http.html#trules), each once: a reference whose text is an R4 type, a
/// `?` and a query. Stored as written, nothing could follow them.
pub fn conditional_references(resource: &Value) -> Vec<String> {
    fn collect(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(map) => {
                if let Some(r) = map.get("reference").and_then(|r| r.as_str())
                    && let Some((t, q)) = r.split_once('?')
                    && !q.is_empty()
                    && crate::r4_types::is_resource_type(t)
                    && !out.iter().any(|o| o == r)
                {
                    out.push(r.to_string());
                }
                map.values().for_each(|v| collect(v, out));
            }
            Value::Array(a) => a.iter().for_each(|v| collect(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    collect(resource, &mut out);
    out
}

/// A reference as R4 lets one be written (references.html#literal), read
/// one way: what a reader counting steps from the front and one counting
/// from the end both take it for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written<'a> {
    /// `Type/id`, with or without a base before it (`http(s)://…/`) and
    /// `/_history/<version>` after it: an R4 type and an id, nothing else.
    Resource { resource_type: &'a str, id: &'a str },
    /// `#id` (a contained resource), or `#` alone (the container).
    Contained(&'a str),
    /// `urn:uuid:<uuid>` or `urn:oid:<oid>`.
    Urn,
}

/// Read `reference`: `None` for anything that is not one of the forms of
/// [`Written`], to the letter. Something after the id (`Patient/1/x`,
/// `Patient/1/`), around the type (` Patient/1`, `Patient//1`,
/// `patient/1`), a query or a fragment, an id alone: none is a form. Such a
/// text is read differently by different readers (the search index takes
/// the first two steps of `Patient/1/x`, a reader of the last two takes
/// `1/x`), so whoever judges by what a reference names takes only these.
pub fn written(reference: &str) -> Option<Written<'_>> {
    let id_shaped = |s: &str| !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.');
    if let Some(local) = reference.strip_prefix('#') {
        return (local.is_empty() || id_shaped(local)).then_some(Written::Contained(local));
    }
    if let Some(uuid) = reference.strip_prefix("urn:uuid:") {
        let shaped = uuid.len() == 36
            && uuid.bytes().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == b'-' } else { c.is_ascii_hexdigit() });
        return shaped.then_some(Written::Urn);
    }
    if let Some(oid) = reference.strip_prefix("urn:oid:") {
        let arcs: Vec<&str> = oid.split('.').collect();
        let shaped = arcs.len() >= 2
            && matches!(arcs[0], "0" | "1" | "2")
            && arcs.iter().all(|a| !a.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && (*a == "0" || !a.starts_with('0')));
        return shaped.then_some(Written::Urn);
    }
    let path = match reference.strip_prefix("https://").or_else(|| reference.strip_prefix("http://")) {
        // A base: a host and any steps, of visible characters that end no
        // path (no space, query or fragment), each step something.
        Some(rest) => {
            if rest.bytes().any(|c| !c.is_ascii_graphic() || matches!(c, b'?' | b'#' | b'\\')) {
                return None;
            }
            let steps: Vec<&str> = rest.split('/').collect();
            let own = if steps.len() >= 5 && steps[steps.len() - 2] == "_history" { 4 } else { 2 };
            // (No `_history` among the base's steps: a reader that cuts a
            // version off at the first `/_history/` would take what stands
            // before it, `p2` of `https://x/Patient/p2/_history/Practitioner/b`.)
            if steps.len() < own + 1 || steps[..steps.len() - own].iter().any(|s| s.is_empty() || *s == "_history") {
                return None;
            }
            steps[steps.len() - own..].to_vec()
        }
        None => reference.split('/').collect(),
    };
    match path.as_slice() {
        [resource_type, id] | [resource_type, id, "_history", _] if crate::r4_types::is_resource_type(resource_type) && id_shaped(id) => {
            if let [.., version] = path.as_slice()
                && path.len() == 4
                && !id_shaped(version)
            {
                return None;
            }
            Some(Written::Resource { resource_type, id })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn finds_each_conditional_reference_once() {
        let r = json!({"resourceType": "Observation",
            "subject": {"reference": "Patient?identifier=urn:mrn|1"},
            "performer": [{"reference": "Patient?identifier=urn:mrn|1"}, {"reference": "Practitioner/p"},
                          {"reference": "Foo?x=1"}, {"reference": "Patient?"}]});
        assert_eq!(super::conditional_references(&r), ["Patient?identifier=urn:mrn|1"]);
    }

    /// The forms of a reference, and what is none of them.
    #[test]
    fn a_reference_is_one_of_its_forms_to_the_letter() {
        use super::{Written, written};
        let patient = |id| Some(Written::Resource { resource_type: "Patient", id });
        for form in ["Patient/a", "Patient/a/_history/3", "https://fhir.example/base/Patient/a", "http://x/Patient/a/_history/3", "https://x:8443/a/b/c/Patient/a"] {
            assert_eq!(written(form), patient("a"), "{form}");
        }
        // Read from the end, as it is stored: the last resource of the path.
        assert_eq!(written("https://x/Patient/a/Practitioner/b"), Some(Written::Resource { resource_type: "Practitioner", id: "b" }));
        assert_eq!(written("https://x/Patient/a/_history/Practitioner"), patient("a"));
        assert_eq!(written("https://x/Patient/a/_history/Practitioner/b"), None);
        assert_eq!(written("https://x/_history/Patient/a"), None);
        assert_eq!(written("https://x/Patient/a/_history/1/_history/2"), None);
        assert_eq!(written("#a"), Some(Written::Contained("a")));
        assert_eq!(written("#"), Some(Written::Contained("")));
        assert_eq!(written("urn:uuid:0f8fad5b-d9cb-469f-a165-70867728950e"), Some(Written::Urn));
        assert_eq!(written("urn:oid:1.2.840.113619.2.62"), Some(Written::Urn));
        for none in [
            "", "a", "Patient", "Patient/", "/Patient/a", "Patient/a/", "Patient/a//", "Patient/a/x", "Patient/a/_history", "Patient/a/_history/",
            "Patient/a/_history/1/x", "Patient/a/$everything", " Patient/a", "Patient/a ", "Patient/a\n", "Patient//a", "Patient/./a", "patient/a", "PATIENT/a",
            "NoType/a", "Patient/a?x=1", "Patient/a#x", "Patient?identifier=1", "Patient/a b", "Patient/a_b", "Patient/%61",
            "https://x/Patient/a/x", "https://x/Patient/a/", "https://x//Patient/a", "https:///Patient/a", "https://Patient/a", "https://x/Patient/a?x", "https://x/Patient/a#x",
            "https://x y/Patient/a", "ftp://x/Patient/a", "HTTPS://x/Patient/a", "//x/Patient/a", "https://x/Patient?identifier=1",
            "#a/Patient/b", "# a", "urn:uuid:1", "urn:uuid:0f8fad5b-d9cb-469f-a165-70867728950e/Patient/a", "urn:oid:1", "urn:oid:1.02", "urn:oid:3.1", "urn:oid:1.2/Patient/a", "urn:isbn:1",
        ] {
            assert_eq!(written(none), None, "{none:?}");
        }
    }
}
