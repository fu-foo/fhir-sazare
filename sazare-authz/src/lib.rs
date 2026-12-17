//! sazare's authorization server (design/smart-authorization.md): what issues
//! tokens, apart from what checks them.
//!
//! No dependency on `sazare-server` or `sazare-store`: the server hands over
//! its settings and learns back only what it would of any identity provider
//! (a token's claims, the keys to check it with). Today this is the token
//! endpoint of SMART Backend Services, moved here as it was, and the
//! authorization flow: the
//! check of a request (`authorize`), the browser's session (`session`),
//! login (`login`), the pages (`pages`), what may be granted of the scopes
//! asked for (`scopes`), consent (`consent`), the authorization code
//! with the token it is exchanged for (`code`), the grants that outlive
//! an access token with their refresh tokens (`grants`), the key that
//! signs `id_token`s (`idkey`), a launch from the EHR's side (`launch`),
//! and what is said of a token shown back to this server (`introspect`).

pub mod authorize;
pub mod code;
pub mod consent;
pub mod endpoint;
pub mod grants;
pub mod idkey;
pub mod introspect;
pub mod keys;
pub mod launch;
pub mod login;
pub mod pages;
pub mod scopes;
pub mod session;
pub mod token;

pub use endpoint::Urls;
pub use token::{is_failed_attempt, oauth_error, BackendServices, Client, SeenAssertions, TokenRequest, TOKEN_LIFE_DEFAULT, TOKEN_LIFE_MAX};
