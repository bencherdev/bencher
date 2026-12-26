//! What the layers of an image may hold, since anybody can have made the image.

use std::cell::Cell;
use std::io::{self, Read};

use thiserror::Error;

/// The most bytes held in memory for the hard links of a layer that wait for
/// their targets.
const MAX_WAITING_LINKS: u64 = 1 << 26;

/// What the layers of an image may hold, also of what a later layer replaces, for
/// a tree that has to fit a disk.
#[derive(Debug, Clone, Copy)]
pub struct LayersLimit {
    /// The most bytes of the uncompressed layers.
    pub bytes: u64,
    /// The most entries, and directories made on the way to one.
    pub entries: u64,
}

/// Which limit an image is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum UnpackError {
    #[error(
        "The layers of the image hold more than {max} bytes uncompressed, the most that its disk size allows"
    )]
    TooManyBytes { max: u64 },

    #[error(
        "The layers of the image hold more than {max} files and directories, the most that its disk size allows"
    )]
    TooManyEntries { max: u64 },

    #[error(
        "The hard links of a layer that come before their targets have more than {max} bytes of names"
    )]
    TooManyWaitingLinks { max: u64 },
}

/// What an unpack has taken so far, shared by all layers of its image.
pub(crate) struct Meter {
    limit: Option<LayersLimit>,
    bytes: Cell<u64>,
    entries: Cell<u64>,
    /// Kept because the `tar` crate makes the error of its reader into text.
    refusal: Cell<Option<UnpackError>>,
}

impl Meter {
    pub(crate) fn new(limit: Option<LayersLimit>) -> Self {
        Self {
            limit,
            bytes: Cell::new(0),
            entries: Cell::new(0),
            refusal: Cell::new(None),
        }
    }

    /// For the few files that are put in a tree once it is unpacked.
    pub(crate) fn unlimited() -> Self {
        Self::new(None)
    }

    /// The limit that ended the unpack, if one did.
    pub(crate) fn refusal(&self) -> Option<UnpackError> {
        self.refusal.get()
    }

    /// Counts what is about to be put in the tree.
    pub(crate) fn count_entry(&self) -> Result<(), UnpackError> {
        let entries = self.entries.get().saturating_add(1);
        self.entries.set(entries);
        if let Some(LayersLimit { entries: max, .. }) = self.limit
            && entries > max
        {
            return Err(self.refuse(UnpackError::TooManyEntries { max }));
        }
        Ok(())
    }

    /// Checks what a layer holds for its waiting hard links.
    pub(crate) fn check_waiting(&self, held: u64) -> Result<(), UnpackError> {
        let max = MAX_WAITING_LINKS;
        if held > max {
            return Err(self.refuse(UnpackError::TooManyWaitingLinks { max }));
        }
        Ok(())
    }

    /// The uncompressed bytes of a layer, which give nothing over the limit.
    pub(crate) fn uncompressed<R>(&self, reader: R) -> Uncompressed<'_, R> {
        Uncompressed {
            reader,
            meter: self,
        }
    }

    fn count_bytes(&self, read: u64) -> Result<(), UnpackError> {
        let bytes = self.bytes.get().saturating_add(read);
        self.bytes.set(bytes);
        if let Some(LayersLimit { bytes: max, .. }) = self.limit
            && bytes > max
        {
            return Err(self.refuse(UnpackError::TooManyBytes { max }));
        }
        Ok(())
    }

    fn refuse(&self, refusal: UnpackError) -> UnpackError {
        self.refusal.set(Some(refusal));
        refusal
    }
}

pub(crate) struct Uncompressed<'a, R> {
    reader: R,
    meter: &'a Meter,
}

impl<R: Read> Read for Uncompressed<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.reader.read(buf)?;
        self.meter
            .count_bytes(read as u64)
            .map_err(io::Error::other)?;
        Ok(read)
    }
}
