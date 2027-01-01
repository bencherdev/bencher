use bencher_json::ProjectResourceId;
use clap::{Parser, Subcommand};

use crate::parser::{CliBackend, CliHost};

#[derive(Subcommand, Debug)]
pub enum CliAuth {
    /// Sign in through the browser
    ///
    /// Opens the Bencher Console in your browser, where you sign in and approve the CLI. To choose the browser, set `BROWSER` to its command.
    ///
    /// Each command then uses the sign-in for its `--host` when no API key or API token is set, and renews it as needed.
    ///
    /// A sign-in ends after 30 days without use, and lasts at most 1 year. The Bencher Console lists it under Connected Apps by the name of your device, where you can revoke it.
    ///
    /// The CLI keeps 1 sign-in for each host: in the Credential Manager on Windows, in the Secret Service on Linux, and in `bencher/auth.json` in your config directory on macOS, or wherever the other two do not answer.
    ///
    /// The config directory is `$XDG_CONFIG_HOME` or `~/.config`, or `%LOCALAPPDATA%` on Windows. Only your user can read the file.
    ///
    /// To set up a repository, run `bencher init` instead.
    Login(CliAuthLogin),
    /// Sign out and revoke the sign-in
    ///
    /// If the server cannot be reached, the CLI still forgets the sign-in. Then revoke it under Connected Apps in the Bencher Console.
    Logout(CliAuthLogout),
    /// Show who is signed in
    ///
    /// Names the user, the server, and whether it is an admin sign-in. It never prints a token.
    Status(CliAuthStatus),
    /// Sign Docker in to a project's image registry
    ///
    /// Runs `docker login` with a password that pushes images to this project alone and lasts 30 minutes, so Docker never stores an API key or the CLI's sign-in.
    ///
    /// The password is made with `--key`, or else with the CI access that the project gives a GitHub Actions job, or else with the stored sign-in.
    Docker(CliAuthDocker),
}

#[derive(Parser, Debug)]
pub struct CliAuthLogin {
    /// Print the sign-in URL and paste the code it shows, instead of opening a browser
    ///
    /// Use it on a machine without a browser, such as over SSH: open the URL on any other device.
    /// The CLI does the same when it cannot open a browser. The code works only for the CLI that asked for it.
    #[clap(long)]
    pub no_browser: bool,

    /// Ask for an admin sign-in, which only a server admin can approve
    ///
    /// It has server admin rights only while you are a server admin.
    #[clap(long)]
    pub admin: bool,

    #[clap(flatten)]
    pub host: CliHost,
}

#[derive(Parser, Debug)]
pub struct CliAuthLogout {
    #[clap(flatten)]
    pub host: CliHost,
}

#[derive(Parser, Debug)]
pub struct CliAuthStatus {
    #[clap(flatten)]
    pub host: CliHost,
}

#[derive(Parser, Debug)]
pub struct CliAuthDocker {
    /// Project slug or UUID
    #[clap(long, env = "BENCHER_PROJECT")]
    pub project: ProjectResourceId,

    #[clap(flatten)]
    pub backend: CliBackend,
}
