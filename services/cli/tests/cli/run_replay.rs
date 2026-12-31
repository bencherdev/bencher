#![cfg(feature = "plus")]
#![expect(
    clippy::tests_outside_test_module,
    reason = "integration test of the `bencher` binary"
)]
//! `bencher run` against the API served in this process, which fails half way through a run.

use diesel::connection::SimpleConnection as _;

use crate::{
    artifacts::fixture,
    proxy::{Proxy, RUN},
};

/// Of 2 iterations, the second is slow, and raises an alert.
pub const REGRESSION: [&str; 12] = [
    "--iter",
    "2",
    "--threshold-measure",
    "latency",
    "--threshold-test",
    "static",
    "--threshold-upper-boundary",
    "10",
    "--error-on-alert",
    "sh",
    "-c",
    r#"if [ -e fast ]; then rm fast; v=20.0; else touch fast; v=1.0; fi
       echo "{\"bench\": {\"latency\": {\"value\": $v}}}""#,
];

// A lost regression that passes as green is the worst answer of a benchmark in CI.
#[tokio::test]
async fn a_regression_fails_the_run_also_when_the_first_attempt_failed_half_way() {
    let fixture = fixture("replay").await;

    let run = fixture.run(&fixture.server.url, &REGRESSION).await;
    assert_eq!(run.status.code(), Some(1), "{run:?}");

    let mut conn = fixture.server.db_conn();
    conn.batch_execute(
        "CREATE TRIGGER busy BEFORE INSERT ON report_benchmark WHEN NEW.iteration = 1 \
         BEGIN SELECT RAISE(ABORT, 'database is locked'); END",
    )
    .expect("Failed to create the trigger");
    let proxy = Proxy::start(&fixture.server.url, RUN, &[]).await;
    let (run, ()) = tokio::join!(fixture.run(proxy.url(), &REGRESSION), async {
        proxy.sent(2).await;
        conn.batch_execute("DROP TRIGGER busy")
            .expect("Failed to drop the trigger");
    });

    assert_eq!(run.status.code(), Some(1), "{run:?}");
}
