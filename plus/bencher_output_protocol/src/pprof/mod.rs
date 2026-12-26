//! Writes sampled stacks as [pprof](https://github.com/google/pprof/blob/main/proto/profile.proto).

#[cfg(any(test, feature = "test-pprof"))]
pub mod test_reader;

use std::cmp::Reverse;
use std::collections::HashMap;

use crate::stacks::{Counts, Frame, Map, Program, ProgramFile, Stack, Stacks};

/// The function and the line of a frame. A frame that holds inlined calls has a line for each, the
/// innermost first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub function: String,
    /// Empty where only the function is known.
    pub file: String,
    pub line: u32,
}

/// The bytes of a pprof profile, not yet compressed. `lines` holds the lines of each of
/// [`Stacks::frames`] by its index, and a frame without any keeps only its address.
pub fn encode(stacks: &Stacks, lines: &[Vec<Line>]) -> Vec<u8> {
    let Stacks {
        period,
        duration,
        files,
        maps,
        frames,
        programs,
        stacks,
        counts,
        exit_code,
        runtimes: _,
    } = stacks;
    let mut profile = Profile {
        maps,
        frames,
        lines,
        strings: Strings::default(),
        functions: HashMap::new(),
        function_messages: Vec::new(),
        mappings: Vec::new(),
        mapping_indexes: HashMap::new(),
        locations: HashMap::new(),
        location_messages: Vec::new(),
    };
    // The first string is always the empty one.
    profile.strings.index("");

    let mut message = Message::default();
    let samples = profile.value_type("samples", "count");
    let cpu = profile.value_type("cpu", "nanoseconds");
    message.message(field::SAMPLE_TYPE, &samples);
    message.message(field::SAMPLE_TYPE, &cpu);
    for (program, frames, values) in merged(stacks, programs) {
        let sample = profile.sample(program, frames, values);
        message.message(field::SAMPLE, &sample);
    }
    let mut comments = Vec::new();
    let Counts {
        lost,
        cut,
        overflowed,
    } = counts;
    for comment in [
        format!("lost_samples: {lost}"),
        format!("cut_stacks: {cut}"),
        format!("overflowed_samples: {overflowed}"),
        format!("exit_code: {exit_code}"),
    ] {
        comments.push(profile.strings.index(&comment));
    }

    let main = main_file(stacks, programs);
    // A program that leaves all of its work to a library has no frame of its own.
    if let Some(main) = main
        && let Some(map) = maps.iter().find(|map| map.file == main)
        && !profile.mappings.iter().any(|mapping| mapping.is_of(main))
    {
        profile.mapping(Region::File(*map), &[]);
    }

    let Profile {
        mut strings,
        function_messages,
        mappings,
        location_messages,
        ..
    } = profile;
    for (id, mapping) in main_first(&mappings, main) {
        message.message(field::MAPPING, &mapping.encode(id, files, &mut strings));
    }
    for location in &location_messages {
        message.message(field::LOCATION, location);
    }
    for function in &function_messages {
        message.message(field::FUNCTION, function);
    }
    for string in &strings.table {
        message.bytes(field::STRING_TABLE, string.as_bytes());
    }
    message.integer(field::DURATION_NANOS, *duration);
    message.message(field::PERIOD_TYPE, &cpu);
    message.integer(field::PERIOD, *period);
    message.packed(field::COMMENT, comments);
    message.0
}

/// The fields of the messages of pprof's `profile.proto`.
mod field {
    pub(super) const SAMPLE_TYPE: u64 = 1;
    pub(super) const SAMPLE: u64 = 2;
    pub(super) const MAPPING: u64 = 3;
    pub(super) const LOCATION: u64 = 4;
    pub(super) const FUNCTION: u64 = 5;
    pub(super) const STRING_TABLE: u64 = 6;
    pub(super) const DURATION_NANOS: u64 = 10;
    pub(super) const PERIOD_TYPE: u64 = 11;
    pub(super) const PERIOD: u64 = 12;
    pub(super) const COMMENT: u64 = 13;

