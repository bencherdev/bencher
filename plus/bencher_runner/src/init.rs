//! Bundled init binary support.
//!
//! This module provides access to the bundled `bencher-init` binary.
//!
//! - In **release** builds: The binary is embedded directly in bencher-runner.
//! - In **debug** builds: The binary is loaded from disk to speed up compilation.

// Include the generated init module
include!(concat!(env!("OUT_DIR"), "/init_generated.rs"));
