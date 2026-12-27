use bencher_json::{
    AlertDigest, DateTime, Email, Hour, JsonPubUser, JsonUpdateUser, JsonUser, OrganizationUuid,
    Sanitize, TimeZone, UsageAlert, UserName, UserSlug, UserUuid,
    organization::member::OrganizationRole,
};
use diesel::{
    AggregateExpressionMethods as _, BoolExpressionMethods as _, ExpressionMethods as _,
    IntoSql as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    dsl::{case_when, exists},
    sql_types::BigInt,
};
use dropshot::HttpError;
use url::Url;

#[cfg(feature = "plus")]
use crate::ApiContext;
use crate::{
    context::{Body, DbConnection, Message, NewUserBody},
    error::{resource_conflict_err, resource_not_found_err},
    macros::{
        fn_get::{fn_get, fn_get_id, fn_get_uuid},
        resource_id::{fn_eq_resource_id, fn_from_resource_id},
        slug::ok_slug,
    },
    schema::{self, user as user_table},
};

pub mod actor;
pub mod admin;
pub mod auth;
#[cfg(feature = "plus")]
pub mod digest;
pub mod email_change;
pub mod key;
#[cfg(feature = "plus")]
pub mod oauth;
#[cfg(feature = "plus")]
pub mod oauth_authorization;
#[cfg(feature = "plus")]
pub mod oauth_setup;
#[cfg(feature = "plus")]
pub mod provider;
pub mod public;
pub mod session;
pub mod sign_in;
pub mod token;
#[cfg(feature = "plus")]
pub mod unsubscribe;

crate::macros::typed_id::typed_id!(UserId);

#[macro_export]
macro_rules! same_user {
    ($auth_user:ident, $rbac:expr, $user_uuid:expr) => {
        if !($auth_user.is_admin(&$rbac) || $auth_user.uuid() == $user_uuid) {
            return Err($crate::error::api_error($crate::error::ErrorCode::PermissionDenied, format!("User is not admin and the authenticated user ({auth_user}) does not match the requested user ({requested_user})", auth_user = $auth_user.uuid(), requested_user = $user_uuid)));
        }
    };
}

pub use same_user;

use super::organization::{
    InsertOrganization, QueryOrganization, organization_role::InsertOrganizationRole,
};

#[derive(Debug, Clone, diesel::Queryable)]
pub struct QueryUser {
    pub id: UserId,
    pub uuid: UserUuid,
    pub name: UserName,
    pub slug: UserSlug,
    pub email: Email,
    #[diesel(deserialize_as = Option<DateTime>)]
    pub email_verified: EmailVerified,
    pub time_zone: TimeZone,
    pub digest: AlertDigest,
    /// The hour of the day, in `time_zone`, that the user's digest goes out.
    pub digest_hour: Hour,
    /// The end of the last window the user's digest sent.
    pub digest_through: DateTime,
    pub usage_alert: UsageAlert,
    pub admin: bool,
    pub locked: bool,
    pub created: DateTime,
    pub modified: DateTime,
}

impl QueryUser {
    fn_eq_resource_id!(user, UserResourceId);
    fn_from_resource_id!(user, User, UserResourceId);

    fn from_uuid(conn: &mut DbConnection, uuid: UserUuid) -> Result<Self, HttpError> {
        schema::user::table
            .filter(schema::user::uuid.eq(uuid))
            .first(conn)
            .map_err(resource_not_found_err!(User, uuid))
    }

    fn_get!(user, UserId);
    fn_get_id!(user, UserId, UserUuid);
    fn_get_uuid!(user, UserId, UserUuid);

    pub fn id(&self) -> UserId {
        self.id
    }

    pub fn uuid(&self) -> UserUuid {
        self.uuid
    }

    pub fn get_id_from_email(conn: &mut DbConnection, email: &Email) -> Result<UserId, HttpError> {
        schema::user::table
            .filter(schema::user::email.eq(email))
            .select(schema::user::id)
            .first(conn)
            .map_err(resource_not_found_err!(User, email))
    }

    pub fn get_email_from_id(conn: &mut DbConnection, id: UserId) -> Result<String, HttpError> {
        schema::user::table
            .filter(schema::user::id.eq(id))
            .select(schema::user::email)
            .first(conn)
            .map_err(resource_not_found_err!(User, id))
    }

