use bencher_valid::{Architecture, DateTime, OperatingSystem, PollTimeout, Sha256, UpdateChannel};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
#[cfg(feature = "plus")]
use url::Url;

use super::health::{JsonRunnerHealth, string_schema};
use super::job::{JobErrorCode, JobUuid, JsonClaimedJob, JsonIterationOutput};

/// The most pause reasons the server reads from one `Paused` message.
pub const MAX_PAUSE_REASONS: usize = 16;
/// The most bytes the server keeps of any one string a runner reports.
pub const MAX_REPORT_STRING_LEN: usize = 64;

/// Messages sent from the runner to the server over the WebSocket channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum RunnerMessage {
    /// Runner is idle, requesting a job.
    Ready(JsonReady),
    /// Runner is idle but takes no job until every pause reason clears.
    Paused(JsonPaused),
    /// Job setup complete, benchmark execution starting.
    Running,
    /// Periodic heartbeat, keeps job alive and triggers billing.
    Heartbeat,
    /// Benchmark completed successfully.
    Completed {
        /// The job this result belongs to (enables retry on reconnect)
        job: JobUuid,
        /// Per-iteration results
        results: Vec<JsonIterationOutput>,
    },
    /// Benchmark failed.
    Failed {
        /// The job this result belongs to (enables retry on reconnect)
        job: JobUuid,
        /// Per-iteration results collected before failure
        results: Vec<JsonIterationOutput>,
        /// Error description
        error: String,
        /// Why the job failed, for everyone who can see it
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "super::job::known_error_code"
        )]
        error_code: Option<JobErrorCode>,
    },
    /// Acknowledge cancellation from server.
    Canceled {
        /// The job this cancellation belongs to (enables retry on reconnect)
        job: JobUuid,
    },
}

/// The body of `Ready`, which `Paused` carries as well.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JsonReady {
    /// Maximum time to wait for a job (long-poll), in seconds (1-900)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_timeout: Option<PollTimeout>,
    /// Runner metadata (version, architecture). When present, enables auto-update.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner: Option<JsonRunnerMetadata>,
    /// The host's disk health. When absent, the server keeps the health it last stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<JsonRunnerHealth>,
}

impl JsonReady {
    pub fn new(poll_timeout: Option<PollTimeout>, runner: Option<JsonRunnerMetadata>) -> Self {
        Self::new_with_health(poll_timeout, runner, None)
    }

    pub fn new_with_health(
        poll_timeout: Option<PollTimeout>,
        runner: Option<JsonRunnerMetadata>,
        health: Option<JsonRunnerHealth>,
    ) -> Self {
        Self {
            poll_timeout,
            runner,
            health,
        }
    }
}

/// The body of `Paused`: why the runner takes no job, and everything `Ready` carries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonPaused {
    /// Why the runner is paused, never empty
    pub reasons: Vec<PauseReason>,
    /// When this pause began, by the runner's clock
    pub since: DateTime,
    #[serde(flatten)]
    pub ready: JsonReady,
}

/// Why a runner is paused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PauseReason {
    /// An md array is syncing, rebuilding, reshaping, or scrubbing.
    Raid {
        /// The array, such as `md0`
        array: String,
        /// The array's `sync_action`
        action: MdSyncAction,
        /// Sectors done, from `sync_completed`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        done: Option<u64>,
        /// Sectors in total, from `sync_completed`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total: Option<u64>,
        /// KiB per second, from `sync_speed`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed: Option<u64>,
    },
    /// Host maintenance is running or about to run.
    Maintenance {
        /// The maintenance marker is present
        marker: bool,
        /// Another process holds the job lock
        lock: bool,
    },
    /// A reason this server does not know.
    #[serde(other)]
    Other,
}

/// An md array's `sync_action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MdSyncAction {
    Resync,
    Recover,
    Check,
    Repair,
    Reshape,
    Frozen,
    Idle,
    /// An action this server does not know.
    #[serde(untagged)]
    Other(String),
}

string_schema!(MdSyncAction);

impl PauseReason {
    /// Cap every string the runner sent.
    pub fn cap(&mut self) {
        if let Self::Raid { array, action, .. } = self {
            cap_string(array);
            action.cap();
        }
    }
}

