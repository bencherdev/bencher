//! The tag of each published operation: its API reference group, or the reason it is left out.

use dropshot::{EndpointTagPolicy, TagConfig, TagDetails};

/// A group of the API reference: the tag each of its operations carries, and its title.
#[derive(Debug, Clone, Copy)]
pub struct ApiGroup {
    pub tag: &'static str,
    pub title: &'static str,
}

/// Operations the API reference leaves out, under a tag that is no group's.
#[derive(Debug, Clone, Copy)]
pub struct LeftOut {
    pub tag: &'static str,
    pub reason: &'static str,
    pub operations: &'static [&'static str],
}

const fn group(tag: &'static str, title: &'static str) -> ApiGroup {
    ApiGroup { tag, title }
}

/// Every group, in the order the API reference lists them.
/// An operation belongs to the group of the last resource in its path.
pub const API_GROUPS: &[ApiGroup] = &[
    group("run", "Run"),
    group("organizations", "Organizations"),
    group("members", "Members"),
    group("invites", "Invites"),
    group("sso", "Single Sign-On (SSO)"),
    group("projects", "Projects"),
    group("alerts", "Alerts"),
    group("benchmarks", "Benchmarks"),
    group("variants", "Variants"),
    group("branches", "Branches"),
    group("changepoints", "Changepoints"),
    group("jobs", "Jobs"),
    group("keys", "API Keys"),
    group("measures", "Measures"),
    group("metrics", "Metrics"),
    group("plots", "Plots"),
    group("reports", "Reports"),
    group("artifacts", "Artifacts"),
    group("uploads", "Uploads"),
    group("testbeds", "Testbeds"),
    group("thresholds", "Thresholds"),
    group("users", "Users"),
    group("runners", "Runners"),
    group("specs", "Specs"),
    group("server", "Server"),
];

/// Every published operation the API reference leaves out, by its operation ID.
pub const LEFT_OUT: &[LeftOut] = &[
    LeftOut {
        tag: "github",
        reason: "GitHub link",
        operations: &[
            "github_exchange_post",
            "proj_github_get",
            "proj_github_put",
            "proj_github_delete",
            "proj_github_urls_get",
        ],
    },
    LeftOut {
        tag: "ci",
        reason: "CI access",
        operations: &[
            "proj_ci_get",
            "proj_ci_put",
            "proj_ci_delete",
            "proj_ci_token_post",
            "proj_registry_credential_post",
        ],
    },
    LeftOut {
        tag: "setup",
        reason: "Project setup",
        operations: &[
            "proj_setup_get",
            "proj_setup_patch",
            "proj_setup_steps_get",
            "proj_setup_key_post",
            "proj_setup_install_request_post",
            "setups_get",
        ],
    },
    LeftOut {
        tag: "plan",
        reason: "Plan",
        operations: &[
            "org_plan_get",
            "org_plan_post",
            "org_plan_patch",
            "org_plan_delete",
            "org_plan_portal_post",
        ],
    },
    LeftOut {
        tag: "checkout",
        reason: "Checkout",
        operations: &["checkouts_post"],
    },
    LeftOut {
        tag: "oauth",
        reason: "Connected apps",
        operations: &[
            "user_oauth_grants_get",
            "user_oauth_grant_get",
            "user_oauth_grant_delete",
        ],
    },
    LeftOut {
        tag: "claim",
        reason: "Claim",
        operations: &["org_claim_post"],
    },
    LeftOut {
        tag: "allowed",
        reason: "Permission check",
        operations: &["org_allowed_get", "proj_allowed_get"],
    },
    LeftOut {
        tag: "stats",
        reason: "Server stats",
        operations: &[
            "server_root_get",
            "root_server_stats_post",
            "server_stats_get",
            "server_stats_post",
            "server_startup_stats_get",
        ],
    },
    LeftOut {
        tag: "channel",
        reason: "Runner channel",
        operations: &["runner_channel"],
    },
    LeftOut {
        tag: "bar",
        reason: "Change bar",
        operations: &["bar_get"],
    },
    LeftOut {
        tag: "tokens",
        reason: "Old user API tokens",
        operations: &["user_tokens_get", "user_token_delete"],
    },
];

/// Every published operation carries exactly one tag: its group's, or its left-out tag.
pub fn tag_config() -> TagConfig {
    let tag = |tag: &str, description: &str| {
        (
            tag.to_owned(),
            TagDetails {
                description: Some(description.to_owned()),
                external_docs: None,
            },
        )
    };
    TagConfig {
        allow_other_tags: false,
        policy: EndpointTagPolicy::ExactlyOne,
        tags: API_GROUPS
            .iter()
            .map(|group| tag(group.tag, group.title))
            .chain(
                LEFT_OUT
                    .iter()
                    .map(|left_out| tag(left_out.tag, left_out.reason)),
            )
            .collect(),
    }
}
