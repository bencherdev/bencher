//! Where a download goes: stdout, or a file that appears only once its bytes are checked.
//!
//! The artifact's path is text that whoever stored it chose, so no more than its last part ever
//! names a file, and only a new one in the current directory that a listing shows.

use std::{
    future::ready,
    io::{self, ErrorKind, Write},
};

use bencher_client::ByteStream;
use bencher_json::{ArtifactPath, JsonArtifact};
use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use futures_util::TryStreamExt as _;
use tempfile::{NamedTempFile, PersistError};

use super::{ArtifactError, SizeAndDigest};
use crate::cli_println;

const STDOUT: &str = "-";
const TEMP_PREFIX: &str = ".bencher-artifact-";
const WINDOWS_DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
const WINDOWS_PORTS: [&str; 12] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "\u{b9}", "\u{b2}", "\u{b3}",
];

#[derive(Debug)]
pub enum Target {
    Stdout,
    File {
        path: Utf8PathBuf,
        /// Whether the user named the file, so that it may replace one that exists
        replace: bool,
    },
}

impl Target {
    pub fn new(
        output: Option<&Utf8Path>,
        artifact_path: &ArtifactPath,
    ) -> Result<Self, ArtifactError> {
        let Some(output) = output else {
            return Ok(Self::File {
                path: new_file(artifact_path)?,
                replace: false,
            });
        };
        if output == STDOUT {
            return Ok(Self::Stdout);
        }
        if !ends_in_file_name(output) || output.metadata().is_ok_and(|metadata| !metadata.is_file())
        {
            return Err(ArtifactError::NotFile(output.to_owned()));
        }
        // A rename onto a link would replace the link, and not the file it leads to.
        let path = if output.is_symlink() {
            output
                .canonicalize_utf8()
                .map_err(|err| ArtifactError::Link {
                    path: output.to_owned(),
                    err,
                })?
        } else {
            output.to_owned()
        };
        Ok(Self::File {
            path,
            replace: true,
        })
    }

    pub async fn write(
        self,
        stream: ByteStream,
        artifact: &JsonArtifact,
    ) -> Result<(), ArtifactError> {
        let Self::File { path, replace } = self else {
            return copy(stream, &mut io::stdout(), artifact).await;
        };
        // Dropped on any error, which removes it.
        let mut temp = temp_beside(&path)?;
        copy(stream, temp.as_file_mut(), artifact).await?;
        temp.as_file().sync_all().map_err(ArtifactError::Write)?;
        let renamed = if replace {
            temp.persist(&path)
        } else {
            temp.persist_noclobber(&path)
        };
        match renamed {
            Ok(_file) => {
                cli_println!("{path} ({} bytes)", artifact.size);
                Ok(())
            },
            Err(PersistError { error: err, .. }) => {
                Err(if !replace && err.kind() == ErrorKind::AlreadyExists {
                    ArtifactError::Exists(path)
                } else {
                    ArtifactError::Rename { path, err }
                })
            },
        }
    }
}

/// Whether the path can be that of a file: an empty path and one that ends in a separator cannot.
fn ends_in_file_name(path: &Utf8Path) -> bool {
    path.file_name()
        .is_some_and(|name| path.as_str().ends_with(name))
}

/// The artifact's own file name, for a file that does not exist yet in the current directory.
fn new_file(artifact_path: &ArtifactPath) -> Result<Utf8PathBuf, ArtifactError> {
    let name = artifact_path.file_name();
    if !is_plain_file_name(name) {
        return Err(ArtifactError::FileName(artifact_path.clone()));
    }
    let path = Utf8PathBuf::from(name);
    // A link counts as a file that exists, even a link to nothing.
    match path.symlink_metadata() {
        Ok(_metadata) => Err(ArtifactError::Exists(path)),
        Err(err) => {
            if err.kind() == ErrorKind::NotFound {
                Ok(path)
            } else {
                Err(ArtifactError::Check { path, err })
            }
        },
    }
}

/// Whether the name is that of a file in the current directory, and nothing else, on this system. A
/// hidden file needs its user to name it.
fn is_plain_file_name(name: &str) -> bool {
    let mut components = Utf8Path::new(name).components();
    components.next() == Some(Utf8Component::Normal(name))
        && components.next().is_none()
        && !name.starts_with('.')
        && (cfg!(not(windows)) || is_windows_file_name(name))
}

/// Whether Windows takes the name for a plain file, and not for a device, a file's stream, or
/// another name that it trims this one to.
fn is_windows_file_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_uppercase();
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|port| WINDOWS_PORTS.contains(&port));
    !port
        && !WINDOWS_DEVICES.contains(&stem.as_str())
        && !name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
        && !name.ends_with(['.', ' '])
}

