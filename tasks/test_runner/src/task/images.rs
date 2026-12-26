//! The images that the scenarios run, and those that they build on.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use camino::{Utf8Path, Utf8PathBuf};

/// An image that a scenario's Dockerfile may name in a `FROM`, and the one that its build gets.
///
/// Pinned, so that a new release of one never fails a scenario that no change of ours touched.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BaseImage {
    name: &'static str,
    pinned: &'static str,
}

const BASE_IMAGES: &[BaseImage] = &[
    BaseImage {
        name: "busybox",
        pinned: "busybox:1.38.0@sha256:850f8d5ddea5167d5818f023fbbf809d9dcffc9d3c844e597e26b27b401ab7d5",
    },
    BaseImage {
        name: "busybox:musl",
        pinned: "busybox:1.38.0-musl@sha256:d08c8fa1bd2ff48a2e28bab531d5076edf66eed42730a526557206210ebe529c",
    },
    // Both have a C compiler too, so no build installs a package.
    BaseImage {
        name: "rust:alpine",
        pinned: "rust:1.100.1-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32",
    },
    BaseImage {
        name: "rust:slim-bookworm",
        pinned: "rust:1.100.1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a",
    },
    BaseImage {
        name: "gcr.io/distroless/cc-debian12",
        pinned: "gcr.io/distroless/cc-debian12@sha256:e5d81ddde149641e2a9ba55be4545bc125c67de07508b03ba4c22e6eb0ded5aa",
    },
    BaseImage {
        name: "ghcr.io/bencherdev/bencher",
        pinned: "ghcr.io/bencherdev/bencher:v0.6.22@sha256:924c544d005ad5a7d03f346e57b8c11f66abe54f4c3df8fcb42608edd15d2204",
    },
];

/// The empty base that is part of Docker, so no registry has it.
const EMPTY_BASE: &str = "scratch";

impl BaseImage {
    fn fetch(&self) -> Result<()> {
        let dir = base_images_dir();
        until_final(RETRY_AFTER, || {
            build_layout(
                &dir,
                &self.dir_name(),
                &format!("FROM {}\n", self.pinned),
                &[],
            )
        })
        .with_context(|| format!("Failed to fetch {}", self.pinned))?;
        Ok(())
    }

    /// The value of a `--build-context` that puts the fetched copy in the place of the image.
    ///
    /// A layout, since a build may still ask the registry about an image in Docker's store.
    fn build_context(&self) -> String {
        let layout = layout_dir(&base_images_dir(), &self.dir_name());
        format!("{}=oci-layout://{layout}", self.name)
    }

    fn dir_name(&self) -> String {
        self.name.replace(['/', ':'], "-")
    }
}

/// Apart from the scenarios' own images, which each scenario that passes clears.
fn base_images_dir() -> Utf8PathBuf {
    super::work_dir().join("base-images")
}

/// Fetch every image that `dockerfiles` build on, so that no later build asks a registry.
pub(super) fn fetch_base_images<'d>(dockerfiles: impl IntoIterator<Item = &'d str>) -> Result<()> {
    let mut images = BTreeSet::new();
    for dockerfile in dockerfiles {
        images.extend(base_images(dockerfile)?);
    }
    let (sender, results) = mpsc::sync_channel(images.len());
    std::thread::scope(|scope| {
        for image in images {
            let sender = sender.clone();
            scope.spawn(move || sender.send(image.fetch()));
        }
    });
    drop(sender);
    results.into_iter().collect()
}

pub(super) fn remove_base_images() {
    drop(fs::remove_dir_all(base_images_dir()));
}

/// The images that `dockerfile` builds on, without its own stages.
fn base_images(dockerfile: &str) -> Result<Vec<&'static BaseImage>> {
    let mut stages = Vec::new();
    let mut images = Vec::new();
    for from in dockerfile
        .lines()
        .filter_map(|line| line.strip_prefix("FROM "))
    {
        let mut words = from.split_whitespace();
        let name = words.next().context("A `FROM` names no image")?;
        if name != EMPTY_BASE && !stages.contains(&name) {
            let image = BASE_IMAGES
                .iter()
                .find(|image| image.name == name)
                .with_context(|| format!("{name} is not one of the pinned base images"))?;
            images.push(image);
        }
        stages.extend(words.nth(1));
    }
    Ok(images)
}

/// Build `dockerfile` on the fetched base images, as an OCI Image Layout in `dir`.
pub(super) fn build_image(dir: &Utf8Path, name: &str, dockerfile: &str) -> Result<Utf8PathBuf> {
    let contexts: Vec<_> = base_images(dockerfile)?
        .into_iter()
        .map(BaseImage::build_context)
        .collect();
    build_layout(dir, name, dockerfile, &contexts)
}

