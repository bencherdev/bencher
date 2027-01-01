use bencher_json::ProjectResourceId;
use clap::Args;

use super::CliHost;

/// The longest that `bencher init` can wait, in seconds.
const MAX_WAIT: i64 = 5400;

#[derive(Args, Debug)]
pub struct CliInit {
    /// Project slug or UUID, or the name of a new project
    #[clap(long, env = "BENCHER_PROJECT")]
    pub project: Option<ProjectResourceId>,

    /// Do not open a browser: print the page to open on any machine, which shows a code
    #[clap(long)]
    pub no_browser: bool,

    /// The code that the approval page shows
    #[clap(long, value_name = "CODE", conflicts_with_all = ["wait", "no_browser"])]
    pub code: Option<String>,

    /// How long to wait for the approval, at most 5400 seconds.
    /// The default is until the setup is approved in a terminal, and 100 seconds anywhere else.
    #[clap(long, value_name = "SECONDS", value_parser = clap::value_parser!(u16).range(0..=MAX_WAIT))]
    pub wait: Option<u16>,

    #[clap(flatten)]
    pub host: CliHost,
}