    pub fn get_with_email(conn: &mut DbConnection, email: &Email) -> Result<Self, HttpError> {
        schema::user::table
            .filter(schema::user::email.eq(email))
            .first(conn)
            .map_err(resource_not_found_err!(User, email))
    }

    /// The user with `email`, if there is one.
    pub fn find_with_email(
        conn: &mut DbConnection,
        email: &Email,
    ) -> diesel::QueryResult<Option<Self>> {
        schema::user::table
            .filter(schema::user::email.eq(email))
            .first(conn)
            .optional()
    }

    /// Record that the user proved they hold `email` at `now`, unless their email is no longer it.
    /// A user with no verified email gets no digest, so their next window starts at `now`.
    pub fn verify_email(
        conn: &mut DbConnection,
        id: UserId,
        email: &Email,
        now: DateTime,
    ) -> diesel::QueryResult<usize> {
        diesel::update(
            schema::user::table
                .filter(schema::user::id.eq(id))
                .filter(schema::user::email.eq(email)),
        )
        .set((
            schema::user::email_verified.eq(now),
            schema::user::digest_through.eq(case_when(
                schema::user::email_verified.is_null(),
                now.into_sql::<BigInt>(),
            )
            .otherwise(schema::user::digest_through)),
        ))
        .execute(conn)
    }

    /// The server admins to notify, which leaves out one who is locked.
    pub fn get_admins(conn: &mut DbConnection) -> Result<Vec<Self>, HttpError> {
        schema::user::table
            .filter(schema::user::admin.eq(true))
            .filter(schema::user::locked.eq(false))
            .load::<Self>(conn)
            .map_err(resource_not_found_err!(User, true))
    }

    /// Rate limit authentication attempts for this user
    #[cfg(feature = "plus")]
    pub fn rate_limit_auth(&self, context: &ApiContext) -> Result<(), HttpError> {
        context.rate_limiting.auth_attempt(self.uuid)
    }

    pub fn into_json(self) -> JsonUser {
        let Self {
            uuid,
            name,
            slug,
            email,
            time_zone,
            digest,
            digest_hour,
            usage_alert,
            admin,
            locked,
            created,
            ..
        } = self;
        JsonUser {
            uuid,
            name,
            slug,
            email,
            time_zone: Some(time_zone),
            digest: Some(digest),
            digest_hour: Some(digest_hour),
            usage_alert: Some(usage_alert),
            admin,
            locked,
            created: Some(created),
        }
    }

    /// The user as a server's stats carry them, which a self-hosted server sends to Bencher
    /// Cloud: their alert digest and usage alert settings stay home.
    #[cfg(feature = "plus")]
    pub fn into_stats_json(self) -> JsonUser {
        let Self {
            uuid,
            name,
            slug,
            email,
            admin,
            locked,
            created,
            ..
        } = self;
        JsonUser {
            uuid,
            name,
            slug,
            email,
            time_zone: None,
            digest: None,
            digest_hour: None,
            usage_alert: None,
            admin,
            locked,
            created: Some(created),
        }
    }

    pub fn into_pub_json(self) -> JsonPubUser {
        let Self {
            uuid, name, slug, ..
        } = self;
        JsonPubUser { uuid, name, slug }
    }
}

impl Sanitize for QueryUser {
    fn sanitize(&mut self) {
        self.email.sanitize();
    }
}

/// When a user last proved they hold their email, cleared when it changes. It is 0 for an email that
/// is assumed and never proved, of an account from before alert emails need a verified one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmailVerified(Option<DateTime>);

impl From<Option<DateTime>> for EmailVerified {
    fn from(proved: Option<DateTime>) -> Self {
        Self(proved)
    }
}

impl EmailVerified {
    pub fn is_proved(self) -> bool {
        self.0.is_some_and(|proved| proved.timestamp() > 0)
    }
}

/// Whether a user gets the alert emails they have on: they are not locked, and their email is
/// proved or assumed.
#[diesel::dsl::auto_type]
pub fn gets_alert_emails() -> _ {
    schema::user::locked
        .eq(false)
        .and(schema::user::email_verified.is_not_null())
}

