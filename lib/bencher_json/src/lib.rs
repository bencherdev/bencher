use std::sync::LazyLock;

pub use bencher_context::RunContext;
#[cfg(all(feature = "client", feature = "plus"))]
pub use bencher_context::{GitCheckout, GitCheckoutError, GitRemote};
#[cfg(feature = "plus")]
pub use bencher_valid::{ArtifactDigest, ArtifactKind, ArtifactPath, ArtifactSize};
pub use bencher_valid::{
    BencherKey, BenchmarkName, BenchmarkPrefix, BindingSecret, BindingSecretHash, BmfVersion,
    Boundary, BranchName, CdfBoundary, CommitTitle, Confirmations, DateTime, DateTimeMillis, Email,
    EmailChangeSecret, EmailChangeSecretHash, EmailHash, Expression, Extent, GitHash, Hour, Index,
    IntoResourceId, InviteSecret, InviteSecretHash, IqrBoundary, Jwt, JwtHash, LinkSecret,
    LinkSecretHash, MetricName, Model, ModelSlot, ModelTest, NameId, NonEmpty, ParameterKey,
    ParameterValue, PercentageBoundary, ProjectKey, ProjectKeyHash, PullRequestNumber, ResourceId,
    ResourceName, SampleSize, Sanitize, Scale, ScaleError, ScaleStep, Search, Secret, SessionToken,
    SessionTokenHash, SignInCode, SignInCodeHash, Significance, Slug, TimeZone, Units, Url,
    UserKey, UserKeyHash, UserName, ValidError, VariableName, Window,
};
#[cfg(feature = "plus")]
pub use bencher_valid::{
    CardBrand, CardCvc, CardNumber, CiId, CiToken, CiTokenHash, Cpu, Disk, Entitlements,
    ExpirationMonth, ExpirationYear, GitHubActionsIssuer, GitHubAppSlug, GitHubCheckRunId,
    GitHubInstallationId, GitHubInstallationPermission, GitHubIssueNumber, GitHubOwnerId,
    GitHubRepositoryId, GitHubRepositoryName, GracePeriod, ImageDigest, ImageReference, LastFour,
    LicensedPlanId, Memory, MeteredPlanId, OAuthAccessToken, OAuthClientId, OAuthCode,
    OAuthCodeChallenge, OAuthCodeHash, OAuthCodeVerifier, OAuthDevice, OAuthIssuer, OAuthMaxAge,
    OAuthNonce, OAuthRedirectUri, OAuthRefreshToken, OAuthRequestState, OAuthResource, OAuthScope,
    OAuthScopes, OAuthTokenHash, PkceVerifier, PlanLevel, PlanStatus, PollTimeout,
    ProviderAccountId, ProviderNonce, ProviderState, ProviderStateHash, RepositoryKey,
    RepositoryUrl, RunnerKey, RunnerKeyHash, SetupAgent, SetupDirectory, SetupRemoteName, Timeout,
    github_actions_audience, is_visible, setup_line, without_credentials,
};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod auth;
pub mod big_int;
pub mod clock;
pub mod error;
#[cfg(feature = "plus")]
pub mod oauth;
#[cfg(feature = "plus")]
pub mod oci;
pub mod organization;
pub mod pagination;
#[cfg(feature = "plus")]
pub mod priority;
pub mod project;
pub mod run;
#[cfg(feature = "plus")]
pub mod runner;
#[cfg(feature = "plus")]
pub mod spec;
pub mod system;
pub(crate) mod typed_db;
pub(crate) mod typed_slug;
pub(crate) mod typed_uuid;
pub mod urlencoded;
pub mod user;

