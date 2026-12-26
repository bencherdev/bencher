//! Full OCI image unpacking.

use camino::Utf8Path;

use crate::error::OciError;
use crate::image::{detect_layer_media_type, get_manifest, parse_index, parse_oci_layout};
use crate::layer::extract_layer;
use crate::limits::{LayersLimit, Meter};
use crate::rootfs::Rootfs;
use crate::store::BlobStore;

/// Unpack an OCI image to a directory, whose tree it returns.
///
/// This function:
/// 1. Validates the OCI layout
/// 2. Parses the image index and manifest
/// 3. Extracts all layers in order
///
/// # Arguments
///
/// * `image_dir` - Path to the OCI image directory (containing oci-layout, index.json, blobs/)
/// * `target_dir` - Directory to unpack the image to
///
/// # Example
///
/// ```ignore
/// use camino::Utf8Path;
/// use bencher_oci::unpack;
///
/// unpack(
///     Utf8Path::new("/path/to/oci-image"),
///     Utf8Path::new("/path/to/rootfs"),
/// )?;
/// ```
pub fn unpack(image_dir: &Utf8Path, target_dir: &Utf8Path) -> Result<Rootfs, OciError> {
    unpack_with_store(
        image_dir,
        &BlobStore::of_layout(image_dir),
        target_dir,
        None,
        &|| false,
    )
}

/// Like [`unpack`], but the layers come from `store`, while the index and
/// manifests stay in `image_dir`, and all layers together hold at most `limit`.
///
/// Ends with [`OciError::Stopped`] soon after `should_stop` first says so, from
/// when on it must say so for good, and leaves what it unpacked to the caller.
pub fn unpack_with_store(
    image_dir: &Utf8Path,
    store: &BlobStore,
    target_dir: &Utf8Path,
    limit: Option<LayersLimit>,
    should_stop: &dyn Fn() -> bool,
) -> Result<Rootfs, OciError> {
    // Validate OCI layout
    parse_oci_layout(image_dir)?;

    // Parse image index
    let index = parse_index(image_dir)?;

    // Get the manifest
    let manifest = get_manifest(image_dir, &index)?;

    // Every layer's digest is parsed before anything is written.
    let layers = manifest
        .manifest
        .layers()
        .iter()
        .map(|layer| Ok((layer, store.blob_path(layer.digest().as_ref())?)))
        .collect::<Result<Vec<_>, OciError>>()?;

    // Create target directory
    std::fs::create_dir_all(target_dir)?;
    let rootfs = Rootfs::open(target_dir.as_std_path())?;

    // Extract layers in order
    let meter = Meter::new(limit);
    for (layer, blob_path) in layers {
        let compression = detect_layer_media_type(layer.media_type())?;

        extract_layer(&blob_path, &rootfs, compression, &meter, should_stop).map_err(|e| {
            // A stop or a limit fails a read, which `tar` reports as an error of its own.
            if should_stop() {
                OciError::Stopped
            } else {
                meter.refusal().map_or(e, OciError::from)
            }
        })?;
    }

    Ok(rootfs)
}

