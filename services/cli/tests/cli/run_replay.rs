#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test of the `bencher` binary"
)]
//! `bencher run` against the API served in this process, which fails half way through a run.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use bencher_schema::context::DbConnection;
use diesel::connection::SimpleConnection as _;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    task::JoinSet,
};

use crate::artifacts::fixture;

/// Of 2 iterations, the second is slow, and raises an alert.
const REGRESSION: [&str; 12] = [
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
    let failed = Arc::new(AtomicUsize::new(0));
    let (host, _proxy) = busy_once(&fixture.server.url, conn, Arc::clone(&failed)).await;
    let run = fixture.run(&host, &REGRESSION).await;

    assert_eq!(failed.load(Ordering::Relaxed), 1, "{run:?}");
    assert_eq!(run.status.code(), Some(1), "{run:?}");
}

/// A proxy to the API that counts its answers of 503 in `failed`, and ends the trigger `busy` at
/// the first.
async fn busy_once(
    upstream: &str,
    mut conn: DbConnection,
    failed: Arc<AtomicUsize>,
) -> (String, JoinSet<()>) {
    let upstream = upstream.trim_start_matches("http://").to_owned();
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Failed to bind");
    let host = format!("http://{}", listener.local_addr().expect("No address"));
    let mut proxy = JoinSet::new();
    proxy.spawn(async move {
        // The CLI sends its requests one after the other.
        while let Ok((client, _)) = listener.accept().await {
            let server = TcpStream::connect(&upstream)
                .await
                .expect("Failed to connect");
            let (mut client_read, mut client_write) = client.into_split();
            let (mut server_read, mut server_write) = server.into_split();
            let mut requests = JoinSet::new();
            requests.spawn(async move {
                let _copied = tokio::io::copy(&mut client_read, &mut server_write).await;
                let _shut_down = server_write.shutdown().await;
            });
            let mut buffer = vec![0; 64 * 1024];
            while let Ok(read @ 1..) = server_read.read(&mut buffer).await {
                let chunk = buffer.get(..read).expect("Short read");
                if chunk.starts_with(b"HTTP/1.1 503") {
                    failed.fetch_add(1, Ordering::Relaxed);
                    conn.batch_execute("DROP TRIGGER IF EXISTS busy")
                        .expect("Failed to drop the trigger");
                }
                if client_write.write_all(chunk).await.is_err() {
                    break;
                }
            }
        }
    });
    (host, proxy)
}
