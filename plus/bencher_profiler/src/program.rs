//! Reads the symbols, the unwind rules, and the debug sections of a program or a library.

use std::borrow::Cow;
use std::io::Read as _;

use bencher_output_protocol::stacks::Place;
#[cfg(target_arch = "x86_64")]
use bencher_output_protocol::stacks::STACK_BYTES;
use gimli::{
    BaseAddresses, CfaRule, CieOrFde, DebugFrame, EhFrame, EndianSlice, Range, RegisterRule,
    SectionId, UnwindContext, UnwindSection, UnwindTableRow,
};
use object::read::elf::{
    CompressionHeader as _, FileHeader as _, ProgramHeader as _, SectionHeader as _, SectionTable,
    Sym as _,
};
use object::{LittleEndian, elf};

use crate::clock::Clock;
use crate::demangle::MAX_SYMBOL;
use crate::lines::covered;
use crate::nearest::{Extent, Nearest};

type Header = elf::FileHeader64<LittleEndian>;
pub(crate) type Slice<'data> = EndianSlice<'data, gimli::LittleEndian>;

const ENDIAN: LittleEndian = LittleEndian;

/// A 64-bit little-endian ELF file, which is what every guest runs.
pub(crate) struct Program<'data> {
    data: &'data [u8],
    segments: &'data [elf::ProgramHeader64<LittleEndian>],
    sections: SectionTable<'data, Header>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProgramError {
    #[error("not a program: {0}")]
    Elf(#[from] object::read::Error),
    #[error("the file's build id is not the one that ran")]
    BuildId,
    #[error("the debug info takes {size} bytes unpacked, over the {limit} there is room for")]
    TooLarge { size: u64, limit: u64 },
    #[error("a debug section does not unpack: {0}")]
    Unpack(#[source] std::io::Error),
    #[error("a debug section is packed in an unknown way")]
    UnknownPacking,
}

impl<'data> Program<'data> {
    /// Reads the headers, and refuses a file whose build id is not `build_id`, unless that is empty.
    pub(crate) fn new(data: &'data [u8], build_id: &str) -> Result<Self, ProgramError> {
        let header = Header::parse(data)?;
        header.endian()?;
        let segments = header.program_headers(ENDIAN, data)?;
        // A file stripped of its section table still ran.
        let sections = header.sections(ENDIAN, data).unwrap_or_default();
        let program = Self {
            data,
            segments,
            sections,
        };
        if !build_id.is_empty() && program.build_id().as_deref() != Some(build_id) {
            return Err(ProgramError::BuildId);
        }
        Ok(program)
    }

    fn build_id(&self) -> Option<String> {
        for segment in self.segments {
            let Ok(Some(mut notes)) = segment.notes(ENDIAN, self.data) else {
                continue;
            };
            while let Ok(Some(note)) = notes.next() {
                if note.name() == elf::ELF_NOTE_GNU && note.n_type(ENDIAN) == elf::NT_GNU_BUILD_ID {
                    // The kernel's records hold at most this many bytes of it.
                    let id = note.desc();
                    return Some(hex::encode(id.get(..20).unwrap_or(id)));
                }
            }
        }
        None
    }

    /// Whether Go's linker made the program.
    pub(crate) fn is_go(&self) -> bool {
        self.section(".go.buildinfo").is_some()
    }

    /// The program's own address of what is at `offset` in its file, as its tables name it.
    pub(crate) fn address(&self, offset: u64) -> Option<u64> {
        self.segments
            .iter()
            .filter(|segment| segment.p_type(ENDIAN) == elf::PT_LOAD)
            .find_map(|segment| {
                let (start, length) = segment.file_range(ENDIAN);
                let within = offset
                    .checked_sub(start)
                    .filter(|within| *within < length)?;
                segment.p_vaddr(ENDIAN).checked_add(within)
            })
    }

    /// The raw name of the function at each of `addresses`, which are in order, with its index.
    pub(crate) fn names(&self, addresses: &[u64], clock: &mut Clock) -> Vec<(usize, &'data [u8])> {
        let mut nearest = Nearest::new(addresses);
        for (table, section) in self.sections.iter().enumerate() {
            let kind = section.sh_type(ENDIAN);
            if kind != elf::SHT_SYMTAB && kind != elf::SHT_DYNSYM {
                continue;
            }
            let Ok(symbols) =
                section.data_as_array::<elf::Sym64<LittleEndian>, _>(ENDIAN, self.data)
            else {
                continue;
            };
            for symbol in symbols {
                if clock.is_up() {
                    break;
                }
                let symbol_name = SymbolName {
                    is_private: symbol.st_bind() == elf::STB_LOCAL,
                    table,
                    offset: symbol.st_name(ENDIAN),
                };
                if !is_function(symbol) || symbol_name.offset == 0 {
                    continue;
                }
                let extent = match symbol.st_size(ENDIAN) {
                    0 => Extent::ToNext,
                    size => Extent::Size(size),
                };
                let start = symbol.st_value(ENDIAN);
                let wins = |known, taken: &SymbolName| {
                    start > known || (start == known && self.is_better(symbol_name, *taken))
                };
                nearest.offer(start, extent, &symbol_name, wins, clock);
            }
        }
        nearest
            .finish()
            .filter_map(|(index, name)| Some((index, self.symbol_name(name)?)))
            .collect()
    }

    /// Whether a function goes by the name `new` and not by `known`, which it also has. Linkers write
    /// symbols in any order, and some write every name in a program as a private one, so of 2 names
    /// that are both private or both not the shorter one is taken: what a compiler or a library adds
    /// for itself is longer, like `write.localalias` and `__write` for `write`.
    fn is_better(&self, new: SymbolName, known: SymbolName) -> bool {
        if new.is_private != known.is_private {
            return known.is_private;
        }
        // Many symbols can share 1 long name.
        if (new.table, new.offset) == (known.table, known.offset) {
            return false;
        }
        let (Some(new), known) = (self.symbol_name(new), self.symbol_name(known)) else {
            return false;
        };
        known.is_none_or(|known| (new.len(), new) < (known.len(), known))
    }

    /// The bytes of a name, looked for only as far as a name is read, since many symbols can share 1
    /// that never ends.
    fn symbol_name(&self, name: SymbolName) -> Option<&'data [u8]> {
        let SymbolName { table, offset, .. } = name;
        let link = self.sections.iter().nth(table)?.link(ENDIAN);
        let strings = self.sections.section(link).ok()?;
        let strings = strings.data(ENDIAN, self.data).ok()?;
        let name = strings.get(usize::try_from(offset).ok()?..)?;
        let name = name.get(..MAX_SYMBOL).unwrap_or(name);
        let name = name.split(|byte| *byte == 0).next()?;
        (!name.is_empty()).then_some(name)
    }

    /// Where the function at each of `addresses`, which are in order, keeps its return address, of those
    /// that have not set up a frame there, with the address's index. An unwind table that is packed is
    /// read only if it takes at most `limit` bytes.
    ///
    /// Each table is read from front to back, since its index is only for faster lookups and a static
    /// program may have none.
    pub(crate) fn callers(
        &self,
        addresses: &[u64],
        limit: u64,
        clock: &mut Clock,
    ) -> Vec<(usize, Place)> {
        let mut callers = Callers {
            addresses,
            is_known: vec![false; addresses.len()],
            found: Vec::new(),
        };
        if let Some((frames_at, frames)) = self.section(SectionId::EhFrame.name()) {
            let frames = EhFrame::new(frames, gimli::LittleEndian);
            let bases = BaseAddresses::default().set_eh_frame(frames_at);
            callers.read(&frames, &bases, clock);
        }
        // Go has its table only here. One that cannot be read leaves what the other gave.
        if callers.is_known.contains(&false)
            && let Ok(frames) = self.unpacked(SectionId::DebugFrame, limit)
        {
            let mut frames = DebugFrame::new(&frames, gimli::LittleEndian);
            frames.set_address_size(8);
            callers.read(&frames, &BaseAddresses::default(), clock);
        }
        callers.found
    }

    /// The address and the bytes of a section that is loaded, so never packed.
    fn section(&self, name: &str) -> Option<(u64, &'data [u8])> {
        let (_index, section) = self.sections.section_by_name(ENDIAN, name.as_bytes())?;
        let data = section.data(ENDIAN, self.data).ok()?;
        Some((section.sh_addr(ENDIAN), data))
    }

    /// The debug sections that hold functions and lines, unpacked into at most `limit` bytes, or none
    /// if the file has no debug info.
    pub(crate) fn debug_sections(
        &self,
        limit: u64,
    ) -> Result<Option<gimli::DwarfSections<Cow<'data, [u8]>>>, ProgramError> {
        if self
            .sections
            .section_by_name(ENDIAN, b".debug_info")
            .is_none()
        {
            return Ok(None);
        }
        // Checked for every section before the first is unpacked.
        self.fit(&DEBUG_SECTIONS, limit)?;
        gimli::DwarfSections::load(|id| {
            if DEBUG_SECTIONS.contains(&id) {
                self.unpacked(id, limit)
            } else {
                Ok(Cow::default())
            }
        })
        .map(Some)
    }

    /// Refuses `sections` that take more than `limit` bytes together once they are unpacked.
    fn fit(&self, sections: &[SectionId], limit: u64) -> Result<(), ProgramError> {
        let mut size = 0;
        for id in sections {
            if let Some(packed) = self.packed(*id)? {
                size = packed.unpacked_len.saturating_add(size);
            }
        }
        if size > limit {
            return Err(ProgramError::TooLarge { size, limit });
        }
        Ok(())
    }

    /// The bytes of a debug section, unpacked into at most `limit` bytes, or none if there is no such
    /// section.
    fn unpacked(&self, id: SectionId, limit: u64) -> Result<Cow<'data, [u8]>, ProgramError> {
        self.fit(&[id], limit)?;
        if let Some(packed) = self.packed(id)? {
            return packed.unpack().map(Cow::Owned);
        }
        Ok(self
            .section(id.name())
            .map_or_default(|(_address, data)| Cow::Borrowed(data)))
    }

    /// The section `id`, if it is packed.
    fn packed(&self, id: SectionId) -> Result<Option<Packed<'data>>, ProgramError> {
        let Some((_index, section)) = self.sections.section_by_name(ENDIAN, id.name().as_bytes())
        else {
            return Ok(None);
        };
        let Some((header, offset, length)) = section.compression(ENDIAN, self.data)? else {
            return Ok(None);
        };
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let end = start.saturating_add(usize::try_from(length).unwrap_or(usize::MAX));
        Ok(Some(Packed {
            kind: header.ch_type(ENDIAN),
            unpacked_len: header.ch_size(ENDIAN),
            bytes: self.data.get(start..end).unwrap_or_default(),
        }))
    }
}

