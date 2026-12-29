// The `define_sql_function!` macro generates structs with `pub(in crate)` fields
// for function parameters, which triggers the `field_scoped_visibility_modifiers` lint.
#![expect(
    clippy::field_scoped_visibility_modifiers,
    reason = "define_sql_function! generates pub(in crate) fields"
)]

diesel::define_sql_function! {
    /// `SQLite` `last_insert_rowid()` — returns the rowid of the most recent INSERT on the same
    /// connection.
    ///
    /// Must be called within a transaction to ensure no interleaving INSERT corrupts the result.
    ///
    /// Returns `Integer` (i32) which matches all typed IDs in this codebase (`typed_id!` wraps
    /// i32). `SQLite`'s actual return is i64, but overflow is not a concern for this codebase's
    /// scale.
    fn last_insert_rowid() -> diesel::sql_types::Integer;
}

diesel::define_sql_function! {
    /// `SQLite` scalar `MIN(a, b)` — returns the smaller of two integer values.
    ///
    /// Used to clamp SQL-level arithmetic to prevent silent overflow beyond `i32::MAX`,
    /// which `SQLite` would store as i64 but Diesel reads back via `sqlite3_value_int()`
    /// (silent truncation).
    fn min(a: diesel::sql_types::Integer, b: diesel::sql_types::Integer) -> diesel::sql_types::Integer;
}

diesel::define_sql_function! {
    /// `SQLite` scalar `MAX(a, b)`: returns the greater of two `BigInt` values.
    ///
    /// Used by the `series_last_seen` upsert to keep `last_seen` monotonic: reprocessing
    /// an older report (an older `report.created`) must not lower a series' recorded
    /// activity. `BigInt` matches the `DateTime` SQL representation (whole-second Unix
    /// timestamps; see `DateTime`'s `ToSql`).
    fn max(a: diesel::sql_types::BigInt, b: diesel::sql_types::BigInt) -> diesel::sql_types::BigInt;
}

diesel::define_sql_function! {
    /// `SQLite` `lower(x)`: folds ASCII letters to lowercase, as the `NOCASE` collation does.
    fn lower(x: diesel::sql_types::Text) -> diesel::sql_types::Text;
}

diesel::define_sql_function! {
    /// `SQLite` `lower(x)` of a nullable text, which is null for null.
    #[sql_name = "lower"]
    fn lower_nullable(x: diesel::sql_types::Nullable<diesel::sql_types::Text>) -> diesel::sql_types::Nullable<diesel::sql_types::Text>;
}

diesel::define_sql_function! {
    /// `SQLite` `instr(x, y)`: the place of the first `y` in `x`, counted from 1, or 0 for none.
    fn instr(x: diesel::sql_types::Text, y: diesel::sql_types::Text) -> diesel::sql_types::Integer;
}

diesel::define_sql_function! {
    /// `SQLite` `length(x)` of a JSONB blob: its bytes, which are read from the row's header.
    #[sql_name = "length"]
    fn jsonb_length(x: diesel::sql_types::Nullable<diesel::sql_types::Jsonb>) -> diesel::sql_types::Nullable<diesel::sql_types::Integer>;
}

diesel::define_sql_function! {
    /// The SHA-256 of text in hex, which for a JWT is its [`bencher_json::JwtHash`].
    /// The migrations call it, on a connection [`crate::register_migration_functions`] gave it to.
    fn jwt_hash(jwt: diesel::sql_types::Text) -> diesel::sql_types::Text;
}

diesel::define_sql_function! {
    /// Whether the server refuses a legacy token's JWT for the user with this email, if any.
    /// The migrations call it, on a connection [`crate::register_migration_functions`] gave it to.
    fn jwt_refused(
        jwt: diesel::sql_types::Text,
        email: diesel::sql_types::Nullable<diesel::sql_types::Text>,
    ) -> diesel::sql_types::Bool;
}
