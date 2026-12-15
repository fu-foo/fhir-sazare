//! Which signature algorithms a key verifies: one rule for every key sazare
//! verifies with (a client's assertion at `/token`, and in the resource
//! server an access token from an identity provider's key set).

use jsonwebtoken::Algorithm;

/// Signature algorithms a JWK may verify, derived from the *key type* — never
/// from the attacker-controlled JWT header — and narrowed to the key's `alg`
/// when it names one (RFC 7517 §4.4); nothing for a key not meant to verify. This is the defense against
/// algorithm-confusion: an asymmetric key can only ever verify with its own
/// asymmetric algorithm family, so a forged `alg=HS256` token (HMAC'd with the
/// public key bytes) is rejected because HS* is never in this set. One rule
/// for every key sazare verifies with: a client's assertion here, an access
/// token from `auth.jwt.jwk_url` in `auth`.
pub fn allowed_algorithms(jwk: &jsonwebtoken::jwk::Jwk) -> Vec<Algorithm> {
    use jsonwebtoken::jwk::{KeyOperations, PublicKeyUse};
    // A key published for another use (`use: enc`), or whose `key_ops`
    // leave out `verify`, verifies nothing (RFC 7517 §4.2, §4.3).
    if jwk.common.public_key_use.as_ref().is_some_and(|u| *u != PublicKeyUse::Signature)
        || jwk.common.key_operations.as_ref().is_some_and(|ops| !ops.contains(&KeyOperations::Verify))
    {
        return Vec::new();
    }
    let by_type = algorithms_of_key_type(jwk);
    match jwk.common.key_algorithm {
        None => by_type,
        // `alg` names one algorithm; one outside the key's family (HS256 on an
        // RSA key, an encryption algorithm) leaves nothing.
        Some(named) => named
            .to_string()
            .parse::<Algorithm>()
            .ok()
            .filter(|a| by_type.contains(a))
            .into_iter()
            .collect(),
    }
}

/// What each type of key verifies: the one list `allowed_algorithms` and
/// what `/.well-known/smart-configuration` advertises are both read from.
const RSA_ALGORITHMS: [Algorithm; 6] =
    [Algorithm::RS256, Algorithm::RS384, Algorithm::RS512, Algorithm::PS256, Algorithm::PS384, Algorithm::PS512];
const P256_ALGORITHMS: [Algorithm; 1] = [Algorithm::ES256];
const P384_ALGORITHMS: [Algorithm; 1] = [Algorithm::ES384];
const ED_ALGORITHMS: [Algorithm; 1] = [Algorithm::EdDSA];

/// Every algorithm a client's assertion may be signed with, some key type's.
pub fn assertion_algorithms() -> Vec<Algorithm> {
    [&RSA_ALGORITHMS[..], &P256_ALGORITHMS, &P384_ALGORITHMS, &ED_ALGORITHMS].concat()
}

pub(crate) fn algorithms_of_key_type(jwk: &jsonwebtoken::jwk::Jwk) -> Vec<Algorithm> {
    use jsonwebtoken::jwk::{AlgorithmParameters, EllipticCurve};
    match &jwk.algorithm {
        AlgorithmParameters::RSA(_) => RSA_ALGORITHMS.to_vec(),
        AlgorithmParameters::EllipticCurve(ec) => match ec.curve {
            EllipticCurve::P256 => P256_ALGORITHMS.to_vec(),
            EllipticCurve::P384 => P384_ALGORITHMS.to_vec(),
            _ => vec![],
        },
        AlgorithmParameters::OctetKeyPair(_) => ED_ALGORITHMS.to_vec(),
        // Symmetric keys must not appear in a published client JWKS used to
        // verify assertions — refuse rather than enable an HMAC bypass.
        AlgorithmParameters::OctetKey(_) => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::jwk::Jwk;
    use serde_json::json;

    fn jwk_from(json: serde_json::Value) -> Jwk {
        serde_json::from_value(json).expect("valid jwk")
    }

    #[test]
    fn ec_p256_key_never_allows_hmac() {
        // An EC public key must only ever verify with ES256 — never an HMAC
        // algorithm, which is the algorithm-confusion bypass we defend against.
        let jwk = jwk_from(json!({
            "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": "k1",
            "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU",
            "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"
        }));
        let algs = allowed_algorithms(&jwk);
        assert_eq!(algs, vec![Algorithm::ES256]);
        assert!(!algs.contains(&Algorithm::HS256));
    }

    #[test]
    fn rsa_key_allows_only_rsa_family() {
        let jwk = jwk_from(json!({
            "kty": "RSA", "alg": "RS256", "use": "sig", "kid": "r1",
            "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
            "e": "AQAB"
        }));
        let algs = allowed_algorithms(&jwk);
        assert!(algs.contains(&Algorithm::RS256));
        assert!(!algs.contains(&Algorithm::HS256));
        assert!(!algs.contains(&Algorithm::ES256));
    }

    /// What discovery advertises is exactly what some key type verifies:
    /// the union of `allowed_algorithms` over an RSA, a P-256, a P-384 and an
    /// Ed25519 key (no more, no fewer).
    #[test]
    fn advertised_algorithms_are_those_keys_verify() {
        let keys = [
            json!({"kty": "RSA", "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw", "e": "AQAB"}),
            json!({"kty": "EC", "crv": "P-256", "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU", "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}),
            json!({"kty": "EC", "crv": "P-384", "x": "4cdKzcrecWFdm2-rIAdHDpsWu0PDPsBxP_jkfcHOjma49MN81c7HL9RGtMQl7Vwn", "y": "uVAPJyUDf25FW0w30bFpBEXOtwydNe2BQooAHorStkazhD7ihq0LpFuI-ZyZqdpn"}),
            json!({"kty": "OKP", "crv": "Ed25519", "x": "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"}),
        ];
        let mut verified: Vec<String> = keys.iter().flat_map(|k| allowed_algorithms(&jwk_from(k.clone()))).map(|a| format!("{a:?}")).collect();
        let mut advertised: Vec<String> = assertion_algorithms().iter().map(|a| format!("{a:?}")).collect();
        verified.sort();
        advertised.sort();
        assert_eq!(advertised, verified);
    }

    #[test]
    fn symmetric_key_is_rejected() {
        // A symmetric key in a published client JWKS must never be usable.
        let jwk = jwk_from(json!({
            "kty": "oct", "alg": "HS256", "use": "sig", "kid": "s1",
            "k": "GawgguFyGrWKav7AX4VKUg"
        }));
        assert!(allowed_algorithms(&jwk).is_empty());
    }
}
