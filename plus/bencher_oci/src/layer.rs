//! OCI layer extraction.

use std::cell::Cell;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::PathBuf;

use camino::{Utf8Path, Utf8PathBuf};
use flate2::read::GzDecoder;
use tar::{Archive, EntryType};

use crate::error::OciError;

/// Normalize a path by collapsing `.` and `..` components lexically.
///
/// Unlike `canonicalize`, this does not touch the filesystem and works on
/// paths that may not yet exist. A leading `..` that cannot be collapsed
/// is preserved so that `safe_join` will still reject it.
fn normalize_path(path: &std::path::Path) -> PathBuf {
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                // Pop the last normal component; if there is none, keep the `..`
                // so that `safe_join` can reject it as a traversal attempt.
                if matches!(components.last(), Some(std::path::Component::Normal(_))) {
                    components.pop();
                } else {
                    components.push(component);
                }
            },
            std::path::Component::CurDir => {},
            std::path::Component::Prefix(_)
            | std::path::Component::RootDir
            | std::path::Component::Normal(_) => components.push(component),
        }
    }
    components.iter().collect()
}

/// Safely join a path component to a target directory, preventing path traversal.
///
/// Strips leading `/` and rejects any path that would escape `target_dir`
/// via `..` components.
fn safe_join(target_dir: &Utf8Path, entry_path: &std::path::Path) -> Result<Utf8PathBuf, OciError> {
    // Convert to string, strip leading /
    let entry_str = entry_path.to_string_lossy();
    let stripped = entry_str.strip_prefix('/').unwrap_or(&entry_str);

    // Reject any path containing .. components
    for component in std::path::Path::new(stripped).components() {
        if matches!(component, std::path::Component::ParentDir) {
            return Err(OciError::PathTraversal(format!(
                "Path contains `..`: {}",
                entry_path.display()
            )));
        }
    }

    let joined = target_dir.join(stripped);

    // Defense-in-depth: verify the joined path starts with the target directory
    if !joined.starts_with(target_dir) {
        return Err(OciError::PathTraversal(format!(
            "Path escapes target directory: {}",
            entry_path.display()
        )));
    }

    Ok(joined)
}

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

/// Extract a layer to a directory.
///
/// # Arguments
///
/// * `layer_path` - Path to the layer blob
/// * `target_dir` - Directory to extract to
/// * `compression` - Compression type
/// * `should_stop` - Asked throughout, and once it says so, the extraction fails
pub fn extract_layer(
    layer_path: &Utf8Path,
    target_dir: &Utf8Path,
    compression: LayerCompression,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), OciError> {
    let reader = BufReader::new(StoppableReader {
        reader: File::open(layer_path)?,
        should_stop,
    });

    match compression {
        LayerCompression::None => {
            extract_tar(reader, target_dir, should_stop)?;
        },
        LayerCompression::Gzip => {
            let decoder = GzDecoder::new(reader);
            extract_tar(decoder, target_dir, should_stop)?;
        },
        LayerCompression::Zstd => {
            let decoder = zstd::Decoder::new(reader)?;
            extract_tar(decoder, target_dir, should_stop)?;
        },
    }

    Ok(())
}

/// A deferred hard link to create after all regular files are extracted.
struct DeferredHardLink {
    /// Path to create the link at.
    link_path: Utf8PathBuf,
    /// Path the link should point to.
    link_target: Utf8PathBuf,
}

