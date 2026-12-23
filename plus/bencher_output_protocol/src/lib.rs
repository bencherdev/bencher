//! Output file wire protocol for Bencher benchmark VMs.
//!
//! This crate provides pure encode/decode logic for the length-prefixed binary
//! protocol used to transfer output files from the guest VM to the host, inside
//! the guest's [`results`] record.
//!
//! Wire format:
//! ```text
//! [u32 file_count, little-endian]
//! For each file:
//!   [u32 path_len, little-endian]
//!   [path_len bytes of UTF-8 path]
//!   [u64 content_len, little-endian]
//!   [content_len bytes of file content]
//! ```

pub mod artifacts;
pub mod kallsyms;
pub mod pprof;
pub mod profile;
pub mod results;
pub mod stacks;

use camino::{Utf8Path, Utf8PathBuf};

/// Maximum allowed path length in bytes (4 KiB).
///
/// Paths exceeding this limit are rejected during decode to prevent
/// abuse from malformed or malicious data.
pub const MAX_PATH_LENGTH: u32 = 4_096;

/// Decode error.
#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    /// Unexpected end of data while reading a field.
    #[error("unexpected end of data while reading {0}")]
    UnexpectedEof(&'static str),
    /// Invalid UTF-8 in file path.
    #[error("invalid UTF-8 in file path")]
    InvalidUtf8Path,
    /// File count exceeds the configured maximum.
    #[error("file count {0} exceeds maximum")]
    TooManyFiles(u32),
    /// Path length exceeds the maximum allowed length.
    #[error("path length {0} exceeds maximum {MAX_PATH_LENGTH}")]
    PathTooLong(u32),
    /// Content length exceeds the configured maximum.
    #[error("content length {0} exceeds maximum {1}")]
    ContentTooLarge(u64, u64),
}

/// Encode error.
#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    /// Path length exceeds the maximum allowed length.
    #[error("path length {0} exceeds maximum {MAX_PATH_LENGTH}")]
    PathTooLong(u32),
}

/// Encode file path+content pairs into the length-prefixed binary protocol.
#[expect(
    clippy::little_endian_bytes,
    reason = "wire protocol is defined as little-endian"
)]
pub fn encode(files: &[(&Utf8Path, &[u8])]) -> Result<Vec<u8>, EncodeError> {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "file count will not exceed u32"
    )]
    let file_count = files.len() as u32;
    let mut buf = Vec::new();
    buf.extend_from_slice(&file_count.to_le_bytes());

    for (path, content) in files {
        let path_bytes = path.as_str().as_bytes();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "path length will not exceed u32"
        )]
        let path_len = path_bytes.len() as u32;
        if path_len > MAX_PATH_LENGTH {
            return Err(EncodeError::PathTooLong(path_len));
        }
        buf.extend_from_slice(&path_len.to_le_bytes());
        buf.extend_from_slice(path_bytes);

        let content_len = content.len() as u64;
        buf.extend_from_slice(&content_len.to_le_bytes());
        buf.extend_from_slice(content);
    }

    Ok(buf)
}

/// Decode the binary protocol back into (path, content) pairs.
///
/// `max_file_count` limits how many files may be decoded. If the wire
/// `file_count` exceeds this limit, [`DecodeError::TooManyFiles`] is
/// returned **before** any allocation occurs.
///
/// `max_content_size` limits how large a single file's content may be.
/// If a file's `content_len` exceeds this, [`DecodeError::ContentTooLarge`]
/// is returned before reading the content.
pub fn decode(
    data: &[u8],
    max_file_count: u32,
    max_content_size: u64,
) -> Result<Vec<(Utf8PathBuf, Vec<u8>)>, DecodeError> {
    let mut cursor = 0;

    let file_count = read_u32(data, &mut cursor, "file count")?;
    if file_count > max_file_count {
        return Err(DecodeError::TooManyFiles(file_count));
    }
    let mut files = Vec::with_capacity(file_count as usize);

    for _ in 0..file_count {
        let path_len = read_u32(data, &mut cursor, "path length")?;
        if path_len > MAX_PATH_LENGTH {
            return Err(DecodeError::PathTooLong(path_len));
        }
        let path_len_usize = path_len as usize;
        if cursor + path_len_usize > data.len() {
            return Err(DecodeError::UnexpectedEof("path"));
        }
        #[expect(clippy::indexing_slicing, reason = "bounds checked above")]
        let path_slice = &data[cursor..cursor + path_len_usize];
        let path_str =
            std::str::from_utf8(path_slice).map_err(|_utf8_err| DecodeError::InvalidUtf8Path)?;
        let path = Utf8PathBuf::from(path_str);
        cursor += path_len_usize;

        let content_len_u64 = read_u64(data, &mut cursor, "content length")?;
        if content_len_u64 > max_content_size {
            return Err(DecodeError::ContentTooLarge(
                content_len_u64,
                max_content_size,
            ));
        }
        let content_len = usize::try_from(content_len_u64)
            .map_err(|_err| DecodeError::UnexpectedEof("content"))?;
        let end = cursor
            .checked_add(content_len)
            .ok_or(DecodeError::UnexpectedEof("content"))?;
        if end > data.len() {
            return Err(DecodeError::UnexpectedEof("content"));
        }
        #[expect(clippy::indexing_slicing, reason = "bounds checked above")]
        let content = data[cursor..end].to_vec();
        cursor = end;

        files.push((path, content));
    }

    Ok(files)
}

