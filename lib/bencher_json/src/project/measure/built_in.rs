use crate::{JsonNewMeasure, MeasureBetter, MeasureNameId};

pub trait BuiltInMeasure {
    const NAME_STR: &'static str;
    const DISPLAY_STR: Option<&'static str>;
    const SLUG_STR: &'static str;
    const UNITS_STR: &'static str;
    /// Which direction of the measure's values is better, or `None` where that is not plain.
    const BETTER: Option<MeasureBetter>;

    #[expect(clippy::expect_used, reason = "infallible parse of known value")]
    fn name_id() -> MeasureNameId {
        Self::SLUG_STR
            .parse()
            .expect("Failed to parse measure slug.")
    }

    fn from_str(measure_str: &str) -> Option<JsonNewMeasure>
    where
        Self: Sized,
    {
        BuiltIn::of::<Self>().named_by(measure_str)
    }

    fn new_json() -> JsonNewMeasure
    where
        Self: Sized,
    {
        BuiltIn::of::<Self>().new_json()
    }
}

/// A built-in measure as a value, so that a list can hold every one.
#[derive(Debug, Clone, Copy)]
pub struct BuiltIn {
    pub name: &'static str,
    pub display: Option<&'static str>,
    pub slug: &'static str,
    pub units: &'static str,
    pub better: Option<MeasureBetter>,
}

impl BuiltIn {
    pub const fn of<T: BuiltInMeasure>() -> Self {
        Self {
            name: T::NAME_STR,
            display: T::DISPLAY_STR,
            slug: T::SLUG_STR,
            units: T::UNITS_STR,
            better: T::BETTER,
        }
    }

    /// The new measure, when `measure_str` is this measure's name, display name, or slug.
    pub fn named_by(self, measure_str: &str) -> Option<JsonNewMeasure> {
        (self.display.is_some_and(|display| measure_str == display)
            || measure_str == self.name
            || measure_str == self.slug)
            .then(|| self.new_json())
    }

    #[expect(clippy::expect_used, reason = "infallible parse of known values")]
    pub fn new_json(self) -> JsonNewMeasure {
        JsonNewMeasure {
            name: self
                .display
                .unwrap_or(self.name)
                .parse()
                .expect("Failed to parse measure name."),
            slug: Some(self.slug.parse().expect("Failed to parse measure slug.")),
            units: self.units.parse().expect("Failed to parse measure units."),
            better: self.better,
            scale: None,
        }
    }
}

/// The built-in measure a measure name or slug names, if any.
pub fn from_measure(measure_str: &str) -> Option<JsonNewMeasure> {
    ALL.iter()
        .find_map(|built_in| built_in.named_by(measure_str))
        .or_else(|| http::Responses::from_measure(measure_str))
}

