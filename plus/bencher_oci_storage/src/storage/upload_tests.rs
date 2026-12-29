//! Upload sessions through crashes, races, and the sweep, and a manifest delete through a failure.
//!
//! [`Faulty`] wraps the in-memory store or the file store and, once a chosen call
//! of a chosen kind arrives, fails it and every call after it, as a crash there
//! would. A crash "before" a call fails it unsent; a crash "after" one sends it and
//! loses its answer.

use std::convert::Infallible;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bencher_json::DateTime;
use bytes::Bytes;
use futures::future::Either;
use futures::stream::{self, BoxStream, Stream, StreamExt as _};
use object_store::memory::InMemory;
use object_store::multipart::{MultipartStore, PartId};
use object_store::path::Path;
use object_store::{
    CopyOptions, GetOptions, GetResult, ListResult, MultipartId, MultipartUpload, ObjectMeta,
    ObjectStore, ObjectStoreExt as _, PutMode, PutMultipartOptions, PutOptions, PutPayload,
    PutResult, RenameOptions, Result,
};
use slog::Logger;
use tokio::sync::{Barrier, Semaphore, mpsc};

use super::session::{Phase, Promotion, SessionLocks, UploadSession};
use super::{
    Appended, BufferPool, Clock, DEFAULT_MAX_BODY_SIZE, Digest, FileMultipart, MAX_PARTS,
    OciStorage, OciStorageError, ProjectUuid, RecordingMultipart, RecordingStore, Sweep, UploadId,
    UploadWriteError, file_store,
};
use crate::buffers::{FILL_DEADLINE, RECALL_AFTER, UploadOwner};
use crate::locks::Locks;
use crate::types::Tag;

/// The part size of every test session
const PART: usize = 16;

/// Half a part
const HALF_PART: usize = 8;

const PROJECT: &str = "00000000-0000-0000-0000-000000000001";

// ==================== The crash table ====================
//
// One test per row and backend for the retried request, and one for the sweep.

/// A PATCH that crashes before its commit leaves its parts and tail uncommitted;
/// the client resends from the committed offset, and the resent parts replace them.
async fn a_patch_lost_before_its_commit_resends_from_the_committed_offset(backend: Backend) {
    let (fixture, upload_id, blob) = crash_mid_patch(backend).await;

    let committed = fixture.storage.get_upload_size(&upload_id).await.unwrap();
    assert_eq!(
        committed, FIRST_PATCH as u64,
        "the lost PATCH added nothing"
    );
    let appended = patch(&fixture.storage, &upload_id, &blob[FIRST_PATCH..]).await;
    assert!(appended.committed);
    assert_eq!(appended.offset, blob.len() as u64);

    finish_and_check(&fixture, &upload_id, &blob).await;
}

/// The sweep aborts the saved staging upload of a session left mid-PATCH, and
/// deletes its tails and states.
async fn a_patch_lost_before_its_commit_is_swept(backend: Backend) {
    let (fixture, upload_id, _blob) = crash_mid_patch(backend).await;
    let staging = staging_upload(&fixture, &upload_id).await;

    sweep_stale(&fixture).await;

    assert_swept(&fixture, &upload_id, &[staging]).await;
}

/// A finalize that crashes after it commits `Completing` leaves the staging upload
/// open; a retry completes it.
async fn a_finalize_lost_before_completion_completes_on_retry(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::Before, |call| {
        matches!(call, Call::Complete(_))
    })
    .await;

    finish_and_check(&fixture, &upload_id, &blob).await;
}

async fn a_finalize_lost_before_completion_is_swept(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::Before, |call| {
        matches!(call, Call::Complete(_))
    })
    .await;
    let staging = staging_upload(&fixture, &upload_id).await;

    sweep_stale(&fixture).await;

    assert_swept(&fixture, &upload_id, &[staging]).await;
    assert_no_blob(&fixture, &blob).await;
}

/// A completion whose answer is lost completed the staging upload, so its retry
/// finds the upload gone and the staging object whole.
async fn a_lost_completion_answer_is_found_on_retry(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::After, |call| {
        matches!(call, Call::Complete(_))
    })
    .await;
    assert!(
        fixture
            .raw_exists(&fixture.storage.upload_data_key(&upload_id))
            .await,
        "the staging object is complete"
    );

    finish_and_check(&fixture, &upload_id, &blob).await;
}

async fn a_lost_completion_answer_is_swept(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::After, |call| {
        matches!(call, Call::Complete(_))
    })
    .await;
    let staging = staging_upload(&fixture, &upload_id).await;

    sweep_stale(&fixture).await;

    assert_swept(&fixture, &upload_id, &[staging]).await;
    assert_no_blob(&fixture, &blob).await;
}

/// A finalize that crashes after it commits `Promoting` and before the blob moves
/// promotes on retry.
async fn a_finalize_lost_before_the_promote_promotes_on_retry(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::Before, |call| {
        matches!(call, Call::Rename(..))
    })
    .await;

    finish_and_check(&fixture, &upload_id, &blob).await;
}

async fn a_finalize_lost_before_the_promote_is_swept(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::Before, |call| {
        matches!(call, Call::Rename(..))
    })
    .await;
    let staging = staging_upload(&fixture, &upload_id).await;

    sweep_stale(&fixture).await;

    assert_swept(&fixture, &upload_id, &[staging]).await;
    assert_no_blob(&fixture, &blob).await;
}

/// A finalize that crashes after the blob reaches its digest key, before its
/// cleanup, finds the blob on retry and only cleans up.
async fn a_finalize_lost_before_cleanup_finishes_on_retry(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::After, |call| {
        matches!(call, Call::Rename(..))
    })
    .await;
    assert_blob(&fixture, &blob).await;
    fixture.faults.clear_calls();

    finish_and_check(&fixture, &upload_id, &blob).await;
    assert!(
        !fixture
            .faults
            .calls()
            .iter()
            .any(|call| matches!(call, Call::Rename(..) | Call::Copy(..))),
        "the blob does not move again"
    );
}

async fn a_finalize_lost_before_cleanup_is_swept(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::After, |call| {
        matches!(call, Call::Rename(..))
    })
    .await;
    let staging = staging_upload(&fixture, &upload_id).await;

    sweep_stale(&fixture).await;

    assert_swept(&fixture, &upload_id, &[staging]).await;
    assert_blob(&fixture, &blob).await;
}

/// Two sessions upload one digest at once; both finish, and the digest key holds its bytes.
async fn two_uploads_of_one_digest_both_finish(backend: Backend) {
    let fixture = fixture(backend);
    let blob = blob_bytes(2 * PART + HALF_PART);
    let first = start(&fixture.storage).await;
    let second = start(&fixture.storage).await;
    for upload_id in [&first, &second] {
        patch(&fixture.storage, upload_id, &blob).await;
    }
    fixture.faults.hold_commits(2);

    let digest = Digest::from_sha256_bytes(&blob);
    let (finished_first, finished_second) = tokio::join!(
        fixture.storage.complete_upload(&first, &digest),
        fixture.storage.complete_upload(&second, &digest),
    );

    finished_first.unwrap();
    finished_second.unwrap();
    assert_blob(&fixture, &blob).await;
    for upload_id in [&first, &second] {
        assert_session_gone(&fixture, upload_id).await;
    }
}

// ==================== Races ====================

/// Two PATCH requests from one committed state, with bodies of one length and
/// other bytes, where the loser writes after the winner commits, as a slow loser
/// does: the loser's bytes replace the winner's, so the finalize fails, and
/// nothing reaches either digest key.
///
/// `committed` is the length of the first PATCH, which opens the staging upload.
async fn racing_patches_never_store_wrong_bytes(
    backend: Backend,
    committed: usize,
    length: usize,
) -> OciStorageError {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let first = blob_bytes(committed);
    patch(&fixture.storage, &upload_id, &first).await;
    let winner = blob_bytes(committed + length)[committed..].to_vec();
    let loser: Vec<u8> = winner.iter().map(|byte| byte ^ 0xff).collect();
    let winner_session = fixture.storage.uploads().load(&upload_id).await.unwrap();
    let loser_session = fixture.storage.uploads().load(&upload_id).await.unwrap();

    let won = append(&fixture.storage, winner_session, &winner).await;
    let lost = append(&fixture.storage, loser_session, &loser).await;

    assert!(won.committed && !lost.committed, "the first to commit wins");
    assert_eq!(
        lost.offset, won.offset,
        "the loser learns the committed range"
    );
    let winning_blob = [first.as_slice(), &winner].concat();
    let losing_blob = [first.as_slice(), &loser].concat();
    let error = fixture
        .storage
        .complete_upload(&upload_id, &Digest::from_sha256_bytes(&winning_blob))
        .await
        .unwrap_err();
    assert_no_blob(&fixture, &winning_blob).await;
    assert_no_blob(&fixture, &losing_blob).await;
    error
}

/// Each PATCH stores the tail again, and deletes the one that it replaces, so however many there
/// are, a session holds one tail at most.
async fn many_patches_leave_one_tail(backend: Backend) {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(3 * PART + HALF_PART);

    for (index, byte) in blob.chunks(1).enumerate() {
        assert!(
            patch(&fixture.storage, &upload_id, byte).await.committed,
            "{index}"
        );
        let past_the_last_part = (index + 1) % PART != 0;
        assert_eq!(
            tails(&fixture, &upload_id).await.len(),
            usize::from(past_the_last_part),
            "{index}"
        );
    }

    finish_and_check(&fixture, &upload_id, &blob).await;
}

/// Two PATCH requests from one committed tail, one after the other or at once. The loser learns
/// the committed range, though the winner deletes the tail that both go on from, and its own tail
/// goes. The winner's stays, also when both end at one offset. Each says how many bytes of the
/// tail it stored again, committed or not.
async fn a_patch_that_loses_the_commit_leaves_the_winners_tail(backend: Backend) {
    for at_once in [false, true] {
        for lengths in [(4, 4), (4, 6)] {
            let fixture = fixture(backend);
            let storage = &fixture.storage;
            let upload_id = start(storage).await;
            let first = blob_bytes(PART + 4);
            patch(storage, &upload_id, &first).await;
            let bodies = [vec![1; lengths.0], vec![2; lengths.1]];
            let load = || async { storage.uploads().load(&upload_id).await.unwrap() };
            let sessions = [load().await, load().await];
            if at_once {
                // Neither commits before both have read the tail that they share.
                fixture.faults.hold_commits(2);
            }

            let [one, other] = sessions;
            let appended = if at_once {
                tokio::join!(
                    append(storage, one, &bodies[0]),
                    append(storage, other, &bodies[1])
                )
            } else {
                (
                    append(storage, one, &bodies[0]).await,
                    append(storage, other, &bodies[1]).await,
                )
            };

            let what = format!("at once: {at_once}, {lengths:?}");
            let (one, other) = appended;
            assert_ne!(one.committed, other.committed, "{what}");
            assert_eq!(one.offset, other.offset, "{what}");
            // A loser that finds the tail gone stores nothing.
            let restored = if at_once { (4, 4) } else { (4, 0) };
            assert_eq!((one.restored, other.restored), restored, "{what}");
            let winner = if one.committed {
                &bodies[0]
            } else {
                &bodies[1]
            };
            assert_eq!(tails(&fixture, &upload_id).await.len(), 1, "{what}");
            let blob = [first.as_slice(), winner].concat();
            finish_and_check(&fixture, &upload_id, &blob).await;
        }
    }
}

/// The PATCH that loses the commit learns the range the winner committed, not its own.
async fn a_patch_that_loses_the_commit_learns_the_committed_range(backend: Backend) {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let (short, long) = (blob_bytes(3), blob_bytes(PART + 5));
    fixture.faults.hold_commits(2);

    let (one, other) = tokio::join!(
        patch(&fixture.storage, &upload_id, &short),
        patch(&fixture.storage, &upload_id, &long),
    );

    assert_ne!(one.committed, other.committed, "exactly one commit wins");
    let committed = if one.committed {
        one.offset
    } else {
        other.offset
    };
    assert_eq!(one.offset, committed);
    assert_eq!(other.offset, committed);
    assert_eq!(
        fixture.storage.get_upload_size(&upload_id).await.unwrap(),
        committed
    );
}

/// A tail that changes after its commit makes the session unknown: neither a PATCH nor a
/// finalize uses it.
async fn a_tail_changed_after_its_commit_makes_the_session_unknown(backend: Backend) {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(PART + HALF_PART);
    patch(&fixture.storage, &upload_id, &blob).await;
    let tail = Path::from(tails(&fixture, &upload_id).await.remove(0));
    let changed: Vec<u8> = blob[PART..].iter().map(|byte| byte ^ 0xff).collect();
    fixture
        .raw
        .put(&tail, Bytes::from(changed).into())
        .await
        .unwrap();

    let appended = fixture
        .storage
        .append_upload(&upload_id, Bytes::from_static(b"more"))
        .await
        .unwrap_err();
    assert!(
        matches!(appended, OciStorageError::UploadNotFound(_)),
        "{appended}"
    );
    let finished = fixture
        .storage
        .complete_upload(&upload_id, &Digest::from_sha256_bytes(&blob))
        .await
        .unwrap_err();
    assert!(
        matches!(finished, OciStorageError::UploadNotFound(_)),
        "{finished}"
    );
    assert_no_blob(&fixture, &blob).await;
}

/// A client retries a PUT while the first still finishes: one answers 201, the
/// other 201 or an error it may retry, and the winner keeps every state it needs.
async fn overlapping_finalizes_never_break_the_winner(backend: Backend) {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(2 * PART + HALF_PART);
    patch(&fixture.storage, &upload_id, &blob).await;
    fixture.faults.hold_commits(2);

    let digest = Digest::from_sha256_bytes(&blob);
    let (first, second) = tokio::join!(
        fixture.storage.complete_upload(&upload_id, &digest),
        fixture.storage.complete_upload(&upload_id, &digest),
    );

    assert!(first.is_ok() || second.is_ok(), "{first:?} {second:?}");
    for finished in [first, second] {
        if let Err(error) = finished {
            assert!(
                matches!(
                    error,
                    OciStorageError::UploadNotFound(_) | OciStorageError::Storage(_)
                ),
                "an error a client retries: {error}"
            );
        }
    }
    assert_blob(&fixture, &blob).await;
    assert_session_gone(&fixture, &upload_id).await;
}

/// A PUT that resumes a session past its digest check with another digest stores
/// nothing under either digest key, and leaves the session to its own digest.
async fn resumed_with_another_digest_stores_nothing<F>(backend: Backend, matches: F)
where
    F: Fn(&Call) -> bool + Send + Sync + 'static,
{
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::Before, matches).await;
    let other = blob_bytes(blob.len() + 1);

    let error = fixture
        .storage
        .complete_upload(&upload_id, &Digest::from_sha256_bytes(&other))
        .await
        .unwrap_err();

    assert!(
        matches!(error, OciStorageError::DigestMismatch { .. }),
        "{error}"
    );
    assert_no_blob(&fixture, &other).await;
    assert_no_blob(&fixture, &blob).await;
    finish_and_check(&fixture, &upload_id, &blob).await;
}

