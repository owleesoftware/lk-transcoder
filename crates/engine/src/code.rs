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
/// pairing code's address.
pub(crate) fn is_secure(url: &Url) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1")),
        _ => false,
    }
}

/// Whether a signed address of the storage may be used by an app paired with
/// `server`: `https`, or plain `http` to `localhost` or `127.0.0.1` only when
/// the server's own address is one of those two (a server and its stand-in
/// bucket on one machine, as in development). A server elsewhere never sends
/// a signed address in the clear.
pub(crate) fn signed_address_allowed(url: &Url, server: &Url) -> bool {
    let local = |u: &Url| matches!(u.host_str(), Some("localhost" | "127.0.0.1"));
    match url.scheme() {
        "https" => true,
        "http" => local(url) && local(server),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn a_signed_address_is_plain_http_only_beside_a_local_server() {
        let remote = url("https://api.example.org/");
        let locals = [url("http://localhost:8349/"), url("http://127.0.0.1:8349/")];
        let signed = "?sig=SECRET_SIG";
        // https always.
        for server in locals.iter().chain([&remote]) {
            assert!(signed_address_allowed(
                &url(&format!("https://bucket.example.org/o{signed}")),
                server
            ));
        }
        // http to the machine itself only when the server is on it too.
        for address in ["http://localhost:8350/o", "http://127.0.0.1:8350/o"] {
            let address = url(&format!("{address}{signed}"));
            for server in &locals {
                assert!(
                    signed_address_allowed(&address, server),
                    "{address} {server}"
                );
            }
            assert!(!signed_address_allowed(&address, &remote), "{address}");
        }
        // Never http elsewhere, nor another scheme.
        for address in ["http://198.51.100.7/o", "ftp://localhost/o", "file:///o"] {
            for server in locals.iter().chain([&remote]) {
                assert!(
                    !signed_address_allowed(&url(address), server),
                    "{address} {server}"
                );
            }
        }
    }
}
