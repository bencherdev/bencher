use bencher_json::Jwt;
use bencher_token::TokenKey;
#[cfg(test)]
use criterion as _;
use diesel::{RunQueryDsl as _, connection::SimpleConnection as _};
use diesel_migrations::{
    EmbeddedMigrations, HarnessWithOutput, MigrationHarness as _, embed_migrations,
};
// Linked for the bundled SQLite amalgamation, which the migrations need for `jsonb()`.
use libsqlite3_sys as _;
use sha2::{Digest as _, Sha256};

pub mod context;
pub mod error;
pub mod macros;
pub mod model;
pub mod schema;
#[cfg(any(test, feature = "test-db"))]
pub mod test_db;
#[cfg(test)]
pub mod test_util;

pub use context::ApiContext;
#[cfg(feature = "plus")]
pub use context::{HeaderMap, RateLimiting};

/// The migrations this binary carries.
///
/// Public so that tests can drive them with `MigrationHarness` directly: putting a
/// database back into the shape a migration found it in, and reading it with the
/// same binary, is how a migration's claim to leave responses unchanged is checked.
pub const MIGRATIONS: EmbeddedMigrations = embed_migrations!("./migrations");

/// The page cache the migrations run with, in `SQLite`'s negative kibibyte form:
/// 256 MiB.
///
/// A migration that rebuilds a table walks it through this cache, and the cache
/// the connection serves from is sized for serving. Measured on the
/// `report_benchmark` rebuild over 4 million synthetic rows, 64 MiB costs
/// 3,022,663 page reads and writes and 41.7s where 256 MiB costs 385,721 and
/// 18.2s. The ratio of cache to table only worsens as a table grows, so the
/// measured gap is a floor. The window is attended and nothing else is running,
/// so the memory is there to spend and it is given back below.
const MIGRATION_CACHE_SIZE: i64 = -256 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error("Failed to give the database the functions its migrations call: {0}")]
    Functions(diesel::result::Error),
    #[error("Failed to run database migrations: {0}")]
    Migrations(Box<dyn std::error::Error + Send + Sync>),
    #[error("Failed to run database pragma off: {0}")]
    PragmaOff(diesel::result::Error),
    #[error("Failed to run database pragma on: {0}")]
    PragmaOn(diesel::result::Error),
    #[error("Failed to read the database cache size: {0}")]
    CacheSize(diesel::result::Error),
    #[error("Failed to set the database cache size: {0}")]
    SetCacheSize(diesel::result::Error),
}

#[derive(diesel::QueryableByName)]
struct CacheSize {
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    cache_size: i64,
}

/// The connection's current `cache_size`, in whatever form it was set in.
fn cache_size(database: &mut context::DbConnection) -> Result<i64, MigrationError> {
    diesel::sql_query("PRAGMA cache_size")
        .get_result::<CacheSize>(database)
        .map(|pragma| pragma.cache_size)
        .map_err(MigrationError::CacheSize)
}

fn set_cache_size(
    database: &mut context::DbConnection,
    cache_size: i64,
) -> Result<(), MigrationError> {
    database
        .batch_execute(&format!("PRAGMA cache_size = {cache_size}"))
        .map_err(MigrationError::SetCacheSize)
}

/// Run the migrations with no server key, so the one that hashes legacy tokens revokes each one
/// that is still live.
pub fn run_migrations(database: &mut context::DbConnection) -> Result<(), MigrationError> {
    run_migrations_with_token_key(database, None)
}

/// Run the migrations, with the server's `token_key` to judge the legacy tokens they hash.
pub fn run_migrations_with_token_key(
    database: &mut context::DbConnection,
    token_key: Option<&TokenKey>,
) -> Result<(), MigrationError> {
    register_migration_functions(database, token_key).map_err(MigrationError::Functions)?;

    // It is not possible to enable or disable foreign key constraints in the middle of a multi-statement transaction
    // (when SQLite is not in autocommit mode).
    // Attempting to do so does not return an error; it simply has no effect.
    // https://www.sqlite.org/foreignkeys.html#fk_enable
    // Therefore, we must run all migrations with foreign key constraints disabled.
    // Still use `PRAGMA foreign_keys = OFF` in the migration scripts to disable foreign key constraints when using the CLI.
    database
        .batch_execute("PRAGMA foreign_keys = OFF")
        .map_err(MigrationError::PragmaOff)?;

    // The serving cache size is read before it is replaced, so that whatever the
    // connection was configured with is what it goes back to, on the way out and on
    // the way out of a failure alike.
    let serving_cache_size = cache_size(database)?;
    set_cache_size(database, MIGRATION_CACHE_SIZE)?;

    // `HarnessWithOutput` writes "Running migration <name>" as each one starts. A
    // migration that rebuilds a table can hold the window for a long time, and a
    // line per migration is the difference between watching it and guessing at it.
    let migrated = HarnessWithOutput::write_to_stdout(database)
        .run_pending_migrations(MIGRATIONS)
        .map(|_| ())
        .map_err(MigrationError::Migrations);
    // Restored before the migration result is unwrapped, so a failed migration does
    // not leave the connection serving from the migration window's cache.
    let restored = set_cache_size(database, serving_cache_size);
    migrated?;
    restored?;

    database
        .batch_execute("PRAGMA foreign_keys = ON")
        .map_err(MigrationError::PragmaOn)?;

    Ok(())
}

/// Give `database` the SQL functions the migrations call, which a connection needs before it
/// runs them. With no `token_key`, every legacy token is refused.
pub fn register_migration_functions(
    database: &mut context::DbConnection,
    token_key: Option<&TokenKey>,
) -> diesel::QueryResult<()> {
    macros::sql::jwt_hash_utils::register_impl(database, |jwt: String| {
        hex::encode(Sha256::digest(jwt.as_bytes()))
    })?;
    let token_key = token_key.cloned();
    macros::sql::jwt_refused_utils::register_impl(
        database,
        move |jwt: String, email: Option<String>| {
            !token_key
                .as_ref()
                .zip(email)
                .is_some_and(|(token_key, email)| accepted_legacy_token(token_key, &jwt, &email))
        },
    )
}