/// Every built-in measure that a name or slug creates, in the order they are looked up, besides
/// the responses with each HTTP status code, [`http::Responses`].
pub const ALL: &[BuiltIn] = &[
    BuiltIn::of::<default::Latency>(),
    BuiltIn::of::<default::Throughput>(),
    BuiltIn::of::<default::BytesThroughput>(),
    BuiltIn::of::<default::Cycles>(),
    BuiltIn::of::<default::CpuTime>(),
    BuiltIn::of::<default::Allocations>(),
    BuiltIn::of::<default::PageFaults>(),
    BuiltIn::of::<default::UserTime>(),
    BuiltIn::of::<default::SystemTime>(),
    BuiltIn::of::<default::Memory>(),
    BuiltIn::of::<default::PeakMemory>(),
    BuiltIn::of::<default::CacheReferences>(),
    BuiltIn::of::<default::CacheMisses>(),
    BuiltIn::of::<default::BranchMisses>(),
    BuiltIn::of::<dotnet::Gen0CollectsPer1000Ops>(),
    BuiltIn::of::<dotnet::Gen1CollectsPer1000Ops>(),
    BuiltIn::of::<dotnet::Gen2CollectsPer1000Ops>(),
    BuiltIn::of::<dotnet::Allocated>(),
    BuiltIn::of::<dotnet::Gen0Collects>(),
    BuiltIn::of::<dotnet::Gen1Collects>(),
    BuiltIn::of::<dotnet::Gen2Collects>(),
    BuiltIn::of::<dotnet::TotalOperations>(),
    BuiltIn::of::<divan::CharsThroughput>(),
    BuiltIn::of::<divan::CyclesThroughput>(),
    BuiltIn::of::<divan::Deallocations>(),
    BuiltIn::of::<divan::Deallocated>(),
    BuiltIn::of::<divan::Grows>(),
    BuiltIn::of::<divan::Grown>(),
    BuiltIn::of::<divan::Shrinks>(),
    BuiltIn::of::<divan::Shrunk>(),
    BuiltIn::of::<divan::MaxAllocations>(),
    BuiltIn::of::<divan::MaxAllocated>(),
    BuiltIn::of::<jmh::SampleTime>(),
    BuiltIn::of::<jmh::SingleShotTime>(),
    BuiltIn::of::<mitata::Heap>(),
    BuiltIn::of::<mitata::GcTime>(),
    BuiltIn::of::<mitata::Branches>(),
    BuiltIn::of::<mitata::StallCycles>(),
    BuiltIn::of::<mitata::LoadsAndStores>(),
    BuiltIn::of::<mitata::L1LoadMisses>(),
    BuiltIn::of::<mitata::L1StoreMisses>(),
    BuiltIn::of::<systems::CompletionLatency>(),
    BuiltIn::of::<systems::SubmissionLatency>(),
    BuiltIn::of::<systems::CpuUtilization>(),
    BuiltIn::of::<systems::ContextSwitches>(),
    BuiltIn::of::<systems::MajorPageFaults>(),
    BuiltIn::of::<systems::MinorPageFaults>(),
    BuiltIn::of::<systems::IoErrors>(),
    BuiltIn::of::<systems::BitsThroughput>(),
    BuiltIn::of::<systems::RoundTripTime>(),
    BuiltIn::of::<systems::Retransmits>(),
    BuiltIn::of::<systems::PacketJitter>(),
    BuiltIn::of::<systems::LostPackets>(),
    BuiltIn::of::<systems::PacketLoss>(),
    BuiltIn::of::<systems::OutOfOrderPackets>(),
    BuiltIn::of::<systems::CongestionWindow>(),
    BuiltIn::of::<systems::SendWindow>(),
    BuiltIn::of::<systems::VoluntaryContextSwitches>(),
    BuiltIn::of::<systems::InvoluntaryContextSwitches>(),
    BuiltIn::of::<systems::BlockIo>(),
    BuiltIn::of::<reassure::Renders>(),
    BuiltIn::of::<haskell::GcCopied>(),
    BuiltIn::of::<haskell::GcCollections>(),
    BuiltIn::of::<haskell::GcWallTime>(),
    BuiltIn::of::<haskell::GcCpuTime>(),
    BuiltIn::of::<haskell::MutatorWallTime>(),
    BuiltIn::of::<haskell::MutatorCpuTime>(),
    BuiltIn::of::<json::BuildTime>(),
    BuiltIn::of::<json::FileSize>(),
    BuiltIn::of::<iai::Instructions>(),
    BuiltIn::of::<iai::L1Accesses>(),
    BuiltIn::of::<iai::L2Accesses>(),
    BuiltIn::of::<iai::RamAccesses>(),
    BuiltIn::of::<iai::EstimatedCycles>(),
    BuiltIn::of::<noise::ComputeJitter>(),
    BuiltIn::of::<noise::CacheJitter>(),
    BuiltIn::of::<noise::IoJitter>(),
    BuiltIn::of::<noise::CpuSteal>(),
    BuiltIn::of::<noise::NoiseScore>(),
    BuiltIn::of::<http::Requests>(),
    BuiltIn::of::<http::FailedRequests>(),
    BuiltIn::of::<http::FailureRatio>(),
    BuiltIn::of::<http::CheckRatio>(),
    BuiltIn::of::<http::CheckPasses>(),
    BuiltIn::of::<http::CheckFailures>(),
    BuiltIn::of::<http::Iterations>(),
    BuiltIn::of::<http::DroppedIterations>(),
    BuiltIn::of::<http::IterationThroughput>(),
    BuiltIn::of::<http::BlockedTime>(),
    BuiltIn::of::<http::ConnectingTime>(),
    BuiltIn::of::<http::TlsHandshakingTime>(),
    BuiltIn::of::<http::SendingTime>(),
    BuiltIn::of::<http::WaitingTime>(),
    BuiltIn::of::<http::ReceivingTime>(),
    BuiltIn::of::<http::IterationTime>(),
    BuiltIn::of::<http::GroupTime>(),
    BuiltIn::of::<http::ConnectErrors>(),
    BuiltIn::of::<http::ReadErrors>(),
    BuiltIn::of::<http::WriteErrors>(),
    BuiltIn::of::<http::Timeouts>(),
    BuiltIn::of::<http::ErrorResponses>(),
    BuiltIn::of::<http::UncorrectedLatency>(),
    BuiltIn::of::<http::SuccessRatio>(),
    BuiltIn::of::<http::TimeToFirstByte>(),
    BuiltIn::of::<http::DnsLookupTime>(),
    BuiltIn::of::<http::DnsDialupTime>(),
    BuiltIn::of::<http::SizePerRequest>(),
    BuiltIn::of::<http::Responses1xx>(),
    BuiltIn::of::<http::Responses2xx>(),
    BuiltIn::of::<http::Responses3xx>(),
    BuiltIn::of::<http::Responses4xx>(),
    BuiltIn::of::<http::Responses5xx>(),
    BuiltIn::of::<http::ConnectionsOpened>(),
    BuiltIn::of::<http::FailedIterations>(),
    BuiltIn::of::<http::RequestTime>(),
    BuiltIn::of::<grpc::StatusOk>(),
    BuiltIn::of::<grpc::StatusCancelled>(),
    BuiltIn::of::<grpc::StatusUnknown>(),
    BuiltIn::of::<grpc::StatusInvalidArgument>(),
    BuiltIn::of::<grpc::StatusDeadlineExceeded>(),
    BuiltIn::of::<grpc::StatusNotFound>(),
    BuiltIn::of::<grpc::StatusAlreadyExists>(),
    BuiltIn::of::<grpc::StatusPermissionDenied>(),
    BuiltIn::of::<grpc::StatusResourceExhausted>(),
    BuiltIn::of::<grpc::StatusFailedPrecondition>(),
    BuiltIn::of::<grpc::StatusAborted>(),
    BuiltIn::of::<grpc::StatusOutOfRange>(),
    BuiltIn::of::<grpc::StatusUnimplemented>(),
    BuiltIn::of::<grpc::StatusInternal>(),
    BuiltIn::of::<grpc::StatusUnavailable>(),
    BuiltIn::of::<grpc::StatusDataLoss>(),
    BuiltIn::of::<grpc::StatusUnauthenticated>(),
    BuiltIn::of::<web::FirstContentfulPaint>(),
    BuiltIn::of::<web::LargestContentfulPaint>(),
    BuiltIn::of::<web::TotalBlockingTime>(),
    BuiltIn::of::<web::CumulativeLayoutShift>(),
    BuiltIn::of::<web::SpeedIndex>(),
    BuiltIn::of::<web::TimeToInteractive>(),
    BuiltIn::of::<web::MaxPotentialFirstInputDelay>(),
    BuiltIn::of::<web::ServerResponseTime>(),
    BuiltIn::of::<web::TransferSize>(),
    BuiltIn::of::<web::DomElements>(),
    BuiltIn::of::<web::MainThreadTime>(),
    BuiltIn::of::<web::ScriptExecutionTime>(),
    BuiltIn::of::<web::CategoryScore>(),
    BuiltIn::of::<gungraun::Instructions>(),
    BuiltIn::of::<gungraun::L1Hits>(),
    BuiltIn::of::<gungraun::L2Hits>(),
    BuiltIn::of::<gungraun::LLHits>(),
    BuiltIn::of::<gungraun::RamHits>(),
    BuiltIn::of::<gungraun::TotalReadWrite>(),
    BuiltIn::of::<gungraun::EstimatedCycles>(),
    BuiltIn::of::<gungraun::GlobalBusEvents>(),
    BuiltIn::of::<gungraun::Dr>(),
    BuiltIn::of::<gungraun::Dw>(),
    BuiltIn::of::<gungraun::I1mr>(),
    BuiltIn::of::<gungraun::D1mr>(),
    BuiltIn::of::<gungraun::D1mw>(),
    BuiltIn::of::<gungraun::ILmr>(),
    BuiltIn::of::<gungraun::DLmr>(),
    BuiltIn::of::<gungraun::DLmw>(),
    BuiltIn::of::<gungraun::I1MissRate>(),
    BuiltIn::of::<gungraun::LLiMissRate>(),
    BuiltIn::of::<gungraun::D1MissRate>(),
    BuiltIn::of::<gungraun::LLdMissRate>(),
    BuiltIn::of::<gungraun::LLMissRate>(),
    BuiltIn::of::<gungraun::L1HitRate>(),
    BuiltIn::of::<gungraun::LLHitRate>(),
    BuiltIn::of::<gungraun::RamHitRate>(),
    BuiltIn::of::<gungraun::SysCount>(),
    BuiltIn::of::<gungraun::SysTime>(),
    BuiltIn::of::<gungraun::SysCpuTime>(),
    BuiltIn::of::<gungraun::Bc>(),
    BuiltIn::of::<gungraun::Bcm>(),
    BuiltIn::of::<gungraun::Bi>(),
    BuiltIn::of::<gungraun::Bim>(),
    BuiltIn::of::<gungraun::ILdmr>(),
    BuiltIn::of::<gungraun::DLdmr>(),
    BuiltIn::of::<gungraun::DLdmw>(),
    BuiltIn::of::<gungraun::AcCost1>(),
    BuiltIn::of::<gungraun::AcCost2>(),
    BuiltIn::of::<gungraun::SpLoss1>(),
    BuiltIn::of::<gungraun::SpLoss2>(),
    BuiltIn::of::<gungraun::TotalBytes>(),
    BuiltIn::of::<gungraun::TotalBlocks>(),
    BuiltIn::of::<gungraun::AtTGmaxBytes>(),
    BuiltIn::of::<gungraun::AtTGmaxBlocks>(),
    BuiltIn::of::<gungraun::AtTEndBytes>(),
    BuiltIn::of::<gungraun::AtTEndBlocks>(),
    BuiltIn::of::<gungraun::ReadsBytes>(),
    BuiltIn::of::<gungraun::WritesBytes>(),
    BuiltIn::of::<gungraun::TotalUnits>(),
    BuiltIn::of::<gungraun::TotalEvents>(),
    BuiltIn::of::<gungraun::TotalLifetimes>(),
    BuiltIn::of::<gungraun::MaximumBytes>(),
    BuiltIn::of::<gungraun::MaximumBlocks>(),
    BuiltIn::of::<gungraun::ProfileTime>(),
    BuiltIn::of::<gungraun::MemcheckErrors>(),
    BuiltIn::of::<gungraun::MemcheckContexts>(),
    BuiltIn::of::<gungraun::MemcheckSuppressedErrors>(),
    BuiltIn::of::<gungraun::MemcheckSuppressedContexts>(),
    BuiltIn::of::<gungraun::HelgrindErrors>(),
    BuiltIn::of::<gungraun::HelgrindContexts>(),
    BuiltIn::of::<gungraun::HelgrindSuppressedErrors>(),
    BuiltIn::of::<gungraun::HelgrindSuppressedContexts>(),
    BuiltIn::of::<gungraun::DrdErrors>(),
    BuiltIn::of::<gungraun::DrdContexts>(),
    BuiltIn::of::<gungraun::DrdSuppressedErrors>(),
    BuiltIn::of::<gungraun::DrdSuppressedContexts>(),
    BuiltIn::of::<swift::PeakMemoryDelta>(),
    BuiltIn::of::<swift::PeakVirtualMemory>(),
    BuiltIn::of::<swift::SmallAllocations>(),
    BuiltIn::of::<swift::LargeAllocations>(),
    BuiltIn::of::<swift::UnfreedAllocations>(),
    BuiltIn::of::<swift::UnfreedBytes>(),
    BuiltIn::of::<swift::LeakedResidentMemory>(),
    BuiltIn::of::<swift::AllocatedResidentMemory>(),
    BuiltIn::of::<swift::LogicalIo>(),
    BuiltIn::of::<swift::PhysicalIo>(),
    BuiltIn::of::<swift::PeakThreads>(),
    BuiltIn::of::<swift::RunningThreads>(),
    BuiltIn::of::<swift::ObjectAllocations>(),
    BuiltIn::of::<swift::Retains>(),
    BuiltIn::of::<swift::Releases>(),
    BuiltIn::of::<swift::UnreleasedReferences>(),
];

