//! Holds each program file open from when a process maps it, so 1 that the job deletes still gives
//! its names once the command is done.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd as _, IntoRawFd as _};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::time::SystemTime;

use bencher_output_protocol::stacks::HeldFile;

use super::records::{FileId, MapEvent};

/// The most files held. Each holds a descriptor, and the space of a file the job has deleted.
const MAX_HELD: usize = 512;

#[derive(Default)]
pub(super) struct HeldFiles {
    held: usize,
}

impl HeldFiles {
    /// Opens the file that a process has just `mapped`, for the rest of init's life. Every program that
    /// init runs from now on inherits the descriptor.
    pub(super) fn hold(&mut self, event: &MapEvent<'_>, mapped: SystemTime) -> Option<HeldFile> {
        if self.held >= MAX_HELD {
            return None;
        }
        let file = open_mapped(event).or_else(|_ended| open_path(event)).ok()?;
        inherit(&file).ok()?;
        self.held += 1;
        Some(HeldFile {
            fd: file.into_raw_fd(),
            mapped,
        })
    }
}

/// Opens the file itself through the process's mapping of it, whatever its path now leads to. The
/// process may run another program by now, with a file of its own there.
fn open_mapped(event: &MapEvent<'_>) -> io::Result<File> {
    let MapEvent {
        pid, start, end, ..
    } = event;
    open_same(event, &format!("/proc/{pid}/map_files/{start:x}-{end:x}"))
}

/// Opens what is now at the path of a process that has already ended.
fn open_path(event: &MapEvent<'_>) -> io::Result<File> {
    open_same(
        event,
        std::str::from_utf8(event.path).map_err(io::Error::other)?,
    )
}

/// Opens what is at `path`, unless it has another inode than the file that was mapped. Where the
/// kernel read a build id instead, the helper refuses a file with another.
fn open_same(event: &MapEvent<'_>, path: &str) -> io::Result<File> {
    let file = open_regular(path)?;
    match event.file {
        FileId::Inode { inode, .. } if file.metadata()?.ino() != inode => {
            Err(io::ErrorKind::NotFound.into())
        },
        FileId::Inode { .. } | FileId::BuildId(_) => Ok(file),
    }
}

fn open_regular(path: &str) -> io::Result<File> {
    let file = File::options()
        .read(true)
        // Never waits for the other end of a pipe that the job put at the path.
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let kind = file.metadata()?.file_type();
    if kind.is_dir()
        || kind.is_fifo()
        || kind.is_socket()
        || kind.is_char_device()
        || kind.is_block_device()
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

/// Lets `file` pass to the programs that init runs.
fn inherit(file: &File) -> io::Result<()> {
    // SAFETY: `file` is open, and the call only clears its close-on-exec flag.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::FromRawFd as _;

    use super::*;

    const NOW: SystemTime = SystemTime::UNIX_EPOCH;

    fn mapped(path: &str, inode: u64) -> MapEvent<'_> {
        MapEvent {
            // No process has this pid, as when the one that mapped the file has ended.
            pid: u32::MAX,
            start: 0,
            end: 4096,
            offset: 0,
            file: FileId::Inode {
                major: 0,
                minor: 0,
                inode,
            },
            path: path.as_bytes(),
        }
    }

    // Kills a file that is lost once its path is gone, another file taken for it at the same path, and
    // a hold with no limit, which leaves init no descriptor for its drives.
    #[test]
    fn a_held_file_outlives_its_path_and_only_so_many_are_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bench");
        std::fs::write(&path, "code").unwrap();
        let inode = std::fs::metadata(&path).unwrap().ino();
        let path = path.to_str().unwrap().to_owned();
        let mut files = HeldFiles::default();

        assert_eq!(files.hold(&mapped(&path, inode + 1), NOW), None);
        let held = files.hold(&mapped(&path, inode), NOW).unwrap();
        // SAFETY: The descriptor `hold` left open, which nothing else owns.
        let held = unsafe { File::from_raw_fd(held.fd) };
        files.held = MAX_HELD;
        assert_eq!(files.hold(&mapped(&path, inode), NOW), None);

        std::fs::remove_file(&path).unwrap();
        assert_eq!(io::read_to_string(held).unwrap(), "code");
    }

    // Kills an open that waits for a writer that never comes, which stops init for good.
    #[test]
    fn a_pipe_at_a_programs_path_is_not_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pipe").to_str().unwrap().to_owned();
        let status = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(status.unwrap().success());
        let inode = std::fs::metadata(&path).unwrap().ino();

        assert_eq!(HeldFiles::default().hold(&mapped(&path, inode), NOW), None);
    }
}
