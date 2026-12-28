//! Finds the inlined calls and the lines at addresses of a program, from its DWARF debug info.
//!
//! Reads each unit that holds an address once, from front to back, and keeps only what covers an
//! address. So its memory grows with the addresses and not with the program, and calls inlined
//! however deep into each other take no stack.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use gimli::{
    AttributeValue, DebugInfoOffset, Dwarf, DwarfSections, EndianSlice, LineProgramHeader,
    LittleEndian, Range, Unit, UnitOffset,
};

use crate::clock::Clock;
use crate::demangle::{self, MAX_NAME};
use crate::program::Slice;
use crate::task::Call;

/// The most calls that are kept for 1 address: more are only in a file made to be hostile.
const MAX_DEPTH: usize = 128;

/// How many entries the name of 1 function may be looked for at, each named by the one before.
const MAX_HOPS: usize = 16;

/// Gives the calls at each of `addresses`, which are in order, to `found` with the address's index,
/// unit by unit, until the time is up. The innermost call is first, and a function without a name
/// has an empty one.
pub(crate) fn resolve<F>(
    sections: &DwarfSections<Cow<'_, [u8]>>,
    addresses: &[u64],
    clock: &mut Clock,
    mut found: F,
) -> Result<(), gimli::Error>
where
    F: FnMut(usize, Vec<Call>),
{
    let dwarf = sections.borrow(|section| EndianSlice::new(section, LittleEndian));
    let mut units = Units::new(&dwarf, clock)?;
    for index in 0..units.starts.len() {
        // 1 broken unit does not hide the others.
        let Some(unit) = units.unit(index) else {
            continue;
        };
        let mut targets = Targets::in_unit(&dwarf, &unit, addresses, clock);
        if targets.0.is_empty() {
            continue;
        }
        // An entry that breaks off leaves what came before it.
        let _broken = targets.add_scopes(&dwarf, &unit, clock);
        let mut files = targets.add_rows(&unit, clock);
        for target in targets.0 {
            // What was read by now may lack the innermost calls.
            if clock.is_up() {
                return Ok(());
            }
            let calls = target.calls(&mut units, &unit, &mut files);
            if !calls.is_empty() {
                found(target.index, calls);
            }
        }
    }
    Ok(())
}

/// Every unit of a program.
struct Units<'a, 'data> {
    dwarf: &'a Dwarf<Slice<'data>>,
    /// Where each starts, in order.
    starts: Vec<DebugInfoOffset>,
    /// The last one read, since what names a function is mostly in 1 unit.
    last: Option<(usize, Rc<Unit<Slice<'data>>>)>,
    /// The name of the function at each entry.
    names: HashMap<DebugInfoOffset, String>,
}

impl<'a, 'data> Units<'a, 'data> {
    fn new(dwarf: &'a Dwarf<Slice<'data>>, clock: &mut Clock) -> Result<Self, gimli::Error> {
        let mut starts = Vec::new();
        let mut headers = dwarf.units();
        while !clock.is_up()
            && let Some(header) = headers.next()?
        {
            starts.extend(header.debug_info_offset());
        }
        Ok(Self {
            dwarf,
            starts,
            last: None,
            names: HashMap::new(),
        })
    }

    fn unit(&mut self, index: usize) -> Option<Rc<Unit<Slice<'data>>>> {
        if let Some((last, unit)) = &self.last
            && *last == index
        {
            return Some(Rc::clone(unit));
        }
        let header = self.dwarf.unit_header(*self.starts.get(index)?).ok()?;
        let unit = Rc::new(self.dwarf.unit(header).ok()?);
        self.last = Some((index, Rc::clone(&unit)));
        Some(unit)
    }

    /// The name of the function whose entry is at `offset`, or an empty one.
    fn name(&mut self, offset: DebugInfoOffset) -> String {
        if let Some(name) = self.names.get(&offset) {
            return name.clone();
        }
        let name = self.find_name(offset).unwrap_or_default();
        self.names.insert(offset, name.clone());
        name
    }

