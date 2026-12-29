//! A multipart store over the local filesystem, which `object_store` does not give one.
//!
//! Each part is its own file beside the object, under `parts/<upload ID>/`.
//! Completion writes the parts in order into one staged file and renames it into
//! place, so the object appears whole or not at all.

use std::sync::Arc;

use async_trait::async_trait;
use futures::TryStreamExt as _;
use md5::{Digest as _, Md5};
use object_store::multipart::{MultipartStore, PartId};
use object_store::path::{Path, PathPart};
use object_store::{MultipartId, ObjectStore, ObjectStoreExt as _, PutPayload, PutResult, Result};

use crate::e_tag::{md5_hex, unquoted};
use crate::locks::Locks;

/// The directory beside an object that holds its uploads' parts
const PARTS: &str = "parts";

/// Most bytes of a part that a completion holds in memory at once
const PIECE: u64 = 1024 * 1024;

/// The local filesystem's multipart uploads, kept in the store it wraps.
#[derive(Debug)]
pub(crate) struct FileMultipart {
    store: Arc<dyn ObjectStore>,
    /// The uploads that complete
    completions: Locks<MultipartId>,
}

impl FileMultipart {
    pub(crate) fn new(store: Arc<dyn ObjectStore>) -> Self {
        Self {
            store,
            completions: Locks::default(),
        }
    }
}

#[async_trait]
impl MultipartStore for FileMultipart {
    async fn create_multipart(&self, _path: &Path) -> Result<MultipartId> {
        Ok(uuid::Uuid::new_v4().to_string())
    }

    /// Stores the part, and gives its MD5 as its `ETag`, as S3 does.
    async fn put_part(
        &self,
        path: &Path,
        id: &MultipartId,
        part_idx: usize,
        data: PutPayload,
    ) -> Result<PartId> {
        let content_id = format!("\"{}\"", md5_hex(data.iter()));
        self.store
            .put(&parts_prefix(path, id).join(part_idx.to_string()), data)
            .await?;
        Ok(PartId { content_id })
    }

    /// One completion of an upload runs at a time, so an upload never takes more than one staged
    /// file, and the next finds it completed.
    ///
    /// Fails as [`object_store::Error::NotFound`] when a part is missing, as it is
    /// once an earlier completion or an abort removed the parts, and as
    /// [`object_store::Error::Precondition`] when a part's bytes are not the ones its
    /// `ETag` names, as they are not once another request stored the same part.
    async fn complete_multipart(
        &self,
        path: &Path,
        id: &MultipartId,
        parts: Vec<PartId>,
    ) -> Result<PutResult> {
        let _alone = self.completions.alone(id).await;
        let prefix = parts_prefix(path, id);
        // Dropped before it completes, the staged file is removed.
        let mut upload = self.store.put_multipart(path).await?;
        for (part_idx, part) in parts.iter().enumerate() {
            let key = prefix.clone().join(part_idx.to_string());
            let size = self.store.head(&key).await?.size;
            let mut md5 = Md5::new();
            let mut start = 0;
            while start < size {
                let end = size.min(start + PIECE);
                let piece = self.store.get_range(&key, start..end).await?;
                md5.update(&piece);
                upload.put_part(piece.into()).await?;
                start = end;
            }
            if hex::encode(md5.finalize()) != unquoted(&part.content_id) {
                return Err(object_store::Error::Precondition {
                    path: path.to_string(),
                    source: format!("Part {part_idx} does not hold the bytes of its ETag").into(),
                });
            }
        }
        let completed = upload.complete().await?;
        self.abort_multipart(path, id).await?;
        Ok(completed)
    }