async fn a_resumed_completing_session_with_another_digest_stores_nothing(backend: Backend) {
    resumed_with_another_digest_stores_nothing(backend, |call| matches!(call, Call::Complete(_)))
        .await;
}

async fn a_resumed_promoting_session_with_another_digest_stores_nothing(backend: Backend) {
    resumed_with_another_digest_stores_nothing(backend, |call| matches!(call, Call::Rename(..)))
        .await;
}

/// A session whose staging upload and object are gone finishes when the digest key
/// already holds its blob, as another upload of the digest leaves it.
async fn a_gone_staging_object_with_the_blob_in_place_finishes(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::Before, |call| {
        matches!(call, Call::Complete(_))
    })
    .await;
    let other = start(&fixture.storage).await;
    patch(&fixture.storage, &other, &blob).await;
    finish_and_check(&fixture, &other, &blob).await;
    let staging = staging_upload(&fixture, &upload_id).await;
    fixture
        .storage
        .multipart
        .abort_multipart(&fixture.storage.upload_data_key(&upload_id), &staging)
        .await
        .unwrap();

    finish_and_check(&fixture, &upload_id, &blob).await;
}

/// A first PATCH whose commit lands but whose answer is lost keeps the upload
/// it opened, which the committed state names, and the retried finalize uses it.
async fn a_patch_whose_commit_answer_is_lost_keeps_its_upload(backend: Backend) {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(2 * PART + HALF_PART);
    fixture.faults.crash(Crash::AnswerLost, 1, Call::is_commit);
    fixture
        .storage
        .append_upload(&upload_id, Bytes::copy_from_slice(&blob))
        .await
        .unwrap_err();

    assert_eq!(
        fixture.storage.get_upload_size(&upload_id).await.unwrap(),
        blob.len() as u64,
        "the commit landed"
    );
    finish_and_check(&fixture, &upload_id, &blob).await;
}

// ==================== Cancel ====================

/// A cancel reads the newest state: a session past its digest check stays for its retry.
async fn a_cancel_leaves_a_finishing_session_for_its_retry(backend: Backend) {
    let (fixture, upload_id, blob) = crash_in_finalize(backend, Crash::Before, |call| {
        matches!(call, Call::Complete(_))
    })
    .await;

    fixture.storage.cancel_upload(&upload_id).await.unwrap();

    finish_and_check(&fixture, &upload_id, &blob).await;
}

/// A cancel of an open session aborts its staging upload and removes it.
async fn a_cancel_of_an_open_session_aborts_and_removes_it(backend: Backend) {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    patch(&fixture.storage, &upload_id, &blob_bytes(PART + 1)).await;
    let staging = staging_upload(&fixture, &upload_id).await;

    fixture.storage.cancel_upload(&upload_id).await.unwrap();

    assert_swept(&fixture, &upload_id, &[staging]).await;
}

/// The sweep leaves a session alone while a request uses it, however old it is.
async fn a_sweep_leaves_a_session_in_use(backend: Backend) {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(4 * PART + HALF_PART);
    patch(&fixture.storage, &upload_id, &blob[..FIRST_PATCH]).await;
    let session = fixture.storage.uploads().load(&upload_id).await.unwrap();

    sweep_stale(&fixture).await;

    let appended = append(&fixture.storage, session, &blob[FIRST_PATCH..]).await;
    assert!(appended.committed);
    finish_and_check(&fixture, &upload_id, &blob).await;
}

/// A session stays in use after a commit of its request, since a finish goes on from the state
/// that it committed.
async fn a_sweep_leaves_a_session_in_use_after_a_commit(backend: Backend) {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(4 * PART + HALF_PART);
    patch(&fixture.storage, &upload_id, &blob[..FIRST_PATCH]).await;
    let uploads = fixture.storage.uploads();
    let loaded = uploads.load(&upload_id).await.unwrap();
    let state = loaded.state().clone();
    let committed = uploads.commit(&loaded, state).await.unwrap().unwrap();
    drop(loaded);

    sweep_stale(&fixture).await;

    let appended = append(&fixture.storage, committed, &blob[FIRST_PATCH..]).await;
    assert!(appended.committed);
    finish_and_check(&fixture, &upload_id, &blob).await;
}

macro_rules! on_both_backends {
    ($($name:ident),* $(,)?) => {
        mod in_memory {
            $(
                #[tokio::test]
                async fn $name() {
                    super::$name(super::Backend::Memory).await;
                }
            )*
        }

        mod on_disk {
            $(
                #[tokio::test]
                async fn $name() {
                    super::$name(super::Backend::File).await;
                }
            )*
        }
    };
}

on_both_backends!(
    a_patch_lost_before_its_commit_resends_from_the_committed_offset,
    a_patch_lost_before_its_commit_is_swept,
    a_finalize_lost_before_completion_completes_on_retry,
    a_finalize_lost_before_completion_is_swept,
    a_lost_completion_answer_is_found_on_retry,
    a_lost_completion_answer_is_swept,
    a_finalize_lost_before_the_promote_promotes_on_retry,
    a_finalize_lost_before_the_promote_is_swept,
    a_finalize_lost_before_cleanup_finishes_on_retry,
    a_finalize_lost_before_cleanup_is_swept,
    two_uploads_of_one_digest_both_finish,
    many_patches_leave_one_tail,
    a_patch_that_loses_the_commit_leaves_the_winners_tail,
    a_patch_that_loses_the_commit_learns_the_committed_range,
    a_resumed_completing_session_with_another_digest_stores_nothing,
    a_resumed_promoting_session_with_another_digest_stores_nothing,
    a_gone_staging_object_with_the_blob_in_place_finishes,
    a_patch_whose_commit_answer_is_lost_keeps_its_upload,
    a_tail_changed_after_its_commit_makes_the_session_unknown,
    overlapping_finalizes_never_break_the_winner,
    a_cancel_leaves_a_finishing_session_for_its_retry,
    a_cancel_of_an_open_session_aborts_and_removes_it,
    a_sweep_leaves_a_session_in_use,
    a_sweep_leaves_a_session_in_use_after_a_commit,
);

/// On the file store a PATCH that replaces the winner's part fails the
/// completion, since each part must hold the bytes of its `ETag`, and the client
/// starts the blob again.
#[tokio::test]
async fn racing_parts_never_store_wrong_bytes_on_disk() {
    let error = racing_patches_never_store_wrong_bytes(Backend::File, PART, PART).await;
    assert!(
        matches!(error, OciStorageError::UploadNotFound(_)),
        "{error}"
    );
}

// ==================== Sessions ====================

/// A blob that never fills a part is one put straight to its digest key.
#[tokio::test]
async fn a_blob_under_one_part_is_one_put_to_its_digest_key() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(PART - 1);
    patch(&fixture.storage, &upload_id, &blob).await;
    fixture.faults.clear_calls();

    finish_and_check(&fixture, &upload_id, &blob).await;

    let calls = fixture.faults.calls();
    assert!(
        !calls.iter().any(|call| matches!(
            call,
            Call::Create(_) | Call::PutPart(..) | Call::Complete(_) | Call::Rename(..)
        )),
        "no multipart upload: {calls:?}"
    );
    let blob_key = Call::Put(fixture.blob_key(&blob).to_string());
    assert_eq!(
        calls.iter().filter(|call| **call == blob_key).count(),
        1,
        "{calls:?}"
    );
}

/// Each PATCH leaves a state, and a session takes only so many. It can still finish.
#[tokio::test]
async fn a_session_takes_so_many_patches() {
    let fixture = fixture(Backend::Memory);
    let storage = &fixture.storage;
    let upload_id = start(storage).await;
    patch(storage, &upload_id, b"some").await;
    let states = storage.upload_states_prefix(&upload_id);
    let state = fixture.raw_objects(&states).await.pop().unwrap();
    let last = storage.upload_state_generation_key(&upload_id, 9_999);
    fixture.raw.copy(&Path::from(state), &last).await.unwrap();

    assert!(patch(storage, &upload_id, b" bytes").await.committed);
    let error = storage
        .append_upload(&upload_id, Bytes::from_static(b"more"))
        .await
        .unwrap_err();

    assert!(
        matches!(error, OciStorageError::BlobUploadInvalidContent(_)),
        "{error}"
    );
    finish_and_check(&fixture, &upload_id, b"some bytes").await;
}

/// A state written before tails had names of their own holds its tail at its offset.
#[tokio::test]
async fn a_tail_without_a_name_is_at_its_offset() {
    let fixture = fixture(Backend::Memory);
    let storage = &fixture.storage;
    let upload_id = start(storage).await;
    patch(storage, &upload_id, b"some").await;
    let tail = Path::from(tails(&fixture, &upload_id).await.remove(0));
    let at_its_offset = storage.upload_tail_key(&upload_id, "4");
    fixture.raw.rename(&tail, &at_its_offset).await.unwrap();
    edit_state(&fixture, &upload_id, |state| {
        let tail = state["phase"]["tail"].as_object_mut().unwrap();
        tail.remove("name");
    })
    .await;

    assert!(patch(storage, &upload_id, b" bytes").await.committed);

    assert!(!fixture.raw_exists(&at_its_offset).await, "it is replaced");
    finish_and_check(&fixture, &upload_id, b"some bytes").await;
}

/// A session whose hash state another build wrote is unknown, so the client
/// starts the blob again.
#[tokio::test]
async fn a_hash_state_this_binary_cannot_read_makes_the_session_unknown() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    patch(&fixture.storage, &upload_id, b"some bytes").await;
    edit_state(&fixture, &upload_id, |state| {
        state["phase"]["hash"]["tag"] = "sha256/another-build".into();
    })
    .await;

    for error in [
        fixture
            .storage
            .append_upload(&upload_id, Bytes::from_static(b"more"))
            .await
            .unwrap_err(),
        fixture
            .storage
            .complete_upload(&upload_id, &Digest::from_sha256_bytes(b"some bytes"))
            .await
            .unwrap_err(),
    ] {
        assert!(
            matches!(error, OciStorageError::UploadNotFound(_)),
            "{error}"
        );
    }
}

/// A session in the old layout is unknown to a PATCH and a PUT, and the sweep removes it.
#[tokio::test]
async fn an_old_layout_session_is_unknown_and_swept() {
    let fixture = fixture(Backend::Memory);
    let upload_id = UploadId::new();
    let prefix = fixture.storage.upload_prefix(&upload_id);
    fixture
        .raw
        .put(
            &prefix.clone().join("state.json"),
            format!(r#"{{"repository":"{PROJECT}","created_at":0}}"#).into(),
        )
        .await
        .unwrap();
    fixture
        .raw
        .put(
            &prefix
                .clone()
                .join("chunks")
                .join("00000000000000000001_chunk"),
            Bytes::from_static(b"old bytes").into(),
        )
        .await
        .unwrap();

    let appended = fixture
        .storage
        .append_upload(&upload_id, Bytes::from_static(b"new bytes"))
        .await
        .unwrap_err();
    let finished = fixture
        .storage
        .complete_upload(&upload_id, &Digest::from_sha256_bytes(b"old bytes"))
        .await
        .unwrap_err();
    for error in [appended, finished] {
        assert!(
            matches!(error, OciStorageError::UploadNotFound(_)),
            "{error}"
        );
    }

    sweep_stale(&fixture).await;
    assert_session_gone(&fixture, &upload_id).await;
}

/// The sweep aborts the staging and the destination uploads by their saved IDs,
/// then deletes the staging object and the tails, and the states last.
#[tokio::test]
async fn the_sweep_aborts_both_saved_uploads_and_deletes_states_last() {
    let (fixture, upload_id, blob) = crash_in_finalize(Backend::Memory, Crash::Before, |call| {
        matches!(call, Call::Rename(..))
    })
    .await;
    let session = fixture.storage.uploads().load(&upload_id).await.unwrap();
    let Phase::Promoting(promotion) = session.state().phase.clone() else {
        panic!("{:?}", session.state().phase);
    };
    let destination = "a-destination-upload".to_owned();
    let mut state = session.state().clone();
    state.phase = Phase::Promoting(Promotion {
        destination: Some(destination.clone()),
        ..promotion
    });
    let staging = state.upload.clone().unwrap();
    fixture
        .storage
        .uploads()
        .commit(&session, state)
        .await
        .unwrap()
        .unwrap();
    drop(session);
    fixture.faults.clear_calls();

    sweep_stale(&fixture).await;

    let calls = fixture.faults.calls();
    let aborts: Vec<&Call> = calls
        .iter()
        .filter(|call| matches!(call, Call::Abort(..)))
        .collect();
    assert_eq!(
        aborts,
        [
            &Call::Abort(
                fixture.storage.upload_data_key(&upload_id).to_string(),
                staging
            ),
            &Call::Abort(fixture.blob_key(&blob).to_string(), destination),
        ]
    );
    let deletes: Vec<String> = calls
        .iter()
        .filter_map(|call| {
            if let Call::Delete(key) = call {
                Some(key.clone())
            } else {
                None
            }
        })
        .collect();
    let states = fixture.storage.upload_states_prefix(&upload_id).to_string();
    let first_state = deletes
        .iter()
        .position(|key| key.starts_with(&states))
        .unwrap();
    assert!(
        deletes[..first_state].contains(&fixture.storage.upload_data_key(&upload_id).to_string()),
        "the staging object goes before any state: {deletes:?}"
    );
    assert!(
        deletes[first_state..]
            .iter()
            .all(|key| key.starts_with(&states)),
        "the states go last: {deletes:?}"
    );
    assert!(
        deletes[first_state..].is_sorted(),
        "the states go in generation order: {deletes:?}"
    );
    assert_session_gone(&fixture, &upload_id).await;
}

/// A request that comes while the sweep removes its session learns that the session is unknown,
/// before it sends bytes that the sweep would take from it.
#[tokio::test(start_paused = true)]
async fn a_request_waits_while_the_sweep_removes_its_session() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let gate = fixture.faults.hold_reads("/states/");
    let states = fixture.storage.upload_states_prefix(&upload_id);
    let looks = Call::List(states.to_string());

    let ((), size, ()) = tokio::join!(
        sweep_stale(&fixture),
        async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            fixture.storage.get_upload_size(&upload_id).await
        },
        async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert!(
                !fixture.faults.calls().contains(&looks),
                "the request waits"
            );
            gate.add_permits(1);
        }
    );

    assert!(
        matches!(size, Err(OciStorageError::UploadNotFound(_))),
        "{size:?}"
    );
    assert_session_gone(&fixture, &upload_id).await;
}

/// A sweep that cannot delete the staging object keeps every state, so the next
/// sweep still finds the session and deletes the rest.
#[tokio::test]
async fn a_sweep_that_cannot_delete_the_staging_object_keeps_the_states() {
    let (fixture, upload_id, _blob) = crash_in_finalize(Backend::Memory, Crash::Before, |call| {
        matches!(call, Call::Rename(..))
    })
    .await;
    let staging = Call::Delete(fixture.storage.upload_data_key(&upload_id).to_string());
    fixture
        .faults
        .crash(Crash::Once, 1, move |call| *call == staging);

    sweep_stale(&fixture).await;

    let states = fixture.storage.upload_states_prefix(&upload_id);
    assert!(
        !fixture.raw_objects(&states).await.is_empty(),
        "the states stay"
    );
    sweep_stale(&fixture).await;
    assert_session_gone(&fixture, &upload_id).await;
}

