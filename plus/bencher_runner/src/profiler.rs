//! The bundled helper that names a profile's addresses inside the VM.
//!
//! Embedded in release builds and loaded from disk in debug builds, as the init binary is.

include!(concat!(env!("OUT_DIR"), "/profiler_generated.rs"));
