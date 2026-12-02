#![cfg(feature = "plus")]

//! Bencher OCI Registry - A Bencher Plus Feature
//!
//! This module provides the OCI Distribution Spec compliant container registry
//! storage implementation and types.
//!
//! Storage is backed by a single [`object_store::ObjectStore`], configured as
//! either a local filesystem directory or any S3-compatible bucket.

// Reference dev-dependency used only in integration tests to silence unused_crate_dependencies warning
#[cfg(test)]
use reqwest as _;

mod buffers;
mod e_tag;
mod error;
mod file_multipart;
mod job_output;
mod metrics;
#[cfg(test)]
mod mock_s3;
mod part_copy;
mod recording;
mod s3_error;
mod storage;
mod types;

pub use bencher_json::Clock;
pub use bencher_json::ProjectUuid;
pub use bencher_json::system::config::DEFAULT_MAX_BODY_SIZE;
pub use error::OciError;
pub use job_output::JobOutput;
pub use metrics::{PhaseOutcome, PullTimer, UploadPhase, UploadPhaseTimer};
pub use storage::{
    Appended, BlobBody, Completed, ListTagsResult, MAX_CONCURRENCY, OciStorage, OciStorageError,
    Repository, UploadSession, UploadSweep, UploadWriteError,
};
pub use types::{
    Digest, DigestError, Reference, RepositoryName, RepositoryNameError, Tag, UploadId,
};