#[derive(Debug, Clone, diesel::Insertable)]
#[diesel(table_name = user_table)]
pub struct InsertUser {
    pub uuid: UserUuid,
    pub name: UserName,
    pub slug: UserSlug,
    pub email: Email,
    pub time_zone: TimeZone,
    pub digest: AlertDigest,
    pub digest_hour: Hour,
    pub digest_through: DateTime,
    pub usage_alert: UsageAlert,
    pub admin: bool,
    pub locked: bool,
    pub created: DateTime,
    pub modified: DateTime,
}

impl InsertUser {
    /// A new user at `now`, in `time_zone` or else UTC, whose digest goes out daily at the hour
    /// they signed up there, with nothing before `now` to send, and who gets usage alerts.
    fn new(
        conn: &mut DbConnection,
        name: UserName,
        slug: Option<UserSlug>,
        email: Email,
        time_zone: Option<TimeZone>,
        now: DateTime,
    ) -> Self {
        let slug = ok_slug!(conn, &name, slug, user, QueryUser);
        let time_zone = time_zone.unwrap_or_default();
        Self {
            uuid: UserUuid::new(),
            name,
            slug,
            email,
            digest: AlertDigest::Daily,
            digest_hour: time_zone.hour(now),
            time_zone,
            digest_through: now,
            usage_alert: UsageAlert::Immediate,
            admin: false,
            locked: false,
            created: now,
            modified: now,
        }
    }

    /// Insert a user at `now`, the server's admin if it is the first, in no organization yet.
    pub fn sign_up(
        conn: &mut DbConnection,
        name: UserName,
        slug: Option<UserSlug>,
        email: Email,
        time_zone: Option<TimeZone>,
        now: DateTime,
    ) -> Result<(Self, QueryUser), HttpError> {
        let mut insert_user = Self::new(conn, name, slug, email, time_zone, now);

        let count = schema::user::table
            .select(diesel::dsl::count(schema::user::id).aggregate_distinct())
            .first::<i64>(conn)
            .map_err(resource_not_found_err!(User, insert_user))?;
        // The first user to signup is admin
        if count == 0 {
            insert_user.admin = true;
        }

        // Insert user
        diesel::insert_into(schema::user::table)
            .values(&insert_user)
            .execute(conn)
            .map_err(resource_conflict_err!(User, insert_user))?;
        let query_user = QueryUser::from_uuid(conn, insert_user.uuid)?;
        Ok((insert_user, query_user))
    }

    /// Make the user the leader of a new personal organization, which has the UUID of the user. One
    /// for a user who deleted theirs has a UUID of its own, and nothing of the deleted one comes
    /// back.
    pub fn personal_organization(
        conn: &mut DbConnection,
        query_user: &QueryUser,
    ) -> Result<QueryOrganization, HttpError> {
        let mut insert_organization = InsertOrganization::from_user(conn, query_user);
        let is_taken = diesel::select(exists(
            schema::organization::table
                .filter(schema::organization::uuid.eq(insert_organization.uuid)),
        ))
        .get_result(conn)
        .map_err(resource_not_found_err!(Organization, query_user.uuid))?;
        if is_taken {
            insert_organization.uuid = OrganizationUuid::new();
        }
        diesel::insert_into(schema::organization::table)
            .values(&insert_organization)
            .execute(conn)
            .map_err(resource_conflict_err!(Organization, insert_organization))?;
        let organization_id = QueryOrganization::get_id(conn, insert_organization.uuid)?;

        let timestamp = DateTime::now();
        InsertOrganizationRole {
            user_id: query_user.id,
            organization_id,
            role: OrganizationRole::Leader,
            created: timestamp,
            modified: timestamp,
        }
        .insert(conn)?;
        Ok(insert_organization.into_query(organization_id))
    }

    /// A notice of the new user to every admin, unless the user is the first admin.
    pub fn admin_notices(
        &self,
        conn: &mut DbConnection,
        console_url: &Url,
        invited: bool,
        method: &str,
    ) -> Result<Vec<Message>, HttpError> {
        self.admin_notices_with_github(conn, console_url, invited, method, None)
    }

