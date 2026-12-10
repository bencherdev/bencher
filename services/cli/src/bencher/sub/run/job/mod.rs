use std::collections::HashMap;

use bencher_json::{JobUuid, JsonNewCallback, ProjectResourceId, SpecResourceId};
use camino::Utf8PathBuf;

use crate::parser::run::{CliRunJob, CliRunShell};

use super::{RunError, runner::command::Command};

mod callback;
mod job_wait;
mod post;

use callback::new_callback;
pub use callback::{CALLBACK_SKIPPED, callback_skipped, client_callback};
pub use job_wait::{FinishedJob, JobOutcome, JobWait};
pub use post::{client_github, post_notice};

#[expect(
    clippy::expect_used,
    reason = "constant 5 is always a valid PollTimeout"
)]
static DEFAULT_POLL_INTERVAL: std::sync::LazyLock<bencher_json::PollTimeout> =
    std::sync::LazyLock::new(|| {
        bencher_json::PollTimeout::try_from(5).expect("5 is a valid PollTimeout")
    });

#[derive(Debug)]
pub enum Job {
    /// Submit a new job with `--image`.
    Submit(SubmitJob),
    /// Attach to a submitted job with `--job`.
    Attach(AttachJob),
}

#[derive(Debug)]
pub struct SubmitJob {
    pub image: bencher_json::ImageReference,
    pub spec: Option<SpecResourceId>,
    pub entrypoint: Option<String>,
    pub env: Option<HashMap<String, String>>,
    pub timeout: Option<bencher_json::Timeout>,
    pub build_time: bool,
    pub split: bool,
    pub wait: JobWait,
    pub detach: bool,
    pub callback: Option<Box<JsonNewCallback>>,
    pub control: Option<Box<SubmitControl>>,
}

/// The control of an experiment, with its own options and none of the candidate's.
#[derive(Debug)]
pub struct SubmitControl {
    pub image: bencher_json::ImageReference,
    pub entrypoint: Option<String>,
    pub env: Option<HashMap<String, String>>,
    pub cmd: Option<Vec<String>>,
    pub file_paths: Option<Vec<Utf8PathBuf>>,
    pub file_size: bool,
}

#[derive(Debug)]
pub struct AttachJob {
    pub project: ProjectResourceId,
    pub uuid: JobUuid,
    pub wait: JobWait,
}

impl Job {
    pub fn new(
        cli_job: CliRunJob,
        project: Option<&ProjectResourceId>,
        build_time: bool,
    ) -> Result<Option<Self>, RunError> {
        let CliRunJob {
            image,
            job,
            spec,
            entrypoint,
            env,
            job_timeout,
            job_poll_interval,
            split,
            detach,
            callback_url,
            callback_header,
            callback_body,
            control_image,
            control_entrypoint,
            control_env,
            control_cmd: control_command,
            control_shell,
            control_flag,
            control_exec,
            control_file,
            control_file_size,
        } = cli_job;
        let poll_interval = job_poll_interval.unwrap_or(*DEFAULT_POLL_INTERVAL);
        if let Some(uuid) = job {
            return Ok(Some(Self::Attach(AttachJob {
                project: project.cloned().ok_or(RunError::JobRequiresProject)?,
                uuid,
                wait: JobWait::attach(poll_interval, job_timeout),
            })));
        }
        let callback = new_callback(callback_url, callback_header, callback_body)?.map(Box::new);
        let control = if let Some(image) = control_image {
            let sh_c = CliRunShell {
                shell: control_shell,
                flag: control_flag,
            };
            Some(Box::new(SubmitControl {
                image,
                entrypoint: control_entrypoint,
                env: control_env.map(bencher_parser::parse_env),
                cmd: control_cmd(control_command, sh_c, control_exec)?,
                file_size: control_file_size.is_some(),
                file_paths: control_file.or(control_file_size),
            }))
        } else {
            None
        };
        Ok(image.map(|image| {
            Self::Submit(SubmitJob {
                image,
                spec,
                entrypoint,
                env: env.map(bencher_parser::parse_env),
                timeout: job_timeout,
                build_time,
                split,
                wait: JobWait::submitted(poll_interval, job_timeout),
                detach,
                callback,
                control,
            })
        }))
    }
}

/// The control's command, built as the candidate's is from its trailing arguments: 1 value runs
/// in the shell, and more values, or `exec`, run as a program.
fn control_cmd(
    cmd: Option<Vec<String>>,
    sh_c: CliRunShell,
    exec: bool,
) -> Result<Option<Vec<String>>, RunError> {
    let mut cmd = cmd.unwrap_or_default().into_iter();
    cmd.next()
        .map(|program| Command::new(sh_c, exec, program, cmd.collect()))
        .transpose()
        .map(|command| command.map(|command| command.to_args()))
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{Job, SubmitJob};
    use crate::{bencher::sub::run::runner::Runner, parser::run::CliRun};

    fn submitted_control_cmd(args: &[&str]) -> Option<Vec<String>> {
        let args = [
            "run",
            "--image",
            "candidate:1",
            "--control-image",
            "control:1",
        ]
        .into_iter()
        .chain(args.iter().copied())
        .chain(["bencher", "mock"])
        .collect::<Vec<_>>();
        let run = CliRun::try_parse_from(&args).unwrap();
        let Some(Job::Submit(SubmitJob {
            control: Some(control),
            ..
        })) = Job::new(run.job, None, false).unwrap()
        else {
            panic!("an experiment has a control: {args:?}");
        };
        control.cmd
    }

    fn candidate_cmd(args: &[&str]) -> Option<Vec<String>> {
        let run = CliRun::try_parse_from(["run"].into_iter().chain(args.iter().copied())).unwrap();
        Runner::try_from(run.cmd).unwrap().cmd_args()
    }

    // Kills a control command built apart from the candidate's, which drifts from it.
    #[test]
    fn control_command_forms_match_the_candidates() {
        for (control, candidate) in [
            (&["--control-cmd", "make bench"][..], &["make bench"][..]),
            (
                &["--control-cmd", "cargo", "--control-cmd", "bench"],
                &["cargo", "bench"],
            ),
            (
                &["--control-cmd", "make", "--control-exec"],
                &["--exec", "make"],
            ),
            (
                &[
                    "--control-cmd",
                    "make",
                    "--control-shell",
                    "bash",
                    "--control-flag",
                    "-lc",
                ],
                &["--shell", "bash", "--flag", "-lc", "make"],
            ),
        ] {
            let cmd = submitted_control_cmd(control);
            assert!(cmd.is_some(), "{control:?}");
            assert_eq!(cmd, candidate_cmd(candidate), "{control:?}");
        }
        assert_eq!(
            submitted_control_cmd(&[]),
            None,
            "no command takes the image's own"
        );
    }
}