impl MdSyncAction {
    pub(crate) fn cap(&mut self) {
        if let Self::Other(action) = self {
            cap_string(action);
        }
    }
}

pub(crate) fn cap_string(string: &mut String) {
    string.truncate(string.floor_char_boundary(MAX_REPORT_STRING_LEN));
}

/// Runner metadata sent with `Ready` messages.
/// When present, enables server-directed features like auto-update.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonRunnerMetadata {
    /// Runner operating system
    pub os: OperatingSystem,
    /// Runner CPU architecture
    pub arch: Architecture,
    /// Runner binary version
    pub version: String,
    /// Update channel (absent means stable)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<UpdateChannel>,
    /// SHA-256 checksum of the running runner binary
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<Sha256>,
}

/// Messages sent from the server to the runner over the WebSocket channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Acknowledge received message.
    Ack {
        /// The job this acknowledgement is for (None for non-job messages like Ready)
        #[serde(skip_serializing_if = "Option::is_none")]
        job: Option<JobUuid>,
    },
    /// Server assigned a job (boxed because it's large).
    Job(Box<JsonClaimedJob>),
    /// Poll timeout expired, no job available.
    NoJob,
    /// Job was canceled, stop execution immediately.
    Cancel,
    /// Runner should self-update to a new version.
    #[cfg(feature = "plus")]
    Update {
        /// Version to update to
        version: String,
        /// URL to download the new binary
        url: Url,
        /// SHA-256 checksum of the new binary
        checksum: Sha256,
    },
}

/// Reason for closing a WebSocket connection, sent in the close frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    /// Job completed successfully (runner sent `Completed`).
    JobCompleted,
    /// Job failed (runner sent `Failed`).
    JobFailed,
    /// Job was canceled (server detected cancellation).
    JobCanceled,
    /// Runner acknowledged cancellation (runner sent `Canceled`).
    JobCanceledByRunner,
    /// No valid protocol message within the heartbeat window.
    HeartbeatTimeout,
    /// Job exceeded its configured timeout + grace period.
    JobTimeoutExceeded,
}

#[cfg(test)]
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "Test assertions on JSON values"
)]
mod tests {
    use std::collections::BTreeMap;

    use camino::Utf8PathBuf;
    use serde::de::DeserializeOwned;

    use super::*;
    use crate::runner::{CounterEvent, CounterRing, CounterValue, JsonCounter};

    fn test_job_uuid() -> JobUuid {
        "550e8400-e29b-41d4-a716-446655440000".parse().unwrap()
    }

    // 06:23 UTC, 11 July 2024
    fn test_since() -> DateTime {
        DateTime::try_from(1_720_678_980).unwrap()
    }

    fn linux_metadata(arch: Architecture) -> JsonRunnerMetadata {
        JsonRunnerMetadata {
            os: OperatingSystem::Linux,
            arch,
            version: "1.2.3".to_owned(),
            channel: None,
            checksum: None,
        }
    }

    fn iteration(exit_code: i32) -> JsonIterationOutput {
        JsonIterationOutput {
            exit_code,
            stdout: None,
            stderr: None,
            output: None,
            failed_artifacts: None,
            counters: None,
        }
    }