    /// With the user's profile on the server's GitHub, for a user who signed up with GitHub.
    pub fn admin_notices_with_github(
        &self,
        conn: &mut DbConnection,
        console_url: &Url,
        invited: bool,
        method: &str,
        github: Option<&Url>,
    ) -> Result<Vec<Message>, HttpError> {
        if self.admin {
            return Ok(Vec::new());
        }
        Ok(QueryUser::get_admins(conn)?
            .into_iter()
            .map(|admin| Message {
                to_name: Some(admin.name.clone().into()),
                to_email: admin.email.into(),
                subject: Some("🐰 New Bencher User".into()),
                list_unsubscribe: None,
                body: Some(Body::NewUser(NewUserBody {
                    admin: admin.name.into(),
                    console_url: console_url.clone(),
                    name: self.name.clone().into(),
                    email: self.email.clone().into(),
                    invited,
                    method: method.to_owned(),
                    github: github.cloned(),
                })),
            })
            .collect())
    }
}

#[derive(Debug, Clone, diesel::AsChangeset)]
#[diesel(table_name = user_table)]
pub struct UpdateUser {
    pub name: Option<UserName>,
    pub slug: Option<UserSlug>,
    pub email: Option<Email>,
    pub time_zone: Option<TimeZone>,
    pub digest: Option<AlertDigest>,
    pub digest_hour: Option<Hour>,
    pub digest_through: Option<DateTime>,
    pub usage_alert: Option<UsageAlert>,
    pub admin: Option<bool>,
    pub locked: Option<bool>,
}

impl From<JsonUpdateUser> for UpdateUser {
    fn from(update: JsonUpdateUser) -> Self {
        let JsonUpdateUser {
            name,
            slug,
            email,
            time_zone,
            digest,
            digest_hour,
            usage_alert,
            admin,
            locked,
        } = update;
        Self {
            name,
            slug,
            email,
            time_zone,
            digest,
            digest_hour,
            digest_through: None,
            usage_alert,
            admin,
            locked,
        }
    }
}

