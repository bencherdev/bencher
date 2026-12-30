//! OCI Distribution registry client.
//!
//! This module implements the OCI Distribution Specification for pulling images
//! from container registries. It supports Bearer token authentication.
//!
//! See: <https://github.com/opencontainers/distribution-spec/blob/main/spec.md>

use std::fs;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

use crate::digest::{DigestHasher, parse_digest};
use crate::error::OciError;
use crate::layer::refuse_stopped;
use crate::oci_arch;
use crate::store::BlobStore;
use bencher_valid::ImageDigest;
use camino::{Utf8Path, Utf8PathBuf};

/// Media types for manifests.
const MANIFEST_MEDIA_TYPES: &[&str] = &[
    "application/vnd.oci.image.manifest.v1+json",
    "application/vnd.oci.image.index.v1+json",
    "application/vnd.docker.distribution.manifest.v2+json",
    "application/vnd.docker.distribution.manifest.list.v2+json",
];

pub use bencher_valid::ImageReference;

/// Bounds connecting to the registry, TLS handshake included, so a
/// black-holed host fails fast.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Bounds the lookup of the registry's name.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(30);

/// How often a pull that waits for the registry looks for its stop.
const STOP_POLL: Duration = Duration::from_millis(20);

/// Bounds the wait for a response's headers, though not its body, so a
/// registry that never answers fails fast.
const RESPONSE_HEADERS_TIMEOUT: Duration = Duration::from_secs(60);

/// Select the best platform manifest from an index/manifest list.
///
/// Prefers `linux` + current architecture. Falls back to first manifest.
fn select_platform_manifest(
    manifests: &[bencher_json::oci::OciManifestDescriptor],
) -> Result<&bencher_json::oci::OciManifestDescriptor, OciError> {
    let first = manifests
        .first()
        .ok_or_else(|| OciError::Registry("Empty manifests array".to_owned()))?;

    let target_arch = oci_arch();

    // Find a manifest matching linux + current architecture
    let platform_match = manifests.iter().find(|m| {
        m.platform
            .as_ref()
            .is_some_and(|p| p.os == "linux" && p.architecture == target_arch)
    });

    // Fall back to first manifest if no platform match
    Ok(platform_match.unwrap_or(first))
}

/// Resolve the blob path for a given digest under the blobs directory.
///
/// OCI layout stores blobs at `blobs/<algorithm>/<hex>`.
fn blob_path_for_digest(
    blobs_base: &Utf8Path,
    digest: &ImageDigest,
) -> std::io::Result<Utf8PathBuf> {
    let dir = blobs_base.join(digest.algorithm());
    fs::create_dir_all(&dir)?;
    Ok(dir.join(digest.hex_hash()))
}

/// OCI registry client for pulling images.
pub struct RegistryClient {
    /// HTTP agent.
    agent: ureq::Agent,

    /// URL scheme for registry requests.
    scheme: RegistryScheme,

    /// Base JWT token for authentication (provided at startup).
    base_token: Option<bencher_valid::Secret>,

    /// When the pull started and how long every request it makes may take in all.
    timeout: Option<(Instant, Duration)>,
}

impl RegistryClient {
    /// Create a new registry client without authentication.
    ///
    /// Requests to registries that require auth will fail with 401.
    pub fn new() -> Result<Self, OciError> {
        let config = ureq::Agent::config_builder()
            .user_agent("bencher-runner/1.0")
            .http_status_as_error(false)
            .timeout_resolve(Some(RESOLVE_TIMEOUT))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(RESPONSE_HEADERS_TIMEOUT))
            .build();
        let agent = ureq::Agent::new_with_config(config);

