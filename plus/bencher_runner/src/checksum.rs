//! The SHA-256 of a file, and of the runner's own binary.

use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ChecksumError {
    #[error("Failed to determine current binary path: {0}")]
    CurrentExe(std::io::Error),

    #[error("Failed to read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("Failed to parse computed checksum: {0}")]
    Parse(bencher_valid::ValidError),
}

/// Compute the SHA-256 checksum of the currently running binary.
///
/// Reported to the server so canary channel runners converge on the published
/// build by content rather than by version number, and part of what a counter
/// baseline is cached under.
pub(crate) fn self_checksum() -> Result<bencher_valid::Sha256, ChecksumError> {
    let current_exe = std::env::current_exe().map_err(ChecksumError::CurrentExe)?;
    file_checksum(&current_exe)
}

/// Compute the SHA-256 checksum of a file by streaming its contents.
pub(crate) fn file_checksum(path: &Path) -> Result<bencher_valid::Sha256, ChecksumError> {
    use sha2::Digest as _;
    use std::io::Read as _;

    let failed = |source| ChecksumError::Read {
        path: path.to_owned(),
        source,
    };
    let mut file = std::fs::File::open(path).map_err(failed)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf).map_err(failed)?;
        if n == 0 {
            break;
        }
        let chunk = buf.get(..n).ok_or_else(|| {
            failed(std::io::Error::other(
                "read returned byte count exceeding buffer",
            ))
        })?;
        hasher.update(chunk);
    }
    hex::encode(hasher.finalize())
        .parse()
        .map_err(ChecksumError::Parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_checksum_known_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checksum-test");
        std::fs::write(&path, b"hello world").unwrap();

        let checksum = file_checksum(&path).unwrap();
        // Precomputed: sha256("hello world")
        let expected: bencher_valid::Sha256 =
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
                .parse()
                .unwrap();
        assert_eq!(checksum, expected);
    }

    #[test]
    fn self_checksum_matches_current_exe() {
        let current_exe = std::env::current_exe().unwrap();
        assert_eq!(
            self_checksum().unwrap(),
            file_checksum(&current_exe).unwrap()
        );
    }
}
