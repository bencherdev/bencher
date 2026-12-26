//! The directory tree an image is unpacked into.

use std::ffi::OsString;
use std::fs::{self, File, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Component, Path, PathBuf};

use crate::error::OciError;
use crate::limits::Meter;

/// The most levels an image can nest, since removing its tree holds a file
/// descriptor open for each one.
const MAX_DEPTH: usize = 256;

/// The most symbolic links on the way to one entry of an image, above the 40
/// that Linux follows.
const MAX_SYMLINKS: u32 = 64;

/// The root of an image's tree, which no path of the image leaves.
///
/// A path is resolved as a process whose root this is would resolve it: an
/// absolute link target starts again at this root, and `..` stops at it. The
/// result holds only while nothing else writes to the tree.
#[derive(Debug)]
pub struct Rootfs {
    root: PathBuf,
}

impl Rootfs {
    /// The tree at `dir`, which must exist.
    pub fn open(dir: &Path) -> io::Result<Self> {
        dir.canonicalize().map(|root| Self { root })
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    /// Where `path` leads once every link is followed, at most `max_symlinks`
    /// of them.
    pub fn resolve(&self, path: &Path, max_symlinks: u32) -> Result<PathBuf, OciError> {
        self.walk(path, max_symlinks, Missing::Refuse)
    }

    /// Creates a file at `path` with exactly `mode`, its parents made when
    /// missing. A link or a file already there is replaced, never written
    /// through.
    pub fn create_file(&self, path: &Path, mode: u32) -> Result<File, OciError> {
        let file = File::create_new(self.new_entry(path, &Meter::unlimited())?)?;
        file.set_permissions(Permissions::from_mode(mode))?;
        Ok(file)
    }

    /// Where the entry `path` is, which itself is neither followed nor checked
    /// to exist.
    pub(crate) fn entry(&self, path: &Path) -> Result<PathBuf, OciError> {
        self.locate(path, Missing::Refuse)
    }

    /// Where to create the entry `path`: its parents are made when missing, and
    /// whatever is already there is removed, unless it is a directory.
    pub(crate) fn new_entry(&self, path: &Path, meter: &Meter) -> Result<PathBuf, OciError> {
        let entry = self.locate(path, Missing::Create(meter))?;
        self.check_depth(&entry)?;
        if entry
            .symlink_metadata()
            .is_ok_and(|metadata| !metadata.is_dir())
        {
            fs::remove_file(&entry)?;
        }
        Ok(entry)
    }

    fn locate(&self, path: &Path, missing: Missing<'_>) -> Result<PathBuf, OciError> {
        if path
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Err(OciError::PathTraversal(format!(
                "Path contains `..`: {}",
                path.display()
            )));
        }
        // Without a name of its own, the path is the root.
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Ok(self.root.clone());
        };
        Ok(self.walk(parent, MAX_SYMLINKS, missing)?.join(name))
    }

    /// Follows `path` one component at a time, so every directory on the way is
    /// known to be a real one inside the root before the next is looked up.
    fn walk(
        &self,
        path: &Path,
        max_symlinks: u32,
        missing: Missing<'_>,
    ) -> Result<PathBuf, OciError> {
        let mut resolved = self.root.clone();
        let mut symlinks = 0;
        let mut pending: Vec<Step> = steps(path).rev().collect();
        while let Some(step) = pending.pop() {
            let name = match step {
                Step::Root => {
                    resolved.clone_from(&self.root);
                    continue;
                },
                Step::Parent => {
                    if resolved != self.root {
                        resolved.pop();
                    }
                    continue;
                },
                Step::Child(name) => name,
            };
            resolved.push(name);
            let metadata = match (resolved.symlink_metadata(), missing) {
                (Ok(metadata), _) => metadata,
                (Err(e), Missing::Create(meter)) if e.kind() == ErrorKind::NotFound => {
                    self.check_depth(&resolved)?;
                    meter.count_entry()?;
                    fs::create_dir(&resolved)?;
                    continue;
                },
                (Err(e), _) => return Err(e.into()),
            };
            if metadata.is_symlink() {
                symlinks += 1;
                if symlinks > max_symlinks {
                    return Err(OciError::TooManySymlinks(path.to_owned()));
                }
                let target = resolved.read_link()?;
                resolved.pop();
                pending.extend(steps(&target).rev());
            } else if !metadata.is_dir() && !pending.is_empty() {
                return Err(io::Error::from(ErrorKind::NotADirectory).into());
            }
        }
        Ok(resolved)
    }

    fn check_depth(&self, path: &Path) -> Result<(), OciError> {
        let below = path.strip_prefix(&self.root).unwrap_or(path);
        if below.components().count() > MAX_DEPTH {
            return Err(OciError::TooDeep {
                path: below.to_owned(),
                max: MAX_DEPTH,
            });
        }
        Ok(())
    }
}

/// What a walk does at a directory that is not there.
#[derive(Clone, Copy)]
enum Missing<'a> {
    /// Makes it, and counts it here.
    Create(&'a Meter),
    Refuse,
}

