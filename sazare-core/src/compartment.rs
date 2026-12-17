use serde_json::Value;
use std::collections::HashMap;

/// Patient compartment definition per FHIR R4.
///
/// Defines which reference fields on each resource type link it to a Patient.
pub struct CompartmentDef {
    /// resource_type → list of reference field names that point to Patient
    membership: HashMap<String, Vec<String>>,
}

/// R4's Patient compartment: each type with the elements that reference the
/// Patient (`compartment/patient.tsv`, `generate.py` next to it).
fn r4_patient_compartment() -> Vec<(&'static str, Vec<&'static str>)> {
    include_str!("../compartment/patient.tsv")
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let mut columns = l.split('\t');
            let resource_type = columns.next().expect("a type");
            let elements = columns.nth(1).expect("its elements").split(',').filter(|e| !e.is_empty()).collect();
            (resource_type, elements)
        })
        .collect()
}

impl CompartmentDef {
    /// The FHIR R4 Patient compartment.
    ///
    /// **Every type R4's `patient` CompartmentDefinition names is in it**:
    /// the types listed here by hand with the elements written here, and any
    /// other with the elements R4 gives it (`compartment/patient.tsv`,
    /// generated from the definition and the search parameters' expressions).
    /// A type outside the compartment is read by any patient's token, so a
    /// type missing from a hand-written list is every patient's to read: six
    /// were (Appointment, AppointmentResponse, AuditEvent, ClaimResponse,
    /// Group, Schedule: "omitted" as nested or polymorphic), and a patient's
    /// token read every patient's Appointments. A type can't be left out by
    /// not being written down any more.
    ///
    /// The hand-written elements are narrower than R4's for some types (an
    /// Observation is its `subject`'s, not its `performer`'s too): what a
    /// patient's token reaches is the resources about that patient.
    pub fn patient_compartment() -> Self {
        let mut membership = HashMap::new();

        // Patient itself is checked by id match, not reference field
        membership.insert("Patient".to_string(), vec![]);

        // subject-linked clinical resources
        for rt in [
            "Account",
            "AdverseEvent",
            "CarePlan",
            "CareTeam",
            "ChargeItem",
            "ClinicalImpression",
            "Communication",
            "CommunicationRequest",
            "Composition",
            "Condition",
            "DeviceRequest",
            "DeviceUseStatement",
            "DiagnosticReport",
            "DocumentManifest",
            "DocumentReference",
            "Encounter",
            "Flag",
            "Goal",
            "ImagingStudy",
            "Invoice",
            "List",
            "MeasureReport",
            "Media",
            "MedicationAdministration",
            "MedicationDispense",
            "MedicationRequest",
            "MedicationStatement",
            "Observation",
            "Procedure",
            "QuestionnaireResponse",
            "RequestGroup",
            "RiskAssessment",
            "ServiceRequest",
            "Specimen",
        ] {
            membership.insert(rt.to_string(), vec!["subject".to_string()]);
        }

        // patient-linked resources (use the `patient` element)
        for rt in [
            "AllergyIntolerance",
            "BodyStructure",
            "Claim",
            "CoverageEligibilityRequest",
            "CoverageEligibilityResponse",
            "DetectedIssue",
            "ExplanationOfBenefit",
            "FamilyMemberHistory",
            "Immunization",
            "ImmunizationEvaluation",
            "ImmunizationRecommendation",
            "EpisodeOfCare",
            "MolecularSequence",
            "NutritionOrder",
            "RelatedPerson",
            "SupplyDelivery",
            "VisionPrescription",
        ] {
            membership.insert(rt.to_string(), vec!["patient".to_string()]);
        }

        // Resources whose patient link is a differently-named (or multiple) field.
        membership.insert("Basic".to_string(), vec!["subject".to_string()]);
        membership.insert("Consent".to_string(), vec!["patient".to_string()]);
        membership.insert(
            "Coverage".to_string(),
            vec!["beneficiary".to_string(), "subscriber".to_string()],
        );
        membership.insert("EnrollmentRequest".to_string(), vec!["candidate".to_string()]);
        // Nested: the patients a Person links to.
        membership.insert("Person".to_string(), vec!["link.target".to_string()]);
        membership.insert("ResearchSubject".to_string(), vec!["individual".to_string()]);
        // `target` is an array of references.
        membership.insert("Provenance".to_string(), vec!["target".to_string()]);
        membership.insert(
            "Task".to_string(),
            vec!["for".to_string(), "owner".to_string()],
        );

        // Every other type of R4's Patient compartment, by R4's elements.
        for (resource_type, elements) in r4_patient_compartment() {
            membership.entry(resource_type.to_string()).or_insert_with(|| elements.iter().map(|e| e.to_string()).collect());
        }

        // Practitioner, Organization, Medication, Location, Bundle, etc. are
        // outside the Patient compartment (not patient-specific data).

        Self { membership }
    }

