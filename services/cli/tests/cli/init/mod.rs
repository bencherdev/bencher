#![cfg(all(feature = "plus", target_os = "linux"))]
#![expect(
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    reason = "integration test of the `bencher` binary"
)]
//! `bencher init` against the API served in this process. A script stands in for the browser, and
//! the test does what the approval page does.

use std::{
    collections::HashMap,
    fs,
    os::unix::fs::PermissionsExt as _,
    process::Output,
    time::{Duration, Instant},
};

use bencher_api_tests::{
    TestProject, TestServerOptions, TestUser,
    github::GitHubByPath,
    helpers::{seed_token, set_job_status, set_visibility},
    license::stripe_cloud,
    profiles::Profiler,
    stripe_stub::{StripeStub, StubObjects},
};
use bencher_json::{DateTime, JobStatus, project::Visibility};
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use futures_concurrency::future::Join as _;
use reqwest::Method;
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    process::{Child, Command},
    time::{sleep, timeout},
};
use url::Url;

use crate::auth::{
    BIN, NO_ANSWER, NOW, SilentBus, UNKNOWN_KEY, UNKNOWN_TOKEN, WAIT, all, finish, land, spawn,
    stdout, string, warnings,
};

mod world;

use world::{
    CONSOLE_URL, Fault, MINUTE, Machine, OTHER, OTHER_ID, Page, Trouble, WIDGETS, WIDGETS_ID,
    World, assert_fails, code_of, existing, git, said,
};

const NAME: &str = "widgets";
const ELSEWHERE: &str = "https://git.example.com/acme/widgets";
const ORIGIN: [(&str, &str); 1] = [("origin", WIDGETS)];
const KEY: &str = "BENCHER_API_KEY";
const TOKEN: &str = "BENCHER_API_TOKEN";
const EXIT_WAITS: Option<i32> = Some(3);
/// Where the server says how far a setup has come.
const STEPS: &str = "/setup/steps";

// The whole loop: the page opens, the person approves, the CLI signs in, and it prints the setup.
// Kills a second page for a repository that is set up, and an output that holds a secret.
#[tokio::test]
async fn an_approval_ends_ready() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    git(machine.checkout.path(), &["config", "user.name", "Ada"]);

    let run = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    machine.until_opened().await;
    let request = machine.waiting();
    assert_eq!(request["host"], world.front.url);
    assert_eq!(request["repository"], WIDGETS);
    assert_eq!(request["request"], page.uuid);
    assert_eq!(request["sent"], json!([]));
    assert_eq!(
        request["expires_at"],
        NOW + 30 * MINUTE,
        "the end is the server's"
    );
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    page.leave(&answer).await;
    let output = finish(run).await;

    let ready = said(&output, "ready");
    for secret in ["state", "verifier"] {
        assert!(!all(&output).contains(&string(&request, secret)));
    }
    assert_eq!(ready["host"], world.front.url);
    assert_eq!(ready["user"], world.ada.slug.to_string());
    assert_eq!(ready["credential"], json!({ "kind": "sign_in" }));
    assert_eq!(ready["project"]["slug"], NAME);
    assert_eq!(ready["project"]["organization"], "ada-org");
    assert_eq!(ready["project"]["visibility"], "public");
    assert_eq!(ready["project"]["bmf_version"], 1);
    assert_eq!(ready["projects"], json!([NAME]));
    assert_eq!(
        ready["repository"],
        json!({ "url": WIDGETS, "remotes": ["origin"], "default_branch": null, "push": null })
    );
    assert_eq!(ready["plan"], Value::Null);
    assert_eq!(ready["bare_metal"], Value::Null);
    assert_eq!(
        ready["ci"],
        json!({
            "access": "granted",
            "reason": null,
            "repository": "acme/widgets",
            "proven": false,
            "job": "wait",
        })
    );
    assert_eq!(
        ready["command"],
        format!("bencher init --host {}", world.front.url)
    );
    assert_eq!(
        ready["setup_url"],
        format!("{CONSOLE_URL}/console/projects/{NAME}/setup")
    );
    assert_eq!(
        steps(&ready),
        ["approved", "baseline", "pull_request", "checked"]
    );
    assert_eq!(world.projects().await, [NAME]);
    assert!(machine.is_signed_in(&world));
    assert!(machine.has_no_request());

    let again = said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert_eq!(again, ready);
    let code = ["--code", "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh"];
    let again = said(&machine.init(&world, &code).await, "ready");
    assert_eq!(again, ready, "a repeated command is harmless");
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Kills a request that a second run does not go on with, and one that the browser sees twice.
#[tokio::test]
async fn a_second_run_goes_on_with_the_request() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);

    let args = ["--project", NAME];
    let waits_not = [&args[..], &["--wait", "0"]].concat();
    let waiting = said(&machine.init(&world, &waits_not).await, "waiting");
    let request = machine.waiting();
    assert_eq!(waiting["repository"], WIDGETS);
    assert_eq!(waiting["request"], "pending");
    assert_eq!(waiting["approve_url"], request["approve_url"]);
    assert_eq!(waiting["expires_at"], world.time(30 * MINUTE));
    assert_eq!(waiting["workflow_projects"], json!([]));
    assert_eq!(waiting["next"]["who"], "agent");
    // Without the project, it would start a second request
    assert_eq!(
        waiting["next"]["command"],
        format!("bencher init --host {} --project {NAME}", world.front.url)
    );
    let page = machine.page(&world, 0).await;
    assert_eq!(page.view().await["setup"]["listener"], Value::Null);
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    assert_eq!(answer["hold"], true, "nobody listens");

    let run = machine.spawn(&world, &[&args[..], &["--wait", "60"]].concat());
    page.hold().await;
    said(&finish(run).await, "ready");
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Kills a wait that does not end, and a CLI that says that it listens when it has gone.
#[tokio::test]
async fn a_wait_ends_in_order() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);

    let run = machine.spawn(&world, &["--wait", "4"]);
    let page = machine.page(&world, 0).await;
    page.until_awaited().await;
    let until = page.view().await["setup"]["listener"]["until"].clone();
    let until: DateTime = serde_json::from_value(until).unwrap();
    assert!((NOW..=NOW + 4).contains(&until.timestamp()), "{until}");
    said(&finish(run).await, "waiting");
    assert_eq!(page.view().await["setup"]["listener"], Value::Null);
    assert_eq!(page.state().await, "pending");

    // The last thing that the run says is how the request stands then
    let run = machine.spawn(&world, &["--wait", "3"]);
    page.until_awaited().await;
    page.deny().await;
    assert_fails(&finish(run).await, "sign_in_denied");
}

// Kills a promise that is gone at the server and that the run, which still listens, does not make
// again.
#[tokio::test]
async fn a_run_says_again_that_it_listens() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let run = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    page.used.set(answer["promise"].as_u64().unwrap());
    page.unlisten().await;
    page.hold().await;
    said(&finish(run).await, "ready");
}

/// Start a run as a person does, and get the server into trouble once its page is open.
async fn run_into(world: &World, machine: &Machine, trouble: Trouble) -> (Output, Duration) {
    let before = machine.opened();
    let started = Instant::now();
    let run = spawn(machine.patient(world, &["--wait", "3"]));
    machine.page(world, before).await;
    world.front.break_down("/", trouble);
    let output = finish(run).await;
    let took = started.elapsed();
    world.front.mend();
    (output, took)
}

// Kills a run that goes on asking a server in trouble when its wait is over, so that an agent's
// shell stops it and the agent hears nothing.
#[tokio::test]
async fn a_wait_ends_when_the_server_does_not_answer() {
    [Trouble::Unavailable, Trouble::Hangs, Trouble::Dropped]
        .map(|trouble| {
            Box::pin(async move {
                let world = World::new().await;
                let mut machine = Machine::new(&ORIGIN);
                for is_signed_in in [false, true] {
                    if is_signed_in {
                        machine.enter(&[("origin", OTHER)]);
                        let choice = world.new_project(Some(OTHER), "other");
                        said(&machine.set_up(&world, &[], &choice).await, "ready");
                        machine.enter(&ORIGIN);
                        machine.forget();
                    }
                    name_in_a_workflow(&machine, "other");
                    let (output, took) = run_into(&world, &machine, trouble).await;
                    assert!(took < Duration::from_secs(15), "{trouble:?} {took:?}");
                    let waiting = said(&output, "waiting");
                    assert_eq!(waiting["request"], "pending");
                    assert_eq!(waiting["expires_at"], world.time(30 * MINUTE));
                    assert_eq!(
                        waiting["workflow_projects"],
                        json!([{ "project": "other", "access": "unknown" }])
                    );
                    let again = said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
                    assert_eq!(again["approve_url"], waiting["approve_url"]);
                    let access = if is_signed_in { "manage" } else { "unknown" };
                    assert_eq!(again["workflow_projects"][0]["access"], access);
                }
            })
        })
        .join()
        .await;
}

// Kills a run that asks again and again before anything has begun, and an error that quotes the
// request.
#[tokio::test]
async fn a_start_ends_when_the_server_does_not_answer() {
    [
        ("/v0/server/config/console", false, Trouble::Unavailable),
        ("/v0/server/config/console", false, Trouble::Hangs),
        ("/.well-known/", false, Trouble::Unavailable),
        ("/.well-known/", false, Trouble::Proxied),
        ("/v0/server/version", false, Trouble::Proxied),
        ("/v0/oauth/authorizations", false, Trouble::Proxied),
        ("/oauth/authorize", false, Trouble::Dropped),
        ("/oauth/authorize", false, Trouble::Unavailable),
        ("/oauth/authorize", false, Trouble::Proxied),
        ("/v0/setups", true, Trouble::Unavailable),
        ("/v0/setups", true, Trouble::Hangs),
    ]
    .map(|(path, is_signed_in, trouble)| {
        Box::pin(async move {
            let world = World::new().await;
            let machine = Machine::new(&ORIGIN);
            if is_signed_in {
                let choice = world.new_project(Some(WIDGETS), NAME);
                said(&machine.set_up(&world, &[], &choice).await, "ready");
            }
            let (opened, asked) = (machine.opened(), world.front.asked());
            world.front.break_down(path, trouble);
            let started = Instant::now();
            let output = finish(spawn(machine.patient(&world, &["--wait", "1"]))).await;
            // The server may have made the request all the same, so it is asked for once
            let is_asked = path.contains("/oauth/");
            assert_eq!(world.front.asked() - asked, usize::from(is_asked), "{path}");
            let took = started.elapsed();
            assert_fails(&output, "api_unreachable");
            assert!(!all(&output).contains("state="), "{}", all(&output));
            assert!(
                took < Duration::from_secs(25),
                "{path} {trouble:?} {took:?}"
            );
            assert_eq!(machine.opened(), opened);
            // The server has made the request, so the next run goes on with it
            let is_made = path.starts_with("/v0/oauth/");
            assert_eq!(machine.has_no_request(), !is_made, "{path}");
            if is_made {
                world.front.mend();
                said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
                machine.page(&world, 0).await;
                assert_eq!((machine.opened(), world.front.asked()), (1, 1));
            }
        })
    })
    .join()
    .await;
}

// Kills a run that waits for the pause of another one, which asks for its new request again, and then
// says that a server is away which is back.
#[tokio::test]
async fn a_run_waits_for_no_other_one_that_asks_again() {
    const LOOKS: &str = "/v0/oauth/authorizations";
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    world.front.break_down(LOOKS, Trouble::Proxied);
    let pause = ["--retry-after", "600", "--max-retry-after", "600"];
    let args = [&["--wait", "600"][..], &pause].concat();
    let mut first = spawn(machine.patient(&world, &args));
    let asks = async {
        while world.front.requests("GET", LOOKS).is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(WAIT, asks).await.unwrap();
    world.front.mend();
    said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
    assert_eq!(world.front.asked(), 1);
    first.kill().await.unwrap();
}

// Kills a run that gives up on a server which restarts, and one that makes a request for each time that
// it asks again.
#[tokio::test]
async fn a_start_goes_on_when_the_trouble_ends() {
    [
        "/.well-known/",
        "/v0/server/version",
        "/v0/oauth/authorizations",
    ]
    .map(|path| {
        Box::pin(async move {
            let world = World::new().await;
            let machine = Machine::new(&ORIGIN);
            // The second run goes on with the request of the first one, and only looks at it
            let runs = if path.starts_with("/v0/oauth/") { 2 } else { 1 };
            for _ in 0..runs {
                let asked = || world.front.requests("GET", path).len();
                let before = asked();
                world.front.break_down(path, Trouble::Proxied);
                let run = spawn(machine.patient(&world, &["--wait", "0"]));
                let asks_again = async {
                    while asked() < before + 2 {
                        sleep(Duration::from_millis(20)).await;
                    }
                };
                timeout(Duration::from_secs(20), asks_again).await.unwrap();
                world.front.mend();
                said(&finish(run).await, "waiting");
                machine.page(&world, 0).await;
                assert_eq!((machine.opened(), world.front.asked()), (1, 1), "{path}");
            }
        })
    })
    .join()
    .await;
}

/// How another run or the person closes a request while the run that made it pauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meanwhile {
    Redeemed,
    Denied,
    Ended,
}

// Kills a run that calls the server wrong because its new request was closed while it paused.
#[tokio::test]
async fn a_request_that_closes_before_the_first_look_is_no_fault_of_the_server() {
    const LOOKS: &str = "/v0/oauth/authorizations";
    [Meanwhile::Redeemed, Meanwhile::Denied, Meanwhile::Ended]
        .map(|meanwhile| {
            Box::pin(async move {
                let world = World::new().await;
                let machine = Machine::new(&ORIGIN);
                world.front.break_down(LOOKS, Trouble::Proxied);
                let pause = ["--retry-after", "4", "--max-retry-after", "4"];
                let args = [&["--wait", "60"][..], &pause].concat();
                let run = spawn(machine.patient(&world, &args));
                let asks = async {
                    while world.front.requests("GET", LOOKS).is_empty() {
                        sleep(Duration::from_millis(20)).await;
                    }
                };
                timeout(WAIT, asks).await.unwrap();
                // However long the rest takes, the run asks again after it
                signal(&run, "STOP");
                let page = Page::of(&world, &machine.waiting());
                let choice = world.new_project(Some(WIDGETS), NAME);
                world.front.mend();
                match meanwhile {
                    Meanwhile::Redeemed => {
                        let code = code_of(&page.press(&choice).await);
                        said(&machine.init(&world, &["--code", &code]).await, "ready");
                    },
                    Meanwhile::Denied => drop(page.deny().await),
                    Meanwhile::Ended => page.drop_request(),
                }
                signal(&run, "CONT");
                let expected = match meanwhile {
                    Meanwhile::Redeemed => {
                        let ready = said(&finish(run).await, "ready");
                        assert_eq!(ready["project"]["slug"], NAME);
                        (0, 1)
                    },
                    Meanwhile::Denied => {
                        assert_fails(&finish(run).await, "sign_in_denied");
                        (0, 1)
                    },
                    // The run asks for another one
                    Meanwhile::Ended => {
                        let page = machine.page(&world, 0).await;
                        page.leave(&page.press(&choice).await).await;
                        said(&finish(run).await, "ready");
                        (1, 2)
                    },
                };
                let counts = (machine.opened(), world.front.asked());
                assert_eq!(counts, expected, "{meanwhile:?}");
                assert!(machine.has_no_request(), "{meanwhile:?}");
            })
        })
        .join()
        .await;
}

