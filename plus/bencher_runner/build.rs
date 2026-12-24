//! Build script for `bencher_runner`.
//!
//! Bundles the `bencher-init`, `bencher-profiler`, `firecracker`, `jailer`, and
//! `vmlinux` binaries for distribution as a single binary.
//!
//! In release builds, binaries are embedded via `include_bytes!`.
//! In debug builds, they are downloaded/cached locally and loaded from disk at runtime.
//!
//! # Build Process
//!
//! For release builds, first build `bencher-init` and `bencher-profiler` for the target:
//! ```sh
//! cargo build --release --target x86_64-unknown-linux-musl -p bencher_init -p bencher_profiler
//! ```
//!
//! Then build `bencher-runner`:
//! ```sh
//! cargo build --release -p bencher_runner --features plus
//! ```
//!
//! # Environment Variable Overrides
//!
//! - `BENCHER_INIT_PATH`: path to a pre-built bencher-init binary
//! - `BENCHER_PROFILER_PATH`: path to a pre-built bencher-profiler binary
//! - `BENCHER_FIRECRACKER_PATH`: path to a pre-built firecracker binary
//! - `BENCHER_JAILER_PATH`: path to a pre-built jailer binary
//! - `BENCHER_KERNEL_PATH`: path to a pre-built vmlinux kernel

#![expect(
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr,
    clippy::unreachable,
    clippy::unwrap_in_result,
    clippy::unwrap_used,
    reason = "build script, not production code"
)]

use std::env;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use rustls::crypto::aws_lc_rs;
use sha2::{Digest as _, Sha256};

/// Default Firecracker version to download.
const DEFAULT_FIRECRACKER_VERSION: &str = "v1.18.0";

/// Default kernel URL to download (per-architecture).
///
/// Uses versioned CI build artifacts from the Firecracker project.
const DEFAULT_KERNEL_URL_X86_64: &str = "https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261105-6ea6634994fa-0/x86_64/vmlinux-6.1.188";
const DEFAULT_KERNEL_URL_AARCH64: &str = "https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261105-6ea6634994fa-0/aarch64/vmlinux-6.1.188";

/// Expected SHA256 hashes for Firecracker `.tgz` archives.
///
/// These MUST be updated whenever `DEFAULT_FIRECRACKER_VERSION` changes.
/// Source: `firecracker-{version}-{arch}.tgz.sha256.txt` from the GitHub release.
const FIRECRACKER_TGZ_SHA256_X86_64: &str =
    "1ac8eec866dd5eea14efecf6323e22b23eea24054545338a5b34bc5bca6623cd";
const FIRECRACKER_TGZ_SHA256_AARCH64: &str =
    "2a6130ff0338901ff9d7fbd73ce046c6b1c6123889dc84a34d678aa53bd0c0c2";

/// Expected SHA256 hashes for vmlinux kernel binaries.
///
/// These MUST be updated whenever `DEFAULT_KERNEL_URL_*` changes.
/// Compute with: `curl -sL <url> | sha256sum`
const KERNEL_SHA256_X86_64: &str =
    "31fe88d6c72b93d5c9c63cca599ccadec49fd35673bbfd04850d6c00ff27f032";
const KERNEL_SHA256_AARCH64: &str =
    "f395ce9859add07c6ccf0e86be2f99a9ad4e3f9ca6f3d34729f4ed7677d6dc96";

