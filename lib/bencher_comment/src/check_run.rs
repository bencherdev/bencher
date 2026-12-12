use bencher_json::ResourceName;

use crate::BENCHER_REPORT_TITLE;

pub const BENCHER_REPORT: &str = "Bencher Report";
pub const IN_PROGRESS_SUMMARY: &str =
    "<p>Benchmarks are running. Results will be posted here when they complete.</p>";

// There is an undocumented maximum length of 65536 characters for comments.
// - Check Run (https://github.com/bencherdev/bencher/issues/534):
//   - REST: https://docs.github.com/en/rest/checks/runs?apiVersion=2022-11-28#create-a-check-run
//   - GraphQL:
//     - https://docs.github.com/en/graphql/reference/mutations#createcheckrun
//     - https://docs.github.com/en/graphql/reference/objects#checkrun
// - PR Comment (https://github.com/bencherdev/bencher/issues/644#issuecomment-3716253808):
//   - REST: https://docs.github.com/en/rest/pulls/comments?apiVersion=2022-11-28#create-a-review-comment-for-a-pull-request
//   - GraphQL:
//     - https://docs.github.com/en/graphql/reference/mutations#addcomment
//     - https://docs.github.com/en/graphql/reference/input-objects#addcommentinput
pub const MAX_LENGTH: usize = 1 << 16;

// GitHub does not document a maximum length for the Check Run name, so cap it
// conservatively at the 255 that commit status contexts are capped at. The cap
// is counted in bytes, which is stricter than characters for a multi-byte ID.
// A Project name is a `ResourceName`, so it can never reach this. Only a custom
// `--ci-id`, which is not length validated, can.
const MAX_NAME_LEN: usize = 255;
// The ` `, `(`, and `)` that `check_run_name` wraps around the ID
const NAME_FORMAT_LEN: usize = 3;
const MAX_ID_LEN: usize = MAX_NAME_LEN - BENCHER_REPORT.len() - NAME_FORMAT_LEN;

// An explicit `--ci-id` takes the Project name's place in the check run name.
// Every writer of a check must resolve the ID the same way, or a required status
// check would never be reported, so all of them go through here.
pub fn check_run_id<'a>(
    ci_id: Option<&'a str>,
    project_name: Option<&'a ResourceName>,
) -> Option<&'a str> {
    ci_id.or_else(|| project_name.map(ResourceName::as_ref))
}

// Required status checks in branch protection match by exact check run name,
// so the name must be stable across runs for a given `bencher run` invocation.
// Without an ID the in-progress check falls back to the bare `Bencher Report`
// name, which its completion renames to the Report's Project.
pub fn check_run_name(id: Option<&str>) -> String {
    if let Some(id) = id {
        format!("{BENCHER_REPORT} ({id})", id = truncate_id(id))
    } else {
        BENCHER_REPORT.to_owned()
    }
}

// Render the same branded header that `ReportComment` renders for the
// completed check, so the check reads as a Bencher Report in every state.
pub fn branded_summary(body: &str) -> String {
    format!("<h2>{BENCHER_REPORT_TITLE}</h2>{body}")
}

