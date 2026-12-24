//! The 2 drives that only a profile VM uses in a way of its own.
//!
//! The guest leaves its profile on the artifacts drive, as entries of [`PATH`] in that drive's
//! format. Init adds each profile it has, the newest last, so a VM that ends early still leaves the
//! one before. The host never parses what is inside.
//!
//! The helper that names the profile's addresses is on a read-only drive of its own:
//!
//! ```text
//! [4 KiB header at offset 0]
//!   [8 bytes magic "BNCHPRF1"]
//!   [u64 the program's length, little-endian]
//!   [zero bytes to 4 KiB]
//! [the helper's program, from offset 4 KiB]
//! ```

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};

use camino::Utf8Path;

use crate::artifacts::{
    self, Entry, HEADER_LEN, KIND_FILE, KIND_MISSING, MAX_REASON_LENGTH, Region,
};

/// The path of every entry.
pub const PATH: &str = "profile.pprof";

/// The largest profile a guest may leave, compressed.
pub const MAX_LENGTH: u64 = 10 * 1024 * 1024;

/// More than init ever adds: 1 profile from itself, 3 from the helper, and why there is none.
const MAX_ENTRIES: u32 = 8;

const PROGRAM_MAGIC: [u8; 8] = *b"BNCHPRF1";

/// The largest helper that init reads.
const MAX_PROGRAM_LENGTH: u64 = 64 * 1024 * 1024;

/// The size of a drive with room for every entry.
pub fn drive_size() -> Option<u64> {
    let entry = artifacts::head_len(Utf8Path::new(PATH)).checked_add(MAX_LENGTH)?;
    artifacts::drive_size(entry.checked_mul(MAX_ENTRIES.into())?)
}

/// The entries a guest adds to the artifacts drive of a profile VM.
#[derive(Debug)]
pub struct Writer {
    drive: File,
    count: u32,
    end: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("a profile of {0} bytes is over {MAX_LENGTH}")]
    TooLarge(u64),
    #[error("the drive already holds {MAX_ENTRIES} profiles")]
    TooMany,
    #[error("failed to write the profile: {0}")]
    Io(#[from] std::io::Error),
}

impl Writer {
    pub fn new(drive: File) -> Self {
        Self {
            drive,
            count: 0,
            end: HEADER_LEN,
        }
    }

    /// Adds a profile, or why there is none, and flushes it before the header that names it.
    pub fn add(&mut self, profile: Result<&[u8], &str>) -> Result<(), WriteError> {
        let (kind, bytes) = match profile {
            Ok(profile) => (KIND_FILE, profile),
            Err(reason) => (
                KIND_MISSING,
                artifacts::truncate(reason, MAX_REASON_LENGTH).as_bytes(),
            ),
        };
        let length = bytes.len() as u64;
        if length > MAX_LENGTH {
            return Err(WriteError::TooLarge(length));
        }
        if self.count >= MAX_ENTRIES {
            return Err(WriteError::TooMany);
        }
        let head = artifacts::encode_head(Utf8Path::new(PATH), kind, length);
        self.drive.seek(SeekFrom::Start(self.end))?;
        self.drive.write_all(&head)?;
        self.drive.write_all(bytes)?;
        self.drive.sync_all()?;
        self.count += 1;
        self.end = self.end.saturating_add(head.len() as u64 + length);
        self.drive.seek(SeekFrom::Start(0))?;
        self.drive
            .write_all(&artifacts::encode_header(self.count, self.end))?;
        self.drive.sync_all()?;
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("{0}")]
    Entries(#[from] artifacts::ReadError),
    #[error("the guest's profile is {0} bytes, over {MAX_LENGTH}")]
    TooLarge(u64),
}

/// The newest profile on the drive, or why the guest left none. `Ok(None)` is a drive that holds
/// neither.
pub fn read(drive: &File) -> Result<Option<Result<Region, String>>, ReadError> {
    let entries = artifacts::read(drive, MAX_ENTRIES)?.unwrap_or_default();
    let mut newest = None;
    for Entry { contents, .. } in entries {
        if contents.is_ok() || !matches!(newest, Some(Ok(_))) {
            newest = Some(contents);
        }
    }
    if let Some(Ok(Region { len, .. })) = newest
        && len > MAX_LENGTH
    {
        return Err(ReadError::TooLarge(len));
    }
    Ok(newest)
}

/// How many bytes the length before a profile takes on the helper's stdout.
const LENGTH_LEN: usize = 8;

/// `profile` as the helper writes it to its stdout, where init tells whole profiles apart.
#[expect(
    clippy::little_endian_bytes,
    reason = "the helper's output is little-endian, like the drives"
)]
pub fn frame(profile: &[u8]) -> Vec<u8> {
    [&(profile.len() as u64).to_le_bytes(), profile].concat()
}

