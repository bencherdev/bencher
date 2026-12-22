//! ext4 image creation.
//!
//! This module creates ext4 filesystem images from directories.
//! ext4 is used for writable rootfs images because it:
//! - Is the standard Linux filesystem
//! - Supports read/write operations
//! - Is supported by Linux kernel natively
//! - Has good performance

use std::fs::File;
use std::io::Read as _;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use camino::Utf8Path;

use crate::error::RootfsError;

/// Default ext4 image size in MiB.
const DEFAULT_IMAGE_SIZE_MIB: u64 = 1024;

/// Minimum ext4 image size in MiB.
const MIN_IMAGE_SIZE_MIB: u64 = 64;

/// The size in MiB from which `mkfs.ext4` makes fewer inodes for the same size.
const FEWER_INODES_SIZE_MIB: u64 = 512;

/// How often a running `mkfs.ext4` is checked for a stop.
const STOP_POLL: Duration = Duration::from_millis(20);

/// The room in an ext4 image, of which a block of zeros takes none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ext4Capacity {
    pub bytes: u64,
    /// One for each file and directory, by the default ratio of `mkfs.ext4`.
    pub inodes: u64,
}

impl Ext4Capacity {
    /// Of the image that [`create_ext4_with_size`] makes for `size_mib`.
    #[must_use]
    pub fn of_size(size_mib: u64) -> Self {
        let size_mib = size_mib.max(MIN_IMAGE_SIZE_MIB);
        let bytes = size_mib.saturating_mul(1 << 20);
        let bytes_per_inode = if size_mib < FEWER_INODES_SIZE_MIB {
            1 << 12
        } else {
            1 << 14
        };
        Self {
            bytes,
            inodes: bytes.div_ceil(bytes_per_inode),
        }
    }
}

/// Create an ext4 image from a directory.
///
/// This creates an ext4 filesystem image containing the contents of the
/// source directory. The image is writable, allowing the guest to create and
/// modify files during execution.
///
/// # Arguments
///
/// * `source_dir` - The directory to pack into ext4
/// * `output_path` - Path to write the ext4 image
///
/// # Example
///
/// ```ignore
/// use camino::Utf8Path;
/// use bencher_rootfs::create_ext4;
///
/// create_ext4(
///     Utf8Path::new("/path/to/rootfs"),
///     Utf8Path::new("/path/to/rootfs.ext4"),
/// )?;
/// ```
pub fn create_ext4(source_dir: &Utf8Path, output_path: &Utf8Path) -> Result<(), RootfsError> {
    create_ext4_with_size(source_dir, output_path, DEFAULT_IMAGE_SIZE_MIB, &|| false)
}

