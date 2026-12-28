use bencher_json::{AlertDigest, UnsubscribeScope, UsageAlert, UserUuid};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

use crate::{context::DbConnection, schema};

/// Turn off the emails that `scope` names for the user, and change nothing else of theirs.
/// Whether the user exists.
pub fn unsubscribe(
    conn: &mut DbConnection,
    user: UserUuid,
    scope: UnsubscribeScope,
) -> diesel::QueryResult<bool> {
    let user = diesel::update(schema::user::table.filter(schema::user::uuid.eq(user)));
    match scope {
        UnsubscribeScope::Digest => user
            .set(schema::user::digest.eq(AlertDigest::Never))
            .execute(conn),
        UnsubscribeScope::UsageAlert => user
            .set(schema::user::usage_alert.eq(UsageAlert::Never))
            .execute(conn),
    }
    .map(|updated| updated > 0)
}
