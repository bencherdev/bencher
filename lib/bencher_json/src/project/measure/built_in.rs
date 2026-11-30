use crate::{JsonNewMeasure, MeasureNameId};

pub trait BuiltInMeasure {
    const NAME_STR: &'static str;
    const DISPLAY_STR: Option<&'static str>;
    const SLUG_STR: &'static str;
    const UNITS_STR: &'static str;

    #[expect(clippy::expect_used, reason = "infallible parse of known value")]
    fn name_id() -> MeasureNameId {
        Self::SLUG_STR
            .parse()
            .expect("Failed to parse measure slug.")
    }

    fn from_str(measure_str: &str) -> Option<JsonNewMeasure> {
        (Self::DISPLAY_STR.is_some_and(|display| measure_str == display)
            || measure_str == Self::NAME_STR
            || measure_str == Self::SLUG_STR)
            .then(Self::new_json)
    }

    #[expect(clippy::expect_used, reason = "infallible parse of known values")]
    fn new_json() -> JsonNewMeasure {
        JsonNewMeasure {
            name: Self::DISPLAY_STR
                .unwrap_or(Self::NAME_STR)
                .parse()
                .expect("Failed to parse measure name."),
            slug: Some(
                Self::SLUG_STR
                    .parse()
                    .expect("Failed to parse measure slug."),
            ),
            units: Self::UNITS_STR
                .parse()
                .expect("Failed to parse measure units."),
        }
    }
}

macro_rules! create_measure {
    ($id:ident, $name:literal, $slug:literal, $units:expr) => {
        pub struct $id;

        impl crate::project::measure::built_in::BuiltInMeasure for $id {
            const NAME_STR: &'static str = $name;
            const DISPLAY_STR: Option<&'static str> = None;
            const SLUG_STR: &'static str = $slug;
            const UNITS_STR: &'static str = $units;
        }
    };
    ($id:ident, $name:literal, $display:literal, $slug:literal, $units:expr) => {
        pub struct $id;

        impl crate::project::measure::built_in::BuiltInMeasure for $id {
            const NAME_STR: &'static str = $name;
            const DISPLAY_STR: Option<&'static str> = Some($display);
            const SLUG_STR: &'static str = $slug;
            const UNITS_STR: &'static str = $units;
        }
    };
}

pub mod default {
    use bencher_valid::{BYTES, NANOSECONDS};

    create_measure!(Latency, "Latency", "latency", NANOSECONDS);
    create_measure!(
        Throughput,
        "Throughput",
        "throughput",
        "operations / second (ops/s)"
    );
    create_measure!(
        BytesThroughput,
        "Bytes Throughput",
        "bytes-throughput",
        "bytes / second (B/s)"
    );
    create_measure!(Cycles, "Cycles", "cycles", "cycles");
    create_measure!(CpuTime, "CPU Time", "cpu-time", NANOSECONDS);
    create_measure!(Allocations, "Allocations", "allocations", "allocations");
    create_measure!(PageFaults, "Page Faults", "page-faults", "faults");
    create_measure!(UserTime, "User Time", "user-time", NANOSECONDS);
    create_measure!(SystemTime, "System Time", "system-time", NANOSECONDS);
    create_measure!(Memory, "Memory", "memory", BYTES);
    create_measure!(PeakMemory, "Peak Memory", "peak-memory", BYTES);
    create_measure!(
        CacheReferences,
        "Cache References",
        "cache-references",
        "references"
    );
    create_measure!(CacheMisses, "Cache Misses", "cache-misses", "misses");
    create_measure!(BranchMisses, "Branch Misses", "branch-misses", "misses");
}

pub mod json {
    use bencher_valid::{BYTES, SECONDS};

    create_measure!(BuildTime, "Build Time", "build-time", SECONDS);
    create_measure!(FileSize, "File Size", "file-size", BYTES);
}

pub mod dotnet {
    use bencher_valid::BYTES;

