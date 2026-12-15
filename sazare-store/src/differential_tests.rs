//! Differential tests for search (milestone 1 of design/search-index-v2.md).
//!
//! Generated datasets × generated queries, run through the search engine and
//! through a reference model that evaluates the same query directly against
//! each resource's extracted index values, by the FHIR rules the engine is
//! meant to implement. Extraction (`IndexBuilder`) is shared on purpose: what
//! is under test is the index and the executor — the part search index v2
//! replaces. When v2 exists it runs against the same model (and against v1).
//!
//! Deterministic seeds; a failure prints the seed, the query and the difference.

use std::collections::{BTreeSet, HashMap};

use sazare_core::{SearchParamRegistry, SearchParamType, SearchParameter, SearchQuery};
use serde_json::{json, Value};

use crate::sqlite_index::fhir_date_range;
use crate::index_v2::IndexV2;
use crate::{resource_text, IndexBuilder, IndexUpdate, SqliteStore, V1Executor, V1Index};

/// A search implementation under test: the v1 executor or index v2.
trait Backend {
    fn search(&self, rt: &str, q: &SearchQuery) -> Vec<String>;
    fn search_with_total(&self, rt: &str, q: &SearchQuery) -> (Vec<String>, usize);
}

impl Backend for V1Executor<'_> {
    fn search(&self, rt: &str, q: &SearchQuery) -> Vec<String> {
        V1Executor::search(self, rt, q).unwrap()
    }
    fn search_with_total(&self, rt: &str, q: &SearchQuery) -> (Vec<String>, usize) {
        V1Executor::search_with_total(self, rt, q).unwrap()
    }
}

impl Backend for IndexV2 {
    fn search(&self, rt: &str, q: &SearchQuery) -> Vec<String> {
        IndexV2::search(self, rt, q).unwrap()
    }
    fn search_with_total(&self, rt: &str, q: &SearchQuery) -> (Vec<String>, usize) {
        IndexV2::search_with_total(self, rt, q).unwrap()
    }
}

/// A small deterministic PRNG (xorshift64*), so the tests need no dependency
/// and a seed reproduces a failure exactly.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const FAMILIES: &[&str] = &[
    "Smith", "smith", "SMITH", "Smithers", "Garcia", "García", "Chen", "Okafor", "O'Brien", "Ng", "外来", "見本",
    // The characters search escapes (search.html, "Escaping Search Parameters").
    "Smith,Jr", "Smith|Jr", "Smith$Jr", "Smith\\Jr", "Jr",
];
const GIVENS: &[&str] = &["Ada", "Ann", "Anna", "Bo", "Camille", "Jan"];
const GENDERS: &[&str] = &["male", "female", "other", "unknown"];
const STATUSES: &[&str] = &["final", "preliminary", "amended", "cancelled"];
const CODES: &[&str] = &["8867-4", "8310-5", "9279-1", "29463-7"];
const LOINC: &str = "http://loinc.org";
const LOCAL: &str = "urn:local:codes";
const CATEGORIES: &[&str] = &["vital-signs", "laboratory", "survey"];
const ID_SYSTEMS: &[&str] = &["urn:mrn", "urn:ssn"];
const DATES: &[&str] = &[
    "2019", "2020-03", "2020-03-15", "2020-03-15T10:00:00Z", "2021-12-31", "2022-06-01T08:30:00+09:00", "2023",
    // Across a date as written and in UTC: 2022-01-01 in Japan, 2021-12-31
    // in UTC; 2021-12-31 in New York, 2022-01-01 in UTC; a time without a zone.
    "2022-01-01T08:00:00+09:00", "2021-12-31T23:30:00-05:00", "2022-01-01", "2022-01-01T04:30:00",
];

fn date(rng: &mut Rng) -> String {
    rng.pick(DATES).to_string()
}

/// One generated dataset: Patients and Observations with references, repeated
/// and missing values, case and accent variants, periods (some open-ended).
/// `dangling`: some references point at Patients that don't exist (v1's
/// `_has` counts those — a known v1 bug, fixed in v2; v1 runs without).
fn dataset(rng: &mut Rng, patients: usize, observations: usize, dangling: bool) -> Vec<Value> {
    let mut out = Vec::new();
    // Groups with the Patients' ids: a reference's type must be honored.
    for i in (0..patients).step_by(4) {
        out.push(json!({"resourceType": "Group", "id": format!("p{i}"), "type": "person", "actual": true}));
    }
    for i in 0..patients {
        let mut p = json!({"resourceType": "Patient", "id": format!("p{i}")});
        if rng.chance(90) {
            let mut names = vec![];
            for _ in 0..1 + rng.below(2) {
                let mut n = json!({"family": rng.pick(FAMILIES)});
                if rng.chance(70) {
                    n["given"] = json!([rng.pick(GIVENS), rng.pick(GIVENS)][..1 + rng.below(2)]);
                }
                names.push(n);
            }
            p["name"] = json!(names);
        }
        if rng.chance(80) {
            p["gender"] = json!(rng.pick(GENDERS));
        }
        if rng.chance(75) {
            p["birthDate"] = json!(rng.pick(&["1980", "1980-05", "1980-05-17", "1999-12-31", "2001-01-01"]));
        }
        if rng.chance(70) {
            let value = if rng.chance(20) { rng.pick(&["a,b", "a|b", "a$b", "a\\b", "a", "b"]).to_string() } else { format!("MRN{}", rng.below(20)) };
            let mut id = json!({"value": value});
            if rng.chance(80) {
                id["system"] = json!(rng.pick(ID_SYSTEMS));
            }
            p["identifier"] = json!([id]);
        }
        out.push(p);
    }
    for i in 0..observations {
        let mut o = json!({"resourceType": "Observation", "id": format!("o{i}")});
        if rng.chance(85) {
            o["status"] = json!(rng.pick(STATUSES));
        }
        let mut codings = vec![];
        for _ in 0..1 + rng.below(2) {
            let mut c = json!({"code": rng.pick(CODES)});
            match rng.below(3) {
                0 => c["system"] = json!(LOINC),
                1 => c["system"] = json!(LOCAL),
                _ => {}
            }
            codings.push(c);
        }
        o["code"] = json!({"coding": codings});
        if rng.chance(70) {
            o["category"] = json!([{"coding": [{"system": "http://terminology.hl7.org/CodeSystem/observation-category", "code": rng.pick(CATEGORIES)}]}]);
        }
        if rng.chance(90) {
            // Mostly Patients; some Groups with the same ids (a type mix-up
            // would show) and some Patients that don't exist.
            let n = rng.below(patients.max(1));
            let target = match rng.below(20) {
                0..=2 => format!("Group/p{n}"),
                // Absolute URLs: kept as text (and found by their bare id).
                5 => format!("http://example.org/fhir/Patient/p{n}"),
                3 | 4 if dangling => format!("Patient/missing{n}"),
                _ => format!("Patient/p{n}"),
            };
            o["subject"] = json!({"reference": target});
        }
        match rng.below(7) {
            0 => {}
            1 => o["effectivePeriod"] = json!({"start": date(rng)}),
            // Start and end in order (R4's per-1: start <= end).
            2 => {
                let (a, b) = (date(rng), date(rng));
                let (start, end) = if fhir_date_range(&a).map(|r| r.0) <= fhir_date_range(&b).map(|r| r.0) { (a, b) } else { (b, a) };
                o["effectivePeriod"] = json!({"start": start, "end": end});
            }
            // Only an end: open before it.
            3 => o["effectivePeriod"] = json!({"end": date(rng)}),
            // A Timing: by its outer limits.
            4 => o["effectiveTiming"] = json!({"event": [date(rng), date(rng)]}),
            5 => o["effectiveTiming"] = json!({"event": [date(rng)], "repeat": {"boundsPeriod": {"end": date(rng)}}}),
            _ => o["effectiveDateTime"] = json!(date(rng)),
        }
        if rng.chance(60) {
            // Values at and around query values, in UCUM or not, a unit
            // text differing from the code, and no system at all.
            let value = *rng.pick(&[120.0, 120.4, 120.5, 119.5, 80.0, 98.6, 7.25, 140.0, 0.5]);
            let (system, code, unit) = *rng.pick(&[
                (Some("http://unitsofmeasure.org"), "mm[Hg]", "mmHg"),
                (Some("http://unitsofmeasure.org"), "kg", "kg"),
                (Some("http://unitsofmeasure.org"), "%", "%"),
                (None, "", "mmHg"),
                (Some("http://example.org/units"), "mm[Hg]", "mm[Hg]"),
            ]);
            let mut q = json!({"value": value, "unit": unit});
            if let Some(sys) = system {
                q["system"] = json!(sys);
            }
            if !code.is_empty() {
                q["code"] = json!(code);
            }
            o["valueQuantity"] = q;
        }
        out.push(o);
    }
    out
}

