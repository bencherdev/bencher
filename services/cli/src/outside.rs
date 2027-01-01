//! Where the CLI starts a program that only reads what it is given.

use std::{env, path::PathBuf};

/// A directory outside of the checkout, which is untrusted: a relative entry on the path, or a script
/// that reads the configuration of its directory, would lead to a program of the repository's.
/// Windows looks a program up before it starts there.
pub fn outside() -> PathBuf {
    if cfg!(unix) {
        "/".into()
    } else {
        env::temp_dir()
    }
}
