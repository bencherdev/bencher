use std::process::{Child, Command, Stdio};

use assert_cmd::cargo::CommandCargoExt as _;
use bencher_json::Url;
use serde::de::DeserializeOwned;

use super::seed_test::{BENCHER_CMD, CLI_DIR, HOST_ARG, KEY_ARG};

/// A CLI command that only reads. It runs from its start, so reads that do not depend on each other
/// run at the same time: start them all, then take each one's JSON.
pub struct CliRead {
    /// The command without its key, to name it when it fails.
    command: String,
    child: Child,
}

impl CliRead {
    /// Start `args` against the API at `url`, as the reader who holds `key` or as one with none.
    pub fn start(url: &Url, key: Option<&str>, args: &[&str]) -> anyhow::Result<Self> {
        let command = format!(
            "{BENCHER_CMD} {} ({} key)",
            args.join(" "),
            if key.is_some() { "with a" } else { "with no" }
        );
        let mut cmd = Command::cargo_bin(BENCHER_CMD)?;
        cmd.args(args)
            .args([HOST_ARG, url.as_ref()])
            .current_dir(CLI_DIR)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(key) = key {
            cmd.args([KEY_ARG, key]);
        }
        let child = cmd
            .spawn()
            .map_err(|e| anyhow::anyhow!("Failed to start `{command}`: {e}"))?;
        Ok(Self { command, child })
    }

    /// The JSON it printed, once it succeeds.
    pub fn json<T>(self) -> anyhow::Result<T>
    where
        T: DeserializeOwned,
    {
        let Self { command, child } = self;
        let output = child.wait_with_output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        anyhow::ensure!(
            output.status.success(),
            "`{command}` failed with {}:\nstdout: {stdout}\nstderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_str(&stdout)
            .map_err(|e| anyhow::anyhow!("`{command}` printed other JSON: {e}\nstdout: {stdout}"))
    }
}