        Ok(Self {
            agent,
            scheme: RegistryScheme::Https,
            base_token: None,
            timeout: None,
        })
    }

    /// Create a new registry client with a JWT for authentication.
    ///
    /// The token is sent directly as a Bearer token on all requests.
    /// If the registry rejects it (401), the request fails.
    pub fn with_token(token: &str) -> Result<Self, OciError> {
        let mut client = Self::new()?;
        client.base_token = Some(
            token
                .parse()
                .map_err(|e| OciError::Registry(format!("Invalid token: {e}")))?,
        );
        Ok(client)
    }

    /// Set the URL scheme for registry requests.
    #[must_use]
    pub fn with_scheme(mut self, scheme: RegistryScheme) -> Self {
        self.scheme = scheme;
        self
    }

    /// Bound the pull, from now, by `timeout`.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some((Instant::now(), timeout));
        self
    }

    /// Build a registry URL for the given path.
    fn registry_url(&self, registry: &str, path: &str) -> String {
        format!("{}://{registry}{path}", self.scheme.as_str())
    }

    /// Pull an image from a registry into an OCI layout at `output_dir`, which
    /// keeps the index and manifests, while the config and layer blobs go to
    /// `store`.
    ///
    /// The manifest always comes from the registry. A blob already in `store`
    /// is not downloaded again, and every blob the image uses is stamped.
    ///
    /// After an error the client is of no further use.
    pub fn pull(
        &mut self,
        image_ref: &ImageReference,
        output_dir: &Utf8Path,
        store: &BlobStore,
    ) -> Result<PulledBlobs, OciError> {
        self.pull_unless(image_ref, output_dir, store, &|| false)
    }

    /// Like [`Self::pull`], but ends with [`OciError::Stopped`] soon after
    /// `should_stop` first says so, from when on it must say so for good, and
    /// leaves no part of a blob. The client is then of no further use.
    ///
    /// A stop ends every wait for the registry but 2, which only their own
    /// timeouts end: the lookup of its name, and the TCP connect.
    pub fn pull_until(
        &mut self,
        image_ref: &ImageReference,
        output_dir: &Utf8Path,
        store: &BlobStore,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<PulledBlobs, OciError> {
        self.shut_down_once(should_stop, || {
            self.pull_unless(image_ref, output_dir, store, should_stop)
        })
        // A stop fails a read, which ureq reports as an error of its own.
        .map_err(|e| if should_stop() { OciError::Stopped } else { e })
    }

    /// Calls `work`, and shuts the agent down if `should_stop` says so before
    /// `work` returns, which fails its reads.
    fn shut_down_once<T>(
        &self,
        should_stop: &(dyn Fn() -> bool + Sync),
        work: impl FnOnce() -> T,
    ) -> T {
        let agent = self.agent.clone();
        let (working, done) = mpsc::sync_channel::<()>(0);
        std::thread::scope(|scope| {
            // Dropped when the work returns or panics, which ends the thread.
            let _working = working;
            scope.spawn(move || {
                while done.recv_timeout(STOP_POLL) == Err(RecvTimeoutError::Timeout) {
                    if should_stop() {
                        agent.shutdown();
                        return;
                    }
                }
            });
            work()
        })
    }

    fn pull_unless(
        &self,
        image_ref: &ImageReference,
        output_dir: &Utf8Path,
        store: &BlobStore,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<PulledBlobs, OciError> {
        // Create output directory structure (sha256 dir always; sha512 created on demand)
        let blobs_base = output_dir.join("blobs");
        fs::create_dir_all(blobs_base.join("sha256"))?;

        // Write oci-layout file
        let layout_path = output_dir.join("oci-layout");
        fs::write(&layout_path, r#"{"imageLayoutVersion":"1.0.0"}"#)?;

        // Pull manifest
        let (manifest_digest, manifest_bytes) = self.pull_manifest(image_ref)?;

        // Save manifest blob
        let manifest_path = blob_path_for_digest(&blobs_base, &parse_digest(&manifest_digest)?)?;
        fs::write(&manifest_path, &manifest_bytes)?;

        // Parse manifest to determine type and extract layers/config
        let parsed = bencher_json::oci::Manifest::from_bytes(&manifest_bytes)
            .map_err(|e| OciError::Registry(format!("Failed to parse manifest: {e}")))?;

        // If this is an index/manifest list, select the best platform manifest and pull it.
        // Update manifest_digest/manifest_bytes so index.json references the resolved
        // platform manifest, not the manifest list.
        let mut manifest_digest = manifest_digest;
        let mut manifest_bytes = manifest_bytes;
        let image_manifest = match &parsed {
            bencher_json::oci::Manifest::OciImageIndex(index) => {
                let desc = select_platform_manifest(&index.manifests)?;
                let nested_digest = parse_digest(&desc.digest)?;
                let (_, nested_bytes) = self.pull_manifest_by_digest(image_ref, &nested_digest)?;

                // Save nested manifest blob
                let nested_path = blob_path_for_digest(&blobs_base, &nested_digest)?;
                fs::write(&nested_path, &nested_bytes)?;

                let nested: bencher_json::oci::OciImageManifest =
                    serde_json::from_slice(&nested_bytes)?;
                manifest_digest.clone_from(&desc.digest);
                manifest_bytes = nested_bytes;
                nested
            },
            bencher_json::oci::Manifest::DockerManifestList(list) => {
                let desc = select_platform_manifest(&list.manifests)?;
                let nested_digest = parse_digest(&desc.digest)?;
                let (_, nested_bytes) = self.pull_manifest_by_digest(image_ref, &nested_digest)?;

                // Save nested manifest blob
                let nested_path = blob_path_for_digest(&blobs_base, &nested_digest)?;
                fs::write(&nested_path, &nested_bytes)?;

                let nested: bencher_json::oci::OciImageManifest =
                    serde_json::from_slice(&nested_bytes)?;
                manifest_digest.clone_from(&desc.digest);
                manifest_bytes = nested_bytes;
                nested
            },
            bencher_json::oci::Manifest::OciImageManifest(m) => m.clone(),
            bencher_json::oci::Manifest::DockerManifestV2(m) => {
                // Convert Docker V2 fields to OCI manifest fields
                bencher_json::oci::OciImageManifest {
                    schema_version: m.schema_version,
                    media_type: Some(m.media_type.clone()),
                    config: m.config.clone(),
                    layers: m.layers.clone(),
                    subject: None,
                    annotations: None,
                    artifact_type: None,
                }
            },
        };

        // Every digest is parsed before any of them reaches the store.
        let digests = std::iter::once(&image_manifest.config)
            .chain(&image_manifest.layers)
            .map(|blob| parse_digest(&blob.digest))
            .collect::<Result<Vec<_>, _>>()?;
        let mut pulled = PulledBlobs::default();
        for digest in &digests {
            let path = store.writable_path(digest)?;
            if path
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_file())
            {
                pulled.reused += 1;
            } else {
                pulled.bytes += self.download_blob(image_ref, digest, &path, should_stop)?;
                pulled.downloaded += 1;
            }
            stamp(&path)?;
        }

        // Write index.json
        let index = serde_json::json!({
            "schemaVersion": 2,
            "manifests": [{
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": manifest_digest,
                "size": manifest_bytes.len()
            }]
        });
        let index_path = output_dir.join("index.json");
        fs::write(&index_path, serde_json::to_string_pretty(&index)?)?;

        Ok(pulled)
    }

    /// Pull an image manifest.
    fn pull_manifest(&self, image_ref: &ImageReference) -> Result<(String, Vec<u8>), OciError> {
        let url = self.registry_url(
            image_ref.registry(),
            &format!(
                "/v2/{}/manifests/{}",
                image_ref.repository(),
                image_ref.reference()
            ),
        );

        let accept = MANIFEST_MEDIA_TYPES.join(", ");

        let mut response = self.authenticated_request(&url, &accept)?;

        let content_length = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<usize>().ok());

        let bytes = response
            .body_mut()
            .read_to_vec()
            .map_err(|e| registry_error("Failed to read manifest", &e))?;

        if let Some(expected_len) = content_length
            && bytes.len() != expected_len
        {
            return Err(OciError::Registry(format!(
                "Content-Length mismatch for manifest: expected {expected_len}, got {}",
                bytes.len()
            )));
        }

        // Compute digest: use the algorithm from the reference when pulling by digest,
        // otherwise default to SHA-256.
        let algorithm = if image_ref.is_digest() {
            parse_digest(image_ref.reference())?.algorithm().to_owned()
        } else {
            "sha256".to_owned()
        };
        let computed_digest = DigestHasher::digest(&algorithm, &bytes)?;

        // Validate digest matches when pulling by digest
        if image_ref.is_digest() && computed_digest != image_ref.reference() {
            return Err(OciError::DigestMismatch {
                expected: image_ref.reference().to_owned(),
                actual: computed_digest,
            });
        }

        Ok((computed_digest, bytes))
    }

    fn pull_manifest_by_digest(
        &self,
        image_ref: &ImageReference,
        digest: &ImageDigest,
    ) -> Result<(String, Vec<u8>), OciError> {
        let url = self.registry_url(
            image_ref.registry(),
            &format!("/v2/{}/manifests/{digest}", image_ref.repository()),
        );

        let accept = MANIFEST_MEDIA_TYPES.join(", ");
        let mut response = self.authenticated_request(&url, &accept)?;

        let bytes = response
            .body_mut()
            .read_to_vec()
            .map_err(|e| registry_error("Failed to read manifest", &e))?;

        let computed_digest = DigestHasher::digest(digest.algorithm(), &bytes)?;
        if computed_digest != digest.as_ref() {
            return Err(OciError::DigestMismatch {
                expected: digest.to_string(),
                actual: computed_digest,
            });
        }

        Ok((computed_digest, bytes))
    }

    /// Streams a blob to a temporary file beside `path`, and renames it into
    /// place only once its length and digest check out, so a file at a digest
    /// path is always the whole blob. Any failure removes the temporary file.
    fn download_blob(
        &self,
        image_ref: &ImageReference,
        digest: &ImageDigest,
        path: &Utf8Path,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<u64, OciError> {
        use std::io::{Read as _, Write as _};

        let url = self.registry_url(
            image_ref.registry(),
            &format!("/v2/{}/blobs/{digest}", image_ref.repository()),
        );

        let mut response = self.authenticated_request(&url, "*/*")?;

        let content_length = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());

        let dir = path
            .parent()
            .ok_or_else(|| OciError::InvalidLayout(format!("No directory for blob {digest}")))?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        let mut hasher = DigestHasher::from_algorithm(digest.algorithm())?;
        let mut total_bytes: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];

        let mut reader = response.body_mut().as_reader();
        loop {
            refuse_stopped(should_stop)?;
            let n = reader
                .read(&mut buf)
                .map_err(|e| registry_error("Failed to read blob stream", &e.into()))?;
            if n == 0 {
                break;
            }
            let chunk = buf.get(..n).ok_or_else(|| {
                OciError::Registry("Read returned more bytes than buffer size".to_owned())
            })?;
            hasher.update(chunk);
            file.write_all(chunk)?;
            total_bytes += n as u64;
        }

        if let Some(expected_len) = content_length
            && total_bytes != expected_len
        {
            return Err(OciError::Registry(format!(
                "Content-Length mismatch for blob {digest}: expected {expected_len}, got {total_bytes}",
            )));
        }

        let computed = hasher.finalize();
        if computed != digest.as_ref() {
            return Err(OciError::DigestMismatch {
                expected: digest.to_string(),
                actual: computed,
            });
        }

        file.as_file().sync_all()?;
        file.persist(path).map_err(std::io::Error::from)?;
        Ok(total_bytes)
    }

    /// Make an authenticated request to the registry.
    fn authenticated_request(
        &self,
        url: &str,
        accept: &str,
    ) -> Result<ureq::http::Response<ureq::Body>, OciError> {
        let mut request = self.agent.get(url).header("Accept", accept);

        if let Some(base_token) = &self.base_token {
            request = request.header(
                bencher_json::AUTHORIZATION,
                &bencher_json::bearer_header(base_token.as_ref()),
            );
        }

        let mut response = request
            .config()
            .timeout_global(self.remaining())
            .build()
            .call()
            .map_err(|e| registry_error("Request failed", &e))?;

        if response.status().is_client_error() {
            return Err(OciError::Refused {
                status: response.status(),
                code: self
                    .refusal_body(&mut response)
                    .and_then(|body| refusal_code(&body)),
            });
        }
        if !response.status().is_success() {
            return Err(OciError::Registry(format!(
                "Request failed with status: {}",
                response.status()
            )));
        }

        Ok(response)
    }

    /// The body of a refusal, or none if it is longer than [`MAX_REFUSAL_BYTES`]
    /// or does not end within [`REFUSAL_TIMEOUT`]. A pull near its end waits for
    /// half of what is left of its timeout, so the refusal still comes before it.
    fn refusal_body(&self, response: &mut ureq::http::Response<ureq::Body>) -> Option<Vec<u8>> {
        let limit = self
            .remaining()
            .map_or(REFUSAL_TIMEOUT, |left| REFUSAL_TIMEOUT.min(left / 2));
        let started = Instant::now();
        let is_late = || started.elapsed() >= limit;
        self.shut_down_once(&is_late, || {
            response
                .body_mut()
                .with_config()
                .limit(MAX_REFUSAL_BYTES)
                .read_to_vec()
        })
        .ok()
        // A body with no length ends without an error when the agent shuts down.
        .filter(|_| !is_late())
    }

    /// What is left of the timeout, or none for one too large for ureq, which
    /// adds it to a later `Instant` of its own and panics past the clock's
    /// range, hence the headroom.
    fn remaining(&self) -> Option<Duration> {
        let (start, timeout) = self.timeout?;
        let remaining = timeout.saturating_sub(start.elapsed());
        Instant::now()
            .checked_add(remaining.saturating_mul(2))
            .map(|_| remaining)
    }
}

