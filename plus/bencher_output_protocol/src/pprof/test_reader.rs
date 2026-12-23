//! Reads a profile back, for tests, with a protocol buffer library that shares nothing with the
//! writer.

use std::io::Read as _;

use prost::Message as _;

/// A profile with every index looked up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Each kind of value, then the period's, as its name and its unit.
    pub kinds: Vec<(String, String)>,
    pub period: i64,
    pub duration: i64,
    pub comments: Vec<String>,
    pub mappings: Vec<Mapping>,
    pub samples: Vec<Sample>,
    /// The address of every location, used or not.
    pub addresses: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    pub file: String,
    pub build_id: String,
    /// Its start, its end, and its offset in the file.
    pub range: (u64, u64, u64),
    /// Whether it says that it has functions, files, lines, and inlined calls.
    pub has: [bool; 4],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// Each label as `key=value`.
    pub labels: Vec<String>,
    /// The leaf first.
    pub frames: Vec<Frame>,
    pub values: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The file of its mapping.
    pub mapping: String,
    pub address: u64,
    /// The innermost first, each as its function, its file, and its line.
    pub lines: Vec<(String, String, i64)>,
}

impl Profile {
    /// `None` for bytes that are no gzipped pprof, or whose indexes or ids lead nowhere.
    pub fn read(gzip: &[u8]) -> Option<Self> {
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(gzip)
            .read_to_end(&mut bytes)
            .ok()?;
        Self::decode(&bytes)
    }

    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        let proto = proto::Profile::decode(bytes).ok()?;
        proto.text(0)?.is_empty().then_some(())?;
        Some(Self {
            kinds: proto
                .sample_type
                .iter()
                .chain(&proto.period_type)
                .map(|kind| Some((proto.text(kind.kind)?, proto.text(kind.unit)?)))
                .collect::<Option<_>>()?,
            period: proto.period,
            duration: proto.duration_nanos,
            comments: proto
                .comment
                .iter()
                .map(|comment| proto.text(*comment))
                .collect::<Option<_>>()?,
            mappings: proto
                .mapping
                .iter()
                .map(|mapping| proto.mapping(mapping))
                .collect::<Option<_>>()?,
            samples: proto
                .sample
                .iter()
                .map(|sample| proto.sample(sample))
                .collect::<Option<_>>()?,
            addresses: proto
                .location
                .iter()
                .map(|location| location.address)
                .collect(),
        })
    }

    /// How many samples each function is in as the leaf's own, the name of an unnamed 1 being its
    /// address.
    pub fn leaves(&self) -> std::collections::BTreeMap<String, i64> {
        let mut leaves = std::collections::BTreeMap::new();
        for sample in &self.samples {
            if let (Some(leaf), Some(samples)) = (sample.frames.first(), sample.values.first()) {
                *leaves.entry(leaf.name()).or_default() += samples;
            }
        }
        leaves
    }
}

impl Sample {
    /// The functions of the stack, the leaf's innermost first.
    pub fn functions(&self) -> Vec<String> {
        self.frames
            .iter()
            .flat_map(|frame| {
                let mut names: Vec<String> =
                    frame.lines.iter().map(|(name, ..)| name.clone()).collect();
                if names.is_empty() {
                    names.push(frame.name());
                }
                names
            })
            .collect()
    }
}

impl Frame {
    /// Its innermost function, or its mapping and address.
    pub fn name(&self) -> String {
        self.lines.first().map_or_else(
            || format!("{}+{}", self.mapping, self.address),
            |(name, ..)| name.clone(),
        )
    }
}

impl proto::Profile {
    fn text(&self, index: i64) -> Option<String> {
        self.string_table.get(usize::try_from(index).ok()?).cloned()
    }

    fn mapping(&self, mapping: &proto::Mapping) -> Option<Mapping> {
        Some(Mapping {
            file: self.text(mapping.filename)?,
            build_id: self.text(mapping.build_id)?,
            range: (
                mapping.memory_start,
                mapping.memory_limit,
                mapping.file_offset,
            ),
            has: [
                mapping.has_functions,
                mapping.has_filenames,
                mapping.has_line_numbers,
                mapping.has_inline_frames,
            ],
        })
    }

    fn sample(&self, sample: &proto::Sample) -> Option<Sample> {
        Some(Sample {
            labels: sample
                .label
                .iter()
                .map(|label| {
                    Some(format!(
                        "{}={}",
                        self.text(label.key)?,
                        self.text(label.str)?
                    ))
                })
                .collect::<Option<_>>()?,
            frames: sample
                .location_id
                .iter()
                .map(|id| self.frame(*id))
                .collect::<Option<_>>()?,
            values: sample.value.clone(),
        })
    }

