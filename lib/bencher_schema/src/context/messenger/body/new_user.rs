use slog::Logger;
use url::Url;

use super::{FmtBody, escape, one_line};

#[derive(Debug)]
pub struct NewUserBody {
    pub admin: String,
    pub console_url: Url,
    pub name: String,
    pub email: String,
    pub invited: bool,
    pub method: String,
    /// The user's profile on the server's GitHub, for a user who signed up with GitHub.
    pub github: Option<Url>,
}

impl FmtBody for NewUserBody {
    fn text(&self) -> String {
        let Self {
            admin,
            console_url,
            name,
            email,
            invited,
            method,
            github,
        } = self;
        let [admin, name, email] = [admin, name, email].map(|text| one_line(text));
        let github = github
            .as_ref()
            .map_or_default(|github| format!("\n        GitHub: {github}"));
        format!(
            "Ahoy {admin},
        A new user {invited_or_joined} your Bencher instance ({console_url}) via {method}!

        Name: {name}
        Email: {email}{github}

        🐰 Bencher
        ",
            invited_or_joined = invited_or_joined(*invited)
        )
    }

    fn html(&self, _log: &Logger) -> String {
        let Self {
            admin,
            console_url,
            name,
            email,
            invited,
            method,
            github,
        } = self;
        let (admin, console_url, name, email, method) = (
            escape(&one_line(admin)),
            escape(console_url.as_str()),
            escape(&one_line(name)),
            escape(&one_line(email)),
            escape(method),
        );
        let github_link = github.as_ref().map_or_default(|github| {
            let github = escape(github.as_str());
            format!(r#"<a href="{github}">View {name} on GitHub</a><br/>"#)
        });
        format!(
            "<!doctype html>
<html>
    <head>
        <meta charset=\"utf-8\" />
        <meta name=\"viewport\" content=\"width=device-width, initial-scale=1, shrink-to-fit=no\" />
        <meta name=\"theme-color\" content=\"#ffffff\" />
        <title>New user {invited_or_joined} Bencher</title>
    </head>
    <body>
        <p>Ahoy {admin},</p>
        <p>A new user {invited_or_joined} your Bencher instance ({console_url}) via {method}!</p>
        <br />
        <p>Name: {name}</p>
        <p>Email: {email}</p>
        <br />
        {github_link}
        <br />
        <a href=\"mailto:{email}?subject=Any%20advice%3F\">Ask for advice</a>
        <br />
        <p>🐰 Bencher</p>
    </body>
</html>",
            invited_or_joined = invited_or_joined(*invited)
        )
    }
}

fn invited_or_joined(invited: bool) -> &'static str {
    if invited {
        "was invited to"
    } else {
        "has joined"
    }
}

#[cfg(test)]
mod tests {
    use super::{FmtBody as _, NewUserBody};

    fn body(github: Option<&str>) -> NewUserBody {
        NewUserBody {
            admin: "Admin User".to_owned(),
            console_url: "https://bencher.example.com".parse().unwrap(),
            name: "octo-cat".to_owned(),
            email: "octo-cat@example.com".to_owned(),
            invited: false,
            method: "GitHub".to_owned(),
            github: github.map(|github| github.parse().unwrap()),
        }
    }

    // An address may hold HTML in a quoted local part, so every value the notice interpolates is
    // escaped.
    #[test]
    fn html_escapes_every_interpolated_value() {
        let body = NewUserBody {
            admin: "Ada".to_owned(),
            console_url: "https://bencher.example/it's".parse().unwrap(),
            name: "O'Brien".to_owned(),
            email: "\"<a href='https://evil.example'>x</a>\"@example.com".to_owned(),
            invited: false,
            method: "email".to_owned(),
            github: Some("https://github.example/O'Brien".parse().unwrap()),
        };
        let html = body.html(&slog::Logger::root(slog::Discard, slog::o!()));
        assert!(!html.contains("<a href='https://evil.example'>"), "{html}");
        assert!(
            html.contains(
                "&quot;&lt;a href=&#39;https://evil.example&#39;&gt;x&lt;/a&gt;&quot;@example.com"
            ),
            "{html}"
        );
        assert!(html.contains("O&#39;Brien"), "{html}");
        assert!(html.contains("https://bencher.example/it&#39;s"), "{html}");
        assert!(
            html.contains(r#"<a href="https://github.example/O&#39;Brien">"#),
            "{html}"
        );
    }

    // Kills a link to github.com for a user of a GitHub Enterprise Server, and a link for a user
    // with no GitHub profile, in the HTML or the text.
    #[test]
    fn the_github_link_goes_to_the_user_profile() {
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let enterprise = body(Some("https://github.example.com/octo-cat"));
        let without = body(None);
        let (html, text) = (enterprise.html(&log), enterprise.text());

        assert!(
            html.contains(
                r#"<a href="https://github.example.com/octo-cat">View octo-cat on GitHub</a>"#
            ),
            "{html}"
        );
        assert!(
            text.contains("GitHub: https://github.example.com/octo-cat\n"),
            "{text}"
        );
        for body in [html, text] {
            assert!(!body.contains("https://github.com/"), "{body}");
        }
        assert!(!without.html(&log).contains("on GitHub"));
        assert!(!without.text().contains("GitHub:"));
    }
}
