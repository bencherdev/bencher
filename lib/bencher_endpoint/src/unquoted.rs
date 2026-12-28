use schemars::{JsonSchema, r#gen::SchemaGenerator, schema::Schema};
use serde::{Deserialize, Deserializer, de::Error as _};

/// A value that holds a secret, read so that no error quotes it. An error goes to the answer and to
/// the log, and serde quotes what it could not read in it, which may be the secret itself.
///
/// The error still says which type the value has where it is wrong, and what was expected.
pub struct Unquoted<T>(pub T);

impl<'de, T> Deserialize<'de> for Unquoted<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        T::deserialize(deserializer)
            .map(Self)
            .map_err(|e| D::Error::custom(unquoted(&e.to_string())))
    }
}

impl<T> JsonSchema for Unquoted<T>
where
    T: JsonSchema,
{
    fn is_referenceable() -> bool {
        T::is_referenceable()
    }

    fn schema_name() -> String {
        T::schema_name()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        T::json_schema(generator)
    }
}

/// How serde starts an error that quotes a value.
const QUOTING: [&str; 4] = [
    "invalid type: ",
    "invalid value: ",
    "unknown variant ",
    "unknown field ",
];

/// How serde goes on after the value.
const AFTER: [&str; 3] = [
    ", expected ",
    ", there are no variants",
    ", there are no fields",
];

/// An error of serde without the value that it quotes, as `invalid type: string, expected u32` is
/// of `invalid type: string "secret", expected u32`.
fn unquoted(error: &str) -> String {
    let Some((at, quoting)) = QUOTING
        .into_iter()
        .filter_map(|quoting| error.find(quoting).map(|at| (at, quoting)))
        .min()
    else {
        return error.to_owned();
    };
    let (before, quoted) = error.split_at(at + quoting.len());
    // The value can hold any text, these words too, so only the last of them are serde's.
    let after = AFTER
        .into_iter()
        .filter_map(|after| quoted.rfind(after))
        .max()
        .map_or("", |at| quoted.get(at..).unwrap_or_default());
    let kind = quoted
        .split(['"', '`', ','])
        .next()
        .unwrap_or_default()
        .trim_end();
    format!("{}{after}", format!("{before}{kind}").trim_end())
}

#[cfg(test)]
#[expect(
    clippy::empty_enums,
    clippy::empty_structs_with_brackets,
    reason = "a type with no field refuses every field"
)]
mod tests {
    use std::collections::BTreeMap;

    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;
    use serde::Deserialize;
    use serde_json::{Value, json};

    use super::Unquoted;

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        #[expect(dead_code, reason = "only read")]
        secret: Option<String>,
        #[expect(dead_code, reason = "only read")]
        kind: Option<Kind>,
        #[expect(dead_code, reason = "only read")]
        count: Option<u32>,
        #[expect(dead_code, reason = "only read")]
        nested: Option<BTreeMap<String, Kind>>,
        #[expect(dead_code, reason = "only read")]
        none: Option<Never>,
        #[expect(dead_code, reason = "only read")]
        nothing: Option<Nothing>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Kind {
        First,
        Second,
    }

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Never {}

    #[derive(Debug, Deserialize)]
    enum Nothing {}

    // Fails if an error quotes a value of any type, a field, or a variant, or if it no longer says
    // where the request is wrong, what it holds there, or what was expected.
    #[test]
    fn an_error_names_the_place_and_the_type_alone() {
        for (request, error) in [
            (
                r#""s3cret""#,
                "invalid type: string, expected struct Request at line 1 column 8",
            ),
            (
                "12345",
                "invalid type: integer, expected struct Request at line 1 column 5",
            ),
            (
                "1234.5",
                "invalid type: floating point, expected struct Request at line 1 column 6",
            ),
            (
                "true",
                "invalid type: boolean, expected struct Request at line 1 column 4",
            ),
            (
                "null",
                "invalid type: null, expected struct Request at line 1 column 4",
            ),
            (
                r#"{"secret": 12345}"#,
                "secret: invalid type: integer, expected a string at line 1 column 16",
            ),
            (
                r#"{"secret": ["s3cret"]}"#,
                "secret: invalid type: sequence, expected a string at line 1 column 11",
            ),
            (
                r#"{"count": -5}"#,
                "count: invalid value: integer, expected u32 at line 1 column 12",
            ),
            (
                r#"{"kind": "s3cret"}"#,
                "kind: unknown variant, expected `first` or `second` at line 1 column 17",
            ),
            (
                r#"{"nested": {"a": "s3cret"}}"#,
                "nested.a: unknown variant, expected `first` or `second` at line 1 column 25",
            ),
            (
                r#"{"nothing": "s3cret, there are no variants"}"#,
                "nothing: unknown variant, there are no variants at line 1 column 43",
            ),
            (
                r#"{"secret": }"#,
                "secret: expected value at line 1 column 12",
            ),
            (
                r#"{"secret": "a", "secret": "b"}"#,
                "duplicate field `secret` at line 1 column 24",
            ),
        ] {
            assert_eq!(refusal(request), error, "{request}");
        }
    }

    // Fails if an error quotes a field that the type refuses to know.
    #[test]
    fn an_unknown_field_is_not_quoted() {
        for (request, error) in [
            (
                r#"{"s3cret": 1}"#,
                "unknown field, expected one of `secret`, `kind`, `count`, `nested`, `none`, `nothing` at line 1 column 9",
            ),
            (
                r#"{"none": {"s3cret, expected s3cret": 1}}"#,
                "unknown field, there are no fields at line 1 column 35",
            ),
        ] {
            let refused = serde_json::from_str::<Unquoted<Request>>(request)
                .err()
                .expect("Read as a request");
            assert_eq!(refused.to_string(), error, "{request}");
        }
    }

    // Fails if any part of a value is in the error, whatever words of serde's own the value holds.
    #[hegel::test]
    fn property_no_error_holds_any_of_the_value(tc: TestCase) {
        let words = [
            "\u{a7}",
            "\"",
            "`",
            "\\",
            "\n",
            ", expected ",
            "`, expected `first`",
            ", there are no fields",
            "invalid type: ",
            "unknown field `",
            " at line 1 column 1",
        ];
        let drawn = tc.draw(gs::vecs(gs::sampled_from(&words)).max_size(8));
        // Each word is between 2 of a character that no error has of its own.
        let value = format!("\u{a7}{}\u{a7}", drawn.join("\u{a7}"));
        for request in [
            json!(value),
            json!({ "kind": value }),
            json!({ "count": value }),
            json!({ "nested": value }),
            json!({ "nested": { "a": value } }),
        ] {
            let error = refusal(&request.to_string());
            assert!(!error.contains('\u{a7}'), "{error}");
            assert!(error.contains("expected"), "{error}");
            let error = serde_json::from_value::<Unquoted<Request>>(request)
                .err()
                .expect("Read as a request")
                .to_string();
            assert!(!error.contains('\u{a7}'), "{error}");
        }
    }

    // Fails if a request that can be read is not read as it is without the wrapper.
    #[test]
    fn a_request_is_read_as_before() {
        let request = json!({ "a": ["b", 1, null] });
        let Unquoted(read) = serde_json::from_value::<Unquoted<Value>>(request.clone())
            .expect("Failed to read a value");
        assert_eq!(read, request);
    }

    fn refusal(request: &str) -> String {
        let json = &mut serde_json::Deserializer::from_str(request);
        serde_path_to_error::deserialize::<_, Unquoted<Request>>(json)
            .err()
            .expect("Read as a request")
            .to_string()
    }
}
