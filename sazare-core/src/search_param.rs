use crate::search_param_registry::SearchParamRegistry;

/// FHIR search query parsed from HTTP query parameters
#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub parameters: Vec<SearchParameter>,
    pub chain_parameters: Vec<ChainParameter>,
    pub has_parameters: Vec<HasParameter>,
    pub include: Vec<String>,
    pub revinclude: Vec<String>,
    pub count: Option<usize>,
    pub offset: Option<usize>,
    pub summary: Option<SummaryMode>,
    pub elements: Vec<String>,
    /// `_sort` keys in priority order.
    pub sort: Vec<SortKey>,
    /// `_total=none` — leave `Bundle.total` out (`estimate`/`accurate` and
    /// absence all include it).
    pub omit_total: bool,
    /// A limit on what may match, beside the criteria: every parameter of at
    /// least one group (the groups joined by OR, a group's parameters by
    /// AND). Never parsed from a request: the server sets it from what a
    /// token's scopes allow (design/smart-authorization.md, 6.1: a grant's
    /// terms). `None`: no limit. `Some` of no group: nothing matches. A group
    /// of no parameter: everything does.
    pub any_of: Option<Vec<Vec<SearchParameter>>>,
    /// [`SearchQuery::any_of`] for the other types the query goes through:
    /// the resources a chain follows a reference to, at each hop, and the
    /// resources a `_has` looks back from, by their type. Only those within
    /// the type's limit count, so a chain or a `_has` tells nothing of the
    /// rest. A type not named has no limit. Set by the server, as `any_of`.
    pub through: std::collections::HashMap<String, Vec<Vec<SearchParameter>>>,
}

/// One `_sort` key: a search parameter name (or `_id` / `_lastUpdated`),
/// descending when written with a leading `-`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortKey {
    pub name: String,
    pub descending: bool,
    /// The parameter's type, when the parse knew the resource type and the
    /// registry has the name (`None` for `_id`, `_lastUpdated`).
    pub param_type: Option<SearchParamType>,
}

/// A reverse-chained `_has` search parameter (one level).
///
/// `Patient?_has:Observation:patient:code=1234-5` reads as "Patients that are
/// referenced by an Observation whose `code` is 1234-5". It is the mirror image
/// of a forward chain: instead of filtering the searched type by a property of
/// what it points to, it filters the searched type by a property of resources
/// that point *at* it.
#[derive(Debug, Clone)]
pub struct HasParameter {
    /// The resource type that holds the back-reference (e.g. "Observation").
    pub source_type: String,
    /// The reference parameter on the source pointing back at the searched type
    /// (e.g. "patient").
    pub reference_param: String,
    /// The search parameter applied to the source type (e.g. "code").
    pub target_param: String,
    /// The value the source's `target_param` must match.
    pub value: String,
    /// Inferred type of `target_param` on the source resource.
    pub target_param_type: SearchParamType,
}

/// A chained search parameter. One level: `subject:Patient.name=Doe`.
/// Multi-level: `subject:Patient.organization:Organization.name=Acme` — the
/// `links` walk references outward from the source resource, and the terminal
/// `target_param`/`value` apply to the final target type.
#[derive(Debug, Clone)]
pub struct ChainParameter {
    /// Reference hops from the source resource outward (always at least one).
    pub links: Vec<ChainLink>,
    /// The search parameter on the final target resource (e.g. "name")
    pub target_param: String,
    /// The search value (e.g. "Doe")
    pub value: String,
    /// Inferred type of the terminal parameter
    pub target_param_type: SearchParamType,
}

/// One reference hop within a chained search.
#[derive(Debug, Clone)]
pub struct ChainLink {
    /// The reference parameter on the current resource (e.g. "subject")
    pub reference_param: String,
    /// The resource type it points to (e.g. "Patient")
    pub target_type: String,
}

/// _summary parameter modes
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SummaryMode {
    True,
    False,
    Text,
    Count,
    Data,
}

/// A single search parameter
#[derive(Debug, Clone)]
pub struct SearchParameter {
    pub name: String,
    pub value: String,
    pub modifier: Option<String>,
    pub prefix: Option<String>,  // For date searches: ge, le, gt, lt, eq
    pub param_type: SearchParamType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchParamType {
    Token,    // identifier, code
    String,   // name, family
    Date,     // birthdate, date
    Reference, // subject, patient
    Number,   // _count, _offset
    Quantity, // value-quantity: [prefix]number[|system|code]
}

impl SearchQuery {
    /// Parse search query from URL query string
    pub fn parse(query_string: &str) -> Result<Self, String> {
        Self::parse_for_resource(query_string, None)
    }

    /// Parse with resource_type context, allowing the registry to provide
    /// resource-specific param-type inference (e.g. PractitionerRole.specialty
    /// is Token, but the bare-name heuristic returns String).
    pub fn parse_for_resource(query_string: &str, resource_type: Option<&str>) -> Result<Self, String> {
        Self::parse_with_registry(query_string, resource_type, default_registry())
    }

