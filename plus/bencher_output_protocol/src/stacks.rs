//! The call stacks a profile VM's init sampled, as it hands them to the helper that names them.
//!
//! Equal stacks are 1 [`Stack`] with a count, and each part of a stack that repeats (a frame, a
//! mapping, a file, a program's name) is stored once and named by its index.

use std::collections::HashMap;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// How many bytes of the user stack each sample carries.
pub const STACK_BYTES: u32 = 128;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stacks {
    /// The CPU time that 1 sample stands for on average, in nanoseconds.
    pub period: u64,
    /// How long the command ran, in nanoseconds.
    pub duration: u64,
    pub files: Vec<ProgramFile>,
    pub maps: Vec<Map>,
    pub frames: Vec<Frame>,
    pub runtimes: Vec<Runtime>,
    pub programs: Vec<Program>,
    pub stacks: Vec<Stack>,
    pub counts: Counts,
    /// How the command ended: with 128 plus its number for a signal.
    pub exit_code: i32,
}

/// A program that ran. A script often has the name of the program that it starts, so its file tells
/// them apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Program {
    /// As the kernel cuts it.
    pub name: String,
    /// The index in [`Stacks::files`] of the file it was run from, or for a script of its interpreter's.
    pub file: Option<u32>,
}

/// A file whose code a process mapped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramFile {
    pub path: String,
    /// In hex, and empty for a file without one.
    pub build_id: String,
    /// None if init could not open it.
    pub held: Option<HeldFile>,
}

/// A file that init holds open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HeldFile {
    /// The descriptor, which the helper inherits.
    pub fd: i32,
    /// When a process first mapped it. What is written to it later is not what ran.
    pub mapped: SystemTime,
}

/// Code of a file at an address range of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Map {
    pub start: u64,
    pub end: u64,
    /// Where `start` is in the file.
    pub offset: u64,
    /// Its index in [`Stacks::files`].
    pub file: u32,
}

/// Where a sample was, or the call that led there: a caller's address is inside its call
/// instruction, 1 byte before the return address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Frame {
    Kernel {
        address: u64,
    },
    File {
        /// Its index in [`Stacks::maps`].
        map: u32,
        address: u64,
    },
    /// Code that a process made while it ran, which only a map file can name.
    Anonymous {
        /// Its index in [`Stacks::runtimes`].
        runtime: u32,
        address: u64,
    },
    /// Outside every mapping, where a stack ends. The address is 0 where it goes on deeper than the
    /// kernel follows.
    Unknown {
        address: u64,
    },
}

/// 1 run of a program that made code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Runtime {
    pub pid: u32,
    /// When it started, or none if the pid has run another program since, whose map file is at the same
    /// path.
    pub started: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stack {
    /// Its index in [`Stacks::programs`], or none for a task of the kernel.
    pub program: Option<u32>,
    pub samples: u64,
    /// The CPU time that these samples stand for, in nanoseconds.
    pub time: u64,
    /// Indexes in [`Stacks::frames`], the leaf first and the kernel's before the user's.
    pub frames: Vec<u32>,
    /// What may be the direct caller of the user's leaf, which frame pointers leave out while a
    /// function has not set up a frame.
    pub callers: Vec<Caller>,
}

/// A return address found where a leaf function may keep its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Caller {
    pub place: Place,
    /// Its index in [`Stacks::frames`].
    pub frame: u32,
}

/// Where a leaf function keeps its return address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Place {
    /// This many words above the stack pointer.
    Stack(u8),
    LinkRegister,
}

/// What the profile leaves out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    /// Records that found their ring full.
    pub lost: u64,
    /// Samples whose stack ended at an unknown frame.
    pub cut: u64,
    /// Samples whose stack found the table of stacks full.
    pub overflowed: u64,
}

impl Stacks {
    /// Where the user's leaf is in the frames of `stack`, if it has one.
    pub fn user_leaf(&self, stack: &Stack) -> Option<usize> {
        stack.frames.iter().position(|frame| {
            !matches!(
                self.frames.get(*frame as usize),
                None | Some(Frame::Kernel { .. })
            )
        })
    }

    /// Puts the direct caller of each user leaf back, given the `places` that the unwind tables name
    /// for the leaf's frame, and drops every other candidate.
    pub fn repair(&mut self, places: &HashMap<u32, Place>) {
        let mut stacks = std::mem::take(&mut self.stacks);
        for stack in &mut stacks {
            let callers = std::mem::take(&mut stack.callers);
            let Some(leaf) = self.user_leaf(stack) else {
                continue;
            };
            let caller = stack
                .frames
                .get(leaf)
                .and_then(|frame| places.get(frame))
                .and_then(|place| callers.iter().find(|caller| caller.place == *place));
            if let Some(caller) = caller {
                stack.frames.insert(leaf + 1, caller.frame);
            }
        }
        self.stacks = stacks;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAF: u32 = 0;
    const KERNEL: u32 = 1;
    const CALLER: u32 = 2;
    const STALE: u32 = 3;
    const OUTER: u32 = 4;

    fn sampled(frames: &[u32]) -> Stacks {
        let file = |address| Frame::File { map: 0, address };
        Stacks {
            frames: vec![
                file(10),
                Frame::Kernel { address: 20 },
                file(30),
                file(40),
                file(50),
            ],
            stacks: vec![Stack {
                program: None,
                samples: 1,
                time: 1,
                frames: frames.to_vec(),
                callers: vec![
                    Caller {
                        place: Place::Stack(0),
                        frame: STALE,
                    },
                    Caller {
                        place: Place::Stack(3),
                        frame: CALLER,
                    },
                ],
            }],
            ..Stacks::default()
        }
    }

    // Kills a repair that takes any return address on the stack, one that puts the caller above the
    // kernel's frames, one that guesses without a rule, and one that keeps the addresses it did not
    // use.
    #[test]
    fn the_caller_goes_back_only_where_the_unwind_rule_puts_it() {
        let rule = HashMap::from([(LEAF, Place::Stack(3))]);
        for (frames, places, repaired) in [
            (vec![LEAF, OUTER], &rule, vec![LEAF, CALLER, OUTER]),
            (
                vec![KERNEL, LEAF, OUTER],
                &rule,
                vec![KERNEL, LEAF, CALLER, OUTER],
            ),
            (vec![KERNEL], &rule, vec![KERNEL]),
            (vec![LEAF, OUTER], &HashMap::new(), vec![LEAF, OUTER]),
            (
                vec![LEAF, OUTER],
                &HashMap::from([(LEAF, Place::Stack(5))]),
                vec![LEAF, OUTER],
            ),
        ] {
            let mut stacks = sampled(&frames);

            stacks.repair(places);

            let [stack] = stacks.stacks.as_slice() else {
                panic!("1 stack stays 1 stack");
            };
            assert_eq!(stack.frames, repaired, "{frames:?} with {places:?}");
            assert!(stack.callers.is_empty(), "{frames:?} with {places:?}");
        }
    }
}