macro_rules! better {
    (lower) => {
        Some(crate::project::measure::MeasureBetter::Lower)
    };
    (higher) => {
        Some(crate::project::measure::MeasureBetter::Higher)
    };
    (unknown) => {
        None
    };
}

macro_rules! create_measure {
    ($id:ident, $name:literal, $slug:literal, $units:expr, $better:ident) => {
        pub struct $id;

        impl crate::project::measure::built_in::BuiltInMeasure for $id {
            const NAME_STR: &'static str = $name;
            const DISPLAY_STR: Option<&'static str> = None;
            const SLUG_STR: &'static str = $slug;
            const UNITS_STR: &'static str = $units;
            const BETTER: Option<crate::project::measure::MeasureBetter> = better!($better);
        }
    };
    ($id:ident, $name:literal, $display:literal, $slug:literal, $units:expr, $better:ident) => {
        pub struct $id;

        impl crate::project::measure::built_in::BuiltInMeasure for $id {
            const NAME_STR: &'static str = $name;
            const DISPLAY_STR: Option<&'static str> = Some($display);
            const SLUG_STR: &'static str = $slug;
            const UNITS_STR: &'static str = $units;
            const BETTER: Option<crate::project::measure::MeasureBetter> = better!($better);
        }
    };
}

pub mod default {
    use bencher_valid::{BYTES, BYTES_PER_SECOND, NANOSECONDS, OPERATIONS_PER_SECOND};

    create_measure!(Latency, "Latency", "latency", NANOSECONDS, lower);
    create_measure!(
        Throughput,
        "Throughput",
        "throughput",
        OPERATIONS_PER_SECOND,
        higher
    );
    create_measure!(
        BytesThroughput,
        "Bytes Throughput",
        "bytes-throughput",
        BYTES_PER_SECOND,
        higher
    );
    create_measure!(Cycles, "Cycles", "cycles", "cycles", lower);
    create_measure!(CpuTime, "CPU Time", "cpu-time", NANOSECONDS, lower);
    create_measure!(
        Allocations,
        "Allocations",
        "allocations",
        "allocations",
        lower
    );
    create_measure!(PageFaults, "Page Faults", "page-faults", "faults", lower);
    create_measure!(UserTime, "User Time", "user-time", NANOSECONDS, lower);
    create_measure!(SystemTime, "System Time", "system-time", NANOSECONDS, lower);
    create_measure!(Memory, "Memory", "memory", BYTES, lower);
    create_measure!(PeakMemory, "Peak Memory", "peak-memory", BYTES, lower);
    create_measure!(
        CacheReferences,
        "Cache References",
        "cache-references",
        "references",
        unknown
    );
    create_measure!(CacheMisses, "Cache Misses", "cache-misses", "misses", lower);
    create_measure!(
        BranchMisses,
        "Branch Misses",
        "branch-misses",
        "misses",
        lower
    );
}

