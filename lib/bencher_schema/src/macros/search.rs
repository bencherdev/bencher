use bencher_json::Search;
use diesel::{ExpressionMethods as _, dsl::Gt, expression::AsExpression, sql_types::Text};

use super::sql::{instr, lower};

/// Whether `column` holds `search`, which is the 1 rule of every list: each character of the
/// search means itself, and the case of an ASCII letter does not matter.
///
/// Not `LIKE`, where `%` and `_` mean any text, and whose cost for each row is the length of the
/// search times the length of the name.
pub fn holds<C>(column: C, search: &Search) -> Gt<instr<lower<C>, String>, i32>
where
    C: AsExpression<Text>,
{
    instr(lower(column), search.as_ref().to_ascii_lowercase()).gt(0)
}

#[cfg(test)]
mod tests {
    use bencher_json::Search;
    use diesel::{
        Connection as _, IntoSql as _, RunQueryDsl as _, SqliteConnection,
        TextExpressionMethods as _, sql_types::Text,
    };
    use hegel::{TestCase, generators as gs};

    use super::holds;

    // Fails if `%` or `_` in a search means any other text, or if a search misses text for the
    // case of its letters.
    #[test]
    fn a_search_means_each_of_its_characters() {
        for (name, search, held) in [
            ("100% ready", "100% r", true),
            ("1000 ready", "100% r", false),
            ("a_b", "A_B", true),
            ("a-b", "a_b", false),
            ("SIMD::Hash", "simd::hash", true),
            ("simd::hash", "SIMD::HASH", true),
            ("simd::hash", "simd::hash2", false),
            ("a\\%b", "\\%", true),
            ("a%b", "\\%", false),
            ("any", "", true),
        ] {
            assert_eq!(held_in_sql(name, search), held, "{search:?} in {name:?}");
        }
    }

    // Fails if a search without `%` or `_` finds other names than SQLite's `LIKE`, which every
    // list searched with before.
    #[hegel::test]
    #[hegel::explicit_test_case(name = "\u{c9}t\u{e9}".to_owned(), search = "\u{e9}T\u{e9}".to_owned())]
    fn property_a_search_finds_what_like_found(tc: TestCase) {
        let text = || {
            gs::text()
                .alphabet("aAbB \u{e9}\u{c9}\u{1f407}\\")
                .max_size(6)
        };
        let name = tc.draw(text());
        let search = tc.draw(text());
        let liked = diesel::select(name.clone().into_sql::<Text>().like(format!("%{search}%")))
            .get_result::<bool>(&mut memory())
            .unwrap();
        assert_eq!(held_in_sql(&name, &search), liked, "{search:?} in {name:?}");
    }

    fn held_in_sql(name: &str, search: &str) -> bool {
        let search = Search::try_from(search.to_owned()).unwrap();
        diesel::select(holds(name.into_sql::<Text>(), &search))
            .get_result(&mut memory())
            .unwrap()
    }

    fn memory() -> SqliteConnection {
        SqliteConnection::establish(":memory:").unwrap()
    }
}