/// A PATCH that finds the buffer pool empty waits for a part to finish, and then
/// finishes: none fails for want of memory.
#[tokio::test]
async fn a_patch_waits_for_a_buffer_and_finishes_once_one_frees() {
    let fixture = fixture(Backend::Memory);
    let first = start(&fixture.storage).await;
    let second = start(&fixture.storage).await;
    let gate = fixture.faults.hold_parts();

    let (filling, waiting) = (blob_bytes(PART), blob_bytes(HALF_PART));
    let mut filling = std::pin::pin!(patch(&fixture.storage, &first, &filling));
    let mut waiting = std::pin::pin!(patch(&fixture.storage, &second, &waiting));

    // The first fills the only buffer and holds it while its part uploads.
    let held = tokio::time::timeout(
        Duration::from_millis(200),
        futures::future::select(&mut filling, &mut waiting),
    )
    .await;
    assert!(
        held.is_err(),
        "the second PATCH waits while the first holds the only buffer"
    );

    gate.add_permits(1);
    let (filled, waited) = tokio::time::timeout(
        Duration::from_secs(10),
        futures::future::join(filling, waiting),
    )
    .await
    .expect("a part that finishes gives its buffer back");
    assert!(filled.committed && waited.committed);
    assert_eq!(waited.offset, HALF_PART as u64);
}

/// A part whose upload fails gives its buffer back, so the next request finishes.
#[tokio::test]
async fn a_failed_part_gives_its_buffer_back() {
    let fixture = fixture(Backend::Memory);
    let failing = start(&fixture.storage).await;
    let next = start(&fixture.storage).await;
    fixture
        .faults
        .crash(Crash::Before, 1, |call| matches!(call, Call::PutPart(..)));
    fixture
        .storage
        .append_upload(&failing, blob_bytes(PART).into())
        .await
        .unwrap_err();
    fixture.faults.recover();

    let appended = tokio::time::timeout(
        Duration::from_secs(5),
        patch(&fixture.storage, &next, &blob_bytes(HALF_PART)),
    )
    .await
    .expect("the failed part's buffer is back in the pool");

    assert!(appended.committed);
}

// ==================== Part memory ====================

/// A part copies the bytes out of each frame as it comes, so it keeps no frame, nor the
/// read buffer that the frame is a slice of, and the parts and the tail hold the right bytes.
#[tokio::test]
async fn a_part_keeps_no_frame_of_its_body() {
    struct ReadBuffer {
        bytes: [u8; 64],
        live: Arc<AtomicUsize>,
    }

    impl AsRef<[u8]> for ReadBuffer {
        fn as_ref(&self) -> &[u8] {
            &self.bytes
        }
    }

    impl Drop for ReadBuffer {
        fn drop(&mut self) {
            self.live.fetch_sub(1, Ordering::SeqCst);
        }
    }

    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let session = fixture.storage.uploads().load(&upload_id).await.unwrap();
    let blob = blob_bytes(2 * PART + HALF_PART);
    let live = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let frames = stream::iter(blob.clone()).map(|byte| {
        most.fetch_max(live.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        let buffer = ReadBuffer {
            bytes: [byte; 64],
            live: Arc::clone(&live),
        };
        Ok::<_, Infallible>(Bytes::from_owner(buffer).slice(..1))
    });

    let appended = fixture
        .storage
        .append_upload_body(session, UploadOwner::Unclaimed, frames)
        .await
        .unwrap();

    assert!(appended.committed);
    assert_eq!(
        most.load(Ordering::SeqCst),
        1,
        "the most frames alive at once"
    );
    finish_and_check(&fixture, &upload_id, &blob).await;
}

// ==================== Manifest deletes ====================

/// A delete by digest whose tag delete fails fails too, and leaves the tag and the manifest.
#[tokio::test]
async fn a_delete_by_digest_whose_tag_delete_fails_fails() {
    let fixture = fixture(Backend::Memory);
    let project = project();
    let tag: Tag = "v1".parse().unwrap();
    let digest = push_manifest(&fixture.storage, &tag).await;
    let tag_delete = Call::Delete(fixture.storage.tag_key(&project, tag.as_str()).to_string());
    fixture
        .faults
        .crash(Crash::Once, 1, move |call| *call == tag_delete);

    fixture
        .storage
        .delete_manifest(&project, &digest)
        .await
        .unwrap_err();

    assert_eq!(
        fixture.storage.resolve_tag(&project, &tag).await.unwrap(),
        digest
    );
    assert!(manifest_exists(&fixture.storage, &digest).await);
}

/// A delete that comes while a push of its digest runs waits for its end, and so deletes the whole
/// image, with the tag that the push writes last.
#[tokio::test]
async fn a_delete_waits_for_a_push_of_its_digest() {
    let fixture = fixture(Backend::Memory);
    let (storage, project) = (&fixture.storage, project());
    let tag: Tag = "v1".parse().unwrap();
    let digest = push_manifest(storage, &tag).await;

    let gate = fixture.faults.hold_puts("/tags/");
    let (_pushed, deleted, ()) = tokio::join!(
        push_manifest(storage, &tag),
        storage.delete_manifest(&project, &digest),
        async { gate.add_permits(1) },
    );
    deleted.unwrap();

    storage.resolve_tag(&project, &tag).await.unwrap_err();
    assert!(!manifest_exists(storage, &digest).await);
}

/// A push that comes while a delete of its digest runs waits for its end, and so stores the whole
/// image again, with the manifest that the delete takes away last.
#[tokio::test]
async fn a_push_waits_for_a_delete_of_its_digest() {
    let fixture = fixture(Backend::Memory);
    let (storage, project) = (&fixture.storage, project());
    let tag: Tag = "v1".parse().unwrap();
    let digest = push_manifest(storage, &tag).await;

    let gate = fixture.faults.hold_reads("/manifests/");
    let (deleted, _pushed, ()) = tokio::join!(
        storage.delete_manifest(&project, &digest),
        push_manifest(storage, &tag),
        async { gate.add_permits(1) },
    );
    deleted.unwrap();

    let resolved = storage.resolve_tag(&project, &tag).await;
    assert_eq!(resolved.unwrap(), digest);
    assert!(manifest_exists(storage, &digest).await);
}

// ==================== The fill deadline ====================

/// Parts that fill slowly but each within the deadline succeed, though the whole
/// body takes longer than one deadline.
#[tokio::test(start_paused = true)]
async fn parts_that_fill_slowly_within_the_deadline_succeed() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let session = fixture.storage.uploads().load(&upload_id).await.unwrap();
    let slow = slowly(&blob_bytes(2 * PART), HALF_PART, Duration::from_mins(2));
    let began = tokio::time::Instant::now();

    let appended = fixture
        .storage
        .append_upload_body(session, UploadOwner::Unclaimed, slow)
        .await
        .unwrap();

    assert!(appended.committed);
    assert_eq!(appended.offset, 2 * PART as u64);
    assert!(
        began.elapsed() > FILL_DEADLINE,
        "the whole body outlasts one deadline"
    );
    assert_eq!(fixture.puts_under("/tail/"), 0, "no byte is past the parts");
}

/// The time a full part spends on its way to storage, and the time a request
/// waits for a buffer, count against no deadline: a part's deadline starts when it
/// takes its buffer.
#[tokio::test(start_paused = true)]
async fn a_slow_part_upload_counts_against_no_deadline() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let session = fixture.storage.uploads().load(&upload_id).await.unwrap();
    let gate = fixture.faults.hold_parts();
    let blob = blob_bytes(2 * PART + HALF_PART);
    let body = slowly(&blob, HALF_PART, Duration::from_mins(1));
    let release = async {
        tokio::time::sleep(Duration::from_mins(10)).await;
        gate.add_permits(2);
    };

    let (appended, ()) = tokio::join!(
        fixture
            .storage
            .append_upload_body(session, UploadOwner::Unclaimed, body),
        release
    );

    let appended = appended.unwrap();
    assert!(appended.committed);
    assert_eq!(appended.offset, blob.len() as u64);
}

/// A part that starts from a committed tail reads the tail back from storage
/// first. The deadline covers only the fill from the request body, so it starts
/// once the read-back ends.
#[tokio::test(start_paused = true)]
async fn a_slow_tail_read_back_counts_against_no_deadline() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(PART);
    assert!(
        patch(&fixture.storage, &upload_id, &blob[..HALF_PART])
            .await
            .committed
    );
    let gate = fixture.faults.hold_reads("/tail/");
    let session = fixture.storage.uploads().load(&upload_id).await.unwrap();
    // The first frame takes the buffer and reads the tail back; the second fills the part.
    let (first, rest) = blob[HALF_PART..].split_at(1);
    let frames = [Bytes::copy_from_slice(first), Bytes::copy_from_slice(rest)];
    let body = stream::iter(frames)
        .enumerate()
        .then(|(index, frame)| async move {
            if index > 0 {
                tokio::time::sleep(Duration::from_mins(2)).await;
            }
            Ok::<_, Infallible>(frame)
        });
    let release = async {
        tokio::time::sleep(Duration::from_mins(4)).await;
        gate.add_permits(1);
    };
    let began = tokio::time::Instant::now();

    let (appended, ()) = tokio::time::timeout(Duration::from_mins(20), async {
        tokio::join!(
            fixture
                .storage
                .append_upload_body(session, UploadOwner::Unclaimed, body),
            release
        )
    })
    .await
    .expect("the read-back is released");

    let appended = appended.unwrap();
    assert!(appended.committed);
    assert_eq!(appended.offset, PART as u64);
    assert!(
        began.elapsed() > FILL_DEADLINE,
        "the part fills later than one deadline after it took its buffer"
    );
}

/// A part whose frames each come well within the deadline, but which does not
/// fill within it, fails: the deadline is for the part, not for each frame.
#[tokio::test(start_paused = true)]
async fn a_part_that_trickles_past_the_deadline_fails() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let session = fixture.storage.uploads().load(&upload_id).await.unwrap();
    let trickle = slowly(&blob_bytes(PART), 2, Duration::from_mins(1));

    let failed = tokio::time::timeout(
        Duration::from_mins(20),
        fixture
            .storage
            .append_upload_body(session, UploadOwner::Unclaimed, trickle),
    )
    .await
    .expect("the part fails at its deadline");

    let Err(UploadWriteError::Storage(error)) = failed else {
        panic!("{failed:?}");
    };
    assert_eq!(
        error.status_code(),
        http::StatusCode::REQUEST_TIMEOUT,
        "{error}"
    );
    assert_eq!(
        fixture.storage.get_upload_size(&upload_id).await.unwrap(),
        0,
        "the request commits nothing"
    );
}

// ==================== The shares of the pool ====================

/// A part that got no byte for a while gives its buffer to a request that waits, even in a
/// pool of one part, and goes on from the bytes it had once more of them come.
#[tokio::test(start_paused = true)]
async fn a_silent_part_makes_room_and_goes_on() {
    let fixture = fixture(Backend::Memory);
    let silent = start(&fixture.storage).await;
    let blob = blob_bytes(PART);
    let began = tokio::time::Instant::now();

    let (resumed, ()) = tokio::join!(
        append_body(
            &fixture.storage,
            &silent,
            organization(1),
            silent_inside(&blob, Duration::from_mins(4))
        ),
        async {
            upload(&fixture.storage, organization(2), HALF_PART)
                .await
                .unwrap();
            assert_about(began.elapsed(), RECALL_AFTER);
        }
    );

    assert!(resumed.unwrap().committed);
    assert_no_recalled_bytes(&fixture, &silent).await;
    finish_and_check(&fixture, &silent, &blob).await;
}

/// A part that makes room holds its bytes in memory until storage has them, so the request
/// that waits gets the buffer only then.
#[tokio::test(start_paused = true)]
async fn a_part_that_makes_room_keeps_its_buffer_until_its_bytes_are_stored() {
    const STORED_AFTER: Duration = Duration::from_mins(1);

    let fixture = fixture(Backend::Memory);
    let gate = fixture.faults.hold_puts("/recalled/");
    let silent = start(&fixture.storage).await;
    let blob = blob_bytes(PART);
    let began = tokio::time::Instant::now();

    let (resumed, (), ()) = tokio::join!(
        append_body(
            &fixture.storage,
            &silent,
            organization(1),
            silent_inside(&blob, Duration::from_mins(4))
        ),
        async {
            upload(&fixture.storage, organization(2), HALF_PART)
                .await
                .unwrap();
            assert_about(began.elapsed(), STORED_AFTER);
        },
        async {
            tokio::time::sleep(STORED_AFTER).await;
            gate.add_permits(1);
        }
    );

    assert!(resumed.unwrap().committed);
    finish_and_check(&fixture, &silent, &blob).await;
}

/// A request reads stored bytes back into memory, so it waits for a buffer before it does.
#[tokio::test(start_paused = true)]
async fn a_request_takes_a_buffer_before_it_reads_a_tail_back() {
    let fixture = fixture(Backend::Memory);
    let storage = &fixture.storage;
    let upload_id = start(storage).await;
    let blob = blob_bytes(PART);
    patch(storage, &upload_id, &blob[..HALF_PART]).await;
    let reads = Call::Get(tails(&fixture, &upload_id).await.remove(0));
    let held = storage.buffers.take(organization(2), PART as u64).await;

    let (appended, ()) = tokio::join!(patch(storage, &upload_id, &blob[HALF_PART..]), async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(
            !fixture.faults.calls().contains(&reads),
            "the request waits"
        );
        drop(held);
    });

    assert!(appended.committed);
    assert!(fixture.faults.calls().contains(&reads));
    finish_and_check(&fixture, &upload_id, &blob).await;
}

/// The bytes of a part that made room are in no committed state. The sweep leaves them for the
/// request that goes on from them, however old its session is.
async fn a_sweep_leaves_the_bytes_of_a_part_that_made_room(backend: Backend) {
    let fixture = fixture(backend);
    let storage = &fixture.storage;
    let slow = start(storage).await;
    let blob = blob_bytes(2 * PART);
    let (first, rest) = blob.split_at(PART + HALF_PART);
    let body = ends_late(first).chain(stream::iter([Ok(Bytes::copy_from_slice(rest))]));

    let (appended, ()) = tokio::join!(append_body(storage, &slow, organization(1), body), async {
        // The slow part has its buffer by then.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let ended = start(storage).await;
        let bytes = stream::iter([Ok(Bytes::from(blob_bytes(HALF_PART)))]);
        append_body(storage, &ended, organization(2), bytes)
            .await
            .unwrap();
        assert_eq!(fixture.recalls_of(&slow), 1, "the slow part made room");

        sweep_stale(&fixture).await;

        assert_session_gone(&fixture, &ended).await;
    });

    assert!(appended.unwrap().committed);
    finish_and_check(&fixture, &slow, &blob).await;
}

#[tokio::test(start_paused = true)]
async fn a_sweep_leaves_the_bytes_of_a_part_that_made_room_in_memory() {
    a_sweep_leaves_the_bytes_of_a_part_that_made_room(Backend::Memory).await;
}

