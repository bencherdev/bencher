#![cfg(feature = "plus")]

use slog::Logger;

use super::{FmtBody, escape, one_line};

#[derive(Debug)]
pub struct ServerStatsBody {
    pub server_stats: String,
}

impl FmtBody for ServerStatsBody {
    fn text(&self) -> String {
        let Self { server_stats } = self;
        server_stats
            .lines()
            .map(|line| {
                // The indent of the JSON, which `one_line` trims.
                let indent = line.chars().take_while(|c| *c == ' ').count();
                format!("{:indent$}{}", "", one_line(line))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn html(&self, _log: &Logger) -> String {
        escape(&self.text())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{FmtBody as _, ServerStatsBody};

    // The stats of a self-hosted server name its organizations: a name starts no line of the text,
    // whose lines keep their indents, and it is no markup in the HTML.
    #[test]
    fn a_name_is_one_line_of_text_and_no_markup() {
        let stats = |name: &str| ServerStatsBody {
            server_stats: serde_json::to_string_pretty(&json!({ "organizations": [name] }))
                .unwrap(),
        };
        for name in [
            "Acme <b>Hi</b>",
            "Acme\u{7f}<b>Hi</b>",
            "Acme\u{85}\u{85}<b>Hi</b>",
            "Acme\u{2028}\u{2029}<b>Hi</b>",
        ] {
            assert_eq!(
                stats(name).text(),
                "{\n  \"organizations\": [\n    \"Acme <b>Hi</b>\"\n  ]\n}",
                "{name:?}"
            );
        }
        let html = stats("Acme <b>Hi</b>").html(&slog::Logger::root(slog::Discard, slog::o!()));
        assert!(html.contains("Acme &lt;b&gt;Hi&lt;/b&gt;"), "{html}");
        assert!(!html.contains("<b>"), "{html}");
    }
}
