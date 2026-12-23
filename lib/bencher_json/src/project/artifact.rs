use bencher_valid::{ArtifactDigest, ArtifactKind, ArtifactPath, ArtifactSize, DateTime};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{ProjectSlug, report::Iteration};
use crate::OrganizationUuid;

crate::typed_uuid::typed_uuid!(ArtifactUuid);

/// An output file to store with a report.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewArtifact {
    /// The iteration of the run that wrote the file, from 0.
    pub iteration: Iteration,
    /// The path of the file, as the run declared it. Its extension names its kind.
    pub path: ArtifactPath,
    /// The size of the file in bytes.
    pub size: ArtifactSize,
}

/// An artifact upload in progress.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonArtifactUpload {
    /// The upload, which becomes the artifact's UUID.
    pub upload: ArtifactUuid,
    /// The bytes the upload holds, where the next chunk starts.
    pub offset: u64,
    /// The largest chunk to send in one request, in bytes.
    pub chunk_size: u64,
}

/// The end of an artifact upload.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonArtifactFinish {
    /// The SHA-256 digest of every byte of the file.
    pub digest: ArtifactDigest,
}

/// An output file stored with a report.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonArtifact {
    pub uuid: ArtifactUuid,
    /// The iteration of the run that wrote the file, from 0.
    pub iteration: Iteration,
    pub path: ArtifactPath,
    /// The extension of the path, in lowercase.
    pub kind: ArtifactKind,
    pub size: ArtifactSize,
    pub digest: ArtifactDigest,
    pub created: DateTime,
    /// When the artifact was evicted to keep its organization under its limit.
    /// An evicted artifact keeps its row, and its bytes are gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evicted: Option<DateTime>,
}

/// Why an unclaimed project stores no artifacts, with the link that claims it if the console's URL
/// is known.
pub fn unclaimed_artifacts(
    project: &ProjectSlug,
    organization: OrganizationUuid,
    console_url: Option<url::Url>,
) -> String {
    let reason = format!("Project ({project}) is not claimed, so it cannot store artifacts.");
    let Some(mut claim_url) = console_url else {
        return format!("{reason} Claim the project to store them.");
    };
    claim_url.set_path("/auth/signup");
    claim_url.set_query(Some(&format!("claim={organization}")));
    format!("{reason} Claim the project: {claim_url}")
}
