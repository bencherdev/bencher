use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Patch, Post, ResponseCreated, ResponseDeleted, ResponseOk,
    TotalCount, TypedBody,
};
#[cfg(feature = "plus")]
use bencher_json::SpecUuid;
use bencher_json::{
    JsonDirection, JsonNewTestbed, JsonPagination, JsonTestbed, JsonTestbeds, ProjectResourceId,
    ResourceName, Search, TestbedResourceId, project::testbed::JsonUpdateTestbed,
};
use bencher_rbac::project::Permission;
#[cfg(feature = "plus")]
use bencher_schema::model::spec::QuerySpec;
use bencher_schema::{
    actor_conn, auth_conn,
    context::ApiContext,
    error::{
        ErrorCode, api_error, resource_not_found_err, resource_write_err, touched, with_auth_hint,
        with_token_hint,
    },
    macros::search::holds,
    model::{
        project::{
            QueryProject,
            testbed::{QueryTestbed, UpdateTestbed},
        },
        user::{
            actor::{ApiActor, PubProjectBearerToken},
            auth::{AuthUser, BearerToken},
        },
    },
    schema, write_conn,
};
use diesel::{
    BelongingToDsl as _, BoolExpressionMethods as _, ExpressionMethods as _, QueryDsl as _,
    RunQueryDsl as _,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
pub struct ProjTestbedsParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

pub type ProjTestbedsPagination = JsonPagination<ProjTestbedsSort>;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjTestbedsSort {
    /// Sort by testbed name.
    #[default]
    Name,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjTestbedsQuery {
    /// Filter by testbed name, exact match.
    pub name: Option<ResourceName>,
    /// Search by testbed name, slug, or UUID.
    pub search: Option<Search>,
    /// If set to `true`, only returns archived testbeds.
    /// If not set or set to `false`, only returns non-archived testbeds.
    pub archived: Option<bool>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/testbeds",
    tags = ["testbeds"]
}]
pub async fn proj_testbeds_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjTestbedsParams>,
    _pagination_params: Query<ProjTestbedsPagination>,
    _query_params: Query<ProjTestbedsQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// List testbeds for a project
///
/// List all testbeds for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
/// By default, the testbeds are sorted in alphabetical order by name.
/// The HTTP response header `X-Total-Count` contains the total number of testbeds.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/testbeds",
    tags = ["testbeds"]
}]
pub async fn proj_testbeds_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<ProjTestbedsParams>,
    pagination_params: Query<ProjTestbedsPagination>,
    query_params: Query<ProjTestbedsQuery>,
) -> Result<ResponseOk<JsonTestbeds>, HttpError> {
    let api_actor = ApiActor::new(&rqctx).await?;
    let (json, total_count) = get_ls_inner(
        rqctx.context(),
        &api_actor,
        path_params.into_inner(),
        pagination_params.into_inner(),
        query_params.into_inner(),
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Get::response_ok_with_total_count(
        json,
        api_actor.is_auth(),
        total_count,
    ))
}

pub async fn get_ls_inner(
    context: &ApiContext,
    api_actor: &ApiActor,
    path_params: ProjTestbedsParams,
    pagination_params: ProjTestbedsPagination,
    query_params: ProjTestbedsQuery,
) -> Result<(JsonTestbeds, TotalCount), HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    actor_conn!(context, api_actor, |conn| {
        let testbeds = get_ls_page(&query_project, &pagination_params, &query_params)
            .load::<QueryTestbed>(conn)
            .map_err(resource_not_found_err!(
                Testbed,
                (&query_project, &pagination_params, &query_params)
            ))?;

        let mut json_testbeds = Vec::with_capacity(testbeds.len());
        for testbed in testbeds {
            json_testbeds.push(testbed.into_json_for_project(conn, &query_project)?);
        }
        let json_testbeds: JsonTestbeds = json_testbeds.into();

        let total_count = get_ls_query(&query_project, &pagination_params, &query_params)
            .count()
            .get_result::<i64>(conn)
            .map_err(resource_not_found_err!(
                Testbed,
                (&query_project, &pagination_params, &query_params)
            ))?
            .try_into()?;

        Ok((json_testbeds, total_count))
    })
}

