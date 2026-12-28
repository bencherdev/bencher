use bencher_json::{
    DateTime, JsonMeasure, JsonNewMeasure, MeasureBetter, MeasureNameId, MeasureSlug, NameId,
    ResourceName, Scale, ScaleError,
    project::measure::{
        JsonMeasurePatch, JsonMeasurePatchBothNull, JsonMeasurePatchNull,
        JsonMeasurePatchScaleNull, JsonUpdateMeasure, MeasureUuid,
        built_in::{self, BuiltInMeasure},
    },
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::HttpError;

use crate::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{
        BencherResource, ErrorCode, InsertRefusal, api_error, assert_parentage,
        resource_conflict_err, resource_not_found_err, resource_write_err, touched,
    },
    macros::{
        fn_get::{fn_from_uuid, fn_get, fn_get_id, fn_get_uuid},
        name_id::{fn_eq_name_id, fn_from_name_id},
        resource_id::{fn_eq_resource_id, fn_from_resource_id},
        slug::ok_slug,
        sql::last_insert_rowid,
    },
    model::project::QueryProject,
    schema::{self, measure as measure_table},
    write_conn, write_transaction,
};

use super::{ProjectId, report::creations::ReportCreations};

crate::macros::typed_id::typed_id!(MeasureId);

#[derive(
    Debug, Clone, diesel::Queryable, diesel::Identifiable, diesel::Associations, diesel::Selectable,
)]
#[diesel(table_name = measure_table)]
#[diesel(belongs_to(QueryProject, foreign_key = project_id))]
pub struct QueryMeasure {
    pub id: MeasureId,
    pub uuid: MeasureUuid,
    pub project_id: ProjectId,
    pub name: ResourceName,
    pub slug: MeasureSlug,
    pub units: ResourceName,
    pub scale: Scale,
    pub better: Option<MeasureBetter>,
    pub created: DateTime,
    pub modified: DateTime,
    pub archived: Option<DateTime>,
}

impl QueryMeasure {
    fn_eq_resource_id!(measure, MeasureResourceId);
    fn_from_resource_id!(project_id, ProjectId, measure, Measure, MeasureResourceId);

    fn_eq_name_id!(ResourceName, measure, MeasureNameId);
    fn_from_name_id!(measure, Measure, MeasureNameId);

    fn_get!(measure, MeasureId);
    fn_get_id!(measure, MeasureId, MeasureUuid);
    fn_get_uuid!(measure, MeasureId, MeasureUuid);
    fn_from_uuid!(project_id, ProjectId, measure, MeasureUuid, Measure);

    pub async fn get_or_create(
        context: &ApiContext,
        creations: &mut ReportCreations,
        measure: &MeasureNameId,
    ) -> Result<MeasureId, HttpError> {
        Self::get_or_create_with_units(context, creations, measure, None).await
    }

    /// [`Self::get_or_create`], creating a measure that is not built in with `units` when given,
    /// and giving `units` and their default scale to a measure that still has the generic unit.
    pub async fn get_or_create_with_units(
        context: &ApiContext,
        creations: &mut ReportCreations,
        measure: &MeasureNameId,
        units: Option<&ResourceName>,
    ) -> Result<MeasureId, HttpError> {
        let mut query_measure =
            Self::get_or_create_inner(context, creations, measure, units).await?;

        if query_measure.archived.is_some() {
            let update_measure = UpdateMeasure::unarchive();
            diesel::update(schema::measure::table.filter(schema::measure::id.eq(query_measure.id)))
                .set(&update_measure)
                .execute(write_conn!(context))
                .and_then(touched)
                .map_err(resource_write_err!(Measure, &query_measure))?;
            query_measure.archived = None;
        }

        let generic_unit = JsonNewMeasure::generic_unit();
        if let Some(units) = units
            && *units != generic_unit
            && query_measure.units == generic_unit
        {
            let update_measure = UpdateMeasure::units(units.clone());
            let conn = write_conn!(context);
            let given = diesel::update(
                schema::measure::table
                    .filter(schema::measure::id.eq(query_measure.id))
                    .filter(schema::measure::units.eq(&generic_unit)),
            )
            .set(&update_measure)
            .execute(conn)
            .map_err(resource_conflict_err!(Measure, &query_measure))?;
            if given == 0 {
                // Another request gave the measure its units first, or deleted it.
                Self::get(conn, query_measure.id)
                    .map_err(resource_not_found_err!(Measure, &query_measure))?;
            }
        }

        Ok(query_measure.id)
    }

