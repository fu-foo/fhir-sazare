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

    /// Whether `resource` is in `patient_id`'s compartment and in no other
    /// patient's: what a grant from `patient/` scopes may write. Being in it
    /// ([`Self::resource_belongs_to_patient`]) is enough to read; a write of
    /// a resource that names another patient too (Provenance.target is a
    /// list; Task has `for` and `owner`, Coverage `beneficiary` and
    /// `subscriber`, Person its links) would put it into that patient's
    /// record, or change what is there.
    pub fn resource_belongs_only_to_patient(
        &self,
        resource_type: &str,
        resource: &Value,
        patient_id: &str,
    ) -> bool {
        let of = self.patients_of(resource_type, resource);
        !of.is_empty() && of.iter().all(|p| p == patient_id)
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
                assert!(comp.resource_belongs_only_to_patient(rt, &r, "a"), "{rt} {r}");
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
        assert!(comp.resource_belongs_only_to_patient("Appointment", &appointment, "a"));
        assert!(!comp.resource_belongs_to_patient("Appointment", &appointment, "b"));
        let shared = json!({"participant": [{"actor": p("a")}, {"actor": p("b")}]});
        assert!(comp.resource_belongs_to_patient("Appointment", &shared, "b") && !comp.resource_belongs_only_to_patient("Appointment", &shared, "b"));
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

    /// In one patient's compartment alone, or in another's too: every type
    /// whose membership has several places or a list.
    #[test]
    fn belongs_only_to_a_patient_when_no_other_is_named() {
        let comp = CompartmentDef::patient_compartment();
        let p = |id: &str| json!({"reference": format!("Patient/{id}")});
        let staff = json!({"reference": "Practitioner/x"});
        for (rt, own, both) in [
            ("Provenance", json!({"target": [p("a")]}), json!({"target": [p("a"), p("b")]})),
            ("Provenance", json!({"target": [p("a"), staff]}), json!({"target": [staff, p("b"), p("a")]})),
            ("Task", json!({"for": p("a"), "owner": staff}), json!({"for": p("b"), "owner": p("a")})),
            ("Task", json!({"for": p("a"), "owner": p("a")}), json!({"for": p("a"), "owner": p("b")})),
            ("Coverage", json!({"beneficiary": p("a")}), json!({"beneficiary": p("b"), "subscriber": p("a")})),
            ("Person", json!({"link": [{"target": p("a")}]}), json!({"link": [{"target": p("a")}, {"target": p("b")}]})),
            ("Observation", json!({"subject": p("a")}), Value::Null),
        ] {
            assert!(comp.resource_belongs_only_to_patient(rt, &own, "a"), "{rt} {own}");
            if !both.is_null() {
                assert!(comp.resource_belongs_to_patient(rt, &both, "a"), "{rt} {both}: in a's (to read)");
                assert!(!comp.resource_belongs_only_to_patient(rt, &both, "a"), "{rt} {both}: and in b's");
            }
            // Another patient's alone, or nobody's: not this patient's.
            assert!(!comp.resource_belongs_only_to_patient(rt, &own, "b"), "{rt} {own}");
        }
        assert!(!comp.resource_belongs_only_to_patient("Task", &json!({"owner": staff}), "a"), "in no compartment");
        assert!(!comp.resource_belongs_only_to_patient("Practitioner", &json!({"id": "a"}), "a"), "outside the compartment");
        assert!(comp.resource_belongs_only_to_patient("Patient", &json!({"id": "a"}), "a"));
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
