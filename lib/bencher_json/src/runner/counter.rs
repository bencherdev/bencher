use std::fmt;

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    BigInt, MeasureNameId, ParameterSet, ParameterValue,
    project::measure::built_in::{self, BuiltInMeasure as _},
};

/// The value of the `bencher.source` parameter on a count the runner reads.
const RUNNER_SOURCE: &str = "runner";

/// One hardware count of an execution's guest, which the runner reads from outside the VM for the
/// whole VM, in one of the guest's rings.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonCounter {
    /// The hardware event
    pub event: CounterEvent,
    /// The guest's ring the event was counted in
    pub ring: CounterRing,
    /// The raw count less the baseline, which can be a little negative
    pub value: CounterValue,
    /// The count of the whole VM
    pub raw: BigInt,
    /// The median count of an empty VM of the same shape, on the same runner
    pub baseline: BigInt,
}

/// A hardware event the runner counts.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum CounterEvent {
    Instructions,
    Cycles,
    Branches,
    BranchMisses,
    CacheMisses,
    /// An event this server does not know, which it stores nothing for.
    #[serde(other)]
    Other,
}

/// A ring of the guest.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum CounterRing {
    User,
    Kernel,
    /// A ring this server does not know, which it stores nothing for.
    #[serde(other)]
    Other,
}

/// A count, or a difference of counts.
// Not typeshared, to obfuscate the i64: https://github.com/1Password/typeshare/issues/24
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct CounterValue(pub i64);

impl CounterEvent {
    /// The built-in measure the event's count is stored under, or `None` for an event this server
    /// does not know.
    pub fn measure(self) -> Option<MeasureNameId> {
        Some(match self {
            Self::Instructions => built_in::iai::Instructions::name_id(),
            Self::Cycles => built_in::default::Cycles::name_id(),
            Self::Branches => built_in::mitata::Branches::name_id(),
            Self::BranchMisses => built_in::default::BranchMisses::name_id(),
            Self::CacheMisses => built_in::default::CacheMisses::name_id(),
            Self::Other => return None,
        })
    }
}

impl CounterRing {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Kernel => "kernel",
            Self::Other => "other",
        }
    }

    /// The parameters of a count the runner read in this ring of a job that ran `command`:
    /// `bencher.source`, `bencher.ring`, and `bencher.command`, or `None` for a ring this server
    /// does not know.
    pub fn parameters(self, command: &ParameterValue) -> Option<ParameterSet> {
        match self {
            Self::User | Self::Kernel => Some(ParameterSet::reserved([
                ("bencher.source", RUNNER_SOURCE),
                ("bencher.ring", self.as_str()),
                ("bencher.command", command.as_ref()),
            ])),
            Self::Other => None,
        }
    }
}

impl fmt::Display for CounterRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::{CounterEvent, CounterRing, JsonCounter};

    // Kills an event under another name on the wire, which reads as one this server does not know, so
    // its counts are dropped with no error.
    #[test]
    fn each_event_reads_by_its_name() {
        for (name, event) in [
            ("instructions", CounterEvent::Instructions),
            ("cycles", CounterEvent::Cycles),
            ("branches", CounterEvent::Branches),
            ("branch_misses", CounterEvent::BranchMisses),
            ("cache_misses", CounterEvent::CacheMisses),
        ] {
            let read: CounterEvent = serde_json::from_value(name.into()).unwrap();
            assert_eq!(read, event);
        }
    }

    // Kills a counter that fails to read once a newer runner counts an event this server does not
    // know, which would fail the whole execution's output.
    #[test]
    fn an_unknown_event_reads_and_stores_nothing() {
        let counter: JsonCounter = serde_json::from_value(serde_json::json!({
            "event": "frontend_bound_slots",
            "ring": "user",
            "value": 1,
            "raw": 2,
            "baseline": 1,
        }))
        .unwrap();

        assert_eq!(counter.event, CounterEvent::Other);
        assert_eq!(counter.event.measure(), None);
    }

    // Kills a counter that fails to read once a newer runner counts a ring this server does not
    // know, and an unknown ring stored as a series of its own.
    #[test]
    fn an_unknown_ring_reads_and_stores_nothing() {
        let counter: JsonCounter = serde_json::from_value(serde_json::json!({
            "event": "instructions",
            "ring": "hypervisor",
            "value": 1,
            "raw": 2,
            "baseline": 1,
        }))
        .unwrap();

        assert_eq!(counter.ring, CounterRing::Other);
        assert_eq!(counter.ring.parameters(&"bench".parse().unwrap()), None);
    }
}