/// A temporary file in the directory of `path`, with the permissions of the file that it replaces
/// there, or else of any new file.
fn temp_beside(path: &Utf8Path) -> Result<NamedTempFile, ArtifactError> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_str().is_empty())
        .unwrap_or(Utf8Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(TEMP_PREFIX);
    let create_error = |err| ArtifactError::Create {
        dir: dir.to_owned(),
        err,
    };
    #[cfg(unix)]
    {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt as _};
        if let Ok(replaced) = path.metadata() {
            // Set after the file is made, as the umask would take from them.
            let permissions = Permissions::from_mode(replaced.permissions().mode() & 0o777);
            let temp = builder.tempfile_in(dir).map_err(create_error)?;
            temp.as_file()
                .set_permissions(permissions)
                .map_err(create_error)?;
            return Ok(temp);
        }
        builder.permissions(Permissions::from_mode(0o666));
    }
    builder.tempfile_in(dir).map_err(create_error)
}

/// Writes the stream as it arrives, and then checks it against the size and the digest that the
/// report states.
async fn copy<W>(
    stream: ByteStream,
    out: &mut W,
    artifact: &JsonArtifact,
) -> Result<(), ArtifactError>
where
    W: Write,
{
    let stated = u64::from(artifact.size);
    let mut received = SizeAndDigest::default();
    stream
        .into_inner()
        .map_err(ArtifactError::Cut)
        .try_for_each(|chunk| {
            received.update(&chunk);
            ready(if received.size() > stated {
                Err(ArtifactError::Longer(stated))
            } else {
                out.write_all(&chunk).map_err(ArtifactError::Write)
            })
        })
        .await?;
    out.flush().map_err(ArtifactError::Write)?;

    let (size, digest) = received.finish().map_err(ArtifactError::ParseDigest)?;
    if size != stated {
        return Err(ArtifactError::Shorter {
            stated,
            received: size,
        });
    }
    if digest != artifact.digest {
        return Err(ArtifactError::Digest {
            stated: artifact.digest.clone(),
            received: digest,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use bencher_client::ByteStream;
    use bencher_json::{
        ArtifactPath, ArtifactUuid, DateTime, JsonArtifact, project::report::Iteration,
    };
    use camino::Utf8Path;
    use futures_util::stream;

    use super::{ArtifactError, SizeAndDigest, Target, is_plain_file_name, is_windows_file_name};

    // Fails if a name that leads out of the current directory, to no file in it, or to a hidden file,
    // which its user did not ask for, is taken.
    #[test]
    fn a_plain_file_name_shows_in_the_directory() {
        for name in ["a.bin", "a.tar.gz", "-", "a b"] {
            assert!(is_plain_file_name(name), "{name}");
        }
        for name in [
            "", ".", "..", "...", ".hidden", "/", "/a", "a/b", "a/", "./a", "a/..",
        ] {
            assert!(!is_plain_file_name(name), "{name}");
        }
    }

    // Fails if a name is taken that Windows opens as a device or a stream of another file, or
    // trims to another name, or if one that only starts like a device is refused.
    #[test]
    fn a_windows_file_name_is_no_device_or_stream() {
        for name in ["a.bin", "console.log", "COM", "com10.txt", "nul-1", "a.nul"] {
            assert!(is_windows_file_name(name), "{name}");
        }
        for name in [
            "nul",
            "NUL.txt",
            "con .log",
            "Com1.bin",
            "lpt\u{b2}",
            "a:b",
            "C:a",
            "a\\b",
            "a?",
            "a.",
            "a ",
        ] {
            assert!(!is_windows_file_name(name), "{name}");
        }
    }

    // Fails if a file that appears during the download is overwritten when the user did not name
    // it, or if the refusal leaves the download's own file behind.
    #[tokio::test]
    async fn a_file_that_appears_during_the_download_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8Path::from_path(dir.path()).unwrap().join("a.bin");
        let target = Target::File {
            path: path.clone(),
            replace: false,
        };
        let appears = path.clone();
        let chunks = stream::once(async move {
            std::fs::write(&appears, b"mine").unwrap();
            Ok(b"theirs".as_slice().into())
        });
        let result = target
            .write(ByteStream::new(Box::pin(chunks)), &artifact(b"theirs"))
            .await;
        assert!(
            matches!(result, Err(ArtifactError::Exists(_))),
            "{result:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"mine");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    fn artifact(data: &[u8]) -> JsonArtifact {
        let mut stated = SizeAndDigest::default();
        stated.update(data);
        let (size, digest) = stated.finish().unwrap();
        let path: ArtifactPath = "a.bin".parse().unwrap();
        JsonArtifact {
            uuid: ArtifactUuid::new(),
            iteration: Iteration(0),
            kind: path.kind(),
            path,
            size: size.try_into().unwrap(),
            digest,
            profile: None,
            created: DateTime::now(),
            evicted: None,
        }
    }
}
