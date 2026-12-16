//! The key that signs `id_token`s (design/smart-authorization.md, §5.4,
//! §12.3): an RSA key of this server's, in a file of the data directory
//! (`authz-key.pem`, PKCS#8, for its owner alone), made at the first start
//! that needs one. Its public half is what `/jwks` publishes.
//!
//! It signs `id_token`s and nothing else. An access token is signed with
//! `auth.jwt.secret` (HS256) and checked with that alone, so neither token
//! stands in for the other: this key verifies no access token, and an
//! `id_token` is no access token.
//!
//! A key in the file already is used as it is (an operator's own, or a
//! restored backup's: the apps that have this server's key go on verifying
//! with it); one that isn't RSA, or is shorter than 2048 bits, is refused.

use base64::Engine;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{json, Value};
use sha2::Digest;
use std::path::Path;

/// The file's name in the data directory.
pub const FILE: &str = "authz-key.pem";
/// The shortest key taken, in bits.
pub const MIN_BITS: usize = 2048;

const BEGIN: &str = "-----BEGIN PRIVATE KEY-----";
const END: &str = "-----END PRIVATE KEY-----";

/// The key, ready to sign, with its public half as a JWK.
pub struct IdKey {
    encoding: EncodingKey,
    kid: String,
    n: String,
    e: String,
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// PKCS#8 DER as PEM, 64 characters a line.
fn pem_of(der: &[u8]) -> String {
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let mut pem = String::from(BEGIN);
    pem.push('\n');
    for line in body.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(line).unwrap_or_default());
        pem.push('\n');
    }
    pem.push_str(END);
    pem.push('\n');
    pem
}

fn der_of(pem: &str) -> Result<Vec<u8>, String> {
    let text = pem.trim();
    let body = text
        .strip_prefix(BEGIN)
        .and_then(|rest| rest.trim_end().strip_suffix(END))
        .ok_or("not a PKCS#8 private key in PEM (-----BEGIN PRIVATE KEY-----)")?;
    let body: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(body).map_err(|_| "its base64 can't be read".to_string())
}

/// One DER element: its tag, its content, and what follows it. Lengths in
/// the short form or the long form of up to four bytes.
fn der_element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = match first {
        short if short < 0x80 => (usize::from(short), rest),
        long => {
            let count = usize::from(long & 0x7f);
            if count == 0 || count > 4 || rest.len() < count {
                return None;
            }
            let length = rest[..count].iter().fold(0usize, |sum, byte| (sum << 8) | usize::from(*byte));
            (length, &rest[count..])
        }
    };
    (rest.len() >= length).then(|| (tag, &rest[..length], &rest[length..]))
}

/// A DER INTEGER's content as an unsigned number: without the zero byte put
/// before a high bit, and not zero.
fn unsigned(number: &[u8]) -> Option<&[u8]> {
    let number = match number {
        [0, rest @ ..] if !rest.is_empty() => rest,
        other => other,
    };
    (!number.is_empty() && number[0] != 0).then_some(number)
}

/// The modulus and the exponent of an `RSAPublicKey` (RFC 8017, A.1.1),
/// each big-endian without the zero byte DER puts before a high bit.
fn rsa_public_numbers(der: &[u8]) -> Option<(&[u8], &[u8])> {
    const SEQUENCE: u8 = 0x30;
    const INTEGER: u8 = 0x02;
    let (tag, body, after) = der_element(der)?;
    let (n_tag, n, rest) = der_element(body)?;
    let (e_tag, e, end) = der_element(rest)?;
    if tag != SEQUENCE || n_tag != INTEGER || e_tag != INTEGER || !after.is_empty() || !end.is_empty() {
        return None;
    }
    Some((unsigned(n)?, unsigned(e)?))
}

/// An RSA key's RFC 7638 thumbprint, from its `n` and `e` as a JWK has
/// them: the key's own name, from what it is.
fn thumbprint(n: &str, e: &str) -> String {
    b64url(&sha2::Sha256::digest(format!("{{\"e\":\"{e}\",\"kty\":\"RSA\",\"n\":\"{n}\"}}").as_bytes()))
}