    async fn get_or_create_inner(
        context: &ApiContext,
        creations: &mut ReportCreations,
        measure: &MeasureNameId,
        units: Option<&ResourceName>,
    ) -> Result<Self, HttpError> {
        let project_id = creations.project_id();
        let query_measure = Self::from_name_id(auth_conn!(context), project_id, measure);

        let http_error = match query_measure {
            Ok(measure) => return Ok(measure),
            Err(e) => e,
        };

        let Some(json_measure) = new_measure_with_units(measure, units) else {
            return Err(http_error);
        };

        #[cfg(feature = "plus")]
        creations.measure(context).await?;
        match Self::insert(context, project_id, json_measure).await {
            Ok(measure) => Ok(measure),
            Err(e) if crate::error::is_conflict(&e) => {
                // Another concurrent request created this measure — re-lookup
                Self::from_name_id(auth_conn!(context), project_id, measure)
                    .map_err(|_lookup_err| e)
            },
            Err(e) => Err(e),
        }
    }

    pub async fn create(
        context: &ApiContext,
        project_id: ProjectId,
        json_measure: JsonNewMeasure,
    ) -> Result<Self, HttpError> {
        if let Some(scale) = &json_measure.scale {
            scale
                .check(&json_measure.units)
                .map_err(|e| api_error(ErrorCode::InvalidBody, e))?;
        }
        #[cfg(feature = "plus")]
        InsertMeasure::rate_limit(context, project_id).await?;

        Self::insert(context, project_id, json_measure).await
    }

    async fn insert(
        context: &ApiContext,
        project_id: ProjectId,
        json_measure: JsonNewMeasure,
    ) -> Result<Self, HttpError> {
        let insert_measure =
            InsertMeasure::from_json(auth_conn!(context), project_id, json_measure);

        write_transaction!(context, |conn| {
            diesel::insert_into(schema::measure::table)
                .values(&insert_measure)
                .execute(conn)?;
            diesel::select(last_insert_rowid()).get_result(conn)
        })
        .map_err(resource_conflict_err!(Measure, &insert_measure))
        .map(|id| insert_measure.into_query(id))
    }

    /// Update the measure by the units it has when it is written, which its scale goes with.
    pub async fn update(
        &self,
        context: &ApiContext,
        json_measure: &JsonUpdateMeasure,
    ) -> Result<(), HttpError> {
        write_transaction!(context, |conn| {
            let units = schema::measure::table
                .filter(schema::measure::id.eq(self.id))
                .select(schema::measure::units)
                .first::<ResourceName>(conn)
                .map_err(resource_not_found_err!(Measure, self))
                .map_err(InsertRefusal::Refused)?;
            let update_measure = UpdateMeasure::new(&units, json_measure.clone())
                .map_err(|e| InsertRefusal::Refused(api_error(ErrorCode::InvalidBody, e)))?;
            diesel::update(schema::measure::table.filter(schema::measure::id.eq(self.id)))
                .set(&update_measure)
                .execute(conn)?;
            Ok::<_, InsertRefusal>(())
        })
        .map_err(|e| e.into_http_error(BencherResource::Measure, (self, json_measure)))
    }

    pub fn into_json_for_project(self, project: &QueryProject) -> JsonMeasure {
        let Self {
            uuid,
            project_id,
            name,
            slug,
            units,
            scale,
            better,
            created,
            modified,
            archived,
            ..
        } = self;
        assert_parentage(
            BencherResource::Project,
            project.id,
            BencherResource::Measure,
            project_id,
        );
        JsonMeasure {
            uuid,
            project: project.uuid,
            name,
            slug,
            units,
            better,
            scale: Some(scale),
            created,
            modified,
            archived,
        }
    }
}

/// The measure a name that the project does not hold creates, in `units` when it is not built
/// in, else in the generic unit, or `None` for a UUID.
///
/// A built-in measure is created whole, which also recreates a deleted default measure.
fn new_measure_with_units(
    measure: &MeasureNameId,
    units: Option<&ResourceName>,
) -> Option<JsonNewMeasure> {
    if let Some(built_in) = built_in::from_measure(&measure.to_string()) {
        return Some(built_in);
    }
    let units = units.cloned().unwrap_or_else(JsonNewMeasure::generic_unit);
    match measure.clone() {
        NameId::Uuid(_) => None,
        NameId::Slug(slug) => Some(JsonNewMeasure {
            name: slug.clone().into(),
            slug: Some(slug),
            units,
            better: None,
            scale: None,
        }),
        NameId::Name(name) => Some(JsonNewMeasure {
            name,
            slug: None,
            units,
            better: None,
            scale: None,
        }),
    }
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = measure_table)]
pub struct InsertMeasure {
    pub uuid: MeasureUuid,
    pub project_id: ProjectId,
    pub name: ResourceName,
    pub slug: MeasureSlug,
    pub units: ResourceName,
    pub scale: Scale,
    pub better: Option<MeasureBetter>,
    pub created: DateTime,
    pub modified: DateTime,
    pub archived: Option<DateTime>,
}

