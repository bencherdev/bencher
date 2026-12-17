//! The output files a local run declares with `--artifact`, which it stores with its report.
//!
//! Each declared file is taken after each iteration, as `--file` is read. A run of more than one
//! iteration copies each iteration's file aside, since the next iteration may write it again.
//! Once the report is stored, each file goes up in chunks, and a chunk that fails resumes from
//! the offset the upload holds.

use std::io::{Read as _, Seek as _, SeekFrom};

use bencher_json::{
    ArtifactPath, ArtifactSize, JsonArtifact, JsonArtifactFinish, JsonArtifactUpload,
    JsonNewArtifact, ProjectResourceId, ReportUuid, project::report::Iteration,
};
use camino::{Utf8Path, Utf8PathBuf};
use sha2::Digest as _;

use super::RunError;
use crate::bencher::backend::PubBackend;

/// The size of each read of a file to hash it.
const READ_SIZE: usize = 1024 * 1024;

/// The output files a run declared, and each iteration's copy of them.
#[derive(Debug)]
pub struct Artifacts {
    declared: Vec<ArtifactPath>,
    /// Where each iteration's copy waits, for a run of more than one iteration
    copies: Option<Copies>,
    files: Vec<ArtifactFile>,
    failed: Vec<ArtifactFailure>,
}

/// A file of one iteration, ready to go up.
#[derive(Debug)]
struct ArtifactFile {
    iteration: Iteration,
    path: ArtifactPath,
    file: Utf8PathBuf,
}

/// A declared file that was not stored, and why.
#[derive(Debug)]
pub struct ArtifactFailure {
    iteration: Iteration,
    path: ArtifactPath,
    reason: String,
}

/// What the uploads of a run stored and failed to store.
#[derive(Debug, Default)]
pub struct Uploaded {
    pub stored: Vec<JsonArtifact>,
    pub failed: Vec<ArtifactFailure>,
}

impl Artifacts {
    pub fn new(declared: Vec<ArtifactPath>, iter: Iteration) -> Result<Self, RunError> {
        let copies = if declared.is_empty() || iter.0 <= 1 {
            None
        } else {
            Some(Copies::new().map_err(RunError::ArtifactCopies)?)
        };
        Ok(Self {
            declared,
            copies,
            files: Vec::new(),
            failed: Vec::new(),
        })
    }

    /// Takes each declared file as the iteration left it.
    pub fn collect(&mut self, iteration: usize) {
        let iteration = Iteration(u32::try_from(iteration).unwrap_or(u32::MAX));
        for (index, path) in self.declared.iter().enumerate() {
            let source = Utf8Path::new(path.as_ref());
            let file = match &self.copies {
                Some(copies) => copies.copy(source, iteration, index),
                None => source
                    .metadata()
                    .map(|_metadata| source.to_owned())
                    .map_err(|e| e.to_string()),
            };
            match file {
                Ok(file) => self.files.push(ArtifactFile {
                    iteration,
                    path: path.clone(),
                    file,
                }),
                Err(reason) => self.failed.push(ArtifactFailure {
                    iteration,
                    path: path.clone(),
                    reason,
                }),
            }
        }
    }

    /// Uploads each file to the report, and names each that failed and why.
    pub async fn upload(
        self,
        backend: &PubBackend,
        project: &ProjectResourceId,
        report: ReportUuid,
    ) -> Uploaded {
        let Self {
            files,
            mut failed,
            copies,
            ..
        } = self;
        let mut stored = Vec::new();
        for file in files {
            match upload_file(backend, project, report, &file).await {
                Ok(artifact) => stored.push(artifact),
                Err(reason) => failed.push(ArtifactFailure {
                    iteration: file.iteration,
                    path: file.path,
                    reason,
                }),
            }
        }
        drop(copies);
        failed.sort_by_key(|failure| failure.iteration.0);
        Uploaded { stored, failed }
    }
}

