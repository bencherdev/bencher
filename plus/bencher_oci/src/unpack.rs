//! Full OCI image unpacking.

use camino::Utf8Path;

use crate::error::OciError;
use crate::image::{detect_layer_media_type, get_manifest, parse_index, parse_oci_layout};
use crate::layer::extract_layer;
use crate::store::BlobStore;

/// Unpack an OCI image to a directory.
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
pub fn unpack(image_dir: &Utf8Path, target_dir: &Utf8Path) -> Result<(), OciError> {
    unpack_with_store(image_dir, &BlobStore::of_layout(image_dir), target_dir)
}

/// Like [`unpack`], but the layers come from `store`, while the index and
/// manifests stay in `image_dir`.
pub fn unpack_with_store(
    image_dir: &Utf8Path,
    store: &BlobStore,
    target_dir: &Utf8Path,
) -> Result<(), OciError> {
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

    // Extract layers in order
    for (layer, blob_path) in layers {
        let compression = detect_layer_media_type(layer.media_type())?;

        extract_layer(&blob_path, target_dir, compression)?;
    }

    Ok(())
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
    use camino::Utf8Path;
    use hegel::{TestCase, generators as gs};

    use super::verify_digest;
    use crate::digest::tests::{algorithms, bytes, expected};
    use crate::error::OciError;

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
