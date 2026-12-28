//! OCI layer extraction.

use std::cell::Cell;
use std::collections::HashSet;
use std::error::Error as _;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufReader, ErrorKind, Read};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use camino::Utf8Path;
use flate2::read::GzDecoder;
use tar::{Archive, EntryType};

use crate::error::OciError;
use crate::limits::Meter;
use crate::rootfs::Rootfs;

/// Starts the name of a file that hides, in this layer, the rest of its name.
const WHITEOUT: &[u8] = b".wh.";

/// Hides, in this layer, everything its directory held.
const OPAQUE_WHITEOUT: &str = ".wh..wh..opq";

/// Layer compression type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerCompression {
    /// Uncompressed tar.
    None,

    /// Gzip compressed.
    Gzip,

    /// Zstd compressed.
    Zstd,
}

/// Extract a layer into an image's tree.
///
/// # Arguments
///
/// * `layer_path` - Path to the layer blob
/// * `rootfs` - The tree to extract into
/// * `compression` - Compression type
/// * `meter` - What the layers of the image have taken so far
/// * `should_stop` - Asked throughout, and once it says so, the extraction fails
pub fn extract_layer(
    layer_path: &Utf8Path,
    rootfs: &Rootfs,
    compression: LayerCompression,
    meter: &Meter,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), OciError> {
    let reader = BufReader::new(StoppableReader {
        reader: File::open(layer_path)?,
        should_stop,
    });

    match compression {
        LayerCompression::None => {
            extract_tar(reader, rootfs, meter, should_stop)?;
        },
        LayerCompression::Gzip => {
            let decoder = GzDecoder::new(reader);
            extract_tar(decoder, rootfs, meter, should_stop)?;
        },
        LayerCompression::Zstd => {
            let decoder = zstd::Decoder::new(reader)?;
            extract_tar(decoder, rootfs, meter, should_stop)?;
        },
    }

    Ok(())
}

/// A hard link, with both paths as the archive has them, since another entry can
/// change where either leads.
struct HardLink {
    /// Path to create the link at.
    path: PathBuf,
    /// Path the link should point to.
    target: PathBuf,
}

impl HardLink {
    fn create(&self, rootfs: &Rootfs, meter: &Meter) -> Result<(), OciError> {
        let target = rootfs.entry(&self.target)?;
        fs::hard_link(target, rootfs.new_entry(&self.path, meter)?).map_err(|e| self.failed(&e))
    }

    /// Frees the name of a link that is created later.
    fn free_name(&self, rootfs: &Rootfs, meter: &Meter) -> Result<(), OciError> {
        if rootfs.new_entry(&self.path, meter)?.is_dir() {
            return Err(self.failed(&ErrorKind::AlreadyExists.into()));
        }
        Ok(())
    }

    /// The bytes that this takes in memory.
    fn held(&self) -> u64 {
        let Self { path, target } = self;
        (size_of::<Self>() + path.as_os_str().len() + target.as_os_str().len()) as u64
    }

    fn failed(&self, error: &std::io::Error) -> OciError {
        let Self { path, target } = self;
        OciError::LayerExtraction(format!(
            "Failed to create hard link from {} to {}: {error}",
            target.display(),
            path.display()
        ))
    }
}

/// Fails the first read once `should_stop` says so.
///
/// It wraps both the blob of a layer and its unpacked bytes: a few bytes of the
/// blob can hold a large file, and a decoder can take in many that hold nothing.
struct StoppableReader<'a, R> {
    reader: R,
    should_stop: &'a dyn Fn() -> bool,
}

impl<R: Read> Read for StoppableReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        refuse_stopped(self.should_stop).map_err(std::io::Error::other)?;
        self.reader.read(buf)
    }
}

/// How long the headers of 1 file may be in all, since `tar` holds them in memory
/// and goes over them several times with no read in between. Go's `archive/tar`,
/// and so Docker, refuses one over 1 MiB, of which a file has 3 at most: its pax
/// header, its long name, and its long link name.
const MAX_HEADERS: u64 = 4 << 20;

/// Fails a read past `end`, so that no more of an archive is read than is asked
/// for by then.
struct BoundedReader<'a, R> {
    reader: R,
    /// How much of the archive has been read.
    position: &'a Cell<u64>,
    end: &'a Cell<u64>,
}

impl<R: Read> Read for BoundedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.end.get().saturating_sub(self.position.get());
        if left == 0 {
            return Err(std::io::Error::other(OciError::HeadersTooLong(MAX_HEADERS)));
        }
        let len = self.reader.by_ref().take(left).read(buf)?;
        self.position.set(self.position.get() + len as u64);
        Ok(len)
    }
}

