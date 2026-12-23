//! Reads the records the kernel writes to a perf ring.

#![expect(
    clippy::host_endian_bytes,
    reason = "the kernel writes a ring in the machine's own byte order"
)]

/// 1 record, with when it was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Record<'a> {
    pub time: u64,
    pub event: Event<'a>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Event<'a> {
    /// A process runs a new program.
    Exec {
        pid: u32,
        name: &'a [u8],
    },
    /// A process maps code.
    Map(MapEvent<'a>),
    /// A process starts another, or a thread of its own when `pid` is `parent`.
    Fork {
        pid: u32,
        parent: u32,
    },
    /// A thread of a process ends.
    Exit {
        pid: u32,
    },
    Sample(Sample<'a>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MapEvent<'a> {
    pub pid: u32,
    pub start: u64,
    pub end: u64,
    pub offset: u64,
    pub file: FileId<'a>,
    pub path: &'a [u8],
}

/// What tells a mapped file apart from another at the same path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FileId<'a> {
    BuildId(&'a [u8]),
    Inode { major: u32, minor: u32, inode: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sample<'a> {
    pub pid: u32,
    /// The call chain, the leaf first, with the kernel's markers of where each part starts.
    pub chain: Words<'a>,
    /// What the user's registers held, if the task has a user part.
    pub registers: Option<Registers>,
    /// The bytes above the user's stack pointer.
    pub stack: Words<'a>,
}

/// The 3 registers of a sample, in the order of their numbers, which is the kernel's.
#[cfg(target_arch = "x86_64")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Registers {
    pub frame: u64,
    pub stack: u64,
    pub instruction: u64,
}

/// The 3 registers of a sample, in the order of their numbers, which is the kernel's.
#[cfg(target_arch = "aarch64")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Registers {
    pub link: u64,
    pub stack: u64,
    pub instruction: u64,
}

/// How many frames of a stack the kernel follows: the most it does without another setting.
pub(super) const MAX_STACK: u16 = 127;

/// The mask of [`Registers`]: `PERF_REG_X86_BP`, `PERF_REG_X86_SP`, and `PERF_REG_X86_IP`.
#[cfg(target_arch = "x86_64")]
pub(super) const REGISTERS: u64 = (1 << 6) | (1 << 7) | (1 << 8);
/// The mask of [`Registers`]: `PERF_REG_ARM64_LR`, `PERF_REG_ARM64_SP`, and `PERF_REG_ARM64_PC`.
#[cfg(target_arch = "aarch64")]
pub(super) const REGISTERS: u64 = (1 << 30) | (1 << 31) | (1 << 32);

impl Registers {
    fn new([first, stack, instruction]: [u64; 3]) -> Self {
        Self {
            #[cfg(target_arch = "x86_64")]
            frame: first,
            #[cfg(target_arch = "aarch64")]
            link: first,
            stack,
            instruction,
        }
    }
}

/// Whole words of a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Words<'a>(&'a [u8]);

impl<'a> Words<'a> {
    pub(super) fn iter(self) -> impl Iterator<Item = u64> + use<'a> {
        let (words, _rest) = self.0.as_chunks::<8>();
        words.iter().map(|word| u64::from_ne_bytes(*word))
    }
}

const RECORD_COMM: u32 = 3;
const RECORD_EXIT: u32 = 4;
const RECORD_FORK: u32 = 7;
const RECORD_SAMPLE: u32 = 9;
const RECORD_MMAP2: u32 = 10;

const MISC_COMM_EXEC: u16 = 1 << 13;
const MISC_MMAP_BUILD_ID: u16 = 1 << 14;

const HEADER_LEN: usize = 8;

/// The length of the record that starts `bytes`, if the whole record is there.
pub(super) fn length(bytes: &[u8]) -> Option<usize> {
    let [_, _, _, _, _, _, low, high] = *bytes.first_chunk::<HEADER_LEN>()?;
    let length = usize::from(u16::from_ne_bytes([low, high]));
    (length >= HEADER_LEN && length <= bytes.len()).then_some(length)
}

/// Reads 1 whole record, or nothing for a kind that the sampler has no use for.
pub(super) fn read(record: &[u8]) -> Option<Record<'_>> {
    let mut body = Reader(record);
    let kind = body.u32()?;
    let [low, high, _, _] = body.array()?;
    let misc = u16::from_ne_bytes([low, high]);
    if kind == RECORD_SAMPLE {
        return read_sample(body);
    }
    // Every other kind ends with the pid, the tid, and the time of who wrote it.
    let (rest, tail) = body.0.split_last_chunk::<16>()?;
    let [_ids, time] = tail.as_chunks::<8>().0 else {
        return None;
    };
    let time = u64::from_ne_bytes(*time);
    let mut body = Reader(rest);
    let event = match kind {
        RECORD_COMM if misc & MISC_COMM_EXEC != 0 => {
            let pid = body.u32()?;
            let _tid = body.u32()?;
            Event::Exec {
                pid,
                name: until_nul(body.0),
            }
        },
        RECORD_FORK => Event::Fork {
            pid: body.u32()?,
            parent: body.u32()?,
        },
        RECORD_EXIT => Event::Exit { pid: body.u32()? },
        RECORD_MMAP2 => Event::Map(read_map(body, misc & MISC_MMAP_BUILD_ID != 0)?),
        _ => return None,
    };
    Some(Record { time, event })
}