type Entries = Vec<(String, String, String, Option<String>)>;

thread_local! {
    /// The engine under test folds accents in string search (v2) or only case
    /// (v1, serving only during an upgrade).
    static FOLD_ACCENTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The engine compares a search date without a zone with each value's
    /// date and time as written (v2), or every date in UTC (v1).
    static AS_WRITTEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// v2's readings: `ne` on a date, number or quantity is a value not `eq`
    /// (of the given unit, for a quantity); a date's `ge`/`le` by the prefix
    /// table. v1: `ne` outside the range, any unit; `ge`/`le` by overlap.
    static V2_RANGE_READINGS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The model's range of a date as written: the zone after the time (`Z`,
/// `+hh:mm`, `-hh:mm`) cut off, the rest read as UTC.
fn model_written_range(v: &str) -> Option<(i64, i64)> {
    fhir_date_range(v)?;
    let Some(t) = v.find('T') else { return fhir_date_range(v) };
    let cut = if v.ends_with('Z') {
        v.len() - 1
    } else if v.len() > t + 6 && matches!(v.as_bytes()[v.len() - 6], b'+' | b'-') && v.as_bytes()[v.len() - 3] == b':' {
        v.len() - 6
    } else {
        v.len()
    };
    fhir_date_range(&format!("{}Z", &v[..cut]))
}

/// Unicode punctuation (general category P*), by the `regex` crate's table.
fn model_is_punctuation(c: char) -> bool {
    static P: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^\p{P}$").unwrap());
    P.is_match(c.encode_utf8(&mut [0; 4]))
}

/// The model's string normalization (written apart from the engine's).
fn model_norm(s: &str) -> String {
    if FOLD_ACCENTS.with(|f| f.get()) {
        // search.html: case (CaseFolding), accents, punctuation and extra
        // whitespace ignored.
        use unicode_normalization::UnicodeNormalization;
        let bare: String = s.nfd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect();
        let folded = caseless::default_case_fold_str(&bare);
        let words: Vec<String> = folded
            .split(char::is_whitespace)
            .map(|w| w.chars().filter(|c| !model_is_punctuation(*c)).collect::<String>())
            .filter(|w| !w.is_empty())
            .collect();
        words.join(" ")
    } else {
        s.to_lowercase()
    }
}

/// The model's reading of escapes (written apart from the engine's): each
/// escaped character becomes a private-use stand-in, so splitting on `,` and
/// `|` sees only separators; [`model_restore`] gives the characters back.
fn model_hide(s: &str) -> String {
    s.replace(r"\\", "\u{E000}").replace(r"\,", "\u{E001}").replace(r"\|", "\u{E002}").replace(r"\$", "\u{E003}")
}

fn model_restore(s: &str) -> String {
    s.replace('\u{E000}', "\\").replace('\u{E001}', ",").replace('\u{E002}', "|").replace('\u{E003}', "$")
}

/// The reference model: does `entries` (one resource's extracted values) match
/// one parameter of a query?
fn param_matches(entries: &Entries, p: &SearchParameter) -> bool {
    let has = |name: &str| entries.iter().any(|(n, _, _, _)| n == name);
    match p.modifier.as_deref() {
        Some("missing") => return (p.value == "true") != has(&p.name),
        Some("not") => {
            let mut inner = p.clone();
            inner.modifier = None;
            return !param_matches(entries, &inner);
        }
        _ => {}
    }
    // The model's own reading of the alternatives (not the shared helper):
    // the first's prefix was parsed off; each later one has its own, `eq`
    // when it starts with a digit (or a sign / point for numbers).
    let hidden = model_hide(&p.value);
    let model_alternatives: Vec<(Option<String>, String)> = hidden
        .split(',')
        .map(str::trim)
        .enumerate()
        .filter(|(_, v)| !v.is_empty())
        .map(|(i, v)| {
            let prefixed = matches!(p.param_type, SearchParamType::Date | SearchParamType::Number | SearchParamType::Quantity);
            if i == 0 || !prefixed {
                return (p.prefix.clone(), v.to_string());
            }
            let (head, tail) = v.split_at(v.len().min(2));
            if head.chars().all(|c| c.is_ascii_lowercase()) && head.len() == 2 {
                (Some(head.to_string()), tail.to_string())
            } else {
                (Some("eq".to_string()), v.to_string())
            }
        })
        .collect();
    model_alternatives.into_iter().any(|(prefix, v)| {
        let v = v.as_str();
        let p = &SearchParameter { prefix, ..p.clone() };
        let ranged = matches!(p.param_type, SearchParamType::Date | SearchParamType::Number | SearchParamType::Quantity);
        if ranged && p.prefix.as_deref() == Some("ne") && V2_RANGE_READINGS.with(|f| f.get()) {
            // A value (of the unit, for a quantity) not eq: any of them.
            let eq = SearchParameter { prefix: Some("eq".into()), value: v.to_string(), ..p.clone() };
            let of_unit: Entries = entries
                .iter()
                .filter(|(n, _, value, system)| {
                    *n == p.name && (p.param_type != SearchParamType::Quantity || model_units_match(value, system, v))
                })
                .cloned()
                .collect();
            return of_unit.iter().any(|e| !param_matches(&vec![e.clone()], &eq));
        }
        entries.iter().filter(|(n, _, _, _)| *n == p.name).any(|(_, _, value, system)| match p.param_type {
            SearchParamType::Token => match v.split_once('|') {
                Some(("", code)) => *value == model_restore(code) && system.is_none(),
                Some((sys, "")) => system.as_deref() == Some(&*model_restore(sys)),
                Some((sys, code)) => *value == model_restore(code) && system.as_deref() == Some(&*model_restore(sys)),
                None => *value == model_restore(v),
            },
            SearchParamType::String => match (p.modifier.as_deref(), model_restore(v)) {
                (Some("exact"), v) => *value == v,
                (Some("contains"), v) => model_norm(value).contains(&model_norm(&v)),
                (_, v) => model_norm(value).starts_with(&model_norm(&v)),
            },
            SearchParamType::Reference => *value == model_restore(v),
            SearchParamType::Date => {
                let Some((qs, qe)) = fhir_date_range(v) else { return false };
                // A search value with a zone (or on v1, any): in time; else
                // each stored value as written. Stored: in time and as
                // written alike, or not at all.
                let zoned = v.contains('T') && (v.ends_with('Z') || v[v.find('T').unwrap()..].contains(['+', '-']));
                let range: fn(&str) -> Option<(i64, i64)> =
                    if zoned || !AS_WRITTEN.with(|f| f.get()) { fhir_date_range } else { model_written_range };
                let parses = |x: &str| x.is_empty() || (fhir_date_range(x).is_some() && model_written_range(x).is_some());
                if !value.split('/').all(parses) {
                    return false;
                }
                let (s, e) = match value.split_once('/') {
                    Some(("", "")) => (None, None),
                    // Limits in order in time can be out of order as written
                    // (two zones): then the span of both.
                    Some((lo, hi)) if !lo.is_empty() && !hi.is_empty() => match (range(lo), range(hi)) {
                        (Some(a), Some(b)) if a.0 > b.1 => (Some(a.0.min(b.0)), Some(a.1.max(b.1))),
                        (a, b) => (a.map(|r| r.0), b.map(|r| r.1)),
                    },
                    Some((lo, hi)) => (
                        if lo.is_empty() { Some(i64::MIN) } else { range(lo).map(|r| r.0) },
                        if hi.is_empty() { Some(i64::MAX) } else { range(hi).map(|r| r.1) },
                    ),
                    None => match range(value) {
                        Some((a, b)) => (Some(a), Some(b)),
                        None => (None, None),
                    },
                };
                let (Some(s), Some(e)) = (s, e) else { return false };
                // The prefix table (v2): ge is "the range above ... overlaps
                // ... or the range of the search value fully contains" the
                // target; v1 took any overlap with the search value or after.
                let table = V2_RANGE_READINGS.with(|f| f.get());
                let inside = s >= qs && e <= qe;
                match p.prefix.as_deref().unwrap_or("eq") {
                    "ne" => s < qs || e > qe,
                    "gt" => e > qe,
                    "ge" if table => e > qe || inside,
                    "ge" => e > qs,
                    "lt" => s < qs,
                    "le" if table => s < qs || inside,
                    "le" => s < qe,
                    "sa" => s >= qe,
                    "eb" => e <= qs,
                    "ap" => s < qe && e > qs,
                    _ => s >= qs && e <= qe,
                }
            }
            SearchParamType::Number => false,
            SearchParamType::Quantity => {
                // Index rows: number, code, unit (U+001F between) + system.
                let mut row = value.splitn(3, '\u{1F}');
                let val: f64 = row.next().unwrap().parse().unwrap();
                let number = v.split('|').next().unwrap();
                let units_match = model_units_match(value, system, v);
                // FHIR's implicit precision: `120` is [119.5, 120.5).
                // With an exponent, the mantissa's digits count (`1e2`: one
                // significant figure, [50, 150)), as for number parameters.
                let qv: f64 = number.parse().unwrap();
                let lower = number.to_ascii_lowercase();
                let (mantissa, exp) = lower.split_once('e').map_or((lower.as_str(), 0), |(m, e)| (m, e.parse().unwrap()));
                let decimals = mantissa.split_once('.').map_or(0, |(_, f)| f.len() as i32);
                let half = 0.5 * 10f64.powi(exp - decimals);
                let eq = val >= qv - half && val < qv + half;
                units_match
                    && match p.prefix.as_deref().unwrap_or("eq") {
                        "ne" => !eq,
                        "gt" | "sa" => val > qv,
                        "ge" => val >= qv,
                        "lt" | "eb" => val < qv,
                        "le" => val <= qv,
                        "ap" => (val - qv).abs() <= (qv.abs() * 0.1).max(half),
                        _ => eq,
                    }
            }
        })
    })
}

/// A quantity row (number, code, unit, U+001F between; its system apart)
/// against a search value's `|system|code`: the system and code, `||code`
/// the code or the unit, none any.
fn model_units_match(value: &str, system: &Option<String>, v: &str) -> bool {
    let mut row = value.splitn(3, '\u{1F}').skip(1);
    let (code, unit) = (row.next().unwrap_or(""), row.next().unwrap_or(""));
    let mut q = v.splitn(3, '|').skip(1);
    match (q.next().unwrap_or(""), q.next().unwrap_or("")) {
        ("", "") => true,
        ("", c) => code == c || unit == c,
        (sys, c) => system.as_deref() == Some(sys) && (c.is_empty() || code == c),
    }
}

/// The reference model for a whole query: every parameter, every chain (one
/// hop) and every `_has` must hold.
fn query_matches(
    all: &HashMap<(String, String), Entries>,
    resource_type: &str,
    id: &str,
    q: &SearchQuery,
) -> bool {
    let e = &all[&(resource_type.to_string(), id.to_string())];
    let plain = |name: &str, value: &str, param_type: &SearchParamType| SearchParameter {
        name: name.to_string(),
        value: value.to_string(),
        modifier: None,
        prefix: None,
        param_type: param_type.clone(),
    };
    // A resource a chain or a `_has` goes through counts only within its
    // type's limit (`SearchQuery::through`): in one of the groups.
    let through = |t: &str, entries: &Entries| q.through.get(t).is_none_or(|groups| groups.iter().any(|g| g.iter().all(|p| param_matches(entries, p))));
    q.parameters.iter().all(|p| param_matches(e, p))
        && q.chain_parameters.iter().all(|c| {
            let link = &c.links[0];
            let target = plain(&c.target_param, &c.value, &c.target_param_type);
            e.iter()
                .filter(|(n, _, _, _)| *n == link.reference_param)
                .filter_map(|(_, _, v, _)| v.strip_prefix(&format!("{}/", link.target_type)))
                .any(|tid| {
                    all.get(&(link.target_type.clone(), tid.to_string()))
                        .is_some_and(|te| param_matches(te, &target) && through(&link.target_type, te))
                })
        })
        && q.has_parameters.iter().all(|h| {
            let inner = plain(&h.target_param, &h.value, &h.target_param_type);
            let me = format!("{resource_type}/{id}");
            all.iter().any(|((t, _), se)| {
                *t == h.source_type
                    && se.iter().any(|(n, _, v, _)| *n == h.reference_param && *v == me)
                    && param_matches(se, &inner)
                    && through(&h.source_type, se)
            })
        })
}

/// A random query for `resource_type`, as a query string.
fn query(rng: &mut Rng, resource_type: &str, patients: usize) -> String {
    let mut parts = vec![];
    for _ in 0..1 + rng.below(3) {
        let part = match (resource_type, rng.below(6)) {
            ("Patient", 0) => {
                let m = rng.pick(&["", ":exact", ":contains"]);
                let v = rng.pick(&[
                    "smi", "Smith", "smith", "gar", "García", "garc", "Ng", "外", "見本", "obr", "o'b",
                    // Escaped, and the same characters as separators.
                    r"Smith\,Jr", r"smith\|jr", r"Smith\$", r"smith\\j", r"Smith\\Jr", "Smith,Jr", r"Smith\\,Jr", "Smith|Jr",
                ]);
                format!("family{m}={v}")
            }
            ("Patient", 1) => format!("given={}", rng.pick(&["a", "An", "ann", "bo", "camille"])),
            ("Patient", 2) => format!("gender={}", if rng.chance(30) { "male,female".into() } else { rng.pick(GENDERS).to_string() }),
            ("Patient", 3) => format!("birthdate={}{}", rng.pick(&["", "ge", "le", "gt", "lt", "ne", "ap", "sa", "eb"]), rng.pick(&["1980", "1980-05", "1980-05-17", "2000"])),
            ("Patient", 4) if rng.chance(40) => match rng.below(2) {
                0 => format!("_has:Observation:subject:status={}", rng.pick(STATUSES)),
                _ => format!("_has:Observation:subject:code={}", rng.pick(CODES)),
            },
            ("Patient", 4) if rng.chance(30) => format!(
                "identifier={}",
                rng.pick(&[r"urn:mrn|a\,b", r"a\|b", r"urn:ssn|a\$b", r"urn:mrn|a\\b", "urn:mrn|a,b", r"|a\,b", r"a\,b,a\|b", "a|b"])
            ),
            ("Patient", 4) => {
                let v = format!("MRN{}", rng.below(20));
                match rng.below(4) {
                    0 => format!("identifier={}|{v}", rng.pick(ID_SYSTEMS)),
                    1 => format!("identifier=|{v}"),
                    2 => format!("identifier={}|", rng.pick(ID_SYSTEMS)),
                    _ => format!("identifier={v}"),
                }
            }
            ("Patient", _) => format!("{}:{}={}", rng.pick(&["gender", "birthdate", "family"]), rng.pick(&["missing", "missing", "not"]),
                                     rng.pick(&["true", "false"])).replace(":not=true", ":not=male").replace(":not=false", ":not=female")
                                     // :not is R4's on tokens only (a date's or a string's
                                     // is a 400): those become :missing.
                                     .replace("birthdate:not=male", "birthdate:missing=true").replace("birthdate:not=female", "birthdate:missing=false")
                                     .replace("family:not=male", "family:missing=true").replace("family:not=female", "family:missing=false"),
            (_, 0) => format!("status={}", if rng.chance(30) { "final,amended".into() } else { rng.pick(STATUSES).to_string() }),
            (_, 1) => match rng.below(4) {
                0 => format!("code={LOINC}|{}", rng.pick(CODES)),
                1 => format!("code=|{}", rng.pick(CODES)),
                2 => format!("code={LOCAL}|"),
                _ => format!("code={}", rng.pick(CODES)),
            },
            (_, 2) => format!("category={}", rng.pick(CATEGORIES)),
            (_, 3) => {
                let p = rng.below(patients.max(1));
                if rng.chance(50) { format!("subject=Patient/p{p}") } else { format!("patient=p{p}") }
            }
            (_, 4) if rng.chance(40) => match rng.below(2) {
                0 => format!("subject:Patient.family={}", rng.pick(&["smi", "Gar", "ng", "o'b"])),
                _ => format!("subject:Patient.gender={}", rng.pick(GENDERS)),
            },
            (_, 4) if rng.chance(50) => {
                let one = |rng: &mut Rng| {
                    format!(
                        "{}{}{}",
                        rng.pick(&["", "ge", "le", "gt", "lt", "ne", "ap", "sa", "eb"]),
                        rng.pick(&["120", "120.0", "80", "98.6", "7.25", "140", "0.5", "1e2"]),
                        rng.pick(&["", "|http://unitsofmeasure.org|mm[Hg]", "||mm[Hg]", "||mmHg", "|http://unitsofmeasure.org|", "|http://example.org/units|mm[Hg]", "||kg"]),
                    )
                };
                // Sometimes an OR of two, each with its own prefix.
                let first = one(rng);
                if rng.chance(30) { format!("value-quantity={first},{}", one(rng)) } else { format!("value-quantity={first}") }
            }
            (_, 4) => {
                let prefixes = ["", "ge", "le", "gt", "lt", "ne", "ap", "sa", "eb"];
                let first = format!("{}{}", rng.pick(&prefixes), date(rng));
                if rng.chance(30) {
                    format!("date={first},{}{}", rng.pick(&prefixes), date(rng))
                } else {
                    format!("date={first}")
                }
            }
            (_, _) => format!("{}:{}", rng.pick(&["status", "category", "date", "subject", "value-quantity"]), rng.pick(&["missing=true", "missing=false", "not=final"]))
                .replace("category:not=final", "category:not=laboratory")
                .replace("date:not=final", "date:missing=true")
                .replace("subject:not=final", "subject:missing=false")
                .replace("value-quantity:not=final", "value-quantity:missing=true"),
        };
        parts.push(part);
    }
    parts.join("&")
}

/// Build a store and index for `resources`; return them with each resource's
/// extracted entries.
#[allow(clippy::type_complexity)]
fn load(resources: &[Value], registry: &SearchParamRegistry) -> (SqliteStore, V1Index, IndexV2, HashMap<(String, String), Entries>) {
    let store = SqliteStore::open(":memory:").unwrap();
    let index = V1Index::open(":memory:").unwrap();
    let mut entries = HashMap::new();
    let mut updates = vec![];
    for r in resources {
        let rt = r["resourceType"].as_str().unwrap().to_string();
        let id = r["id"].as_str().unwrap().to_string();
        store.put_with_version(&rt, &id, "1", r.to_string().as_bytes(), "PUT").unwrap();
        let e = IndexBuilder::extract_indices_with_registry(registry, &rt, r);
        updates.push(IndexUpdate { resource_type: rt.clone(), resource_id: id.clone(), entries: e.clone(), text: resource_text(r) });
        entries.insert((rt, id), e);
    }
    index.replace_many(&updates).unwrap();
    let v2 = IndexV2::open(":memory:").unwrap();
    // Some resources had another version before (another resource's values),
    // some of them deleted since: what the index holds now must be only the
    // current values.
    let earlier: Vec<IndexUpdate> = (0..updates.len())
        .step_by(3)
        .map(|i| {
            let other = &updates[(i * 7 + 3) % updates.len()];
            IndexUpdate { entries: other.entries.clone(), text: other.text.clone(), ..updates[i].clone() }
        })
        .collect();
    v2.replace_many(&earlier).unwrap();
    for u in earlier.iter().step_by(4) {
        v2.remove(&u.resource_type, &u.resource_id).unwrap();
    }
    v2.replace_many(&updates).unwrap();
    (store, index, v2, entries)
}

#[derive(Clone, Copy)]
enum Which {
    V1,
    V2,
}

fn run(which: Which, seed: u64, patients: usize, observations: usize, queries: usize) {
    FOLD_ACCENTS.with(|f| f.set(matches!(which, Which::V2)));
    AS_WRITTEN.with(|f| f.set(matches!(which, Which::V2)));
    V2_RANGE_READINGS.with(|f| f.set(matches!(which, Which::V2)));
    let mut rng = Rng(seed.max(1));
    let registry = SearchParamRegistry::new();
    let resources = dataset(&mut rng, patients, observations, matches!(which, Which::V2));
    let (store, index, v2, entries) = load(&resources, &registry);
    let v1 = V1Executor::new(&store, &index);
    let exec: &dyn Backend = match which {
        Which::V1 => &v1,
        Which::V2 => &v2,
    };
    let mut failures = vec![];
    let mut non_empty = 0;
    for _ in 0..queries {
        let rt = if rng.chance(40) { "Patient" } else { "Observation" };
        let q = query(&mut rng, rt, patients);
        // Quantity: v2 only (a v1 index can't search it and says so).
        if matches!(which, Which::V1) && q.contains("quantity") {
            continue;
        }
        let parsed = match SearchQuery::parse_with_registry(&q, Some(rt), &registry) {
            Ok(p) => p,
            Err(e) => panic!("seed {seed}: generated query {rt}?{q} doesn't parse: {e}"),
        };
        let got: BTreeSet<String> = exec.search(rt, &parsed).into_iter().collect();
        let want: BTreeSet<String> = entries
            .keys()
            .filter(|(t, id)| t == rt && query_matches(&entries, rt, id, &parsed))
            .map(|(_, id)| id.clone())
            .collect();
        if !want.is_empty() {
            non_empty += 1;
        }
        if got != want {
            let extra: Vec<_> = got.difference(&want).take(5).collect();
            let missing: Vec<_> = want.difference(&got).take(5).collect();
            failures.push(format!("{rt}?{q}\n    engine has extra {extra:?}, misses {missing:?}"));
        }
    }
    // The generator must exercise matches, not mostly empty results.
    assert!(non_empty * 3 >= queries, "seed {seed}: only {non_empty} of {queries} queries match anything");
    assert!(
        failures.is_empty(),
        "seed {seed}: {} of {queries} queries differ from the reference model:\n  {}",
        failures.len(),
        failures.iter().take(10).cloned().collect::<Vec<_>>().join("\n  ")
    );
}

#[test]
fn search_matches_the_reference_model() {
    for seed in 1..=8u64 {
        run(Which::V1, seed * 7919, 60, 240, 400);
    }
}

#[test]
fn index_v2_matches_the_reference_model() {
    for seed in 1..=8u64 {
        run(Which::V2, seed * 7919, 60, 240, 400);
    }
}

/// The sort key a resource has for `param` in the reference model: lowest
/// value ascending, highest descending (dates by range start, text
/// case-insensitively); `None` without a value.
fn sort_key(entries: &Entries, param: &str, descending: bool) -> Option<String> {
    let keys = entries.iter().filter(|(n, t, v, _)| {
        // A reference sorts by its text as written; bare-id copies don't count.
        n == param && (t != "reference" || v.contains(['/', ':', '#']))
    }).map(|(_, t, v, _)| {
        if t == "reference" {
            v.clone()
        } else if t == "quantity" {
            let val: f64 = v.split('\u{1F}').next().unwrap().parse().unwrap();
            format!("{:020.6}", val)
        } else if t == "date" {
            let start = v.split('/').next().and_then(fhir_date_range).map(|r| r.0).unwrap_or(i64::MIN);
            format!("{:020}", start as i128 - i64::MIN as i128)
        } else {
            model_norm(v)
        }
    });
    if descending { keys.max() } else { keys.min() }
}

fn run_sorted(which: Which, seed: u64, patients: usize, observations: usize, queries: usize) {
    FOLD_ACCENTS.with(|f| f.set(matches!(which, Which::V2)));
    AS_WRITTEN.with(|f| f.set(matches!(which, Which::V2)));
    V2_RANGE_READINGS.with(|f| f.set(matches!(which, Which::V2)));
    let mut rng = Rng(seed.max(1));
    let registry = SearchParamRegistry::new();
    let resources = dataset(&mut rng, patients, observations, matches!(which, Which::V2));
    let (store, index, v2, entries) = load(&resources, &registry);
    let v1 = V1Executor::new(&store, &index);
    let exec: &dyn Backend = match which {
        Which::V1 => &v1,
        Which::V2 => &v2,
    };
    for _ in 0..queries {
        let rt = if rng.chance(40) { "Patient" } else { "Observation" };
        // Sorting by a reference: v2 only (v1 sorted bare-id copies too).
        let key = match (rt, which) {
            ("Patient", _) => *rng.pick(&["family", "birthdate"]),
            (_, Which::V2) if rng.chance(30) => "subject",
            (_, Which::V2) if rng.chance(30) => "value-quantity",
            _ => "date",
        };
        let desc = rng.chance(50);
        let mut filter = if rng.chance(50) { format!("{}&", query(&mut rng, rt, patients)) } else { String::new() };
        if matches!(which, Which::V1) && filter.contains("quantity") {
            filter.clear();
        }
        let q = format!("{filter}_sort={}{key}", if desc { "-" } else { "" });
        let mut parsed = SearchQuery::parse_with_registry(&q, Some(rt), &registry).unwrap();
        let (all, total) = exec.search_with_total(rt, &parsed);
        // Total and membership: the reference model.
        let want: BTreeSet<String> = entries
            .keys()
            .filter(|(t, id)| t == rt && query_matches(&entries, rt, id, &parsed))
            .map(|(_, id)| id.clone())
            .collect();
        assert_eq!(total, want.len(), "seed {seed}: total of {rt}?{q}");
        assert_eq!(all.iter().cloned().collect::<BTreeSet<_>>(), want, "seed {seed}: members of {rt}?{q}");
        // Order: keys in order, resources without a value last. (Ties may come in
        // any order: the order of equal keys is unspecified.)
        let keys: Vec<Option<String>> =
            all.iter().map(|id| sort_key(&entries[&(rt.to_string(), id.clone())], key, desc)).collect();
        let first_missing = keys.iter().position(Option::is_none).unwrap_or(keys.len());
        assert!(keys[first_missing..].iter().all(Option::is_none), "seed {seed}: missing values not last in {rt}?{q}");
        let present: Vec<&String> = keys[..first_missing].iter().flatten().collect();
        assert!(
            present.windows(2).all(|w| if desc { w[0] >= w[1] } else { w[0] <= w[1] }),
            "seed {seed}: {rt}?{q} out of order: {present:?}"
        );
        // Paging: consecutive pages are the full order, cut up.
        let size = 1 + rng.below(7);
        let mut paged = vec![];
        for offset in (0..all.len() + size).step_by(size) {
            parsed.count = Some(size);
            parsed.offset = Some(offset);
            let (page, page_total) = exec.search_with_total(rt, &parsed);
            assert_eq!(page_total, total, "seed {seed}: total on a page of {rt}?{q}");
            // `_total=none`: the same page, and a bound that says whether
            // another page follows (the handler's next link).
            parsed.omit_total = true;
            let (same, bound) = exec.search_with_total(rt, &parsed);
            parsed.omit_total = false;
            assert_eq!(same, page, "seed {seed}: page of {rt}?{q} with _total=none");
            assert_eq!(bound > offset + size, total > offset + size, "seed {seed}: next page of {rt}?{q} with _total=none");
            paged.extend(page);
        }
        assert_eq!(paged, all, "seed {seed}: pages of {rt}?{q} (size {size})");
    }
}

#[test]
fn sorted_searches_follow_the_keys_and_pages_add_up() {
    for seed in 1..=6u64 {
        run_sorted(Which::V1, seed * 104_729, 50, 200, 60);
    }
}

#[test]
fn index_v2_sorts_and_pages_like_the_model() {
    for seed in 1..=6u64 {
        run_sorted(Which::V2, seed * 104_729, 50, 200, 60);
    }
}

/// A search date without a zone is compared with each value's date and time
/// as written: 08:00 in Japan on 2026-01-01 is on 2026-01-01, not on
/// 2025-12-31 (its UTC date). An index before format 7, serving while its
/// replacement is built, keeps comparing in UTC: it holds nothing else.
#[test]
fn dates_as_written_and_an_older_index_in_utc() {
    let path = std::env::temp_dir().join(format!("sazare-wdate-{}-{:?}.sqlite", std::process::id(), std::thread::current().id()));
    let fts = path.with_extension("fts.sqlite");
    let _ = (std::fs::remove_file(&path), std::fs::remove_file(&fts));
    let registry = SearchParamRegistry::new();
    let o = json!({"resourceType": "Observation", "id": "jp", "status": "final", "code": {"text": "x"},
        "effectiveDateTime": "2026-01-01T08:00:00+09:00"});
    let found = |index: &IndexV2, q: &str| -> Vec<String> {
        let q = SearchQuery::parse_with_registry(q, Some("Observation"), &registry).unwrap();
        index.search("Observation", &q).unwrap()
    };
    {
        let index = IndexV2::open(&path).unwrap();
        let entries = IndexBuilder::extract_indices_with_registry(&registry, "Observation", &o);
        index.replace_many(&[IndexUpdate { resource_type: "Observation".into(), resource_id: "jp".into(), entries, text: resource_text(&o) }]).unwrap();
        assert_eq!(found(&index, "date=2026-01-01"), ["jp"]);
        assert_eq!(found(&index, "date=2026-01-01T08:00:00"), ["jp"]);
        assert!(found(&index, "date=2025-12-31").is_empty());
        // With a zone: the point in time.
        assert_eq!(found(&index, "date=2025-12-31T23:00:00Z"), ["jp"]);
        assert!(found(&index, "date=2026-01-01T08:00:00Z").is_empty());
    }
    // As format 6 wrote it: no rows as written.
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE index_meta SET value = '6' WHERE key = 'index_format'", []).unwrap();
    assert!(db.execute("DELETE FROM v_wdate", []).unwrap() > 0);
    drop(db);
    let index = IndexV2::open(&path).unwrap();
    assert_eq!(index.format(), 6);
    assert_eq!(found(&index, "date=2025-12-31"), ["jp"]);
    assert!(found(&index, "date=2026-01-01").is_empty());
    drop(index);
    let _ = (std::fs::remove_file(&path), std::fs::remove_file(&fts));
}

/// ne: a value not eq, any of the resource's (of the given unit, for a
/// quantity). A RiskAssessment holding 0.8 and 0.3 is ne0.8 (by 0.3); an
/// Observation of 5.4 kg isn't ne5.4 mg (it has no mg), one of 6 mg is. And
/// bounds are the decimals written: eq0.8 is [0.75, 0.85), so 0.85 is out.
#[test]
fn ne_is_any_value_not_equal_and_bounds_are_exact() {
    let registry = SearchParamRegistry::new();
    let index = IndexV2::open(":memory:").unwrap();
    let ucum = "http://unitsofmeasure.org";
    let resources = [
        json!({"resourceType": "RiskAssessment", "id": "two", "status": "final", "subject": {"reference": "Patient/p"},
               "prediction": [{"probabilityDecimal": 0.8}, {"probabilityDecimal": 0.3}]}),
        json!({"resourceType": "RiskAssessment", "id": "low", "status": "final", "subject": {"reference": "Patient/p"},
               "prediction": [{"probabilityDecimal": 0.3}]}),
        json!({"resourceType": "RiskAssessment", "id": "edge", "status": "final", "subject": {"reference": "Patient/p"},
               "prediction": [{"probabilityDecimal": 0.85}]}),
        json!({"resourceType": "Observation", "id": "kg", "status": "final", "code": {"text": "x"},
               "valueQuantity": {"value": 5.4, "system": ucum, "code": "kg", "unit": "kg"}}),
        json!({"resourceType": "Observation", "id": "six", "status": "final", "code": {"text": "x"},
               "valueQuantity": {"value": 6, "system": ucum, "code": "mg", "unit": "mg"}}),
        json!({"resourceType": "Observation", "id": "low-edge", "status": "final", "code": {"text": "x"},
               "valueQuantity": {"value": 5.35, "system": ucum, "code": "mg", "unit": "mg"}}),
    ];
    let updates: Vec<IndexUpdate> = resources
        .iter()
        .map(|r| {
            let rt = r["resourceType"].as_str().unwrap();
            IndexUpdate { resource_type: rt.into(), resource_id: r["id"].as_str().unwrap().into(),
                entries: IndexBuilder::extract_indices_with_registry(&registry, rt, r), text: resource_text(r) }
        })
        .collect();
    index.replace_many(&updates).unwrap();
    let found = |rt: &str, q: &str| -> BTreeSet<String> {
        let q = SearchQuery::parse_with_registry(q, Some(rt), &registry).unwrap();
        index.search(rt, &q).unwrap().into_iter().collect()
    };
    let set = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    assert_eq!(found("RiskAssessment", "probability=ne0.8"), set(&["edge", "low", "two"]));
    // "None equal" has no form in R4: :not is a token's, refused on a number.
    let not = SearchQuery::parse_with_registry("probability:not=0.8", Some("RiskAssessment"), &registry);
    assert!(not.is_err_and(|e| e.to_string().contains("on tokens")), "a number's :not is a 400");
    assert_eq!(found("RiskAssessment", "probability=eq0.8"), set(&["two"]));
    assert_eq!(found("Observation", &format!("value-quantity=ne5.4|{ucum}|mg")), set(&["six"]));
    assert_eq!(found("Observation", "value-quantity=ne5.4"), set(&["six"]));
    assert_eq!(found("Observation", &format!("value-quantity=5.4|{ucum}|mg")), set(&["low-edge"]));
}

/// A fraction spans its last digit (`.5` a tenth of a second); an instant is
/// a point, whatever its precision (search.html: "an interval with an
/// effective width of 0"), found by the R4 type of the element it is in.
#[test]
fn fractions_span_their_digits_and_instants_are_points() {
    let registry = SearchParamRegistry::new();
    let index = IndexV2::open(":memory:").unwrap();
    let obs = |id: &str, key: &str, v: &str| {
        let mut o = json!({"resourceType": "Observation", "id": id, "status": "final", "code": {"text": "x"}});
        o[key] = json!(v);
        o
    };
    let resources = [
        obs("instant", "effectiveInstant", "2013-01-14T10:00:00Z"),
        obs("second", "effectiveDateTime", "2013-01-14T10:00:00Z"),
        obs("tenths", "effectiveDateTime", "2013-01-14T10:00:00.55Z"),
    ];
    let updates: Vec<IndexUpdate> = resources
        .iter()
        .map(|r| IndexUpdate { resource_type: "Observation".into(), resource_id: r["id"].as_str().unwrap().into(),
            entries: IndexBuilder::extract_indices_with_registry(&registry, "Observation", r), text: resource_text(r) })
        .collect();
    index.replace_many(&updates).unwrap();
    let found = |q: &str| -> BTreeSet<String> {
        let q = SearchQuery::parse_with_registry(q, Some("Observation"), &registry).unwrap();
        index.search("Observation", &q).unwrap().into_iter().collect()
    };
    let set = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    // [10:00:00.5, 10:00:00.6) holds .55; the second [10:00:00, 10:00:01)
    // reaches above it, the instant at 10:00:00 doesn't.
    assert_eq!(found("date=2013-01-14T10:00:00.5Z"), set(&["tenths"]));
    assert_eq!(found("date=gt2013-01-14T10:00:00.5Z"), set(&["second"]));
    assert_eq!(found("date=eb2013-01-14T10:00:00.5Z"), set(&["instant"]));
    assert_eq!(found("date=2013-01-14T10:00:00Z"), set(&["instant", "second", "tenths"]));
    // `_lastUpdated` is an instant too.
    let rows = IndexBuilder::extract_indices_with_registry(&registry, "Observation",
        &json!({"resourceType": "Observation", "status": "final", "code": {"text": "x"}, "meta": {"lastUpdated": "2024-06-01T12:00:00Z"}}));
    assert!(rows.iter().any(|(n, _, v, _)| n == "_lastUpdated" && v == "2024-06-01T12:00:00.000000Z"), "{rows:?}");
}

/// A `code` has the system of its required value set (search.html, token:
/// "the system is defined in the value set"): found with it, not as a code
/// with no system.
#[test]
fn a_code_has_the_system_of_its_value_set() {
    let registry = SearchParamRegistry::new();
    let index = IndexV2::open(":memory:").unwrap();
    let a = json!({"resourceType": "Account", "id": "a1", "status": "active"});
    let entries = IndexBuilder::extract_indices_with_registry(&registry, "Account", &a);
    index.replace_many(&[IndexUpdate { resource_type: "Account".into(), resource_id: "a1".into(), entries, text: resource_text(&a) }]).unwrap();
    let found = |q: &str| -> Vec<String> {
        let q = SearchQuery::parse_with_registry(q, Some("Account"), &registry).unwrap();
        index.search("Account", &q).unwrap()
    };
    assert_eq!(found("status=active"), ["a1"]);
    assert_eq!(found("status=http://hl7.org/fhir/account-status|active"), ["a1"]);
    assert_eq!(found("status=http://hl7.org/fhir/account-status|"), ["a1"]);
    assert!(found("status=|active").is_empty());
    assert!(found("status=http://example.org/other|active").is_empty());
}

/// `meta.lastUpdated` written with the host's offset is found by
/// `_lastUpdated=<the local date>`: compared as written. Written in UTC, a
/// morning update in Japan was the day before.
#[test]
fn last_updated_found_on_the_local_day() {
    let registry = SearchParamRegistry::new();
    let index = IndexV2::open(":memory:").unwrap();
    let obs = |id: &str, at: &str| json!({"resourceType": "Observation", "id": id, "status": "final",
        "code": {"text": "x"}, "meta": {"lastUpdated": at}});
    // The same instant, written in Tokyo and in UTC.
    let resources = [obs("local", "2026-01-01T08:30:00.123456+09:00"), obs("utc", "2025-12-31T23:30:00.123456Z")];
    let updates: Vec<IndexUpdate> = resources
        .iter()
        .map(|r| IndexUpdate { resource_type: "Observation".into(), resource_id: r["id"].as_str().unwrap().into(),
            entries: IndexBuilder::extract_indices_with_registry(&registry, "Observation", r), text: resource_text(r) })
        .collect();
    index.replace_many(&updates).unwrap();
    let found = |q: &str| -> BTreeSet<String> {
        let q = SearchQuery::parse_with_registry(q, Some("Observation"), &registry).unwrap();
        index.search("Observation", &q).unwrap().into_iter().collect()
    };
    let set = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    assert_eq!(found("_lastUpdated=2026-01-01"), set(&["local"]));
    assert_eq!(found("_lastUpdated=2025-12-31"), set(&["utc"]));
    // With a zone, the point in time: both.
    assert_eq!(found("_lastUpdated=2025-12-31T23:30:00Z"), set(&["local", "utc"]));
}

const CONDITION_CATEGORIES: &[(&str, &str)] = &[
    ("http://terminology.hl7.org/CodeSystem/condition-category", "problem-list-item"),
    ("http://terminology.hl7.org/CodeSystem/condition-category", "encounter-diagnosis"),
    ("http://hl7.org/fhir/us/core/CodeSystem/condition-category", "health-concern"),
    // The same code in another system: a scope's `system|code` must tell them apart.
    ("urn:local:categories", "problem-list-item"),
];
const OBSERVATION_CATEGORY: &str = "http://terminology.hl7.org/CodeSystem/observation-category";
const CLINICAL: &[&str] = &["active", "resolved", "inactive"];

/// Conditions for the limit's tests: none, one or two categories (with a
/// system, or a bare code), a clinical status, a subject.
fn conditions(rng: &mut Rng, patients: usize, n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            let mut c = json!({"resourceType": "Condition", "id": format!("c{i}")});
            let mut categories = vec![];
            for _ in 0..rng.below(3) {
                let (system, code) = *rng.pick(CONDITION_CATEGORIES);
                categories.push(if rng.chance(15) { json!({"coding": [{"code": code}]}) } else { json!({"coding": [{"system": system, "code": code}]}) });
            }
            if !categories.is_empty() {
                c["category"] = json!(categories);
            }
            if rng.chance(80) {
                c["clinicalStatus"] = json!({"coding": [{"system": "http://terminology.hl7.org/CodeSystem/condition-clinical", "code": rng.pick(CLINICAL)}]});
            }
            if rng.chance(90) {
                let n = rng.below(patients.max(1));
                c["subject"] = json!({"reference": if rng.chance(10) { format!("Group/p{n}") } else { format!("Patient/p{n}") }});
            }
            c
        })
        .collect()
}