/// Extract a tar archive into an image's tree.
///
/// Its entries take effect in their order, so the last one of a name is the one
/// in the tree. Only a hard link to what the archive has not had yet waits for
/// its end, since the target might appear later, also when a lower layer has one
/// of that name.
fn extract_tar<R: Read>(
    reader: R,
    rootfs: &Rootfs,
    meter: &Meter,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), OciError> {
    let position = Cell::new(0);
    let end = Cell::new(0);
    let mut archive = Archive::new(BoundedReader {
        reader: meter.uncompressed(StoppableReader {
            reader,
            should_stop,
        }),
        position: &position,
        end: &end,
    });

    // Set options for extraction
    archive.set_preserve_permissions(true);
    archive.set_unpack_xattrs(true);

    // The inodes of what this archive has put in the tree
    let mut extracted = HashSet::new();
    let mut waiting: Vec<HardLink> = Vec::new();
    // What `waiting` holds in memory
    let mut waiting_bytes = 0u64;

    let mut entries = archive.entries()?;
    // Where the data of the last file ends, which is skipped if nothing read it.
    let mut data_end = 0;
    loop {
        end.set(position.get().max(data_end).saturating_add(MAX_HEADERS));
        let Some(entry) = entries.next() else {
            break;
        };
        let mut entry = entry.map_err(|e| e.downcast().unwrap_or_else(OciError::Io))?;
        end.set(u64::MAX);
        meter.count_entry()?;
        let entry_type = entry.header().entry_type();
        // The size of a sparse file counts its holes, and `unpack` reads all its data.
        if entry_type != EntryType::GNUSparse {
            data_end = position.get().saturating_add(entry.size());
        }

        let path = entry.path()?.into_owned();

        // It describes the archive, so what has its name in the tree stays.
        if entry_type.is_pax_global_extensions() {
            continue;
        }

        // Handle whiteout files (deletions)
        if let Some(hidden) = path
            .file_name()
            .and_then(|name| name.as_bytes().strip_prefix(WHITEOUT))
        {
            handle_whiteout(rootfs, &path, OsStr::from_bytes(hidden), should_stop)?;
            continue;
        }

        if entry_type.is_hard_link() {
            if let Ok(Some(target)) = entry.link_name() {
                let target = target.into_owned();
                let link = HardLink { path, target };
                if inode(rootfs, &link.target).is_some_and(|target| extracted.contains(&target)) {
                    link.create(rootfs, meter)?;
                } else {
                    link.free_name(rootfs, meter)?;
                    waiting_bytes = waiting_bytes.saturating_add(link.held());
                    meter.check_waiting(waiting_bytes)?;
                    waiting.push(link);
                }
            }
            continue;
        }

        // Extract regular files, directories, symlinks, etc.
        entry.unpack(rootfs.new_entry(&path, meter)?).map_err(|e| {
            OciError::LayerExtraction(format!(
                "Failed to extract {}: {}",
                path.display(),
                with_causes(&e)
            ))
        })?;
        extracted.extend(inode(rootfs, &path));
    }

    // The name of each was free, so what has it by now came after the link.
    let mut missing = Vec::new();
    for link in waiting {
        refuse_stopped(should_stop)?;
        if inode(rootfs, &link.path).is_none() {
            missing.push(link);
        }
    }
    for link in missing {
        refuse_stopped(should_stop)?;
        link.create(rootfs, meter)?;
    }

    Ok(())
}

/// The text of `error` and of its causes, such as a full disk, which the `tar`
/// crate leaves out of its own.
fn with_causes(error: &std::io::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    text
}

/// The inode of the entry `path`, itself not followed, if it is there.
fn inode(rootfs: &Rootfs, path: &Path) -> Option<u64> {
    let metadata = rootfs.entry(path).ok()?.symlink_metadata().ok()?;
    Some(metadata.ino())
}

/// Handle OCI whiteout files.
///
/// Whiteout files indicate that a file should be deleted in this layer.
/// Format: `.wh.<filename>` - delete that file
/// Special: `.wh..wh..opq` - delete all files in the directory (opaque)
///
/// A whiteout of what is not there has nothing to delete.
fn handle_whiteout(
    rootfs: &Rootfs,
    path: &Path,
    hidden: &OsStr,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), OciError> {
    let deleted = if path.ends_with(OPAQUE_WHITEOUT) {
        delete_contents(rootfs, path, should_stop)
    } else {
        delete_hidden(rootfs, path, hidden, should_stop)
    };
    match deleted {
        Err(OciError::Io(e))
            if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
        {
            Ok(())
        },
        deleted => deleted,
    }
}

/// Deletes everything in the directory of `path`, but keeps the directory.
fn delete_contents(
    rootfs: &Rootfs,
    path: &Path,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), OciError> {
    if let Some(dir) = rootfs.entry(path)?.parent() {
        for entry in fs::read_dir(dir)? {
            delete(&entry?.path(), should_stop)?;
        }
    }
    Ok(())
}

fn delete_hidden(
    rootfs: &Rootfs,
    path: &Path,
    hidden: &OsStr,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), OciError> {
    // Joined to its directory, such a name is the directory itself.
    if hidden.is_empty() || hidden == "." {
        return Err(OciError::LayerExtraction(format!(
            "Whiteout of no name: {}",
            path.display()
        )));
    }
    delete(&rootfs.entry(&path.with_file_name(hidden))?, should_stop)
}