    pub(super) mod value_type {
        pub(in super::super) const KIND: u64 = 1;
        pub(in super::super) const UNIT: u64 = 2;
    }
    pub(super) mod sample {
        pub(in super::super) const LOCATION_ID: u64 = 1;
        pub(in super::super) const VALUE: u64 = 2;
        pub(in super::super) const LABEL: u64 = 3;
    }
    pub(super) mod label {
        pub(in super::super) const KEY: u64 = 1;
        pub(in super::super) const STR: u64 = 2;
    }
    pub(super) mod mapping {
        pub(in super::super) const ID: u64 = 1;
        pub(in super::super) const MEMORY_START: u64 = 2;
        pub(in super::super) const MEMORY_LIMIT: u64 = 3;
        pub(in super::super) const FILE_OFFSET: u64 = 4;
        pub(in super::super) const FILENAME: u64 = 5;
        pub(in super::super) const BUILD_ID: u64 = 6;
        pub(in super::super) const HAS_FUNCTIONS: u64 = 7;
        pub(in super::super) const HAS_FILENAMES: u64 = 8;
        pub(in super::super) const HAS_LINE_NUMBERS: u64 = 9;
        pub(in super::super) const HAS_INLINE_FRAMES: u64 = 10;
    }
    pub(super) mod location {
        pub(in super::super) const ID: u64 = 1;
        pub(in super::super) const MAPPING_ID: u64 = 2;
        pub(in super::super) const ADDRESS: u64 = 3;
        pub(in super::super) const LINE: u64 = 4;
    }
    pub(super) mod line {
        pub(in super::super) const FUNCTION_ID: u64 = 1;
        pub(in super::super) const LINE: u64 = 2;
    }
    pub(super) mod function {
        pub(in super::super) const ID: u64 = 1;
        pub(in super::super) const NAME: u64 = 2;
        pub(in super::super) const SYSTEM_NAME: u64 = 3;
        pub(in super::super) const FILENAME: u64 = 4;
    }
}

/// The stacks with the names of their programs, their samples, and the time that these stand for, in the
/// order first seen, where those that differ only in what is not written count as 1.
fn merged<'a>(
    stacks: &'a [Stack],
    programs: &'a [Program],
) -> Vec<(Option<&'a str>, &'a [u32], [u64; 2])> {
    let mut indexes = HashMap::new();
    let mut merged: Vec<(Option<&str>, &[u32], [u64; 2])> = Vec::new();
    for stack in stacks {
        let program = program(stack, programs).map(|program| program.name.as_str());
        let frames = stack.frames.as_slice();
        let index = *indexes.entry((program, frames)).or_insert(merged.len());
        if let Some((_program, _frames, [samples, time])) = merged.get_mut(index) {
            *samples = samples.saturating_add(stack.samples);
            *time = time.saturating_add(stack.time);
        } else {
            merged.push((program, frames, [stack.samples, stack.time]));
        }
    }
    merged
}

fn program<'a>(stack: &Stack, programs: &'a [Program]) -> Option<&'a Program> {
    programs.get(stack.program? as usize)
}

/// The file of the program with the most samples.
fn main_file(stacks: &[Stack], programs: &[Program]) -> Option<u32> {
    let mut samples: HashMap<u32, u64> = HashMap::new();
    for stack in stacks {
        if let Some(file) = program(stack, programs).and_then(|program| program.file) {
            let samples = samples.entry(file).or_default();
            *samples = samples.saturating_add(stack.samples);
        }
    }
    samples
        .into_iter()
        .max_by_key(|(file, samples)| (*samples, Reverse(*file)))
        .map(|(file, _samples)| file)
}

/// Each mapping with its id, those of the `main` program's file first, since the readers of a profile
/// take its first mapping for the main program, and what no file holds last.
fn main_first(mappings: &[Mapping], main: Option<u32>) -> Vec<(u64, &Mapping)> {
    let mut mappings: Vec<_> = (1..).zip(mappings).collect();
    mappings.sort_by_key(|(_id, mapping)| match mapping.region {
        Region::File(map) => u8::from(main != Some(map.file)),
        Region::Kernel => 2,
        Region::Anonymous => 3,
        Region::Unknown => 4,
    });
    mappings
}