/// Marks a blob used now, in its modification time, since a `relatime` mount
/// does not keep access times.
fn stamp(path: &Utf8Path) -> std::io::Result<()> {
    fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(SystemTime::now())
}

/// The config and layer blobs of one pull: those its store already held, and
/// those it downloaded.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PulledBlobs {
    pub reused: usize,
    pub downloaded: usize,
    /// The bytes of the blobs downloaded.
    pub bytes: u64,
}

/// How long the read of a refusal's body may take, so a registry that stalls
/// in it does not hold the pull until its timeout.
const REFUSAL_TIMEOUT: Duration = Duration::from_secs(5);

/// The most bytes read of a refusal's body.
const MAX_REFUSAL_BYTES: u64 = 64 * 1024;

/// The most bytes that a registry's own code may have.
const MAX_REFUSAL_CODE_LEN: usize = 64;

/// The first code in the body of a refusal, if the body is a registry's and the code is one word.
fn refusal_code(body: &[u8]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Refusal {
        errors: Vec<RefusalError>,
    }
    #[derive(serde::Deserialize)]
    struct RefusalError {
        code: String,
    }

    let Refusal { errors } = serde_json::from_slice(body).ok()?;
    let RefusalError { code } = errors.into_iter().next()?;
    let is_word = !code.is_empty()
        && code.len() <= MAX_REFUSAL_CODE_LEN
        && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    is_word.then_some(code)
}

/// Names a timeout as one, rather than as a generic registry failure.
fn registry_error(context: &str, error: &ureq::Error) -> OciError {
    if let ureq::Error::Timeout(timeout) = error {
        OciError::PullTimeout(*timeout)
    } else {
        OciError::Registry(format!("{context}: {error}"))
    }
}

/// URL scheme for registry connections.
#[derive(Debug, Default, Clone, Copy)]
pub enum RegistryScheme {
    /// HTTPS (default for production registries).
    #[default]
    Https,
    /// HTTP (for local/insecure registries).
    Http,
}