fn main() {
    let crypto_provider = aws_lc_rs::default_provider();
    crypto_provider
        .install_default()
        .expect("Failed to install default TLS crypto provider");

    // Only bundle on Linux where we actually use the binaries
    if env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "linux" {
        generate_stub_modules();
        return;
    }

    // Check if plus feature is enabled
    let plus_enabled = env::var("CARGO_FEATURE_PLUS").is_ok();
    if !plus_enabled {
        generate_stub_modules();
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let is_release = env::var("PROFILE").unwrap_or_default() == "release";

    // --- bencher-init and bencher-profiler, which run inside the VM ---
    for (name, package) in [("init", "bencher_init"), ("profiler", "bencher_profiler")] {
        let binary = format!("bencher-{name}");
        let var = format!("BENCHER_{}_PATH", name.to_uppercase());
        let path = find_guest_binary(&binary, &var);
        if is_release {
            let path = path.unwrap_or_else(|| panic!("{binary} binary not found. Build it first with: cargo build --release --target x86_64-unknown-linux-musl -p {package}\nOr set {var} to a pre-built binary.\nThe binary MUST be statically linked (musl) to run inside the Firecracker VM."));
            generate_binary_module(name, &path, is_release, &out_dir);
        } else if let Some(path) = path {
            generate_binary_module(name, &path, is_release, &out_dir);
        } else {
            eprintln!("WARNING: {binary} not found, generating stub module for debug build");
            generate_stub_module(name, &out_dir);
        }
    }

    // --- firecracker and jailer ---
    // One hash-checked release archive holds both, which keeps the VMM and its
    // jailer at the same version across a runner self-update.
    let (firecracker_path, jailer_path) = find_or_download_firecracker_release(&out_dir);
    for (name, path) in [("firecracker", firecracker_path), ("jailer", jailer_path)] {
        if is_release {
            let path = path.unwrap_or_else(|| {
                panic!(
                    "{name} binary not found. Set BENCHER_{}_PATH or ensure download succeeds.",
                    name.to_uppercase()
                )
            });
            generate_binary_module(name, &path, is_release, &out_dir);
        } else if let Some(path) = path {
            generate_binary_module(name, &path, is_release, &out_dir);
        } else {
            eprintln!("WARNING: {name} not found, generating stub module for debug build");
            generate_stub_module(name, &out_dir);
        }
    }

    // --- kernel (vmlinux) ---
    let kernel_path = find_or_download_kernel(&out_dir);
    if is_release {
        let kernel_path = kernel_path.unwrap_or_else(|| {
            panic!("vmlinux kernel not found. Set BENCHER_KERNEL_PATH or ensure download succeeds.")
        });
        generate_binary_module("kernel", &kernel_path, is_release, &out_dir);
    } else if let Some(kernel_path) = kernel_path {
        generate_binary_module("kernel", &kernel_path, is_release, &out_dir);
    } else {
        eprintln!("WARNING: vmlinux kernel not found, generating stub module for debug build");
        generate_stub_module("kernel", &out_dir);
    }

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=BENCHER_INIT_PATH");
    println!("cargo:rerun-if-env-changed=BENCHER_PROFILER_PATH");
    println!("cargo:rerun-if-env-changed=BENCHER_FIRECRACKER_PATH");
    println!("cargo:rerun-if-env-changed=BENCHER_JAILER_PATH");
    println!("cargo:rerun-if-env-changed=BENCHER_KERNEL_PATH");
    println!("cargo:rerun-if-env-changed=PROFILE");
}

// ---------------------------------------------------------------------------
// Binary finders
// ---------------------------------------------------------------------------

/// Find the binary `name`, which runs inside the VM, at the path in the variable `var` or in this
/// workspace's builds.
fn find_guest_binary(name: &str, var: &str) -> Option<PathBuf> {
    // 1. Check explicit env var
    if let Ok(path) = env::var(var) {
        let path = PathBuf::from(path);
        if path.exists() {
            eprintln!("Using {name} from {var}: {}", path.display());
            return Some(path);
        }
    }

    // 2. Check target directory (for workspace builds)
    let profile = env::var("PROFILE").unwrap_or_else(|_| "debug".to_owned());
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    if let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") {
        let manifest_path = PathBuf::from(&manifest_dir);

        // Go up to find the workspace root
        let mut workspace_root = manifest_path;
        while workspace_root.parent().is_some() {
            if workspace_root.join("Cargo.lock").exists() {
                break;
            }
            workspace_root = workspace_root.parent().unwrap().to_path_buf();
        }

        // Prefer musl target (statically linked) over native/gnu (dynamically linked)
        let candidates = [
            workspace_root
                .join("target")
                .join(format!("{target_arch}-unknown-linux-musl"))
                .join(&profile)
                .join(name),
            workspace_root.join("target").join(&profile).join(name),
            workspace_root
                .join("target")
                .join(format!("{target_arch}-unknown-linux-gnu"))
                .join(&profile)
                .join(name),
        ];

        for candidate in candidates {
            if candidate.exists() {
                eprintln!("Found {name} at: {}", candidate.display());
                return Some(candidate);
            }
        }
    }

    eprintln!("{name} binary not found");
    None
}