/// Set the checkout of [`OTHER`] up as this person, who then is signed in on the machine.
async fn set_up_as(world: &World, machine: &Machine, person: &TestUser) {
    let org = world.server.create_org(person, "Their Org").await;
    let run = machine.spawn(world, &["--wait", "60"]);
    let page = machine.page(world, 0).await.by(person);
    let mut choice = world.new_project(Some(OTHER), "other");
    choice["organization"] = json!(org.uuid);
    page.leave(&page.press(&choice).await).await;
    said(&finish(run).await, "ready");
}

/// Send the signal of this name to a run.
fn signal(run: &Child, name: &str) {
    let status = std::process::Command::new("kill")
        .args(["-s", name, &run.id().unwrap().to_string()])
        .status()
        .unwrap();
    assert!(status.success(), "{name}");
}

// Kills a version that cannot be read and ends the run with a code that says nothing of the server.
#[tokio::test]
async fn a_server_that_does_not_say_its_version_is_unreachable() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    world
        .front
        .break_down("/v0/server/version", Trouble::Proxied);
    let args = ["--wait", "30", "--attempts", "1"];
    let output = finish(spawn(machine.patient(&world, &args))).await;
    assert_fails(&output, "api_unreachable");
    let printed = all(&output);
    assert!(
        printed.contains("Failed to read the version of the server"),
        "{printed}"
    );
    assert_eq!((machine.opened(), world.front.asked()), (0, 0));
    assert!(machine.has_no_request());
}

// Kills a run that goes on without end after its code came, at each call that it then makes.
#[tokio::test]
async fn a_code_ends_the_run_when_the_server_does_not_answer() {
    ["/oauth/token", "/v0/users", "/v0/projects"]
        .map(|path| {
            Box::pin(async move {
                let world = World::new().await;
                let machine = Machine::new(&[]);
                let started = Instant::now();
                let args = ["--wait", "10", "--timeout", "60"];
                let run = spawn(machine.patient(&world, &args));
                let page = machine.page(&world, 0).await;
                let answer = page.press(&world.new_project(None, NAME)).await;
                world.front.break_down(path, Trouble::Hangs);
                page.leave(&answer).await;
                let output = finish(run).await;
                let took = started.elapsed();
                assert!(took < Duration::from_secs(40), "{path} {took:?}");
                if path == "/oauth/token" {
                    assert_eq!(said(&output, "waiting")["request"], "approved");
                } else {
                    assert_fails(&output, "api_unreachable");
                }
                let is_done = path == "/v0/projects";
                assert_eq!(all(&output).contains("The setup is done"), is_done);
                assert_eq!(machine.is_signed_in(&world), is_done);
                assert_eq!(machine.pending().len(), 1);
                world.front.mend();
            })
        })
        .join()
        .await;
}

// Kills a run that opens a page for each answer of a server that is wrong.
#[tokio::test]
async fn a_server_that_always_says_redeemed_opens_no_page_after_another() {
    fn redeemed(authorization: &mut Value) {
        authorization["setup"]["state"] = json!("redeemed");
    }
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let run = machine.spawn(&world, &["--wait", "60"]);
    machine.page(&world, 0).await;
    world.front.lie(redeemed);
    assert_fails(&finish(run).await, "server_answer_invalid");
    assert_eq!((machine.opened(), world.front.asked()), (1, 2));
    // The next run hears it from the start
    let output = machine.init(&world, &["--wait", "8"]).await;
    assert_fails(&output, "server_answer_invalid");
    assert_eq!((machine.opened(), world.front.asked()), (1, 3));

    // Nothing begins when the wait is over
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let run = machine.spawn(&world, &["--wait", "3"]);
    machine.page(&world, 0).await;
    world.front.lie(redeemed);
    let waiting = said(&finish(run).await, "waiting");
    assert_eq!(waiting["request"], "redeemed");
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Kills a run that asks the person again and again when each answer is lost.
#[tokio::test]
async fn a_run_starts_1_request_after_a_lost_answer() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let run = machine.spawn(&world, &["--wait", "60"]);
    let mut choice = world.new_project(Some(WIDGETS), NAME);
    for opened in 0..2 {
        let page = machine.page(&world, opened).await;
        world.front.fail_the_next_exchange(Fault::Lost);
        page.leave(&page.press(&choice).await).await;
        page.until(|setup| setup["state"] == "redeemed").await;
        choice = json!({
            "project": page.view().await["setup"]["project"],
            "repository": WIDGETS,
        });
    }
    assert_fails(&finish(run).await, "server_answer_invalid");
    assert_eq!((machine.opened(), world.front.asked()), (2, 2));
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    assert_eq!(world.projects().await, [NAME]);
}

// Kills an error that blames the person for a request that the server did not take.
#[tokio::test]
async fn a_server_that_forgets_the_setup_is_wrong() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let lies: [fn(&mut Value); 5] = [
        |authorization| {
            authorization.as_object_mut().unwrap().remove("setup");
        },
        // Nor is one that cannot be read a server that cannot be reached
        |authorization| authorization["setup"]["state"] = json!("hushed"),
        |authorization| authorization["expiration"] = json!("hushed"),
        |authorization| *authorization = json!(["hushed"]),
        |authorization| *authorization = Value::Null,
    ];
    for lie in lies {
        world.front.lie(lie);
        let asked = world.front.asked();
        let output = machine.init(&world, &["--wait", "8"]).await;
        assert!(world.front.asked() <= asked + 2, "it asks without end");
        assert_fails(&output, "server_answer_invalid");
        assert!(all(&output).contains(&world.front.url), "{}", all(&output));
        assert!(!all(&output).contains("hushed"), "{}", all(&output));
        assert_eq!(machine.opened(), 0);
        assert!(machine.has_no_request());
    }
}

// Kills a request that is gone from the file while the code of its page can still come.
#[tokio::test]
async fn a_look_that_fails_leaves_the_request() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    world
        .front
        .break_down("/v0/oauth/authorizations", Trouble::Proxied);
    let output = machine.init(&world, &["--wait", "60"]).await;
    assert_fails(&output, "api_unreachable");
    assert_eq!(machine.pending().len(), 1);
    world.front.mend();
    world
        .front
        .lie(|authorization| authorization["setup"]["state"] = json!("hushed"));
    let output = machine.init(&world, &["--wait", "60"]).await;
    assert_fails(&output, "server_answer_invalid");
    assert_eq!(machine.pending().len(), 1);
    assert_eq!(world.front.asked(), 1);
}

// Kills a request whose page never opens, since its run was stopped just before.
#[tokio::test]
async fn a_page_that_did_not_open_opens_in_the_next_run() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    world.front.hear_late(Duration::from_secs(30));
    let mut run = machine.spawn(&world, &["--wait", "60"]);
    let started = async {
        while world.front.requests("PUT", "/").is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(60), started).await.unwrap();
    assert_eq!(machine.opened(), 0);
    // Another run leaves the page to the one that has the port
    said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
    assert_eq!(machine.opened(), 0);
    run.kill().await.unwrap();
    world.front.hear_late(Duration::ZERO);
    for _ in 0..2 {
        said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
        machine.page(&world, 0).await;
        assert_eq!((machine.opened(), world.front.asked()), (1, 1));
    }
}

// Kills a run that takes no code any more, and one that sees only seconds later that its request is
// gone from the file.
#[tokio::test]
async fn a_run_puts_a_request_that_is_gone_back() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let run = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    machine.until_opened().await;
    let request = machine.waiting();
    let mut quickest = Duration::MAX;
    for _ in 0..3 {
        machine.forget();
        let gone = Instant::now();
        let back = async {
            while machine.has_no_request() {
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(60), back).await.unwrap();
        quickest = quickest.min(gone.elapsed());
        assert_eq!(machine.waiting(), request);
    }
    // Without a look at the file, each time takes the 5 seconds between 2 questions
    assert!(quickest < Duration::from_secs(4), "{quickest:?}");
    page.leave(&page.press(&world.new_project(Some(WIDGETS), NAME)).await)
        .await;
    said(&finish(run).await, "ready");
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Kills a run that waits beside another one, and for a browser that nobody hears when the other one
// is gone.
#[tokio::test]
async fn a_run_takes_over_the_port_of_one_that_is_gone() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let mut first = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    page.until_awaited().await;
    page.used.set(1);
    let asked = world
        .front
        .requests("GET", "/v0/oauth/authorizations")
        .len();
    let second = machine.spawn(&world, &["--wait", "60"]);
    let waits = async {
        while world
            .front
            .requests("GET", "/v0/oauth/authorizations")
            .len()
            < asked + 2
        {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(60), waits).await.unwrap();
    first.kill().await.unwrap();
    page.until_awaited().await;
    page.leave(&page.press(&world.new_project(Some(WIDGETS), NAME)).await)
        .await;
    said(&finish(second).await, "ready");
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Kills a page that sends the browser twice for 1 promise, and a killed run that costs a copied
// code.
#[tokio::test]
async fn a_killed_run_costs_no_code() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);

    let mut run = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    machine.until_opened().await;
    run.kill().await.unwrap();
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    page.go(&answer).await.unwrap_err();

    let run = machine.spawn(&world, &["--wait", "60"]);
    page.hold().await;
    said(&finish(run).await, "ready");
    assert_eq!(machine.opened(), 1);
}

#[tokio::test]
async fn a_taken_port_asks_for_the_code() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
    let redirect = string(&machine.waiting(), "redirect_uri");
    let address = redirect
        .strip_prefix("http://")
        .and_then(|address| address.strip_suffix("/callback"))
        .unwrap();
    let _taken = TcpListener::bind(address).await.unwrap();

    // A server that does not answer says nothing of another run that listens
    let asked = || world.front.requests("GET", "/v0/oauth").len();
    let before = asked();
    let run = machine.spawn(&world, &["--wait", "8"]);
    let looks = async {
        while asked() < before + 2 {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(60), looks).await.unwrap();
    world.front.break_down("/v0/oauth", Trouble::Unavailable);
    said(&finish(run).await, "approve");
    world.front.mend();

    let approve = said(&machine.init(&world, &["--wait", "60"]).await, "approve");
    let page = Page::of(&world, &approve);
    assert_eq!(page.view().await["setup"]["listener"], Value::Null);
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    assert_eq!(answer["hold"], true);
    let output = machine.init(&world, &["--code", &code_of(&answer)]).await;
    said(&output, "ready");
    machine.page(&world, 0).await;
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Two commands with nothing between them but the file: with `--no-browser`, on a machine with no
// browser, and with one that does not open.
#[tokio::test]
async fn two_commands_need_no_browser() {
    let world = World::new().await;
    for (case, args, browser) in [
        ("flag", &["--no-browser"][..], None),
        ("none", &[][..], Some("")),
        ("missing", &[][..], Some("/no/such/browser")),
    ] {
        let machine = Machine::new(&ORIGIN);
        let mut runs = Vec::new();
        // A browser that is there later cannot come to this machine either
        for (args, browser) in [(args, browser), (args, browser), (&["--wait", "0"], None)] {
            let mut command = machine.command(&world, args);
            if let Some(browser) = browser {
                command.env("BROWSER", browser);
            }
            let output = finish(spawn(command)).await;
            runs.push(said(&output, "approve"));
        }
        assert_eq!(runs[0], runs[1], "{case}");
        assert_eq!(runs[0], runs[2], "{case}");
        let approve = &runs[0];
        assert_eq!(approve["request"], "pending");
        assert_eq!(approve["next"]["who"], "person");
        assert_eq!(
            approve["next"]["command"],
            format!("bencher init --host {} --code <code>", world.front.url)
        );
        assert_eq!(machine.opened(), 0);
        let file = machine.cli.home.path().join("config/bencher");
        for (path, mode) in [(file.clone(), 0o700), (file.join("init.json"), 0o600)] {
            let permissions = fs::metadata(&path).unwrap().permissions();
            assert_eq!(permissions.mode() & 0o777, mode, "{}", path.display());
        }
        assert_eq!(machine.waiting()["root"], root(&machine));

        let page = Page::of(&world, approve);
        let answer = page.press(&world.new_project(Some(WIDGETS), case)).await;
        let url = string(&answer, "url");
        assert!(
            url.starts_with(&format!("{CONSOLE_URL}/auth/cli?")),
            "{url}"
        );
        let output = machine.init(&world, &["--code", &code_of(&answer)]).await;
        assert_eq!(said(&output, "ready")["project"]["slug"], case);
        assert!(machine.has_no_request());
    }
}

// Kills an opener that fails and leaves the person with nothing to open.
#[tokio::test]
async fn a_browser_that_fails_asks_for_the_code() {
    let world = World::new().await;
    let machine = Machine::with_browser(&ORIGIN, "exit 1");
    let approve = said(&machine.init(&world, &["--wait", "60"]).await, "approve");
    let page = Page::of(&world, &approve);
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    assert_eq!(answer["hold"], true, "the run has ended");
    let output = machine.init(&world, &["--code", &code_of(&answer)]).await;
    said(&output, "ready");
}

// Kills a browser that starts in the checkout, whose files its opener could then read.
#[tokio::test]
async fn the_opener_starts_outside_of_the_checkout() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    machine.set_program(opener, "pwd > \"$HOME/opened-in\"; exit 1");
    let mut command = machine.command(&world, &["--wait", "60"]);
    command
        .env("DISPLAY", ":0")
        .env_remove("BROWSER")
        .env_remove("SSH_CONNECTION");
    said(&finish(spawn(command)).await, "approve");
    let directory = fs::read_to_string(machine.cli.home.path().join("opened-in"));
    assert_eq!(directory.unwrap(), "/\n");
}

// Kills a code that goes nowhere, one that goes to the request of another directory, and a
// machine outside of every repository that starts one.
#[tokio::test]
async fn a_code_finds_its_request() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    let code = "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
    let output = machine.init(&world, &["--code", code]).await;
    assert_fails(&output, "setup_request_missing");
    assert_eq!(world.front.exchanges(), 0);

    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    let answer = Page::of(&world, &approve)
        .press(&world.new_project(Some(WIDGETS), NAME))
        .await;
    let _widgets = machine.enter(&[]);
    fs::remove_dir_all(machine.checkout.path().join(".git")).unwrap();
    let output = machine.init(&world, &["--no-browser"]).await;
    assert_fails(&output, "repository_missing");
    // As a person can paste it
    let code = format!(" {}\n", code_of(&answer));
    let output = machine.init(&world, &["--code", &code]).await;
    let ready = said(&output, "ready");
    assert_eq!(ready["repository"]["url"], WIDGETS);
}