    create_measure!(Allocated, "Allocated", "allocated", BYTES);
    create_measure!(Gen0Collects, "Gen0 Collects", "gen0-collects", "collects");
    create_measure!(Gen1Collects, "Gen1 Collects", "gen1-collects", "collects");
    create_measure!(Gen2Collects, "Gen2 Collects", "gen2-collects", "collects");
    create_measure!(
        TotalOperations,
        "Total Operations",
        "total-operations",
        "operations"
    );
    create_measure!(
        Gen0CollectsPer1000Ops,
        "Gen0 Collects per 1000 Operations",
        "gen0-collects-per-1000-ops",
        "collects / 1000 operations"
    );
    create_measure!(
        Gen1CollectsPer1000Ops,
        "Gen1 Collects per 1000 Operations",
        "gen1-collects-per-1000-ops",
        "collects / 1000 operations"
    );
    create_measure!(
        Gen2CollectsPer1000Ops,
        "Gen2 Collects per 1000 Operations",
        "gen2-collects-per-1000-ops",
        "collects / 1000 operations"
    );
}

pub mod divan {
    use bencher_valid::BYTES;

    create_measure!(
        CharsThroughput,
        "Chars Throughput",
        "chars-throughput",
        "characters / second (char/s)"
    );
    create_measure!(
        CyclesThroughput,
        "Cycles Throughput",
        "cycles-throughput",
        "cycles / second (Hz)"
    );
    create_measure!(
        Deallocations,
        "Deallocations",
        "deallocations",
        "deallocations"
    );
    create_measure!(Deallocated, "Deallocated", "deallocated", BYTES);
    create_measure!(Grows, "Grows", "grows", "grows");
    create_measure!(Grown, "Grown", "grown", BYTES);
    create_measure!(Shrinks, "Shrinks", "shrinks", "shrinks");
    create_measure!(Shrunk, "Shrunk", "shrunk", BYTES);
    create_measure!(
        MaxAllocations,
        "Max Allocations",
        "max-allocations",
        "allocations"
    );
    create_measure!(MaxAllocated, "Max Allocated", "max-allocated", BYTES);
}

pub mod jmh {
    use bencher_valid::NANOSECONDS;

    create_measure!(SampleTime, "Sample Time", "sample-time", NANOSECONDS);
    create_measure!(
        SingleShotTime,
        "Single Shot Time",
        "single-shot-time",
        NANOSECONDS
    );
}

pub mod mitata {
    use bencher_valid::{BYTES, NANOSECONDS};

    create_measure!(Heap, "Heap", "heap", BYTES);
    create_measure!(GcTime, "GC Time", "gc-time", NANOSECONDS);
    create_measure!(Branches, "Branches", "branches", "branches");
    create_measure!(StallCycles, "Stall Cycles", "stall-cycles", "cycles");
    create_measure!(
        LoadsAndStores,
        "Loads and Stores",
        "loads-and-stores",
        "instructions"
    );
    create_measure!(L1LoadMisses, "L1 Load Misses", "l1-load-misses", "misses");
    create_measure!(
        L1StoreMisses,
        "L1 Store Misses",
        "l1-store-misses",
        "misses"
    );
}

pub mod http {
    use bencher_valid::{BYTES, NANOSECONDS, PERCENTAGE};

    use crate::{JsonNewMeasure, MeasureNameId};

