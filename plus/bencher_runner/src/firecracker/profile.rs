//! The 2 drives of a profile VM: 1 that the guest leaves its profile on, which is the drive that
//! another VM's artifacts use, and a read-only one with the helper that names the profile's
//! addresses. No other VM has them.

use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::Arc;

use bencher_output_protocol::artifacts::Region;
use bencher_output_protocol::profile;
use camino::Utf8Path;

use crate::artifact::FileRegion;
use crate::error::RunnerError;
use crate::firecracker::artifacts::create_drive;
use crate::firecracker::error::FirecrackerError;
use crate::jail::chroot::grant_jail_read;
use crate::jail::{JailPaths, JailUser};
use crate::profile::{GuestProfile, NoProfile};

/// Held open read-only from before any guest code ran, like the artifacts drive.
#[derive(Debug, Clone)]
pub struct ProfileDrives {
    file: Arc<File>,
}

impl ProfileDrives {
    pub fn create(
        jail: &JailPaths,
        jail_user: JailUser,
        helper: &[u8],
    ) -> Result<Self, FirecrackerError> {
        write_helper(jail.profiler().host().as_path(), helper)?;
        let size = profile::drive_size().ok_or(FirecrackerError::ArtifactsDriveTooLarge {
            disk: profile::MAX_LENGTH,
        })?;
        let file = create_drive(jail.artifacts().host().as_path(), jail_user, size)?;
        Ok(Self {
            file: Arc::new(file),
        })
    }

    /// The newest profile the guest left, or why it left none, once its VM has `ended` with the exit
    /// code of its command. A VM that ran out of time may still have left one.
    ///
    /// The bytes are the guest's, and nothing here looks inside them.
    pub fn read(self, ended: Result<i32, RunnerError>) -> Result<GuestProfile, NoProfile> {
        let ended = ended.map_err(NoProfile::from);
        if let Err(canceled @ NoProfile::Canceled) = ended {
            return Err(canceled);
        }
        match profile::read(&self.file)? {
            Some(Ok(Region { offset, len })) => Ok(GuestProfile {
                pprof: FileRegion::new(self.file, offset, len),
                exit_code: ended,
            }),
            Some(Err(reason)) => Err(NoProfile::Guest(reason)),
            None => Err(ended.err().unwrap_or(NoProfile::Nothing)),
        }
    }
}

/// The helper's drive, which the jail can only read.
fn write_helper(path: &Utf8Path, helper: &[u8]) -> Result<(), FirecrackerError> {
    let failed = |source| FirecrackerError::CreateProfilerDrive {
        path: path.to_owned(),
        source,
    };
    let mut drive = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(failed)?;
    profile::write_program(&mut drive, helper).map_err(failed)?;
    grant_jail_read(path).map_err(FirecrackerError::Chown)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    use camino::Utf8PathBuf;

    use super::*;

    fn jail() -> (tempfile::TempDir, JailPaths) {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::try_from(dir.path().to_path_buf()).unwrap();
        (dir, JailPaths::new(&root))
    }

    /// The jail user, or the test's own user where it cannot give a file away.
    fn jail_user() -> JailUser {
        let uid = crate::jail::current_euid();
        if uid == 0 {
            JailUser::default()
        } else {
            #[expect(unsafe_code, reason = "getegid has no std wrapper")]
            // SAFETY: `getegid` takes nothing and cannot fail.
            let gid = unsafe { libc::getegid() };
            JailUser::new(uid, gid).unwrap()
        }
    }

    fn drives(jail: &JailPaths) -> (ProfileDrives, profile::Writer) {
        let drives = ProfileDrives::create(jail, jail_user(), b"helper").unwrap();
        let guest = OpenOptions::new()
            .read(true)
            .write(true)
            .open(jail.artifacts().host().as_path())
            .unwrap();
        (drives, profile::Writer::new(guest))
    }

    fn timed_out() -> Result<i32, RunnerError> {
        Err(FirecrackerError::Timeout("late".to_owned()).into())
    }

    // Kills a profile that is lost because its VM ran out of time after it was written, 1 that a
    // canceled run still hands over, and a command that failed as it was profiled in silence.
    #[test]
    fn a_profile_on_the_drive_counts_however_its_vm_ended() {
        for (ended, exit_code) in [
            (Ok(0), Some("Ok(0)")),
            (Ok(3), Some("Ok(3)")),
            (timed_out(), Some("Err(OutOfTime)")),
            (
                Err(FirecrackerError::NoResults.into()),
                Some("Err(Vm(Firecracker(NoResults)))"),
            ),
            (Err(FirecrackerError::Cancelled.into()), None),
        ] {
            let (_dir, jail) = jail();
            let (drives, mut guest) = drives(&jail);
            guest.add(Ok(b"a profile")).unwrap();
            let case = format!("{ended:?}");

            let read = drives.read(ended);

            if let Some(expected) = exit_code {
                let GuestProfile { pprof, exit_code } = read.unwrap();
                assert_eq!(format!("{exit_code:?}"), expected);
                let mut bytes = Vec::new();
                pprof
                    .reader(0, pprof.len())
                    .read_to_end(&mut bytes)
                    .unwrap();
                assert_eq!(bytes, b"a profile", "{case}");
            } else {
                assert!(matches!(read, Err(NoProfile::Canceled)), "{case}");
            }
        }
    }

    // Kills a missing profile with no reason, one that blames the command for a timeout before its VM
    // booted, and a guest's own reason hidden behind how its VM ended.
    #[test]
    fn a_vm_that_leaves_no_profile_says_why() {
        let read = |reason: Option<&str>, ended| {
            let (_dir, jail) = jail();
            let (drives, mut guest) = drives(&jail);
            if let Some(reason) = reason {
                guest.add(Err(reason)).unwrap();
            }
            drives.read(ended).unwrap_err()
        };

        assert!(matches!(read(None, Ok(0)), NoProfile::Nothing));
        assert!(matches!(read(None, timed_out()), NoProfile::OutOfTime));
        assert!(matches!(
            read(None, Err(FirecrackerError::NoResults.into())),
            NoProfile::Vm(_)
        ));
        let over = crate::JobDeadline::start(std::time::Duration::ZERO);
        let cutoff = crate::cutoff::Cutoff::sandboxed(None, over);
        assert_eq!(
            read(None, Err(cutoff.error("the disk was built").unwrap())).to_string(),
            "the timeout ran out before the disk was built (timeout 0ns)"
        );
        let reason = read(Some("no clock"), timed_out());
        assert!(matches!(&reason, NoProfile::Guest(reason) if reason == "no clock"));
    }

    // Kills a helper that the jailed VMM, and so the guest, could change.
    #[test]
    fn the_helpers_drive_is_the_runners_and_only_readable_in_the_jail() {
        let (_dir, jail) = jail();
        drop(drives(&jail));

        let path = jail.profiler().host().as_path();
        let metadata = std::fs::metadata(path).unwrap();

        assert_eq!(metadata.uid(), crate::jail::current_euid());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o644);
        let mut drive = File::open(path).unwrap();
        assert_eq!(profile::read_program(&mut drive).unwrap(), b"helper");
    }
}
