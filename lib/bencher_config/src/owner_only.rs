//! Files that hold secrets, which only their owner may read.

use std::{
    fs::{self, File, Metadata, Permissions},
    io::{self, Write as _},
    path::Path,
};

use slog::{Logger, warn};

/// The mode of a new file.
#[cfg(unix)]
const NEW_MODE: u32 = 0o600;
/// The bits of a mode that let the group and every other user at a file.
#[cfg(unix)]
const OTHERS_MODE: u32 = 0o077;

/// Write a file that only its owner may read, in place of the contents of one that exists.
pub fn write_owner_only(log: &Logger, path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = File::options();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(NEW_MODE);
    }
    let mut file = options.open(path)?;
    // The mode above is only for a new file, so an old one changes here, before it holds a secret.
    let restricted = file
        .metadata()
        .and_then(|metadata| restrict(&metadata, |permissions| file.set_permissions(permissions)));
    warn_if_open(log, path, restricted);
    file.write_all(contents)
}

/// Take the file from the group and from every other user, or warn that they can read it: a file
/// that is mounted read-only or belongs to another user stays as it is.
pub fn keep_owner_only(log: &Logger, path: &Path) {
    // By its path, since a named pipe blocks an open that finds no writer.
    let restricted = fs::metadata(path).and_then(|metadata| {
        restrict(&metadata, |permissions| {
            fs::set_permissions(path, permissions)
        })
    });
    warn_if_open(log, path, restricted);
}

fn warn_if_open(log: &Logger, path: &Path, restricted: io::Result<()>) {
    if let Err(e) = restricted {
        warn!(
            log,
            "Other users of this machine can read {}, which holds secrets, and the server cannot change that: {e}",
            path.display()
        );
    }
}

/// Give the file a mode that keeps others out, unless it has one.
#[cfg(unix)]
fn restrict<F>(metadata: &Metadata, set_permissions: F) -> io::Result<()>
where
    F: FnOnce(Permissions) -> io::Result<()>,
{
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let mode = metadata.permissions().mode();
    if !metadata.is_file() || mode & OTHERS_MODE == 0 {
        return Ok(());
    }
    // Root may change any file, but it can depend on the mode to read this one.
    if metadata.uid() != nix::unistd::geteuid().as_raw() {
        return Err(io::Error::other("it belongs to another user"));
    }
    set_permissions(Permissions::from_mode(mode & !OTHERS_MODE))
}

/// Only Unix has a mode.
#[cfg(not(unix))]
fn restrict<F>(_metadata: &Metadata, _set_permissions: F) -> io::Result<()>
where
    F: FnOnce(Permissions) -> io::Result<()>,
{
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::{
        fs,
        os::unix::fs::{MetadataExt as _, PermissionsExt as _},
        path::Path,
    };

    use super::{OTHERS_MODE, keep_owner_only, write_owner_only};
    use crate::test_log::Lines;

    // The files of a process are open to all, belong to its user, and refuse any other mode, as a
    // file on a read-only mount does. Kills a change that fails the start or fails in silence, and
    // one that takes a file from another user.
    #[test]
    fn a_file_that_cannot_change_only_warns() {
        let own = nix::unistd::geteuid().as_raw();
        for (path, belongs_to_us) in [("/proc/self/status", true), ("/proc/1/status", own == 0)] {
            let path = Path::new(path);
            let metadata = fs::metadata(path).unwrap();
            assert_eq!(metadata.uid() == own, belongs_to_us, "{}", path.display());

            let lines = Lines::default();
            keep_owner_only(&lines.logger(), path);

            let warnings = lines.messages();
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(
                warnings[0].contains("/status, which holds secrets"),
                "{warnings:?}"
            );
            assert_eq!(
                warnings[0].contains("another user"),
                !belongs_to_us,
                "{warnings:?}"
            );
            let mode = fs::metadata(path).unwrap().permissions().mode();
            assert_ne!(mode & OTHERS_MODE, 0);
        }
    }

    // The name of a process is such a file too, and takes a write. Kills a write that fails the
    // start since it cannot change the mode, or that says nothing of it.
    #[test]
    fn a_write_to_a_file_that_cannot_change_only_warns() {
        let path = Path::new("/proc/self/comm");
        let lines = Lines::default();

        write_owner_only(&lines.logger(), path, b"owner-only").unwrap();

        assert_eq!(fs::read_to_string(path).unwrap(), "owner-only\n");
        let warnings = lines.messages();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("/comm, which holds secrets"),
            "{warnings:?}"
        );
    }

    // Kills a warning about a file that others cannot read already, and a server that takes a
    // device from every other user, or warns about it.
    #[test]
    fn a_closed_file_and_a_device_are_left_alone() {
        for (path, is_file) in [("/proc/self/environ", true), ("/dev/null", false)] {
            let mode = || fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(fs::metadata(path).unwrap().is_file(), is_file, "{path}");
            assert_eq!(mode() & OTHERS_MODE == 0, is_file, "{path}");
            let before = mode();

            let lines = Lines::default();
            keep_owner_only(&lines.logger(), Path::new(path));

            assert_eq!(lines.messages(), Vec::<String>::new(), "{path}");
            assert_eq!(mode(), before, "{path}");
        }
    }
}
