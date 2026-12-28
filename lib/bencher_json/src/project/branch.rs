use std::sync::LazyLock;

use bencher_valid::{BranchName, DateTime, GitHash, NameId, ResourceId};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::head::HeadIdempotencyKey;
use crate::{JsonHead, ProjectUuid};

pub const START_POINT_MAX_VERSIONS: u32 = 64;

pub const BRANCH_MAIN_STR: &str = "main";
#[expect(clippy::expect_used, reason = "infallible parse of known value")]
pub static DEFAULT_BRANCH: LazyLock<BranchNameId> = LazyLock::new(|| {
    BRANCH_MAIN_STR
        .parse()
        .expect("Failed to parse branch name.")
});
#[expect(clippy::expect_used, reason = "infallible parse of known value")]
static BRANCH_MAIN: LazyLock<BranchName> = LazyLock::new(|| {
    BRANCH_MAIN_STR
        .parse()
        .expect("Failed to parse branch name.")
});
#[expect(clippy::expect_used, reason = "infallible parse of known value")]
static BRANCH_MAIN_SLUG: LazyLock<Option<BranchSlug>> = LazyLock::new(|| {
    Some(
        BRANCH_MAIN_STR
            .parse()
            .expect("Failed to parse branch slug."),
    )
});

crate::typed_uuid::typed_uuid!(BranchUuid);
crate::typed_slug::typed_slug!(BranchSlug, BranchName);

/// An branch UUID or slug.
#[typeshare::typeshare]
pub type BranchResourceId = ResourceId<BranchUuid, BranchSlug>;

/// A branch UUID, slug, or name.
#[typeshare::typeshare]
pub type BranchNameId = NameId<BranchUuid, BranchSlug, BranchName>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewBranch {
    /// The name of the branch.
    /// Maximum length is 256 characters.
    pub name: BranchName,
    /// The preferred slug for the branch.
    /// If not provided, the slug will be generated from the name.
    /// If the provided or generated slug is already in use, a unique slug will be generated.
    /// Maximum length is 64 characters.
    pub slug: Option<BranchSlug>,
    /// The start point for the new branch.
    /// Historical branch versions from the start point branch will be shallow copied over to the new branch head.
    /// That is, historical metrics data for the start point branch will appear in queries for the new branch.
    /// For example, pull request branches often use their base branch as their start point branch.
    /// After the new branch is created, it is not kept in sync with the start point branch.
    /// If not provided, the new branch will have no historical data.
    pub start_point: Option<JsonNewStartPoint>,
}

impl JsonNewBranch {
    pub fn main() -> Self {
        Self {
            name: BRANCH_MAIN.clone(),
            slug: BRANCH_MAIN_SLUG.clone(),
            start_point: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewStartPoint {
    /// The UUID, slug, or name of the branch to use as the start point.
    pub branch: BranchNameId,
    /// The full `git` hash of the branch to use as the start point.
    /// Requires the `branch` field to be set.
    pub hash: Option<GitHash>,
    /// The maximum number of historical branch versions to include.
    /// Versions beyond this number will be omitted.
    /// The default is 64.
    /// Requires the `branch` field to be set.
    pub max_versions: Option<u32>,
    /// If set to `true`, the thresholds from the start point branch will be deep copied to the new branch.
    /// This can be useful for pull request branches that should have the same thresholds as their target branch.
    /// Requires the `branch` field to be set.
    pub clone_thresholds: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonBranches(pub Vec<JsonBranch>);

crate::from_vec!(JsonBranches[JsonBranch]);

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonBranch {
    pub uuid: BranchUuid,
    pub project: ProjectUuid,
    pub name: BranchName,
    pub slug: BranchSlug,
    pub head: JsonHead,
    pub created: DateTime,
    pub modified: DateTime,
    pub archived: Option<DateTime>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUpdateBranch {
    /// The new name of the branch.
    /// Maximum length is 256 characters.
    pub name: Option<BranchName>,
    /// The preferred new slug for the branch.
    /// Maximum length is 64 characters.
    pub slug: Option<BranchSlug>,
    /// The new start point for the branch.
    pub start_point: Option<JsonUpdateStartPoint>,
    /// Set whether the branch is archived.
    pub archived: Option<bool>,
}

impl JsonUpdateBranch {
    pub fn is_rename(&self) -> bool {
        let Self {
            name,
            slug,
            start_point: _,
            archived: _,
        } = self;
        name.is_some() || slug.is_some()
    }

    /// Whether the update archives the branch and changes nothing else of it.
    pub fn is_archive_only(&self) -> bool {
        let Self {
            name,
            slug,
            start_point,
            archived,
        } = self;
        name.is_none() && slug.is_none() && start_point.is_none() && *archived == Some(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUpdateStartPoint {
    /// The UUID, slug, or name of the branch to use as the start point.
    pub branch: Option<BranchNameId>,
    /// The full git hash of the branch to use as the start point.
    /// Requires the `branch` field to be set.
    pub hash: Option<GitHash>,
    /// The maximum number of historical branch versions to include.
    /// Versions beyond this number will be omitted.
    /// The default is 64.
    /// Requires the `branch` field to be set.
    pub max_versions: Option<u32>,
    /// If set to `true`, the thresholds from the start point branch will be deep copied to the branch.
    /// This can be useful for pull request branches that should have the same thresholds as their target branch.
    /// Requires the `branch` field to be set.
    pub clone_thresholds: Option<bool>,
    /// Reset the branch head to an empty state.
    /// If the start point `branch` is specified, the new branch head will begin at that start point.
    /// Otherwise, the branch head will be reset to an empty state.
    pub reset: Option<bool>,
    /// An idempotency key for the reset, which applies only when `reset` is `true`.
    /// If a head of the branch already holds the same key, that head is used instead of resetting the branch again,
    /// even if the start point has changed.
    /// Otherwise, the new branch head holds the key.
    /// For example, all of the jobs in one CI run can share one branch head by sending the same key.
    pub idempotency_key: Option<HeadIdempotencyKey>,
}

impl From<JsonUpdateStartPoint> for Option<JsonNewStartPoint> {
    fn from(start_point: JsonUpdateStartPoint) -> Self {
        let JsonUpdateStartPoint {
            branch,
            hash,
            max_versions,
            clone_thresholds,
            // We don't care about the reset field since it is a new start point anyway.
            reset: _,
            idempotency_key: _,
        } = start_point;
        Some(JsonNewStartPoint {
            // The branch field is required for a new start point.
            branch: branch?,
            hash,
            max_versions,
            clone_thresholds,
        })
    }
}