struct Profile<'a> {
    maps: &'a [Map],
    frames: &'a [Frame],
    lines: &'a [Vec<Line>],
    strings: Strings,
    /// Each function's id by the indexes of its name and its file.
    functions: HashMap<(u64, u64), u64>,
    function_messages: Vec<Message>,
    /// A mapping's id is its place here, counted from 1.
    mappings: Vec<Mapping>,
    mapping_indexes: HashMap<Region, usize>,
    /// Each location's id by the index of its frame.
    locations: HashMap<u32, u64>,
    location_messages: Vec<Message>,
}

impl Profile<'_> {
    fn value_type(&mut self, kind: &str, unit: &str) -> Message {
        let mut message = Message::default();
        message.integer(field::value_type::KIND, self.strings.index(kind));
        message.integer(field::value_type::UNIT, self.strings.index(unit));
        message
    }

    fn sample(&mut self, program: Option<&str>, frames: &[u32], values: [u64; 2]) -> Message {
        let locations: Vec<u64> = frames
            .iter()
            .filter_map(|frame| self.location(*frame))
            .collect();
        let mut message = Message::default();
        message.packed(field::sample::LOCATION_ID, locations);
        message.packed(field::sample::VALUE, values);
        if let Some(program) = program {
            let mut label = Message::default();
            label.integer(field::label::KEY, self.strings.index("comm"));
            label.integer(field::label::STR, self.strings.index(program));
            message.message(field::sample::LABEL, &label);
        }
        message
    }

    fn location(&mut self, index: u32) -> Option<u64> {
        if let Some(id) = self.locations.get(&index) {
            return Some(*id);
        }
        let frame = *self.frames.get(index as usize)?;
        let (region, address) = match frame {
            Frame::Kernel { address } => (Region::Kernel, address),
            Frame::File { map, address } => (Region::File(*self.maps.get(map as usize)?), address),
            Frame::Anonymous { address, .. } => (Region::Anonymous, address),
            Frame::Unknown { address } => (Region::Unknown, address),
        };
        let lines = self
            .lines
            .get(index as usize)
            .map_or(&[][..], Vec::as_slice);
        let id = next_id(&self.location_messages);
        let mut message = Message::default();
        message.integer(field::location::ID, id);
        message.integer(field::location::MAPPING_ID, self.mapping(region, lines));
        message.integer(field::location::ADDRESS, address);
        for line in lines {
            let mut encoded = Message::default();
            encoded.integer(field::line::FUNCTION_ID, self.function(line));
            encoded.integer(field::line::LINE, line.line.into());
            message.message(field::location::LINE, &encoded);
        }
        self.location_messages.push(message);
        self.locations.insert(index, id);
        Some(id)
    }

    fn function(&mut self, line: &Line) -> u64 {
        let name = self.strings.index(&line.function);
        let file = self.strings.index(&line.file);
        let id = next_id(&self.function_messages);
        *self.functions.entry((name, file)).or_insert_with(|| {
            let mut message = Message::default();
            message.integer(field::function::ID, id);
            message.integer(field::function::NAME, name);
            message.integer(field::function::SYSTEM_NAME, name);
            message.integer(field::function::FILENAME, file);
            self.function_messages.push(message);
            id
        })
    }

    /// The id of the mapping of `region`, which now also holds a frame with these `lines`.
    fn mapping(&mut self, region: Region, lines: &[Line]) -> u64 {
        let index = *self.mapping_indexes.entry(region).or_insert_with(|| {
            self.mappings.push(Mapping {
                region,
                has: [false; 4],
            });
            self.mappings.len() - 1
        });
        if let Some(mapping) = self.mappings.get_mut(index) {
            mapping.add(lines);
        }
        index as u64 + 1
    }
}

/// The id of the message that comes after `messages`, since ids start at 1.
fn next_id(messages: &[Message]) -> u64 {
    messages.len() as u64 + 1
}

/// Where a location's address is.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Region {
    File(Map),
    Kernel,
    Anonymous,
    Unknown,
}