    /// Parse against a specific registry — the server's runtime one, which
    /// also holds custom SearchParameters loaded from `searchparameters/`, so
    /// their declared type (date, token, …) drives prefix parsing and the
    /// index lookup instead of the name heuristic.
    pub fn parse_with_registry(
        query_string: &str,
        resource_type: Option<&str>,
        registry: &SearchParamRegistry,
    ) -> Result<Self, String> {
        let mut parameters = Vec::new();
        let mut chain_parameters = Vec::new();
        let mut has_parameters = Vec::new();
        let mut include = Vec::new();
        let mut revinclude = Vec::new();
        let mut count = None;
        let mut offset = None;
        let mut summary = None;
        let mut elements = Vec::new();
        let mut sort = Vec::new();
        let mut omit_total = false;

        if query_string.is_empty() {
            return Ok(Self {
                parameters,
                chain_parameters,
                has_parameters,
                include,
                revinclude,
                count,
                offset,
                summary,
                elements,
                sort,
                omit_total,
                any_of: None,
                through: Default::default(),
            });
        }

        // Parse query parameters
        for pair in query_string.split('&') {
            let parts: Vec<&str> = pair.splitn(2, '=').collect();
            if parts.len() != 2 {
                // `a=1&&b=2` or a trailing `&` leaves an empty pair: nothing was asked.
                if pair.is_empty() {
                    continue;
                }
                // A name with no `=` was dropped, and the search answered as if
                // it weren't there: `?noSuchParam` matched everything, and so did
                // a POST _search whose body wasn't a form (a JSON body is one
                // such "name").
                let name = decode_query_value(pair, false).unwrap_or_else(|_| pair.to_string());
                return Err(format!("'{name}' has no value: a search parameter is name=value"));
            }

            let key = decode_query_value(parts[0], false)?;
            // Kept raw so date values can be decoded with a literal `+`
            // once the parameter type is known (see `decode_query_value`).
            let raw_value = parts[1];
            // search.html: "Empty parameters are not an error - they are just
            // ignored by the server." `family=` asked for nothing (it matched
            // only resources with an empty family, so none). A name with no `=`
            // at all is refused above: a body that wasn't a form reads as one.
            if raw_value.is_empty() {
                continue;
            }
            let value = decode_query_value(raw_value, false)?;
            // No FHIR value has a NUL (full-text search would fail on one).
            if value.contains('\0') || key.contains('\0') {
                return Err(format!("'{key}': a search value may not contain a NUL character"));
            }

            // A chain without types (`subject.family`, FHIR's own form): each
            // hop's type from what the reference may point to.
            let key = match resource_type {
                Some(rt) if !key.starts_with('_') && key.contains('.') => {
                    type_untyped_chain(rt, &key, registry)?
                }
                _ => key,
            };

            // Reverse chain: `_has:Type:reference-param:search-param=value`.
            // Parsed before the generic `_`-prefixed skip below so it isn't
            // dropped as an unsupported result parameter.
            if key.starts_with("_has:") {
                match parse_has(&key, raw_value, registry) {
                    Some(has) => has_parameters.push(has),
                    None => {
                        return Err(format!(
                            "'{key}' is not a reverse chain this server supports: expected \
                             _has:Type:reference-param:search-param (one level, no modifier)"
                        ));
                    }
                }
                continue;
            }

            // Handle special parameters
            if key == "_include" {
                include.push(value.to_string());
                continue;
            }

            if key == "_revinclude" {
                revinclude.push(value.to_string());
                continue;
            }

            if key == "_count" {
                count = Some(value.trim().parse().map_err(|_| format!("Invalid _count '{value}': expected a number"))?);
                continue;
            }

            if key == "_offset" {
                offset = Some(value.trim().parse().map_err(|_| format!("Invalid _offset '{value}': expected a number"))?);
                continue;
            }

            if key == "_summary" {
                summary = match value.as_ref() {
                    "true" => Some(SummaryMode::True),
                    "false" => Some(SummaryMode::False),
                    "text" => Some(SummaryMode::Text),
                    "count" => Some(SummaryMode::Count),
                    "data" => Some(SummaryMode::Data),
                    _ => return Err(format!("Invalid _summary '{value}': expected true, false, text, data or count")),
                };
                continue;
            }

            if key == "_total" {
                omit_total = match value.trim() {
                    "none" => true,
                    "estimate" | "accurate" => false,
                    _ => return Err(format!("Invalid _total '{value}': expected none, estimate or accurate")),
                };
                continue;
            }

            if key == "_sort" {
                for k in value.split(',').map(str::trim).filter(|k| !k.is_empty()) {
                    let (name, descending) = match k.strip_prefix('-') {
                        Some(rest) => (rest, true),
                        None => (k, false),
                    };
                    let param_type = resource_type.and_then(|rt| registry.lookup_param_type(rt, name));
                    sort.push(SortKey { name: name.to_string(), descending, param_type });
                }
                continue;
            }

            if key == "_elements" {
                elements = value.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                continue;
            }

            // Formatting only (JSON is the one format).
            if key == "_format" || key == "_pretty" {
                continue;
            }

            // Any other `_` parameter is a search filter this server has
            // (`_id`, `_tag`, … with their modifiers) or an error: ignoring
            // `_filter`, `_list`, `_contained`, `_include:iterate`, … would
            // answer a broader search than the one asked.
            let base = key.split(':').next().unwrap_or(&key);
            if key.starts_with('_') && !UNDERSCORE_SEARCH_PARAMS.contains(&base) {
                return Err(format!(
                    "'{key}' is not supported by this server. Search with the parameters listed in \
                     GET /metadata, and _count, _offset, _sort, _total, _summary, _elements, _include, \
                     _revinclude, _has."
                ));
            }

            // Parse parameter name and modifier
            let (param_name, modifier) = if let Some(idx) = key.find(':') {
                let (name, mod_part) = key.split_at(idx);
                (name.to_string(), Some(mod_part[1..].to_string()))
            } else {
                (key.to_string(), None)
            };

            // Detect chain search: modifier contains "." (e.g. "Patient.name",
            // or multi-level "Patient.organization:Organization.name").
            if let Some(ref mod_str) = modifier
                && mod_str.contains('.')
                && let Some(chain) = parse_chain(&param_name, mod_str, raw_value, registry)
            {
                // Each hop is a search plus a reference lookup; an unbounded
                // chain lets one request do unbounded work.
                if chain.links.len() > MAX_CHAIN_DEPTH {
                    return Err(format!(
                        "Chained search '{key}' has {} levels; at most {MAX_CHAIN_DEPTH} are supported",
                        chain.links.len()
                    ));
                }
                chain_parameters.push(chain);
                continue;
            }

            // Infer parameter type from name (registry-aware when resource_type is provided)
            let param_type = infer_with_registry(registry, resource_type, &param_name);

            if alternatives(&value).len() > MAX_ALTERNATIVES {
                return Err(format!(
                    "'{param_name}' has {} comma-separated values; at most {MAX_ALTERNATIVES} are supported (split the search)",
                    alternatives(&value).len()
                ));
            }

            // A reference's type modifier (`subject:Patient=123`) is the
            // typed reference `Patient/123`.
            let (modifier, value) = match modifier {
                Some(m) if param_type == SearchParamType::Reference && m.starts_with(|c: char| c.is_ascii_uppercase()) => {
                    let typed = alternatives(&value)
                        .iter()
                        .map(|v| if v.contains('/') { v.to_string() } else { format!("{m}/{v}") })
                        .collect::<Vec<_>>()
                        .join(",");
                    (None, typed)
                }
                m => (m, value),
            };
            // Modifiers this server applies; any other would be ignored, and
            // the search answered as if it weren't there.
            if let Some(m) = modifier.as_deref() {
                // :not is R4's on tokens only ("reverse the code matching
                // described in the paragraph above"): on a number, date,
                // quantity or string it would be sazare's own, answered
                // differently by other servers.
                let supported = match m {
                    "missing" => true,
                    "not" => param_type == SearchParamType::Token,
                    "exact" | "contains" => param_type == SearchParamType::String,
                    _ => false,
                };
                if !supported {
                    return Err(format!(
                        "The modifier ':{m}' on '{param_name}' is not supported by this server \
                         (supported: :missing; :not on tokens, as R4 defines it; :exact and :contains \
                         on strings; a resource type on references, e.g. subject:Patient)"
                    ));
                }
            }

            // Parse date prefix (ge, le, gt, lt, eq)
            let (prefix, actual_value) = if param_type == SearchParamType::Date {
                let (prefix, date) = parse_date_prefix(&decode_query_value(raw_value, true)?);
                // Each alternative (with its own prefix) must be a date: one
                // that isn't would match nothing, silently.
                if modifier.as_deref() != Some("missing") {
                    let alts = alternatives(&date);
                    if alts.is_empty() || alts.iter().any(|d| crate::date::fhir_date_range(&parse_date_prefix(d).1).is_none()) {
                        return Err(format!(
                            "Invalid date '{date}' for parameter '{param_name}': expected YYYY, YYYY-MM, YYYY-MM-DD or a dateTime"
                        ));
                    }
                }
                (prefix, date)
            } else if param_type == SearchParamType::Number {
                let (prefix, number) = parse_number_prefix(&value);
                // Reject at parse time (a 400), comma-separated alternatives
                // each checked (each with its own prefix); `:missing` takes
                // true/false instead.
                let alts = alternatives(&number);
                if modifier.as_deref() != Some("missing")
                    && (alts.is_empty() || alts.iter().any(|n| parse_number_prefix(n).1.trim().parse::<f64>().ok().is_none_or(|x| !x.is_finite())))
                {
                    return Err(format!("Invalid number '{value}' for parameter '{param_name}'"));
                }
                (prefix, number)
            } else if param_type == SearchParamType::Quantity {
                // `[prefix]number[|system|code]`: the number is checked here
                // (a 400), the system and code are matched by the index.
                // With pipes it is `number|system|code`: one pipe (`5.4|mg`,
                // a token habit) would silently match nothing.
                let (prefix, rest) = parse_number_prefix(&value);
                let alts = alternatives(&rest);
                if modifier.as_deref() != Some("missing")
                    && (alts.is_empty() || alts.iter().any(|q| {
                        !quantity_well_formed(&parse_number_prefix(q).1)
                    }))
                {
                    return Err(format!(
                        "Invalid quantity '{value}' for parameter '{param_name}': expected [prefix]number, number|system|code or number||code"
                    ));
                }
                (prefix, rest)
            } else {
                (None, value.to_string())
            };

            parameters.push(SearchParameter {
                name: param_name,
                value: actual_value,
                modifier,
                prefix,
                param_type,
            });
        }

        check_chains(&chain_parameters, &has_parameters, resource_type, registry)?;

        // A parameter the type doesn't have is refused, wherever a query is read:
        // checked only for a search, a conditional create, update or delete took
        // it as matching nothing (and created a duplicate). Underscore
        // parameters were checked above; a type without a parameter list stays
        // lenient.
        if let Some(rt) = resource_type
            && registry.has_resource_type(rt)
            && let Some(p) = parameters.iter().find(|p| !p.name.starts_with('_') && registry.lookup_param_type(rt, &p.name).is_none())
        {
            return Err(format!(
                "'{}' is not a search parameter this server understands for {rt}. Check the spelling, \
                 or open GET /metadata to see the search parameters {rt} supports.",
                p.name
            ));
        }

        Ok(Self {
            parameters,
            chain_parameters,
            has_parameters,
            include,
            revinclude,
            count,
            offset,
            summary,
            elements,
            sort,
            omit_total,
            any_of: None,
            through: Default::default(),
        })
    }

