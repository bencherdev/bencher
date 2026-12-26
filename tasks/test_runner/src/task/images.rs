//! The images that the scenarios run, and those that they build on.

use std::collections::BTreeSet;
use std::fs;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use camino::Utf8PathBuf;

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
];

/// The empty base that is part of Docker, so no registry has it.
const EMPTY_BASE: &str = "scratch";

impl BaseImage {
    /// Its layout is what a build gets in the place of the image, since a build may still ask the registry
    /// about an image in Docker's store.
    fn target(&self) -> Target {
        Target {
            name: format!("base-{}", self.name.replace(['/', ':', '.'], "-")),
            dockerfile: format!("FROM {}\n", self.pinned),
            bases: Vec::new(),
        }
    }
}

/// An image to build.
struct Target {
    /// Of the image's layout too.
    name: String,
    dockerfile: String,
    /// The images that it builds on, fetched already.
    bases: Vec<&'static BaseImage>,
}

impl Target {
    /// With its Dockerfile alone, which is not in the bake file, since that has a syntax of its own for `${`.
    fn context_dir(&self) -> Utf8PathBuf {
        images_dir().join(format!("build-{}", self.name))
    }

    /// Its part of a bake file. Docker writes an OCI Image Layout (with `oci-layout`, `index.json`, and
    /// `blobs/sha256/`), since the runner's parser does not read what `docker save` writes.
    fn definition(&self) -> serde_json::Value {
        let contexts: serde_json::Map<_, _> = self
            .bases
            .iter()
            .map(|base| {
                let layout = layout_dir(&base.target().name);
                (
                    base.name.to_owned(),
                    format!("oci-layout://{layout}").into(),
                )
            })
            .collect();
        serde_json::json!({
            "context": self.context_dir(),
            "contexts": contexts,
            "output": [format!("type=oci,tar=false,dest={}", layout_dir(&self.name))],
        })
    }
}

/// Outside of the work directory, since every lane reads them.
pub(super) fn images_dir() -> Utf8PathBuf {
    super::output_dir().join("images")
}

fn layout_dir(name: &str) -> Utf8PathBuf {
    images_dir().join(name)
}

/// Build the image of each of `dockerfiles`, all before the first scenario, so that no build takes CPU time
/// from one. The images that they build on are fetched first, so that no build asks a registry.
pub(super) fn build_images<'d>(dockerfiles: impl IntoIterator<Item = &'d str>) -> Result<()> {
    drop(fs::remove_dir_all(images_dir()));
    let dockerfiles: BTreeSet<_> = dockerfiles.into_iter().collect();
    let mut bases = BTreeSet::new();
    for dockerfile in &dockerfiles {
        bases.extend(base_images(dockerfile)?);
    }
    println!("Fetching {} base images...", bases.len());
    let bases: Vec<_> = bases.into_iter().map(BaseImage::target).collect();
    until_final(RETRY_AFTER, || bake(&bases))?;
    println!("Building {} images...", dockerfiles.len());
    let images: Vec<_> = dockerfiles
        .into_iter()
        .map(|dockerfile| {
            Ok(Target {
                name: image_name(dockerfile),
                dockerfile: dockerfile.to_owned(),
                bases: base_images(dockerfile)?,
            })
        })
        .collect::<Result<_>>()?;
    bake(&images)?;
    // A runner flushes the whole file system before it boots a VM, and would wait for these too.
    let synced = Command::new("sync").status()?;
    ensure!(synced.success(), "sync failed: {synced}");
    Ok(())
}

/// Builds all of `targets` with 1 command, which costs far less than a command for each.
fn bake(targets: &[Target]) -> Result<()> {
    for target in targets {
        // What an earlier try left, which Docker would add to.
        drop(fs::remove_dir_all(layout_dir(&target.name)));
        let dir = target.context_dir();
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("Dockerfile"), &target.dockerfile)?;
    }
    let names: Vec<_> = targets.iter().map(|target| &target.name).collect();
    let definitions: serde_json::Map<_, _> = targets
        .iter()
        .map(|target| (target.name.clone(), target.definition()))
        .collect();
    let file = images_dir().join("bake.json");
    let bake = serde_json::json!({
        "group": { "default": { "targets": names } },
        "target": definitions,
    });
    fs::write(&file, bake.to_string())?;
    let output = Command::new("docker")
        .args(["buildx", "bake", "--file", file.as_str()])
        .current_dir(images_dir())
        .output()?;
    if !output.status.success() {
        bail!(
            "docker buildx bake failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

pub(super) fn remove_images() {
    drop(fs::remove_dir_all(images_dir()));
}

/// Where [`build_images`] leaves the image of `dockerfile`.
pub(super) fn image_of(dockerfile: &str) -> Utf8PathBuf {
    layout_dir(&image_name(dockerfile))
}

fn image_name(dockerfile: &str) -> String {
    let mut hasher = DefaultHasher::new();
    dockerfile.hash(&mut hasher);
    format!("image-{:016x}", hasher.finish())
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