    create_measure!(Requests, "Requests", "requests", "requests");
    create_measure!(
        FailedRequests,
        "Failed Requests",
        "failed-requests",
        "requests"
    );
    create_measure!(FailureRatio, "Failure Ratio", "failure-ratio", PERCENTAGE);
    create_measure!(CheckRatio, "Check Ratio", "check-ratio", PERCENTAGE);
    create_measure!(CheckPasses, "Check Passes", "check-passes", "checks");
    create_measure!(CheckFailures, "Check Failures", "check-failures", "checks");
    create_measure!(Iterations, "Iterations", "iterations", "iterations");
    create_measure!(
        DroppedIterations,
        "Dropped Iterations",
        "dropped-iterations",
        "iterations"
    );
    create_measure!(
        IterationThroughput,
        "Iteration Throughput",
        "iteration-throughput",
        "iterations / second (iterations/s)"
    );
    create_measure!(BlockedTime, "Blocked Time", "blocked-time", NANOSECONDS);
    create_measure!(
        ConnectingTime,
        "Connecting Time",
        "connecting-time",
        NANOSECONDS
    );
    create_measure!(
        TlsHandshakingTime,
        "TLS Handshaking Time",
        "tls-handshaking-time",
        NANOSECONDS
    );
    create_measure!(SendingTime, "Sending Time", "sending-time", NANOSECONDS);
    create_measure!(WaitingTime, "Waiting Time", "waiting-time", NANOSECONDS);
    create_measure!(
        ReceivingTime,
        "Receiving Time",
        "receiving-time",
        NANOSECONDS
    );
    create_measure!(
        IterationTime,
        "Iteration Time",
        "iteration-time",
        NANOSECONDS
    );
    create_measure!(GroupTime, "Group Time", "group-time", NANOSECONDS);
    create_measure!(ConnectErrors, "Connect Errors", "connect-errors", "errors");
    create_measure!(ReadErrors, "Read Errors", "read-errors", "errors");
    create_measure!(WriteErrors, "Write Errors", "write-errors", "errors");
    create_measure!(Timeouts, "Timeouts", "timeouts", "timeouts");
    create_measure!(
        ErrorResponses,
        "Error Responses",
        "error-responses",
        "responses"
    );
    create_measure!(
        UncorrectedLatency,
        "Uncorrected Latency",
        "uncorrected-latency",
        NANOSECONDS
    );
    create_measure!(SuccessRatio, "Success Ratio", "success-ratio", PERCENTAGE);
    create_measure!(
        TimeToFirstByte,
        "Time to First Byte",
        "time-to-first-byte",
        NANOSECONDS
    );
    create_measure!(
        DnsLookupTime,
        "DNS Lookup Time",
        "dns-lookup-time",
        NANOSECONDS
    );
    create_measure!(
        DnsDialupTime,
        "DNS Dialup Time",
        "dns-dialup-time",
        NANOSECONDS
    );
    create_measure!(
        SizePerRequest,
        "Size per Request",
        "size-per-request",
        BYTES
    );
    create_measure!(Responses1xx, "Responses 1xx", "responses-1xx", "responses");
    create_measure!(Responses2xx, "Responses 2xx", "responses-2xx", "responses");
    create_measure!(Responses3xx, "Responses 3xx", "responses-3xx", "responses");
    create_measure!(Responses4xx, "Responses 4xx", "responses-4xx", "responses");
    create_measure!(Responses5xx, "Responses 5xx", "responses-5xx", "responses");
    create_measure!(
        ConnectionsOpened,
        "Connections Opened",
        "connections-opened",
        "connections"
    );
    create_measure!(
        FailedIterations,
        "Failed Iterations",
        "failed-iterations",
        "iterations"
    );
    create_measure!(RequestTime, "Request Time", "request-time", NANOSECONDS);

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
            })
        }
    }
}