pub mod json {
    use bencher_valid::{BYTES, SECONDS};

    create_measure!(BuildTime, "Build Time", "build-time", SECONDS, lower);
    create_measure!(FileSize, "File Size", "file-size", BYTES, lower);
}

pub mod dotnet {
    use bencher_valid::BYTES;

    create_measure!(Allocated, "Allocated", "allocated", BYTES, lower);
    create_measure!(
        Gen0Collects,
        "Gen0 Collects",
        "gen0-collects",
        "collects",
        lower
    );
    create_measure!(
        Gen1Collects,
        "Gen1 Collects",
        "gen1-collects",
        "collects",
        lower
    );
    create_measure!(
        Gen2Collects,
        "Gen2 Collects",
        "gen2-collects",
        "collects",
        lower
    );
    create_measure!(
        TotalOperations,
        "Total Operations",
        "total-operations",
        "operations",
        unknown
    );
    create_measure!(
        Gen0CollectsPer1000Ops,
        "Gen0 Collects per 1000 Operations",
        "gen0-collects-per-1000-ops",
        "collects / 1000 operations",
        lower
    );
    create_measure!(
        Gen1CollectsPer1000Ops,
        "Gen1 Collects per 1000 Operations",
        "gen1-collects-per-1000-ops",
        "collects / 1000 operations",
        lower
    );
    create_measure!(
        Gen2CollectsPer1000Ops,
        "Gen2 Collects per 1000 Operations",
        "gen2-collects-per-1000-ops",
        "collects / 1000 operations",
        lower
    );
}

pub mod divan {
    use bencher_valid::{BYTES, CHARACTERS_PER_SECOND, CYCLES_PER_SECOND};

    create_measure!(
        CharsThroughput,
        "Chars Throughput",
        "chars-throughput",
        CHARACTERS_PER_SECOND,
        higher
    );
    create_measure!(
        CyclesThroughput,
        "Cycles Throughput",
        "cycles-throughput",
        CYCLES_PER_SECOND,
        higher
    );
    create_measure!(
        Deallocations,
        "Deallocations",
        "deallocations",
        "deallocations",
        lower
    );
    create_measure!(Deallocated, "Deallocated", "deallocated", BYTES, lower);
    create_measure!(Grows, "Grows", "grows", "grows", lower);
    create_measure!(Grown, "Grown", "grown", BYTES, lower);
    create_measure!(Shrinks, "Shrinks", "shrinks", "shrinks", lower);
    create_measure!(Shrunk, "Shrunk", "shrunk", BYTES, lower);
    create_measure!(
        MaxAllocations,
        "Max Allocations",
        "max-allocations",
        "allocations",
        lower
    );
    create_measure!(MaxAllocated, "Max Allocated", "max-allocated", BYTES, lower);
}

pub mod jmh {
    use bencher_valid::NANOSECONDS;

    create_measure!(SampleTime, "Sample Time", "sample-time", NANOSECONDS, lower);
    create_measure!(
        SingleShotTime,
        "Single Shot Time",
        "single-shot-time",
        NANOSECONDS,
        lower
    );
}

pub mod mitata {
    use bencher_valid::{BYTES, NANOSECONDS};

    create_measure!(Heap, "Heap", "heap", BYTES, lower);
    create_measure!(GcTime, "GC Time", "gc-time", NANOSECONDS, lower);
    create_measure!(Branches, "Branches", "branches", "branches", unknown);
    create_measure!(StallCycles, "Stall Cycles", "stall-cycles", "cycles", lower);
    create_measure!(
        LoadsAndStores,
        "Loads and Stores",
        "loads-and-stores",
        "instructions",
        unknown
    );
    create_measure!(
        L1LoadMisses,
        "L1 Load Misses",
        "l1-load-misses",
        "misses",
        lower
    );
    create_measure!(
        L1StoreMisses,
        "L1 Store Misses",
        "l1-store-misses",
        "misses",
        lower
    );
}

pub mod http {
    use bencher_valid::{BYTES, NANOSECONDS, PERCENTAGE};

    use crate::{JsonNewMeasure, MeasureNameId};

    create_measure!(Requests, "Requests", "requests", "requests", unknown);
    create_measure!(
        FailedRequests,
        "Failed Requests",
        "failed-requests",
        "requests",
        lower
    );
    create_measure!(
        FailureRatio,
        "Failure Ratio",
        "failure-ratio",
        PERCENTAGE,
        lower
    );
    create_measure!(CheckRatio, "Check Ratio", "check-ratio", PERCENTAGE, higher);
    create_measure!(
        CheckPasses,
        "Check Passes",
        "check-passes",
        "checks",
        unknown
    );
    create_measure!(
        CheckFailures,
        "Check Failures",
        "check-failures",
        "checks",
        lower
    );
    create_measure!(
        Iterations,
        "Iterations",
        "iterations",
        "iterations",
        unknown
    );
    create_measure!(
        DroppedIterations,
        "Dropped Iterations",
        "dropped-iterations",
        "iterations",
        lower
    );
    create_measure!(
        IterationThroughput,
        "Iteration Throughput",
        "iteration-throughput",
        "iterations / second (iterations/s)",
        higher
    );
    create_measure!(
        BlockedTime,
        "Blocked Time",
        "blocked-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        ConnectingTime,
        "Connecting Time",
        "connecting-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        TlsHandshakingTime,
        "TLS Handshaking Time",
        "tls-handshaking-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        SendingTime,
        "Sending Time",
        "sending-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        WaitingTime,
        "Waiting Time",
        "waiting-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        ReceivingTime,
        "Receiving Time",
        "receiving-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        IterationTime,
        "Iteration Time",
        "iteration-time",
        NANOSECONDS,
        lower
    );
    create_measure!(GroupTime, "Group Time", "group-time", NANOSECONDS, lower);
    create_measure!(
        ConnectErrors,
        "Connect Errors",
        "connect-errors",
        "errors",
        lower
    );
    create_measure!(ReadErrors, "Read Errors", "read-errors", "errors", lower);
    create_measure!(WriteErrors, "Write Errors", "write-errors", "errors", lower);
    create_measure!(Timeouts, "Timeouts", "timeouts", "timeouts", lower);
    create_measure!(
        ErrorResponses,
        "Error Responses",
        "error-responses",
        "responses",
        lower
    );
    create_measure!(
        UncorrectedLatency,
        "Uncorrected Latency",
        "uncorrected-latency",
        NANOSECONDS,
        lower
    );
    create_measure!(
        SuccessRatio,
        "Success Ratio",
        "success-ratio",
        PERCENTAGE,
        higher
    );
    create_measure!(
        TimeToFirstByte,
        "Time to First Byte",
        "time-to-first-byte",
        NANOSECONDS,
        lower
    );
    create_measure!(
        DnsLookupTime,
        "DNS Lookup Time",
        "dns-lookup-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        DnsDialupTime,
        "DNS Dialup Time",
        "dns-dialup-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        SizePerRequest,
        "Size per Request",
        "size-per-request",
        BYTES,
        unknown
    );
    create_measure!(
        Responses1xx,
        "Responses 1xx",
        "responses-1xx",
        "responses",
        unknown
    );
    create_measure!(
        Responses2xx,
        "Responses 2xx",
        "responses-2xx",
        "responses",
        unknown
    );
    create_measure!(
        Responses3xx,
        "Responses 3xx",
        "responses-3xx",
        "responses",
        unknown
    );
    create_measure!(
        Responses4xx,
        "Responses 4xx",
        "responses-4xx",
        "responses",
        unknown
    );
    create_measure!(
        Responses5xx,
        "Responses 5xx",
        "responses-5xx",
        "responses",
        unknown
    );
    create_measure!(
        ConnectionsOpened,
        "Connections Opened",
        "connections-opened",
        "connections",
        unknown
    );
    create_measure!(
        FailedIterations,
        "Failed Iterations",
        "failed-iterations",
        "iterations",
        lower
    );
    create_measure!(
        RequestTime,
        "Request Time",
        "request-time",
        NANOSECONDS,
        lower
    );

