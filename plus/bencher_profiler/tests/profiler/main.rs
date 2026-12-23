//! Runs the helper as init does: the stacks on its stdin, its time as its argument, and each whole
//! profile taken off its stdout.

#![cfg(target_os = "linux")]
#![expect(
    clippy::missing_assert_message,
    clippy::panic,
    clippy::unwrap_used,
    reason = "every function here is a test or helps one"
)]

mod steps;
