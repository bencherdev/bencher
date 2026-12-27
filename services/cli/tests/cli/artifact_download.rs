#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test of the `bencher` binary"
)]
//! `bencher artifact download` against the API served in this process.

use std::process::Output;
#[cfg(target_os = "linux")]
use std::process::Stdio;

use bencher_api_tests::{ArtifactLimit, ArtifactLimits, helpers::set_visibility};
use bencher_json::{ArtifactUuid, JsonArtifact, ReportUuid, project::Visibility};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    process::Command,
    task::JoinSet,
};

use crate::artifacts::{
    BIN, BMF, Fixture, WAIT, all, assert_failure, assert_success, fixture, fixture_with,
};

/// Room for 1 artifact of 10 bytes.
const ONE_ARTIFACT: ArtifactLimit = ArtifactLimit {
    per_run: 10,
    total: 10,
};

/// A stored artifact, and an empty directory to download it to.
struct Stored {
    fixture: Fixture,
    report: ReportUuid,
    artifact: JsonArtifact,
    dir: tempfile::TempDir,
}

async fn stored(label: &str, path: &str, data: &[u8]) -> Stored {
    let fixture = fixture(label).await;
    let report = new_report(&fixture).await;
    let artifact = fixture.upload(report, path, data).await;
    Stored {
        fixture,
        report,
        artifact,
        dir: tempfile::tempdir().expect("Failed to make a directory"),
    }
}

/// The report of a new run.
async fn new_report(fixture: &Fixture) -> ReportUuid {
    let before: Vec<ReportUuid> = uuids(fixture).await;
    let output = fixture.run(&fixture.server.url, &[BMF]).await;
    assert_success(&output);
    uuids(fixture)
        .await
        .into_iter()
        .find(|report| !before.contains(report))
        .expect("No new report")
}

async fn uuids(fixture: &Fixture) -> Vec<ReportUuid> {
    fixture
        .reports()
        .await
        .into_iter()
        .map(|report| report.uuid)
        .collect()
}

impl Stored {
    async fn download(&self, args: &[&str]) -> Output {
        self.download_from(&self.fixture.server.url, args).await
    }

    async fn download_from(&self, host: &str, args: &[&str]) -> Output {
        self.download_as(
            host,
            Some(&self.fixture.user.token),
            self.artifact.uuid,
            args,
        )
        .await
    }

    async fn download_as(
        &self,
        host: &str,
        key: Option<&str>,
        artifact: ArtifactUuid,
        args: &[&str],
    ) -> Output {
        finish(&mut self.command(host, key, artifact, args)).await
    }

    fn command(
        &self,
        host: &str,
        key: Option<&str>,
        artifact: ArtifactUuid,
        args: &[&str],
    ) -> Command {
        let slug: &str = self.fixture.project.slug.as_ref();
        let mut command = Command::new(BIN);
        command
            .current_dir(self.dir.path())
            .env_remove("BENCHER_API_KEY")
            .env_remove("BENCHER_API_TOKEN")
            .env("HOME", self.fixture.dir.path())
            .envs([crate::ROOT_CERTS])
            // The download may write only where its file goes.
            .env("TMPDIR", self.dir.path().join("missing"))
            .args(["artifact", "download", slug])
            .args([self.report.to_string(), artifact.to_string()])
            .args(["--host", host])
            .args(args);
        if let Some(key) = key {
            command.args(["--key", key]);
        }
        command
    }

    fn command_to_stdout(&self) -> Command {
        self.command(
            &self.fixture.server.url,
            Some(&self.fixture.user.token),
            self.artifact.uuid,
            &["--output", "-"],
        )
    }

    fn write(&self, name: &str, data: &[u8]) {
        std::fs::write(self.dir.path().join(name), data).expect("Failed to write a file");
    }

    fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.dir.path().join(name)).expect("Failed to read a file")
    }

    /// The name of every entry of the directory.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.path())
            .expect("Failed to read the directory")
            .map(|entry| {
                let entry = entry.expect("Failed to read an entry");
                entry.file_name().to_string_lossy().into_owned()
            })
            .collect();
        names.sort();
        names
    }
}

async fn finish(command: &mut Command) -> Output {
    tokio::time::timeout(WAIT, command.output())
        .await
        .expect("The CLI never finished")
        .expect("The CLI failed to run")
}

/// The permission bits of a file.
#[cfg(unix)]
fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata().expect("No metadata").permissions().mode() & 0o777
}