// Kills a file that cannot be parsed and that stops every setup, or whose content is printed.
#[tokio::test]
async fn a_broken_file_is_replaced() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let directory = machine.cli.home.path().join("config/bencher");
    fs::create_dir_all(&directory).unwrap();
    for broken in ["{ \"verifier\": \"hush", "{\"requests\": [\"hush\"]}"] {
        fs::write(directory.join("init.json"), broken).unwrap();
        let output = machine.init(&world, &["--no-browser"]).await;
        said(&output, "approve");
        assert_eq!(warnings(&output), 1, "{}", all(&output));
        assert!(!all(&output).contains("hush"), "{}", all(&output));
        machine.waiting();
    }
}

// Kills a sign-in that cannot be read and that stops a setup.
#[tokio::test]
async fn a_broken_sign_in_counts_as_none() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    machine.cli.write_file(b"{ \"access_token\": \"hush");
    let choice = world.new_project(Some(WIDGETS), NAME);
    let output = machine.set_up(&world, &[], &choice).await;
    said(&output, "ready");
    assert!(warnings(&output) > 0, "{}", all(&output));
    assert!(!all(&output).contains("hush"), "{}", all(&output));
    assert!(world.takes(&machine).await);
}

// Kills a code that goes to the wrong one of several requests.
#[tokio::test]
async fn a_code_is_for_the_newest_approval() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let mut pages = HashMap::new();
    for project in ["gateway", "parser", "lexer"] {
        let args = ["--no-browser", "--project", project];
        let approve = said(&machine.init(&world, &args).await, "approve");
        pages.insert(project, Page::of(&world, &approve));
    }
    let mut codes = HashMap::new();
    for project in ["parser", "lexer", "gateway"] {
        let choice = world.new_project(Some(WIDGETS), project);
        codes.insert(project, code_of(&pages[project].press(&choice).await));
        world.advance(MINUTE);
    }
    let output = machine.init(&world, &["--code", &codes["gateway"]]).await;
    assert_eq!(said(&output, "ready")["project"]["slug"], "gateway");
    let args = ["--project", "parser", "--code", &codes["parser"]];
    let output = machine.init(&world, &args).await;
    assert_eq!(said(&output, "ready")["project"]["slug"], "parser");
}

// Kills an error that sends the person to the page of another project when the code is good.
#[tokio::test]
async fn a_code_of_another_project_says_how_to_name_it() {
    const HINT: &str = "Other setups of this repository wait too";
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let mut codes = Vec::new();
    for project in ["gateway", "parser"] {
        let args = ["--no-browser", "--project", project];
        let approve = said(&machine.init(&world, &args).await, "approve");
        let choice = world.new_project(Some(WIDGETS), project);
        let page = Page::of(&world, &approve);
        codes.push(code_of(&page.press(&choice).await));
        world.advance(MINUTE);
    }
    let output = machine.init(&world, &["--code", &codes[0]]).await;
    assert_fails(&output, "setup_code_refused");
    let shown = all(&output);
    assert!(shown.contains(HINT), "{shown}");
    assert!(shown.contains("`--project gateway`"), "{shown}");
    assert!(!shown.contains("`--project parser`"), "{shown}");

    let args = ["--project", "gateway", "--code", &codes[0]];
    let output = machine.init(&world, &args).await;
    assert_eq!(said(&output, "ready")["project"]["slug"], "gateway");
    let output = machine.init(&world, &["--code", "no code"]).await;
    assert_fails(&output, "setup_code_refused");
    assert!(!all(&output).contains(HINT), "{}", all(&output));
}

/// Where a person gives the code of a setup to the CLI.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// In no repository.
    Outside,
    /// In the checkout whose request is over.
    Checkout,
}

/// How a request is over that a run has left in the file.
#[derive(Debug, Clone, Copy)]
enum Over {
    Redeemed,
    Denied,
    Ended,
    /// The server does not have it any more.
    Gone,
}

// Kills a request that is over, that a stopped run leaves in the file, and that then takes the code
// of the only one that waits, which would be used up.
#[tokio::test]
async fn a_request_that_is_over_is_in_no_other_ones_way() {
    for (over, place) in [
        (Over::Redeemed, Place::Outside),
        (Over::Redeemed, Place::Checkout),
        (Over::Denied, Place::Outside),
        (Over::Denied, Place::Checkout),
        (Over::Ended, Place::Checkout),
        (Over::Gone, Place::Checkout),
    ] {
        let case = format!("{over:?} {place:?}");
        let world = World::new().await;
        let mut machine = Machine::new(&ORIGIN);
        let ask = async || {
            let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
            Page::of(&world, &approve)
        };
        match over {
            Over::Redeemed => drop(kill_before_it_is_ready(&world, &machine).await),
            Over::Denied => drop(ask().await.deny().await),
            Over::Ended => {
                ask().await;
                world.advance(30 * MINUTE + 1);
            },
            Over::Gone => ask().await.drop_request(),
        }
        assert_eq!(machine.pending().len(), 1, "{case}");
        let widgets = machine.enter(&[("origin", OTHER)]);
        let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
        let page = Page::of(&world, &approve);
        let code = code_of(&page.press(&world.new_project(Some(OTHER), "other")).await);
        let _other = std::mem::replace(&mut machine.checkout, widgets);
        if let Place::Outside = place {
            fs::remove_dir_all(machine.checkout.path().join(".git")).unwrap();
        }
        let exchanges = world.front.exchanges();
        let ready = said(&machine.init(&world, &["--code", &code]).await, "ready");
        assert_eq!(ready["project"]["slug"], "other", "{case}");
        assert_eq!(world.front.exchanges(), exchanges + 1, "{case}");
    }

    // The next run of the same checkout takes it out
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let _code = kill_before_it_is_ready(&world, &machine).await;
    said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert!(machine.has_no_request());
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Kills a code that goes to another request of the checkout, since its own one is over. The run that
// sent it was stopped before it could print the setup.
#[tokio::test]
async fn a_code_that_was_taken_stays_with_its_request() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let code = kill_before_it_is_ready(&world, &machine).await;
    let args = ["--no-browser", "--project", "other"];
    said(&machine.init(&world, &args).await, "approve");
    assert_eq!(machine.pending().len(), 2);
    let exchanges = world.front.exchanges();
    let ready = said(&machine.init(&world, &["--code", &code]).await, "ready");
    assert_eq!(ready["project"]["slug"], NAME);
    assert_eq!(world.front.exchanges(), exchanges);
}

/// Set the checkout up, and stop the run after it stores the sign-in and before it says so. This is
/// the code that it sent.
async fn kill_before_it_is_ready(world: &World, machine: &Machine) -> String {
    let mut run = machine.spawn(world, &["--wait", "60"]);
    let page = machine.page(world, 0).await;
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    world.front.break_down("/v0/projects", Trouble::Hangs);
    page.leave(&answer).await;
    let asks = async {
        while world.front.requests("GET", "/v0/projects").is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(60), asks).await.unwrap();
    run.kill().await.unwrap();
    world.front.mend();
    assert!(machine.is_signed_in(world));
    code_of(&answer)
}

// Kills a run that a keychain which never answers holds for good, and a sign-in that is lost with
// it, so that the next run needs another approval.
#[tokio::test]
async fn a_keychain_that_never_answers_stops_no_setup() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    let bus = SilentBus::listen(&machine.cli.home.path().join("bus"));
    let run = |machine: &Machine, args: &[&str]| {
        let mut command = machine.command(&world, args);
        command.env("DBUS_SESSION_BUS_ADDRESS", bus.address());
        spawn(command)
    };
    let approve = said(&finish(run(&machine, &["--no-browser"])).await, "approve");
    let page = Page::of(&world, &approve);
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    let output = finish(run(&machine, &["--code", &code_of(&answer)])).await;
    said(&output, "ready");
    assert!(all(&output).contains(NO_ANSWER), "{}", all(&output));
    assert!(machine.is_signed_in(&world));
    assert_eq!(live_grants(&world), 1);

    // The next one replaces the sign-in, and ends in time
    machine.enter(&[("origin", OTHER)]);
    let started = Instant::now();
    let waits = run(&machine, &["--wait", "15"]);
    let page = machine.page(&world, 0).await;
    let answer = page.press(&world.new_project(Some(OTHER), "other")).await;
    page.leave(&answer).await;
    let output = finish(waits).await;
    let took = started.elapsed();
    let ready = said(&output, "ready");
    assert!(took < Duration::from_secs(30), "{took:?}");
    assert_eq!(live_grants(&world), 1, "the first sign-in is live");
    assert!(world.takes(&machine).await);
    let again = finish(run(&machine, &["--wait", "0"])).await;
    assert_eq!(said(&again, "ready"), ready);
    assert_eq!(machine.opened(), 1);
}

/// How many sign-ins of the CLI the server still takes.
fn live_grants(world: &World) -> i64 {
    schema::oauth_grant::table
        .filter(schema::oauth_grant::client_id.eq("bencher_cli"))
        .filter(schema::oauth_grant::revoked.is_null())
        .count()
        .get_result(&mut world.server.db_conn())
        .unwrap()
}

// Kills a code of another repository that is not used, and one that is used twice, which ends the
// sign-in that it made.
#[tokio::test]
async fn a_code_works_in_the_directory_of_another_repository() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    let page = Page::of(&world, &approve);
    let used = code_of(&page.press(&world.new_project(Some(WIDGETS), NAME)).await);
    let own = said(&machine.init(&world, &["--code", &used]).await, "ready");

    let widgets = machine.enter(&[("origin", OTHER)]);
    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    let page = Page::of(&world, &approve);
    let code = code_of(&page.press(&world.new_project(Some(OTHER), "other")).await);
    let _other = machine.enter(&[("origin", ELSEWHERE)]);
    let exchanges = world.front.exchanges();
    let output = machine.init(&world, &["--code", &used]).await;
    assert_fails(&output, "setup_request_missing");
    machine.checkout = widgets;
    let again = machine.init(&world, &["--code", &used]).await;
    assert_eq!(said(&again, "ready"), own);
    assert_eq!(world.front.exchanges(), exchanges);
    assert!(world.takes(&machine).await, "the grant is revoked");

    let ready = said(&machine.init(&world, &["--code", &code]).await, "ready");
    assert_eq!(ready["project"]["slug"], "other");
    assert_eq!(ready["repository"]["url"], OTHER);
    assert!(machine.has_no_request());

    // With 2 others, nothing says which one it is for
    for repository in [ELSEWHERE, "https://git.example.com/acme/gadgets"] {
        machine.enter(&[("origin", repository)]);
        said(&machine.init(&world, &["--no-browser"]).await, "approve");
    }
    machine.enter(&ORIGIN);
    let unknown = "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
    let output = machine.init(&world, &["--code", unknown]).await;
    assert_fails(&output, "setup_request_missing");
}

// Kills a request that the CLI takes to another server.
#[tokio::test]
async fn each_server_has_its_own_request() {
    let [world, other] = [World::new().await, World::new().await];
    let machine = Machine::new(&ORIGIN);
    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    let answer = Page::of(&world, &approve)
        .press(&world.new_project(Some(WIDGETS), NAME))
        .await;
    let code = code_of(&answer);
    let output = machine.init(&other, &["--code", &code]).await;
    assert_fails(&output, "setup_request_missing");
    assert_eq!(other.front.exchanges(), 0);
    let there = said(&machine.init(&other, &["--no-browser"]).await, "approve");
    assert_eq!(there["host"], other.front.url);
    assert_eq!(other.front.asked(), 1);
    assert_eq!(machine.pending().len(), 2);
    let page = Page::of(&other, &there);
    let asked = other.front.requests("GET", "/v0/oauth/authorizations");
    assert!(
        asked.iter().all(|url| url.path().ends_with(&page.uuid)),
        "a server hears of the request of another one: {asked:?}"
    );
    let ready = said(&machine.init(&world, &["--code", &code]).await, "ready");
    assert_eq!(ready["host"], world.front.url);
    assert_eq!(machine.waiting()["host"], other.front.url);
}

// Kills a server that does not answer and that stops the setups at every other one.
#[tokio::test]
async fn a_slow_server_stops_no_other_setup() {
    let [slow, other] = [World::new().await, World::new().await];
    let machine = Machine::new(&ORIGIN);
    slow.front.break_down("/oauth/authorize", Trouble::Hangs);
    let run = machine.spawn(&slow, &["--wait", "0"]);
    let asks = async {
        while slow.front.asked() == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(60), asks).await.unwrap();
    said(&machine.init(&other, &["--wait", "0"]).await, "waiting");
    slow.front.mend();
    said(&finish(run).await, "waiting");
}

// Kills 2 projects of 1 repository that share a request, and a code that goes to the wrong one.
#[tokio::test]
async fn each_project_has_its_own_request() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let mut pages = Vec::new();
    for project in ["gateway", "parser"] {
        let args = ["--no-browser", "--project", project];
        let approve = said(&machine.init(&world, &args).await, "approve");
        assert_eq!(
            approve["next"]["command"],
            format!(
                "bencher init --host {} --project {project} --code <code>",
                world.front.url
            )
        );
        assert_eq!(world.front.proposal()["project"], project);
        pages.push(Page::of(&world, &approve));
    }
    assert_eq!(machine.pending().len(), 2);

    // The page does not say which project the run named
    for (page, project) in pages.iter().zip(["gateway", "parser"]) {
        let answer = page.press(&world.new_project(Some(WIDGETS), project)).await;
        let output = machine.init(&world, &["--code", &code_of(&answer)]).await;
        assert_eq!(said(&output, "ready")["project"]["slug"], project);
    }

    let choose = said(&machine.init(&world, &[]).await, "choose_project");
    let mut projects = choose["projects"].as_array().unwrap().clone();
    projects.sort_by_key(|project| string(project, "slug"));
    assert_eq!(
        projects,
        ["gateway", "parser"].map(|project| json!({
            "slug": project,
            "name": project,
            "organization": "ada-org",
            "directory": null,
        }))
    );
    assert_eq!(
        choose["next"]["command"],
        format!("bencher init --host {} --project <slug>", world.front.url)
    );
    let mut command = machine.command(&world, &[]);
    command.env("BENCHER_PROJECT", "parser");
    let ready = said(&finish(spawn(command)).await, "ready");
    assert_eq!(ready["project"]["slug"], "parser");
    let mut projects = ready["projects"].as_array().unwrap().clone();
    projects.sort_by_key(ToString::to_string);
    assert_eq!(projects, ["gateway", "parser"]);
    let command = string(&ready, "command");
    assert!(command.ends_with("--project parser"), "{command}");
    assert_eq!(machine.opened(), 0);
}