    /// Get all parameters with a specific name
    pub fn get_params(&self, name: &str) -> Vec<&SearchParameter> {
        self.parameters.iter().filter(|p| p.name == name).collect()
    }
}

/// Most reference hops a chained search may take
/// (`subject:Patient.organization:Organization.partof:Organization.name` is 3).
pub const MAX_CHAIN_DEPTH: usize = 4;

/// Parse a (possibly multi-level) chained search parameter.
///
/// `reference_param` is the first reference param (left of the first `:`), and
/// `modifier` is everything after it, e.g. `Patient.organization:Organization.name`.
/// Each hop has the shape `<TargetType>.<rest>` where `rest` is either another
/// hop (`<ref>:<Type>.…`) or the terminal search param.
/// Chains and `_has` held to the rules of a top-level parameter: every
/// reference parameter and terminal parameter exists on its type, modifiers
/// are ones the index applies, a date is a date. A type the registry has no
/// list for isn't checked.
fn check_chains(
    chains: &[ChainParameter],
    has: &[HasParameter],
    resource_type: Option<&str>,
    registry: &SearchParamRegistry,
) -> Result<(), String> {
    let known = |t: &str| registry.has_resource_type(t);
    let reference_on = |t: &str, p: &str| -> Result<(), String> {
        if known(t) && registry.lookup_param_type(t, p) != Some(SearchParamType::Reference) {
            return Err(format!("'{p}' is not a reference search parameter of {t}"));
        }
        Ok(())
    };
    let terminal = |t: &str, param: &str, value: &str, ty: &SearchParamType| -> Result<(), String> {
        let (name, modifier) = match param.split_once(':') {
            Some((n, m)) => (n, Some(m)),
            None => (param, None),
        };
        let underscore = name.starts_with('_') && UNDERSCORE_SEARCH_PARAMS.contains(&name);
        if known(t) && !underscore && registry.lookup_param_type(t, name).is_none() {
            return Err(format!("'{name}' is not a search parameter of {t}"));
        }
        if let Some(m) = modifier {
            let ok = match m {
                "missing" => true,
                "not" => *ty == SearchParamType::Token,
                "exact" | "contains" => *ty == SearchParamType::String,
                _ => false,
            };
            if !ok {
                return Err(format!("The modifier ':{m}' on '{name}' is not supported in a chain or _has"));
            }
        }
        if modifier != Some("missing") {
            let alts = alternatives(value);
            let bad = match ty {
                SearchParamType::Date => alts.iter().any(|d| crate::date::fhir_date_range(&parse_date_prefix(d).1).is_none()),
                SearchParamType::Number => alts.iter().any(|n| parse_number_prefix(n).1.trim().parse::<f64>().ok().is_none_or(|x| !x.is_finite())),
                SearchParamType::Quantity => alts.iter().any(|q| !quantity_well_formed(&parse_number_prefix(q).1)),
                _ => false,
            };
            if bad || (alts.is_empty() && matches!(ty, SearchParamType::Date | SearchParamType::Number | SearchParamType::Quantity)) {
                return Err(format!("Invalid value '{value}' for '{name}' of {t}"));
            }
        }
        Ok(())
    };
    let too_many = |name: &str, value: &str| -> Result<(), String> {
        let n = alternatives(value).len();
        if n > MAX_ALTERNATIVES {
            return Err(format!("'{name}' has {n} comma-separated values; at most {MAX_ALTERNATIVES} are supported"));
        }
        Ok(())
    };
    for c in chains {
        too_many(&c.target_param, &c.value)?;
        let mut current = resource_type.map(str::to_string);
        for link in &c.links {
            if let Some(t) = &current {
                reference_on(t, &link.reference_param)?;
            }
            if !crate::r4_types::is_resource_type(&link.target_type) {
                return Err(format!("'{}' in a chain is not a FHIR R4 resource type", link.target_type));
            }
            current = Some(link.target_type.clone());
        }
        let last = current.unwrap_or_default();
        terminal(&last, &c.target_param, &c.value, &c.target_param_type)?;
    }
    for h in has {
        too_many(&h.target_param, &h.value)?;
        if !crate::r4_types::is_resource_type(&h.source_type) {
            return Err(format!("_has: '{}' is not a FHIR R4 resource type", h.source_type));
        }
        reference_on(&h.source_type, &h.reference_param).map_err(|e| format!("_has: {e}"))?;
        terminal(&h.source_type, &h.target_param, &h.value, &h.target_param_type).map_err(|e| format!("_has: {e}"))?;
    }
    Ok(())
}

/// `subject.family` → `subject:Patient.family`: each hop without a type gets
/// the one type it may point to that has the next parameter (a reference
/// parameter, for a hop that isn't the last). Typed hops are kept.
/// The `_` parameters that are search filters here (with their modifiers).
pub const UNDERSCORE_SEARCH_PARAMS: &[&str] =
    &["_id", "_lastUpdated", "_profile", "_tag", "_security", "_text", "_content"];

fn type_untyped_chain(resource_type: &str, key: &str, registry: &SearchParamRegistry) -> Result<String, String> {
    let hops: Vec<&str> = key.split('.').collect();
    let mut current = resource_type.to_string();
    let mut out = Vec::with_capacity(hops.len());
    for (i, hop) in hops.iter().enumerate() {
        if i == hops.len() - 1 {
            out.push(hop.to_string());
            break;
        }
        let (param, typed) = match hop.split_once(':') {
            Some((p, t)) => (p, Some(t.to_string())),
            None => (*hop, None),
        };
        let target = match typed {
            Some(t) => t,
            None => {
                let next = hops[i + 1].split(':').next().unwrap_or("");
                let last = i + 1 == hops.len() - 1;
                let Some(targets) = registry.reference_targets(&current, param) else {
                    return Err(format!(
                        "'{key}': the type '{param}' of {current} refers to can't be told; write it: {param}:<Type>.{next}"
                    ));
                };
                let fits: Vec<&str> = targets
                    .iter()
                    .copied()
                    .filter(|t| match registry.lookup_param_type(t, next) {
                        Some(SearchParamType::Reference) => true,
                        Some(_) => last,
                        None => last && next.starts_with('_'),
                    })
                    .collect();
                match fits.as_slice() {
                    [one] => one.to_string(),
                    [] => {
                        return Err(format!(
                            "'{key}': none of the types {current}.{param} refers to ({}) has a parameter '{next}'",
                            targets.join(", ")
                        ));
                    }
                    many => {
                        return Err(format!(
                            "'{key}' is ambiguous: {current}.{param} may refer to {}; name the type, e.g. {param}:{}.{next}",
                            many.join(", "),
                            many[0]
                        ));
                    }
                }
            }
        };
        out.push(format!("{param}:{target}"));
        current = target;
    }
    Ok(out.join("."))
}

fn parse_chain(
    reference_param: &str,
    modifier: &str,
    raw_value: &str,
    registry: &SearchParamRegistry,
) -> Option<ChainParameter> {
    let mut links = Vec::new();
    let mut current_ref = reference_param.to_string();
    let mut rest = modifier;

    loop {
        // Each hop starts with the target type, then '.'.
        let dot = rest.find('.')?;
        let target_type = rest[..dot].to_string();
        if target_type.is_empty() {
            return None;
        }
        let after = &rest[dot + 1..];

        // `after` is a further hop iff it contains "<ref>:<Type>." — i.e. a ':'
        // whose suffix still has a '.'. Otherwise it is the terminal param (a
        // bare param name, possibly with its own ':modifier').
        if let Some(colon) = after.find(':') {
            let post = &after[colon + 1..];
            if post.contains('.') {
                let next_ref = after[..colon].to_string();
                if next_ref.is_empty() {
                    return None;
                }
                links.push(ChainLink { reference_param: current_ref, target_type });
                current_ref = next_ref;
                rest = post;
                continue;
            }
        }

        if after.is_empty() {
            return None;
        }
        // The terminal param belongs to the last hop's target type; look it
        // up there (without any `:modifier`) so custom params resolve too.
        let terminal_name = after.split(':').next().unwrap_or(after);
        let target_param_type = registry
            .lookup_param_type(&target_type, terminal_name)
            .unwrap_or_else(|| infer_param_type(after));
        let value =
            decode_query_value(raw_value, target_param_type == SearchParamType::Date).ok()?;
        links.push(ChainLink { reference_param: current_ref, target_type });
        return Some(ChainParameter {
            links,
            target_param: after.to_string(),
            value,
            target_param_type,
        });
    }
}

/// Parse a one-level `_has` parameter key of the form
/// `_has:<SourceType>:<reference-param>:<search-param>`.
///
/// Nested reverse chains (`_has:…:_has:…`) are not yet supported and return
/// `None` so the parameter is ignored rather than mis-parsed.
fn parse_has(key: &str, raw_value: &str, registry: &SearchParamRegistry) -> Option<HasParameter> {
    // key == "_has:Observation:patient:code"
    let rest = key.strip_prefix("_has:")?;
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let source_type = parts[0];
    let reference_param = parts[1];
    let target_param = parts[2];
    if source_type.is_empty() || reference_param.is_empty() || target_param.is_empty() {
        return None;
    }
    // Nested `_has` (target_param == "_has") is out of scope for now.
    if target_param == "_has" {
        return None;
    }
    let target_param_type = infer_with_registry(registry, Some(source_type), target_param);
    let value = decode_query_value(raw_value, target_param_type == SearchParamType::Date).ok()?;
    Some(HasParameter {
        source_type: source_type.to_string(),
        reference_param: reference_param.to_string(),
        target_param: target_param.to_string(),
        value,
        target_param_type,
    })
}

/// Comma-separated values one parameter may have (each is a term of the SQL).
pub const MAX_ALTERNATIVES: usize = 1000;

/// A string as string search compares it (search.html, "string"): "insensitive
/// to casing and included combining characters, like accents or other
/// diacritical marks. Punctuation and non-significant whitespace (e.g. repeated
/// space characters, tab vs space) should also be ignored." Accents dropped
/// (NFD, combining marks out), case folded by Unicode's CaseFolding (`Straße` is
/// `strasse`, `ﬁ` is `fi`), punctuation out (`O'Brien` is `obrien`), runs of
/// whitespace one space, none at the ends. `José` → `jose`; CJK unchanged.
pub fn fold_string(value: &str) -> String {
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    static PUNCTUATION: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\p{P}").expect("valid"));
    let bare: String = value.nfd().filter(|c| !is_combining_mark(*c)).collect();
    let folded = caseless::default_case_fold_str(&bare);
    let unpunctuated = PUNCTUATION.replace_all(&folded, "");
    unpunctuated.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Percent-decode one query-string key or value. Per
/// `application/x-www-form-urlencoded` (what HTML forms, `curl
/// --data-urlencode` and POST `_search` bodies produce), `+` means a space.
///
/// Date values are the exception: they never contain spaces, but clients
/// often send a timezone offset unencoded (`2024-01-01T10:00:00+09:00`), so
/// for them a `+` is kept literal. `%2B` always decodes to `+`.
fn decode_query_value(raw: &str, plus_is_literal: bool) -> Result<String, String> {
    let spaced;
    let input = if plus_is_literal {
        raw
    } else {
        spaced = raw.replace('+', " ");
        &spaced
    };
    urlencoding::decode(input).map(|s| s.into_owned()).map_err(|e| e.to_string())
}

/// Parse a number prefix (`gt5.4` → (Some("gt"), "5.4")); defaults to `eq`.
/// A prefix only counts if a number follows (digit, sign or decimal point).
pub fn parse_number_prefix(value: &str) -> (Option<String>, String) {
    const PREFIXES: [&str; 9] = ["eq", "ne", "gt", "lt", "ge", "le", "sa", "eb", "ap"];
    for prefix in PREFIXES {
        if let Some(rest) = value.strip_prefix(prefix)
            && rest.chars().next().is_some_and(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
        {
            return (Some(prefix.to_string()), rest.to_string());
        }
    }
    (Some("eq".to_string()), value.to_string())
}

/// `value` split at each `sep` that isn't escaped (search.html, "Escaping
/// Search Parameters": `\,` `\|` `\$` `\\` are the characters, not
/// separators). The pieces keep their escapes, so a piece can be split again
/// (an alternative into `system|code`); [`unescape`] reads a piece as written.
pub fn split_unescaped(value: &str, sep: char) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut chars = value.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == sep {
            pieces.push(&value[start..i]);
            start = i + c.len_utf8();
        }
    }
    pieces.push(&value[start..]);
    pieces
}

/// A piece of a search value as the characters it stands for: `\,` `\|`
/// `\$` `\\` unescaped. Any other backslash is a backslash.
pub fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('\\', Some(&n)) if matches!(n, ',' | '|' | '$' | '\\') => {
                out.push(n);
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

/// A token alternative as `(system, code)`, unescaped: `code` has no system
/// part, `|code` an empty one, `system|` an empty code.
pub fn token_parts(value: &str) -> (Option<String>, String) {
    match split_unescaped(value, '|').split_first() {
        Some((system, rest)) if !rest.is_empty() => (Some(unescape(system)), unescape(&rest.join("|"))),
        _ => (None, unescape(value)),
    }
}

/// The comma-separated alternatives of a value (OR), trimmed, empty ones left
/// out, escapes kept.
fn alternatives(value: &str) -> Vec<&str> {
    split_unescaped(value, ',').into_iter().map(str::trim).filter(|v| !v.is_empty()).collect()
}

/// A quantity value `number[|system|code]`: one piece, or three.
fn quantity_well_formed(value: &str) -> bool {
    let parts = split_unescaped(value, '|');
    matches!(parts.len(), 1 | 3) && parts[0].trim().parse::<f64>().ok().is_some_and(|x| x.is_finite())
}

/// The alternatives of a date, number or quantity parameter, each with its own
/// prefix: the first's was taken off at parse time (`p.prefix`), the others
/// still carry theirs (`ge2020,lt2019`, `gt140,90` — the second is `eq`).
/// Any other parameter: its alternatives, no prefix.
pub fn prefixed_alternatives(p: &SearchParameter) -> Vec<(Option<String>, String)> {
    // Positions before dropping empty ones: in `,lt90` the `lt90` is second
    // and carries its own prefix.
    split_unescaped(&p.value, ',')
        .into_iter()
        .map(str::trim)
        .enumerate()
        .filter(|(_, v)| !v.is_empty())
        .map(|(i, v)| match (&p.param_type, i) {
            (SearchParamType::Date | SearchParamType::Number | SearchParamType::Quantity, 0) => {
                (p.prefix.clone(), v.to_string())
            }
            (SearchParamType::Date, _) => parse_date_prefix(v),
            (SearchParamType::Number | SearchParamType::Quantity, _) => parse_number_prefix(v),
            _ => (None, v.to_string()),
        })
        .collect()
}

/// Parse date prefix from value (ge2020-01-01 -> (Some("ge"), "2020-01-01")).
/// Recognizes all FHIR comparator prefixes: eq, ne, gt, lt, ge, le, sa, eb, ap.
pub fn parse_date_prefix(value: &str) -> (Option<String>, String) {
    const PREFIXES: [&str; 9] = ["eq", "ne", "gt", "lt", "ge", "le", "sa", "eb", "ap"];
    // A prefix only counts if what follows looks like a date (starts with a
    // digit), so a literal value that happens to start with these letters isn't
    // misparsed.
    for prefix in PREFIXES {
        if let Some(rest) = value.strip_prefix(prefix)
            && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return (Some(prefix.to_string()), rest.to_string());
        }
    }
    (Some("eq".to_string()), value.to_string())
}

/// Infer search parameter type from parameter name (backward-compatible, no resource context)
fn infer_param_type(name: &str) -> SearchParamType {
    infer_param_type_for_resource(None, name)
}

/// Infer search parameter type, optionally using resource-specific registry definitions.
/// Falls back to name-based heuristics if no registry match is found.
pub fn infer_param_type_for_resource(resource_type: Option<&str>, name: &str) -> SearchParamType {
    infer_with_registry(default_registry(), resource_type, name)
}

/// The built-in registry (no custom SearchParameters), for callers without a
/// runtime registry at hand.
fn default_registry() -> &'static SearchParamRegistry {
    static DEFAULT_REGISTRY: std::sync::LazyLock<SearchParamRegistry> =
        std::sync::LazyLock::new(SearchParamRegistry::new);
    &DEFAULT_REGISTRY
}

