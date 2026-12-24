//! What the helper asks of the process that reads 1 file.

use std::time::SystemTime;

use bencher_output_protocol::stacks::HeldFile;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Task {
    pub source: Source,
    pub step: Step,
    /// In order, and each once: offsets in a program's file, or addresses of anything else.
    pub addresses: Vec<u64>,
}

/// What holds the names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum Source {
    Program {
        path: String,
        /// In hex, and empty for a file without one.
        build_id: String,
        /// The reader inherits its descriptor.
        held: Option<HeldFile>,
    },
    Kernel,
    /// The map file of a process whose runtime makes code while it runs.
    Runtime {
        pid: u32,
        /// When it started the program that made the code.
        started: SystemTime,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Step {
    /// Where a leaf function at each address keeps its return address, as a [`Place`].
    ///
    /// [`Place`]: bencher_output_protocol::stacks::Place
    Callers,
    /// The function at each address, from symbols.
    Names,
    /// The calls inlined at each address, with their lines, from debug info.
    Lines,
}

/// The function and line of 1 call, the innermost first.
pub(crate) type Call = (String, String, u32);