impl IdKey {
    /// A new 2048-bit key, as PEM.
    pub fn generate() -> Result<String, String> {
        use aws_lc_rs::encoding::AsDer;
        let pair = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).map_err(|_| "an RSA key could not be made".to_string())?;
        let der = pair.as_der().map_err(|_| "the RSA key could not be written out".to_string())?;
        Ok(pem_of(der.as_ref()))
    }

    /// The key of a PEM text.
    pub fn from_pem(pem: &str) -> Result<Self, String> {
        use aws_lc_rs::signature::KeyPair as _;
        let der = der_of(pem)?;
        let pair = aws_lc_rs::rsa::KeyPair::from_pkcs8(&der).map_err(|e| format!("not an RSA private key this server can use ({e})"))?;
        // The public half as PKCS#1 writes it: SEQUENCE { INTEGER n, INTEGER e }.
        let (n, e) = rsa_public_numbers(pair.public_key().as_ref()).ok_or("its public half can't be read")?;
        let bits = n.len() * 8;
        if bits < MIN_BITS {
            return Err(format!("an RSA key of {bits} bits: {MIN_BITS} at least"));
        }
        let (n, e) = (b64url(n), b64url(e));
        let kid = thumbprint(&n, &e);
        let encoding = EncodingKey::from_rsa_pem(pem_of(&der).as_bytes()).map_err(|e| format!("the key can't be signed with ({e})"))?;
        Ok(Self { encoding, kid, n, e })
    }

    /// The key of the file, made and written there (for its owner alone) if
    /// the file isn't there. A file that is there is never written over.
    pub fn open(path: &Path) -> Result<Self, String> {
        let at = |e: String| format!("{}: {e}", path.display());
        match std::fs::read_to_string(path) {
            Ok(pem) => Self::from_pem(&pem).map_err(at),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let pem = Self::generate().map_err(at)?;
                let key = Self::from_pem(&pem).map_err(at)?;
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                use std::io::Write;
                let mut file = options.open(path).map_err(|e| at(e.to_string()))?;
                file.write_all(pem.as_bytes()).and_then(|()| file.sync_all()).map_err(|e| at(e.to_string()))?;
                Ok(key)
            }
            Err(e) => Err(at(e.to_string())),
        }
    }

    /// The key's id: its RFC 7638 thumbprint.
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// The public key as a JWK Set: what `/jwks` answers. Nothing of the
    /// private half is in it.
    pub fn jwks(&self) -> Value {
        json!({"keys": [{"kty": "RSA", "use": "sig", "alg": "RS256", "kid": self.kid, "n": self.n, "e": self.e}]})
    }

    /// A JWT of these claims, signed RS256 and naming this key.
    pub fn sign(&self, claims: &Value) -> Option<String> {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(self.kid.clone());
        jsonwebtoken::encode(&header, claims, &self.encoding).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{DecodingKey, Validation};

    fn verify(token: &str, jwks: &Value) -> Result<Value, jsonwebtoken::errors::Error> {
        let set: jsonwebtoken::jwk::JwkSet = serde_json::from_value(jwks.clone()).unwrap();
        let mut validation = Validation::new(Algorithm::RS256);
        validation.validate_exp = false;
        validation.required_spec_claims.clear();
        validation.validate_aud = false;
        jsonwebtoken::decode::<Value>(token, &DecodingKey::from_jwk(&set.keys[0]).unwrap(), &validation).map(|d| d.claims)
    }

    #[test]
    fn a_key_is_made_once_kept_for_its_owner_and_signs_what_its_public_half_verifies() {
        let dir = std::env::temp_dir().join(format!("sazare-authz-idkey-{}", crate::session::random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let key = IdKey::open(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let pem = std::fs::read_to_string(&path).unwrap();
        assert!(pem.starts_with(BEGIN) && pem.trim_end().ends_with(END));
        // The same key at the next start: the file is read, not made again.
        let again = IdKey::open(&path).unwrap();
        assert_eq!((again.kid(), again.jwks()), (key.kid(), key.jwks()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), pem);

        // The public half: an RSA signing key by its thumbprint, 2048 bits,
        // and nothing private.
        let jwks = key.jwks();
        let jwk = &jwks["keys"][0];
        assert_eq!((&jwk["kty"], &jwk["use"], &jwk["alg"], &jwk["e"]), (&json!("RSA"), &json!("sig"), &json!("RS256"), &json!("AQAB")));
        assert_eq!(jwks["keys"].as_array().unwrap().len(), 1);
        let n = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(jwk["n"].as_str().unwrap()).unwrap();
        assert_eq!(n.len(), 256);
        assert_eq!(jwk["kid"].as_str().unwrap().len(), 43);
        let mut members: Vec<&str> = jwk.as_object().unwrap().keys().map(String::as_str).collect();
        members.sort_unstable();
        assert_eq!(members, ["alg", "e", "kid", "kty", "n", "use"], "no d, p, q or the rest");

        // What it signs, its public half verifies; RS256, naming the key.
        let token = key.sign(&json!({"sub": "amy", "aud": "app"})).unwrap();
        assert_eq!(verify(&token, &jwks).unwrap()["sub"], "amy");
        let header = jsonwebtoken::decode_header(&token).unwrap();
        assert_eq!((header.alg, header.kid.as_deref()), (Algorithm::RS256, Some(key.kid())));
        // Another key's public half doesn't.
        let other = IdKey::from_pem(&IdKey::generate().unwrap()).unwrap();
        assert_ne!(other.kid(), key.kid());
        assert!(verify(&token, &other.jwks()).is_err());
        // A token changed after it was signed isn't verified.
        let mut parts: Vec<&str> = token.split('.').collect();
        let forged = b64url(br#"{"sub":"drsmith","aud":"app"}"#);
        parts[1] = &forged;
        assert!(verify(&parts.join("."), &jwks).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_holds_no_usable_key_is_refused_and_left_as_it_is() {
        let dir = std::env::temp_dir().join(format!("sazare-authz-idkey-{}", crate::session::random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let short = {
            // (aws-lc makes no key under 2048 bits; an EC key stands for
            // "not an RSA key", and text for "not a key".)
            let rng = aws_lc_rs::rand::SystemRandom::new();
            let ec = aws_lc_rs::signature::EcdsaKeyPair::generate_pkcs8(&aws_lc_rs::signature::ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            pem_of(ec.as_ref())
        };
        for (what, text, said) in [
            ("not a key", "hello\n".to_string(), "not a PKCS#8 private key"),
            ("an empty file", String::new(), "not a PKCS#8 private key"),
            ("base64 that isn't", format!("{BEGIN}\n!!!\n{END}\n"), "base64"),
            ("an EC key", short, "not an RSA private key"),
            ("a PKCS#1 key's header", "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----\n".to_string(), "not a PKCS#8 private key"),
        ] {
            std::fs::write(&path, &text).unwrap();
            let refused = IdKey::open(&path).err().unwrap_or_else(|| panic!("{what}: taken"));
            assert!(refused.contains(said) && refused.contains("authz-key.pem"), "{what}: {refused}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{what}: the file is not written over");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod der_tests {
    use super::*;

    /// RFC 7638, section 3.1: the example key and its thumbprint.
    #[test]
    fn a_key_s_id_is_its_rfc_7638_thumbprint() {
        let n = "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw";
        assert_eq!(thumbprint(n, "AQAB"), "NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs");
    }

    #[test]
    fn the_public_numbers_are_read_from_der_and_nothing_else_is() {
        // SEQUENCE { INTEGER 0x00 0x80 0x01 (a high bit, so a zero before it), INTEGER 0x01 0x00 0x01 }
        let der = [0x30, 0x0a, 0x02, 0x03, 0x00, 0x80, 0x01, 0x02, 0x03, 0x01, 0x00, 0x01];
        assert_eq!(rsa_public_numbers(&der), Some((&[0x80, 0x01][..], &[0x01, 0x00, 0x01][..])));
        // A length in the long form.
        let mut long = vec![0x30, 0x82, 0x01, 0x09, 0x02, 0x82, 0x01, 0x00];
        long.extend(std::iter::repeat_n(0x7f, 256));
        long.extend([0x02, 0x03, 0x01, 0x00, 0x01]);
        let (n, e) = rsa_public_numbers(&long).unwrap();
        assert_eq!((n.len(), e), (256, &[0x01, 0x00, 0x01][..]));
        for (what, bad) in [
            ("cut short", &der[..der.len() - 1]),
            ("something after", &[&der[..], &[0x00]].concat()[..]),
            ("not a sequence", &[0x31, 0x0a, 0x02, 0x03, 0x00, 0x80, 0x01, 0x02, 0x03, 0x01, 0x00, 0x01][..]),
            ("not integers", &[0x30, 0x0a, 0x04, 0x03, 0x00, 0x80, 0x01, 0x02, 0x03, 0x01, 0x00, 0x01][..]),
            ("a third number", &[0x30, 0x0d, 0x02, 0x03, 0x00, 0x80, 0x01, 0x02, 0x03, 0x01, 0x00, 0x01, 0x02, 0x01, 0x01][..]),
            ("a length past the end", &[0x30, 0x7f, 0x02, 0x01, 0x01][..]),
            ("a zero modulus", &[0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x03][..]),
            ("nothing", &[][..]),
        ] {
            assert_eq!(rsa_public_numbers(bad), None, "{what}");
        }
    }
}
