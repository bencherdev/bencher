use std::process::ExitCode;

use clap::Parser as _;

use crate::{CliError, parser::CliBencher};

pub mod backend;
pub mod sub;

pub use backend::BackendError;
use sub::{Sub, SubCmd};

#[derive(Debug)]
pub struct Bencher {
    sub: Sub,
}

impl TryFrom<CliBencher> for Bencher {
    type Error = CliError;

    fn try_from(bencher: CliBencher) -> Result<Self, Self::Error> {
        Ok(Self {
            sub: bencher.sub.try_into()?,
        })
    }
}

impl Bencher {
    pub fn new() -> Result<Self, CliError> {
        let cli = CliBencher::try_parse().or_else(|err| {
            if err.use_stderr() {
                Err(err)
            } else {
                // `--help` and `--version` print to standard out and succeed.
                err.exit()
            }
        })?;
        cli.try_into()
    }

    pub async fn exec(&self) -> Result<ExitCode, CliError> {
        self.sub.exec().await
    }
}