    fn frame(&self, id: u64) -> Option<Frame> {
        let location = only(self.location.iter().filter(|location| location.id == id))?;
        let mapping = location.mapping_id;
        let mapping = only(self.mapping.iter().filter(|other| other.id == mapping))?;
        Some(Frame {
            mapping: self.text(mapping.filename)?,
            address: location.address,
            lines: location
                .line
                .iter()
                .map(|line| {
                    let id = line.function_id;
                    let function = only(self.function.iter().filter(|other| other.id == id))?;
                    (function.name == function.system_name).then_some(())?;
                    Some((
                        self.text(function.name)?,
                        self.text(function.filename)?,
                        line.line,
                    ))
                })
                .collect::<Option<_>>()?,
        })
    }
}

/// The 1 thing found, since an id names no more than 1.
fn only<I>(mut found: I) -> Option<I::Item>
where
    I: Iterator,
{
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// The messages of pprof's `profile.proto` that Bencher writes.
mod proto {
    #[derive(Clone, PartialEq, prost::Message)]
    pub(super) struct Profile {
        #[prost(message, repeated, tag = "1")]
        pub sample_type: Vec<ValueType>,
        #[prost(message, repeated, tag = "2")]
        pub sample: Vec<Sample>,
        #[prost(message, repeated, tag = "3")]
        pub mapping: Vec<Mapping>,
        #[prost(message, repeated, tag = "4")]
        pub location: Vec<Location>,
        #[prost(message, repeated, tag = "5")]
        pub function: Vec<Function>,
        #[prost(string, repeated, tag = "6")]
        pub string_table: Vec<String>,
        #[prost(int64, tag = "10")]
        pub duration_nanos: i64,
        #[prost(message, optional, tag = "11")]
        pub period_type: Option<ValueType>,
        #[prost(int64, tag = "12")]
        pub period: i64,
        #[prost(int64, repeated, tag = "13")]
        pub comment: Vec<i64>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub(super) struct ValueType {
        #[prost(int64, tag = "1")]
        pub kind: i64,
        #[prost(int64, tag = "2")]
        pub unit: i64,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub(super) struct Sample {
        #[prost(uint64, repeated, tag = "1")]
        pub location_id: Vec<u64>,
        #[prost(int64, repeated, tag = "2")]
        pub value: Vec<i64>,
        #[prost(message, repeated, tag = "3")]
        pub label: Vec<Label>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub(super) struct Label {
        #[prost(int64, tag = "1")]
        pub key: i64,
        #[prost(int64, tag = "2")]
        pub str: i64,
    }

    #[expect(
        clippy::struct_excessive_bools,
        reason = "the message has each of them as a field"
    )]
    #[derive(Clone, PartialEq, prost::Message)]
    pub(super) struct Mapping {
        #[prost(uint64, tag = "1")]
        pub id: u64,
        #[prost(uint64, tag = "2")]
        pub memory_start: u64,
        #[prost(uint64, tag = "3")]
        pub memory_limit: u64,
        #[prost(uint64, tag = "4")]
        pub file_offset: u64,
        #[prost(int64, tag = "5")]
        pub filename: i64,
        #[prost(int64, tag = "6")]
        pub build_id: i64,
        #[prost(bool, tag = "7")]
        pub has_functions: bool,
        #[prost(bool, tag = "8")]
        pub has_filenames: bool,
        #[prost(bool, tag = "9")]
        pub has_line_numbers: bool,
        #[prost(bool, tag = "10")]
        pub has_inline_frames: bool,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub(super) struct Location {
        #[prost(uint64, tag = "1")]
        pub id: u64,
        #[prost(uint64, tag = "2")]
        pub mapping_id: u64,
        #[prost(uint64, tag = "3")]
        pub address: u64,
        #[prost(message, repeated, tag = "4")]
        pub line: Vec<Line>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub(super) struct Line {
        #[prost(uint64, tag = "1")]
        pub function_id: u64,
        #[prost(int64, tag = "2")]
        pub line: i64,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub(super) struct Function {
        #[prost(uint64, tag = "1")]
        pub id: u64,
        #[prost(int64, tag = "2")]
        pub name: i64,
        #[prost(int64, tag = "3")]
        pub system_name: i64,
        #[prost(int64, tag = "4")]
        pub filename: i64,
    }
}