    /// The responses with one HTTP status code, `responses-<code>`, a built-in measure for each
    /// code the IANA HTTP Status Code Registry assigns permanently.
    pub struct Responses;

    impl Responses {
        /// The registry's assigned codes, `(Unused)` 306 and 418 included and the expired
        /// temporary 104 left out.
        pub const CODES: [u16; 63] = [
            100, 101, 102, 103, //
            200, 201, 202, 203, 204, 205, 206, 207, 208, 226, //
            300, 301, 302, 303, 304, 305, 306, 307, 308, //
            400, 401, 402, 403, 404, 405, 406, 407, 408, 409, 410, 411, 412, 413, 414, 415, 416,
            417, 418, 421, 422, 423, 424, 425, 426, 428, 429, 431, 451, //
            500, 501, 502, 503, 504, 505, 506, 507, 508, 510, 511,
        ];
        pub const UNITS_STR: &'static str = "responses";

        /// The measure's slug for `code`, built in or not.
        pub fn slug(code: u16) -> String {
            format!("responses-{code}")
        }

        /// The built-in measure for `code`, or `None` when the registry does not assign it.
        pub fn name_id(code: u16) -> Option<MeasureNameId> {
            Self::CODES
                .contains(&code)
                .then(|| Self::slug(code).parse().ok())
                .flatten()
        }

        /// The built-in measure that `measure_str` names by its name or its slug, if any.
        pub fn from_measure(measure_str: &str) -> Option<JsonNewMeasure> {
            let code = measure_str
                .strip_prefix("responses-")
                .or_else(|| measure_str.strip_prefix("Responses "))?;
            let code = code
                .parse::<u16>()
                .ok()
                .filter(|number| number.to_string() == code && Self::CODES.contains(number))?;
            Some(JsonNewMeasure {
                name: format!("Responses {code}").parse().ok()?,
                slug: Some(Self::slug(code).parse().ok()?),
                units: Self::UNITS_STR.parse().ok()?,
                better: None,
                scale: None,
            })
        }
    }
}

/// The calls that ended with each status code gRPC registers, named as the gRPC spec names the
/// code, in kebab case.
pub mod grpc {
    create_measure!(
        StatusOk,
        "gRPC Status OK",
        "grpc-status-ok",
        "responses",
        unknown
    );
    create_measure!(
        StatusCancelled,
        "gRPC Status Cancelled",
        "grpc-status-cancelled",
        "responses",
        unknown
    );
    create_measure!(
        StatusUnknown,
        "gRPC Status Unknown",
        "grpc-status-unknown",
        "responses",
        unknown
    );
    create_measure!(
        StatusInvalidArgument,
        "gRPC Status Invalid Argument",
        "grpc-status-invalid-argument",
        "responses",
        unknown
    );
    create_measure!(
        StatusDeadlineExceeded,
        "gRPC Status Deadline Exceeded",
        "grpc-status-deadline-exceeded",
        "responses",
        unknown
    );
    create_measure!(
        StatusNotFound,
        "gRPC Status Not Found",
        "grpc-status-not-found",
        "responses",
        unknown
    );
    create_measure!(
        StatusAlreadyExists,
        "gRPC Status Already Exists",
        "grpc-status-already-exists",
        "responses",
        unknown
    );
    create_measure!(
        StatusPermissionDenied,
        "gRPC Status Permission Denied",
        "grpc-status-permission-denied",
        "responses",
        unknown
    );
    create_measure!(
        StatusResourceExhausted,
        "gRPC Status Resource Exhausted",
        "grpc-status-resource-exhausted",
        "responses",
        unknown
    );
    create_measure!(
        StatusFailedPrecondition,
        "gRPC Status Failed Precondition",
        "grpc-status-failed-precondition",
        "responses",
        unknown
    );
    create_measure!(
        StatusAborted,
        "gRPC Status Aborted",
        "grpc-status-aborted",
        "responses",
        unknown
    );
    create_measure!(
        StatusOutOfRange,
        "gRPC Status Out of Range",
        "grpc-status-out-of-range",
        "responses",
        unknown
    );
    create_measure!(
        StatusUnimplemented,
        "gRPC Status Unimplemented",
        "grpc-status-unimplemented",
        "responses",
        unknown
    );
    create_measure!(
        StatusInternal,
        "gRPC Status Internal",
        "grpc-status-internal",
        "responses",
        unknown
    );
    create_measure!(
        StatusUnavailable,
        "gRPC Status Unavailable",
        "grpc-status-unavailable",
        "responses",
        unknown
    );
    create_measure!(
        StatusDataLoss,
        "gRPC Status Data Loss",
        "grpc-status-data-loss",
        "responses",
        unknown
    );
    create_measure!(
        StatusUnauthenticated,
        "gRPC Status Unauthenticated",
        "grpc-status-unauthenticated",
        "responses",
        unknown
    );
}

