//! Consent (design/smart-authorization.md, §5.3): what a user is offered to
//! grant of a kept authorization request, and what the consent form's post
//! comes to.
//!
//! The form posts the request's id, the scopes ticked and the patient
//! picked, and nothing else: the app, its `redirect_uri`, the challenge and
//! the state are the server's copy. What is ticked and picked is checked
//! again against what was offered. No route uses this yet.

use crate::authorize::Request;
use crate::scopes::{cut_to_app, cut_to_user, needs_patient, parse, Context, FhirUser};

/// A patient a grant may be for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatientChoice {
    /// The Patient's id.
    pub id: String,
    /// A name to show, when the directory has one.
    pub name: Option<String>,
}

/// What a user is offered at consent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// The scopes that may be granted: of the ones asked, what the app may
    /// have and this user may grant, in the order asked.
    pub scopes: Vec<String>,
    /// The patients the grant may be for: the user's own for a patient
    /// user, the ones given for a practitioner user.
    pub patients: Vec<PatientChoice>,
}

/// What is offered for `request` to `user`. `patients` are the patients a
/// practitioner user may pick from (a page of the directory); for a patient
/// user they are looked at only for the name of the user's own.
pub fn offer(request: &Request, app_allowed_scopes: &[String], user: &FhirUser, patients: &[PatientChoice]) -> Offer {
    let scopes = cut_to_user(&cut_to_app(&request.scopes, app_allowed_scopes), user);
    let patients = match user {
        FhirUser::Patient(own) => {
            vec![PatientChoice { id: own.clone(), name: patients.iter().find(|p| &p.id == own).and_then(|p| p.name.clone()) }]
        }
        FhirUser::Practitioner(_) => patients.to_vec(),
    };
    Offer { scopes, patients }
}

/// What a consent post comes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// These scopes, for this patient when the grant names one.
    Granted { scopes: Vec<String>, patient: Option<String> },
    /// Nothing was ticked: as a refusal, `access_denied` to the app.
    Nothing,
    /// A patient is needed and none was picked: the page is shown again.
    PickAPatient,
    /// The post holds what the page didn't offer (a scope not asked for, a
    /// patient not offered, a scope twice): refused, on a page.
    Tampered,
}

/// Check a consent post against what was offered: `ticked` the values of
/// its `scope` fields, `picked` the value of its `patient` field.
pub fn decide(offer: &Offer, ticked: &[String], picked: Option<&str>) -> Decision {
    for (i, scope) in ticked.iter().enumerate() {
        if !offer.scopes.contains(scope) || ticked[..i].contains(scope) {
            return Decision::Tampered;
        }
    }
    let picked = picked.filter(|p| !p.is_empty());
    if picked.is_some_and(|p| !offer.patients.iter().any(|o| o.id == p)) {
        return Decision::Tampered;
    }
    // In the order offered, not the order posted.
    let scopes: Vec<String> = offer.scopes.iter().filter(|s| ticked.contains(s)).cloned().collect();
    if scopes.is_empty() {
        return Decision::Nothing;
    }
    if !needs_patient(&scopes) {
        return Decision::Granted { scopes, patient: None };
    }
    match picked {
        Some(patient) => Decision::Granted { scopes, patient: Some(patient.to_string()) },
        None => Decision::PickAPatient,
    }
}