/// One step of a path.
enum Step {
    Root,
    Parent,
    Child(OsString),
}

fn steps(path: &Path) -> impl DoubleEndedIterator<Item = Step> {
    path.components().filter_map(|component| match component {
        Component::Prefix(_) | Component::RootDir => Some(Step::Root),
        Component::CurDir => None,
        Component::ParentDir => Some(Step::Parent),
        Component::Normal(name) => Some(Step::Child(name.to_owned())),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write as _;
    use std::os::unix::fs::{MetadataExt as _, symlink};

    use pretty_assertions::assert_eq;

    use super::*;

    /// An image's root, beside a directory that no path of the image may reach.
    pub(crate) struct Host {
        pub dir: tempfile::TempDir,
        pub root: PathBuf,
        pub outside: PathBuf,
    }

    /// What there is to change about a file or directory.
    #[derive(Debug, PartialEq, Eq)]
    pub(crate) struct Node {
        path: PathBuf,
        inode: u64,
        mode: u32,
        links: u64,
        /// When any of it, its owner included, was last set.
        changed: (i64, i64),
        contents: Option<Vec<u8>>,
    }

    impl Host {
        /// The directory outside holds the names that the tests put in an image,
        /// so a path that leaves the root finds something there to change.
        pub(crate) fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path().canonicalize().unwrap();
            let root = base.join("root");
            let outside = base.join("outside");
            fs::create_dir(&root).unwrap();
            for name in ["", "d", "d/d", "etc", "etc/bencher"] {
                let path = outside.join(name);
                fs::create_dir(&path).unwrap();
                fs::set_permissions(&path, Permissions::from_mode(0o710)).unwrap();
            }
            for name in ["f", "init", "d/f", "d/d/f", "etc/bencher/config.json"] {
                let path = outside.join(name);
                fs::write(&path, "outside").unwrap();
                fs::set_permissions(&path, Permissions::from_mode(0o640)).unwrap();
            }
            Self { dir, root, outside }
        }

        pub(crate) fn rootfs(&self) -> Rootfs {
            Rootfs::open(&self.root).unwrap()
        }

        /// Everything beside the root.
        pub(crate) fn beside(&self) -> Vec<Node> {
            let mut nodes = Vec::new();
            let mut pending = vec![self.dir.path().canonicalize().unwrap()];
            while let Some(dir) = pending.pop() {
                for entry in fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path == self.root {
                        continue;
                    }
                    let metadata = path.symlink_metadata().unwrap();
                    if metadata.is_dir() {
                        pending.push(path.clone());
                    }
                    nodes.push(Node {
                        inode: metadata.ino(),
                        mode: metadata.mode(),
                        links: metadata.nlink(),
                        changed: (metadata.ctime(), metadata.ctime_nsec()),
                        contents: metadata.is_file().then(|| fs::read(&path).unwrap()),
                        path,
                    });
                }
            }
            nodes.sort_by(|a, b| a.path.cmp(&b.path));
            nodes
        }
    }

    #[test]
    fn a_path_resolves_as_it_does_for_a_process_whose_root_is_the_tree() {
        // Kills a walk that follows a link target from the host's root, counts
        // `..` against the written path rather than the real one, or climbs over
        // the root.
        let host = Host::new();
        let Host { root, outside, .. } = &host;
        fs::create_dir_all(root.join("usr/bin")).unwrap();
        fs::write(root.join("usr/bin/tool"), "tool").unwrap();
        symlink("/usr/bin", root.join("bin")).unwrap();
        symlink("usr", root.join("u")).unwrap();
        symlink("../bin/tool", root.join("usr/tool")).unwrap();
        symlink("../../../../usr", root.join("usr/climb")).unwrap();
        symlink("/", root.join("usr/top")).unwrap();
        symlink(outside, root.join("out")).unwrap();
        symlink("../outside", root.join("up")).unwrap();
        let rootfs = host.rootfs();

        let tool = root.join("usr/bin/tool");
        for path in [
            "usr/bin/tool",
            "/usr/bin/tool",
            "./usr//bin/tool/",
            "bin/tool",
            "u/bin/tool",
            "usr/tool",
            "usr/climb/bin/tool",
            "usr/top/bin/tool",
            "u/top/u/top/bin/tool",
            "../../usr/bin/tool",
            "bin/../bin/tool",
        ] {
            let resolved = rootfs.resolve(Path::new(path), 8);
            assert_eq!(resolved.unwrap(), tool, "{path}");
        }
        assert_eq!(rootfs.resolve(Path::new("/"), 0).unwrap(), *root);
        assert_eq!(rootfs.resolve(Path::new("usr/top"), 1).unwrap(), *root);
        for path in ["out", "out/f", "up", "up/f", "usr/missing"] {
            let resolved = rootfs.resolve(Path::new(path), 8);
            assert!(
                matches!(&resolved, Err(OciError::Io(e)) if e.kind() == ErrorKind::NotFound),
                "{path}: {resolved:?}"
            );
        }
        let resolved = rootfs.resolve(Path::new("usr/bin/tool/../tool"), 8);
        assert!(
            matches!(&resolved, Err(OciError::Io(e)) if e.kind() == ErrorKind::NotADirectory),
            "{resolved:?}"
        );
    }

    #[test]
    fn the_root_is_a_real_path_even_when_opened_through_a_link() {
        let host = Host::new();
        let link = host.dir.path().join("link");
        symlink(&host.root, &link).unwrap();

        assert_eq!(Rootfs::open(&link).unwrap().path(), host.root);
    }

    #[test]
    fn a_path_passes_as_many_links_as_allowed_and_no_more() {
        // Kills a limit that is off by one, and a loop that never ends.
        let host = Host::new();
        fs::write(host.root.join("0"), "end").unwrap();
        for n in 1..=3 {
            symlink((n - 1).to_string(), host.root.join(n.to_string())).unwrap();
        }
        symlink("loop", host.root.join("loop")).unwrap();
        let rootfs = host.rootfs();

        let end = rootfs.resolve(Path::new("3"), 3).unwrap();
        assert_eq!(end, host.root.join("0"));
        for (path, max) in [("3", 2), ("loop", 40)] {
            let resolved = rootfs.resolve(Path::new(path), max);
            assert!(
                matches!(resolved, Err(OciError::TooManySymlinks(_))),
                "{path}: {resolved:?}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_link_target_that_is_not_utf_8_is_followed() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let host = Host::new();
        let name = OsStr::from_bytes(b"\xff");
        fs::create_dir(host.root.join(name)).unwrap();
        symlink(name, host.root.join("l")).unwrap();

        let resolved = host.rootfs().resolve(Path::new("l"), 1).unwrap();
        assert_eq!(resolved, host.root.join(name));
    }

    #[test]
    fn a_file_is_created_in_the_tree_whatever_the_image_put_on_its_path() {
        // Kills a write that follows a link at any component of its path, one
        // through a file shared with another name, and one that keeps the mode
        // of what it replaces.
        const CONFIG: &str = "etc/bencher/config.json";
        type Plant = fn(&Host);
        let plants: [(&str, Plant); 8] = [
            ("nothing", |_host| {}),
            ("a link to a file", |host| {
                fs::create_dir_all(host.root.join("etc/bencher")).unwrap();
                symlink(host.outside.join("f"), host.root.join(CONFIG)).unwrap();
            }),
            ("a dangling link", |host| {
                fs::create_dir_all(host.root.join("etc/bencher")).unwrap();
                symlink("../../../outside/new", host.root.join(CONFIG)).unwrap();
            }),
            ("a hard link", |host| {
                fs::create_dir_all(host.root.join("etc/bencher")).unwrap();
                fs::hard_link(host.root.join("kept"), host.root.join(CONFIG)).unwrap();
            }),
            ("a file with a mode of its own", |host| {
                fs::create_dir_all(host.root.join("etc/bencher")).unwrap();
                fs::write(host.root.join(CONFIG), "image").unwrap();
                fs::set_permissions(host.root.join(CONFIG), Permissions::from_mode(0o4777))
                    .unwrap();
            }),
            ("an absolute link at etc", |host| {
                symlink(host.outside.join("etc"), host.root.join("etc")).unwrap();
            }),
            ("a relative link at etc", |host| {
                symlink("../outside/etc", host.root.join("etc")).unwrap();
            }),
            ("a link at etc/bencher", |host| {
                fs::create_dir(host.root.join("etc")).unwrap();
                symlink(
                    host.outside.join("etc/bencher"),
                    host.root.join("etc/bencher"),
                )
                .unwrap();
            }),
        ];
        for (plant, put) in plants {
            let host = Host::new();
            fs::write(host.root.join("kept"), "kept").unwrap();
            put(&host);
            let before = host.beside();
            let rootfs = host.rootfs();

            rootfs
                .create_file(Path::new(CONFIG), 0o644)
                .unwrap()
                .write_all(b"config")
                .unwrap();

            assert_eq!(host.beside(), before, "{plant}");
            let kept = fs::read_to_string(host.root.join("kept")).unwrap();
            assert_eq!(kept, "kept", "{plant}");
            let config = rootfs.resolve(Path::new(CONFIG), 8).unwrap();
            assert_eq!(fs::read_to_string(&config).unwrap(), "config", "{plant}");
            let metadata = config.symlink_metadata().unwrap();
            assert_eq!(metadata.mode() & 0o7777, 0o644, "{plant}");
            assert_eq!(metadata.nlink(), 1, "{plant}");
        }
    }

    #[test]
    fn a_file_never_replaces_a_directory() {
        let host = Host::new();
        fs::create_dir(host.root.join("init")).unwrap();

        let created = host.rootfs().create_file(Path::new("init"), 0o755);

        assert!(
            matches!(&created, Err(OciError::Io(e)) if e.kind() == ErrorKind::AlreadyExists),
            "{created:?}"
        );
        assert!(host.root.join("init").is_dir());
    }
}
