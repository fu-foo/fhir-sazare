//! What may be granted of the scopes an app asks for
//! (design/smart-authorization.md, §5.1, §5.2 step 8, §11): cut to what the
//! app is registered for, then to what the user at the browser may grant.
//!
//! An app's `allowed_scopes` cover narrower scopes: listed `patient/*.rs`,
//! an app may be granted `patient/Observation.rs`, or that with a query. A
//! backend client's are compared as whole strings, as they were
//! (`token::grant_scopes`).

/// Whose data a resource scope is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    Patient,
    User,
    System,
}

/// A SMART resource scope: `context/Type.permissions[?query]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceScope {
    pub context: Context,
    /// A resource type, or `*`.
    pub resource_type: String,
    /// Of `cruds`, in that order.
    pub perms: String,
    /// What follows a `?`, as written (a SMART v2 granular scope).
    pub query: Option<String>,
}

/// Read a resource scope, as the resource server reads a token's
/// (`sazare-server`'s `auth::parse_scope`; a test there holds the two to the
/// same answers): v1 `.read`, `.write`, `.*`, or v2 letters of `cruds` in
/// order; a type or `*`; and no query on `*` (a parameter means different
/// things from type to type).
pub fn parse(scope: &str) -> Option<ResourceScope> {
    let (base, query) = match scope.split_once('?') {
        Some((base, query)) => (base, Some(query.to_string())),
        None => (scope, None),
    };
    let (context, rest) = base.split_once('/')?;
    let context = match context {
        "patient" => Context::Patient,
        "user" => Context::User,
        "system" => Context::System,
        _ => return None,
    };
    let (resource_type, action) = rest.split_once('.')?;
    if resource_type.is_empty() || (query.is_some() && resource_type == "*") {
        return None;
    }
    let perms = match action {
        "read" => "rs".to_string(),
        "write" => "cud".to_string(),
        "*" => "cruds".to_string(),
        letters if !letters.is_empty() && in_order(letters, "cruds") => letters.to_string(),
        _ => return None,
    };
    Some(ResourceScope { context, resource_type: resource_type.to_string(), perms, query })
}

/// Whether `letters` are some of `all`, each once, in `all`'s order.
fn in_order(letters: &str, all: &str) -> bool {
    let mut rest = all.chars();
    letters.chars().all(|l| rest.any(|a| a == l))
}

/// The scopes that aren't of a resource and that this server grants today,
/// when an app lists them: the patient to be picked for a standalone launch,
/// a refresh token (`offline_access`, or `online_access` for one that ends
/// with the login session), who the user is (`openid`: an `id_token`;
/// `fhirUser` with it: the user's FHIR resource named in that token), and
/// the context of a launch from the EHR's side (`launch`: its patient and
/// its encounter; `launch/encounter`: its encounter), which are granted
/// only to a request that names a launch ([`LAUNCH_SCOPES`]). And
/// `introspect`: the token may ask this server about a token (token
/// introspection), which is this server's own name for it (SMART asks for
/// "an appropriately-scoped" token and names no scope).
pub const OTHER_SCOPES: &[&str] =
    &["launch/patient", "offline_access", "online_access", "openid", "fhirUser", "launch", "launch/encounter", crate::introspect::SCOPE];

/// The scopes that ask for what only a launch has: without one there is
/// nothing they could give, and they are not offered.
pub const LAUNCH_SCOPES: &[&str] = &["launch", "launch/encounter"];

/// Whether an app that lists `listed` may be granted `asked`.
///
/// A resource scope covers one of the same context whose type it names (or
/// any type, for `*`), with no permission it doesn't have itself, and
/// narrowed by a query only if it has none itself or the very same: a listed
/// scope with a query doesn't cover the same scope without. Any other scope
/// is covered by itself, written the same.
pub fn covers(listed: &str, asked: &str) -> bool {
    match (parse(listed), parse(asked)) {
        (Some(listed), Some(asked)) => {
            listed.context == asked.context
                && (listed.resource_type == "*" || listed.resource_type == asked.resource_type)
                && asked.perms.chars().all(|p| listed.perms.contains(p))
                && match (&listed.query, &asked.query) {
                    (None, _) => true,
                    (Some(listed), Some(asked)) => listed == asked,
                    (Some(_), None) => false,
                }
        }
        (None, None) => listed == asked && OTHER_SCOPES.contains(&asked),
        _ => false,
    }
}

/// The scopes asked for that the app may have, in the order asked: each one
/// a scope of its `allowed_scopes` covers. A scope this server doesn't know
/// is dropped, not an error (§5.2, 8).
pub fn cut_to_app(asked: &[String], allowed_scopes: &[String]) -> Vec<String> {
    asked.iter().filter(|a| allowed_scopes.iter().any(|listed| covers(listed, a))).cloned().collect()
}

/// Who a user is in FHIR, which decides what they can ever grant (§5.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FhirUser {
    /// `Patient/<id>`.
    Patient(String),
    /// `Practitioner/<id>`.
    Practitioner(String),
}

impl FhirUser {
    /// Read `fhir_user` of the settings: `Patient/x` or `Practitioner/y`,
    /// with an id as FHIR has them, and nothing else.
    pub fn parse(fhir_user: &str) -> Option<Self> {
        let (kind, id) = fhir_user.split_once('/')?;
        let fhir_id = !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
        match (kind, fhir_id) {
            ("Patient", true) => Some(FhirUser::Patient(id.to_string())),
            ("Practitioner", true) => Some(FhirUser::Practitioner(id.to_string())),
            _ => None,
        }
    }
}

/// Of the scopes an app may have, the ones this user may grant, in the same
/// order.
///
/// - Nobody at a browser grants a `system/` scope: it is a backend client's,
///   with no user in the loop.
/// - A patient user grants `patient/` scopes that read and search (`r`, `s`:
///   §12.12) and the patient context, which is their own; never a `user/`
///   scope, which in sazare reaches every patient. A `patient/` scope that
///   also writes is not narrowed to its reading part: it isn't granted.
/// - A practitioner user grants `user/` and `patient/` scopes, and the
///   patient context, for a patient they pick.
pub fn cut_to_user(scopes: &[String], user: &FhirUser) -> Vec<String> {
    scopes
        .iter()
        .filter(|scope| match (parse(scope), user) {
            (Some(s), FhirUser::Patient(_)) => s.context == Context::Patient && s.perms.chars().all(|p| "rs".contains(p)),
            (Some(s), FhirUser::Practitioner(_)) => s.context != Context::System,
            (None, _) => OTHER_SCOPES.contains(&scope.as_str()),
        })
        .cloned()
        .collect()
}

/// Whether a grant of these scopes names a patient: a `patient/` scope's
/// patient, the one `launch/patient` asks to be picked, or the one of the
/// launch `launch` asks the context of.
pub fn needs_patient(scopes: &[String]) -> bool {
    scopes.iter().any(|s| s == "launch/patient" || s == "launch" || parse(s).is_some_and(|s| s.context == Context::Patient))
}
