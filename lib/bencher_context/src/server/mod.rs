use bencher_valid::{ResourceName, Slug};

use crate::{ContextPath, RunContext};

impl RunContext {
    fn get(&self, path: &str) -> Option<&String> {
        let key = Self::key(path);
        self.0.get(&key)
    }

    pub fn repo_name(&self) -> Option<&str> {
        self.get(ContextPath::REPO_NAME).map(String::as_str)
    }

    pub fn repo_hash(&self) -> Option<&str> {
        self.get(ContextPath::REPO_HASH).map(String::as_str)
    }

    pub fn branch_ref(&self) -> Option<&str> {
        self.get(ContextPath::BRANCH_REF).map(String::as_str)
    }

    pub fn branch_ref_name(&self) -> Option<&str> {
        self.get(ContextPath::BRANCH_REF_NAME).map(String::as_str)
    }

    pub fn branch_hash(&self) -> Option<&str> {
        self.get(ContextPath::BRANCH_HASH).map(String::as_str)
    }

    pub fn testbed_os(&self) -> Option<&str> {
        self.get(ContextPath::TESTBED_OS).map(String::as_str)
    }

    pub fn testbed_fingerprint(&self) -> Option<&str> {
        self.get(ContextPath::TESTBED_FINGERPRINT)
            .map(String::as_str)
    }

    /// Take out the web URL of the repository that a run in CI is for, as the client wrote it, so
    /// with any password it holds.
    pub fn take_ci_repository(&mut self) -> Option<String> {
        self.0.remove(&Self::key(ContextPath::CI_REPOSITORY))
    }

    /// Take out the number of the pull request or merge request that a run in CI is for, as the
    /// client wrote it.
    pub fn take_ci_pull_request(&mut self) -> Option<String> {
        self.0.remove(&Self::key(ContextPath::CI_PULL_REQUEST))
    }

    pub fn name(&self) -> Option<ResourceName> {
        self.repo_name()
            .map_or("Project", truncate_name)
            .parse()
            .ok()
    }

    pub fn slug(&self) -> Option<Slug> {
        let name = self.repo_name().map_or_default(short_name);
        let hash = self.repo_hash().map_or_default(short_hash);
        let fingerprint = self.testbed_fingerprint().map_or_default(short_fingerprint);
        let Some(id) = Slug::new(format!("{hash} {fingerprint}")) else {
            return Slug::new(name);
        };
        let Some(name) = Slug::new(name) else {
            return Some(id);
        };
        // A name can grow when it is written in ASCII,
        // so only the name is cut to make room for the hash and the fingerprint.
        let name_len = Slug::MAX_LEN.saturating_sub(DASH_LEN + id.as_ref().len());
        let name = name.as_ref().chars().take(name_len).collect::<String>();
        Slug::new(format!("{name} {id}"))
    }
}

fn truncate_name(name: &str) -> &str {
    let name = name.trim();
    let (name, _) = name.split_at(name.floor_char_boundary(ResourceName::MAX_LEN));
    name.trim_end()
}

const SHORT_NAME_LEN: usize = 42;
const SHORT_HASH_LEN: usize = 7;
const SHORT_FINGERPRINT_LEN: usize = 13;
const DASH_LEN: usize = 1;

// Statically assert that the sum of the lengths of the short names
// is less than or equal to the maximum length of a slug
const _: [(); SHORT_NAME_LEN + DASH_LEN + SHORT_HASH_LEN + DASH_LEN + SHORT_FINGERPRINT_LEN] =
    [(); Slug::MAX_LEN];

fn short_name(name: &str) -> String {
    name.chars().take(SHORT_NAME_LEN).collect()
}

fn short_hash(hash: &str) -> String {
    hash.chars().take(SHORT_HASH_LEN).collect()
}

fn short_fingerprint(fingerprint: &str) -> String {
    fingerprint.chars().take(SHORT_FINGERPRINT_LEN).collect()
}

#[cfg(test)]
mod tests {
    use bencher_valid::{ResourceName, Slug};
    use hegel::{TestCase, generators as gs};

    use crate::{ContextPath, RunContext};

    // Written out, not imported: another length would give every project another slug.
    const SHORT_NAME_LEN: usize = 42;
    const SHORT_HASH_LEN: usize = 7;
    const SHORT_FINGERPRINT_LEN: usize = 13;

    fn context(name: Option<&str>, hash: Option<&str>, fingerprint: Option<&str>) -> RunContext {
        let values = [
            (ContextPath::REPO_NAME, name),
            (ContextPath::REPO_HASH, hash),
            (ContextPath::TESTBED_FINGERPRINT, fingerprint),
        ];
        RunContext(
            values
                .into_iter()
                .filter_map(|(path, value)| Some((RunContext::key(path), value?.to_owned())))
                .collect(),
        )
    }

    /// Any text, names around the lengths that are cut, and names that grow in ASCII.
    fn repositories() -> impl gs::PrintableGenerator<String> {
        hegel::one_of!(
            gs::text(),
            gs::from_regex("[a-zA-Z0-9][a-z_. -]{36,70}").fullmatch(true),
            gs::from_regex("[a\u{e9}\u{57fa}\u{6e2c} ]{8,70}").fullmatch(true),
        )
    }

