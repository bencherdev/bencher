use camino::Utf8PathBuf;
use clap::Parser;

/// Fail when a Dockerfile takes an input that the repository does not pin: a base image without its
/// digest, or a download that is used before its SHA-256 is checked.
#[derive(Parser, Debug)]
pub struct TaskLintDocker {
    /// The workspace root (default: the root of the checkout `cargo lint-docker` runs in)
    #[clap(long)]
    pub root: Option<Utf8PathBuf>,
}