pub mod systems {
    use bencher_valid::{BITS_PER_SECOND, BYTES, NANOSECONDS, PERCENTAGE};

    create_measure!(
        CompletionLatency,
        "Completion Latency",
        "completion-latency",
        NANOSECONDS,
        lower
    );
    create_measure!(
        SubmissionLatency,
        "Submission Latency",
        "submission-latency",
        NANOSECONDS,
        lower
    );
    create_measure!(
        CpuUtilization,
        "CPU Utilization",
        "cpu-utilization",
        PERCENTAGE,
        unknown
    );
    create_measure!(
        ContextSwitches,
        "Context Switches",
        "context-switches",
        "switches",
        lower
    );
    create_measure!(
        MajorPageFaults,
        "Major Page Faults",
        "major-page-faults",
        "faults",
        lower
    );
    create_measure!(
        MinorPageFaults,
        "Minor Page Faults",
        "minor-page-faults",
        "faults",
        lower
    );
    create_measure!(IoErrors, "I/O Errors", "io-errors", "errors", lower);
    create_measure!(
        BitsThroughput,
        "Bits Throughput",
        "bits-throughput",
        BITS_PER_SECOND,
        higher
    );
    create_measure!(
        RoundTripTime,
        "Round-Trip Time",
        "round-trip-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        Retransmits,
        "Retransmits",
        "retransmits",
        "retransmits",
        lower
    );
    create_measure!(
        PacketJitter,
        "Packet Jitter",
        "packet-jitter",
        NANOSECONDS,
        lower
    );
    create_measure!(
        LostPackets,
        "Lost Packets",
        "lost-packets",
        "packets",
        lower
    );
    create_measure!(PacketLoss, "Packet Loss", "packet-loss", PERCENTAGE, lower);
    create_measure!(
        OutOfOrderPackets,
        "Out-of-Order Packets",
        "out-of-order-packets",
        "packets",
        lower
    );
    create_measure!(
        CongestionWindow,
        "Congestion Window",
        "congestion-window",
        BYTES,
        unknown
    );
    create_measure!(SendWindow, "Send Window", "send-window", BYTES, unknown);
    create_measure!(
        VoluntaryContextSwitches,
        "Voluntary Context Switches",
        "voluntary-context-switches",
        "switches",
        lower
    );
    create_measure!(
        InvoluntaryContextSwitches,
        "Involuntary Context Switches",
        "involuntary-context-switches",
        "switches",
        lower
    );
    create_measure!(BlockIo, "Block I/O", "block-io", "blocks", unknown);
}

pub mod reassure {
    create_measure!(Renders, "Renders", "renders", "renders", lower);
}

pub mod web {
    use bencher_valid::{BYTES, NANOSECONDS, PERCENTAGE};

    create_measure!(
        FirstContentfulPaint,
        "First Contentful Paint",
        "first-contentful-paint",
        NANOSECONDS,
        lower
    );
    create_measure!(
        LargestContentfulPaint,
        "Largest Contentful Paint",
        "largest-contentful-paint",
        NANOSECONDS,
        lower
    );
    create_measure!(
        TotalBlockingTime,
        "Total Blocking Time",
        "total-blocking-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        CumulativeLayoutShift,
        "Cumulative Layout Shift",
        "cumulative-layout-shift",
        "layout shift score",
        lower
    );
    create_measure!(SpeedIndex, "Speed Index", "speed-index", NANOSECONDS, lower);
    create_measure!(
        TimeToInteractive,
        "Time to Interactive",
        "time-to-interactive",
        NANOSECONDS,
        lower
    );
    create_measure!(
        MaxPotentialFirstInputDelay,
        "Max Potential First Input Delay",
        "max-potential-first-input-delay",
        NANOSECONDS,
        lower
    );
    create_measure!(
        ServerResponseTime,
        "Server Response Time",
        "server-response-time",
        NANOSECONDS,
        lower
    );
    create_measure!(TransferSize, "Transfer Size", "transfer-size", BYTES, lower);
    create_measure!(
        DomElements,
        "DOM Elements",
        "dom-elements",
        "elements",
        lower
    );
    create_measure!(
        MainThreadTime,
        "Main-Thread Time",
        "main-thread-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        ScriptExecutionTime,
        "Script Execution Time",
        "script-execution-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        CategoryScore,
        "Category Score",
        "category-score",
        PERCENTAGE,
        higher
    );
}

pub mod iai {
    create_measure!(
        Instructions,
        "Instructions",
        "instructions",
        "instructions",
        lower
    );
    create_measure!(
        L1Accesses,
        "L1 Accesses",
        "l1-accesses",
        "accesses",
        unknown
    );
    create_measure!(
        L2Accesses,
        "L2 Accesses",
        "l2-accesses",
        "accesses",
        unknown
    );
    create_measure!(
        RamAccesses,
        "RAM Accesses",
        "ram-accesses",
        "accesses",
        lower
    );
    create_measure!(
        EstimatedCycles,
        "Estimated Cycles",
        "estimated-cycles",
        "cycles",
        lower
    );
}

pub mod noise {
    use bencher_valid::{DECIBELS, PERCENTAGE};

    create_measure!(
        ComputeJitter,
        "Compute Jitter",
        "compute-jitter",
        PERCENTAGE,
        lower
    );
    create_measure!(
        CacheJitter,
        "Cache Jitter",
        "cache-jitter",
        PERCENTAGE,
        lower
    );
    create_measure!(IoJitter, "I/O Jitter", "io-jitter", PERCENTAGE, lower);
    create_measure!(CpuSteal, "CPU Steal", "cpu-steal", PERCENTAGE, lower);
    create_measure!(NoiseScore, "Noise Score", "noise-score", DECIBELS, lower);
}

pub mod gungraun {
    use bencher_valid::{BYTES, NANOSECONDS};

    // Callgrind and Cachegrind
    create_measure!(
        Instructions,
        "Instructions",
        "instructions",
        "instructions",
        lower
    );
    create_measure!(L1Hits, "L1 Hits", "l1-hits", "hits", unknown);
    create_measure!(L2Hits, "L2 Hits", "l2-hits", "hits", unknown);
    create_measure!(LLHits, "LL Hits", "ll-hits", "hits", unknown);
    create_measure!(RamHits, "RAM Hits", "ram-hits", "hits", lower);
    create_measure!(
        TotalReadWrite,
        "Total read+write",
        "total-read-write",
        "reads/writes",
        unknown
    );
    create_measure!(
        EstimatedCycles,
        "Estimated Cycles",
        "estimated-cycles",
        "cycles",
        lower
    );