/// The page of the testbeds list that `pagination_params` asks for.
fn get_ls_page<'q>(
    query_project: &'q QueryProject,
    pagination_params: &ProjTestbedsPagination,
    query_params: &'q ProjTestbedsQuery,
) -> schema::testbed::BoxedQuery<'q, diesel::sqlite::Sqlite> {
    get_ls_query(query_project, pagination_params, query_params)
        .offset(pagination_params.offset())
        .limit(pagination_params.limit())
}

fn get_ls_query<'q>(
    query_project: &'q QueryProject,
    pagination_params: &ProjTestbedsPagination,
    query_params: &'q ProjTestbedsQuery,
) -> schema::testbed::BoxedQuery<'q, diesel::sqlite::Sqlite> {
    let mut query = QueryTestbed::belonging_to(query_project).into_boxed();

    if let Some(name) = query_params.name.as_ref() {
        query = query.filter(schema::testbed::name.eq(name));
    }
    if let Some(search) = query_params.search.as_ref() {
        query = query.filter(
            holds(schema::testbed::name, search)
                .or(holds(schema::testbed::slug, search))
                .or(holds(schema::testbed::uuid, search)),
        );
    }

    if let Some(true) = query_params.archived {
        query = query.filter(schema::testbed::archived.is_not_null());
    } else {
        query = query.filter(schema::testbed::archived.is_null());
    }

    match pagination_params.order() {
        ProjTestbedsSort::Name => match pagination_params.direction {
            Some(JsonDirection::Asc) | None => query.order(schema::testbed::name.asc()),
            Some(JsonDirection::Desc) => query.order(schema::testbed::name.desc()),
        },
    }
}

/// Create a testbed
///
/// Create a testbed for a project.
/// The user must have `create` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = POST,
    path =  "/v0/projects/{project}/testbeds",
    tags = ["testbeds"]
}]
pub async fn proj_testbed_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjTestbedsParams>,
    body: TypedBody<JsonNewTestbed>,
) -> Result<ResponseCreated<JsonTestbed>, HttpError> {
    let body = body.read(&rqctx).await?;
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = post_inner(
        rqctx.context(),
        path_params.into_inner(),
        body.into_inner(),
        &api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Post::auth_response_created(json))
}

pub async fn post_inner(
    context: &ApiContext,
    path_params: ProjTestbedsParams,
    json_testbed: JsonNewTestbed,
    api_actor: &ApiActor,
) -> Result<JsonTestbed, HttpError> {
    // Verify that the user is allowed
    let query_project = QueryProject::is_allowed_actor_auth(
        auth_conn!(context),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
        Permission::Create,
    )?;

    let testbed = QueryTestbed::create(context, query_project.id, json_testbed).await?;
    testbed.into_json_for_project(auth_conn!(context), &query_project)
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjTestbedParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The slug or UUID for a testbed.
    pub testbed: TestbedResourceId,
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjTestbedQuery {
    /// View the testbed with the specified spec UUID.
    /// This can be used to view a testbed with a historical spec
    /// that has since been replaced by a new spec.
    /// If not specified, then the current spec is used.
    #[cfg(feature = "plus")]
    pub spec: Option<SpecUuid>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/testbeds/{testbed}",
    tags = ["testbeds"]
}]
pub async fn proj_testbed_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjTestbedParams>,
    _query_params: Query<ProjTestbedQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Patch.into(), Delete.into()]))
}

/// View a testbed
///
/// View a testbed for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/testbeds/{testbed}",
    tags = ["testbeds"]
}]
pub async fn proj_testbed_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjTestbedParams>,
    query_params: Query<ProjTestbedQuery>,
) -> Result<ResponseOk<JsonTestbed>, HttpError> {
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = get_one_inner(
        rqctx.context(),
        path_params.into_inner(),
        query_params.into_inner(),
        &api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Get::response_ok(json, api_actor.is_auth()))
}