/// Whether the server accepted `jwt` as a legacy token of the user with `email` before it found
/// these tokens by their hash: its user is the one its JWT names.
fn accepted_legacy_token(token_key: &TokenKey, jwt: &str, email: &str) -> bool {
    jwt.parse::<Jwt>().is_ok_and(|jwt| {
        token_key
            .validate_legacy_api_key(&jwt)
            .is_ok_and(|claims| claims.sub.as_ref() == email)
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use diesel::{
        Connection as _, RunQueryDsl as _, SqliteConnection,
        connection::SimpleConnection as _,
        migration::{Migration, MigrationSource},
        sqlite::Sqlite,
    };
    use diesel_migrations::MigrationHarness as _;
    use pretty_assertions::assert_eq;

    use super::{MIGRATIONS, cache_size, register_migration_functions, run_migrations};
    use crate::test_util::setup_test_db;

    /// The tables that give a deleted row's ID to a later row. No code holds their IDs from one
    /// transaction to a later one, but for 2 tables: each is read and written by its parent's ID,
    /// its UUID, or a hash, or its ID never leaves the transaction that reads it. The 2 are found
    /// by more than the held ID: `head_version`, held by a start point, by its head and its version
    /// too, and `report_benchmark`, held by a report's delete, by its report too.
    const IDS_GIVEN_AGAIN: [&str; 21] = [
        "artifact",
        "boundary",
        "changepoint_scan",
        "commit",
        "email_change",
        "head_version",
        "metric",
        "oauth_authorization",
        "oauth_token",
        "organization_role",
        "project_role",
        "provider_pin",
        "provider_state",
        "report_benchmark",
        "report_warning",
        "runner_minute",
        "runner_spec",
        "server",
        "sso",
        "usage_alert",
        "wrong_code",
    ];

    /// The version of the migration that stops a row's ID from being given again.
    const ROW_ID_MIGRATION: &str = "20261223130000";

    /// The version of the migration that counts the tries at processing a job's results.
    const PROCESSING_TRIES_MIGRATION: &str = "20261224120000";

    #[derive(diesel::QueryableByName)]
    struct Text {
        #[diesel(sql_type = diesel::sql_types::Text)]
        text: String,
    }

    #[derive(diesel::QueryableByName)]
    struct Column {
        #[diesel(sql_type = diesel::sql_types::Integer)]
        place: i32,
        #[diesel(sql_type = diesel::sql_types::Text)]
        name: String,
        #[diesel(sql_type = diesel::sql_types::Text)]
        kind: String,
        #[diesel(sql_type = diesel::sql_types::Bool)]
        required: bool,
    }

    // Kills a table that gives a deleted row's ID to a later row while code holds its IDs: a new
    // table is either listed above or has an `AUTOINCREMENT` key, and so is a rebuilt one.
    #[test]
    fn a_table_gives_no_id_again_unless_it_is_listed() {
        let mut conn = setup_test_db();
        conn.batch_execute("PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON")
            .expect("Failed to lift the constraints");
        let given_again: Vec<String> = texts(
            &mut conn,
            "SELECT m.name AS text FROM sqlite_master AS m
                WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%'
                    AND EXISTS (SELECT 1 FROM pragma_table_info(m.name)
                        WHERE name = 'id' AND pk = 1)
                ORDER BY m.name",
        )
        .into_iter()
        .filter(|table| {
            let [first, second] = [1, 2].map(|n| {
                insert_row(&mut conn, table, n, true);
                let id = texts(
                    &mut conn,
                    &format!("SELECT CAST(id AS TEXT) AS text FROM \"{table}\""),
                );
                conn.batch_execute(&format!("DELETE FROM \"{table}\""))
                    .expect("Failed to delete a row");
                id
            });
            first == second
        })
        .collect();
        assert_eq!(given_again, IDS_GIVEN_AGAIN);
    }

    // Kills a rebuild that loses a row of a table or of its children, a column's value, a check, a
    // foreign key, an index, a trigger, or the view, on the way up, down, or up again.
    #[test]
    fn row_id_migration_keeps_every_row_and_all_of_the_schema() {
        assert_rebuild_keeps_all(ROW_ID_MIGRATION, |sql| {
            sql.replace("AUTOINCREMENT", "")
                .replace("output_sizeBIGINTCHECK(output_size>=0),", "")
        });
    }

    // Kills the same losses in the rebuild of the jobs, the `AUTOINCREMENT` of their key among them,
    // and the count in another place than after the last billed minute.
    #[test]
    fn processing_tries_migration_keeps_every_row_and_all_of_the_schema() {
        assert_rebuild_keeps_all(PROCESSING_TRIES_MIGRATION, |sql| {
            sql.replace(
                "last_billed_minuteINTEGER,\
                    processing_triesINTEGERNOTNULLDEFAULT0CHECK(processing_tries>=0),",
                "last_billed_minuteINTEGER,",
            )
        });
    }

    // Kills a rebuild that counts a try at a job from before it.
    #[test]
    fn processing_tries_migration_starts_each_job_with_none() {
        let mut conn = migrated_through(PROCESSING_TRIES_MIGRATION);
        conn.revert_last_migration(MIGRATIONS)
            .expect("Failed to revert the migration");
        for n in [1, 2] {
            insert_row(&mut conn, "job", n, true);
        }

        conn.run_next_migration(MIGRATIONS)
            .expect("Failed to run the migration");

        assert_eq!(
            texts(
                &mut conn,
                "SELECT CAST(processing_tries AS TEXT) AS text FROM job"
            ),
            ["0", "0"]
        );
    }

    // Kills a rebuild, on the way up, down, or up again, that gives the ID of a deleted newest job to
    // the next one.
    #[test]
    fn processing_tries_migration_gives_no_job_id_again() {
        let mut conn = migrated_through(PROCESSING_TRIES_MIGRATION);
        conn.revert_last_migration(MIGRATIONS)
            .expect("Failed to revert the migration");
        // The ID that the newest job gets, which is then deleted.
        let newest = |conn: &mut SqliteConnection| {
            insert_row(conn, "job", 2, true);
            let id = texts(conn, "SELECT CAST(MAX(id) AS TEXT) AS text FROM job");
            conn.batch_execute("DELETE FROM job WHERE id = (SELECT MAX(id) FROM job)")
                .expect("Failed to delete the newest job");
            id
        };
        insert_row(&mut conn, "job", 1, true);
        assert_eq!(newest(&mut conn), ["2"]);

        conn.run_next_migration(MIGRATIONS)
            .expect("Failed to run the migration");
        assert_eq!(newest(&mut conn), ["3"], "on the way up");
        conn.revert_last_migration(MIGRATIONS)
            .expect("Failed to revert the migration again");
        assert_eq!(newest(&mut conn), ["4"], "on the way down");
        conn.run_next_migration(MIGRATIONS)
            .expect("Failed to run the migration again");
        assert_eq!(newest(&mut conn), ["5"], "on the way up again");
    }

    // Kills a migration that leaves a table or an index of its own behind on the way down, or that
    // takes one of another migration.
    #[test]
    fn ci_access_migration_reverts_to_the_schema_of_before() {
        assert_reverts_to_the_schema_of_before("ci_access");
    }

    // Kills a rebuild that runs while foreign keys are on, where a drop deletes the table's rows and
    // every row that cascades from them.
    #[test]
    fn row_id_migration_refuses_to_run_while_foreign_keys_are_on() {
        let mut conn = migrated_through(ROW_ID_MIGRATION);
        insert_row(&mut conn, "organization", 1, true);
        conn.batch_execute("PRAGMA foreign_keys = ON")
            .expect("Failed to turn foreign keys on");

        let refused = conn.revert_last_migration(MIGRATIONS).map(drop);

        assert_foreign_keys_refused(&refused);
        assert_eq!(
            texts(&mut conn, "SELECT name AS text FROM organization").len(),
            1
        );
    }

    // Kills the same in the rebuild of the jobs, up or down, which would delete each job's executions
    // and its callback.
    #[test]
    fn processing_tries_migration_refuses_to_run_while_foreign_keys_are_on() {
        let mut conn = migrated_through(PROCESSING_TRIES_MIGRATION);
        for table in ["job", "job_execution", "job_callback", "job_github"] {
            insert_row(&mut conn, table, 1, true);
        }
        let foreign_keys = |conn: &mut SqliteConnection, on: &str| {
            conn.batch_execute(&format!("PRAGMA foreign_keys = {on}"))
                .expect("Failed to set the foreign keys");
        };

        foreign_keys(&mut conn, "ON");
        assert_foreign_keys_refused(&conn.revert_last_migration(MIGRATIONS).map(drop));
        foreign_keys(&mut conn, "OFF");
        conn.revert_last_migration(MIGRATIONS)
            .expect("Failed to revert the migration");
        foreign_keys(&mut conn, "ON");
        assert_foreign_keys_refused(&conn.run_next_migration(MIGRATIONS).map(drop));

        for table in ["job", "job_execution", "job_callback", "job_github"] {
            let rows = texts(
                &mut conn,
                &format!("SELECT CAST(COUNT(*) AS TEXT) AS text FROM {table}"),
            );
            assert_eq!(rows, ["1"], "{table}");
        }
    }

    /// Fill every table as it was before the migration, then run the migration, revert it, and run it
    /// again. Every row and all of the schema stay, once `without_new` takes from the SQL what the
    /// migration adds.
    fn assert_rebuild_keeps_all(version: &str, without_new: impl Fn(&str) -> String) {
        let (mut conn, migration) = before_migration(version);
        let rows = fill_tables(&mut conn);
        let (schema_before, rows_before) = (schema(&mut conn), rows(&mut conn));

        conn.run_migration(&migration)
            .expect("Failed to run the migration");
        let up = schema(&mut conn);
        let old = |schema: &[String]| -> Vec<String> {
            schema.iter().map(|sql| without_new(sql)).collect()
        };
        assert_eq!(old(&up), old(&schema_before));
        assert_eq!(rows(&mut conn), rows_before);

        conn.revert_migration(&migration)
            .expect("Failed to revert the migration");
        assert_eq!(schema(&mut conn), schema_before);
        assert_eq!(rows(&mut conn), rows_before);

        conn.run_migration(&migration)
            .expect("Failed to run the migration again");
        assert_eq!(schema(&mut conn), up);
        assert_eq!(rows(&mut conn), rows_before);
    }

    // Kills a later rebuild, up or down, that gives a deleted row's ID to a later row, with an older row
    // left or with none: one that loses the `AUTOINCREMENT` keyword, or whose new table goes on from
    // any ID but the highest that the old one gave, such as that of another table.
    #[test]
    fn a_later_migration_gives_no_id_again() {
        let (mut conn, later) = before_later_migrations();
        conn.batch_execute("PRAGMA ignore_check_constraints = ON")
            .expect("Failed to lift the constraints");
        let mut last_ids = BTreeMap::<String, i64>::new();
        // Empty each table, then give it 1 or 2 rows and delete the newest.
        let mut give_ids = |conn: &mut SqliteConnection, is_row_left: bool, after: &str| {
            let tables = texts(
                conn,
                "SELECT name AS text FROM sqlite_master WHERE type = 'table'",
            );
            // A table that loses the keyword stays, and only one that is gone goes.
            last_ids.retain(|table, _| tables.contains(table));
            for table in texts(
                conn,
                "SELECT name AS text FROM sqlite_master
                    WHERE type = 'table' AND sql LIKE '%AUTOINCREMENT%'",
            ) {
                if !last_ids.contains_key(&table) {
                    // No 2 tables go on from the same ID
                    let last_id = last_ids.values().max().unwrap_or(&0) + 100;
                    conn.batch_execute(&format!(
                        "DELETE FROM sqlite_sequence WHERE name = '{table}';
                            INSERT INTO sqlite_sequence (name, seq) VALUES ('{table}', {last_id})"
                    ))
                    .expect("Failed to set the sequence");
                    last_ids.insert(table, last_id);
                }
            }
            for (table, last_id) in &mut last_ids {
                // The migration may have added rows of its own
                let highest = format!(
                    "SELECT CAST(MAX(id) AS TEXT) AS text FROM \"{table}\" HAVING MAX(id) > {last_id}"
                );
                if let Some(id) = texts(conn, &highest).first() {
                    *last_id = id.parse().expect("an ID");
                }
                conn.batch_execute(&format!("DELETE FROM \"{table}\""))
                    .expect("Failed to delete the rows");
                for n in 1..=1 + u8::from(is_row_left) {
                    insert_row(conn, table, n, n == 1);
                    let id = texts(conn, "SELECT CAST(last_insert_rowid() AS TEXT) AS text")
                        .concat()
                        .parse::<i64>()
                        .expect("an ID");
                    assert_eq!(id, *last_id + 1, "{table}, after {after}");
                    *last_id = id;
                }
                conn.batch_execute(&format!("DELETE FROM \"{table}\" WHERE id = {last_id}"))
                    .expect("Failed to delete the newest row");
            }
        };

        let mut after = "the first migration of the IDs".to_owned();
        for migration in &later {
            for (is_up, is_row_left) in [
                (true, false),
                (false, false),
                (true, true),
                (false, true),
                (true, false),
            ] {
                give_ids(&mut conn, is_row_left, &after);
                after = step(migration.as_ref(), is_up);
                run_step(&mut conn, migration.as_ref(), is_up)
                    .unwrap_or_else(|e| panic!("Failed to run {after}: {e}"));
            }
        }
        give_ids(&mut conn, false, &after);
    }

    // Kills a later rebuild, up or down, that runs while foreign keys are on, where the drop deletes
    // every row that cascades from the table, or empties the column that names it.
    #[test]
    fn a_later_migration_refuses_foreign_keys_or_does_the_same_with_them() {
        let (mut conn, later) = before_later_migrations();
        for migration in &later {
            for is_up in [true, false, true] {
                let step = step(migration.as_ref(), is_up);
                let run = |conn: &mut SqliteConnection| {
                    run_step(conn, migration.as_ref(), is_up)
                        .unwrap_or_else(|e| panic!("Failed to run {step}: {e}"));
                };
                refill_tables(&mut conn);
                let expected = conn.test_transaction(|conn| {
                    run(conn);
                    diesel::QueryResult::Ok(all_rows(conn))
                });

                set_foreign_keys(&mut conn, "ON");
                let ran = run_step(&mut conn, migration.as_ref(), is_up);
                set_foreign_keys(&mut conn, "OFF");
                if let Err(e) = ran {
                    assert_foreign_keys_refused(&Err(format!("{step}: {e}").into()));
                    run(&mut conn);
                }

                assert_eq!(all_rows(&mut conn), expected, "{step}");
            }
        }
    }

    /// A database whose newest migration is the one that stops a row's ID from being given again, with
    /// foreign keys off, and every later migration.
    fn before_later_migrations() -> (SqliteConnection, Vec<Box<dyn Migration<Sqlite>>>) {
        let mut conn = SqliteConnection::establish(":memory:")
            .expect("Failed to create an in-memory database");
        register_migration_functions(&mut conn, None).expect("Failed to register the functions");
        set_foreign_keys(&mut conn, "OFF");
        let mut migrations = conn
            .pending_migrations(MIGRATIONS)
            .expect("Failed to list the migrations");
        let row_id = migrations
            .iter()
            .position(|migration| migration.name().version().to_string() == ROW_ID_MIGRATION)
            .expect("the migration");
        let later = migrations.split_off(row_id + 1);
        conn.run_migrations(&migrations)
            .expect("Failed to run the migrations");
        (conn, later)
    }

    fn step(migration: &dyn Migration<Sqlite>, is_up: bool) -> String {
        format!("{} {}", migration.name(), if is_up { "up" } else { "down" })
    }

    fn run_step(
        conn: &mut SqliteConnection,
        migration: &dyn Migration<Sqlite>,
        is_up: bool,
    ) -> diesel::migration::Result<()> {
        if is_up {
            conn.run_migration(migration)
        } else {
            conn.revert_migration(migration)
        }
        .map(drop)
    }

    fn set_foreign_keys(conn: &mut SqliteConnection, on: &str) {
        conn.batch_execute(&format!("PRAGMA foreign_keys = {on}"))
            .expect("Failed to set the foreign keys");
    }

    /// Empty every table and fill it again, with each row that names another naming one that is there.
    fn refill_tables(conn: &mut SqliteConnection) {
        for table in tables(conn) {
            conn.batch_execute(&format!("DELETE FROM \"{table}\""))
                .expect("Failed to delete the rows");
        }
        // Each table gives the IDs 1 and 2 again
        conn.batch_execute("DELETE FROM sqlite_sequence")
            .expect("Failed to delete the sequences");
        let _rows = fill_tables(conn);
        let references = texts(
            conn,
            r#"SELECT format('UPDATE "%w" SET "%w" = (SELECT "%w" FROM "%w" AS parent
                    WHERE parent.rowid = "%w".rowid) WHERE "%w" IS NOT NULL',
                    m.name, f."from", f."to", f."table", m.name, f."from") AS text
                FROM sqlite_master AS m, pragma_foreign_key_list(m.name) AS f
                WHERE m.type = 'table'"#,
        );
        conn.batch_execute(&references.join(";"))
            .expect("Failed to name the rows");
        let missing = "SELECT \"table\" AS text FROM pragma_foreign_key_check";
        assert_eq!(texts(conn, missing), Vec::<String>::new());
    }

    fn tables(conn: &mut SqliteConnection) -> Vec<String> {
        texts(
            conn,
            "SELECT name AS text FROM sqlite_master WHERE type = 'table'
                AND name NOT LIKE 'sqlite_%' AND name != '__diesel_schema_migrations'
                ORDER BY name",
        )
    }

    /// Every row of every table, with the columns it has now.
    fn all_rows(conn: &mut SqliteConnection) -> Vec<String> {
        tables(conn)
            .iter()
            .flat_map(|table| {
                let rows = dump(conn, table);
                texts(conn, &rows)
            })
            .collect()
    }

    /// Run the migration with this name, revert it, and run it again: the way down gives back the
    /// schema of before, and the way up again the one of the first way up.
    fn assert_reverts_to_the_schema_of_before(name: &str) {
        let (mut conn, migration) = before_migration(&version_of(name));
        let before = schema(&mut conn);

        conn.run_migration(&migration)
            .expect("Failed to run the migration");
        let up = schema(&mut conn);
        assert_ne!(up, before);

        conn.revert_migration(&migration)
            .expect("Failed to revert the migration");
        assert_eq!(schema(&mut conn), before);

        conn.run_migration(&migration)
            .expect("Failed to run the migration again");
        assert_eq!(schema(&mut conn), up);
    }

    /// A database as the migration of `version` finds it, with foreign keys off, and the migration.
    fn before_migration(version: &str) -> (SqliteConnection, Box<dyn Migration<Sqlite>>) {
        let mut conn = SqliteConnection::establish(":memory:")
            .expect("Failed to create an in-memory database");
        register_migration_functions(&mut conn, None).expect("Failed to register the functions");
        conn.batch_execute("PRAGMA foreign_keys = OFF")
            .expect("Failed to turn foreign keys off");
        for migration in conn
            .pending_migrations(MIGRATIONS)
            .expect("Failed to list the migrations")
        {
            if migration.name().version().to_string() == version {
                return (conn, migration);
            }
            conn.run_migration(&migration)
                .expect("Failed to run a migration");
        }
        panic!("No migration has the version {version}");
    }

    /// The version of the migration with this name, whatever its date.
    fn version_of(name: &str) -> String {
        MigrationSource::<Sqlite>::migrations(&MIGRATIONS)
            .expect("Failed to read the migrations")
            .into_iter()
            .find_map(|migration| {
                let full = migration.name().to_string();
                let (_date, rest) = full.split_once('_')?;
                (rest == name).then(|| migration.name().version().to_string())
            })
            .expect("the migration")
    }

    /// A database whose newest migration is `version`'s, with foreign keys off.
    fn migrated_through(version: &str) -> SqliteConnection {
        let mut conn = setup_test_db();
        conn.batch_execute("PRAGMA foreign_keys = OFF")
            .expect("Failed to turn foreign keys off");
        loop {
            let last = conn
                .applied_migrations()
                .expect("Failed to list the migrations")
                .into_iter()
                .next()
                .expect("a migration");
            if last.to_string() == version {
                return conn;
            }
            conn.revert_last_migration(MIGRATIONS)
                .expect("Failed to revert a later migration");
        }
    }

    fn assert_foreign_keys_refused(migrated: &diesel::migration::Result<()>) {
        assert!(
            migrated
                .as_ref()
                .is_err_and(|e| e.to_string().contains("foreign_keys_must_be_off")),
            "{migrated:?}"
        );
    }

    // Kills a setup migration that changes a table that was there or any of its rows, or a down
    // migration that leaves something behind.
    #[test]
    fn setup_migration_adds_2_tables_and_their_lookups_and_nothing_else() {
        let (mut conn, migration) = before_migration(&version_of("oauth_setup"));
        let rows = fill_tables(&mut conn);
        let (before, rows_before) = (schema(&mut conn), rows(&mut conn));

        conn.run_migration(&migration)
            .expect("Failed to run the migration");
        let up = schema(&mut conn);
        let (added, kept): (Vec<_>, Vec<_>) =
            up.iter().cloned().partition(|sql| !before.contains(sql));
        assert_eq!(kept, before);
        assert_eq!(rows(&mut conn), rows_before);
        let tables: Vec<_> = added
            .iter()
            .filter(|sql| sql.starts_with("table"))
            .collect();
        assert_eq!(tables.len(), 2, "{tables:?}");
        // A repository is looked up by its name in each table that can name it.
        for (table, name, column) in [
            (
                "project_setup",
                "index_project_setup_repository",
                "repository",
            ),
            (
                "linked_repository",
                "index_linked_repository_full_name",
                "lower(full_name)",
            ),
        ] {
            let index = format!("index{name}{table}CREATEINDEX{name}ON{table}({column})");
            assert!(added.contains(&index), "{index}: {added:?}");
        }
        assert!(
            added.iter().all(|sql| {
                [
                    "oauth_setup",
                    "project_setup",
                    "index_linked_repository_full_name",
                ]
                .iter()
                .any(|name| sql.contains(name))
            }),
            "{added:?}"
        );

        conn.revert_migration(&migration)
            .expect("Failed to revert the migration");
        assert_eq!(schema(&mut conn), before);
        assert_eq!(rows(&mut conn), rows_before);

        conn.run_migration(&migration)
            .expect("Failed to run the migration again");
        assert_eq!(schema(&mut conn), up);
        assert_eq!(rows(&mut conn), rows_before);
    }

    // Kills a rebuild of the setups that loses a row, a value, an index, or a foreign key on the way up,
    // down, or up again, that puts a new column elsewhere, that changes another table, or that starts a
    // setup from before at another time than its approval.
    #[test]
    fn setup_steps_migration_keeps_every_setup_and_starts_each_at_its_approval() {
        let (mut conn, migration) = before_migration(&version_of("project_setup_steps"));
        let rows = fill_tables(&mut conn);
        let (before, rows_before) = (schema(&mut conn), rows(&mut conn));

        conn.run_migration(&migration)
            .expect("Failed to run the migration");
        let up = schema(&mut conn);
        let mut expected: Vec<_> = before
            .iter()
            .map(|sql| {
                if sql.starts_with("tableproject_setup") {
                    sql.replace(
                        "repository_urlTEXT,",
                        "repository_urlTEXT,repository_idBIGINT,",
                    )
                    .replace(
                        "grant_idINTEGER,",
                        "grant_idINTEGER,project_key_idINTEGER,key_usedBIGINT,",
                    )
                    .replace(
                        "installedBIGINT,approvedBIGINTNOTNULL,",
                        "installedBIGINT,startedBIGINTNOTNULL,approvedBIGINTNOTNULL,\
                                last_requestBIGINT,refusalTEXT,\
                                baselineBIGINT,baseline_report_idINTEGER,\
                                checkedBIGINT,checked_report_idINTEGER,\
                                closedBIGINT,closed_byINTEGER,",
                    )
                    .replace(
                        "REFERENCESoauth_grant(id)ONDELETESETNULL",
                        "REFERENCESoauth_grant(id)ONDELETESETNULL,\
                                FOREIGNKEY(project_key_id)REFERENCESproject_key(id)ONDELETESETNULL,\
                                FOREIGNKEY(baseline_report_id)REFERENCESreport(id)ONDELETESETNULL,\
                                FOREIGNKEY(checked_report_id)REFERENCESreport(id)ONDELETESETNULL,\
                                FOREIGNKEY(closed_by)REFERENCESuser(id),\
                                CHECK((closedISNULL)=(closed_byISNULL))",
                    )
                } else {
                    sql.clone()
                }
            })
            .chain(
                [
                    ("repository_url", "lower(repository_url)"),
                    ("repository_id", "repository_id"),
                    ("project_key", "project_key_id"),
                    ("baseline_report", "baseline_report_id"),
                    ("checked_report", "checked_report_id"),
                    ("closed_by", "closed_by"),
                ]
                .map(|(name, column)| {
                    format!(
                        "indexindex_project_setup_{name}project_setup\
                            CREATEINDEXindex_project_setup_{name}ONproject_setup({column})"
                    )
                }),
            )
            .collect();
        expected.sort();
        let mut sorted = up.clone();
        sorted.sort();
        assert_eq!(sorted, expected);
        assert_eq!(rows(&mut conn), rows_before);
        let news = "SELECT project_id || ' ' || json_array(started - approved, repository_id,
                project_key_id, key_used, last_request, refusal, baseline, baseline_report_id,
                checked, checked_report_id, closed, closed_by) AS text FROM project_setup ORDER BY project_id";
        let none = "[0,null,null,null,null,null,null,null,null,null,null,null]";
        assert_eq!(
            texts(&mut conn, news),
            [format!("1 {none}"), format!("2 {none}")]
        );

        conn.revert_migration(&migration)
            .expect("Failed to revert the migration");
        assert_eq!(schema(&mut conn), before);
        assert_eq!(rows(&mut conn), rows_before);

        conn.run_migration(&migration)
            .expect("Failed to run the migration again");
        assert_eq!(schema(&mut conn), up);
        assert_eq!(rows(&mut conn), rows_before);
    }

    // Kills a rebuild that loses a row of a table, a report's value, an index, a foreign key, or the
    // `AUTOINCREMENT` key on the way up, down, or up again, or that puts a new column elsewhere.
    #[test]
    fn report_ci_migration_keeps_every_row_and_adds_3_columns_and_2_indexes() {
        let (mut conn, migration) = before_migration(&version_of("report_ci"));
        let rows = fill_tables(&mut conn);
        // `fill_tables` gives every number of a row the same value, which would hide 2 columns that
        // the copy swaps.
        let numbers = texts(
            &mut conn,
            "SELECT name || ' = ' || (cid * 10) || ' + id' AS text
                FROM pragma_table_info('report') WHERE type != 'TEXT' AND name != 'id'",
        );
        conn.batch_execute(&format!(
            "UPDATE report SET {} WHERE id = 1",
            numbers.join(", ")
        ))
        .expect("Failed to give each number its own value");
        let (before, rows_before) = (schema(&mut conn), rows(&mut conn));

        conn.run_migration(&migration)
            .expect("Failed to run the migration");
        let up = schema(&mut conn);
        let mut expected: Vec<_> = before
            .iter()
            .map(|sql| {
                if sql.starts_with("tablereportreport") {
                    sql.replace(
                        "project_key_idINTEGER,",
                        "project_key_idINTEGER,ci_access_idINTEGER,repositoryTEXT,pull_requestBIGINT,",
                    )
                    .replace(
                        "REFERENCESproject_key(id)ONDELETESETNULL,",
                        "REFERENCESproject_key(id)ONDELETESETNULL,\
                            FOREIGNKEY(ci_access_id)REFERENCESci_access(id)ONDELETESETNULL,",
                    )
                } else {
                    sql.clone()
                }
            })
            .chain([
                "indexindex_report_ci_accessreport\
                    CREATEINDEXindex_report_ci_accessONreport(ci_access_id)"
                    .to_owned(),
                "indexindex_report_pull_requestreport\
                    CREATEINDEXindex_report_pull_requestONreport(project_id,created)\
                    WHEREpull_requestISNOTNULL"
                    .to_owned(),
            ])
            .collect();
        expected.sort();
        let mut sorted = up.clone();
        sorted.sort();
        assert_eq!(sorted, expected);
        assert_eq!(rows(&mut conn), rows_before);
        assert_eq!(
            texts(
                &mut conn,
                "SELECT uuid AS text FROM report WHERE ci_access_id IS NOT NULL
                    OR repository IS NOT NULL OR pull_request IS NOT NULL"
            ),
            Vec::<String>::new()
        );

        conn.revert_migration(&migration)
            .expect("Failed to revert the migration");
        assert_eq!(schema(&mut conn), before);
        assert_eq!(rows(&mut conn), rows_before);

        conn.run_migration(&migration)
            .expect("Failed to run the migration again");
        assert_eq!(schema(&mut conn), up);
        assert_eq!(rows(&mut conn), rows_before);
    }

    // Kills a rebuild of the jobs that loses a row, a column's value, an index, a check, or a foreign
    // key on the way up, down, or up again, or that puts the code in another place than after the error.
    #[test]
    fn job_error_code_migration_keeps_every_row_and_all_of_the_schema() {
        assert_rebuild_keeps_all(&version_of("job_error_code"), |sql| {
            if sql.starts_with("tablejobjob") {
                sql.replace(
                    "errorTEXT,error_codeINTEGERCHECK(error_code>=0),",
                    "errorTEXT,",
                )
            } else {
                sql.to_owned()
            }
        });
    }

    // Kills a rebuild whose copy swaps 2 columns that hold the same kind of number, and one that gives
    // a code to a job from before it.
    #[test]
    fn job_error_code_migration_copies_each_column_to_its_own() {
        let (mut conn, migration) = before_migration(&version_of("job_error_code"));
        conn.batch_execute("PRAGMA ignore_check_constraints = ON")
            .expect("Failed to lift the constraints");
        for n in [1, 2] {
            insert_row(&mut conn, "job", n, true);
        }
        let numbers = texts(
            &mut conn,
            "SELECT name || ' = ' || ((cid + 1) * 10) || ' + id' AS text
                FROM pragma_table_info('job') WHERE type != 'TEXT' AND name != 'id'",
        );
        assert!(numbers.len() > 10, "{numbers:?}");
        conn.batch_execute(&format!("UPDATE job SET {}", numbers.join(", ")))
            .expect("Failed to give each number its own value");
        let jobs = dump(&mut conn, "job");
        let before = texts(&mut conn, &jobs);
        assert_eq!(before.len(), 2);

        for up in [true, false, true] {
            if up {
                conn.run_migration(&migration)
            } else {
                conn.revert_migration(&migration)
            }
            .expect("Failed to run the migration");
            assert_eq!(texts(&mut conn, &jobs), before, "up {up}");
            if up {
                let coded = "SELECT uuid AS text FROM job WHERE error_code IS NOT NULL";
                assert_eq!(texts(&mut conn, coded), Vec::<String>::new());
            }
        }
    }

    /// Fill every table, and get what reads every row of each, with the columns it has now.
    fn fill_tables(
        conn: &mut SqliteConnection,
    ) -> impl Fn(&mut SqliteConnection) -> Vec<String> + use<> {
        let tables = texts(
            conn,
            "SELECT name AS text FROM sqlite_master WHERE type = 'table'
                AND name NOT LIKE 'sqlite_%' AND name != '__diesel_schema_migrations'
                ORDER BY name",
        );
        conn.batch_execute("PRAGMA ignore_check_constraints = ON")
            .expect("Failed to lift the constraints");
        for table in &tables {
            for (n, every_column) in [(1, true), (2, false)] {
                // The one server is its first row.
                if table != "server" || n == 1 {
                    insert_row(conn, table, n, every_column);
                }
            }
        }
        conn.batch_execute("PRAGMA ignore_check_constraints = OFF")
            .expect("Failed to put the constraints back");
        let dumps: Vec<String> = tables.iter().map(|table| dump(conn, table)).collect();
        let rows = move |conn: &mut SqliteConnection| -> Vec<String> {
            dumps.iter().flat_map(|dump| texts(conn, dump)).collect()
        };
        assert_eq!(
            rows(conn).len(),
            2 * tables.len() - 1,
            "every table is filled"
        );
        rows
    }

    fn texts(conn: &mut SqliteConnection, query: &str) -> Vec<String> {
        diesel::sql_query(query)
            .load::<Text>(conn)
            .expect("Failed to read a list")
            .into_iter()
            .map(|Text { text }| text)
            .collect()
    }

    /// Insert row `n` of a table, with a value of its own in every column it must hold, and in
    /// each other column too when `every_column`. No other column of row 1 or 2 holds the same value, so
    /// a copy that mixes up 2 columns changes both. A new row's ID is the one the table gives it.
    fn insert_row(conn: &mut SqliteConnection, table: &str, n: u8, every_column: bool) {
        // A plan holds either a metered plan or a licensed plan and its license.
        let left_out: &[&str] = match (table, every_column) {
            ("plan", true) => &["licensed_plan", "license"],
            ("plan", false) => &["metered_plan"],
            _ => &[],
        };
        let (names, values): (Vec<String>, Vec<String>) = diesel::sql_query(format!(
            "SELECT cid AS place, name, type AS kind, (\"notnull\" OR pk > 0) AS required
                FROM pragma_table_info('{table}') WHERE name != 'id'"
        ))
        .load::<Column>(conn)
        .expect("Failed to read a table's columns")
        .into_iter()
        .filter(|Column { name, required, .. }| {
            (*required || every_column || table == "plan") && !left_out.contains(&name.as_str())
        })
        .map(
            |Column {
                 place, name, kind, ..
             }| {
                let number = 2 * place + i32::from(n);
                let value = match kind.as_str() {
                    "TEXT" => format!("'{table} {name} {n}'"),
                    "BLOB" => format!("x'{number:02x}'"),
                    "DOUBLE" => format!("{number}.5"),
                    _ => number.to_string(),
                };
                (format!("\"{name}\""), value)
            },
        )
        .unzip();
        conn.batch_execute(&format!(
            "INSERT INTO \"{table}\" ({}) VALUES ({})",
            names.join(", "),
            values.join(", ")
        ))
        .unwrap_or_else(|e| panic!("Failed to insert a row of {table}: {e}"));
    }

    /// The query for every row of a table, each with the name and the exact value of each column the
    /// table has now.
    fn dump(conn: &mut SqliteConnection, table: &str) -> String {
        let columns = texts(
            conn,
            &format!(
                "SELECT '''' || name || ''', quote(\"' || name || '\")' AS text
                    FROM pragma_table_info('{table}')"
            ),
        );
        format!(
            "SELECT '{table} ' || json_object({}) AS text FROM \"{table}\" ORDER BY rowid",
            columns.join(", ")
        )
    }

    /// Every table, index, trigger, and view as its SQL, without the quotes that a rename puts
    /// around a table's name and without white space.
    fn schema(conn: &mut SqliteConnection) -> Vec<String> {
        texts(
            conn,
            "SELECT type || ' ' || name || ' ' || tbl_name || ' ' || COALESCE(sql, '') AS text
                FROM sqlite_master ORDER BY type, name",
        )
        .into_iter()
        .map(|sql| {
            sql.chars()
                .filter(|c| !c.is_whitespace() && *c != '"')
                .collect()
        })
        .collect()
    }

    #[derive(diesel::QueryableByName)]
    struct TableName {
        #[diesel(sql_type = diesel::sql_types::Text)]
        name: String,
    }

    #[derive(diesel::QueryableByName)]
    struct KeyColumn {
        #[diesel(sql_type = diesel::sql_types::Text)]
        table: String,
        #[diesel(sql_type = diesel::sql_types::Text)]
        key: String,
        #[diesel(sql_type = diesel::sql_types::Nullable<diesel::sql_types::Text>)]
        column: Option<String>,
    }

    // The planner runs on its structural heuristics: a statistics table left behind
    // by `ANALYZE` would steer it into scanning instead of using the indexes.
    #[test]
    fn migrations_leave_no_planner_statistics_behind() {
        let mut conn = SqliteConnection::establish(":memory:")
            .expect("Failed to create an in-memory database");

        run_migrations(&mut conn).expect("Failed to run migrations");

        let statistics_tables: Vec<String> =
            diesel::sql_query("SELECT name FROM sqlite_master WHERE name LIKE 'sqlite_stat%'")
                .load::<TableName>(&mut conn)
                .expect("Failed to list the statistics tables")
                .into_iter()
                .map(|table| table.name)
                .collect();
        assert!(
            statistics_tables.is_empty(),
            "the migrations leave no statistics tables behind, found {statistics_tables:?}"
        );
    }

    // Deleting a parent row looks up its children in every table that references it,
    // which walks the whole table unless the child columns lead the rowid alias or an index.
    #[test]
    fn migrations_index_every_foreign_key() {
        let mut conn = SqliteConnection::establish(":memory:")
            .expect("Failed to create an in-memory database");

        run_migrations(&mut conn).expect("Failed to run migrations");

        let foreign_keys = key_columns(
            &mut conn,
            r#"SELECT m.name AS "table", CAST(f.id AS TEXT) AS "key", f."from" AS "column"
                FROM sqlite_master AS m, pragma_foreign_key_list(m.name) AS f
                WHERE m.type = 'table'
                    AND m.name NOT LIKE 'sqlite_%'
                    AND m.name != '__diesel_schema_migrations'
                ORDER BY m.name, f.id, f.seq"#,
        );
        let indexes = key_columns(
            &mut conn,
            r#"SELECT m.name AS "table", i.name AS "key", c.name AS "column", c.seqno AS position
                FROM sqlite_master AS m,
                    pragma_index_list(m.name) AS i,
                    pragma_index_info(i.name) AS c
                WHERE m.type = 'table' AND i.partial = 0
                UNION ALL
                SELECT m.name, 'rowid', c.name, 0
                FROM sqlite_master AS m, pragma_table_info(m.name) AS c
                WHERE m.type = 'table'
                    AND c.pk = 1
                    AND upper(c.type) = 'INTEGER'
                    AND NOT EXISTS (SELECT 1 FROM pragma_table_info(m.name) WHERE pk > 1)
                ORDER BY "table", "key", position"#,
        );

        let unindexed: BTreeSet<String> = foreign_keys
            .iter()
            .filter(|((table, _), columns)| {
                !indexes.iter().any(|((indexed_table, _), indexed_columns)| {
                    indexed_table == table && leads(indexed_columns, columns)
                })
            })
            .map(|((table, _), columns)| {
                let columns: Vec<&str> = columns.iter().flatten().map(String::as_str).collect();
                format!("{table}.{}", columns.join(", "))
            })
            .collect();
        assert!(
            unindexed.is_empty(),
            "every foreign key's columns lead an index, these do not: {unindexed:?}"
        );
    }

    /// The columns of every key the query reads, in key order, by table and key.
    fn key_columns(
        conn: &mut SqliteConnection,
        query: &str,
    ) -> BTreeMap<(String, String), Vec<Option<String>>> {
        let mut keys = BTreeMap::<_, Vec<_>>::new();
        for KeyColumn { table, key, column } in diesel::sql_query(query)
            .load::<KeyColumn>(conn)
            .expect("Failed to read the keys")
        {
            keys.entry((table, key)).or_default().push(column);
        }
        keys
    }

    /// Whether the index leads with exactly the key's columns, in any order.
    fn leads(index: &[Option<String>], key: &[Option<String>]) -> bool {
        index.get(..key.len()).is_some_and(|leading| {
            let mut leading = leading.to_vec();
            let mut key = key.to_vec();
            leading.sort_unstable();
            key.sort_unstable();
            leading == key
        })
    }

    // Pending migrations are keyed by version, so a second migration of a version is dropped
    // without a word and never runs.
    #[test]
    fn migrations_have_unique_versions() {
        let mut versions = BTreeMap::<String, Vec<String>>::new();
        for migration in MigrationSource::<Sqlite>::migrations(&MIGRATIONS)
            .expect("Failed to read the migrations")
        {
            let name = migration.name();
            versions
                .entry(name.version().to_string())
                .or_default()
                .push(name.to_string());
        }
        let shared: Vec<&Vec<String>> = versions.values().filter(|names| names.len() > 1).collect();
        assert!(
            shared.is_empty(),
            "every migration has a version of its own, these share one: {shared:?}"
        );
    }

    // The connection that runs the migrations is the connection the API then serves
    // from, so the window's cache size has to be handed back when the window closes.
    #[test]
    fn migrations_leave_the_cache_size_where_they_found_it() {
        let mut conn = SqliteConnection::establish(":memory:")
            .expect("Failed to create an in-memory database");
        conn.batch_execute("PRAGMA cache_size = -8192")
            .expect("Failed to set the serving cache size");

        run_migrations(&mut conn).expect("Failed to run migrations");

        assert_eq!(
            cache_size(&mut conn).expect("Failed to read the cache size"),
            -8192,
            "the migrations give back the cache size they were handed"
        );
    }
}
