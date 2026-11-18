use std::fmt;

use url::Url;

use super::body::{Body, FmtBody};

/// The one value of `List-Unsubscribe-Post`, which makes the `List-Unsubscribe` link one click.
pub const LIST_UNSUBSCRIBE_POST: &str = "List-Unsubscribe=One-Click";

pub struct Message {
    pub to_name: Option<String>,
    pub to_email: String,
    pub subject: Option<String>,
    /// Where a mail client's own unsubscribe button posts, by RFC 8058, for a bulk email.
    pub list_unsubscribe: Option<Url>,
    pub body: Option<Body>,
}

// Never prints the subject or the body, either of which may carry a code or a link.
impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("to_email", &self.to_email)
            .finish_non_exhaustive()
    }
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let to_email = format!("<{}>", self.to_email);
        let list_unsubscribe = self
            .list_unsubscribe
            .as_ref()
            .map(|url| {
                format!(
                    "\nList-Unsubscribe: <{url}>\nList-Unsubscribe-Post: {LIST_UNSUBSCRIBE_POST}"
                )
            })
            .unwrap_or_default();
        write!(
            f,
            "\nTo: {}\nSubject: {}{list_unsubscribe}\nBody: {}",
            self.to_name
                .clone()
                .map(|name| format!("{name} {to_email}>"))
                .unwrap_or(to_email),
            self.subject.clone().unwrap_or_default(),
            self.body.as_ref().map(FmtBody::text).unwrap_or_default(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Body, Message};
    use crate::context::SignInBody;

    #[test]
    fn debug_leaves_out_the_subject_and_the_body() {
        let message = Message {
            to_name: Some("Ada".to_owned()),
            to_email: "ada@example.com".to_owned(),
            subject: Some("Your Bencher code is 123456".to_owned()),
            list_unsubscribe: None,
            body: Some(Body::SignIn(SignInBody::Code {
                sign_up: false,
                code: "123456".parse().unwrap(),
                link: "https://bencher.dev/auth/confirm#secret".parse().unwrap(),
            })),
        };
        let debug = format!("{message:?}");
        assert!(debug.contains("ada@example.com"), "{debug}");
        for secret in ["123456", "/auth/confirm", "secret"] {
            assert!(!debug.contains(secret), "{debug}");
        }
    }

    // The stdout messenger prints an email's unsubscribe headers as SMTP sends them, and none for
    // an email without.
    #[test]
    fn display_prints_the_unsubscribe_headers() {
        let message = |list_unsubscribe: Option<&str>| Message {
            to_name: None,
            to_email: "ada@example.com".to_owned(),
            subject: Some("2 new alerts in Bencher".to_owned()),
            list_unsubscribe: list_unsubscribe.map(|url| url.parse().unwrap()),
            body: None,
        };
        let url = "https://bencher.example/api/v0/auth/unsubscribe?token=a.b.c";

        let display = message(Some(url)).to_string();
        assert!(
            display.contains(&format!(
                "\nSubject: 2 new alerts in Bencher\nList-Unsubscribe: <{url}>\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\n"
            )),
            "{display}"
        );
        let display = message(None).to_string();
        assert!(!display.contains("List-Unsubscribe"), "{display}");
    }
}