/// Find or download `(firecracker, jailer)`, extracting both from one
/// hash-checked archive whenever either is missing, since they are a matched pair.
fn find_or_download_firecracker_release(out_dir: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let firecracker_override = binary_path_override("firecracker", "BENCHER_FIRECRACKER_PATH");
    let jailer_override = binary_path_override("jailer", "BENCHER_JAILER_PATH");

    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let arch = match target_arch.as_str() {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => {
            eprintln!("Unsupported architecture for the Firecracker release: {target_arch}");
            return (firecracker_override, jailer_override);
        },
    };
    let expected_hash = match arch {
        "x86_64" => FIRECRACKER_TGZ_SHA256_X86_64,
        "aarch64" => FIRECRACKER_TGZ_SHA256_AARCH64,
        _ => unreachable!(),
    };

    let wanted: Vec<(String, PathBuf)> = ["firecracker", "jailer"]
        .into_iter()
        .zip([&firecracker_override, &jailer_override])
        .filter(|&(_, overridden)| overridden.is_none())
        .map(|(name, _)| {
            (
                format!(
                    "release-{DEFAULT_FIRECRACKER_VERSION}-{arch}/{name}-{DEFAULT_FIRECRACKER_VERSION}-{arch}",
                ),
                cached_binary(out_dir, name, arch, expected_hash),
            )
        })
        .collect();

    if wanted.iter().all(|(_, dest)| dest.exists()) {
        for (_, dest) in &wanted {
            eprintln!("Using cached binary at: {}", dest.display());
        }
    } else {
        let url = format!(
            "https://github.com/firecracker-microvm/firecracker/releases/download/{DEFAULT_FIRECRACKER_VERSION}/firecracker-{DEFAULT_FIRECRACKER_VERSION}-{arch}.tgz",
        );

        eprintln!("Downloading the Firecracker release from: {url}");
        if let Err(e) = download_and_extract_tgz(&url, &wanted, Some(expected_hash)) {
            eprintln!("WARNING: Failed to download/extract the Firecracker release: {e}");
        }
    }

    let resolved = |overridden: Option<PathBuf>, name: &str| {
        overridden.or_else(|| {
            let dest = cached_binary(out_dir, name, arch, expected_hash);
            dest.exists().then_some(dest)
        })
    };

    (
        resolved(firecracker_override, "firecracker"),
        resolved(jailer_override, "jailer"),
    )
}

/// Keyed to the pinned version and archive hash, because `OUT_DIR` outlives an
/// edit to either and a fixed name would keep serving the previous pin.
fn cached_binary(out_dir: &Path, name: &str, arch: &str, archive_sha256: &str) -> PathBuf {
    let key = hash_key(archive_sha256);
    out_dir.join(format!("{name}-{DEFAULT_FIRECRACKER_VERSION}-{arch}-{key}"))
}

/// Enough of a pinned SHA256 to tell pins apart while keeping a cache name readable.
fn hash_key(sha256: &str) -> &str {
    sha256.get(..16).unwrap_or(sha256)
}

fn binary_path_override(name: &str, var: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env::var(var).ok()?);
    if path.exists() {
        eprintln!("Using {name} from {var}: {}", path.display());
        Some(path)
    } else {
        eprintln!("WARNING: {var} set but file not found: {}", path.display());
        None
    }
}