/// More bytes than the server or the CLI reads at once, of every value.
fn large() -> Vec<u8> {
    (0..4 * 1024 * 1024u32)
        .map(|i| u8::try_from(i.wrapping_mul(31) % 256).expect("Invalid byte"))
        .collect()
}

// Fails if the download differs, takes more of the artifact's path than its file name, leaves
// another file, or is readable to its user alone where another new file is not.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_writes_the_artifacts_own_file_name() {
    let data = large();
    let stored = stored("own-name", "/tmp/../out/a.bin", &data).await;
    let output = stored.download(&[]).await;
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, format!("a.bin ({} bytes)\n", data.len()));
    assert_eq!(stored.names(), ["a.bin"]);
    assert!(stored.read("a.bin") == data, "the download differs");

    #[cfg(unix)]
    {
        stored.write("new", b"");
        let dir = stored.dir.path();
        assert_eq!(mode(&dir.join("a.bin")), mode(&dir.join("new")));
    }
}

// Fails if stdout holds anything but the artifact's bytes, such as a warning of the client, or if
// a file is written too.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_to_stdout_writes_the_bytes_alone() {
    let data = large();
    let stored = stored("stdout", "a.bin", &data).await;
    let output = stored.download(&["--output", "-"]).await;
    assert_success(&output);
    assert!(output.stdout == data, "the download differs");
    assert_eq!(stored.names(), Vec::<String>::new());

    let mut command = stored.command_to_stdout();
    command.env("SSL_CLIENT_CERT", stored.dir.path().join("missing.pem"));
    let output = finish(&mut command).await;
    assert_success(&output);
    assert!(output.stdout == data, "the download differs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Ignoring invalid `SSL_CLIENT_CERT`"),
        "{stderr}"
    );
}

// Fails if the last bytes, which stdout holds back, are lost without an error.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_download_to_a_full_stdout_fails() {
    let stored = stored("full", "a.bin", b"small").await;
    let full = std::fs::File::create("/dev/full").expect("Failed to open /dev/full");
    let child = stored
        .command_to_stdout()
        .stdout(full)
        .stderr(Stdio::piped())
        .spawn()
        .expect("The CLI failed to start");
    let output = tokio::time::timeout(WAIT, child.wait_with_output())
        .await
        .expect("The CLI never finished")
        .expect("The CLI failed to run");
    assert_code(&output, "artifact_not_written");
}

// Fails if `--output` does not write the file it names, in a directory or over an old file.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_to_a_named_file_replaces_it() {
    let stored = stored("named", "a.bin", b"new bytes").await;
    std::fs::create_dir(stored.dir.path().join("out")).expect("Failed to make a directory");
    stored.write("out/old.bin", b"some older bytes");
    let output = stored.download(&["--output", "out/old.bin"]).await;
    assert_success(&output);
    assert_eq!(stored.read("out/old.bin"), b"new bytes");
    assert_eq!(stored.names(), ["out"]);
}

// Fails if an `--output` that no file can have is found only after the download, whose bytes
// would not match here.
#[tokio::test(flavor = "multi_thread")]
async fn an_output_that_is_no_file_is_refused_before_the_download() {
    let stored = stored("no-file", "a.bin", b"theirs").await;
    std::fs::create_dir(stored.dir.path().join("out")).expect("Failed to make a directory");
    let proxy = Proxy::start(
        &stored.fixture.server.url,
        Fault::Replace("theirs", "forged"),
    )
    .await;
    for path in [
        "",
        "out",
        "new/",
        "new/.",
        #[cfg(unix)]
        "/dev/null",
    ] {
        let output = stored.download_from(&proxy.url, &["--output", path]).await;
        assert_code(&output, "artifact_not_written");
        let reason = format!("`--output` must name a file, but it is `{path}`");
        assert!(all(&output).contains(&reason), "{}", all(&output));
        assert_eq!(stored.names(), ["out"]);
    }
}