    fn hashes() -> impl gs::PrintableGenerator<String> {
        gs::from_regex("[0-9a-f]{40}").fullmatch(true)
    }

    fn fingerprints() -> impl gs::PrintableGenerator<String> {
        gs::from_regex("[0-9a-z]{13}").fullmatch(true)
    }

    #[hegel::test]
    #[hegel::explicit_test_case(repository = "\u{57fa}\u{51c6}\u{6d4b}\u{8bd5}".repeat(5), hash = "0".repeat(40), other_hash = format!("0000001{}", "0".repeat(33)), fingerprint = "0".repeat(13), other_fingerprint = "0000000000001".to_owned())]
    #[hegel::explicit_test_case(repository = "a".repeat(64), hash = "0".repeat(40), other_hash = format!("0000001{}", "0".repeat(33)), fingerprint = "0".repeat(13), other_fingerprint = "0000000000001".to_owned())]
    fn property_another_commit_or_machine_gets_another_slug(tc: TestCase) {
        let repository = tc.draw(repositories());
        let hash = tc.draw(hashes());
        let other_hash = tc.draw(hashes());
        let fingerprint = tc.draw(fingerprints());
        let other_fingerprint = tc.draw(fingerprints());
        tc.assume(hash.get(..SHORT_HASH_LEN) != other_hash.get(..SHORT_HASH_LEN));
        tc.assume(fingerprint != other_fingerprint);

        let slug = |hash: &str, fingerprint: &str| {
            context(Some(&repository), Some(hash), Some(fingerprint))
                .slug()
                .unwrap()
        };
        let first = slug(&hash, &fingerprint);
        assert_ne!(first, slug(&other_hash, &fingerprint));
        assert_ne!(first, slug(&hash, &other_fingerprint));
    }

    // A slug names the project of every later run, so one that was never cut keeps its form:
    // the start of each part, joined by dashes.
    #[hegel::test]
    #[hegel::explicit_test_case(repository = Some("My_Repo".to_owned()), hash = Some("0123456789".to_owned()), fingerprint = Some("p78ezm4408me2".to_owned()))]
    #[hegel::explicit_test_case(repository = Some("a -- ".repeat(12)), hash = Some("0123456789".to_owned()), fingerprint = Some("p78ezm4408me2".to_owned()))]
    #[hegel::explicit_test_case(repository = Some("\u{57fa}\u{51c6}\u{6d4b}\u{8bd5}".repeat(3)), hash = Some("0123456789".to_owned()), fingerprint = None::<String>)]
    #[hegel::explicit_test_case(repository = Some("a".repeat(42)), hash = Some("0123456789".to_owned()), fingerprint = Some("p78ezm4408me2".to_owned()))]
    #[hegel::explicit_test_case(repository = Some("a".to_owned()), hash = None::<String>, fingerprint = Some("\u{260e}".repeat(13)))]
    #[hegel::explicit_test_case(repository = None::<String>, hash = None::<String>, fingerprint = None::<String>)]
    fn property_a_slug_that_fits_is_its_parts_joined(tc: TestCase) {
        let repository = tc.draw(gs::optional(repositories()));
        let hash = tc.draw(gs::optional(hegel::one_of!(hashes(), gs::text())));
        let fingerprint = tc.draw(gs::optional(hegel::one_of!(fingerprints(), gs::text())));

        let slug = context(
            repository.as_deref(),
            hash.as_deref(),
            fingerprint.as_deref(),
        )
        .slug();
        let joined = [
            (repository, SHORT_NAME_LEN),
            (hash, SHORT_HASH_LEN),
            (fingerprint, SHORT_FINGERPRINT_LEN),
        ]
        .into_iter()
        .filter_map(|(part, len)| Slug::new(part?.chars().take(len).collect::<String>()))
        .map(String::from)
        .collect::<Vec<_>>()
        .join("-");
        if joined.len() > Slug::MAX_LEN {
            let slug = slug.unwrap();
            assert!(slug.as_ref().parse::<Slug>().is_ok(), "{slug}");
        } else {
            assert_eq!(slug.map_or_default(String::from), joined);
        }
    }

    #[hegel::test]
    #[hegel::explicit_test_case(repository = "\u{57fa}".repeat(22))]
    #[hegel::explicit_test_case(repository = format!("{} b", "a".repeat(63)))]
    #[hegel::explicit_test_case(repository = " a".to_owned())]
    #[hegel::explicit_test_case(repository = "a".repeat(64))]
    fn property_a_name_that_is_not_blank_names_the_project(tc: TestCase) {
        let repository = tc.draw(repositories());
        tc.assume(!repository.trim().is_empty());

        let name = context(Some(&repository), None, None).name().unwrap();
        if let Ok(repository) = repository.parse::<ResourceName>() {
            assert_eq!(name, repository);
        } else {
            assert!(repository.trim().starts_with(name.as_ref()), "{name}");
        }
    }
}
