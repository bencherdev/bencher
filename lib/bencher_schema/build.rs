//! Build script for `bencher_schema`.
//!
//! Digests every file that decides what a test template database holds, each by its path and its
//! bytes, into `BENCHER_TEST_DB_DIGEST`: the migrations, the code that runs them, the SQL
//! functions they call, and the code that builds the template. A template built by one test run is then reused by the next only
//! while all of those are the same.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use sha2::{Digest as _, Sha256};

const MIGRATIONS: &str = "migrations";
/// Runs the migrations.
const RUNNER: &str = "src/lib.rs";
/// Names the SQL functions the migrations call.
const FUNCTIONS: &str = "src/macros/sql.rs";
/// Builds the template.
const BUILDER: &str = "src/test_db.rs";

fn main() -> io::Result<()> {
    let sources = [RUNNER, FUNCTIONS, BUILDER];
    for path in [MIGRATIONS, RUNNER, FUNCTIONS, BUILDER] {
        println!("cargo:rerun-if-changed={path}");
    }
    let mut files = sources.map(PathBuf::from).to_vec();
    migration_files(Path::new(MIGRATIONS), &mut files)?;
    files.sort();
    let mut digest = Sha256::new();
    for file in files {
        let path = file.as_os_str().as_encoded_bytes();
        let bytes = fs::read(&file)?;
        // Each part by its own digest, so no two lists of files run together into the same bytes.
        for part in [path, &bytes] {
            digest.update(Sha256::digest(part));
        }
    }
    println!(
        "cargo:rustc-env=BENCHER_TEST_DB_DIGEST={}",
        hex::encode(digest.finalize())
    );
    Ok(())
}

/// Every file under `dir`, at any depth.
fn migration_files(dir: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            migration_files(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}