    create_measure!(GlobalBusEvents, "Ge", "global-bus-events", "events", lower);

    create_measure!(Dr, "Dr", "dr", "reads", unknown);
    create_measure!(Dw, "Dw", "dw", "writes", unknown);
    create_measure!(I1mr, "I1mr", "i1mr", "misses (reads)", lower);
    create_measure!(D1mr, "D1mr", "d1mr", "misses (reads)", lower);
    create_measure!(D1mw, "D1mw", "d1mw", "misses (writes)", lower);
    create_measure!(ILmr, "ILmr", "ilmr", "misses (reads)", lower);
    create_measure!(DLmr, "DLmr", "dlmr", "misses (reads)", lower);
    create_measure!(DLmw, "DLmw", "dlmw", "misses (writes)", lower);
    create_measure!(
        I1MissRate,
        "I1 Miss Rate",
        "i1-miss-rate",
        "misses (%)",
        lower
    );
    create_measure!(
        LLiMissRate,
        "LLi Miss Rate",
        "lli-miss-rate",
        "misses (%)",
        lower
    );
    create_measure!(
        D1MissRate,
        "D1 Miss Rate",
        "d1-miss-rate",
        "misses (%)",
        lower
    );
    create_measure!(
        LLdMissRate,
        "LLd Miss Rate",
        "lld-miss-rate",
        "misses (%)",
        lower
    );
    create_measure!(
        LLMissRate,
        "LL Miss Rate",
        "ll-miss-rate",
        "misses (%)",
        lower
    );
    create_measure!(L1HitRate, "L1 Hit Rate", "l1-hit-rate", "hits (%)", higher);
    create_measure!(LLHitRate, "LL Hit Rate", "ll-hit-rate", "hits (%)", unknown);
    create_measure!(
        RamHitRate,
        "RAM Hit Rate",
        "ram-hit-rate",
        "hits (%)",
        lower
    );
    create_measure!(SysCount, "SysCount", "sys-count", "syscalls", lower);
    create_measure!(SysTime, "SysTime", "sys-time", "msec/usec/nsec", lower);
    create_measure!(SysCpuTime, "SysCpuTime", "sys-cpu-time", "nsec", lower);
    create_measure!(Bc, "Bc", "bc", "branches", unknown);
    create_measure!(Bcm, "Bcm", "bcm", "branches", lower);
    create_measure!(Bi, "Bi", "bi", "branches", unknown);
    create_measure!(Bim, "Bim", "bim", "branches", lower);
    create_measure!(ILdmr, "ILdmr", "ildmr", "misses (reads)", lower);
    create_measure!(DLdmr, "DLdmr", "dldmr", "misses (reads)", lower);
    create_measure!(DLdmw, "DLdmw", "dldmw", "misses (writes)", lower);
    create_measure!(
        AcCost1,
        "AcCost1",
        "accost1",
        "temporal locality count",
        lower
    );
    create_measure!(
        AcCost2,
        "AcCost2",
        "accost2",
        "temporal locality count",
        lower
    );
    create_measure!(SpLoss1, "SpLoss1", "sploss1", "spatial loss count", lower);
    create_measure!(SpLoss2, "SpLoss2", "sploss2", "spatial loss count", lower);

    // DHAT
    create_measure!(TotalBytes, "Total bytes", "total-bytes", BYTES, lower);
    create_measure!(TotalBlocks, "Total blocks", "total-blocks", "blocks", lower);
    create_measure!(
        AtTGmaxBytes,
        "At t-gmax bytes",
        "at-t-gmax-bytes",
        BYTES,
        lower
    );

    create_measure!(TotalUnits, "Total units", "total-units", "units", unknown);
    create_measure!(
        TotalEvents,
        "Total events",
        "total-events",
        "events",
        unknown
    );
    create_measure!(
        TotalLifetimes,
        "Total lifetimes",
        "total-lifetimes",
        "lifetimes",
        unknown
    );

    create_measure!(
        AtTGmaxBlocks,
        "At t-gmax blocks",
        "at-t-gmax-blocks",
        "blocks",
        lower
    );
    create_measure!(
        AtTEndBytes,
        "At t-end bytes",
        "at-t-end-bytes",
        BYTES,
        lower
    );
    create_measure!(
        AtTEndBlocks,
        "At t-end blocks",
        "at-t-end-blocks",
        "blocks",
        lower
    );
    create_measure!(ReadsBytes, "Reads bytes", "reads-bytes", BYTES, unknown);
    create_measure!(WritesBytes, "Writes bytes", "writes-bytes", BYTES, unknown);
    create_measure!(MaximumBytes, "Maximum bytes", "maximum-bytes", BYTES, lower);
    create_measure!(
        MaximumBlocks,
        "Maximum blocks",
        "maximum-blocks",
        "blocks",
        lower
    );

    // The process time of one profile, one tool's run of the benchmark
    create_measure!(
        ProfileTime,
        "Profile Time",
        "profile-time",
        NANOSECONDS,
        lower
    );

    // Memcheck
    create_measure!(
        MemcheckErrors,
        "Errors",
        "Memcheck Errors",
        "memcheck-errors",
        "errors",
        lower
    );
    create_measure!(
        MemcheckContexts,
        "Contexts",
        "Memcheck Contexts",
        "memcheck-contexts",
        "contexts",
        lower
    );
    create_measure!(
        MemcheckSuppressedErrors,
        "Suppressed Errors",
        "Memcheck Suppressed Errors",
        "memcheck-suppressed-errors",
        "suppressed errors",
        unknown
    );
    create_measure!(
        MemcheckSuppressedContexts,
        "Suppressed Contexts",
        "Memcheck Suppressed Contexts",
        "memcheck-suppressed-contexts",
        "suppressed contexts",
        unknown
    );

    // Helgrind
    create_measure!(
        HelgrindErrors,
        "Errors",
        "Helgrind Errors",
        "helgrind-errors",
        "errors",
        lower
    );
    create_measure!(
        HelgrindContexts,
        "Contexts",
        "Helgrind Contexts",
        "helgrind-contexts",
        "contexts",
        lower
    );
    create_measure!(
        HelgrindSuppressedErrors,
        "Suppressed Errors",
        "Helgrind Suppressed Errors",
        "helgrind-suppressed-errors",
        "suppressed errors",
        unknown
    );
    create_measure!(
        HelgrindSuppressedContexts,
        "Suppressed Contexts",
        "Helgrind Suppressed Contexts",
        "helgrind-suppressed-contexts",
        "suppressed contexts",
        unknown
    );