/// Where a function's name is.
#[derive(Clone, Copy)]
struct SymbolName {
    /// Whether only the file that the function was compiled from can call it by this name.
    is_private: bool,
    /// The index of its symbol table.
    table: usize,
    /// Its place in the strings of that table.
    offset: u32,
}

/// Where the functions at some addresses keep their return address.
struct Callers<'a> {
    /// In order.
    addresses: &'a [u64],
    /// Whether a table has a rule for each.
    is_known: Vec<bool>,
    found: Vec<(usize, Place)>,
}

impl Callers<'_> {
    /// Adds what an unwind table says, and leaves what came before an entry that breaks off.
    fn read<'data, S>(&mut self, table: &S, bases: &BaseAddresses, clock: &mut Clock)
    where
        S: UnwindSection<Slice<'data>>,
    {
        let mut context = UnwindContext::new();
        let mut entries = table.entries(bases);
        while !clock.is_up()
            && let Ok(Some(entry)) = entries.next()
        {
            let CieOrFde::Fde(function) = entry else {
                continue;
            };
            let Ok(function) = function.parse(S::cie_from_offset) else {
                continue;
            };
            let range = Range {
                begin: function.initial_address(),
                end: function.end_address(),
            };
            if covered(self.addresses, range, |address| *address).is_empty() {
                continue;
            }
            let Ok(mut rows) = function.rows(table, bases, &mut context) else {
                continue;
            };
            while !clock.is_up()
                && let Ok(Some(row)) = rows.next_row()
            {
                self.add(row);
            }
        }
    }

    fn add(&mut self, row: &UnwindTableRow<usize>) {
        let range = Range {
            begin: row.start_address(),
            end: row.end_address(),
        };
        let place = place(row.cfa(), row.register(RETURN_ADDRESS).as_ref());
        for at in covered(self.addresses, range, |address| *address) {
            if let Some(is_known) = self.is_known.get_mut(at)
                && !std::mem::replace(is_known, true)
            {
                self.found.extend(place.map(|place| (at, place)));
            }
        }
    }
}

