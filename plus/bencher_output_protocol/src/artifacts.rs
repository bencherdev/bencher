//! The drive a guest copies a job's declared artifacts to before it powers
//! off, which the host reads, file by file, only once the guest is gone.
//!
//! ```text
//! [4 KiB header at offset 0]
//!   [8 bytes magic "BNCHART1"]
//!   [u32 entry count, little-endian]
//!   [4 zero bytes]
//!   [u64 end of the last entry, little-endian]
//!   [zero bytes to 4 KiB]
//! [entries, one after another, from offset 4 KiB]
//!   [u32 path length, little-endian]
//!   [path, UTF-8]
//!   [u8 kind: 0 for the file, 1 for why it is missing]
//!   [u64 length, little-endian]
//!   [the file's bytes, or why it is missing in UTF-8]
//! ```
//!
//! Each declared path has one entry, in the order declared. A file is never
//! read into memory: the guest copies it to the drive, and the host reads it
//! from its region of the drive.

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};

use camino::{Utf8Path, Utf8PathBuf};

use crate::MAX_PATH_LENGTH;

const MAGIC: [u8; 8] = *b"BNCHART1";

/// Also where the first entry starts.
pub(crate) const HEADER_LEN: u64 = 4096;

/// A drive's size is a whole number of these, which a block device needs.
const BLOCK: u64 = 4096;

/// The most bytes of why a file is missing that the host reads.
pub const MAX_REASON_LENGTH: u64 = 4096;

pub(crate) const KIND_FILE: u8 = 0;
pub(crate) const KIND_MISSING: u8 = 1;

/// The size of a drive with room for files of `capacity` bytes in all.
pub fn drive_size(capacity: u64) -> Option<u64> {
    capacity
        .checked_add(HEADER_LEN)?
        .checked_next_multiple_of(BLOCK)
}

/// One declared artifact, as the guest left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: Utf8PathBuf,
    /// Where on the drive the file's bytes are, or why the guest left none.
    pub contents: Result<Region, String>,
}

/// A file's bytes on the drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub offset: u64,
    pub len: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("the drive holds {count} artifacts, more than the {max} declared")]
    TooManyEntries { count: u32, max: u32 },
    #[error("an artifact's path is {0} bytes, over {MAX_PATH_LENGTH}")]
    PathTooLong(u32),
    #[error("an artifact's path is not UTF-8")]
    InvalidUtf8Path,
    #[error("an artifact has an unknown kind ({0})")]
    UnknownKind(u8),
    #[error("why an artifact is missing is {0} bytes, over {MAX_REASON_LENGTH}")]
    ReasonTooLong(u64),
    #[error("an artifact runs past the end of the drive's entries")]
    Truncated,
    #[error("failed to read the artifacts drive: {0}")]
    Io(std::io::Error),
}

/// Copies each of `paths`, or why it cannot, to `drive`, then writes the
/// header, each flushed, so a header on the drive always has its whole
/// entries behind it.
///
/// A file that does not fit in the room left is named as missing, and the
/// next file still goes after the last one that fit.
pub fn write(drive: &mut File, paths: &[Utf8PathBuf]) -> std::io::Result<()> {
    let capacity = drive.seek(SeekFrom::End(0))?;
    let mut end = HEADER_LEN;
    let mut count: u32 = 0;
    for path in paths {
        let Some(next) = write_entry(drive, path, end, capacity)? else {
            break;
        };
        end = next;
        count = count.saturating_add(1);
    }
    drive.sync_all()?;
    drive.seek(SeekFrom::Start(0))?;
    drive.write_all(&encode_header(count, end))?;
    drive.sync_all()
}

/// Writes the entry of `path` at `start`, and returns where the next one
/// starts, or `None` once not even why it is missing fits.
fn write_entry(
    drive: &mut File,
    path: &Utf8Path,
    start: u64,
    capacity: u64,
) -> std::io::Result<Option<u64>> {
    let head = head_len(path);
    let body = start.saturating_add(head);
    match copy_file(drive, path, body, capacity) {
        Ok(len) => {
            drive.seek(SeekFrom::Start(start))?;
            drive.write_all(&encode_head(path, KIND_FILE, len))?;
            Ok(Some(body.saturating_add(len)))
        },
        Err(reason) => {
            let room = capacity.saturating_sub(body);
            if room == 0 {
                return Ok(None);
            }
            let reason = truncate(&reason, room.min(MAX_REASON_LENGTH));
            let len = reason.len() as u64;
            drive.seek(SeekFrom::Start(start))?;
            drive.write_all(&encode_head(path, KIND_MISSING, len))?;
            drive.write_all(reason.as_bytes())?;
            Ok(Some(body.saturating_add(len)))
        },
    }
}