    // Drd
    create_measure!(
        DrdErrors,
        "Errors",
        "DRD Errors",
        "drd-errors",
        "errors",
        lower
    );
    create_measure!(
        DrdContexts,
        "Contexts",
        "DRD Contexts",
        "drd-contexts",
        "contexts",
        lower
    );
    create_measure!(
        DrdSuppressedErrors,
        "Suppressed Errors",
        "DRD Suppressed Errors",
        "drd-suppressed-errors",
        "suppressed errors",
        unknown
    );
    create_measure!(
        DrdSuppressedContexts,
        "Suppressed Contexts",
        "DRD Suppressed Contexts",
        "drd-suppressed-contexts",
        "suppressed contexts",
        unknown
    );
}

pub mod swift {
    use bencher_valid::BYTES;

    create_measure!(
        PeakMemoryDelta,
        "Peak Memory Delta",
        "peak-memory-delta",
        BYTES,
        lower
    );
    create_measure!(
        PeakVirtualMemory,
        "Peak Virtual Memory",
        "peak-virtual-memory",
        BYTES,
        lower
    );
    create_measure!(
        SmallAllocations,
        "Small Allocations",
        "small-allocations",
        "allocations",
        lower
    );
    create_measure!(
        LargeAllocations,
        "Large Allocations",
        "large-allocations",
        "allocations",
        lower
    );
    create_measure!(
        UnfreedAllocations,
        "Unfreed Allocations",
        "unfreed-allocations",
        "allocations",
        lower
    );
    create_measure!(UnfreedBytes, "Unfreed Bytes", "unfreed-bytes", BYTES, lower);
    create_measure!(
        LeakedResidentMemory,
        "Leaked Resident Memory",
        "leaked-resident-memory",
        BYTES,
        lower
    );
    create_measure!(
        AllocatedResidentMemory,
        "Allocated Resident Memory",
        "allocated-resident-memory",
        BYTES,
        lower
    );
    create_measure!(LogicalIo, "Logical I/O", "logical-io", BYTES, unknown);
    create_measure!(PhysicalIo, "Physical I/O", "physical-io", BYTES, unknown);
    create_measure!(
        PeakThreads,
        "Peak Threads",
        "peak-threads",
        "threads",
        unknown
    );
    create_measure!(
        RunningThreads,
        "Running Threads",
        "running-threads",
        "threads",
        unknown
    );
    create_measure!(
        ObjectAllocations,
        "Object Allocations",
        "object-allocations",
        "objects",
        lower
    );
    create_measure!(Retains, "Retains", "retains", "retains", lower);
    create_measure!(Releases, "Releases", "releases", "releases", lower);
    create_measure!(
        UnreleasedReferences,
        "Unreleased References",
        "unreleased-references",
        "references",
        lower
    );
}

pub mod haskell {
    use bencher_valid::{BYTES, NANOSECONDS};

    create_measure!(GcCopied, "GC Copied", "gc-copied", BYTES, lower);
    create_measure!(
        GcCollections,
        "GC Collections",
        "gc-collections",
        "collections",
        lower
    );
    create_measure!(
        GcWallTime,
        "GC Wall Time",
        "gc-wall-time",
        NANOSECONDS,
        lower
    );
    create_measure!(GcCpuTime, "GC CPU Time", "gc-cpu-time", NANOSECONDS, lower);
    create_measure!(
        MutatorWallTime,
        "Mutator Wall Time",
        "mutator-wall-time",
        NANOSECONDS,
        lower
    );
    create_measure!(
        MutatorCpuTime,
        "Mutator CPU Time",
        "mutator-cpu-time",
        NANOSECONDS,
        lower
    );
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bencher_valid::{BUILT_IN_UNITS, ResourceName, Scale};

    use super::{ALL, http::Responses};

    /// The slug of every measure this file declares, read from its source.
    fn declared() -> HashSet<String> {
        let source = include_str!("built_in.rs");
        let call = concat!("create_measure", "!(");
        source
            .split(call)
            .skip(1)
            .map(|rest| {
                let (args, _) = rest.split_once(");").unwrap();
                let literals = args.split('"').skip(1).step_by(2).collect::<Vec<_>>();
                // The slug is the last literal before the units, which may be a constant.
                let units_is_literal = args
                    .trim_end()
                    .trim_end_matches(',')
                    .rsplit(',')
                    .nth(1)
                    .is_some_and(|units| units.trim().starts_with('"'));
                let slug = if units_is_literal {
                    literals[literals.len() - 2]
                } else {
                    literals[literals.len() - 1]
                };
                slug.to_owned()
            })
            .collect()
    }

    // Kills a measure an adapter emits that the server does not look up, which the server then
    // creates with its slug for a name, in the generic unit, and with no direction.
    #[test]
    fn every_declared_measure_is_looked_up() {
        let listed = ALL
            .iter()
            .map(|built_in| built_in.slug.to_owned())
            .collect::<HashSet<_>>();
        let declared = declared();
        assert!(
            listed.is_subset(&declared),
            "the source reads every listed slug"
        );
        let missing = declared.difference(&listed).collect::<Vec<_>>();
        assert!(missing.is_empty(), "not looked up: {missing:?}");
    }

    // Kills units that the console cannot offer for a formula.
    #[test]
    fn the_built_in_units_are_those_of_every_built_in_measure() {
        let mut units = Vec::new();
        for of in ALL
            .iter()
            .map(|built_in| built_in.units)
            .chain([Responses::UNITS_STR])
        {
            if !units.contains(&of) {
                units.push(of);
            }
        }
        assert_eq!(BUILT_IN_UNITS, units);
    }

    // Kills a default scale for units that no built-in measure has, such as `ops/s` alone.
    #[test]
    fn each_default_scale_is_of_built_in_units() {
        #[derive(serde::Deserialize)]
        struct Vectors {
            defaults: Vec<DefaultScale>,
        }
        #[derive(serde::Deserialize)]
        struct DefaultScale {
            units: ResourceName,
            scale: Scale,
        }

        let vectors: Vectors =
            serde_json::from_str(include_str!("../../../../bencher_valid/src/scale.json")).unwrap();
        for DefaultScale { units, scale } in vectors.defaults {
            let built_in = ALL.iter().any(|built_in| built_in.units == units.as_ref());
            assert!(built_in || scale.is_empty(), "{units}");
        }
    }
}