/// The calls that ended with each status code gRPC registers, named as the gRPC spec names the
/// code, in kebab case.
pub mod grpc {
    create_measure!(StatusOk, "gRPC Status OK", "grpc-status-ok", "responses");
    create_measure!(
        StatusCancelled,
        "gRPC Status Cancelled",
        "grpc-status-cancelled",
        "responses"
    );
    create_measure!(
        StatusUnknown,
        "gRPC Status Unknown",
        "grpc-status-unknown",
        "responses"
    );
    create_measure!(
        StatusInvalidArgument,
        "gRPC Status Invalid Argument",
        "grpc-status-invalid-argument",
        "responses"
    );
    create_measure!(
        StatusDeadlineExceeded,
        "gRPC Status Deadline Exceeded",
        "grpc-status-deadline-exceeded",
        "responses"
    );
    create_measure!(
        StatusNotFound,
        "gRPC Status Not Found",
        "grpc-status-not-found",
        "responses"
    );
    create_measure!(
        StatusAlreadyExists,
        "gRPC Status Already Exists",
        "grpc-status-already-exists",
        "responses"
    );
    create_measure!(
        StatusPermissionDenied,
        "gRPC Status Permission Denied",
        "grpc-status-permission-denied",
        "responses"
    );
    create_measure!(
        StatusResourceExhausted,
        "gRPC Status Resource Exhausted",
        "grpc-status-resource-exhausted",
        "responses"
    );
    create_measure!(
        StatusFailedPrecondition,
        "gRPC Status Failed Precondition",
        "grpc-status-failed-precondition",
        "responses"
    );
    create_measure!(
        StatusAborted,
        "gRPC Status Aborted",
        "grpc-status-aborted",
        "responses"
    );
    create_measure!(
        StatusOutOfRange,
        "gRPC Status Out of Range",
        "grpc-status-out-of-range",
        "responses"
    );
    create_measure!(
        StatusUnimplemented,
        "gRPC Status Unimplemented",
        "grpc-status-unimplemented",
        "responses"
    );
    create_measure!(
        StatusInternal,
        "gRPC Status Internal",
        "grpc-status-internal",
        "responses"
    );
    create_measure!(
        StatusUnavailable,
        "gRPC Status Unavailable",
        "grpc-status-unavailable",
        "responses"
    );
    create_measure!(
        StatusDataLoss,
        "gRPC Status Data Loss",
        "grpc-status-data-loss",
        "responses"
    );
    create_measure!(
        StatusUnauthenticated,
        "gRPC Status Unauthenticated",
        "grpc-status-unauthenticated",
        "responses"
    );
}

pub mod systems {
    use bencher_valid::{BYTES, NANOSECONDS, PERCENTAGE};

    create_measure!(
        CompletionLatency,
        "Completion Latency",
        "completion-latency",
        NANOSECONDS
    );
    create_measure!(
        SubmissionLatency,
        "Submission Latency",
        "submission-latency",
        NANOSECONDS
    );
    create_measure!(
        CpuUtilization,
        "CPU Utilization",
        "cpu-utilization",
        PERCENTAGE
    );
    create_measure!(
        ContextSwitches,
        "Context Switches",
        "context-switches",
        "switches"
    );
    create_measure!(
        MajorPageFaults,
        "Major Page Faults",
        "major-page-faults",
        "faults"
    );
    create_measure!(
        MinorPageFaults,
        "Minor Page Faults",
        "minor-page-faults",
        "faults"
    );
    create_measure!(IoErrors, "I/O Errors", "io-errors", "errors");
    create_measure!(
        BitsThroughput,
        "Bits Throughput",
        "bits-throughput",
        "bits / second (b/s)"
    );
    create_measure!(
        RoundTripTime,
        "Round-Trip Time",
        "round-trip-time",
        NANOSECONDS
    );
    create_measure!(Retransmits, "Retransmits", "retransmits", "retransmits");
    create_measure!(PacketJitter, "Packet Jitter", "packet-jitter", NANOSECONDS);
    create_measure!(LostPackets, "Lost Packets", "lost-packets", "packets");
    create_measure!(PacketLoss, "Packet Loss", "packet-loss", PERCENTAGE);
    create_measure!(
        OutOfOrderPackets,
        "Out-of-Order Packets",
        "out-of-order-packets",
        "packets"
    );
    create_measure!(
        CongestionWindow,
        "Congestion Window",
        "congestion-window",
        BYTES
    );
    create_measure!(SendWindow, "Send Window", "send-window", BYTES);
    create_measure!(
        VoluntaryContextSwitches,
        "Voluntary Context Switches",
        "voluntary-context-switches",
        "switches"
    );
    create_measure!(
        InvoluntaryContextSwitches,
        "Involuntary Context Switches",
        "involuntary-context-switches",
        "switches"
    );
    create_measure!(BlockIo, "Block I/O", "block-io", "blocks");
}

pub mod reassure {
    create_measure!(Renders, "Renders", "renders", "renders");
}

pub mod web {
    use bencher_valid::{BYTES, NANOSECONDS, PERCENTAGE};

