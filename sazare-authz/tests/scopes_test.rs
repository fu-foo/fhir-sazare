//! What may be granted of the scopes asked for
//! (design/smart-authorization.md, §5.1, §11): an app's `allowed_scopes`
//! cover narrower scopes, and the user's kind caps the grant.

use sazare_authz::scopes::{covers, cut_to_app, cut_to_user, needs_patient, parse, Context, FhirUser, OTHER_SCOPES};
use std::collections::BTreeSet;

fn list(scopes: &[&str]) -> Vec<String> {
    scopes.iter().map(|s| s.to_string()).collect()
}

/// A scope with the parts it was made of.
type Shape = (String, &'static str, &'static str, BTreeSet<char>, Option<&'static str>);

/// A scope of every shape: (as written, context, type, the permissions it
/// stands for, its query), made from its parts and not read back from the
/// string.
fn shapes() -> Vec<Shape> {
    let mut out = Vec::new();
    for context in ["patient", "user", "system"] {
        for resource_type in ["*", "Observation", "Condition"] {
            for (written, letters) in [
                ("read", "rs"), ("write", "cud"), ("*", "cruds"),
                ("c", "c"), ("r", "r"), ("u", "u"), ("d", "d"), ("s", "s"),
                ("rs", "rs"), ("cu", "cu"), ("cud", "cud"), ("cruds", "cruds"), ("crus", "crus"), ("ds", "ds"),
            ] {
                for query in [None, Some("category=a"), Some("category=b"), Some("category=a&status=final")] {
                    if resource_type == "*" && query.is_some() {
                        continue;
                    }
                    let text = format!("{context}/{resource_type}.{written}{}", query.map(|q| format!("?{q}")).unwrap_or_default());
                    out.push((text, context, resource_type, letters.chars().collect(), query));
                }
            }
        }
    }
    out
}

/// Every pair of shapes, against the rule written out from the parts: the
/// same context; the listed type the same or `*`; no permission asked that
/// isn't listed; and a query asked only where the listed scope has none or
/// the same.
#[test]
fn a_listed_scope_covers_a_narrower_one_for_every_pair_of_shapes() {
    let shapes = shapes();
    assert_eq!(shapes.len(), 3 * (14 + 2 * 14 * 4));
    let (mut covered, mut refused) = (0, 0);
    for (listed, l_context, l_type, l_perms, l_query) in &shapes {
        for (asked, a_context, a_type, a_perms, a_query) in &shapes {
            let want = l_context == a_context
                && (*l_type == "*" || l_type == a_type)
                && a_perms.is_subset(l_perms)
                && (l_query.is_none() || l_query == a_query);
            assert_eq!(covers(listed, asked), want, "listed {listed}, asked {asked}");
            if want { covered += 1 } else { refused += 1 }
        }
    }
    // Both answers are well tried, and a scope covers itself.
    assert!(covered > 4_000 && refused > 50_000, "{covered} covered, {refused} refused");
    assert!(shapes.iter().all(|(s, ..)| covers(s, s)));
}

/// The cases a reader would ask about, one by one.
#[test]
fn the_rule_case_by_case() {
    for (listed, asked, want) in [
        // The design's example: a wildcard type covers a type, and a query on it.
        ("patient/*.rs", "patient/Observation.rs", true),
        ("patient/*.rs", "patient/Observation.rs?category=http://terminology.hl7.org/CodeSystem/observation-category|laboratory", true),
        ("patient/*.rs", "patient/Observation.r", true),
        ("patient/*.rs", "patient/Observation.read", true),
        ("patient/*.read", "patient/Observation.rs", true),
        ("patient/*.*", "patient/Observation.cruds", true),
        // More permissions than listed: not in part either.
        ("patient/*.rs", "patient/Observation.cruds", false),
        ("patient/*.rs", "patient/Observation.write", false),
        ("patient/*.rs", "patient/Observation.*", false),
        ("patient/*.r", "patient/Observation.rs", false),
        // Another context: none stands for another, in either direction.
        ("patient/*.rs", "user/Observation.rs", false),
        ("user/*.rs", "patient/Observation.rs", false),
        ("user/*.*", "system/Observation.rs", false),
        ("system/*.*", "user/Observation.rs", false),
        // A type covers itself and not another, and not the wildcard.
        ("patient/Observation.rs", "patient/Observation.rs", true),
        ("patient/Observation.rs", "patient/Condition.rs", false),
        ("patient/Observation.rs", "patient/*.rs", false),
        ("patient/Observation.rs", "patient/observation.rs", false),
        ("patient/Observation.rs", "patient/Observation2.rs", false),
        // A listed scope with a query: only that query, and not the scope without.
        ("patient/Observation.rs?category=a", "patient/Observation.rs?category=a", true),
        ("patient/Observation.rs?category=a", "patient/Observation.rs", false),
        ("patient/Observation.rs?category=a", "patient/Observation.rs?category=b", false),
        ("patient/Observation.rs?category=a", "patient/Observation.rs?category=a&status=final", false),
        ("patient/Observation.rs?category=a", "patient/Observation.r?category=a", true),
        // Not a scope: covers nothing and is covered by nothing.
        ("patient/*.rs", "patient/*.rs?category=a", false),
        ("patient/*.rs?category=a", "patient/Observation.rs", false),
        ("patient/*.rs", "patient/Observation.sr", false),
        ("patient/*.rs", "patient/Observation.", false),
        ("patient/*.rs", "patient/.rs", false),
        ("patient/*.rs", "Patient/Observation.rs", false),
        ("patient/*.rs", "patient/Observation.rs ", false),
        ("patient/*.rs", "", false),
        ("", "", false),
        ("*", "patient/Observation.rs", false),
        ("patient/*.rs", "*", false),
        // The others: as written, and only the ones this server grants today.
        ("launch/patient", "launch/patient", true),
        ("launch/patient", "launch/encounter", false),
        ("launch", "launch/patient", false),
        ("patient/*.rs", "launch/patient", false),
        ("openid", "openid", true),
        ("fhirUser", "fhirUser", true),
        ("openid", "fhirUser", false),
        ("offline_access", "offline_access", true),
        ("online_access", "online_access", true),
        ("offline_access", "online_access", false),
        ("launch", "launch", true),
        ("launch/encounter", "launch/encounter", true),
        ("launch", "launch/encounter", false),
        ("launch", "launch/patient", false),
        ("made-up", "made-up", false),
    ] {
        assert_eq!(covers(listed, asked), want, "listed `{listed}`, asked `{asked}`");
    }
    assert_eq!(OTHER_SCOPES, ["launch/patient", "offline_access", "online_access", "openid", "fhirUser", "launch", "launch/encounter", "introspect"], "a scope added here is one this server grants: with what it asks for");
}

#[test]
fn a_scope_is_read_as_the_resource_server_reads_it() {
    let read = |s: &str| parse(s).map(|p| (p.context, p.resource_type, p.perms, p.query));
    assert_eq!(read("patient/Observation.rs"), Some((Context::Patient, "Observation".into(), "rs".into(), None)));
    assert_eq!(read("user/*.read"), Some((Context::User, "*".into(), "rs".into(), None)));
    assert_eq!(read("system/Patient.write"), Some((Context::System, "Patient".into(), "cud".into(), None)));
    assert_eq!(read("system/*.*"), Some((Context::System, "*".into(), "cruds".into(), None)));
    assert_eq!(
        read("patient/Condition.rs?category=x|y&clinical-status=active"),
        Some((Context::Patient, "Condition".into(), "rs".into(), Some("category=x|y&clinical-status=active".into())))
    );
    for not in ["patient/Observation", "patient/Observation.sr", "patient/Observation.rr", "patient/Observation.x", "patient/Observation.",
        "patient/.rs", "patient/*.rs?a=b", "other/Observation.rs", "Observation.rs", "patient", "launch/patient", "openid", ""] {
        assert_eq!(read(not), None, "`{not}`");
    }
}

/// What an app is granted of what it asks: in the order asked, what its
/// list covers, the rest dropped without an error.
#[test]
fn an_app_gets_of_what_it_asks_what_its_list_covers() {
    let allowed = list(&["launch/patient", "patient/*.rs", "user/Practitioner.r", "openid", "offline_access"]);
    let asked = list(&[
        "launch/patient", "openid", "fhirUser", "offline_access",
        "patient/Observation.rs", "patient/Condition.rs?category=a", "patient/Patient.read",
        "patient/Observation.cruds", "user/Observation.rs", "user/Practitioner.r", "user/Practitioner.rs",
        "system/*.*", "launch", "made-up", "patient/*.rs",
    ]);
    assert_eq!(
        cut_to_app(&asked, &allowed),
        ["launch/patient", "openid", "offline_access", "patient/Observation.rs", "patient/Condition.rs?category=a", "patient/Patient.read", "user/Practitioner.r", "patient/*.rs"]
    );
    // An app with nothing listed is granted nothing, and nothing asked is nothing granted.
    assert_eq!(cut_to_app(&asked, &[]), Vec::<String>::new());
    assert_eq!(cut_to_app(&[], &allowed), Vec::<String>::new());
}

/// A patient user granting more than their own record (§7): the user's kind
/// caps the grant, whatever the app may have.
#[test]
fn the_user_s_kind_caps_the_grant() {
    let may_have = list(&[
        "launch/patient",
        "patient/Observation.rs", "patient/Observation.r", "patient/Observation.read", "patient/Condition.rs?category=a",
        "patient/Observation.cruds", "patient/Observation.write", "patient/Observation.*", "patient/Observation.cu", "patient/*.rs",
        "user/Observation.rs", "user/*.*", "user/Observation.rs?category=a",
        "system/Observation.rs", "system/*.*",
        "openid", "made-up",
    ]);
    let patient = FhirUser::parse("Patient/amy").unwrap();
    let practitioner = FhirUser::parse("Practitioner/smith").unwrap();
    // A patient user: their record, to read and to search. No write (§12.12),
    // nothing of `user/` (in sazare it reaches every patient) or `system/`.
    assert_eq!(
        cut_to_user(&may_have, &patient),
        ["launch/patient", "patient/Observation.rs", "patient/Observation.r", "patient/Observation.read", "patient/Condition.rs?category=a", "patient/*.rs", "openid"]
    );
    // A practitioner user: `patient/` and `user/` scopes. Never `system/`.
    assert_eq!(
        cut_to_user(&may_have, &practitioner),
        ["launch/patient",
         "patient/Observation.rs", "patient/Observation.r", "patient/Observation.read", "patient/Condition.rs?category=a",
         "patient/Observation.cruds", "patient/Observation.write", "patient/Observation.*", "patient/Observation.cu", "patient/*.rs",
         "user/Observation.rs", "user/*.*", "user/Observation.rs?category=a", "openid"]
    );
    // Over every shape: nobody is granted a system scope, and a patient user
    // nothing but `patient/` scopes without `c`, `u` or `d`.
    for (shape, context, _, perms, _) in shapes() {
        let one = vec![shape.clone()];
        let (for_patient, for_practitioner) = (cut_to_user(&one, &patient), cut_to_user(&one, &practitioner));
        assert_eq!(!for_practitioner.is_empty(), context != "system", "{shape}");
        let reads_only = !perms.iter().any(|p| "cud".contains(*p));
        assert_eq!(!for_patient.is_empty(), context == "patient" && reads_only, "{shape}");
    }
}

#[test]
fn a_user_is_a_patient_or_a_practitioner_and_nothing_else() {
    assert_eq!(FhirUser::parse("Patient/amy"), Some(FhirUser::Patient("amy".into())));
    assert_eq!(FhirUser::parse("Practitioner/dr-smith.1"), Some(FhirUser::Practitioner("dr-smith.1".into())));
    assert_eq!(FhirUser::parse(&format!("Patient/{}", "a".repeat(64))), Some(FhirUser::Patient("a".repeat(64))));
    for not in ["", "amy", "Patient", "Patient/", "/amy", "patient/amy", "RelatedPerson/x", "Person/x", "PractitionerRole/x",
        "Patient/a/b", "Patient/a b", "Patient/a?b", "https://fhir.example/Patient/amy", "Patient/amy/_history/1", "Patient/a_b"] {
        assert_eq!(FhirUser::parse(not), None, "`{not}`");
    }
    assert_eq!(FhirUser::parse(&format!("Patient/{}", "a".repeat(65))), None);
}

#[test]
fn a_grant_names_a_patient_when_a_scope_is_a_patient_s_or_one_is_asked_for() {
    assert!(needs_patient(&list(&["launch/patient"])));
    assert!(needs_patient(&list(&["user/Observation.rs", "patient/Observation.rs"])));
    assert!(needs_patient(&list(&["patient/Condition.rs?category=a"])));
    assert!(!needs_patient(&list(&["user/Observation.rs", "user/*.*"])));
    assert!(!needs_patient(&list(&["openid", "launch/encounter", "made-up"])));
    // The context of a launch is its patient's.
    assert!(needs_patient(&list(&["openid", "launch"])));
    assert!(!needs_patient(&[]));
}
