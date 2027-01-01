#[cfg(feature = "server")]
use regex as _;
#[cfg(all(feature = "client", not(feature = "plus")))]
use regex_lite as _;
#[cfg(all(feature = "server", not(feature = "plus")))]
use subtle as _;
#[cfg(test)]
use wasm_bindgen_test as _;

mod benchmark_name;
mod benchmark_prefix;
mod bmf_version;
mod branch_name;
mod commit_title;
mod date_time;
mod email;
mod error;
mod expression;
mod git_hash;
mod hour;
#[cfg(feature = "plus")]
mod image_digest;
mod index;
mod jwt;
pub mod keys;
mod metric_name;
mod model;
mod name_id;
mod non_empty;
mod parameter;
mod plus;
mod pull_request_number;
mod resource_id;
mod resource_name;
mod scale;
mod search;
mod secret;
mod slug;
mod time_zone;
mod units;
mod url;
mod user_name;
mod variable_name;
mod wasm;

pub use crate::git_hash::GitHash;
#[cfg(feature = "plus")]
pub use crate::image_digest::ImageDigest;
pub use crate::slug::{BASE_36, Slug};
pub use crate::url::{Url, sanitize_url, without_credentials};
pub use benchmark_name::BenchmarkName;
pub use benchmark_prefix::BenchmarkPrefix;
pub use bmf_version::{ACCEPTED_BMF_VERSIONS, BmfVersion, is_valid_bmf_version};
pub use branch_name::BranchName;
pub use commit_title::CommitTitle;
pub use date_time::{DateTime, DateTimeMillis};
pub use email::{Email, EmailHash};
pub use error::ValidError;
pub use expression::{Expression, ExpressionError};
pub use hour::Hour;
pub use index::Index;
pub use jwt::Jwt;
pub use keys::{
    BencherKey, BindingSecret, BindingSecretHash, EmailChangeSecret, EmailChangeSecretHash,
    InviteSecret, InviteSecretHash, JwtHash, LinkSecret, LinkSecretHash, ProjectKey,
    ProjectKeyHash, SessionToken, SessionTokenHash, SignInCode, SignInCodeHash, UserKey,
    UserKeyHash,
};
pub use metric_name::MetricName;
pub use model::{
    Model,
    boundary::{Boundary, CdfBoundary, IqrBoundary, PercentageBoundary},
    confirmations::Confirmations,
    model_test::{ModelSlot, ModelTest},
    sample_size::SampleSize,
    significance::Significance,
    window::Window,
};
pub use name_id::NameId;
pub use non_empty::NonEmpty;
pub use parameter::{ParameterKey, ParameterValue};
#[cfg(feature = "plus")]
pub use plus::{
    Architecture, ArtifactDigest, ArtifactKind, ArtifactPath, ArtifactSize, CardBrand, CardCvc,
    CardNumber, CiId, CiToken, CiTokenHash, Cpu, Disk, Entitlements, ExpirationMonth,
    ExpirationYear, GitHubActionsIssuer, GitHubAppSlug, GitHubCheckRunId, GitHubInstallationId,
    GitHubInstallationPermission, GitHubIssueNumber, GitHubOwnerId, GitHubRepositoryId,
    GitHubRepositoryName, GracePeriod, HeartbeatTimeout, ImageReference, LastFour, LicensedPlanId,
    Memory, MeteredPlanId, OAuthAccessToken, OAuthClientId, OAuthCode, OAuthCodeChallenge,
    OAuthCodeHash, OAuthCodeVerifier, OAuthDevice, OAuthIssuer, OAuthMaxAge, OAuthNonce,
    OAuthRedirectUri, OAuthRefreshToken, OAuthRequestState, OAuthResource, OAuthScope, OAuthScopes,
    OAuthTokenHash, OperatingSystem, PkceVerifier, PlanLevel, PlanStatus, PollTimeout,
    ProviderAccountId, ProviderNonce, ProviderState, ProviderStateHash, RepositoryKey,
    RepositoryUrl, RunnerKey, RunnerKeyHash, Sandbox, SetupAgent, SetupDirectory, SetupRemoteName,
    Sha256, Timeout, UpdateChannel, app_line, github_actions_audience, is_visible, setup_line,
};
pub use pull_request_number::PullRequestNumber;
pub use resource_id::{IntoResourceId, ResourceId};
pub use resource_name::ResourceName;
pub use scale::{Extent, Scale, ScaleError, ScaleStep};
pub use search::Search;
pub use secret::Secret;
pub use time_zone::TimeZone;
pub use units::{
    BITS_PER_SECOND, BUILT_IN_UNITS, BYTES, BYTES_PER_SECOND, CHARACTERS_PER_SECOND,
    CYCLES_PER_SECOND, DECIBELS, NANOSECONDS, OPERATIONS_PER_SECOND, PERCENTAGE, SECONDS, Units,
};
pub use user_name::UserName;
pub use variable_name::VariableName;