    create_measure!(
        FirstContentfulPaint,
        "First Contentful Paint",
        "first-contentful-paint",
        NANOSECONDS
    );
    create_measure!(
        LargestContentfulPaint,
        "Largest Contentful Paint",
        "largest-contentful-paint",
        NANOSECONDS
    );
    create_measure!(
        TotalBlockingTime,
        "Total Blocking Time",
        "total-blocking-time",
        NANOSECONDS
    );
    create_measure!(
        CumulativeLayoutShift,
        "Cumulative Layout Shift",
        "cumulative-layout-shift",
        "layout shift score"
    );
    create_measure!(SpeedIndex, "Speed Index", "speed-index", NANOSECONDS);
    create_measure!(
        TimeToInteractive,
        "Time to Interactive",
        "time-to-interactive",
        NANOSECONDS
    );
    create_measure!(
        MaxPotentialFirstInputDelay,
        "Max Potential First Input Delay",
        "max-potential-first-input-delay",
        NANOSECONDS
    );
    create_measure!(
        ServerResponseTime,
        "Server Response Time",
        "server-response-time",
        NANOSECONDS
    );
    create_measure!(TransferSize, "Transfer Size", "transfer-size", BYTES);
    create_measure!(DomElements, "DOM Elements", "dom-elements", "elements");
    create_measure!(
        MainThreadTime,
        "Main-Thread Time",
        "main-thread-time",
        NANOSECONDS
    );
    create_measure!(
        ScriptExecutionTime,
        "Script Execution Time",
        "script-execution-time",
        NANOSECONDS
    );
    create_measure!(
        CategoryScore,
        "Category Score",
        "category-score",
        PERCENTAGE
    );
}

pub mod iai {
    create_measure!(Instructions, "Instructions", "instructions", "instructions");
    create_measure!(L1Accesses, "L1 Accesses", "l1-accesses", "accesses");
    create_measure!(L2Accesses, "L2 Accesses", "l2-accesses", "accesses");
    create_measure!(RamAccesses, "RAM Accesses", "ram-accesses", "accesses");
    create_measure!(
        EstimatedCycles,
        "Estimated Cycles",
        "estimated-cycles",
        "cycles"
    );
}

pub mod noise {
    use bencher_valid::{DECIBELS, PERCENTAGE};

    create_measure!(
        ComputeJitter,
        "Compute Jitter",
        "compute-jitter",
        PERCENTAGE
    );
    create_measure!(CacheJitter, "Cache Jitter", "cache-jitter", PERCENTAGE);
    create_measure!(IoJitter, "I/O Jitter", "io-jitter", PERCENTAGE);
    create_measure!(CpuSteal, "CPU Steal", "cpu-steal", PERCENTAGE);
    create_measure!(NoiseScore, "Noise Score", "noise-score", DECIBELS);
}

pub mod gungraun {
    use bencher_valid::{BYTES, NANOSECONDS};

    create_measure!(Unknown, "Unknown", "unknown-metric", "unknown");

    // Callgrind and Cachegrind
    create_measure!(Instructions, "Instructions", "instructions", "instructions");
    create_measure!(L1Hits, "L1 Hits", "l1-hits", "hits");
    create_measure!(L2Hits, "L2 Hits", "l2-hits", "hits");
    create_measure!(LLHits, "LL Hits", "ll-hits", "hits");
    create_measure!(RamHits, "RAM Hits", "ram-hits", "hits");
    create_measure!(
        TotalReadWrite,
        "Total read+write",
        "total-read-write",
        "reads/writes"
    );
    create_measure!(
        EstimatedCycles,
        "Estimated Cycles",
        "estimated-cycles",
        "cycles"
    );

    create_measure!(GlobalBusEvents, "Ge", "global-bus-events", "events");