/// Takes the first whole profile off what init has `received` from the helper.
#[expect(
    clippy::little_endian_bytes,
    reason = "the helper's output is little-endian, like the drives"
)]
pub fn take_frame(received: &mut Vec<u8>) -> Result<Option<Vec<u8>>, WriteError> {
    let Some(length) = received.first_chunk::<LENGTH_LEN>() else {
        return Ok(None);
    };
    let length = u64::from_le_bytes(*length);
    if length > MAX_LENGTH {
        return Err(WriteError::TooLarge(length));
    }
    let end = LENGTH_LEN.saturating_add(usize::try_from(length).unwrap_or(usize::MAX));
    if received.len() < end {
        return Ok(None);
    }
    Ok(Some(received.drain(..end).skip(LENGTH_LEN).collect()))
}

/// Writes the helper's `program` to its new and empty drive.
#[expect(
    clippy::little_endian_bytes,
    reason = "the drive is little-endian, like the output file protocol"
)]
pub fn write_program(drive: &mut File, program: &[u8]) -> std::io::Result<()> {
    let length = program.len() as u64;
    let size = HEADER_LEN
        .checked_add(length)
        .and_then(|size| size.checked_next_multiple_of(HEADER_LEN))
        .ok_or(std::io::ErrorKind::FileTooLarge)?;
    drive.set_len(size)?;
    drive.write_all(&PROGRAM_MAGIC)?;
    drive.write_all(&length.to_le_bytes())?;
    drive.seek(SeekFrom::Start(HEADER_LEN))?;
    drive.write_all(program)
}