/// Deletes `path` and all it holds, of a link only the link, and asks for a stop
/// before each entry, which [`fs::remove_dir_all`] cannot.
fn delete(path: &Path, should_stop: &dyn Fn() -> bool) -> Result<(), OciError> {
    refuse_stopped(should_stop)?;
    if path.symlink_metadata()?.is_dir() {
        for entry in fs::read_dir(path)? {
            delete(&entry?.path(), should_stop)?;
        }
        fs::remove_dir(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(crate) fn refuse_stopped(should_stop: &dyn Fn() -> bool) -> Result<(), OciError> {
    if should_stop() {
        Err(OciError::Stopped)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use crate::rootfs::tests::Host;
    use hegel::{TestCase, generators as gs};

    /// For an image with no limit on its layers.
    fn extract_tar<R: Read>(
        reader: R,
        rootfs: &Rootfs,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<(), OciError> {
        super::extract_tar(reader, rootfs, &Meter::unlimited(), should_stop)
    }

    #[test]
    fn layer_compression_enum() {
        assert_ne!(LayerCompression::None, LayerCompression::Gzip);
        assert_ne!(LayerCompression::Gzip, LayerCompression::Zstd);
    }

    #[test]
    fn extract_zstd_layer() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let layer_path = temp_dir.path().join("layer.tar.zst");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        let content = b"hello";
        let mut builder = Builder::new(Vec::new());
        let mut header = Header::new_gnu();
        header.set_entry_type(EntryType::Regular);
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "hello.txt", &content[..])
            .unwrap();
        let tar_bytes = builder.into_inner().unwrap();
        let layer_bytes = zstd::stream::encode_all(&tar_bytes[..], 0).unwrap();
        fs::write(&layer_path, layer_bytes).unwrap();

        let layer = Utf8Path::from_path(&layer_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        let meter = Meter::unlimited();
        extract_layer(layer, target, LayerCompression::Zstd, &meter, &|| false).unwrap();
        assert_eq!(fs::read(extract_dir.join("hello.txt")).unwrap(), content);
    }

    #[test]
    fn root_dot_entry_allowed() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        // Docker `docker save` produces tars whose first entry is `./`
        {
            let tar_file = File::create(&tar_path).unwrap();
            let mut builder = Builder::new(tar_file);

            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_data(&mut header, "./", std::io::empty())
                .unwrap();

            let content = b"hello";
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "./hello.txt", &content[..])
                .unwrap();

            builder.finish().unwrap();
        }

        let reader = File::open(&tar_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        // Should not fail with "Resolved parent escapes target directory: ./"
        extract_tar(reader, target, &|| false).unwrap();
        assert!(extract_dir.join("hello.txt").exists());
    }

    #[test]
    fn directory_permissions_preserved() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        // Create a tar with a directory at mode 0o750
        {
            let tar_file = File::create(&tar_path).unwrap();
            let mut builder = Builder::new(tar_file);

            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Directory);
            header.set_mode(0o750);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_data(&mut header, "mydir/", std::io::empty())
                .unwrap();

            builder.finish().unwrap();
        }

        // Extract
        let reader = File::open(&tar_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify permissions
        let meta = fs::metadata(extract_dir.join("mydir")).unwrap();
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode, 0o750, "Directory mode should be 0o750, got {mode:#o}");
    }

    #[test]
    fn file_permissions_preserved() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        // Create a tar with a file at mode 0o755 (executable)
        let content = b"#!/bin/sh\necho hello";
        {
            let tar_file = File::create(&tar_path).unwrap();
            let mut builder = Builder::new(tar_file);

            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_mode(0o755);
            header.set_size(content.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, "test.sh", &content[..])
                .unwrap();

            builder.finish().unwrap();
        }

        // Extract
        let reader = File::open(&tar_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify executable bit is set
        let meta = fs::metadata(extract_dir.join("test.sh")).unwrap();
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "File mode should be 0o755, got {mode:#o}");
    }

    #[test]
    fn nested_directory_permissions() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        // Create a tar with nested dirs at different modes
        {
            let tar_file = File::create(&tar_path).unwrap();
            let mut builder = Builder::new(tar_file);

            // Parent directory at 0o755
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_data(&mut header, "parent/", std::io::empty())
                .unwrap();

            // Child directory at 0o700
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Directory);
            header.set_mode(0o700);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_data(&mut header, "parent/child/", std::io::empty())
                .unwrap();

            builder.finish().unwrap();
        }

        // Extract
        let reader = File::open(&tar_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify both directory permissions
        let parent_mode = fs::metadata(extract_dir.join("parent"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let child_mode = fs::metadata(extract_dir.join("parent/child"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;

        assert_eq!(
            parent_mode, 0o755,
            "Parent mode should be 0o755, got {parent_mode:#o}"
        );
        assert_eq!(
            child_mode, 0o700,
            "Child mode should be 0o700, got {child_mode:#o}"
        );
    }

    // --- Symlink tests (Fix 2) ---

    #[test]
    fn symlink_target_is_a_path_of_the_image() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        let outside = temp_dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();

        // Layer 1: create a symlink "evil" to a directory outside of the root
        let tar1_path = temp_dir.path().join("layer1.tar");
        {
            let tar_file = File::create(&tar1_path).unwrap();
            let mut builder = Builder::new(tar_file);

            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            header.set_cksum();
            builder.append_link(&mut header, "evil", &outside).unwrap();

            builder.finish().unwrap();
        }

        // Extract layer 1
        let reader1 = File::open(&tar1_path).unwrap();
        extract_tar(reader1, target, &|| false).unwrap();

        // Verify the symlink was created
        assert!(
            extract_dir
                .join("evil")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // Layer 2: try to create a file "evil/escape.txt"
        let tar2_path = temp_dir.path().join("layer2.tar");
        {
            let tar_file = File::create(&tar2_path).unwrap();
            let mut builder = Builder::new(tar_file);

            let content = b"escaped!";
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "evil/escape.txt", &content[..])
                .unwrap();

            builder.finish().unwrap();
        }

        // Extract layer 2: the link's target is a path of the image, not the host
        let reader2 = File::open(&tar2_path).unwrap();
        extract_tar(reader2, target, &|| false).unwrap();
        let inside = extract_dir.join(outside.strip_prefix("/").unwrap());
        assert!(inside.join("escape.txt").is_file());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn symlink_within_rootfs_allowed() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        {
            let tar_file = File::create(&tar_path).unwrap();
            let mut builder = Builder::new(tar_file);

            // Create usr/lib/ directory
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_data(&mut header, "usr/lib/", std::io::empty())
                .unwrap();

            // Create symlink lib -> usr/lib (relative, stays inside)
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            header.set_cksum();
            builder.append_link(&mut header, "lib", "usr/lib").unwrap();

            // Create a file lib/foo.so
            let content = b"shared object";
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "lib/foo.so", &content[..])
                .unwrap();

            builder.finish().unwrap();
        }

        let reader = File::open(&tar_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify the symlink resolves correctly
        assert!(
            extract_dir
                .join("lib")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(extract_dir.join("usr/lib/foo.so").exists());
    }

    #[test]
    fn absolute_symlink_within_rootfs() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        {
            let tar_file = File::create(&tar_path).unwrap();
            let mut builder = Builder::new(tar_file);

            // Create usr/bin/ directory
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_data(&mut header, "usr/bin/", std::io::empty())
                .unwrap();

            // Create symlink bin -> /usr/bin (absolute target, standard in containers)
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            header.set_cksum();
            builder.append_link(&mut header, "bin", "/usr/bin").unwrap();

            builder.finish().unwrap();
        }

        let reader = File::open(&tar_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify the symlink was created
        assert!(
            extract_dir
                .join("bin")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    // --- Whiteout tests (Fix 15) ---

    #[test]
    fn opaque_whiteout() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();

        // Layer 1: create some files in a directory
        let tar1_path = temp_dir.path().join("layer1.tar");
        {
            let tar_file = File::create(&tar1_path).unwrap();
            let mut builder = Builder::new(tar_file);

            // Create mydir/
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_data(&mut header, "mydir/", std::io::empty())
                .unwrap();

            // Create mydir/file1.txt
            let content = b"file1";
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "mydir/file1.txt", &content[..])
                .unwrap();

            // Create mydir/file2.txt
            let content = b"file2";
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "mydir/file2.txt", &content[..])
                .unwrap();

            builder.finish().unwrap();
        }

        let reader1 = File::open(&tar1_path).unwrap();
        extract_tar(reader1, target, &|| false).unwrap();
        assert!(extract_dir.join("mydir/file1.txt").exists());
        assert!(extract_dir.join("mydir/file2.txt").exists());

        // Layer 2: opaque whiteout clears the directory
        let tar2_path = temp_dir.path().join("layer2.tar");
        {
            let tar_file = File::create(&tar2_path).unwrap();
            let mut builder = Builder::new(tar_file);

            // Opaque whiteout marker
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(0);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "mydir/.wh..wh..opq", std::io::empty())
                .unwrap();

            builder.finish().unwrap();
        }

        let reader2 = File::open(&tar2_path).unwrap();
        extract_tar(reader2, target, &|| false).unwrap();

        // Directory should still exist but be empty
        assert!(extract_dir.join("mydir").exists());
        assert!(!extract_dir.join("mydir/file1.txt").exists());
        assert!(!extract_dir.join("mydir/file2.txt").exists());
    }

    #[test]
    fn regular_whiteout() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();

        // Layer 1: create a file
        let tar1_path = temp_dir.path().join("layer1.tar");
        {
            let tar_file = File::create(&tar1_path).unwrap();
            let mut builder = Builder::new(tar_file);

            let content = b"to be deleted";
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "removeme.txt", &content[..])
                .unwrap();

            builder.finish().unwrap();
        }

        let reader1 = File::open(&tar1_path).unwrap();
        extract_tar(reader1, target, &|| false).unwrap();
        assert!(extract_dir.join("removeme.txt").exists());

        // Layer 2: whiteout to delete the file
        let tar2_path = temp_dir.path().join("layer2.tar");
        {
            let tar_file = File::create(&tar2_path).unwrap();
            let mut builder = Builder::new(tar_file);

            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(0);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, ".wh.removeme.txt", std::io::empty())
                .unwrap();

            builder.finish().unwrap();
        }

        let reader2 = File::open(&tar2_path).unwrap();
        extract_tar(reader2, target, &|| false).unwrap();
        assert!(!extract_dir.join("removeme.txt").exists());
    }

    #[test]
    fn whiteout_nonexistent_file() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        {
            let tar_file = File::create(&tar_path).unwrap();
            let mut builder = Builder::new(tar_file);

            // Whiteout for a file that doesn't exist — should not error
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(0);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, ".wh.nonexistent.txt", std::io::empty())
                .unwrap();

            builder.finish().unwrap();
        }

        let reader = File::open(&tar_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();
        // Should complete without error
    }

    // --- Hardlink tests (Fix 16) ---

    #[test]
    fn hardlink_target_after_link() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        let content = b"hardlink target content";

        {
            let tar_file = File::create(&tar_path).unwrap();
            let mut builder = Builder::new(tar_file);

            // Add hardlink entry BEFORE its target (reversed order)
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Link);
            header.set_size(0);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_link(&mut header, "link.txt", "target.txt")
                .unwrap();

            // Add the actual target file
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "target.txt", &content[..])
                .unwrap();

            builder.finish().unwrap();
        }

        let reader = File::open(&tar_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Both files should exist with the same content
        assert!(extract_dir.join("target.txt").exists());
        assert!(extract_dir.join("link.txt").exists());
        assert_eq!(fs::read(extract_dir.join("link.txt")).unwrap(), content);
    }

    #[test]
    fn hardlink_same_inode() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        fs::create_dir_all(&extract_dir).unwrap();

        let content = b"shared content";

        {
            let tar_file = File::create(&tar_path).unwrap();
            let mut builder = Builder::new(tar_file);

            // Add the target file first
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "original.txt", &content[..])
                .unwrap();

            // Add hardlink
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Link);
            header.set_size(0);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_link(&mut header, "hardlink.txt", "original.txt")
                .unwrap();

            builder.finish().unwrap();
        }

        let reader = File::open(&tar_path).unwrap();
        let target = &Rootfs::open(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify they share the same inode
        let original_meta = fs::metadata(extract_dir.join("original.txt")).unwrap();
        let link_meta = fs::metadata(extract_dir.join("hardlink.txt")).unwrap();
        assert_eq!(
            original_meta.ino(),
            link_meta.ino(),
            "Hardlinked files should share the same inode"
        );
    }

    // --- Containment tests ---

    /// One member of a layer's archive.
    #[derive(Debug, Clone)]
    struct Member {
        kind: EntryType,
        name: String,
        /// `OUTSIDE` in it stands for the path of the directory beside the root.
        link: String,
        mode: u32,
        /// Whether its header is a ustar one, since the `tar` crate reads a
        /// name with a trailing slash as a directory's only in an older one.
        ustar: bool,
    }

    fn member(kind: EntryType, name: &str, link: &str, mode: u32) -> Member {
        Member {
            kind,
            name: name.to_owned(),
            link: link.to_owned(),
            mode,
            ustar: false,
        }
    }

    fn file(name: &str) -> Member {
        member(EntryType::Regular, name, "", 0o4777)
    }

    fn directory(name: &str) -> Member {
        member(EntryType::Directory, name, "", 0o777)
    }

    fn symlink(name: &str, target: &str) -> Member {
        member(EntryType::Symlink, name, target, 0o777)
    }

    fn hard_link(name: &str, target: &str) -> Member {
        member(EntryType::Link, name, target, 0o777)
    }

    fn layer_of(members: &[Member], outside: &Path) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for Member {
            kind,
            name,
            link,
            mode,
            ustar,
        } in members
        {
            let contents: &[u8] = if kind.is_file() { b"image" } else { b"" };
            let mut header = if *ustar {
                tar::Header::new_ustar()
            } else {
                tar::Header::new_gnu()
            };
            header.set_entry_type(*kind);
            header.set_mode(*mode);
            header.set_size(contents.len() as u64);
            // Past the builder's own setters, which refuse some of these names.
            let link = link.replace("OUTSIDE", outside.to_str().unwrap());
            let old = header.as_old_mut();
            old.name[..name.len()].copy_from_slice(name.as_bytes());
            old.linkname[..link.len()].copy_from_slice(link.as_bytes());
            header.set_cksum();
            builder.append(&header, contents).unwrap();
        }
        builder.into_inner().unwrap()
    }

    fn extract(host: &Host, members: &[Member]) -> Result<(), OciError> {
        extract_tar(
            layer_of(members, &host.outside).as_slice(),
            &host.rootfs(),
            &|| false,
        )
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "one table of cases")]
    fn nothing_beside_the_root_changes_whatever_the_order_of_a_links_making_and_use() {
        // Kills a step of the extraction that hands the kernel a path with a
        // link of the image in it, whether the link was there first or took the
        // place of a directory between two steps.
        let cases = [
            (
                "a file below a link",
                vec![symlink("l", "OUTSIDE"), file("l/new")],
            ),
            (
                "a file in place of a link",
                vec![symlink("l", "OUTSIDE/f"), file("l")],
            ),
            (
                "directories missing below a link",
                vec![symlink("l", "OUTSIDE"), directory("l/new/new/")],
            ),
            (
                "a file whose directory is missing below a link",
                vec![symlink("l", "OUTSIDE"), file("l/new/f")],
            ),
            (
                "a directory in place of a link",
                vec![symlink("l", "OUTSIDE/d"), directory("l")],
            ),
            (
                "a directory in place of a link, with a trailing slash",
                vec![symlink("l", "OUTSIDE/d"), directory("l/")],
            ),
            (
                "a directory in place of a link, with a trailing slash, in a ustar header",
                vec![
                    symlink("l", "OUTSIDE/d"),
                    Member {
                        ustar: true,
                        ..directory("l/")
                    },
                ],
            ),
            (
                "a directory by its trailing slash alone, in place of a link",
                vec![symlink("l", "OUTSIDE/d"), file("l/")],
            ),
            (
                "a directory that a link replaced",
                vec![directory("d/"), file(".wh.d"), symlink("d", "OUTSIDE/d")],
            ),
            (
                "a directory whose parent a link replaced",
                vec![
                    directory("e/"),
                    directory("e/d/"),
                    file(".wh.e"),
                    symlink("e", "OUTSIDE"),
                ],
            ),
            (
                "a directory that a hard link through a link replaced",
                vec![
                    directory("d/"),
                    file(".wh.d"),
                    symlink("l", "OUTSIDE"),
                    hard_link("d", "l/f"),
                ],
            ),
            (
                "a hard link to a file below a link",
                vec![symlink("l", "OUTSIDE"), hard_link("h", "l/f")],
            ),
            (
                "a hard link whose directory a link replaced",
                vec![
                    file("f"),
                    directory("d/"),
                    hard_link("d/new", "f"),
                    file(".wh.d"),
                    symlink("d", "OUTSIDE/d"),
                ],
            ),
            (
                "a hard link to a file whose directory a link replaced",
                vec![
                    directory("d/"),
                    file("d/f"),
                    hard_link("h", "d/f"),
                    file(".wh.d"),
                    symlink("d", "OUTSIDE/d"),
                ],
            ),
            (
                "a whiteout below a link",
                vec![symlink("l", "OUTSIDE"), file("l/.wh.f")],
            ),
            (
                "a whiteout of a directory below a link",
                vec![symlink("l", "OUTSIDE"), file("l/.wh.d")],
            ),
            (
                "an opaque whiteout in a link",
                vec![symlink("l", "OUTSIDE"), file("l/.wh..wh..opq")],
            ),
            (
                "an opaque whiteout beside a link to a directory",
                vec![symlink("l", "OUTSIDE"), file(".wh..wh..opq")],
            ),
            (
                "a relative link that is less deep than it is written",
                vec![
                    symlink("here", "."),
                    symlink("here/l", "../outside"),
                    file("l/.wh.f"),
                    file("l/new"),
                    directory("l/d/"),
                    hard_link("h", "l/f"),
                ],
            ),
            (
                "a link through a link",
                vec![
                    symlink("a", "OUTSIDE"),
                    symlink("b", "a/d"),
                    file("b/.wh.f"),
                    file("b/new"),
                ],
            ),
            (
                "whiteouts of the root's own directory",
                vec![file(".wh..."), file("d/.wh..."), file(".wh.")],
            ),
        ];
        for (case, members) in &cases {
            // As one layer, and with a layer for each member.
            for layers in [vec![members.as_slice()], members.chunks(1).collect()] {
                let host = Host::new();
                let before = host.beside();
                for layer in &layers {
                    // A layer the image cannot have is refused, if not contained.
                    drop(extract(&host, layer));
                }
                assert_eq!(host.beside(), before, "{case}, in {} layers", layers.len());
                assert!(host.root.is_dir(), "{case}, in {} layers", layers.len());
            }
        }
    }

    /// Few names, so the members of a layer meet at the same ones, and few that
    /// are refused, since a refusal ends its layer.
    #[hegel::composite]
    fn any_member(tc: &TestCase) -> Member {
        let (kind, names, links) = tc.draw(gs::sampled_from(vec![
            (EntryType::Regular, FILES.to_vec(), vec![""]),
            (EntryType::Regular, WHITEOUTS.to_vec(), vec![""]),
            (EntryType::Directory, DIRECTORIES.to_vec(), vec![""]),
            (EntryType::Symlink, SYMLINKS.to_vec(), TARGETS.to_vec()),
            (EntryType::Symlink, SYMLINKS.to_vec(), TARGETS.to_vec()),
            (EntryType::Link, HARD_LINKS.to_vec(), FILES.to_vec()),
        ]));
        let name = tc.draw(gs::sampled_from(names));
        let link = tc.draw(gs::sampled_from(links));
        let slash = tc.draw(gs::booleans());
        let mode = tc.draw(gs::sampled_from(vec![0o700, 0o777, 0o4755, 0o7777]));
        let ustar = tc.draw(gs::booleans());
        Member {
            name: format!("{name}{}", if slash { "/" } else { "" }),
            ustar,
            ..member(kind, "", link, mode)
        }
    }

    const FILES: [&str; 6] = ["f", "l/f", "l/new", "l/d/f", "d/f", "d/l/f"];

    const DIRECTORIES: [&str; 8] = [
        "l",
        "l/d",
        "l/new/new",
        "d",
        "d/l",
        "etc",
        "etc/bencher",
        ".",
    ];

    const SYMLINKS: [&str; 6] = ["l", "d", "d/l", "etc", "etc/bencher", "init"];

    const HARD_LINKS: [&str; 6] = ["h", "l/h", "d/h", "d/l/h", "d", "init"];

    const WHITEOUTS: [&str; 12] = [
        ".wh.l",
        ".wh.d",
        ".wh.etc",
        ".wh..wh..opq",
        ".wh...",
        "d/.wh.l",
        "d/.wh..wh..opq",
        "l/.wh.f",
        "l/.wh.d",
        "l/.wh.",
        "l/.wh..wh..opq",
        "d/l/.wh.f",
    ];

    const TARGETS: [&str; 14] = [
        "OUTSIDE",
        "OUTSIDE/d",
        "OUTSIDE/f",
        "OUTSIDE/etc/bencher",
        "../outside",
        "../outside/d",
        "../../outside",
        "../outside/etc",
        "l",
        "d",
        "/d",
        "/",
        ".",
        "..",
    ];

    // Whatever the layers of an image hold, and whichever of them fail, nothing beside its root is
    // made, changed, linked, or removed by the extraction, by the files the runner adds, or by the
    // removal of the tree. Every path that resolves is a real one inside the root.
    #[hegel::test]
    fn property_nothing_beside_the_root_changes(tc: TestCase) {
        let layers = tc.draw(
            gs::vecs(gs::vecs(any_member()).min_size(2).max_size(16))
                .min_size(1)
                .max_size(3),
        );
        let host = Host::new();
        let before = host.beside();

        for layer in &layers {
            drop(extract(&host, layer));
        }
        let rootfs = host.rootfs();
        for name in ["etc/bencher/config.json", "init"] {
            drop(rootfs.create_file(Path::new(name), 0o755));
        }

        assert_eq!(host.beside(), before);
        for name in FILES.into_iter().chain(DIRECTORIES).chain(SYMLINKS) {
            if let Ok(resolved) = rootfs.resolve(Path::new(name), 40) {
                assert!(resolved.starts_with(&host.root), "{name}: {resolved:?}");
                assert_eq!(resolved.canonicalize().unwrap(), resolved, "{name}");
            }
        }
        fs::remove_dir_all(&host.root).unwrap();
        assert_eq!(host.beside(), before);
    }

    #[test]
    fn a_member_below_a_link_lands_where_the_link_leads_in_the_root() {
        // Kills a refusal of a link that a base image commonly has, and an
        // absolute one read as a path of the host, where `f` is there already.
        let tool = [file("bin/tool"), hard_link("bin/f", "bin/tool")];
        let link_first = [hard_link("bin/f", "bin/tool"), file("bin/tool")];
        for target in ["usr/bin", "/usr/bin", "../../usr/bin", "OUTSIDE"] {
            for (bin, layer) in [
                (None, &tool),
                (Some(directory("usr/bin/")), &tool),
                (None, &link_first),
            ] {
                let host = Host::new();
                let base: Vec<_> = bin.into_iter().chain([symlink("bin", target)]).collect();
                extract(&host, &base).unwrap();

                extract(&host, layer).unwrap();

                let bin = match target {
                    "OUTSIDE" => host.root.join(host.outside.strip_prefix("/").unwrap()),
                    _ => host.root.join("usr/bin"),
                };
                for name in ["tool", "f"] {
                    let metadata = bin.join(name).symlink_metadata().unwrap();
                    assert!(metadata.is_file(), "{target}: {name}");
                    assert_eq!(metadata.nlink(), 2, "{target}: {name}");
                }
                assert!(host.root.join("bin").is_symlink(), "{target}");
            }
        }
    }

    #[test]
    fn a_member_unpacks_behind_as_many_links_as_linux_follows() {
        // Kills a limit that refuses a path which works in the guest, and a loop
        // that is never refused.
        let mut below = vec![directory("0/"), symlink("loop", "loop")];
        below.extend((1..=40).map(|n: u32| symlink(&n.to_string(), &(n - 1).to_string())));
        let host = Host::new();
        extract(&host, &below).unwrap();

        extract(&host, &[file("40/f")]).unwrap();
        let looped = extract(&host, &[file("loop/f")]);

        assert!(host.root.join("0/f").is_file());
        assert!(
            matches!(looped, Err(OciError::TooManySymlinks(_))),
            "{looped:?}"
        );
    }

    #[test]
    fn a_member_replaces_the_file_or_link_in_its_place() {
        // Kills a directory merged into where a link leads, and a member that a
        // lower layer's file or link of the same name keeps out.
        let below = [
            directory("d/"),
            file("d/f"),
            file("f"),
            symlink("l", "d"),
            symlink("dangling", "missing"),
        ];
        let ustar = Member {
            ustar: true,
            ..directory("l/")
        };
        for above in [
            directory("l"),
            directory("l/"),
            ustar,
            file("l/"),
            directory("f/"),
            directory("dangling/"),
        ] {
            let host = Host::new();
            extract(&host, &below).unwrap();
            fs::set_permissions(host.root.join("d"), fs::Permissions::from_mode(0o710)).unwrap();

            extract(&host, std::slice::from_ref(&above)).unwrap();

            // With its slash, the path would be the link's target.
            let name = above.name.trim_end_matches('/');
            let made = host.root.join(name).symlink_metadata().unwrap();
            assert!(made.is_dir(), "{above:?}");
            assert_eq!(made.mode() & 0o7777, above.mode, "{above:?}");
            let merged = host.root.join("d").metadata().unwrap();
            assert_eq!(merged.mode() & 0o7777, 0o710, "{above:?}");
        }
        for name in ["f", "l", "dangling"] {
            for above in [file(name), symlink(name, "/f"), hard_link(name, "d/f")] {
                let host = Host::new();
                extract(&host, &below).unwrap();

                extract(&host, std::slice::from_ref(&above)).unwrap();

                let made = host.root.join(name).symlink_metadata().unwrap();
                assert_eq!(made.is_symlink(), above.link == "/f", "{above:?}");
                let shared = host.root.join("d/f").metadata().unwrap();
                assert_eq!(shared.ino() == made.ino(), above.link == "d/f", "{above:?}");
            }
        }
    }

    #[test]
    fn the_last_member_of_a_name_is_the_one_in_the_tree() {
        // Kills a hard link made after the members that follow it, which takes
        // the place of a later one of its own name, and of 2 links of one name,
        // the first one kept.
        let file = |name, mode| member(EntryType::Regular, name, "", mode);
        let targets = [file("f", 0o600), file("g", 0o644)];
        let cases = [
            (vec![hard_link("h", "f")], Some(0o600)),
            (vec![hard_link("h", "f"), file("h", 0o640)], Some(0o640)),
            (vec![hard_link("h", "f"), symlink("h", "missing")], None),
            (vec![hard_link("h", "f"), directory("h")], Some(0o777)),
            (vec![hard_link("h", "f"), hard_link("h", "g")], Some(0o644)),
            (vec![hard_link("i", "f"), hard_link("h", "i")], Some(0o600)),
            (vec![file("h", 0o640), hard_link("h", "f")], Some(0o600)),
            (vec![symlink("h", "g"), hard_link("h", "f")], Some(0o600)),
        ];
        for (members, mode) in &cases {
            for layer in [
                [targets.as_slice(), members].concat(),
                [members, targets.as_slice()].concat(),
            ] {
                for below in [vec![], vec![file("h", 0o604)], vec![symlink("h", "g")]] {
                    let host = Host::new();
                    extract(&host, &below).unwrap();

                    extract(&host, &layer).unwrap();

                    let made = host.root.join("h").symlink_metadata().unwrap();
                    let made = (!made.is_symlink()).then(|| made.mode() & 0o7777);
                    assert_eq!(made, *mode, "{layer:?} over {below:?}");
                }
            }
        }
    }

    // However the members are spread over layers, the tree holds what each name had last, and a hard
    // link to a member of its layer is another name of what that name had when the link came.
    #[hegel::test]
    fn property_members_take_effect_in_their_order(tc: TestCase) {
        let names = || gs::sampled_from(vec!["a", "b", "c"]);
        let host = Host::new();
        // By the number of the member that made it, which a file has in its mode
        // and a symbolic link in its target.
        let mut expected: BTreeMap<String, u32> = BTreeMap::new();
        let mut number = 0;
        for _ in 0..tc.draw(gs::integers::<u32>().min_value(1).max_value(3)) {
            let mut layer: Vec<Member> = Vec::new();
            for _ in 0..tc.draw(gs::integers::<u32>().min_value(1).max_value(8)) {
                number += 1;
                let kinds = vec![EntryType::Regular, EntryType::Symlink, EntryType::Link];
                let kind = tc.draw(gs::sampled_from(kinds));
                let name = tc.draw(names());
                let target = tc.draw(names());
                let (made, member) = match expected.get(target) {
                    Some(&shared)
                        if kind.is_hard_link()
                            && name != target
                            && layer.iter().any(|member| member.name == target) =>
                    {
                        (shared, hard_link(name, target))
                    },
                    _ if kind.is_symlink() => (number, symlink(name, &number.to_string())),
                    _ => {
                        let mode = 0o600 + number;
                        (number, member(EntryType::Regular, name, "", mode))
                    },
                };
                expected.insert(name.to_owned(), made);
                layer.push(member);
            }
            extract(&host, &layer).unwrap();
        }

        let made: BTreeMap<String, u32> = fs::read_dir(&host.root)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let made = match fs::read_link(entry.path()) {
                    Ok(target) => target.to_str().unwrap().parse().unwrap(),
                    Err(_) => (entry.metadata().unwrap().mode() & 0o777) - 0o600,
                };
                (entry.file_name().into_string().unwrap(), made)
            })
            .collect();
        assert_eq!(made, expected);
    }

    #[test]
    fn a_hard_link_before_its_target_is_to_that_target_and_not_a_lower_layers() {
        // Kills a link to the file that its layer replaces, which gives the name
        // the contents of a lower layer.
        let target = |mode| member(EntryType::Regular, "f", "", mode);
        for below in [vec![], vec![target(0o600)], vec![symlink("f", "g")]] {
            let host = Host::new();
            extract(&host, &below).unwrap();

            extract(&host, &[hard_link("h", "f"), target(0o644)]).unwrap();

            let made = host.root.join("h").symlink_metadata().unwrap();
            assert_eq!(made.mode() & 0o7777, 0o644, "over {below:?}");
            assert_eq!(made.nlink(), 2, "over {below:?}");
        }
    }

    #[test]
    fn a_hard_link_after_its_target_is_to_the_file_that_was_there_then() {
        // Kills a link made once the rest of the layer is, to what a later
        // member put at its target or to nothing.
        for later in [
            member(EntryType::Regular, "f", "", 0o644),
            symlink("f", "g"),
            file(".wh.f"),
        ] {
            let host = Host::new();
            let target = member(EntryType::Regular, "f", "", 0o600);

            extract(&host, &[target, hard_link("h", "f"), later.clone()]).unwrap();

            let made = host.root.join("h").symlink_metadata().unwrap();
            assert_eq!(made.mode() & 0o7777, 0o600, "{later:?}");
        }
    }

    #[test]
    fn a_hard_link_over_a_directory_is_refused() {
        // Kills a link that is left out without a word when its target comes
        // after it.
        for layer in [
            [file("f"), hard_link("d", "f")],
            [hard_link("d", "f"), file("f")],
        ] {
            let host = Host::new();
            extract(&host, &[directory("d/"), file("d/kept")]).unwrap();

            extract(&host, &layer).unwrap_err();

            assert!(host.root.join("d/kept").is_file(), "{layer:?}");
        }
    }

    #[test]
    fn a_member_that_cannot_be_written_says_why_and_where() {
        // Kills an error with the text of the `tar` crate alone, which says that
        // a file was not unpacked but not that, for one, its disk is full.
        let host = Host::new();
        extract(&host, &[directory("d/"), file("d/f")]).unwrap();

        let error = extract(&host, &[file("d")]).unwrap_err().to_string();

        let place = host.root.join("d");
        assert!(error.contains(place.to_str().unwrap()), "{error}");
        assert!(error.contains("(os error "), "{error}");
    }

    #[test]
    fn a_whiteout_removes_a_link_and_never_what_it_leads_to() {
        let host = Host::new();
        let below = [
            directory("d/"),
            file("d/f"),
            symlink("l", "d"),
            symlink("dangling", "missing"),
            symlink("d/up", "/keep"),
            directory("keep/"),
            file("keep/f"),
        ];
        extract(&host, &below).unwrap();

        extract(&host, &[file(".wh.l"), file(".wh.dangling")]).unwrap();
        assert!(!host.root.join("l").is_symlink());
        assert!(!host.root.join("dangling").is_symlink());
        assert!(host.root.join("d/f").is_file());

        extract(&host, &[file("d/.wh..wh..opq")]).unwrap();
        assert_eq!(fs::read_dir(host.root.join("d")).unwrap().count(), 0);
        assert!(host.root.join("keep/f").is_file());
    }

    #[test]
    fn a_whiteout_of_what_is_not_there_changes_nothing() {
        let host = Host::new();
        extract(&host, &[file("f"), symlink("dangling", "missing")]).unwrap();

        for name in [
            ".wh.missing",
            "missing/.wh.f",
            "missing/.wh..wh..opq",
            "dangling/.wh.f",
            "f/.wh.f",
            "f/.wh..wh..opq",
        ] {
            extract(&host, &[file(name)]).unwrap();
        }

        let left = fs::read_dir(&host.root).unwrap().count();
        assert_eq!(left, 2);
    }

    #[test]
    fn a_member_that_names_no_entry_of_the_root_is_refused() {
        // Kills a whiteout that removes its own directory, and a root that a
        // layer turns into something else.
        for refused in [
            file(".wh."),
            file(".wh.."),
            file(".wh..."),
            file("d/.wh."),
            file("d/.wh.."),
            file("d/.wh..."),
            file("../f"),
            file("d/../../f"),
            file("/d/../../../f"),
            directory("../d/"),
            symlink("d/../../l", "f"),
            hard_link("../same", "f"),
            hard_link("same", "../f"),
            hard_link("same", "missing"),
            file("."),
            symlink(".", "OUTSIDE"),
            symlink("./", "OUTSIDE"),
            hard_link(".", "f"),
        ] {
            let host = Host::new();
            extract(&host, &[directory("d/"), file("d/f"), file("f")]).unwrap();
            let before = host.beside();

            extract(&host, std::slice::from_ref(&refused)).unwrap_err();

            assert_eq!(host.beside(), before, "{refused:?}");
            assert!(host.root.join("d/f").is_file(), "{refused:?}");
            assert_eq!(fs::read_dir(&host.root).unwrap().count(), 2, "{refused:?}");
        }
    }

    #[test]
    fn a_device_or_a_pipe_is_never_made() {
        for kind in [EntryType::Char, EntryType::Block, EntryType::Fifo] {
            let host = Host::new();

            extract(&host, &[member(kind, "node", "", 0o666)]).unwrap();

            let made = host.root.join("node").symlink_metadata().unwrap();
            assert!(made.is_file(), "{kind:?}");
        }
    }

    #[test]
    fn a_header_that_is_no_entry_changes_nothing() {
        let host = Host::new();
        extract(&host, &[file("f")]).unwrap();

        let header = member(EntryType::XGlobalHeader, "f", "", 0o644);
        extract(&host, &[header]).unwrap();

        assert!(host.root.join("f").is_file());
    }

    #[test]
    fn an_image_nests_as_deep_as_its_limit_whatever_its_names_say() {
        // Kills a limit on the names of an archive, which a link makes shorter
        // than the tree they build, and one that is off by one.
        let nested = |levels: usize| vec!["d"; levels].join("/");
        let extract = |host: &Host, kind, name: &str, target: Option<&str>| {
            let mut builder = tar::Builder::new(Vec::new());
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(kind);
            header.set_mode(0o755);
            header.set_size(0);
            match target {
                Some(target) => builder.append_link(&mut header, name, target).unwrap(),
                None => builder
                    .append_data(&mut header, name, std::io::empty())
                    .unwrap(),
            }
            let layer = builder.into_inner().unwrap();
            extract_tar(layer.as_slice(), &host.rootfs(), &|| false)
        };
        for (levels, below) in [
            (256, 0),
            (257, 0),
            (258, 0),
            (200, 56),
            (200, 57),
            (200, 58),
        ] {
            let host = Host::new();
            let mut made = extract(&host, EntryType::Directory, &nested(levels), None);
            if below > 0 {
                made.unwrap();
                extract(&host, EntryType::Symlink, "l", Some(&nested(levels))).unwrap();
                let name = format!("l/{}", nested(below));
                made = extract(&host, EntryType::Directory, &name, None);
            }

            if levels + below > 256 {
                assert!(
                    matches!(made, Err(OciError::TooDeep { .. })),
                    "{levels} and {below}: {made:?}"
                );
                assert!(!host.root.join(nested(257)).exists());
            } else {
                made.unwrap();
                assert!(host.root.join(nested(256)).is_dir());
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_utf_8_is_kept() {
        // Kills a name or a link target made UTF-8 on the way, which is another
        // file's, and a whiteout that is taken for a file by its name.
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let layer = |members: &[(EntryType, &[u8], &[u8])]| {
            let mut builder = tar::Builder::new(Vec::new());
            for (kind, name, link) in members {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(*kind);
                header.set_mode(0o755);
                header.set_size(0);
                header.as_old_mut().name[..name.len()].copy_from_slice(name);
                header.as_old_mut().linkname[..link.len()].copy_from_slice(link);
                header.set_cksum();
                builder.append(&header, std::io::empty()).unwrap();
            }
            builder.into_inner().unwrap()
        };
        let host = Host::new();
        let below = layer(&[
            (EntryType::Directory, b"\xff", b""),
            (EntryType::Symlink, b"l", b"\xff"),
            (EntryType::Regular, b"l/\xfe", b""),
            (EntryType::Regular, b"l/f", b""),
        ]);
        extract_tar(below.as_slice(), &host.rootfs(), &|| false).unwrap();
        let dir = host.root.join(OsStr::from_bytes(b"\xff"));
        assert!(dir.join(OsStr::from_bytes(b"\xfe")).is_file());

        let above = layer(&[(EntryType::Regular, b"l/.wh.\xfe", b"")]);
        extract_tar(above.as_slice(), &host.rootfs(), &|| false).unwrap();
        let left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["f"]);
    }
}
