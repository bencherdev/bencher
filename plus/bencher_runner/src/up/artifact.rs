//! The upload of an execution's artifacts, which the runner sends itself, through the report's
//! upload routes, under the token the execution's message carries.
//!
//! Each file goes up in chunks no larger than the server asks for, each read from the file as it
//! is sent, so no file is ever held in memory. A chunk that fails resumes from the offset the
//! upload holds, and a request the server could not answer, as during its restart, is sent again.
//! Every request and every wait ends by the cut-off, after which each file not yet stored is named
//! as failed, so the execution's completion still reaches the server before its deadline.

use std::io::Read as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bencher_json::runner::{ArtifactFailureReason, JsonFailedArtifact};
use bencher_json::{
    ArtifactDigest, ArtifactPath, ArtifactSize, ArtifactUuid, ErrorCode, Iteration, JsonArtifact,
    JsonArtifactFinish, JsonArtifactUpload, JsonClaimedArtifacts, JsonNewArtifact, ProjectUuid,
};
use serde::de::DeserializeOwned;
use sha2::Digest as _;
use slog::{Logger, info, warn};
use url::Url;

use crate::JobDeadline;
use crate::artifact::{ArtifactFile, FileRegion};

/// The size of each read of a file to hash it.
const READ_SIZE: usize = 1024 * 1024;
/// How long to wait for a connection to the server.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the server may take to answer a request it has all of: a finish moves the whole file.
const ANSWER_TIMEOUT: Duration = Duration::from_mins(5);
/// Why a file the uploads had no time for was not stored.
const TIME_RAN_OUT: &str = "The execution's time ran out before the file was stored";

/// How the uploads send a request again, and when they stop.
#[derive(Debug, Clone, Copy)]
pub(super) struct Uploads {
    pub retry: Retry,
    /// When the uploads stop, so the execution's completion reaches the server in time.
    pub cut_off: JobDeadline,
}

/// How often, and how far apart, a request the server could not answer is sent again.
#[derive(Debug, Clone, Copy)]
pub(super) struct Retry {
    /// The wait before the first resend, which doubles for each one after it.
    pub first: Duration,
    /// How many times a request is sent in all.
    pub tries: u32,
}

impl Retry {
    /// About a minute in all, which outlasts a server's restart.
    pub const DEFAULT: Self = Self {
        first: Duration::from_secs(1),
        tries: 7,
    };

    /// The wait before resend number `resend`, counted from 1.
    fn wait(self, resend: u32) -> Duration {
        self.first
            .saturating_mul(2u32.saturating_pow(resend.saturating_sub(1)))
    }
}

/// Uploads each of a run's artifacts, and returns each that failed, and why.
pub(super) fn upload_artifacts(
    log: &Logger,
    host: &Url,
    project: ProjectUuid,
    claimed: &JsonClaimedArtifacts,
    files: Vec<ArtifactFile>,
    cancel_flag: &AtomicBool,
    uploads: Uploads,
) -> Vec<JsonFailedArtifact> {
    let uploader = Uploader::new(log, host, project, claimed, cancel_flag, uploads);
    files
        .into_iter()
        .filter_map(|ArtifactFile { path, contents }| {
            let path = match path.as_str().parse::<ArtifactPath>() {
                Ok(path) => path,
                Err(e) => {
                    warn!(log, "Artifact path not valid"; "path" => bencher_logger::capped(&path), "error" => %e);
                    return None;
                },
            };
            let stored = contents
                .map_err(UploadError::Missing)
                .and_then(|region| uploader.upload(&path, &region))
                .map_err(|error| {
                    // A request the cut-off ended fails for want of time, whatever it answered.
                    if uploader.time_left().is_err() && !matches!(error, UploadError::Missing(_)) {
                        UploadError::TimeRanOut
                    } else {
                        error
                    }
                });
            match stored {
                Ok(artifact) => {
                    info!(log, "Artifact stored";
                        "path" => bencher_logger::capped(&path),
                        "size" => u64::from(artifact.size),
                    );
                    None
                },
                Err(error) => {
                    warn!(log, "Artifact not stored";
                        "path" => bencher_logger::capped(&path),
                        "error" => bencher_logger::capped(&error),
                    );
                    Some(JsonFailedArtifact {
                        path,
                        reason: Some(error.reason()),
                        error: error.to_string(),
                    })
                },
            }
        })
        .collect()
}

/// Why an artifact was not stored.
#[derive(Debug, thiserror::Error)]
enum UploadError {
    #[error("{0}")]
    Missing(String),
    #[error("Failed to read the file: {0}")]
    Read(std::io::Error),
    #[error("The file is too large to store: {0}")]
    Size(bencher_json::ValidError),
    #[error("Failed to write a request: {0}")]
    Request(serde_json::Error),
    #[error("Failed to reach the server: {0}")]
    Transport(ureq::Error),
    #[error("The server answered {status}: {message}")]
    Refused {
        status: u16,
        message: String,
        /// The stable code of the server's error, if it gave one.
        code: Option<String>,
    },
    #[error("Failed to read the server's answer: {0}")]
    Answer(serde_json::Error),
    #[error("The job was canceled")]
    Canceled,
    #[error("The upload made no progress past byte {0}")]
    Stalled(u64),
    #[error("{}", TIME_RAN_OUT)]
    TimeRanOut,
}