/// What the lines of a function need.
const DEBUG_SECTIONS: [SectionId; 9] = [
    SectionId::DebugAbbrev,
    SectionId::DebugAddr,
    SectionId::DebugInfo,
    SectionId::DebugLine,
    SectionId::DebugLineStr,
    SectionId::DebugRanges,
    SectionId::DebugRngLists,
    SectionId::DebugStr,
    SectionId::DebugStrOffsets,
];

struct Packed<'data> {
    kind: elf::CompressionType,
    unpacked_len: u64,
    bytes: &'data [u8],
}

impl Packed<'_> {
    /// Never gives more than the header claims, however much more there is.
    fn unpack(self) -> Result<Vec<u8>, ProgramError> {
        let Self {
            kind,
            unpacked_len,
            bytes: mut packed,
        } = self;
        let mut unpacked = Vec::new();
        unpacked
            .try_reserve_exact(usize::try_from(unpacked_len).unwrap_or(usize::MAX))
            .map_err(|e| ProgramError::Unpack(e.into()))?;
        if kind == elf::ELFCOMPRESS_ZLIB {
            flate2::read::ZlibDecoder::new(packed)
                .take(unpacked_len)
                .read_to_end(&mut unpacked)
                .map_err(ProgramError::Unpack)?;
        } else if kind == elf::ELFCOMPRESS_ZSTD {
            // 1 section may hold several frames.
            while !packed.is_empty() && (unpacked.len() as u64) < unpacked_len {
                let left = unpacked_len - unpacked.len() as u64;
                ruzstd::decoding::StreamingDecoder::new(&mut packed)
                    .map_err(|e| ProgramError::Unpack(std::io::Error::other(e)))?
                    .take(left)
                    .read_to_end(&mut unpacked)
                    .map_err(ProgramError::Unpack)?;
            }
        } else {
            return Err(ProgramError::UnknownPacking);
        }
        Ok(unpacked)
    }
}

fn is_function(symbol: &elf::Sym64<LittleEndian>) -> bool {
    let kind = symbol.st_type();
    (kind == elf::STT_FUNC || kind == elf::STT_GNU_IFUNC)
        && symbol.st_shndx(ENDIAN) != elf::SHN_UNDEF
}

/// The numbers that unwind rules give the stack pointer and the return address.
#[cfg(target_arch = "x86_64")]
const STACK_POINTER: gimli::Register = gimli::X86_64::RSP;
#[cfg(target_arch = "x86_64")]
const RETURN_ADDRESS: gimli::Register = gimli::X86_64::RA;
#[cfg(target_arch = "aarch64")]
const RETURN_ADDRESS: gimli::Register = gimli::AArch64::X30;

/// Where the return address is while a function has not set up a frame: a frame is found from the
/// frame pointer, which has led the kernel to its caller.
#[cfg(target_arch = "x86_64")]
fn place(frame: &CfaRule<usize>, return_address: Option<&RegisterRule<usize>>) -> Option<Place> {
    let (
        CfaRule::RegisterAndOffset {
            register: STACK_POINTER,
            offset,
        },
        Some(RegisterRule::Offset(back)),
    ) = (frame, return_address)
    else {
        return None;
    };
    let bytes = u32::try_from(offset.checked_add(*back)?).ok()?;
    if bytes >= STACK_BYTES || !bytes.is_multiple_of(8) {
        return None;
    }
    u8::try_from(bytes.div_euclid(8)).ok().map(Place::Stack)
}

