//! Prints the names of symbols as their languages write them.

use std::fmt::{self, Write as _};

/// The longest name printed, in bytes.
pub(crate) const MAX_NAME: usize = 1024;

/// The longest symbol read: a mangled name is often longer than its printed form.
pub(crate) const MAX_SYMBOL: usize = 16 * 1024;

/// The name of the symbol `raw`, without the hash of its build, so 2 builds of 1 function match.
pub(crate) fn demangle(raw: &[u8]) -> String {
    let raw = raw.get(..MAX_SYMBOL).unwrap_or(raw);
    let raw = without_hash(raw);
    let mut name = Name::default();
    if let Ok(symbol) = std::str::from_utf8(raw)
        && let Ok(symbol) = rustc_demangle::try_demangle(symbol)
    {
        // The alternate form is the one without the hash. A cut name ends the print early.
        let _cut = write!(name, "{symbol:#}");
        return name.finish();
    }
    if raw.starts_with(b"_Z")
        && let Ok(symbol) = cpp_demangle::Symbol::new(raw)
    {
        let _cut = symbol.structured_demangle(&mut name, &cpp_demangle::DemangleOptions::new());
        if !name.0.is_empty() {
            return name.finish();
        }
    }
    text(raw)
}

/// `raw` as text that is safe to print on 1 line, cut at [`MAX_NAME`].
pub(crate) fn text(raw: &[u8]) -> String {
    let mut name = Name::default();
    for chunk in raw.get(..MAX_SYMBOL).unwrap_or(raw).utf8_chunks() {
        let invalid = if chunk.invalid().is_empty() {
            ""
        } else {
            "\u{fffd}"
        };
        if name.write_str(chunk.valid()).is_err() || name.write_str(invalid).is_err() {
            break;
        }
    }
    name.finish()
}

/// `raw` without the hash that LLVM adds to a function it moved between modules.
fn without_hash(raw: &[u8]) -> &[u8] {
    const SUFFIX: &[u8] = b".llvm.";
    raw.windows(SUFFIX.len())
        .rposition(|window| window == SUFFIX)
        .and_then(|at| raw.split_at_checked(at))
        .filter(|(_name, suffix)| suffix.iter().skip(SUFFIX.len()).all(u8::is_ascii_hexdigit))
        .map_or(raw, |(name, _suffix)| name)
}

/// A name that takes no more once it is [`MAX_NAME`] long, so a symbol that prints as gigabytes
/// stops while it is printed.
#[derive(Default)]
struct Name(String);

impl Name {
    fn finish(self) -> String {
        self.0
    }
}

impl fmt::Write for Name {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for character in s.chars() {
            let character = if character.is_control() {
                char::REPLACEMENT_CHARACTER
            } else {
                character
            };
            if self.0.len() + character.len_utf8() > MAX_NAME {
                return Err(fmt::Error);
            }
            self.0.push(character);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use hegel::{TestCase, generators as gs};

    use super::*;

    // Kills a name that keeps the hash of its build, in either of Rust's 2 forms or from LLVM, one
    // that loses its type arguments, and a C name that is taken for a mangled one.
    #[test]
    fn names_of_2_builds_match() {
        for (builds, name) in [
            (
                [
                    "_ZN5bench4leaf17h0123456789abcdefE",
                    "_ZN5bench4leaf17hfedcba9876543210E",
                ],
                "bench::leaf",
            ),
            (
                ["_RNvCs1234_5bench4leaf", "_RNvCsabcd_5bench4leaf"],
                "bench::leaf",
            ),
            (
                [
                    "_ZN5bench4leaf17h0123456789abcdefE.llvm.12345678",
                    "_ZN5bench4leaf17hfedcba9876543210E.llvm.87654321",
                ],
                "bench::leaf",
            ),
            (["leaf.llvm.12345678", "leaf.llvm.87654321"], "leaf"),
            (
                ["_ZN5space3fooEibc", "_ZN5space3fooEibc"],
                "space::foo(int, bool, char)",
            ),
            (["leaf_a", "leaf_a"], "leaf_a"),
        ] {
            for build in builds {
                assert_eq!(demangle(build.as_bytes()), name, "{build}");
            }
        }
    }

    // Kills a cap that is applied only once the whole name is printed, which takes gigabytes for a few
    // hundred bytes of a symbol.
    #[test]
    fn a_name_that_doubles_at_every_level_is_cut_while_it_is_printed() {
        // Each argument holds the one before it twice.
        let ids = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ".chars();
        let ids: Vec<String> = std::iter::once("S_".to_owned())
            .chain(ids.map(|id| format!("S{id}_")))
            .collect();
        let mut cpp = "_Z1f1AIiiE".to_owned();
        for last in &ids[1..31] {
            cpp.extend(["S_I", last, last, "E"]);
        }
        let rust = format!("_RINvC1a1b{}EE", "TB8_".repeat(20));

        for symbol in [cpp, rust] {
            let started = Instant::now();
            let name = demangle(symbol.as_bytes());

            assert!(name.len() <= MAX_NAME, "{} bytes", name.len());
            assert!(started.elapsed() < Duration::from_secs(1), "{symbol}");
        }
    }

    // Kills a cap on what is read, which is shorter than what is written in its place.
    #[test]
    fn a_name_that_ends_in_a_control_character_is_within_its_cap() {
        let long = "a".repeat(MAX_NAME - 1);

        assert_eq!(text(format!("{long}\x01").as_bytes()), long);
    }

    // Kills a name that breaks the line it is on, or the terminal of who reads it.
    #[test]
    fn control_characters_never_reach_a_name() {
        assert_eq!(
            demangle(b"a\x1b[31m\nb\xff"),
            "a\u{fffd}[31m\u{fffd}b\u{fffd}"
        );
    }

    // Kills a name that panics, is over its cap, or holds a control character, for any symbol.
    #[hegel::test]
    fn property_any_symbol_has_a_short_clean_name(tc: TestCase) {
        let parts = gs::sampled_from(vec![
            "_Z",
            "_R",
            "N",
            "Nv",
            "C1a",
            "17h0123456789abcdef",
            "E",
            "S_",
            "S0_",
            "T_",
            "I",
            "1A",
            "St",
            "B_",
            "B0_",
            "K",
            "P",
            "F",
            "X",
            "L",
            "dp",
            ".llvm.",
            "\u{1b}",
            "9999999999",
            "i",
        ]);
        let mut symbol = tc
            .draw(gs::sampled_from(vec!["_Z", "_R", "_ZN", ""]))
            .to_owned();
        for part in tc.draw(gs::vecs(parts).max_size(40)) {
            symbol.push_str(part);
        }
        let mut symbol = symbol.into_bytes();
        symbol.extend(tc.draw(gs::binary().max_size(8)));

        let name = demangle(&symbol);

        assert!(name.len() <= MAX_NAME);
        assert!(!name.chars().any(char::is_control), "{name:?}");
    }
}
