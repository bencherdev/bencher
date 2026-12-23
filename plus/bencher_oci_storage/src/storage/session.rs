//! An upload session's state, committed as numbered generations.
//!
//! Each commit creates the next generation with a create-only put, so of two
//! requests that commit from one generation, exactly one wins. The newest
//! generation is the session's state.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use bencher_json::{
    ArtifactPath, ArtifactSize, ProjectUuid, ReportUuid, project::report::Iteration,
};
use object_store::MultipartId;
use object_store::path::Path;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sha2::digest::common::hazmat::{SerializableState as _, SerializedState};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

use crate::types::UploadId;

/// The hash state this binary reads and writes: `sha2` 0.11's serialized SHA-256.
const HASH_STATE_TAG: &str = "sha256/sha2-0.11";

/// The digits of a generation in its key, so that keys sort as numbers.
pub(super) const GENERATION_DIGITS: usize = 20;

/// An upload session as its newest state left it. The sweep leaves it alone until it is dropped.
pub struct UploadSession {
    id: UploadId,
    generation: u64,
    state: SessionState,
    in_use: Arc<InUse>,
}

impl UploadSession {
    pub(super) fn new(id: UploadId, generation: u64, state: SessionState, in_use: InUse) -> Self {
        Self {
            id,
            generation,
            state,
            in_use: Arc::new(in_use),
        }
    }

    /// The session with its next state.
    pub(super) fn next(&self, state: SessionState) -> Self {
        Self {
            id: self.id.clone(),
            generation: self.generation + 1,
            state,
            in_use: Arc::clone(&self.in_use),
        }
    }

    pub fn id(&self) -> &UploadId {
        &self.id
    }

    /// The generation of the state the session loaded with.
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn state(&self) -> &SessionState {
        &self.state
    }

    /// What an artifact session declared at its start, or `None` for an image blob's session.
    pub fn artifact(&self) -> Option<&ArtifactUpload> {
        match &self.state.destination {
            Destination::Blob => None,
            Destination::Artifact(artifact) => Some(artifact),
        }
    }

    /// The bytes the session holds.
    pub fn offset(&self) -> u64 {
        match &self.state.phase {
            Phase::Open(progress) => progress.offset,
            Phase::Completing(finished) => finished.size,
            Phase::Promoting(promotion) => promotion.finished.size,
        }
    }
}

/// A request's use of a session.
pub(super) type InUse = OwnedRwLockReadGuard<()>;

/// The locks of the sessions in use. The requests of a session share its lock, and the sweep
/// takes it alone, so the sweep never removes what a request still needs.
#[derive(Clone, Default)]
pub(super) struct SessionLocks {
    locks: Arc<Mutex<HashMap<UploadId, Weak<RwLock<()>>>>>,
}

impl SessionLocks {
    /// Waits while the sweep holds the session.
    pub async fn share(&self, upload_id: &UploadId) -> InUse {
        self.lock(upload_id).read_owned().await
    }

    /// Takes the session for the sweep, unless a request uses it.
    pub fn take(&self, upload_id: &UploadId) -> Option<OwnedRwLockWriteGuard<()>> {
        self.lock(upload_id).try_write_owned().ok()
    }

    fn lock(&self, upload_id: &UploadId) -> Arc<RwLock<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lock) = locks.get(upload_id).and_then(Weak::upgrade) {
            return lock;
        }
        locks.retain(|_upload_id, lock| lock.strong_count() > 0);
        let lock = Arc::new(RwLock::new(()));
        locks.insert(upload_id.clone(), Arc::downgrade(&lock));
        lock
    }
}

/// One generation of a session's state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SessionState {
    pub repository: ProjectUuid,
    /// Unix timestamp when the session started
    pub created_at: i64,
    /// Every part but the last holds this many bytes.
    pub part_size: u64,
    /// Where the finished bytes go. A state written before artifacts is an image blob's.
    #[serde(default)]
    pub destination: Destination,
    /// The staging multipart upload, opened at the first full part
    pub upload: Option<MultipartId>,
    pub phase: Phase,
}