impl RegistryScheme {
    fn as_str(self) -> &'static str {
        match self {
            Self::Https => "https",
            Self::Http => "http",
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::ops::Range;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{self, TryRecvError};
    use std::thread::JoinHandle;

    use ureq::unversioned::resolver::DefaultResolver;
    use ureq::unversioned::transport::{
        Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport,
    };

    use super::*;

    #[test]
    fn parse_simple_image() {
        let ref_ = ImageReference::parse("alpine").unwrap();
        assert_eq!(ref_.registry(), "docker.io");
        assert_eq!(ref_.repository(), "library/alpine");
        assert_eq!(ref_.reference(), "latest");
        assert!(!ref_.is_digest());
    }

    #[test]
    fn parse_image_with_tag() {
        let ref_ = ImageReference::parse("alpine:3.18").unwrap();
        assert_eq!(ref_.registry(), "docker.io");
        assert_eq!(ref_.repository(), "library/alpine");
        assert_eq!(ref_.reference(), "3.18");
        assert!(!ref_.is_digest());
    }

    #[test]
    fn parse_user_image() {
        let ref_ = ImageReference::parse("myuser/myimage:v1").unwrap();
        assert_eq!(ref_.registry(), "docker.io");
        assert_eq!(ref_.repository(), "myuser/myimage");
        assert_eq!(ref_.reference(), "v1");
    }

    #[test]
    fn parse_custom_registry() {
        let ref_ = ImageReference::parse("ghcr.io/owner/repo:latest").unwrap();
        assert_eq!(ref_.registry(), "ghcr.io");
        assert_eq!(ref_.repository(), "owner/repo");
        assert_eq!(ref_.reference(), "latest");
    }

    #[test]
    fn parse_registry_with_port() {
        let ref_ = ImageReference::parse("localhost:5000/myimage:v1").unwrap();
        assert_eq!(ref_.registry(), "localhost:5000");
        assert_eq!(ref_.repository(), "myimage");
        assert_eq!(ref_.reference(), "v1");
    }

    #[test]
    fn parse_digest() {
        let ref_ = ImageReference::parse("alpine@sha256:abc123").unwrap();
        assert_eq!(ref_.registry(), "docker.io");
        assert_eq!(ref_.repository(), "library/alpine");
        assert_eq!(ref_.reference(), "sha256:abc123");
        assert!(ref_.is_digest());
    }

    #[test]
    fn a_stalled_layer_download_times_out() {
        // Kills a layer stream the pull's timeout does not reach, which blocks
        // on a stalled registry for as long as it holds the connection open.
        let (_dir, store) = store();
        let registry = StalledRegistry::default();
        let mut client = RegistryClient::new()
            .unwrap()
            .with_scheme(RegistryScheme::Http)
            .with_timeout(Duration::from_hours(1));
        client.agent = ureq::Agent::with_parts(
            client.agent.config().clone(),
            registry.clone(),
            DefaultResolver::default(),
        );
        let output = tempfile::tempdir().unwrap();

        let result = client.pull(
            &ImageReference::parse("127.0.0.1:5000/bench:v1").unwrap(),
            Utf8Path::from_path(output.path()).unwrap(),
            &store,
        );

        assert!(
            registry.stalled.load(Ordering::SeqCst),
            "the pull never reached the layer: {result:?}"
        );
        assert!(
            matches!(result, Err(OciError::PullTimeout(ureq::Timeout::Global))),
            "{result:?}"
        );
    }

    #[test]
    fn a_slow_pull_with_the_largest_timeout_completes() {
        // Kills handing ureq a timeout that overflows its `Instant`, which
        // panics, and a timeout that counts up from the start instead of down,
        // which runs out before the first slow response.
        let registry = FakeRegistry::start(Duration::from_millis(100), LayerResponse::Whole);
        let output = tempfile::tempdir().unwrap();
        let output = Utf8Path::from_path(output.path()).unwrap();

        let result = RegistryClient::new()
            .unwrap()
            .with_scheme(RegistryScheme::Http)
            .with_timeout(Duration::MAX)
            .pull(&registry.image, output, &BlobStore::of_layout(output));

        registry.stop();
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn every_request_draws_on_one_timeout() {
        // Kills giving each request the whole timeout, under which three
        // responses that each take 500 of its 800 ms all arrive.
        let registry = FakeRegistry::start(Duration::from_millis(500), LayerResponse::Whole);
        let output = tempfile::tempdir().unwrap();
        let output = Utf8Path::from_path(output.path()).unwrap();

        let result = RegistryClient::new()
            .unwrap()
            .with_scheme(RegistryScheme::Http)
            .with_timeout(Duration::from_millis(800))
            .pull(&registry.image, output, &BlobStore::of_layout(output));

        registry.stop();
        assert!(
            matches!(result, Err(OciError::PullTimeout(ureq::Timeout::Global))),
            "{result:?}"
        );
    }

    const TOO_MANY: &str =
        r#"{"errors": [{"code": "TOOMANYREQUESTS", "message": "The daily limit"}]}"#;

    #[test]
    fn a_refusal_names_its_status_and_the_registrys_own_code() {
        // Kills a refusal told apart only by its text, one that drops the
        // registry's code or takes a body that is not one for it, one that a
        // body cut off partway hides, and a failure of the registry itself that
        // passes for a refusal.
        let long = format!(r#"{{"errors": [{{"code": "{}"}}]}}"#, "A".repeat(65));
        let huge = format!(
            r#"{{"padding": "{}", "errors": [{{"code": "DENIED"}}]}}"#,
            " ".repeat(1 << 20)
        );
        for (status, body, code) in [
            ("429 Too Many Requests", TOO_MANY, Some("TOOMANYREQUESTS")),
            (
                "429 Too Many Requests",
                r#"{"errors": [{"code": "bandwidth_limit"}, {"code": "DENIED"}]}"#,
                Some("bandwidth_limit"),
            ),
            ("401 Unauthorized", "", None),
            ("404 Not Found", "not json", None),
            ("404 Not Found", r#"{"errors": []}"#, None),
            ("404 Not Found", r#"{"errors": [{"code": ""}]}"#, None),
            (
                "403 Forbidden",
                r#"{"errors": [{"code": "<b>DENIED</b>\n"}]}"#,
                None,
            ),
            ("403 Forbidden", long.as_str(), None),
            ("403 Forbidden", huge.as_str(), None),
        ] {
            let error = refusal(status, body, body.len());
            let OciError::Refused {
                status: refused,
                code: named,
            } = &error
            else {
                panic!("{status} {body:.80}: {error:?}");
            };
            assert_eq!(refused.to_string(), status);
            assert_eq!(named.as_deref(), code, "{body:.80}");
            let suffix = code.map_or_default(|code| format!(" ({code})"));
            assert_eq!(
                error.to_string(),
                format!("The registry refused the request: {status}{suffix}")
            );
        }

        // More bytes announced than sent.
        let cut = refusal("429 Too Many Requests", TOO_MANY, TOO_MANY.len() + 1);
        assert!(
            matches!(&cut, OciError::Refused { status, code: None } if status.as_u16() == 429),
            "{cut:?}"
        );

        for status in ["500 Internal Server Error", "503 Service Unavailable"] {
            let error = refusal(status, TOO_MANY, TOO_MANY.len());
            assert!(matches!(error, OciError::Registry(_)), "{error:?}");
            assert_eq!(
                error.to_string(),
                format!("Registry error: Request failed with status: {status}")
            );
        }
    }

    #[test]
    fn a_refusal_waits_only_so_long_for_its_body() {
        // Kills a refusal's body that is read for much more or less than 5
        // seconds, a limit that each byte starts again, one that takes what
        // came before it for the whole body, and a pull near its end that waits
        // for the body until then, or that no longer waits for it at all.
        const LENGTH: &str = "Content-Length: 1000\r\n";
        const NEAR_ITS_END: Duration = Duration::from_secs(4);
        const FIVE_SECONDS: Range<Duration> = Duration::from_secs(5)..Duration::from_secs(10);
        const SOONER: Range<Duration> = Duration::ZERO..Duration::from_millis(3_500);
        let stall: SendRefusal = |stream| {
            send_refusal(stream, LENGTH, "{");
            wait_for_hang_up(stream);
        };
        let answers: [SlowRefusal; 7] = [
            ("stalled", PULL_TIMEOUT, stall, FIVE_SECONDS, None),
            (
                "byte by byte",
                PULL_TIMEOUT,
                |stream| {
                    send_refusal(stream, LENGTH, "{");
                    while stream.write_all(b" ").is_ok() {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                },
                FIVE_SECONDS,
                None,
            ),
            (
                "whole, but never ended",
                PULL_TIMEOUT,
                |stream| {
                    send_refusal(stream, "", TOO_MANY);
                    wait_for_hang_up(stream);
                },
                FIVE_SECONDS,
                None,
            ),
            (
                "slow",
                PULL_TIMEOUT,
                |stream| send_slowly(stream, Duration::from_secs(3)),
                Duration::from_secs(3)..Duration::from_secs(10),
                Some("TOOMANYREQUESTS"),
            ),
            (
                "too slow",
                PULL_TIMEOUT,
                |stream| send_slowly(stream, Duration::from_secs(7)),
                FIVE_SECONDS,
                None,
            ),
            ("stalled near the end", NEAR_ITS_END, stall, SOONER, None),
            (
                "slow near the end",
                NEAR_ITS_END,
                |stream| send_slowly(stream, Duration::from_millis(500)),
                SOONER,
                Some("TOOMANYREQUESTS"),
            ),
        ];
        std::thread::scope(|scope| {
            for (body, timeout, send, expected, code) in answers {
                scope.spawn(move || {
                    let registry = RefusingRegistry::start(send);
                    let (_dir, store) = store();
                    let output = tempfile::tempdir().unwrap();
                    let output = Utf8Path::from_path(output.path()).unwrap();
                    let started = Instant::now();

                    let error = client()
                        .with_timeout(timeout)
                        .pull(&registry.image, output, &store)
                        .unwrap_err();

                    let elapsed = started.elapsed();
                    registry.stop();
                    assert!(expected.contains(&elapsed), "{body}: {elapsed:?}");
                    assert!(
                        matches!(
                            &error,
                            OciError::Refused { status, code: named }
                                if status.as_u16() == 429 && named.as_deref() == code
                        ),
                        "{body}: {error:?}"
                    );
                });
            }
        });
    }

    #[test]
    fn a_stop_ends_a_refusals_body_sooner() {
        // Kills a read of a refusal's body that goes on for as long as it may
        // when the pull is stopped.
        let (stalling, stalled) = mpsc::sync_channel(1);
        let registry = RefusingRegistry::start(move |stream| {
            send_refusal(stream, "Content-Length: 1000\r\n", "{");
            stalling.send(()).unwrap();
            wait_for_hang_up(stream);
        });
        let (_dir, store) = store();
        let output = tempfile::tempdir().unwrap();
        let output = Utf8Path::from_path(output.path()).unwrap();
        let stop = AtomicBool::new(false);

        let (stopped, elapsed) = std::thread::scope(|scope| {
            let pull = scope.spawn(|| {
                client().pull_until(&registry.image, output, &store, &|| {
                    stop.load(Ordering::SeqCst)
                })
            });
            stalled.recv().unwrap();
            let started = Instant::now();
            stop.store(true, Ordering::SeqCst);
            (pull.join().unwrap(), started.elapsed())
        });

        registry.stop();
        assert!(matches!(stopped, Err(OciError::Stopped)), "{stopped:?}");
        assert!(elapsed < Duration::from_secs(4), "{elapsed:?}");
    }

    /// The error of a pull whose first request is answered with `status` and a `body` that says it is
    /// `length` long.
    fn refusal(status: &str, body: &str, length: usize) -> OciError {
        let answer = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        );
        let registry = RefusingRegistry::start(move |stream| {
            // A client that has read enough hangs up.
            drop(stream.write_all(answer.as_bytes()));
        });
        let (_dir, store) = store();
        let error = pull_image(&registry.image, &store).unwrap_err();
        registry.stop();
        error
    }

    /// A registry on localhost that answers 1 request.
    struct RefusingRegistry {
        image: ImageReference,
        server: JoinHandle<()>,
    }

    impl RefusingRegistry {
        /// Hangs up once it has called `send`.
        fn start(send: impl FnOnce(&mut TcpStream) + Send + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let image =
                ImageReference::parse(&format!("{}/bench:v1", listener.local_addr().unwrap()))
                    .unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                if request_path(&mut stream).is_some() {
                    send(&mut stream);
                }
            });
            Self { image, server }
        }

        fn stop(self) {
            // Ends the wait for a client that never came.
            drop(TcpStream::connect(self.image.registry()));
            self.server.join().unwrap();
        }
    }

    type SendRefusal = fn(&mut TcpStream);

    /// What is slow, the timeout of the pull, the answer, how long the pull
    /// takes, and the registry's own code in its error.
    type SlowRefusal = (
        &'static str,
        Duration,
        SendRefusal,
        Range<Duration>,
        Option<&'static str>,
    );

    /// Sends a 429 with the header `length`, if any, and the `start` of its body.
    fn send_refusal(stream: &mut TcpStream, length: &str, start: &str) {
        let answer =
            format!("HTTP/1.1 429 Too Many Requests\r\n{length}Connection: close\r\n\r\n{start}");
        stream.write_all(answer.as_bytes()).unwrap();
    }

    /// Sends a 429 at once, and its whole body `late`.
    fn send_slowly(stream: &mut TcpStream, late: Duration) {
        send_refusal(stream, "", "");
        std::thread::sleep(late);
        // A client that has waited long enough hangs up.
        drop(stream.write_all(TOO_MANY.as_bytes()));
    }

    fn wait_for_hang_up(stream: &mut TcpStream) {
        drop(stream.read(&mut [0]));
    }

    #[test]
    fn a_layer_cut_off_partway_is_downloaded_again() {
        // Kills writing a blob in place, which leaves the cut-off layer at its
        // digest path for the next pull to take as whole, and leaving the
        // cut-off write behind.
        let (_dir, store) = store();
        let cut = FakeRegistry::start(Duration::ZERO, LayerResponse::Cut);

        let result = pull(&cut, &store);

        assert_eq!(cut.stop().layers, 1, "the pull never reached the layer");
        assert!(result.is_err(), "{result:?}");
        assert_eq!(stored(&store), [hex(CONFIG)]);

        let whole = FakeRegistry::start(Duration::ZERO, LayerResponse::Whole);
        let pulled = pull(&whole, &store).unwrap();

        assert_eq!(
            whole.stop(),
            Served {
                manifests: 1,
                configs: 0,
                layers: 1,
            }
        );
        assert_eq!(
            pulled,
            PulledBlobs {
                reused: 1,
                downloaded: 1,
                bytes: 5,
            }
        );
        assert_eq!(
            fs::read(store.blob_path(&digest(LAYER)).unwrap()).unwrap(),
            LAYER
        );
    }

    #[test]
    fn a_stop_ends_a_pull_that_waits_for_the_registry_and_leaves_no_part_of_a_layer() {
        // Kills a stop that a stalled registry holds off, in its answer or in
        // the layer, a stopped download left in the store, and a store whose
        // next pull of the image fails.
        for layer_response in [LayerResponse::Silent, LayerResponse::Stalled] {
            let (_dir, store) = store();
            let registry = FakeRegistry::start(Duration::ZERO, layer_response);
            let started = Instant::now();

            let result = pull_until(&registry, &store, &|| {
                registry.stalls.load(Ordering::SeqCst)
            });

            let elapsed = started.elapsed();
            registry.stop();
            assert!(matches!(result, Err(OciError::Stopped)), "{result:?}");
            assert!(elapsed < PULL_TIMEOUT / 2, "{elapsed:?}");
            assert_eq!(stored(&store), [hex(CONFIG)]);

            let whole = FakeRegistry::start(Duration::ZERO, LayerResponse::Whole);
            let pulled = pull(&whole, &store).unwrap();
            whole.stop();
            assert_eq!((pulled.reused, pulled.downloaded), (1, 1));
        }
    }

    #[test]
    fn a_stop_in_a_layer_ends_the_download_there() {
        // Kills a stop that is only seen while the pull waits for the registry,
        // which a fast one never lets it do.
        let (_dir, store) = store();
        let registry = FakeRegistry::start(Duration::ZERO, LayerResponse::Endless);
        let written = AtomicU64::new(0);
        let config_len = u64::try_from(CONFIG.len()).unwrap();

        let result = pull_until(&registry, &store, &|| {
            let layer = fs::read_dir(store.dir().join("sha256"))
                .into_iter()
                .flatten()
                .map(Result::unwrap)
                .filter_map(|file| Some(file.metadata().ok()?.len()))
                .find(|len| *len > config_len);
            let len = layer.unwrap_or(0);
            _ = written.compare_exchange(0, len, Ordering::SeqCst, Ordering::SeqCst);
            written.load(Ordering::SeqCst) > 0
        });

        registry.stop();
        assert!(matches!(result, Err(OciError::Stopped)), "{result:?}");
        let written = written.load(Ordering::SeqCst);
        // The registry's first bytes, and 1 whole read after them.
        assert!(written <= 1 << 17, "{written} bytes were written");
        assert_eq!(stored(&store), [hex(CONFIG)]);
    }

    #[test]
    fn a_layer_that_misses_its_digest_leaves_nothing_at_its_path() {
        // Kills a rename ahead of the digest check, which keeps bytes under a
        // digest they do not have for every later pull to trust, and leaving
        // the refused write behind.
        let (_dir, store) = store();
        let corrupt = FakeRegistry::start(Duration::ZERO, LayerResponse::Corrupt);

        let result = pull(&corrupt, &store);

        assert_eq!(corrupt.stop().layers, 1, "the pull never reached the layer");
        assert!(
            matches!(result, Err(OciError::DigestMismatch { .. })),
            "{result:?}"
        );
        assert_eq!(stored(&store), [hex(CONFIG)]);
    }

    #[test]
    fn a_second_pull_downloads_no_blob_and_stamps_every_one() {
        // Kills downloading a blob the store holds, and a hit left unstamped,
        // which eviction then takes for a blob no Job has used since.
        let (_dir, store) = store();
        let registry = FakeRegistry::start(Duration::ZERO, LayerResponse::Whole);
        let first = pull(&registry, &store).unwrap();
        let blobs = [digest(CONFIG), digest(LAYER)].map(|digest| store.blob_path(&digest).unwrap());
        for blob in &blobs {
            stamp_at(blob, SystemTime::UNIX_EPOCH);
        }

        let second = pull(&registry, &store).unwrap();

        assert_eq!(
            registry.stop(),
            Served {
                manifests: 2,
                configs: 1,
                layers: 1,
            }
        );
        assert_eq!(
            (first, second),
            (
                PulledBlobs {
                    reused: 0,
                    downloaded: 2,
                    bytes: u64::try_from(CONFIG.len() + LAYER.len()).unwrap(),
                },
                PulledBlobs {
                    reused: 2,
                    downloaded: 0,
                    bytes: 0,
                }
            )
        );
        for blob in &blobs {
            let stamp = fs::metadata(blob).unwrap().modified().unwrap();
            assert!(stamp > SystemTime::UNIX_EPOCH, "{blob} was not stamped");
        }
    }

    #[test]
    fn only_a_file_at_a_digest_path_is_taken_for_its_blob() {
        // Kills taking whatever sits at a digest path for the blob: a link,
        // which hands every Job naming the digest the file it points at, or a
        // directory, on which each of those Jobs fails.
        use std::os::unix::fs::symlink;

        let (dir, store) = store();
        let layer = store.blob_path(&digest(LAYER)).unwrap();
        fs::create_dir_all(&layer).unwrap();
        let registry = FakeRegistry::start(Duration::ZERO, LayerResponse::Whole);
        let result = pull(&registry, &store);
        assert_eq!(
            registry.stop().layers,
            1,
            "a directory passed for the layer: {result:?}"
        );

        fs::remove_dir(&layer).unwrap();
        let elsewhere = Utf8Path::from_path(dir.path()).unwrap().join("elsewhere");
        fs::write(&elsewhere, b"not the layer").unwrap();
        symlink(&elsewhere, &layer).unwrap();
        let registry = FakeRegistry::start(Duration::ZERO, LayerResponse::Whole);
        pull(&registry, &store).unwrap();
        assert_eq!(registry.stop().layers, 1, "a link passed for the layer");
        assert!(layer.symlink_metadata().unwrap().is_file());
        assert_eq!(fs::read(&layer).unwrap(), LAYER);
        assert_eq!(fs::read(&elsewhere).unwrap(), b"not the layer");
    }

    #[test]
    fn a_pull_goes_below_no_level_that_is_not_the_stores_own() {
        // Kills a pull that writes through a link where an algorithm directory
        // belongs, or into a level somebody else may write, either of which
        // hands every later Job a blob somebody else could have put there.
        use std::os::unix::fs::{
            DirBuilderExt as _, MetadataExt as _, PermissionsExt as _, symlink,
        };

        let levels: [(&str, MakeLevel); 3] = [
            ("a linked algorithm directory", |blobs, theirs| {
                symlink(theirs, blobs.join("sha256")).unwrap();
            }),
            (
                "an algorithm directory others may write",
                |blobs, _theirs| {
                    fs::create_dir(blobs.join("sha256")).unwrap();
                    fs::set_permissions(blobs.join("sha256"), fs::Permissions::from_mode(0o777))
                        .unwrap();
                },
            ),
            ("a store others may write", |blobs, _theirs| {
                fs::set_permissions(blobs, fs::Permissions::from_mode(0o777)).unwrap();
            }),
        ];
        for (level, make) in levels {
            let dir = tempfile::tempdir().unwrap();
            let root = Utf8Path::from_path(dir.path()).unwrap();
            let blobs = root.join("blobs");
            fs::DirBuilder::new().mode(0o700).create(&blobs).unwrap();
            let store = BlobStore::private(blobs.clone(), fs::metadata(&blobs).unwrap().uid());
            let theirs = root.join("theirs");
            // Private, so only the link itself, never its target, can refuse it.
            fs::DirBuilder::new().mode(0o700).create(&theirs).unwrap();
            make(&blobs, &theirs);
            let registry = FakeRegistry::start(Duration::ZERO, LayerResponse::Whole);

            let result = pull(&registry, &store);

            let served = registry.stop();
            assert!(
                matches!(result, Err(OciError::ForeignBlobStore(_))),
                "{level}: {result:?}"
            );
            assert_eq!((served.configs, served.layers), (0, 0), "{level}");
            assert_eq!(fs::read_dir(&theirs).unwrap().count(), 0, "{level}");
        }
    }

    #[test]
    fn a_pull_touches_nothing_for_a_digest_it_refuses() {
        // Kills a pull that uses a layer's digest before it parses it: a digest
        // the store cannot hash with never reaches the store.
        let (_dir, store) = store();
        let sha384 = format!("{}{}", hex(LAYER), "a".repeat(32));

        for (algorithm, encoded) in [
            ("SHA256", hex(LAYER)),
            ("sha256+b64", hex(LAYER)),
            ("sha384", sha384),
        ] {
            let layer = format!("{algorithm}:{encoded}");
            let registry =
                FakeRegistry::serving(Duration::ZERO, LayerResponse::Whole, &layer, None);

            let result = pull(&registry, &store);

            assert!(
                matches!(result, Err(OciError::InvalidReference(_))),
                "{layer}: {result:?}"
            );
            assert_eq!(
                registry.stop(),
                Served {
                    manifests: 1,
                    configs: 0,
                    layers: 0,
                },
                "{layer}"
            );
            assert!(
                store.dir().symlink_metadata().is_err(),
                "{layer} made the store"
            );
        }
    }

    #[test]
    fn a_pull_through_an_index_takes_only_the_manifest_it_names() {
        // Kills a pull that uses the digest an index or manifest list names
        // before it parses it, and one that takes the manifest it then fetches
        // without checking it against that digest.
        for media_type in [
            bencher_json::oci::OCI_IMAGE_INDEX_MEDIA_TYPE,
            "application/vnd.docker.distribution.manifest.list.v2+json",
        ] {
            let (_dir, store) = store();
            let named = Index {
                media_type,
                digest: Some(format!("SHA256:{}", hex(LAYER))),
                tail: b"",
            };
            let registry = FakeRegistry::serving(
                Duration::ZERO,
                LayerResponse::Whole,
                &digest(LAYER),
                Some(named),
            );

            let result = pull(&registry, &store);

            assert!(
                matches!(result, Err(OciError::InvalidReference(_))),
                "{media_type}: {result:?}"
            );
            assert_eq!(
                registry.stop(),
                Served {
                    manifests: 1,
                    configs: 0,
                    layers: 0,
                },
                "{media_type}"
            );
            assert!(store.dir().symlink_metadata().is_err(), "{media_type}");

            // Still a manifest, though not the bytes the index names.
            let altered = Index {
                media_type,
                digest: None,
                tail: b"\n",
            };
            let registry = FakeRegistry::serving(
                Duration::ZERO,
                LayerResponse::Whole,
                &digest(LAYER),
                Some(altered),
            );

            let result = pull(&registry, &store);

            assert!(
                matches!(result, Err(OciError::DigestMismatch { .. })),
                "{media_type}: {result:?}"
            );
            assert_eq!(
                registry.stop(),
                Served {
                    manifests: 2,
                    configs: 0,
                    layers: 0,
                },
                "{media_type}"
            );
        }
    }

    #[test]
    fn a_pull_by_a_sha512_digest_checks_the_manifest_with_sha512() {
        // Kills hashing a manifest pulled by digest with sha256 whatever the
        // reference names, which refuses every image pulled by a sha512 digest.
        let (_dir, store) = store();
        let registry = FakeRegistry::start(Duration::ZERO, LayerResponse::Whole);
        let manifest = DigestHasher::digest("sha512", &image_manifest(&digest(LAYER))).unwrap();
        let image =
            ImageReference::parse(&format!("{}/bench@{manifest}", registry.image.registry()))
                .unwrap();

        let pulled = pull_image(&image, &store);

        assert_eq!(
            registry.stop(),
            Served {
                manifests: 1,
                configs: 1,
                layers: 1,
            }
        );
        assert_eq!(
            pulled.unwrap(),
            PulledBlobs {
                reused: 0,
                downloaded: 2,
                bytes: u64::try_from(CONFIG.len() + LAYER.len()).unwrap(),
            }
        );
    }

    const CONFIG: &[u8] = br#"{"architecture":"amd64","os":"linux"}"#;
    const LAYER: &[u8] = b"layer";

    fn digest(bytes: &[u8]) -> String {
        DigestHasher::digest("sha256", bytes).unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        digest(bytes).trim_start_matches("sha256:").to_owned()
    }

    /// A store of its own, apart from the image layout each pull writes.
    fn store() -> (tempfile::TempDir, BlobStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(Utf8Path::from_path(dir.path()).unwrap().join("store"));
        (dir, store)
    }

    /// Pulls the image into a layout of its own, with its blobs in `store`.
    fn pull(registry: &FakeRegistry, store: &BlobStore) -> Result<PulledBlobs, OciError> {
        pull_image(&registry.image, store)
    }

    /// Like [`pull`], until `should_stop` says so.
    #[expect(
        clippy::unwrap_in_result,
        reason = "the setup failing fails the test, while the pull's result is the test's"
    )]
    fn pull_until(
        registry: &FakeRegistry,
        store: &BlobStore,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<PulledBlobs, OciError> {
        let output = tempfile::tempdir().unwrap();
        let output = Utf8Path::from_path(output.path()).unwrap();
        client().pull_until(&registry.image, output, store, should_stop)
    }

    /// Like [`pull`], for any reference to the registry.
    #[expect(
        clippy::unwrap_in_result,
        reason = "the setup failing fails the test, while the pull's result is the test's"
    )]
    fn pull_image(image: &ImageReference, store: &BlobStore) -> Result<PulledBlobs, OciError> {
        let output = tempfile::tempdir().unwrap();
        client().pull(image, Utf8Path::from_path(output.path()).unwrap(), store)
    }

