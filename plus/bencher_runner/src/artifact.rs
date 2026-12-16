//! The artifacts a run leaves for the runner to upload: each declared file, as bytes of a file the
//! runner holds open, or why the run left none.

use std::fs::File;
use std::io::{Read, Seek as _, SeekFrom};
use std::sync::Arc;

use camino::Utf8PathBuf;

/// A declared artifact of one run.
#[derive(Debug)]
pub struct ArtifactFile {
    /// The path as the job declared it.
    pub path: Utf8PathBuf,
    pub contents: Result<FileRegion, String>,
}

/// Bytes of a file the runner holds open, whatever has since happened to its name, so a file in
/// a jail or a tree that is torn down stays readable until the upload is done.
#[derive(Debug, Clone)]
pub struct FileRegion {
    file: Arc<File>,
    offset: u64,
    len: u64,
}

impl FileRegion {
    pub fn new(file: Arc<File>, offset: u64, len: u64) -> Self {
        Self { file, offset, len }
    }

    /// Every byte of `file`.
    pub fn whole(file: File) -> std::io::Result<Self> {
        let len = file.metadata()?.len();
        Ok(Self::new(Arc::new(file), 0, len))
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    /// A reader of at most `max` of its bytes, from byte `start` of the region.
    pub fn reader(&self, start: u64, max: u64) -> RegionReader<'_> {
        let start = start.min(self.len);
        let end = start.saturating_add(max).min(self.len);
        RegionReader {
            file: &self.file,
            pos: self.offset.saturating_add(start),
            end: self.offset.saturating_add(end),
        }
    }
}

/// Reads part of a region, seeking before each read, so regions of one file read in turn never
/// share a position.
pub struct RegionReader<'a> {
    file: &'a File,
    pos: u64,
    end: u64,
}

impl Read for RegionReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = usize::try_from(self.end.saturating_sub(self.pos)).unwrap_or(usize::MAX);
        let Some(buf) = buf.get_mut(..left.min(buf.len())) else {
            return Ok(0);
        };
        if buf.is_empty() {
            return Ok(0);
        }
        let mut file = self.file;
        file.seek(SeekFrom::Start(self.pos))?;
        let read = file.read(buf)?;
        self.pos = self.pos.saturating_add(read as u64);
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn two_regions_of_one_file_read_their_own_bytes_in_turn() {
        // Kills a reader that reads from wherever the other region left the shared position.
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"aaaabbbb").unwrap();
        let file = Arc::new(file);
        let a = FileRegion::new(Arc::clone(&file), 0, 4);
        let b = FileRegion::new(file, 4, 4);

        let mut a_reader = a.reader(0, 4);
        let mut b_reader = b.reader(1, 2);
        let mut a_bytes = [0u8; 2];
        let mut b_bytes = Vec::new();
        a_reader.read_exact(&mut a_bytes).unwrap();
        b_reader.read_to_end(&mut b_bytes).unwrap();
        let mut a_rest = Vec::new();
        a_reader.read_to_end(&mut a_rest).unwrap();

        assert_eq!(&a_bytes, b"aa");
        assert_eq!(b_bytes, b"bb");
        assert_eq!(a_rest, b"aa");
    }
}