    /// `message` is written as `json`, and `json` is read back as a message written the same way.
    fn assert_wire<T: Serialize + DeserializeOwned>(message: &T, json: &serde_json::Value) {
        assert_eq!(serde_json::to_value(message).unwrap(), *json);
        let read: T = serde_json::from_str(&json.to_string()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), *json);
    }

    // Runners older and newer than the server send these, so each message is pinned as it is on the
    // wire, down to the fields it leaves out.
    #[test]
    #[expect(clippy::too_many_lines, reason = "one row per message")]
    fn runner_message_wire_format_is_pinned() {
        let checksum = "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3";
        let job = test_job_uuid();
        for (message, json) in [
            (
                RunnerMessage::Ready(JsonReady::default()),
                serde_json::json!({"event": "ready"}),
            ),
            // The stable channel is left out, as a runner from before the channels does.
            (
                RunnerMessage::Ready(JsonReady::new(
                    Some(PollTimeout::try_from(55).unwrap()),
                    Some(linux_metadata(Architecture::X86_64)),
                )),
                serde_json::json!({
                    "event": "ready",
                    "poll_timeout": 55,
                    "runner": {"os": "linux", "arch": "x86_64", "version": "1.2.3"}
                }),
            ),
            (
                RunnerMessage::Ready(JsonReady::new(
                    None,
                    Some(JsonRunnerMetadata {
                        channel: Some(UpdateChannel::Canary),
                        checksum: Some(checksum.parse().unwrap()),
                        ..linux_metadata(Architecture::Aarch64)
                    }),
                )),
                serde_json::json!({
                    "event": "ready",
                    "runner": {
                        "os": "linux",
                        "arch": "aarch64",
                        "version": "1.2.3",
                        "channel": "canary",
                        "checksum": checksum
                    }
                }),
            ),
            (
                RunnerMessage::Running,
                serde_json::json!({"event": "running"}),
            ),
            (
                RunnerMessage::Heartbeat,
                serde_json::json!({"event": "heartbeat"}),
            ),
            (
                RunnerMessage::Completed {
                    job,
                    results: vec![
                        JsonIterationOutput {
                            stdout: Some("out".to_owned()),
                            stderr: Some("err".to_owned()),
                            output: Some(BTreeMap::from([(
                                Utf8PathBuf::from("/tmp/results.json"),
                                r#"{"metric": 42}"#.to_owned(),
                            )])),
                            ..iteration(0)
                        },
                        iteration(1),
                    ],
                },
                serde_json::json!({
                    "event": "completed",
                    "job": job,
                    "results": [
                        {
                            "exit_code": 0,
                            "stdout": "out",
                            "stderr": "err",
                            "output": {"/tmp/results.json": "{\"metric\": 42}"}
                        },
                        {"exit_code": 1}
                    ]
                }),
            ),
            // Beside a run with no counts, as every run of a runner from before the counts is.
            (
                RunnerMessage::Completed {
                    job,
                    results: vec![
                        JsonIterationOutput {
                            counters: Some(vec![
                                JsonCounter {
                                    event: CounterEvent::Instructions,
                                    ring: CounterRing::User,
                                    value: CounterValue(900),
                                    raw: 1_000u64.into(),
                                    baseline: 100u64.into(),
                                },
                                JsonCounter {
                                    event: CounterEvent::BranchMisses,
                                    ring: CounterRing::Kernel,
                                    value: CounterValue(-5),
                                    raw: 20u64.into(),
                                    baseline: 25u64.into(),
                                },
                            ]),
                            ..iteration(0)
                        },
                        iteration(0),
                    ],
                },
                serde_json::json!({
                    "event": "completed",
                    "job": job,
                    "results": [
                        {
                            "exit_code": 0,
                            "counters": [
                                {
                                    "event": "instructions",
                                    "ring": "user",
                                    "value": 900,
                                    "raw": 1000,
                                    "baseline": 100
                                },
                                {
                                    "event": "branch_misses",
                                    "ring": "kernel",
                                    "value": -5,
                                    "raw": 20,
                                    "baseline": 25
                                }
                            ]
                        },
                        {"exit_code": 0}
                    ]
                }),
            ),
            (
                RunnerMessage::Completed {
                    job,
                    results: Vec::new(),
                },
                serde_json::json!({"event": "completed", "job": job, "results": []}),
            ),
            (
                RunnerMessage::Failed {
                    job,
                    results: vec![JsonIterationOutput {
                        stdout: Some("partial stdout".to_owned()),
                        stderr: Some("error details".to_owned()),
                        ..iteration(137)
                    }],
                    error: "OOM killed".to_owned(),
                    error_code: None,
                },
                serde_json::json!({
                    "event": "failed",
                    "job": job,
                    "results": [{
                        "exit_code": 137,
                        "stdout": "partial stdout",
                        "stderr": "error details"
                    }],
                    "error": "OOM killed"
                }),
            ),
            (
                RunnerMessage::Failed {
                    job,
                    results: Vec::new(),
                    error: "timeout".to_owned(),
                    error_code: None,
                },
                serde_json::json!({
                    "event": "failed",
                    "job": job,
                    "results": [],
                    "error": "timeout"
                }),
            ),
            (
                RunnerMessage::Failed {
                    job,
                    results: Vec::new(),
                    error: "refused".to_owned(),
                    error_code: Some(JobErrorCode::ImagePullRefused),
                },
                serde_json::json!({
                    "event": "failed",
                    "job": job,
                    "results": [],
                    "error": "refused",
                    "error_code": "image_pull_refused"
                }),
            ),
            (
                RunnerMessage::Canceled { job },
                serde_json::json!({"event": "canceled", "job": job}),
            ),
        ] {
            assert_wire(&message, &json);
        }
    }

    // Kills a failure that a newer runner's code makes unreadable, which would leave its job without an
    // outcome.
    #[test]
    fn an_error_code_the_server_does_not_know_reads_as_none() {
        for error_code in ["\"a_later_code\"", "null", "7", "{\"kind\": \"later\"}"] {
            let json = format!(
                r#"{{"event": "failed", "job": "{}", "results": [], "error": "why", "error_code": {error_code}}}"#,
                test_job_uuid()
            );
            let message: RunnerMessage = serde_json::from_str(&json).unwrap();
            assert!(
                matches!(
                    &message,
                    RunnerMessage::Failed { error, error_code: None, .. } if error == "why"
                ),
                "{error_code}: {message:?}"
            );
        }
    }

    // The assigned job has a test of its own below.
    #[test]
    fn server_message_wire_format_is_pinned() {
        let checksum = "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3";
        let job = test_job_uuid();
        for (message, json) in [
            (
                ServerMessage::Ack { job: None },
                serde_json::json!({"event": "ack"}),
            ),
            (
                ServerMessage::Ack { job: Some(job) },
                serde_json::json!({"event": "ack", "job": job}),
            ),
            (ServerMessage::NoJob, serde_json::json!({"event": "no_job"})),
            (
                ServerMessage::Cancel,
                serde_json::json!({"event": "cancel"}),
            ),
            (
                ServerMessage::Update {
                    version: "1.2.3".to_owned(),
                    url: "https://download.bencher.dev/runner".parse().unwrap(),
                    checksum: checksum.parse().unwrap(),
                },
                serde_json::json!({
                    "event": "update",
                    "version": "1.2.3",
                    "url": "https://download.bencher.dev/runner",
                    "checksum": checksum
                }),
            ),
        ] {
            assert_wire(&message, &json);
        }
    }

    // `Paused` carries `Ready`'s fields at its top level, beside its own.
    #[test]
    fn paused_wire_format_is_pinned() {
        let json = concat!(
            r#"{"event":"paused","reasons":["#,
            r#"{"kind":"raid","array":"md0","action":"check","done":1024,"total":4096,"speed":2048},"#,
            r#"{"kind":"maintenance","marker":true,"lock":false}"#,
            r#"],"since":"2024-07-11T06:23:00Z","poll_timeout":55,"#,
            r#""runner":{"os":"linux","arch":"x86_64","version":"1.2.3"}}"#,
        );
        let msg = RunnerMessage::Paused(JsonPaused {
            reasons: vec![
                PauseReason::Raid {
                    array: "md0".to_owned(),
                    action: MdSyncAction::Check,
                    done: Some(1024),
                    total: Some(4096),
                    speed: Some(2048),
                },
                PauseReason::Maintenance {
                    marker: true,
                    lock: false,
                },
            ],
            since: test_since(),
            ready: JsonReady::new(
                Some(PollTimeout::try_from(55).unwrap()),
                Some(linux_metadata(Architecture::X86_64)),
            ),
        });
        assert_eq!(serde_json::to_string(&msg).unwrap(), json);
        match serde_json::from_str(json).unwrap() {
            RunnerMessage::Paused(paused) => {
                assert_eq!(paused.reasons.len(), 2);
                assert_eq!(paused.since, test_since());
                assert_eq!(paused.ready.poll_timeout.map(u32::from), Some(55));
                assert_eq!(paused.ready.runner.unwrap().version, "1.2.3");
            },
            other => panic!("Expected Paused, got {other:?}"),
        }
    }

    // A reason kind from a newer runner must not fail the whole message.
    #[test]
    fn unknown_pause_reason_is_other() {
        let json = r#"{"event":"paused","reasons":[{"kind":"thermal","zone":3}],"since":"2024-07-11T06:23:00Z"}"#;
        match serde_json::from_str(json).unwrap() {
            RunnerMessage::Paused(paused) => {
                assert_eq!(paused.reasons, vec![PauseReason::Other]);
            },
            other => panic!("Expected Paused, got {other:?}"),
        }
    }

    // A sync action from a newer kernel must not fail the whole message.
    #[test]
    fn unknown_sync_action_is_other() {
        let json = r#"{"event":"paused","reasons":[{"kind":"raid","array":"md1","action":"reassemble"}],"since":"2024-07-11T06:23:00Z"}"#;
        match serde_json::from_str(json).unwrap() {
            RunnerMessage::Paused(paused) => {
                assert_eq!(
                    paused.reasons,
                    vec![PauseReason::Raid {
                        array: "md1".to_owned(),
                        action: MdSyncAction::Other("reassemble".to_owned()),
                        done: None,
                        total: None,
                        speed: None,
                    }]
                );
            },
            other => panic!("Expected Paused, got {other:?}"),
        }
    }

    #[test]
    fn server_job_roundtrip() {
        // Build a minimal JsonClaimedJob via JSON
        let job_json = serde_json::json!({
            "uuid": "550e8400-e29b-41d4-a716-446655440000",
            "spec": {
                "uuid": "00000000-0000-0000-0000-000000000001",
                "name": "test-spec",
                "slug": "test-spec",
                "os": "linux",
                "architecture": "x86_64",
                "cpu": 2,
                "memory": 0x4000_0000,
                "disk": 0x2_8000_0000i64,
                "network": false,
                "created": "2025-01-01T00:00:00Z",
                "modified": "2025-01-01T00:00:00Z"
            },
            "config": {
                "registry": "https://registry.bencher.dev",
                "project": "11111111-2222-3333-4444-555555555555",
                "digest": "sha256:a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3",
                "timeout": 300
            },
            "oci_token": "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c",
            "timeout": 300,
            "created": "2025-01-01T00:00:00Z"
        });
        let claimed: JsonClaimedJob = serde_json::from_value(job_json).unwrap();
        let msg = ServerMessage::Job(Box::new(claimed));
        let json = serde_json::to_string(&msg).unwrap();
        let deserialized: ServerMessage = serde_json::from_str(&json).unwrap();
        match deserialized {
            ServerMessage::Job(job) => {
                assert_eq!(job.uuid.to_string(), "550e8400-e29b-41d4-a716-446655440000");
            },
            other => panic!("Expected Job, got {other:?}"),
        }
    }

    #[test]
    fn close_reason_serde_roundtrip() {
        let variants = [
            (CloseReason::JobCompleted, "\"job_completed\""),
            (CloseReason::JobFailed, "\"job_failed\""),
            (CloseReason::JobCanceled, "\"job_canceled\""),
            (
                CloseReason::JobCanceledByRunner,
                "\"job_canceled_by_runner\"",
            ),
            (CloseReason::HeartbeatTimeout, "\"heartbeat_timeout\""),
            (CloseReason::JobTimeoutExceeded, "\"job_timeout_exceeded\""),
        ];
        for (variant, expected_json) in variants {
            let json = serde_json::to_string(&variant).unwrap();
            assert_eq!(json, expected_json, "serialize {variant:?}");
            // RFC 6455 §5.5: control frame payload ≤ 125 bytes.
            // Close frames use 2 bytes for the status code, leaving 123 bytes
            // for the reason string. We serialize CloseReason as JSON into the
            // close frame's reason field, so each variant must fit.
            assert!(
                json.len() <= 123,
                "CloseReason {variant:?} serializes to {len} bytes, exceeding the \
                 123-byte WebSocket close frame reason limit (RFC 6455 §5.5)",
                len = json.len(),
            );
            let deserialized: CloseReason = serde_json::from_str(&json).unwrap();
            assert_eq!(deserialized, variant, "roundtrip {variant:?}");
        }
    }
}