/// One group of a limit (`SearchQuery::any_of`), as a token's scope gives
/// it: the patient's compartment or not, and a query of token parameters
/// with plain values (in each of a token value's four forms).
fn limit_group(rng: &mut Rng, resource_type: &str, patients: usize) -> Vec<SearchParameter> {
    let token = |name: &str, value: String| SearchParameter { name: name.into(), value, modifier: None, prefix: None, param_type: SearchParamType::Token };
    let form = |rng: &mut Rng, system: &str, code: &str| match rng.below(5) {
        0 => code.to_string(),
        1 => format!("{system}|"),
        2 => format!("|{code}"),
        _ => format!("{system}|{code}"),
    };
    let mut group = vec![];
    if rng.chance(60) {
        group.push(SearchParameter {
            name: crate::COMPARTMENT_PARAM.into(),
            value: format!("Patient/p{}", rng.below(patients.max(1))),
            modifier: None,
            prefix: None,
            param_type: SearchParamType::Reference,
        });
    }
    for _ in 0..rng.below(3) {
        group.push(match (resource_type, rng.below(2)) {
            ("Patient", _) => token("gender", rng.pick(GENDERS).to_string()),
            ("Condition", 0) => {
                let (system, code) = *rng.pick(CONDITION_CATEGORIES);
                token("category", form(rng, system, code))
            }
            ("Condition", _) => {
                let code = *rng.pick(CLINICAL);
                token("clinical-status", form(rng, "http://terminology.hl7.org/CodeSystem/condition-clinical", code))
            }
            (_, 0) => {
                let code = *rng.pick(CATEGORIES);
                token("category", form(rng, OBSERVATION_CATEGORY, code))
            }
            (_, _) => token("status", rng.pick(STATUSES).to_string()),
        });
    }
    group
}

