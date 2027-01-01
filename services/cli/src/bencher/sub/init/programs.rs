//! The programs on the person's path that `bencher init` asks.

use std::{env, ffi::OsString, path::PathBuf, process::Stdio};

use tokio::{
    process::Command,
    time::{Instant, timeout_at},
};

/// Where the programs are found: on `path`, or else on the path of this process.
#[derive(Debug, Default)]
pub struct Programs {
    pub path: Option<OsString>,
}

impl Programs {
    /// A command that ends with its caller, and that reads and says nothing. A program that it
    /// starts itself, as the script of a version manager does, goes on to its own end.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.current_dir(outside());
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }
}

/// Where a program starts, since the checkout is untrusted: a relative entry on the path, or a script
/// that reads the configuration of its directory, would lead to a program of the repository's.
/// Windows looks a program up before it starts there.
fn outside() -> PathBuf {
    if cfg!(unix) {
        "/".into()
    } else {
        env::temp_dir()
    }
}

/// What the command printed, if it was there, and worked, before `until`.
pub async fn output(mut command: Command, until: Instant) -> Option<Vec<u8>> {
    let output = timeout_at(until, command.output()).await.ok()?.ok()?;
    output.status.success().then_some(output.stdout)
}

/// Whether the command was there, and worked, before `until`.
pub async fn succeeds(mut command: Command, until: Instant) -> bool {
    timeout_at(until, command.status())
        .await
        .is_ok_and(|status| status.is_ok_and(|status| status.success()))
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use std::{ffi::OsStr, fs, os::unix::fs::PermissionsExt as _, process::Command};

    use tokio::time::{Duration, Instant, pause, resume, sleep};

    use super::{Programs, output};
    use crate::bencher::sub::init::test_checkout::{beside, stand_ins};

    fn runs(process: &str) -> bool {
        Command::new("sh")
            .args(["-c", &format!("kill -0 {process} 2> /dev/null")])
            .status()
            .unwrap()
            .success()
    }

    // Kills a program of the repository's own that runs because the path has a relative entry.
    #[tokio::test]
    async fn no_program_comes_from_the_current_directory() {
        let directory = tempfile::tempdir_in(".").unwrap();
        let program = directory.path().join("bencher-stand-in");
        fs::write(&program, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let printed = async |path: &OsStr| {
            let path = Some(path.to_owned());
            let command = Programs { path }.command("bencher-stand-in");
            output(command, Instant::now() + Duration::from_secs(60)).await
        };
        assert!(printed(directory.path().as_os_str()).await.is_some());
        assert_eq!(printed(directory.path().file_name().unwrap()).await, None);
    }

    // Kills a program that asks the person something, or that prints a token in their terminal.
    #[test]
    fn a_program_has_no_part_in_the_terminal() {
        let command = Programs::default().command("gh");
        let command = format!("{:#?}", command.as_std());
        let command = command.split_whitespace().collect::<String>();
        for stdio in ["stdin", "stdout", "stderr"] {
            assert!(
                command.contains(&format!("{stdio}:Some(Null,)")),
                "{command}"
            );
        }
    }

    // Kills a program that outlives the command which asked it.
    #[tokio::test]
    async fn a_program_that_takes_too_long_ends() {
        let stand_ins = stand_ins(&[(
            "slow",
            r#"
echo $$ > "$0.writing"
mv "$0.writing" "$0.process"
exec sleep 600
"#,
        )]);
        let process = stand_ins.directory.path().join("slow.process");
        let command = stand_ins.programs.command("slow");
        let until = Instant::now() + Duration::from_secs(60);
        let printed = beside(output(command, until), async |wait| {
            wait.until(|| process.exists()).await;
            pause();
        })
        .await;
        assert_eq!(printed, None);

        resume();
        let process = fs::read_to_string(process).unwrap();
        for _ in 0..1000 {
            if !runs(process.trim()) {
                return;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("the program still runs");
    }
}
