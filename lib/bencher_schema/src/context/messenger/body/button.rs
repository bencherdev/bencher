use slog::Logger;

use super::{FmtBody, escape, inline_css, one_line};

#[derive(Debug)]
pub struct ButtonBody {
    pub title: String,
    pub preheader: String,
    pub greeting: String,
    pub pre_body: String,
    /// The action the email offers, if any: a notice offers none.
    pub button: Option<Button>,
    pub clipboard: Option<Clipboard>,
    pub post_body: String,
    pub closing: String,
    pub signature: String,
    pub settings_url: String,
}

/// A link drawn as a button, under its text.
#[derive(Debug)]
pub struct Button {
    pub text: String,
    pub url: String,
}

impl Button {
    /// The button's HTML, with its text and its link escaped.
    pub(super) fn template(&self) -> String {
        let Self { text, url } = self;
        format!(
            "
          <br/>
          <div class=\"columns is-centered\">
            <div class=\"column\">
              <div class=\"content has-text-centered\">
                <a class=\"button is-medium is-responsive\" href=\"{url}\" target=\"_blank\" style=\"color:white;background-color:#fc7300;\">{text}</a>
              </div>
            </div>
          </div>",
            url = escape(url),
            text = escape(&one_line(text)),
        )
    }
}

/// A value to copy, under its label, below the button.
#[derive(Debug)]
pub struct Clipboard {
    pub text: String,
    pub target: String,
}

impl FmtBody for ButtonBody {
    fn text(&self) -> String {
        let Self {
            greeting,
            pre_body,
            button,
            clipboard,
            post_body,
            closing,
            signature,
            settings_url,
            ..
        } = self;
        let [greeting, pre_body, post_body, closing, signature] =
            [greeting, pre_body, post_body, closing, signature].map(|text| one_line(text));
        let button = button
            .as_ref()
            .map_or_default(|Button { text, url }| format!("\n{}: {url}", one_line(text)));
        let clipboard = clipboard
            .as_ref()
            .map_or_default(|Clipboard { text, target }| {
                format!("\n{}: {}", one_line(text), one_line(target))
            });

        format!(
            "\n{greeting}\n{pre_body}{button}{clipboard}\n{post_body}\n{closing}\n{signature}\nBencher - Continuous Benchmarking\nManage email settings ({settings_url})"
        )
    }

    fn html(&self, log: &Logger) -> String {
        inline_css(log, self.template())
    }
}

impl ButtonBody {
    /// The HTML before its styles are inlined, with every value escaped.
    // https://github.com/leemunroe/responsive-html-email-template
    fn template(&self) -> String {
        let Self {
            title,
            preheader,
            greeting,
            pre_body,
            button,
            clipboard,
            post_body,
            closing,
            signature,
            settings_url,
        } = self;
        let title = escape(&one_line(title));
        let preheader = escape(&one_line(preheader));
        let greeting = escape(&one_line(greeting));
        let pre_body = escape(&one_line(pre_body));
        let button = button.as_ref().map_or_default(Button::template);
        let clipboard = clipboard
            .as_ref()
            .map_or_default(|Clipboard { target, .. }| {
                format!(
                    "
          <br/>
          <div class=\"content has-text-centered\">
            <code style=\"word-break: break-all;\">
              {target}
            </code>
          </div>",
                    target = escape(&one_line(target))
                )
            });
        let post_body = escape(&one_line(post_body));
        let closing = escape(&one_line(closing));
        let signature = escape(&one_line(signature));
        let settings_url = escape(settings_url);

        format!(
            "<!doctype html>
<html>
  <head>
    <meta charset=\"utf-8\" />
    <meta name=\"viewport\" content=\"width=device-width, initial-scale=1, shrink-to-fit=no\" />
    <meta name=\"theme-color\" content=\"#ffffff\" />
    <title>{title}</title>
    <script defer src=\"https://use.fontawesome.com/releases/v5.15.4/js/all.js\"></script>
  </head>
  <body>
    <span class=\"preheader\" style=\"
    color: transparent;
    display: none;
    height: 0;
    max-height: 0;
    max-width: 0;
    opacity: 0;
    overflow: hidden;
    mso-hide: all;
    visibility: hidden;
    width: 0;
    \">{preheader}</span>
    <section class=\"section\">
    <div class=\"container\">
    <div class=\"box\">
      <div class=\"columns is-centered\">
        <div class=\"column\">
          <h1 class=\"title\"><img src=\"https://bencher.dev/favicon.png\" width=\"32\" height=\"32\" alt=\"🐰\" /> {title}</h1>
          <br/>
          <p>{greeting}</p>
          <p>{pre_body}</p>{button}{clipboard}
          <p>{post_body}</p>
          <br/>
          <p>{closing}</p>
          <p>{signature}</p>
          <br/>
          <hr/>
          <div class=\"content has-text-centered\">
            <p>Bencher - Continuous Benchmarking</p>
            <a href=\"{settings_url}\">Manage email settings</a>
          </div>
        </div>
      </div>
    </div>
    </div>
    </section>
  </body>
</html>
"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Button, ButtonBody, Clipboard, FmtBody as _};

    const CHOSEN: &str = "<b>&\"x'";
    const ESCAPED: &str = "&lt;b&gt;&amp;&quot;x&#39;";

    // A name a person chooses, such as an organization's, reaches every place the template puts a
    // value, and none of it is markup there.
    #[test]
    fn template_escapes_every_value() {
        let body = ButtonBody {
            title: format!("Invitation to join {CHOSEN}"),
            preheader: CHOSEN.to_owned(),
            greeting: format!("Ahoy {CHOSEN}!"),
            pre_body: format!("{CHOSEN} invited you to join {CHOSEN}."),
            button: Some(Button {
                text: format!("Join {CHOSEN}"),
                url: format!("https://bencher.example/auth/login?a=1&b={CHOSEN}"),
            }),
            clipboard: Some(Clipboard {
                text: "Token".to_owned(),
                target: CHOSEN.to_owned(),
            }),
            post_body: CHOSEN.to_owned(),
            closing: CHOSEN.to_owned(),
            signature: CHOSEN.to_owned(),
            settings_url: format!("https://bencher.example/help?{CHOSEN}"),
        };
        let template = body.template();
        assert!(!template.contains(CHOSEN), "{template}");
        assert!(!template.contains("a=1&b"), "{template}");
        // The title twice, then each other value, the body's two.
        assert_eq!(template.matches(ESCAPED).count(), 13, "{template}");
        assert!(
            template.contains(&format!(
                "href=\"https://bencher.example/auth/login?a=1&amp;b={ESCAPED}\""
            )),
            "{template}"
        );
    }

    // A notice offers no action: its one link is the settings link every email ends with.
    #[test]
    fn notice_links_only_its_settings() {
        let notice = ButtonBody {
            title: "Bencher Email Changed".to_owned(),
            preheader: String::new(),
            greeting: "Ahoy Ada,".to_owned(),
            pre_body: "Your email changed.".to_owned(),
            button: None,
            clipboard: None,
            post_body: String::new(),
            closing: String::new(),
            signature: String::new(),
            settings_url: "https://bencher.example/help".to_owned(),
        };
        let template = notice.template();
        assert_eq!(template.matches("href=").count(), 1, "{template}");
        assert!(
            template.contains("href=\"https://bencher.example/help\""),
            "{template}"
        );
        assert!(!template.contains("class=\"button"), "{template}");
        let text = notice.text();
        assert_eq!(text.matches("https://").count(), 1, "{text}");
    }
}