/// Copies the file at `path` to `drive` at `offset`, within `capacity`, and
/// returns how many bytes it copied, or why it could not.
fn copy_file(drive: &mut File, path: &Utf8Path, offset: u64, capacity: u64) -> Result<u64, String> {
    let room = capacity.saturating_sub(offset);
    let mut file = File::open(path).map_err(|e| format!("Failed to open the file: {e}"))?;
    let too_large = || {
        format!(
            "The file is larger than the {room} bytes left on the artifacts drive, which is as large as the guest's disk"
        )
    };
    let size = file
        .metadata()
        .map_err(|e| format!("Failed to read the file's size: {e}"))?
        .len();
    if size > room {
        return Err(too_large());
    }
    drive
        .seek(SeekFrom::Start(offset))
        .map_err(|e| format!("Failed to write the artifacts drive: {e}"))?;
    let copied = std::io::copy(&mut (&mut file).take(room), drive)
        .map_err(|e| format!("Failed to copy the file: {e}"))?;
    // A file that grew past the room since its size was read.
    if copied == room && file.read(&mut [0]).is_ok_and(|read| read > 0) {
        return Err(too_large());
    }
    Ok(copied)
}

pub(crate) fn head_len(path: &Utf8Path) -> u64 {
    4 + path.as_str().len() as u64 + 1 + 8
}

#[expect(
    clippy::little_endian_bytes,
    reason = "the drive is little-endian, like the output file protocol"
)]
pub(crate) fn encode_head(path: &Utf8Path, kind: u8, len: u64) -> Vec<u8> {
    let path = path.as_str().as_bytes();
    let path_len = u32::try_from(path.len()).unwrap_or(u32::MAX);
    let mut head = Vec::with_capacity(path.len() + 13);
    head.extend_from_slice(&path_len.to_le_bytes());
    head.extend_from_slice(path);
    head.push(kind);
    head.extend_from_slice(&len.to_le_bytes());
    head
}

#[expect(
    clippy::little_endian_bytes,
    reason = "the drive is little-endian, like the output file protocol"
)]
pub(crate) fn encode_header(count: u32, end: u64) -> [u8; 4096] {
    let fields: [&[u8]; 4] = [&MAGIC, &count.to_le_bytes(), &[0; 4], &end.to_le_bytes()];
    let mut bytes = [0u8; 4096];
    for (byte, value) in bytes.iter_mut().zip(fields.into_iter().flatten()) {
        *byte = *value;
    }
    bytes
}

/// At most `max` bytes of `reason`, cut on a character boundary.
pub(crate) fn truncate(reason: &str, max: u64) -> &str {
    let max = usize::try_from(max).unwrap_or(usize::MAX);
    reason
        .get(..reason.floor_char_boundary(max))
        .unwrap_or_default()
}

/// The entries a guest left, at most `max_entries` of them.
///
/// `Ok(None)` is a drive with no header. Every length is checked against the
/// end of the entries, and that end against the drive, before anything is read.
#[expect(
    clippy::little_endian_bytes,
    reason = "the drive is little-endian, like the output file protocol"
)]
pub fn read(drive: &File, max_entries: u32) -> Result<Option<Vec<Entry>>, ReadError> {
    let mut drive = drive;
    let size = drive.seek(SeekFrom::End(0)).map_err(ReadError::Io)?;
    let mut header = [0u8; 24];
    if read_at(&mut drive, 0, &mut header).is_err() {
        return Ok(None);
    }
    let Some((magic, rest)) = header.split_first_chunk::<8>() else {
        return Ok(None);
    };
    if *magic != MAGIC {
        return Ok(None);
    }
    let (count, rest) = rest.split_first_chunk::<4>().ok_or(ReadError::Truncated)?;
    let (_zero, rest) = rest.split_first_chunk::<4>().ok_or(ReadError::Truncated)?;
    let (end, _rest) = rest.split_first_chunk::<8>().ok_or(ReadError::Truncated)?;
    let count = u32::from_le_bytes(*count);
    let end = u64::from_le_bytes(*end);
    if count > max_entries {
        return Err(ReadError::TooManyEntries {
            count,
            max: max_entries,
        });
    }
    if end > size || end < HEADER_LEN {
        return Err(ReadError::Truncated);
    }

    let mut entries = Vec::with_capacity(usize::try_from(count).unwrap_or_default());
    let mut offset = HEADER_LEN;
    for _ in 0..count {
        let mut path_len = [0u8; 4];
        offset = read_field(&mut drive, offset, end, &mut path_len)?;
        let path_len = u32::from_le_bytes(path_len);
        if path_len > MAX_PATH_LENGTH {
            return Err(ReadError::PathTooLong(path_len));
        }
        let mut path = vec![0u8; usize::try_from(path_len).unwrap_or_default()];
        offset = read_field(&mut drive, offset, end, &mut path)?;
        let path = String::from_utf8(path).map_err(|_e| ReadError::InvalidUtf8Path)?;
        let mut kind = [0u8; 1];
        offset = read_field(&mut drive, offset, end, &mut kind)?;
        let mut len = [0u8; 8];
        offset = read_field(&mut drive, offset, end, &mut len)?;
        let len = u64::from_le_bytes(len);
        let body_end = offset
            .checked_add(len)
            .filter(|body_end| *body_end <= end)
            .ok_or(ReadError::Truncated)?;
        let contents = match kind {
            [KIND_FILE] => Ok(Region { offset, len }),
            [KIND_MISSING] => {
                if len > MAX_REASON_LENGTH {
                    return Err(ReadError::ReasonTooLong(len));
                }
                let mut reason = vec![0u8; usize::try_from(len).unwrap_or_default()];
                read_field(&mut drive, offset, end, &mut reason)?;
                Err(String::from_utf8_lossy(&reason).into_owned())
            },
            [other] => return Err(ReadError::UnknownKind(other)),
        };
        entries.push(Entry {
            path: path.into(),
            contents,
        });
        offset = body_end;
    }
    Ok(Some(entries))
}