    /// Removes the upload's parts, which never touches a completed object.
    async fn abort_multipart(&self, path: &Path, id: &MultipartId) -> Result<()> {
        let parts: Vec<Path> = self
            .store
            .list(Some(&parts_prefix(path, id)))
            .map_ok(|meta| meta.location)
            .try_collect()
            .await?;
        for part in parts {
            match self.store.delete(&part).await {
                Ok(()) | Err(object_store::Error::NotFound { .. }) => {},
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// The parts of upload `id` of the object at `path`, in a directory beside it.
fn parts_prefix(path: &Path, id: &MultipartId) -> Path {
    let mut segments: Vec<PathPart<'_>> = path.parts().collect();
    segments.pop();
    Path::from_iter(segments).join(PARTS).join(id.as_str())
}

#[cfg(test)]
mod tests {
    use std::fmt;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use bytes::Bytes;
    use futures::future::join_all;
    use futures::stream::BoxStream;
    use object_store::local::LocalFileSystem;
    use object_store::multipart::{MultipartStore as _, PartId};
    use object_store::path::Path;
    use object_store::{
        CopyOptions, GetOptions, GetRange, GetResult, ListResult, MultipartId, MultipartUpload,
        ObjectMeta, ObjectStore, ObjectStoreExt as _, PutMultipartOptions, PutOptions, PutPayload,
        PutResult, Result, UploadPart,
    };

    use super::{FileMultipart, PIECE};

    /// A part replaced after its `ETag` was taken, as a racing request replaces
    /// one, fails the completion, and nothing is written.
    #[tokio::test]
    async fn a_part_that_is_not_the_bytes_of_its_etag_fails_the_completion() {
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn ObjectStore> =
            Arc::new(LocalFileSystem::new_with_prefix(dir.path()).unwrap());
        let multipart = FileMultipart::new(Arc::clone(&store));
        let key = Path::from("session/data");
        let (upload_id, parts) = upload(&multipart, &key, &[b"first", b"second"]).await;
        multipart
            .put_part(&key, &upload_id, 1, Bytes::from_static(b"SECOND").into())
            .await
            .unwrap();

        multipart
            .complete_multipart(&key, &upload_id, parts)
            .await
            .unwrap_err();

        assert!(store.head(&key).await.is_err(), "nothing is written");
    }

    /// One completion of an upload runs at a time, so of many at once only the first writes a
    /// staged copy, and the others find the upload completed.
    #[tokio::test]
    async fn completions_of_one_upload_write_one_copy() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Watched::new(dir.path()));
        let multipart = FileMultipart::new(store.clone());
        let key = Path::from("session/data");
        let (upload_id, parts) = upload(&multipart, &key, &[b"first", b"second"]).await;

        let completions = std::iter::repeat_with(|| {
            multipart.complete_multipart(&key, &upload_id, parts.clone())
        });
        let completions = join_all(completions.take(8)).await;

        let (completed, gone): (Vec<_>, Vec<_>) = completions.into_iter().partition(Result::is_ok);
        assert_eq!((completed.len(), gone.len()), (1, 7));
        for completion in gone {
            let error = completion.unwrap_err();
            assert!(
                matches!(error, object_store::Error::NotFound { .. }),
                "{error}"
            );
        }
        let written: usize = store.writes.lock().unwrap().iter().sum();
        assert_eq!(written, b"firstsecond".len());
        let stored = store.get(&key).await.unwrap().bytes().await.unwrap();
        assert_eq!(stored, b"firstsecond".as_slice());
    }

    /// A completion holds a piece of a part at a time, since the memory of a part belongs to the
    /// buffer pool, which a completion takes nothing from.
    #[tokio::test]
    async fn a_completion_reads_a_part_in_pieces() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Watched::new(dir.path()));
        let multipart = FileMultipart::new(store.clone());
        let key = Path::from("session/data");
        let piece = usize::try_from(PIECE).unwrap();
        let first: Vec<u8> = (0..251).cycle().take(2 * piece + 1).collect();
        let second: Vec<u8> = (0..249).cycle().take(piece).collect();
        let (upload_id, parts) = upload(&multipart, &key, &[&first, &second]).await;

        multipart
            .complete_multipart(&key, &upload_id, parts)
            .await
            .unwrap();

        assert_eq!(*store.writes.lock().unwrap(), [piece, piece, 1, piece]);
        assert_eq!(
            *store.reads.lock().unwrap(),
            [piece, piece, 1, piece],
            "a read holds no more than it writes"
        );
        let stored = store.get(&key).await.unwrap().bytes().await.unwrap();
        assert!(stored == [first, second].concat(), "the parts in order");
    }