/// Reads the helper's program back from its drive.
#[expect(
    clippy::little_endian_bytes,
    reason = "the drive is little-endian, like the output file protocol"
)]
pub fn read_program(drive: &mut File) -> std::io::Result<Vec<u8>> {
    let mut magic = [0; 8];
    let mut length = [0; 8];
    drive.seek(SeekFrom::Start(0))?;
    drive.read_exact(&mut magic)?;
    drive.read_exact(&mut length)?;
    let length = u64::from_le_bytes(length);
    if magic != PROGRAM_MAGIC || length > MAX_PROGRAM_LENGTH {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the drive holds no helper",
        ));
    }
    let mut program = vec![0; usize::try_from(length).unwrap_or_default()];
    drive.seek(SeekFrom::Start(HEADER_LEN))?;
    drive.read_exact(&mut program)?;
    Ok(program)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::FileExt as _;

    use hegel::generators as gs;

    use super::*;

    fn drive() -> File {
        let drive = tempfile::tempfile().unwrap();
        drive.set_len(drive_size().unwrap()).unwrap();
        drive
    }

    fn newest(drive: &File) -> Option<Result<Vec<u8>, String>> {
        read(drive).unwrap().map(|newest| {
            newest.map(|Region { offset, len }| {
                let mut bytes = vec![0; usize::try_from(len).unwrap()];
                drive.read_exact_at(&mut bytes, offset).unwrap();
                bytes
            })
        })
    }

    // Kills a read that keeps the oldest profile, one that lets a later reason hide a profile, and a
    // reason that is lost.
    #[test]
    fn the_newest_profile_reads_back_and_a_reason_only_without_one() {
        let drive = drive();
        let mut writer = Writer::new(drive.try_clone().unwrap());

        assert_eq!(newest(&drive), None);
        writer.add(Err("no clock")).unwrap();
        assert_eq!(newest(&drive), Some(Err("no clock".to_owned())));
        writer.add(Ok(b"addresses")).unwrap();
        assert_eq!(newest(&drive), Some(Ok(b"addresses".to_vec())));
        writer.add(Ok(b"names")).unwrap();
        writer.add(Err("out of time")).unwrap();
        assert_eq!(newest(&drive), Some(Ok(b"names".to_vec())));
    }

    // Kills a drive too small for what init may add, a cap that only 1 side holds, and a guest that
    // fills the drive without a limit.
    #[test]
    fn the_drive_has_room_for_every_profile_and_no_larger_one() {
        let drive = drive();
        let mut writer = Writer::new(drive.try_clone().unwrap());
        let largest = vec![7; usize::try_from(MAX_LENGTH).unwrap()];
        let size = drive.metadata().unwrap().len();

        let over = [largest.as_slice(), &[7]].concat();
        assert!(matches!(
            writer.add(Ok(&over)),
            Err(WriteError::TooLarge(_))
        ));
        for _ in 0..MAX_ENTRIES {
            writer.add(Ok(&largest)).unwrap();
        }
        assert!(matches!(writer.add(Ok(b"")), Err(WriteError::TooMany)));

        assert_eq!(drive.metadata().unwrap().len(), size, "the drive grew");
        assert!(newest(&drive).unwrap().unwrap() == largest);

        let head = artifacts::encode_head(Utf8Path::new(PATH), KIND_FILE, MAX_LENGTH + 1);
        drive.write_all_at(&head, HEADER_LEN).unwrap();
        let header = artifacts::encode_header(1, size);
        drive.write_all_at(&header, 0).unwrap();
        assert!(matches!(read(&drive), Err(ReadError::TooLarge(_))));
    }

    #[test]
    fn the_helper_reads_back_from_its_drive_and_an_empty_drive_holds_none() {
        let mut drive = tempfile::tempfile().unwrap();
        let program: Vec<u8> = (0..=u8::MAX).cycle().take(10_000).collect();

        write_program(&mut drive, &program).unwrap();

        assert!(read_program(&mut drive).unwrap() == program);
        assert_eq!(drive.metadata().unwrap().len() % 512, 0, "a block device");
        let mut empty = tempfile::tempfile().unwrap();
        empty.set_len(8192).unwrap();
        read_program(&mut empty).unwrap_err();
    }

    // Kills a profile taken before all of it is there, 1 that takes bytes of the next, and a length
    // that init would wait on for good.
    #[test]
    fn whole_profiles_come_off_the_helpers_output_one_by_one() {
        let output = [frame(b"first"), frame(b""), frame(b"third")].concat();
        let mut received = Vec::new();
        let mut taken = Vec::new();

        for byte in output {
            received.push(byte);
            taken.extend(take_frame(&mut received).unwrap());
        }

        assert_eq!(taken, [b"first".to_vec(), b"".to_vec(), b"third".to_vec()]);
        assert_eq!(received, b"", "bytes are left");
        let mut endless = vec![0xff; LENGTH_LEN];
        take_frame(&mut endless).unwrap_err();
    }

    // Kills a read that panics, or that names bytes past the drive or the cap, on a drive the guest
    // wrote as it liked.
    #[hegel::test]
    fn property_a_changed_drive_never_names_bytes_it_does_not_have(tc: hegel::TestCase) {
        let small = tempfile::tempfile().unwrap();
        small.set_len(16 * 1024).unwrap();
        let mut writer = Writer::new(small.try_clone().unwrap());
        for profile in tc.draw(gs::vecs(gs::binary().max_size(64)).max_size(4)) {
            writer.add(Ok(&profile)).unwrap();
        }
        for _ in 0..tc.draw(gs::integers::<u8>().max_value(6)) {
            let at = if tc.draw(gs::booleans()) {
                tc.draw(gs::integers::<u64>().max_value(24))
            } else {
                HEADER_LEN + tc.draw(gs::integers::<u64>().max_value(400))
            };
            small
                .write_all_at(&[tc.draw(gs::integers::<u8>())], at)
                .unwrap();
        }

        if let Ok(Some(Ok(Region { offset, len }))) = read(&small) {
            assert!(len <= MAX_LENGTH);
            assert!(offset + len <= small.metadata().unwrap().len());
        }
    }
}