/// A deferred directory permission to apply after all entries are extracted.
///
/// Directory permissions must be applied after extraction because
/// `create_dir_all` pre-creates intermediate directories with default mode,
/// and `entry.unpack()` may not reliably re-apply permissions on
/// already-existing directories across all entry orderings.
struct DeferredDirPermission {
    /// Path to the directory.
    path: Utf8PathBuf,
    /// How many components the path has.
    depth: usize,
    /// Permission mode from the tar header.
    mode: u32,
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

/// Extract a tar archive to a directory.
///
/// Hard links are deferred until after all regular files are extracted,
/// since the link target might appear later in the archive.
fn extract_tar<R: Read>(
    reader: R,
    target_dir: &Utf8Path,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), OciError> {
    let position = Cell::new(0);
    let end = Cell::new(0);
    let mut archive = Archive::new(BoundedReader {
        reader: StoppableReader {
            reader,
            should_stop,
        },
        position: &position,
        end: &end,
    });

    // Set options for extraction
    archive.set_overwrite(true);
    archive.set_preserve_permissions(true);
    archive.set_unpack_xattrs(true);

    // Collect hard links to create after all regular files are extracted
    let mut deferred_hardlinks: Vec<DeferredHardLink> = Vec::new();

    // Collect directory permissions to apply after all entries are extracted.
    // This is needed because `create_dir_all` pre-creates intermediate directories
    // with default mode (0o755 via umask), and `entry.unpack()` may not reliably
    // re-apply permissions on already-existing directories.
    let mut deferred_dir_perms: Vec<DeferredDirPermission> = Vec::new();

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
        // The size of a sparse file counts its holes, and `unpack` reads all its data.
        if entry.header().entry_type() != EntryType::GNUSparse {
            data_end = position.get().saturating_add(entry.size());
        }

        let path = entry.path()?.to_path_buf();

        // Handle whiteout files (deletions)
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with(".wh.")
        {
            handle_whiteout(target_dir, &path, should_stop)?;
            continue;
        }

        let target_path = safe_join(target_dir, &path)?;

        // Create parent directories if needed.
        // Skip the canonicalization check when the target path IS the target
        // directory itself (i.e., the tar entry is the root `.` or `./`),
        // because its parent is legitimately outside target_dir.
        if let Some(parent) = target_path.parent()
            && target_path != target_dir
        {
            std::fs::create_dir_all(parent)?;

            // Defense-in-depth: after creating directories, verify the resolved
            // parent hasn't been redirected outside target_dir via a symlink
            // placed by an earlier entry in this or a previous layer.
            let real_parent = std::fs::canonicalize(parent)?;
            let real_target = std::fs::canonicalize(target_dir)?;
            if !real_parent.starts_with(&real_target) {
                return Err(OciError::PathTraversal(format!(
                    "Resolved parent escapes target directory: {}",
                    path.display()
                )));
            }
        }

        // Check if this is a hard link - defer it for later
        if entry.header().entry_type() == EntryType::Link {
            if let Ok(Some(link_name)) = entry.link_name() {
                let link_target = safe_join(target_dir, &link_name)?;
                deferred_hardlinks.push(DeferredHardLink {
                    link_path: target_path.clone(),
                    link_target,
                });
            }
            continue;
        }

        // Validate symlink targets stay within the target directory
        if entry.header().entry_type() == EntryType::Symlink
            && let Ok(Some(link_name)) = entry.link_name()
        {
            let resolved = if link_name.is_absolute() {
                // Absolute symlink target: resolve relative to target_dir
                link_name.to_path_buf()
            } else {
                // Relative symlink target: resolve relative to the entry's parent
                path.parent()
                    .unwrap_or(std::path::Path::new(""))
                    .join(&link_name)
            };
            // Normalize the path (collapse `..` components) before checking
            // traversal. Symlinks like `usr/bin/../../bin/env` are legitimate
            // and resolve to `bin/env` which stays inside the rootfs.
            let normalized = normalize_path(&resolved);
            safe_join(target_dir, &normalized)?;
        }

        // Record directory permissions for deferred application
        if entry.header().entry_type() == EntryType::Directory
            && let Ok(mode) = entry.header().mode()
        {
            deferred_dir_perms.push(DeferredDirPermission {
                path: target_path.clone(),
                depth: target_path.components().count(),
                mode,
            });
        }

        // Extract regular files, directories, symlinks, etc.
        entry.unpack(&target_path).map_err(|e| {
            OciError::LayerExtraction(format!("Failed to extract {}: {e}", path.display()))
        })?;
    }

    // Now create all deferred hard links
    for hardlink in deferred_hardlinks {
        refuse_stopped(should_stop)?;
        std::fs::hard_link(
            hardlink.link_target.as_std_path(),
            hardlink.link_path.as_std_path(),
        )
        .map_err(|e| {
            OciError::LayerExtraction(format!(
                "Failed to create hard link from {} to {}: {e}",
                hardlink.link_target, hardlink.link_path
            ))
        })?;
    }

    apply_dir_permissions(deferred_dir_perms, should_stop)
}

