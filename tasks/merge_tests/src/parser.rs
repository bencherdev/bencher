use camino::Utf8PathBuf;
use clap::Parser;

/// Merge the integration tests of each crate with two or more test binaries (`tests/*.rs` files
/// and `tests/*/main.rs` directories) into one test binary, `tests/<name>/main.rs`, with one
/// module per old test binary, where `<name>` is the package name without its `api_` or
/// `bencher_` prefix. Running it again changes nothing.
#[derive(Parser, Debug)]
pub struct TaskMergeTests {
    /// Change nothing, and fail if a crate has more than one integration test binary
    /// or a file names the old path of a moved test file
    #[clap(long)]
    pub check: bool,

    /// The workspace root (default: the root of the checkout `cargo merge-tests` runs in)
    #[clap(long)]
    pub root: Option<Utf8PathBuf>,
}