// Fails if the file that takes another's place does not have that one's permission bits, or if a
// link that `--output` names is replaced and not the file it leads to.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_file_keeps_its_permissions_and_links() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let stored = stored("permissions", "a.bin", b"new bytes").await;
    let dir = stored.dir.path();
    std::fs::create_dir(dir.join("out")).expect("Failed to make a directory");
    let old = dir.join("out/old.bin");
    symlink("out/old.bin", dir.join("link")).expect("Failed to link");
    // The second has a bit that the usual umask takes from a new file.
    for bits in [0o600, 0o666] {
        for path in ["out/old.bin", "link"] {
            stored.write("out/old.bin", b"old bytes");
            std::fs::set_permissions(&old, std::fs::Permissions::from_mode(bits))
                .expect("Failed to set permissions");
            let output = stored.download(&["--output", path]).await;
            assert_success(&output);
            assert_eq!(stored.read("out/old.bin"), b"new bytes");
            assert_eq!(mode(&old), bits);
            assert!(dir.join("link").is_symlink(), "the link is gone");
        }
    }

    std::fs::remove_file(&old).expect("Failed to remove a file");
    let output = stored.download(&["--output", "link"]).await;
    assert_code(&output, "artifact_not_written");
    assert!(
        all(&output).contains("Failed to follow the link `link`"),
        "{}",
        all(&output)
    );
    assert!(dir.join("link").is_symlink(), "the link is gone");
}

// Fails if a path that ends in no plain file name, or in a hidden one, is written anywhere by
// default, or refused without asking for `--output`, or if `--output` does not then take the
// artifact.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_without_a_file_name_needs_an_output() {
    let mut stored = stored("refused", "out/..", b"bytes").await;
    let long = format!("out/{}", "a".repeat(300));
    let not_plain = "does not end in a plain file name";
    for (path, reason) in [
        (".", not_plain),
        ("..", not_plain),
        ("../..", not_plain),
        ("out\\..", not_plain),
        ("out/.hidden", "the name starts with a dot"),
        (&long, "Failed to check for"),
    ] {
        stored.artifact = stored.fixture.upload(stored.report, path, b"bytes").await;
        let output = stored.download(&[]).await;
        assert_code(&output, "artifact_output_needed");
        assert!(all(&output).contains(reason), "{}", all(&output));
        assert!(all(&output).contains("`--output`"), "{}", all(&output));
        assert_eq!(stored.names(), Vec::<String>::new());
    }
    let output = stored.download(&["--output", "a.bin"]).await;
    assert_success(&output);
    assert_eq!(stored.read("a.bin"), b"bytes");
}

// Fails if a file or a link with the artifact's name is overwritten when `--output` does not name
// it, or followed, or if it is found only after the download, whose bytes would not match here.
#[tokio::test(flavor = "multi_thread")]
async fn an_existing_file_is_kept_unless_it_is_named() {
    let stored = stored("existing", "out/a.bin", b"theirs").await;
    stored.write("a.bin", b"mine");
    let proxy = Proxy::start(
        &stored.fixture.server.url,
        Fault::Replace("theirs", "forged"),
    )
    .await;
    let output = stored.download_from(&proxy.url, &[]).await;
    assert_code(&output, "artifact_output_needed");
    assert!(all(&output).contains("already exists"), "{}", all(&output));
    assert_eq!(stored.read("a.bin"), b"mine");
    assert_eq!(stored.names(), ["a.bin"]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let path = stored.dir.path().join("a.bin");
        std::fs::remove_file(&path).expect("Failed to remove a file");
        symlink("nowhere", &path).expect("Failed to link");
        let output = stored.download(&[]).await;
        assert_code(&output, "artifact_output_needed");
        assert!(all(&output).contains("already exists"), "{}", all(&output));
        assert_eq!(stored.names(), ["a.bin"]);
        std::fs::remove_file(&path).expect("Failed to remove a link");
        stored.write("a.bin", b"mine");
    }

    let output = stored.download(&["--output", "a.bin"]).await;
    assert_success(&output);
    assert_eq!(stored.read("a.bin"), b"theirs");
}

// Fails if bytes that differ from the report's digest, or are more or fewer than its size, leave
// a file, replace the file `--output` names, or exit with success, to a file or to stdout.
#[tokio::test(flavor = "multi_thread")]
async fn a_mismatch_leaves_no_file() {
    let stored = stored("mismatch", "a.bin", b"the stored bytes").await;
    stored.write("old.bin", b"old");
    let digest = Proxy::start(
        &stored.fixture.server.url,
        Fault::Replace("the stored bytes", "the forged bytes"),
    )
    .await;
    let shorter = Proxy::start(
        &stored.fixture.server.url,
        Fault::Replace("\"size\":16", "\"size\":17"),
    )
    .await;
    let longer = Proxy::start(
        &stored.fixture.server.url,
        Fault::Replace("\"size\":16", "\"size\":15"),
    )
    .await;
    for (proxy, reason) in [
        (digest, "The digest of the download is"),
        (shorter, "The download is 16 bytes"),
        (longer, "The download is more than the 15 bytes"),
    ] {
        for args in [&[][..], &["--output", "old.bin"], &["--output", "-"]] {
            let output = stored.download_from(&proxy.url, args).await;
            assert_code(&output, "artifact_mismatch");
            assert!(all(&output).contains(reason), "{}", all(&output));
            assert_eq!(stored.names(), ["old.bin"]);
            assert_eq!(stored.read("old.bin"), b"old");
        }
    }
}

