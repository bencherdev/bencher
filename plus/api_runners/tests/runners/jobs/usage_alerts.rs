//! Once a job's minutes are billed, its organization's bare metal is checked against the amount it
//! alerts on, whatever that check finds.

use bencher_api_tests::{
    LogCapture,
    helpers::{insert_metered_plan, seed_runner_minutes, unreachable_smtp, usage_alerts},
    stripe_stub::{
        self as stub, DAY, NOW, PRO_PRODUCT, StripeStub, bare_metal_item, pro_tiers_item,
    },
};
use serde_json::{Value, json};
use tokio::net::TcpSocket;

use super::{
    minutes::{completed, logged, planless_cloud_lab, posted, until},
    *,
};

/// The minute that reaches 80% of the amount and the one that reaches it each record 1 alert, while
/// the job runs, and no other minute does. Every minute is posted, and the subscription is read once.
///
/// Kills: a check before the minute is in the ledger, a check only at the end of a job, a read of the
/// subscription for each check, and an alert for every minute past a mark.
#[tokio::test]
async fn a_minute_records_each_step_once() {
    let lab = PlanLab::new("usage-steps", "active", pro_items()).await;
    // At 3 1/3 cents a minute, 2,400 minutes are $80 and 3,000 are $100.
    lab.bare_metal(2_398);
    let mut runner = lab.running().await;
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), []);
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), [(8_000, 10_000)]);
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), [(8_000, 10_000)]);
    lab.bare_metal(597);
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), [(8_000, 10_000)]);
    lab.minute(&mut runner).await;
    let marks = [(8_000, 10_000), (10_000, 10_000)];
    assert_eq!(lab.marks(), marks);

    let alerts = usage_alerts(&lab.server);
    assert_eq!(alerts[0].organization, lab.org.uuid);
    assert_eq!(alerts[0].period_start.timestamp(), NOW - DAY);
    assert_eq!(alerts[0].period_end.timestamp(), NOW + DAY);
    assert_eq!(alerts[0].emails, [lab.admin.email.to_string()]);
    assert_eq!(
        alerts[1].facts,
        json!({
            "level": "pro",
            "trial": false,
            "cancel_at_period_end": false,
            "usage": { "kind": "bare_metal", "used": 10_000, "amount": 10_000 },
        })
    );
    assert_eq!(posted(&lab.stub).len(), 5);
    assert_eq!(lab.reads(), 1);
}

/// With no amount set, the amount is the price of the tier that the period's active Benchmark Series
/// are in, and a set amount or `never` takes its place from the next minute.
///
/// Kills: a default that stays at the lowest tier, a setting kept for the execution, and an alert
/// while it is off.
#[tokio::test]
async fn the_amount_is_read_at_each_minute() {
    let small = stub::item(&stub::tiered_price(
        "price_small",
        PRO_PRODUCT,
        "volume",
        &json!([
            { "up_to": 2, "flat_amount": 10_000 },
            { "up_to": 4, "flat_amount": 15_000 },
            { "up_to": null, "unit_amount": 40 },
        ]),
    ));
    let lab = PlanLab::new("usage-amount", "active", vec![small, bare_metal_item()]).await;
    lab.series(3).await;
    // 3,599 minutes are $119.97, below 80% of $150.
    lab.bare_metal(3_598);
    let mut runner = lab.running().await;
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), []);
    lab.set_bare_metal(2, None);
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), []);
    lab.set_bare_metal(0, None);
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), [(12_000, 15_000)]);
    lab.set_bare_metal(1, Some(12_005));
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), [(12_000, 15_000), (12_005, 12_005)]);
}

/// A check that fails changes nothing about the job or the post, and the next minute records what it
/// did not. Only the first failure is reported as one.
///
/// Kills: a failed check that ends the channel or the job, holds back a post, or loses the step.
#[tokio::test]
async fn a_failed_check_leaves_the_step_to_the_next_minute() {
    let lab = PlanLab::new("usage-failed", "active", pro_items()).await;
    lab.bare_metal(3_000);
    let mut runner = lab.running().await;
    lab.fail_inserts("usage_alert_email", true);
    for repeats in 0..2 {
        lab.minute(&mut runner).await;
        assert_eq!(lab.marks(), []);
        assert_eq!(logged(&lab.log, "Failed to check usage"), 1);
        assert_eq!(logged(&lab.log, "Failed again to check usage"), repeats);
    }
    lab.fail_inserts("usage_alert_email", false);
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), [(10_000, 10_000)]);
    assert_eq!(posted(&lab.stub).len(), 3);

    // A claim that then fails is still the first failure to bill.
    lab.fail_inserts("runner_minute", true);
    lab.minute(&mut runner).await;
    assert_eq!(logged(&lab.log, "Failed to claim runner minutes"), 1);
}