/// Reads `buf` at `offset`, which must end by `end`, and returns where it ends.
fn read_field(drive: &mut &File, offset: u64, end: u64, buf: &mut [u8]) -> Result<u64, ReadError> {
    let field_end = offset
        .checked_add(buf.len() as u64)
        .filter(|field_end| *field_end <= end)
        .ok_or(ReadError::Truncated)?;
    read_at(drive, offset, buf)?;
    Ok(field_end)
}

fn read_at(drive: &mut &File, offset: u64, buf: &mut [u8]) -> Result<(), ReadError> {
    drive.seek(SeekFrom::Start(offset)).map_err(ReadError::Io)?;
    drive.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            ReadError::Truncated
        } else {
            ReadError::Io(e)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drive with room for `capacity` bytes of files, as the host makes it.
    fn drive(dir: &Utf8Path, capacity: u64) -> File {
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(dir.join("artifacts.img"))
            .unwrap();
        file.set_len(drive_size(capacity).unwrap()).unwrap();
        file
    }

    fn temp_dir() -> (tempfile::TempDir, Utf8PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::try_from(dir.path().to_path_buf()).unwrap();
        (dir, path)
    }

    fn bytes_of(drive: &File, region: Region) -> Vec<u8> {
        let mut bytes = vec![0u8; usize::try_from(region.len).unwrap()];
        read_at(&mut &*drive, region.offset, &mut bytes).unwrap();
        bytes
    }

    #[test]
    fn each_file_and_each_missing_one_reads_back_in_the_order_declared() {
        // Kills a region read from the wrong offset, a missing file that ends
        // the entries, and an order other than the declared one.
        let (_dir, dir) = temp_dir();
        let a = dir.join("a.bin");
        let b = dir.join("b.hlog");
        std::fs::write(&a, b"first file").unwrap();
        std::fs::write(&b, vec![7u8; 10_000]).unwrap();
        let missing = dir.join("missing.bin");
        let mut file = drive(&dir, 1 << 20);

        write(&mut file, &[a.clone(), missing.clone(), b.clone()]).unwrap();

        let entries = read(&file, 3).unwrap().unwrap();
        let paths: Vec<&Utf8Path> = entries.iter().map(|entry| entry.path.as_path()).collect();
        assert_eq!(paths, [a.as_path(), missing.as_path(), b.as_path()]);
        assert_eq!(
            bytes_of(&file, entries[0].contents.clone().unwrap()),
            b"first file"
        );
        assert!(entries[1].contents.is_err(), "{:?}", entries[1]);
        assert_eq!(
            bytes_of(&file, entries[2].contents.clone().unwrap()),
            vec![7u8; 10_000]
        );
    }

    #[test]
    fn a_file_past_the_room_left_is_named_and_the_next_still_fits() {
        // Kills a copy that overruns the drive, and a file too large for it
        // that ends the entries or takes the room of the next.
        let (_dir, dir) = temp_dir();
        let large = dir.join("large.bin");
        let small = dir.join("small.bin");
        std::fs::write(&large, vec![1u8; 9000]).unwrap();
        std::fs::write(&small, b"small").unwrap();
        let mut file = drive(&dir, 8192);

        write(&mut file, &[large, small]).unwrap();

        let entries = read(&file, 2).unwrap().unwrap();
        let reason = entries[0].contents.clone().unwrap_err();
        assert!(reason.contains("larger than"), "{reason}");
        assert_eq!(
            bytes_of(&file, entries[1].contents.clone().unwrap()),
            b"small"
        );
    }

    #[test]
    fn a_drive_the_guest_never_wrote_has_no_entries() {
        let (_dir, dir) = temp_dir();
        let file = drive(&dir, 8192);

        assert_eq!(read(&file, 1).unwrap(), None);
    }

    #[test]
    fn a_header_whose_entries_run_past_its_end_fails_the_read() {
        // Kills a reader that trusts the guest's lengths past the end it gave.
        let (_dir, dir) = temp_dir();
        let a = dir.join("a.bin");
        std::fs::write(&a, b"0123456789").unwrap();
        let mut file = drive(&dir, 8192);
        write(&mut file, &[a]).unwrap();
        let short_end = HEADER_LEN + 4;
        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(&encode_header(1, short_end)).unwrap();

        assert!(matches!(read(&file, 1), Err(ReadError::Truncated)));
    }

    #[test]
    fn more_entries_than_declared_fail_the_read() {
        let (_dir, dir) = temp_dir();
        let a = dir.join("a.bin");
        std::fs::write(&a, b"a").unwrap();
        let mut file = drive(&dir, 8192);
        write(&mut file, &[a.clone(), a]).unwrap();

        assert!(matches!(
            read(&file, 1),
            Err(ReadError::TooManyEntries { count: 2, max: 1 })
        ));
    }

    /// The head of an entry as a guest that skipped `write`'s checks would leave it.
    #[expect(clippy::little_endian_bytes, reason = "the drive is little-endian")]
    fn raw_head(path_len: u32, path: &[u8], kind: u8, len: u64) -> Vec<u8> {
        let mut head = path_len.to_le_bytes().to_vec();
        head.extend_from_slice(path);
        head.push(kind);
        head.extend_from_slice(&len.to_le_bytes());
        head
    }

    fn put(file: &mut File, offset: u64, bytes: &[u8]) {
        file.seek(SeekFrom::Start(offset)).unwrap();
        file.write_all(bytes).unwrap();
    }

    #[test]
    fn an_end_past_the_drive_fails_the_read() {
        // Kills a reader that trusts the guest's end of the entries past the drive itself.
        let (_dir, dir) = temp_dir();
        let mut file = drive(&dir, 8192);
        put(&mut file, 0, &encode_header(1, 1 << 40));

        assert!(matches!(read(&file, 1), Err(ReadError::Truncated)));
    }

    #[test]
    fn a_path_at_its_cap_reads_back_and_one_past_it_fails_the_read() {
        // Kills a reader that allocates a path of any length the guest names,
        // and a cap one byte short.
        let (_dir, dir) = temp_dir();
        let mut file = drive(&dir, 1 << 20);
        put(&mut file, 0, &encode_header(1, HEADER_LEN + 8192));
        let longest = "a".repeat(usize::try_from(MAX_PATH_LENGTH).unwrap());
        put(
            &mut file,
            HEADER_LEN,
            &raw_head(MAX_PATH_LENGTH, longest.as_bytes(), KIND_FILE, 0),
        );
        assert_eq!(read(&file, 1).unwrap().unwrap()[0].path.as_str(), longest);

        put(
            &mut file,
            HEADER_LEN,
            &raw_head(MAX_PATH_LENGTH + 1, b"", KIND_FILE, 0),
        );

        assert!(matches!(
            read(&file, 1),
            Err(ReadError::PathTooLong(len)) if len == MAX_PATH_LENGTH + 1
        ));
    }

    #[test]
    fn a_reason_at_its_cap_reads_back_and_one_past_it_fails_the_read() {
        // Kills a reader that allocates a reason of any length the guest names,
        // and a cap one byte short.
        let (_dir, dir) = temp_dir();
        let mut file = drive(&dir, 1 << 20);
        let put_reason = |file: &mut File, reason: &str| {
            let len = reason.len() as u64;
            let mut entry = raw_head(1, b"a", KIND_MISSING, len);
            entry.extend_from_slice(reason.as_bytes());
            put(file, 0, &encode_header(1, HEADER_LEN + entry.len() as u64));
            put(file, HEADER_LEN, &entry);
        };
        let longest = "r".repeat(usize::try_from(MAX_REASON_LENGTH).unwrap());
        put_reason(&mut file, &longest);
        assert_eq!(
            read(&file, 1).unwrap().unwrap()[0].contents,
            Err(longest.clone())
        );

        let len = MAX_REASON_LENGTH + 1;
        put_reason(&mut file, &format!("{longest}r"));

        assert!(
            matches!(read(&file, 1), Err(ReadError::ReasonTooLong(too_long)) if too_long == len)
        );
    }
}