fn read_map(mut body: Reader<'_>, has_build_id: bool) -> Option<MapEvent<'_>> {
    let pid = body.u32()?;
    let _tid = body.u32()?;
    let start = body.u64()?;
    let length = body.u64()?;
    let offset = body.u64()?;
    let id = body.take(24)?;
    let _protection = body.u32()?;
    let _flags = body.u32()?;
    let file = if has_build_id {
        let (size, id) = id.split_first()?;
        let id = id.get(3..)?;
        FileId::BuildId(id.get(..usize::from(*size)).unwrap_or(id))
    } else {
        let mut id = Reader(id);
        FileId::Inode {
            major: id.u32()?,
            minor: id.u32()?,
            inode: id.u64()?,
        }
    };
    Some(MapEvent {
        pid,
        start,
        end: start.checked_add(length)?,
        offset,
        file,
        path: until_nul(body.0),
    })
}

fn read_sample(mut body: Reader<'_>) -> Option<Record<'_>> {
    let pid = body.u32()?;
    let _tid = body.u32()?;
    let time = body.u64()?;
    let depth = usize::try_from(body.u64()?).ok()?;
    let chain = Words(body.take(depth.checked_mul(8)?)?);
    let registers = if body.u64()? == 0 {
        None
    } else {
        Some(Registers::new([body.u64()?, body.u64()?, body.u64()?]))
    };
    let size = usize::try_from(body.u64()?).ok()?;
    let stack = body.take(size)?;
    // How much of the bytes above is the stack's: fewer near the end of it.
    let filled = if size == 0 {
        0
    } else {
        usize::try_from(body.u64()?).ok()?
    };
    Some(Record {
        time,
        event: Event::Sample(Sample {
            pid,
            chain,
            registers,
            stack: Words(stack.get(..filled).unwrap_or(stack)),
        }),
    })
}

fn until_nul(bytes: &[u8]) -> &[u8] {
    bytes.split(|byte| *byte == 0).next().unwrap_or_default()
}

/// Takes fields off the front of a record.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (taken, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*taken)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_ne_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_ne_bytes)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use hegel::{TestCase, generators as gs};

    use super::*;

    /// Writes records as the kernel lays them out.
    #[derive(Default)]
    pub(in super::super) struct Ring(pub Vec<u8>);

    impl Ring {
        fn record(&mut self, kind: u32, misc: u16, body: &[u8]) {
            let length = u16::try_from(HEADER_LEN + body.len()).unwrap();
            self.0.extend_from_slice(&kind.to_ne_bytes());
            self.0.extend_from_slice(&misc.to_ne_bytes());
            self.0.extend_from_slice(&length.to_ne_bytes());
            self.0.extend_from_slice(body);
        }

        /// A record other than a sample, which ends with who wrote it and when.
        fn event(&mut self, kind: u32, misc: u16, time: u64, body: &[&[u8]]) {
            let tail = [0u64.to_ne_bytes(), time.to_ne_bytes()].concat();
            self.record(kind, misc, &[body.concat(), tail].concat());
        }

        pub(in super::super) fn exec(&mut self, time: u64, pid: u32, name: &str) {
            let ids = [pid.to_ne_bytes(), pid.to_ne_bytes()].concat();
            self.event(RECORD_COMM, MISC_COMM_EXEC, time, &[&ids, &padded(name)]);
        }

        /// A thread's new name, which is no new program.
        pub(in super::super) fn rename(&mut self, time: u64, pid: u32, name: &str) {
            let ids = [pid.to_ne_bytes(), pid.to_ne_bytes()].concat();
            self.event(RECORD_COMM, 0, time, &[&ids, &padded(name)]);
        }

        pub(in super::super) fn fork(&mut self, time: u64, pid: u32, parent: u32) {
            let ids = [pid, parent, pid, parent].map(u32::to_ne_bytes).concat();
            self.event(RECORD_FORK, 0, time, &[&ids, &time.to_ne_bytes()]);
        }

        pub(in super::super) fn exit(&mut self, time: u64, pid: u32) {
            let ids = [pid, 1, pid, 1].map(u32::to_ne_bytes).concat();
            self.event(RECORD_EXIT, 0, time, &[&ids, &time.to_ne_bytes()]);
        }

        pub(in super::super) fn map(&mut self, time: u64, map: &MapEvent<'_>) {
            let MapEvent {
                pid,
                start,
                end,
                offset,
                file,
                path,
            } = map;
            let (misc, id) = match file {
                FileId::BuildId(id) => {
                    let mut field = vec![u8::try_from(id.len()).unwrap(), 0, 0, 0];
                    field.extend_from_slice(id);
                    field.resize(24, 0);
                    (MISC_MMAP_BUILD_ID, field)
                },
                FileId::Inode {
                    major,
                    minor,
                    inode,
                } => {
                    let mut field = [major.to_ne_bytes(), minor.to_ne_bytes()].concat();
                    field.extend_from_slice(&inode.to_ne_bytes());
                    field.resize(24, 0);
                    (0, field)
                },
            };
            let ids = [pid.to_ne_bytes(), pid.to_ne_bytes()].concat();
            let range = [*start, end - start, *offset]
                .map(u64::to_ne_bytes)
                .concat();
            let path = padded(std::str::from_utf8(path).unwrap());
            self.event(
                RECORD_MMAP2,
                misc,
                time,
                &[&ids, &range, &id, &[0; 8], &path],
            );
        }

        pub(in super::super) fn sample(
            &mut self,
            time: u64,
            pid: u32,
            chain: &[u64],
            registers: Option<[u64; 3]>,
            stack: &[u64],
        ) {
            let mut body = [pid.to_ne_bytes(), pid.to_ne_bytes()].concat();
            let mut word = |word: u64| body.extend_from_slice(&word.to_ne_bytes());
            word(time);
            word(chain.len() as u64);
            chain.iter().copied().for_each(&mut word);
            word(registers.map_or(0, |_registers| 2));
            registers.into_iter().flatten().for_each(&mut word);
            word(stack.len() as u64 * 8);
            stack.iter().copied().for_each(&mut word);
            if !stack.is_empty() {
                word(stack.len() as u64 * 8);
            }
            self.record(RECORD_SAMPLE, 0, &body);
        }
    }

    /// A name as the kernel pads it: at least 1 zero, up to a whole word.
    fn padded(name: &str) -> Vec<u8> {
        let mut name = name.as_bytes().to_vec();
        name.resize((name.len() + 1).next_multiple_of(8), 0);
        name
    }

    fn all(mut ring: &[u8]) -> Vec<Record<'_>> {
        let mut records = Vec::new();
        while let Some(length) = length(ring) {
            let (record, rest) = ring.split_at(length);
            records.extend(read(record));
            ring = rest;
        }
        records
    }

    // Kills a field read from the wrong place in any kind of record, a rename taken for a new program,
    // and a time taken from a record's body.
    #[test]
    fn each_record_reads_back_as_the_kernel_lays_it_out() {
        let by_id = MapEvent {
            pid: 7,
            start: 4096,
            end: 12_288,
            offset: 512,
            file: FileId::BuildId(&[0xab, 0xcd, 0xef]),
            path: b"/bin/bench",
        };
        let by_inode = MapEvent {
            file: FileId::Inode {
                major: 8,
                minor: 1,
                inode: 99,
            },
            path: b"/lib/libc.so",
            ..by_id.clone()
        };
        let mut ring = Ring::default();
        ring.fork(1, 7, 1);
        ring.exec(2, 7, "bench");
        ring.rename(3, 7, "worker");
        ring.map(4, &by_id);
        ring.map(5, &by_inode);
        ring.sample(6, 7, &[11, 12, 13], Some([21, 22, 23]), &[31, 32]);
        ring.sample(7, 8, &[14], None, &[]);
        ring.exit(8, 7);

        let mut records = all(&ring.0);

        let samples: Vec<_> = records
            .extract_if(.., |record| matches!(record.event, Event::Sample(_)))
            .collect();
        let expected = [
            (1, Event::Fork { pid: 7, parent: 1 }),
            (
                2,
                Event::Exec {
                    pid: 7,
                    name: b"bench",
                },
            ),
            (4, Event::Map(by_id)),
            (5, Event::Map(by_inode)),
            (8, Event::Exit { pid: 7 }),
        ];
        assert_eq!(
            records,
            expected.map(|(time, event)| Record { time, event })
        );
        let read: Vec<_> = samples
            .iter()
            .map(|record| {
                let Event::Sample(sample) = &record.event else {
                    panic!("a sample");
                };
                (
                    record.time,
                    sample.pid,
                    sample.chain.iter().collect::<Vec<_>>(),
                    sample.registers,
                    sample.stack.iter().collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                (
                    6,
                    7,
                    vec![11, 12, 13],
                    Some(Registers::new([21, 22, 23])),
                    vec![31, 32]
                ),
                (7, 8, vec![14], None, vec![]),
            ]
        );
    }

    // Kills a read that panics or never ends on bytes that are not whole records.
    #[hegel::test]
    fn property_any_bytes_read_to_the_end(tc: TestCase) {
        let mut ring = Ring::default();
        for _ in 0..tc.draw(gs::integers::<u8>().max_value(6)) {
            let body = tc.draw(gs::binary().max_size(96));
            let misc = tc.draw(gs::integers::<u16>());
            ring.record(tc.draw(gs::integers::<u32>().max_value(16)), misc, &body);
        }
        ring.0.extend(tc.draw(gs::binary().max_size(24)));

        let whole: usize =
            std::iter::successors(Some(0), |at| Some(at + length(ring.0.get(*at..)?)?))
                .last()
                .unwrap();

        assert!(whole <= ring.0.len());
        for record in all(&ring.0) {
            if let Event::Sample(sample) = record.event {
                assert!(sample.chain.iter().count() * 8 <= ring.0.len());
            }
        }
    }
}