/// Each declared artifact a remote job's runner failed to store, and why, from the job's output,
/// whose results are in iteration order.
pub fn failed_in(output: Option<&bencher_json::runner::JsonJobOutput>) -> Vec<ArtifactFailure> {
    output
        .into_iter()
        .flat_map(|output| output.results.iter().enumerate())
        .flat_map(|(iteration, result)| {
            let iteration = Iteration(u32::try_from(iteration).unwrap_or(u32::MAX));
            result
                .failed_artifacts
                .iter()
                .flatten()
                .map(move |failed| ArtifactFailure {
                    iteration,
                    path: failed.path.clone(),
                    reason: failed.error.clone(),
                })
        })
        .collect()
}

impl Uploaded {
    /// A remote job's stored and failed artifacts, with each path it `declared` that, for one of
    /// its `iterations`, is neither stored nor named as failed, as an older server that ignores the
    /// declaration leaves it. A file that is stored is not failed, whatever its runner listed.
    /// Every artifact of the report counts as stored, also one a user token uploaded, where the
    /// server counts only those its job's executions stored.
    pub fn of_job(
        declared: &[ArtifactPath],
        iterations: usize,
        stored: Vec<JsonArtifact>,
        mut failed: Vec<ArtifactFailure>,
    ) -> Self {
        failed.retain(|failure| {
            !stored.iter().any(|artifact| {
                artifact.path == failure.path && artifact.iteration == failure.iteration
            })
        });
        for iteration in (0..iterations).map(|i| Iteration(u32::try_from(i).unwrap_or(u32::MAX))) {
            for path in declared {
                let named = |artifact_path: &ArtifactPath, artifact_iteration: Iteration| {
                    artifact_path == path && artifact_iteration == iteration
                };
                let accounted = stored
                    .iter()
                    .any(|artifact| named(&artifact.path, artifact.iteration))
                    || failed
                        .iter()
                        .any(|failure| named(&failure.path, failure.iteration));
                if !accounted {
                    failed.push(ArtifactFailure {
                        iteration,
                        path: path.clone(),
                        reason: "The server neither stored the file nor named why, as a server \
                                 older than remote artifacts does"
                            .to_owned(),
                    });
                }
            }
        }
        failed.sort_by_key(|failure| failure.iteration.0);
        Self { stored, failed }
    }

    /// A line for each stored artifact, with its size and, for a run of more than one
    /// iteration, its iteration counted from 1, as the Console counts it.
    pub fn stored_lines(&self, iter: Iteration) -> Vec<String> {
        self.stored
            .iter()
            .map(|artifact| {
                let size = u64::from(artifact.size);
                if iter.0 > 1 {
                    format!(
                        "{} ({size} bytes, iteration {})",
                        artifact.path,
                        artifact.iteration.0.saturating_add(1)
                    )
                } else {
                    format!("{} ({size} bytes)", artifact.path)
                }
            })
            .collect()
    }

    pub fn failed_lines(&self) -> Vec<String> {
        self.failed
            .iter()
            .map(|failure| {
                format!(
                    "Failed to store artifact {} of iteration {}: {}",
                    failure.path,
                    failure.iteration.0.saturating_add(1),
                    failure.reason
                )
            })
            .collect()
    }
}

/// Uploads one file: start, chunks, then the finish with its digest.
async fn upload_file(
    backend: &PubBackend,
    project: &ProjectResourceId,
    report: ReportUuid,
    file: &ArtifactFile,
) -> Result<JsonArtifact, String> {
    let (size, digest) = size_and_digest(&file.file).map_err(|e| e.to_string())?;
    let size = ArtifactSize::try_from(size).map_err(|e| e.to_string())?;
    let new_artifact =
        client_body::<_, bencher_client::types::JsonNewArtifact>(&JsonNewArtifact {
            iteration: file.iteration,
            path: file.path.clone(),
            size,
        })?;
    let upload: JsonArtifactUpload = backend
        .send_with(|client| {
            let project = project.clone();
            let body = new_artifact.clone();
            async move {
                client
                    .proj_artifact_upload_post()
                    .project(project)
                    .report(report)
                    .body(body)
                    .send()
                    .await
            }
        })
        .await
        .map_err(|e| e.to_string())?;

    send_chunks(
        backend,
        project,
        report,
        &upload,
        &file.file,
        u64::from(size),
    )
    .await?;

    let finish =
        client_body::<_, bencher_client::types::JsonArtifactFinish>(&JsonArtifactFinish {
            digest,
        })?;
    backend
        .send_with(|client| {
            let project = project.clone();
            let body = finish.clone();
            async move {
                client
                    .proj_artifact_upload_put()
                    .project(project)
                    .report(report)
                    .upload(upload.upload)
                    .body(body)
                    .send()
                    .await
            }
        })
        .await
        .map_err(|e| e.to_string())
}

