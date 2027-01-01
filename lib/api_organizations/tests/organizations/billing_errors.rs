#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! What an answer holds when a request to Stripe fails: no text of Stripe's answer, and nothing
//! that Bencher sent to Stripe, in its message or in its link for a new issue. The log and Sentry
//! hold the cause.

use bencher_api_tests::{
    LogCapture, TestOrg, TestProject, TestServer, TestServerOptions, TestUser,
    helpers::{cli_authorization, insert_licensed_plan, insert_metered_plan, post_metrics},
    license::{DAY, after, sign_license, stripe_cloud},
    stripe_stub::{self as stub, ENTERPRISE_PRODUCT, StripeStub, StubObjects, pro_item},
};
use bencher_json::{OAuthAuthorizationUuid, OAuthCode, OAuthCodeHash, OrganizationUuid};
use bencher_schema::{
    model::{
        project::project_setup::{QueryProjectSetup, SetupProgress},
        user::{
            UserId,
            oauth_authorization::{OAuthAnswer, QueryOAuthAuthorization},
            oauth_setup::QueryOAuthSetup,
        },
    },
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::{Method, StatusCode};
use serde_json::{Value, json};

/// The person who pays, as Bencher names them to Stripe.
const PAYER_NAME: &str = "Private Payer";
const PAYER_EMAIL: &str = "private.payer@example.com";

/// The plan's subscription and the checkout session of every request here.
const SUBSCRIPTION: &str = "sub_private";
const CHECKOUT: &str = "cs_private";

/// What Stripe holds about a customer.
const CUSTOMER: &str = "cus_private";
const OTHER_CUSTOMER: &str = "cus_other_private";
const CUSTOMER_NAME: &str = "Eustace Bagge";
const CUSTOMER_EMAIL: &str = "eustace@nowhere.example";
const CUSTOMER_PHONE: &str = "+15550100";
const CUSTOMER_STREET: &str = "1 Nowhere Road";
const PAYMENT_METHOD: &str = "pm_private";
const REQUEST_LOG: &str = "req_private";

/// The digest of a file with no bytes.
const EMPTY_DIGEST: &str =
    "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Where the Bencher CLI exchanges the code of a setup.
const TOKEN: &str = "/oauth/token";

/// How Stripe fails every request.
#[derive(Debug, Clone, Copy)]
enum Failure {
    /// 2 customers have the payer's email.
    TwoCustomers,
    RefusedCard,
    ServerError,
    NoAnswer,
}

impl Failure {
    /// Fail every request from now on.
    fn start(self, stub: &StripeStub) {
        let (status, body) = match self {
            Self::TwoCustomers => (
                200,
                json!({
                    "object": "list",
                    "data": [customer(CUSTOMER), customer(OTHER_CUSTOMER)],
                    "has_more": false,
                    "url": "/v1/customers",
                }),
            ),
            Self::RefusedCard => {
                let mut card = stub::card(PAYMENT_METHOD);
                card["billing_details"] = json!({
                    "address": address(),
                    "email": CUSTOMER_EMAIL,
                    "name": CUSTOMER_NAME,
                    "phone": CUSTOMER_PHONE,
                });
                (
                    402,
                    json!({
                        "error": {
                            "type": "card_error",
                            "code": "card_declined",
                            "decline_code": "insufficient_funds",
                            "message": "Your card was declined.",
                            "payment_method": card,
                        }
                    }),
                )
            },
            Self::ServerError => (
                500,
                json!({
                    "error": {
                        "type": "api_error",
                        "message": format!("Failed to read {CUSTOMER} ({CUSTOMER_EMAIL})"),
                        "request_log_url": format!("https://dashboard.stripe.com/logs/{REQUEST_LOG}"),
                    }
                }),
            ),
            Self::NoAnswer => return stub.hang_up(),
        };
        stub.answer_all(status, &body);
    }

    /// What the cause holds, for the log and Sentry.
    fn cause(self) -> &'static [&'static str] {
        match self {
            Self::TwoCustomers => &[
                CUSTOMER,
                OTHER_CUSTOMER,
                CUSTOMER_NAME,
                CUSTOMER_EMAIL,
                CUSTOMER_STREET,
            ],
            Self::RefusedCard => &[PAYMENT_METHOD, CUSTOMER_EMAIL, CUSTOMER_STREET],
            Self::ServerError => &[CUSTOMER, CUSTOMER_EMAIL, REQUEST_LOG],
            Self::NoAnswer => &["error communicating with stripe"],
        }
    }
}