#[cfg(feature = "plus")]
pub use bencher_valid::{Architecture, OperatingSystem, Sandbox, Sha256, UpdateChannel};
pub use big_int::BigInt;
pub use clock::Clock;
pub use error::{BencherResource, CliErrorCode, ERROR_DOCS_URL, ErrorCode};
#[cfg(feature = "plus")]
pub use oauth::{
    authorization::{
        JsonOAuthAuthorization, JsonOAuthAuthorizationClient, JsonOAuthAuthorizationRedirect,
        JsonOAuthDecision, JsonOAuthListen, JsonOAuthListener, JsonOAuthRedirect, JsonOAuthSetup,
        OAuthAuthorizationUuid, OAuthListenSeconds, OAuthListenSecondsError, OAuthSetupState,
    },
    client::{JsonOAuthClientMetadata, OAuthClientMetadata, OAuthClientMetadataError},
    setup::{
        JsonSetupCheckout, JsonSetupChoice, JsonSetupGitHub, JsonSetupNext, JsonSetupOptions,
        JsonSetupOrganization, JsonSetupProject, JsonSetupProposal, JsonSetupRemote,
        JsonSetupRepository, RepositoryVisibility, SetupMatch, SetupPrivate, SetupRefusalReason,
        SetupTarget, SetupTargetError,
    },
};
pub use organization::{
    JsonNewOrganization, JsonOrganization, JsonOrganizations, OrganizationResourceId,
    OrganizationSlug, OrganizationUuid,
    claim::JsonNewClaim,
    invite::{
        InviteUuid, JsonInvitation, JsonInvite, JsonInviteSecret, JsonInvites, JsonOrganizationName,
    },
    member::{JsonMember, JsonMembers},
};
#[cfg(feature = "plus")]
pub use organization::{
    bare_metal_alert::{BareMetalAmount, JsonBareMetalAlert},
    plan::{JsonPlan, JsonPriceTier},
    sso::{JsonNewSso, JsonSso, JsonSsos, SsoUuid},
    usage::JsonUsage,
};
pub use pagination::{JsonDirection, JsonPagination};
#[cfg(feature = "plus")]
pub use priority::Priority;
#[cfg(feature = "plus")]
pub use project::artifact::{
    ArtifactUuid, JsonArtifact, JsonArtifactFinish, JsonArtifactUpload, JsonNewArtifact,
    how_to_claim, unclaimed_artifacts,
};
#[cfg(feature = "plus")]
pub use project::changepoint::{ChangepointUuid, JsonChangepoint, JsonChangepoints};
#[cfg(feature = "plus")]
pub use project::ci::JsonCiTokenCreated;
#[cfg(feature = "plus")]
pub use project::registry::JsonRegistryCredential;
#[cfg(feature = "plus")]
pub use project::setup::{JsonProjectSetup, JsonProjectSteps, JsonSetups};
pub use project::{
    JsonNewProject, JsonProject, JsonProjects, ProjectResourceId, ProjectSlug, ProjectUuid,
    alert::{AlertUuid, JsonAlert, JsonAlerts},
    benchmark::{
        BenchmarkNameId, BenchmarkResourceId, BenchmarkSlug, BenchmarkUuid, JsonBenchmark,
        JsonBenchmarks,
    },
    boundary::{BoundaryUuid, JsonBoundaries, JsonBoundary},
    branch::{
        BranchNameId, BranchResourceId, BranchSlug, BranchUuid, JsonBranch, JsonBranches,
        JsonNewBranch, JsonNewStartPoint,
    },
    ci::{CiAccessUuid, JsonPubCiAccess},
    formula::{
        FormulaBinding, FormulaBindingInput, FormulaError, FormulaVariablesInput, JsonFormula,
        JsonNewFormula, PlotFormulasError,
    },
    head::{HeadIdempotencyKey, HeadUuid, JsonHead, JsonStartPoint, VersionUuid},
    key::{
        JsonNewProjectKey, JsonProjectKey, JsonProjectKeyCreated, JsonProjectKeys,
        JsonPubProjectKey, JsonUpdateProjectKey, ProjectKeyUuid,
    },
    measure::{
        JsonMeasure, JsonMeasures, JsonNewMeasure, MeasureBetter, MeasureNameId, MeasureResourceId,
        MeasureSlug, MeasureUuid,
    },
    metric::{
        JsonMetricTriple, JsonMetricsMap, JsonNewMetric, JsonOneMetric, JsonResultsMap,
        MAX_METRIC_NAMES, MetricUuid,
    },
    model::{JsonModel, ModelUuid},
    parameter::{
        MAX_FILTER_SETS, MAX_PARAMETER_KEYS, ParameterFilter, ParameterFilterInput,
        ParameterFilters, ParameterSet, ParameterSetInput,
    },
    perf::{JsonPerf, JsonPerfQuery, ReportBenchmarkUuid},
    plot::{JsonNewPlot, JsonPlot, JsonPlots, PlotUuid},
    report::{
        Iteration, JsonNewReport, JsonReport, JsonReportAlertsCounts, JsonReportCounts,
        JsonReportIterationCounts, JsonReports, ReportUuid,
    },
    testbed::{
        JsonNewTestbed, JsonTestbed, JsonTestbeds, TestbedNameId, TestbedResourceId, TestbedSlug,
        TestbedUuid,
    },
    threshold::{JsonNewThreshold, JsonThreshold, JsonThresholds, ThresholdUuid},
    variant::{JsonVariant, JsonVariants, VariantUuid},
};
pub use run::JsonNewRun;
#[cfg(feature = "plus")]
pub use runner::{
    CallbackContext, DEFAULT_CANARY_BASE_URL, DEFAULT_POLL_TIMEOUT, JobStatus, JobUuid,
    JsonClaimJob, JsonClaimedArtifacts, JsonClaimedJob, JsonFailedArtifact, JsonJob, JsonJobConfig,
    JsonJobs, JsonNewCallback, JsonNewRunJob, JsonNewRunner, JsonRunner, JsonRunnerKey,
    JsonRunners, JsonUpdateRunner, MAX_POLL_TIMEOUT, MIN_POLL_TIMEOUT, RunnerResourceId,
    RunnerSlug, RunnerUuid, canary_artifact, canary_url,
};
#[cfg(feature = "plus")]
pub use spec::{
    JsonNewRunnerSpec, JsonNewSpec, JsonSpec, JsonSpecs, JsonUpdateSpec, SpecResourceId, SpecSlug,
    SpecUuid,
};
pub use system::{
    auth::JsonAuthAck,
    config::{JsonConfig, JsonConsole},
    spec::JsonOpenApiSpec,
    version::JsonApiVersion,
};
#[cfg(feature = "plus")]
pub use system::{
    auth::{JsonOAuth, JsonOAuthUrl},
    server::{
        BooleanParam, JsonServer, JsonServerStats, SelfHostedStartup, SelfHostedStats, ServerUuid,
    },
};
#[cfg(feature = "plus")]
pub use user::oauth::{
    JsonOAuthClient, JsonOAuthGrant, JsonOAuthGrantKey, JsonOAuthGrants, OAuthGrantUuid,
};
#[cfg(feature = "plus")]
pub use user::provider::{
    JsonLinkedAccount, JsonProviderFinish, JsonProviderInbox, JsonProviderSignIn,
    JsonProviderStart, SignInProvider,
};
pub use user::{
    JsonPubUser, JsonUpdateUser, JsonUser, JsonUsers, UserResourceId, UserSlug, UserUuid,
    digest::AlertDigest,
    email_change::{JsonEmailChange, JsonEmailChangeSecret},
    key::{
        JsonNewUserKey, JsonUpdateUserKey, JsonUserKey, JsonUserKeyCreated, JsonUserKeys,
        UserKeyUuid,
    },
    session::{JsonSession, SessionMethod, SessionUuid},
    sign_in::{
        JsonEmailResend, JsonEmailSignIn, JsonFreshSignIn, JsonProved, JsonSignInAs,
        JsonSignInCode, JsonSignInEmail, JsonSignInLink, JsonSignedIn, PendingSignInUuid,
        SignInRefusal, TRIES_LEFT,
    },
    token::{JsonToken, JsonTokens, TokenUuid},
    unsubscribe::UnsubscribeScope,
    usage_alert::UsageAlert,
};