/// Sends the file in chunks from the upload's offset. A chunk that fails is sent again from the
/// offset the upload then holds, as long as the upload keeps moving.
async fn send_chunks(
    backend: &PubBackend,
    project: &ProjectResourceId,
    report: ReportUuid,
    upload: &JsonArtifactUpload,
    path: &Utf8Path,
    size: u64,
) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let chunk_size = upload.chunk_size.max(1);
    let mut offset = upload.offset;
    while offset < size {
        let length = chunk_size.min(size - offset);
        let mut chunk = vec![0; usize::try_from(length).map_err(|e| e.to_string())?];
        file.seek(SeekFrom::Start(offset))
            .and_then(|_position| file.read_exact(&mut chunk))
            .map_err(|e| e.to_string())?;
        let sent: Result<JsonArtifactUpload, _> = backend
            .send_with(|client| {
                let project = project.clone();
                let chunk = chunk.clone();
                async move {
                    client
                        .proj_artifact_upload_patch()
                        .project(project)
                        .report(report)
                        .upload(upload.upload)
                        .offset(offset)
                        .body(chunk)
                        .send()
                        .await
                }
            })
            .await;
        offset = match sent {
            Ok(sent) => sent.offset,
            Err(error) => {
                let held = upload_offset(backend, project, report, upload).await?;
                if held <= offset {
                    return Err(error.to_string());
                }
                held
            },
        };
    }
    Ok(())
}

/// The offset an upload holds, where its next chunk starts.
async fn upload_offset(
    backend: &PubBackend,
    project: &ProjectResourceId,
    report: ReportUuid,
    upload: &JsonArtifactUpload,
) -> Result<u64, String> {
    let status: JsonArtifactUpload = backend
        .send_with(|client| {
            let project = project.clone();
            async move {
                client
                    .proj_artifact_upload_get()
                    .project(project)
                    .report(report)
                    .upload(upload.upload)
                    .send()
                    .await
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok(status.offset)
}

/// The size of the file, and the SHA-256 digest of its bytes.
fn size_and_digest(path: &Utf8Path) -> Result<(u64, bencher_json::ArtifactDigest), std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0; READ_SIZE];
    let mut size: u64 = 0;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let data = buffer.get(..read).unwrap_or_default();
        hasher.update(data);
        size = size.saturating_add(read as u64);
    }
    let hex: String = hasher
        .finalize()
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect();
    let digest = format!("sha256:{hex}")
        .parse()
        .map_err(std::io::Error::other)?;
    Ok((size, digest))
}

/// The client's form of a request body.
fn client_body<T, C>(json: &T) -> Result<C, String>
where
    T: serde::Serialize,
    C: serde::de::DeserializeOwned,
{
    serde_json::to_value(json)
        .and_then(serde_json::from_value)
        .map_err(|e| e.to_string())
}

/// A directory for each iteration's copy of the declared files, removed when dropped.
#[derive(Debug)]
struct Copies {
    dir: Utf8PathBuf,
}

impl Copies {
    fn new() -> Result<Self, std::io::Error> {
        let temp = Utf8PathBuf::from_path_buf(std::env::temp_dir())
            .map_err(|_path| std::io::Error::other("The temporary directory is not UTF-8"))?;
        let dir = temp.join(format!("bencher-artifacts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir)?;
        Ok(Self { dir })
    }

    /// Copies the file aside for the iteration, as the `index`th declared file.
    fn copy(
        &self,
        source: &Utf8Path,
        iteration: Iteration,
        index: usize,
    ) -> Result<Utf8PathBuf, String> {
        let copy = self.dir.join(format!("{iteration}-{index}"));
        std::fs::copy(source, &copy)
            .map(|_bytes| copy)
            .map_err(|e| e.to_string())
    }
}

impl Drop for Copies {
    fn drop(&mut self) {
        // Best effort: the copies are temporary files.
        let _removed = std::fs::remove_dir_all(&self.dir);
    }
}