impl UpdateUser {
    /// Start the user's next digest window at `now` when the update turns their digest back on or
    /// unlocks them, so the first digest after a return lists only what is new since.
    pub fn mark_return(&mut self, query_user: &QueryUser, now: DateTime) {
        let digest_returned = self
            .digest
            .is_some_and(|digest| digest != AlertDigest::Never)
            && query_user.digest == AlertDigest::Never;
        let unlocked = self.locked == Some(false) && query_user.locked;
        if digest_returned || unlocked {
            self.digest_through = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::{DateTime, Email};
    use chrono::Timelike as _;
    use diesel::{RunQueryDsl as _, connection::SimpleConnection as _};
    use diesel_migrations::MigrationHarness as _;
    use pretty_assertions::assert_eq;

    use super::{EmailVerified, QueryUser};
    use crate::{run_migrations, test_util::setup_test_db};

    const EMAIL_VERIFIED_MIGRATION: &str = "20261014120000";
    const DIGEST_MIGRATION: &str = "20261201150000";
    const EXISTING_USER_MIGRATION: &str = "20261224130000";
    const USAGE_ALERT_MIGRATION: &str = "20261225130000";
    /// Every user column, in order, before the email verified migration.
    const USER_COLUMNS: &str = "id, uuid, name, slug, email, admin, locked, created, modified";
    /// Every user column, in order, before the digest migration.
    const VERIFIED_USER_COLUMNS: &str =
        "id, uuid, name, slug, email, email_verified, admin, locked, created, modified";
    /// Every user column, in order, before the usage alert migration.
    const DIGEST_USER_COLUMNS: &str = "id, uuid, name, slug, email, email_verified, time_zone, \
        digest, digest_hour, digest_through, admin, locked, created, modified";
    /// Every user column, in order, after all three.
    const USER_COLUMNS_NOW: &str = "id, uuid, name, slug, email, email_verified, time_zone, \
        digest, digest_hour, digest_through, usage_alert, admin, locked, created, modified";
    /// The user columns with a unique index of their own, by name.
    const UNIQUE_COLUMNS: &str = "email, slug, uuid";
    /// 2023-11-14T23:30:00Z
    const HALF_PAST_23: i64 = 1_700_004_600;
    /// The tables whose rows hang off a user, which rebuilding the user table must leave alone.
    const CHILD_TABLES: [&str; 5] = [
        "organization_role",
        "user_key",
        "token",
        "oauth_grant",
        "oauth_token",
    ];

    #[derive(diesel::QueryableByName)]
    struct Text {
        #[diesel(sql_type = diesel::sql_types::Text)]
        text: String,
    }

    #[derive(diesel::QueryableByName)]
    struct Row {
        #[diesel(sql_type = diesel::sql_types::BigInt)]
        created: i64,
        #[diesel(sql_type = diesel::sql_types::Text)]
        time_zone: String,
        #[diesel(sql_type = diesel::sql_types::Integer)]
        digest: i32,
        #[diesel(sql_type = diesel::sql_types::Integer)]
        digest_hour: i32,
        #[diesel(sql_type = diesel::sql_types::BigInt)]
        digest_through: i64,
    }

    #[derive(diesel::QueryableByName)]
    struct Count {
        #[diesel(sql_type = diesel::sql_types::BigInt)]
        count: i64,
    }

    // Rebuilding the user table must keep every user and everything that hangs off one,
    // with the new column right after the email.
    #[test]
    fn email_verified_migration_keeps_every_user() {
        let mut conn = setup_test_db();
        revert_through(&mut conn, EMAIL_VERIFIED_MIGRATION);
        seed_users(&mut conn, 1024, "jwt");
        let users = user_rows(&mut conn, USER_COLUMNS);
        let children = child_counts(&mut conn);

        // The path the server takes at startup.
        run_migrations(&mut conn).unwrap();
        assert_eq!(user_columns(&mut conn), USER_COLUMNS_NOW);
        assert_eq!(user_rows(&mut conn, USER_COLUMNS), users);
        assert_eq!(child_counts(&mut conn), children);
        assert_eq!(
            count(
                &mut conn,
                "SELECT COUNT(*) AS count FROM user WHERE email_verified IS NOT 0"
            ),
            0,
            "no address is proved before its user proves it"
        );
        assert_eq!(
            count(
                &mut conn,
                "SELECT COUNT(*) AS count FROM pragma_foreign_key_check"
            ),
            0
        );

        conn.batch_execute("UPDATE user SET email_verified = 1 WHERE id % 2 = 0")
            .unwrap();
        revert_through(&mut conn, EMAIL_VERIFIED_MIGRATION);
        assert_eq!(user_rows(&mut conn, USER_COLUMNS), users);
        assert_eq!(child_counts(&mut conn), children);
    }

    // Rebuilding the user table must keep every user and everything that hangs off one, with the
    // time zone and the digest right after the email: UTC, daily, at the UTC hour the user was
    // created, marked from the time the migration runs. Down, the user is as before.
    #[test]
    fn digest_migration_keeps_every_user() {
        let mut conn = setup_test_db();
        revert_through(&mut conn, DIGEST_MIGRATION);
        seed_users(&mut conn, 1024, "jwt_hash");
        conn.batch_execute(&format!(
            "UPDATE user SET email_verified = created + 1 WHERE id % 3 = 0;
            UPDATE user SET created = 1700000000 + id * 3593 WHERE id > 1;
            UPDATE user SET created = {HALF_PAST_23} WHERE id = 1;"
        ))
        .unwrap();
        let users = user_rows(&mut conn, VERIFIED_USER_COLUMNS);
        let assumed = VERIFIED_USER_COLUMNS.replace("email_verified", "ifnull(email_verified, 0)");
        let assumed_users = user_rows(&mut conn, &assumed);
        let children = child_counts(&mut conn);

        let before = chrono::Utc::now().timestamp();
        // The path the server takes at startup.
        run_migrations(&mut conn).unwrap();
        let after = chrono::Utc::now().timestamp();
        assert_eq!(user_columns(&mut conn), USER_COLUMNS_NOW);
        assert_eq!(user_rows(&mut conn, VERIFIED_USER_COLUMNS), assumed_users);
        assert_eq!(child_counts(&mut conn), children);
        assert_eq!(
            count(
                &mut conn,
                "SELECT COUNT(*) AS count FROM pragma_foreign_key_check"
            ),
            0
        );

        let digests = diesel::sql_query(
            "SELECT created, time_zone, digest, digest_hour, digest_through FROM user ORDER BY id",
        )
        .load::<Row>(&mut conn)
        .unwrap();
        assert_eq!(digests.len(), 1024);
        assert_eq!(digests.first().map(|digest| digest.digest_hour), Some(23));
        for Row {
            created,
            time_zone,
            digest,
            digest_hour,
            digest_through,
        } in digests
        {
            assert_eq!(time_zone, "UTC");
            assert_eq!(digest, 0, "daily");
            let created = chrono::DateTime::from_timestamp(created, 0).unwrap();
            assert_eq!(
                u32::try_from(digest_hour).unwrap(),
                created.hour(),
                "{created}"
            );
            assert!((before..=after).contains(&digest_through));
        }

        conn.batch_execute(
            "UPDATE user SET time_zone = 'Asia/Kolkata', digest = 1, digest_hour = 5, digest_through = 1",
        )
        .unwrap();
        revert_through(&mut conn, DIGEST_MIGRATION);
        assert_eq!(user_columns(&mut conn), VERIFIED_USER_COLUMNS);
        assert_eq!(user_rows(&mut conn, VERIFIED_USER_COLUMNS), users);
        assert_eq!(child_counts(&mut conn), children);
    }

    // A user with no verified email, a locked one too, gets an assumed one, and nothing else of any
    // user changes. Down, each assumed email is unverified again, and each proof stays, one made
    // since included.
    #[test]
    fn existing_user_migration_keeps_every_proof() {
        const COLUMNS: &str = "id, uuid, name, slug, email, ifnull(email_verified, 'none'), \
            time_zone, digest, digest_hour, digest_through, admin, locked, created, modified";
        let mut conn = setup_test_db();
        revert_through(&mut conn, EXISTING_USER_MIGRATION);
        conn.batch_execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 12)
            INSERT INTO user (uuid, name, slug, email, email_verified, time_zone, digest,
                    digest_hour, digest_through, admin, locked, created, modified)
                SELECT printf('00000000-0000-4000-8000-%012d', i), 'User', 'user-' || i,
                    'user' || i || '@example.com', iif(i % 3 = 0, 1800000000 + i, NULL), 'UTC', 0, 9,
                    1700000000 + i, i = 1, i % 2 = 0, 1600000000 + i, 1650000000 + i
                FROM n",
        )
        .unwrap();
        let users = user_rows(&mut conn, COLUMNS);

        run_migrations(&mut conn).unwrap();
        assert_eq!(
            user_rows(&mut conn, COLUMNS),
            users.replace("|none|", "|0|")
        );

        conn.batch_execute("UPDATE user SET email_verified = 1900000000 WHERE id = 1")
            .unwrap();
        revert_through(&mut conn, EXISTING_USER_MIGRATION);
        assert_eq!(
            user_rows(&mut conn, COLUMNS),
            users.replacen("|none|", "|1900000000|", 1)
        );
    }