#[expect(
    clippy::little_endian_bytes,
    reason = "wire protocol is defined as little-endian"
)]
fn read_u32(data: &[u8], cursor: &mut usize, field: &'static str) -> Result<u32, DecodeError> {
    if *cursor + 4 > data.len() {
        return Err(DecodeError::UnexpectedEof(field));
    }
    #[expect(clippy::indexing_slicing, reason = "bounds checked above")]
    let slice = &data[*cursor..*cursor + 4];
    let bytes: [u8; 4] = match slice.try_into() {
        Ok(b) => b,
        Err(_) => return Err(DecodeError::UnexpectedEof(field)),
    };
    *cursor += 4;
    Ok(u32::from_le_bytes(bytes))
}

#[expect(
    clippy::little_endian_bytes,
    reason = "wire protocol is defined as little-endian"
)]
fn read_u64(data: &[u8], cursor: &mut usize, field: &'static str) -> Result<u64, DecodeError> {
    if *cursor + 8 > data.len() {
        return Err(DecodeError::UnexpectedEof(field));
    }
    #[expect(clippy::indexing_slicing, reason = "bounds checked above")]
    let slice = &data[*cursor..*cursor + 8];
    let bytes: [u8; 8] = match slice.try_into() {
        Ok(b) => b,
        Err(_) => return Err(DecodeError::UnexpectedEof(field)),
    };
    *cursor += 8;
    Ok(u64::from_le_bytes(bytes))
}

