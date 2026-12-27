use bencher_json::{Boundary, BoundaryUuid, project::boundary::JsonBoundary};

use crate::{
    macros::fn_get::{fn_get, fn_get_id, fn_get_uuid},
    model::project::metric::MetricId,
    schema::boundary as boundary_table,
};

use super::{ThresholdId, model::ModelId};

crate::macros::typed_id::typed_id!(BoundaryId);

#[derive(Clone, diesel::Queryable, diesel::Selectable)]
#[diesel(table_name = boundary_table)]
pub struct QueryBoundary {
    pub id: BoundaryId,
    pub uuid: BoundaryUuid,
    pub metric_id: MetricId,
    pub threshold_id: ThresholdId,
    pub model_id: ModelId,
    pub baseline: Option<f64>,
    pub lower_limit: Option<f64>,
    /// The level the lower side was tested at, where a family corrected it.
    pub lower_level: Option<Boundary>,
    pub upper_limit: Option<f64>,
    /// The level the upper side was tested at, where a family corrected it.
    pub upper_level: Option<Boundary>,
}

impl QueryBoundary {
    fn_get!(boundary, BoundaryId);
    fn_get_id!(boundary, BoundaryId, BoundaryUuid);
    fn_get_uuid!(boundary, BoundaryId, BoundaryUuid);

    pub fn into_json(self) -> JsonBoundary {
        JsonBoundary {
            baseline: self.baseline.map(Into::into),
            lower_limit: self.lower_limit.map(Into::into),
            upper_limit: self.upper_limit.map(Into::into),
        }
    }
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = boundary_table)]
pub struct InsertBoundary {
    pub uuid: BoundaryUuid,
    pub metric_id: MetricId,
    pub threshold_id: ThresholdId,
    pub model_id: ModelId,
    pub baseline: Option<f64>,
    pub lower_limit: Option<f64>,
    /// The level the lower side was tested at, where a family corrected it.
    pub lower_level: Option<Boundary>,
    pub upper_limit: Option<f64>,
    /// The level the upper side was tested at, where a family corrected it.
    pub upper_level: Option<Boundary>,
}
