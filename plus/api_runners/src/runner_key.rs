use bencher_json::{RunnerKey, RunnerKeyHash, RunnerResourceId};
use bencher_schema::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{ErrorCode, api_error, invalid_credential, resource_not_found_err},
    model::runner::{QueryRunner, RunnerId},
    schema,
};
use diesel::{ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::{HttpError, RequestContext};

/// Authenticated runner identity, extracted from a valid runner key
#[derive(Debug)]
pub struct RunnerAuth {
    pub runner_id: RunnerId,
    pub runner_uuid: bencher_json::RunnerUuid,
    /// The hash of the key the runner presented.
    pub key_hash: RunnerKeyHash,
}

impl RunnerAuth {
    /// Extract and validate runner key from a request.
    pub async fn from_request(
        rqctx: &RequestContext<ApiContext>,
        expected_runner: &RunnerResourceId,
    ) -> Result<Self, HttpError> {
        let Some(authorization) = rqctx.request.headers().get(bencher_json::AUTHORIZATION) else {
            return Err(api_error(
                ErrorCode::AuthenticationRequired,
                "Missing Authorization header",
            ));
        };
        Self::from_header(
            rqctx.context(),
            authorization.to_str().ok(),
            expected_runner,
        )
        .await
    }

    async fn from_header(
        context: &ApiContext,
        auth_header: Option<&str>,
        expected_runner: &RunnerResourceId,
    ) -> Result<Self, HttpError> {
        let key_str = auth_header
            .and_then(bencher_json::strip_bearer_token)
            .ok_or_else(invalid_credential)?;

        let runner_key: RunnerKey = key_str.parse().map_err(|_err| invalid_credential())?;

        let key_hash = RunnerKeyHash::from(&runner_key);

        // Look up runner by key hash AND path parameter in a single query
        let mut query = schema::runner::table
            .filter(schema::runner::key_hash.eq(&key_hash))
            .filter(schema::runner::archived.is_null())
            .into_boxed();

        match expected_runner {
            RunnerResourceId::Uuid(uuid) => {
                query = query.filter(schema::runner::uuid.eq(*uuid));
            },
            RunnerResourceId::Slug(slug) => {
                query = query.filter(schema::runner::slug.eq(AsRef::<str>::as_ref(slug)));
            },
        }

        let runner: QueryRunner = query
            .first(auth_conn!(context))
            .optional()
            .map_err(resource_not_found_err!(Runner))?
            .ok_or_else(invalid_credential)?;

        Ok(Self {
            runner_id: runner.id,
            runner_uuid: runner.uuid,
            key_hash,
        })
    }

    /// Whether the runner still holds the key it presented and is not archived.
    pub fn is_current(&self, conn: &mut DbConnection) -> diesel::QueryResult<bool> {
        diesel::select(diesel::dsl::exists(
            schema::runner::table
                .filter(schema::runner::id.eq(self.runner_id))
                .filter(schema::runner::key_hash.eq(&self.key_hash))
                .filter(schema::runner::archived.is_null()),
        ))
        .get_result(conn)
    }
}