    /// Every resource type that can belong to the compartment, sorted.
    pub fn resource_types(&self) -> Vec<&str> {
        let mut types: Vec<&str> = self.membership.keys().map(String::as_str).collect();
        types.sort_unstable();
        types
    }

    /// Check if a resource type can belong to the Patient compartment.
    pub fn is_in_compartment(&self, resource_type: &str) -> bool {
        self.membership.contains_key(resource_type)
    }

    /// Get the reference fields that link a resource type to a Patient.
    /// Returns None if the resource type is not in the compartment.
    pub fn get_reference_fields(&self, resource_type: &str) -> Option<&[String]> {
        self.membership.get(resource_type).map(|v| v.as_slice())
    }

    /// Check if a resource belongs to a specific patient.
    ///
    /// - For Patient resources: checks if `resource.id == patient_id`
    /// - For other resources: checks if any reference field points to `Patient/{patient_id}`
    /// - For non-compartment resources: returns false
    pub fn resource_belongs_to_patient(
        &self,
        resource_type: &str,
        resource: &Value,
        patient_id: &str,
    ) -> bool {
        self.patients_of(resource_type, resource).iter().any(|p| p == patient_id)
    }

    /// The ids of the patients whose compartment `resource` is in: a Patient
    /// its own id; another member type every `Patient/<id>` its compartment
    /// fields reference (a field may hold one Reference or an array, e.g.
    /// Provenance.target). The search index stores these (as `_compartment`),
    /// so a patient-scoped search narrows in the index exactly as this test
    /// filters — one definition for both.
    pub fn patients_of(&self, resource_type: &str, resource: &Value) -> Vec<String> {
        let Some(fields) = self.membership.get(resource_type) else {
            return Vec::new();
        };
        if resource_type == "Patient" {
            return resource.get("id").and_then(|v| v.as_str()).map(|id| vec![id.to_string()]).unwrap_or_default();
        }
        let mut out = Vec::new();
        let mut take = |v: &Value| {
            if let Some(id) = v.get("reference").and_then(|r| r.as_str()).and_then(|r| r.strip_prefix("Patient/")) {
                out.push(id.to_string());
            }
        };
        for field in fields {
            // `a.b`: through each `a` (one or a list) to its `b`.
            let mut values: Vec<&Value> = vec![resource];
            for step in field.split('.') {
                values = values
                    .into_iter()
                    .filter_map(|v| v.get(step))
                    .flat_map(|v| match v {
                        Value::Array(items) => items.iter().collect::<Vec<_>>(),
                        one => vec![one],
                    })
                    .collect();
            }
            values.into_iter().for_each(&mut take);
        }
        out
    }
}

/// A reference to a Patient found in a resource: which one, or that it can't
/// be told which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatientReference {
    /// `Patient/<id>`, however written: relative, an absolute URL ending so,
    /// either with `/_history/<version>` after it.
    Id(String),
    /// A Patient, and not one that can be told: said as it is to the caller.
    Unclear(String),
}