    /// Follows an inlined copy to its function, and a function's body to its declaration.
    fn find_name(&mut self, mut offset: DebugInfoOffset) -> Option<String> {
        for _ in 0..MAX_HOPS {
            let after = self.starts.partition_point(|start| *start <= offset);
            let unit = self.unit(after.checked_sub(1)?)?;
            let entry = unit.entry(offset.to_unit_offset(&unit.header)?).ok()?;
            let symbol = [gimli::DW_AT_linkage_name, gimli::DW_AT_MIPS_linkage_name]
                .into_iter()
                .find_map(|name| entry.attr_value(name));
            if let Some(symbol) = symbol {
                let symbol = self.dwarf.attr_string(&unit, symbol).ok()?;
                return Some(demangle::demangle_linkage(symbol.slice()));
            }
            if let Some(name) = entry.attr_value(gimli::DW_AT_name) {
                let name = self.dwarf.attr_string(&unit, name).ok()?;
                return Some(demangle::demangle_whole(name.slice()));
            }
            let next = entry
                .attr_value(gimli::DW_AT_abstract_origin)
                .or_else(|| entry.attr_value(gimli::DW_AT_specification))?;
            offset = if let AttributeValue::UnitRef(next) = next {
                next.to_debug_info_offset(&unit.header)?
            } else if let AttributeValue::DebugInfoRef(next) = next {
                next
            } else {
                return None;
            };
        }
        None
    }
}

/// An address that is looked for in 1 unit.
struct Target {
    /// Its index in all the addresses.
    index: usize,
    address: u64,
    /// The function it is in, then each call inlined into the one before.
    scopes: Vec<Scope>,
    row: Row,
}

/// A function's body, or an inlined copy of it.
#[derive(Debug, Clone, Copy)]
struct Scope {
    entry: UnitOffset,
    /// Where an inlined copy was called from.
    call: Row,
}

/// A line of a file, by the file's index in the unit. A 0 is no line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Row {
    file: u64,
    line: u32,
}

/// The addresses in 1 unit, in order.
struct Targets(Vec<Target>);

impl Targets {
    fn in_unit(
        dwarf: &Dwarf<Slice<'_>>,
        unit: &Unit<Slice<'_>>,
        addresses: &[u64],
        clock: &mut Clock,
    ) -> Self {
        let mut indexes = Vec::new();
        if let Ok(mut ranges) = dwarf.unit_ranges(unit) {
            while !clock.is_up()
                && let Ok(Some(range)) = ranges.next()
            {
                indexes.extend(covered(addresses, range, |address| *address));
            }
        }
        indexes.sort_unstable();
        indexes.dedup();
        Self(
            indexes
                .into_iter()
                .filter_map(|index| {
                    Some(Target {
                        index,
                        address: *addresses.get(index)?,
                        scopes: Vec::new(),
                        row: Row::default(),
                    })
                })
                .collect(),
        )
    }

    fn covered_by(&mut self, range: Range) -> &mut [Target] {
        let covered = covered(&self.0, range, |target| target.address);
        self.0.get_mut(covered).unwrap_or_default()
    }

    /// Adds the function and the inlined calls around each address.
    fn add_scopes(
        &mut self,
        dwarf: &Dwarf<Slice<'_>>,
        unit: &Unit<Slice<'_>>,
        clock: &mut Clock,
    ) -> Result<(), gimli::Error> {
        let mut entries = unit.entries_raw(None)?;
        while !entries.is_empty() && !clock.is_up() {
            let entry = entries.next_offset();
            let Some(kind) = entries.read_abbreviation()? else {
                continue;
            };
            let is_inlined = kind.tag() == gimli::DW_TAG_inlined_subroutine;
            if !is_inlined && kind.tag() != gimli::DW_TAG_subprogram {
                entries.skip_attributes(kind.attributes())?;
                continue;
            }
            let mut call = Row::default();
            let mut low = None;
            let mut high = None;
            let mut ranges = None;
            for attribute in kind.attributes() {
                let attribute = entries.read_attribute(*attribute)?;
                let value = attribute.value();
                match attribute.name() {
                    gimli::DW_AT_low_pc => low = Some(value),
                    gimli::DW_AT_high_pc => high = Some(value),
                    gimli::DW_AT_ranges => ranges = dwarf.attr_ranges(unit, value)?,
                    gimli::DW_AT_call_file => call.file = file_index(value),
                    gimli::DW_AT_call_line => call.line = line_number(value.udata_value()),
                    _ => {},
                }
            }
            let scope = Scope { entry, call };
            if let Some(mut ranges) = ranges {
                while !clock.is_up()
                    && let Some(range) = ranges.next()?
                {
                    self.add_scope(range, scope, is_inlined, clock);
                }
            } else if let (Some(low), Some(high)) = (low, high)
                && let Some(begin) = dwarf.attr_address(unit, low)?
            {
                let end = match dwarf.attr_address(unit, high)? {
                    Some(end) => end,
                    None => begin.saturating_add(high.udata_value().unwrap_or_default()),
                };
                self.add_scope(Range { begin, end }, scope, is_inlined, clock);
            }
        }
        Ok(())
    }

