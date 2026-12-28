use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use slog::{Logger, warn};

use crate::error::ConfigError;

/// Starts the name of every work directory, so a sweep knows them.
pub(crate) const PREFIX: &str = "bencher-job-";

/// A share of a directory for the files of one Job, run, or calibration, which is
/// removed once the last share is dropped.
#[derive(Debug, Clone)]
pub(crate) struct WorkDir(Arc<RemovedOnDrop>);

#[derive(Debug)]
struct RemovedOnDrop {
    log: Logger,
    path: Utf8PathBuf,
}

impl WorkDir {
    /// Makes a new directory in `parent`. Its own mode is what the umask leaves,
    /// so only a private `parent` keeps other users out.
    pub(crate) fn create_in(log: &Logger, parent: &Path) -> Result<Self, ConfigError> {
        let dir = tempfile::Builder::new()
            .prefix(PREFIX)
            .tempdir_in(parent)
            .map_err(ConfigError::TempDir)?;
        let path = Utf8Path::from_path(dir.path())
            .ok_or(ConfigError::NonUtf8TempDir)?
            .to_owned();
        // Its own drop would not say that a removal failed.
        drop(dir.keep());
        Ok(Self(Arc::new(RemovedOnDrop {
            log: log.clone(),
            path,
        })))
    }

    pub(crate) fn path(&self) -> &Utf8Path {
        &self.0.path
    }
}

impl Drop for RemovedOnDrop {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.path)
            && e.kind() != ErrorKind::NotFound
        {
            warn!(self.log, "Work directory not removed";
                "path" => self.path.as_str(),
                "error" => %e,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::Messages;

    #[test]
    fn a_work_directory_goes_with_all_it_holds_or_says_that_it_stays() {
        // Kills a removal whose failure nobody hears of, which leaves an image's
        // tree on the disk without a word.
        let parent = tempfile::tempdir().unwrap();
        let messages = Messages::default();

        let removed = WorkDir::create_in(&messages.logger(), parent.path()).unwrap();
        fs::create_dir_all(removed.path().join("rootfs/etc")).unwrap();
        drop(removed);
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);

        let gone = WorkDir::create_in(&messages.logger(), parent.path()).unwrap();
        fs::remove_dir(gone.path()).unwrap();
        drop(gone);
        assert!(!messages.contains("Work directory not removed"));

        // No user may remove a file as a directory, not even root.
        let stuck = WorkDir::create_in(&messages.logger(), parent.path()).unwrap();
        fs::remove_dir(stuck.path()).unwrap();
        fs::write(stuck.path(), "").unwrap();
        drop(stuck);
        assert!(messages.contains("Work directory not removed"));
    }

    // Kills a directory that goes while a step still has a share of it.
    #[test]
    fn a_work_directory_goes_with_its_last_share() {
        let parent = tempfile::tempdir().unwrap();
        let dir = WorkDir::create_in(&crate::log::discard(), parent.path()).unwrap();
        let share = dir.clone();

        drop(dir);
        assert!(share.path().is_dir());
        drop(share);
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }
}