impl InsertMeasure {
    #[cfg(feature = "plus")]
    crate::macros::rate_limit::fn_rate_limit!(measure, Measure);

    pub fn into_query(self, id: MeasureId) -> QueryMeasure {
        let Self {
            uuid,
            project_id,
            name,
            slug,
            units,
            scale,
            better,
            created,
            modified,
            archived,
        } = self;
        QueryMeasure {
            id,
            uuid,
            project_id,
            name,
            slug,
            units,
            scale,
            better,
            created,
            modified,
            archived,
        }
    }

    pub fn from_measure<T: BuiltInMeasure>(conn: &mut DbConnection, project_id: ProjectId) -> Self {
        Self::from_json(conn, project_id, T::new_json())
    }

    fn from_json(conn: &mut DbConnection, project_id: ProjectId, measure: JsonNewMeasure) -> Self {
        let JsonNewMeasure {
            name,
            slug,
            units,
            better,
            scale,
        } = measure;
        let scale = scale.unwrap_or_else(|| Scale::for_units(&units));
        let slug = ok_slug!(conn, project_id, &name, slug, measure, QueryMeasure);
        let timestamp = DateTime::now();
        Self {
            uuid: MeasureUuid::new(),
            project_id,
            name,
            slug,
            units,
            scale,
            better,
            created: timestamp,
            modified: timestamp,
            archived: None,
        }
    }
}

#[derive(Debug, Clone, diesel::AsChangeset)]
#[diesel(table_name = measure_table)]
pub struct UpdateMeasure {
    pub name: Option<ResourceName>,
    pub slug: Option<MeasureSlug>,
    pub units: Option<ResourceName>,
    pub scale: Option<Scale>,
    pub better: Option<Option<MeasureBetter>>,
    pub modified: DateTime,
    pub archived: Option<Option<DateTime>>,
}

impl UpdateMeasure {
    /// The update of a measure in `current` units, whose scale stays only while they do.
    fn new(current: &ResourceName, update: JsonUpdateMeasure) -> Result<Self, ScaleError> {
        let (name, slug, units, better, scale, archived) = match update {
            JsonUpdateMeasure::Patch(JsonMeasurePatch {
                name,
                slug,
                units,
                better,
                scale,
                archived,
            }) => (
                name,
                slug,
                units,
                better.map(Some),
                scale.map(Some),
                archived,
            ),
            JsonUpdateMeasure::Null(JsonMeasurePatchNull {
                name,
                slug,
                units,
                better: (),
                scale,
                archived,
            }) => (name, slug, units, Some(None), scale.map(Some), archived),
            JsonUpdateMeasure::ScaleNull(JsonMeasurePatchScaleNull {
                name,
                slug,
                units,
                better,
                scale: (),
                archived,
            }) => (name, slug, units, better.map(Some), Some(None), archived),
            JsonUpdateMeasure::BothNull(JsonMeasurePatchBothNull {
                name,
                slug,
                units,
                better: (),
                scale: (),
                archived,
            }) => (name, slug, units, Some(None), Some(None), archived),
        };
        let new_units = units.as_ref().unwrap_or(current);
        let scale = match scale {
            Some(Some(scale)) => {
                scale.check(new_units)?;
                Some(scale)
            },
            Some(None) => Some(Scale::for_units(new_units)),
            None => (new_units != current).then(|| Scale::for_units(new_units)),
        };
        let unchanged = Self::unchanged();
        Ok(Self {
            name,
            slug,
            units,
            scale,
            better,
            archived: archived.map(|archived| archived.then_some(unchanged.modified)),
            ..unchanged
        })
    }

    fn unarchive() -> Self {
        Self {
            archived: Some(None),
            ..Self::unchanged()
        }
    }

    fn units(units: ResourceName) -> Self {
        Self {
            scale: Some(Scale::for_units(&units)),
            units: Some(units),
            ..Self::unchanged()
        }
    }