    fn add_scope(&mut self, range: Range, scope: Scope, is_inlined: bool, clock: &mut Clock) {
        for Target { scopes, .. } in self.covered_by(range) {
            if clock.is_up() {
                break;
            }
            // An inlined call comes after what it is inlined into.
            if !is_inlined {
                scopes.clear();
            }
            if scopes.len() < MAX_DEPTH {
                scopes.push(scope);
            }
        }
    }

    /// Adds the line of each address, and gives the files that the lines name.
    fn add_rows<'data>(&mut self, unit: &Unit<Slice<'data>>, clock: &mut Clock) -> Files<'data> {
        let Some(program) = unit.line_program.clone() else {
            return Files::default();
        };
        let mut rows = program.rows();
        let mut open: Option<(u64, Row)> = None;
        while !clock.is_up()
            && let Ok(Some((_header, next))) = rows.next_row()
        {
            let end = next.address();
            if let Some((begin, row)) = open {
                for target in self.covered_by(Range { begin, end }) {
                    target.row = row;
                }
            }
            open = (!next.end_sequence()).then(|| {
                let row = Row {
                    file: next.file_index(),
                    line: line_number(next.line().map(u64::from)),
                };
                (end, row)
            });
        }
        Files {
            header: Some(rows.header().clone()),
            names: HashMap::new(),
        }
    }
}

impl Target {
    /// The innermost call is at the address's own line, and each other call is at the line that the
    /// one inside it was called from.
    fn calls<'data>(
        &self,
        units: &mut Units<'_, 'data>,
        unit: &Unit<Slice<'data>>,
        files: &mut Files<'data>,
    ) -> Vec<Call> {
        let mut row = self.row;
        let mut calls = Vec::new();
        for scope in self.scopes.iter().rev() {
            let name = scope
                .entry
                .to_debug_info_offset(&unit.header)
                .map_or_default(|entry| units.name(entry));
            calls.push((name, files.name(units.dwarf, unit, row.file), row.line));
            row = scope.call;
        }
        if calls.is_empty() && row != Row::default() {
            calls.push((
                String::new(),
                files.name(units.dwarf, unit, row.file),
                row.line,
            ));
        }
        calls
    }
}

/// The files that the lines of 1 unit name.
#[derive(Default)]
struct Files<'data> {
    header: Option<LineProgramHeader<Slice<'data>>>,
    names: HashMap<u64, String>,
}

impl<'data> Files<'data> {
    /// The path of the file at `index`, or an empty one.
    fn name(
        &mut self,
        dwarf: &Dwarf<Slice<'data>>,
        unit: &Unit<Slice<'data>>,
        index: u64,
    ) -> String {
        if let Some(name) = self.names.get(&index) {
            return name.clone();
        }
        let name = self.find_name(dwarf, unit, index).unwrap_or_default();
        self.names.insert(index, name.clone());
        name
    }

    /// A file's path is from its directory, and that is from where the compiler ran.
    fn find_name(
        &self,
        dwarf: &Dwarf<Slice<'data>>,
        unit: &Unit<Slice<'data>>,
        index: u64,
    ) -> Option<String> {
        let header = self.header.as_ref()?;
        let file = header.file(index)?;
        let mut path = Vec::new();
        push_path(&mut path, unit.comp_dir.as_ref().map(Slice::slice));
        // Directory 0 is where the compiler ran.
        if file.directory_index() != 0 {
            let directory = file.directory(header)?;
            let directory = dwarf.attr_string(unit, directory).ok()?;
            push_path(&mut path, Some(directory.slice()));
        }
        let name = dwarf.attr_string(unit, file.path_name()).ok()?;
        push_path(&mut path, Some(name.slice()));
        Some(demangle::text(&path))
    }
}