    // Rebuilding the user table must keep every user and everything that hangs off one, with usage
    // alerts right after the digest and on for each user, whatever their digest. Down, the user is
    // as before, and up again, usage alerts are on again. A server from before the migration, which
    // names no usage alert, still inserts a user, with usage alerts on.
    #[test]
    fn usage_alert_migration_keeps_every_user() {
        let mut conn = setup_test_db();
        revert_through(&mut conn, DIGEST_MIGRATION);
        seed_users(&mut conn, 1024, "jwt_hash");
        run_migrations(&mut conn).unwrap();
        revert_through(&mut conn, USAGE_ALERT_MIGRATION);
        conn.batch_execute(
            "UPDATE user SET email_verified = created + 1 WHERE id % 3 = 0;
            UPDATE user SET email_verified = NULL WHERE id % 3 = 1;
            UPDATE user SET time_zone = 'Asia/Kolkata' WHERE id % 4 = 0;
            UPDATE user SET digest = id % 2, digest_hour = id % 24, digest_through = 1600000000 + id;",
        )
        .unwrap();
        assert_eq!(user_columns(&mut conn), DIGEST_USER_COLUMNS);
        assert_eq!(unique_columns(&mut conn), UNIQUE_COLUMNS);
        assert_eq!(
            count(
                &mut conn,
                "SELECT COUNT(DISTINCT ifnull(min(email_verified, 1), -1)) AS count FROM user"
            ),
            3,
            "an email that is proved, one that is assumed, and one that is neither"
        );
        let users = user_rows(&mut conn, DIGEST_USER_COLUMNS);
        let children = child_counts(&mut conn);

        for _ in 0..2 {
            // The path the server takes at startup.
            run_migrations(&mut conn).unwrap();
            assert_eq!(user_columns(&mut conn), USER_COLUMNS_NOW);
            assert_eq!(unique_columns(&mut conn), UNIQUE_COLUMNS);
            assert_eq!(user_rows(&mut conn, DIGEST_USER_COLUMNS), users);
            assert_eq!(child_counts(&mut conn), children);
            assert_eq!(
                count(
                    &mut conn,
                    "SELECT COUNT(*) AS count FROM pragma_foreign_key_check"
                ),
                0
            );
            assert_eq!(
                count(
                    &mut conn,
                    "SELECT COUNT(*) AS count FROM user WHERE usage_alert = 0"
                ),
                1024,
                "immediate"
            );

            conn.batch_execute("UPDATE user SET usage_alert = 1")
                .unwrap();
            revert_through(&mut conn, USAGE_ALERT_MIGRATION);
            assert_eq!(user_columns(&mut conn), DIGEST_USER_COLUMNS);
            assert_eq!(unique_columns(&mut conn), UNIQUE_COLUMNS);
            assert_eq!(user_rows(&mut conn, DIGEST_USER_COLUMNS), users);
            assert_eq!(child_counts(&mut conn), children);
        }

        run_migrations(&mut conn).unwrap();
        conn.batch_execute(&format!(
            "INSERT INTO user ({DIGEST_USER_COLUMNS})
                VALUES (1025, 'uuid-older', 'Older', 'older', 'older@example.com', NULL, 'UTC', 1,
                    22, 1700000000, 0, 0, 1700000000, 1700000000)"
        ))
        .unwrap();
        assert_eq!(
            count(
                &mut conn,
                "SELECT COUNT(*) AS count FROM user WHERE id = 1025 AND usage_alert = 0"
            ),
            1,
            "immediate"
        );
    }