// Kills a code that fails and costs an approval.
#[tokio::test]
async fn a_code_that_fails_costs_no_approval() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    let page = Page::of(&world, &approve);
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    let send = async |code: &str| machine.init(&world, &["--code", code]).await;

    // Mistyped
    let code = code_of(&answer);
    let mistyped = code.chars().rev().take(30).collect::<String>();
    let mistyped = format!("bencher_code_{mistyped}");
    for wrong in [mistyped.as_str(), "no code", ""] {
        assert_fails(&send(wrong).await, "setup_code_refused");
    }
    // Expired
    world.advance(5 * MINUTE + 1);
    assert_fails(&send(&code).await, "setup_code_refused");
    let exchanges = world.front.exchanges();
    // Sent before
    assert_fails(&send(&code).await, "setup_code_refused");
    assert_eq!(world.front.exchanges(), exchanges);
    // A server that cannot answer
    world.front.fail_the_next_exchange(Fault::Unavailable);
    let output = send(&code_of(&page.new_code().await)).await;
    assert_fails(&output, "server_answer_invalid");
    // Refused, as the project was deleted
    let gone = world.project("Gone").await;
    let answer = page.press(&existing(Some(WIDGETS), &gone)).await;
    delete(&world, &gone);
    let output = send(&code_of(&answer)).await;
    assert_fails(&output, "setup_refused");
    assert!(all(&output).contains("was deleted"), "{}", all(&output));
    assert!(all(&output).contains(&string(&approve, "approve_url")));

    assert_eq!(machine.waiting()["request"], page.uuid);
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    said(&send(&code_of(&answer)).await, "ready");
    assert!(machine.has_no_request());
}

// Kills an exchange that fails and ends the run, or that makes the person copy a code: in the run
// that sent the code, and in the next one after a kill.
#[tokio::test]
async fn a_run_listens_again_after_an_exchange_that_failed() {
    let world = World::new().await;
    for is_killed in [false, true] {
        let machine = Machine::new(&ORIGIN);
        let opened = machine.opened();
        let mut run = machine.spawn(&world, &["--wait", "60"]);
        let page = machine.page(&world, opened).await;
        world.front.fail_the_next_exchange(Fault::Unavailable);
        let name = format!("widgets {is_killed}");
        let answer = page.press(&world.new_project(Some(WIDGETS), &name)).await;
        page.leave(&answer).await;
        if is_killed {
            page.until_awaited().await;
            run.kill().await.unwrap();
            page.go(&page.new_code().await).await.unwrap_err();
            run = machine.spawn(&world, &["--wait", "60"]);
        }
        page.hold().await;
        let ready = said(&finish(run).await, "ready");
        assert_eq!(ready["project"]["name"], name);
        assert_eq!(machine.opened(), 1);
    }
}

// Kills a page that waits for a promise which the run could not make and does not make again.
#[tokio::test]
async fn a_run_listens_again_when_the_server_is_back() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let run = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    let promises = || world.front.requests("PUT", "/").len();
    let before = promises();
    world.front.break_down("/", Trouble::Dropped);
    page.leave(&answer).await;
    let failed = async {
        while promises() == before {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(60), failed).await.unwrap();
    world.front.mend();
    page.hold().await;
    said(&finish(run).await, "ready");
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Kills a refusal that ends the request, and one after which the page sends its next code to a run
// that has gone.
#[tokio::test]
async fn a_refused_setup_is_chosen_again() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let gone = world.project("Gone").await;
    let run = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    let answer = page.press(&existing(Some(WIDGETS), &gone)).await;
    delete(&world, &gone);
    page.leave(&answer).await;
    assert_fails(&finish(run).await, "setup_refused");
    assert_eq!(page.view().await["setup"]["listener"], Value::Null);

    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    assert_eq!(answer["hold"], true);
    let run = machine.spawn(&world, &["--wait", "60"]);
    page.hold().await;
    said(&finish(run).await, "ready");
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Kills an answer that is not for this request and that the CLI takes, and one that ends the
// request.
#[tokio::test]
async fn an_answer_to_another_request_is_refused() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let run = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    page.until_awaited().await;
    let redirect = string(&machine.waiting(), "redirect_uri");
    let code = "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
    let forged = format!("{redirect}?code={code}&state=another-request");
    let shown = land(&forged.parse().unwrap()).await;
    assert!(shown.contains("is not signed in"), "{shown}");
    let output = finish(run).await;
    assert_fails(&output, "browser_sign_in_failed");
    assert!(all(&output).contains("Run `bencher init` again."));
    assert_eq!(world.front.exchanges(), 0);
    assert_eq!(machine.waiting()["request"], page.uuid);
}

// Kills an answer of another server that the CLI takes, whether or not its own server says that it
// names itself, also in a run that did not ask for the request itself.
#[tokio::test]
async fn an_answer_names_its_server() {
    const OTHER_SERVER: &str = "https://other.example.com";
    for (is_promised, refused) in [
        (true, &[None, Some(OTHER_SERVER)][..]),
        (false, &[Some(OTHER_SERVER)]),
    ] {
        let world = World::new().await;
        if is_promised {
            world.front.name_the_issuer();
        }
        let machine = Machine::new(&ORIGIN);
        let page = Page::of(
            &world,
            &said(&machine.init(&world, &["--wait", "0"]).await, "waiting"),
        );
        page.press(&world.new_project(Some(WIDGETS), NAME)).await;
        let own = Some(&*world.front.url);
        for issuer in refused.iter().copied().chain([own]) {
            let run = machine.spawn(&world, &["--wait", "60"]);
            page.until_awaited().await;
            let mut answer = page.new_code().await;
            let mut url: Url = string(&answer, "url").parse().unwrap();
            if let Some(issuer) = issuer {
                url.query_pairs_mut().append_pair("iss", issuer);
            }
            answer["url"] = json!(url);
            page.go(&answer).await.unwrap();
            let output = finish(run).await;
            if issuer == own {
                said(&output, "ready");
            } else {
                assert_fails(&output, "server_answer_invalid");
                let all = all(&output);
                for named in [&*world.front.url, "`--host`", "run `bencher init` again"] {
                    assert!(
                        all.contains(named),
                        "{is_promised} {issuer:?} {named}: {all}"
                    );
                }
                assert!(!all.contains(OTHER_SERVER), "{is_promised}: {all}");
                assert_eq!(world.front.exchanges(), 0, "{is_promised} {issuer:?}");
            }
        }
    }
}

// Kills a page of Bencher Cloud's that approves the setup of another server.
#[tokio::test]
async fn a_server_that_names_the_console_of_bencher_cloud_opens_nothing() {
    let world = World::new().await;
    world.front.name_the_console("https://bencher.dev");
    let machine = Machine::new(&ORIGIN);
    for args in [&["--wait", "0"][..], &["--no-browser"]] {
        let output = machine.init(&world, args).await;
        assert_fails(&output, "server_answer_invalid");
        let all = all(&output);
        for named in [&*world.front.url, "https://bencher.dev", "`console.url`"] {
            assert!(all.contains(named), "{args:?} {named}: {all}");
        }
    }
    assert_eq!((machine.opened(), world.front.asked()), (0, 0));
    assert!(machine.has_no_request());
}

// Kills a setup that is done and that nobody finds again, since the checkout has no remote.
#[tokio::test]
async fn a_setup_that_cannot_be_read_says_its_name() {
    let world = World::new().await;
    let machine = Machine::new(&[]);
    world.front.break_down("/v0/projects", Trouble::Unavailable);
    let choice = world.new_project(None, NAME);
    let output = machine.set_up(&world, &[], &choice).await;
    assert_eq!(output.status.code(), Some(1), "{}", all(&output));
    assert_eq!(stdout(&output), "");
    let shown = all(&output);
    assert!(shown.contains("Send attempt #1/1"), "{shown}");
    let command = shown
        .split('`')
        .find(|word| word.starts_with("bencher init") && word.contains("--project"));
    world.front.mend();
    let output = machine.follow(&world, command.unwrap(), "0").await;
    assert_eq!(said(&output, "ready")["project"]["slug"], NAME);
    // The same command finds it too
    let output = machine.init(&world, &["--wait", "0"]).await;
    assert_eq!(said(&output, "ready")["project"]["slug"], NAME);
    assert!(machine.has_no_request());
    assert_eq!(world.projects().await, [NAME]);
}

// Kills a second project for a checkout that only its request finds, when its run is stopped after
// the sign-in is stored.
#[tokio::test]
async fn a_killed_run_makes_no_second_project() {
    let world = World::new().await;
    let machine = Machine::new(&[]);
    let mut run = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    let answer = page.press(&world.new_project(None, NAME)).await;
    world.front.break_down("/v0/projects", Trouble::Hangs);
    page.leave(&answer).await;
    let asks = async {
        while world.front.requests("GET", "/v0/projects").is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(60), asks).await.unwrap();
    run.kill().await.unwrap();
    assert!(machine.is_signed_in(&world));
    world.front.mend();
    let ready = said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert_eq!(ready["project"]["slug"], NAME);
    assert!(machine.has_no_request());
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
    assert_eq!(world.projects().await, [NAME]);
}

// Kills a setup that is done, that nobody read, and that nobody finds again, since the checkout has
// no remote, and a run that says all is well when its output went nowhere.
#[tokio::test]
async fn a_setup_that_cannot_be_printed_is_printed_by_the_next_run() {
    let world = World::new().await;
    let machine = Machine::new(&[]);
    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    let page = Page::of(&world, &approve);
    let code = code_of(&page.press(&world.new_project(None, NAME)).await);
    let full = async |args: &[&str]| {
        let mut command = machine.command(&world, args);
        // Every write to it fails, as on a full disk
        command.stdout(fs::File::options().write(true).open("/dev/full").unwrap());
        let output = finish(spawn(command)).await;
        assert_fails(&output, "cli_internal_error");
        assert_eq!(machine.waiting()["request"], page.uuid);
    };
    full(&["--code", &code]).await;
    assert!(machine.is_signed_in(&world));
    full(&["--wait", "0"]).await;

    let ready = said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert_eq!(ready["project"]["slug"], NAME);
    assert!(machine.has_no_request());
    assert_eq!((world.front.asked(), world.front.exchanges()), (1, 1));
    assert_eq!(world.projects().await, [NAME]);
}

// Kills a setup that is there and that takes a request with it which is still open.
#[tokio::test]
async fn a_setup_that_is_there_leaves_an_open_request() {
    let world = World::new().await;
    let [machine, other] = [Machine::new(&ORIGIN), Machine::new(&ORIGIN)];
    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    let page = Page::of(&world, &approve);
    let choice = world.new_project(Some(WIDGETS), NAME);
    said(&other.set_up(&world, &[], &choice).await, "ready");
    let sign_in = other.cli.stored_at(&world.front.url);
    machine.cli.store_at(&world.front.url, sign_in);
    said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert_eq!(machine.waiting()["request"], page.uuid);

    page.deny().await;
    said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert!(machine.has_no_request());
}

// Kills a run that waits as long as a request can take for each of several requests that a server
// in trouble says nothing about.
#[tokio::test]
async fn a_code_does_not_wait_for_what_the_server_says_of_other_requests() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    said(&machine.init(&world, &["--no-browser"]).await, "approve");
    machine.enter(&[("origin", OTHER)]);
    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    let page = Page::of(&world, &approve);
    let code = code_of(&page.press(&world.new_project(Some(OTHER), "other")).await);
    world
        .front
        .break_down("/v0/oauth/authorizations", Trouble::Hangs);
    let started = Instant::now();
    let args = ["--code", code.as_str(), "--timeout", "60"];
    let ready = said(&machine.init(&world, &args).await, "ready");
    let took = started.elapsed();
    assert_eq!(ready["project"]["slug"], "other");
    assert!(took < Duration::from_secs(30), "{took:?}");
}

// Kills a code that is sent twice, which revokes the sign-in that it made.
#[tokio::test]
async fn one_code_makes_one_exchange() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    let answer = Page::of(&world, &approve)
        .press(&world.new_project(Some(WIDGETS), NAME))
        .await;
    let code = code_of(&answer);
    world
        .front
        .fail_the_next_exchange(Fault::Late(Duration::from_secs(2)));
    let runs = [(); 2].map(|()| machine.spawn(&world, &["--code", &code]));
    for run in runs {
        said(&finish(run).await, "ready");
    }
    assert_eq!(world.front.exchanges(), 1);
    assert!(world.takes(&machine).await, "the grant is revoked");
    assert_eq!(world.projects().await, [NAME]);
}

// Kills an approval that is lost with the answer: the next request names the project that the first
// one made, also for a checkout that no repository finds.
#[tokio::test]
async fn a_lost_answer_makes_no_second_project() {
    for remotes in [&ORIGIN[..], &[]] {
        let world = World::new().await;
        let machine = Machine::new(remotes);
        let repository = remotes.first().map(|(_, url)| *url);
        let run = machine.spawn(&world, &["--wait", "60"]);
        let page = machine.page(&world, 0).await;
        world.front.fail_the_next_exchange(Fault::Lost);
        let answer = page.press(&world.new_project(repository, NAME)).await;
        page.leave(&answer).await;

        let next = machine.page(&world, 1).await;
        assert_eq!(page.state().await, "redeemed");
        let project = page.view().await["setup"]["project"].clone();
        assert_eq!(world.front.proposal()["project"], project);
        let selected = next.selected().await;
        assert_eq!(selected["project"], project);
        next.leave(&next.press(&selected).await).await;
        let ready = said(&finish(run).await, "ready");
        assert_eq!(ready["project"]["uuid"], project);
        assert_eq!(world.projects().await, [NAME]);

        let command = string(&ready, "command");
        assert_eq!(command.contains("--project"), repository.is_none());
        said(&machine.follow(&world, &command, "0").await, "ready");
        assert_eq!(machine.opened(), 2);
    }
}

// Kills a project that is forgotten when the run whose answer was lost is stopped, and one that
// `--code` forgets.
#[tokio::test]
async fn a_later_run_knows_the_project_of_a_lost_answer() {
    for is_code in [false, true] {
        let world = World::new().await;
        let machine = Machine::new(&[]);
        let args = if is_code {
            &["--no-browser"][..]
        } else {
            &["--wait", "60"]
        };
        let mut run = machine.spawn(&world, args);
        let next = if is_code {
            let page = Page::of(&world, &said(&finish(run).await, "approve"));
            let answer = page.press(&world.new_project(None, NAME)).await;
            world.front.fail_the_next_exchange(Fault::Lost);
            run = machine.spawn(&world, &["--code", &code_of(&answer)]);
            machine.page(&world, 0).await
        } else {
            let page = machine.page(&world, 0).await;
            world.front.fail_the_next_exchange(Fault::Lost);
            let answer = page.press(&world.new_project(None, NAME)).await;
            page.leave(&answer).await;
            page.until(|setup| setup["state"] == "redeemed").await;
            run.kill().await.unwrap();
            assert_eq!(world.front.asked(), 1);
            run = machine.spawn(&world, &["--wait", "60"]);
            machine.page(&world, 1).await
        };
        let selected = next.selected().await;
        next.leave(&next.press(&selected).await).await;
        said(&finish(run).await, "ready");
        assert_eq!(world.projects().await, [NAME]);
        assert_eq!(world.front.asked(), 2);
        assert!(machine.has_no_request());
    }
}