/// Find or download the vmlinux kernel.
///
/// Checks `BENCHER_KERNEL_PATH` env var first, then tries to download
/// from AWS S3 to `OUT_DIR`.
fn find_or_download_kernel(out_dir: &Path) -> Option<PathBuf> {
    // 1. Check explicit env var
    if let Ok(path) = env::var("BENCHER_KERNEL_PATH") {
        let path = PathBuf::from(path);
        if path.exists() {
            eprintln!("Using kernel from BENCHER_KERNEL_PATH: {}", path.display());
            return Some(path);
        }
        eprintln!(
            "WARNING: BENCHER_KERNEL_PATH set but file not found: {}",
            path.display()
        );
    }

    // 2. Download from S3
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let kernel_url = match target_arch.as_str() {
        "x86_64" => DEFAULT_KERNEL_URL_X86_64,
        "aarch64" => DEFAULT_KERNEL_URL_AARCH64,
        _ => {
            eprintln!("Unsupported architecture for kernel: {target_arch}");
            return None;
        },
    };

    let expected_hash = match target_arch.as_str() {
        "x86_64" => KERNEL_SHA256_X86_64,
        "aarch64" => KERNEL_SHA256_AARCH64,
        _ => unreachable!(),
    };

    // Keyed to the kernel hash, so a new `DEFAULT_KERNEL_URL_*` misses the cache.
    let dest = out_dir.join(format!("vmlinux-{}", hash_key(expected_hash)));
    if dest.exists() {
        eprintln!("Using cached vmlinux at: {}", dest.display());
        return Some(dest);
    }

    eprintln!("Downloading vmlinux kernel from: {kernel_url}");
    match download_file(kernel_url, &dest, Some(expected_hash)) {
        Ok(()) => {
            eprintln!("Downloaded vmlinux to: {}", dest.display());
            Some(dest)
        },
        Err(e) => {
            eprintln!("WARNING: Failed to download vmlinux kernel: {e}");
            None
        },
    }
}

/// Download a file from `url` to `dest` using ureq (sync HTTP).
///
/// If `expected_sha256` is provided, the downloaded content is verified before writing.
fn download_file(url: &str, dest: &Path, expected_sha256: Option<&str>) -> Result<(), String> {
    let response = ureq::get(url)
        .call()
        .map_err(|e| format!("HTTP request failed: {e}"))?;

    let mut reader = response.into_body().into_reader();
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read response body: {e}"))?;

    if let Some(expected) = expected_sha256 {
        let hash = Sha256::digest(&bytes);
        let actual = hex::encode(hash);
        if actual != expected {
            return Err(format!(
                "SHA256 mismatch: expected {expected}, got {actual}"
            ));
        }
        eprintln!("SHA256 verified: {expected}");
    }

    fs::write(dest, &bytes).map_err(|e| format!("Failed to write to {}: {e}", dest.display()))?;

    Ok(())
}

/// Download a `.tgz` archive and extract the requested files from it.
///
/// # Arguments
///
/// * `url` - URL of the `.tgz` archive
/// * `wanted` - `(entry_name, dest)` pairs, where `entry_name` is the path of
///   the entry inside the archive (e.g., `release-v1.15.1-x86_64/firecracker-v1.15.1-x86_64`)
/// * `expected_sha256` - If `Some`, verify the archive's SHA256 before extracting
fn download_and_extract_tgz(
    url: &str,
    wanted: &[(String, PathBuf)],
    expected_sha256: Option<&str>,
) -> Result<(), String> {
    let response = ureq::get(url)
        .call()
        .map_err(|e| format!("HTTP request failed: {e}"))?;

    // Read entire archive into memory for hash verification
    let mut archive_bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .read_to_end(&mut archive_bytes)
        .map_err(|e| format!("Failed to read response body: {e}"))?;

    // Verify SHA256 if expected hash is provided
    if let Some(expected) = expected_sha256 {
        let hash = Sha256::digest(&archive_bytes);
        let actual = hex::encode(hash);
        if actual != expected {
            return Err(format!(
                "SHA256 mismatch for archive: expected {expected}, got {actual}"
            ));
        }
        eprintln!("SHA256 verified: {expected}");
    }

    let gz = flate2::read::GzDecoder::new(archive_bytes.as_slice());
    let mut archive = tar::Archive::new(gz);

    // Names rather than a count, because a tar archive may carry the same path
    // more than once.
    let mut outstanding: Vec<&str> = wanted.iter().map(|(name, _)| name.as_str()).collect();
    for entry in archive
        .entries()
        .map_err(|e| format!("Failed to read tar entries: {e}"))?
    {
        let mut entry = entry.map_err(|e| format!("Failed to read tar entry: {e}"))?;
        let path = entry
            .path()
            .map_err(|e| format!("Failed to read entry path: {e}"))?;
        let path = path.to_string_lossy().into_owned();

        let Some((_, dest)) = wanted.iter().find(|(name, _)| *name == path) else {
            continue;
        };

        let mut bytes = Vec::new();
        entry
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Failed to read entry data: {e}"))?;
        // Written aside and renamed into place, because the cache trusts any
        // file at the pin-keyed name to be whole.
        let mut partial = dest.clone().into_os_string();
        partial.push(".partial");
        let partial = PathBuf::from(partial);
        fs::write(&partial, &bytes)
            .map_err(|e| format!("Failed to write to {}: {e}", partial.display()))?;
        fs::rename(&partial, dest).map_err(|e| {
            format!(
                "Failed to move {} to {}: {e}",
                partial.display(),
                dest.display()
            )
        })?;
        eprintln!("Extracted '{path}' to: {}", dest.display());
        outstanding.retain(|name| *name != path);
        if outstanding.is_empty() {
            return Ok(());
        }
    }

    let missing = outstanding.join(", ");
    Err(format!("Entries not found in archive: {missing}"))
}