/// When the billing period ends during a job, the next minute reads the subscription again for its
/// check alone. While that read fails, every minute is still posted for the same customer, and once
/// it succeeds, the new period is checked, with the customer as it was.
///
/// Kills: a post that waits on the second read or follows its customer, a failed read that ends the
/// checks for the rest of the job, and a read for each minute of the new period.
#[tokio::test]
async fn a_period_that_ends_during_a_job_is_read_again() {
    let lab = PlanLab::new("usage-period", "active", pro_items()).await;
    let end = NOW + DAY;
    // Inside the period at the job's start, and $100 in it.
    lab.bare_metal(3_000);
    lab.advance(DAY - 90);
    let mut runner = lab.running().await;
    lab.minute(&mut runner).await;
    let first = [(10_000, 10_000)];
    assert_eq!(lab.marks(), first);
    assert_eq!(lab.reads(), 1);

    // The 30 seconds to the end of the period and 30 past it. A subscription with no item is an error.
    lab.bill("active", vec![]);
    for reads in 2..4 {
        lab.minute(&mut runner).await;
        assert!(lab.now().timestamp() >= end);
        assert_eq!(lab.reads(), reads);
        assert_eq!(lab.marks(), first);
    }
    assert_eq!(logged(&lab.log, "Failed to check usage"), 1);

    // Stripe has not started the next period yet, so the check has nothing new to find.
    lab.bill("active", pro_items());
    lab.minute(&mut runner).await;
    assert_eq!(lab.reads(), 4);
    assert_eq!(lab.marks(), first);

    let mut subscription = lab.subscription("active", next_period(end));
    subscription["customer"]["id"] = json!("cus_other");
    lab.stub.set_subscription(subscription);
    lab.bare_metal(2_400);
    for _ in 0..2 {
        lab.minute(&mut runner).await;
        assert_eq!(lab.reads(), 5);
    }
    assert_eq!(lab.marks(), [first[0], (8_000, 10_000)]);
    let alerts = usage_alerts(&lab.server);
    assert_eq!(alerts[1].period_start.timestamp(), end);
    assert_eq!(alerts[1].period_end.timestamp(), end + 30 * DAY);

    assert_eq!(posted(&lab.stub).len(), 6);
    assert_eq!(lab.customers(), ["cus_stub"; 6]);
}

/// A minute claimed at the very end of a billing period belongs to the next one, so it reads the
/// subscription again and is checked in the new period.
#[tokio::test]
async fn a_minute_at_the_end_of_a_period_is_in_the_next() {
    let lab = PlanLab::new("usage-edge", "active", pro_items()).await;
    let end = NOW + DAY;
    lab.advance(DAY - 120);
    let mut runner = lab.running().await;
    lab.minute(&mut runner).await;
    assert_eq!(lab.reads(), 1);

    lab.bill("active", next_period(end));
    seed_runner_minutes(&lab.server, &lab.org, at(end), 2_399);
    lab.minute(&mut runner).await;
    assert_eq!(lab.now(), at(end));
    assert_eq!(lab.reads(), 2);
    assert_eq!(lab.marks(), [(8_000, 10_000)]);
    assert_eq!(usage_alerts(&lab.server)[0].period_start, at(end));
}

/// A subscription that is not active at the read of its next period gets no more checks: it is not
/// read again in the execution, whether it has a next period or ended with the last one, and every
/// minute is still posted.
///
/// Kills: a check of a plan that is not active, and a read for each minute after it.
#[tokio::test]
async fn a_plan_not_active_in_its_next_period_is_read_once() {
    let end = NOW + DAY;
    for (label, status, items) in [
        ("usage-past-due", "past_due", next_period(end)),
        ("usage-canceled", "canceled", pro_items()),
    ] {
        let lab = PlanLab::new(label, "active", pro_items()).await;
        lab.advance(DAY - 30);
        let mut runner = lab.running().await;
        runner.send(RunnerMessage::Heartbeat).await;
        assert_eq!(lab.reads(), 1, "{status}");
        lab.bill(status, items);
        lab.advance(60);
        lab.bare_metal(3_000);
        for _ in 0..3 {
            lab.minute(&mut runner).await;
            assert_eq!(lab.reads(), 2, "{status}");
        }
        assert_eq!(lab.marks(), [], "{status}");
        assert_eq!(posted(&lab.stub).len(), 4, "{status}");
    }
}

