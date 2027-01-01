#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! After a report, the usage of its organization is checked against the steps in its price. Every
//! Stripe request goes to the biller's stand-in.

use bencher_api_tests::{
    LogCapture, TestClock, TestOrg, TestProject, TestServer, TestServerOptions, TestUser, bearer,
    helpers::{
        TestUsageAlert, grant_organization_role, insert_metered_plan, post_series,
        seed_runner_minutes, unreachable_smtp, usage_alerts,
    },
    license::{DAY, stripe_cloud},
    stripe_stub::{
        self as stub, NOW, StripeStub, StubObjects, bare_metal_item, deal_item, pro_tiers_item,
    },
};
use bencher_json::{DateTime, organization::plan::ACTIVE_SERIES_METER_NAME};
use bencher_rbac::organization::Role;
use bencher_schema::{
    context::DbConnection,
    model::organization::{OrganizationId, usage_alert::check_usage},
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;
use serde_json::{Value, json};
use tokio::net::TcpSocket;

const SUBSCRIPTION: &str = "sub_plan";

/// A Bencher Cloud server that sends email, and an organization on it with 1 project and a metered
/// plan.
struct Cloud {
    stub: StripeStub,
    clock: TestClock,
    log: LogCapture,
    server: TestServer,
    leader: TestUser,
    org: TestOrg,
    project: TestProject,
    /// Keeps the port of the server's SMTP refusing.
    _smtp: Option<TcpSocket>,
}

impl Cloud {
    /// The plan has the subscription of [`Self::bill`].
    async fn new(status: &str, items: Vec<Value>) -> Self {
        Self::with_email(status, items, true).await
    }

    async fn with_email(status: &str, items: Vec<Value>, email: bool) -> Self {
        let stub = StripeStub::new(StubObjects::default()).await;
        let clock = TestClock::new(at(NOW));
        let log = LogCapture::default();
        let (smtp, messenger) = email.then(unreachable_smtp).unzip();
        let server = TestServer::new_with_options(TestServerOptions {
            clock: Some(clock.clock()),
            log: Some(log.logger()),
            cloud_routes: true,
            cloud: Some(stripe_cloud(&stub)),
            messenger,
            ..TestServerOptions::default()
        })
        .await;
        // The first user to sign up is the server admin.
        server.signup("Admin", "usageadmin@example.com").await;
        let leader = server.signup("Leader", "usageleader@example.com").await;
        let org = server.create_org(&leader, "Acme").await;
        let project = server.create_v0_project(&leader, &org, "Usage").await;
        insert_metered_plan(&server, &org, SUBSCRIPTION);
        let cloud = Self {
            stub,
            clock,
            log,
            server,
            leader,
            org,
            project,
            _smtp: smtp,
        };
        cloud.bill(cloud.subscription(status, items));
        cloud
    }

    fn subscription(&self, status: &str, items: Vec<Value>) -> Value {
        stub::subscription(
            SUBSCRIPTION,
            status,
            "charge_automatically",
            items,
            json!({ "organization": self.org.uuid.to_string() }),
            stub::customer(&json!({}), None),
            None,
        )
    }

    /// Bill the plan as `subscription` from now on.
    fn bill(&self, subscription: Value) {
        self.stub.set_subscription(subscription);
    }

    /// Post a report that leaves the organization with `series` active Benchmark Series, unless it
    /// already has more, and that must be taken.
    async fn report(&self, series: usize) {
        let (status, body) = post_series(&self.server, &self.leader, &self.project, series).await;
        assert_eq!(status, StatusCode::CREATED, "{series}: {body}");
    }

    async fn set_bare_metal(&self, alert: Value) {
        let org_slug: &str = self.org.slug.as_ref();
        let response = self
            .server
            .client
            .patch(
                self.server
                    .api_url(&format!("/v0/organizations/{org_slug}/plan")),
            )
            .headers(bearer(&self.leader.token))
            .json(&json!({ "bare_metal_alert": alert }))
            .send()
            .await
            .expect("Failed to set the alert");
        assert!(response.status().is_success(), "{response:?}");
    }

    fn bare_metal(&self, minutes: i32) {
        seed_runner_minutes(&self.server, &self.org, self.clock.now(), minutes);
    }

    /// Each alert's kind of usage, mark, and bound or amount.
    fn marks(&self) -> Vec<(String, i64, i64)> {
        usage_alerts(&self.server).iter().map(mark).collect()
    }

    /// The counts of active Benchmark Series posted to Stripe, once there are `reports` of them, each
    /// for the plan's customer.
    async fn posted(&self, reports: usize) -> Vec<String> {
        let counts = || {
            self.stub
                .requests()
                .into_iter()
                .filter(|request| request.path == "/v1/billing/meter_events")
                .map(|request| {
                    let field = |name: &str| {
                        request
                            .form
                            .iter()
                            .find(|(key, _)| key == name)
                            .map(|(_, value)| value.clone())
                            .expect("A post with no such field")
                    };
                    assert_eq!(field("event_name"), ACTIVE_SERIES_METER_NAME, "the meter");
                    assert_eq!(
                        field("payload[stripe_customer_id]"),
                        "cus_stub",
                        "the customer"
                    );
                    field("payload[value]")
                })
                .collect::<Vec<_>>()
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while counts().len() < reports {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("A report posted no count");
        counts()
    }

    /// How often the subscription was read.
    fn reads(&self) -> usize {
        self.stub
            .requests()
            .iter()
            .filter(|request| request.method == "GET")
            .count()
    }

    fn logged(&self, message: &str) -> usize {
        self.log
            .lines()
            .iter()
            .filter(|line| line.contains(message))
            .count()
    }

    /// Make every insert into `table` fail, or stop that.
    fn fail_inserts(&self, table: &str, fail: bool) {
        let sql = if fail {
            format!(
                "CREATE TRIGGER fail_{table} BEFORE INSERT ON {table}
                    BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
            )
        } else {
            format!("DROP TRIGGER fail_{table}")
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }

    /// Start the plan's next billing period, billed for `items` as [`Self::subscription`].
    fn start_next_period(&self, status: &str, items: &[Value], cancel_at_period_end: bool) {
        self.clock.advance(2 * DAY);
        let now = self.clock.now().timestamp();
        let items = items
            .iter()
            .map(|item| stub::item_in(&item["price"], now - DAY, now + DAY))
            .collect();
        let mut subscription = self.subscription(status, items);
        *subscription
            .get_mut("cancel_at_period_end")
            .expect("A subscription says if it cancels") = json!(cancel_at_period_end);
        self.bill(subscription);
    }

    /// Check the usage after each of these counts at once: every check has read before the first
    /// writes, and they write in this order. `between` runs once the first has read, before the
    /// second does.
    async fn check_at_once(&self, counts: [u32; 2], between: impl FnOnce(&mut DbConnection)) {
        let mut hold = self.server.hold_the_writer().await;
        let [first, second] = counts;
        tokio::join!(self.check(first), async {
            hold.until_queued(1).await;
            between(hold.conn());
            tokio::join!(self.check(second), async {
                hold.until_queued(1).await;
                drop(hold);
            });
        });
    }

    /// Check the usage as a report does that left `count` active Benchmark Series.
    async fn check(&self, count: u32) {
        let context = self.server.context();
        let billing = context
            .biller
            .as_ref()
            .expect("No biller")
            .get_metered_plan_billing(&SUBSCRIPTION.parse().expect("Invalid subscription"))
            .await
            .expect("Failed to read the subscription");
        let organization_id: OrganizationId = schema::organization::table
            .filter(schema::organization::uuid.eq(self.org.uuid))
            .select(schema::organization::id)
            .first(&mut self.server.db_conn())
            .expect("Failed to find the organization");
        check_usage(context, organization_id, &billing, Some(count))
            .await
            .expect("The check failed");
    }
}

fn at(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).expect("Invalid test time")
}

fn mark(alert: &TestUsageAlert) -> (String, i64, i64) {
    let usage = |field: &str| alert.facts.pointer(&format!("/usage/{field}"));
    let kind = usage("kind").and_then(Value::as_str).expect("No kind");
    let level = usage("bound")
        .or_else(|| usage("amount"))
        .and_then(Value::as_i64)
        .expect("No bound or amount");
    (kind.to_owned(), alert.mark, level)
}

fn series(mark: i64, bound: i64) -> (String, i64, i64) {
    ("series".to_owned(), mark, bound)
}

fn bare_metal(mark: i64, amount: i64) -> (String, i64, i64) {
    ("bare_metal".to_owned(), mark, amount)
}

fn pro_items() -> Vec<Value> {
    vec![pro_tiers_item(), bare_metal_item()]
}

/// The first report at 80% of a tier, and the first past a tier's bound, each record 1 alert with an
/// email to each Leader, and no other report does. No report asks Stripe for more than its
/// subscription.
///
/// Kills: a check of the count before the report, a request of the check's own, an alert for every
/// report past a mark, a period other than the subscription's, and an email to someone else.
#[tokio::test]
async fn a_report_records_each_step_once() {
    let cloud = Cloud::new("active", pro_items()).await;
    let second = cloud
        .server
        .signup("Second", "usagesecond@example.com")
        .await;
    grant_organization_role(&cloud.server, &second, &cloud.org, Role::Leader);
    let member = cloud
        .server
        .signup("Member", "usagemember@example.com")
        .await;
    grant_organization_role(&cloud.server, &member, &cloud.org, Role::Member);

    cloud.report(199).await;
    assert_eq!(cloud.marks(), []);
    cloud.report(200).await;
    assert_eq!(cloud.marks(), [series(200, 250)]);
    cloud.clock.advance(60);
    cloud.report(240).await;
    assert_eq!(cloud.marks(), [series(200, 250)]);
    cloud.report(310).await;
    cloud.report(310).await;
    assert_eq!(cloud.marks(), [series(200, 250), series(300, 250)]);

    let alerts = usage_alerts(&cloud.server);
    for (alert, created) in alerts.iter().zip([NOW, NOW + 60]) {
        assert_eq!(alert.organization, cloud.org.uuid);
        assert_eq!(alert.period_start, at(NOW - DAY));
        assert_eq!(alert.period_end, at(NOW + DAY));
        assert_eq!(alert.created, at(created));
        assert_eq!(
            alert.emails,
            ["usageleader@example.com", "usagesecond@example.com"]
        );
    }
    assert_eq!(
        alerts[1].facts,
        json!({
            "level": "pro",
            "trial": false,
            "cancel_at_period_end": false,
            "usage": {
                "kind": "series",
                "active_series": 310,
                "bound": 250,
                "price": 15_000,
                "price_before": 10_000,
                "mode": "volume",
                "tier": { "up_to": 375, "unit_amount": null, "flat_amount": "15000" },
                "next": {
                    "tier": { "up_to": 500, "unit_amount": null, "flat_amount": "20000" },
                    "price": 20_000,
                },
            },
        })
    );
    let mut posted = cloud.posted(5).await;
    // Each is posted in a task of its own.
    posted.sort();
    assert_eq!(posted, ["199", "200", "240", "310", "310"]);
    assert_eq!(cloud.reads(), 5);
}

/// A new billing period starts again, for each kind of usage.
///
/// Kills: a mark that carries over from the period before, and usage counted from before the period.
#[tokio::test]
async fn a_new_period_starts_again() {
    let cloud = Cloud::new("active", pro_items()).await;
    cloud.bare_metal(3_000);
    cloud.report(200).await;
    let first = [series(200, 250), bare_metal(10_000, 10_000)];
    assert_eq!(cloud.marks(), first);

    cloud.start_next_period("active", &pro_items(), false);
    cloud.report(199).await;
    assert_eq!(cloud.marks(), first);
    cloud.bare_metal(2_400);
    cloud.report(201).await;
    assert_eq!(
        cloud.marks()[2..],
        [series(200, 250), bare_metal(8_000, 10_000)]
    );
}

/// The amount follows the tier, so a report that reaches a new tier raises it, and a report records
/// what the minutes have reached.
///
/// Kills: a report that checks only its series, a default amount that stays at the tier of the last
/// alert, and one that is read before the report.
#[tokio::test]
async fn a_new_tier_raises_the_amount() {
    let cloud = Cloud::new("active", pro_items()).await;
    cloud.report(10).await;
    // 3,000 minutes are $100.
    cloud.bare_metal(3_000);
    cloud.report(250).await;
    let mut marks = vec![series(200, 250), bare_metal(10_000, 10_000)];
    assert_eq!(cloud.marks(), marks);

    // $119.97 is below 80% of $150, and $120 is at it.
    cloud.bare_metal(599);
    cloud.report(251).await;
    marks.push(series(250, 250));
    assert_eq!(cloud.marks(), marks);
    cloud.bare_metal(1);
    cloud.report(1).await;
    marks.push(bare_metal(12_000, 15_000));
    assert_eq!(cloud.marks(), marks);
}

/// The amount that a Leader sets takes the place of the tier's price, and `never` records nothing.
///
/// Kills: an amount that is ignored, one that needs a tier, an alert while it is off, and an alert
/// for a mark of the new amount at or below one recorded.
#[tokio::test]
async fn a_set_amount_takes_the_place_of_the_tier_price() {
    let cloud = Cloud::new("active", pro_items()).await;
    cloud.set_bare_metal(json!({ "kind": "never" })).await;
    // 3,600 minutes are $120.
    cloud.bare_metal(3_600);
    cloud.report(1).await;
    assert_eq!(cloud.marks(), []);

    cloud
        .set_bare_metal(json!({ "kind": "amount", "amount": 30_000 }))
        .await;
    cloud.report(1).await;
    assert_eq!(cloud.marks(), []);
    cloud
        .set_bare_metal(json!({ "kind": "amount", "amount": 11_000 }))
        .await;
    cloud.report(1).await;
    assert_eq!(cloud.marks(), [bare_metal(11_000, 11_000)]);
    cloud
        .set_bare_metal(json!({ "kind": "amount", "amount": 5_000 }))
        .await;
    cloud.report(1).await;
    assert_eq!(cloud.marks(), [bare_metal(11_000, 11_000)]);

    // A price with no tiers has no series marks, and an amount only once it is set.
    let flat = stub::item(&stub::price(
        "price_flat",
        stub::ENTERPRISE_PRODUCT,
        "250000",
    ));
    let cloud = Cloud::new("active", vec![flat, bare_metal_item()]).await;
    cloud.bare_metal(3_600);
    cloud.report(300).await;
    assert_eq!(cloud.marks(), []);
    cloud
        .set_bare_metal(json!({ "kind": "amount", "amount": 12_001 }))
        .await;
    cloud.report(1).await;
    assert_eq!(cloud.marks(), [bare_metal(9_601, 12_001)]);
}

/// A plan with no runner minute price, or a price of zero, has no bare metal marks, whatever amount is
/// set.
#[tokio::test]
async fn free_minutes_record_nothing() {
    let free = stub::item(&stub::price(
        "price_bare_metal",
        stub::BARE_METAL_PRODUCT,
        "0",
    ));
    for items in [vec![pro_tiers_item()], vec![pro_tiers_item(), free]] {
        let cloud = Cloud::new("active", items).await;
        cloud
            .set_bare_metal(json!({ "kind": "amount", "amount": 1 }))
            .await;
        cloud.bare_metal(100_000);
        cloud.report(200).await;
        assert_eq!(cloud.marks(), [series(200, 250)]);
    }
}

/// An alert in a trial says so, and so does one of a plan that is set to cancel, or of a deal.
///
/// Kills: a trial that is not checked, and facts that are fixed or swapped.
#[tokio::test]
async fn an_alert_says_what_its_plan_is() {
    let open_deal = stub::item(&stub::tiered_price(
        "price_deal",
        stub::ENTERPRISE_PRODUCT,
        "graduated",
        &json!([
            { "up_to": 10, "flat_amount": 250_000 },
            { "up_to": null, "unit_amount": null, "unit_amount_decimal": "12.5" },
        ]),
    ));
    let cloud = Cloud::new("active", pro_items()).await;
    for (index, (status, cancel, item, count, level)) in [
        ("trialing", false, pro_tiers_item(), 200, "pro"),
        ("trialing", true, pro_tiers_item(), 200, "pro"),
        ("active", true, open_deal, 11, "enterprise"),
    ]
    .into_iter()
    .enumerate()
    {
        cloud.start_next_period(status, &[item, bare_metal_item()], cancel);
        cloud.report(count).await;
        let alerts = usage_alerts(&cloud.server);
        assert_eq!(alerts.len(), index + 1);
        let facts = &alerts[index].facts;
        assert_eq!(facts["level"], level);
        assert_eq!(facts["trial"], status == "trialing", "{facts}");
        assert_eq!(facts["cancel_at_period_end"], cancel, "{facts}");
    }
}

/// A past due subscription reads as no plan: its count is not posted, and it gets no alert.
#[tokio::test]
async fn a_past_due_plan_gets_no_alert() {
    let cloud = Cloud::new("past_due", pro_items()).await;
    cloud.bare_metal(3_600);
    cloud.report(251).await;
    assert_eq!(cloud.marks(), []);

    // Once it is paid, the next report checks the whole period.
    cloud.bill(cloud.subscription("active", pro_items()));
    cloud.report(1).await;
    assert_eq!(
        cloud.marks(),
        [series(250, 250), bare_metal(12_000, 15_000)]
    );
    assert_eq!(cloud.posted(1).await, ["251"]);
}

/// The plan's prices are read from its own item, wherever it is listed, and a plan item that cannot be
/// read stops the check alone: the report is taken and its count is posted.
#[tokio::test]
async fn an_unreadable_plan_item_stops_only_the_check() {
    let mut items = pro_items();
    items.reverse();
    let cloud = Cloud::new("active", items).await;
    cloud.report(200).await;
    assert_eq!(cloud.marks(), [series(200, 250)]);

    let failure = "Failed to check the usage of organization";
    assert_eq!(cloud.logged(failure), 0);
    for (reports, items) in [
        (2, vec![bare_metal_item()]),
        (3, vec![pro_tiers_item(), deal_item(), bare_metal_item()]),
    ] {
        cloud.bill(cloud.subscription("active", items));
        cloud.report(251).await;
        assert_eq!(cloud.posted(reports).await[reports - 1], "251");
        assert_eq!(cloud.marks(), [series(200, 250)]);
        assert_eq!(cloud.logged(failure), reports - 1);
    }
}

/// A check that fails changes nothing about the report, records neither the alert nor its emails, and
/// leaves the step to the next report.
///
/// Kills: a failed check that fails the report or the post, and an alert that commits without its
/// emails, which no later report would send.
#[tokio::test]
async fn a_failed_check_leaves_the_step_to_the_next_report() {
    let cloud = Cloud::new("active", pro_items()).await;
    let mut posted = Vec::new();
    for table in ["usage_alert", "usage_alert_email"] {
        cloud.fail_inserts(table, true);
        cloud.report(251).await;
        posted.push("251");
        assert_eq!(cloud.posted(posted.len()).await, posted);
        assert_eq!(cloud.marks(), []);
        assert_eq!(
            cloud.logged("Failed to check the usage of organization"),
            posted.len()
        );
        cloud.fail_inserts(table, false);
    }
    cloud.report(1).await;
    assert_eq!(cloud.marks(), [series(250, 250)]);
    assert_eq!(
        usage_alerts(&cloud.server)[0].emails,
        ["usageleader@example.com"]
    );
    // No line holds the usage, the price, or an address of the alert. The request that a line ends
    // with has an ID and ports of its own, which can hold the same digits.
    for line in cloud.log.lines() {
        if line.contains("usage of organization") {
            let (message, _request) = line.split_once(" uri=").expect("the request");
            for private in ["251", "15000", "150", "@"] {
                assert!(!message.contains(private), "{line}");
            }
        }
    }
}

/// A check that fails sends Sentry 1 event, whether its read of the usage or its write fails.
///
/// Kills: a failed read that both the query and the check send, and a failed write that neither does.
#[test]
fn a_failed_check_is_one_sentry_event() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed to build the runtime");
    let cloud = runtime.block_on(Cloud::new("active", pro_items()));
    let events = |cloud: &Cloud| {
        sentry::test::with_captured_events(|| runtime.block_on(cloud.report(251))).len()
    };
    cloud.fail_inserts("usage_alert", true);
    assert_eq!(events(&cloud), 1, "a failed write");
    cloud.fail_inserts("usage_alert", false);
    diesel::sql_query("ALTER TABLE runner_minute RENAME TO hidden")
        .execute(&mut cloud.server.db_conn())
        .expect("Failed to hide the ledger");
    assert_eq!(events(&cloud), 1, "a failed read");
    assert_eq!(cloud.marks(), []);
}

/// 2 checks that both read before either writes record what 2 checks in turn would.
///
/// Kills: a write that trusts the read before it, by its mark or by what its alert says.
#[tokio::test(flavor = "multi_thread")]
async fn two_checks_at_once_record_each_step_once() {
    for (counts, expected) in [
        ([251, 251], &[(series(250, 250), json!(10_000))][..]),
        // The higher count writes first.
        ([310, 251], &[(series(300, 250), json!(10_000))]),
        // The lower count writes first, so the higher one has passed no bound since.
        (
            [251, 310],
            &[
                (series(250, 250), json!(10_000)),
                (series(300, 375), Value::Null),
            ],
        ),
    ] {
        let cloud = Cloud::new("active", pro_items()).await;
        cloud.check_at_once(counts, |_| {}).await;
        let alerts = usage_alerts(&cloud.server);
        let alerts = alerts
            .iter()
            .map(|alert| (mark(alert), alert.facts["usage"]["price_before"].clone()))
            .collect::<Vec<_>>();
        assert_eq!(alerts, expected, "{counts:?}");
    }
}

/// However often the amount changes, a billing period records at most 20 alerts on bare metal. An
/// alert on Benchmark Series is not one of them, and the next period has its own.
///
/// Kills: a limit that is missing, one too many or too few, counted for both kinds of usage, or
/// counted over every period.
#[tokio::test]
async fn a_period_has_at_most_20_bare_metal_alerts() {
    let cloud = Cloud::new("active", pro_items()).await;
    cloud.report(200).await;
    let mut marks = vec![series(200, 250)];
    // 3,600 minutes are $120.
    cloud.bare_metal(3_600);
    for amount in 1..=22 {
        cloud
            .set_bare_metal(json!({ "kind": "amount", "amount": amount }))
            .await;
        cloud.report(1).await;
    }
    marks.extend((1..=20).map(|amount| bare_metal(amount, amount)));
    assert_eq!(cloud.marks(), marks);

    cloud.start_next_period("active", &pro_items(), false);
    cloud.bare_metal(1);
    cloud
        .set_bare_metal(json!({ "kind": "amount", "amount": 3 }))
        .await;
    cloud.report(1).await;
    marks.push(bare_metal(3, 3));
    assert_eq!(cloud.marks(), marks);
}

/// 2 checks that both read 19 alerts on bare metal, each with a new amount, record 1 more. At the
/// limit, a check does not wait for the writer.
///
/// Kills: a write that trusts the count read before it, and a limit that only the write applies.
#[tokio::test(flavor = "multi_thread")]
async fn two_checks_at_once_stay_within_the_limit() {
    let cloud = Cloud::new("active", pro_items()).await;
    cloud.bare_metal(3_600);
    for amount in 1..=20 {
        cloud
            .set_bare_metal(json!({ "kind": "amount", "amount": amount }))
            .await;
        if amount < 20 {
            cloud.report(1).await;
        }
    }
    assert_eq!(cloud.marks().len(), 19);

    let raise = |amount: i64| {
        move |conn: &mut DbConnection| {
            diesel::update(schema::plan::table)
                .set(schema::plan::bare_metal_alert_amount.eq(amount))
                .execute(conn)
                .expect("Failed to raise the amount");
        }
    };
    cloud.check_at_once([1, 1], raise(21)).await;
    let marks: Vec<_> = (1..=20).map(|amount| bare_metal(amount, amount)).collect();
    assert_eq!(cloud.marks(), marks);

    raise(22)(&mut cloud.server.db_conn());
    let hold = cloud.server.hold_the_writer().await;
    tokio::time::timeout(std::time::Duration::from_secs(10), cloud.check(1))
        .await
        .expect("The check waited for the writer");
    drop(hold);
    assert_eq!(cloud.marks(), marks);
}

/// A server with no mail configured records nothing.
#[tokio::test]
async fn a_server_without_email_records_nothing() {
    let cloud = Cloud::with_email("active", pro_items(), false).await;
    cloud.bare_metal(3_600);
    cloud.report(251).await;
    assert_eq!(cloud.marks(), []);
    assert_eq!(cloud.posted(1).await, ["251"]);
}

/// The report that records an alert wakes the task that sends its emails, and a report that records
/// none does not. The mail server is out of reach, so each send of the task leaves an error in the log.
///
/// Kills: an alert that waits for a restart of the server, and a wake before the alert commits, which
/// finds nothing to send.
#[tokio::test]
async fn a_new_alert_wakes_the_task_that_sends_it() {
    const FAILED: &str = "Failed to send a usage alert";
    let cloud = Cloud::new("active", pro_items()).await;
    cloud.report(199).await;
    assert_eq!(cloud.logged(FAILED), 0);
    cloud.report(200).await;
    assert_eq!(cloud.marks(), [series(200, 250)]);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while cloud.logged(FAILED) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("The alert did not wake the task");
    assert_eq!(
        usage_alerts(&cloud.server)[0].emails,
        [cloud.leader.email.to_string()]
    );
}