// Kills a setup that another directory finishes and that forgets the project which its command
// named.
#[tokio::test]
async fn another_directory_keeps_the_project_of_the_request() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    let args = ["--no-browser", "--project", "parser"];
    let approve = said(&machine.init(&world, &args).await, "approve");
    let answer = Page::of(&world, &approve)
        .press(&world.new_project(Some(WIDGETS), "parser"))
        .await;
    let _widgets = machine.enter(&[("origin", OTHER)]);
    world.front.fail_the_next_exchange(Fault::Lost);
    let mut command = machine.command(&world, &["--code", &code_of(&answer)]);
    command.env("BROWSER", "");
    let next = said(&finish(spawn(command)).await, "approve");
    assert_eq!(next["repository"], WIDGETS);
    let command = string(&next["next"], "command");
    assert!(command.contains("--project parser"), "{command}");
    assert_eq!(machine.waiting()["project"], "parser");
}

// Kills a run that waits for a request that the server has redeemed since.
#[tokio::test]
async fn a_late_redemption_ends_the_wait() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let run = machine.spawn(&world, &["--wait", "60", "--timeout", "1"]);
    let page = machine.page(&world, 0).await;
    world
        .front
        .fail_the_next_exchange(Fault::Late(Duration::from_secs(3)));
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    page.leave(&answer).await;
    let next = machine.page(&world, 1).await;
    assert_eq!(page.state().await, "redeemed");
    let selected = next.selected().await;
    next.leave(&next.press(&selected).await).await;
    said(&finish(run).await, "ready");
    assert_eq!(world.projects().await, [NAME]);
}

// Kills a run that waits after a Deny or after the end of its request, and one that goes on with a
// request that is closed. The Deny reaches the CLI through the browser or through the server.
#[tokio::test]
async fn a_closed_request_ends_the_run() {
    let world = World::new().await;
    for (case, code) in [
        ("browser", "sign_in_denied"),
        ("server", "sign_in_denied"),
        ("end", "setup_request_ended"),
    ] {
        let machine = Machine::new(&ORIGIN);
        let run = machine.spawn(&world, &["--wait", "60"]);
        let page = machine.page(&world, 0).await;
        if case == "end" {
            world.advance(30 * MINUTE + 1);
        } else {
            let answer = page.deny().await;
            if case == "browser" {
                let shown = land(&string(&answer, "url").parse().unwrap()).await;
                assert!(shown.contains("is not signed in"), "{shown}");
            }
        }
        assert_fails(&finish(run).await, code);
        assert!(machine.has_no_request(), "{case}");
        said(&machine.init(&world, &["--no-browser"]).await, "approve");
        assert_ne!(machine.waiting()["request"], page.uuid, "{case}");
    }

    // The same between 2 commands
    for (case, code) in [("deny", "sign_in_denied"), ("end", "setup_request_ended")] {
        let machine = Machine::new(&ORIGIN);
        let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
        let page = Page::of(&world, &approve);
        let sent = if case == "deny" {
            page.deny().await;
            "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh".to_owned()
        } else {
            let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
            world.advance(30 * MINUTE + 1);
            code_of(&answer)
        };
        assert_fails(&machine.init(&world, &["--code", &sent]).await, code);
        assert!(machine.has_no_request(), "{case}");
    }

    // Beside another one that is closed too, so the code is for none that waits
    let mut machine = Machine::new(&[("origin", OTHER)]);
    for remotes in [[("origin", OTHER)], ORIGIN] {
        machine.enter(&remotes);
        let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
        Page::of(&world, &approve).deny().await;
    }
    let code = "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
    let output = machine.init(&world, &["--code", code]).await;
    assert_fails(&output, "sign_in_denied");

    let machine = Machine::new(&ORIGIN);
    let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    Page::of(&world, &approve).deny().await;
    let output = machine.init(&world, &["--no-browser"]).await;
    assert_fails(&output, "sign_in_denied");
    let next = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    assert_ne!(next["approve_url"], approve["approve_url"]);

    // One that the server does not have any more
    Page::of(&world, &next).drop_request();
    let last = said(&machine.init(&world, &["--no-browser"]).await, "approve");
    assert_ne!(last["approve_url"], next["approve_url"]);
    assert_eq!(machine.waiting()["approve_url"], last["approve_url"]);
}

// Kills a run that has to end before it can read a setup which another one has finished, and that
// then says the setup still waits for its code.
#[tokio::test]
async fn a_run_that_ends_too_early_says_redeemed() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let patient = ["--timeout", "60"];
    let waiting = machine.spawn(&world, &[&patient[..], &["--wait", "20"]].concat());
    let page = machine.page(&world, 0).await;
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    world.front.break_down("/v0/projects", Trouble::Hangs);
    let code = code_of(&answer);
    let args = [&patient[..], &["--code", &code]].concat();
    let other = machine.spawn(&world, &args);
    let waiting = said(&finish(waiting).await, "waiting");
    assert_eq!(waiting["request"], "redeemed");
    world.front.mend();
    said(&finish(other).await, "ready");
}

// Kills a run that starts a new request while another one on the machine stores the sign-in, and
// one that hears nothing of it.
#[tokio::test]
async fn a_run_ends_when_another_one_finishes_the_setup() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let waiting = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 0).await;
    page.until_awaited().await;
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    let other = machine.init(&world, &["--code", &code_of(&answer)]).await;
    let ready = said(&other, "ready");
    assert_eq!(said(&finish(waiting).await, "ready"), ready);
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

/// Whose sign-in the machine has before a setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
    Nobody,
    /// Of a person who cannot read the project.
    Another,
    /// It ends while the run waits.
    Ended,
}

// Kills a run that starts a new request, since it hears that the code was taken before the run that
// sent it has stored the sign-in, also in place of one from before.
#[tokio::test]
async fn a_run_gives_another_one_the_time_to_store_the_sign_in() {
    for before in [Before::Nobody, Before::Another, Before::Ended] {
        let world = World::new().await;
        let grace = world.server.signup("Grace", "grace@example.com").await;
        let grace_org = world.server.create_org(&grace, "Grace Org").await;
        let mut machine = Machine::new(&[("origin", OTHER)]);
        if before != Before::Nobody {
            let run = machine.spawn(&world, &["--wait", "60"]);
            let page = machine.page(&world, 0).await;
            let mut choice = world.new_project(Some(OTHER), "other");
            let page = if before == Before::Another {
                choice["organization"] = json!(grace_org.uuid);
                page.by(&grace)
            } else {
                page
            };
            page.leave(&page.press(&choice).await).await;
            said(&finish(run).await, "ready");
        }
        machine.enter(&ORIGIN);
        let opened = machine.opened();
        let waiting = machine.spawn(&world, &["--wait", "60"]);
        let page = machine.page(&world, opened).await;
        if before == Before::Ended {
            let sign_in = machine.cli.stored_at(&world.front.url);
            let token = string(&sign_in, "refresh_token");
            let revoke = world.server.api_url("/oauth/revoke");
            let revoke = world.server.client.post(revoke);
            let form = [("token", token.as_str()), ("client_id", "bencher_cli")];
            let revoked = revoke.form(&form).send().await.unwrap();
            assert!(revoked.status().is_success());
        }
        let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
        world.front.break_down("/v0/users", Trouble::Hangs);
        let other = machine.spawn(&world, &["--code", &code_of(&answer)]);
        page.until(|setup| setup["state"] == "redeemed").await;
        let asked = || {
            let asked = world.front.requests("GET", "/v0/oauth/authorizations");
            asked.len()
        };
        let looked = asked();
        while asked() == looked {
            sleep(Duration::from_millis(100)).await;
        }
        world.front.mend();
        let ready = said(&finish(other).await, "ready");
        assert_eq!(said(&finish(waiting).await, "ready"), ready, "{before:?}");
        assert_eq!(ready["user"], world.ada.slug.to_string());
        assert_eq!(machine.opened(), opened + 1, "{before:?}");
        assert_eq!(world.front.asked(), opened + 1, "{before:?}");
    }
}

// A run that waits has begun to read the setup with the sign-in from before, when another run puts the
// one of the setup in its place. Kills a run that ends there.
#[tokio::test]
async fn a_run_looks_again_when_another_person_signed_in() {
    let world = World::new().await;
    let grace = world.server.signup("Grace", "grace@example.com").await;
    let mut machine = Machine::new(&[("origin", OTHER)]);
    set_up_as(&world, &machine, &grace).await;
    machine.enter(&ORIGIN);
    let waiting = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 1).await;
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    world.front.break_down("/v0/users", Trouble::Hangs);
    let other = machine.spawn(&world, &["--code", &code_of(&answer)]);
    page.until(|setup| setup["state"] == "redeemed").await;
    signal(&other, "STOP");
    // One run asks for the setup as Grace, and the other one once it has ended her sign-in
    let asked = || world.front.requests("GET", "/v0/projects").len();
    let before = asked();
    world.front.break_down("/setup", Trouble::Hangs);
    let asks = async |run: usize| {
        while asked() < before + run {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(WAIT, asks(1)).await.unwrap();
    signal(&other, "CONT");
    timeout(WAIT, asks(2)).await.unwrap();
    world.front.mend();
    for run in [other, waiting] {
        let ready = said(&finish(run).await, "ready");
        assert_eq!(ready["user"], world.ada.slug.to_string());
    }
    assert_eq!((machine.opened(), world.front.asked()), (2, 2));
}

// A run reads its setup with the sign-in that it got for it, also when somebody else signs in right
// after.
#[tokio::test]
async fn a_run_reads_its_setup_as_the_person_who_approved() {
    let world = World::new().await;
    let grace = world.server.signup("Grace", "grace@example.com").await;
    let of_grace = {
        let machine = Machine::new(&[("origin", OTHER)]);
        set_up_as(&world, &machine, &grace).await;
        machine.cli.stored_at(&world.front.url)
    };
    let mut machine = Machine::new(&[("origin", OTHER)]);
    let choice = world.new_project(Some(OTHER), "another");
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    machine.enter(&ORIGIN);
    let run = machine.spawn(&world, &["--wait", "60"]);
    let page = machine.page(&world, 1).await;
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    // The run ends the sign-in from before once it has stored the new one
    world.front.break_down("/oauth/revoke", Trouble::Hangs);
    page.leave(&answer).await;
    let ends = async {
        while world.front.requests("POST", "/oauth/revoke").is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(WAIT, ends).await.unwrap();
    machine.cli.store_at(&world.front.url, of_grace.clone());
    world.front.mend();
    let ready = said(&finish(run).await, "ready");
    assert_eq!(ready["user"], world.ada.slug.to_string());
    assert_eq!(machine.cli.stored_at(&world.front.url), of_grace);
}

// Kills 2 runs that each start a request, and one that asks for a code since the other one has not
// said yet that it listens.
#[tokio::test]
async fn two_runs_share_a_request() {
    let world = World::new().await;
    world.front.hear_late(Duration::from_millis(1500));
    let machine = Machine::new(&ORIGIN);
    // Neither has an answer until both have seen that there is no request
    world.front.break_down("/oauth/authorize", Trouble::Hangs);
    let runs = [(); 2].map(|()| machine.spawn(&world, &["--wait", "60"]));
    let both = async {
        while !runs.iter().all(waits_to_start) {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(60), both).await.unwrap();
    world.front.mend();
    let page = machine.page(&world, 0).await;
    page.until_awaited().await;
    let answer = page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    page.leave(&answer).await;
    for run in runs {
        said(&finish(run).await, "ready");
    }
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
    assert_eq!(world.projects().await, [NAME]);
}

// Kills a run in a terminal that says no more that it listens once its request had a new end, so
// that a payment comes back to nobody.
#[tokio::test]
async fn a_terminal_waits_for_a_payment_past_the_first_end() {
    let stub = StripeStub::new(StubObjects::default()).await;
    let world = World::with(TestServerOptions {
        cloud_routes: true,
        cloud: Some(stripe_cloud(&stub)),
        ..TestServerOptions::default()
    })
    .await;
    let machine = Machine::new(&ORIGIN);
    let mut command = Command::new("script");
    machine.env(&world, &mut command);
    command.args(["-qec", &format!("{BIN} init --attempts 1"), "/dev/null"]);
    let run = spawn(command);
    let page = machine.page(&world, 0).await;
    page.until_awaited().await;
    assert_eq!(
        page.view().await["setup"]["listener"]["until"],
        world.time(30 * MINUTE)
    );

    world.advance(29 * MINUTE);
    let mut choice = world.new_project(Some(WIDGETS), NAME);
    choice["visibility"] = json!("private");
    choice["pro"] = json!(true);
    let checkout = string(&page.press(&choice).await, "url");
    let session = checkout.rsplit('/').next().unwrap();
    // The CLI sees the new end while its first promise holds
    let end = page.view().await["expiration"].clone();
    assert_eq!(end, world.time(60 * MINUTE));
    page.until(|setup| setup["listener"]["until"] == end).await;
    world.advance(20 * MINUTE);
    stub.pay(session);
    let path = format!("/v0/organizations/{}/plan", world.org.uuid);
    let paid = world.as_ada(Method::POST, &path);
    let paid = paid.json(&json!({ "checkout": session })).send().await;
    assert!(paid.unwrap().status().is_success());
    page.leave(&page.new_code().await).await;

    let output = finish(run).await;
    assert!(output.status.success(), "{}", all(&output));
    assert!(stdout(&output).contains("\"state\": \"ready\""));
    assert!(stdout(&output).contains("\"visibility\": \"private\""));
    assert!(stdout(&output).contains("\"level\": \"pro\""));
}

// Kills a request that is dropped by the clock of the file, when a press has moved its end.
#[tokio::test]
async fn a_press_moves_the_end_while_no_run_looks() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
    let page = machine.page(&world, 0).await;
    world.advance(20 * MINUTE);
    page.press(&world.new_project(Some(WIDGETS), NAME)).await;
    let end = world.time(30 * MINUTE);
    world.advance(20 * MINUTE);
    let waiting = said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
    assert_eq!(waiting["expires_at"], end);
    assert_eq!(waiting["request"], "approved");
    assert_eq!(machine.waiting()["expires_at"], NOW + 50 * MINUTE);
    let run = machine.spawn(&world, &["--wait", "60"]);
    page.hold().await;
    said(&finish(run).await, "ready");
}

/// How another repository holds a project.
#[derive(Debug, Clone, Copy)]
enum Hold {
    Link,
    Access,
    /// It held the project, and a person has removed its access.
    Removed,
}

// Kills a command that opens a page again and again for a project that another repository holds.
#[tokio::test]
async fn the_printed_command_opens_no_second_page() {
    let private = "https://github.com/acme/secret";
    for repository in [ELSEWHERE, private] {
        for hold in [Hold::Link, Hold::Access, Hold::Removed] {
            let case = format!("{repository} {hold:?}");
            let world = World::new().await;
            let project = world.project("Widgets").await;
            hold_by_other(&world, &project, hold).await;
            // An access that ended before the approval says nothing of the project
            world.advance(MINUTE);
            let machine = Machine::new(&[("origin", repository)]);
            let choice = existing(Some(repository), &project);
            let ready = said(&machine.set_up(&world, &[], &choice).await, "ready");
            let command = string(&ready, "command");
            let is_held = !matches!(hold, Hold::Removed);
            assert_eq!(command.ends_with("--project widgets"), is_held, "{case}");
            let again = machine.follow(&world, &command, "0").await;
            assert_eq!(said(&again, "ready"), ready, "{case}");
            assert_eq!(machine.opened(), 1, "{case}");
        }
    }
}

// Kills a page that never opens for a repository that waits for its project, one that opens twice,
// and one that opens where an approval changes nothing.
#[tokio::test]
async fn a_repository_waits_for_a_project_after_one_approval() {
    let world = World::new().await;
    let project = world.project("Widgets").await;
    let mut machine = Machine::new(&ORIGIN);
    let choice = existing(Some(WIDGETS), &project);
    said(&machine.set_up(&world, &[], &choice).await, "ready");

    machine.enter(&[("origin", OTHER)]);
    let args = ["--project", "widgets"];
    let choice = existing(Some(OTHER), &project);
    let first = said(&machine.set_up(&world, &args, &choice).await, "ready");
    assert_eq!(first["ci"]["access"], "none");
    assert_eq!(first["ci"]["reason"], "other_repository");
    assert_eq!(first["ci"]["repository"], "acme/widgets");
    assert_eq!(first["repository"]["url"], OTHER);
    assert_eq!(first["projects"], json!(["widgets"]), "its own is missing");
    assert_eq!(steps(&first)[..2], ["approved", "ci_access"]);
    let step = &first["steps"][1];
    assert_eq!(step["who"], "person");
    assert_eq!(
        step["url"],
        format!("{CONSOLE_URL}/console/projects/widgets/connections")
    );
    let again = machine.init(&world, &args).await;
    assert_eq!(said(&again, "ready"), first);
    assert_eq!(machine.opened(), 2);

    // Any git remote can lead to the repository that waits
    machine.enter(&[("upstream", ELSEWHERE), ("origin", OTHER)]);
    let ready = said(&machine.init(&world, &args).await, "ready");
    assert_eq!(ready["repository"]["url"], OTHER);
    assert_eq!(ready["ci"]["reason"], "other_repository");
    machine.enter(&[("origin", OTHER)]);

    let grant = json!({ "repository": "acme/other", "replace": true });
    let path = format!("/v0/projects/{}/ci", project.slug);
    let granted = world.as_ada(Method::PUT, &path).json(&grant).send().await;
    assert!(granted.unwrap().status().is_success());
    let ready = said(&machine.init(&world, &args).await, "ready");
    assert_eq!(ready["ci"]["access"], "granted");

    machine.enter(&[("origin", ELSEWHERE)]);
    let ready = said(&machine.init(&world, &args).await, "ready");
    assert_eq!(ready["ci"]["access"], "key");
    assert_eq!(steps(&ready)[..2], ["approved", "key"]);
    assert_eq!(machine.opened(), 2);
}

// Kills a project from before that never gets a setup, and one whose setup names no repository.
#[tokio::test]
async fn a_project_that_an_approval_can_change_opens_the_page() {
    let world = World::new().await;
    let project = world.project("Widgets").await;
    let mut machine = Machine::new(&[]);
    let args = ["--project", "widgets"];
    let choice = existing(None, &project);
    let ready = said(&machine.set_up(&world, &args, &choice).await, "ready");
    assert_eq!(ready["repository"], Value::Null);
    said(&machine.init(&world, &args).await, "ready");
    assert_eq!(machine.opened(), 1);

    machine.enter(&ORIGIN);
    let choice = existing(Some(WIDGETS), &project);
    let ready = said(&machine.set_up(&world, &args, &choice).await, "ready");
    assert_eq!(ready["ci"]["access"], "granted");
    assert!(!string(&ready, "command").contains("--project"));
    said(&machine.init(&world, &args).await, "ready");
    assert_eq!(machine.opened(), 2);
}

// Kills an error in place of the page, for a project that has no setup, that the person cannot manage,
// or that does not exist.
#[tokio::test]
async fn a_project_with_no_setup_opens_the_page() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let choice = world.new_project(Some(WIDGETS), NAME);
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    let plain = world.project("Plain").await;
    let secret = private_project_of_grace(&world).await;
    let hers = world.server.signup("Joan", "joan@example.com").await;
    let org = world.server.create_org(&hers, "Joan Org").await;
    let shown = world.server.create_project(&hers, &org, "Shown").await;
    let projects = [
        plain.slug.as_ref(),
        secret.slug.as_ref(),
        shown.slug.as_ref(),
        "no-such-project",
    ];
    for (before, project) in (1..).zip(projects) {
        let project: &str = project;
        let output = machine
            .init(&world, &["--project", project, "--wait", "0"])
            .await;
        said(&output, "waiting");
        assert_eq!(world.front.proposal()["project"], project);
        machine.page(&world, before).await;
    }
}

// Kills a setup that only the first git remote can find.
#[tokio::test]
async fn any_remote_finds_the_project() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    let choice = world.new_project(Some(WIDGETS), NAME);
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    machine.enter(&[("upstream", OTHER), ("origin", WIDGETS)]);
    let ready = said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert_eq!(ready["repository"]["url"], WIDGETS);
    assert_eq!(ready["repository"]["remotes"], json!(["origin"]));
    assert!(!string(&ready, "command").contains("--project"));
    assert_eq!(machine.opened(), 1);

    let args = ["--project", "parser"];
    let choice = world.new_project(Some(WIDGETS), "parser");
    said(&machine.set_up(&world, &args, &choice).await, "ready");
    let choose = machine.init(&world, &["--wait", "0"]).await;
    let choose = said(&choose, "choose_project");
    assert_eq!(
        choose["repository"], WIDGETS,
        "it is the one with the setups"
    );
}

