//! Every error code and its cause as JSON, for the errors reference.

use bencher_json::{CliErrorCode, ErrorCode};
use serde::Serialize;

/// Where the error codes are checked in, from the workspace root.
pub const ERRORS_JSON_PATH: &str = "lib/bencher_json/errors.json";

/// The errors the server answers before its own code runs, which carry no code.
pub const UNCODED: &str = "The API server's framework answers some requests itself, with no code: a request it cannot parse (400), a path it does not serve (404), and a method that the path does not allow (405). The CLI reports each of them, and any code this catalog does not list, as api_refused.";

#[derive(Debug, Serialize)]
pub struct JsonErrors {
    pub codes: Vec<JsonErrorCode>,
    /// Which errors carry no code.
    pub uncoded: &'static str,
}

#[derive(Debug, Serialize)]
pub struct JsonErrorCode {
    pub code: String,
    /// Which of the API and the CLI raise the error. The CLI also relays each API code.
    pub raised_by: Vec<&'static str>,
    /// The HTTP status of an error the API raises.
    pub status: Option<u16>,
    pub cause: String,
}

/// Every error code, with what raises it, its HTTP status, and its cause.
pub fn errors_reference() -> JsonErrors {
    let api = ErrorCode::all().into_iter().map(|code| {
        let shared = CliErrorCode::SHARED.contains(&CliErrorCode::Api(code));
        JsonErrorCode {
            code: code.code(),
            raised_by: if shared {
                vec!["api", "cli"]
            } else {
                vec!["api"]
            },
            status: Some(code.status()),
            cause: code.cause(),
        }
    });
    let cli = CliErrorCode::CAUSES.iter().map(|code| JsonErrorCode {
        code: code.code(),
        raised_by: vec!["cli"],
        status: None,
        cause: code.cause(),
    });
    JsonErrors {
        codes: api.chain(cli).collect(),
        uncoded: UNCODED,
    }
}

