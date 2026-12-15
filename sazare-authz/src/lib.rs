//! sazare's authorization server (design/smart-authorization.md): what issues
//! tokens, apart from what checks them.
//!
//! No dependency on `sazare-server` or `sazare-store`: the server hands over
//! its settings and learns back only what it would of any identity provider
//! (a token's claims, the keys to check it with). Today this is the token
//! endpoint of SMART Backend Services, moved here as it was, and the check
//! of an authorization request (`authorize`), which no route uses yet.

pub mod authorize;
pub mod endpoint;
pub mod keys;
pub mod token;

pub use endpoint::Urls;
pub use token::{is_failed_attempt, oauth_error, BackendServices, Client, SeenAssertions, TokenRequest, TOKEN_LIFE_DEFAULT, TOKEN_LIFE_MAX};