// Kills an output that mixes a fork with its parent: a start point of the other one, which compares
// nothing, and a command that reads the other one's project.
#[tokio::test]
async fn a_fork_and_its_parent_keep_apart() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    machine.gh_knows(&[
        (WIDGETS_ID, "acme/widgets", "main"),
        (OTHER_ID, "acme/other", "trunk"),
    ]);
    let choice = world.new_project(Some(WIDGETS), "fork-project");
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    machine.enter(&[("origin", OTHER)]);
    let choice = world.new_project(Some(OTHER), "upstream-project");
    said(&machine.set_up(&world, &[], &choice).await, "ready");

    machine.enter(&[("upstream", OTHER), ("origin", WIDGETS)]);
    for (args, project, repository, branch, is_named) in [
        (
            &["--project", "fork-project", "--wait", "0"][..],
            "fork-project",
            WIDGETS,
            "main",
            true,
        ),
        (&["--wait", "0"], "upstream-project", OTHER, "trunk", false),
    ] {
        let ready = said(&machine.init(&world, args).await, "ready");
        assert_eq!(ready["project"]["slug"], project);
        assert_eq!(ready["repository"]["url"], repository);
        assert_eq!(ready["repository"]["default_branch"], branch);
        assert_eq!(
            ready["thresholds"]["pull_request"]["always"],
            json!(["--start-point", branch, "--start-point-reset"])
        );
        let command = string(&ready, "command");
        assert_eq!(command.contains("--project"), is_named, "{command}");
        let again = machine.follow(&world, &command, "0").await;
        assert_eq!(said(&again, "ready"), ready);
    }
    assert_eq!(machine.opened(), 2);
}

// Kills a setup that begins on a server that drops it, and a page that is not the console's.
#[tokio::test]
async fn a_server_that_cannot_set_up_opens_nothing() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    world
        .front
        .send_the_browser_to("http://127.0.0.1:9/auth/authorize?request=1");
    for args in [&["--wait", "0"][..], &["--no-browser"]] {
        let output = machine.init(&world, args).await;
        assert_fails(&output, "server_answer_invalid");
        assert!(!all(&output).contains("127.0.0.1:9"), "{}", all(&output));
    }
    let asked = world.front.asked();
    world.front.grow_old();
    let output = machine.init(&world, &["--wait", "0"]).await;
    assert_fails(&output, "setup_needs_newer_server");
    assert_eq!(world.front.asked(), asked);
    assert_eq!(machine.opened(), 0);
    assert!(machine.has_no_request());
}

// Kills a page that a person cannot approve, because the server takes a setup before its console
// has the page for one.
#[tokio::test]
async fn a_server_before_the_release_opens_nothing() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    world.front.have_version("0.6.24");
    for args in [&["--wait", "0"][..], &["--no-browser"]] {
        let output = machine.init(&world, args).await;
        assert_fails(&output, "setup_needs_newer_server");
        assert!(all(&output).contains("Upgrade it"), "{}", all(&output));
    }
    assert_eq!((machine.opened(), world.front.asked()), (0, 0));
    assert!(machine.has_no_request());

    world.front.have_version("0.6.25");
    let choice = world.new_project(Some(WIDGETS), NAME);
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    // What is there needs no page
    world.front.have_version("0.6.24");
    said(&machine.init(&world, &["--wait", "0"]).await, "ready");
}

// Kills an error that says nothing of the server's age to a person who has signed in to it.
#[tokio::test]
async fn an_older_server_says_so_to_a_person_who_is_signed_in() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    let choice = world.new_project(Some(WIDGETS), NAME);
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    world.front.grow_old();
    for repository in [WIDGETS, OTHER] {
        machine.enter(&[("origin", repository)]);
        for args in [
            &["--wait", "0"][..],
            &["--no-browser"],
            &["--project", NAME, "--wait", "0"],
        ] {
            let output = machine.init(&world, args).await;
            assert_fails(&output, "setup_needs_newer_server");
        }
        let code = "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
        let output = machine.init(&world, &["--code", code]).await;
        assert_fails(&output, "setup_request_missing");
    }
    assert_eq!((machine.opened(), world.front.asked()), (1, 1));
}

// Kills an output that tells a private project from a missing one, and one that says nothing of
// the invite.
#[tokio::test]
async fn a_workflow_project_with_no_access_needs_an_invite() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    let secret = private_project_of_grace(&world).await;
    let mine = world.project("Mine").await;
    let mut answers = Vec::new();
    for (project, is_signed_in) in [
        (secret.slug.to_string(), false),
        (secret.slug.to_string(), true),
        ("no-such-project".to_owned(), true),
        (mine.slug.to_string(), true),
    ] {
        if is_signed_in && !machine.is_signed_in(&world) {
            machine.enter(&[("origin", OTHER)]);
            let choice = world.new_project(Some(OTHER), "other");
            said(&machine.set_up(&world, &[], &choice).await, "ready");
        }
        machine.enter(&ORIGIN);
        name_in_a_workflow(&machine, &project);
        let opened = machine.opened();
        let wait = said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
        machine.page(&world, opened).await;
        let approve = said(&machine.init(&world, &["--no-browser"]).await, "approve");
        assert_eq!(wait["workflow_projects"], approve["workflow_projects"]);
        for said in [&wait, &approve] {
            let action = string(&said["next"], "action");
            let is_mine = project == mine.slug.to_string();
            assert_eq!(action.contains(&project), !is_mine, "{action}");
            assert_eq!(action.contains("invite"), !is_mine, "{action}");
            assert_eq!(action.contains("No access"), !is_signed_in, "{action}");
        }
        assert_eq!(approve["workflow_projects"][0]["project"], project);
        let access = string(&approve["workflow_projects"][0], "access");
        let action = string(&approve["next"], "action").replace(&project, "PROJECT");
        answers.push((access, action));
        // The next case starts a request of its own
        machine.forget();
    }
    assert_eq!(answers[0].0, "unknown");
    assert_eq!(answers[1].0, "none");
    assert_eq!(answers[1], answers[2], "a missing project reads the same");
    assert_eq!(answers[3].0, "manage");
}

// Kills a page for a repository with a new name, and a setup that a new repository with an old name
// takes over.
#[tokio::test]
async fn a_repository_is_known_by_its_id() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    machine.gh_says(WIDGETS_ID, "acme/widgets");
    let choice = world.new_project(Some(WIDGETS), NAME);
    let ready = said(&machine.set_up(&world, &[], &choice).await, "ready");
    assert_eq!(ready["repository"]["default_branch"], "trunk");
    assert_eq!(ready["repository"]["push"], true);
    assert_eq!(
        ready["thresholds"]["pull_request"]["always"],
        json!(["--start-point", "trunk", "--start-point-reset"])
    );

    machine.enter(&[("origin", "https://github.com/acme/gadgets")]);
    machine.gh_says(WIDGETS_ID, "acme/gadgets");
    let renamed = said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert_eq!(renamed["project"], ready["project"]);
    assert_eq!(machine.opened(), 1);

    machine.enter(&ORIGIN);
    machine.gh_says(OTHER_ID + 1, "acme/widgets");
    said(&machine.init(&world, &["--wait", "0"]).await, "waiting");
}

// Kills a sign-in that a setup leaves behind on the server, and one with server admin that stays
// without a word.
#[tokio::test]
async fn the_sign_in_of_a_setup_takes_the_place_of_another() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    let choice = world.new_project(Some(WIDGETS), NAME);
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    let host = &world.front.url;
    let first = machine.cli.stored_at(host);
    let mut admin = first.clone();
    admin["scope"] = json!("user admin");
    machine.cli.store_at(host, admin);

    let mut machine = machine;
    machine.enter(&[("origin", OTHER)]);
    let choice = world.new_project(Some(OTHER), "other");
    let output = machine.set_up(&world, &[], &choice).await;
    said(&output, "ready");
    assert_eq!(warnings(&output), 1, "{}", all(&output));
    assert!(all(&output).contains("server admin"), "{}", all(&output));
    let second = machine.cli.stored_at(host);
    assert_eq!(second["scope"], "user");
    assert!(world.takes(&machine).await);
    machine.cli.store_at(host, first);
    assert!(!world.takes(&machine).await, "the first sign-in is live");
    // A sign-in that has ended counts as none
    let waiting = machine.init(&world, &["--wait", "0"]).await;
    assert_eq!(waiting.status.code(), EXIT_WAITS, "{}", all(&waiting));
}