fn infer_with_registry(
    registry: &SearchParamRegistry,
    resource_type: Option<&str>,
    name: &str,
) -> SearchParamType {
    // Try registry lookup if resource_type is provided
    if let Some(rt) = resource_type
        && let Some(pt) = registry.lookup_param_type(rt, name)
    {
        return pt;
    }

    // Fallback: name-based heuristics
    match name {
        "identifier" | "code" | "status" | "gender" | "intent"
        | "vaccine-code" | "clinical-status" | "type" | "category"
        | "priority" | "requisition"
        | "_id" | "_tag" | "_security" => SearchParamType::Token,
        "name" | "family" | "given" | "address" => SearchParamType::String,
        "birthdate" | "date" | "period" | "_lastUpdated" => SearchParamType::Date,
        "subject" | "patient" | "encounter" | "owner"
        | "requester" | "_profile" => SearchParamType::Reference,
        _ => SearchParamType::String,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// search.html's string folding: case (by case folding), accents,
    /// punctuation and extra whitespace.
    #[test]
    fn strings_fold_as_search_html_says() {
        for (a, b) in [("Straße", "strasse"), ("STRASSE", "strasse"), ("Müller", "muller"), ("O'Brien", "obrien"),
                       ("Van  der\tBerg ", "van der berg"), ("ﬁsher", "fisher"), ("Smith-Jones", "smithjones"),
                       ("Quiñones", "quinones"), ("山田", "山田"), ("Ǆemal", "ǆemal")] {
            assert_eq!(fold_string(a), b, "{a}");
        }
    }

    #[test]
    fn test_parse_empty_query() {
        let query = SearchQuery::parse("").unwrap();
        assert_eq!(query.parameters.len(), 0);
    }

    #[test]
    fn a_name_without_a_value_is_refused_not_dropped() {
        for q in ["noSuchParam", "family=Smith&given", "{\"resourceType\":\"Parameters\"}", "%7B%7D"] {
            let e = SearchQuery::parse(q).unwrap_err();
            assert!(e.contains("has no value"), "{q}: {e}");
        }
        // Empty pairs ask nothing.
        assert_eq!(SearchQuery::parse("family=Smith&&given=John&").unwrap().parameters.len(), 2);
    }

    /// search.html: "Empty parameters are not an error - they are just ignored
    /// by the server." Any parameter, a result one too.
    #[test]
    fn an_empty_parameter_is_ignored() {
        let q = SearchQuery::parse("family=&given=John&_count=&_sort=").unwrap();
        assert_eq!(q.parameters.len(), 1);
        assert_eq!(q.parameters[0].name, "given");
        assert_eq!((q.count, q.sort.len()), (None, 0));
    }

    #[test]
    fn test_parse_simple_param() {
        let query = SearchQuery::parse("family=Smith").unwrap();
        assert_eq!(query.parameters.len(), 1);
        assert_eq!(query.parameters[0].name, "family");
        assert_eq!(query.parameters[0].value, "Smith");
        assert_eq!(query.parameters[0].param_type, SearchParamType::String);
    }

    #[test]
    fn test_parse_with_modifier() {
        let query = SearchQuery::parse("name:exact=John").unwrap();
        assert_eq!(query.parameters.len(), 1);
        assert_eq!(query.parameters[0].name, "name");
        assert_eq!(query.parameters[0].value, "John");
        assert_eq!(query.parameters[0].modifier, Some("exact".to_string()));
    }

    #[test]
    fn test_parse_multiple_params() {
        let query = SearchQuery::parse("family=Smith&given=John").unwrap();
        assert_eq!(query.parameters.len(), 2);
    }

    #[test]
    fn test_parse_include() {
        let query = SearchQuery::parse("family=Smith&_include=Patient:organization").unwrap();
        assert_eq!(query.parameters.len(), 1);
        assert_eq!(query.include.len(), 1);
        assert_eq!(query.include[0], "Patient:organization");
    }

    #[test]
    fn test_parse_count_offset() {
        let query = SearchQuery::parse("_count=10&_offset=20").unwrap();
        assert_eq!(query.count, Some(10));
        assert_eq!(query.offset, Some(20));
    }

    #[test]
    fn test_parse_summary() {
        let query = SearchQuery::parse("_summary=true").unwrap();
        assert_eq!(query.summary, Some(SummaryMode::True));

        let query = SearchQuery::parse("_summary=count").unwrap();
        assert_eq!(query.summary, Some(SummaryMode::Count));

        let query = SearchQuery::parse("_summary=data").unwrap();
        assert_eq!(query.summary, Some(SummaryMode::Data));
    }

    #[test]
    fn test_parse_elements() {
        let query = SearchQuery::parse("_elements=identifier,name,birthDate").unwrap();
        assert_eq!(query.elements, vec!["identifier", "name", "birthDate"]);
    }

    #[test]
    fn test_parse_elements_empty() {
        let query = SearchQuery::parse("family=Smith").unwrap();
        assert!(query.elements.is_empty());
        assert_eq!(query.summary, None);
    }

    #[test]
    fn test_parse_chain_param() {
        let query = SearchQuery::parse("subject:Patient.name=Doe").unwrap();
        assert_eq!(query.parameters.len(), 0);
        assert_eq!(query.chain_parameters.len(), 1);

        let chain = &query.chain_parameters[0];
        assert_eq!(chain.links.len(), 1);
        assert_eq!(chain.links[0].reference_param, "subject");
        assert_eq!(chain.links[0].target_type, "Patient");
        assert_eq!(chain.target_param, "name");
        assert_eq!(chain.value, "Doe");
        assert_eq!(chain.target_param_type, SearchParamType::String);
    }

    #[test]
    fn test_parse_chain_multi_level() {
        // Observation -> subject -> Patient -> organization -> Organization.name
        let query =
            SearchQuery::parse("subject:Patient.organization:Organization.name=Acme").unwrap();
        assert_eq!(query.chain_parameters.len(), 1);
        let chain = &query.chain_parameters[0];
        assert_eq!(chain.links.len(), 2);
        assert_eq!(chain.links[0].reference_param, "subject");
        assert_eq!(chain.links[0].target_type, "Patient");
        assert_eq!(chain.links[1].reference_param, "organization");
        assert_eq!(chain.links[1].target_type, "Organization");
        assert_eq!(chain.target_param, "name");
        assert_eq!(chain.value, "Acme");
    }

    #[test]
    fn test_parse_chain_three_level() {
        let query = SearchQuery::parse(
            "patient:Patient.organization:Organization.partof:Organization.name=Health",
        )
        .unwrap();
        let chain = &query.chain_parameters[0];
        assert_eq!(chain.links.len(), 3);
        assert_eq!(chain.links[2].reference_param, "partof");
        assert_eq!(chain.links[2].target_type, "Organization");
        assert_eq!(chain.target_param, "name");
    }

    #[test]
    fn test_parse_has_param() {
        // Patients referenced by an Observation whose code is 1234-5.
        let query = SearchQuery::parse("_has:Observation:patient:code=1234-5").unwrap();
        assert_eq!(query.has_parameters.len(), 1);
        let has = &query.has_parameters[0];
        assert_eq!(has.source_type, "Observation");
        assert_eq!(has.reference_param, "patient");
        assert_eq!(has.target_param, "code");
        assert_eq!(has.value, "1234-5");
        assert_eq!(has.target_param_type, SearchParamType::Token);
        // It is not mistaken for a regular or chain parameter.
        assert!(query.parameters.is_empty());
        assert!(query.chain_parameters.is_empty());
    }

    #[test]
    fn test_parse_has_with_regular_params() {
        let query = SearchQuery::parse("gender=male&_has:Observation:patient:code=1234-5").unwrap();
        assert_eq!(query.parameters.len(), 1);
        assert_eq!(query.parameters[0].name, "gender");
        assert_eq!(query.has_parameters.len(), 1);
        assert_eq!(query.has_parameters[0].source_type, "Observation");
    }

    #[test]
    fn test_parse_has_malformed_is_an_error() {
        // Missing the search-param segment -> not a valid one-level _has;
        // nested _has isn't supported. Either would drop a condition, so the
        // search would match more than asked: an error (400), not ignored.
        assert!(SearchQuery::parse("_has:Observation:patient=x").is_err());
        assert!(SearchQuery::parse("_has:Group:member:_has=y").is_err());
    }

    #[test]
    fn test_parse_chain_depth_is_limited() {
        // 4 hops: accepted.
        let ok = "subject:Patient.organization:Organization.partof:Organization.partof:Organization.name=x";
        let q = SearchQuery::parse_for_resource(ok, Some("Observation")).unwrap();
        assert_eq!(q.chain_parameters[0].links.len(), 4);
        // 5 hops: rejected with a clear message.
        let deep = "subject:Patient.organization:Organization.partof:Organization.partof:Organization.partof:Organization.name=x";
        let err = SearchQuery::parse_for_resource(deep, Some("Observation")).unwrap_err();
        assert!(err.contains("at most 4"), "{err}");
    }

    #[test]
    fn test_parse_chain_with_regular_params() {
        let query = SearchQuery::parse("status=final&subject:Patient.gender=male").unwrap();
        assert_eq!(query.parameters.len(), 1);
        assert_eq!(query.parameters[0].name, "status");
        assert_eq!(query.chain_parameters.len(), 1);
        assert_eq!(query.chain_parameters[0].target_param, "gender");
    }

    #[test]
    fn test_modifier_not_chain() {
        // name:exact is a modifier, not a chain
        let query = SearchQuery::parse("name:exact=John").unwrap();
        assert_eq!(query.parameters.len(), 1);
        assert_eq!(query.chain_parameters.len(), 0);
        assert_eq!(query.parameters[0].modifier, Some("exact".to_string()));
    }

    #[test]
    fn test_parse_profile() {
        let query = SearchQuery::parse("_profile=http://example.org/StructureDefinition/A").unwrap();
        assert_eq!(query.parameters.len(), 1);
        assert_eq!(query.parameters[0].name, "_profile");
        assert_eq!(query.parameters[0].value, "http://example.org/StructureDefinition/A");
        // A uri, matched as written (`url|1.0` with its version): the reference kind.
        assert_eq!(query.parameters[0].param_type, SearchParamType::Reference);
    }

    #[test]
    fn test_parse_common_fhir_params() {
        let query = SearchQuery::parse(
            "_id=abc&_tag=http://x|t1&_security=http://x|s1&_lastUpdated=ge2024-01-01"
        ).unwrap();
        assert_eq!(query.parameters.len(), 4);
        let names: Vec<&str> = query.parameters.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"_id"));
        assert!(names.contains(&"_tag"));
        assert!(names.contains(&"_security"));
        assert!(names.contains(&"_lastUpdated"));
        let last_updated = query.parameters.iter().find(|p| p.name == "_lastUpdated").unwrap();
        assert_eq!(last_updated.param_type, SearchParamType::Date);
        assert_eq!(last_updated.prefix.as_deref(), Some("ge"));
        assert_eq!(last_updated.value, "2024-01-01");
    }

    #[test]
    fn test_parse_unsupported_underscore_param_is_an_error() {
        // Unsupported filters / result parameters would widen or change the
        // answer if ignored.
        for q in ["_contained=true", "_filter=name eq x", "_list=x", "_query=x", "_include:iterate=Patient:link", "_bogus=1"] {
            assert!(SearchQuery::parse(q).is_err(), "{q}");
        }
        // Formatting parameters are fine; filters keep their modifiers.
        assert!(SearchQuery::parse("_format=json&_pretty=true").unwrap().parameters.is_empty());
        let q = SearchQuery::parse("_tag:not=x").unwrap();
        assert_eq!(q.parameters[0].modifier.as_deref(), Some("not"));
        assert!(SearchQuery::parse("_total=none").unwrap().omit_total);
        assert!(!SearchQuery::parse("_total=accurate").unwrap().omit_total);
        for q in ["_total=all", "_summary=maybe", "_count=ten", "_offset=-"] {
            assert!(SearchQuery::parse(q).is_err(), "{q}");
        }
    }

    #[test]
    fn test_unsupported_modifiers_are_an_error() {
        let parse = |q: &str| SearchQuery::parse_for_resource(q, Some("Observation"));
        for q in ["code:text=x", "code:below=x", "code:in=http://vs", "code:of-type=x", "status:exact=final", "subject:identifier=x", "date:bogus=2020"] {
            assert!(parse(q).is_err(), "{q}");
        }
        for q in ["code:not=x", "date:missing=true", "subject:missing=false"] {
            assert!(parse(q).is_ok(), "{q}");
        }
        assert!(SearchQuery::parse_for_resource("name:exact=Ada&name:contains=d", Some("Patient")).is_ok());
    }

    #[test]
    fn test_reference_type_modifier_is_a_typed_reference() {
        let q = SearchQuery::parse_for_resource("subject:Patient=123,Group/9", Some("Observation")).unwrap();
        assert_eq!(q.parameters[0].modifier, None);
        assert_eq!(q.parameters[0].value, "Patient/123,Group/9");
    }

    #[test]
    fn test_parse_sort_keys() {
        let query = SearchQuery::parse("_sort=-date,status,_id").unwrap();
        assert_eq!(query.parameters.len(), 0);
        assert_eq!(
            query.sort,
            vec![
                SortKey { name: "date".into(), descending: true, param_type: None },
                SortKey { name: "status".into(), descending: false, param_type: None },
                SortKey { name: "_id".into(), descending: false, param_type: None },
            ]
        );
    }

    #[test]
    fn test_parse_all_date_prefixes() {
        for (p, raw) in [
            ("ne", "ne2024-01-01"),
            ("sa", "sa2024-01-01"),
            ("eb", "eb2024-01-01"),
            ("ap", "ap2024-01-01"),
            ("gt", "gt2024-01-01"),
        ] {
            let (prefix, val) = parse_date_prefix(raw);
            assert_eq!(prefix.as_deref(), Some(p));
            assert_eq!(val, "2024-01-01");
        }
        // No prefix → defaults to eq, value untouched.
        let (prefix, val) = parse_date_prefix("2024-01-01");
        assert_eq!(prefix.as_deref(), Some("eq"));
        assert_eq!(val, "2024-01-01");
    }

    #[test]
    fn test_number_prefix_parsing() {
        assert_eq!(parse_number_prefix("gt5.4"), (Some("gt".into()), "5.4".into()));
        assert_eq!(parse_number_prefix("lt-1"), (Some("lt".into()), "-1".into()));
        assert_eq!(parse_number_prefix("ap.5"), (Some("ap".into()), ".5".into()));
        assert_eq!(parse_number_prefix("100"), (Some("eq".into()), "100".into()));
        // Not a prefix unless a number follows.
        assert_eq!(parse_number_prefix("gtx"), (Some("eq".into()), "gtx".into()));
    }

    #[test]
    fn test_invalid_number_value_is_a_parse_error() {
        let mut reg = SearchParamRegistry::new();
        reg.register_search_parameter(&serde_json::json!({
            "resourceType": "SearchParameter", "code": "probability",
            "base": ["RiskAssessment"], "type": "number",
            "expression": "RiskAssessment.prediction.probability.ofType(decimal)"
        }))
        .unwrap();
        let parse = |q: &str| SearchQuery::parse_with_registry(q, Some("RiskAssessment"), &reg);
        assert!(parse("probability=abc").is_err());
        assert!(parse("probability=gt0.2,abc").is_err());
        let q = parse("probability=gt0.2").unwrap();
        assert_eq!(q.parameters[0].param_type, SearchParamType::Number);
        assert_eq!(q.parameters[0].prefix.as_deref(), Some("gt"));
        assert!(parse("probability:missing=true").is_ok());
    }

    #[test]
    fn test_plus_decodes_as_space_except_in_dates() {
        // Form encoding: `+` is a space (curl --data-urlencode, HTML forms).
        let q = SearchQuery::parse_for_resource("family:exact=van+Dyke", Some("Patient")).unwrap();
        assert_eq!(q.parameters[0].value, "van Dyke");
        // An encoded plus stays a plus.
        let q = SearchQuery::parse_for_resource("code=A%2BB", Some("Observation")).unwrap();
        assert_eq!(q.parameters[0].value, "A+B");
        // Dates keep a literal `+` (unencoded timezone offset).
        let q = SearchQuery::parse_for_resource("date=ge2024-01-01T10:00:00+09:00", Some("Observation")).unwrap();
        assert_eq!(q.parameters[0].prefix.as_deref(), Some("ge"));
        assert_eq!(q.parameters[0].value, "2024-01-01T10:00:00+09:00");
        // Same rules for chain and _has targets.
        let q = SearchQuery::parse_for_resource("subject:Patient.name=van+Dyke", Some("Observation")).unwrap();
        assert_eq!(q.chain_parameters[0].value, "van Dyke");
        let q = SearchQuery::parse_for_resource(
            "_has:Observation:subject:date=ge2024-01-01T10:00:00+09:00", Some("Patient"),
        ).unwrap();
        assert_eq!(q.has_parameters[0].value, "ge2024-01-01T10:00:00+09:00");
        let q = SearchQuery::parse_for_resource("_has:Observation:subject:code=a+b", Some("Patient")).unwrap();
        assert_eq!(q.has_parameters[0].value, "a b");
    }

    #[test]
    fn test_parse_with_registry_uses_custom_param_types() {
        let mut reg = SearchParamRegistry::new();
        reg.register_search_parameter(&serde_json::json!({
            "resourceType": "SearchParameter", "code": "jp-medication-start",
            "base": ["MedicationRequest"], "type": "date",
            "expression": "MedicationRequest.authoredOn"
        }))
        .unwrap();
        reg.register_search_parameter(&serde_json::json!({
            "resourceType": "SearchParameter", "code": "jp-insurance-organizationno",
            "base": ["Organization"], "type": "token",
            "expression": "Organization.identifier"
        }))
        .unwrap();

        let q = SearchQuery::parse_with_registry(
            "jp-medication-start=ge2020-01-01", Some("MedicationRequest"), &reg,
        ).unwrap();
        assert_eq!(q.parameters[0].param_type, SearchParamType::Date);
        assert_eq!(q.parameters[0].prefix.as_deref(), Some("ge"));
        assert_eq!(q.parameters[0].value, "2020-01-01");

        let q = SearchQuery::parse_with_registry(
            "jp-insurance-organizationno=sys|123", Some("Organization"), &reg,
        ).unwrap();
        assert_eq!(q.parameters[0].param_type, SearchParamType::Token);

        // Reverse chain and chain resolve the custom type on their target type.
        let q = SearchQuery::parse_with_registry(
            "_has:MedicationRequest:subject:jp-medication-start=ge2020-01-01", Some("Patient"), &reg,
        ).unwrap();
        assert_eq!(q.has_parameters[0].target_param_type, SearchParamType::Date);
        let q = SearchQuery::parse_with_registry(
            "performer:Organization.jp-insurance-organizationno=123", Some("Observation"), &reg,
        ).unwrap();
        assert_eq!(q.chain_parameters[0].target_param_type, SearchParamType::Token);

        // Without the runtime registry the parameter is unknown, so refused (it
        // was read by the name heuristic as a string, and matched nothing).
        let e = SearchQuery::parse_for_resource("jp-medication-start=ge2020-01-01", Some("MedicationRequest")).unwrap_err();
        assert!(e.contains("not a search parameter"), "{e}");
    }

    #[test]
    fn test_infer_param_type() {
        assert_eq!(infer_param_type("identifier"), SearchParamType::Token);
        assert_eq!(infer_param_type("family"), SearchParamType::String);
        assert_eq!(infer_param_type("birthdate"), SearchParamType::Date);
        assert_eq!(infer_param_type("patient"), SearchParamType::Reference);
    }

    #[test]
    fn number_and_quantity_alternatives_keep_their_prefixes() {
        let q = SearchQuery::parse_with_registry("value-quantity=,lt90", Some("Observation"), &crate::SearchParamRegistry::new()).unwrap();
        assert_eq!(prefixed_alternatives(&q.parameters[0]), [(Some("lt".to_string()), "90".to_string())]);
        let q = SearchQuery::parse_with_registry("value-quantity=gt140,90", Some("Observation"), &crate::SearchParamRegistry::new()).unwrap();
        assert_eq!(
            prefixed_alternatives(&q.parameters[0]),
            [(Some("gt".to_string()), "140".to_string()), (Some("eq".to_string()), "90".to_string())]
        );
        // Empty, it is ignored (search.html: "Empty parameters are not an error").
        assert!(SearchQuery::parse_with_registry("value-quantity=", Some("Observation"), &crate::SearchParamRegistry::new()).unwrap().parameters.is_empty());
        for bad in ["value-quantity=,,", "value-quantity=5.4|mg", "value-quantity=gt5,lt"] {
            assert!(SearchQuery::parse_with_registry(bad, Some("Observation"), &crate::SearchParamRegistry::new()).is_err(), "{bad}");
        }
        assert!(SearchQuery::parse_with_registry("value-quantity:missing=true", Some("Observation"), &crate::SearchParamRegistry::new()).is_ok());
    }

    #[test]
    fn chains_and_has_are_checked_like_parameters() {
        let parse = |q: &str| SearchQuery::parse_for_resource(q, Some("Observation"));
        for bad in [
            "subject:Patient.bogus=x",
            "bogus:Patient.name=x",
            "subject:Foo.name=x",
            "subject:Patient.name:text=x",
            "subject:Patient.birthdate=notadate",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        for ok in ["subject:Patient.name=x", "subject:Patient.name:exact=X", "subject:Patient.birthdate=ge1980", "subject:Patient.gender:missing=true"] {
            assert!(parse(ok).is_ok(), "{ok}");
        }
        let has = |q: &str| SearchQuery::parse_for_resource(q, Some("Patient"));
        for bad in [
            "_has:Observation:subject:bogus=x",
            "_has:Observation:status:code=x",
            "_has:Foo:subject:code=x",
            "_has:Observation:subject:date=x",
            "_has:Observation:subject:value-quantity=abc",
            "_has:Observation:subject:value-quantity=5.4|mg",
        ] {
            assert!(has(bad).is_err(), "{bad}");
        }
        assert!(has("_has:Observation:subject:code=1234-5").is_ok());
    }

    #[test]
    fn chains_without_types_take_the_one_that_fits() {
        let parse = |q: &str| SearchQuery::parse_for_resource(q, Some("Observation"));
        // Observation.subject: Device, Group, Location, Patient; only Patient has `family`.
        let q = parse("subject.family=Doe").unwrap();
        assert_eq!(q.chain_parameters[0].links[0].target_type, "Patient");
        assert_eq!(q.chain_parameters[0].target_param, "family");
        // Typed hops are kept; untyped ones after them resolved too.
        let q = parse("subject:Patient.general-practitioner.name=x");
        assert!(q.is_ok() || q.unwrap_err().contains("ambiguous"));
        // More than one fits: say which, and how to choose.
        let e = parse("performer.family=Doe").unwrap_err();
        assert!(e.contains("ambiguous") && e.contains("performer:"), "{e}");
        // None fits.
        let e = parse("subject.bogus=x").unwrap_err();
        assert!(e.contains("none of the types"), "{e}");
        // Encounter.subject is Patient or Group: `name` on Patient only.
        let q = SearchQuery::parse_for_resource("subject.name=Ann", Some("Encounter")).unwrap();
        assert_eq!(q.chain_parameters[0].links[0].target_type, "Patient");
    }

    /// search.html, "Escaping Search Parameters": `\,` `\|` `\$` `\\` are
    /// the characters; unescaped, `,` separates alternatives and `|` a
    /// token's system from its code.
    #[test]
    fn escaped_separators_are_characters() {
        assert_eq!(split_unescaped(r"a\,b,c", ','), [r"a\,b", "c"]);
        // An escaped backslash doesn't escape what follows it.
        assert_eq!(split_unescaped(r"a\\,b", ','), [r"a\\", "b"]);
        assert_eq!(unescape(r"a\,b\|c\$d\\e"), r"a,b|c$d\e");
        // Any other backslash is a backslash.
        assert_eq!(unescape(r"a\nb\"), r"a\nb\");
        assert_eq!(token_parts(r"urn:x|a\|b"), (Some("urn:x".into()), "a|b".into()));
        assert_eq!(token_parts(r"a\|b"), (None, "a|b".into()));
        assert_eq!(token_parts(r"|a\,b"), (Some(String::new()), "a,b".into()));
        let q = SearchQuery::parse_for_resource(r"family=Smith\,Jr,Ng&identifier=a\,b", Some("Patient")).unwrap();
        assert_eq!(prefixed_alternatives(&q.parameters[0]), [(None, r"Smith\,Jr".to_string()), (None, "Ng".to_string())]);
        assert_eq!(prefixed_alternatives(&q.parameters[1]).len(), 1);
        // A quantity's pipes count only unescaped.
        assert!(SearchQuery::parse_for_resource(r"value-quantity=5|urn:u\|x|mg", Some("Observation")).is_ok());
        assert!(SearchQuery::parse_for_resource(r"value-quantity=5\|mg", Some("Observation")).is_err());
    }
}