/// The checked-in form of [`errors_reference`].
pub fn errors_json() -> anyhow::Result<String> {
    Ok(crate::pretty(&errors_reference())?)
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, sync::LazyLock};

    use bencher_json::{BencherResource, CliErrorCode, ErrorCode, SignInRefusal};
    use regex::Regex;

    use super::{ERRORS_JSON_PATH, errors_json};

    const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

    // Kills a stale checked-in file: a new code lands with its cause.
    #[test]
    fn errors_json_is_current() {
        let checked_in =
            std::fs::read_to_string(format!("{ROOT}/{ERRORS_JSON_PATH}")).unwrap_or_default();
        assert!(
            checked_in == errors_json().unwrap(),
            "{ERRORS_JSON_PATH} is stale: run `cargo gen-docs errors`"
        );
    }

    /// The text of every Rust source file outside the tests and the code's own definitions.
    fn source() -> String {
        let mut text = String::new();
        for top in ["lib", "plus", "services"] {
            walk(&format!("{ROOT}/{top}"), &mut text);
        }
        text
    }

    fn walk(dir: &str, text: &mut String) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.to_string_lossy().into_owned();
            if [
                "/tests",
                "/target",
                "/node_modules",
                "/bencher_json/src/error.rs",
            ]
            .iter()
            .any(|skip| name.ends_with(skip))
                || name.ends_with("/bencher_json/src/user/sign_in.rs")
            {
                continue;
            }
            if path.is_dir() {
                walk(&name, text);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                text.push_str(&without_tests(
                    &std::fs::read_to_string(&path).unwrap_or_default(),
                ));
                text.push('\n');
            }
        }
    }

    /// The source without its test modules, whose errors no request can return.
    fn without_tests(source: &str) -> String {
        static START: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"#\[cfg\((all\()?test[^\]]*\](?-u:\s*(pub(\(crate\))?\s+)?mod\s+\w+\s*\{)")
                .unwrap()
        });
        let mut out = String::new();
        let mut rest = source;
        while let Some(found) = START.find(rest) {
            out.push_str(rest.get(..found.start()).unwrap_or_default());
            let body = rest.get(found.end()..).unwrap_or_default();
            let mut depth = 1usize;
            let end = body
                .char_indices()
                .find(|(_, c)| {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {},
                    }
                    depth == 0
                })
                .map_or(body.len(), |(index, _)| index + 1);
            rest = body.get(end..).unwrap_or_default();
        }
        out.push_str(rest);
        out
    }

    // Kills a scan that counts a code a test module names.
    #[test]
    fn scan_leaves_out_test_modules() {
        let source = "fn a() { ErrorCode::Kept }\n#[cfg(test)]\nmod tests {\n    fn b() { if x { ErrorCode::Dropped } }\n}\nfn c() {}";
        let kept = without_tests(source);
        assert!(
            kept.contains("ErrorCode::Kept") && kept.contains("fn c()"),
            "{kept}"
        );
        assert!(!kept.contains("ErrorCode::Dropped"), "{kept}");
    }

    /// The names that the source gives in one place, each read once.
    struct Names<'a>(BTreeSet<&'a str>);

    impl<'a> Names<'a> {
        /// Each name in the first group of `pattern`, which may list several.
        fn new(source: &'a str, pattern: &str) -> Self {
            Self(
                // Rust's names and the space between them are ASCII here.
                Regex::new(&format!("(?-u){pattern}"))
                    .unwrap()
                    .captures_iter(source)
                    .filter_map(|captures| captures.get(1))
                    .flat_map(|names| names.as_str().split([',', ')']))
                    .map(str::trim)
                    .collect(),
            )
        }

        fn has(&self, name: impl std::fmt::Debug) -> bool {
            self.0.contains(format!("{name:?}").as_str())
        }
    }

    /// What the source names of each kind of code.
    struct Named<'a> {
        not_found_macros: Names<'a>,
        not_found: Names<'a>,
        auth_error: bool,
        conflict_macros: Names<'a>,
        conflict: Names<'a>,
        sign_in: Names<'a>,
        api: Names<'a>,
        cli_not_found: Names<'a>,
        cli_api: Names<'a>,
        cli: Names<'a>,
    }

    impl<'a> Named<'a> {
        fn new(source: &'a str) -> Self {
            Self {
                not_found_macros: Names::new(
                    source,
                    r"(?:resource_not_found_err!|resource_write_err!|fn_from_uuid!|fn_from_resource_id!|fn_from_name_id!|fn_rate_limit!)\(((?:\s*\w+\s*,)*(?:\s*\w+\s*\))?)",
                ),
                not_found: Names::new(
                    source,
                    r"(?:resource_not_found_error\(\s*|NotFound\()BencherResource::(\w+)",
                ),
                auth_error: source.contains(".auth_error("),
                conflict_macros: Names::new(
                    source,
                    r"resource_(?:conflict|write)_err!\(\s*(\w+)\s*,",
                ),
                conflict: Names::new(
                    source,
                    r"(?:resource_conflict_error\(\s*|into_http_error\(\s*|Conflict\()BencherResource::(\w+)",
                ),
                sign_in: Names::new(source, r"SignInRefusal::(\w+)"),
                api: Names::new(source, r"ErrorCode::(\w+)"),
                cli_not_found: Names::new(
                    source,
                    r"Api\(ErrorCode::NotFound\(\s*BencherResource::(\w+)",
                ),
                cli_api: Names::new(source, r"Api\(ErrorCode::(\w+)\)"),
                cli: Names::new(source, r"CliErrorCode::(\w+)"),
            }
        }

        /// Whether the source can return `code`.
        fn reached(&self, code: ErrorCode) -> bool {
            if let ErrorCode::NotFound(resource) = code {
                self.not_found_macros.has(resource)
                    || self.not_found.has(resource)
                    || (resource == BencherResource::Project && self.auth_error)
            } else if let ErrorCode::Conflict(resource) = code {
                self.conflict_macros.has(resource) || self.conflict.has(resource)
            } else if let ErrorCode::SignIn(refusal) = code {
                self.sign_in.has(refusal)
            } else {
                self.api.has(code)
            }
        }

        /// Whether the CLI's source can raise `code`.
        fn raised(&self, code: CliErrorCode) -> bool {
            if let CliErrorCode::Api(ErrorCode::NotFound(resource)) = code {
                self.cli_not_found.has(resource)
            } else if let CliErrorCode::Api(code) = code {
                self.cli_api.has(code)
            } else {
                self.cli.has(code)
            }
        }
    }

    // Kills a code in the catalog that no error returns, and a resource code that an error
    // returns but the catalog leaves out.
    #[test]
    fn every_code_is_reachable() {
        let source = source();
        let named = Named::new(&source);
        let unreached = ErrorCode::all()
            .into_iter()
            .filter(|code| !named.reached(*code))
            .map(ErrorCode::code)
            .collect::<BTreeSet<_>>();
        assert!(unreached.is_empty(), "no error returns: {unreached:?}");
        let unraised = CliErrorCode::CAUSES
            .iter()
            .chain(CliErrorCode::SHARED)
            .filter(|code| !named.raised(**code))
            .map(|code| code.code())
            .collect::<BTreeSet<_>>();
        assert!(unraised.is_empty(), "the CLI never raises: {unraised:?}");
        // The resource codes run the other way too: each one the source returns is listed.
        for resource in BencherResource::ALL.iter().copied() {
            assert_eq!(
                named.reached(ErrorCode::NotFound(resource)),
                BencherResource::NOT_FOUND.contains(&resource),
                "{resource} not found"
            );
            assert_eq!(
                named.reached(ErrorCode::Conflict(resource)),
                BencherResource::CONFLICT.contains(&resource),
                "{resource} conflict"
            );
        }
        for refusal in [SignInRefusal::FreshSignIn, SignInRefusal::TooManyAttempts] {
            assert!(named.reached(ErrorCode::SignIn(refusal)));
        }
    }
}