// ---------------------------------------------------------------------------
// Code generation
// ---------------------------------------------------------------------------

/// Generate a module that provides access to an embedded or cached binary.
///
/// - In **release** builds: binary is embedded via `include_bytes!`.
/// - In **debug** builds: binary is loaded from disk via `OnceLock`.
fn generate_binary_module(name: &str, bin_path: &Path, is_release: bool, out_dir: &Path) {
    let module_path = out_dir.join(format!("{name}_generated.rs"));
    let bin_path_str = bin_path.display();
    let name_upper = name.to_uppercase();

    let code = if is_release {
        format!(
            r#"// Generated {name} module - release build with embedded binary.

/// The embedded {name} binary.
#[expect(clippy::large_include_file, reason = "binary must be embedded in release builds")]
static {name_upper}_BYTES: &[u8] = include_bytes!("{bin_path_str}");

/// Get the {name} binary bytes.
///
/// In release builds, the binary is embedded in bencher-runner.
#[inline]
pub fn {name}_bytes() -> &'static [u8] {{
    {name_upper}_BYTES
}}

/// Whether the {name} binary is bundled.
pub const {name_upper}_BUNDLED: bool = true;
"#
        )
    } else {
        format!(
            r#"// Generated {name} module - debug build with runtime loading.

use std::sync::OnceLock;

/// Path to the cached {name} binary.
const {name_upper}_PATH: &str = "{bin_path_str}";

/// Cached {name} bytes (loaded once on first access).
static {name_upper}_BYTES: OnceLock<Vec<u8>> = OnceLock::new();

/// Get the {name} binary bytes.
///
/// In debug builds, the binary is loaded from disk on first access.
#[expect(clippy::panic, reason = "debug build: panic on missing binary is intentional")]
pub fn {name}_bytes() -> &'static [u8] {{
    {name_upper}_BYTES.get_or_init(|| {{
        std::fs::read({name_upper}_PATH)
            .unwrap_or_else(|e| panic!("Failed to load {name} from {{{name_upper}_PATH}}: {{e}}"))
    }})
}}

/// Whether the {name} binary is bundled.
pub const {name_upper}_BUNDLED: bool = true;
"#
        )
    };

    fs::write(&module_path, code).unwrap_or_else(|_| panic!("Failed to write {name} module"));
    eprintln!(
        "Generated {name} module ({} build) at {}",
        if is_release { "release" } else { "debug" },
        module_path.display()
    );
}

/// Generate stub modules for non-Linux platforms or when plus is disabled.
fn generate_stub_modules() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));

    for name in &["init", "profiler", "firecracker", "jailer", "kernel"] {
        generate_stub_module(name, &out_dir);
    }
}

/// Generate a single stub module for a binary that is not available.
fn generate_stub_module(name: &str, out_dir: &Path) {
    let module_path = out_dir.join(format!("{name}_generated.rs"));
    let name_upper = name.to_uppercase();

    let code = format!(
        r#"// Generated {name} module - stub (binary not available).

/// Get the {name} binary bytes.
///
/// This is a stub — the {name} binary was not available at build time.
#[expect(clippy::panic, reason = "stub must panic when binary is unavailable")]
pub fn {name}_bytes() -> &'static [u8] {{
    panic!("{name} binary not available - build it first or set the corresponding env var")
}}

/// Whether the {name} binary is bundled.
pub const {name_upper}_BUNDLED: bool = false;
"#
    );

    fs::write(&module_path, code).unwrap_or_else(|_| panic!("Failed to write {name} stub module"));
}