impl Region {
    /// The name and the build id of its mapping.
    fn name(self, files: &[ProgramFile]) -> (&str, &str) {
        let name = match self {
            Self::File(map) => {
                return files
                    .get(map.file as usize)
                    .map_or_default(|file| (file.path.as_str(), file.build_id.as_str()));
            },
            Self::Kernel => "[kernel]",
            Self::Anonymous => "[anonymous]",
            Self::Unknown => "[unknown]",
        };
        (name, "")
    }
}

/// Whether the lines of a frame have something.
type Check = fn(&[Line]) -> bool;

struct Mapping {
    region: Region,
    /// What the lines of its frames have, in the order of [`Self::HAS`].
    has: [bool; 4],
}

impl Mapping {
    const HAS: [(u64, Check); 4] = [
        (field::mapping::HAS_FUNCTIONS, |lines| !lines.is_empty()),
        (field::mapping::HAS_FILENAMES, |lines| {
            lines.iter().any(|line| !line.file.is_empty())
        }),
        (field::mapping::HAS_LINE_NUMBERS, |lines| {
            lines.iter().any(|line| line.line > 0)
        }),
        (field::mapping::HAS_INLINE_FRAMES, |lines| lines.len() > 1),
    ];

    fn is_of(&self, file: u32) -> bool {
        matches!(self.region, Region::File(map) if map.file == file)
    }

    fn add(&mut self, lines: &[Line]) {
        for (has, (_field, check)) in self.has.iter_mut().zip(Self::HAS) {
            *has |= check(lines);
        }
    }

    fn encode(&self, id: u64, files: &[ProgramFile], strings: &mut Strings) -> Message {
        let Self { region, has } = self;
        let (name, build_id) = region.name(files);
        let mut message = Message::default();
        message.integer(field::mapping::ID, id);
        if let Region::File(Map {
            start, end, offset, ..
        }) = region
        {
            message.integer(field::mapping::MEMORY_START, *start);
            message.integer(field::mapping::MEMORY_LIMIT, *end);
            message.integer(field::mapping::FILE_OFFSET, *offset);
        }
        message.integer(field::mapping::FILENAME, strings.index(name));
        message.integer(field::mapping::BUILD_ID, strings.index(build_id));
        for (has, (field, _check)) in has.iter().zip(Self::HAS) {
            message.integer(field, (*has).into());
        }
        message
    }
}

/// The string table, which every other message points into.
#[derive(Default)]
struct Strings {
    indexes: HashMap<String, u64>,
    table: Vec<String>,
}

impl Strings {
    fn index(&mut self, string: &str) -> u64 {
        if let Some(index) = self.indexes.get(string) {
            return *index;
        }
        let index = self.table.len() as u64;
        self.table.push(string.to_owned());
        self.indexes.insert(string.to_owned(), index);
        index
    }
}

/// A protocol buffer message.
#[derive(Default)]
struct Message(Vec<u8>);

/// The wire type of a field that holds 1 integer.
const VARINT: u64 = 0;
/// The wire type of a field that holds a length and that many bytes.
const LENGTH_DELIMITED: u64 = 2;

impl Message {
    /// Writes nothing for a 0, which is what a reader takes a missing field for.
    fn integer(&mut self, field: u64, value: u64) {
        if value != 0 {
            self.varint((field << 3) | VARINT);
            self.varint(value);
        }
    }

    fn message(&mut self, field: u64, message: &Self) {
        self.bytes(field, &message.0);
    }

    fn packed<I>(&mut self, field: u64, values: I)
    where
        I: IntoIterator<Item = u64>,
    {
        let mut packed = Self::default();
        for value in values {
            packed.varint(value);
        }
        self.message(field, &packed);
    }

    fn bytes(&mut self, field: u64, bytes: &[u8]) {
        self.varint((field << 3) | LENGTH_DELIMITED);
        self.varint(bytes.len() as u64);
        self.0.extend_from_slice(bytes);
    }

    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(low_byte(value) | 0x80);
            value >>= 7;
        }
        self.0.push(low_byte(value));
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the low byte is what the wire takes"
)]
fn low_byte(value: u64) -> u8 {
    value as u8
}