/// A limit on a search (`SearchQuery::any_of`, what a token's scopes allow):
/// the engine's answer is the model's of the query, of the resources the
/// model finds in at least one group. And the product's one-resource matcher
/// (`matcher::matches_all`) answers each group's query as the model does.
fn run_limited(which: Which, seed: u64, patients: usize, observations: usize, queries: usize) {
    FOLD_ACCENTS.with(|f| f.set(matches!(which, Which::V2)));
    AS_WRITTEN.with(|f| f.set(matches!(which, Which::V2)));
    V2_RANGE_READINGS.with(|f| f.set(matches!(which, Which::V2)));
    let mut rng = Rng(seed.max(1));
    let registry = SearchParamRegistry::new();
    let mut resources = dataset(&mut rng, patients, observations, matches!(which, Which::V2));
    resources.extend(conditions(&mut rng, patients, observations));
    let (store, index, v2, entries) = load(&resources, &registry);
    let v1 = V1Executor::new(&store, &index);
    let exec: &dyn Backend = match which {
        Which::V1 => &v1,
        Which::V2 => &v2,
    };
    let mut failures = vec![];
    let (mut some, mut narrowed, mut judged) = (0, 0, 0);
    let (mut through_some, mut through_narrowed) = (0, 0);
    for _ in 0..queries {
        let rt = *rng.pick(&["Patient", "Observation", "Observation", "Condition", "Condition"]);
        let q = match rt {
            // A third of the time no criteria of the search's own: the limit alone.
            _ if rng.chance(33) => String::new(),
            // Often through another type, which has a limit of its own below.
            "Patient" if rng.chance(50) => format!("_has:Observation:subject:status={}", rng.pick(STATUSES)),
            "Patient" => format!("_has:Condition:subject:clinical-status={}", rng.pick(CLINICAL)),
            "Observation" | "Condition" if rng.chance(50) => format!("subject:Patient.gender={}", rng.pick(GENDERS)),
            "Condition" => format!("clinical-status={}", rng.pick(CLINICAL)),
            _ => query(&mut rng, rt, patients),
        };
        if matches!(which, Which::V1) && q.contains("quantity") {
            continue;
        }
        let mut parsed = SearchQuery::parse_with_registry(&q, Some(rt), &registry).unwrap_or_else(|e| panic!("seed {seed}: {rt}?{q}: {e}"));
        // No group (nothing), or one to three; a group of no parameter is everything.
        let groups: Vec<Vec<SearchParameter>> = (0..rng.below(4)).map(|_| limit_group(&mut rng, rt, patients)).collect();
        // Half the time no limit on the searched type itself.
        parsed.any_of = if rng.chance(50) { Some(groups.clone()) } else { None };
        let groups = if parsed.any_of.is_some() { groups } else { vec![vec![]] };
        // Limits on the types a chain or a `_has` goes through.
        let mut reaching = SearchQuery { any_of: None, ..parsed.clone() };
        for t in ["Patient", "Observation", "Condition"] {
            if rng.chance(60) {
                parsed.through.insert(t.to_string(), (0..rng.below(3)).map(|_| limit_group(&mut rng, t, patients)).collect());
            }
        }
        reaching.any_of = parsed.any_of.clone();
        let goes_through = !parsed.chain_parameters.is_empty() || !parsed.has_parameters.is_empty();
        let of_type: Vec<&String> = entries.keys().filter(|(t, _)| t == rt).map(|(_, id)| id).collect();
        let in_group = |id: &str, g: &[SearchParameter]| g.iter().all(|p| param_matches(&entries[&(rt.to_string(), id.to_string())], p));
        let unlimited: BTreeSet<String> = of_type.iter().filter(|id| query_matches(&entries, rt, id, &parsed)).map(|id| id.to_string()).collect();
        let want: BTreeSet<String> = unlimited.iter().filter(|id| groups.iter().any(|g| in_group(id, g))).cloned().collect();
        let got: BTreeSet<String> = exec.search(rt, &parsed).into_iter().collect();
        let (page, total) = exec.search_with_total(rt, &SearchQuery { count: Some(3), ..parsed.clone() });
        some += usize::from(!want.is_empty());
        narrowed += usize::from(want.len() < unlimited.len());
        // What the query would match with no limit on what it goes through.
        if goes_through {
            let free = of_type.iter().filter(|id| query_matches(&entries, rt, id, &reaching)).count();
            let held = of_type.iter().filter(|id| query_matches(&entries, rt, id, &parsed)).count();
            through_some += usize::from(held > 0);
            through_narrowed += usize::from(held < free);
        }
        let show = |groups: &[Vec<SearchParameter>]| groups.iter().map(|g| g.iter().map(|p| format!("{}={}", p.name, p.value)).collect::<Vec<_>>().join("&")).collect::<Vec<_>>();
        let shown = format!("{rt}?{q} limited to {:?}, through {:?}", parsed.any_of.as_deref().map(show), parsed.through.iter().map(|(t, g)| (t, show(g))).collect::<Vec<_>>());
        if got != want {
            let extra: Vec<_> = got.difference(&want).take(5).collect();
            let missing: Vec<_> = want.difference(&got).take(5).collect();
            failures.push(format!("{shown}\n    engine has extra {extra:?}, misses {missing:?}"));
        }
        if total != want.len() || page.len() != want.len().min(3) || page.iter().any(|id| !want.contains(id)) {
            failures.push(format!("{shown}\n    a page of 3: {page:?} of {total}, the model has {}", want.len()));
        }
        // Sorted: over a set too large to gather, the engine walks the sort
        // key's index and checks each row against the limit.
        let by_id = sazare_core::search_param::SortKey { name: "_id".into(), descending: rng.chance(50), param_type: None };
        let (sorted, total) = exec.search_with_total(rt, &SearchQuery { sort: vec![by_id], ..parsed.clone() });
        if total != want.len() || sorted.iter().cloned().collect::<BTreeSet<_>>() != want || sorted.len() != want.len() {
            failures.push(format!("{shown}\n    sorted by _id: {} of {total}, the model has {}", sorted.len(), want.len()));
        }
        // One candidate at a time (`_id`): a chain or a `_has` is then
        // checked for that candidate, not driven from its own set.
        if goes_through {
            for _ in 0..4 {
                let id = (*rng.pick(&of_type)).clone();
                let mut one = parsed.clone();
                one.parameters.push(SearchParameter { name: "_id".into(), value: id.clone(), modifier: None, prefix: None, param_type: SearchParamType::Token });
                let got = exec.search(rt, &one);
                let expected: Vec<String> = want.iter().filter(|w| **w == id).cloned().collect();
                if got != expected {
                    failures.push(format!("{shown}\n    with _id={id}: {got:?}, the model has {expected:?}"));
                }
            }
        }
        // The one-resource matcher, on each group's query (the compartment
        // aside: the server judges that by the compartment definition).
        for g in &groups {
            let tokens: Vec<SearchParameter> = g.iter().filter(|p| p.name != crate::COMPARTMENT_PARAM).cloned().collect();
            for id in &of_type {
                judged += 1;
                let model = in_group(id, &tokens);
                let product = crate::matches_all(&entries[&(rt.to_string(), id.to_string())], &tokens);
                if product != Ok(model) {
                    failures.push(format!("{rt}/{id} against {tokens:?}: the matcher says {product:?}, the model {model}"));
                }
            }
        }
    }
    // The limits must both let through and keep out, or nothing was compared.
    assert!(some * 4 >= queries && narrowed * 8 >= queries, "seed {seed}: of {queries} limited queries {some} match anything, {narrowed} are narrowed");
    assert!(judged > queries, "seed {seed}: the matcher judged {judged} resources");
    assert!(through_some * 20 >= queries && through_narrowed * 20 >= queries, "seed {seed}: of {queries} queries {through_some} match through a limited type, {through_narrowed} are narrowed by it");
    assert!(
        failures.is_empty(),
        "seed {seed}: {} differences from the reference model:\n  {}",
        failures.len(),
        failures.iter().take(10).cloned().collect::<Vec<_>>().join("\n  ")
    );
}