impl UploadError {
    /// Whether the server could not answer, so the same request may succeed when sent again.
    fn is_transient(&self) -> bool {
        match self {
            Self::Transport(_) => true,
            Self::Refused { status, .. } => *status >= 500 || matches!(status, 408 | 429),
            Self::Missing(_)
            | Self::Read(_)
            | Self::Size(_)
            | Self::Request(_)
            | Self::Answer(_)
            | Self::Canceled
            | Self::Stalled(_)
            | Self::TimeRanOut => false,
        }
    }

    /// The kind of the failure, for the server and the user.
    fn reason(&self) -> ArtifactFailureReason {
        match self {
            Self::Missing(_) => ArtifactFailureReason::NoFile,
            Self::Refused {
                code: Some(code), ..
            } if *code == ErrorCode::ArtifactLimit.code() => ArtifactFailureReason::ArtifactLimit,
            Self::Refused { .. }
            | Self::Transport(_)
            | Self::Read(_)
            | Self::Size(_)
            | Self::Request(_)
            | Self::Answer(_)
            | Self::Canceled
            | Self::Stalled(_)
            | Self::TimeRanOut => ArtifactFailureReason::UploadFailed,
        }
    }

    /// Whether a chunk that failed this way may resume from the offset the upload holds.
    fn may_resume(&self) -> bool {
        self.is_transient() || matches!(self, Self::Refused { status: 416, .. })
    }
}

struct Uploader<'a> {
    agent: ureq::Agent,
    /// The report's upload route
    uploads: String,
    bearer: String,
    iteration: Iteration,
    cancel_flag: &'a AtomicBool,
    retry: Retry,
    cut_off: JobDeadline,
    log: &'a Logger,
}