#[tokio::test(start_paused = true)]
async fn a_sweep_leaves_the_bytes_of_a_part_that_made_room_on_disk() {
    a_sweep_leaves_the_bytes_of_a_part_that_made_room(Backend::File).await;
}

/// A part that made room takes nothing from a request that commits at the same offset, though
/// it then loses the commit to it.
#[tokio::test(start_paused = true)]
async fn a_part_that_made_room_leaves_a_tail_at_its_offset() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(HALF_PART);
    let ready = stream::iter([Ok(Bytes::from(blob.clone()))]);

    let (loser, winner) = tokio::join!(
        append_body(
            &fixture.storage,
            &upload_id,
            organization(1),
            silent_inside(&blob_bytes(PART), Duration::from_mins(4))
        ),
        append_body(&fixture.storage, &upload_id, organization(1), ready),
    );

    assert!(winner.unwrap().committed);
    let loser = loser.unwrap();
    assert!(!loser.committed);
    assert_eq!(loser.offset, blob.len() as u64);
    assert_eq!(
        fixture.recalls_of(&upload_id),
        1,
        "the first part made room"
    );
    finish_and_check(&fixture, &upload_id, &blob).await;
}

/// Two requests of one session whose parts both made room each go on from their own bytes. One
/// of them commits, and the session holds the bytes of that one.
#[tokio::test(start_paused = true)]
async fn two_parts_of_one_session_that_made_room_keep_their_own_bytes() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let (one, other) = (blob_bytes(PART), vec![b'x'; PART]);
    let push = |blob: &[u8]| {
        append_body(
            &fixture.storage,
            &upload_id,
            organization(1),
            silent_inside(blob, Duration::from_mins(4)),
        )
    };

    let (first, second, ()) = tokio::join!(push(&one), push(&other), async {
        // The first part made room for the second by then, and the second makes room for this.
        tokio::time::sleep(Duration::from_secs(10)).await;
        upload(&fixture.storage, organization(1), HALF_PART)
            .await
            .unwrap();
        assert_eq!(fixture.recalls_of(&upload_id), 2, "both parts made room");
    });

    let committed = match (first.unwrap().committed, second.unwrap().committed) {
        (true, false) => one,
        (false, true) => other,
        both => panic!("not one commit: {both:?}"),
    };
    finish_and_check(&fixture, &upload_id, &committed).await;
}

/// A body that ends once its part gave its buffer away commits the bytes that it had.
#[tokio::test(start_paused = true)]
async fn a_body_that_ends_after_its_part_made_room_commits_its_bytes() {
    let fixture = fixture(Backend::Memory);
    let silent = start(&fixture.storage).await;
    let blob = blob_bytes(HALF_PART);

    let (appended, waited) = tokio::join!(
        append_body(&fixture.storage, &silent, organization(1), ends_late(&blob)),
        upload(&fixture.storage, organization(2), HALF_PART),
    );

    assert_eq!(appended.unwrap().offset, blob.len() as u64);
    waited.unwrap();
    assert_eq!(fixture.recalls_of(&silent), 1, "the part made room");
    assert_no_recalled_bytes(&fixture, &silent).await;
    finish_and_check(&fixture, &silent, &blob).await;
}

/// A finish whose body ends once its part gave its buffer away stores the whole blob.
#[tokio::test(start_paused = true)]
async fn a_finish_that_ends_after_its_part_made_room_stores_the_blob() {
    let fixture = fixture(Backend::Memory);
    let storage = &fixture.storage;
    let silent = start(storage).await;
    let blob = blob_bytes(PART + HALF_PART);
    let digest = Digest::from_sha256_bytes(&blob);
    let session = storage.uploads().load(&silent).await.unwrap();

    let (completed, waited) = tokio::join!(
        storage.complete_upload_body(session, organization(1), &digest, ends_late(&blob)),
        upload(storage, organization(2), HALF_PART),
    );

    completed.unwrap();
    waited.unwrap();
    assert_eq!(fixture.recalls_of(&silent), 1, "the part made room");
    assert_blob(&fixture, &blob).await;
    assert_session_gone(&fixture, &silent).await;
}

/// A request that ends before its first byte leaves the committed tail for the next one.
#[tokio::test]
async fn a_request_without_bytes_keeps_the_committed_tail() {
    let fixture = fixture(Backend::Memory);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(HALF_PART);
    patch(&fixture.storage, &upload_id, &blob).await;

    let appended = patch(&fixture.storage, &upload_id, &[]).await;

    assert_eq!(appended.offset, blob.len() as u64);
    finish_and_check(&fixture, &upload_id, &blob).await;
}

/// A part that gave its buffer away and gets no more bytes fails its request at the deadline,
/// with an error that clients retry, and commits nothing.
#[tokio::test(start_paused = true)]
async fn a_part_that_made_room_and_stays_silent_fails() {
    let fixture = fixture(Backend::Memory);
    let silent = start(&fixture.storage).await;
    let empty = stream::repeat(Bytes::new()).then(|frame| async move {
        tokio::time::sleep(Duration::from_mins(1)).await;
        Ok(frame)
    });
    let body = stream::iter([Ok(Bytes::from(blob_bytes(HALF_PART)))]).chain(empty);

    let (failed, waited) = tokio::time::timeout(Duration::from_mins(10), async {
        tokio::join!(
            append_body(&fixture.storage, &silent, organization(1), body),
            upload(&fixture.storage, organization(2), HALF_PART),
        )
    })
    .await
    .expect("the silent part fails at its deadline");

    waited.unwrap();
    let Err(UploadWriteError::Storage(error)) = failed else {
        panic!("{failed:?}");
    };
    assert_eq!(
        error.status_code(),
        http::StatusCode::REQUEST_TIMEOUT,
        "{error}"
    );
    assert_eq!(
        fixture.storage.get_upload_size(&silent).await.unwrap(),
        0,
        "the request commits nothing"
    );
    assert_no_recalled_bytes(&fixture, &silent).await;
}

/// A part that stalls gives its buffer back at once, though its request ends only when the
/// parts before it are stored.
#[tokio::test(start_paused = true)]
async fn a_part_that_stalls_gives_its_buffer_back_before_its_request_ends() {
    let fixture = fixture_with_pool(2);
    let gate = fixture.faults.hold_parts();
    let stalled = start(&fixture.storage).await;
    let blob = blob_bytes(PART + HALF_PART);
    let body = stream::iter([Ok(Bytes::from(blob))]).chain(stream::pending());

    let (failed, ()) = tokio::join!(
        append_body(&fixture.storage, &stalled, organization(1), body),
        async {
            tokio::time::sleep(FILL_DEADLINE + Duration::from_secs(1)).await;
            // The full part still holds the other buffer.
            let waited = tokio::time::timeout(
                Duration::from_secs(1),
                upload(&fixture.storage, organization(2), HALF_PART),
            );
            waited
                .await
                .expect("the stalled part's buffer is back in the pool")
                .unwrap();
            gate.add_permits(1);
        }
    );

    assert!(
        matches!(
            failed,
            Err(UploadWriteError::Storage(OciStorageError::PartStalled(_)))
        ),
        "{failed:?}"
    );
}

/// The requests of one connection can keep each other's bytes from arriving while one of them
/// waits for a buffer, so an owner's uploads take the whole pool while no other owner waits.
#[tokio::test(start_paused = true)]
async fn no_upload_waits_while_the_pool_has_room() {
    for parts in [1, 2, 4, 32] {
        let fixture = fixture_with_pool(parts);
        let all_hold_a_buffer = Barrier::new(parts);
        let began = tokio::time::Instant::now();

        let uploads = std::iter::repeat_with(|| async {
            let upload_id = start(&fixture.storage).await;
            let rest = stream::once(async {
                all_hold_a_buffer.wait().await;
                Ok(Bytes::from(blob_bytes(PART)))
            });
            let body = stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"1"))]).chain(rest);
            append_body(&fixture.storage, &upload_id, organization(1), body).await
        });

        for appended in futures::future::join_all(uploads.take(parts)).await {
            assert!(appended.unwrap().committed);
        }
        assert_eq!(began.elapsed(), Duration::ZERO);
    }
}

/// One owner's uploads that trickle fill the pool. Another owner's uploads take the buffer of
/// just one, since that is enough for them all. Two parts are the smallest pool in which an
/// owner can be past its share.
#[tokio::test(start_paused = true)]
async fn an_owner_past_its_share_gives_a_buffer_to_another_owner() {
    for owner in [organization(1), UploadOwner::Unclaimed] {
        for parts in [2, 4, 8] {
            let fixture = fixture_with_pool(parts);
            let trickling = std::iter::repeat_with(|| trickle(&fixture.storage, owner));
            let trickling = futures::future::join_all(trickling.take(parts));
            let began = tokio::time::Instant::now();

            let others = std::iter::repeat_with(|| {
                upload(&fixture.storage, organization(2), 4 * PART + HALF_PART)
            });
            let others = futures::future::join_all(others.take(4));
            let Either::Right((uploaded, trickling)) =
                futures::future::select(trickling, others).await
            else {
                panic!("the uploads wait for each of {owner:?} in a pool of {parts} parts");
            };

            for appended in uploaded {
                assert!(appended.unwrap().committed);
            }
            assert_about(began.elapsed(), RECALL_AFTER);
            assert_eq!(fixture.recalls(), 1, "one trickling part made room");
            drop(trickling);
        }
    }
}

/// A slow client's upload of many parts keeps each buffer until its part is full, though that
/// takes longer than a part keeps its buffer past its owner's share, while others wait for all
/// of that time.
#[tokio::test(start_paused = true)]
async fn a_slow_upload_within_its_share_ends_while_others_wait() {
    const EVERY: Duration = Duration::from_secs(20);

    let fixture = fixture_with_pool(4);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(16 * PART + HALF_PART);
    let trickling = std::iter::repeat_with(|| {
        stream::repeat(()).for_each(|()| trickle(&fixture.storage, UploadOwner::Unclaimed))
    });
    let trickling = futures::future::join_all(trickling.take(8));
    let slow = slowly(&blob, 4, EVERY);
    let slow = std::pin::pin!(append_body(
        &fixture.storage,
        &upload_id,
        organization(1),
        slow
    ));
    let began = tokio::time::Instant::now();

    let Either::Right((appended, trickling)) = futures::future::select(trickling, slow).await
    else {
        panic!("the trickling uploads never end");
    };

    assert!(appended.unwrap().committed);
    let frames = EVERY * 66;
    // Each of the 17 parts waits no longer than another part keeps its buffer.
    assert!(
        began.elapsed() < frames + (RECALL_AFTER + Duration::from_secs(1)) * 17,
        "{:?}",
        began.elapsed()
    );
    assert_eq!(fixture.recalls_of(&upload_id), 0, "no part made room");
    drop(trickling);
    finish_and_check(&fixture, &upload_id, &blob).await;
}

/// A part that fills slowly keeps its buffer from the requests that wait while its owner is
/// within its share. Its owner's parts on their way to storage count for no share, since the
/// owner cannot make them faster.
#[tokio::test(start_paused = true)]
async fn a_slow_part_within_its_share_keeps_its_buffer() {
    let fixture = fixture_with_pool(2);
    let gate = fixture.faults.hold_parts();
    let slow = start(&fixture.storage).await;
    let blob = blob_bytes(PART);

    let (stored, filled, waited, ()) = tokio::join!(
        upload(&fixture.storage, organization(1), PART),
        append_body(
            &fixture.storage,
            &slow,
            organization(1),
            slowly(&blob, 4, Duration::from_secs(25))
        ),
        async {
            // The slow part has its first bytes, and so its buffer, after 25 seconds.
            tokio::time::sleep(Duration::from_secs(26)).await;
            upload(&fixture.storage, organization(2), PART).await
        },
        async {
            tokio::time::sleep(Duration::from_secs(90)).await;
            gate.add_permits(3);
        }
    );

    stored.unwrap();
    waited.unwrap();
    assert!(filled.unwrap().committed);
    assert_eq!(fixture.recalls(), 0, "no part made room");
}

/// A part on its way to storage gives its buffer back by itself, so a request that waits for
/// its owner's part takes no buffer from another upload, however slow the storage is.
#[tokio::test(start_paused = true)]
async fn a_request_waits_for_a_part_on_its_way_to_storage() {
    let fixture = fixture_with_pool(2);
    let gate = fixture.faults.hold_parts();
    let silent = start(&fixture.storage).await;
    let blob = blob_bytes(PART);

    let (resumed, stored, waited, ()) = tokio::join!(
        append_body(
            &fixture.storage,
            &silent,
            organization(1),
            silent_inside(&blob, Duration::from_mins(4))
        ),
        async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            upload(&fixture.storage, organization(1), PART).await
        },
        async {
            tokio::time::sleep(Duration::from_secs(21)).await;
            upload(&fixture.storage, organization(1), PART).await
        },
        async {
            tokio::time::sleep(Duration::from_mins(3)).await;
            gate.add_permits(3);
        }
    );

    assert!(resumed.unwrap().committed);
    stored.unwrap();
    waited.unwrap();
    assert_eq!(fixture.recalls(), 0, "no part made room");
}

/// A slow client's push ends at its first try and holds the right bytes, though its owner is
/// past its share, each part fills for longer than such a part keeps its buffer, and another
/// owner's short uploads keep coming.
#[tokio::test(start_paused = true)]
async fn a_slow_push_past_its_share_ends_while_others_upload() {
    const LAYER_PARTS: usize = 16;
    const PART_FILLS_IN: Duration = Duration::from_secs(40);

    // The smallest pool with four whole shares, and the default one. A byte arrives every 625
    // milliseconds, so that no part is ever silent, or every 2.5 seconds.
    for (parts, layers, part_size) in [(4, 5, 64), (32, 40, 64), (4, 5, 16), (32, 40, 16)] {
        let mut fixture = fixture_with_pool(parts);
        fixture.storage.chunk_size = part_size;
        let blob = blob_bytes(LAYER_PARTS * part_size);
        let every = PART_FILLS_IN / u32::try_from(part_size).unwrap();
        let push = std::iter::repeat_with(|| async {
            let upload_id = start(&fixture.storage).await;
            append_body(
                &fixture.storage,
                &upload_id,
                organization(1),
                slowly(&blob, 1, every),
            )
            .await
            .unwrap();
            upload_id
        });
        let push = futures::future::join_all(push.take(layers));
        let others = std::pin::pin!(stream::repeat(()).for_each(|()| async {
            tokio::time::sleep(Duration::from_mins(1)).await;
            for _ in 0..5 {
                upload(&fixture.storage, organization(2), HALF_PART)
                    .await
                    .unwrap();
            }
        }));
        let began = tokio::time::Instant::now();

        let Either::Left((upload_ids, _others)) = futures::future::select(push, others).await
        else {
            panic!("the other uploads never end");
        };

        // By itself, the push needs 800 seconds: each buffer fills 20 times. The other uploads
        // are short, and add little to that.
        assert!(
            began.elapsed() < Duration::from_mins(15),
            "{:?}",
            began.elapsed()
        );
        for upload_id in upload_ids {
            finish_and_check(&fixture, &upload_id, &blob).await;
        }
    }
}