/// While Stripe holds every read back after the period ends, each heartbeat gets its ack within the
/// limit of the read, every minute is posted, and a cancel reaches the runner. A read that failed is
/// tried again only once a minute has passed since, so a heartbeat before that does not wait at all.
/// Once Stripe answers, the new period is checked.
///
/// Kills: a read with no limit, a post or an ack that waits for one, and a read tried again at once.
#[tokio::test]
async fn a_read_that_hangs_holds_back_only_the_check() {
    let lab = PlanLab::new("usage-hangs", "active", pro_items()).await;
    let end = NOW + DAY;
    lab.advance(DAY - 90);
    let mut runner = lab.running().await;
    lab.minute(&mut runner).await;
    assert_eq!(lab.reads(), 1);
    lab.bill("active", next_period(end));
    seed_runner_minutes(&lab.server, &lab.org, at(end), 3_000);

    lab.stub.hold_reads();
    // The seconds to the next heartbeat, which bills a new minute, and the reads by then.
    for (posts, (seconds, reads)) in (2..).zip([(40, 2), (30, 2), (60, 3), (59, 3)]) {
        let hangs = lab.reads() < reads;
        lab.advance(seconds);
        runner.send_only(RunnerMessage::Heartbeat).await;
        if hangs {
            lab.pass_the_read_limit(reads).await;
        }
        let ack = lab.answer(&mut runner).await;
        assert!(matches!(ack, ServerMessage::Ack { .. }), "{posts}: {ack:?}");
        assert_eq!(lab.reads(), reads, "{posts}");
        assert_eq!(posted(&lab.stub).len(), posts, "{posts}");
    }
    assert_eq!(logged(&lab.log, "Failed to check usage"), 1);
    assert_eq!(logged(&lab.log, "Failed again to check usage"), 1);
    assert_eq!(lab.marks(), []);

    lab.stub.release();
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), [(10_000, 10_000)]);
}

/// A cancel that comes while a heartbeat waits on a read that hangs reaches the runner at its next
/// heartbeat.
#[tokio::test]
async fn a_cancel_reaches_a_runner_while_a_read_hangs() {
    let lab = PlanLab::new("usage-cancel", "active", pro_items()).await;
    lab.advance(DAY - 90);
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    runner.running().await;
    lab.minute(&mut runner).await;

    lab.stub.hold_reads();
    lab.advance(60);
    runner.send_only(RunnerMessage::Heartbeat).await;
    until("the subscription is read again", || lab.reads() == 2).await;
    set_job_status(&lab.server, job, JobStatus::Canceled);
    lab.pass_the_read_limit(2).await;
    let ack = lab.answer(&mut runner).await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    runner.send_only(RunnerMessage::Heartbeat).await;
    let cancel = lab.answer(&mut runner).await;
    assert!(matches!(cancel, ServerMessage::Cancel), "{cancel:?}");
}

/// A check that fails sends Sentry 1 event, whether its read of the usage or its write fails.
#[test]
fn a_failed_check_is_one_sentry_event() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed to build the runtime");
    for hide in [false, true] {
        let events = |table: &str| {
            let label = format!("usage-sentry-{hide}");
            let (lab, mut runner) = runtime.block_on(async {
                let lab = PlanLab::new(&label, "active", pro_items()).await;
                lab.bare_metal(3_000);
                let runner = lab.running().await;
                (lab, runner)
            });
            if hide {
                diesel::sql_query(format!("ALTER TABLE {table} RENAME TO hidden"))
                    .execute(&mut lab.server.db_conn())
                    .expect("Failed to hide the table");
            } else {
                lab.fail_inserts(table, true);
            }
            let events = sentry::test::with_captured_events(|| {
                runtime.block_on(lab.minute(&mut runner));
            });
            assert_eq!(logged(&lab.log, "Failed to check usage"), 1);
            events.len()
        };
        let table = if hide {
            "series_last_seen"
        } else {
            "usage_alert"
        };
        assert_eq!(events(table), 1, "{table}");
    }
}

/// The plan's prices are read from its own item, wherever it is listed, and a plan item that cannot be
/// read stops the check alone: every minute is posted.
#[tokio::test]
async fn an_unreadable_plan_item_stops_only_the_check() {
    let mut reversed = pro_items();
    reversed.reverse();
    for (label, items, marks) in [
        ("usage-reversed", reversed, &[(10_000, 10_000)][..]),
        ("usage-unreadable", vec![bare_metal_item()], &[]),
    ] {
        let lab = PlanLab::new(label, "active", items).await;
        lab.bare_metal(3_000);
        let mut runner = lab.running().await;
        lab.minute(&mut runner).await;
        lab.minute(&mut runner).await;
        assert_eq!(lab.marks(), marks, "{label}");
        assert_eq!(posted(&lab.stub).len(), 2, "{label}");
        assert_eq!(
            logged(&lab.log, "Failed to check usage"),
            usize::from(marks.is_empty()),
            "{label}"
        );
    }
}

