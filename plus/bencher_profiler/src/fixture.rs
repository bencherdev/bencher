//! Small programs for the tests, built with the C compiler that also links the tests.

use std::process::Command;
use std::sync::LazyLock;

/// A leaf with calls inlined 2 deep, under a function of its own, with nothing else in the program.
pub(crate) const NESTED: &str = "\
static inline __attribute__((always_inline)) unsigned long innermost(unsigned long x) {
    x ^= x << 13;
    x ^= x >> 7;
    return x ^ (x << 17);
}
static inline __attribute__((always_inline)) unsigned long inner(unsigned long x) {
    for (unsigned long i = 0; i < 1000; i++)
        x = innermost(x + i);
    return x * 3;
}
__attribute__((noinline)) unsigned long leaf(unsigned long x) {
    return inner(x) + 1;
}
__attribute__((noinline)) unsigned long middle(unsigned long x) {
    volatile unsigned long kept = leaf(x);
    return kept + leaf(kept);
}
void _start(void) {
    middle(1);
    for (;;)
        ;
}
";

/// Builds `source`, whose extension names its language, for a machine with no C library.
pub(crate) fn build(source: &str, extension: &str, flags: &[&str]) -> Vec<u8> {
    let bare = [
        "-nostdlib",
        "-static",
        "-ffreestanding",
        "-Wl,--build-id",
        "-Wl,--eh-frame-hdr",
    ];
    build_with(&bare, source, extension, flags)
}

/// Builds `source` as the flags in `first` say, and then those in `last`.
pub(crate) fn build_with(first: &[&str], source: &str, extension: &str, last: &[&str]) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("program.{extension}"));
    std::fs::write(&path, source).unwrap();
    let program = dir.path().join("program");
    let built = Command::new("cc")
        .args(first)
        .arg("-o")
        .args([&program, &path])
        .args(last)
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&built.stderr);
    assert!(built.status.success(), "{errors}");
    std::fs::read(program).unwrap()
}

/// [`NESTED`] with debug info and frame pointers, as the docs ask for.
pub(crate) fn nested() -> Vec<u8> {
    build(NESTED, "c", &["-g", "-O2", "-fno-omit-frame-pointer"])
}

/// The program `data` with each of its debug sections put through `pack`, and marked as packed with
/// zstd, which only new linkers can do. Its table of sections still comes last.
#[expect(clippy::little_endian_bytes, reason = "the program is little-endian")]
pub(crate) fn pack_as_zstd(data: &[u8], pack: fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    use object::elf::{ELFCOMPRESS_ZSTD, SHF_COMPRESSED};
    use object::{Object as _, ObjectSection as _};

    const HEADER: usize = 64;

    let mut packed = data.to_vec();
    let word = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
    let table = usize::try_from(word(40)).unwrap();
    let file = object::File::parse(data).unwrap();
    let mut headers = data[table..table + HEADER * (file.sections().count() + 1)].to_vec();
    for section in file.sections() {
        if !section.name().unwrap().starts_with(".debug_") {
            continue;
        }
        let start = packed.len() as u64;
        packed.extend(u64::from(ELFCOMPRESS_ZSTD.0).to_le_bytes());
        packed.extend(section.size().to_le_bytes());
        packed.extend(section.align().to_le_bytes());
        packed.extend(pack(section.data().unwrap()));
        let length = packed.len() as u64 - start;
        // The flags, the offset in the file, and the size.
        for (field, value) in [(8, SHF_COMPRESSED.0), (24, start), (32, length)] {
            let at = section.index().0 * HEADER + field;
            headers[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    }
    let table = packed.len() as u64;
    packed[40..48].copy_from_slice(&table.to_le_bytes());
    packed.extend(headers);
    packed
}

/// The program `data` packed by an encoder of zstd.
pub(crate) fn zstd(data: &[u8]) -> Vec<u8> {
    pack_as_zstd(data, |section| {
        ruzstd::encoding::compress_to_vec(section, ruzstd::encoding::CompressionLevel::Fastest)
    })
}

/// A program, and the same with a few bytes changed or cut off, as `tc` draws, most of them where a
/// file keeps its counts and lengths.
pub(crate) fn changed(tc: &hegel::TestCase) -> (&'static [u8], Vec<u8>) {
    use hegel::generators as gs;

    static PROGRAMS: LazyLock<Vec<Vec<u8>>> = LazyLock::new(|| {
        let plain = build(NESTED, "c", &["-g", "-O1"]);
        vec![
            nested(),
            build(NESTED, "c", &["-gdwarf-4", "-O2", "-ffunction-sections"]),
            build(NESTED, "c", &["-g", "-O1", "-gz=zlib"]),
            zstd(&plain),
        ]
    });
    let original = &PROGRAMS[tc.draw(gs::integers::<usize>().max_value(PROGRAMS.len() - 1))];
    let mut bytes = original.clone();

    let last = bytes.len() - 1;
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(8)) {
        let at = match tc.draw(gs::integers::<u8>().max_value(3)) {
            // The header.
            0 => tc.draw(gs::integers::<usize>().max_value(63)),
            // The table of sections, which linkers put last.
            1 => last - tc.draw(gs::integers::<usize>().max_value(1500.min(last))),
            _ => tc.draw(gs::integers::<usize>().max_value(last)),
        };
        let edge = gs::sampled_from(vec![0, 1, 0x7f, 0x80, 0xff]);
        let byte = if tc.draw(gs::booleans()) {
            tc.draw(edge)
        } else {
            tc.draw(gs::integers::<u8>())
        };
        let length = tc.draw(gs::sampled_from(vec![1, 1, 2, 4, 8]));
        for byte_at in bytes.iter_mut().skip(at).take(length) {
            *byte_at = byte;
        }
    }
    if tc.draw(gs::integers::<u8>().max_value(9)) == 0 {
        bytes.truncate(tc.draw(gs::integers::<usize>().max_value(last)));
    }
    (original, bytes)
}