impl SessionState {
    /// The most bytes the session takes: an artifact's declared size, or the
    /// storage's largest body for an image blob.
    pub fn max_size(&self, max_body_size: u64) -> u64 {
        match &self.destination {
            Destination::Blob => max_body_size,
            Destination::Artifact(artifact) => artifact.size.into(),
        }
    }
}

/// Where a session's bytes go once they hash to their digest.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Destination {
    /// An image blob, at the repository's blob key
    #[default]
    Blob,
    /// An artifact, at the project's artifact key, apart from every image blob
    Artifact(ArtifactUpload),
}

/// What an artifact upload declared at its start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactUpload {
    pub report: ReportUuid,
    pub iteration: Iteration,
    pub path: ArtifactPath,
    /// The exact size of the file, which the session holds to
    pub size: ArtifactSize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub(super) enum Phase {
    /// The session takes bytes.
    Open(Progress),
    /// Every byte is in a part, and the staging upload completes.
    Completing(Finished),
    /// The staging object is whole, and the blob moves to its digest key.
    Promoting(Promotion),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Progress {
    /// The bytes committed
    pub offset: u64,
    /// The `ETag` of each full part, in order
    pub parts: Vec<String>,
    pub hash: HashState,
    /// The bytes past the last full part, at the tail key for `offset`
    pub tail: Option<Tail>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Tail {
    /// The hex MD5 of the tail's bytes, which every read of the tail checks
    pub md5: String,
    /// The `ETag` the store gave the tail
    pub e_tag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Finished {
    /// The digest the bytes hash to
    pub digest: String,
    pub size: u64,
    /// The `ETag` of every part, the tail's last
    pub parts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Promotion {
    pub finished: Finished,
    /// The staging object's `ETag`, which the promoted blob's must equal on S3
    pub staging_e_tag: Option<String>,
    /// The multipart upload at the digest key, on S3
    pub destination: Option<MultipartId>,
}

/// A SHA-256 part way through, with a tag that names its format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct HashState {
    tag: String,
    state: String,
}

impl HashState {
    pub fn of(hasher: &Sha256) -> Self {
        Self {
            tag: HASH_STATE_TAG.to_owned(),
            state: hex::encode(hasher.serialize()),
        }
    }

    /// The hasher again, or `None` when this binary cannot read the state.
    pub fn hasher(&self) -> Option<Sha256> {
        if self.tag != HASH_STATE_TAG {
            return None;
        }
        let bytes = hex::decode(&self.state).ok()?;
        let state = SerializedState::<Sha256>::try_from(bytes.as_slice()).ok()?;
        Sha256::deserialize(&state).ok()
    }
}

/// The generation a state key names, or `None` for any other key.
pub(super) fn generation(key: &Path) -> Option<u64> {
    let name = key.filename()?;
    (name.len() == GENERATION_DIGITS)
        .then(|| name.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use futures::FutureExt as _;

    use super::{SessionLocks, UploadId};

    /// Requests share a session. The sweep takes it alone, and only once no request uses it, and
    /// a request that comes then waits. A session that nothing uses takes no memory.
    #[tokio::test]
    async fn the_sweep_takes_a_session_that_no_request_uses() {
        let locks = SessionLocks::default();
        let upload_id = UploadId::new();

        let first = locks.share(&upload_id).await;
        let second = locks.share(&upload_id).await;
        assert!(locks.take(&UploadId::new()).is_some(), "another session");
        drop(first);
        assert!(locks.take(&upload_id).is_none(), "a request uses it");
        drop(second);

        let alone = locks.take(&upload_id).expect("no request uses it");
        let mut request = Box::pin(locks.share(&upload_id));
        assert!((&mut request).now_or_never().is_none(), "the sweep has it");
        drop(alone);
        drop(request.await);

        let other = locks.share(&UploadId::new()).await;
        assert_eq!(locks.locks.lock().unwrap().len(), 1);
        drop(other);
    }
}