    create_measure!(Dr, "Dr", "dr", "reads");
    create_measure!(Dw, "Dw", "dw", "writes");
    create_measure!(I1mr, "I1mr", "i1mr", "misses (reads)");
    create_measure!(D1mr, "D1mr", "d1mr", "misses (reads)");
    create_measure!(D1mw, "D1mw", "d1mw", "misses (writes)");
    create_measure!(ILmr, "ILmr", "ilmr", "misses (reads)");
    create_measure!(DLmr, "DLmr", "dlmr", "misses (reads)");
    create_measure!(DLmw, "DLmw", "dlmw", "misses (writes)");
    create_measure!(I1MissRate, "I1 Miss Rate", "i1-miss-rate", "misses (%)");
    create_measure!(LLiMissRate, "LLi Miss Rate", "lli-miss-rate", "misses (%)");
    create_measure!(D1MissRate, "D1 Miss Rate", "d1-miss-rate", "misses (%)");
    create_measure!(LLdMissRate, "LLd Miss Rate", "lld-miss-rate", "misses (%)");
    create_measure!(LLMissRate, "LL Miss Rate", "ll-miss-rate", "misses (%)");
    create_measure!(L1HitRate, "L1 Hit Rate", "l1-hit-rate", "hits (%)");
    create_measure!(LLHitRate, "LL Hit Rate", "ll-hit-rate", "hits (%)");
    create_measure!(RamHitRate, "RAM Hit Rate", "ram-hit-rate", "hits (%)");
    create_measure!(SysCount, "SysCount", "sys-count", "syscalls");
    create_measure!(SysTime, "SysTime", "sys-time", "msec/usec/nsec");
    create_measure!(SysCpuTime, "SysCpuTime", "sys-cpu-time", "nsec");
    create_measure!(Bc, "Bc", "bc", "branches");
    create_measure!(Bcm, "Bcm", "bcm", "branches");
    create_measure!(Bi, "Bi", "bi", "branches");
    create_measure!(Bim, "Bim", "bim", "branches");
    create_measure!(ILdmr, "ILdmr", "ildmr", "misses (reads)");
    create_measure!(DLdmr, "DLdmr", "dldmr", "misses (reads)");
    create_measure!(DLdmw, "DLdmw", "dldmw", "misses (writes)");
    create_measure!(AcCost1, "AcCost1", "accost1", "temporal locality count");
    create_measure!(AcCost2, "AcCost2", "accost2", "temporal locality count");
    create_measure!(SpLoss1, "SpLoss1", "sploss1", "spatial loss count");
    create_measure!(SpLoss2, "SpLoss2", "sploss2", "spatial loss count");

    // DHAT
    create_measure!(TotalBytes, "Total bytes", "total-bytes", BYTES);
    create_measure!(TotalBlocks, "Total blocks", "total-blocks", "blocks");
    create_measure!(AtTGmaxBytes, "At t-gmax bytes", "at-t-gmax-bytes", BYTES);

    create_measure!(TotalUnits, "Total units", "total-units", "units");
    create_measure!(TotalEvents, "Total events", "total-events", "events");
    create_measure!(
        TotalLifetimes,
        "Total lifetimes",
        "total-lifetimes",
        "lifetimes"
    );

    create_measure!(
        AtTGmaxBlocks,
        "At t-gmax blocks",
        "at-t-gmax-blocks",
        "blocks"
    );
    create_measure!(AtTEndBytes, "At t-end bytes", "at-t-end-bytes", BYTES);
    create_measure!(AtTEndBlocks, "At t-end blocks", "at-t-end-blocks", "blocks");
    create_measure!(ReadsBytes, "Reads bytes", "reads-bytes", BYTES);
    create_measure!(WritesBytes, "Writes bytes", "writes-bytes", BYTES);
    create_measure!(MaximumBytes, "Maximum bytes", "maximum-bytes", BYTES);
    create_measure!(MaximumBlocks, "Maximum blocks", "maximum-blocks", "blocks");

    // The process time of one profile, one tool's run of the benchmark
    create_measure!(ProfileTime, "Profile Time", "profile-time", NANOSECONDS);