/// The unread bytes of the requests that wait for a buffer fill the window of their connection,
/// so no byte reaches the parts that hold one. The uploads still end, each at its first try.
#[tokio::test(start_paused = true)]
async fn uploads_over_one_connection_end_though_the_pool_has_too_few_buffers() {
    const UPLOADS: usize = 8;
    const WINDOW: usize = PART;
    // A window of bytes arrives each time a part that got none makes room, after 2 seconds at
    // most, and the uploads are 36 windows.
    const LONGEST: Duration = Duration::from_secs(72);

    let fixture = fixture_with_pool(4);
    let blob = blob_bytes(4 * PART + HALF_PART);
    let window = Semaphore::new(WINDOW);
    let (senders, bodies): (Vec<_>, Vec<_>) = std::iter::repeat_with(|| mpsc::channel(WINDOW))
        .take(UPLOADS)
        .unzip();
    let connection = async {
        for byte in blob.chunks(1) {
            for sender in &senders {
                window.acquire().await.unwrap().forget();
                let sent = sender.send(Bytes::copy_from_slice(byte)).await;
                sent.unwrap();
            }
        }
        drop(senders);
    };
    let uploads = bodies.into_iter().map(|body| async {
        let upload_id = start(&fixture.storage).await;
        let body = stream::unfold(body, |mut body| async {
            let byte = body.recv().await?;
            window.add_permits(1);
            Some((Ok(byte), body))
        });
        append_body(&fixture.storage, &upload_id, organization(1), body)
            .await
            .unwrap();
        upload_id
    });
    let began = tokio::time::Instant::now();

    let (upload_ids, ()) = tokio::join!(futures::future::join_all(uploads), connection);

    assert!(began.elapsed() < LONGEST, "{:?}", began.elapsed());
    for upload_id in upload_ids {
        finish_and_check(&fixture, &upload_id, &blob).await;
    }
}

// ==================== Helpers ====================

fn organization(n: u128) -> UploadOwner {
    UploadOwner::Organization(uuid::Uuid::from_u128(n).into())
}

/// A body that sends `blob` at once, and ends after a pause.
fn ends_late(blob: &[u8]) -> impl Stream<Item = Result<Bytes, Infallible>> + use<> {
    let end = stream::once(tokio::time::sleep(Duration::from_mins(4)))
        .filter_map(|()| std::future::ready(None));
    stream::iter([Ok(Bytes::copy_from_slice(blob))]).chain(end)
}

/// A body that sends half a part of `blob`, and the rest after a pause. The empty frames in
/// between are no bytes.
fn silent_inside(
    blob: &[u8],
    pause: Duration,
) -> impl Stream<Item = Result<Bytes, Infallible>> + use<> {
    let mut first = Bytes::copy_from_slice(blob);
    let rest = first.split_off(HALF_PART);
    let empty = stream::repeat(Bytes::new())
        .take(10)
        .then(move |frame| async move {
            tokio::time::sleep(pause / 10).await;
            frame
        });
    stream::iter([first])
        .chain(empty)
        .chain(stream::iter([rest]))
        .map(Ok)
}

/// A body that sends `bytes` in frames of `frame` bytes, with a pause before each.
fn slowly(
    bytes: &[u8],
    frame: usize,
    pause: Duration,
) -> impl Stream<Item = Result<Bytes, Infallible>> + use<> {
    let frames: Vec<Bytes> = bytes.chunks(frame).map(Bytes::copy_from_slice).collect();
    stream::iter(frames).then(move |frame| async move {
        tokio::time::sleep(pause).await;
        Ok(frame)
    })
}

/// Appends a body to an upload for an owner.
async fn append_body<S>(
    storage: &OciStorage,
    upload_id: &UploadId,
    owner: UploadOwner,
    body: S,
) -> Result<Appended, UploadWriteError<Infallible>>
where
    S: Stream<Item = Result<Bytes, Infallible>>,
{
    let session = storage.uploads().load(upload_id).await.unwrap();
    storage.append_upload_body(session, owner, body).await
}

/// Uploads a new blob of `size` bytes for an owner, all of them ready at once.
async fn upload(
    storage: &OciStorage,
    owner: UploadOwner,
    size: usize,
) -> Result<Appended, UploadWriteError<Infallible>> {
    let upload_id = start(storage).await;
    let body = stream::iter([Ok(Bytes::from(blob_bytes(size)))]);
    append_body(storage, &upload_id, owner, body).await
}

/// Sends an upload whose part never fills, though it gets a byte often enough to keep its
/// buffer from other owners, until it fails.
async fn trickle(storage: &OciStorage, owner: UploadOwner) {
    let upload_id = start(storage).await;
    let body = stream::iter([Ok(Bytes::from_static(b"1"))])
        .chain(slowly(&[1; PART - 2], 1, Duration::from_secs(20)))
        .chain(stream::pending());
    let ended = append_body(storage, &upload_id, owner, body).await;
    assert!(
        matches!(
            ended,
            Err(UploadWriteError::Storage(OciStorageError::PartStalled(_)))
        ),
        "{ended:?}"
    );
}

/// The paused clock moves in milliseconds, so a wait can end one late.
fn assert_about(elapsed: Duration, expected: Duration) {
    assert!(
        elapsed >= expected && elapsed < expected + Duration::from_secs(1),
        "{elapsed:?}, not {expected:?}"
    );
}

/// The bytes of the PATCH that commits before a crash
const FIRST_PATCH: usize = PART + HALF_PART;

/// A session with one PATCH committed, and a second that crashed before its commit.
async fn crash_mid_patch(backend: Backend) -> (Fixture, UploadId, Vec<u8>) {
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(4 * PART + HALF_PART);
    patch(&fixture.storage, &upload_id, &blob[..FIRST_PATCH]).await;

    fixture.faults.crash(Crash::Before, 1, Call::is_commit);
    let error = fixture
        .storage
        .append_upload(&upload_id, Bytes::copy_from_slice(&blob[FIRST_PATCH..]))
        .await
        .unwrap_err();
    assert!(error.to_string().contains(CRASHED), "{error}");
    assert!(
        fixture
            .faults
            .calls()
            .iter()
            .any(|call| matches!(call, Call::PutPart(_, 2))),
        "the lost PATCH uploaded its parts"
    );
    fixture.faults.recover();
    (fixture, upload_id, blob)
}

/// A session whose finalize crashed at the first call that `matches`.
async fn crash_in_finalize<F>(
    backend: Backend,
    crash: Crash,
    matches: F,
) -> (Fixture, UploadId, Vec<u8>)
where
    F: Fn(&Call) -> bool + Send + Sync + 'static,
{
    let fixture = fixture(backend);
    let upload_id = start(&fixture.storage).await;
    let blob = blob_bytes(2 * PART + HALF_PART);
    patch(&fixture.storage, &upload_id, &blob).await;

    fixture.faults.crash(crash, 1, matches);
    fixture
        .storage
        .complete_upload(&upload_id, &Digest::from_sha256_bytes(&blob))
        .await
        .unwrap_err();
    fixture.faults.recover();
    (fixture, upload_id, blob)
}

/// Pushes one manifest to the project's own repository under a tag, and returns its digest.
async fn push_manifest(storage: &OciStorage, tag: &Tag) -> Digest {
    let content = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "application/vnd.oci.image.config.v1+json",
            "digest": Digest::from_sha256_bytes(b"config").to_string(),
            "size": 6
        },
        "layers": []
    })
    .to_string();
    let manifest = bencher_json::oci::Manifest::from_bytes(content.as_bytes()).unwrap();
    storage
        .put_manifest(&project(), Bytes::from(content), Some(tag), &manifest)
        .await
        .unwrap()
}

async fn manifest_exists(storage: &OciStorage, digest: &Digest) -> bool {
    storage.manifest_exists(&project(), digest).await.unwrap()
}

/// Finishes the session, and checks the blob and that the session is gone.
async fn finish_and_check(fixture: &Fixture, upload_id: &UploadId, blob: &[u8]) {
    let digest = Digest::from_sha256_bytes(blob);
    let stored = fixture
        .storage
        .complete_upload(upload_id, &digest)
        .await
        .unwrap();
    assert_eq!(stored, digest);
    assert_blob(fixture, blob).await;
    assert_session_gone(fixture, upload_id).await;
}

async fn assert_blob(fixture: &Fixture, blob: &[u8]) {
    let stored = fixture
        .raw
        .get(&fixture.blob_key(blob))
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert!(stored == blob, "the digest key holds the blob's bytes");
}

async fn assert_no_blob(fixture: &Fixture, blob: &[u8]) {
    assert!(
        !fixture.raw_exists(&fixture.blob_key(blob)).await,
        "nothing at the digest key"
    );
}

/// Changes the session's newest state in storage, as another build would have written it.
async fn edit_state<F>(fixture: &Fixture, upload_id: &UploadId, edit: F)
where
    F: FnOnce(&mut serde_json::Value),
{
    let session = fixture.storage.uploads().load(upload_id).await.unwrap();
    let key = fixture
        .storage
        .upload_state_generation_key(upload_id, session.generation());
    let data = fixture.raw.get(&key).await.unwrap().bytes().await.unwrap();
    let mut state = serde_json::from_slice(&data).unwrap();
    edit(&mut state);
    let data = serde_json::to_vec(&state).unwrap();
    fixture.raw.put(&key, data.into()).await.unwrap();
}

/// The keys of the tails that the session holds.
async fn tails(fixture: &Fixture, upload_id: &UploadId) -> Vec<String> {
    let tails = fixture.storage.upload_prefix(upload_id).join("tail");
    fixture.raw_objects(&tails).await
}

async fn assert_session_gone(fixture: &Fixture, upload_id: &UploadId) {
    assert_eq!(
        fixture
            .raw_objects(&fixture.storage.upload_prefix(upload_id))
            .await,
        Vec::<String>::new(),
        "the session is gone"
    );
}

/// The bytes of a part that made room are deleted once its request has read them back or failed.
async fn assert_no_recalled_bytes(fixture: &Fixture, upload_id: &UploadId) {
    let recalled = fixture.storage.upload_prefix(upload_id).join("recalled");
    assert_eq!(fixture.raw_objects(&recalled).await, Vec::<String>::new());
}

/// Every object of the session is gone, and each saved upload was aborted.
async fn assert_swept(fixture: &Fixture, upload_id: &UploadId, uploads: &[MultipartId]) {
    assert_session_gone(fixture, upload_id).await;
    let staging = fixture.storage.upload_data_key(upload_id).to_string();
    for upload in uploads {
        assert!(
            fixture
                .faults
                .calls()
                .contains(&Call::Abort(staging.clone(), upload.clone())),
            "{upload} was aborted"
        );
    }
}

/// The staging upload the session's newest state saved.
async fn staging_upload(fixture: &Fixture, upload_id: &UploadId) -> MultipartId {
    fixture
        .storage
        .uploads()
        .load(upload_id)
        .await
        .unwrap()
        .state()
        .upload
        .clone()
        .unwrap()
}

/// Runs the sweep as if every session were long past the upload timeout.
async fn sweep_stale(fixture: &Fixture) {
    let mut sweeper = fixture.storage.sweeper();
    sweeper.clock = Clock::Custom(Arc::new(|| {
        DateTime::try_from(DateTime::TEST.timestamp() + 2 * 3600).unwrap()
    }));
    sweeper.sweep().await;
}

async fn start(storage: &OciStorage) -> UploadId {
    storage.start_upload(&project()).await.unwrap()
}

/// A PATCH whose body arrives in frames of 5 bytes, so frames straddle parts.
async fn patch(storage: &OciStorage, upload_id: &UploadId, bytes: &[u8]) -> Appended {
    patch_in_frames(storage, upload_id, bytes, 5).await
}

async fn patch_in_frames(
    storage: &OciStorage,
    upload_id: &UploadId,
    bytes: &[u8],
    frame: usize,
) -> Appended {
    let session = storage.uploads().load(upload_id).await.unwrap();
    append_in_frames(storage, session, bytes, frame).await
}

/// A PATCH from a session state loaded before it, as a slow request holds one.
async fn append(storage: &OciStorage, session: UploadSession, bytes: &[u8]) -> Appended {
    append_in_frames(storage, session, bytes, 5).await
}

async fn append_in_frames(
    storage: &OciStorage,
    session: UploadSession,
    bytes: &[u8],
    frame: usize,
) -> Appended {
    let frames: Vec<Result<Bytes, Infallible>> = bytes
        .chunks(frame)
        .map(|frame| Ok(Bytes::copy_from_slice(frame)))
        .collect();
    match storage
        .append_upload_body(session, UploadOwner::Unclaimed, stream::iter(frames))
        .await
    {
        Ok(appended) => appended,
        Err(UploadWriteError::Storage(error)) => panic!("{error}"),
        Err(UploadWriteError::Body(never)) => match never {},
    }
}

/// `len` bytes in a cycle of a prime length, so no part boundary lines up with it.
fn blob_bytes(len: usize) -> Vec<u8> {
    (0..251).cycle().take(len).collect()
}

fn project() -> ProjectUuid {
    PROJECT.parse().unwrap()
}

fn log() -> Logger {
    Logger::root(slog::Discard, slog::o!())
}

#[derive(Debug, Clone, Copy)]
enum Backend {
    Memory,
    File,
}

struct Fixture {
    storage: OciStorage,
    faults: Arc<Faults>,
    /// The store under the wrapper, which never fails
    raw: Arc<dyn ObjectStore>,
    _dir: Option<tempfile::TempDir>,
}

impl Fixture {
    fn blob_key(&self, blob: &[u8]) -> Path {
        self.storage
            .blob_key(&project(), &Digest::from_sha256_bytes(blob))
    }

    /// How many parts put their bytes into storage to make room.
    fn recalls(&self) -> usize {
        self.puts_under("/recalled/")
    }

    fn recalls_of(&self, upload_id: &UploadId) -> usize {
        self.puts_under(&format!("/{upload_id}/recalled/"))
    }

    fn puts_under(&self, infix: &str) -> usize {
        let calls = self.faults.calls();
        let puts = calls
            .iter()
            .filter(|call| matches!(call, Call::Put(key) if key.contains(infix)));
        puts.count()
    }

    async fn raw_exists(&self, key: &Path) -> bool {
        self.raw.head(key).await.is_ok()
    }

    async fn raw_objects(&self, prefix: &Path) -> Vec<String> {
        self.raw
            .list(Some(prefix))
            .map(|meta| meta.unwrap().location.to_string())
            .collect()
            .await
    }
}

/// A fixture whose buffer pool holds a number of parts, where [`fixture`]'s holds one.
fn fixture_with_pool(parts: usize) -> Fixture {
    let mut fixture = fixture(Backend::Memory);
    // The pool counts a part of any size under 1 KiB as 1 KiB.
    fixture.storage.buffers = BufferPool::new(parts as u64 * 1024, PART as u64);
    fixture
}

