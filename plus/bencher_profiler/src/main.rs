//! Bencher Profiler - Names the addresses of a profile inside a benchmark VM.
//!
//! The guest's init runs this helper in a profile VM once the command has ended, with the sampled
//! stacks on its stdin and how many milliseconds it has as its argument. It writes a whole pprof
//! profile to its stdout after each step, each better than the one before:
//!
//! 1. The addresses, with the direct caller of each leaf put back.
//! 2. The names of the functions, from symbol tables.
//! 3. The inlined calls and the lines, from debug info.
//!
//! The job controls every file this reads. So a process of its own reads each file, with limits on
//! its memory, its time, and its output, and 1 that dies takes only its own file's names with it.
//!
//! This binary is Linux-only and is statically linked, since the guest's image may hold no library.

#[cfg(target_os = "linux")]
mod clock;
#[cfg(target_os = "linux")]
mod demangle;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod fixture;
#[cfg(target_os = "linux")]
mod lines;
#[cfg(target_os = "linux")]
mod nearest;
#[cfg(target_os = "linux")]
mod program;
#[cfg(target_os = "linux")]
mod reader;
#[cfg(target_os = "linux")]
mod resolve;
#[cfg(target_os = "linux")]
mod task;
#[cfg(target_os = "linux")]
mod text;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    let mut args = std::env::args().skip(1);
    let ran = match (args.next().as_deref(), args.next()) {
        (Some(reader::COMMAND), Some(limits)) => reader::run(&limits).map_err(|e| e.to_string()),
        (Some(millis), None) => resolve::run(millis).map_err(|e| e.to_string()),
        _ => Err("usage: bencher-profiler <milliseconds>".to_owned()),
    };
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            #[expect(clippy::print_stderr, reason = "init's console is the only log")]
            {
                eprintln!("bencher-profiler: {e}");
            }
            ExitCode::FAILURE
        },
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}
