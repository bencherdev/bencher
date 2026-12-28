//! Reads the 2 kinds of text that name code: the kernel's own list of symbols, and the map file of
//! a runtime that makes code while it runs.

use std::io::{self, BufRead as _, BufReader, Read};

use bencher_output_protocol::kallsyms;

use crate::clock::Clock;
use crate::demangle;
use crate::nearest::{Extent, Nearest};

/// The longest file read.
pub(crate) const MAX_LENGTH: u64 = 64 * 1024 * 1024;

const MAX_LINES: usize = 1_000_000;

/// The most of a line that is read: an address, a size, and a name.
const MAX_LINE: u64 = 4096;

/// The kernel's name for each of `addresses`, which are in order, from its `list` of its symbols.
pub(crate) fn kernel_names<R>(
    list: R,
    addresses: &[u64],
    clock: &mut Clock,
) -> io::Result<Vec<(usize, String)>>
where
    R: Read,
{
    let mut nearest = Nearest::new(addresses);
    each_line(list, clock, |line, clock| {
        if let Some((start, name)) = kallsyms::code(line) {
            let name = demangle::demangle(name);
            let wins = |known, _name: &_| start >= known;
            nearest.offer(start, Extent::ToNext, &name, wins, clock);
        }
    })?;
    Ok(nearest.finish().collect())
}

/// The name of the code at each of `addresses`, which are in order, from a runtime's map file: a start,
/// a size, and a name on each line. Of 2 that cover an address the later 1 wins, since a runtime uses
/// its memory again.
pub(crate) fn runtime_names<R>(
    map: R,
    addresses: &[u64],
    clock: &mut Clock,
) -> io::Result<Vec<(usize, String)>>
where
    R: Read,
{
    let mut nearest = Nearest::new(addresses);
    each_line(map, clock, |line, clock| {
        let mut fields = line.splitn(3, |byte| *byte == b' ');
        let (Some(start), Some(size), Some(name)) = (
            fields.next().and_then(hex),
            fields.next().and_then(hex),
            fields.next(),
        ) else {
            return;
        };
        let name = demangle::demangle_whole(name);
        nearest.offer(start, Extent::Size(size), &name, |_, _| true, clock);
    })?;
    Ok(nearest.finish().collect())
}

/// Gives each line of `text` to `take` without its end, up to the limits, and skips the rest of a line
/// that is too long.
fn each_line<R, F>(text: R, clock: &mut Clock, mut take: F) -> io::Result<()>
where
    R: Read,
    F: FnMut(&[u8], &mut Clock),
{
    let mut text = BufReader::new(text.take(MAX_LENGTH));
    let mut line = Vec::new();
    for _ in 0..MAX_LINES {
        line.clear();
        if clock.is_up() || (&mut text).take(MAX_LINE).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if line.pop_if(|last| *last == b'\n').is_none() && line.len() as u64 == MAX_LINE {
            text.skip_until(b'\n')?;
        }
        take(&line, clock);
    }
    Ok(())
}