// Fails if a connection that drops part way through the artifact leaves a file or exits with
// success, or if the bytes wait for the end of the download before they reach stdout.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_download_leaves_no_file() {
    let data = large();
    let stored = stored("cut", "a.bin", &data).await;
    let proxy = Proxy::start(&stored.fixture.server.url, Fault::Cut(1024 * 1024)).await;
    let to_file = stored.download_from(&proxy.url, &[]).await;
    let to_stdout = stored.download_from(&proxy.url, &["--output", "-"]).await;
    for output in [&to_file, &to_stdout] {
        assert_code(output, "artifact_download_cut");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("The download stopped"), "{stderr}");
    }
    assert_eq!(stored.names(), Vec::<String>::new());
    assert_ne!(to_stdout.stdout, b"");
    assert!(data.starts_with(&to_stdout.stdout), "the bytes differ");
}

// Fails if the wait for a version or a report that the server does not give is silent, or if what
// it prints goes to stdout, where the artifact goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_before_the_download_is_not_silent() {
    let stored = stored("retry", "a.bin", b"bytes").await;
    for path in ["/server/version", "/reports/"] {
        let proxy = Proxy::start(&stored.fixture.server.url, Fault::Unavailable(path)).await;
        let output = stored
            .download_from(&proxy.url, &["--output", "-", "--attempts", "2"])
            .await;
        assert_failure(&output);
        assert_eq!(output.stdout, b"", "{path}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Send attempt #1/2: 503 Service Unavailable: busy"),
            "{path}: {stderr}"
        );
    }
}

// Fails if the API's reason for a refusal does not reach the user, if a refusal leaves a file, or
// if a private project's artifact is refused to its member.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_says_why() {
    let stored = stored("refusal", "a.bin", b"private").await;
    let host = &stored.fixture.server.url;
    let artifact = stored.artifact.uuid;
    let stranger = stored
        .fixture
        .server
        .signup("Stranger", "cli-artifacts-stranger@example.com")
        .await;

    let refused = |output: Output, code: &str, reason: &str| {
        assert_code(&output, code);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{stderr}");
        assert_eq!(stored.names(), Vec::<String>::new());
    };

    let output = stored.download_as(host, None, artifact, &[]).await;
    refused(
        output,
        "authentication_required",
        "Sign in or send an API token to download an artifact.",
    );
    let missing = ArtifactUuid::new();
    let output = stored
        .download_as(host, Some(&stranger.token), missing, &[])
        .await;
    refused(
        output,
        "artifact_not_found",
        &format!("Artifact ({missing}) of report"),
    );

    set_visibility(
        &stored.fixture.server,
        &stored.fixture.project,
        Visibility::Private,
    );
    let output = stored.download_as(host, None, artifact, &[]).await;
    refused(
        output,
        "project_not_found",
        "Project may be private and require authentication",
    );
    let output = stored
        .download_as(host, Some(&stranger.token), artifact, &[])
        .await;
    refused(output, "project_not_found", "Status: 404 Not Found");

    let output = stored.download(&[]).await;
    assert_success(&output);
    assert_eq!(stored.read("a.bin"), b"private");
}

// Fails if an evicted artifact does not say that it was evicted, or leaves a file.
#[tokio::test(flavor = "multi_thread")]
async fn an_evicted_artifact_says_so() {
    let limits = ArtifactLimits {
        free: ONE_ARTIFACT,
        pro: ONE_ARTIFACT,
    };
    let fixture = fixture_with("evicted", limits).await;
    let report = new_report(&fixture).await;
    let artifact = fixture.upload(report, "a.bin", b"0123456789").await;
    let newer = new_report(&fixture).await;
    fixture.upload(newer, "a.bin", b"9876543210").await;
    let stored = Stored {
        fixture,
        report,
        artifact,
        dir: tempfile::tempdir().expect("Failed to make a directory"),
    };

    let output = stored.download(&[]).await;
    assert_code(&output, "artifact_evicted");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Status: 410 Gone"), "{stderr}");
    assert!(stderr.contains("was evicted at"), "{stderr}");
    assert_eq!(stored.names(), Vec::<String>::new());
}

