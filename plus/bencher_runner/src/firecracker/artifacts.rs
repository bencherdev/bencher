//! The drive a guest copies a job's declared artifacts to, made before the VMM
//! starts and read only once every jailed process is gone.

use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::Arc;

use bencher_output_protocol::artifacts;
use camino::{Utf8Path, Utf8PathBuf};

use crate::artifact::{ArtifactFile, FileRegion};
use crate::firecracker::error::FirecrackerError;
use crate::jail::JailUser;
use crate::jail::chroot::chown_to_jail;

/// Held open read-only from before any guest code ran.
///
/// So the host reads the file it made whatever the jail later does to its
/// name, and keeps reading it once the jail is torn down, until the uploads are
/// done.
#[derive(Debug)]
pub struct ArtifactsDrive {
    file: Arc<File>,
    paths: Vec<Utf8PathBuf>,
}

impl ArtifactsDrive {
    /// A sparse file with room for as many bytes as the guest's disk holds,
    /// since every artifact is a file of that disk, given to the jail user like
    /// the rootfs.
    pub fn create(
        path: &Utf8Path,
        jail_user: JailUser,
        disk: u64,
        paths: Vec<Utf8PathBuf>,
    ) -> Result<Self, FirecrackerError> {
        let size =
            artifacts::drive_size(disk).ok_or(FirecrackerError::ArtifactsDriveTooLarge { disk })?;
        Ok(Self {
            file: Arc::new(create_drive(path, jail_user, size)?),
            paths,
        })
    }

    /// Each declared artifact, in the declared order, from a jail the results
    /// drive's read emptied. A drive the guest left no entries on, or whose
    /// entries are malformed, names every artifact as failed, and fails no run.
    pub fn read(self) -> Vec<ArtifactFile> {
        let Self { file, paths } = self;
        let max = u32::try_from(paths.len()).unwrap_or(u32::MAX);
        let mut entries = match artifacts::read(&file, max) {
            Ok(Some(entries)) => entries,
            Ok(None) => return all_missing(paths, "The guest copied no artifacts to their drive"),
            Err(e) => {
                return all_missing(paths, &format!("Failed to read the artifacts drive: {e}"));
            },
        };
        paths
            .into_iter()
            .map(|path| {
                let contents = match entries.iter().position(|entry| entry.path == path) {
                    Some(index) => match entries.swap_remove(index).contents {
                        Ok(region) => Ok(FileRegion::new(
                            Arc::clone(&file),
                            region.offset,
                            region.len,
                        )),
                        Err(reason) => Err(reason),
                    },
                    None => Err("The guest left no copy of the file".to_owned()),
                };
                ArtifactFile { path, contents }
            })
            .collect()
    }
}

/// A sparse file of `size` bytes given to the jail user, held open read-only.
pub(super) fn create_drive(
    path: &Utf8Path,
    jail_user: JailUser,
    size: u64,
) -> Result<File, FirecrackerError> {
    let failed = |source| FirecrackerError::CreateArtifactsDrive {
        path: path.to_owned(),
        source,
    };
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(failed)?
        .set_len(size)
        .map_err(failed)?;
    chown_to_jail(path, jail_user).map_err(FirecrackerError::Chown)?;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(failed)
}

fn all_missing(paths: Vec<Utf8PathBuf>, reason: &str) -> Vec<ArtifactFile> {
    paths
        .into_iter()
        .map(|path| ArtifactFile {
            path,
            contents: Err(reason.to_owned()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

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

    #[test]
    fn each_declared_artifact_reads_from_the_drive_in_the_declared_order() {
        // Kills a file matched to the wrong entry, an entry left out, and a
        // drive with no header that fails the run rather than its artifacts.
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8PathBuf::try_from(dir.path().to_path_buf()).unwrap();
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        std::fs::write(&a, b"aaa").unwrap();
        std::fs::write(&b, b"bb").unwrap();
        let drive_path = dir.join("artifacts.img");
        let declared = vec![b.clone(), dir.join("never.bin"), a.clone()];
        let drive =
            ArtifactsDrive::create(&drive_path, jail_user(), 1 << 20, declared.clone()).unwrap();
        let mut guest = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&drive_path)
            .unwrap();
        artifacts::write(&mut guest, &[a, b]).unwrap();

        let files = drive.read();

        let paths: Vec<&Utf8PathBuf> = files.iter().map(|file| &file.path).collect();
        assert_eq!(paths, declared.iter().collect::<Vec<_>>());
        let read = |file: &ArtifactFile| {
            let region = file.contents.as_ref().unwrap();
            let mut bytes = Vec::new();
            region
                .reader(0, region.len())
                .read_to_end(&mut bytes)
                .unwrap();
            bytes
        };
        assert_eq!(read(&files[0]), b"bb");
        files[1].contents.as_ref().unwrap_err();
        assert_eq!(read(&files[2]), b"aaa");

        let empty = ArtifactsDrive::create(
            &dir.join("empty.img"),
            jail_user(),
            1 << 20,
            vec![dir.join("a.bin")],
        )
        .unwrap();
        empty.read()[0].contents.as_ref().unwrap_err();
    }
}