impl<'a> Uploader<'a> {
    fn new(
        log: &'a Logger,
        host: &Url,
        project: ProjectUuid,
        claimed: &JsonClaimedArtifacts,
        cancel_flag: &'a AtomicBool,
        uploads: Uploads,
    ) -> Self {
        let config = ureq::Agent::config_builder()
            .user_agent("bencher-runner/1.0")
            .http_status_as_error(false)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(ANSWER_TIMEOUT))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            uploads: format!(
                "{}/v0/projects/{project}/reports/{}/uploads",
                host.as_str().trim_end_matches('/'),
                claimed.report
            ),
            bearer: bencher_json::bearer_header(claimed.token.as_ref()),
            iteration: claimed.iteration,
            cancel_flag,
            retry: uploads.retry,
            cut_off: uploads.cut_off,
            log,
        }
    }

    /// Start, chunks, then the finish with the file's digest.
    fn upload(
        &self,
        path: &ArtifactPath,
        region: &FileRegion,
    ) -> Result<JsonArtifact, UploadError> {
        let digest = self.digest(region)?;
        let size = ArtifactSize::try_from(region.len()).map_err(UploadError::Size)?;
        let new_artifact = JsonNewArtifact {
            iteration: self.iteration,
            path: path.clone(),
            size,
        };
        let upload = self.with_retry(|| self.start(&new_artifact))?;
        self.send_chunks(&upload, region)?;
        let finish = JsonArtifactFinish { digest };
        self.with_retry(|| self.finish(upload.upload, &finish))
    }

    fn start(&self, new_artifact: &JsonNewArtifact) -> Result<JsonArtifactUpload, UploadError> {
        let body = serde_json::to_vec(new_artifact).map_err(UploadError::Request)?;
        answer(
            self.agent
                .post(&self.uploads)
                .header(bencher_json::AUTHORIZATION, &self.bearer)
                .content_type("application/json")
                .config()
                .timeout_global(Some(self.time_left()?))
                .build()
                .send(&body[..]),
        )
    }

    /// Sends the file from the upload's offset in chunks. A chunk that fails is sent again from
    /// the offset the upload then holds, as long as the upload keeps moving: an answer that does
    /// not move it forward counts as a stall.
    fn send_chunks(
        &self,
        upload: &JsonArtifactUpload,
        region: &FileRegion,
    ) -> Result<(), UploadError> {
        let chunk_size = upload.chunk_size.max(1);
        let size = region.len();
        let mut offset = upload.offset;
        let mut stalled = 0;
        while offset < size {
            self.check_canceled()?;
            let len = chunk_size.min(size - offset);
            let (held, error) = match self.patch(upload.upload, offset, region, len) {
                Ok(sent) => (sent.offset, None),
                Err(error) if error.may_resume() => {
                    (self.with_retry(|| self.offset(upload.upload))?, Some(error))
                },
                Err(error) => return Err(error),
            };
            // The server's offset is where the next chunk starts, ahead of the runner's or not.
            let moved = held > offset;
            offset = held;
            if moved {
                stalled = 0;
            } else {
                stalled += 1;
                if stalled >= self.retry.tries {
                    return Err(error.unwrap_or(UploadError::Stalled(offset)));
                }
                warn!(self.log, "Artifact chunk not stored, sending it again";
                    "offset" => offset,
                    "error" => error.as_ref().map(bencher_logger::capped),
                );
                self.wait(stalled)?;
            }
        }
        Ok(())
    }

    fn patch(
        &self,
        upload: ArtifactUuid,
        offset: u64,
        region: &FileRegion,
        len: u64,
    ) -> Result<JsonArtifactUpload, UploadError> {
        let mut chunk = region.reader(offset, len);
        answer(
            self.agent
                .patch(format!("{}/{upload}?offset={offset}", self.uploads))
                .header(bencher_json::AUTHORIZATION, &self.bearer)
                .header("Content-Length", len.to_string())
                .content_type("application/octet-stream")
                .config()
                .timeout_global(Some(self.time_left()?))
                .build()
                .send(ureq::SendBody::from_reader(&mut chunk)),
        )
    }

    fn offset(&self, upload: ArtifactUuid) -> Result<u64, UploadError> {
        let status: JsonArtifactUpload = answer(
            self.agent
                .get(format!("{}/{upload}", self.uploads))
                .header(bencher_json::AUTHORIZATION, &self.bearer)
                .config()
                .timeout_global(Some(self.time_left()?))
                .build()
                .call(),
        )?;
        Ok(status.offset)
    }

    fn finish(
        &self,
        upload: ArtifactUuid,
        finish: &JsonArtifactFinish,
    ) -> Result<JsonArtifact, UploadError> {
        let body = serde_json::to_vec(finish).map_err(UploadError::Request)?;
        answer(
            self.agent
                .put(format!("{}/{upload}", self.uploads))
                .header(bencher_json::AUTHORIZATION, &self.bearer)
                .content_type("application/json")
                .config()
                .timeout_global(Some(self.time_left()?))
                .build()
                .send(&body[..]),
        )
    }

    /// Sends a request until the server answers it, up to the retry's tries.
    fn with_retry<T, F>(&self, mut request: F) -> Result<T, UploadError>
    where
        F: FnMut() -> Result<T, UploadError>,
    {
        let mut tries = 1;
        loop {
            self.check_canceled()?;
            match request() {
                Err(error) if error.is_transient() && tries < self.retry.tries => {
                    warn!(self.log, "Artifact request not answered, sending it again";
                        "error" => bencher_logger::capped(&error),
                    );
                    self.wait(tries)?;
                    tries += 1;
                },
                result => return result,
            }
        }
    }

    /// Waits before resend number `resend`, and ends at once on a cancel or at the cut-off.
    fn wait(&self, resend: u32) -> Result<(), UploadError> {
        let wait = self.retry.wait(resend);
        let until = std::time::Instant::now() + wait;
        while std::time::Instant::now() < until {
            self.check_canceled()?;
            std::thread::sleep(Duration::from_millis(50).min(wait).min(self.time_left()?));
        }
        self.time_left().map(drop)
    }

    /// The time left before the cut-off, which ends every request and wait.
    fn time_left(&self) -> Result<Duration, UploadError> {
        let left = self.cut_off.remaining();
        if left.is_zero() {
            Err(UploadError::TimeRanOut)
        } else {
            Ok(left)
        }
    }

    /// The SHA-256 digest of the region's bytes, read a part at a time, until the cut-off.
    fn digest(&self, region: &FileRegion) -> Result<ArtifactDigest, UploadError> {
        let mut reader = region.reader(0, region.len());
        let mut hasher = sha2::Sha256::new();
        let mut buffer = vec![0; READ_SIZE];
        loop {
            self.time_left()?;
            let read = reader.read(&mut buffer).map_err(UploadError::Read)?;
            let Some(data) = buffer.get(..read).filter(|data| !data.is_empty()) else {
                break;
            };
            hasher.update(data);
        }
        format!("sha256:{}", hex::encode(hasher.finalize()))
            .parse()
            .map_err(|e| UploadError::Read(std::io::Error::other(e)))
    }

    fn check_canceled(&self) -> Result<(), UploadError> {
        if self.cancel_flag.load(Ordering::SeqCst) {
            Err(UploadError::Canceled)
        } else {
            Ok(())
        }
    }
}

