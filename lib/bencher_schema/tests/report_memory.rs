#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! The memory that the results of a report take while they are read follows what the report stores,
//! not how much its payloads hold.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering},
};

use bencher_json::{
    BmfVersion,
    project::report::{Adapter, JsonFold, JsonReportSettings},
};
use bencher_schema::model::project::report::{
    results::{
        ReportBmfVersion,
        held::{HeldResults, ReportLimits},
        reader::ResultsReader,
    },
    warning::ReportWarnings,
};

static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST_HELD: AtomicUsize = AtomicUsize::new(0);

/// The system's allocator, counting the bytes that all threads hold, since the blocking pool reads
/// the results.
struct Counting;

#[expect(unsafe_code, reason = "an allocator is unsafe to implement")]
// SAFETY: every call goes to the system's allocator as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        MOST_HELD.fetch_max(held, Ordering::Relaxed);
        // SAFETY: the caller keeps the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller keeps the contract of `dealloc`, and `ptr` is from `System`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// A report with many times what it stores is read in less memory than its payloads take, whichever
/// of its limits it passes, and also when it folds.
///
/// Kills: payloads that are copied or read all at once, results that are held until the last
/// payload is read, and a limit that is not kept while they are read.
#[tokio::test]
async fn a_report_is_read_in_less_memory_than_its_payloads() {
    let benchmarks: Vec<_> = (0..64)
        .map(|benchmark| format!(r#""bench-{benchmark}":{{"latency":{{"value":1}}}}"#))
        .collect();
    let payload = format!("{{{}}}", benchmarks.join(","));
    let iterations = vec![vec![payload.as_str()]; 1 << 11];
    let payloads = payload.len() * iterations.len();

    let few_iterations = ReportLimits {
        iterations: 8,
        ..ReportLimits::MAX
    };
    let few_rows = ReportLimits {
        rows: 512,
        ..ReportLimits::MAX
    };
    for (limits, fold) in [
        (few_iterations, None),
        (few_rows, None),
        (few_rows, Some(JsonFold::Max)),
    ] {
        let settings = JsonReportSettings::default();
        let version = ReportBmfVersion::new(None, BmfVersion::V0);
        let warnings = &mut ReportWarnings::default();
        let mut reader = ResultsReader::new(Adapter::JsonV0, &settings, version, warnings);
        let held = HeldResults::new(limits, fold, BmfVersion::V0);

        let before = HELD.load(Ordering::Relaxed);
        MOST_HELD.store(before, Ordering::Relaxed);
        let held = reader.read_all(&iterations, held).await.unwrap();
        let most = MOST_HELD.load(Ordering::Relaxed) - before;

        let case = format!("{limits:?} {fold:?}");
        assert!(most < payloads, "{most} of {payloads} bytes: {case}");
        assert!(!held.finish().0.is_empty(), "{case}");
    }
}