fn fixture(backend: Backend) -> Fixture {
    let (raw, multipart, dir): (Arc<dyn ObjectStore>, Arc<dyn MultipartStore>, _) = match backend {
        Backend::Memory => {
            let store = Arc::new(InMemory::new());
            (store.clone(), store, None)
        },
        Backend::File => {
            let dir = tempfile::tempdir().unwrap();
            let store = file_store(dir.path()).unwrap();
            let multipart = Arc::new(FileMultipart::new(Arc::clone(&store)));
            (store, multipart, Some(dir))
        },
    };
    let faults = Arc::new(Faults::default());
    let wrapper = Arc::new(Faulty {
        store: Arc::clone(&raw),
        multipart,
        faults: Arc::clone(&faults),
    });
    let max_body_size = PART as u64 * MAX_PARTS;
    assert!(max_body_size <= DEFAULT_MAX_BODY_SIZE);
    let storage = OciStorage {
        store: Arc::new(RecordingStore::new(wrapper.clone())),
        multipart: Arc::new(RecordingMultipart::new(wrapper)),
        part_copy: None,
        prefix: None,
        upload_timeout: 3600,
        max_body_size,
        chunk_size: PART,
        // One part's worth, so a second request waits while one part uploads
        buffers: BufferPool::new(0, PART as u64),
        session_locks: SessionLocks::default(),
        manifest_locks: Locks::default(),
        log: log(),
        concurrency: 4,
        sweep: Mutex::new(Sweep {
            last: DateTime::TEST.timestamp(),
            ..Sweep::default()
        }),
        clock: Clock::Custom(Arc::new(|| DateTime::TEST)),
        artifact_holds: tokio::sync::Mutex::new(()),
    };
    Fixture {
        storage,
        faults,
        raw,
        _dir: dir,
    }
}

// ==================== The wrapper store ====================

const CRASHED: &str = "the store crashed";

/// One call to the wrapper store, by kind and key.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Put(String),
    Get(String),
    Head(String),
    Delete(String),
    List(String),
    Copy(String, String),
    Rename(String, String),
    Create(String),
    PutPart(String, usize),
    Complete(String),
    Abort(String, MultipartId),
}

impl Call {
    /// A put of a session state, which commits it.
    fn is_commit(&self) -> bool {
        if let Self::Put(key) = self {
            key.contains("/states/")
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Crash {
    /// The call fails unsent.
    Before,
    /// The call is sent, and its answer is lost.
    After,
    /// The call alone fails unsent, and the store goes on.
    Once,
    /// The call is sent and its answer alone is lost, and the store goes on.
    AnswerLost,
}

/// What the wrapper does with a call.
enum Decision {
    Forward,
    Fail,
    ForwardThenFail,
}

/// The wrapper's log, its crash trigger, and the gates that tests hold calls at.
#[derive(Default)]
struct Faults {
    calls: Mutex<Vec<Call>>,
    trigger: Mutex<Option<Trigger>>,
    crashed: AtomicBool,
    parts: Mutex<Option<Arc<Semaphore>>>,
    reads: KeyGate,
    puts: KeyGate,
    commits: Mutex<Option<Arc<Barrier>>>,
}

/// Holds the calls to a key with a part that the test names, until the test adds a permit.
#[derive(Default)]
struct KeyGate(Mutex<Option<(&'static str, Arc<Semaphore>)>>);

impl KeyGate {
    fn hold(&self, infix: &'static str) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        *self.0.lock().unwrap() = Some((infix, Arc::clone(&gate)));
        gate
    }

    async fn pass(&self, key: &str) {
        let gate = self.0.lock().unwrap().clone();
        if let Some((infix, gate)) = gate
            && key.contains(infix)
        {
            gate.acquire().await.unwrap().forget();
        }
    }
}

struct Trigger {
    crash: Crash,
    nth: usize,
    seen: usize,
    matches: Box<dyn Fn(&Call) -> bool + Send + Sync>,
}

impl Faults {
    /// Crashes at the `nth` call that `matches`, and fails every call after it.
    fn crash<F>(&self, crash: Crash, nth: usize, matches: F)
    where
        F: Fn(&Call) -> bool + Send + Sync + 'static,
    {
        *self.trigger.lock().unwrap() = Some(Trigger {
            crash,
            nth,
            seen: 0,
            matches: Box::new(matches),
        });
    }

    /// Ends the crash, as a restarted server would.
    fn recover(&self) {
        *self.trigger.lock().unwrap() = None;
        self.crashed.store(false, Ordering::SeqCst);
    }

    /// Holds each part upload until the test adds a permit to the gate it returns.
    fn hold_parts(&self) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        *self.parts.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    /// Holds each read of a key with this part until the test adds a permit to the gate it
    /// returns.
    fn hold_reads(&self, infix: &'static str) -> Arc<Semaphore> {
        self.reads.hold(infix)
    }

    /// Holds each put to a key with this part until the test adds a permit to the gate it
    /// returns.
    fn hold_puts(&self, infix: &'static str) -> Arc<Semaphore> {
        self.puts.hold(infix)
    }

    /// Holds each commit until `requests` commits wait together, or a while passes.
    fn hold_commits(&self, requests: usize) {
        *self.commits.lock().unwrap() = Some(Arc::new(Barrier::new(requests)));
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    fn decide(&self, call: Call) -> Decision {
        let mut trigger = self.trigger.lock().unwrap();
        let decision = if self.crashed.load(Ordering::SeqCst) {
            Decision::Fail
        } else if let Some(trigger) = trigger.as_mut()
            && (trigger.matches)(&call)
        {
            trigger.seen += 1;
            if trigger.seen == trigger.nth {
                if matches!(trigger.crash, Crash::Before | Crash::After) {
                    self.crashed.store(true, Ordering::SeqCst);
                }
                match trigger.crash {
                    Crash::Before | Crash::Once => Decision::Fail,
                    Crash::After | Crash::AnswerLost => Decision::ForwardThenFail,
                }
            } else {
                Decision::Forward
            }
        } else {
            Decision::Forward
        };
        self.calls.lock().unwrap().push(call);
        decision
    }

    async fn call<T, F>(&self, call: Call, forward: F) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        match self.decide(call) {
            Decision::Forward => forward.await,
            Decision::Fail => Err(crashed()),
            Decision::ForwardThenFail => {
                let _lost = forward.await;
                Err(crashed())
            },
        }
    }

    async fn wait_at_commit(&self) {
        let barrier = self.commits.lock().unwrap().clone();
        if let Some(barrier) = barrier {
            let _waited = tokio::time::timeout(Duration::from_millis(500), barrier.wait()).await;
        }
    }
}

impl fmt::Debug for Faults {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Faults")
    }
}

fn crashed() -> object_store::Error {
    object_store::Error::Generic {
        store: "Faulty",
        source: CRASHED.into(),
    }
}

/// R2's answer to a completion of an upload it no longer knows, in the shape
/// that `object_store` gives a 404 on a completion.
fn no_such_upload(path: &Path) -> object_store::Error {
    object_store::Error::NotFound {
        path: path.to_string(),
        source: "Server returned non-2xx status code: 404 Not Found: <Error><Code>NoSuchUpload</Code><Message>The specified multipart upload does not exist.</Message></Error>".into(),
    }
}

/// An object store and a multipart store over the same objects, which crash on cue.
struct Faulty {
    store: Arc<dyn ObjectStore>,
    multipart: Arc<dyn MultipartStore>,
    faults: Arc<Faults>,
}

impl fmt::Debug for Faulty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Faulty({})", self.store)
    }
}

impl fmt::Display for Faulty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Faulty({})", self.store)
    }
}

#[async_trait]
impl ObjectStore for Faulty {
    async fn put_opts(
        &self,
        location: &Path,
        payload: PutPayload,
        opts: PutOptions,
    ) -> Result<PutResult> {
        let call = Call::Put(location.to_string());
        if call.is_commit() && matches!(opts.mode, PutMode::Create) {
            self.faults.wait_at_commit().await;
        }
        self.faults.puts.pass(location.as_ref()).await;
        self.faults
            .call(call, self.store.put_opts(location, payload, opts))
            .await
    }

    async fn put_multipart_opts(
        &self,
        location: &Path,
        opts: PutMultipartOptions,
    ) -> Result<Box<dyn MultipartUpload>> {
        self.store.put_multipart_opts(location, opts).await
    }

    async fn get_opts(&self, location: &Path, options: GetOptions) -> Result<GetResult> {
        let call = if options.head {
            Call::Head(location.to_string())
        } else {
            Call::Get(location.to_string())
        };
        if let Call::Get(key) = &call {
            self.faults.reads.pass(key).await;
        }
        self.faults
            .call(call, self.store.get_opts(location, options))
            .await
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, Result<Path>>,
    ) -> BoxStream<'static, Result<Path>> {
        let faults = Arc::clone(&self.faults);
        let decided = locations
            .map(move |location| {
                let location = location?;
                match faults.decide(Call::Delete(location.to_string())) {
                    Decision::Forward => Ok(location),
                    Decision::Fail | Decision::ForwardThenFail => Err(crashed()),
                }
            })
            .boxed();
        self.store.delete_stream(decided)
    }

    fn list(&self, prefix: Option<&Path>) -> BoxStream<'static, Result<ObjectMeta>> {
        let call = Call::List(prefix.map_or_default(ToString::to_string));
        match self.faults.decide(call) {
            Decision::Forward => self.store.list(prefix),
            Decision::Fail | Decision::ForwardThenFail => {
                stream::once(async { Err(crashed()) }).boxed()
            },
        }
    }

    async fn list_with_delimiter(&self, prefix: Option<&Path>) -> Result<ListResult> {
        let call = Call::List(prefix.map_or_default(ToString::to_string));
        self.faults
            .call(call, self.store.list_with_delimiter(prefix))
            .await
    }

    async fn copy_opts(&self, from: &Path, to: &Path, options: CopyOptions) -> Result<()> {
        let call = Call::Copy(from.to_string(), to.to_string());
        self.faults
            .call(call, self.store.copy_opts(from, to, options))
            .await
    }

    async fn rename_opts(&self, from: &Path, to: &Path, options: RenameOptions) -> Result<()> {
        let call = Call::Rename(from.to_string(), to.to_string());
        self.faults
            .call(call, self.store.rename_opts(from, to, options))
            .await
    }
}

#[async_trait]
impl MultipartStore for Faulty {
    async fn create_multipart(&self, path: &Path) -> Result<MultipartId> {
        self.faults
            .call(
                Call::Create(path.to_string()),
                self.multipart.create_multipart(path),
            )
            .await
    }

    async fn put_part(
        &self,
        path: &Path,
        id: &MultipartId,
        part_idx: usize,
        data: PutPayload,
    ) -> Result<PartId> {
        let gate = self.faults.parts.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.unwrap().forget();
        }
        self.faults
            .call(
                Call::PutPart(path.to_string(), part_idx),
                self.multipart.put_part(path, id, part_idx, data),
            )
            .await
    }

    /// The in-memory store answers a finished completion with a generic error,
    /// which this answers as R2 does.
    async fn complete_multipart(
        &self,
        path: &Path,
        id: &MultipartId,
        parts: Vec<PartId>,
    ) -> Result<PutResult> {
        self.faults
            .call(
                Call::Complete(path.to_string()),
                self.multipart.complete_multipart(path, id, parts),
            )
            .await
            .map_err(|error| {
                if error.to_string().contains("MultipartUpload not found") {
                    no_such_upload(path)
                } else {
                    error
                }
            })
    }

    async fn abort_multipart(&self, path: &Path, id: &MultipartId) -> Result<()> {
        self.faults
            .call(
                Call::Abort(path.to_string(), id.clone()),
                self.multipart.abort_multipart(path, id),
            )
            .await
    }
}

// ==================== S3 ====================

/// Uploads against a stand-in S3 bucket that keeps what it is sent, as R2 does.
mod s3 {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    use bencher_json::DateTime;
    use bencher_json::system::config::RegistryStorage;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio::task::JoinSet;

    use super::{
        Clock, Digest, OciStorage, OciStorageError, PROJECT, UploadId, UploadOwner,
        UploadWriteError, append_in_frames, blob_bytes, log, patch_in_frames, project, start,
    };
    use crate::buffers::FILL_DEADLINE;
    use crate::mock_s3::{self, Bucket, Request, Response};

    /// The part size of every session here, and the smallest part its bucket takes before the last
    /// one: small, since a debug build hashes slowly.
    const PART: usize = 256 * 1024;
    const FRAME: usize = 64 * 1024;
    /// An `ETag` that is no part's MD5
    const WRONG_E_TAG: &str = "\"00000000000000000000000000000000\"";

    struct S3 {
        storage: OciStorage,
        bucket: Bucket,
        log: mock_s3::Log,
        _tasks: JoinSet<()>,
        _dir: tempfile::TempDir,
    }

    impl S3 {
        fn blob_key(&self, blob: &[u8]) -> String {
            self.storage
                .blob_key(&project(), &Digest::from_sha256_bytes(blob))
                .to_string()
        }

        fn requests(&self, kind: fn(&Request) -> bool) -> Vec<Request> {
            self.log.requests().into_iter().filter(kind).collect()
        }

        async fn complete(
            &self,
            upload_id: &UploadId,
            blob: &[u8],
        ) -> Result<Digest, OciStorageError> {
            self.storage
                .complete_upload(upload_id, &Digest::from_sha256_bytes(blob))
                .await
        }

        fn assert_blob(&self, blob: &[u8]) {
            assert!(
                self.bucket.object(&self.blob_key(blob)).as_deref() == Some(blob),
                "the digest key holds the blob's bytes"
            );
        }

        fn assert_clean(&self) {
            assert_eq!(
                self.bucket.keys("_uploads/"),
                Vec::<String>::new(),
                "no session is left"
            );
            assert_eq!(
                self.bucket.open_uploads(),
                Vec::<String>::new(),
                "no upload is left open"
            );
        }
    }