    fn unchanged() -> Self {
        Self {
            name: None,
            slug: None,
            units: None,
            scale: None,
            better: None,
            modified: DateTime::now(),
            archived: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    use bencher_json::DateTime;

    use super::MeasureId;
    use crate::{
        macros::sql::last_insert_rowid,
        schema,
        test_util::{create_base_entities, setup_test_db},
    };

    #[test]
    fn last_insert_rowid_returns_measure_id() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let uuid = "00000000-0000-0000-0000-000000000010";

        let (rowid, select_id) = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::measure::table)
                    .values((
                        schema::measure::uuid.eq(uuid),
                        schema::measure::project_id.eq(base.project_id),
                        schema::measure::name.eq("Measure 1"),
                        schema::measure::slug.eq("measure-1"),
                        schema::measure::units.eq("ns"),
                        schema::measure::scale.eq("[]"),
                        schema::measure::created.eq(DateTime::TEST),
                        schema::measure::modified.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                let rowid = diesel::select(last_insert_rowid()).get_result::<MeasureId>(conn)?;
                let select_id: MeasureId = schema::measure::table
                    .filter(schema::measure::uuid.eq(uuid))
                    .select(schema::measure::id)
                    .first(conn)?;

                diesel::QueryResult::Ok((rowid, select_id))
            })
            .expect("Transaction failed");

        assert_eq!(rowid, select_id);
    }

    #[test]
    fn last_insert_rowid_matches_second_measure() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);

        // Insert first
        diesel::insert_into(schema::measure::table)
            .values((
                schema::measure::uuid.eq("00000000-0000-0000-0000-000000000010"),
                schema::measure::project_id.eq(base.project_id),
                schema::measure::name.eq("Measure 1"),
                schema::measure::slug.eq("measure-1"),
                schema::measure::units.eq("ns"),
                schema::measure::scale.eq("[]"),
                schema::measure::created.eq(DateTime::TEST),
                schema::measure::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert first measure");

        // Insert second + verify
        let second_uuid = "00000000-0000-0000-0000-000000000011";
        let (rowid, select_id) = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::measure::table)
                    .values((
                        schema::measure::uuid.eq(second_uuid),
                        schema::measure::project_id.eq(base.project_id),
                        schema::measure::name.eq("Measure 2"),
                        schema::measure::slug.eq("measure-2"),
                        schema::measure::units.eq("ms"),
                        schema::measure::scale.eq("[]"),
                        schema::measure::created.eq(DateTime::TEST),
                        schema::measure::modified.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                let rowid = diesel::select(last_insert_rowid()).get_result::<MeasureId>(conn)?;
                let select_id: MeasureId = schema::measure::table
                    .filter(schema::measure::uuid.eq(second_uuid))
                    .select(schema::measure::id)
                    .first(conn)?;

                diesel::QueryResult::Ok((rowid, select_id))
            })
            .expect("Transaction failed");

        assert_eq!(rowid, select_id);

        let first_id: MeasureId = schema::measure::table
            .filter(schema::measure::uuid.eq("00000000-0000-0000-0000-000000000010"))
            .select(schema::measure::id)
            .first(&mut conn)
            .expect("Failed to get first measure id");
        assert_ne!(rowid, first_id);
    }

    #[test]
    fn measure_insert_and_readback_same_conn() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let uuid = "00000000-0000-0000-0000-000000000010";

        // Insert and read back within same transaction
        let (inserted_id, readback_name) = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::measure::table)
                    .values((
                        schema::measure::uuid.eq(uuid),
                        schema::measure::project_id.eq(base.project_id),
                        schema::measure::name.eq("Test Measure"),
                        schema::measure::slug.eq("test-measure"),
                        schema::measure::units.eq("ns"),
                        schema::measure::scale.eq("[]"),
                        schema::measure::created.eq(DateTime::TEST),
                        schema::measure::modified.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                let id = diesel::select(last_insert_rowid()).get_result::<MeasureId>(conn)?;
                let name: String = schema::measure::table
                    .filter(schema::measure::uuid.eq(uuid))
                    .select(schema::measure::name)
                    .first(conn)?;

                diesel::QueryResult::Ok((id, name))
            })
            .expect("Transaction failed");

        assert_eq!(readback_name, "Test Measure");

        // Verify outside transaction
        let outside_id: MeasureId = schema::measure::table
            .filter(schema::measure::uuid.eq(uuid))
            .select(schema::measure::id)
            .first(&mut conn)
            .expect("Failed to read back");
        assert_eq!(inserted_id, outside_id);
    }
}