/// Verify a blob's digest.
pub fn verify_digest(blob_path: &Utf8Path, expected_digest: &str) -> Result<(), OciError> {
    use std::io::Read as _;

    let parsed = crate::digest::parse_digest(expected_digest)?;

    let mut file = std::fs::File::open(blob_path)?;
    let mut hasher = crate::digest::DigestHasher::from_algorithm(parsed.algorithm())?;
    let mut buffer = [0u8; 8192];

    loop {
        let bytes_read = file.read(&mut buffer)?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(buffer.get(..bytes_read).unwrap_or_default());
    }

    let actual_digest = hasher.finalize();

    if actual_digest != expected_digest {
        return Err(OciError::DigestMismatch {
            expected: expected_digest.to_owned(),
            actual: actual_digest,
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Read as _;

    use camino::{Utf8Path, Utf8PathBuf};
    use hegel::{TestCase, generators as gs};

    use super::verify_digest;
    use crate::digest::tests::{algorithms, bytes, expected};
    use crate::error::OciError;
    use crate::limits::{LayersLimit, UnpackError};
    use crate::rootfs::Rootfs;
    use crate::store::BlobStore;

    /// For an image with no limit on its layers.
    fn unpack_with_store(
        image: &Utf8Path,
        store: &BlobStore,
        tree: &Utf8Path,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<Rootfs, OciError> {
        super::unpack_with_store(image, store, tree, None, should_stop)
    }

    #[test]
    fn an_image_with_a_digest_the_store_cannot_verify_unpacks_nothing() {
        // Kills an unpack that makes its target, or extracts a layer, before
        // it refuses a layer digest of an algorithm the store does not hash
        // with, though the image layout itself takes it.
        use sha2::{Digest as _, Sha256};

        let dir = tempfile::tempdir().unwrap();
        let image = Utf8Path::from_path(dir.path()).unwrap().join("image");
        let blobs = image.join("blobs").join("sha256");
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::write(
            image.join("oci-layout"),
            r#"{"imageLayoutVersion":"1.0.0"}"#,
        )
        .unwrap();
        let put = |bytes: &[u8]| {
            let hex = hex::encode(Sha256::digest(bytes));
            std::fs::write(blobs.join(&hex), bytes).unwrap();
            format!("sha256:{hex}")
        };
        let config = br#"{"architecture":"amd64","os":"linux"}"#;
        let layer = "application/vnd.oci.image.layer.v1.tar";
        let manifest = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": put(config),
                "size": config.len(),
            },
            "layers": [
                {"mediaType": layer, "digest": put(b""), "size": 0},
                {"mediaType": layer, "digest": format!("sha384:{}", "a".repeat(96)), "size": 0},
            ],
        }))
        .unwrap();
        let index = serde_json::json!({
            "schemaVersion": 2,
            "manifests": [{
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": put(&manifest),
                "size": manifest.len(),
            }],
        });
        std::fs::write(image.join("index.json"), index.to_string()).unwrap();
        let target = Utf8Path::from_path(dir.path()).unwrap().join("rootfs");

        let result = super::unpack(&image, &target);

        assert!(
            matches!(result, Err(OciError::InvalidReference(_))),
            "{result:?}"
        );
        assert!(!target.exists());
    }

    #[test]
    fn a_stop_in_a_layer_ends_the_unpacking_there_and_leaves_the_layer_whole() {
        // Kills an unpacking that looks for a stop only between layers or files,
        // or only as it reads the layer's compressed bytes, a few of which hold
        // a large file, and one that harms the layer for the next.
        const LEN: u64 = 64 << 20;
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let mut layer = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        append(&mut layer, "large", LEN);
        let layer = layer.into_inner().unwrap().finish().unwrap();
        let image = image_of(
            dir,
            "application/vnd.oci.image.layer.v1.tar+gzip",
            &[&layer],
        );
        let store = BlobStore::of_layout(&image);
        let part = dir.join("part");
        let large = part.join("large");
        let has_begun = || large.metadata().is_ok_and(|large| large.len() > 0);

        let result = unpack_with_store(&image, &store, &part, &has_begun);

        assert!(matches!(result, Err(OciError::Stopped)), "{result:?}");
        let len = large.metadata().unwrap().len();
        assert!(len < 1 << 20, "{len} bytes of the file were written");
        let whole = dir.join("whole");
        unpack_with_store(&image, &store, &whole, &|| false).unwrap();
        assert_eq!(whole.join("large").metadata().unwrap().len(), LEN);
    }

    #[test]
    fn a_stop_ends_the_unpacking_between_2_hard_links() {
        // Kills a stop that is seen only while a layer is read, since the links
        // that come before their file are all made after that.
        for is_file_first in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let dir = Utf8Path::from_path(dir.path()).unwrap();
            let mut layer = tar::Builder::new(Vec::new());
            if is_file_first {
                append(&mut layer, "file", 1);
            }
            for link in ["first", "second"] {
                append_hard_link(&mut layer, link, "file");
            }
            if !is_file_first {
                append(&mut layer, "file", 1);
            }
            let image = image_of(dir, TAR, &[&layer.into_inner().unwrap()]);
            let tree = dir.join("tree");

            let result = unpack_with_store(&image, &BlobStore::of_layout(&image), &tree, &|| {
                tree.join("first").exists()
            });

            assert!(
                matches!(result, Err(OciError::Stopped)),
                "file first: {is_file_first}: {result:?}"
            );
            assert!(!tree.join("second").exists(), "file first: {is_file_first}");
        }
    }

    #[test]
    fn a_stop_ends_the_look_for_hard_links_whose_names_are_taken() {
        // Kills a stop that is not seen once a layer is read and before the first
        // of its links is made, since each link's name is looked up in between.
        const LINKS: usize = 64;
        // More than the last file and the end of the layer ask for.
        const ASKED: usize = 32;
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let mut layer = tar::Builder::new(Vec::new());
        for n in 0..LINKS {
            append_hard_link(&mut layer, &n.to_string(), "file");
        }
        for n in 0..LINKS {
            append(&mut layer, &n.to_string(), 1);
        }
        append(&mut layer, "file", 1);
        let image = image_of(dir, TAR, &[&layer.into_inner().unwrap()]);
        let tree = dir.join("tree");
        let asked_since = Cell::new(0);

        let result = unpack_with_store(&image, &BlobStore::of_layout(&image), &tree, &|| {
            tree.join("file").exists() && asked_since.replace(asked_since.get() + 1) >= ASKED
        });

        assert!(matches!(result, Err(OciError::Stopped)), "{result:?}");
    }

    #[test]
    fn a_stop_reaches_a_decoder_that_reads_and_gives_nothing() {
        // Kills a stop that is only seen between 2 reads of the unpacked bytes,
        // since blocks that hold none are all taken in by 1 such read.
        const BLOCKS: usize = 1 << 20;
        let gzip_header = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
        let gzip = [&gzip_header[..], &[0, 0, 0, 0xff, 0xff].repeat(BLOCKS)].concat();
        let zstd_header = [0x28, 0xb5, 0x2f, 0xfd, 0, 0x58];
        let zstd = [&zstd_header[..], &[0, 0, 0].repeat(BLOCKS)].concat();
        for (compression, layer) in [("gzip", gzip), ("zstd", zstd)] {
            let dir = tempfile::tempdir().unwrap();
            let dir = Utf8Path::from_path(dir.path()).unwrap();
            let media_type = format!("application/vnd.oci.image.layer.v1.tar+{compression}");
            let image = image_of(dir, &media_type, &[&layer]);
            let asked = Cell::new(0);

            let result = unpack_with_store(
                &image,
                &BlobStore::of_layout(&image),
                &dir.join("tree"),
                &|| asked.replace(asked.get() + 1) >= 8,
            );

            assert!(
                matches!(result, Err(OciError::Stopped)),
                "{compression}: {result:?}"
            );
        }
    }

    #[test]
    fn a_stop_ends_the_modes_of_a_layers_directories_between_2_of_them() {
        // Kills a stop that is not seen between 2 directories, and modes that are
        // set later than their directories come.
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let mut layer = tar::Builder::new(Vec::new());
        for mode in [0o700, 0o750] {
            for path in ["a", "a/b"] {
                append_dir(&mut layer, path, mode);
            }
        }
        let image = image_of(dir, TAR, &[&layer.into_inner().unwrap()]);
        let store = BlobStore::of_layout(&image);
        let mut modes = Vec::new();
        for steps in 0.. {
            let tree = dir.join(format!("tree{steps}"));
            let asked = Cell::new(0);
            let result = unpack_with_store(&image, &store, &tree, &|| {
                asked.replace(asked.get() + 1) >= steps
            });
            modes.push(["a", "a/b"].map(|path| {
                tree.join(path)
                    .metadata()
                    .map_or(0, |dir| dir.permissions().mode() & 0o777)
            }));
            if result.is_ok() {
                break;
            }
        }

        modes.dedup();
        assert_eq!(
            modes,
            [
                [0, 0],
                [0o700, 0],
                [0o700, 0o700],
                [0o750, 0o700],
                [0o750, 0o750],
            ]
        );
    }

    #[test]
    fn a_stop_ends_a_whiteout_between_2_of_its_files() {
        // Kills a whiteout that removes a whole tree once it has begun.
        const FILES: usize = 4;
        let mut below = tar::Builder::new(Vec::new());
        for n in 0..FILES {
            append(&mut below, &format!("d/e/{n}"), 1);
        }
        let below = below.into_inner().unwrap();
        for whiteout in [".wh.d", "d/.wh.e", "d/.wh..wh..opq", "d/e/.wh..wh..opq"] {
            let dir = tempfile::tempdir().unwrap();
            let dir = Utf8Path::from_path(dir.path()).unwrap();
            let mut above = tar::Builder::new(Vec::new());
            append(&mut above, whiteout, 0);
            let image = image_of(dir, TAR, &[&below, &above.into_inner().unwrap()]);
            let store = BlobStore::of_layout(&image);
            let mut left = Vec::new();
            for steps in 0.. {
                let tree = dir.join(format!("tree{steps}"));
                let asked = Cell::new(0);
                let result = unpack_with_store(&image, &store, &tree, &|| {
                    asked.replace(asked.get() + 1) >= steps
                });
                left.push(
                    std::fs::read_dir(tree.join("d/e"))
                        .map_or(0, |files| files.map(Result::unwrap).count()),
                );
                if let Err(e) = result {
                    assert!(matches!(e, OciError::Stopped), "{whiteout}: {e}");
                } else {
                    break;
                }
            }

            left.dedup();
            assert_eq!(left, [0, 1, 2, 3, 4, 3, 2, 1, 0], "{whiteout}");
        }
    }

    #[test]
    fn a_whiteout_removes_a_link_and_not_what_it_leads_to() {
        // Kills a removal that goes through the links of the tree it removes.
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let mut below = tar::Builder::new(Vec::new());
        append(&mut below, "kept/file", 1);
        append_dir(&mut below, "gone", 0o755);
        for link in ["gone/link", "link"] {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            let target = if link == "link" { "kept" } else { "../kept" };
            below.append_link(&mut header, link, target).unwrap();
        }
        let mut above = tar::Builder::new(Vec::new());
        for whiteout in [".wh.gone", ".wh.link"] {
            append(&mut above, whiteout, 0);
        }
        let layers = [below, above].map(|layer| layer.into_inner().unwrap());
        let image = image_of(dir, TAR, &[&layers[0], &layers[1]]);
        let tree = dir.join("tree");

        unpack_with_store(&image, &BlobStore::of_layout(&image), &tree, &|| false).unwrap();

        assert!(tree.join("kept/file").exists());
        for gone in ["gone", "link"] {
            assert!(tree.join(gone).symlink_metadata().is_err(), "{gone}");
        }
    }

    #[test]
    fn a_file_with_endless_headers_is_refused_as_they_are_read() {
        // Kills headers that are held in memory and gone over whole however long
        // they are, which no stop can end, and a limit on only 1 kind of them.
        const LEN: u64 = 64 << 20;
        for kind in [
            tar::EntryType::XHeader,
            tar::EntryType::GNULongName,
            tar::EntryType::GNULongLink,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let dir = Utf8Path::from_path(dir.path()).unwrap();
            let mut layer = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::fast(),
            ));
            append(&mut layer, "before", 8 << 20);
            append_kind(&mut layer, kind, LEN);
            append(&mut layer, "file", 1);
            let layer = layer.into_inner().unwrap().finish().unwrap();
            let image = image_of(
                dir,
                "application/vnd.oci.image.layer.v1.tar+gzip",
                &[&layer],
            );
            let tree = dir.join("tree");

            let result = unpack_with_store(&image, &BlobStore::of_layout(&image), &tree, &|| false);

            assert!(
                matches!(result, Err(OciError::HeadersTooLong(_))),
                "{kind:?}: {result:?}"
            );
            assert!(tree.join("before").exists(), "{kind:?}");
        }
    }

    #[test]
    fn only_the_headers_of_a_file_are_bounded() {
        // Kills a bound that counts the data of a file, also of one that is only
        // skipped or that has holes, or the headers of all files together, and one
        // below what Docker takes.
        const LEN: u64 = 8 << 20;
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let sparse = dir.join("sparse");
        let mut file = std::fs::File::create(&sparse).unwrap();
        std::io::copy(&mut std::io::repeat(1).take(LEN), &mut file).unwrap();
        file.set_len(4 * LEN).unwrap();
        let mut layer = tar::Builder::new(Vec::new());
        append(&mut layer, ".wh.skipped", LEN);
        layer.append_path_with_name(&sparse, "sparse").unwrap();
        for n in 0..8 {
            append_kind(&mut layer, tar::EntryType::XHeader, 1 << 20);
            append(&mut layer, &format!("{n}"), LEN);
        }
        let image = image_of(dir, TAR, &[&layer.into_inner().unwrap()]);
        let tree = dir.join("tree");

        unpack_with_store(&image, &BlobStore::of_layout(&image), &tree, &|| false).unwrap();

        let len = |name: &str| tree.join(name).metadata().unwrap().len();
        assert_eq!(len("sparse"), 4 * LEN);
        for n in 0..8 {
            assert_eq!(len(&n.to_string()), LEN);
        }
    }

    #[test]
    fn all_layers_together_hold_what_the_limit_allows_and_no_more() {
        // Kills a limit on each layer, one that is off by one, and one that does
        // not count what a later layer deletes, for an image that lists the same
        // layers again and again.
        const TIMES: usize = 5;
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let layers = [("a/b/f", 5000), (".wh.a", 0)].map(|(path, len)| {
            let mut layer = tar::Builder::new(Vec::new());
            append(&mut layer, path, len);
            layer.into_inner().unwrap()
        });
        let layers = layers.each_ref().map(Vec::as_slice).repeat(TIMES);
        let image = image_of(dir, TAR, &layers);
        // The second block of zeros at the end of a layer is not read.
        let bytes = layers.iter().map(|layer| layer.len() as u64 - 512).sum();
        // The file, its 2 directories, and the whiteout.
        let entries = 4 * TIMES as u64;

        unpack_within(&image, &dir.join("whole"), bytes, entries).unwrap();
        let over_bytes = unpack_within(&image, &dir.join("bytes"), bytes - 1, entries);
        let over_entries = unpack_within(&image, &dir.join("entries"), bytes, entries - 1);

        assert!(
            matches!(over_bytes, Err(OciError::Unpack(UnpackError::TooManyBytes { max })) if max == bytes - 1),
            "{over_bytes:?}"
        );
        assert!(
            matches!(over_entries, Err(OciError::Unpack(UnpackError::TooManyEntries { max })) if max == entries - 1),
            "{over_entries:?}"
        );
    }

    #[test]
    fn a_layer_over_the_limit_is_cut_off_at_it() {
        // Kills a limit that is checked once the file is written, or against the
        // size of the compressed layer.
        const LIMIT: u64 = 2 << 20;
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let mut layer = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        append(&mut layer, "large", 64 << 20);
        let layer = layer.into_inner().unwrap().finish().unwrap();
        assert!((layer.len() as u64) < LIMIT, "{}", layer.len());
        let image = image_of(
            dir,
            "application/vnd.oci.image.layer.v1.tar+gzip",
            &[&layer],
        );
        let tree = dir.join("tree");

        let result = unpack_within(&image, &tree, LIMIT, 64);

        assert!(
            matches!(
                result,
                Err(OciError::Unpack(UnpackError::TooManyBytes { .. }))
            ),
            "{result:?}"
        );
        let written = tree.join("large").metadata().unwrap().len();
        assert!(written <= LIMIT, "{written}");
    }

    #[test]
    fn hard_links_wait_for_their_targets_only_up_to_a_limit() {
        // Kills a layer whose links are all held in memory, whatever they add up
        // to, though each has short enough headers.
        let target = format!("{}f", "./".repeat((2 << 20) - 2048));
        for (links, is_refused) in [(16, false), (17, true)] {
            let dir = tempfile::tempdir().unwrap();
            let dir = Utf8Path::from_path(dir.path()).unwrap();
            let mut below = tar::Builder::new(Vec::new());
            append(&mut below, "f", 1);
            let mut above = tar::Builder::new(Vec::new());
            for n in 0..links {
                // Past the builder's own setter, which shortens such a path.
                let mut long = tar::Header::new_gnu();
                long.set_entry_type(tar::EntryType::GNULongLink);
                long.set_size(target.len() as u64);
                long.set_cksum();
                above.append(&long, target.as_bytes()).unwrap();
                append_hard_link(&mut above, &format!("l{n}"), "f");
            }
            let layers = [below, above].map(|layer| layer.into_inner().unwrap());
            let image = image_of(dir, TAR, &[&layers[0], &layers[1]]);

            let result = unpack_with_store(
                &image,
                &BlobStore::of_layout(&image),
                &dir.join("tree"),
                &|| false,
            );

            let refused = matches!(
                result,
                Err(OciError::Unpack(UnpackError::TooManyWaitingLinks { .. }))
            );
            assert_eq!(refused, is_refused, "{links}: {result:?}");
            assert_eq!(result.is_err(), is_refused, "{links}: {result:?}");
        }
    }

    fn unpack_within(
        image: &Utf8Path,
        tree: &Utf8Path,
        bytes: u64,
        entries: u64,
    ) -> Result<Rootfs, OciError> {
        super::unpack_with_store(
            image,
            &BlobStore::of_layout(image),
            tree,
            Some(LayersLimit { bytes, entries }),
            &|| false,
        )
    }

    const TAR: &str = "application/vnd.oci.image.layer.v1.tar";

    fn append_dir<W: std::io::Write>(layer: &mut tar::Builder<W>, path: &str, mode: u32) {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_mode(mode);
        header.set_size(0);
        layer
            .append_data(&mut header, path, std::io::empty())
            .unwrap();
    }

    fn append_hard_link(layer: &mut tar::Builder<Vec<u8>>, path: &str, target: &str) {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Link);
        header.set_size(0);
        layer.append_link(&mut header, path, target).unwrap();
    }

    /// Appends an extension of the next file's header with `len` bytes.
    fn append_kind<W: std::io::Write>(layer: &mut tar::Builder<W>, kind: tar::EntryType, len: u64) {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(kind);
        header.set_size(len);
        header.set_cksum();
        let key = format!("{len} comment=");
        let value = std::io::repeat(b'a').take(len - key.len() as u64 - 1);
        let data = key.as_bytes().chain(value).chain(&b"\n"[..]);
        layer.append(&header, data).unwrap();
    }

    fn append<W: std::io::Write>(layer: &mut tar::Builder<W>, path: &str, len: u64) {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(len);
        layer
            .append_data(&mut header, path, std::io::repeat(0).take(len))
            .unwrap();
    }

    /// The layout of an image in `dir` with these `layers`.
    fn image_of(dir: &Utf8Path, media_type: &str, layers: &[&[u8]]) -> Utf8PathBuf {
        use sha2::{Digest as _, Sha256};

        let image = dir.join("image");
        let blobs = image.join("blobs").join("sha256");
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::write(
            image.join("oci-layout"),
            r#"{"imageLayoutVersion":"1.0.0"}"#,
        )
        .unwrap();
        let put = |media_type: &str, bytes: &[u8]| {
            let hex = hex::encode(Sha256::digest(bytes));
            std::fs::write(blobs.join(&hex), bytes).unwrap();
            serde_json::json!({
                "mediaType": media_type,
                "digest": format!("sha256:{hex}"),
                "size": bytes.len(),
            })
        };
        let manifest_type = "application/vnd.oci.image.manifest.v1+json";
        let manifest = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": manifest_type,
            "config": put(
                "application/vnd.oci.image.config.v1+json",
                br#"{"architecture":"amd64","os":"linux"}"#,
            ),
            "layers": layers.iter().map(|layer| put(media_type, layer)).collect::<Vec<_>>(),
        });
        let index = serde_json::json!({
            "schemaVersion": 2,
            "manifests": [put(manifest_type, manifest.to_string().as_bytes())],
        });
        std::fs::write(image.join("index.json"), index.to_string()).unwrap();
        image
    }

    #[hegel::test]
    #[hegel::explicit_test_case(algorithm = "sha256", len = 0_usize, seed = 0_u8, at = 0_usize)]
    #[hegel::explicit_test_case(algorithm = "sha512", len = 0_usize, seed = 0_u8, at = 0_usize)]
    #[hegel::explicit_test_case(
        algorithm = "sha256",
        len = 8193_usize,
        seed = 0_u8,
        at = 8192_usize
    )]
    fn property_verifies_a_blob_by_its_digest_alone(tc: TestCase) {
        let algorithm = tc.draw(algorithms());
        let len = tc.draw(gs::integers::<usize>().max_value(3 * 8192));
        let seed = tc.draw(gs::integers::<u8>());
        let at = tc.draw(gs::integers::<usize>().max_value(len));
        let data = bytes(len, seed);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blob");
        std::fs::write(&path, &data).unwrap();
        let path = Utf8Path::from_path(&path).unwrap();

        verify_digest(path, &expected(algorithm, &data)).unwrap();

        // The blob with one byte changed, or one more when it has none there.
        let mut other = data.clone();
        match other.get_mut(at) {
            Some(byte) => *byte = byte.wrapping_add(1),
            None => other.push(seed),
        }
        let err = verify_digest(path, &expected(algorithm, &other)).unwrap_err();
        assert!(
            matches!(&err, OciError::DigestMismatch { actual, .. } if *actual == expected(algorithm, &data)),
            "{err:?}"
        );
    }

    #[test]
    fn verify_digest_unsupported_algorithm() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("blob");
        std::fs::write(&file_path, b"").unwrap();
        let path = Utf8Path::from_path(&file_path).unwrap();

        // md5 is not a valid ImageDigest, so it fails at parse
        verify_digest(path, "md5:d41d8cd98f00b204e9800998ecf8427e").unwrap_err();
    }
}