    /// How long a pull of the fake registry's image may take.
    const PULL_TIMEOUT: Duration = Duration::from_secs(30);

    fn client() -> RegistryClient {
        RegistryClient::new()
            .unwrap()
            .with_scheme(RegistryScheme::Http)
            .with_timeout(PULL_TIMEOUT)
    }

    /// Every file in the store's `sha256` directory, temporary or not.
    fn stored(store: &BlobStore) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(store.dir().join("sha256"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn stamp_at(path: &Utf8Path, stamp: SystemTime) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    }

    /// A registry on localhost serving one image.
    struct FakeRegistry {
        image: ImageReference,
        /// Whether a client waits for the rest of a layer that never comes.
        stalls: Arc<AtomicBool>,
        release: mpsc::SyncSender<()>,
        server: JoinHandle<Served>,
    }

    /// What the fake registry was asked for.
    #[derive(Debug, Default, PartialEq, Eq)]
    struct Served {
        manifests: usize,
        configs: usize,
        layers: usize,
    }

    impl FakeRegistry {
        /// Answers each request `late`.
        fn start(late: Duration, layer_response: LayerResponse) -> Self {
            Self::serving(late, layer_response, &digest(LAYER), None)
        }

        /// Like [`Self::start`], but the manifest names the layer `layer_digest`,
        /// and with an `index`, the tag is answered with that index instead.
        fn serving(
            late: Duration,
            layer_response: LayerResponse,
            layer_digest: &str,
            index: Option<Index>,
        ) -> Self {
            let config_digest = digest(CONFIG);
            let layer_digest = layer_digest.to_owned();
            let mut manifest = image_manifest(&layer_digest);
            let tagged = index.map(|index| {
                let named = index
                    .digest
                    .unwrap_or_else(|| DigestHasher::digest("sha256", &manifest).unwrap());
                let tagged = serde_json::to_vec(&serde_json::json!({
                    "schemaVersion": 2,
                    "mediaType": index.media_type,
                    "manifests": [{
                        "mediaType": "application/vnd.oci.image.manifest.v1+json",
                        "digest": named,
                        "size": manifest.len(),
                        "platform": { "architecture": oci_arch(), "os": "linux" },
                    }],
                }))
                .unwrap();
                manifest.extend_from_slice(index.tail);
                tagged
            });
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let image =
                ImageReference::parse(&format!("{}/bench:v1", listener.local_addr().unwrap()))
                    .unwrap();
            let (release, released) = mpsc::sync_channel(0);
            let stalls = Arc::new(AtomicBool::new(false));
            let stalled = Arc::clone(&stalls);
            let server = std::thread::spawn(move || {
                let mut served = Served::default();
                while let Err(TryRecvError::Empty) = released.try_recv() {
                    let mut stream = match listener.accept() {
                        Ok((stream, _)) => stream,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(10));
                            continue;
                        },
                        Err(e) => panic!("accept failed: {e}"),
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(10)))
                        .unwrap();
                    let Some(path) = request_path(&mut stream) else {
                        continue;
                    };
                    std::thread::sleep(late);
                    let body = if path.ends_with(&layer_digest) {
                        served.layers += 1;
                        match layer_response {
                            LayerResponse::Corrupt => {
                                let mut layer = LAYER.to_vec();
                                *layer.last_mut().unwrap() ^= 1;
                                layer
                            },
                            LayerResponse::Whole => LAYER.to_vec(),
                            LayerResponse::Cut
                            | LayerResponse::Endless
                            | LayerResponse::Silent
                            | LayerResponse::Stalled => {
                                layer_response.serve_part(&mut stream, &stalled);
                                continue;
                            },
                        }
                    } else if path.ends_with(&config_digest) {
                        served.configs += 1;
                        CONFIG.to_vec()
                    } else {
                        served.manifests += 1;
                        match &tagged {
                            Some(tagged) if path.ends_with("/manifests/v1") => tagged.clone(),
                            _ => manifest.clone(),
                        }
                    };
                    // A client that has run out of time has already hung up.
                    drop(stream.write_all(&response(&body, body.len())));
                }
                served
            });
            Self {
                image,
                stalls,
                release,
                server,
            }
        }

        /// Shuts the registry down and returns what it was asked for.
        fn stop(self) -> Served {
            let Self {
                image: _,
                stalls: _,
                release,
                server,
            } = self;
            drop(release);
            server.join().unwrap()
        }
    }

    /// A registry in memory that serves the fake registry's image, but stops partway through the
    /// layer. A wait for the rest ends at once, as the timeout that would end it does, so only
    /// that wait can run out of time.
    #[derive(Debug, Default, Clone)]
    struct StalledRegistry {
        stalled: Arc<AtomicBool>,
    }

    impl Connector for StalledRegistry {
        type Out = StalledConnection;

        fn connect(
            &self,
            details: &ConnectionDetails,
            _chained: Option<()>,
        ) -> Result<Option<Self::Out>, ureq::Error> {
            let path = details.uri.path();
            let unsent = if path.ends_with(&digest(LAYER)) {
                response(LAYER, LAYER.len() + 1024)
            } else if path.ends_with(&digest(CONFIG)) {
                response(CONFIG, CONFIG.len())
            } else {
                let manifest = image_manifest(&digest(LAYER));
                response(&manifest, manifest.len())
            };
            Ok(Some(StalledConnection {
                unsent: io::Cursor::new(unsent),
                buffers: LazyBuffers::new(1024, 1024),
                stalled: Arc::clone(&self.stalled),
            }))
        }
    }

    #[derive(Debug)]
    struct StalledConnection {
        unsent: io::Cursor<Vec<u8>>,
        buffers: LazyBuffers,
        stalled: Arc<AtomicBool>,
    }

    impl Transport for StalledConnection {
        fn buffers(&mut self) -> &mut dyn Buffers {
            &mut self.buffers
        }

        fn transmit_output(
            &mut self,
            _amount: usize,
            _timeout: NextTimeout,
        ) -> Result<(), ureq::Error> {
            Ok(())
        }

        fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
            let read = self.unsent.read(self.buffers.input_append_buf())?;
            self.buffers.input_appended(read);
            if read > 0 {
                return Ok(true);
            }
            self.stalled.store(true, Ordering::SeqCst);
            Err(if timeout.after.is_not_happening() {
                io::Error::other("the wait has no end").into()
            } else {
                ureq::Error::Timeout(timeout.reason)
            })
        }

        fn is_open(&mut self) -> bool {
            false
        }
    }

    /// A response that names `length` as the length of its `body`.
    fn response(body: &[u8], length: usize) -> Vec<u8> {
        let mut response =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
                .into_bytes();
        response.extend_from_slice(body);
        response
    }

    /// An index the fake registry answers the tag with, naming the manifest.
    struct Index {
        media_type: &'static str,
        /// The manifest's digest as the index names it, or its own when none.
        digest: Option<String>,
        /// Bytes added to the manifest the registry serves by digest.
        tail: &'static [u8],
    }

    /// The manifest of the fake registry's image, its layer `layer_digest`.
    fn image_manifest(layer_digest: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": digest(CONFIG),
                "size": CONFIG.len(),
            },
            "layers": [{
                "mediaType": "application/vnd.oci.image.layer.v1.tar",
                "digest": layer_digest,
                "size": LAYER.len(),
            }],
        }))
        .unwrap()
    }

    /// How the fake registry answers for the layer.
    enum LayerResponse {
        /// A body it closes the connection on partway through.
        Cut,
        /// A body that goes on for as long as the client reads.
        Endless,
        /// None at all, on a connection that stays open.
        Silent,
        /// A body that stops partway through, on a connection that stays open.
        Stalled,
        /// The whole layer with one byte flipped.
        Corrupt,
        /// The whole layer.
        Whole,
    }

    impl LayerResponse {
        /// Answers for a layer that never comes whole, and hangs up.
        fn serve_part(&self, stream: &mut TcpStream, stalls: &AtomicBool) {
            if !matches!(self, Self::Silent) {
                stream
                    .write_all(&response(&LAYER[..2], usize::MAX >> 1))
                    .unwrap();
            }
            if matches!(self, Self::Endless) {
                let part = vec![0; 1 << 16];
                while stream.write_all(&part).is_ok() {}
            }
            if matches!(self, Self::Silent | Self::Stalled) {
                stalls.store(true, Ordering::SeqCst);
                // Until the client hangs up.
                stream.set_read_timeout(None).unwrap();
                drop(stream.read(&mut [0]));
            }
        }
    }

    /// Reads a request's head and returns its path, or none from a client that ran out of time
    /// and hung up first.
    fn request_path(stream: &mut TcpStream) -> Option<String> {
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).ok()?;
            head.extend_from_slice(&byte);
        }
        let head = String::from_utf8(head).unwrap();
        head.split(' ').nth(1).map(ToOwned::to_owned)
    }

    /// Makes one level of a store in `blobs` that is not the store's own, its
    /// victim the directory a link points at.
    type MakeLevel = fn(&Utf8Path, &Utf8Path);
}
