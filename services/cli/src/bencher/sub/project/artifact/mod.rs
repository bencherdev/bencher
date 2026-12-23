#![cfg(feature = "plus")]

use bencher_json::{ArtifactDigest, ValidError};
use sha2::{Digest as _, Sha256};

use crate::{CliError, bencher::sub::SubCmd, parser::project::artifact::CliArtifact};

mod download;
mod error;
mod target;

pub use error::ArtifactError;

#[derive(Debug)]
pub enum Artifact {
    Download(download::Download),
}

impl TryFrom<CliArtifact> for Artifact {
    type Error = CliError;

    fn try_from(artifact: CliArtifact) -> Result<Self, Self::Error> {
        Ok(match artifact {
            CliArtifact::Download(download) => Self::Download(download.try_into()?),
        })
    }
}

impl SubCmd for Artifact {
    async fn exec(&self) -> Result<(), CliError> {
        match self {
            Self::Download(download) => download.exec().await,
        }
    }
}

/// The size and the digest of a file that is read in parts.
#[derive(Default)]
pub struct SizeAndDigest {
    size: u64,
    hasher: Sha256,
}

impl SizeAndDigest {
    pub fn update(&mut self, data: &[u8]) {
        self.hasher.update(data);
        self.size = self.size.saturating_add(data.len() as u64);
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn finish(self) -> Result<(u64, ArtifactDigest), ValidError> {
        let hex: String = self
            .hasher
            .finalize()
            .iter()
            .flat_map(|byte| [byte >> 4, byte & 0x0f])
            .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
            .collect();
        Ok((self.size, format!("sha256:{hex}").parse()?))
    }
}