// Fails if a server whose report lists no artifacts, as one older than them, gives another error
// than that.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_server_is_named_as_older() {
    let stored = stored("old-server", "a.bin", b"bytes").await;
    let proxy = Proxy::start(
        &stored.fixture.server.url,
        Fault::Replace("\"artifacts\":", "\"unknown__\":"),
    )
    .await;
    let output = stored.download_from(&proxy.url, &[]).await;
    assert_code(&output, "artifacts_need_newer_server");
    assert!(
        all(&output).contains("The Bencher API server is older than artifacts"),
        "{}",
        all(&output)
    );
    assert_eq!(stored.names(), Vec::<String>::new());
}

fn assert_code(output: &Output, code: &str) {
    assert_failure(output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = format!("Error Code: {code}");
    let page = format!("Docs: https://bencher.dev/docs/reference/errors/{code}/");
    // An error of the CLI's own names its page after its code, and the API's names it before.
    let (pages, rest): (Vec<&str>, Vec<&str>) =
        stderr.lines().partition(|line| line.starts_with("Docs: "));
    assert_eq!(pages, [page.as_str()], "{stderr}");
    assert_eq!(rest.last(), Some(&line.as_str()), "{stderr}");
}

/// What a [`Proxy`] does to the API's responses.
#[derive(Clone, Copy)]
enum Fault {
    /// Drops a connection after this many bytes.
    Cut(usize),
    /// Replaces text with other text of the same length.
    Replace(&'static str, &'static str),
    /// Answers a request whose path has this in it with a server error.
    Unavailable(&'static str),
}

const UNAVAILABLE: &str = "HTTP/1.1 503 Service Unavailable\r
content-type: application/json\r
content-length: 35\r
connection: close\r
\r
{\"request_id\":\"1\",\"message\":\"busy\"}";

/// A proxy to the API that breaks its responses.
struct Proxy {
    url: String,
    _tasks: JoinSet<()>,
}

impl Proxy {
    async fn start(upstream: &str, fault: Fault) -> Self {
        let upstream = upstream.trim_start_matches("http://").to_owned();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Failed to bind");
        let url = format!("http://{}", listener.local_addr().expect("No address"));
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            let mut connections = JoinSet::new();
            while let Ok((client, _)) = listener.accept().await {
                let server = TcpStream::connect(&upstream)
                    .await
                    .expect("Failed to connect");
                connections.spawn(relay(client, server, fault));
            }
        });
        Self { url, _tasks: tasks }
    }
}

/// Relays both ways until either side ends or the fault cuts them.
async fn relay(mut client: TcpStream, server: TcpStream, fault: Fault) {
    if let Fault::Unavailable(path) = fault {
        let mut head = vec![0; 8 * 1024];
        let peeked = client.peek(&mut head).await.expect("Failed to read");
        head.truncate(peeked);
        if String::from_utf8_lossy(&head).contains(path) {
            // Unread bytes would reset the connection before the response arrives.
            let _read = client.read(&mut head).await.expect("Failed to read");
            client
                .write_all(UNAVAILABLE.as_bytes())
                .await
                .expect("Failed to write");
            return;
        }
    }
    let (mut client_read, mut client_write) = client.into_split();
    let (mut server_read, mut server_write) = server.into_split();
    let mut requests = JoinSet::new();
    requests.spawn(async move {
        let _copied = tokio::io::copy(&mut client_read, &mut server_write).await;
    });
    let mut buffer = vec![0; 64 * 1024];
    let mut relayed = 0;
    while let Ok(read) = server_read.read(&mut buffer).await {
        let chunk = buffer.get_mut(..read).expect("Short read");
        relayed += read;
        match fault {
            Fault::Cut(after) => {
                if relayed > after {
                    break;
                }
            },
            Fault::Replace(from, to) => {
                if let Some(at) = chunk
                    .windows(from.len())
                    .position(|window| window == from.as_bytes())
                {
                    chunk
                        .get_mut(at..at + from.len())
                        .expect("Short chunk")
                        .copy_from_slice(to.as_bytes());
                }
            },
            Fault::Unavailable(_) => {},
        }
        if read == 0 || client_write.write_all(chunk).await.is_err() {
            break;
        }
    }
    requests.abort_all();
}
