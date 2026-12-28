//! Prints the names of symbols as their languages write them.

use std::fmt::{self, Write as _};

/// The longest name printed, in bytes.
pub(crate) const MAX_NAME: usize = 1024;

/// The longest symbol read: a mangled name is often longer than its printed form.
pub(crate) const MAX_SYMBOL: usize = 16 * 1024;

/// The name of the function whose symbol is `raw`, without the hash of its build and what a compiler
/// added to it, so 2 builds of 1 function match.
pub(crate) fn demangle(raw: &[u8]) -> String {
    demangle_whole(without_suffixes(raw))
}

/// The name of the function whose symbol is `raw` by its debug info. GCC and LLVM add a word without a
/// number only in the symbol table, so here it is the function itself, like Zig's `bench.cold`.
pub(crate) fn demangle_linkage(raw: &[u8]) -> String {
    if ends_in_whole_suffix(raw) {
        demangle_whole(raw)
    } else {
        demangle(raw)
    }
}

/// Whether the name of a `symbol` lost the last word of `name`, which debug info gives the function.
pub(crate) fn is_cut(name: &str, symbol: &str) -> bool {
    let name = name.as_bytes();
    ends_in_whole_suffix(name) && without_suffixes(name) == symbol.as_bytes()
}

/// The name `raw` with all that it ends with, for one that no C compiler added to: the last word of
/// Go's `main.cold` is the function.
pub(crate) fn demangle_whole(raw: &[u8]) -> String {
    let raw = raw.get(..MAX_SYMBOL).unwrap_or(raw);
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

/// `raw` without what GCC and LLVM add to the name of a function for a copy or a part of it.
fn without_suffixes(mut raw: &[u8]) -> &[u8] {
    while let Some(name) = without_suffix(raw) {
        raw = name;
    }
    raw
}

fn without_suffix(raw: &[u8]) -> Option<&[u8]> {
    let (name, last) = split_last(raw)?;
    if is_whole_suffix(last) {
        return Some(name);
    }
    let (name, word) = split_last(name)?;
    let is_digit = match word {
        b"__uniq" | b"cold" | b"constprop" | b"isra" | b"localalias" | b"locality_clone"
        | b"lto_priv" | b"memprof" | b"part" | b"specialized" => u8::is_ascii_digit,
        // LLVM writes the hash of a module in decimal or in hex.
        b"llvm" => u8::is_ascii_hexdigit,
        _ => return None,
    };
    (!last.is_empty() && last.iter().all(is_digit)).then_some(name)
}

fn ends_in_whole_suffix(name: &[u8]) -> bool {
    split_last(name).is_some_and(|(_name, last)| is_whole_suffix(last))
}

/// Whether a compiler adds `word` without a number.
fn is_whole_suffix(word: &[u8]) -> bool {
    matches!(word, b"cfi" | b"cold" | b"localalias")
}

/// What is before the last dot of `name`, if anything is, and what is after it.
fn split_last(name: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut parts = name.rsplitn(2, |byte| *byte == b'.');
    let last = parts.next()?;
    let name = parts.next()?;
    (!name.is_empty()).then_some((name, last))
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

    // Kills a name that keeps the hash of its build, in either of Rust's 2 forms or from LLVM, or what a
    // compiler added for a copy or a part of a function, which another build may not have, one that
    // loses its type arguments, and a C name that is taken for a mangled one.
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
            (["leaf.constprop.0", "leaf.constprop.12"], "leaf"),
            (
                ["leaf.isra.0.cold", "leaf.part.0.constprop.1.isra.2"],
                "leaf",
            ),
            (["leaf.cold", "leaf.cold.1"], "leaf"),
            (["leaf.localalias", "leaf.localalias.3"], "leaf"),
            (["leaf.lto_priv.0", "leaf.locality_clone.4"], "leaf"),
            (["leaf.specialized.1", "leaf.memprof.2"], "leaf"),
            (["leaf.cfi", "leaf.memprof.1.llvm.123.cfi"], "leaf"),
            (["leaf.llvm.123.cold.1", "leaf.cold.1.llvm.9f"], "leaf"),
            // A function inside another has a number of its own.
            (["leaf.0", "leaf.0.constprop.0"], "leaf.0"),
            (
                [
                    "_ZN5space3fooEibc.isra.0.cold",
                    "_ZN5space3fooEibc.llvm.123.constprop.0",
                ],
                "space::foo(int, bool, char)",
            ),
            (
                ["_ZL4leafi", "_ZL4leafi.__uniq.68358509610070717889"],
                "leaf(int)",
            ),
            (
                [
                    "_ZN5bench4leaf17h0123456789abcdefE.cold",
                    "_ZN5bench4leaf17hfedcba9876543210E.llvm.123.cold.1",
                ],
                "bench::leaf",
            ),
            (
                [
                    "_RNvCs1234_5bench4leaf.cold.1.llvm.123",
                    "_RNvCsabcd_5bench4leaf.specialized.2",
                ],
                "bench::leaf",
            ),
        ] {
            for build in builds {
                assert_eq!(demangle(build.as_bytes()), name, "{build}");
            }
        }
    }

    // Kills a name cut at a word that only looks like what a compiler adds, and one cut where the
    // compiler made another function.
    #[test]
    fn a_name_loses_only_what_a_compiler_added() {
        for name in [
            "cold",
            ".cold",
            ".part.0",
            "my.cold.start",
            "leaf.cold.",
            "leaf.cold_start",
            "leafcold",
            "v1.part",
            "leaf.isra",
            "leaf.constprop.",
            "leaf.part.1a",
            "leaf.part.-1",
            "leaf.llvm.",
            "leaf.llvm.xyz",
            "leaf.cfi.0",
            "leaf._omp_fn.0",
            "leaf.resolver",
            "leaf.avx2.0",
            "leaf.resume",
            "leaf.warm",
            "leaf.warm.0",
        ] {
            assert_eq!(demangle(name.as_bytes()), name);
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
            ".cold",
            ".constprop",
            ".isra",
            ".part",
            ".0",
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