pub async fn get_one_inner(
    context: &ApiContext,
    path_params: ProjTestbedParams,
    query_params: ProjTestbedQuery,
    api_actor: &ApiActor,
) -> Result<JsonTestbed, HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    actor_conn!(context, api_actor, |conn| {
        let testbed = QueryTestbed::belonging_to(&query_project)
            .filter(QueryTestbed::eq_resource_id(&path_params.testbed))
            .first::<QueryTestbed>(conn)
            .map_err(resource_not_found_err!(
                Testbed,
                (&query_project, path_params.testbed)
            ))?;

        #[cfg(feature = "plus")]
        if let Some(spec_uuid) = query_params.spec {
            let query_spec = QuerySpec::from_uuid(conn, spec_uuid)?;
            return testbed.into_json_for_spec(conn, &query_project, Some(query_spec.id));
        }
        #[cfg(not(feature = "plus"))]
        let _ = query_params;

        testbed.into_json_for_project(conn, &query_project)
    })
}

/// Update a testbed
///
/// Update a testbed for a project.
/// The user must have `edit` permissions for the project,
/// or provide a valid project key for the project (no rename).
#[endpoint {
    method = PATCH,
    path =  "/v0/projects/{project}/testbeds/{testbed}",
    tags = ["testbeds"]
}]
pub async fn proj_testbed_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjTestbedParams>,
    body: TypedBody<JsonUpdateTestbed>,
) -> Result<ResponseOk<JsonTestbed>, HttpError> {
    let body = body.read(&rqctx).await?;
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = patch_inner(
        rqctx.context(),
        &api_actor,
        path_params.into_inner(),
        body.into_inner(),
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Patch::auth_response_ok(json))
}

pub async fn patch_inner(
    context: &ApiContext,
    api_actor: &ApiActor,
    path_params: ProjTestbedParams,
    json_testbed: JsonUpdateTestbed,
) -> Result<JsonTestbed, HttpError> {
    if matches!(api_actor, ApiActor::ProjectKey(_)) && json_testbed.is_rename() {
        return Err(api_error(
            ErrorCode::ProjectKeyNotAllowed,
            "Project keys cannot rename testbeds",
        ));
    }
    let query_project = QueryProject::is_allowed_actor_auth(
        auth_conn!(context),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
        Permission::Edit,
    )?;
    let now = context.clock.now();
    let (query_testbed, update_testbed) = auth_conn!(context, |conn| {
        let query_testbed =
            QueryTestbed::from_resource_id(conn, query_project.id, &path_params.testbed)?;
        let update_testbed = UpdateTestbed::from_json(conn, json_testbed.clone(), now)?;
        Ok::<_, HttpError>((query_testbed, update_testbed))
    })?;
    diesel::update(schema::testbed::table.filter(schema::testbed::id.eq(query_testbed.id)))
        .set(&update_testbed)
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(
            Testbed,
            (&query_testbed, &json_testbed)
        ))?;

    auth_conn!(context, |conn| {
        let testbed = QueryTestbed::get(conn, query_testbed.id)
            .map_err(resource_not_found_err!(Testbed, query_testbed))?;
        testbed.into_json_for_project(conn, &query_project)
    })
}

/// Delete a testbed
///
/// Delete a testbed for a project.
/// The user must have `delete` permissions for the project.
/// All reports and thresholds that use this testbed must be deleted first!
#[endpoint {
    method = DELETE,
    path =  "/v0/projects/{project}/testbeds/{testbed}",
    tags = ["testbeds"]
}]
pub async fn proj_testbed_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjTestbedParams>,
) -> Result<ResponseDeleted, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    delete_inner(rqctx.context(), path_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Delete::auth_response_deleted())
}

