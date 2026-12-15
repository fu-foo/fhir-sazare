//! Does one resource match a parameter? Answered from the values the index
//! builder extracts from the resource, by the rules the index answers a
//! search with (design/smart-authorization.md, 6.1).
//!
//! What a token's scope allows is a search (`patient/Observation.rs?category=…`).
//! A search answers it from the index, which holds a resource's current
//! version only; a read, an older version or a resource not yet stored is
//! judged here. Two ways to one answer is how they come apart, so this
//! judges only what the differential tests compare with the index and the
//! reference model (`differential_tests.rs`): a token parameter with one
//! plain value. Anything else is an error, and the caller grants nothing.

use sazare_core::search_param::{prefixed_alternatives, token_parts};
use sazare_core::{SearchParamType, SearchParameter};

/// A resource's extracted values: `(parameter, kind, value, system)`, as
/// `IndexBuilder::extract_indices_with_registry` gives them.
pub type Entry = (String, String, String, Option<String>);

/// Whether [`matches_all`] can judge `p`, or why not: a token parameter of
/// the resource's own (no `_` parameter), no modifier, one value.
pub fn judged(p: &SearchParameter) -> Result<(), String> {
    if p.param_type != SearchParamType::Token {
        return Err(format!("'{}' is not a token parameter", p.name));
    }
    if p.name.starts_with('_') {
        return Err(format!("'{}' is not a parameter of the resource's own", p.name));
    }
    if let Some(m) = &p.modifier {
        return Err(format!("'{}:{m}' has a modifier", p.name));
    }
    if p.prefix.is_some() {
        return Err(format!("'{}' has a prefix", p.name));
    }
    match prefixed_alternatives(p).as_slice() {
        [(None, v)] if !v.is_empty() => Ok(()),
        [] => Err(format!("'{}' has no value", p.name)),
        _ => Err(format!("'{}' has more than one value", p.name)),
    }
}

/// Whether a resource with these extracted values matches every parameter.
/// An error when one of them can't be judged ([`judged`]), or when the
/// resource's values for it aren't a token's.
pub fn matches_all(entries: &[Entry], params: &[SearchParameter]) -> Result<bool, String> {
    for p in params {
        judged(p)?;
        let alternatives = prefixed_alternatives(p);
        let (system, code) = token_parts(&alternatives[0].1);
        let mut found = false;
        for (name, kind, value, value_system) in entries {
            if *name != p.name {
                continue;
            }
            if kind != "token" {
                return Err(format!("'{}' is indexed as {kind}, not as a token", p.name));
            }
            found |= match (&system, code.as_str()) {
                // `system|`: any code of the system.
                (Some(s), "") => value_system.as_deref() == Some(s.as_str()),
                // `|code`: the code with no system.
                (Some(s), c) if s.is_empty() => value == c && value_system.is_none(),
                (Some(s), c) => value == c && value_system.as_deref() == Some(s.as_str()),
                (None, c) => value == c,
            };
        }
        if !found {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(name: &str, value: &str) -> SearchParameter {
        SearchParameter { name: name.into(), value: value.into(), modifier: None, prefix: None, param_type: SearchParamType::Token }
    }

    fn entry(name: &str, kind: &str, value: &str, system: Option<&str>) -> Entry {
        (name.into(), kind.into(), value.into(), system.map(str::to_string))
    }

    /// The four forms of a token value, and every parameter must hold.
    #[test]
    fn a_token_is_matched_by_code_and_system() {
        let e = [entry("category", "token", "laboratory", Some("urn:cat")), entry("status", "token", "final", None)];
        for (value, matches) in [
            ("laboratory", true),
            ("urn:cat|laboratory", true),
            ("urn:cat|", true),
            ("urn:other|laboratory", false),
            ("urn:other|", false),
            ("|laboratory", false),
            ("Laboratory", false),
            ("lab", false),
        ] {
            assert_eq!(matches_all(&e, &[token("category", value)]), Ok(matches), "{value}");
        }
        assert_eq!(matches_all(&e, &[token("status", "|final")]), Ok(true));
        assert_eq!(matches_all(&e, &[token("category", "laboratory"), token("status", "final")]), Ok(true));
        assert_eq!(matches_all(&e, &[token("category", "laboratory"), token("status", "amended")]), Ok(false));
        assert_eq!(matches_all(&e, &[token("code", "x")]), Ok(false), "no value at all");
        assert_eq!(matches_all(&e, &[]), Ok(true));
    }

    /// What isn't a token parameter with one plain value is not judged.
    #[test]
    fn what_the_tests_do_not_cover_is_an_error() {
        let e = [entry("category", "token", "laboratory", None), entry("date", "date", "2020", None)];
        let with = |f: fn(&mut SearchParameter)| {
            let mut p = token("category", "laboratory");
            f(&mut p);
            matches_all(&e, &[p])
        };
        assert!(with(|p| p.modifier = Some("not".into())).is_err());
        assert!(with(|p| p.modifier = Some("missing".into())).is_err());
        assert!(with(|p| p.prefix = Some("ne".into())).is_err());
        assert!(with(|p| p.value = "laboratory,survey".into()).is_err());
        assert!(with(|p| p.value = "".into()).is_err());
        assert!(with(|p| p.value = " , ".into()).is_err());
        assert!(with(|p| p.param_type = SearchParamType::String).is_err());
        assert!(with(|p| p.name = "_tag".into()).is_err());
        // An escaped comma is one value.
        assert_eq!(with(|p| p.value = r"a\,b".into()), Ok(false));
        // A parameter said to be a token whose values were indexed otherwise.
        assert!(matches_all(&e, &[token("date", "2020")]).is_err());
    }
}