pub const BENCHER_API_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What a person gives their coding agent to set Bencher up, which the console fills in too.
///
/// It names the server by `{mcp}`, its MCP server, `{console}`, its console, and `{init}`, the
/// command that starts the setup there.
#[cfg(feature = "plus")]
pub const SETUP_PROMPT: &str = include_str!("../setup_prompt.txt");

pub use auth::{AUTHORIZATION, RELAY_CLIENT_IP, RELAY_SECRET, bearer_header, strip_bearer_token};

pub const BENCHER_CONSOLE_PORT: u16 = 3000;
pub const LOCALHOST_BENCHER_URL_STR: &str = "http://localhost:3000";
pub const DEVEL_BENCHER_URL_STR: &str = "https://dev.bencher.dev";
pub const PROD_BENCHER_URL_STR: &str = "https://bencher.dev";

/// Where to book a call about an Enterprise plan.
pub const BENCHER_CALENDLY_URL: &str = "https://calendly.com/bencher/demo";

#[cfg(debug_assertions)]
pub const BENCHER_URL_STR: &str = LOCALHOST_BENCHER_URL_STR;
#[cfg(not(debug_assertions))]
pub const BENCHER_URL_STR: &str = PROD_BENCHER_URL_STR;

#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static BENCHER_URL: LazyLock<url::Url> = LazyLock::new(|| {
    BENCHER_URL_STR
        .parse()
        .unwrap_or_else(|e| panic!("Failed to parse endpoint \"{BENCHER_URL_STR}\": {e}"))
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static DEVEL_BENCHER_URL: LazyLock<url::Url> = LazyLock::new(|| {
    DEVEL_BENCHER_URL_STR
        .parse()
        .unwrap_or_else(|e| panic!("Failed to parse endpoint \"{DEVEL_BENCHER_URL_STR}\": {e}"))
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static PROD_BENCHER_URL: LazyLock<url::Url> = LazyLock::new(|| {
    PROD_BENCHER_URL_STR
        .parse()
        .unwrap_or_else(|e| panic!("Failed to parse endpoint \"{PROD_BENCHER_URL_STR}\": {e}"))
});
#[cfg(feature = "plus")]
pub fn is_bencher_cloud(url: &url::Url) -> bool {
    // In production for Bencher Cloud, we will match against `BENCHER_URL`.
    *url == *BENCHER_URL
    // In the CI smoke tests, we will match against `DEVEL_BENCHER_URL`.
    || *url == *DEVEL_BENCHER_URL
    // When testing the production config locally, we will match against `PROD_BENCHER_URL`.
    || *url == *PROD_BENCHER_URL
}

// User Ports (1024-49151)
// https://www.iana.org/assignments/service-names-port-numbers/service-names-port-numbers.xhtml?search=6610
pub const BENCHER_API_PORT: u16 = 6610;
pub const LOCALHOST_BENCHER_API_URL_STR: &str = "http://localhost:6610";
pub const DEV_BENCHER_API_URL_STR: &str = "https://dev.api.bencher.dev";
pub const TEST_BENCHER_API_URL_STR: &str = "https://test.api.bencher.dev";
pub const PROD_BENCHER_API_URL_STR: &str = "https://api.bencher.dev";

#[cfg(debug_assertions)]
pub const BENCHER_API_URL_STR: &str = LOCALHOST_BENCHER_API_URL_STR;
#[cfg(not(debug_assertions))]
pub const BENCHER_API_URL_STR: &str = PROD_BENCHER_API_URL_STR;

#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static BENCHER_API_URL: LazyLock<url::Url> = LazyLock::new(|| {
    BENCHER_API_URL_STR
        .parse()
        .unwrap_or_else(|e| panic!("Failed to parse endpoint \"{BENCHER_API_URL_STR}\": {e}"))
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static LOCALHOST_BENCHER_API_URL: LazyLock<url::Url> = LazyLock::new(|| {
    LOCALHOST_BENCHER_API_URL_STR.parse().unwrap_or_else(|e| {
        panic!("Failed to parse endpoint \"{LOCALHOST_BENCHER_API_URL_STR}\": {e}")
    })
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static DEV_BENCHER_API_URL: LazyLock<url::Url> = LazyLock::new(|| {
    DEV_BENCHER_API_URL_STR
        .parse()
        .unwrap_or_else(|e| panic!("Failed to parse endpoint \"{DEV_BENCHER_API_URL_STR}\": {e}"))
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static TEST_BENCHER_API_URL: LazyLock<url::Url> = LazyLock::new(|| {
    TEST_BENCHER_API_URL_STR
        .parse()
        .unwrap_or_else(|e| panic!("Failed to parse endpoint \"{TEST_BENCHER_API_URL_STR}\": {e}"))
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static PROD_BENCHER_API_URL: LazyLock<url::Url> = LazyLock::new(|| {
    PROD_BENCHER_API_URL_STR
        .parse()
        .unwrap_or_else(|e| panic!("Failed to parse endpoint \"{PROD_BENCHER_API_URL_STR}\": {e}"))
});

pub const LOCALHOST_BENCHER_REGISTRY_URL_STR: &str = "http://localhost:6610";
pub const DEV_BENCHER_REGISTRY_URL_STR: &str = "https://dev.registry.bencher.dev";
pub const TEST_BENCHER_REGISTRY_URL_STR: &str = "https://test.registry.bencher.dev";
pub const PROD_BENCHER_REGISTRY_URL_STR: &str = "https://registry.bencher.dev";

#[cfg(debug_assertions)]
pub const BENCHER_REGISTRY_URL_STR: &str = LOCALHOST_BENCHER_REGISTRY_URL_STR;
#[cfg(not(debug_assertions))]
pub const BENCHER_REGISTRY_URL_STR: &str = PROD_BENCHER_REGISTRY_URL_STR;

#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static BENCHER_REGISTRY_URL: LazyLock<url::Url> = LazyLock::new(|| {
    BENCHER_REGISTRY_URL_STR
        .parse()
        .unwrap_or_else(|e| panic!("Failed to parse endpoint \"{BENCHER_REGISTRY_URL_STR}\": {e}"))
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static LOCALHOST_BENCHER_REGISTRY_URL: LazyLock<url::Url> = LazyLock::new(|| {
    LOCALHOST_BENCHER_REGISTRY_URL_STR
        .parse()
        .unwrap_or_else(|e| {
            panic!("Failed to parse endpoint \"{LOCALHOST_BENCHER_REGISTRY_URL_STR}\": {e}")
        })
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static DEV_BENCHER_REGISTRY_URL: LazyLock<url::Url> = LazyLock::new(|| {
    DEV_BENCHER_REGISTRY_URL_STR.parse().unwrap_or_else(|e| {
        panic!("Failed to parse endpoint \"{DEV_BENCHER_REGISTRY_URL_STR}\": {e}")
    })
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static TEST_BENCHER_REGISTRY_URL: LazyLock<url::Url> = LazyLock::new(|| {
    TEST_BENCHER_REGISTRY_URL_STR.parse().unwrap_or_else(|e| {
        panic!("Failed to parse endpoint \"{TEST_BENCHER_REGISTRY_URL_STR}\": {e}")
    })
});
#[expect(clippy::panic, reason = "infallible parse of known URL")]
pub static PROD_BENCHER_REGISTRY_URL: LazyLock<url::Url> = LazyLock::new(|| {
    PROD_BENCHER_REGISTRY_URL_STR.parse().unwrap_or_else(|e| {
        panic!("Failed to parse endpoint \"{PROD_BENCHER_REGISTRY_URL_STR}\": {e}")
    })
});

/// Maximum number of entrypoint arguments in a job config.
pub const MAX_ENTRYPOINT_LEN: usize = 64;
/// Maximum number of cmd arguments in a job config.
pub const MAX_CMD_LEN: usize = 64;
/// Maximum number of file paths in a job config.
pub const MAX_FILE_PATHS_LEN: usize = 255;
/// Maximum number of environment variables in a job config.
pub const MAX_ENV_LEN: usize = 255;
/// Maximum number of bytes in a new job's image, entrypoint, cmd, file paths, and environment
/// variables, with their names, together.
pub const MAX_NEW_JOB_BYTES: usize = 1 << 18;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[expect(
    clippy::empty_structs_with_brackets,
    reason = "serde maps a unit struct to null, not an empty object"
)]
pub struct JsonAny {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUuids(pub Vec<JsonUuid>);

crate::from_vec!(JsonUuids[JsonUuid]);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUuid {
    pub uuid: uuid::Uuid,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonAllowed {
    pub allowed: bool,
}

pub fn sanitize_json<T>(json: &T) -> serde_json::Value
where
    T: Clone + Serialize + Sanitize,
{
    if cfg!(debug_assertions) {
        serde_json::json!(json)
    } else {
        let mut sanitized = json.clone();
        sanitized.sanitize();
        serde_json::json!(sanitized)
    }
}

#[macro_export]
macro_rules! from_vec {
    ($list:ty[$single:ty]) => {
        impl From<Vec<$single>> for $list {
            fn from(vector: Vec<$single>) -> Self {
                Self(vector)
            }
        }

        impl From<$list> for Vec<$single> {
            fn from(list: $list) -> Self {
                list.0
            }
        }

        impl FromIterator<$single> for $list {
            fn from_iter<I: IntoIterator<Item = $single>>(iter: I) -> Self {
                Self(iter.into_iter().collect())
            }
        }
    };
}