    // Kills a rebuild, up or down, that runs while foreign keys are on, where the drop deletes every
    // row that cascades from a user.
    #[test]
    fn usage_alert_migration_refuses_to_run_while_foreign_keys_are_on() {
        fn assert_refused<T>(result: diesel::migration::Result<T>) {
            let error = result.map(drop).unwrap_err().to_string();
            assert!(error.contains("foreign_keys_must_be_off"), "{error}");
        }

        let mut conn = setup_test_db();
        revert_through(&mut conn, DIGEST_MIGRATION);
        seed_users(&mut conn, 4, "jwt_hash");
        run_migrations(&mut conn).unwrap();
        // A token does not cascade, so one alone would refuse the drop.
        conn.batch_execute("DELETE FROM token").unwrap();
        let children = child_counts(&mut conn);

        // Foreign keys are on again after this.
        revert_through(&mut conn, USAGE_ALERT_MIGRATION);
        assert_refused(conn.run_next_migration(crate::MIGRATIONS));
        assert_eq!(child_counts(&mut conn), children);

        conn.batch_execute("PRAGMA foreign_keys = OFF").unwrap();
        conn.run_next_migration(crate::MIGRATIONS).unwrap();
        conn.batch_execute("PRAGMA foreign_keys = ON").unwrap();
        assert_refused(conn.revert_last_migration(crate::MIGRATIONS));
        assert_eq!(child_counts(&mut conn), children);
    }

    // The update is guarded by the address, so a proof of an old address never verifies a new one.
    #[test]
    fn verify_email_needs_the_current_address() {
        let mut conn = setup_test_db();
        conn.batch_execute(
            "INSERT INTO user (id, uuid, name, slug, email, time_zone, digest, digest_hour,
                    digest_through, usage_alert, admin, locked, created, modified)
                VALUES (1, '00000000-0000-4000-8000-000000000001', 'User 1', 'user-1',
                    'user1@example.com', 'UTC', 0, 22, 1700000000, 0, 0, 0, 1700000000, 1700000000)",
        )
        .unwrap();
        let email: Email = "user1@example.com".parse().unwrap();
        let id = QueryUser::get_id_from_email(&mut conn, &email).unwrap();

        let old_email: Email = "old@example.com".parse().unwrap();
        assert_eq!(
            QueryUser::verify_email(&mut conn, id, &old_email, DateTime::TEST).unwrap(),
            0
        );
        assert_eq!(
            QueryUser::get(&mut conn, id).unwrap().email_verified,
            EmailVerified(None)
        );