// Every other command sends the key or the token of the environment in place of the sign-in. Kills a
// setup that is ready and has commands that all fail, one that names nothing to do about it, and an
// output that holds the key.
#[tokio::test]
async fn the_credential_of_the_environment_has_to_send_runs() {
    let world = World::new().await;
    let project = world.project(NAME).await;
    let other = world.project("other").await;
    let grace = world.server.signup("Grace", "grace@example.com").await;
    let own_key = world.server.create_project_key(&world.ada, &project, "CI");
    let own_key = own_key.await.key.as_ref().to_owned();
    let other_key = world.server.create_project_key(&world.ada, &other, "CI");
    let other_key = other_key.await.key.as_ref().to_owned();
    let ada_key = world.server.create_user_key(&world.ada, "laptop").await;
    let grace_key = world.server.create_user_key(&grace, "laptop").await;
    let ada_token = seed_token(&world.server, &world.ada, "laptop").token;
    let grace_token = seed_token(&world.server, &grace, "laptop").token;
    let machine = Machine::new(&ORIGIN);
    let choice = existing(Some(WIDGETS), &project);
    let ready = said(&machine.set_up(&world, &[], &choice).await, "ready");
    let command = string(&ready, "command");

    for (variable, value, kind) in [
        (KEY, own_key.as_str(), "project_key"),
        (KEY, ada_key.as_ref(), "user_key"),
        (TOKEN, ada_token.as_ref(), "token"),
    ] {
        let output = init_with(&world, &machine, &[(variable, value)]).await;
        let mut same = ready.clone();
        same["credential"] = json!({ "kind": kind, "variable": variable });
        assert_eq!(said(&output, "ready"), same);
        assert!(!all(&output).contains(value));
    }
    for (variable, what, value) in [
        // The project is public, so anyone can read it
        (KEY, "key", other_key.as_str()),
        (KEY, "key", grace_key.as_ref()),
        (TOKEN, "token", grace_token.as_ref()),
        (KEY, "key", UNKNOWN_KEY),
        (TOKEN, "token", UNKNOWN_TOKEN),
        // Every other command refuses these before it asks a server
        (KEY, "key", ada_token.as_ref()),
        (TOKEN, "token", ada_key.as_ref()),
        (KEY, "key", "not-a-key"),
        (KEY, "key", ""),
    ] {
        let output = init_with(&world, &machine, &[(variable, value)]).await;
        assert_fails(&output, "credential_cannot_run");
        let why = format!(
            "{variable} holds a {what} that cannot send runs to the project widgets. Unset {variable}, and run `{command}` again."
        );
        assert!(all(&output).contains(&why), "{}", all(&output));
        assert!(value.is_empty() || !all(&output).contains(value));
    }
    let both = [(KEY, own_key.as_str()), (TOKEN, ada_token.as_ref())];
    let output = init_with(&world, &machine, &both).await;
    assert_fails(&output, "credential_cannot_run");
    let why = format!("Unset {TOKEN}, and run `{command}` again.");
    assert!(all(&output).contains(&why), "{}", all(&output));

    // A server that says nothing of the credential does not refuse it
    world.front.break_down("/allowed/create", Trouble::Dropped);
    let output = init_with(&world, &machine, &[(KEY, ada_key.as_ref())]).await;
    assert_fails(&output, "api_unreachable");
    world.front.mend();
    let again = said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert_eq!(again, ready);
    assert_eq!(machine.opened(), 1);

    // The API answers a key of another project as if a private one were not there
    set_visibility(&world.server, &project, Visibility::Private);
    let output = init_with(&world, &machine, &[(KEY, &other_key)]).await;
    assert_fails(&output, "credential_cannot_run");
}

// Kills an approval that a wrong key of the environment costs, and an error that says that the setup
// cannot be read.
#[tokio::test]
async fn a_wrong_key_costs_no_approval() {
    let world = World::new().await;
    let other = world.project("other").await;
    let other_key = world.server.create_project_key(&world.ada, &other, "CI");
    let other_key = other_key.await.key;
    // Nothing but the request in the file names the project of a checkout with no remote
    let machine = Machine::new(&[]);
    let mut command = machine.command(&world, &["--wait", "60"]);
    command.env(KEY, other_key.as_ref());
    let run = spawn(command);
    let page = machine.page(&world, 0).await;
    page.leave(&page.press(&world.new_project(None, NAME)).await)
        .await;
    let output = finish(run).await;
    assert_fails(&output, "credential_cannot_run");
    let stderr = all(&output);
    assert!(!stderr.contains("failed to read it"), "{stderr}");
    let again = format!("bencher init --host {} --project widgets", world.front.url);
    assert!(stderr.contains(&format!("run `{again}` again")), "{stderr}");
    assert!(machine.is_signed_in(&world));
    assert!(!machine.has_no_request());

    let ready = said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    assert_eq!(ready["project"]["slug"], NAME);
    assert_eq!(ready["command"], again);
    assert_eq!(machine.opened(), 1);
    assert!(machine.has_no_request());
}

// Kills flags that compare a pull request with nothing, with its own first push, or only with a
// commit that Bencher knows.
#[tokio::test]
async fn the_printed_flags_find_a_slow_pull_request() {
    const KNOWN: &str = "1111111111111111111111111111111111111111";
    const UNKNOWN: &str = "2222222222222222222222222222222222222222";
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    machine.gh_says(WIDGETS_ID, "acme/widgets");
    let choice = world.new_project(Some(WIDGETS), NAME);
    let ready = said(&machine.set_up(&world, &[], &choice).await, "ready");
    let thresholds = &ready["thresholds"];
    let pull_request = &thresholds["pull_request"];
    assert_eq!(pull_request["never"], json!(["--iter"]));
    let named = flags(&thresholds["required"])
        .into_iter()
        .zip(["latency", "value"])
        .flat_map(|(flag, name)| [flag, name.to_owned()])
        .collect::<Vec<_>>();
    let always = flags(&pull_request["always"]);
    let hash = |commit: &str| {
        let [hash] = <[String; 1]>::try_from(flags(&pull_request["required"])).unwrap();
        vec![hash, commit.to_owned()]
    };
    let limits = flags(&pull_request["bare_metal"]);

    let base = flags(&thresholds["base"]);
    let base = [
        vec!["--hash".to_owned(), KNOWN.to_owned()],
        named.clone(),
        base,
    ]
    .concat();
    assert_eq!(alerts(&world, &machine, "trunk", 1.0, &base).await, 0);
    for (branch, commit) in [("fork", KNOWN), ("fork", KNOWN), ("moved", UNKNOWN)] {
        let args = [always.clone(), hash(commit), named.clone(), limits.clone()].concat();
        let found = alerts(&world, &machine, branch, 2.0, &args).await;
        assert_eq!(found, 1, "{branch} {commit}");
    }
    let args = [named, limits].concat();
    assert_eq!(alerts(&world, &machine, "alone", 2.0, &args).await, 0);
}

// A job of GitHub Actions can have a stored sign-in beside the CI access of its repository. Kills a
// setup that asks for a token of the job, a printed command that the CLI does not take, a Docker or
// a run that acts for the person while the job has a token of its own, and one that does not once
// the job has none.
#[tokio::test]
async fn a_job_reads_its_setup_as_the_person_and_runs_as_itself() {
    let world = World::new().await;
    serve_bare_metal(&world);
    let machine = Machine::new(&ORIGIN);
    machine.set_program(
        "docker",
        "[ \"$1\" != login ] || { cat > /dev/null; echo \"$3\" >> \"$HOME/docker\"; }",
    );
    let choice = world.new_project(Some(WIDGETS), NAME);
    let ready = said(&machine.set_up(&world, &[], &choice).await, "ready");
    let github = world.github_of_a_job("acme/widgets").await;
    let in_job = async |args: &[&str]| run_in_job(&world, &machine, &github, args).await;
    let exchanges = || {
        let sent = world.front.requests("POST", "/v0/projects/widgets/ci/");
        (github.requests(), sent.len())
    };

    let init = ["init", "--wait", "0"];
    assert_eq!(said(&in_job(&init).await, "ready"), ready);
    assert_eq!(exchanges(), (0, 0));

    let signed_in = in_job(&["auth", "docker", "--project", NAME]).await;
    assert!(signed_in.status.success(), "{}", all(&signed_in));
    let docker = machine.cli.home.path().join("docker");
    assert_eq!(fs::read_to_string(&docker).unwrap(), "widgets\n");
    assert_eq!(exchanges(), (1, 1));

    let results = machine.cli.home.path().join("results.json");
    let latency = json!({ "bench": [{ "measures": { "latency": { "value": 1.0 } } }] });
    fs::write(&results, latency.to_string()).unwrap();
    let results = results.to_str().unwrap();
    let run = [
        &["run", "--project", NAME, "--quiet", "--format", "json"][..],
        &["--adapter", "json", "--testbed", "machine"],
        &["--branch", "main", "--file", results],
    ]
    .concat();
    let output = in_job(&run).await;
    assert!(output.status.success(), "{}", all(&output));
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert!(report["ci_access"].is_object());
    assert_eq!(report["user"], Value::Null);
    assert_eq!(exchanges(), (2, 2));

    let removed = world.as_ada(Method::DELETE, "/v0/projects/widgets/ci");
    assert!(removed.send().await.unwrap().status().is_success());
    let output = in_job(&run).await;
    assert!(output.status.success(), "{}", all(&output));
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["ci_access"], Value::Null);
    assert_eq!(report["user"]["slug"], world.ada.slug.to_string());
    assert!(all(&output).contains("Going on with the stored sign-in"));
    assert_eq!(exchanges(), (3, 3));
    let ready = said(&in_job(&init).await, "ready");
    assert_eq!(ready["ci"]["reason"], "removed");
    assert_eq!(exchanges(), (3, 3));
}

// Kills a repository with a new name whose jobs are refused, while the person hears nothing of it, or
// gets a page to approve.
#[tokio::test]
async fn a_refused_job_shows_the_new_name_of_the_repository() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    machine.gh_says(WIDGETS_ID, "acme/widgets");
    let choice = world.new_project(Some(WIDGETS), NAME);
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    let github = world.github_of_a_job("acme/gadgets").await;
    let run = ["run", "--project", NAME, "--quiet", "--adapter", "json"];
    let run = [&run[..], &["--testbed", "machine", "echo {}"]].concat();
    let output = run_in_job(&world, &machine, &github, &run).await;
    assert!(
        all(&output).contains("ci_access_name_mismatch"),
        "{}",
        all(&output)
    );

    let new = "https://github.com/acme/gadgets";
    for (remote, name) in [(WIDGETS, "acme/widgets"), (new, "acme/gadgets")] {
        machine.enter(&[("origin", remote)]);
        machine.gh_says(WIDGETS_ID, name);
        let ready = said(&machine.init(&world, &["--wait", "0"]).await, "ready");
        assert_eq!(ready["ci"]["reason"], "renamed", "{remote}");
        assert_eq!(ready["ci"]["repository"], "acme/gadgets", "{remote}");
        assert_eq!(steps(&ready)[..2], ["approved", "ci_access"], "{remote}");
        assert_eq!(ready["steps"][1]["who"], "person");
    }
    assert_eq!(machine.opened(), 1);
}

// Kills an agent that hears the same of a setup at every run: that nothing is done, not what failed,
// and not why a result is missing or was compared with nothing.
#[tokio::test]
async fn the_steps_say_how_far_the_setup_is() {
    let world = World::new().await;
    let mut machine = Machine::new(&ORIGIN);
    machine.gh_says(WIDGETS_ID, "acme/widgets");
    let choice = world.new_project(Some(WIDGETS), NAME);
    let first = said(&machine.set_up(&world, &[], &choice).await, "ready");
    let last_3 = |ready: &Value| {
        let steps = ready["steps"].as_array().unwrap();
        <[Value; 3]>::try_from(steps[steps.len() - 3..].to_vec()).unwrap()
    };
    let steps = async || {
        last_3(&said(
            &machine.init(&world, &["--wait", "0"]).await,
            "ready",
        ))
    };
    let done = |name: &str| json!({ "step": name, "done": true });
    let says = |step: &Value, field: &str, said: &str, word: &str| {
        assert_eq!((&step["done"], &step[field]), (&json!(false), &json!(said)));
        assert!(string(step, "action").contains(word), "{step}");
    };
    let result = |latency: f64| {
        json!({ "bench": [{ "measures": { "latency": { "value": latency } } }] }).to_string()
    };

    let nothing = last_3(&first);
    assert_eq!(steps().await, nothing);
    assert!(nothing.iter().all(|step| step["done"] == false));

    send(&world, "trunk", None, "{}").await;
    says(&steps().await[0], "reason", "no_results", "adapter");
    world.advance(MINUTE);
    send(&world, "trunk", None, "no results").await;
    let [baseline, ..] = steps().await;
    says(
        &baseline,
        "error",
        "adapter_failed",
        "/docs/reference/errors/adapter_failed/",
    );
    world.advance(MINUTE);
    send(&world, "trunk", None, &result(1.0)).await;
    assert_eq!(
        steps().await,
        [done("baseline"), nothing[1].clone(), nothing[2].clone()]
    );

    world.advance(MINUTE);
    send(&world, "feature", Some(json!([])), &result(1.0)).await;
    let [baseline, pull_request, checked] = steps().await;
    assert_eq!(
        [baseline, pull_request],
        [done("baseline"), done("pull_request")]
    );
    says(&checked, "reason", "not_compared", "--start-point");
    world.advance(MINUTE);
    let limit = json!([{
        "measure": "latency",
        "metric": "value",
        "model": { "test": "percentage", "max_sample_size": 1, "upper_boundary": 0.05 },
    }]);
    send(&world, "feature", Some(limit), &result(1.0)).await;
    let all_done = ["baseline", "pull_request", "checked"].map(done);
    assert_eq!(steps().await, all_done);
    let front = &world.front;
    let asked = front.requests("GET", "/v0/projects/");
    let reports = asked.iter().filter(|url| url.path().contains("/reports/"));
    assert_eq!(
        reports.count(),
        0,
        "a run that has ended has no job to name"
    );

    // A server without the endpoint says nothing, and any other refusal is an error
    front.refuse(STEPS, 404, None);
    assert_eq!(steps().await, nothing);
    front.have_version(env!("CARGO_PKG_VERSION"));
    assert_eq!(steps().await, nothing, "from a server of the same version");
    for (status, code, error) in [
        (404, Some("project_not_found"), "project_not_found"),
        (403, None, "api_refused"),
        (500, None, "api_refused"),
    ] {
        front.refuse(STEPS, status, code);
        assert_fails(&machine.init(&world, &["--wait", "0"]).await, error);
    }

    // Another repository, whose runs these are not, asks nothing
    let asked = |front: &world::Front| {
        let requests = front.requests("GET", "/v0/projects/");
        let steps = requests.iter().filter(|url| url.path().ends_with(STEPS));
        steps.count()
    };
    let before = asked(front);
    machine.enter(&[("origin", ELSEWHERE)]);
    machine.gh_knows(&[]);
    let other = machine
        .init(&world, &["--project", NAME, "--wait", "0"])
        .await;
    assert_eq!(last_3(&said(&other, "ready"))[0]["done"], false);
    assert_eq!(asked(front), before);
}

#[tokio::test]
async fn the_help_names_the_commands_of_a_setup() {
    for (args, command) in [
        (&["--help"][..], "\n  init "),
        (&["auth", "--help"], "\n  docker "),
        (&["auth", "login", "--help"], "run `bencher init` instead"),
    ] {
        let help = Command::new(BIN).args(args).output().await.unwrap();
        assert!(help.status.success());
        let help = stdout(&help);
        assert!(help.contains(command), "{help}");
    }
}