/// A scope in words, for its checkbox.
pub fn describe(scope: &str) -> String {
    match scope {
        "launch/patient" => return "Know which patient is chosen".to_string(),
        "offline_access" => return "Keep this access when you are no longer here, until it ends or you end it".to_string(),
        "online_access" => return "Keep this access for as long as you stay signed in".to_string(),
        "openid" => return "Know that it is you who signed in".to_string(),
        "fhirUser" => return "Know which record in this system is yours as a user".to_string(),
        _ => {}
    }
    let Some(s) = parse(scope) else { return scope.to_string() };
    let verbs: Vec<&str> = s
        .perms
        .chars()
        .map(|p| match p {
            'c' => "create",
            'r' => "read",
            'u' => "change",
            'd' => "delete",
            _ => "search",
        })
        .collect();
    let verbs = match verbs.as_slice() {
        [one] => one.to_string(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
        [] => String::new(),
    };
    let mut verbs = verbs;
    if let Some(first) = verbs.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    let what = if s.resource_type == "*" { "every kind of record".to_string() } else { format!("{} records", s.resource_type) };
    let whose = match s.context {
        Context::Patient => "of the patient",
        Context::User => "of every patient",
        Context::System => "of the whole system",
    };
    match s.query {
        Some(query) => format!("{verbs} {what} {whose}, only: {query}"),
        None => format!("{verbs} {what} {whose}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(scopes: &[&str]) -> Vec<String> {
        scopes.iter().map(|s| s.to_string()).collect()
    }

    fn request(scopes: &[&str]) -> Request {
        Request {
            client_id: "app".into(),
            redirect_uri: "https://app.example/cb".into(),
            state: "s".into(),
            code_challenge: "c".repeat(43),
            scopes: list(scopes),
            nonce: None,
        }
    }

    fn choice(id: &str, name: Option<&str>) -> PatientChoice {
        PatientChoice { id: id.into(), name: name.map(str::to_string) }
    }

    /// What is offered is what the app may have and the user may grant, and
    /// a patient user is offered their own record alone, whatever the
    /// directory holds.
    #[test]
    fn the_offer_is_within_the_app_s_list_and_the_user_s_kind() {
        let allowed = list(&["launch/patient", "patient/*.cruds", "user/*.rs", "system/*.rs"]);
        let asked = request(&["launch/patient", "patient/Observation.rs", "patient/Condition.cruds", "user/Practitioner.rs", "system/Patient.rs", "openid"]);
        let directory = [choice("amy", Some("Amy Shaw")), choice("bob", Some("Bob Lee"))];

        let amy = offer(&asked, &allowed, &FhirUser::Patient("amy".into()), &directory);
        assert_eq!(amy.scopes, ["launch/patient", "patient/Observation.rs"]);
        assert_eq!(amy.patients, [choice("amy", Some("Amy Shaw"))]);
        // A patient user the directory doesn't name is still offered only
        // themselves.
        let zoe = offer(&asked, &allowed, &FhirUser::Patient("zoe".into()), &directory);
        assert_eq!(zoe.patients, [choice("zoe", None)]);

        let smith = offer(&asked, &allowed, &FhirUser::Practitioner("smith".into()), &directory);
        assert_eq!(smith.scopes, ["launch/patient", "patient/Observation.rs", "patient/Condition.cruds", "user/Practitioner.rs"]);
        assert_eq!(smith.patients, directory);
    }

    /// Consent form tampered (§7): a scope that wasn't offered, a patient
    /// that wasn't offered, a scope twice. And what an honest post comes to.
    #[test]
    fn a_post_is_held_to_what_was_offered() {
        let offered = Offer {
            scopes: list(&["launch/patient", "patient/Observation.rs", "user/Practitioner.rs"]),
            patients: vec![choice("amy", None), choice("bob", None)],
        };
        let granted = |scopes: &[&str], patient: Option<&str>| Decision::Granted { scopes: list(scopes), patient: patient.map(str::to_string) };
        // All of it, a part of it, in any order: in the order offered.
        assert_eq!(
            decide(&offered, &list(&["user/Practitioner.rs", "launch/patient", "patient/Observation.rs"]), Some("bob")),
            granted(&["launch/patient", "patient/Observation.rs", "user/Practitioner.rs"], Some("bob"))
        );
        assert_eq!(decide(&offered, &list(&["patient/Observation.rs"]), Some("amy")), granted(&["patient/Observation.rs"], Some("amy")));
        // Nothing of a patient's ticked: no patient in the grant, picked or not.
        assert_eq!(decide(&offered, &list(&["user/Practitioner.rs"]), None), granted(&["user/Practitioner.rs"], None));
        assert_eq!(decide(&offered, &list(&["user/Practitioner.rs"]), Some("amy")), granted(&["user/Practitioner.rs"], None));
        // A patient needed and none picked.
        assert_eq!(decide(&offered, &list(&["patient/Observation.rs"]), None), Decision::PickAPatient);
        assert_eq!(decide(&offered, &list(&["launch/patient"]), Some("")), Decision::PickAPatient);
        // Nothing ticked.
        assert_eq!(decide(&offered, &[], Some("amy")), Decision::Nothing);
        assert_eq!(decide(&offered, &[], None), Decision::Nothing);
        // Tampered.
        for (what, ticked, picked) in [
            ("a scope not offered", list(&["patient/Observation.rs", "patient/Condition.rs"]), Some("amy")),
            ("a wider scope than offered", list(&["patient/Observation.cruds"]), Some("amy")),
            ("a narrower scope than offered", list(&["patient/Observation.r"]), Some("amy")),
            ("a wildcard", list(&["patient/*.rs"]), Some("amy")),
            ("another context", list(&["user/Observation.rs"]), None),
            ("a scope twice", list(&["patient/Observation.rs", "patient/Observation.rs"]), Some("amy")),
            ("a scope with a space after it", list(&["patient/Observation.rs "]), Some("amy")),
            ("a patient not offered", list(&["patient/Observation.rs"]), Some("carol")),
            ("a patient not offered, with nothing of a patient's ticked", list(&["user/Practitioner.rs"]), Some("carol")),
            ("a patient not offered, and nothing ticked", vec![], Some("carol")),
            ("a patient's id in another case", list(&["patient/Observation.rs"]), Some("Amy")),
        ] {
            assert_eq!(decide(&offered, &ticked, picked), Decision::Tampered, "{what}");
        }
        // A patient user's offer holds one patient: no other can be picked.
        let own = Offer { scopes: list(&["patient/Observation.rs"]), patients: vec![choice("amy", None)] };
        assert_eq!(decide(&own, &list(&["patient/Observation.rs"]), Some("bob")), Decision::Tampered);
        assert_eq!(decide(&own, &list(&["patient/Observation.rs"]), Some("amy")), granted(&["patient/Observation.rs"], Some("amy")));
        // Nobody offered and a patient needed: nothing can be granted.
        let none = Offer { scopes: list(&["patient/Observation.rs"]), patients: vec![] };
        assert_eq!(decide(&none, &list(&["patient/Observation.rs"]), None), Decision::PickAPatient);
        assert_eq!(decide(&none, &list(&["patient/Observation.rs"]), Some("amy")), Decision::Tampered);
    }

    #[test]
    fn a_scope_is_said_in_words() {
        for (scope, words) in [
            ("patient/Observation.rs", "Read and search Observation records of the patient"),
            ("patient/Observation.read", "Read and search Observation records of the patient"),
            ("patient/Observation.r", "Read Observation records of the patient"),
            ("user/*.cruds", "Create, read, change, delete and search every kind of record of every patient"),
            ("user/Practitioner.write", "Create, change and delete Practitioner records of every patient"),
            ("patient/Condition.rs?category=x|problem-list-item", "Read and search Condition records of the patient, only: category=x|problem-list-item"),
            ("launch/patient", "Know which patient is chosen"),
            ("something-else", "something-else"),
        ] {
            assert_eq!(describe(scope), words, "{scope}");
        }
    }
}