/// Where the return address is while a function has not set up a frame: a function that has not saved
/// the link register still has it there. One that has saved it has a frame record, which has led the
/// kernel to its caller.
#[cfg(target_arch = "aarch64")]
fn place(_frame: &CfaRule<usize>, return_address: Option<&RegisterRule<usize>>) -> Option<Place> {
    match return_address {
        None | Some(RegisterRule::Undefined | RegisterRule::SameValue) => Some(Place::LinkRegister),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use gimli::Section as _;
    use hegel::{TestCase, generators as gs};
    use object::{Object as _, ObjectSymbol as _};

    use super::*;
    use crate::fixture::{NESTED, build, build_with, changed, nested, pack_as_zstd, zstd};

    fn clock() -> Clock {
        Clock::new(Duration::from_secs(60))
    }

    /// Each function of `data` with its address and its size, read by the `object` crate's own table
    /// of symbols.
    fn functions(data: &[u8]) -> Vec<(u64, u64, String)> {
        let file = object::File::parse(data).unwrap();
        let mut functions: Vec<_> = file
            .symbols()
            .filter(|symbol| symbol.kind() == object::SymbolKind::Text && symbol.size() > 0)
            .map(|symbol| {
                let name = symbol.name().unwrap().to_owned();
                (symbol.address(), symbol.size(), name)
            })
            .collect();
        functions.sort_unstable();
        functions
    }

    // Kills an offset in the file taken for an address in the program, a name for the byte after a
    // function, and a name that is not the function's.
    #[test]
    fn every_byte_of_a_function_has_its_name() {
        let data = nested();
        let program = Program::new(&data, "").unwrap();
        let functions = functions(&data);
        assert_eq!(functions.len(), 3, "{functions:?}");

        for (start, size, name) in &functions {
            let addresses: Vec<u64> = (*start..start + size).collect();
            let names = program.names(&addresses, &mut clock());

            assert_eq!(names.len(), addresses.len(), "{name}");
            assert!(names.iter().all(|(_at, found)| *found == name.as_bytes()));
        }
        let file = object::File::parse(data.as_slice()).unwrap();
        let text = object::ObjectSection::file_range(
            &object::Object::section_by_name(&file, ".text").unwrap(),
        );
        let (offset, _size) = text.unwrap();
        let first = functions.first().unwrap().0;
        assert!((offset..offset + 4096).any(|at| program.address(at) == Some(first)));
        assert_eq!(program.address(u64::MAX), None);
    }

    // Kills a leaf without its caller, a caller for a function whose frame is set up, a rule read from
    // the wrong register, and a program whose rules are not found: a static one often has no index of
    // them, and Go keeps those of its own code in a debug section, packed or not, but not those of the
    // C code beside it. Each instruction of a function without a frame keeps its return address where
    // the stack pointer was when it was called.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn a_function_has_a_caller_to_put_back_until_it_has_a_frame() {
        let leaf = "\
.type leaf, @function
leaf:
  .cfi_startproc
  nop
  push %rbx
  .cfi_adjust_cfa_offset 8
  nop
  sub $16, %rsp
  .cfi_adjust_cfa_offset 16
  nop
  add $16, %rsp
  .cfi_adjust_cfa_offset -16
  pop %rbx
  .cfi_adjust_cfa_offset -8
  ret
  .cfi_endproc
";
        let others = "\
.globl _start
.type framed, @function
framed:
  .cfi_startproc
  push %rbp
  .cfi_def_cfa_offset 16
  mov %rsp, %rbp
  .cfi_def_cfa_register %rbp
  nop
  pop %rbp
  .cfi_def_cfa %rsp, 8
  ret
  .cfi_endproc
.type deep, @function
deep:
  .cfi_startproc
  sub $128, %rsp
  .cfi_adjust_cfa_offset 128
  nop
  .cfi_endproc
_start: nop
.rept 64
  .cfi_startproc
  nop
  .cfi_endproc
.endr
";
        let functions = &format!("{leaf}{others}");
        let debug = format!(".cfi_sections .debug_frame\n{functions}");
        let both = format!(".cfi_sections .eh_frame, .debug_frame\n{functions}");
        let unindexed = build(functions, "s", &["-Wl,--no-eh-frame-hdr"]);
        assert!(section_kind(&unindexed, ".eh_frame_hdr").is_none());
        let plain = without_loaded_rules(&build(&debug, "s", &[]));
        let packed = pack(&plain);
        assert_eq!(section_kind(&packed, ".debug_frame"), Some(true));
        // Some linkers write a table with nothing in it but its end.
        let beside_empty = with_section(&plain, ".eh_frame", &[0; 4]);
        let dir = tempfile::tempdir().unwrap();
        let beside = dir.path().join("beside.s");
        std::fs::write(&beside, format!(".cfi_sections .debug_frame\n{others}")).unwrap();
        let split = build(leaf, "s", &[beside.to_str().unwrap()]);
        assert!(section_kind(&split, ".eh_frame").is_some());
        assert!(section_kind(&split, ".debug_frame").is_some());

        for (case, data) in [
            ("indexed", build(functions, "s", &[])),
            ("unindexed", unindexed),
            ("in both places", build(&both, "s", &[])),
            ("in a debug section", plain),
            ("in a packed debug section", packed),
            ("beside an empty table", beside_empty),
            ("split between the 2 places", split),
        ] {
            assert_callers(case, &data);
        }
    }

    #[cfg(target_arch = "x86_64")]
    fn assert_callers(case: &str, data: &[u8]) {
        let program = Program::new(data, "").unwrap();
        // Every function, since assembly gives them no size.
        let file = object::File::parse(data).unwrap();
        let start = |name: &str| {
            let symbol = file.symbols().find(|symbol| symbol.name() == Ok(name));
            symbol.unwrap().address()
        };
        let slots = |name: &str, offsets: &[u64]| -> Vec<Option<u8>> {
            let addresses: Vec<u64> = offsets.iter().map(|offset| start(name) + offset).collect();
            let callers = program.callers(&addresses, 1 << 20, &mut clock());
            (0..addresses.len())
                .map(|index| {
                    let place = callers.iter().find(|(at, _place)| *at == index)?;
                    match place.1 {
                        Place::Stack(slot) => Some(slot),
                        Place::LinkRegister => panic!("x86 has none"),
                    }
                })
                .collect()
        };

        // nop, push, nop, sub, nop, add, pop, ret
        assert_eq!(
            slots("leaf", &[0, 1, 2, 3, 7, 8, 12, 13]),
            [0, 0, 1, 1, 3, 3, 1, 0].map(Some),
            "{case}"
        );
        // push, mov, nop, pop, ret
        assert_eq!(
            slots("framed", &[0, 1, 4, 5, 6]),
            [Some(0), Some(1), None, None, Some(0)],
            "{case}"
        );
        // The return address is past the bytes that a sample carries.
        assert_eq!(slots("deep", &[0, 7]), [Some(0), None], "{case}");
        assert_eq!(slots("_start", &[0]), [None], "{case}: no rule");
        let mixed = ["leaf", "deep", "_start"].map(start);
        let callers = program.callers(&mixed, 1 << 20, &mut clock());
        assert_eq!(callers, [0, 1].map(|at| (at, Place::Stack(0))), "{case}");
    }

    // Kills a packed table that is unpacked although it does not fit, and a scan that goes on once its
    // time is up, over the rows of a function or over the functions.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn a_scan_of_unwind_rules_has_limits() {
        let function = "\
  .cfi_startproc
  .rept 8
  push %rbx
  .cfi_adjust_cfa_offset 8
  .endr
  .cfi_endproc
";
        let source = format!(
            ".cfi_sections .debug_frame\n.globl _start\n_start:\n.rept 64\n{function}.endr\n"
        );
        let packed = pack(&without_loaded_rules(&build(&source, "s", &[])));
        assert_eq!(section_kind(&packed, ".debug_frame"), Some(true));
        let program = Program::new(&packed, "").unwrap();
        let file = object::File::parse(packed.as_slice()).unwrap();
        let start = object::Object::entry(&file);
        let addresses: Vec<u64> = (start..start + 8 * 64).collect();

        let whole = program.callers(&addresses, 1 << 20, &mut clock());
        assert_eq!(whole.len(), addresses.len());
        assert_eq!(program.callers(&addresses, 64, &mut clock()), []);
        // The entry that functions share, the first function, and 3 of its rows.
        let mut short = Clock::up_after(5);
        let callers = program.callers(&addresses, 1 << 20, &mut short);
        assert_eq!(callers, whole[..3]);
        assert!(short.asked_since_up() <= 2, "{short:?}");
    }

    // Kills a scan of the unwind table that finds other rules than the table's own index leads to, on a
    // large program and on one with all of the C library in it.
    #[test]
    fn a_table_read_from_front_to_back_agrees_with_its_index() {
        let library = build_with(
            &["-static", "-Wl,--eh-frame-hdr"],
            "int main(void) { return 0; }",
            "c",
            &["-O2"],
        );
        for data in [library, std::fs::read("/proc/self/exe").unwrap()] {
            let program = Program::new(&data, "").unwrap();
            let mut addresses: Vec<u64> = functions(&data)
                .into_iter()
                .flat_map(|(start, size, _name)| [start, start + size.div_euclid(2)])
                .collect();
            addresses.sort_unstable();
            addresses.dedup();
            let step = addresses.len().div_euclid(2000).max(1);
            let addresses: Vec<u64> = addresses.into_iter().step_by(step).collect();

            let callers = program.callers(&addresses, 0, &mut clock());

            assert!(callers.len() > 100, "{}", callers.len());
            assert_eq!(
                HashMap::<_, _>::from_iter(callers),
                indexed(&program, &addresses)
            );
        }
    }

    /// What `callers` finds, but looked up by the index of the program's unwind table.
    fn indexed(program: &Program<'_>, addresses: &[u64]) -> HashMap<usize, Place> {
        let (frames_at, frames) = program.section(".eh_frame").unwrap();
        let (index_at, index) = program.section(".eh_frame_hdr").unwrap();
        let bases = BaseAddresses::default()
            .set_eh_frame(frames_at)
            .set_eh_frame_hdr(index_at);
        let frames = EhFrame::new(frames, gimli::LittleEndian);
        let index = gimli::EhFrameHdr::new(index, gimli::LittleEndian);
        let index = index.parse(&bases, 8).unwrap();
        let mut context = UnwindContext::new();
        addresses
            .iter()
            .enumerate()
            .filter_map(|(at, address)| {
                let table = index.table().unwrap();
                let row = table.unwind_info_for_address(
                    &frames,
                    &bases,
                    &mut context,
                    *address,
                    EhFrame::cie_from_offset,
                );
                let row = row.ok()?;
                Some((at, place(row.cfa(), row.register(RETURN_ADDRESS).as_ref())?))
            })
            .collect()
    }

    // Kills a function named by a name that only its own file knows or that a library keeps for itself,
    // and a name that depends on the order in which a linker writes the symbols.
    #[test]
    fn a_function_has_the_same_name_in_any_order_of_its_symbols() {
        const GLOBAL: u64 = 1;
        const WEAK: u64 = 2;
        const LOCAL: u64 = 0;
        for (expected, other) in [
            ((GLOBAL, "called"), (LOCAL, "own")),
            ((WEAK, "called"), (LOCAL, "own")),
            ((WEAK, "write"), (GLOBAL, "__write")),
            ((GLOBAL, "write"), (WEAK, "__write")),
            ((LOCAL, "write"), (LOCAL, "write.localalias")),
            ((GLOBAL, "made_1"), (GLOBAL, "made_2")),
        ] {
            let strings = format!("\0{}\0{}\0", expected.1, other.1);
            let expected_symbol = (expected.0, 1);
            let other_symbol = (other.0, 2 + expected.1.len() as u64);
            for size in [0, CODE_SIZE] {
                for symbols in [
                    [expected_symbol, other_symbol],
                    [other_symbol, expected_symbol],
                ] {
                    let symbols = symbols.map(|(binding, name)| Symbol {
                        binding,
                        at: CODE,
                        name,
                        size,
                    });
                    let data = with_symbols(&symbols, strings.as_bytes());

                    let names = Program::new(&data, "")
                        .unwrap()
                        .names(&[CODE, CODE + 1], &mut clock());

                    let expected = expected.1.as_bytes();
                    assert_eq!(names, [(0, expected), (1, expected)], "{other:?} {size}");
                }
            }
        }
    }

    // Kills a long function that takes the name of a short one inside it, or one that takes the code of
    // the long one, whichever a linker writes first and whichever name is the better one.
    #[test]
    fn a_function_inside_another_keeps_its_own_name() {
        for (outer, inner) in [("a", "a_long_name"), ("a_long_name", "a")] {
            let strings = format!("\0{outer}\0{inner}\0");
            let symbol = |at, size, name| Symbol {
                binding: 1,
                at,
                size,
                name,
            };
            let around = symbol(CODE, CODE_SIZE, 1);
            let inside = symbol(CODE + 16, 16, 2 + outer.len() as u64);
            for symbols in [[around, inside], [inside, around]] {
                let data = with_symbols(&symbols, strings.as_bytes());

                let names = Program::new(&data, "")
                    .unwrap()
                    .names(&[CODE, CODE + 16, CODE + 32], &mut clock());

                let expected = [outer, inner, outer].map(str::as_bytes);
                let names: Vec<_> = names.into_iter().map(|(_index, name)| name).collect();
                assert_eq!(names, expected);
            }
        }
    }

    // Kills a function named by the private name that a compiler adds, which some linkers do not mark as
    // the only private one, code named after a function that is not in the program, and a scan of symbols
    // that goes on once its time is up.
    #[test]
    fn a_function_has_the_name_that_others_call_it_by() {
        let source = "\
.globl _start, called
.type called.localalias, @function
.type called, @function
.type label, @function
_start: nop
called:
called.localalias: nop
.size called, 1
.size called.localalias, 1
label: nop
";
        let imports = ".type missing, @function\n.data\n.quad missing\n";
        // A program lists what it takes from its libraries as functions without an address, before all
        // else that has a name.
        let shared = build_with(
            &["-nostdlib", "-shared"],
            &format!("{source}{imports}"),
            "s",
            &[],
        );
        let file = object::File::parse(shared.as_slice()).unwrap();
        let mut imports = file
            .dynamic_symbols()
            .filter(object::ObjectSymbol::is_undefined);
        assert_eq!(imports.next().unwrap().name(), Ok("missing"));
        for data in [shared, build(source, "s", &[])] {
            assert_names(&data);
        }
    }

    fn assert_names(data: &[u8]) {
        let program = Program::new(data, "").unwrap();
        let file = object::File::parse(data).unwrap();
        let find = |name: &str| file.symbols().find(|symbol| symbol.name() == Ok(name));
        assert_eq!(
            find("called").unwrap().address(),
            find("called.localalias").unwrap().address()
        );
        let addresses = ["_start", "called", "label"].map(|name| find(name).unwrap().address());

        let names = program.names(&addresses, &mut clock());

        assert_eq!(names, [(1, b"called".as_slice()), (2, b"label")]);
        let names = program.names(&addresses, &mut Clock::new(Duration::ZERO));
        assert_eq!(names, []);
    }

    /// Whether the section `name` is packed, if the program has it.
    #[cfg(target_arch = "x86_64")]
    fn section_kind(data: &[u8], name: &str) -> Option<bool> {
        let program = Program::new(data, "").unwrap();
        let (_index, section) = program.sections.section_by_name(ENDIAN, name.as_bytes())?;
        Some(section.sh_flags(ENDIAN).contains(elf::SHF_COMPRESSED))
    }

    /// The same program with its debug sections packed with zlib. The compiler would also write its own
    /// flags into the debug info.
    fn pack(data: &[u8]) -> Vec<u8> {
        objcopy(data, &["--compress-debug-sections=zlib"])
    }

    /// The same program without the unwind table that is loaded with it. Some linkers write one even if
    /// there is nothing to put in it.
    #[cfg(target_arch = "x86_64")]
    fn without_loaded_rules(data: &[u8]) -> Vec<u8> {
        let flags = [
            "--remove-section=.eh_frame",
            "--remove-section=.eh_frame_hdr",
        ];
        let data = objcopy(data, &flags);
        assert_eq!(section_kind(&data, ".eh_frame"), None);
        data
    }

    /// The program `data` with 1 more section.
    fn with_section(data: &[u8], name: &str, contents: &[u8]) -> Vec<u8> {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut file, contents).unwrap();
        let path = file.path().to_str().unwrap();
        objcopy(data, &[&format!("--add-section={name}={path}")])
    }

    fn objcopy(data: &[u8], flags: &[&str]) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("program");
        std::fs::write(&path, data).unwrap();
        let copied = std::process::Command::new("objcopy")
            .args(flags)
            .arg(&path)
            .status();
        assert!(copied.unwrap().success(), "{flags:?}");
        std::fs::read(&path).unwrap()
    }

    // Kills a file read as the one that ran when it has another build id or none, and a check that
    // refuses the one that is.
    #[test]
    fn a_file_with_another_build_id_is_refused() {
        let data = nested();
        let id = Program::new(&data, "").unwrap().build_id().unwrap();
        let file = object::File::parse(data.as_slice()).unwrap();
        let expected = file.build_id().unwrap().unwrap();
        assert_eq!(id, hex::encode(expected));
        Program::new(&data, &id).unwrap();
        assert!(matches!(
            Program::new(&data, "00ff"),
            Err(ProgramError::BuildId)
        ));
        let without = build(NESTED, "c", &["-Wl,--build-id=none"]);
        assert_eq!(Program::new(&without, "").unwrap().build_id(), None);
        assert!(matches!(
            Program::new(&without, "00ff"),
            Err(ProgramError::BuildId)
        ));
    }

    // Kills a debug section that is unpacked wrong or not at all, 1 that is unpacked although it does
    // not fit, and 1 that gives more than it said.
    #[expect(clippy::little_endian_bytes, reason = "the program is little-endian")]
    #[test]
    fn packed_debug_info_unpacks_only_if_all_of_it_fits() {
        // 40 times "debug info ", as zstd 1.5.5 packs it, twice.
        const FRAMES: &str = "28b52ffd046895000058646562756720696e666f200100aa568b17cec2f792\
                              28b52ffd046895000058646562756720696e666f200100aa568b17cec2f792";
        let sizes = |data: &[u8], limit| {
            let program = Program::new(data, "").unwrap();
            program.debug_sections(limit).map(|sections| {
                let sections = sections.unwrap();
                let dwarf =
                    sections.borrow(|section| EndianSlice::new(section, gimli::LittleEndian));
                let info = dwarf.debug_info.reader().to_vec();
                (info, dwarf.debug_line.reader().to_vec())
            })
        };
        let plain = nested();
        assert!(!sizes(&plain, 0).unwrap().1.is_empty(), "no lines");
        let text = "debug info ".repeat(80);
        let text = with_section(&build(NESTED, "c", &[]), ".debug_info", text.as_bytes());

        for (packing, plain, mut data) in [
            ("zlib", &plain, pack(&plain)),
            ("zstd", &plain, zstd(&plain)),
            (
                "2 frames of zstd",
                &text,
                pack_as_zstd(&text, |_section| hex::decode(FRAMES).unwrap()),
            ),
        ] {
            let expected = sizes(plain, 0).unwrap();
            assert!(!expected.0.is_empty(), "{packing}");
            assert!(sizes(&data, 1 << 20).unwrap() == expected, "{packing}");
            assert!(
                matches!(
                    sizes(&data, 64),
                    Err(ProgramError::TooLarge { limit: 64, .. })
                ),
                "{packing}"
            );

            let (_index, section) = Program::new(&data, "")
                .unwrap()
                .sections
                .section_by_name(ENDIAN, b".debug_info")
                .unwrap();
            assert!(section.sh_flags(ENDIAN).contains(elf::SHF_COMPRESSED));
            let start = usize::try_from(section.sh_offset(ENDIAN)).unwrap();
            // The size is after the kind and 4 unused bytes.
            data[start + 8..start + 16].copy_from_slice(&8u64.to_le_bytes());
            assert!(
                sizes(&data, 1 << 20).unwrap().0 == expected.0[..8],
                "{packing} gives more than it claims"
            );
        }
    }

    // Kills a sum of claimed sizes that wraps around to one that fits.
    #[expect(clippy::little_endian_bytes, reason = "the program is little-endian")]
    #[test]
    fn sections_that_claim_more_than_there_can_be_never_fit() {
        // Enough names that more than 1 section is worth packing.
        let functions: String = (0..200)
            .map(|index| format!("int function_{index}(int x) {{ return x + {index}; }}\n"))
            .chain(["void _start(void) { for (;;); }\n".to_owned()])
            .collect();
        let mut data = build(&functions, "c", &["-g", "-O2", "-gz=zlib"]);
        let program = Program::new(&data, "").unwrap();
        let packed: Vec<usize> = program
            .sections
            .iter()
            .filter(|section| section.sh_flags(ENDIAN).contains(elf::SHF_COMPRESSED))
            .map(|section| usize::try_from(section.sh_offset(ENDIAN)).unwrap())
            .collect();
        assert!(packed.len() > 1, "{packed:?}");
        for start in packed {
            // The size is after the kind and 4 unused bytes.
            data[start + 8..start + 16].copy_from_slice(&(1u64 << 63).to_le_bytes());
        }

        let read = Program::new(&data, "").unwrap().debug_sections(1 << 20);

        assert!(matches!(read, Err(ProgramError::TooLarge { .. })));
    }

    /// Where the code of [`with_symbols`] is, and how much of it there is.
    const CODE: u64 = 0x40_1000;
    const CODE_SIZE: u64 = 4096;

    /// A function.
    #[derive(Clone, Copy)]
    struct Symbol {
        binding: u64,
        at: u64,
        /// Where its name starts in the strings.
        name: u64,
        size: u64,
    }

    /// A program of nothing but code, with `symbols` in this order, and `strings`, which are the rest of
    /// the file.
    #[expect(clippy::little_endian_bytes, reason = "the program is little-endian")]
    fn with_symbols(symbols: &[Symbol], strings: &[u8]) -> Vec<u8> {
        const TABLE: u64 = CODE_SIZE;
        let table_size = 24 * symbols.len() as u64;
        let strings_at = TABLE + table_size;
        let sections = (strings_at + strings.len() as u64).next_multiple_of(8);
        let words = |words: &[u64]| -> Vec<u8> {
            words.iter().flat_map(|word| word.to_le_bytes()).collect()
        };
        let section = |kind: u64, at: u64, size: u64, link: u64| {
            words(&[kind << 32, 0, 0, at, size, link, 8, 24])
        };
        let mut data = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
        // An x86-64 program, version 1, that starts at its code. Its head is 64 bytes, its 1 segment
        // is 56, and each of its 3 sections is 64, whose names would be in the last.
        let kind = 0x02 | (0x3e << 16) | (0x01 << 32);
        let sizes = [
            (0x40 << 32) | (0x38 << 48),
            0x01 | (0x40 << 16) | (0x03 << 32) | (0x02 << 48),
        ];
        data.extend(words(&[kind, CODE, 0x40, sections, sizes[0], sizes[1]]));
        data.extend(words(&[
            0x01 | (0x05 << 32),
            TABLE,
            CODE,
            CODE,
            TABLE,
            TABLE,
            TABLE,
        ]));
        data.resize(usize::try_from(TABLE).unwrap(), 0);
        for Symbol {
            binding,
            at,
            name,
            size,
        } in symbols
        {
            // A function in section 1.
            let kind = (binding << 4) | 0x02;
            data.extend(words(&[name | (kind << 32) | (0x01 << 48), *at, *size]));
        }
        data.extend_from_slice(strings);
        data.resize(usize::try_from(sections).unwrap(), 0);
        data.extend(section(0, 0, 0, 0));
        data.extend(section(2, TABLE, table_size, 2));
        data.extend(section(3, strings_at, strings.len() as u64, 0));
        data
    }

    // Kills a name whose end is looked for in every symbol that shares it, or each time that 2 of them
    // are compared, which takes seconds for a file that has only a few MB.
    #[test]
    fn symbols_that_share_an_endless_name_are_read_in_no_time() {
        let strings = [b"\0".as_slice(), &vec![b'a'; 32 << 20]].concat();
        let symbol = Symbol {
            binding: 1,
            at: CODE,
            name: 1,
            size: CODE_SIZE,
        };
        let data = with_symbols(&vec![symbol; 200_000], &strings);
        let program = Program::new(&data, "").unwrap();
        let addresses: Vec<u64> = (CODE..CODE + 0x800).collect();
        let started = std::time::Instant::now();

        let names = program.names(&addresses, &mut Clock::new(Duration::from_secs(2)));

        assert_eq!(names.len(), addresses.len());
        assert!(names.iter().all(|(_at, name)| name.len() == MAX_SYMBOL));
        assert_eq!(program.names(&[CODE], &mut clock()).len(), 1);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    // Kills a read that panics or goes past the end of a file for any changed program.
    #[hegel::test]
    fn property_a_changed_program_never_breaks_its_reader(tc: TestCase) {
        let (_original, data) = changed(&tc);
        let Ok(program) = Program::new(&data, "") else {
            return;
        };
        let mut addresses = tc.draw(gs::vecs(gs::integers::<u64>()).max_size(3));
        addresses.extend(
            (0..data.len() as u64)
                .step_by(61)
                .filter_map(|at| program.address(at)),
        );
        addresses.sort_unstable();

        let names = program.names(&addresses, &mut clock());
        assert!(
            names
                .iter()
                .all(|(at, name)| *at < addresses.len() && !name.is_empty())
        );
        let callers = program.callers(&addresses, 1 << 20, &mut clock());
        assert!(callers.iter().all(|(at, _place)| *at < addresses.len()));
        drop(program.debug_sections(1 << 20));
    }
}
