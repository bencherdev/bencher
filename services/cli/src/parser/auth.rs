use clap::{Parser, Subcommand};

use crate::parser::CliHost;

#[derive(Subcommand, Debug)]
pub enum CliAuth {
    /// Sign in through the browser
    Login(CliAuthLogin),
    /// Sign out and revoke the sign-in
    Logout(CliAuthLogout),
    /// Show who is signed in
    Status(CliAuthStatus),
}

#[derive(Parser, Debug)]
pub struct CliAuthLogin {
    /// Print the sign-in URL and paste the code it shows, instead of opening a browser
    #[clap(long)]
    pub no_browser: bool,

    /// Ask for an admin sign-in, which only a server admin can approve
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