/// Adds `next` to `path`, or puts it in its place if it starts at the root.
fn push_path(path: &mut Vec<u8>, next: Option<&[u8]>) {
    let next = next.unwrap_or_default();
    let next = next.get(..MAX_NAME).unwrap_or(next);
    if next.starts_with(b"/") {
        path.clear();
    } else if !path.is_empty() && !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend_from_slice(next);
}

/// The places in `sorted` of what `range` covers. A linker leaves code that it dropped at 0, where no
/// program has code of its own.
pub(crate) fn covered<T, F>(sorted: &[T], range: Range, address: F) -> std::ops::Range<usize>
where
    F: Fn(&T) -> u64,
{
    let Range { begin, end } = range;
    if begin == 0 || begin >= end {
        return 0..0;
    }
    let first = sorted.partition_point(|item| address(item) < begin);
    let last = sorted.partition_point(|item| address(item) < end);
    first..last
}

fn file_index(value: AttributeValue<Slice<'_>>) -> u64 {
    if let AttributeValue::FileIndex(index) = value {
        index
    } else {
        value.udata_value().unwrap_or_default()
    }
}

/// A line that no file can have reads as none.
fn line_number(line: Option<u64>) -> u32 {
    line.and_then(|line| u32::try_from(line).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hegel::TestCase;

    use super::*;
    use crate::fixture::{NESTED, build, changed, nested};
    use crate::program::Program;

    fn resolved(data: &[u8], addresses: &[u64], time: Duration) -> Vec<Vec<Call>> {
        let sections = Program::new(data, "").unwrap().debug_sections(u64::MAX);
        let sections = sections.unwrap().unwrap();
        let mut resolved = vec![Vec::new(); addresses.len()];
        resolve(
            &sections,
            addresses,
            &mut Clock::new(time),
            |index, calls| {
                resolved[index] = calls;
            },
        )
        .unwrap();
        resolved
    }

    /// The calls at each address as the `addr2line` crate finds them, which reads whole units into
    /// memory.
    fn expected(data: &[u8], addresses: &[u64]) -> Vec<Vec<Call>> {
        let sections = Program::new(data, "").unwrap().debug_sections(u64::MAX);
        let sections = sections.unwrap().unwrap();
        let dwarf = sections.borrow(|section| EndianSlice::new(section, LittleEndian));
        let context = addr2line::Context::from_dwarf(dwarf).unwrap();
        addresses
            .iter()
            .map(|address| {
                let mut calls = Vec::new();
                let mut frames = context.find_frames(*address).skip_all_loads().unwrap();
                while let Some(frame) = frames.next().unwrap() {
                    let name = frame
                        .function
                        .map_or_default(|function| demangle::demangle(function.name.slice()));
                    let location = frame.location.unwrap_or(addr2line::Location {
                        file: None,
                        line: None,
                        column: None,
                    });
                    calls.push((
                        name,
                        location.file.unwrap_or_default().to_owned(),
                        location.line.unwrap_or_default(),
                    ));
                }
                calls
            })
            .collect()
    }

    /// The addresses of the code of a program that was built for a test.
    fn code(data: &[u8]) -> Vec<u64> {
        use object::{Object as _, ObjectSection as _};

        let file = object::File::parse(data).unwrap();
        let text = file.section_by_name(".text").unwrap();
        (text.address()..text.address() + text.size()).collect()
    }

    const LONG: Duration = Duration::from_secs(60);

    // Kills an inlined call that is lost, in the wrong order, or at the line of another, a relative
    // path, and a line taken from the row after an address.
    #[test]
    fn inlined_calls_are_found_at_every_byte_of_a_program() {
        for flags in [
            &["-g", "-O2", "-fno-omit-frame-pointer"][..],
            &["-gdwarf-4", "-O2", "-fno-omit-frame-pointer"],
            &["-gdwarf-5", "-O1", "-ffunction-sections"],
        ] {
            let data = build(NESTED, "c", flags);
            let addresses = code(&data);

            let found = resolved(&data, &addresses, LONG);

            assert_eq!(found, expected(&data, &addresses), "{flags:?}");
            let nested = found.iter().find(|calls| calls.len() == 3).unwrap();
            let names: Vec<_> = nested.iter().map(|(name, ..)| name.as_str()).collect();
            assert_eq!(names, ["innermost", "inner", "leaf"], "{flags:?}");
            let lines: Vec<_> = nested.iter().map(|(.., line)| *line).collect();
            assert!((2..=4).contains(&lines[0]), "{lines:?}");
            assert_eq!(lines[1..], [8, 12], "{flags:?}");
            assert!(
                nested
                    .iter()
                    .all(|(_, file, _)| { file.starts_with('/') && file.ends_with("/program.c") })
            );
        }
    }

    // Kills a reader that only holds for small C programs: this one is a large Rust program, whose
    // functions are declared in other units and named by references between them.
    #[test]
    fn a_large_rust_program_reads_as_another_reader_reads_it() {
        use object::{Object as _, ObjectSymbol as _};

        let data = std::fs::read("/proc/self/exe").unwrap();
        let file = object::File::parse(data.as_slice()).unwrap();
        let mut addresses: Vec<u64> = file
            .symbols()
            .filter(|symbol| symbol.kind() == object::SymbolKind::Text && symbol.size() > 8)
            .map(|symbol| symbol.address() + symbol.size().div_euclid(2))
            .collect();
        addresses.sort_unstable();
        addresses.dedup();

        let found = resolved(&data, &addresses, LONG);
        let expected = expected(&data, &addresses);

        let differ: Vec<_> = found
            .iter()
            .zip(&expected)
            .zip(&addresses)
            .filter(|((found, expected), _address)| found != expected)
            .take(5)
            .collect();
        assert!(differ.is_empty(), "{differ:#?}");
        assert!(found.iter().filter(|calls| calls.len() > 2).count() > 10);
    }

    /// The abbreviations and the head of a unit of 4 KiB of code, for debug info written by hand.
    fn written(body: &str) -> Vec<u8> {
        let source = format!(
            r#"
.globl _start
.text
_start:
.rept 4096
nop
.endr
.section .debug_abbrev,"",@progbits
.uleb128 1; .uleb128 0x11; .byte 1; .uleb128 0x11; .uleb128 1; .uleb128 0x12; .uleb128 7; .byte 0,0
.uleb128 2; .uleb128 0x2e; .byte 1; .uleb128 0x11; .uleb128 1; .uleb128 0x12; .uleb128 7; .uleb128 0x31; .uleb128 0x13; .byte 0,0
.uleb128 3; .uleb128 0x1d; .byte 1; .uleb128 0x31; .uleb128 0x13; .uleb128 0x11; .uleb128 1; .uleb128 0x12; .uleb128 7; .byte 0,0
.uleb128 4; .uleb128 0x2e; .byte 0; .uleb128 0x03; .uleb128 0x08; .byte 0,0
.uleb128 5; .uleb128 0x2e; .byte 0; .uleb128 0x6e; .uleb128 0x08; .byte 0,0
.byte 0
.section .debug_info,"",@progbits
unit: .long 2f-1f
1: .value 4
.long .debug_abbrev
.byte 8
.uleb128 1; .quad _start; .quad 4096
{body}
.byte 0
2:
"#
        );
        build(&source, "s", &[])
    }

    // Kills a reader that calls itself for each inlined call, whose stack a small file overflows, and
    // 1 that keeps every call however deep.
    #[test]
    fn calls_nested_without_end_are_cut() {
        const DEPTH: usize = 200_000;
        let data = written(&format!(
            "
name: .uleb128 4; .string \"deep\"
.uleb128 2; .quad _start; .quad 4096; .long name-unit
.rept {DEPTH}
.uleb128 3; .long name-unit; .quad _start; .quad 4096
.endr
.rept {DEPTH}
.byte 0
.endr
.byte 0"
        ));
        let addresses = [code(&data)[7]];

        let found = resolved(&data, &addresses, LONG);

        assert_eq!(found[0].len(), MAX_DEPTH);
        assert!(found[0].iter().all(|(name, ..)| name == "deep"));
    }

    // Kills a function that is shown inside another whose code the linker made the same, and code that
    // the linker dropped, which starts at 0, in the place of what is really there.
    #[test]
    fn an_address_is_in_1_function_that_was_kept() {
        let data = written(
            "
first: .uleb128 4; .string \"first\"
second: .uleb128 4; .string \"second\"
dropped: .uleb128 4; .string \"dropped\"
.uleb128 2; .quad _start; .quad 4096; .long first-unit
.byte 0
.uleb128 2; .quad _start; .quad 4096; .long second-unit
.byte 0
.uleb128 2; .quad 0; .quad 0x7fffffff; .long dropped-unit
.byte 0",
        );
        let addresses = [code(&data)[7]];

        let found = resolved(&data, &addresses, LONG);

        assert_eq!(found, [[("second".to_owned(), String::new(), 0)]]);
    }

    // Kills a function that loses a part of the name its source gives it, such as Zig's `cold` in
    // `bench.cold`, and one that keeps what a compiler added to its symbol.
    #[test]
    fn only_what_a_compiler_added_to_a_symbol_is_cut() {
        for (entry, name) in [
            (".uleb128 4; .string \"main.cold.1\"", "main.cold.1"),
            (".uleb128 5; .string \"bench.cold\"", "bench.cold"),
            (".uleb128 5; .string \"leaf.memprof.1\"", "leaf"),
            (".uleb128 5; .string \"leaf.cfi.cold.1\"", "leaf"),
        ] {
            let data = written(&format!(
                "
name: {entry}
.uleb128 2; .quad _start; .quad 4096; .long name-unit
.byte 0"
            ));
            let addresses = [code(&data)[7]];

            let found = resolved(&data, &addresses, LONG);

            assert_eq!(found, [[(name.to_owned(), String::new(), 0)]], "{entry}");
        }
    }

    // Kills a search for a name that never ends.
    #[test]
    fn a_function_named_by_itself_has_no_name() {
        let data = written(
            "
name: .uleb128 2; .quad _start; .quad 4096; .long name-unit
.byte 0",
        );
        let addresses = [code(&data)[7]];

        let found = resolved(&data, &addresses, LONG);

        assert_eq!(found, [[(String::new(), String::new(), 0)]]);
    }

    // Kills a call that is given with only a part of what is inlined there, and a read that goes on
    // once its time is up.
    #[test]
    fn a_unit_that_is_not_done_in_time_gives_nothing_it_is_not_sure_of() {
        let data = nested();
        let addresses = code(&data);
        let sections = Program::new(&data, "").unwrap().debug_sections(u64::MAX);
        let sections = sections.unwrap().unwrap();
        let whole = resolved(&data, &addresses, LONG);

        let mut given = Vec::new();
        for asks in (0..2000).step_by(7) {
            let mut found = 0;
            resolve(
                &sections,
                &addresses,
                &mut Clock::up_after(asks),
                |index, calls| {
                    found += 1;
                    assert_eq!(calls, whole[index], "after {asks} pieces of work");
                },
            )
            .unwrap();
            given.push(found);
        }

        assert_eq!(given.first(), Some(&0));
        assert_eq!(given.last(), Some(&addresses.len()));
    }

    // Kills a read that panics, never ends, or gives a call at an address that was not asked for, on
    // any changed program.
    #[hegel::test]
    fn property_changed_debug_info_never_breaks_its_reader(tc: TestCase) {
        let (original, data) = changed(&tc);
        let Ok(program) = Program::new(&data, "") else {
            return;
        };
        let Ok(Some(sections)) = program.debug_sections(1 << 20) else {
            return;
        };
        let addresses = code(original);

        let mut given = 0;
        let _broken = resolve(
            &sections,
            &addresses,
            &mut Clock::new(LONG),
            |index, calls| {
                given += 1;
                assert!(index < addresses.len());
                assert!((1..=MAX_DEPTH).contains(&calls.len()));
            },
        );
        assert!(given <= 2 * addresses.len());
    }
}
