/// Whether a setup's text is what it looks like: one line, with no character that nobody sees and no
/// space but the ordinary one.
pub fn is_visible(text: &str) -> bool {
    !text.contains(|c: char| c.is_control() || is_hidden(c) || (c.is_whitespace() && c != ' '))
}

/// A setup's text as one line of visible text, which is empty if nobody sees any of it.
pub fn setup_line(text: &str) -> String {
    line(text, is_hidden)
}

/// The name of an outside app as one line of visible text, which is empty if nobody sees any of it.
/// It keeps the blank characters that a setup's text may not have.
pub fn app_line(text: &str) -> String {
    line(text, is_invisible)
}

fn line(text: &str, is_dropped: fn(char) -> bool) -> String {
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !is_dropped(*c))
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Invisible formatting characters, which can disguise a name. The two joiners that some scripts and
/// emoji use are among them, since a name that differs by one alone looks the same.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// What nobody sees in a setup's text: the invisible characters, and those that look blank or only
/// change how the character before them looks.
fn is_hidden(c: char) -> bool {
    is_invisible(c)
        || matches!(
            c,
            '\u{034F}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{17B4}'
                | '\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FFA0}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

#[cfg(test)]
mod tests {
    use super::{app_line, is_visible, setup_line};

    // Kills a set that lost a character or an end of a range, one that took a neighbor which people
    // can see, a control character that stays, and one rule for a setup and an outside app.
    #[test]
    fn a_setup_hides_more_than_the_name_of_an_app() {
        let in_both = "\u{0}\u{1B}\u{7F}\u{80}\u{9F}\u{AD}\u{61C}\u{180E}\u{200B}\u{200C}\u{200D}\
            \u{200F}\u{202A}\u{202E}\u{2060}\u{2066}\u{2069}\u{FEFF}\u{FFF9}\u{FFFB}";
        let in_a_setup = "\u{34F}\u{115F}\u{1160}\u{17B4}\u{17B5}\u{180B}\u{180D}\u{180F}\u{2800}\
            \u{3164}\u{FE00}\u{FE0F}\u{FFA0}\u{E0000}\u{E0061}\u{E0FFF}";
        let in_neither = "\u{34E}\u{350}\u{115E}\u{1161}\u{17B3}\u{17B6}\u{180A}\u{1810}\u{2010}\
            \u{27FF}\u{2801}\u{3163}\u{3165}\u{FE10}\u{FF9F}\u{FFA1}\u{FFFC}\u{E1000}\
            \u{1F600}";
        let shown = |c, is_shown| {
            if is_shown {
                format!("a{c}b")
            } else {
                "ab".to_owned()
            }
        };
        for (chars, app_shows, setup_shows) in [
            (in_both, false, false),
            (in_a_setup, true, false),
            (in_neither, true, true),
        ] {
            for c in chars.chars() {
                let text = format!("a{c}b");
                let code = u32::from(c);
                assert_eq!(app_line(&text), shown(c, app_shows), "{code:X}");
                assert_eq!(setup_line(&text), shown(c, setup_shows), "{code:X}");
                assert_eq!(is_visible(&text), setup_shows, "{code:X}");
            }
        }
    }

    // Kills a space that looks like the ordinary one and is another.
    #[test]
    fn the_ordinary_space_is_the_only_one() {
        assert!(is_visible(" a b "));
        let spaces =
            "\t\n\r\u{85}\u{A0}\u{1680}\u{2000}\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}";
        for space in spaces.chars() {
            let text = format!("{space}a{space}b{space}");
            let code = u32::from(space);
            assert!(!is_visible(&text), "{code:X}");
            assert_eq!(setup_line(&text), "a b", "{code:X}");
            assert_eq!(app_line(&text), "a b", "{code:X}");
        }
    }
}