/// Every reference to a Patient anywhere in `resource`, not only in the
/// fields its compartment membership is read from
/// ([`CompartmentDef::patients_of`]): what a grant from `patient/` scopes
/// may write is a resource that names no patient but its own.
///
/// The compartment's fields are the ones a patient's reads go by, and they
/// are few (R4's definition lists more: Observation.performer,
/// Communication.recipient, a Patient's own links). A resource naming
/// another patient in any other place is still that patient's to whoever
/// searches by it, and a reference written as an absolute URL is the same
/// reference: the search index holds its id too. So a write is judged by
/// all of them, in every form:
///
/// - `Patient/<id>` and `<any base>/Patient/<id>`, with or without
///   `/_history/<version>`, are that id (a base isn't compared: one that
///   isn't this server's names another server's patient, and is judged as
///   the id all the same, which refuses more, never less);
/// - a reference to a contained Patient, a conditional one
///   (`Patient?identifier=…`) left as written, one with `type: Patient` in
///   any other form, and one by identifier alone that doesn't say its type
///   is something else, can't be told: [`PatientReference::Unclear`].
pub fn patient_references(resource: &Value) -> Vec<PatientReference> {
    let contained_patients: Vec<&str> = resource
        .get("contained")
        .and_then(|c| c.as_array())
        .map(|c| {
            c.iter()
                .filter(|r| r.get("resourceType").and_then(|t| t.as_str()) == Some("Patient"))
                .filter_map(|r| r.get("id").and_then(|i| i.as_str()))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    collect_patient_references(resource, &contained_patients, None, &mut Vec::new(), &mut out);
    out
}

/// `at`: the resource the value is in and the JSON keys to it, where known
/// (a resource says its type; one contained or in a Bundle starts again).
fn collect_patient_references<'a>(
    value: &'a Value,
    contained_patients: &[&str],
    resource_type: Option<&'a str>,
    keys: &mut Vec<&'a str>,
    out: &mut Vec<PatientReference>,
) {
    match value {
        Value::Array(items) => items.iter().for_each(|v| collect_patient_references(v, contained_patients, resource_type, keys, out)),
        Value::Object(map) => {
            if let Some(own_type) = map.get("resourceType").and_then(|t| t.as_str()) {
                let mut own_keys = Vec::new();
                return collect_in_object(map, contained_patients, Some(own_type), &mut own_keys, out);
            }
            collect_in_object(map, contained_patients, resource_type, keys, out)
        }
        // A `canonical` is a string of its own, and a search parameter of
        // type reference reads some (QuestionnaireResponse.questionnaire,
        // the `instantiatesCanonical` of eight types, MeasureReport.measure):
        // the index takes `Patient/b` there as a reference to that patient.
        Value::String(canonical) if resource_type.is_some_and(|rt| crate::validation::structure::element_type(rt, keys) == Some("canonical")) => {
            out.extend(patient_in_a_uri(canonical));
        }
        _ => {}
    }
}

fn collect_in_object<'a>(
    map: &'a serde_json::Map<String, Value>,
    contained_patients: &[&str],
    resource_type: Option<&'a str>,
    keys: &mut Vec<&'a str>,
    out: &mut Vec<PatientReference>,
) {
    let says_type = map.get("type").and_then(|t| t.as_str());
    match map.get("reference") {
        Some(Value::String(reference)) => {
            // R4 has three elements named `reference` that are a `uri` of
            // their own and no Reference's (DetectedIssue.reference,
            // Immunization.education.reference, Expression.reference): no
            // search reads them, and a link to a document is none of a
            // reference's forms. The definitions say which.
            keys.push("reference");
            let a_uri = resource_type.is_some_and(|rt| crate::validation::structure::element_type(rt, keys) == Some("uri"));
            keys.pop();
            let found = if a_uri { patient_in_a_uri(reference) } else { patient_reference(reference, says_type, contained_patients) };
            out.extend(found);
        }
        // A Reference by identifier alone: `identifier` is one
        // object there (a resource's own identifiers are a list).
        None if map.get("identifier").is_some_and(|i| i.is_object())
            && map.keys().all(|k| matches!(k.as_str(), "identifier" | "type" | "display" | "id" | "extension"))
            && says_type.is_none_or(|t| t == "Patient") =>
        {
            out.push(PatientReference::Unclear("a reference by identifier alone, which doesn't say it is not a Patient (no `type`)".into()));
        }
        _ => {}
    }
    for (key, v) in map {
        keys.push(key);
        collect_patient_references(v, contained_patients, resource_type, keys, out);
        keys.pop();
    }
}

/// What a Reference's `reference` names, by its form
/// ([`crate::reference::written`]). A text that is none of the forms can't
/// be told: the search index reads `Patient/b/x` as `Patient/b`, and a
/// reader that looked for a Patient in such a text and found none let a
/// write name another patient that way.
fn patient_reference(reference: &str, says_type: Option<&str>, contained_patients: &[&str]) -> Option<PatientReference> {
    use crate::reference::Written;
    let unclear = || Some(PatientReference::Unclear(format!("a reference to a Patient that is not `Patient/<id>` ({reference})")));
    match crate::reference::written(reference) {
        Some(Written::Resource { resource_type: "Patient", id }) => Some(PatientReference::Id(id.to_string())),
        Some(Written::Contained(local)) if contained_patients.contains(&local) => {
            Some(PatientReference::Unclear(format!("a reference to a contained Patient ({reference})")))
        }
        Some(_) if says_type == Some("Patient") => unclear(),
        Some(_) => None,
        None if says_type == Some("Patient") || reference.contains("Patient") => unclear(),
        None => Some(PatientReference::Unclear(format!(
            "a reference that is not written `Type/id` (a base before it and `/_history/<version>` after it are part of that), `#id`, `urn:uuid:…` or `urn:oid:…` ({reference:?})"
        ))),
    }
}