/// Applies them deepest first, so that parent permission restrictions don't
/// block child updates.
fn apply_dir_permissions(
    mut deferred_dir_perms: Vec<DeferredDirPermission>,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), OciError> {
    deferred_dir_perms.sort_by_key(|dir_perm| std::cmp::Reverse(dir_perm.depth));
    for dir_perm in &deferred_dir_perms {
        use std::os::unix::fs::PermissionsExt as _;
        refuse_stopped(should_stop)?;
        let perms = std::fs::Permissions::from_mode(dir_perm.mode);
        std::fs::set_permissions(&dir_perm.path, perms)?;
    }

    Ok(())
}

/// Handle OCI whiteout files.
///
/// Whiteout files indicate that a file should be deleted in this layer.
/// Format: `.wh.<filename>` - delete that file
/// Special: `.wh..wh..opq` - delete all files in the directory (opaque)
fn handle_whiteout(
    target_dir: &Utf8Path,
    whiteout_path: &std::path::Path,
    should_stop: &dyn Fn() -> bool,
) -> Result<(), OciError> {
    let name = whiteout_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| OciError::LayerExtraction("Invalid whiteout path".to_owned()))?;

    let parent = whiteout_path.parent();

    if name == ".wh..wh..opq" {
        // Opaque whiteout: clear the directory
        if let Some(parent) = parent {
            let target_path = safe_join(target_dir, parent)?;
            if target_path.exists() {
                // Remove all contents but keep the directory
                for entry in std::fs::read_dir(&target_path)? {
                    remove(&entry?.path(), should_stop)?;
                }
            }
        }
    } else if let Some(original_name) = name.strip_prefix(".wh.") {
        // Regular whiteout: delete the specific file
        let whiteout_target = if let Some(parent) = parent {
            parent.join(original_name)
        } else {
            PathBuf::from(original_name)
        };
        let target_path = safe_join(target_dir, &whiteout_target)?;

        if target_path.exists() {
            remove(target_path.as_std_path(), should_stop)?;
        }
    }

    Ok(())
}