// A Project name is a `ResourceName`, so it is always well under `MAX_ID_LEN`.
// Only a custom `--ci-id`, which is not length validated, can ever be truncated.
// `floor_char_boundary` always lands on a boundary at or below the length, so
// `get` is always `Some`. It is used over a slice to satisfy `clippy::string_slice`,
// and defaults to empty so that an unreachable `None` still fails closed.
pub fn truncate_id(id: &str) -> &str {
    id.get(..id.floor_char_boundary(MAX_ID_LEN))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use bencher_json::ResourceName;
    use hegel::{TestCase, generators as gs};

    use super::{
        BENCHER_REPORT, IN_PROGRESS_SUMMARY, MAX_NAME_LEN, branded_summary, check_run_id,
        check_run_name,
    };
    use crate::tests::report_comment;

    fn project_name() -> ResourceName {
        "Slang Solidity".parse().expect("Invalid Project name")
    }

    #[test]
    fn check_run_id_project_name() {
        assert_eq!(
            check_run_id(None, Some(&project_name())),
            Some("Slang Solidity")
        );
    }

    // An explicit `--ci-id` takes the Project name's place
    #[test]
    fn check_run_id_ci_id_wins() {
        assert_eq!(
            check_run_id(Some("embedded"), Some(&project_name())),
            Some("embedded")
        );
    }

    /// The ID inside a check run name, or `None` for the bare name.
    fn id_of(name: &str) -> Option<&str> {
        name.strip_prefix(&format!("{BENCHER_REPORT} ("))
            .map(|id| id.strip_suffix(')').unwrap())
    }

    /// The longest ID that fits whole: the cap less the bare name and ` ()` around the ID.
    const WHOLE_ID_LEN: usize = MAX_NAME_LEN - "Bencher Report ()".len();

    // Required status checks match by exact name, so runs for different Projects or
    // `--ci-id`s on the same commit must never share a name, the regression from
    // https://github.com/bencherdev/bencher/issues/944, and the name before an ID is known
    // must be no ID's name. A `--ci-id` is not length validated, so the name holds as much of
    // it as fits within the cap, cut on a character boundary.
    #[hegel::test]
    #[hegel::explicit_test_case(id = None::<String>, other = Some(String::new()))]
    #[hegel::explicit_test_case(id = Some("Slang Solidity".to_owned()), other = Some("Slang Testlang".to_owned()))]
    #[hegel::explicit_test_case(id = Some("a".repeat(ResourceName::MAX_LEN)), other = None::<String>)]
    #[hegel::explicit_test_case(id = Some("a".repeat(WHOLE_ID_LEN)), other = Some("a".repeat(WHOLE_ID_LEN - 1)))]
    #[hegel::explicit_test_case(id = Some("a".repeat(MAX_NAME_LEN * 2)), other = None::<String>)]
    #[hegel::explicit_test_case(id = Some("🐰".repeat(MAX_NAME_LEN)), other = None::<String>)]
    fn property_check_run_name_holds_the_whole_id_up_to_the_cap(tc: TestCase) {
        let id = tc.draw(gs::optional(gs::text().max_size(MAX_NAME_LEN)));
        let other = tc.draw(gs::optional(gs::text().max_size(MAX_NAME_LEN)));
        let name = check_run_name(id.as_deref());
        assert!(name.len() <= MAX_NAME_LEN, "{}: {name}", name.len());
        let Some(id) = id else {
            assert_eq!(id_of(&name), None, "{name}");
            if let Some(other) = &other {
                assert_ne!(name, check_run_name(Some(other)), "{other}");
            }
            return;
        };
        let kept = id_of(&name).unwrap();
        assert!(id.starts_with(kept), "{id} as {name}");
        if id.len() <= WHOLE_ID_LEN {
            assert_eq!(kept, id, "{name}");
            if let Some(other) = other.filter(|other| *other != id && other.len() <= WHOLE_ID_LEN) {
                assert_ne!(name, check_run_name(Some(&other)), "{other}");
            }
        } else {
            let next = id.get(kept.len()..).unwrap().chars().next().unwrap();
            assert!(
                name.len() + next.len_utf8() > MAX_NAME_LEN,
                "{id} cut short as {name}"
            );
        }
    }

    // The check reads as a Bencher Report in every state, under the title of the finished one.
    #[hegel::test]
    #[hegel::explicit_test_case(body = IN_PROGRESS_SUMMARY.to_owned())]
    fn property_branded_summary_heads_the_body_with_the_report_title(tc: TestCase) {
        let body = tc.draw(gs::text());
        let finished = report_comment(bencher_json::project::Visibility::Public).html(false, None);
        let title = finished
            .strip_prefix("<h2><a href=\"")
            .and_then(|html| html.split_once("\">"))
            .and_then(|(_, html)| html.split_once("</a></h2>"))
            .unwrap()
            .0;
        assert!(title.ends_with(BENCHER_REPORT), "{title}");
        assert_eq!(branded_summary(&body), format!("<h2>{title}</h2>{body}"));
    }
}