/// A Patient named in a `uri` that is no Reference: read as a reference
/// where it is one, and for a Patient in its path where it isn't.
fn patient_in_a_uri(uri: &str) -> Option<PatientReference> {
    use crate::reference::Written;
    match crate::reference::written(uri) {
        Some(Written::Resource { resource_type: "Patient", id }) => Some(PatientReference::Id(id.to_string())),
        Some(_) => None,
        None => uri
            .split(['/', '?'])
            .any(|step| step.eq_ignore_ascii_case("Patient"))
            .then(|| PatientReference::Unclear(format!("a link to a Patient that is not `Patient/<id>` ({uri})"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A resource with `reference` at the element path `a.b` (each step an
    /// array of one, as R4 allows most of them to be).
    fn with_reference_at(path: &str, reference: &Value) -> Value {
        path.rsplit('.').fold(reference.clone(), |inner, step| json!({step: [inner]}))
    }

    /// Every type R4's Patient compartment names is in sazare's, and by
    /// elements R4 names: a type left out is every patient's to read (six
    /// were), and an element R4 doesn't name puts a resource in the
    /// compartment of a patient it isn't about (SupplyRequest was its
    /// requester's, not whose it is delivered to).
    #[test]
    fn every_type_of_r4_s_patient_compartment_is_in_it() {
        let comp = CompartmentDef::patient_compartment();
        let r4 = r4_patient_compartment();
        assert_eq!(r4.len(), 66, "R4's Patient compartment has 66 types with a parameter");
        let p = |id: &str| json!({"reference": format!("Patient/{id}")});
        let mut by_r4_alone = Vec::new();
        for (rt, elements) in &r4 {
            assert!(comp.is_in_compartment(rt), "{rt} is in R4's Patient compartment");
            if *rt == "Patient" {
                continue;
            }
            let ours = comp.get_reference_fields(rt).unwrap();
            assert!(!ours.is_empty(), "{rt}: no element");
            for field in ours {
                assert!(elements.contains(&field.as_str()), "{rt}.{field} is not an element R4's compartment reads ({elements:?})");
                // A resource naming a patient there is that patient's, and no other's.
                let r = with_reference_at(field, &p("a"));
                assert_eq!(comp.patients_of(rt, &r), ["a"], "{rt} {r}");
                assert!(!comp.resource_belongs_to_patient(rt, &r, "b"), "{rt} {r}");
                // The same element holding one value, not a list.
                let one = field.rsplit('.').fold(p("a"), |inner, step| json!({step: inner}));
                assert!(comp.resource_belongs_to_patient(rt, &one, "a"), "{rt} {one}");
            }
            if ours.iter().map(String::as_str).collect::<Vec<_>>() == *elements {
                by_r4_alone.push(*rt);
            }
            // Naming nobody, or someone who is no Patient: nobody's.
            let staff = with_reference_at(&ours[0], &json!({"reference": "Practitioner/a"}));
            assert!(comp.patients_of(rt, &staff).is_empty() && comp.patients_of(rt, &json!({})).is_empty(), "{rt}");
        }
        // The types that were missing are among those read by R4's elements.
        for rt in ["Appointment", "AppointmentResponse", "AuditEvent", "ClaimResponse", "Group", "Schedule", "SupplyRequest"] {
            assert!(by_r4_alone.contains(&rt), "{rt}");
        }
        // Beyond R4's: Task, by `for` and `owner` (R4's compartment has no Task).
        let extra: Vec<&str> = comp.resource_types().into_iter().filter(|t| !r4.iter().any(|(rt, _)| rt == t)).collect();
        assert_eq!(extra, ["Task"]);
    }

    /// The types that were outside the compartment, by their own shapes: a
    /// list of participants, of members, of agents and entities.
    #[test]
    fn appointments_groups_and_audit_events_are_their_patients() {
        let comp = CompartmentDef::patient_compartment();
        let p = |id: &str| json!({"reference": format!("Patient/{id}")});
        let staff = json!({"reference": "Practitioner/x"});
        let appointment = json!({"participant": [{"actor": staff}, {"actor": p("a")}]});
        assert_eq!(comp.patients_of("Appointment", &appointment), ["a"]);
        assert!(!comp.resource_belongs_to_patient("Appointment", &appointment, "b"));
        let shared = json!({"participant": [{"actor": p("a")}, {"actor": p("b")}]});
        assert!(comp.resource_belongs_to_patient("Appointment", &shared, "b"));
        assert_eq!(comp.patients_of("Appointment", &shared), ["a", "b"]);
        assert!(comp.patients_of("Appointment", &json!({"participant": [{"actor": staff}]})).is_empty());
        let group = json!({"member": [{"entity": p("a")}, {"entity": p("b")}, {"entity": staff}]});
        assert_eq!(comp.patients_of("Group", &group), ["a", "b"]);
        let event = json!({"agent": [{"who": staff}, {"who": p("a")}], "entity": [{"what": p("b")}, {"what": {"reference": "Observation/1"}}]});
        assert_eq!(comp.patients_of("AuditEvent", &event), ["a", "b"]);
        assert_eq!(comp.patients_of("Schedule", &json!({"actor": [staff, p("a")]})), ["a"]);
        assert_eq!(comp.patients_of("AppointmentResponse", &json!({"actor": p("a")})), ["a"]);
        assert_eq!(comp.patients_of("ClaimResponse", &json!({"patient": p("a")})), ["a"]);
        assert_eq!(comp.patients_of("SupplyRequest", &json!({"deliverTo": p("a"), "requester": p("b")})), ["a"]);
    }

    /// Every Patient a resource names, wherever and however written.
    #[test]
    fn every_reference_to_a_patient_is_found_however_written() {
        use PatientReference::{Id, Unclear};
        let ids = |v: Value| patient_references(&v);
        let p = |r: &str| json!({"reference": r});
        // The compartment's fields and any other place, a list or nested.
        assert_eq!(ids(json!({"subject": p("Patient/a"), "performer": [p("Practitioner/x"), p("Patient/b")]})), [Id("b".into()), Id("a".into())]);
        assert_eq!(ids(json!({"link": [{"other": p("Patient/b")}], "extension": [{"valueReference": p("Patient/c")}]})), [Id("c".into()), Id("b".into())]);
        // An absolute URL, a version: the same patient.
        assert_eq!(ids(p("https://fhir.example/base/Patient/b")), [Id("b".into())]);
        assert_eq!(ids(p("Patient/b/_history/3")), [Id("b".into())]);
        assert_eq!(ids(p("http://x/Patient/b/_history/3")), [Id("b".into())]);
        // Not a Patient.
        assert_eq!(ids(json!({"a": p("Practitioner/Patient"), "b": p("Group/g"), "c": p("urn:uuid:0f8fad5b-d9cb-469f-a165-70867728950e"), "d": p("#x"), "f": p("urn:oid:1.2.3"),
            "e": {"identifier": {"value": "1"}, "type": "Practitioner"}, "identifier": [{"value": "mrn"}]})), []);
        // A `canonical`, which a search by reference reads: a Patient in it
        // is found, and one of another kind is none.
        assert_eq!(ids(json!({"resourceType": "QuestionnaireResponse", "questionnaire": "Patient/b"})), [Id("b".into())]);
        assert_eq!(ids(json!({"resourceType": "CarePlan", "instantiatesCanonical": ["http://x/PlanDefinition/p|1.0", "Patient/b"]})), [Id("b".into())]);
        assert_eq!(ids(json!({"resourceType": "Observation", "extension": [{"url": "http://x", "valueCanonical": "Patient/b"}]})), [Id("b".into())]);
        assert!(matches!(ids(json!({"resourceType": "QuestionnaireResponse", "questionnaire": "Patient/b|1"})).as_slice(), [Unclear(_)]));
        // Beside a primitive's value (`_status`), as anywhere: a canonical
        // is judged, and an Expression's `reference` there is a link.
        assert_eq!(ids(json!({"resourceType": "Observation", "_status": {"extension": [{"url": "http://x", "valueCanonical": "Patient/b"}]}})), [Id("b".into())]);
        assert_eq!(ids(json!({"resourceType": "Patient", "name": [{"_given": [null, {"extension": [{"url": "http://x", "valueCanonical": "Patient/b"}]}]}]})), [Id("b".into())]);
        assert_eq!(ids(json!({"resourceType": "Observation", "_status": {"extension": [{"url": "http://x", "valueExpression": {"language": "text/fhirpath", "reference": "http://example.org/x.fp"}}]}})), []);
        assert_eq!(ids(json!({"resourceType": "QuestionnaireResponse", "questionnaire": "http://x/Questionnaire/q|1.0"})), []);
        // A `uri` named `reference` is a link, of any form (R4 has three).
        assert_eq!(ids(json!({"resourceType": "DetectedIssue", "reference": "http://example.org/a-document.html"})), []);
        assert_eq!(ids(json!({"resourceType": "Immunization", "education": [{"reference": "http://example.org/vis.pdf?lang=en"}]})), []);
        assert_eq!(ids(json!({"resourceType": "Bundle", "entry": [{"resource": {"resourceType": "DetectedIssue", "reference": "http://example.org/a"}}]})), []);
        assert_eq!(ids(json!({"resourceType": "DetectedIssue", "reference": "Patient/b"})), [Id("b".into())]);
        // A Patient, and which can't be told.
        for unclear in [
            json!({"contained": [{"resourceType": "Patient", "id": "x"}], "subject": p("#x")}),
            p("Patient?identifier=mrn|1"),
            p("https://x/Patient?identifier=1"),
            json!({"reference": "urn:uuid:0f8fad5b-d9cb-469f-a165-70867728950e", "type": "Patient"}),
            p("urn:uuid:1"),
            p("Patient/a b"),
            // None of a reference's forms: the index reads the first of these
            // as Patient/b, and no reader is trusted with the others.
            p("Patient/b/x"), p("Patient/b/"), p("Patient/b/_history"), p(" Patient/b"), p("Patient//b"), p("patient/b"), p("b"),
            p("Practitioner/x/y"), p("https://x/Patient/b/x"), p("http://example.org/a-document"),
            json!({"resourceType": "Observation", "performer": [p("Patient/b/x")]}),
            json!({"resourceType": "Observation", "contained": [{"resourceType": "Immunization", "protocolApplied": [{"authority": p("Patient/b/x")}]}]}),
            // A uri that is no Reference, with a Patient in it.
            json!({"resourceType": "DetectedIssue", "reference": "http://x/Patient/b/x"}),
            json!({"identifier": {"system": "mrn", "value": "1"}}),
            json!({"identifier": {"value": "1"}, "type": "Patient", "display": "x"}),
        ] {
            let found = ids(unclear.clone());
            assert!(matches!(found.as_slice(), [Unclear(_)]), "{unclear}: {found:?}");
        }
    }
    use serde_json::json;

    #[test]
    fn test_patient_compartment_membership() {
        let comp = CompartmentDef::patient_compartment();
        assert!(comp.is_in_compartment("Patient"));
        assert!(comp.is_in_compartment("Observation"));
        assert!(comp.is_in_compartment("Encounter"));
        assert!(comp.is_in_compartment("Task"));
        assert!(!comp.is_in_compartment("Practitioner"));
        assert!(!comp.is_in_compartment("Organization"));
        assert!(!comp.is_in_compartment("Bundle"));
    }

    #[test]
    fn test_patient_belongs_to_self() {
        let comp = CompartmentDef::patient_compartment();
        let patient = json!({
            "resourceType": "Patient",
            "id": "p123"
        });
        assert!(comp.resource_belongs_to_patient("Patient", &patient, "p123"));
        assert!(!comp.resource_belongs_to_patient("Patient", &patient, "other"));
    }

    #[test]
    fn test_observation_belongs_to_patient() {
        let comp = CompartmentDef::patient_compartment();
        let obs = json!({
            "resourceType": "Observation",
            "subject": {"reference": "Patient/p123"}
        });
        assert!(comp.resource_belongs_to_patient("Observation", &obs, "p123"));
        assert!(!comp.resource_belongs_to_patient("Observation", &obs, "other"));
    }

    #[test]
    fn test_allergy_uses_patient_field() {
        let comp = CompartmentDef::patient_compartment();
        let allergy = json!({
            "resourceType": "AllergyIntolerance",
            "patient": {"reference": "Patient/p456"}
        });
        assert!(comp.resource_belongs_to_patient("AllergyIntolerance", &allergy, "p456"));
        assert!(!comp.resource_belongs_to_patient("AllergyIntolerance", &allergy, "other"));
    }

    #[test]
    fn test_task_multiple_fields() {
        let comp = CompartmentDef::patient_compartment();

        // Task with "for" pointing to patient
        let task1 = json!({
            "resourceType": "Task",
            "for": {"reference": "Patient/p789"},
            "owner": {"reference": "Practitioner/dr1"}
        });
        assert!(comp.resource_belongs_to_patient("Task", &task1, "p789"));

        // Task with "owner" pointing to patient (unlikely but valid per spec)
        let task2 = json!({
            "resourceType": "Task",
            "for": {"reference": "Organization/org1"},
            "owner": {"reference": "Patient/p789"}
        });
        assert!(comp.resource_belongs_to_patient("Task", &task2, "p789"));
    }

    #[test]
    fn test_expanded_compartment_types_are_filtered() {
        // Regression: these clinical types used to fall through as
        // "not in compartment", leaking other patients' data to scoped tokens.
        let comp = CompartmentDef::patient_compartment();
        for rt in ["CarePlan", "DocumentReference", "ServiceRequest", "MedicationDispense", "Goal"] {
            assert!(comp.is_in_compartment(rt), "{rt} must be in the patient compartment");
            let mine = json!({"resourceType": rt, "subject": {"reference": "Patient/p1"}});
            let theirs = json!({"resourceType": rt, "subject": {"reference": "Patient/p2"}});
            assert!(comp.resource_belongs_to_patient(rt, &mine, "p1"));
            assert!(!comp.resource_belongs_to_patient(rt, &theirs, "p1"));
        }
    }

    #[test]
    fn test_coverage_uses_beneficiary() {
        let comp = CompartmentDef::patient_compartment();
        let cov = json!({"resourceType": "Coverage", "beneficiary": {"reference": "Patient/p1"}});
        assert!(comp.resource_belongs_to_patient("Coverage", &cov, "p1"));
        assert!(!comp.resource_belongs_to_patient("Coverage", &cov, "p2"));
    }

    #[test]
    fn test_provenance_target_array() {
        let comp = CompartmentDef::patient_compartment();
        let prov = json!({
            "resourceType": "Provenance",
            "target": [
                {"reference": "Observation/o1"},
                {"reference": "Patient/p1"}
            ]
        });
        assert!(comp.resource_belongs_to_patient("Provenance", &prov, "p1"));
        assert!(!comp.resource_belongs_to_patient("Provenance", &prov, "p2"));
    }

    #[test]
    fn test_non_compartment_resource() {
        let comp = CompartmentDef::patient_compartment();
        let org = json!({
            "resourceType": "Organization",
            "id": "org1"
        });
        assert!(!comp.resource_belongs_to_patient("Organization", &org, "p123"));
    }

    #[test]
    fn test_missing_reference_field() {
        let comp = CompartmentDef::patient_compartment();
        let obs = json!({
            "resourceType": "Observation",
            "status": "final"
        });
        assert!(!comp.resource_belongs_to_patient("Observation", &obs, "p123"));
    }

    /// Every compartment field is an element of its type in R4 (an element
    /// that doesn't exist would never put a resource in a compartment).
    #[test]
    fn compartment_fields_are_r4_elements() {
        let def = CompartmentDef::patient_compartment();
        for rt in def.resource_types() {
            if rt == "Patient" {
                continue;
            }
            for field in def.get_reference_fields(rt).unwrap() {
                let path = format!("{rt}.{field}");
                assert!(crate::validation::structure::has_element(&path), "{path} is not an R4 element");
            }
        }
    }

    #[test]
    fn nested_compartment_fields() {
        let def = CompartmentDef::patient_compartment();
        let person = serde_json::json!({"resourceType": "Person", "link": [
            {"target": {"reference": "Patient/a"}}, {"target": {"reference": "RelatedPerson/r"}}, {"target": {"reference": "Patient/b"}}]});
        assert_eq!(def.patients_of("Person", &person), vec!["a", "b"]);
        let eoc = serde_json::json!({"resourceType": "EpisodeOfCare", "patient": {"reference": "Patient/a"}});
        assert_eq!(def.patients_of("EpisodeOfCare", &eoc), vec!["a"]);
    }
}