#[cfg(test)]
#[expect(
    clippy::little_endian_bytes,
    clippy::cast_possible_truncation,
    reason = "test code"
)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::*;

    const TEST_MAX_FILE_COUNT: u32 = 255;
    const TEST_MAX_CONTENT_SIZE: u64 = 25 * 1024 * 1024;

    #[hegel::test]
    #[hegel::explicit_test_case(files = vec![(String::new(), b"content".to_vec())])]
    #[hegel::explicit_test_case(files = vec![("empty.txt".to_owned(), Vec::<u8>::new())])]
    #[hegel::explicit_test_case(files = vec![
        ("dup.txt".to_owned(), b"first".to_vec()),
        ("dup.txt".to_owned(), b"second".to_vec()),
    ])]
    #[hegel::explicit_test_case(files = vec![
        ("a".repeat(MAX_PATH_LENGTH as usize), b"longest path".to_vec()),
    ])]
    #[hegel::explicit_test_case(files = vec![
        ("./foo/bar.txt".to_owned(), b"relative".to_vec()),
        ("/tmp/foo/bar.txt".to_owned(), b"absolute".to_vec()),
    ])]
    #[hegel::explicit_test_case(files = vec![("large.bin".to_owned(), vec![0xABu8; 1 << 20])])]
    fn property_decode_reads_back_every_encoded_file(tc: TestCase) {
        let files: Vec<(String, Vec<u8>)> = tc.draw(
            gs::vecs(hegel::tuples!(
                gs::text().max_size(32),
                gs::binary().max_size(64)
            ))
            .max_size(8),
        );
        let borrowed: Vec<(&Utf8Path, &[u8])> = files
            .iter()
            .map(|(path, content)| (Utf8Path::new(path), content.as_slice()))
            .collect();

        let encoded = encode(&borrowed).unwrap();
        let decoded: Vec<(String, Vec<u8>)> =
            decode(&encoded, TEST_MAX_FILE_COUNT, TEST_MAX_CONTENT_SIZE)
                .unwrap()
                .into_iter()
                .map(|(path, content)| (path.into_string(), content))
                .collect();
        assert_eq!(decoded, files);
    }

    #[test]
    fn encode_empty_slice_produces_zero_header() {
        let encoded = encode(&[]).unwrap();
        assert_eq!(encoded, 0u32.to_le_bytes());
        let decoded = decode(&encoded, TEST_MAX_FILE_COUNT, TEST_MAX_CONTENT_SIZE).unwrap();
        assert_eq!(decoded, Vec::new());
    }

    // --- Decode errors ---

    #[test]
    fn decode_names_the_field_a_truncated_message_ends_in() {
        let encoded = encode(&[(Utf8Path::new("a.txt"), &b"hello"[..])]).unwrap();
        assert_eq!(encoded.len(), 26);
        for len in 0..encoded.len() {
            let field = match len {
                0..4 => "file count",
                4..8 => "path length",
                8..13 => "path",
                13..21 => "content length",
                _ => "content",
            };
            let err =
                decode(&encoded[..len], TEST_MAX_FILE_COUNT, TEST_MAX_CONTENT_SIZE).unwrap_err();
            assert!(
                matches!(err, DecodeError::UnexpectedEof(eof) if eof == field),
                "{len} bytes: expected the end while reading {field}, got: {err}"
            );
        }
    }

    #[test]
    fn decode_error_invalid_utf8_path() {
        // file_count = 1, path_len = 3, then 3 bytes of invalid UTF-8
        let mut data = Vec::new();
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&3u32.to_le_bytes());
        data.extend_from_slice(&[0xFF, 0xFE, 0xFD]); // invalid UTF-8
        // Add content_len and content so the only error is the path
        data.extend_from_slice(&0u64.to_le_bytes());
        let err = decode(&data, TEST_MAX_FILE_COUNT, TEST_MAX_CONTENT_SIZE).unwrap_err();
        assert!(
            err.to_string().contains("invalid UTF-8"),
            "expected 'invalid UTF-8' in error, got: {err}"
        );
    }

    // --- Limits ---

    #[test]
    fn decode_error_file_count_exceeds_max() {
        // file_count = 256 with max_file_count = 255
        let mut data = Vec::new();
        data.extend_from_slice(&256u32.to_le_bytes());
        let err = decode(&data, 255, TEST_MAX_CONTENT_SIZE).unwrap_err();
        assert!(
            matches!(err, DecodeError::TooManyFiles(256)),
            "expected TooManyFiles(256), got: {err}"
        );
    }

    #[test]
    fn decode_error_path_length_exceeds_max() {
        // file_count = 1, path_len = MAX_PATH_LENGTH + 1
        let mut data = Vec::new();
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&(MAX_PATH_LENGTH + 1).to_le_bytes());
        let err = decode(&data, TEST_MAX_FILE_COUNT, TEST_MAX_CONTENT_SIZE).unwrap_err();
        assert!(
            matches!(err, DecodeError::PathTooLong(len) if len == MAX_PATH_LENGTH + 1),
            "expected PathTooLong, got: {err}"
        );
    }

    #[test]
    fn decode_default_max_file_count() {
        // Verify 255 files can be decoded with max_file_count = 255
        let files: Vec<(&Utf8Path, &[u8])> = (0..255u32)
            .map(|i| {
                // Leak the string so we get a &'static str for Utf8Path
                let s: &'static str = Box::leak(format!("f{i}").into_boxed_str());
                (Utf8Path::new(s), &b"x"[..])
            })
            .collect();
        let encoded = encode(&files).unwrap();
        let decoded = decode(&encoded, 255, TEST_MAX_CONTENT_SIZE).unwrap();
        assert_eq!(decoded.len(), 255);
    }

    // --- Wire format verification ---

    #[test]
    fn encode_wire_format_single_file() {
        let path = Utf8Path::new("a.txt");
        let content = b"hi";
        let encoded = encode(&[(path, content.as_slice())]).unwrap();

        let mut expected = Vec::new();
        expected.extend_from_slice(&1u32.to_le_bytes()); // file_count = 1
        expected.extend_from_slice(&5u32.to_le_bytes()); // path_len = 5
        expected.extend_from_slice(b"a.txt"); // path
        expected.extend_from_slice(&2u64.to_le_bytes()); // content_len = 2
        expected.extend_from_slice(b"hi"); // content

        assert_eq!(encoded, expected);
    }

    #[test]
    fn decode_hand_crafted_valid_message() {
        let mut data = Vec::new();
        data.extend_from_slice(&2u32.to_le_bytes()); // file_count = 2

        // File 1: "x" with content "AB"
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(b"x");
        data.extend_from_slice(&2u64.to_le_bytes());
        data.extend_from_slice(b"AB");

        // File 2: "yy" with content "C"
        data.extend_from_slice(&2u32.to_le_bytes());
        data.extend_from_slice(b"yy");
        data.extend_from_slice(&1u64.to_le_bytes());
        data.extend_from_slice(b"C");

        let decoded = decode(&data, TEST_MAX_FILE_COUNT, TEST_MAX_CONTENT_SIZE).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].0, "x");
        assert_eq!(decoded[0].1, b"AB");
        assert_eq!(decoded[1].0, "yy");
        assert_eq!(decoded[1].1, b"C");
    }

    #[test]
    fn decode_trailing_bytes_after_valid_data() {
        let encoded = encode(&[(Utf8Path::new("f"), &b"d"[..])]).unwrap();
        let mut with_trailing = encoded;
        with_trailing.extend_from_slice(b"garbage");
        // Trailing bytes are silently ignored
        let decoded = decode(&with_trailing, TEST_MAX_FILE_COUNT, TEST_MAX_CONTENT_SIZE).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].0, "f");
        assert_eq!(decoded[0].1, b"d");
    }

    #[test]
    fn encode_error_path_too_long() {
        let long_path = "a".repeat((MAX_PATH_LENGTH + 1) as usize);
        let path = Utf8Path::new(&long_path);
        let err = encode(&[(path, b"data")]).unwrap_err();
        assert!(
            matches!(err, EncodeError::PathTooLong(len) if len == MAX_PATH_LENGTH + 1),
            "expected PathTooLong, got: {err}"
        );
    }

    // The cap refuses the length, and without a cap the cursor plus the length overflows.
    #[test]
    fn decode_content_len_overflow() {
        let mut data = Vec::new();
        data.extend_from_slice(&1u32.to_le_bytes()); // file_count = 1
        let path = b"a.txt";
        data.extend_from_slice(&(path.len() as u32).to_le_bytes());
        data.extend_from_slice(path);
        data.extend_from_slice(&u64::MAX.to_le_bytes()); // enormous content_len
        let err = decode(&data, TEST_MAX_FILE_COUNT, TEST_MAX_CONTENT_SIZE).unwrap_err();
        assert!(
            matches!(err, DecodeError::ContentTooLarge(..)),
            "expected ContentTooLarge, got: {err}"
        );

        let err = decode(&data, TEST_MAX_FILE_COUNT, u64::MAX).unwrap_err();
        assert!(
            matches!(err, DecodeError::UnexpectedEof("content")),
            "expected UnexpectedEof, got: {err}"
        );
    }

    #[test]
    fn decode_error_content_too_large() {
        let mut data = Vec::new();
        data.extend_from_slice(&1u32.to_le_bytes());
        let path = b"big.bin";
        data.extend_from_slice(&(path.len() as u32).to_le_bytes());
        data.extend_from_slice(path);
        // Content claims to be 1 byte over the limit
        let max: u64 = 1024;
        data.extend_from_slice(&(max + 1).to_le_bytes());
        let err = decode(&data, TEST_MAX_FILE_COUNT, max).unwrap_err();
        assert!(
            matches!(err, DecodeError::ContentTooLarge(len, limit) if len == max + 1 && limit == max),
            "expected ContentTooLarge, got: {err}"
        );
    }

    #[test]
    fn decode_content_at_max_boundary() {
        // Content exactly at the max_content_size limit should succeed
        let max: u64 = 16;
        let path = Utf8Path::new("exact.bin");
        let content = vec![0xABu8; max as usize];
        let encoded = encode(&[(path, content.as_slice())]).unwrap();
        let decoded = decode(&encoded, TEST_MAX_FILE_COUNT, max).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].1.len(), max as usize);
    }
}