/// Uses `docker buildx build --output type=oci` to produce a proper OCI Image
/// Layout directory (with `oci-layout`, `index.json`, and `blobs/sha256/`).
/// Plain `docker save` produces a Docker archive format which is incompatible
/// with the runner's OCI parser.
fn build_layout(
    dir: &Utf8Path,
    name: &str,
    dockerfile: &str,
    contexts: &[String],
) -> Result<Utf8PathBuf> {
    let build_dir = dir.join(format!("build-{name}"));
    drop(fs::remove_dir_all(&build_dir));
    fs::create_dir_all(&build_dir)?;
    fs::write(build_dir.join("Dockerfile"), dockerfile)?;

    let oci_dir = layout_dir(dir, name);
    drop(fs::remove_dir_all(&oci_dir));

    let output = Command::new("docker")
        .args(["buildx", "build", "--output"])
        .arg(format!("type=oci,tar=false,dest={oci_dir}"))
        .args(
            contexts
                .iter()
                .flat_map(|context| ["--build-context", context]),
        )
        .arg(".")
        .current_dir(&build_dir)
        .output()?;
    if !output.status.success() {
        bail!(
            "docker buildx build failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    drop(fs::remove_dir_all(&build_dir));
    Ok(oci_dir)
}

fn layout_dir(dir: &Utf8Path, name: &str) -> Utf8PathBuf {
    dir.join(format!("oci-{name}"))
}

/// Longer in all than a registry's short outage.
const RETRY_AFTER: &[Duration] = &[
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
];

/// Run `fetch` again after each of `waits` while it fails, unless its error says that the image is not
/// there to fetch.
fn until_final<T>(waits: &[Duration], mut fetch: impl FnMut() -> Result<T>) -> Result<T> {
    for wait in waits {
        match fetch() {
            Err(error) if !is_missing(&error.to_string()) => {
                println!("Trying again in {} s: {error}", wait.as_secs());
                std::thread::sleep(*wait);
            },
            last => return last,
        }
    }
    fetch()
}

fn is_missing(error: &str) -> bool {
    error.trim_end().ends_with(": not found") || error.contains("pull access denied")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{BASE_IMAGES, base_images, until_final};

    const BAD_GATEWAY: &str = "ERROR: failed to build: failed to solve: busybox: failed to resolve source metadata for docker.io/library/busybox:latest: unexpected status from HEAD request to https://registry-1.docker.io/v2/library/busybox/manifests/latest: 502 Bad Gateway\n";
    const NOT_FOUND: &str = "ERROR: failed to build: failed to solve: busybox:0: failed to resolve source metadata for docker.io/library/busybox:0: docker.io/library/busybox:0: not found\n";
    const DENIED: &str = "ERROR: failed to build: failed to solve: busybo/x: failed to resolve source metadata for docker.io/busybo/x:latest: pull access denied, repository does not exist or may require authorization: server message: insufficient_scope: authorization failed\n";

    /// How often a fetch with these answers runs, and whether it succeeds.
    fn fetches(answers: &[Result<(), &str>]) -> (usize, bool) {
        let mut fetched = 0;
        let result = until_final(&[Duration::ZERO; 2], || {
            let answer = answers.get(fetched).copied();
            fetched += 1;
            answer
                .unwrap()
                .map_err(|error| anyhow::anyhow!(error.to_owned()))
        });
        (fetched, result.is_ok())
    }

    #[test]
    fn a_registry_that_fails_is_asked_again() {
        assert_eq!(
            fetches(&[Err(BAD_GATEWAY), Err(BAD_GATEWAY), Ok(())]),
            (3, true)
        );
        assert_eq!(fetches(&[Err(BAD_GATEWAY); 3]), (3, false));
    }

    #[test]
    fn an_image_that_is_not_there_is_asked_for_once() {
        assert_eq!(fetches(&[Err(NOT_FOUND)]), (1, false));
        assert_eq!(fetches(&[Err(DENIED)]), (1, false));
    }

    #[test]
    fn a_stage_is_no_base_image() {
        let images = base_images(
            "FROM rust:alpine AS build\nRUN true\nFROM build AS more\nFROM busybox:musl\nCOPY --from=more /a /a",
        )
        .unwrap();
        let names: Vec<_> = images.iter().map(|image| image.name).collect();
        assert_eq!(names, ["rust:alpine", "busybox:musl"]);
    }

    #[test]
    fn the_empty_base_is_not_fetched() {
        let images = base_images(
            "FROM busybox:musl AS layout\nRUN true\nFROM scratch\nCOPY --from=layout /a /a",
        )
        .unwrap();
        let names: Vec<_> = images.iter().map(|image| image.name).collect();
        assert_eq!(names, ["busybox:musl"]);
    }

    #[test]
    fn an_image_without_a_pin_is_refused() {
        base_images("FROM busybox:latest").unwrap_err();
        for image in BASE_IMAGES {
            assert!(image.pinned.contains("@sha256:"), "{}", image.pinned);
        }
    }
}