    async fn upload(
        multipart: &FileMultipart,
        key: &Path,
        parts: &[&[u8]],
    ) -> (MultipartId, Vec<PartId>) {
        let upload_id = multipart.create_multipart(key).await.unwrap();
        let mut part_ids = Vec::new();
        for (part_idx, part) in parts.iter().enumerate() {
            let data = Bytes::copy_from_slice(part).into();
            let part_id = multipart.put_part(key, &upload_id, part_idx, data).await;
            part_ids.push(part_id.unwrap());
        }
        (upload_id, part_ids)
    }

    /// A local store that keeps the size of each read of an object's bytes, or 0 for a read
    /// without a range, and of each write of a staged file.
    #[derive(Debug)]
    struct Watched {
        store: LocalFileSystem,
        reads: Mutex<Vec<usize>>,
        writes: Arc<Mutex<Vec<usize>>>,
    }

    impl Watched {
        fn new(dir: &std::path::Path) -> Self {
            Self {
                store: LocalFileSystem::new_with_prefix(dir).unwrap(),
                reads: Mutex::default(),
                writes: Arc::default(),
            }
        }
    }

    impl fmt::Display for Watched {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            self.store.fmt(f)
        }
    }

    #[async_trait]
    impl ObjectStore for Watched {
        async fn put_opts(
            &self,
            location: &Path,
            payload: PutPayload,
            opts: PutOptions,
        ) -> Result<PutResult> {
            self.store.put_opts(location, payload, opts).await
        }

        async fn put_multipart_opts(
            &self,
            location: &Path,
            opts: PutMultipartOptions,
        ) -> Result<Box<dyn MultipartUpload>> {
            Ok(Box::new(WatchedUpload {
                upload: self.store.put_multipart_opts(location, opts).await?,
                writes: Arc::clone(&self.writes),
            }))
        }

        async fn get_opts(&self, location: &Path, options: GetOptions) -> Result<GetResult> {
            if !options.head {
                let read = match &options.range {
                    Some(GetRange::Bounded(range)) => range.end - range.start,
                    _ => 0,
                };
                self.reads
                    .lock()
                    .unwrap()
                    .push(usize::try_from(read).unwrap());
            }
            self.store.get_opts(location, options).await
        }

        fn delete_stream(
            &self,
            locations: BoxStream<'static, Result<Path>>,
        ) -> BoxStream<'static, Result<Path>> {
            self.store.delete_stream(locations)
        }

        fn list(&self, prefix: Option<&Path>) -> BoxStream<'static, Result<ObjectMeta>> {
            self.store.list(prefix)
        }

        async fn list_with_delimiter(&self, prefix: Option<&Path>) -> Result<ListResult> {
            self.store.list_with_delimiter(prefix).await
        }

        async fn copy_opts(&self, from: &Path, to: &Path, options: CopyOptions) -> Result<()> {
            self.store.copy_opts(from, to, options).await
        }
    }

    #[derive(Debug)]
    struct WatchedUpload {
        upload: Box<dyn MultipartUpload>,
        writes: Arc<Mutex<Vec<usize>>>,
    }

    #[async_trait]
    impl MultipartUpload for WatchedUpload {
        fn put_part(&mut self, data: PutPayload) -> UploadPart {
            self.writes.lock().unwrap().push(data.content_length());
            self.upload.put_part(data)
        }

        async fn complete(&mut self) -> Result<PutResult> {
            self.upload.complete().await
        }

        async fn abort(&mut self) -> Result<()> {
            self.upload.abort().await
        }
    }
}