        assert_eq!(
            QueryUser::verify_email(&mut conn, id, &email, DateTime::TEST).unwrap(),
            1
        );
        assert_eq!(
            QueryUser::get(&mut conn, id).unwrap().email_verified,
            EmailVerified(Some(DateTime::TEST))
        );
    }

    /// `n` users, each with an organization role, a user key, an API token, and an OAuth grant
    /// with a token, written with only the columns the user table had before the email verified
    /// migration, and with the token's JWT, or its hash, in `token_column`.
    fn seed_users(conn: &mut diesel::SqliteConnection, n: u32, token_column: &str) {
        conn.batch_execute(&format!(
            "INSERT INTO organization (id, uuid, name, slug, created, modified)
                VALUES (1, '00000000-0000-0000-0000-000000000001', 'Organization', 'organization', 0, 0);
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {n})
            INSERT INTO user ({USER_COLUMNS})
                SELECT i, printf('00000000-0000-4000-8000-%012d', i), 'User ' || i, 'user-' || i,
                    'user' || i || '@example.com', i % 7 = 0, i % 5 = 0, 1700000000 + i, 1700000000 + 2 * i
                FROM n;
            INSERT INTO organization_role (user_id, organization_id, role, created, modified)
                SELECT id, 1, 'leader', created, modified FROM user;
            INSERT INTO user_key (uuid, user_id, name, key_hash, creation, expiration)
                SELECT printf('00000000-0000-4000-9000-%012d', id), id, 'Key', 'hash-' || id, created, created + 1
                FROM user;
            INSERT INTO token (uuid, user_id, name, {token_column}, creation, expiration)
                SELECT printf('00000000-0000-4000-a000-%012d', id), id, 'Token', printf('%064d', id), created, created + 1
                FROM user;
            INSERT INTO oauth_grant (uuid, user_id, user_key_id, client_id, client_name, scope, resource, created, modified, expiration)
                SELECT printf('00000000-0000-4000-b000-%012d', user_id), user_id, id,
                    'https://client.example/client.json', 'Client', 'projects:read', 'https://api.example.com/mcp',
                    creation, creation, expiration
                FROM user_key;
            INSERT INTO oauth_token (grant_id, kind, token_hash, created, expiration)
                SELECT id, 0, 'token-' || id, created, expiration FROM oauth_grant;"
        ))
        .unwrap();
    }

    /// Revert every migration down to and including `migration`, as an operator rolling back
    /// would.
    fn revert_through(conn: &mut diesel::SqliteConnection, migration: &str) {
        conn.batch_execute("PRAGMA foreign_keys = OFF").unwrap();
        loop {
            let version = conn.revert_last_migration(crate::MIGRATIONS).unwrap();
            if version.to_string() == migration {
                break;
            }
        }
        conn.batch_execute("PRAGMA foreign_keys = ON").unwrap();
    }

    fn user_columns(conn: &mut diesel::SqliteConnection) -> String {
        text(
            conn,
            "SELECT group_concat(name, ', ') AS text FROM pragma_table_info('user')",
        )
    }

    fn unique_columns(conn: &mut diesel::SqliteConnection) -> String {
        text(
            conn,
            "SELECT group_concat(name, ', ') AS text FROM (
                SELECT indexed.name AS name
                FROM pragma_index_list('user') AS listed
                JOIN pragma_index_info(listed.name) AS indexed
                WHERE listed.\"unique\" = 1
                ORDER BY indexed.name
            )",
        )
    }

    /// Every user, every one of `columns`, in order.
    fn user_rows(conn: &mut diesel::SqliteConnection, columns: &str) -> String {
        text(
            conn,
            &format!(
                "SELECT group_concat(row, ';') AS text FROM (
                    SELECT concat_ws('|', {columns}) AS row FROM user ORDER BY id
                )"
            ),
        )
    }

    fn child_counts(conn: &mut diesel::SqliteConnection) -> Vec<i64> {
        CHILD_TABLES
            .iter()
            .map(|table| count(conn, &format!("SELECT COUNT(*) AS count FROM {table}")))
            .collect()
    }

    fn text(conn: &mut diesel::SqliteConnection, query: &str) -> String {
        diesel::sql_query(query)
            .get_result::<Text>(conn)
            .unwrap()
            .text
    }

    fn count(conn: &mut diesel::SqliteConnection, query: &str) -> i64 {
        diesel::sql_query(query)
            .get_result::<Count>(conn)
            .unwrap()
            .count
    }
}