/// Removes `path` and all it holds, of a link only the link, and asks for a stop
/// before each entry, which [`std::fs::remove_dir_all`] cannot.
fn remove(path: &std::path::Path, should_stop: &dyn Fn() -> bool) -> Result<(), OciError> {
    refuse_stopped(should_stop)?;
    if path.symlink_metadata()?.is_dir() {
        for entry in std::fs::read_dir(path)? {
            remove(&entry?.path(), should_stop)?;
        }
        std::fs::remove_dir(path)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

fn refuse_stopped(should_stop: &dyn Fn() -> bool) -> Result<(), OciError> {
    if should_stop() {
        Err(OciError::Stopped)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        std::fs::write(&layer_path, layer_bytes).unwrap();

        let layer = Utf8Path::from_path(&layer_path).unwrap();
        let target = Utf8Path::from_path(&extract_dir).unwrap();
        extract_layer(layer, target, LayerCompression::Zstd, &|| false).unwrap();
        assert_eq!(
            std::fs::read(extract_dir.join("hello.txt")).unwrap(),
            content
        );
    }

    #[test]
    fn safe_join_normal_path() {
        let dir = Utf8Path::new("/rootfs");
        let result = safe_join(dir, std::path::Path::new("usr/bin/hello")).unwrap();
        assert_eq!(result, Utf8Path::new("/rootfs/usr/bin/hello"));
    }

    #[test]
    fn safe_join_strips_leading_slash() {
        let dir = Utf8Path::new("/rootfs");
        let result = safe_join(dir, std::path::Path::new("/etc/passwd")).unwrap();
        assert_eq!(result, Utf8Path::new("/rootfs/etc/passwd"));
    }

    #[test]
    fn safe_join_rejects_dotdot() {
        let dir = Utf8Path::new("/rootfs");
        safe_join(dir, std::path::Path::new("../../etc/passwd")).unwrap_err();
    }

    #[test]
    fn safe_join_rejects_nested_dotdot() {
        let dir = Utf8Path::new("/rootfs");
        safe_join(dir, std::path::Path::new("foo/../../bar")).unwrap_err();
    }

    #[test]
    fn safe_join_rejects_absolute_with_dotdot() {
        let dir = Utf8Path::new("/rootfs");
        safe_join(dir, std::path::Path::new("/foo/../../../etc/shadow")).unwrap_err();
    }

    #[test]
    fn safe_join_result_starts_with_target() {
        let dir = Utf8Path::new("/rootfs");
        let result = safe_join(dir, std::path::Path::new("usr/bin/hello")).unwrap();
        assert!(result.starts_with(dir));
    }

    #[test]
    fn safe_join_allows_dot() {
        let dir = Utf8Path::new("/rootfs");
        let result = safe_join(dir, std::path::Path::new("./usr/bin")).unwrap();
        assert_eq!(result, Utf8Path::new("/rootfs/./usr/bin"));
    }

    #[test]
    fn root_dot_entry_allowed() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        let target = Utf8Path::from_path(&extract_dir).unwrap();
        // Should not fail with "Resolved parent escapes target directory: ./"
        extract_tar(reader, target, &|| false).unwrap();
        assert!(extract_dir.join("hello.txt").exists());
    }

    #[test]
    fn directory_permissions_preserved() {
        use std::os::unix::fs::PermissionsExt as _;
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        let target = Utf8Path::from_path(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify permissions
        let meta = std::fs::metadata(extract_dir.join("mydir")).unwrap();
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode, 0o750, "Directory mode should be 0o750, got {mode:#o}");
    }

    #[test]
    fn file_permissions_preserved() {
        use std::os::unix::fs::PermissionsExt as _;
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        let target = Utf8Path::from_path(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify executable bit is set
        let meta = std::fs::metadata(extract_dir.join("test.sh")).unwrap();
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "File mode should be 0o755, got {mode:#o}");
    }

    #[test]
    fn nested_directory_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        let target = Utf8Path::from_path(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify both directory permissions
        let parent_mode = std::fs::metadata(extract_dir.join("parent"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let child_mode = std::fs::metadata(extract_dir.join("parent/child"))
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

    // --- Symlink TOCTOU tests (Fix 2) ---

    #[test]
    fn symlink_toctou_blocked() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let extract_dir = temp_dir.path().join("extract");
        std::fs::create_dir_all(&extract_dir).unwrap();
        let target = Utf8Path::from_path(&extract_dir).unwrap();

        // Layer 1: create a symlink "evil" -> /tmp (absolute, outside target_dir)
        let tar1_path = temp_dir.path().join("layer1.tar");
        {
            let tar_file = File::create(&tar1_path).unwrap();
            let mut builder = Builder::new(tar_file);

            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            header.set_cksum();
            builder.append_link(&mut header, "evil", "/tmp").unwrap();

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

        // Extract layer 2 — should fail with PathTraversal
        let reader2 = File::open(&tar2_path).unwrap();
        let err = extract_tar(reader2, target, &|| false).unwrap_err();
        assert!(
            matches!(err, OciError::PathTraversal(_)),
            "expected PathTraversal error, got: {err}"
        );
    }

    #[test]
    fn symlink_within_rootfs_allowed() {
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        let target = Utf8Path::from_path(&extract_dir).unwrap();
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
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        let target = Utf8Path::from_path(&extract_dir).unwrap();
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
        std::fs::create_dir_all(&extract_dir).unwrap();
        let target = Utf8Path::from_path(&extract_dir).unwrap();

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
        std::fs::create_dir_all(&extract_dir).unwrap();
        let target = Utf8Path::from_path(&extract_dir).unwrap();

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
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        let target = Utf8Path::from_path(&extract_dir).unwrap();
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
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        let target = Utf8Path::from_path(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Both files should exist with the same content
        assert!(extract_dir.join("target.txt").exists());
        assert!(extract_dir.join("link.txt").exists());
        assert_eq!(
            std::fs::read(extract_dir.join("link.txt")).unwrap(),
            content
        );
    }

    #[test]
    fn hardlink_same_inode() {
        use std::os::unix::fs::MetadataExt as _;
        use tar::{Builder, Header};

        let temp_dir = tempfile::tempdir().unwrap();
        let tar_path = temp_dir.path().join("test.tar");
        let extract_dir = temp_dir.path().join("extract");
        std::fs::create_dir_all(&extract_dir).unwrap();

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
        let target = Utf8Path::from_path(&extract_dir).unwrap();
        extract_tar(reader, target, &|| false).unwrap();

        // Verify they share the same inode
        let original_meta = std::fs::metadata(extract_dir.join("original.txt")).unwrap();
        let link_meta = std::fs::metadata(extract_dir.join("hardlink.txt")).unwrap();
        assert_eq!(
            original_meta.ino(),
            link_meta.ino(),
            "Hardlinked files should share the same inode"
        );
    }
}
