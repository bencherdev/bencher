//! Reads the kernel's own list of its symbols.

pub const PATH: &str = "/proc/kallsyms";

/// Where the code that a line of the list names starts, and its name: a line is an address, a kind, and
/// a name. A guest that hides its addresses lists every symbol at 0.
pub fn code(line: &[u8]) -> Option<(u64, &[u8])> {
    let mut fields = line.splitn(3, |byte| *byte == b' ');
    let start = std::str::from_utf8(fields.next()?).ok()?;
    let start = u64::from_str_radix(start, 16).ok()?;
    let is_code = matches!(fields.next()?, b"t" | b"T" | b"w" | b"W");
    // A module's symbol ends with the module's name.
    let name = fields.next()?.split(|byte| *byte == b'\t').next()?;
    (start != 0 && is_code).then_some((start, name))
}
