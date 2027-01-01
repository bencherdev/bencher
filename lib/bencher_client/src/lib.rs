mod codegen {
    #![expect(
        unused_qualifications,
        clippy::all,
        clippy::pedantic,
        clippy::restriction,
        reason = "auto-generated code from OpenAPI spec"
    )]
    include!(concat!(env!("OUT_DIR"), "/codegen.rs"));
}
mod client;
mod tls;

pub use bencher_json as json;
pub use client::{
    BencherClient, BencherClientBuilder, ClientError, ErrorResponse, api_answer, is_gateway_error,
    printable,
};
pub use codegen::*;

pub const SSL_CLIENT_CERT: &str = "SSL_CLIENT_CERT";

macro_rules! from_client {
    ($($name:ident),*) => {
        $(
            impl From<bencher_json::$name> for types::$name  {
                fn from(json: bencher_json::$name) -> Self {
                    Self(json.into())
                }
            }
        )*
    };
}

from_client!(
    RunContext,
    BenchmarkName,
    BenchmarkPrefix,
    BmfVersion,
    Boundary,
    BranchName,
    Confirmations,
    Email,
    GitHash,
    Hour,
    Index,
    Iteration,
    Jwt,
    MetricName,
    NonEmpty,
    ResourceName,
    SampleSize,
    Significance,
    Slug,
    TimeZone,
    Url,
    UserName,
    Window
);

impl From<bencher_json::AlertDigest> for types::AlertDigest {
    fn from(digest: bencher_json::AlertDigest) -> Self {
        match digest {
            bencher_json::AlertDigest::Daily => Self::Daily,
            bencher_json::AlertDigest::Never => Self::Never,
        }
    }
}

impl From<bencher_json::UsageAlert> for types::UsageAlert {
    fn from(usage_alert: bencher_json::UsageAlert) -> Self {
        match usage_alert {
            bencher_json::UsageAlert::Immediate => Self::Immediate,
            bencher_json::UsageAlert::Never => Self::Never,
        }
    }
}

#[cfg(feature = "plus")]
impl From<bencher_json::JsonBareMetalAlert> for types::JsonBareMetalAlert {
    fn from(alert: bencher_json::JsonBareMetalAlert) -> Self {
        match alert {
            bencher_json::JsonBareMetalAlert::Tier => Self::Tier,
            bencher_json::JsonBareMetalAlert::Amount(amount) => {
                Self::Amount(types::BareMetalAmount(amount.into()))
            },
            bencher_json::JsonBareMetalAlert::Never => Self::Never,
        }
    }
}

impl From<bencher_json::MeasureBetter> for types::MeasureBetter {
    fn from(better: bencher_json::MeasureBetter) -> Self {
        match better {
            bencher_json::MeasureBetter::Lower => Self::Lower,
            bencher_json::MeasureBetter::Higher => Self::Higher,
        }
    }
}

impl From<bencher_json::Scale> for types::Scale {
    fn from(scale: bencher_json::Scale) -> Self {
        Self(
            Vec::from(scale)
                .into_iter()
                .map(
                    |bencher_json::ScaleStep { factor, units }| types::ScaleStep {
                        factor: factor.into(),
                        units: units.into(),
                    },
                )
                .collect(),
        )
    }
}

from_client!(
    OrganizationUuid,
    ProjectUuid,
    ProjectKeyUuid,
    ReportUuid,
    PlotUuid,
    BranchUuid,
    HeadUuid,
    TestbedUuid,
    BenchmarkUuid,
    MeasureUuid,
    MetricUuid,
    ThresholdUuid,
    ModelUuid,
    AlertUuid,
    UserUuid,
    UserKeyUuid,
    TokenUuid
);

#[cfg(feature = "plus")]
from_client!(
    ChangepointUuid,
    SsoUuid,
    RunnerUuid,
    SpecUuid,
    Entitlements,
    ExpirationMonth,
    ExpirationYear,
    GitHubRepositoryId,
    RepositoryUrl,
    ImageReference,
    JobUuid,
    Timeout,
    ArtifactUuid,
    ArtifactPath
);

