//! The pairing code: the API's address, then `#`, then the one-time token.

use std::fmt;

use url::Url;

/// What the code holds. The token is a secret: `Debug` does not print it.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode {
    pub server: Url,
    pub token: String,
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingCode")
            .field("server", &self.server.as_str())
            .field("token", &"***")
            .finish()
    }
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum CodeError {
    #[error("the code is empty")]
    Empty,
    #[error("the code has no token after the address")]
    NoToken,
    #[error("the address in the code is not the address of a server")]
    BadAddress,
    #[error("the address must be https")]
    NotSecure,
}

/// `https`, or `http` only for `localhost` and `127.0.0.1`: the rule for the
/// pairing code's address and for a signed address alike.
pub(crate) fn is_secure(url: &Url) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1")),
        _ => false,
    }
}

/// Splits at the first '#'. The address must be an origin: http or https, a host,
/// no path but "/", no query, no user name. http only for localhost and 127.0.0.1.
pub fn parse_code(text: &str) -> Result<PairingCode, CodeError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(CodeError::Empty);
    }
    let (address, token) = text.split_once('#').ok_or(CodeError::NoToken)?;
    if token.is_empty() {
        return Err(CodeError::NoToken);
    }
    let server = Url::parse(address).map_err(|_| CodeError::BadAddress)?;
    let is_origin = matches!(server.scheme(), "http" | "https")
        && server.host_str().is_some()
        && server.path() == "/"
        && server.query().is_none()
        && server.fragment().is_none()
        && server.username().is_empty()
        && server.password().is_none();
    if !is_origin {
        return Err(CodeError::BadAddress);
    }
    if !is_secure(&server) {
        return Err(CodeError::NotSecure);
    }
    Ok(PairingCode {
        server,
        token: token.to_owned(),
    })
}