// Kills a wait for Docker on a server that runs no image, or once the baseline is there, and a way
// that needs Docker on a machine where it does not answer.
#[tokio::test]
async fn the_command_asks_docker_only_for_a_baseline_on_bare_metal() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    machine.gh_says(WIDGETS_ID, "acme/widgets");
    let set_docker = |end: u8| {
        let calls = "$HOME/docker-calls";
        machine.set_program("docker", &format!("echo \"$*\" >> \"{calls}\"; exit {end}"));
    };
    let calls = || {
        let calls = machine.cli.home.path().join("docker-calls");
        let said = fs::read_to_string(&calls).unwrap_or_default();
        fs::write(calls, "").unwrap();
        said
    };
    let docs = |ready: &Value| {
        let docs = string(ready, "docs");
        let skill = format!("{CONSOLE_URL}/.well-known/agent-skills/bencher/");
        docs.strip_prefix(&skill).unwrap().to_owned()
    };
    let init = async || said(&machine.init(&world, &["--wait", "0"]).await, "ready");
    set_docker(0);
    let choice = world.new_project(Some(WIDGETS), NAME);
    let ready = said(&machine.set_up(&world, &[], &choice).await, "ready");
    assert_eq!(docs(&ready), "setup-ci-runner.md");
    assert_eq!(calls(), "");

    serve_bare_metal(&world);
    assert_eq!(docs(&init().await), "setup.md");
    assert_eq!(calls(), "info\n");
    set_docker(1);
    let without = init().await;
    assert_eq!(docs(&without), "setup-ci-runner.md");
    assert_eq!(calls(), "info\n");
    let mut steps = without["steps"].as_array().unwrap().iter();
    let baseline = steps.find(|step| step["step"] == "baseline").unwrap();
    assert!(string(baseline, "action").starts_with("Docker does not answer"));

    let latency = json!({ "bench": [{ "measures": { "latency": { "value": 1.0 } } }] });
    send(&world, "trunk", None, &latency.to_string()).await;
    assert_eq!(docs(&init().await), "setup.md");
    assert_eq!(calls(), "");
}

/// What a run says that does not wait, with these variables in its environment.
async fn init_with(world: &World, machine: &Machine, variables: &[(&str, &str)]) -> Output {
    let mut command = machine.command(world, &["--wait", "0"]);
    command.envs(variables.iter().copied());
    finish(spawn(command)).await
}

// Kills a person who is asked again for an access that a key has replaced, or to make a key that is
// there, whose second press would end the first key.
#[tokio::test]
async fn a_key_takes_the_place_of_an_access_that_ended() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    machine.gh_says(WIDGETS_ID, "acme/widgets");
    let choice = world.new_project(Some(WIDGETS), NAME);
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    let first_steps = async || {
        let ready = said(&machine.init(&world, &["--wait", "0"]).await, "ready");
        let steps = ready["steps"].as_array().unwrap().iter();
        let before_baseline = steps.take_while(|step| step["step"] != "baseline");
        before_baseline.cloned().collect::<Vec<_>>()
    };
    let done = |name: &str| json!({ "step": name, "done": true });

    let removed = world.as_ada(Method::DELETE, "/v0/projects/widgets/ci");
    assert!(removed.send().await.unwrap().status().is_success());
    let steps = first_steps().await;
    let [approved, ci_access, ..] = &steps[..] else {
        panic!("{steps:?}");
    };
    assert_eq!(*approved, done("approved"));
    assert_eq!(ci_access["step"], "ci_access");
    let linked = steps[2..].to_vec();

    let key = world.as_ada(Method::POST, "/v0/projects/widgets/setup/key");
    let key: Value = key.send().await.unwrap().json().await.unwrap();
    let steps = first_steps().await;
    assert_eq!(steps[0], done("approved"));
    assert_eq!(
        (&steps[1]["step"], &steps[1]["reason"], &steps[1]["done"]),
        (&json!("key"), &json!("created"), &json!(false))
    );
    assert!(string(&steps[1], "action").contains("Store it as the CI secret"));
    assert_eq!(steps[2..], [&[ci_access.clone()][..], &linked].concat());

    world.advance(MINUTE);
    send_with(&world, &string(&key, "key"), "trunk", None, "{}").await;
    let with_key = [&[done("approved"), done("key")][..], &linked].concat();
    assert_eq!(first_steps().await, with_key);
}

// Kills a second job beside one that has not ended.
#[tokio::test]
async fn a_job_that_has_not_ended_is_waited_for() {
    let world = World::new().await;
    let machine = Machine::new(&ORIGIN);
    machine.gh_says(WIDGETS_ID, "acme/widgets");
    // The command names the project by its slug
    let choice = world.new_project(Some(WIDGETS), "Widgets");
    said(&machine.set_up(&world, &[], &choice).await, "ready");
    let profiler = Profiler::new(&world.server);
    let running_job = || {
        let report: String = schema::report::table
            .order(schema::report::id.desc())
            .select(schema::report::uuid)
            .first(&mut world.server.db_conn())
            .unwrap();
        profiler.take(&world.server, report.parse().unwrap());
        let job: String = schema::job::table
            .order(schema::job::id.desc())
            .select(schema::job::uuid)
            .first(&mut world.server.db_conn())
            .unwrap();
        set_job_status(&world.server, job.parse().unwrap(), JobStatus::Running);
        job
    };
    send(&world, "trunk", None, "{}").await;
    let base = running_job();
    send(&world, "feature", Some(json!([])), "{}").await;
    let pull_request = running_job();

    // As an agent runs it, which gives no number of attempts
    let runs = async || {
        let output = finish(spawn(machine.patient(&world, &["--wait", "0"]))).await;
        let ready = said(&output, "ready");
        let step = |name| {
            let mut steps = ready["steps"].as_array().unwrap().iter();
            let step = steps.find(|step| step["step"] == name).unwrap();
            assert_eq!(step["who"], "agent");
            assert!(string(step, "action").contains("has not ended"), "{step}");
            step["command"].clone()
        };
        ["baseline", "pull_request"].map(step)
    };
    let host = &world.front.url;
    let waits = [base, pull_request].map(|job| {
        json!(format!(
            "bencher run --host {host} --project {NAME} --job {job}"
        ))
    });
    assert_eq!(runs().await, waits);

    // The steps say that the runs have not ended also when nothing names their jobs in time
    let unnamed = [Value::Null, Value::Null];
    for trouble in [Trouble::Unavailable, Trouble::Hangs] {
        world.front.break_down("/reports/", trouble);
        assert_eq!(runs().await, unnamed, "{trouble:?}");
        world.front.mend();
    }
    world.front.refuse("/reports/", 404, None);
    assert_eq!(runs().await, unnamed);
}

// Kills a person who is asked to link a repository that the server cannot link, and one who does not
// hear of the link that the setup page asks for.
#[tokio::test]
async fn the_command_has_the_steps_of_the_page() {
    let enterprise = "https://github.acme.example";
    let options = TestServerOptions::github_enterprise(enterprise.parse().unwrap());
    let world = World::with(options).await;
    world.server.license_org(&world.ada, &world.org).await;
    let page_steps = async |project: &str| {
        let path = format!("/v0/projects/{project}{STEPS}");
        let page = world.as_ada(Method::GET, &path).send().await.unwrap();
        steps(&page.json::<Value>().await.unwrap()["setup"])
    };

    let private = format!("{enterprise}/acme/widgets");
    let rest = ["baseline", "pull_request", "checked"];
    let mut machine = Machine::new(&[]);
    for (remote, project, first) in [
        (WIDGETS, "public", &["approved", "key"][..]),
        (&private, NAME, &["approved", "key", "repository_linked"]),
    ] {
        machine.enter(&[("origin", remote)]);
        let choice = world.new_project(Some(remote), project);
        let ready = said(&machine.set_up(&world, &[], &choice).await, "ready");
        assert_eq!(steps(&ready), [first, &rest].concat(), "{remote}");
        assert_eq!(steps(&ready), page_steps(project).await, "{remote}");
    }

    // A checkout with no remote names the project
    machine.enter(&[]);
    let args = ["--project", NAME, "--wait", "0"];
    let ready = said(&machine.init(&world, &args).await, "ready");
    assert_eq!(ready["repository"], Value::Null);
    assert_eq!(steps(&ready), page_steps(NAME).await);
    let linked = &ready["steps"][2];
    assert_eq!(linked["reason"], "not_linked");
    assert!(string(linked, "action").contains("Install"), "{linked}");
}

/// A command as a job of GitHub Actions runs it, which can ask `github` for a token.
async fn run_in_job(
    world: &World,
    machine: &Machine,
    github: &GitHubByPath,
    args: &[&str],
) -> Output {
    let mut command = Command::new(BIN);
    machine.env(world, &mut command);
    command
        .args(args)
        .args(["--attempts", "1"])
        .env("GITHUB_ACTIONS", "true")
        .env(
            "ACTIONS_ID_TOKEN_REQUEST_URL",
            format!("{}/token", github.base()),
        )
        .env("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "request-token");
    finish(spawn(command)).await
}

/// A run of Ada's that the server stores, whatever it says of its results. One of a pull request has
/// thresholds, and starts from the default branch.
async fn send(world: &World, branch: &str, pull_request: Option<Value>, results: &str) {
    send_with(world, &world.ada.token, branch, pull_request, results).await;
}

/// A run that the server stores, with this credential.
async fn send_with(
    world: &World,
    credential: &str,
    branch: &str,
    pull_request: Option<Value>,
    results: &str,
) {
    let now = world.time(0);
    let mut run = json!({
        "project": NAME,
        "branch": branch,
        "testbed": "machine",
        "start_time": now,
        "end_time": now,
        "results": [results],
        "bmf_version": 1,
        "settings": { "adapter": "json" },
    });
    if let Some(models) = pull_request {
        run["start_point"] = json!({ "branch": "trunk", "reset": true });
        run["context"] = json!({ "bencher.dev/v0/ci/pull_request": "7" });
        run["thresholds"] = json!({ "models": models });
    }
    let server = &world.server;
    let sent = server.client.post(server.api_url("/v0/run")).json(&run);
    let sent = sent.bearer_auth(credential).send().await.unwrap();
    let status = sent.status().as_u16();
    assert!([201, 400].contains(&status), "{status}");
}

/// The checkout has a workflow that sends its runs to the project.
fn name_in_a_workflow(machine: &Machine, project: &str) {
    let workflows = machine.checkout.path().join(".github/workflows");
    fs::create_dir_all(&workflows).unwrap();
    let workflow = format!("run: bencher run --project {project}\n");
    fs::write(workflows.join("bench.yml"), workflow).unwrap();
}

/// The server has bare metal: a fallback spec, and a runner that serves it.
fn serve_bare_metal(world: &World) {
    const ID: &str = "00000000-0000-0000-0000-000000000060";
    let conn = &mut world.server.db_conn();
    let now = DateTime::try_from(NOW).unwrap();
    diesel::insert_into(schema::spec::table)
        .values((
            schema::spec::uuid.eq(ID),
            schema::spec::name.eq("Intel v1"),
            schema::spec::slug.eq("intel-v1"),
            schema::spec::os.eq("linux"),
            schema::spec::architecture.eq("x86_64"),
            schema::spec::cpu.eq(2),
            schema::spec::memory.eq(1i64),
            schema::spec::disk.eq(1i64),
            schema::spec::network.eq(false),
            schema::spec::fallback.eq(now),
            schema::spec::created.eq(now),
            schema::spec::modified.eq(now),
        ))
        .execute(conn)
        .unwrap();
    diesel::insert_into(schema::runner::table)
        .values((
            schema::runner::uuid.eq(ID),
            schema::runner::name.eq("runner"),
            schema::runner::slug.eq("runner"),
            schema::runner::key_hash.eq("0".repeat(64)),
            schema::runner::created.eq(now),
            schema::runner::modified.eq(now),
        ))
        .execute(conn)
        .unwrap();
    let spec = schema::spec::table.select(schema::spec::id);
    let runner = schema::runner::table.select(schema::runner::id);
    let ids: (i32, i32) = (
        runner.first(conn).unwrap(),
        spec.filter(schema::spec::uuid.eq(ID)).first(conn).unwrap(),
    );
    diesel::insert_into(schema::runner_spec::table)
        .values((
            schema::runner_spec::runner_id.eq(ids.0),
            schema::runner_spec::spec_id.eq(ids.1),
        ))
        .execute(conn)
        .unwrap();
}

/// Whether the run has the lock open that a run holds while it starts a request.
fn waits_to_start(run: &Child) -> bool {
    let files = fs::read_dir(format!("/proc/{}/fd", run.id().unwrap()));
    files.is_ok_and(|mut files| {
        files.any(|file| {
            let name = file.and_then(|file| fs::read_link(file.path()));
            name.is_ok_and(|name| name.to_string_lossy().contains("/init.start."))
        })
    })
}

fn steps(ready: &Value) -> Vec<String> {
    let steps = ready["steps"].as_array().unwrap();
    steps.iter().map(|step| string(step, "step")).collect()
}

fn flags(list: &Value) -> Vec<String> {
    let flags = list.as_array().unwrap().iter();
    flags
        .map(|flag| flag.as_str().unwrap().to_owned())
        .collect()
}

/// How many alerts a run with this latency gives.
async fn alerts(
    world: &World,
    machine: &Machine,
    branch: &str,
    latency: f64,
    args: &[String],
) -> usize {
    let results = machine.cli.home.path().join("results.json");
    let latency = json!({ "bench": [{ "measures": { "latency": { "value": latency } } }] });
    fs::write(&results, latency.to_string()).unwrap();
    let mut command = Command::new(BIN);
    machine.env(world, &mut command);
    // Each call stands for a push of its own, and the jobs of one workflow run share one reset.
    command.env_remove("GITHUB_ACTIONS");
    command
        .args(["run", "--project", NAME, "--attempts", "1", "--quiet"])
        .args(["--format", "json", "--adapter", "json"])
        .args(["--testbed", "machine", "--branch", branch])
        .args(args)
        .arg("--file")
        .arg(&results)
        .arg("true");
    let output = finish(spawn(command)).await;
    assert!(output.status.success(), "{}", all(&output));
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    report["alerts"].as_array().unwrap().len()
}

fn root(machine: &Machine) -> String {
    let root = machine.checkout.path().canonicalize().unwrap();
    root.to_str().unwrap().to_owned()
}

fn delete(world: &World, project: &TestProject) {
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
        .set(schema::project::deleted.eq(Some(DateTime::try_from(NOW).unwrap())))
        .execute(&mut world.server.db_conn())
        .unwrap();
}

/// [`OTHER`] holds the project, or held it until now.
async fn hold_by_other(world: &World, project: &TestProject, hold: Hold) {
    if let Hold::Link = hold {
        world
            .server
            .link_repository(project, &world.ada, 2048, OTHER_ID, "acme/other");
        return;
    }
    let path = format!("/v0/projects/{}/ci", project.slug);
    let grant = json!({ "repository": "acme/other" });
    let granted = world.as_ada(Method::PUT, &path).json(&grant).send().await;
    assert!(granted.unwrap().status().is_success());
    if let Hold::Removed = hold {
        let removed = world.as_ada(Method::DELETE, &path).send().await.unwrap();
        assert!(removed.status().is_success());
    }
}

async fn private_project_of_grace(world: &World) -> TestProject {
    let grace: TestUser = world.server.signup("Grace", "grace@example.com").await;
    let org = world.server.create_org(&grace, "Grace Org").await;
    let project = world.server.create_project(&grace, &org, "Secret").await;
    set_visibility(&world.server, &project, Visibility::Private);
    project
}