const MAX_LEN: usize = 64;

fn is_valid_non_empty(input: &str) -> bool {
    !input.is_empty() && input == input.trim()
}

fn is_valid_len(input: &str) -> bool {
    is_valid_non_empty(input) && input.len() <= MAX_LEN
}

pub trait Sanitize {
    fn sanitize(&mut self);
}

impl<T> Sanitize for Option<T>
where
    T: Sanitize,
{
    fn sanitize(&mut self) {
        if let Some(inner) = self {
            inner.sanitize();
        }
    }
}

#[cfg(feature = "db")]
macro_rules! typed_string {
    ($name:ident) => {
        impl<DB> diesel::serialize::ToSql<diesel::sql_types::Text, DB> for $name
        where
            DB: diesel::backend::Backend,
            for<'a> String: diesel::serialize::ToSql<diesel::sql_types::Text, DB>
                + Into<
                    <DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer,
                >,
        {
            fn to_sql<'b>(
                &'b self,
                out: &mut diesel::serialize::Output<'b, '_, DB>,
            ) -> diesel::serialize::Result {
                out.set_value(self.to_string());
                Ok(diesel::serialize::IsNull::No)
            }
        }

        impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Text, DB> for $name
        where
            DB: diesel::backend::Backend,
            String: diesel::deserialize::FromSql<diesel::sql_types::Text, DB>,
        {
            fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
                String::from_sql(bytes)?
                    .as_str()
                    .parse()
                    .map_err(Into::into)
            }
        }
    };
}

#[cfg(feature = "db")]
pub(crate) use typed_string;

#[cfg(test)]
pub mod tests {

    use super::is_valid_len;
    use pretty_assertions::assert_eq;

    pub const LEN_0_STR: &str = "";
    const LEN_1_STR: &str = "0";
    const LEN_2_STR: &str = "01";
    const LEN_3_STR: &str = "012";
    pub const LEN_64_STR: &str = "0123456789012345678901234567890123456789012345678901234567890123";
    pub const LEN_65_STR: &str =
        "01234567890123456789012345678901234567890123456789012345678901234";

    const PRE_SPACE_STR: &str = " 0123";
    const POST_SPACE_STR: &str = "0123 ";
    const BOTH_SPACE_STR: &str = " 0123 ";
    const INNER_SPACE_STR: &str = "01 23";

    #[test]
    fn is_valid_len_true() {
        for value in [LEN_1_STR, LEN_2_STR, LEN_3_STR, LEN_64_STR, INNER_SPACE_STR] {
            assert_eq!(true, is_valid_len(value), "{value}");
        }
    }

    #[test]
    fn is_valid_len_false() {
        for value in [
            LEN_0_STR,
            LEN_65_STR,
            PRE_SPACE_STR,
            POST_SPACE_STR,
            BOTH_SPACE_STR,
        ] {
            assert_eq!(false, is_valid_len(value), "{value}");
        }
    }
}