fn address() -> Value {
    json!({
        "city": "Nowhere",
        "country": "US",
        "line1": CUSTOMER_STREET,
        "line2": null,
        "postal_code": "67000",
        "state": "KS",
    })
}

fn customer(id: &str) -> Value {
    let mut customer = stub::customer(&json!({}), None);
    customer["id"] = json!(id);
    customer["name"] = json!(CUSTOMER_NAME);
    customer["email"] = json!(CUSTOMER_EMAIL);
    customer["phone"] = json!(CUSTOMER_PHONE);
    customer["address"] = address();
    customer
}

/// A request that asks Stripe, and the status and the code of its answer when Stripe fails.
struct Case {
    method: Method,
    path: String,
    body: Value,
    status: StatusCode,
    code: &'static str,
}

impl Case {
    fn new(
        method: Method,
        path: String,
        body: Value,
        (status, code): (StatusCode, &'static str),
    ) -> Self {
        Self {
            method,
            path,
            body,
            status,
            code,
        }
    }
}

/// Bencher Cloud with an organization on no plan, and one each on a metered plan and a licensed
/// plan, all of the payer, who is a server admin.
struct Cloud {
    server: TestServer,
    log: LogCapture,
    payer: TestUser,
    free: TestOrg,
    metered: TestOrg,
    licensed: TestOrg,
    /// A project of the metered organization, with a report and a setup.
    project: TestProject,
    report: String,
    /// An upload of the report that holds every byte it declared.
    upload: String,
    /// What `bencher init` proposes to set up.
    setup: OAuthAuthorizationUuid,
    /// The same, once the payer has approved it, and its code.
    approved: (OAuthAuthorizationUuid, OAuthCode),
    /// An organization on no plan, with 2 setups of the payer that have a checkout for it. The payer
    /// has denied the second one since.
    buying: TestOrg,
    checkouts: [OAuthAuthorizationUuid; 2],
}

impl Cloud {
    async fn new(stub: &StripeStub) -> Self {
        let log = LogCapture::default();
        let server = TestServer::new_with_options(TestServerOptions {
            cloud_routes: true,
            cloud: Some(stripe_cloud(stub)),
            log: Some(log.logger()),
            ..TestServerOptions::default()
        })
        .await;
        let payer = server.signup(PAYER_NAME, PAYER_EMAIL).await;
        let free = server.create_org(&payer, "Free Org").await;
        let metered = server.create_org(&payer, "Metered Org").await;
        let licensed = server.create_org(&payer, "Licensed Org").await;
        let project = server
            .create_v0_project(&payer, &metered, "Metered Project")
            .await;
        let main = "main".parse().expect("Invalid branch name");
        let (status, body) = post_metrics(&server, &payer, &project, &main, 1).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let report: Value = serde_json::from_str(&body).expect("Invalid report");
        let report = report["uuid"].as_str().expect("No UUID").to_owned();
        let uploads = format!("/v0/projects/{}/reports/{report}/uploads", project.slug);
        let resp = server
            .client
            .post(server.api_url(&uploads))
            .headers(server.fresh_session(&payer))
            .json(&json!({ "iteration": 0, "path": "empty.txt", "size": 0 }))
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        let started: Value = resp.json().await.expect("Invalid upload");
        assert_eq!(status, StatusCode::CREATED, "{started}");
        let upload = started["upload"].as_str().expect("No UUID").to_owned();

        insert_metered_plan(&server, &metered, SUBSCRIPTION);
        let now = server.now();
        let license = sign_license(licensed.uuid, 500, now, after(now, 365 * DAY));
        insert_licensed_plan(&server, &licensed, SUBSCRIPTION, &license);
        set_up(&server, &payer, &project);
        let setup = propose(&server);
        let approved = approve(&server, &payer, private_project(&metered));
        let buying = server.create_org(&payer, "Buying Org").await;
        let checkouts = [(); 2].map(|()| buy(&server, &payer, &buying));
        let denied = QueryOAuthAuthorization::deny(&mut server.db_conn(), checkouts[1], now)
            .expect("Failed to deny the setup");
        assert!(matches!(denied, OAuthAnswer::Recorded(_)), "{denied:?}");
        Self {
            server,
            log,
            payer,
            free,
            metered,
            licensed,
            project,
            report,
            upload,
            setup,
            approved,
            buying,
            checkouts,
        }
    }

