/// HTTP `Authorization` header name.
pub const AUTHORIZATION: &str = "Authorization";

/// The header in which the console's server relays the secret it shares with the API.
pub const RELAY_SECRET: &str = "Bencher-Relay-Secret";
/// The header in which the console's server relays the reader's IP address.
pub const RELAY_CLIENT_IP: &str = "Bencher-Client-IP";

/// Format a bearer token for the HTTP `Authorization` header.
///
/// Returns a value like `Bearer <token>` suitable for the `Authorization` header.
pub fn bearer_header<T: AsRef<str>>(token: T) -> String {
    format!("Bearer {}", token.as_ref())
}

/// Extract the bearer token from an `Authorization` header value.
///
/// Performs case-insensitive matching on the `Bearer` scheme prefix.
/// Returns `Some(token)` with the token trimmed, or `None` if the
/// header value doesn't start with `Bearer `.
pub fn strip_bearer_token(header_value: &str) -> Option<&str> {
    let (scheme, token) = header_value.split_once(' ')?;
    let token = token.trim();
    scheme
        .eq_ignore_ascii_case("Bearer")
        .then_some(token)
        .filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_header_formats() {
        assert_eq!(bearer_header("my_token"), "Bearer my_token");
    }

    #[test]
    fn bearer_header_empty() {
        assert_eq!(bearer_header(""), "Bearer ");
    }

    #[test]
    fn strip_bearer_token_reads_only_a_bearer_token() {
        for (header, token) in [
            ("Bearer my_token", Some("my_token")),
            ("bearer my_token", Some("my_token")),
            ("BEARER my_token", Some("my_token")),
            ("bEaReR my_token", Some("my_token")),
            ("Bearer  my_token ", Some("my_token")),
            ("Basic abc123", None),
            ("Bearertoken", None),
            ("", None),
            ("Bearer ", None),
            ("Bearer   ", None),
        ] {
            assert_eq!(strip_bearer_token(header), token, "{header:?}");
        }
    }
}
