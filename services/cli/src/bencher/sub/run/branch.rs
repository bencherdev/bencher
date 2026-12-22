use bencher_json::{BranchNameId, GitHash, HeadIdempotencyKey};

use super::ci::run_attempt_key;
use crate::{
    bencher::sub::project::branch::start_point::{StartPoint, reset_idempotency_key},
    parser::run::CliRunBranch,
};

#[expect(
    clippy::struct_field_names,
    reason = "branch field matches the struct name"
)]
#[derive(Debug, Clone)]
pub struct Branch {
    branch: Option<BranchNameId>,
    hash: Option<GitHash>,
    start_point: StartPoint,
}

#[derive(thiserror::Error, Debug)]
pub enum BranchError {
    #[error("Failed to parse UUID, slug, or name for the branch: {0}")]
    ParseBranch(bencher_json::ValidError),
}

impl BranchError {
    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::CliErrorCode;

        use crate::code::CliCode;
        match self {
            Self::ParseBranch(..) => CliCode::Cli(CliErrorCode::DimensionInvalid),
        }
    }
}

impl TryFrom<CliRunBranch> for Branch {
    type Error = BranchError;

    fn try_from(run_branch: CliRunBranch) -> Result<Self, Self::Error> {
        let CliRunBranch {
            branch,
            hash,
            start_point,
            start_point_hash,
            start_point_max_versions,
            start_point_clone_thresholds,
            start_point_reset,
            start_point_idempotency_key,
            deprecated: _,
        } = run_branch;
        let idempotency_key = reset_idempotency_key(
            start_point_reset,
            start_point_idempotency_key.as_deref(),
            run_attempt_key().as_deref(),
        );
        let start_point = map_start_point(
            start_point,
            start_point_hash,
            start_point_max_versions,
            start_point_clone_thresholds,
            start_point_reset,
            idempotency_key,
        );
        Ok(Self {
            branch,
            hash,
            start_point,
        })
    }
}

fn map_start_point(
    start_point: Option<String>,
    start_point_hash: Option<GitHash>,
    start_point_max_versions: u32,
    start_point_clone_thresholds: bool,
    start_point_reset: bool,
    idempotency_key: Option<HeadIdempotencyKey>,
) -> StartPoint {
    let branch = start_point.and_then(|b| {
        // This allows for "continue on empty" semantics for the branch start point.
        b.parse().ok()
    });
    StartPoint {
        branch,
        hash: start_point_hash,
        max_versions: start_point_max_versions,
        clone_thresholds: start_point_clone_thresholds,
        reset: start_point_reset,
        idempotency_key,
    }
}

impl From<Branch>
    for (
        Option<bencher_client::types::NameId>,
        Option<bencher_client::types::GitHash>,
        Option<bencher_client::types::JsonUpdateStartPoint>,
    )
{
    fn from(branch: Branch) -> Self {
        let name = branch.branch.map(Into::into);
        let hash = branch.hash.map(Into::into);
        let start_point = branch.start_point.into();
        (name, hash, start_point)
    }
}
