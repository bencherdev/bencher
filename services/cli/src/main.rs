use std::{io::ErrorKind, process::ExitCode};

use bencher_cli::{CliCode, CliError, RunError, report};
use bencher_json::CliErrorCode;
use rustls::crypto::aws_lc_rs;

/// The exit code of a usage error, as clap exits with it.
const USAGE_ERROR: u8 = 2;

#[expect(clippy::print_stderr, reason = "CLI binary reports errors to stderr")]
#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let crypto_provider = aws_lc_rs::default_provider();
    #[expect(clippy::use_debug, reason = "debug format for crypto provider error")]
    if let Err(err) = crypto_provider.install_default() {
        eprintln!("Failed to install default TLS crypto provider: {err:?}");
        return ExitCode::FAILURE;
    }

    match bencher_cli::exec().await {
        Ok(()) => ExitCode::SUCCESS,
        // https://github.com/rust-lang/rust/issues/46016#issuecomment-1242039016
        Err(CliError::Run(RunError::RunCommand { err, .. }))
            if err.kind() == ErrorKind::BrokenPipe =>
        {
            ExitCode::SUCCESS
        },
        Err(CliError::Arguments(err)) => {
            let _printed = err.print();
            eprintln!(
                "{}",
                report("", &CliCode::Cli(CliErrorCode::ArgumentsInvalid)).trim_start()
            );
            ExitCode::from(USAGE_ERROR)
        },
        Err(err) => {
            eprintln!("\n{}", report(&err.to_string(), &err.code()));
            ExitCode::FAILURE
        },
    }
}