impl From<bencher_json::ModelTest> for types::ModelTest {
    fn from(test: bencher_json::ModelTest) -> Self {
        match test {
            bencher_json::ModelTest::Static => Self::Static,
            bencher_json::ModelTest::Percentage => Self::Percentage,
            bencher_json::ModelTest::ZScore => Self::ZScore,
            bencher_json::ModelTest::TTest => Self::TTest,
            bencher_json::ModelTest::LogNormal => Self::LogNormal,
            bencher_json::ModelTest::Iqr => Self::Iqr,
            bencher_json::ModelTest::DeltaIqr => Self::DeltaIqr,
            bencher_json::ModelTest::Changepoint => Self::Changepoint,
        }
    }
}

#[cfg(feature = "plus")]
impl From<bencher_json::OperatingSystem> for types::OperatingSystem {
    fn from(os: bencher_json::OperatingSystem) -> Self {
        match os {
            bencher_json::OperatingSystem::Linux => Self::Linux,
            bencher_json::OperatingSystem::Macos => Self::Macos,
            bencher_json::OperatingSystem::Windows => Self::Windows,
        }
    }
}

#[cfg(feature = "plus")]
impl From<bencher_json::Architecture> for types::Architecture {
    fn from(arch: bencher_json::Architecture) -> Self {
        match arch {
            bencher_json::Architecture::X86_64 => Self::X8664,
            bencher_json::Architecture::Aarch64 => Self::Aarch64,
        }
    }
}

#[cfg(feature = "plus")]
impl From<bencher_json::Sandbox> for types::Sandbox {
    fn from(sandbox: bencher_json::Sandbox) -> Self {
        match sandbox {
            bencher_json::Sandbox::Firecracker => Self::Firecracker,
        }
    }
}

/// This type allows for forwards compatibility with the API response types.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct JsonValue(pub serde_json::Value);

impl From<JsonValue> for serde_json::Value {
    fn from(json: JsonValue) -> Self {
        json.0
    }
}

impl From<()> for JsonValue {
    fn from(json: ()) -> Self {
        Self(serde_json::json!(json))
    }
}

// This is a bit of a kludge, but it should always work!
macro_rules! try_from_client {
    ($($name:ident),*) => {
        $(
            impl From<types::$name> for JsonValue  {
                fn from(json: types::$name) -> Self {
                    Self(serde_json::json!(json))
                }
            }

            impl TryFrom<types::$name> for bencher_json::$name  {
                type Error = serde_json::Error;

                fn try_from(json: types::$name) -> Result<Self, Self::Error> {
                    serde_json::from_value::<Self>(serde_json::json!(json))
                }
            }
        )*
    };
}

try_from_client!(
    JsonOrganizations,
    JsonOrganization,
    JsonMembers,
    JsonMember,
    JsonAllowed,
    JsonProjects,
    JsonProject,
    JsonProjectKeys,
    JsonProjectKey,
    JsonProjectKeyCreated,
    JsonReports,
    JsonReport,
    JsonPerf,
    JsonPlots,
    JsonPlot,
    JsonBranches,
    JsonBranch,
    JsonBenchmarks,
    JsonBenchmark,
    JsonTestbeds,
    JsonTestbed,
    JsonMeasures,
    JsonMeasure,
    JsonOneMetric,
    JsonThresholds,
    JsonThreshold,
    JsonModel,
    JsonAlerts,
    JsonAlert,
    JsonUsers,
    JsonUser,
    JsonPubUser,
    JsonTokens,
    JsonToken,
    JsonUserKeys,
    JsonUserKey,
    JsonUserKeyCreated,
    JsonAuthAck,
    JsonConfig,
    JsonConsole,
    JsonApiVersion,
    JsonOpenApiSpec
);

#[cfg(feature = "plus")]
try_from_client!(
    JsonChangepoints,
    JsonChangepoint,
    JsonCiTokenCreated,
    JsonOAuth,
    JsonPlan,
    JsonProjectSetup,
    JsonProjectSteps,
    JsonRegistryCredential,
    JsonSetups,
    JsonSsos,
    JsonSso,
    JsonUsage,
    JsonServerStats,
    JsonRunners,
    JsonRunner,
    JsonRunnerKey,
    JsonSpecs,
    JsonSpec,
    JsonJobs,
    JsonJob,
    JsonArtifactUpload,
    JsonArtifact
);

