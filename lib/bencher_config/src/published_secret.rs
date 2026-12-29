use bencher_json::{Secret, system::config::JsonSecurity};

/// Every value that the public documentation shows, or ever showed, for `security.secret_key` or
/// `security.relay_secret`, so no server may take one as a secret of its own.
const PUBLISHED_SECRETS: [&str; 5] = [
    // The placeholder of the documentation.
    "<openssl rand -hex 32>",
    "UJu7Cpxb-zFaJYqXD-3mDDSDyj-ZvfxZFZs-X58xjxPy",
    "4Hn8qPzR-x2WcL6vT-mY9dKs3B-QeF7jA1uG5oN",
    "XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX",
    "string",
];

/// A secret in the server's configuration that everyone can read in the documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PublishedSecretError {
    #[error(
        "`security.secret_key` in the server's configuration is an example from the Bencher documentation, so the server does not start. Set it to a key of your own, which `openssl rand -hex 32` makes. Users stay signed in and API keys keep working, but what the old key made stops working: callbacks that wait for their delivery, codes and unsubscribe links in emails already sent, registry tokens, artifact uploads of running Jobs, and GitHub repository links not yet finished. If this database last ran on a version before v0.6.18, its deprecated user API tokens stop working too: to keep them, run v0.6.24 once with the old key first"
    )]
    SecretKey,
    #[error(
        "`security.relay_secret` in the server's configuration is an example from the Bencher documentation, so the server does not start. Set it, and `BENCHER_RELAY_SECRET` of the Console server, to a secret of your own, which `openssl rand -hex 32` makes. Nothing is lost with the old secret"
    )]
    RelaySecret,
}

/// Refuse a configuration whose secret the documentation has published.
pub fn check_published_secrets(security: &JsonSecurity) -> Result<(), PublishedSecretError> {
    let JsonSecurity {
        issuer: _,
        secret_key,
        relay_secret,
    } = security;
    if is_published(secret_key) {
        return Err(PublishedSecretError::SecretKey);
    }
    if relay_secret.as_ref().is_some_and(is_published) {
        return Err(PublishedSecretError::RelaySecret);
    }
    Ok(())
}

/// Whether the documentation shows the secret. A `Secret` keeps the whitespace around it, such as
/// the line break at the end of a file.
fn is_published(secret: &Secret) -> bool {
    PUBLISHED_SECRETS.contains(&secret.as_ref().trim())
}

#[cfg(test)]
mod tests {
    use bencher_json::Secret;

    use super::PublishedSecretError;
    use crate::{Config, ConfigTx, ConfigTxError};

    /// The refusal of a server with `secret_key` and `relay_secret`, if it is refused.
    fn refusal(secret_key: &str, relay_secret: Option<&str>) -> Option<PublishedSecretError> {
        let mut json = Config::default().into_inner();
        json.security.secret_key = secret_key.parse().unwrap();
        json.security.relay_secret = relay_secret.map(|secret| secret.parse::<Secret>().unwrap());
        match ConfigTx::new(json.into()) {
            Ok(_) => None,
            Err(ConfigTxError::PublishedSecret(error)) => Some(error),
            Err(error) => panic!("{error}"),
        }
    }

    // Kills a server that takes a value the documentation showed at any time, in either field and
    // with the line break of a file around it, or that refuses a secret of its own.
    #[test]
    fn a_secret_of_the_documentation_is_refused_in_either_field() {
        const OWN: &str = "a-secret-of-our-own";
        for published in [
            "UJu7Cpxb-zFaJYqXD-3mDDSDyj-ZvfxZFZs-X58xjxPy",
            "4Hn8qPzR-x2WcL6vT-mY9dKs3B-QeF7jA1uG5oN",
            "XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX",
            "string",
            "<openssl rand -hex 32>",
        ] {
            for written in [published.to_owned(), format!("{published}\n")] {
                assert_eq!(
                    refusal(&written, None),
                    Some(PublishedSecretError::SecretKey),
                    "{written:?}"
                );
                assert_eq!(
                    refusal(OWN, Some(&written)),
                    Some(PublishedSecretError::RelaySecret),
                    "{written:?}"
                );
            }
        }
        for own in [OWN, "strings"] {
            assert_eq!(refusal(own, None), None, "{own}");
            assert_eq!(refusal(OWN, Some(own)), None, "{own}");
        }
    }

    // Kills a refusal that does not name its field, or how to make another value.
    #[test]
    fn a_refusal_names_its_field_and_the_command_for_a_new_value() {
        for (error, field) in [
            (PublishedSecretError::SecretKey, "`security.secret_key`"),
            (PublishedSecretError::RelaySecret, "`security.relay_secret`"),
        ] {
            let message = error.to_string();
            assert!(message.starts_with(field), "{message}");
            assert!(message.contains("`openssl rand -hex 32`"), "{message}");
        }
    }
}