    // Memcheck
    create_measure!(
        MemcheckErrors,
        "Errors",
        "Memcheck Errors",
        "memcheck-errors",
        "errors"
    );
    create_measure!(
        MemcheckContexts,
        "Contexts",
        "Memcheck Contexts",
        "memcheck-contexts",
        "contexts"
    );
    create_measure!(
        MemcheckSuppressedErrors,
        "Suppressed Errors",
        "Memcheck Suppressed Errors",
        "memcheck-suppressed-errors",
        "suppressed errors"
    );
    create_measure!(
        MemcheckSuppressedContexts,
        "Suppressed Contexts",
        "Memcheck Suppressed Contexts",
        "memcheck-suppressed-contexts",
        "suppressed contexts"
    );

    // Helgrind
    create_measure!(
        HelgrindErrors,
        "Errors",
        "Helgrind Errors",
        "helgrind-errors",
        "errors"
    );
    create_measure!(
        HelgrindContexts,
        "Contexts",
        "Helgrind Contexts",
        "helgrind-contexts",
        "contexts"
    );
    create_measure!(
        HelgrindSuppressedErrors,
        "Suppressed Errors",
        "Helgrind Suppressed Errors",
        "helgrind-suppressed-errors",
        "suppressed errors"
    );
    create_measure!(
        HelgrindSuppressedContexts,
        "Suppressed Contexts",
        "Helgrind Suppressed Contexts",
        "helgrind-suppressed-contexts",
        "suppressed contexts"
    );

    // Drd
    create_measure!(DrdErrors, "Errors", "DRD Errors", "drd-errors", "errors");
    create_measure!(
        DrdContexts,
        "Contexts",
        "DRD Contexts",
        "drd-contexts",
        "contexts"
    );
    create_measure!(
        DrdSuppressedErrors,
        "Suppressed Errors",
        "DRD Suppressed Errors",
        "drd-suppressed-errors",
        "suppressed errors"
    );
    create_measure!(
        DrdSuppressedContexts,
        "Suppressed Contexts",
        "DRD Suppressed Contexts",
        "drd-suppressed-contexts",
        "suppressed contexts"
    );
}

pub mod swift {
    use bencher_valid::BYTES;

    create_measure!(
        PeakMemoryDelta,
        "Peak Memory Delta",
        "peak-memory-delta",
        BYTES
    );
    create_measure!(
        PeakVirtualMemory,
        "Peak Virtual Memory",
        "peak-virtual-memory",
        BYTES
    );
    create_measure!(
        SmallAllocations,
        "Small Allocations",
        "small-allocations",
        "allocations"
    );
    create_measure!(
        LargeAllocations,
        "Large Allocations",
        "large-allocations",
        "allocations"
    );
    create_measure!(
        UnfreedAllocations,
        "Unfreed Allocations",
        "unfreed-allocations",
        "allocations"
    );
    create_measure!(UnfreedBytes, "Unfreed Bytes", "unfreed-bytes", BYTES);
    create_measure!(
        LeakedResidentMemory,
        "Leaked Resident Memory",
        "leaked-resident-memory",
        BYTES
    );
    create_measure!(
        AllocatedResidentMemory,
        "Allocated Resident Memory",
        "allocated-resident-memory",
        BYTES
    );
    create_measure!(LogicalIo, "Logical I/O", "logical-io", BYTES);
    create_measure!(PhysicalIo, "Physical I/O", "physical-io", BYTES);
    create_measure!(PeakThreads, "Peak Threads", "peak-threads", "threads");
    create_measure!(
        RunningThreads,
        "Running Threads",
        "running-threads",
        "threads"
    );
    create_measure!(
        ObjectAllocations,
        "Object Allocations",
        "object-allocations",
        "objects"
    );
    create_measure!(Retains, "Retains", "retains", "retains");
    create_measure!(Releases, "Releases", "releases", "releases");
    create_measure!(
        UnreleasedReferences,
        "Unreleased References",
        "unreleased-references",
        "references"
    );
}

pub mod haskell {
    use bencher_valid::BYTES;

    create_measure!(GcCopied, "GC Copied", "gc-copied", BYTES);
    create_measure!(
        GcCollections,
        "GC Collections",
        "gc-collections",
        "collections"
    );
}