/// Create an ext4 image with a specific size.
///
/// # Arguments
///
/// * `source_dir` - The directory to pack into ext4
/// * `output_path` - Path to write the ext4 image
/// * `size_mib` - Size of the image in MiB
/// * `should_stop` - Asked while `mkfs.ext4` runs, which is killed once it says so,
///   and an image that is not whole is left to the caller
pub fn create_ext4_with_size(
    source_dir: &Utf8Path,
    output_path: &Utf8Path,
    size_mib: u64,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), RootfsError> {
    let size_mib = size_mib.max(MIN_IMAGE_SIZE_MIB);

    // Step 1: Create a file of the desired size for mkfs.ext4 to format
    create_file(output_path, size_mib)?;

    // Step 2: Format as ext4 and populate with directory contents.
    // mkfs.ext4 -d copies directory contents during creation.
    // -E nodiscard prevents mkfs from issuing DISCARD operations.
    // lazy_itable_init=0 and lazy_journal_init=0 fully initialize metadata
    // at creation time, preventing the guest kernel from deferring writes
    // that could re-sparsify the backing file.
    let mkfs = Command::new("mkfs.ext4")
        .args([
            "-F", // Force, even if the file exists
            "-q", // Quiet mode
            "-m",
            "0", // No reserved blocks
            "-E",
            "nodiscard,lazy_itable_init=0,lazy_journal_init=0",
            "-d",
            source_dir.as_str(), // Populate from directory
            output_path.as_str(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| RootfsError::Ext4(format!("failed to run mkfs.ext4: {e}")))?;
    let (status, stderr) = wait_or_kill(mkfs, should_stop)?;

    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        return Err(RootfsError::Ext4(format!("mkfs.ext4 failed: {stderr}")));
    }

    // Step 3: Pre-allocate all physical blocks.
    // mkfs.ext4 creates a sparse file internally. fallocate converts sparse
    // regions to real blocks, ensuring the host disk space is fully reserved.
    // This prevents multiple concurrent VMs from over-committing host disk
    // space through sparse file growth.
    allocate_file(output_path, size_mib)?;

    Ok(())
}

/// Waits for `child` to exit, and returns what it wrote to its stderr, or kills
/// it once `should_stop` says so. Either way it is gone when this returns.
fn wait_or_kill(
    mut child: Child,
    should_stop: &dyn Fn() -> bool,
) -> Result<(ExitStatus, Vec<u8>), RootfsError> {
    let stderr = child.stderr.take();
    std::thread::scope(|scope| {
        // It holds its stderr open until it exits, so the end of that is seen at
        // once, where a look at the process now and then would be late.
        let (sender, ended) = mpsc::sync_channel(1);
        scope.spawn(move || {
            let mut text = Vec::new();
            let read = stderr.map(|mut stderr| stderr.read_to_end(&mut text));
            drop(sender.send(read.transpose().map(|_len| text)));
        });
        loop {
            if should_stop() {
                child.kill()?;
                child.wait()?;
                return Err(RootfsError::Stopped);
            }
            if let Ok(text) = ended.recv_timeout(STOP_POLL) {
                return Ok((child.wait()?, text?));
            }
        }
    })
}

/// Create a file of the specified size using `set_len`.
///
/// This creates a sparse file for `mkfs.ext4` to format.
fn create_file(path: &Utf8Path, size_mib: u64) -> Result<(), RootfsError> {
    let file = File::create(path)?;
    let size_bytes = size_mib * 1024 * 1024;
    file.set_len(size_bytes)?;
    Ok(())
}

/// Ensure all blocks in a file are physically allocated.
///
/// On Linux, uses `fallocate` to convert sparse regions to real blocks.
/// This reserves the full disk space on the host, preventing concurrent VMs
/// from over-committing through sparse file growth.
/// Must be called *after* `mkfs.ext4` since mkfs internally creates sparse regions.
///
/// On other platforms, this is a no-op (ext4 creation only works on Linux anyway).
#[cfg(target_os = "linux")]
fn allocate_file(path: &Utf8Path, size_mib: u64) -> Result<(), RootfsError> {
    use nix::fcntl::{FallocateFlags, fallocate};

    let file = File::options().write(true).open(path)?;
    let size_bytes = size_mib * 1024 * 1024;
    #[expect(clippy::cast_possible_wrap, reason = "Practical disk sizes fit in i64")]
    let size_i64 = size_bytes as i64;
    fallocate(&file, FallocateFlags::empty(), 0, size_i64)
        .map_err(|e| RootfsError::Ext4(format!("fallocate failed: {e}")))?;
    Ok(())
}

/// No-op on non-Linux (ext4 creation only works on Linux).
#[cfg(not(target_os = "linux"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "Signature must match the Linux variant"
)]
fn allocate_file(_path: &Utf8Path, _size_mib: u64) -> Result<(), RootfsError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Instant;

    #[test]
    fn a_stop_kills_the_process_and_waits_until_it_is_gone() {
        // Kills a build that nothing ends before its `mkfs.ext4` does, and one that returns while the
        // process still reads the tree that its caller then removes.
        let child = Command::new("sleep")
            .arg("60")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id().to_string();
        let started = Instant::now();

        let result = wait_or_kill(child, &|| started.elapsed() > Duration::from_millis(100));

        assert!(matches!(result, Err(RootfsError::Stopped)), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(30));
        let still_there = Command::new("ps").args(["-p", &pid]).output().unwrap();
        assert!(!still_there.status.success(), "{still_there:?}");
    }

    #[test]
    fn a_process_that_ends_gives_its_status_and_its_stderr() {
        // Kills a wait that drops why `mkfs.ext4` failed, or that takes its end for a stop.
        let child = Command::new("sh")
            .args(["-c", "echo why >&2; exit 3"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let (status, stderr) = wait_or_kill(child, &|| false).unwrap();

        assert_eq!((status.code(), stderr.as_slice()), (Some(3), &b"why\n"[..]));
    }

    #[test]
    fn create_file_correct_size() {
        let temp_dir = tempfile::tempdir().unwrap();
        let image_path = Utf8Path::from_path(temp_dir.path())
            .unwrap()
            .join("test.img");

        create_file(&image_path, 64).unwrap();

        let metadata = fs::metadata(&image_path).unwrap();
        assert_eq!(metadata.len(), 64 * 1024 * 1024);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_image_has_as_many_inodes_as_its_capacity_says() {
        // Kills a capacity below what `mkfs.ext4` makes, for an image so small
        // that it gets more inodes for its size too.
        use std::io::{Seek as _, SeekFrom};

        let temp_dir = tempfile::tempdir().unwrap();
        let work_dir = Utf8Path::from_path(temp_dir.path()).unwrap();
        let source_dir = work_dir.join("source");
        fs::create_dir(&source_dir).unwrap();
        for size_mib in [1, 64, 511, 512, 1024] {
            let image_path = work_dir.join("test.ext4");
            create_ext4_with_size(&source_dir, &image_path, size_mib, &|| false).unwrap();

            // The first field of the superblock, which starts at 1 KiB.
            let mut image = File::open(&image_path).unwrap();
            image.seek(SeekFrom::Start(1024)).unwrap();
            let mut count = [0; 4];
            image.read_exact(&mut count).unwrap();
            #[expect(clippy::little_endian_bytes, reason = "the byte order of ext4")]
            let made = u64::from(u32::from_le_bytes(count));

            let Ext4Capacity { bytes, inodes } = Ext4Capacity::of_size(size_mib);
            assert_eq!(bytes, image.metadata().unwrap().len(), "{size_mib} MiB");
            // Rounded to whole blocks of inodes in each group.
            assert!(
                made.abs_diff(inodes) <= inodes.div_ceil(100),
                "{size_mib} MiB: {made} made, {inodes} expected"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn allocate_file_not_sparse() {
        use std::os::unix::fs::MetadataExt as _;

        let temp_dir = tempfile::tempdir().unwrap();
        let image_path = Utf8Path::from_path(temp_dir.path())
            .unwrap()
            .join("test.img");

        // Create first, then allocate (mirrors real usage)
        create_file(&image_path, 64).unwrap();
        allocate_file(&image_path, 64).unwrap();

        let metadata = fs::metadata(&image_path).unwrap();
        // fallocate pre-allocates physical blocks, so blocks should be > 0
        assert!(
            metadata.blocks() > 0,
            "Expected physical blocks to be allocated, got 0"
        );
        // Verify substantial allocation (64 MiB = 0x0002_0000 512-byte blocks)
        assert!(
            metadata.blocks() >= 0x0002_0000,
            "Expected at least 0x0002_0000 blocks for 64 MiB, got {}",
            metadata.blocks()
        );
    }

    /// Verify the full ext4 creation pipeline produces a non-sparse image.
    ///
    /// This is the key security test: after `create_file` + mkfs.ext4 + fallocate,
    /// the resulting image must have all physical blocks allocated. If the image
    /// were sparse, guest writes of non-zero data would grow the host file's
    /// physical allocation, allowing concurrent VMs to over-commit host disk space.
    #[cfg(target_os = "linux")]
    #[test]
    fn create_ext4_not_sparse() {
        use std::os::unix::fs::MetadataExt as _;

        let temp_dir = tempfile::tempdir().unwrap();
        let work_dir = Utf8Path::from_path(temp_dir.path()).unwrap();
        let source_dir = work_dir.join("source");
        let image_path = work_dir.join("test.ext4");

        // Create a source directory with a small file
        fs::create_dir_all(&source_dir).unwrap();
        fs::write(source_dir.join("hello.txt"), "hello world").unwrap();

        // Run the full pipeline: create_file -> mkfs.ext4 -> fallocate
        create_ext4_with_size(&source_dir, &image_path, 64, &|| false).unwrap();

        let metadata = fs::metadata(&image_path).unwrap();
        assert_eq!(
            metadata.len(),
            64 * 1024 * 1024,
            "Logical size should be 64 MiB"
        );
        // 64 MiB = 0x0002_0000 512-byte blocks
        assert!(
            metadata.blocks() >= 0x0002_0000,
            "ext4 image is sparse: expected at least 0x0002_0000 blocks (64 MiB), got {}. \
             Sparse images allow guest writes to over-commit host disk space.",
            metadata.blocks()
        );
    }
}