    /// S3 storage over a stand-in bucket, whose answer `hook` may replace.
    async fn s3<H>(hook: H) -> S3
    where
        H: Fn(&Bucket, &Request) -> Option<Response> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let bucket = Bucket::new(PART);
        let requests = mock_s3::Log::default();
        let served = bucket.clone();
        let hook = Arc::new(hook);
        let mut tasks = JoinSet::new();
        tasks.spawn(mock_s3::serve(listener, requests.clone(), move |request| {
            let response = hook(&served, &request).unwrap_or_else(|| served.answer(&request));
            async move { response }
        }));
        let dir = tempfile::tempdir().unwrap();
        let storage = OciStorage::try_from_config_with_upload_memory(
            log(),
            Some(RegistryStorage::S3 {
                bucket: mock_s3::BUCKET.to_owned(),
                path: None,
                endpoint: Some(endpoint),
                region: None,
                access_key_id: mock_s3::ACCESS_KEY_ID.to_owned(),
                secret_access_key: mock_s3::SECRET_ACCESS_KEY.parse().unwrap(),
                chunk_size: None,
            }),
            &dir.path().join("bencher.db"),
            None,
            None,
            None,
            Some(Clock::Custom(Arc::new(|| DateTime::TEST))),
        )
        .unwrap()
        .with_chunk_size(PART);
        S3 {
            storage,
            bucket,
            log: requests,
            _tasks: tasks,
            _dir: dir,
        }
    }

    /// An upload with every byte appended, ready for its finalize.
    async fn appended(s3: &S3, blob: &[u8]) -> UploadId {
        let upload_id = start(&s3.storage).await;
        let appended = patch_in_frames(&s3.storage, &upload_id, blob, FRAME).await;
        assert!(appended.committed);
        upload_id
    }

    fn is_part_upload(request: &Request) -> bool {
        request.method == "PUT" && request.part_number().is_some() && !request.is_part_copy()
    }

    fn is_staging(request: &Request) -> bool {
        request.key().ends_with("/data")
    }

    fn is_bulk_delete(request: &Request) -> bool {
        request.method == "POST" && request.query("delete").is_some()
    }

    /// The finalize stopped before the promote: no destination opened, nothing copied.
    fn assert_no_promote(s3: &S3) {
        assert!(
            s3.requests(Request::is_part_copy).is_empty(),
            "the finalize stops before the promote"
        );
        assert!(
            !s3.requests(Request::is_create_multipart)
                .iter()
                .any(|request| request.key().contains("/blobs/")),
            "no destination upload opens"
        );
    }

    fn with_e_tag(mut response: Response, e_tag: &str) -> Response {
        response.headers.retain(|(name, _value)| name != "etag");
        response.header("etag", e_tag)
    }

    /// Every answer after `crashed` is set refuses, as a store would that the
    /// server can no longer reach, without a retry.
    fn refused(crashed: &AtomicBool) -> Option<Response> {
        crashed
            .load(Ordering::SeqCst)
            .then(|| Response::error(403, "AccessDenied"))
    }

    /// The parts stream into a multipart upload, and the blob reaches its digest
    /// key by presigned part copies.
    #[tokio::test]
    async fn an_s3_upload_streams_into_parts_and_promotes_by_part_copy() {
        let s3 = s3(|_bucket, _request| None).await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        s3.complete(&upload_id, &blob).await.unwrap();

        s3.assert_blob(&blob);
        s3.assert_clean();
        assert_eq!(s3.requests(Request::is_part_copy).len(), 3);
        let refused: Vec<(String, String, u16)> = s3
            .log
            .answers()
            .into_iter()
            .filter(|(request, status)| *status >= 400 && request.method != "HEAD")
            .map(|(request, status)| (request.method.clone(), request.key(), status))
            .collect();
        assert_eq!(refused, [], "the store took every request but the probes");
    }

    /// A part whose `ETag` is not its MD5 uploads again, and the upload finishes.
    #[tokio::test]
    async fn an_s3_part_whose_etag_is_not_its_md5_uploads_again() {
        let spoiled = AtomicU32::new(0);
        let s3 = s3(move |bucket, request| {
            (is_part_upload(request) && spoiled.fetch_add(1, Ordering::SeqCst) == 0)
                .then(|| with_e_tag(bucket.answer(request), WRONG_E_TAG))
        })
        .await;
        let blob = blob_bytes(PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        s3.complete(&upload_id, &blob).await.unwrap();

        s3.assert_blob(&blob);
        assert_eq!(
            s3.requests(is_part_upload).len(),
            3,
            "the full part twice, and the tail as the last part"
        );
    }

    /// A part whose `ETag` is never its MD5 fails its PATCH after a second try.
    #[tokio::test]
    async fn an_s3_part_whose_etag_is_never_its_md5_fails_the_patch() {
        let s3 = s3(|bucket, request| {
            is_part_upload(request).then(|| with_e_tag(bucket.answer(request), WRONG_E_TAG))
        })
        .await;
        let upload_id = start(&s3.storage).await;

        let error = s3
            .storage
            .append_upload(&upload_id, blob_bytes(PART + 1000).into())
            .await
            .unwrap_err();

        assert!(matches!(error, OciStorageError::EtagMismatch(_)), "{error}");
        assert_eq!(s3.requests(is_part_upload).len(), 2);
        assert_eq!(s3.storage.get_upload_size(&upload_id).await.unwrap(), 0);
    }

    /// A blob under one part is put again when its `ETag` is not its MD5.
    #[tokio::test]
    async fn an_s3_blob_under_one_part_is_put_again_when_its_etag_is_not_its_md5() {
        let blob = blob_bytes(1000);
        let blob_key = format!(
            "{PROJECT}/blobs/sha256/{}",
            Digest::from_sha256_bytes(&blob).hex_hash()
        );
        let spoiled = AtomicU32::new(0);
        let key = blob_key.clone();
        let s3 = s3(move |bucket, request| {
            (request.method == "PUT"
                && request.key() == key
                && spoiled.fetch_add(1, Ordering::SeqCst) == 0)
                .then(|| with_e_tag(bucket.answer(request), WRONG_E_TAG))
        })
        .await;
        let upload_id = appended(&s3, &blob).await;

        s3.complete(&upload_id, &blob).await.unwrap();

        s3.assert_blob(&blob);
        s3.assert_clean();
        let puts = s3.requests(|request| request.method == "PUT");
        assert_eq!(
            puts.iter()
                .filter(|request| request.key() == blob_key)
                .count(),
            2
        );
        assert!(s3.requests(Request::is_create_multipart).is_empty());
    }

    /// The staging completion is answered 404 `NoSuchUpload` although it completed,
    /// as a retry after a lost answer is: the staging object with the predicted
    /// `ETag` lets the finalize go on.
    #[tokio::test]
    async fn an_s3_completion_lost_to_a_retry_goes_on_with_the_predicted_etag() {
        let s3 = s3(|bucket, request| {
            (request.is_complete() && request.key().ends_with("/data")).then(|| {
                bucket.answer(request);
                Response::error(404, "NoSuchUpload")
            })
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        s3.complete(&upload_id, &blob).await.unwrap();

        s3.assert_blob(&blob);
        s3.assert_clean();
    }

    /// The same, with a staging object whose `ETag` is not the predicted one: the
    /// finalize fails, and nothing reaches the digest key.
    #[tokio::test]
    async fn an_s3_completion_lost_to_a_retry_fails_on_another_etag() {
        let s3 = s3(|bucket, request| {
            if !request.key().ends_with("/data") {
                return None;
            }
            if request.is_complete() {
                bucket.answer(request);
                return Some(Response::error(404, "NoSuchUpload"));
            }
            (request.method == "HEAD").then(|| {
                with_e_tag(
                    bucket.answer(request),
                    "\"0123456789abcdef0123456789abcdef-3\"",
                )
            })
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        let error = s3.complete(&upload_id, &blob).await.unwrap_err();

        assert!(matches!(error, OciStorageError::EtagMismatch(_)), "{error}");
        assert!(
            s3.requests(Request::is_part_copy).is_empty(),
            "the finalize stops before the promote"
        );
        assert!(s3.bucket.object(&s3.blob_key(&blob)).is_none());
    }

    /// A finalize that crashed once the destination completed finds the blob on
    /// retry, and only cleans up.
    #[tokio::test]
    async fn a_resumed_promote_whose_blob_is_promoted_copies_nothing() {
        let crashed = Arc::new(AtomicBool::new(false));
        let crash = Arc::clone(&crashed);
        let armed = AtomicBool::new(true);
        let s3 = s3(move |bucket, request| {
            if let Some(refusal) = refused(&crash) {
                return Some(refusal);
            }
            (request.is_complete()
                && request.key().contains("/blobs/")
                && armed.swap(false, Ordering::SeqCst))
            .then(|| {
                bucket.answer(request);
                crash.store(true, Ordering::SeqCst);
                Response::error(403, "AccessDenied")
            })
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;
        s3.complete(&upload_id, &blob).await.unwrap_err();
        s3.assert_blob(&blob);
        crashed.store(false, Ordering::SeqCst);
        let copies = s3.requests(Request::is_part_copy).len();

        s3.complete(&upload_id, &blob).await.unwrap();

        assert_eq!(
            s3.requests(Request::is_part_copy).len(),
            copies,
            "no copy again"
        );
        s3.assert_blob(&blob);
        s3.assert_clean();
    }

    /// A promote whose digest key another upload of the same blob filled first aborts the
    /// destination upload it had opened, and copies nothing.
    #[tokio::test]
    async fn a_resumed_promote_whose_blob_another_upload_stored_aborts_its_destination() {
        let crashed = Arc::new(AtomicBool::new(false));
        let crash = Arc::clone(&crashed);
        let armed = AtomicBool::new(true);
        let s3 = s3(move |_bucket, request| {
            if request.is_part_copy() && armed.swap(false, Ordering::SeqCst) {
                crash.store(true, Ordering::SeqCst);
            }
            refused(&crash)
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;
        s3.complete(&upload_id, &blob).await.unwrap_err();
        crashed.store(false, Ordering::SeqCst);
        let other = appended(&s3, &blob).await;
        s3.complete(&other, &blob).await.unwrap();
        assert_eq!(s3.bucket.open_uploads().len(), 1, "the first destination");
        let copies = s3.requests(Request::is_part_copy).len();

        s3.complete(&upload_id, &blob).await.unwrap();

        assert_eq!(
            s3.requests(Request::is_part_copy).len(),
            copies,
            "no copy again"
        );
        s3.assert_blob(&blob);
        s3.assert_clean();
    }

    /// A destination upload that is gone, as the bucket's own expiry would leave
    /// it, is aborted and replaced, and the copy runs again.
    #[tokio::test]
    async fn a_resumed_promote_whose_destination_is_gone_opens_another() {
        let crashed = Arc::new(AtomicBool::new(false));
        let crash = Arc::clone(&crashed);
        let armed = AtomicBool::new(true);
        let s3 = s3(move |_bucket, request| {
            if request.is_part_copy() && armed.swap(false, Ordering::SeqCst) {
                crash.store(true, Ordering::SeqCst);
            }
            refused(&crash)
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;
        s3.complete(&upload_id, &blob).await.unwrap_err();
        crashed.store(false, Ordering::SeqCst);
        let session = s3.storage.uploads().load(&upload_id).await.unwrap();
        let super::Phase::Promoting(promotion) = session.state().phase.clone() else {
            panic!("the session is promoting");
        };
        let gone = promotion.destination.unwrap();
        s3.bucket.drop_upload(&gone);

        s3.complete(&upload_id, &blob).await.unwrap();

        s3.assert_blob(&blob);
        s3.assert_clean();
        let aborts = s3.requests(Request::is_abort);
        assert!(
            aborts
                .iter()
                .any(|request| request.query("uploadId").as_deref() == Some(gone.as_str())),
            "the gone upload is aborted"
        );
    }

    /// A destination upload is replaced once per request: when the new one is
    /// gone too, the finalize fails instead of opening uploads without end.
    #[tokio::test]
    async fn a_destination_gone_again_fails_the_finalize() {
        let s3 = s3(|_bucket, request| {
            request
                .is_part_copy()
                .then(|| Response::error(404, "NoSuchUpload"))
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        let finished = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            s3.complete(&upload_id, &blob),
        )
        .await
        .expect("the finalize gives up");

        finished.unwrap_err();
        let opened = s3
            .requests(Request::is_create_multipart)
            .iter()
            .filter(|request| request.key().contains("/blobs/"))
            .count();
        assert_eq!(opened, 2, "one destination, and one replacement");
    }

    /// A finalize that loses the `Promoting` commit to another aborts only the
    /// destination upload it opened, and promotes into the winner's.
    #[tokio::test]
    async fn a_finalize_that_loses_the_promoting_commit_aborts_only_its_own_destination() {
        let other = Arc::new(Mutex::new(None::<String>));
        let winner = Arc::clone(&other);
        let s3 = s3(move |bucket, request| {
            if !(request.is_create_multipart() && request.key().contains("/blobs/")) {
                return None;
            }
            let mut winner = winner.lock().unwrap();
            if winner.is_some() {
                return None;
            }
            let ours = bucket.answer(request);
            *winner = Some(commit_another_promotion(bucket));
            Some(ours)
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        s3.complete(&upload_id, &blob).await.unwrap();

        s3.assert_blob(&blob);
        s3.assert_clean();
        let other = other.lock().unwrap().clone().unwrap();
        let aborted: Vec<String> = s3
            .requests(Request::is_abort)
            .iter()
            .filter_map(|request| request.query("uploadId"))
            .collect();
        assert_eq!(aborted.len(), 1, "{aborted:?}");
        assert_ne!(aborted[0], other, "the winner's upload is never aborted");
        assert!(
            s3.requests(Request::is_part_copy)
                .iter()
                .all(|request| request.query("uploadId").as_deref() == Some(other.as_str())),
            "the parts copy into the winner's upload"
        );
    }

    /// A PUT above one part whose digest does not match aborts the staging upload
    /// it opened, and removes the session.
    #[tokio::test]
    async fn an_s3_put_above_one_part_with_another_digest_leaves_no_open_upload() {
        let s3 = s3(|_bucket, _request| None).await;
        let upload_id = start(&s3.storage).await;
        let session = s3.storage.uploads().load(&upload_id).await.unwrap();
        let frames: Vec<Result<bytes::Bytes, std::convert::Infallible>> =
            blob_bytes(2 * PART + 1000)
                .chunks(FRAME)
                .map(|frame| Ok(bytes::Bytes::copy_from_slice(frame)))
                .collect();

        let error = s3
            .storage
            .complete_upload_body(
                session,
                UploadOwner::Unclaimed,
                &Digest::from_sha256_bytes(b"another blob"),
                futures::stream::iter(frames),
            )
            .await
            .unwrap_err();

        assert!(
            matches!(
                error,
                UploadWriteError::Storage(OciStorageError::DigestMismatch { .. })
            ),
            "{error:?}"
        );
        assert!(!s3.requests(Request::is_create_multipart).is_empty());
        s3.assert_clean();
    }

    /// A first PATCH that opens the staging upload and loses the commit aborts the
    /// upload it opened, which no committed state names.
    #[tokio::test]
    async fn an_s3_first_patch_that_loses_its_commit_leaves_no_open_upload() {
        let armed = AtomicBool::new(true);
        let s3 = s3(move |bucket, request| {
            if request.method == "PUT"
                && request.key().ends_with("/states/00000000000000000001")
                && armed.swap(false, Ordering::SeqCst)
            {
                let first = request.key().replace(
                    "/states/00000000000000000001",
                    "/states/00000000000000000000",
                );
                bucket.put(&request.key(), bucket.object(&first).unwrap());
            }
            None
        })
        .await;
        let upload_id = start(&s3.storage).await;

        let appended =
            patch_in_frames(&s3.storage, &upload_id, &blob_bytes(PART + 1000), FRAME).await;

        assert!(!appended.committed);
        assert_eq!(appended.offset, 0, "the other request committed nothing");
        assert!(!s3.requests(Request::is_create_multipart).is_empty());
        assert_eq!(s3.bucket.open_uploads(), Vec::<String>::new());
    }

    /// A PATCH whose commit `object_store` retries into a 412, after the store kept
    /// the first attempt, committed: it keeps its staging upload, and the PUT
    /// that follows finishes.
    #[tokio::test]
    async fn an_s3_patch_whose_retried_commit_finds_its_own_state_keeps_its_upload() {
        let armed = Arc::new(AtomicBool::new(false));
        let hook = Arc::clone(&armed);
        let s3 = s3(move |bucket, request| {
            if hook.load(Ordering::SeqCst) {
                store_then_fail(bucket, request)
            } else {
                None
            }
        })
        .await;
        let upload_id = start(&s3.storage).await;
        armed.store(true, Ordering::SeqCst);
        let blob = blob_bytes(PART + 1000);
        let (first, rest) = blob.split_at(PART);

        let appended = patch_in_frames(&s3.storage, &upload_id, first, FRAME).await;

        assert!(appended.committed, "the state there is this request's own");
        assert_eq!(appended.offset, PART as u64);
        let session = s3.storage.uploads().load(&upload_id).await.unwrap();
        s3.storage
            .complete_upload_body(
                session,
                UploadOwner::Unclaimed,
                &Digest::from_sha256_bytes(&blob),
                futures::stream::iter(body_of(rest)),
            )
            .await
            .unwrap();
        s3.assert_blob(&blob);
        s3.assert_clean();
    }

    /// The Docker shape, a POST and then 1 PUT with the whole body, finishes when
    /// `object_store` retries every state put into a 412 after the store kept it.
    #[tokio::test]
    async fn an_s3_post_and_put_whose_state_puts_are_all_retried_finish() {
        let s3 = s3(store_then_fail).await;
        let blob = blob_bytes(2 * PART + 1000);

        let upload_id = start(&s3.storage).await;
        let session = s3.storage.uploads().load(&upload_id).await.unwrap();
        s3.storage
            .complete_upload_body(
                session,
                UploadOwner::Unclaimed,
                &Digest::from_sha256_bytes(&blob),
                futures::stream::iter(body_of(&blob)),
            )
            .await
            .unwrap();

        s3.assert_blob(&blob);
        s3.assert_clean();
    }

    /// A commit retried into a 412 whose state cannot be read back may be this
    /// request's: the PATCH fails, and its staging upload stays for the sweep.
    #[tokio::test]
    async fn an_s3_patch_that_cannot_read_back_its_retried_commit_keeps_its_upload() {
        let armed = Arc::new(AtomicBool::new(false));
        let hook = Arc::clone(&armed);
        let s3 = s3(move |bucket, request| {
            if hook.load(Ordering::SeqCst) {
                if request.method == "GET" && request.key().contains("/states/") {
                    Some(Response::error(403, "AccessDenied"))
                } else {
                    store_then_fail(bucket, request)
                }
            } else {
                None
            }
        })
        .await;
        let upload_id = start(&s3.storage).await;
        let session = s3.storage.uploads().load(&upload_id).await.unwrap();
        armed.store(true, Ordering::SeqCst);

        let error = s3
            .storage
            .append_upload_body(
                session,
                UploadOwner::Unclaimed,
                futures::stream::iter(body_of(&blob_bytes(PART + 1000))),
            )
            .await
            .unwrap_err();

        assert!(matches!(error, UploadWriteError::Storage(_)), "{error:?}");
        assert_eq!(
            s3.bucket.open_uploads().len(),
            1,
            "the staging upload stays for the sweep"
        );
    }

    /// A PUT that opened its staging upload and then stalls past the fill deadline
    /// aborts the upload it opened, which no committed state names.
    #[tokio::test]
    async fn an_s3_put_that_stalls_aborts_the_upload_it_opened() {
        use futures::StreamExt as _;

        let s3 = s3(|_bucket, _request| None).await;
        let upload_id = start(&s3.storage).await;
        let session = s3.storage.uploads().load(&upload_id).await.unwrap();
        let blob = blob_bytes(PART + 1000);
        let (stall, stalled) = oneshot::channel();
        let stalling =
            futures::stream::iter(body_of(&blob)).chain(futures::stream::once(async move {
                stall.send(()).unwrap();
                std::future::pending().await
            }));

        // Time stands still only for the jump past the deadline, so no wait on the mock store
        // moves it.
        let past_the_deadline = async {
            stalled.await.unwrap();
            tokio::time::pause();
            tokio::time::advance(FILL_DEADLINE).await;
            tokio::time::resume();
        };
        let digest = Digest::from_sha256_bytes(&blob);
        let (failed, ()) =
            tokio::time::timeout(FILL_DEADLINE + std::time::Duration::from_secs(10), async {
                tokio::join!(
                    s3.storage.complete_upload_body(
                        session,
                        UploadOwner::Unclaimed,
                        &digest,
                        stalling
                    ),
                    past_the_deadline
                )
            })
            .await
            .expect("the stalled PUT fails");

        let Err(UploadWriteError::Storage(OciStorageError::PartStalled(_))) = failed else {
            panic!("{failed:?}");
        };
        assert!(
            !s3.requests(Request::is_create_multipart).is_empty(),
            "the PUT opened its staging upload"
        );
        assert_eq!(s3.bucket.open_uploads(), Vec::<String>::new());
    }

    /// Stores the first put of each state generation and answers it 500, so that
    /// `object_store` retries the put and finds the key taken: a 412.
    fn store_then_fail(bucket: &Bucket, request: &Request) -> Option<Response> {
        let key = request.key();
        if request.method != "PUT" || !key.contains("/states/") || bucket.object(&key).is_some() {
            return None;
        }
        bucket.put(&key, request.body.clone());
        Some(Response::error(500, "InternalError"))
    }

    fn body_of(bytes: &[u8]) -> Vec<Result<bytes::Bytes, std::convert::Infallible>> {
        bytes
            .chunks(FRAME)
            .map(|frame| Ok(bytes::Bytes::copy_from_slice(frame)))
            .collect()
    }

    /// A PATCH whose body fails after it opened the staging upload aborts it.
    #[tokio::test]
    async fn an_s3_patch_whose_body_fails_leaves_no_open_upload() {
        let s3 = s3(|_bucket, _request| None).await;
        let upload_id = start(&s3.storage).await;
        let session = s3.storage.uploads().load(&upload_id).await.unwrap();
        let mut frames: Vec<Result<bytes::Bytes, &str>> = blob_bytes(PART + 1000)
            .chunks(FRAME)
            .map(|frame| Ok(bytes::Bytes::copy_from_slice(frame)))
            .collect();
        frames.push(Err("the client went away"));

        let error = s3
            .storage
            .append_upload_body(
                session,
                UploadOwner::Unclaimed,
                futures::stream::iter(frames),
            )
            .await
            .unwrap_err();

        assert!(matches!(error, UploadWriteError::Body(_)), "{error:?}");
        assert!(!s3.requests(Request::is_create_multipart).is_empty());
        assert_eq!(s3.bucket.open_uploads(), Vec::<String>::new());
        assert_eq!(s3.storage.get_upload_size(&upload_id).await.unwrap(), 0);
    }

    /// Copies that do not read the bytes the staging upload completed with give
    /// a promoted blob whose `ETag` is not the staging object's: the finalize
    /// fails, and the digest key is deleted.
    #[tokio::test]
    async fn an_s3_promote_whose_copies_do_not_match_the_staging_object_fails() {
        let armed = AtomicBool::new(true);
        let s3 = s3(move |bucket, request| {
            if request.is_part_copy() && armed.swap(false, Ordering::SeqCst) {
                let staging = bucket
                    .keys("_uploads/")
                    .into_iter()
                    .find(|key| key.ends_with("/data"))
                    .unwrap();
                let changed: Vec<u8> = bucket
                    .object(&staging)
                    .unwrap()
                    .iter()
                    .map(|byte| byte ^ 0xff)
                    .collect();
                bucket.put(&staging, changed);
            }
            None
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        let error = s3.complete(&upload_id, &blob).await.unwrap_err();

        assert!(matches!(error, OciStorageError::EtagMismatch(_)), "{error}");
        assert!(!s3.requests(Request::is_part_copy).is_empty());
        assert!(
            s3.bucket.object(&s3.blob_key(&blob)).is_none(),
            "the mismatched blob is deleted"
        );
    }

    /// A blob under one part whose `ETag` is never its MD5 fails, and is deleted.
    #[tokio::test]
    async fn an_s3_blob_under_one_part_whose_etag_is_never_its_md5_is_deleted() {
        let blob = blob_bytes(1000);
        let blob_key = format!(
            "{PROJECT}/blobs/sha256/{}",
            Digest::from_sha256_bytes(&blob).hex_hash()
        );
        let s3 = s3(move |bucket, request| {
            (request.method == "PUT" && request.key() == blob_key)
                .then(|| with_e_tag(bucket.answer(request), WRONG_E_TAG))
        })
        .await;
        let upload_id = appended(&s3, &blob).await;

        let error = s3.complete(&upload_id, &blob).await.unwrap_err();

        assert!(matches!(error, OciStorageError::EtagMismatch(_)), "{error}");
        assert!(s3.bucket.object(&s3.blob_key(&blob)).is_none());
    }

    /// A staging object whose `ETag` is not the multipart `ETag` of its parts fails
    /// the finalize before the promote.
    #[tokio::test]
    async fn an_s3_staging_object_with_another_etag_fails_before_the_promote() {
        let s3 = s3(|bucket, request| {
            (request.method == "HEAD" && is_staging(request)).then(|| {
                with_e_tag(
                    bucket.answer(request),
                    "\"0123456789abcdef0123456789abcdef-3\"",
                )
            })
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        let error = s3.complete(&upload_id, &blob).await.unwrap_err();

        assert!(matches!(error, OciStorageError::EtagMismatch(_)), "{error}");
        assert_no_promote(&s3);
        assert!(s3.bucket.object(&s3.blob_key(&blob)).is_none());
    }

    /// A staging object of another size than the upload's fails the finalize
    /// before the promote, since every copy range comes from its size.
    #[tokio::test]
    async fn an_s3_staging_object_of_another_size_fails_before_the_promote() {
        let s3 = s3(|bucket, request| {
            (request.method == "HEAD" && is_staging(request)).then(|| {
                let mut response = bucket.answer(request);
                for (name, value) in &mut response.headers {
                    if name == "content-length" {
                        *value = (value.parse::<u64>().unwrap() - 1).to_string();
                    }
                }
                response
            })
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        s3.complete(&upload_id, &blob).await.unwrap_err();

        assert_no_promote(&s3);
        assert!(s3.bucket.object(&s3.blob_key(&blob)).is_none());
    }

    /// Crash table row 4 on S3: a finalize lost mid-copy copies again into the
    /// destination upload its state saved.
    #[tokio::test]
    async fn a_promote_lost_mid_copy_copies_again_into_the_saved_destination() {
        let crashed = Arc::new(AtomicBool::new(false));
        let crash = Arc::clone(&crashed);
        let armed = AtomicBool::new(true);
        let s3 = s3(move |_bucket, request| {
            if request.is_part_copy() && armed.swap(false, Ordering::SeqCst) {
                crash.store(true, Ordering::SeqCst);
            }
            refused(&crash)
        })
        .await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;
        s3.complete(&upload_id, &blob).await.unwrap_err();
        crashed.store(false, Ordering::SeqCst);
        let session = s3.storage.uploads().load(&upload_id).await.unwrap();
        let super::Phase::Promoting(promotion) = session.state().phase.clone() else {
            panic!("the session is promoting");
        };
        let saved = promotion.destination.unwrap();
        let opened = s3.requests(Request::is_create_multipart).len();

        s3.complete(&upload_id, &blob).await.unwrap();

        assert_eq!(
            s3.requests(Request::is_create_multipart).len(),
            opened,
            "no destination opens again"
        );
        let copies: Vec<String> = s3
            .requests(Request::is_part_copy)
            .iter()
            .filter_map(|request| request.query("uploadId"))
            .collect();
        assert!(
            copies.iter().all(|copy| *copy == saved),
            "every copy goes into the saved destination"
        );
        s3.assert_blob(&blob);
        s3.assert_clean();
    }

    /// Two PATCH requests from one state on S3, the loser after the winner commits:
    /// the loser's part replaces the winner's, so R2 refuses the winner's part at
    /// the completion; the client starts the blob again, and nothing is stored.
    #[tokio::test]
    async fn racing_s3_patches_never_store_wrong_bytes() {
        let s3 = s3(|_bucket, _request| None).await;
        let upload_id = start(&s3.storage).await;
        let first = blob_bytes(PART);
        patch_in_frames(&s3.storage, &upload_id, &first, FRAME).await;
        let winner = blob_bytes(2 * PART)[PART..].to_vec();
        let loser: Vec<u8> = winner.iter().map(|byte| byte ^ 0xff).collect();
        let winner_session = s3.storage.uploads().load(&upload_id).await.unwrap();
        let loser_session = s3.storage.uploads().load(&upload_id).await.unwrap();

        let won = append_in_frames(&s3.storage, winner_session, &winner, FRAME).await;
        let lost = append_in_frames(&s3.storage, loser_session, &loser, FRAME).await;

        assert!(won.committed && !lost.committed);
        let winning_blob = [first.as_slice(), &winner].concat();
        let error = s3.complete(&upload_id, &winning_blob).await.unwrap_err();
        assert!(
            matches!(error, OciStorageError::UploadNotFound(_)),
            "{error}"
        );
        assert!(s3.bucket.object(&s3.blob_key(&winning_blob)).is_none());
        let losing_blob = [first.as_slice(), &loser].concat();
        assert!(s3.bucket.object(&s3.blob_key(&losing_blob)).is_none());
    }

    /// The cleanup before the 201 deletes in 2 requests: the staging object and the
    /// tails, then the states.
    #[tokio::test]
    async fn an_s3_finalize_cleans_up_in_two_delete_requests() {
        let s3 = s3(|_bucket, _request| None).await;
        let blob = blob_bytes(2 * PART + 1000);
        let upload_id = appended(&s3, &blob).await;

        s3.complete(&upload_id, &blob).await.unwrap();

        let deletes = s3.requests(is_bulk_delete);
        assert_eq!(deletes.len(), 2, "{deletes:?}");
        let states = String::from_utf8_lossy(&deletes[1].body).into_owned();
        assert!(
            states.contains("/states/") && !states.contains("/data") && !states.contains("/tail/"),
            "{states}"
        );
        s3.assert_clean();
    }

    /// Commits a `Promoting` state over the session's newest, as a request that
    /// wins the commit would, and returns the destination upload it opened.
    fn commit_another_promotion(bucket: &Bucket) -> String {
        let newest = bucket
            .keys("_uploads/")
            .into_iter()
            .filter(|key| key.contains("/states/"))
            .max()
            .unwrap();
        let mut state: serde_json::Value =
            serde_json::from_slice(&bucket.object(&newest).unwrap()).unwrap();
        let finished = state["phase"].clone();
        let staging = format!("{}/data", newest.split("/states/").next().unwrap());
        let destination = bucket.open_upload();
        state["phase"] = serde_json::json!({
            "name": "promoting",
            "finished": {
                "digest": finished["digest"],
                "size": finished["size"],
                "parts": finished["parts"],
            },
            "staging_e_tag": bucket.e_tag(&staging),
            "destination": destination,
        });
        let generation: u64 = newest.rsplit('/').next().unwrap().parse().unwrap();
        let next = format!(
            "{}/states/{:020}",
            newest.split("/states/").next().unwrap(),
            generation + 1
        );
        bucket.put(&next, serde_json::to_vec(&state).unwrap());
        destination
    }
}
