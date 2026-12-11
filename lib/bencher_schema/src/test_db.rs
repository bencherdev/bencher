//! Migrated databases for tests.
//!
//! The migrations run once, into a template file that every test process shares, and each test
//! database starts as a copy of it. The template is named by a digest of the migrations this build
//! embeds, the code that runs them and builds it, and the `SQLite` that ran them, so a changed
//! migration never meets an old template.
//!
//! A test database never has to survive a crash, so its connections skip `fsync`.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use diesel::{Connection as _, ConnectionError, connection::SimpleConnection as _};

use crate::{MigrationError, context::DbConnection, run_migrations};

/// The digest of the files that decide what the template holds, from the build script.
const DIGEST: &str = env!("BENCHER_TEST_DB_DIGEST");

#[derive(Debug, thiserror::Error)]
pub enum TestDbError {
    #[error("Failed to create the template directory: {0}")]
    TemplateDir(io::Error),
    #[error("Failed to create the template file: {0}")]
    TemplateFile(io::Error),
    #[error("The template's path is not UTF-8: {}", .0.display())]
    TemplatePath(PathBuf),
    #[error("Failed to open a test database: {0}")]
    Connection(ConnectionError),
    #[error("Failed to skip fsync on a test database: {0}")]
    NoSync(diesel::result::Error),
    #[error("Failed to migrate the template: {0}")]
    Migration(MigrationError),
    #[error("Failed to write the template: {0}")]
    Sync(io::Error),
    #[error("Failed to let every user read the template: {0}")]
    Permissions(io::Error),
    #[error("Failed to put the template in place: {0}")]
    Persist(tempfile::PersistError),
    #[error("Failed to copy the template: {0}")]
    Copy(io::Error),
    #[error("Failed to copy the template into memory: {0}")]
    Vacuum(diesel::result::Error),
    #[error("Failed to name the template by a URI: {}", .0.display())]
    Uri(PathBuf),
}

/// Skip `fsync` on `conn`.
pub fn no_sync(conn: &mut DbConnection) -> diesel::QueryResult<()> {
    conn.batch_execute("PRAGMA synchronous = OFF")
}

/// Write a migrated database to a new file at `path`.
pub fn copy_template_to<P: AsRef<Path>>(path: P) -> Result<(), TestDbError> {
    fs::copy(template()?, path)
        .map(|_bytes| ())
        .map_err(TestDbError::Copy)
}

/// A migrated in-memory database, on a connection of its own.
pub fn in_memory() -> Result<DbConnection, TestDbError> {
    // A `memdb` database named with a leading `/` is shared by every connection in the process
    // that names it, so the template's connection writes the copy this one holds.
    let name = format!("file:/{}?vfs=memdb", uuid::Uuid::new_v4());
    let conn = DbConnection::establish(&name).map_err(TestDbError::Connection)?;
    let template = template()?;
    // The template never changes once it is in place, so it is read with no locks.
    let uri =
        url::Url::from_file_path(&template).map_err(|()| TestDbError::Uri(template.clone()))?;
    DbConnection::establish(&format!("{uri}?mode=ro&immutable=1"))
        .map_err(TestDbError::Connection)?
        .batch_execute(&format!("VACUUM INTO '{name}'"))
        .map_err(TestDbError::Vacuum)?;
    Ok(conn)
}

/// The template for this build's migrations, migrated by this process if no other has yet.
///
/// The template is written to a file of its own and renamed into place, so a process that finds
/// it finds all of it. Two processes that both miss it both write it, and the last rename wins.
fn template() -> Result<PathBuf, TestDbError> {
    let dir = std::env::temp_dir().join("bencher_test_db");
    let path = dir.join(format!(
        "{DIGEST}-{}.sqlite",
        libsqlite3_sys::SQLITE_VERSION_NUMBER
    ));
    if path.exists() {
        return Ok(path);
    }
    fs::create_dir_all(&dir).map_err(TestDbError::TemplateDir)?;
    let file = tempfile::NamedTempFile::new_in(&dir).map_err(TestDbError::TemplateFile)?;
    let file_path = file
        .path()
        .to_str()
        .ok_or_else(|| TestDbError::TemplatePath(file.path().to_owned()))?;
    let mut conn = DbConnection::establish(file_path).map_err(TestDbError::Connection)?;
    no_sync(&mut conn).map_err(TestDbError::NoSync)?;
    run_migrations(&mut conn).map_err(TestDbError::Migration)?;
    // Closed, so every page is in the file, and synced once, so a crash never leaves a torn
    // template behind to be found.
    drop(conn);
    file.as_file().sync_all().map_err(TestDbError::Sync)?;
    // A temporary file is the creator's alone, and another user who shares the temporary
    // directory reads the template too.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))
            .map_err(TestDbError::Permissions)?;
    }
    file.persist(&path).map_err(TestDbError::Persist)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use bencher_token::{DEFAULT_SECRET_KEY, TokenKey};
    use diesel::{Connection as _, RunQueryDsl as _};
    use pretty_assertions::assert_eq;

    use super::{copy_template_to, in_memory};
    use crate::{context::DbConnection, run_migrations_with_token_key};

    #[derive(diesel::QueryableByName)]
    struct Text {
        #[diesel(sql_type = diesel::sql_types::Text)]
        text: String,
    }

    // Kills a template migrated by other migrations than this build's, one that the copy loses
    // anything of, and one that a server's token key would have migrated otherwise.
    #[test]
    fn copies_hold_what_the_migrations_build() {
        let mut migrated = DbConnection::establish(":memory:").unwrap();
        let token_key =
            TokenKey::new("http://localhost:3000".to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        run_migrations_with_token_key(&mut migrated, Some(&token_key)).unwrap();
        let expected = dump(&mut migrated);

        assert_eq!(dump(&mut in_memory().unwrap()), expected);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy.db");
        copy_template_to(&path).unwrap();
        let mut copy = DbConnection::establish(path.to_str().unwrap()).unwrap();
        assert_eq!(dump(&mut copy), expected);
    }

    /// Every schema object and every row, sorted, leaving out when each migration ran.
    fn dump(conn: &mut DbConnection) -> Vec<String> {
        let mut lines = texts(
            conn,
            "SELECT concat_ws(' ', type, name, tbl_name, sql) AS text FROM sqlite_master",
        );
        for table in texts(
            conn,
            "SELECT name AS text FROM sqlite_master WHERE type = 'table'",
        ) {
            let columns = texts(
                conn,
                &format!("SELECT name AS text FROM pragma_table_info('{table}')"),
            )
            .into_iter()
            .filter(|column| !(table == "__diesel_schema_migrations" && column == "run_on"))
            .map(|column| format!("quote(\"{column}\")"))
            .collect::<Vec<_>>()
            .join(", ");
            lines.extend(texts(
                conn,
                &format!("SELECT concat_ws(' ', '{table}', {columns}) AS text FROM \"{table}\""),
            ));
        }
        lines.sort();
        lines
    }

    fn texts(conn: &mut DbConnection, query: &str) -> Vec<String> {
        diesel::sql_query(query)
            .load::<Text>(conn)
            .unwrap()
            .into_iter()
            .map(|row| row.text)
            .collect()
    }
}