impl From<bencher_json::DateTimeMillis> for types::DateTimeMillis {
    fn from(date_time: bencher_json::DateTimeMillis) -> Self {
        Self(types::TimestampMillis(date_time.into()))
    }
}

macro_rules! into_uuids {
    ($($list:ident[$name:ident]),*) => {
        $(
            impl TryFrom<types::$list> for bencher_json::JsonUuids {
                type Error = serde_json::Error;

                fn try_from(list: types::$list) -> Result<Self, Self::Error> {
                    Ok(Self(list.0.into_iter().map(
                        |json|  {
                            let types::$name { uuid, .. } = json;
                            bencher_json::JsonUuid {
                                uuid: uuid.into(),
                            }
                        }).collect()
                    ))
                }
            }
        )*
    };
}

into_uuids!(
    JsonOrganizations[JsonOrganization],
    JsonMembers[JsonMember],
    JsonProjects[JsonProject],
    JsonReports[JsonReport],
    JsonPlots[JsonPlot],
    JsonBranches[JsonBranch],
    JsonTestbeds[JsonTestbed],
    JsonBenchmarks[JsonBenchmark],
    JsonMeasures[JsonMeasure],
    JsonThresholds[JsonThreshold],
    JsonAlerts[JsonAlert]
);

#[cfg(feature = "plus")]
into_uuids!(
    JsonSsos[JsonSso],
    JsonRunners[JsonRunner],
    JsonSpecs[JsonSpec]
);

macro_rules! into_uuid {
    ($($name:ident),*) => {
        $(
            impl TryFrom<types::$name> for bencher_json::JsonUuid {
                type Error = serde_json::Error;

                fn try_from(json: types::$name) -> Result<Self, Self::Error> {
                    let types::$name { uuid, .. } = json;
                    Ok(bencher_json::JsonUuid {
                        uuid: uuid.into(),
                    })
                }
            }
        )*
    };
}

into_uuid!(
    JsonOrganization,
    JsonMember,
    JsonProject,
    JsonReport,
    JsonPlot,
    JsonBranch,
    JsonTestbed,
    JsonBenchmark,
    JsonMeasure,
    JsonThreshold,
    JsonModel,
    JsonAlert
);

#[cfg(feature = "plus")]
into_uuid!(JsonSso, JsonRunner, JsonSpec);

macro_rules! from_slug {
    ($($name:ident),*) => {
        $(
            impl From<bencher_json::$name> for types::$name  {
                fn from(json: bencher_json::$name) -> Self {
                    Self(bencher_json::Slug::from(json).into())
                }
            }
        )*
    };
}

from_slug!(
    OrganizationSlug,
    ProjectSlug,
    BranchSlug,
    TestbedSlug,
    BenchmarkSlug,
    MeasureSlug,
    UserSlug
);

#[cfg(feature = "plus")]
from_slug!(RunnerSlug, SpecSlug);

macro_rules! from_resource_id {
    ($($from:ident),*) => {
        $(
            impl From<bencher_json::$from> for types::ResourceId {
                fn from(json: bencher_json::$from) -> Self {
                    types::Slug::from(match json {
                        bencher_json::$from::Uuid(uuid) => uuid.to_string(),
                        bencher_json::$from::Slug(slug) => slug.to_string(),
                    }).into()
                }
            }
        )*
    };
}

from_resource_id!(
    OrganizationResourceId,
    ProjectResourceId,
    BranchResourceId,
    TestbedResourceId,
    BenchmarkResourceId,
    MeasureResourceId,
    UserResourceId
);

#[cfg(feature = "plus")]
from_resource_id!(RunnerResourceId, SpecResourceId);

macro_rules! from_name_id {
    ($($from:ident),*) => {
        $(
            impl From<bencher_json::$from> for types::NameId {
                fn from(json: bencher_json::$from) -> Self {
                    match json {
                        bencher_json::$from::Uuid(uuid) => uuid.to_string(),
                        bencher_json::$from::Slug(slug) => slug.to_string(),
                        bencher_json::$from::Name(name) => name.to_string(),
                    }.into()
                }
            }
        )*
    };
}

from_name_id!(BranchNameId, TestbedNameId, BenchmarkNameId, MeasureNameId);