/// The most bytes 1 stored block of a gzip stream holds.
const STORED_BLOCK: usize = u16::MAX as usize;

/// `bytes` as a gzip stream that is not compressed, for init, which has no compressor.
#[expect(clippy::little_endian_bytes, reason = "gzip is little-endian")]
pub fn gzip_stored(bytes: &[u8]) -> Vec<u8> {
    // The magic, deflate, no flags, no time, no extra flags, and an unknown system.
    let mut gzip = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
    let mut blocks = bytes.chunks(STORED_BLOCK).peekable();
    if blocks.peek().is_none() {
        gzip.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(block) = blocks.next() {
        let length = u16::try_from(block.len()).unwrap_or(u16::MAX);
        gzip.push(u8::from(blocks.peek().is_none()));
        gzip.extend_from_slice(&length.to_le_bytes());
        gzip.extend_from_slice(&(!length).to_le_bytes());
        gzip.extend_from_slice(block);
    }
    gzip.extend_from_slice(&crc32(bytes).to_le_bytes());
    let length = bytes.len() as u64 & u64::from(u32::MAX);
    gzip.extend_from_slice(&u32::try_from(length).unwrap_or_default().to_le_bytes());
    gzip
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _bit| {
            let polynomial = if crc & 1 == 1 { 0xedb8_8320 } else { 0 };
            (crc >> 1) ^ polynomial
        })
    })
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::test_reader::Profile;
    use super::*;
    use crate::stacks::{Caller, Place, Runtime};

    fn line(function: &str, file: &str, line: u32) -> Line {
        Line {
            function: function.to_owned(),
            file: file.to_owned(),
            line,
        }
    }

    fn stack(program: Option<u32>, samples: u64, frames: &[u32]) -> Stack {
        Stack {
            program,
            samples,
            time: 1_000 * samples + 1,
            frames: frames.to_vec(),
            callers: Vec::new(),
        }
    }

    fn sampled() -> Stacks {
        Stacks {
            period: 1_003_009,
            duration: 2_000_000_000,
            files: vec![ProgramFile {
                path: "/bin/bench".to_owned(),
                build_id: "c0ffee".to_owned(),
                held: None,
            }],
            maps: vec![Map {
                start: 4096,
                end: 8192,
                offset: 512,
                file: 0,
            }],
            frames: vec![
                Frame::File {
                    map: 0,
                    address: 5000,
                },
                Frame::File {
                    map: 0,
                    address: 6000,
                },
                Frame::Kernel { address: 90_000 },
                Frame::Anonymous {
                    runtime: 0,
                    address: 70_000,
                },
                Frame::Unknown { address: 13 },
                Frame::File {
                    map: 0,
                    address: 7000,
                },
            ],
            runtimes: vec![Runtime {
                pid: 7,
                started: None,
            }],
            programs: vec![Program {
                name: "bench".to_owned(),
                file: Some(0),
            }],
            stacks: vec![
                stack(Some(0), 3, &[0, 1]),
                stack(Some(0), 2, &[2, 0, 4]),
                stack(None, 1, &[3]),
            ],
            counts: Counts {
                lost: 4,
                cut: 5,
                overflowed: 6,
            },
            exit_code: 139,
        }
    }

    // Kills a swapped field or value, a time that is the count of samples times the period, a location
    // that points at another's mapping or function, inlined lines in the wrong order, and a count that
    // is left out.
    #[test]
    fn another_reader_reads_back_every_part_of_a_profile() {
        let lines = vec![
            vec![line("leaf", "/src/a.rs", 3), line("middle", "/src/b.rs", 0)],
            vec![line("main", "", 0)],
        ];

        let profile = Profile::decode(&encode(&sampled(), &lines)).unwrap();

        let frames = |sample: usize| -> Vec<(&str, u64, usize)> {
            let frames = profile.samples[sample].frames.iter();
            frames
                .map(|frame| (frame.mapping.as_str(), frame.address, frame.lines.len()))
                .collect()
        };
        assert_eq!(
            frames(0),
            [("/bin/bench", 5000, 2), ("/bin/bench", 6000, 1)]
        );
        assert_eq!(
            frames(1),
            [
                ("[kernel]", 90_000, 0),
                ("/bin/bench", 5000, 2),
                ("[unknown]", 13, 0)
            ]
        );
        assert_eq!(frames(2), [("[anonymous]", 70_000, 0)]);
        assert_eq!(
            profile.samples[0].frames[0].lines,
            [
                ("leaf".to_owned(), "/src/a.rs".to_owned(), 3),
                ("middle".to_owned(), "/src/b.rs".to_owned(), 0)
            ]
        );
        assert_eq!(profile.samples[0].functions(), ["leaf", "middle", "main"]);
        let samples: Vec<_> = profile
            .samples
            .iter()
            .map(|sample| (sample.labels.join(" "), sample.values.clone()))
            .collect();
        assert_eq!(
            samples,
            [
                ("comm=bench".to_owned(), vec![3, 3_001]),
                ("comm=bench".to_owned(), vec![2, 2_001]),
                (String::new(), vec![1, 1_001]),
            ]
        );
        let kinds: Vec<_> = profile
            .kinds
            .iter()
            .map(|(kind, unit)| (kind.as_str(), unit.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("samples", "count"),
                ("cpu", "nanoseconds"),
                ("cpu", "nanoseconds")
            ]
        );
        assert_eq!(
            (profile.period, profile.duration),
            (1_003_009, 2_000_000_000)
        );
        assert_eq!(
            profile.comments,
            [
                "lost_samples: 4",
                "cut_stacks: 5",
                "overflowed_samples: 6",
                "exit_code: 139"
            ]
        );
        let [file, kernel, ..] = profile.mappings.as_slice() else {
            panic!("a file and the kernel are mapped");
        };
        assert_eq!(file.range, (4096, 8192, 512));
        assert_eq!(file.build_id, "c0ffee");
        assert_eq!(file.has, [true; 4]);
        assert_eq!(kernel.has, [false; 4], "no name of the kernel was found");
    }

    // Kills stacks that stay apart once their candidates are gone or for the files of 2 programs with 1
    // name, and an address that no stack uses but that the profile still holds.
    #[test]
    fn stacks_that_read_the_same_are_1_sample_and_an_unused_address_is_left_out() {
        let mut stacks = sampled();
        stacks.programs.push(Program {
            file: None,
            ..stacks.programs[0].clone()
        });
        stacks.stacks = vec![
            stack(Some(0), 3, &[0]),
            stack(Some(0), 4, &[0]),
            stack(Some(1), 5, &[0]),
        ];
        stacks.stacks[1].callers.push(Caller {
            place: Place::Stack(0),
            frame: 5,
        });

        let profile = Profile::decode(&encode(&stacks, &[])).unwrap();

        let [sample] = profile.samples.as_slice() else {
            panic!("1 sample");
        };
        assert_eq!(sample.values, [12, 12_003]);
        assert_eq!(profile.addresses, [5000]);
    }

    // Kills a profile whose first mapping, which its readers take for the main program, is the kernel or
    // whatever else the first stack is in.
    #[test]
    fn what_no_file_holds_is_mapped_last() {
        let mut stacks = sampled();
        stacks.stacks = vec![
            stack(Some(0), 1, &[2, 0]),
            stack(Some(0), 1, &[3, 4]),
            stack(Some(0), 1, &[4]),
        ];

        let profile = Profile::decode(&encode(&stacks, &[])).unwrap();

        assert_eq!(
            mapped(&profile),
            ["/bin/bench", "[kernel]", "[anonymous]", "[unknown]"]
        );
    }

    fn mapped(profile: &Profile) -> Vec<&str> {
        let mappings = profile.mappings.iter();
        mappings.map(|mapping| mapping.file.as_str()).collect()
    }

    /// The program `bench`, which a shell starts and which uses a library, each with 1 frame, in the
    /// order `bench`, the shell, and the library. Nothing is sampled yet.
    fn started_by_a_shell() -> Stacks {
        let mut stacks = sampled();
        let bench = stacks.files[0].clone();
        for path in ["/bin/sh", "/lib/libc.so"] {
            let file = u32::try_from(stacks.files.len()).unwrap();
            stacks.files.push(ProgramFile {
                path: path.to_owned(),
                ..bench.clone()
            });
            stacks.maps.push(Map {
                file,
                ..stacks.maps[0]
            });
        }
        let frame = |map| Frame::File { map, address: 5000 };
        stacks.frames = vec![frame(0), frame(1), frame(2)];
        stacks.programs.push(Program {
            name: "sh".to_owned(),
            file: Some(1),
        });
        stacks.stacks.clear();
        stacks
    }

    // Kills a shell that only starts the program, or a library that has most of its samples, in the
    // place of the main program, and a file that loses to the shell's since it ran under 2 names, each
    // with fewer samples than the shell.
    #[test]
    fn the_first_mapping_is_the_program_that_ran_most() {
        let mut stacks = started_by_a_shell();
        stacks.stacks = vec![
            stack(Some(1), 2, &[1]),
            stack(Some(0), 1, &[0]),
            stack(Some(0), 5, &[2, 0]),
        ];

        let profile = Profile::decode(&encode(&stacks, &[])).unwrap();

        assert_eq!(mapped(&profile), ["/bin/bench", "/bin/sh", "/lib/libc.so"]);
        assert_eq!(profile.samples[2].frames[0].mapping, "/lib/libc.so");

        stacks.programs.push(Program {
            name: "link".to_owned(),
            ..stacks.programs[0].clone()
        });
        stacks.stacks = vec![
            stack(Some(1), 5, &[1]),
            stack(Some(0), 3, &[0]),
            stack(Some(2), 3, &[0]),
        ];

        let profile = Profile::decode(&encode(&stacks, &[])).unwrap();

        assert_eq!(mapped(&profile), ["/bin/bench", "/bin/sh"]);
    }

    // Kills a shell or a library in the place of a main program that has no sampled frame of its own,
    // and whose stacks have less than the shell's 1 each, and that program's file mapped twice where it
    // has a frame.
    #[test]
    fn the_first_mapping_is_the_main_program_even_when_only_its_library_ran() {
        let mut stacks = started_by_a_shell();
        stacks.maps.rotate_left(1);
        let (shell, library, later) = (0, 1, 3);
        stacks.maps.push(Map {
            start: 20_000,
            end: 24_096,
            ..stacks.maps[2]
        });
        stacks.stacks = vec![
            stack(Some(0), 3, &[library]),
            stack(Some(0), 3, &[library, library]),
            stack(Some(1), 5, &[shell]),
        ];

        let profile = Profile::decode(&encode(&stacks, &[])).unwrap();

        assert_eq!(mapped(&profile), ["/bin/bench", "/lib/libc.so", "/bin/sh"]);
        assert_eq!(profile.mappings[0].range, (4096, 8192, 512));
        let leaves: Vec<_> = profile
            .samples
            .iter()
            .map(|sample| sample.frames[0].mapping.as_str())
            .collect();
        assert_eq!(leaves, ["/lib/libc.so", "/lib/libc.so", "/bin/sh"]);

        stacks.frames.push(Frame::File {
            map: later,
            address: 21_000,
        });
        stacks.stacks.push(stack(Some(0), 1, &[later]));

        let profile = Profile::decode(&encode(&stacks, &[])).unwrap();

        assert_eq!(mapped(&profile), ["/bin/bench", "/lib/libc.so", "/bin/sh"]);
        assert_eq!(profile.mappings[0].range, (20_000, 24_096, 512));
    }

    // Kills a wrong checksum or length, a last block with no mark, and a second block that is lost.
    #[test]
    fn another_reader_inflates_a_stored_stream() {
        for length in [0, 1, STORED_BLOCK, STORED_BLOCK + 1, 3 * STORED_BLOCK + 17] {
            let bytes: Vec<u8> = (0..length)
                .map(|index| low_byte(index as u64 * 7))
                .collect();
            let mut inflated = Vec::new();

            flate2::read::GzDecoder::new(gzip_stored(&bytes).as_slice())
                .read_to_end(&mut inflated)
                .unwrap();

            assert!(inflated == bytes, "{length} bytes do not come back");
        }
    }
}