    /// Every request that asks Stripe. The last one removes the metered plan.
    fn cases(&self) -> Vec<Case> {
        const NO_PLAN: (StatusCode, &str) = (StatusCode::NOT_FOUND, "plan_not_found");
        const NO_SUBSCRIPTION: (StatusCode, &str) =
            (StatusCode::NOT_FOUND, "subscription_not_found");
        const INTERNAL: (StatusCode, &str) = (StatusCode::INTERNAL_SERVER_ERROR, "internal_error");
        const UNAVAILABLE: (StatusCode, &str) =
            (StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable");
        const NO_TOKEN: (StatusCode, &str) =
            (StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable");

        let [free, metered, licensed] = [&self.free, &self.metered, &self.licensed]
            .map(|org| format!("/v0/organizations/{}", org.slug));
        let project = format!("/v0/projects/{}", self.project.slug);
        let uploads = format!("{project}/reports/{}/uploads", self.report);
        let setup = format!("/v0/oauth/authorizations/{}", self.setup);
        let (approved, code) = &self.approved;
        let [checkout_setup, denied] = self
            .checkouts
            .map(|setup| format!("/v0/oauth/authorizations/{setup}"));
        let press_again = json!({ "approve": true, "setup": pro_project(&self.buying) });
        let press = json!({ "approve": true, "setup": private_project(&self.metered) });
        let exchange = json!({
            "grant_type": "authorization_code",
            "code": code.as_ref(),
            "client_id": "bencher_cli",
            "redirect_uri": "http://127.0.0.1:53682/callback",
            "code_verifier": "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        });
        let now = self.server.now();
        let report = json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": now,
            "end_time": now,
            "results": ["{\"bench\": {\"latency\": {\"value\": 1.0}}}"],
        });
        let mut run = report.clone();
        run["project"] = json!(self.project.slug);
        let checkout = json!({ "checkout": CHECKOUT });
        let subscription = json!({ "subscription": "sub_next_private" });
        let cancel = json!({ "cancel_at_period_end": true });
        let sso = json!({ "domain": "nowhere.example" });
        let new_project = json!({ "name": "Next Project", "visibility": "private" });
        let private = json!({ "visibility": "private" });
        let upload = json!({ "iteration": 0, "path": "profile.txt", "size": 1 });
        let finish = json!({ "digest": EMPTY_DIGEST });

        let get = |path, answer| Case::new(Method::GET, path, Value::Null, answer);
        let post = |path, body, answer| Case::new(Method::POST, path, body, answer);
        let put = |path, body, answer| Case::new(Method::PUT, path, body, answer);
        let patch = |path, body, answer| Case::new(Method::PATCH, path, body, answer);
        let delete = |path, answer| Case::new(Method::DELETE, path, Value::Null, answer);
        vec![
            self.checkout(),
            post(format!("{free}/plan"), checkout.clone(), INTERNAL),
            post(format!("{free}/plan"), subscription, INTERNAL),
            get(format!("{licensed}/plan"), NO_PLAN),
            get(format!("{metered}/plan"), NO_PLAN),
            get(format!("{metered}/usage"), NO_PLAN),
            patch(format!("{metered}/plan"), cancel, NO_PLAN),
            post(format!("{metered}/plan"), checkout, UNAVAILABLE),
            post(format!("{metered}/plan/portal"), Value::Null, INTERNAL),
            post(format!("{metered}/sso"), sso, NO_PLAN),
            post(format!("{metered}/projects"), new_project, NO_SUBSCRIPTION),
            patch(project.clone(), private, NO_SUBSCRIPTION),
            post(format!("{project}/reports"), report, NO_SUBSCRIPTION),
            post("/v0/run".to_owned(), run, NO_SUBSCRIPTION),
            put(format!("{uploads}/{}", self.upload), finish, NO_PLAN),
            post(uploads, upload, NO_PLAN),
            get(format!("{project}/setup"), UNAVAILABLE),
            get(format!("{setup}/setup"), UNAVAILABLE),
            post(setup, press, UNAVAILABLE),
            post(
                format!("/v0/oauth/authorizations/{approved}/code"),
                Value::Null,
                UNAVAILABLE,
            ),
            post(TOKEN.to_owned(), exchange, NO_TOKEN),
            post(checkout_setup, press_again, UNAVAILABLE),
            get(format!("{denied}/setup"), UNAVAILABLE),
            self.setup_checkout(UNAVAILABLE),
            delete(metered.clone(), UNAVAILABLE),
            delete(format!("{metered}/plan"), UNAVAILABLE),
        ]
    }

    fn checkout(&self) -> Case {
        Case::new(
            Method::POST,
            "/v0/checkout".to_owned(),
            json!({ "organization": self.free.slug }),
            (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
        )
    }

    /// The checkout of a setup, which asks Stripe for nothing before the payer's customer.
    fn setup_checkout(&self, answer: (StatusCode, &'static str)) -> Case {
        Case::new(
            Method::POST,
            format!("/v0/oauth/authorizations/{}", self.setup),
            json!({ "approve": true, "setup": pro_project(&self.free) }),
            answer,
        )
    }

    /// Send the request in a session that the payer signed in to now.
    async fn send(&self, case: &Case) -> (StatusCode, String) {
        let Case {
            method,
            path,
            body,
            status: _,
            code: _,
        } = case;
        let mut request = self
            .server
            .client
            .request(method.clone(), self.server.api_url(path))
            .headers(self.server.fresh_session(&self.payer));
        if path == TOKEN {
            request = request.form(body);
        } else if !body.is_null() {
            request = request.json(body);
        }
        let resp = request.send().await.expect("Request failed");
        let status = resp.status();
        (status, resp.text().await.expect("Failed to read body"))
    }

    /// What no answer holds: what Stripe has, and what Bencher sent to it.
    fn private(&self) -> Vec<String> {
        let sent = [
            self.payer.uuid.to_string(),
            self.free.uuid.to_string(),
            self.metered.uuid.to_string(),
            self.licensed.uuid.to_string(),
            self.buying.uuid.to_string(),
        ];
        [
            PAYER_NAME,
            PAYER_EMAIL,
            CUSTOMER_NAME,
            CUSTOMER_EMAIL,
            CUSTOMER_PHONE,
            CUSTOMER_STREET,
            // Every ID of Stripe here.
            "_private",
            "stripe.com",
        ]
        .into_iter()
        .map(ToOwned::to_owned)
        .chain(sent)
        .collect()
    }
}

fn user_id(server: &TestServer, user: &TestUser) -> UserId {
    schema::user::table
        .filter(schema::user::uuid.eq(user.uuid))
        .select(schema::user::id)
        .first(&mut server.db_conn())
        .expect("Failed to get the user")
}

/// Set `project` up, as an exchange of a code of `user` does.
fn set_up(server: &TestServer, user: &TestUser, project: &TestProject) {
    let conn = &mut server.db_conn();
    let project_id = schema::project::table
        .filter(schema::project::uuid.eq(project.uuid))
        .select(schema::project::id)
        .first(conn)
        .expect("Failed to get the project");
    let now = server.now();
    let setup = QueryProjectSetup {
        project_id,
        repository: None,
        repository_url: None,
        repository_id: None,
        default_branch: None,
        directory: None,
        push: None,
        agent: None,
        user_id: user_id(server, user),
        grant_id: None,
        wanted: None,
        install_requested: None,
        installed: None,
        approved: now,
        progress: SetupProgress::start(now),
        modified: now,
    };
    setup.replace(conn).expect("Failed to set the project up");
}

/// A request of the Bencher CLI to connect, with a setup.
fn propose(server: &TestServer) -> OAuthAuthorizationUuid {
    let proposal = json!({ "repositories": [], "name": "widgets", "workflow_projects": [] });
    let proposal = serde_json::from_value(proposal).expect("Invalid proposal");
    cli_authorization()
        .insert_with_setup(&mut server.db_conn(), proposal, server.now())
        .expect("Failed to insert the setup")
}

/// The choice of a new private project, which needs the plan of `org`.
fn private_project(org: &TestOrg) -> Value {
    json!({ "organization": org.uuid, "name": "widgets", "visibility": "private" })
}

/// The same, with Pro for `org`, which has no plan.
fn pro_project(org: &TestOrg) -> Value {
    let mut choice = private_project(org);
    choice["pro"] = json!(true);
    choice
}

/// A setup that `user` has a checkout for, to buy Pro for `org`.
fn buy(server: &TestServer, user: &TestUser, org: &TestOrg) -> OAuthAuthorizationUuid {
    let setup = press(server, user, pro_project(org));
    let session = CHECKOUT.parse().expect("Invalid checkout session");
    QueryOAuthSetup::checkout(&mut server.db_conn(), setup, &session, server.now())
        .expect("Failed to keep the checkout session")
        .expect("The setup has ended");
    setup
}

/// A setup that `user` has approved with `choice`, and the code for it.
fn approve(
    server: &TestServer,
    user: &TestUser,
    choice: Value,
) -> (OAuthAuthorizationUuid, OAuthCode) {
    let setup = press(server, user, choice);
    let code = OAuthCode::generate();
    let code_hash = OAuthCodeHash::from(&code);
    QueryOAuthSetup::code(&mut server.db_conn(), setup, &code_hash, server.now())
        .expect("Failed to make a code")
        .expect("The setup has ended");
    (setup, code)
}

/// A setup that `user` has approved with `choice`, and that has no code yet.
fn press(server: &TestServer, user: &TestUser, choice: Value) -> OAuthAuthorizationUuid {
    let setup = propose(server);
    let choice = serde_json::from_value(choice).expect("Invalid choice");
    let now = server.now();
    let conn = &mut server.db_conn();
    QueryOAuthSetup::press(conn, setup, user_id(server, user), now, choice, now)
        .expect("Failed to approve the setup")
        .expect("The setup has ended");
    setup
}

/// Everything a person can read in an answer: its body, and the title and the body of the issue
/// that its link opens.
fn readable(body: &str) -> String {
    let answer: Value = serde_json::from_str(body).expect("Invalid answer");
    let message = answer["message"]
        .as_str()
        .or_else(|| answer["error_description"].as_str())
        .expect("No message");
    let link: Option<reqwest::Url> = message
        .lines()
        .find_map(|line| line.strip_prefix("Please report this issue: "))
        .map(|link| link.parse().expect("Invalid link"));
    let issue: Vec<_> = link
        .iter()
        .flat_map(reqwest::Url::query_pairs)
        .map(|(_, text)| text.into_owned())
        .collect();
    format!("{body}\n{}", issue.join("\n"))
}

/// The error ID in the message of an answer.
fn error_id(readable: &str) -> Option<&str> {
    readable
        .rsplit_once("Error ID: ")
        .and_then(|(_, id)| id.lines().next())
}

/// The runtime of a test that catches the events for Sentry, which are of its own thread alone.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed to build the runtime")
}

/// Send a request that Stripe fails, in the way that `failure` names. The answer holds nothing
/// private, and the log and exactly 1 event for Sentry hold each of the `causes`.
fn assert_keeps_the_cause(
    runtime: &tokio::runtime::Runtime,
    cloud: &Cloud,
    case: &Case,
    causes: &[&str],
    failure: &str,
) {
    let name = format!("{failure}: {} {}", case.method, case.path);
    let logged = cloud.log.lines().len();
    let mut answer = None;
    let events = sentry::test::with_captured_events(|| {
        answer = Some(runtime.block_on(cloud.send(case)));
    });

    let (status, body) = answer.expect("No answer");
    assert_eq!(status, case.status, "{name}: {body}");
    assert!(
        body.contains(&format!("\"{}\"", case.code)),
        "{name}: {body}"
    );
    let readable = readable(&body);
    for private in cloud.private() {
        assert!(
            !readable.contains(&private),
            "{name} holds {private}: {readable}"
        );
    }
    let has_cause = |text: &str| causes.iter().all(|cause| text.contains(cause));
    let id = error_id(&readable);
    assert_eq!(
        id.is_some(),
        status == StatusCode::INTERNAL_SERVER_ERROR,
        "{name}: {body}"
    );
    let log = cloud.log.lines().split_off(logged);
    assert!(
        log.iter()
            .any(|line| has_cause(line) && line.contains(id.unwrap_or_default())),
        "{name}: {log:?}"
    );
    let with_cause = events
        .iter()
        .filter(|event| {
            let mut values = event.exception.iter().filter_map(|e| e.value.as_deref());
            values.any(has_cause)
        })
        .count();
    assert_eq!(with_cause, 1, "{name}: {events:?}");
}

// Fails if the answer to a request that Stripe fails, or its link for a new issue, holds an ID, an
// email, a name, or an address, if its status or its code changes, if an internal error has no
// error ID, or if the log or exactly 1 event for Sentry does not hold the cause.
#[test]
fn a_failed_request_to_stripe_keeps_its_cause_to_the_log() {
    let runtime = runtime();
    for failure in [
        Failure::TwoCustomers,
        Failure::RefusedCard,
        Failure::ServerError,
        Failure::NoAnswer,
    ] {
        let stub = runtime.block_on(StripeStub::new(StubObjects::default()));
        let cloud = runtime.block_on(Cloud::new(&stub));
        failure.start(&stub);
        let cases = if matches!(failure, Failure::TwoCustomers) {
            // Only a checkout looks for the payer's customer.
            let internal = (StatusCode::INTERNAL_SERVER_ERROR, "internal_error");
            vec![cloud.checkout(), cloud.setup_checkout(internal)]
        } else {
            cloud.cases()
        };
        for case in cases {
            assert_keeps_the_cause(
                &runtime,
                &cloud,
                &case,
                failure.cause(),
                &format!("{failure:?}"),
            );
        }
    }
}

// The first request to Stripe hides these 2 in the test above, so here Stripe fails only 1 request.
// Fails if the answer holds what Stripe says or the ID of the session, or if the log or exactly 1
// event for Sentry does not hold the cause.
#[test]
fn a_failed_trial_read_or_session_end_keeps_its_cause_to_the_log() {
    const EXPIRE: &str = "/v1/checkout/sessions/cs_private/expire";
    const BROKEN: &str = "Stripe is broken";
    let runtime = runtime();
    let stub = runtime.block_on(StripeStub::new(StubObjects::default()));
    let mut open = stub::session(CHECKOUT, SUBSCRIPTION);
    open["status"] = json!("open");
    open["payment_status"] = json!("unpaid");
    open["subscription"] = Value::Null;
    stub.set_session(open);
    let cloud = runtime.block_on(Cloud::new(&stub));

    let unavailable = (StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable");
    let authorization = |setup| format!("/v0/oauth/authorizations/{setup}");
    let trial = Case::new(
        Method::GET,
        format!("{}/setup", authorization(cloud.setup)),
        Value::Null,
        unavailable,
    );
    // A press on Free ends the session that the setup has
    let mut free = private_project(&cloud.free);
    free["visibility"] = json!("public");
    let end = Case::new(
        Method::POST,
        authorization(cloud.checkouts[0]),
        json!({ "approve": true, "setup": free }),
        unavailable,
    );
    for (failure, broken, request, cause) in [
        ("the trial", ("GET", "/v1/customers", 500), &trial, BROKEN),
        ("the end", ("POST", EXPIRE, 500), &end, BROKEN),
        // The session is still open, and the cause names it
        ("the refused end", ("POST", EXPIRE, 400), &end, CHECKOUT),
    ] {
        stub.set_broken(Some(broken));
        assert_keeps_the_cause(&runtime, &cloud, request, &[cause], failure);
    }
}

// Fails if an attach that Bencher refuses does not say why, or quotes the price, the metadata, or
// the ID that Stripe has, or if the log does not hold them.
#[tokio::test]
async fn a_refused_attach_quotes_no_text_of_stripe() {
    let deal = |id: &str, price: Value, metadata: Value| {
        stub::subscription(
            id,
            "active",
            "send_invoice",
            vec![stub::item(&price), stub::bare_metal_item()],
            metadata,
            stub::customer(&json!({}), None),
            None,
        )
    };
    let monthly = stub::price("price_private", ENTERPRISE_PRODUCT, "250000");
    let mut unpriced = monthly.clone();
    unpriced["unit_amount"] = Value::Null;
    unpriced["unit_amount_decimal"] = Value::Null;
    let stub = StripeStub::new(StubObjects::default()).await;
    for subscription in [
        deal("sub_price_private", unpriced, json!({})),
        deal(
            "sub_other_private",
            monthly.clone(),
            json!({ "organization": "other_private" }),
        ),
        deal(
            "sub_monthly_private",
            monthly.clone(),
            json!({ "series": "500" }),
        ),
        deal(
            "sub_series_private",
            stub::yearly(monthly),
            json!({ "series": "series_private" }),
        ),
    ] {
        stub.set_subscription(subscription);
    }
    let cloud = Cloud::new(&stub).await;
    let self_hosted = OrganizationUuid::new();
    let refused = (StatusCode::BAD_REQUEST, "plan_attach_refused");
    for (subscription, self_hosted, answer, says, logs) in [
        (
            "sub_price_private",
            None,
            refused,
            "price has no amount that the plan can show",
            "price_private",
        ),
        (
            "sub_other_private",
            None,
            refused,
            "names another organization",
            "other_private",
        ),
        (
            "sub_monthly_private",
            Some(self_hosted),
            refused,
            "price does not bill once a year",
            "price_private",
        ),
        (
            "sub_series_private",
            Some(self_hosted),
            refused,
            "`series` metadata is not a whole number greater than zero",
            "series_private",
        ),
        (
            "sub_missing_private",
            None,
            (StatusCode::NOT_FOUND, "subscription_not_found"),
            "Stripe has no such subscription or checkout session",
            "sub_missing_private",
        ),
    ] {
        let case = Case::new(
            Method::POST,
            format!("/v0/organizations/{}/plan", cloud.free.slug),
            json!({ "subscription": subscription, "self_hosted": self_hosted }),
            answer,
        );
        let logged = cloud.log.lines().len();
        let (status, body) = cloud.send(&case).await;

        assert_eq!(status, case.status, "{subscription}: {body}");
        assert!(
            body.contains(&format!("\"{}\"", case.code)),
            "{subscription}: {body}"
        );
        assert!(body.contains(says), "{subscription}: {body}");
        assert!(!body.contains("_private"), "{subscription}: {body}");
        let log = cloud.log.lines().split_off(logged);
        assert!(
            log.iter().any(|line| line.contains(logs)),
            "{subscription}: {log:?}"
        );
    }
}

// Fails if an answer about a plan's row names its subscription: when the organization has a plan
// already, and when another organization's plan has the subscription.
#[tokio::test]
async fn an_answer_about_a_plan_does_not_name_its_subscription() {
    let stub = StripeStub::new(StubObjects::default()).await;
    let cloud = Cloud::new(&stub).await;
    stub.set_subscription(stub::cloud_plan(
        SUBSCRIPTION,
        "active",
        pro_item(),
        &cloud.free.uuid.to_string(),
    ));
    let session = json!({ "checkout": CHECKOUT });
    stub.set_session(stub::session(CHECKOUT, SUBSCRIPTION));
    let plan = |org: &TestOrg| format!("/v0/organizations/{}/plan", org.slug);
    for (org, body) in [
        (&cloud.metered, session.clone()),
        (&cloud.licensed, session.clone()),
        (&cloud.free, json!({ "subscription": SUBSCRIPTION })),
        (&cloud.free, session),
    ] {
        let conflict = (StatusCode::CONFLICT, "plan_conflict");
        let case = Case::new(Method::POST, plan(org), body, conflict);
        let name = format!("{} {}", case.path, case.body);
        let (status, body) = cloud.send(&case).await;

        assert_eq!(status, case.status, "{name}: {body}");
        assert!(
            body.contains(&format!("\"{}\"", case.code)),
            "{name}: {body}"
        );
        assert!(!body.contains("_private"), "{name}: {body}");
    }
}