/// A trial is checked and says so, and a past due subscription is not checked.
#[tokio::test]
async fn a_trial_is_checked_and_a_past_due_plan_is_not() {
    let trial = PlanLab::new("usage-trial", "trialing", pro_items()).await;
    let past_due = PlanLab::new("usage-unpaid", "past_due", pro_items()).await;
    for lab in [&trial, &past_due] {
        lab.bare_metal(3_000);
        let mut runner = lab.running().await;
        lab.minute(&mut runner).await;
    }
    assert_eq!(trial.marks(), [(10_000, 10_000)]);
    assert_eq!(usage_alerts(&trial.server)[0].facts["trial"], true);
    assert_eq!(past_due.marks(), []);
    assert_eq!(posted(&past_due.stub), []);
}

/// A server with no mail configured records nothing, and never reads a subscription for a check.
#[tokio::test]
async fn a_server_without_email_checks_nothing() {
    let lab = PlanLab::with_email("usage-no-email", "active", pro_items(), false).await;
    lab.bare_metal(3_000);
    lab.advance(DAY - 30);
    let mut runner = lab.running().await;
    lab.minute(&mut runner).await;
    lab.minute(&mut runner).await;
    assert_eq!(lab.marks(), []);
    assert_eq!(lab.reads(), 1);
    assert_eq!(posted(&lab.stub).len(), 2);
}

/// The minutes left at the end of a job are checked too.
#[tokio::test]
async fn a_jobs_last_minute_is_checked() {
    let lab = PlanLab::new("usage-last", "active", pro_items()).await;
    // The results are processed before the last minute is billed, and their report is checked too.
    lab.bare_metal(2_399);
    lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    lab.advance(10);
    runner.complete(execution.uuid, 1.0).await;
    assert_eq!(lab.marks(), [(8_000, 10_000)]);
}

/// The minutes of a run whose `Running` the server never read are checked once its result lands, and
/// the result sent again records nothing more.
///
/// Kills: a step that is lost with a `Running`, and one recorded for each time a result is sent.
#[tokio::test]
async fn a_run_whose_running_was_lost_records_its_step_once() {
    let lab = PlanLab::new("usage-unread", "active", pro_items()).await;
    // 90 seconds are the 2 minutes to 80%.
    lab.bare_metal(2_398);
    lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    lab.advance(90);
    for _ in 0..2 {
        runner = runner.reconnect(&lab).await;
        runner.resend(completed(execution.uuid)).await;
        assert_eq!(lab.marks(), [(8_000, 10_000)]);
        assert_eq!(posted(&lab.stub).len(), 1);
    }
}

/// A result that is discarded checks nothing, though the organization has passed a step that no check
/// has seen: one that comes too late, and one of an execution that went back to the queue.
#[tokio::test]
async fn a_discarded_result_records_no_step() {
    for too_late in [true, false] {
        let label = format!("usage-discarded-{too_late}");
        let lab = PlanLab::new(&label, "active", pro_items()).await;
        lab.bare_metal(3_000);
        lab.job(Job::plus().timeout(100));
        let mut runner = lab.runner("Runner").await;
        let execution = runner.claim().await;
        if too_late {
            runner.go_silent().await;
            lab.advance(1000);
            runner = runner.reconnect(&lab).await;
        } else {
            runner.reconnect(&lab).await.claim().await;
            lab.advance(90);
        }
        runner.resend(completed(execution.uuid)).await;
        assert_eq!(lab.marks(), [], "too late: {too_late}");
        assert_eq!(posted(&lab.stub), [], "too late: {too_late}");
    }
}

/// How long a check waits for its read of the subscription.
const READ_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

#[expect(clippy::expect_used, reason = "test helper")]
fn at(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).expect("Invalid test time")
}

/// [`pro_items`] in the billing period that starts at `end`, the end of the first one.
fn next_period(end: i64) -> Vec<Value> {
    pro_items()
        .iter()
        .map(|item| stub::item_in(&item["price"], end, end + 30 * DAY))
        .collect()
}

fn pro_items() -> Vec<Value> {
    vec![pro_tiers_item(), bare_metal_item()]
}