/// The JSON of a successful answer, or the server's own message for any other.
fn answer<T>(
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<T, UploadError>
where
    T: DeserializeOwned,
{
    let response = response.map_err(UploadError::Transport)?;
    let status = response.status();
    let body = response
        .into_body()
        .read_to_string()
        .map_err(UploadError::Transport)?;
    if status.is_success() {
        serde_json::from_str(&body).map_err(UploadError::Answer)
    } else {
        let json = serde_json::from_str::<serde_json::Value>(&body).unwrap_or_default();
        let field = |name: &str| json.get(name)?.as_str().map(ToOwned::to_owned);
        Err(UploadError::Refused {
            status: status.as_u16(),
            code: field("error_code"),
            message: field("message").unwrap_or(body),
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead as _, BufReader, Seek as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc::{SyncSender, sync_channel};
    use std::sync::{Arc, Mutex};

    use ureq::unversioned::resolver::DefaultResolver;
    use ureq::unversioned::transport::{ConnectionDetails, Connector};

    use super::*;

    const CHUNK: u64 = 64 * 1024;
    const FAST: Retry = Retry {
        first: Duration::from_millis(10),
        tries: 4,
    };

    /// What the server should do to the next of each request.
    #[derive(Debug, Default)]
    pub(in crate::up) struct Faults {
        /// Cut the connection part way through this PATCH, counted from 1, before it commits.
        cut_patch: Option<usize>,
        /// Store the row of this PUT, counted from 1, then cut the connection before the answer.
        lose_finish: Option<usize>,
        /// Refuse the start of this path with this status and message.
        refuse_start: Option<(String, u16, String)>,
        /// Drop all but the first chunk at this PATCH, counted from 1, and refuse it as at the
        /// wrong offset, as an upload that lost bytes does.
        rewind_patch: Option<usize>,
        /// Answer every PATCH with the offset the upload already held, and store nothing.
        stuck_patches: bool,
        /// Answer this many requests first, of any kind, with 503.
        unavailable: usize,
        /// Wait this long before each answer to a start, a chunk, a read of the offset, or a
        /// finish.
        slow_start: Option<Duration>,
        slow_patch: Option<Duration>,
        slow_status: Option<Duration>,
        slow_finish: Option<Duration>,
        /// Send the answer to each start 1 byte at a time, far apart.
        drip_start: bool,
    }

    impl Faults {
        /// Every PATCH answered `wait` late.
        pub(in crate::up) fn slow(wait: Duration) -> Self {
            Self {
                slow_patch: Some(wait),
                ..Self::default()
            }
        }
    }

    /// What the server saw and stored.
    #[derive(Debug, Default)]
    struct Seen {
        requests: usize,
        patches: Vec<u64>,
        statuses: usize,
        finishes: usize,
        /// Each upload's path, its bytes, and its row once a finish wrote it.
        uploads: HashMap<String, (String, Vec<u8>, Option<serde_json::Value>)>,
    }

    /// The report's upload routes on localhost, serving one request at a time.
    pub(in crate::up) struct TestServer {
        host: Url,
        seen: Arc<Mutex<Seen>>,
        _server: std::thread::JoinHandle<()>,
    }

    impl TestServer {
        pub(in crate::up) fn start(faults: Faults) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let host = format!("http://{}/", listener.local_addr().unwrap())
                .parse()
                .unwrap();
            let seen = Arc::new(Mutex::new(Seen::default()));
            let server_seen = Arc::clone(&seen);
            let server = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    serve(stream, &server_seen, &faults);
                }
            });
            Self {
                host,
                seen,
                _server: server,
            }
        }

        pub(in crate::up) fn host(&self) -> &Url {
            &self.host
        }

        /// What a Job's message carries for the server's routes.
        pub(in crate::up) fn claimed() -> JsonClaimedArtifacts {
            JsonClaimedArtifacts {
                report: bencher_json::ReportUuid::new(),
                iteration: Iteration(1),
                token: TOKEN.parse().unwrap(),
                grace_period: 2,
            }
        }

        fn upload(&self, files: Vec<ArtifactFile>) -> Vec<JsonFailedArtifact> {
            self.upload_until(files, JobDeadline::start(Duration::from_mins(1)))
        }

        fn upload_until(
            &self,
            files: Vec<ArtifactFile>,
            cut_off: JobDeadline,
        ) -> Vec<JsonFailedArtifact> {
            upload_to(&self.host, files, FAST, cut_off)
        }

        /// Each stored file's path and bytes, once a finish wrote its row.
        pub(in crate::up) fn stored(&self) -> Vec<(String, Vec<u8>)> {
            let seen = self.seen.lock().unwrap();
            let mut stored: Vec<_> = seen
                .uploads
                .values()
                .filter(|(_, _, row)| row.is_some())
                .map(|(path, bytes, _)| (path.clone(), bytes.clone()))
                .collect();
            stored.sort();
            stored
        }
    }

    const TOKEN: &str =
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";

    fn upload_to(
        host: &Url,
        files: Vec<ArtifactFile>,
        retry: Retry,
        cut_off: JobDeadline,
    ) -> Vec<JsonFailedArtifact> {
        upload_artifacts(
            &crate::log::discard(),
            host,
            ProjectUuid::new(),
            &TestServer::claimed(),
            files,
            &AtomicBool::new(false),
            Uploads { retry, cut_off },
        )
    }

    fn serve(stream: TcpStream, seen: &Mutex<Seen>, faults: &Faults) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let target = parts.next().unwrap_or_default().to_owned();
        let mut length = 0;
        let mut authorized = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            let (name, value) = header.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
            if name.eq_ignore_ascii_case("authorization") {
                authorized = value.trim() == bencher_json::bearer_header(TOKEN);
            }
        }
        assert!(authorized, "{method} {target} without the token");
        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
        let upload = path.rsplit('/').next().unwrap().to_owned();
        if apply_faults(seen, faults, &method) {
            let _body = read_body(&mut reader, length);
            respond(
                stream,
                503,
                &serde_json::json!({ "message": "unavailable" }),
            );
            return;
        }
        let mut seen = seen.lock().unwrap();
        let (status, body) = match method.as_str() {
            "POST" => {
                let body = read_body(&mut reader, length);
                let new: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let artifact_path = new["path"].as_str().unwrap().to_owned();
                if let Some((refused, status, message)) = &faults.refuse_start
                    && *refused == artifact_path
                {
                    let code = if *status == 413 {
                        "artifact_limit"
                    } else {
                        "upload_invalid"
                    };
                    (
                        *status,
                        serde_json::json!({ "message": message, "error_code": code }),
                    )
                } else {
                    let upload = ArtifactUuid::new().to_string();
                    seen.uploads
                        .insert(upload.clone(), (artifact_path, Vec::new(), None));
                    if faults.drip_start {
                        drop(seen);
                        drip(stream, &upload_json(&upload, 0));
                        return;
                    }
                    (201, upload_json(&upload, 0))
                }
            },
            "PATCH" => {
                let Patched::Answer(status, body) =
                    serve_patch(&mut reader, &mut seen, faults, &upload, query, length)
                else {
                    return;
                };
                (status, body)
            },
            "GET" => {
                seen.statuses += 1;
                let held = seen.uploads[&upload].1.len() as u64;
                (200, upload_json(&upload, held))
            },
            "PUT" => {
                let Finished::Answer(status, body) =
                    serve_finish(&mut reader, &mut seen, faults, &upload, length)
                else {
                    return;
                };
                (status, body)
            },
            other => panic!("unexpected {other}"),
        };
        drop(seen);
        respond(stream, status, &body);
    }

    /// Counts the request and applies its faults: whether to answer it with 503, or else a wait
    /// as long as the faults say for its kind.
    fn apply_faults(seen: &Mutex<Seen>, faults: &Faults, method: &str) -> bool {
        let requests = {
            let mut seen = seen.lock().unwrap();
            seen.requests += 1;
            seen.requests
        };
        if requests <= faults.unavailable {
            return true;
        }
        let slow = match method {
            "POST" => faults.slow_start,
            "PATCH" => faults.slow_patch,
            "GET" => faults.slow_status,
            "PUT" => faults.slow_finish,
            _ => None,
        };
        if let Some(slow) = slow {
            std::thread::sleep(slow);
        }
        false
    }

    /// What the server does with a finish.
    enum Finished {
        /// Store the row, then cut the connection before the answer.
        Lost,
        Answer(u16, serde_json::Value),
    }

    fn serve_finish(
        reader: &mut BufReader<TcpStream>,
        seen: &mut Seen,
        faults: &Faults,
        upload: &str,
        length: u64,
    ) -> Finished {
        seen.finishes += 1;
        let body = read_body(reader, length);
        let finish: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let finishes = seen.finishes;
        let (artifact_path, bytes, row) = seen.uploads.get_mut(upload).unwrap();
        let digest = format!("sha256:{}", hex::encode(sha2::Sha256::digest(&*bytes)));
        if finish["digest"] != digest {
            return Finished::Answer(400, serde_json::json!({ "message": "digest mismatch" }));
        }
        let json = row
            .get_or_insert_with(|| {
                serde_json::json!({
                    "uuid": upload,
                    "iteration": 1,
                    "path": artifact_path,
                    "kind": "bin",
                    "size": bytes.len(),
                    "digest": digest,
                    "created": "2025-01-01T00:00:00Z",
                })
            })
            .clone();
        if faults.lose_finish == Some(finishes) {
            Finished::Lost
        } else {
            Finished::Answer(201, json)
        }
    }

    /// What the server does with a PATCH.
    enum Patched {
        /// Cut the connection part way through the chunk.
        Cut,
        Answer(u16, serde_json::Value),
    }

    fn serve_patch(
        reader: &mut BufReader<TcpStream>,
        seen: &mut Seen,
        faults: &Faults,
        upload: &str,
        query: &str,
        length: u64,
    ) -> Patched {
        seen.patches.push(length);
        let offset: u64 = query.trim_start_matches("offset=").parse().unwrap();
        if faults.cut_patch == Some(seen.patches.len()) {
            let _half = read_body(reader, length.div_euclid(2));
            return Patched::Cut;
        }
        let body = read_body(reader, length);
        let rewind = faults.rewind_patch == Some(seen.patches.len());
        let held = &mut seen.uploads.get_mut(upload).unwrap().1;
        if rewind {
            held.truncate(usize::try_from(CHUNK).unwrap());
            Patched::Answer(416, serde_json::json!({ "message": "wrong offset" }))
        } else if faults.stuck_patches {
            Patched::Answer(200, upload_json(upload, held.len() as u64))
        } else if offset == held.len() as u64 {
            held.extend_from_slice(&body);
            Patched::Answer(200, upload_json(upload, held.len() as u64))
        } else {
            Patched::Answer(416, serde_json::json!({ "message": "wrong offset" }))
        }
    }

    fn read_body(reader: &mut BufReader<TcpStream>, length: u64) -> Vec<u8> {
        let mut body = vec![0; usize::try_from(length).unwrap()];
        reader.read_exact(&mut body).unwrap();
        body
    }

    fn upload_json(upload: &str, offset: u64) -> serde_json::Value {
        serde_json::json!({ "upload": upload, "offset": offset, "chunk_size": CHUNK })
    }

    fn respond(mut stream: TcpStream, status: u16, body: &serde_json::Value) {
        let body = body.to_string();
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        drop(stream.write_all(response.as_bytes()));
    }

    /// Sends a whole answer, 1 byte of its body every 200 ms, which takes longer than `BOUND`.
    fn drip(mut stream: TcpStream, body: &serde_json::Value) {
        let body = body.to_string();
        let head = format!(
            "HTTP/1.1 201 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        if stream.write_all(head.as_bytes()).is_err() {
            return;
        }
        for byte in body.as_bytes() {
            std::thread::sleep(Duration::from_millis(200));
            if stream.write_all(&[*byte]).is_err() {
                return;
            }
        }
    }

    fn file_of(bytes: &[u8]) -> FileRegion {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        FileRegion::whole(file).unwrap()
    }

    pub(in crate::up) fn artifact(path: &str, bytes: &[u8]) -> ArtifactFile {
        ArtifactFile {
            path: path.into(),
            contents: Ok(file_of(bytes)),
        }
    }

    #[test]
    fn a_file_larger_than_a_chunk_goes_up_in_parts_and_resumes_after_a_cut_connection() {
        // Kills an upload sent in one request, which holds the whole file at once, a chunk larger
        // than the server asked for, and a cut chunk that fails the file or skips its bytes.
        let bytes: Vec<u8> = (0..5 * CHUNK + 123).map(|i| (i % 251) as u8).collect();
        let server = TestServer::start(Faults {
            cut_patch: Some(2),
            ..Faults::default()
        });

        let failed = server.upload(vec![artifact("out/large.bin", &bytes)]);

        assert_eq!(failed, Vec::new());
        assert_eq!(server.stored(), [("out/large.bin".to_owned(), bytes)]);
        let seen = server.seen.lock().unwrap();
        assert_eq!(
            seen.patches.len(),
            7,
            "6 chunks and the cut one again: {:?}",
            seen.patches
        );
        assert!(
            seen.patches.iter().all(|len| *len <= CHUNK),
            "{:?}",
            seen.patches
        );
        assert_eq!(seen.statuses, 1, "the offset is read once, after the cut");
    }

    #[test]
    fn a_finish_whose_answer_is_lost_is_sent_again_for_the_same_row() {
        // Kills a runner that gives up on a finish the server could not answer, as during its
        // restart, which loses an artifact whose bytes and row are both in place.
        let server = TestServer::start(Faults {
            lose_finish: Some(1),
            ..Faults::default()
        });

        let failed = server.upload(vec![artifact("a.bin", b"stored once")]);

        assert_eq!(failed, Vec::new());
        assert_eq!(
            server.stored(),
            [("a.bin".to_owned(), b"stored once".to_vec())]
        );
        assert_eq!(server.seen.lock().unwrap().finishes, 2);
    }

    #[test]
    fn a_refused_or_missing_file_is_named_and_the_next_still_goes_up() {
        // Kills a refusal that stops the rest, a failure named without the server's reason, and
        // a missing file that is sent at all.
        let server = TestServer::start(Faults {
            refuse_start: Some((
                "big.bin".to_owned(),
                413,
                "over the Free plan's limit of 1 GB per run".to_owned(),
            )),
            ..Faults::default()
        });

        let failed = server.upload(vec![
            artifact("big.bin", b"too big"),
            ArtifactFile {
                path: "gone.bin".into(),
                contents: Err("The guest left no copy of the file".to_owned()),
            },
            artifact("small.bin", b"fits"),
        ]);

        let failed: Vec<(String, String)> = failed
            .into_iter()
            .map(|failed| (failed.path.to_string(), failed.error))
            .collect();
        assert_eq!(failed.len(), 2, "{failed:?}");
        assert_eq!(failed[0].0, "big.bin");
        assert!(failed[0].1.contains("1 GB per run"), "{}", failed[0].1);
        assert_eq!(
            failed[1],
            (
                "gone.bin".to_owned(),
                "The guest left no copy of the file".to_owned()
            )
        );
        assert_eq!(
            server.stored(),
            [("small.bin".to_owned(), b"fits".to_vec())]
        );
    }

    #[test]
    fn a_failure_names_its_kind() {
        // Kills a runner that does not tell a file with no room, a file with no bytes, and an
        // upload that failed apart.
        for (status, reason) in [
            (413, ArtifactFailureReason::ArtifactLimit),
            (400, ArtifactFailureReason::UploadFailed),
        ] {
            let server = TestServer::start(Faults {
                refuse_start: Some(("a.bin".to_owned(), status, "refused".to_owned())),
                ..Faults::default()
            });

            let failed = server.upload(vec![
                artifact("a.bin", b"bytes"),
                ArtifactFile {
                    path: "gone.bin".into(),
                    contents: Err("The guest left no copy of the file".to_owned()),
                },
            ]);

            let reasons: Vec<_> = failed.iter().map(|failed| failed.reason).collect();
            assert_eq!(reasons, [Some(reason), Some(ArtifactFailureReason::NoFile)]);
        }
    }

    #[test]
    fn the_uploads_stop_at_the_cut_off_and_name_each_file_they_did_not_store() {
        // Kills uploads with no cut-off, which outlast the server's deadline and lose the job's
        // results, and a request whose wait runs past the cut-off.
        let server = TestServer::start(Faults {
            slow_patch: Some(SLOW),
            ..Faults::default()
        });
        let started = std::time::Instant::now();

        let failed = server.upload_until(
            vec![artifact("slow.bin", b"slow"), artifact("next.bin", b"next")],
            JobDeadline::start(CUT),
        );

        let elapsed = started.elapsed();
        assert!(
            elapsed < BOUND,
            "the uploads ran {elapsed:?} past a cut-off of {CUT:?}"
        );
        let failed: Vec<(String, String)> = failed
            .into_iter()
            .map(|failed| (failed.path.to_string(), failed.error))
            .collect();
        assert_eq!(
            failed,
            [
                ("slow.bin".to_owned(), TIME_RAN_OUT.to_owned()),
                ("next.bin".to_owned(), TIME_RAN_OUT.to_owned()),
            ]
        );
        assert_eq!(server.stored(), Vec::new());
    }

    #[test]
    fn a_rewound_upload_resends_from_the_servers_offset() {
        // Kills a resume that moves only forward, which never resends the bytes an upload lost.
        let bytes: Vec<u8> = (0..3 * CHUNK).map(|i| (i % 249) as u8).collect();
        let server = TestServer::start(Faults {
            rewind_patch: Some(3),
            ..Faults::default()
        });

        let failed = server.upload(vec![artifact("rewound.bin", &bytes)]);

        assert_eq!(failed, Vec::new());
        assert_eq!(server.stored(), [("rewound.bin".to_owned(), bytes)]);
    }

    #[test]
    fn an_answer_that_never_moves_the_offset_fails_the_file() {
        // Kills a resume that takes an answer at the same offset as progress, and loops forever.
        let server = TestServer::start(Faults {
            stuck_patches: true,
            ..Faults::default()
        });
        let started = std::time::Instant::now();

        let failed = server.upload(vec![artifact("stuck.bin", b"never moves")]);

        assert!(
            started.elapsed() < Duration::from_secs(10),
            "a stalled upload ran {:?}, to its cut-off",
            started.elapsed()
        );
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(failed[0].path.to_string(), "stuck.bin");
        assert!(
            failed[0].error.contains("no progress"),
            "{}",
            failed[0].error
        );
        assert_eq!(server.stored(), Vec::new());
    }

    #[test]
    fn the_default_retry_outlasts_a_restart_of_the_server() {
        // Kills a first wait, a growth, or a count of tries that gives up while the server
        // restarts, or that holds the job for minutes.
        let waits: Duration = (1..Retry::DEFAULT.tries)
            .map(|resend| Retry::DEFAULT.wait(resend))
            .sum();

        assert!(
            (Duration::from_mins(1)..Duration::from_secs(90)).contains(&waits),
            "the default retry waits {waits:?} in all"
        );
    }

    /// The cut-off of each test of a slow or absent server.
    const CUT: Duration = Duration::from_millis(800);
    /// Sends a request again only past `BOUND`.
    const RETRY: Retry = Retry {
        first: SLOW,
        tries: 7,
    };
    /// How long after the start of the uploads they must end: far past the cut-off, so a slow
    /// machine meets it too, but short of the first wait of `RETRY` and of each slow answer.
    const BOUND: Duration = Duration::from_secs(10);
    /// How long a slow server waits before it answers.
    const SLOW: Duration = Duration::from_secs(30);

    /// Uploads 1 file with `RETRY` until a cut-off of `CUT`, and checks that the uploads end by
    /// `BOUND` and name the file as failed for want of time.
    fn assert_ends_at_the_cut_off(host: &Url) {
        let started = std::time::Instant::now();

        let failed = upload_to(
            host,
            vec![artifact("a.bin", b"cut off")],
            RETRY,
            JobDeadline::start(CUT),
        );

        let elapsed = started.elapsed();
        assert!(
            elapsed < BOUND,
            "the uploads ran {elapsed:?} past a cut-off of {CUT:?}"
        );
        let failed: Vec<(String, String)> = failed
            .into_iter()
            .map(|failed| (failed.path.to_string(), failed.error))
            .collect();
        assert_eq!(failed, [("a.bin".to_owned(), TIME_RAN_OUT.to_owned())]);
    }

    /// Connects to no server, and sends the time that each request has in all.
    #[derive(Debug)]
    struct NoServer(SyncSender<Option<Duration>>);

    impl Connector for NoServer {
        type Out = ();

        fn connect(
            &self,
            details: &ConnectionDetails,
            _chained: Option<()>,
        ) -> Result<Option<()>, ureq::Error> {
            _ = self.0.send(details.config.timeouts().global);
            Err(ureq::Error::ConnectionFailed)
        }
    }

    #[test]
    fn each_request_has_only_the_time_left() {
        // Kills a request with twice the time left, or with the whole time again, which ends past
        // the cut-off, and one with less, which gives up on a slow server too soon.
        let log = crate::log::discard();
        let cancel_flag = AtomicBool::new(false);
        let cut_off = JobDeadline::start(Duration::from_mins(1));
        let (server, asked) = sync_channel(1);
        let mut uploader = Uploader::new(
            &log,
            &"http://127.0.0.1/".parse().unwrap(),
            ProjectUuid::new(),
            &TestServer::claimed(),
            &cancel_flag,
            Uploads {
                retry: FAST,
                cut_off,
            },
        );
        uploader.agent = ureq::Agent::with_parts(
            uploader.agent.config().clone(),
            NoServer(server),
            DefaultResolver::default(),
        );
        let upload = ArtifactUuid::new();
        let region = file_of(b"chunk");
        let new_artifact = JsonNewArtifact {
            iteration: Iteration(1),
            path: "a.bin".parse().unwrap(),
            size: ArtifactSize::try_from(region.len()).unwrap(),
        };
        let finish = JsonArtifactFinish {
            digest: uploader.digest(&region).unwrap(),
        };
        let requests: [(&str, &dyn Fn()); 4] = [
            ("start", &|| drop(uploader.start(&new_artifact))),
            ("chunk", &|| {
                drop(uploader.patch(upload, 0, &region, region.len()));
            }),
            ("offset", &|| drop(uploader.offset(upload))),
            ("finish", &|| drop(uploader.finish(upload, &finish))),
        ];

        for (name, request) in requests {
            let before = cut_off.remaining();
            request();
            let after = cut_off.remaining();

            let had = asked.try_recv().unwrap();
            assert!(
                had.is_some_and(|had| (after..=before).contains(&had)),
                "the {name} had {had:?} of the {before:?} left"
            );
        }
    }

    #[test]
    fn a_slow_start_ends_at_the_cut_off() {
        // Kills a start with no timeout, which waits for the server's answer past the cut-off.
        let server = TestServer::start(Faults {
            slow_start: Some(SLOW),
            ..Faults::default()
        });
        assert_ends_at_the_cut_off(server.host());
    }

    #[test]
    fn a_dripped_answer_ends_at_the_cut_off() {
        // Kills a timeout on each read alone, which an answer sent a byte at a time never meets.
        let server = TestServer::start(Faults {
            drip_start: true,
            ..Faults::default()
        });
        assert_ends_at_the_cut_off(server.host());
    }

    #[test]
    fn a_slow_read_of_the_offset_ends_at_the_cut_off() {
        // Kills a read of the offset with no timeout, after a chunk that was cut.
        let server = TestServer::start(Faults {
            cut_patch: Some(1),
            slow_status: Some(SLOW),
            ..Faults::default()
        });
        assert_ends_at_the_cut_off(server.host());
    }

    #[test]
    fn a_slow_finish_ends_at_the_cut_off() {
        // Kills a finish with no timeout, which waits for the server's answer past the cut-off.
        let server = TestServer::start(Faults {
            slow_finish: Some(SLOW),
            ..Faults::default()
        });
        assert_ends_at_the_cut_off(server.host());
    }

    #[test]
    fn a_server_that_never_answers_ends_at_the_cut_off() {
        // Kills a wait between tries that ignores the cut-off, and one that sends the next request
        // before it ends.
        let server = TestServer::start(Faults {
            unavailable: usize::MAX,
            ..Faults::default()
        });
        assert_ends_at_the_cut_off(server.host());
        assert!(
            server.seen.lock().unwrap().requests <= 1,
            "the first wait ends past the cut-off"
        );
    }

    #[test]
    fn a_down_server_ends_at_the_cut_off() {
        // Kills a wait between tries that ignores the cut-off, for a server that is not there.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host: Url = format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        drop(listener);
        assert_ends_at_the_cut_off(&host);
    }

    #[test]
    fn a_long_hash_ends_at_the_cut_off_and_sends_nothing() {
        // Kills a hash of the file with no cut-off, or one that seldom looks at it, which reads on
        // past it. The file's position tells how far the hash read, which no stall adds to.
        const LEN: u64 = 4 * 1024 * 1024 * 1024;
        let server = TestServer::start(Faults::default());
        let file = tempfile::tempfile().unwrap();
        file.set_len(LEN).unwrap();
        let file = Arc::new(file);

        let failed = upload_to(
            server.host(),
            vec![ArtifactFile {
                path: "sparse.bin".into(),
                contents: Ok(FileRegion::new(Arc::clone(&file), 0, LEN)),
            }],
            Retry::DEFAULT,
            JobDeadline::start(Duration::from_millis(10)),
        );

        let read = (&*file).stream_position().unwrap();
        assert!(read < 64 * 1024 * 1024, "the hash read {read} bytes");
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(failed[0].error, TIME_RAN_OUT);
        assert_eq!(server.seen.lock().unwrap().requests, 0);
    }

    #[test]
    fn a_last_try_that_times_out_at_the_cut_off_names_the_time_ran_out() {
        // Kills a failure that names the transport's time-out, which the cut-off caused. A slow
        // machine may meet the cut-off before the last try, whose failure then names it too.
        let server = TestServer::start(Faults {
            unavailable: 1,
            slow_start: Some(SLOW),
            ..Faults::default()
        });
        let started = std::time::Instant::now();

        let failed = upload_to(
            server.host(),
            vec![artifact("a.bin", b"last try")],
            Retry {
                first: Duration::from_millis(10),
                tries: 2,
            },
            JobDeadline::start(CUT),
        );

        let elapsed = started.elapsed();
        assert!(
            elapsed < BOUND,
            "the uploads ran {elapsed:?} past a cut-off of {CUT:?}"
        );
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(failed[0].error, TIME_RAN_OUT);
    }
}