/// A number in hex, with or without a mark that says so.
fn hex(digits: &[u8]) -> Option<u64> {
    let digits = digits.strip_prefix(b"0x").unwrap_or(digits);
    u64::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hegel::{TestCase, generators as gs};

    use super::*;

    fn clock() -> Clock {
        Clock::new(Duration::from_secs(60))
    }

    fn owned(names: &[(usize, &str)]) -> Vec<(usize, String)> {
        names
            .iter()
            .map(|(index, name)| (*index, (*name).to_owned()))
            .collect()
    }

    // Kills data taken for code, a module's name or a compiler's suffix left on its symbol, and an
    // address before the first symbol that takes its name.
    #[test]
    fn the_kernels_list_names_the_code_at_and_after_each_symbol() {
        let list = b"\
0000000000000100 T _text
0000000000000180 d a_table
0000000000000200 t do_work
0000000000000300 T finish\t[module]
0000000000000400 t do_work.isra.0.cold\t[module]
";
        let addresses = [0x80, 0x190, 0x200, 0x2ff, 0x305, 0x400];

        let names = kernel_names(&list[..], &addresses, &mut clock());

        assert_eq!(
            names.unwrap(),
            owned(&[
                (1, "_text"),
                (2, "do_work"),
                (3, "do_work"),
                (4, "finish"),
                (5, "do_work")
            ])
        );
    }

    // Kills the first of 2 names at 1 address, where the last one listed names the code.
    #[test]
    fn the_last_of_2_names_at_1_address_is_the_kernels() {
        let list = b"\
0000000000000100 T memcpy
0000000000000100 T __memcpy
0000000000000200 T next
";

        let names = kernel_names(&list[..], &[0x100, 0x180], &mut clock());

        assert_eq!(names.unwrap(), owned(&[(0, "__memcpy"), (1, "__memcpy")]));
    }

    // Kills 1 name for the whole kernel, which a guest that hides its addresses lists at 0.
    #[test]
    fn a_list_without_addresses_names_nothing() {
        let list = b"\
0000000000000000 T _text
0000000000000000 t do_work
";

        let names = kernel_names(&list[..], &[0x80, u64::MAX - 1], &mut clock());

        assert_eq!(names.unwrap(), []);
    }

    // Kills a name cut at its first space or before a last word that is its own, code that is named past
    // its end, and the name of code that the runtime has since replaced.
    #[test]
    fn a_runtimes_map_names_the_code_it_holds_last() {
        let map = b"\
100 10 LazyCompile:~old /work.js:1
105 b LazyCompile:~older /work.js:1
0x200 20 py::outer:/work.py
not a line
100 10 LazyCompile:*new /work.js:1
300 10 Cache.cold
";

        let names = runtime_names(&map[..], &[0x105, 0x110, 0x21f, 0x300], &mut clock());

        assert_eq!(
            names.unwrap(),
            owned(&[
                (0, "LazyCompile:*new /work.js:1"),
                (2, "py::outer:/work.py"),
                (3, "Cache.cold")
            ])
        );
    }

    // Kills a line that takes memory without a limit, and the rest of 1 that is read as a line of its
    // own.
    #[test]
    fn a_line_with_no_end_is_cut_and_the_next_line_still_counts() {
        // The rest starts where the read of the line stops, and looks like a line.
        let mut map = b"100 10 a".to_vec();
        map.resize(usize::try_from(MAX_LINE).unwrap(), b' ');
        map.extend_from_slice(b"200 10 b\n300 10 c\n");

        let names = runtime_names(map.as_slice(), &[0x100, 0x200, 0x300], &mut clock()).unwrap();

        let indexes: Vec<_> = names.iter().map(|(index, _name)| *index).collect();
        assert_eq!(indexes, [0, 2]);
        assert!(
            names
                .iter()
                .all(|(_index, name)| name.len() <= demangle::MAX_NAME)
        );
    }

    // Kills a map file that is read for as long as it goes on.
    #[test]
    fn a_text_is_read_up_to_its_limits() {
        let lines = b"\n".repeat(MAX_LINES - 1);
        let long = io::repeat(b'a').take(MAX_LENGTH);
        let names = |text: &mut dyn Read| {
            let text = b"100 10 first\n".chain(text).chain(&b"\n200 10 last\n"[..]);
            runtime_names(text, &[0x100, 0x200], &mut clock()).unwrap()
        };

        assert_eq!(names(&mut lines.as_slice()), owned(&[(0, "first")]));
        assert_eq!(names(&mut { long }), owned(&[(0, "first")]));
        assert_eq!(names(&mut io::empty()).len(), 2);
    }

    // Kills a read that goes on once its time is up.
    #[test]
    fn a_read_stops_when_its_time_is_up() {
        let endless = io::repeat(b'\n');

        let names = runtime_names(endless, &[1], &mut Clock::new(Duration::ZERO)).unwrap();

        assert_eq!(names, []);
    }

    // Kills a read that panics, or that names an address it was not asked for, on any text.
    #[hegel::test]
    fn property_any_text_names_only_what_was_asked(tc: TestCase) {
        let words = gs::sampled_from(vec![
            "100",
            "0x",
            "ffffffffffffffff",
            "0",
            " ",
            "  ",
            "\n",
            "T",
            "t",
            "\t",
            "_Z",
            "name",
            "-1",
            "\u{fe0f}",
            "\0",
        ]);
        let mut text = String::new();
        for word in tc.draw(gs::vecs(words).max_size(40)) {
            text.push_str(word);
        }
        let mut addresses = tc.draw(gs::vecs(gs::integers::<u64>()).max_size(5));
        addresses.extend([0x100, u64::MAX]);
        addresses.sort_unstable();
        addresses.dedup();

        for names in [
            kernel_names(text.as_bytes(), &addresses, &mut clock()).unwrap(),
            runtime_names(text.as_bytes(), &addresses, &mut clock()).unwrap(),
        ] {
            assert!(names.iter().all(|(index, _name)| *index < addresses.len()));
        }
    }
}