async fn delete_inner(
    context: &ApiContext,
    path_params: ProjTestbedParams,
    auth_user: &AuthUser,
) -> Result<(), HttpError> {
    // Verify that the user is allowed
    let query_project = QueryProject::is_allowed(
        auth_conn!(context),
        &context.rbac,
        &path_params.project,
        auth_user,
        Permission::Delete,
    )?;

    let query_testbed = QueryTestbed::from_resource_id(
        auth_conn!(context),
        query_project.id,
        &path_params.testbed,
    )?;

    diesel::delete(schema::testbed::table.filter(schema::testbed::id.eq(query_testbed.id)))
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(Testbed, query_testbed))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use bencher_json::{JsonDirection, JsonPagination};
    use bencher_schema::{
        context::DbConnection,
        model::project::{QueryProject, testbed::QueryTestbed},
        schema,
    };
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use hegel::{TestCase, generators as gs};

    use super::{ProjTestbedsQuery, get_ls_page, get_ls_query};
    use crate::test_db::{self, Projects};

    #[hegel::standalone_function]
    #[hegel::explicit_test_case(names = BTreeSet::<String>::new(), archived = Vec::<bool>::new(), per_page = 1_u8, direction = None::<JsonDirection>, listing_archived = false)]
    #[hegel::explicit_test_case(names = (0..9).map(|n| format!("t{n}")).collect::<BTreeSet<_>>(), archived = vec![false; 9], per_page = 8_u8, direction = None::<JsonDirection>, listing_archived = false)]
    fn pages_as_documented(tc: TestCase, conn: &mut DbConnection, projects: &mut Projects) {
        let names = tc.draw(
            gs::btree_sets(gs::text().alphabet("abAB9-").min_size(1).max_size(4)).max_size(24),
        );
        let archived = tc.draw(
            gs::vecs(gs::booleans())
                .min_size(names.len())
                .max_size(names.len()),
        );
        let per_page = tc.draw(gs::integers::<u8>().min_value(1).max_value(10));
        let direction = tc.draw(gs::optional(gs::sampled_from(vec![
            JsonDirection::Asc,
            JsonDirection::Desc,
        ])));
        let listing_archived = tc.draw(gs::booleans());

        let project_id = projects.project(conn);
        let other_id = projects.project(conn);
        for (n, (name, archived)) in names.iter().zip(&archived).enumerate() {
            let slug = format!("testbed-{n}");
            for project in [project_id, other_id] {
                test_db::testbed(
                    conn,
                    project,
                    &uuid::Uuid::new_v4().to_string(),
                    name,
                    &slug,
                    *archived,
                );
            }
        }
        let query_project = schema::project::table
            .filter(schema::project::id.eq(project_id))
            .first::<QueryProject>(conn)
            .unwrap();
        let query_params = ProjTestbedsQuery {
            name: None,
            search: None,
            archived: Some(listing_archived),
        };

        let mut expected = names
            .iter()
            .zip(&archived)
            .filter(|(_, archived)| **archived == listing_archived)
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        if matches!(direction, Some(JsonDirection::Desc)) {
            expected.reverse();
        }

        let mut listed = Vec::new();
        for page in 1.. {
            let pagination = JsonPagination {
                sort: None,
                direction,
                per_page: Some(per_page),
                page: Some(page),
            };
            let rows = get_ls_page(&query_project, &pagination, &query_params)
                .load::<QueryTestbed>(conn)
                .unwrap();
            assert!(rows.iter().all(|row| row.project_id == project_id));
            if rows.is_empty() {
                break;
            }
            assert!(rows.len() <= usize::from(per_page));
            listed.extend(rows.into_iter().map(|row| row.name.to_string()));
            assert!(
                listed.len() <= names.len(),
                "page {page} goes past the list"
            );
        }
        assert_eq!(listed, expected);

        let pagination = JsonPagination {
            sort: None,
            direction,
            per_page: Some(per_page),
            page: None,
        };
        let total = get_ls_query(&query_project, &pagination, &query_params)
            .count()
            .get_result::<i64>(conn)
            .unwrap();
        assert_eq!(usize::try_from(total).unwrap(), expected.len());
    }

    // A list read page by page from the first holds every testbed the filter keeps, each once,
    // in name order, and its total count is how many there are.
    #[test]
    fn property_pages_hold_every_testbed_once_in_name_order() {
        let (mut conn, mut projects) = Projects::new();
        pages_as_documented(&mut conn, &mut projects);
    }
}