/// A lab on Bencher Cloud, whose organization has a metered plan.
struct PlanLab {
    lab: Lab,
    stub: StripeStub,
    log: LogCapture,
    /// Keeps the port of the server's SMTP refusing.
    _smtp: Option<TcpSocket>,
}

impl std::ops::Deref for PlanLab {
    type Target = Lab;

    fn deref(&self) -> &Lab {
        &self.lab
    }
}

impl PlanLab {
    /// The plan has the subscription of [`Self::bill`], on a server that sends email.
    async fn new(label: &str, status: &str, items: Vec<Value>) -> Self {
        Self::with_email(label, status, items, true).await
    }

    async fn with_email(label: &str, status: &str, items: Vec<Value>, email: bool) -> Self {
        let log = LogCapture::default();
        let (smtp, messenger) = email.then(unreachable_smtp).unzip();
        let (lab, stub) = planless_cloud_lab(label, Some(&log), messenger).await;
        insert_metered_plan(&lab.server, &lab.org, "sub_plan");
        let lab = Self {
            lab,
            stub,
            log,
            _smtp: smtp,
        };
        lab.bill(status, items);
        lab
    }

    fn subscription(&self, status: &str, items: Vec<Value>) -> Value {
        stub::subscription(
            "sub_plan",
            status,
            "charge_automatically",
            items,
            json!({ "organization": self.org.uuid.to_string() }),
            stub::customer(&json!({}), None),
            None,
        )
    }

    fn bill(&self, status: &str, items: Vec<Value>) {
        self.stub.set_subscription(self.subscription(status, items));
    }

    fn bare_metal(&self, minutes: i32) {
        seed_runner_minutes(&self.server, &self.org, self.now(), minutes);
    }

    /// Give the organization `series` active Benchmark Series.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn series(&self, series: usize) {
        let results = (0..series)
            .map(|index| {
                (
                    format!("bench_{index}"),
                    json!({ "latency": { "value": 1.0 } }),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        let response = self
            .server
            .client
            .post(
                self.server
                    .api_url(&format!("/v0/projects/{}/reports", self.project_uuid)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.admin.token),
            )
            .json(&json!({
                "branch": "main",
                "testbed": "localhost",
                "bmf_version": 0,
                "start_time": self.now(),
                "end_time": self.now(),
                "results": [Value::Object(results).to_string()],
            }))
            .send()
            .await
            .expect("Failed to post the report");
        assert!(response.status().is_success(), "{response:?}");
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn set_bare_metal(&self, alert: i32, amount: Option<i64>) {
        diesel::update(schema::plan::table)
            .set((
                schema::plan::bare_metal_alert.eq(alert),
                schema::plan::bare_metal_alert_amount.eq(amount),
            ))
            .execute(&mut self.server.db_conn())
            .expect("Failed to set the alert");
    }

    /// A runner whose job runs.
    async fn running(&self) -> FakeRunner {
        self.job(Job::plus());
        let mut runner = self.runner("Runner").await;
        runner.claim().await;
        runner.running().await;
        runner
    }

    /// Run the job for a minute, and have its next minute billed.
    async fn minute(&self, runner: &mut FakeRunner) {
        self.advance(60);
        let ack = runner.send(RunnerMessage::Heartbeat).await;
        assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    }

    /// Once Stripe has this many reads, the last of them held back, move the time to the limit of a
    /// read.
    async fn pass_the_read_limit(&self, reads: usize) {
        until("the subscription is read again", || self.reads() == reads).await;
        tokio::time::pause();
        tokio::time::advance(READ_LIMIT).await;
        tokio::time::resume();
    }

    /// The server's next answer, which does not wait for Stripe.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn answer(&self, runner: &mut FakeRunner) -> ServerMessage {
        let limit = std::time::Duration::from_secs(2);
        tokio::time::timeout(limit, runner.recv())
            .await
            .expect("No answer")
    }

    /// The mark and the amount of each alert on bare metal.
    fn marks(&self) -> Vec<(i64, i64)> {
        usage_alerts(&self.server)
            .iter()
            .filter_map(|alert| Some((alert.mark, alert.facts.pointer("/usage/amount")?.as_i64()?)))
            .collect()
    }

    /// How often the subscription was read.
    fn reads(&self) -> usize {
        self.stub
            .requests()
            .iter()
            .filter(|request| request.method == "GET")
            .count()
    }

    /// The customer of each post to Stripe.
    fn customers(&self) -> Vec<String> {
        self.stub
            .requests()
            .into_iter()
            .flat_map(|request| request.form)
            .filter(|(key, _)| key == "payload[stripe_customer_id]")
            .map(|(_, customer)| customer)
            .collect()
    }
}