#[test]
fn a_limit_of_groups_is_the_model_s_on_both_engines_and_in_the_matcher() {
    for seed in 1..=12 {
        run_limited(Which::V1, seed, 12, 60, 80);
        run_limited(Which::V2, seed, 12, 60, 80);
    }
    run_limited(Which::V2, 99, 40, 400, 150);
}

/// A chain of two hops, each hop's targets held to their type's limit
/// (`SearchQuery::through`), on both engines: an Observation of a Patient of
/// an Organization named so counts only when the Patient is within the
/// Patients' limit and the Organization within the Organizations'.
#[test]
fn every_hop_of_a_chain_is_held_to_its_type_s_limit() {
    let registry = SearchParamRegistry::new();
    let resources = vec![
        json!({"resourceType": "Organization", "id": "open", "name": "Clinic", "active": true}),
        json!({"resourceType": "Organization", "id": "closed", "name": "Clinic", "active": false}),
        json!({"resourceType": "Patient", "id": "m-open", "gender": "male", "managingOrganization": {"reference": "Organization/open"}}),
        json!({"resourceType": "Patient", "id": "f-open", "gender": "female", "managingOrganization": {"reference": "Organization/open"}}),
        json!({"resourceType": "Patient", "id": "m-closed", "gender": "male", "managingOrganization": {"reference": "Organization/closed"}}),
        json!({"resourceType": "Observation", "id": "of-m-open", "status": "final", "code": {"text": "x"}, "subject": {"reference": "Patient/m-open"}}),
        json!({"resourceType": "Observation", "id": "of-f-open", "status": "final", "code": {"text": "x"}, "subject": {"reference": "Patient/f-open"}}),
        json!({"resourceType": "Observation", "id": "of-m-closed", "status": "final", "code": {"text": "x"}, "subject": {"reference": "Patient/m-closed"}}),
    ];
    let (store, index, v2, _) = load(&resources, &registry);
    let v1 = V1Executor::new(&store, &index);
    let token = |name: &str, value: &str| SearchParameter { name: name.into(), value: value.into(), modifier: None, prefix: None, param_type: SearchParamType::Token };
    let males = ("Patient", vec![vec![token("gender", "male")]]);
    let open = ("Organization", vec![vec![token("active", "true")]]);
    let none = ("Patient", vec![]);
    type Limit = (&'static str, Vec<Vec<SearchParameter>>);
    let cases: [(&[&Limit], &[&str]); 5] = [
        (&[], &["of-f-open", "of-m-closed", "of-m-open"]),
        (&[&males], &["of-m-closed", "of-m-open"]),
        (&[&open], &["of-f-open", "of-m-open"]),
        (&[&males, &open], &["of-m-open"]),
        (&[&none, &open], &[]),
    ];
    for (limits, want) in cases {
        let mut q = SearchQuery::parse_with_registry("subject:Patient.organization:Organization.name=Clinic", Some("Observation"), &registry).unwrap();
        assert_eq!(q.chain_parameters[0].links.len(), 2);
        for (t, groups) in limits {
            q.through.insert(t.to_string(), groups.clone());
        }
        for (engine, exec) in [("v1", &v1 as &dyn Backend), ("v2", &v2 as &dyn Backend)] {
            let mut got = exec.search("Observation", &q);
            got.sort();
            assert_eq!(got, *want, "{engine}, through {:?}", limits.iter().map(|(t, _)| t).collect::<Vec<_>>());
            // Driven by another criterion (one id), the chain is checked
            // for that candidate alone: each hop's limit in the check too.
            for id in ["of-m-open", "of-f-open", "of-m-closed"] {
                let mut with = q.clone();
                with.parameters.push(token("_id", id));
                let got = exec.search("Observation", &with);
                let expected: Vec<String> = want.iter().filter(|w| **w == id).map(|w| w.to_string()).collect();
                assert_eq!(got, expected, "{engine}, _id={id}, through {:?}", limits.iter().map(|(t, _)| t).collect::<Vec<_>>());
            }
        }
    }
}

