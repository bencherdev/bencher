#![cfg(feature = "plus")]
#![expect(
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    reason = "integration test file"
)]
//! Integration tests for a request of the Bencher CLI that proposes a setup: the authorization
//! request, what the consent page and the CLI read of it, a denial, and the CLI's listener.

use bencher_api_tests::{LogCapture, TestServerOptions, TestUser};
use bencher_json::{
    DateTime, JsonSetupChoice, OAuthAuthorizationUuid, OAuthCode, OAuthCodeHash, ProjectUuid,
    system::config::JsonRateLimiting,
};
use bencher_schema::{
    context::{DbConnection, RateLimiting},
    model::{
        project::ProjectId,
        user::{
            UserId, oauth_authorization::QueryOAuthAuthorization, oauth_setup::QueryOAuthSetup,
        },
    },
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;
use serde_json::{Value, json};
use url::Url;

use crate::cli::{
    CHALLENGE, CLI, CODE_PAGE, DEVICE, Harness, LOOPBACK, NOW, OUTSIDE_CLIENT, OUTSIDE_REDIRECT,
    STATE, cli_request, cli_request_with, consent_request, error_page, location, param, query,
    redirect_url,
};

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
/// The end of a request that nobody answered.
const REQUEST_END: i64 = NOW + 30 * MINUTE;
/// The most bytes of a proposal.
const MAX_PROPOSAL: usize = 4096;
/// In each name of the proposal, for a test to look for.
const MARK: &str = "zanzibar";
/// The longest that a CLI says it listens for.
const LONGEST: i64 = 5400;
/// Text that is not what it looks like, or that is more than one line.
const HIDDEN: [&str; 19] = [
    "a\u{202E}b",
    "a\u{2067}b",
    "a\u{FEFF}b",
    "a\u{34F}b",
    "a\u{2800}b",
    "\u{3164}",
    "a\u{FE0F}b",
    "a\u{E0061}b",
    "a\tb",
    "a\u{A0}b",
    "a\u{3000}b",
    "\u{200B}",
    "a\u{200B}b",
    "a\u{200D}b",
    "a\nb",
    "a\u{85}b",
    "a\u{2028}b",
    "a\u{2029}b",
    "a\u{1B}[2Jb",
];

// Kills a proposal that is read past its limit, or in part, a request that is recorded as a plain
// sign-in when its proposal is bad, and a refusal that quotes the proposal.
#[tokio::test]
async fn bad_setup_is_refused_and_records_nothing() {
    let harness = Harness::new(false).await;
    let mut ninth = proposal();
    ninth["workflow_projects"] = (0..9).map(|index| format!("{MARK}-{index}")).collect();
    let mut credential = proposal();
    credential["repositories"][0]["repository"] = json!("not a url");
    for setup in [
        String::new(),
        MARK.to_owned(),
        "{}".to_owned(),
        "null".to_owned(),
        ninth.to_string(),
        credential.to_string(),
        proposal_of(MAX_PROPOSAL + 1),
    ] {
        let url = refused(&harness, &[("setup", Some(&setup))]).await;
        assert!(url.as_str().starts_with(&format!("{LOOPBACK}?")), "{url}");
        let answer = query(&url);
        assert_eq!(param(&answer, "error"), "invalid_request", "{setup}");
        assert_eq!(
            param(&answer, "error_description"),
            "The setup parameter is not valid"
        );
        assert_eq!(param(&answer, "state"), STATE);
        assert!(!url.as_str().contains(MARK), "{url}");
    }

    let url = refused(
        &harness,
        &[("setup", Some(MARK)), ("redirect_uri", Some(CODE_PAGE))],
    )
    .await;
    assert_eq!(url, error_page("invalid_request"));

    // The longest proposal is taken, and a field that this server does not know is ignored
    let longest = proposal_of(MAX_PROPOSAL);
    let uuid = propose(&harness, &longest).await;
    assert_eq!(setup(&harness, uuid).await["proposal"], proposal());
    assert_eq!(harness.authorizations(), 1);
}

// Kills a proposal that the consent page would show as another one than it is: with characters that
// turn the text around, that nobody sees, or that end the line.
#[tokio::test]
async fn setup_is_one_line_of_visible_text() {
    let harness = Harness::new(false).await;
    // The person can edit the name, so it is cleaned
    for (name, shown) in [
        ("widgets\u{202E}live.moc", "widgetslive.moc"),
        ("wid\u{200B}gets", "widgets"),
        ("a\u{200D}b\u{200C}c", "abc"),
        ("a\nb", "a b"),
        ("a\u{2028}b", "a b"),
        ("a\u{0}b", "ab"),
        ("a\u{1B}[2Jb", "a[2Jb"),
        ("\u{3164}wid\u{2800}gets\u{FE0F}", "widgets"),
        ("a\u{A0}b\u{3000}c", "a b c"),
        ("\u{A0}widgets\u{3000}", "widgets"),
        (" widgets\n", "widgets"),
        ("\u{200B} caf\u{E9} \u{202C}", "caf\u{E9}"),
    ] {
        let uuid = propose(&harness, &proposal_with("name", name)).await;
        let read = setup(&harness, uuid).await;
        assert_eq!(read["proposal"]["name"], shown, "{name:?}");
    }
    // The directory and the branch are exact, so one that is not what it looks like is refused
    for (field, hidden) in [
        (
            "name",
            [
                "\u{200B}",
                "\u{202E}",
                "\u{200C}\u{200D}",
                "\u{2800}\u{A0}\u{3164}",
            ]
            .as_slice(),
        ),
        ("directory", &HIDDEN),
        ("default_branch", &HIDDEN),
    ] {
        for value in hidden {
            let proposal = proposal_with(field, value);
            let answer = query(&refused(&harness, &[("setup", Some(&proposal))]).await);
            assert_eq!(
                param(&answer, "error_description"),
                "The setup parameter is not valid",
                "{field}: {value:?}"
            );
        }
        let visible = "caf\u{E9}/\u{30D9}\u{30F3}\u{30C1}";
        let uuid = propose(&harness, &proposal_with(field, visible)).await;
        let read = setup(&harness, uuid).await;
        assert_eq!(read["proposal"][field], visible, "{field}");
    }
}

// Kills a server that takes one of two proposals.
#[tokio::test]
async fn repeated_setup_is_refused() {
    let harness = Harness::new(false).await;
    let proposal = proposal().to_string();
    let mut request = cli_request_with(&[("setup", Some(&proposal))]);
    request.push(("setup", &proposal));
    let url = location(&harness.authorize(&request).await);
    assert_eq!(param(&query(&url), "error"), "invalid_request", "{url}");
    assert_eq!(harness.authorizations(), 0);
}

// Kills a setup approved together with server admin, which `bencher init` never asks for.
#[tokio::test]
async fn setup_never_comes_with_server_admin() {
    let harness = Harness::new(false).await;
    let proposal = proposal().to_string();
    let url = refused(
        &harness,
        &[("setup", Some(&proposal)), ("scope", Some("user admin"))],
    )
    .await;
    let answer = query(&url);
    assert_eq!(param(&answer, "error"), "invalid_request");
    assert_eq!(
        param(&answer, "error_description"),
        "The setup parameter is not valid"
    );
}

// Kills a log line that quotes a proposal, whether the server takes it or refuses it.
#[tokio::test]
async fn no_log_line_holds_the_proposal() {
    let log = LogCapture::default();
    let harness = Harness::with_server_options(TestServerOptions {
        log: Some(log.logger()),
        ..TestServerOptions::default()
    })
    .await;
    let uuid = propose(&harness, &proposal().to_string()).await;
    for setup in [
        MARK,
        &proposal_of(MAX_PROPOSAL + 1),
        &format!(r#"{{"name": "{MARK}"}}"#),
    ] {
        refused(&harness, &[("setup", Some(setup))]).await;
    }
    assert_eq!(harness.view(uuid).await.status(), StatusCode::OK);
    assert_eq!(deny(&harness, uuid).await.status(), StatusCode::OK);

    let lines = log.lines();
    assert!(
        lines.iter().any(|line| line.contains("/oauth/authorize"))
            && lines.iter().any(|line| line.contains("refused")),
        "{lines:?}"
    );
    let quoted = lines
        .iter()
        .filter(|line| line.contains(MARK))
        .collect::<Vec<_>>();
    assert_eq!(quoted, Vec::<&String>::new());
}

// Kills an outside app that is asked about, refused for, or shown with a setup, which it can send
// in any form and any number of times.
#[tokio::test]
async fn outside_app_setup_is_ignored() {
    let harness = Harness::new(true).await;
    let user = harness.server.signup("Ada", "ada@example.com").await;
    let proposal = proposal().to_string();
    let plain = [
        ("response_type", "code"),
        ("client_id", OUTSIDE_CLIENT),
        ("redirect_uri", OUTSIDE_REDIRECT),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
    ];
    for setups in [
        [].as_slice(),
        &[("setup", proposal.as_str())],
        &[("setup", MARK)],
        &[("setup", MARK), ("setup", MARK)],
    ] {
        let uuid = consent_request(
            &harness
                .authorize(&[plain.as_slice(), setups].concat())
                .await,
        );
        assert_eq!(
            view(&harness, uuid).await,
            json!({
                "uuid": uuid,
                "client": {
                    "id": OUTSIDE_CLIENT,
                    "host": "client.example",
                    "name": "Example Client",
                    "verified": true,
                },
                "redirect": {"host": "client.example", "loopback": false},
                "scopes": ["projects:read"],
                "expiration": time(REQUEST_END),
            })
        );
        let resp = harness.approve(uuid, &harness.fresh_cookie(&user)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(redirect_url(resp).await.as_str().contains("code="));
    }
    assert_eq!(setups(&harness), 0);
}

// Kills any change to a request of the CLI with no setup: what the page reads of it, and that it
// goes once it is answered, denied, or expired.
#[tokio::test]
async fn cli_request_without_a_setup_answers_as_before() {
    let harness = Harness::new(false).await;
    let user = harness.server.signup("Ada", "ada@example.com").await;
    let [answered, denied, expired] = [
        consent_request(&harness.authorize(&cli_request()).await),
        consent_request(&harness.authorize(&cli_request()).await),
        consent_request(&harness.authorize(&cli_request()).await),
    ];
    assert_eq!(
        view(&harness, answered).await,
        json!({
            "uuid": answered,
            "client": {
                "id": CLI,
                "host": "",
                "name": "Bencher CLI",
                "verified": true,
            },
            "device": DEVICE,
            "redirect": {"host": "127.0.0.1", "loopback": true},
            "scopes": ["user"],
            "expiration": time(REQUEST_END),
        })
    );
    assert_eq!(setups(&harness), 0);

    let resp = harness
        .approve(answered, &harness.fresh_cookie(&user))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_error(
        harness.view(answered).await,
        StatusCode::CONFLICT,
        "oauth_request_answered",
    )
    .await;
    assert_error(
        deny(&harness, answered).await,
        StatusCode::CONFLICT,
        "oauth_request_answered",
    )
    .await;

    assert_eq!(deny(&harness, denied).await.status(), StatusCode::OK);
    for resp in [harness.view(denied).await, deny(&harness, denied).await] {
        assert_error(resp, StatusCode::NOT_FOUND, "oauth_request_not_found").await;
    }
    harness.advance(30 * MINUTE);
    assert_error(
        harness.view(expired).await,
        StatusCode::NOT_FOUND,
        "oauth_request_not_found",
    )
    .await;
}

// Kills each state of a setup that is read as another one, a closed setup that still shows what was
// proposed, and an answer that ends with the request.
#[tokio::test]
async fn setup_says_its_state() {
    let harness = Harness::new(false).await;
    let user = harness.server.signup("Ada", "ada@example.com").await;
    let steps = Steps::new(&harness, &user).await;
    let mut requests = Vec::new();
    // Each column of the setup is set where a later row of the table would fit without it
    for (state, code_end, steps_taken) in [
        ("pending", None, vec![]),
        ("pending", None, vec![Step::Press]),
        ("checkout", None, vec![Step::Press, Step::Checkout]),
        (
            "approved",
            Some(NOW + 5 * MINUTE),
            vec![Step::Press, Step::Code],
        ),
        (
            "approved",
            Some(NOW + 5 * MINUTE),
            vec![Step::Press, Step::Checkout, Step::Code],
        ),
        (
            "checkout",
            None,
            vec![Step::Press, Step::Code, Step::Press, Step::Checkout],
        ),
        (
            "redeemed",
            Some(NOW + 5 * MINUTE),
            vec![Step::Press, Step::Checkout, Step::Code, Step::Redeem],
        ),
    ] {
        let uuid = propose(&harness, &proposal().to_string()).await;
        steps.take(&mut harness.server.db_conn(), uuid, &steps_taken);
        let read = view(&harness, uuid).await;
        assert_eq!(read["client"]["name"], "Bencher CLI", "{steps_taken:?}");
        assert_eq!(read["device"], DEVICE, "{steps_taken:?}");
        let setup = &read["setup"];
        assert_eq!(setup["state"], state, "{steps_taken:?}");
        assert_eq!(
            setup.get("code_expiration"),
            code_end.map(time).as_ref(),
            "{steps_taken:?}"
        );
        assert!(setup.get("listener").is_none(), "{steps_taken:?}");
        let redeemed = state == "redeemed";
        assert_eq!(
            setup.get("proposal"),
            (!redeemed).then(proposal).as_ref(),
            "{steps_taken:?}"
        );
        assert_eq!(
            setup.get("project"),
            redeemed.then(|| json!(steps.project)).as_ref(),
            "{steps_taken:?}"
        );
        requests.push((uuid, state));
    }

    // A code that has ended leaves the setup approved
    let approved = requests[3].0;
    harness.advance(6 * MINUTE);
    assert_eq!(setup(&harness, approved).await["state"], "approved");

    // Past the end of a first press, only how the setup ended is left
    harness.advance(30 * MINUTE);
    for (uuid, state) in &requests {
        let setup = setup(&harness, *uuid).await;
        let ended = if *state == "redeemed" {
            "redeemed"
        } else {
            "ended"
        };
        assert_eq!(setup["state"], ended, "{state}");
        assert!(setup.get("proposal").is_none(), "{state}");
    }
    let redeemed = requests[6].0;
    diesel::update(
        schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(redeemed)),
    )
    .set(schema::oauth_setup::denied.eq(at(NOW)))
    .execute(&mut harness.server.db_conn())
    .unwrap();
    assert_eq!(setup(&harness, redeemed).await["state"], "denied");

    // Without its row, a request is as any other that has expired
    diesel::delete(schema::oauth_setup::table)
        .execute(&mut harness.server.db_conn())
        .unwrap();
    assert_error(
        harness.view(approved).await,
        StatusCode::NOT_FOUND,
        "oauth_request_not_found",
    )
    .await;
}

// Kills a denial that deletes the request, that leaves it open for an approval, or that ends one
// that the user approved.
#[tokio::test]
async fn deny_ends_the_request_and_says_who_asked() {
    let harness = Harness::new(false).await;
    let user = harness.server.signup("Ada", "ada@example.com").await;
    let steps = Steps::new(&harness, &user).await;
    let unopened = propose(&harness, &proposal().to_string()).await;
    let checkout = propose(&harness, &proposal().to_string()).await;
    steps.take(
        &mut harness.server.db_conn(),
        checkout,
        &[Step::Press, Step::Checkout],
    );
    let approved = propose(&harness, &proposal().to_string()).await;
    steps.take(
        &mut harness.server.db_conn(),
        approved,
        &[Step::Press, Step::Code],
    );
    harness.advance(MINUTE);

    for uuid in [unopened, checkout] {
        assert_eq!(
            listen(&harness, uuid, 10 * MINUTE).await.status(),
            StatusCode::OK
        );
        let resp = deny(&harness, uuid).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let url = redirect_url(resp).await;
        assert!(url.as_str().starts_with(&format!("{LOOPBACK}?")), "{url}");
        let answer = query(&url);
        assert_eq!(param(&answer, "error"), "access_denied");
        assert_eq!(param(&answer, "state"), STATE);

        let read = view(&harness, uuid).await;
        assert_eq!(read["client"]["name"], "Bencher CLI");
        assert_eq!(read["device"], DEVICE);
        assert_eq!(read["expiration"], time(NOW + MINUTE));
        assert_eq!(read["setup"], json!({"state": "denied"}));

        assert_error(
            deny(&harness, uuid).await,
            StatusCode::CONFLICT,
            "oauth_request_answered",
        )
        .await;
        let resp = harness.approve(uuid, &harness.fresh_cookie(&user)).await;
        assert!(resp.status().is_client_error(), "{}", resp.status());
        assert_eq!(setup(&harness, uuid).await["state"], "denied");
    }

    // Neither a code that works nor one that has ended is taken back
    for _ in 0..2 {
        assert_error(
            deny(&harness, approved).await,
            StatusCode::CONFLICT,
            "oauth_request_answered",
        )
        .await;
        assert_eq!(setup(&harness, approved).await["state"], "approved");
        harness.advance(6 * MINUTE);
    }
    harness.advance(30 * MINUTE);
    assert_error(
        deny(&harness, approved).await,
        StatusCode::NOT_FOUND,
        "oauth_request_not_found",
    )
    .await;
    assert_eq!(setup(&harness, approved).await["state"], "ended");
}

// Kills a console that does not know setups approving one, which would sign the CLI in and set up
// nothing.
#[tokio::test]
async fn setup_is_never_approved_without_its_choices() {
    let harness = Harness::new(false).await;
    let user = harness.server.signup("Ada", "ada@example.com").await;
    let uuid = propose(&harness, &proposal().to_string()).await;
    assert_error(
        harness.approve(uuid, &harness.fresh_cookie(&user)).await,
        StatusCode::BAD_REQUEST,
        "setup_choice_missing",
    )
    .await;
    let setup = setup(&harness, uuid).await;
    assert_eq!(setup["state"], "pending");
    assert_eq!(setup["proposal"], proposal());
}

// Kills a promise that outlives its request, one that is shown once it has passed, and two promises
// with one number.
#[tokio::test]
async fn listener_is_the_newest_promise() {
    let harness = Harness::new(false).await;
    let uuid = propose(&harness, &proposal().to_string()).await;
    assert!(setup(&harness, uuid).await.get("listener").is_none());

    // The same end twice is two promises
    for promise in [1, 2] {
        let listener = json!({"until": time(NOW + 100), "promise": promise});
        assert_eq!(listening(&harness, uuid, 100).await, listener);
        assert_eq!(setup(&harness, uuid).await["listener"], listener);
    }
    // A CLI that stops takes back its promise and makes none
    assert_eq!(
        listening(&harness, uuid, 0).await,
        json!({"until": time(NOW), "promise": 2})
    );
    assert!(setup(&harness, uuid).await.get("listener").is_none());

    assert_eq!(listening(&harness, uuid, MINUTE).await["promise"], 3);
    harness.advance(MINUTE - 1);
    assert_eq!(setup(&harness, uuid).await["listener"]["promise"], 3);
    harness.advance(1);
    assert!(setup(&harness, uuid).await.get("listener").is_none());

    let cut = json!({"until": time(REQUEST_END), "promise": 4});
    assert_eq!(listening(&harness, uuid, LONGEST).await, cut);
    harness.advance(29 * MINUTE - 1);
    assert_eq!(setup(&harness, uuid).await["listener"], cut);

    for seconds in [LONGEST + 1, -1] {
        let resp = listen(&harness, uuid, seconds).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{seconds}");
    }
    // Only a request with a setup has a listener
    let plain = consent_request(&harness.authorize(&cli_request()).await);
    for uuid in [plain, OAuthAuthorizationUuid::new()] {
        assert_error(
            listen(&harness, uuid, MINUTE).await,
            StatusCode::NOT_FOUND,
            "oauth_request_not_found",
        )
        .await;
    }
}

// Kills a promise, which anyone who knows the request can make, that changes more than the listener,
// or that changes a setup that has ended.
#[tokio::test]
async fn listener_changes_no_state() {
    let harness = Harness::new(false).await;
    let user = harness.server.signup("Ada", "ada@example.com").await;
    let steps = Steps::new(&harness, &user).await;
    for steps_taken in [
        vec![],
        vec![Step::Press],
        vec![Step::Press, Step::Checkout],
        vec![Step::Press, Step::Code],
    ] {
        let uuid = propose(&harness, &proposal().to_string()).await;
        steps.take(&mut harness.server.db_conn(), uuid, &steps_taken);
        let before = view(&harness, uuid).await;
        let (stored_request, stored_setup) = stored(&harness, uuid);
        let listener = listening(&harness, uuid, MINUTE).await;
        let mut after = view(&harness, uuid).await;
        let shown = after["setup"].as_object_mut().unwrap().remove("listener");
        assert_eq!(shown, Some(listener), "{steps_taken:?}");
        assert_eq!(after, before, "{steps_taken:?}");
        // Nor does it change what the answer does not show, such as how long the setup is kept
        let (request, setup) = stored(&harness, uuid);
        assert_eq!(
            request.code_hash, stored_request.code_hash,
            "{steps_taken:?}"
        );
        let setup = QueryOAuthSetup {
            listening: stored_setup.listening,
            promise: stored_setup.promise,
            ..setup
        };
        assert_eq!(
            format!("{request:?} {setup:?}"),
            format!("{stored_request:?} {stored_setup:?}"),
            "{steps_taken:?}"
        );
    }

    let redeemed = propose(&harness, &proposal().to_string()).await;
    steps.take(
        &mut harness.server.db_conn(),
        redeemed,
        &[Step::Press, Step::Code],
    );
    listening(&harness, redeemed, 20 * MINUTE).await;
    steps.take(&mut harness.server.db_conn(), redeemed, &[Step::Redeem]);
    let denied = propose(&harness, &proposal().to_string()).await;
    assert_eq!(deny(&harness, denied).await.status(), StatusCode::OK);
    let ended = propose(&harness, &proposal().to_string()).await;
    for (uuid, advance, status, code) in [
        (redeemed, 0, StatusCode::CONFLICT, "oauth_request_answered"),
        (denied, 0, StatusCode::CONFLICT, "oauth_request_answered"),
        (
            ended,
            30 * MINUTE,
            StatusCode::NOT_FOUND,
            "oauth_request_not_found",
        ),
    ] {
        harness.advance(advance);
        let before = view(&harness, uuid).await;
        assert!(before["setup"].get("listener").is_none(), "{before}");
        let stored_before = format!("{:?}", stored(&harness, uuid));
        for seconds in [0, MINUTE] {
            assert_error(listen(&harness, uuid, seconds).await, status, code).await;
        }
        assert_eq!(view(&harness, uuid).await, before);
        assert_eq!(format!("{:?}", stored(&harness, uuid)), stored_before);
    }
}

// Kills a promise that no limit counts, since anyone can make one.
#[tokio::test]
async fn listener_is_charged_to_the_address() {
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(json!({"public": {"requests": {"minute": 1}}})).unwrap();
    let harness = Harness::with_server_options(TestServerOptions {
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        ..TestServerOptions::default()
    })
    .await;
    // A request that names no address is not charged
    let uuid = propose(&harness, &proposal().to_string()).await;
    for status in [StatusCode::OK, StatusCode::TOO_MANY_REQUESTS] {
        let resp = harness
            .client
            .put(listener_url(&harness, uuid))
            .header("X-Forwarded-For", "203.0.113.7")
            .json(&json!({"seconds": 60}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), status);
    }
}

// Kills a row that keeps a closed setup readable for good.
#[tokio::test]
async fn setup_goes_with_its_row() {
    let harness = Harness::new(false).await;
    let uuid = propose(&harness, &proposal().to_string()).await;
    harness.advance(30 * MINUTE + HOUR - 1);
    propose(&harness, &proposal().to_string()).await;
    assert_eq!(setup(&harness, uuid).await["state"], "ended");
    harness.advance(1);
    propose(&harness, &proposal().to_string()).await;
    assert_error(
        harness.view(uuid).await,
        StatusCode::NOT_FOUND,
        "oauth_request_not_found",
    )
    .await;
}

/// What becomes of a setup, in the order that it happens.
#[derive(Debug, Clone, Copy)]
enum Step {
    Press,
    Checkout,
    Code,
    Redeem,
}

struct Steps {
    user_id: UserId,
    project: ProjectUuid,
    project_id: ProjectId,
}

impl Steps {
    async fn new(harness: &Harness, user: &TestUser) -> Self {
        let server = &harness.server;
        let organization = server.create_org(user, "Ada Org").await;
        let project = server.create_project(user, &organization, "Widgets").await;
        let conn = &mut server.db_conn();
        Self {
            user_id: schema::user::table
                .filter(schema::user::uuid.eq(user.uuid))
                .select(schema::user::id)
                .first(conn)
                .unwrap(),
            project_id: schema::project::table
                .filter(schema::project::uuid.eq(project.uuid))
                .select(schema::project::id)
                .first(conn)
                .unwrap(),
            project: project.uuid,
        }
    }

    /// Take each of the `steps` of the setup, all at [`NOW`].
    fn take(&self, conn: &mut DbConnection, uuid: OAuthAuthorizationUuid, steps: &[Step]) {
        let now = at(NOW);
        for step in steps {
            match step {
                Step::Press => QueryOAuthSetup::press(conn, uuid, self.user_id, now, choice(), now),
                Step::Checkout => {
                    QueryOAuthSetup::checkout(conn, uuid, &"cs_test".parse().unwrap(), now)
                },
                Step::Code => {
                    let code_hash = OAuthCodeHash::from(&OAuthCode::generate());
                    QueryOAuthSetup::code(conn, uuid, &code_hash, now)
                },
                Step::Redeem => QueryOAuthSetup::redeem(conn, uuid, self.project_id, now),
            }
            .unwrap()
            .unwrap();
        }
    }
}

pub(super) fn at(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).unwrap()
}

/// The time as an answer has it.
fn time(timestamp: i64) -> Value {
    json!(at(timestamp))
}

fn proposal() -> Value {
    json!({
        "repositories": [{
            "repository": format!("https://github.com/{MARK}/widgets"),
            "remotes": [MARK],
            "github": {"id": 1, "owner_id": 2, "private": true, "push": true},
        }],
        "default_branch": format!("{MARK}-main"),
        "name": format!("{MARK} widgets"),
        "directory": format!("{MARK}/gateway"),
        "project": format!("{MARK}-widgets"),
        "workflow_projects": [format!("{MARK}-ci")],
        "agent": format!("{MARK}-agent"),
    })
}

/// The proposal with `value` in its `field`.
fn proposal_with(field: &str, value: &str) -> String {
    let mut proposal = proposal();
    proposal[field] = json!(value);
    proposal.to_string()
}

/// A valid proposal of `length` bytes, by a field that this server does not know. It has far fewer
/// characters, so a limit that counts them takes it.
fn proposal_of(length: usize) -> String {
    let mut proposal = proposal();
    proposal["later"] = json!("");
    let padding = length - proposal.to_string().len();
    let accents = "\u{E9}".repeat(1024);
    let plain = "a".repeat(padding - accents.len());
    proposal["later"] = json!(format!("{accents}{plain}"));
    let proposal = proposal.to_string();
    assert_eq!(proposal.len(), length);
    proposal
}

fn choice() -> JsonSetupChoice {
    serde_json::from_value(json!({
        "repository": format!("https://github.com/{MARK}/widgets"),
        "name": "widgets",
        "visibility": "public",
    }))
    .unwrap()
}

fn setups(harness: &Harness) -> i64 {
    schema::oauth_setup::table
        .count()
        .get_result(&mut harness.server.db_conn())
        .unwrap()
}

/// The rows of a request and of its setup.
fn stored(
    harness: &Harness,
    uuid: OAuthAuthorizationUuid,
) -> (QueryOAuthAuthorization, QueryOAuthSetup) {
    let conn = &mut harness.server.db_conn();
    (
        QueryOAuthAuthorization::from_uuid(conn, uuid).unwrap(),
        QueryOAuthSetup::from_authorization(conn, uuid).unwrap(),
    )
}

/// The CLI's request with `setup`.
pub(super) async fn propose(harness: &Harness, setup: &str) -> OAuthAuthorizationUuid {
    let request = cli_request_with(&[("setup", Some(setup))]);
    consent_request(&harness.authorize(&request).await)
}

/// Where the CLI's request with `changes` is refused, which records nothing.
async fn refused(harness: &Harness, changes: &[(&str, Option<&str>)]) -> Url {
    let recorded = (harness.authorizations(), setups(harness));
    let url = location(&harness.authorize(&cli_request_with(changes)).await);
    assert!(!url.as_str().contains("?request="), "{url}");
    assert_eq!((harness.authorizations(), setups(harness)), recorded);
    url
}

async fn view(harness: &Harness, uuid: OAuthAuthorizationUuid) -> Value {
    let resp = harness.view(uuid).await;
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.unwrap()
}

async fn setup(harness: &Harness, uuid: OAuthAuthorizationUuid) -> Value {
    view(harness, uuid).await["setup"].take()
}

pub(super) async fn deny(harness: &Harness, uuid: OAuthAuthorizationUuid) -> reqwest::Response {
    harness.decide(uuid, &json!({"approve": false}), &[]).await
}

fn listener_url(harness: &Harness, uuid: OAuthAuthorizationUuid) -> String {
    harness
        .server
        .api_url(&format!("/v0/oauth/authorizations/{uuid}/listener"))
}

async fn listen(
    harness: &Harness,
    uuid: OAuthAuthorizationUuid,
    seconds: i64,
) -> reqwest::Response {
    harness
        .client
        .put(listener_url(harness, uuid))
        .json(&json!({"seconds": seconds}))
        .send()
        .await
        .unwrap()
}

/// The promise that the server answers a CLI that says it listens for `seconds`.
async fn listening(harness: &Harness, uuid: OAuthAuthorizationUuid, seconds: i64) -> Value {
    let resp = listen(harness, uuid, seconds).await;
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.unwrap()
}

pub(super) async fn assert_error(resp: reqwest::Response, status: StatusCode, code: &str) {
    assert_eq!(resp.status(), status);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error_code"], code, "{body}");
}
