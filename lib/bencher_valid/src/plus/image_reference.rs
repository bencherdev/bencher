use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ValidError;

#[derive(Debug, thiserror::Error)]
pub enum ImageRegistryError {
    #[error(
        "External registry '{image_registry}' is not supported. Expected '{expected_registry}' or an unqualified image name. Push your image to the Bencher registry or omit the registry prefix."
    )]
    UnsupportedRegistry {
        image_registry: String,
        expected_registry: String,
    },
}

const DEFAULT_OCI_REGISTRY: &str = "docker.io";

/// A parsed OCI image reference.
///
/// Supports formats like:
/// - `image` -> docker.io/library/image:latest
/// - `image:tag` -> docker.io/library/image:tag
/// - `user/image` -> docker.io/user/image:latest
/// - `registry.com/image` -> registry.com/image:latest
/// - `registry.com/user/image:tag` -> registry.com/user/image:tag
/// - `registry.com/image@sha256:...` -> registry.com/image@sha256:...
#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub struct ImageReference {
    raw: String,
    /// Registry host (e.g., "registry.example.com").
    registry: String,
    /// Repository name (e.g., "library/alpine", "myuser/myimage").
    repository: String,
    /// Tag or digest (e.g., "latest", "sha256:abc123...").
    reference: String,
    /// Whether the reference is a digest.
    is_digest: bool,
}

impl ImageReference {
    /// Parse an image reference string.
    pub fn parse(reference: &str) -> Result<Self, ValidError> {
        if reference.is_empty() {
            return Err(ValidError::ImageReference(reference.to_owned()));
        }

        let (name, tag_or_digest, is_digest) =
            if let Some((name, digest)) = reference.split_once('@') {
                (name, digest.to_owned(), true)
            } else if let Some((name, tag)) = reference.rsplit_once(':') {
                // A valid tag never contains `/`. If the suffix after the last
                // colon has a `/`, the colon must be part of a port
                // (e.g. `myregistry:5000/myimage`).
                if tag.contains('/') {
                    (reference, "latest".to_owned(), false)
                // Only treat an all-digit suffix as a port when a `/` is present
                // (e.g. `localhost:5000/image`). Without a `/`, the first component
                // can't be a registry domain, so the digit suffix is a tag
                // (e.g. `myimage:5000` → tag "5000"), matching Docker behavior.
                } else if !name.contains('/') || !tag.chars().all(|c| c.is_ascii_digit()) {
                    (name, tag.to_owned(), false)
                } else {
                    // Has a slash and all-digit suffix: it's a port (e.g. localhost:5000/image)
                    (reference, "latest".to_owned(), false)
                }
            } else {
                (reference, "latest".to_owned(), false)
            };

        // Parse registry and repository
        let (registry, repository) = Self::parse_name(name);

        Ok(Self {
            raw: reference.to_owned(),
            registry,
            repository,
            reference: tag_or_digest,
            is_digest,
        })
    }

    /// Parse the name portion into registry and repository.
    fn parse_name(name: &str) -> (String, String) {
        let parts: Vec<&str> = name.splitn(2, '/').collect();

        match parts.as_slice() {
            [image] => {
                // Just image name: docker.io/library/image
                (DEFAULT_OCI_REGISTRY.to_owned(), format!("library/{image}"))
            },
            [first, rest]
                if first.contains('.') || first.contains(':') || *first == "localhost" =>
            {
                // Has a registry prefix
                ((*first).to_owned(), (*rest).to_owned())
            },
            _ => {
                // user/image format: docker.io/user/image
                (DEFAULT_OCI_REGISTRY.to_owned(), name.to_owned())
            },
        }
    }

    /// Get the full image name for display.
    #[must_use]
    pub fn full_name(&self) -> String {
        let sep = if self.is_digest { "@" } else { ":" };
        format!(
            "{}/{}{}{}",
            self.registry, self.repository, sep, self.reference
        )
    }

    /// Registry host.
    #[must_use]
    pub fn registry(&self) -> &str {
        &self.registry
    }

    /// Repository name.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// The project of the repository, as a candidate project resource ID.
    ///
    /// Bencher registry images are named `[{registry}/]{project}[/{name}]:{tag}`,
    /// so the first path segment of a repository with one or two segments is a project candidate.
    /// The implied `library/` namespace for default-registry images is
    /// ignored, matching Docker semantics where `{name}` and
    /// `library/{name}` are equivalent.
    /// Deeper repositories are not in the Bencher registry, so `None` is returned for them.
    #[must_use]
    pub fn project_repository(&self) -> Option<&str> {
        self.project_path().map(|(project, _name)| project)
    }

    /// The name of the repository inside its project, for `[{registry}/]{project}/{name}:{tag}`.
    ///
    /// `None` for the project's own repository, `[{registry}/]{project}:{tag}`,
    /// and for a repository that is not in the Bencher registry.
    #[must_use]
    pub fn repository_name(&self) -> Option<&str> {
        self.project_path().and_then(|(_project, name)| name)
    }

    /// The repository as the image names it, with neither its registry nor the implied
    /// `library/` namespace of a default registry image.
    #[must_use]
    pub fn repository_path(&self) -> &str {
        if self.registry == DEFAULT_OCI_REGISTRY {
            self.repository
                .strip_prefix("library/")
                .unwrap_or(&self.repository)
        } else {
            &self.repository
        }
    }

    fn project_path(&self) -> Option<(&str, Option<&str>)> {
        let repository = self.repository_path();
        match repository.split_once('/') {
            None => Some((repository, None)),
            Some((project, name)) => (!name.contains('/')).then_some((project, Some(name))),
        }
    }

    /// Tag or digest reference.
    #[must_use]
    pub fn reference(&self) -> &str {
        &self.reference
    }

    /// Whether the reference is a digest.
    #[must_use]
    pub fn is_digest(&self) -> bool {
        self.is_digest
    }

    /// Validate that this image's registry is either the default (`docker.io`)
    /// or the expected Bencher registry.
    ///
    /// The expected registry matches either as a bare host (`expected_host`)
    /// or as a full authority (`expected_host:expected_port`), so both
    /// `registry.bencher.dev/...` and `registry.bencher.dev:443/...` are
    /// accepted for a registry served on that host and port. Pass the registry
    /// URL's `port_or_known_default()` as `expected_port` so the scheme's
    /// default port (e.g. 443 for HTTPS) is matched as well as an explicit
    /// port (e.g. a self-hosted `:8443`).
    pub fn validate_registry(
        &self,
        expected_host: &str,
        expected_port: Option<u16>,
    ) -> Result<(), ImageRegistryError> {
        let image_registry = self.registry();
        if image_registry == DEFAULT_OCI_REGISTRY || image_registry == expected_host {
            return Ok(());
        }
        if let Some(port) = expected_port
            && image_registry == format!("{expected_host}:{port}")
        {
            return Ok(());
        }
        Err(ImageRegistryError::UnsupportedRegistry {
            image_registry: image_registry.to_owned(),
            expected_registry: expected_host.to_owned(),
        })
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for ImageReference {
    fn schema_name() -> String {
        "ImageReference".to_owned()
    }

    fn json_schema(generator: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
        String::json_schema(generator)
    }
}

impl AsRef<str> for ImageReference {
    fn as_ref(&self) -> &str {
        &self.raw
    }
}

impl From<ImageReference> for String {
    fn from(image_reference: ImageReference) -> Self {
        image_reference.raw
    }
}

impl fmt::Display for ImageReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.raw)
    }
}

impl FromStr for ImageReference {
    type Err = ValidError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for ImageReference {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.raw)
    }
}

impl<'de> Deserialize<'de> for ImageReference {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use hegel::{Generator as _, TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{DEFAULT_OCI_REGISTRY, ImageReference};

    /// An image reference drawn as its parts: the string, and what each part parses to.
    struct Drawn {
        raw: String,
        host: Option<String>,
        port: Option<u16>,
        namespace: Vec<String>,
        image: String,
        reference: Option<(bool, String)>,
    }

    impl Drawn {
        fn registry(&self) -> String {
            match (&self.host, self.port) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (Some(host), None) => host.clone(),
                (None, _) => DEFAULT_OCI_REGISTRY.to_owned(),
            }
        }

        fn repository(&self) -> String {
            let mut segments = self.namespace.clone();
            if self.host.is_none() && segments.is_empty() {
                segments.push("library".to_owned());
            }
            segments.push(self.image.clone());
            segments.join("/")
        }
    }

    fn draw(tc: &TestCase) -> Drawn {
        let segment = || gs::from_regex("[a-z0-9]+([_-][a-z0-9]+)*");
        let (host, port) = match tc.draw_named("registry", gs::integers::<u8>().max_value(3)) {
            0 => (None, None),
            1 => (
                Some("localhost".to_owned()),
                tc.draw_named("port", gs::optional(gs::integers())),
            ),
            2 => (
                Some(tc.draw_named(
                    "host",
                    hegel::one_of!(
                        gs::just(DEFAULT_OCI_REGISTRY.to_owned()),
                        gs::from_regex("[a-z0-9]+(-[a-z0-9]+)*(\\.[a-z0-9]+)+"),
                    ),
                )),
                tc.draw_named("port", gs::optional(gs::integers())),
            ),
            // A host with neither a dot nor a port is a namespace, not a registry.
            _ => (
                Some(tc.draw_named("host", segment())),
                Some(tc.draw_named("port", gs::integers())),
            ),
        };
        let namespace = tc.draw_named(
            "namespace",
            gs::vecs(hegel::one_of!(gs::just("library".to_owned()), segment())).max_size(3),
        );
        // `localhost` as the first segment names a registry.
        tc.assume(host.is_some() || namespace.first().is_none_or(|first| first != "localhost"));
        let image = tc.draw_named("image", gs::from_regex("[a-z0-9]+([._-][a-z0-9]+)*"));
        let reference = tc.draw_named(
            "reference",
            gs::optional(hegel::one_of!(
                gs::from_regex("[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}").map(|tag| (false, tag)),
                gs::from_regex("[a-z0-9]+:[0-9a-f]{1,64}").map(|digest| (true, digest)),
            )),
        );
        let registry = host.as_ref().map(|host| match port {
            Some(port) => format!("{host}:{port}"),
            None => host.clone(),
        });
        let mut raw = registry
            .into_iter()
            .chain(namespace.iter().cloned())
            .chain([image.clone()])
            .collect::<Vec<_>>()
            .join("/");
        match &reference {
            Some((true, digest)) => raw = format!("{raw}@{digest}"),
            Some((false, tag)) => {
                // An all digit tag after a `/` parses as a port (`user/image:5000`).
                tc.assume(!(raw.contains('/') && tag.bytes().all(|b| b.is_ascii_digit())));
                raw = format!("{raw}:{tag}");
            },
            None => {},
        }
        Drawn {
            raw,
            host,
            port,
            namespace,
            image,
            reference,
        }
    }

    #[hegel::test]
    fn property_parses_its_parts(tc: TestCase) {
        let drawn = draw(&tc);
        let parsed: ImageReference = drawn.raw.parse().unwrap();
        assert_eq!(parsed.registry(), drawn.registry());
        assert_eq!(parsed.repository(), drawn.repository());
        let (is_digest, reference) = drawn
            .reference
            .clone()
            .unwrap_or_else(|| (false, "latest".to_owned()));
        assert_eq!(parsed.reference(), reference);
        assert_eq!(parsed.is_digest(), is_digest);
        assert_eq!(
            parsed.full_name(),
            format!(
                "{}/{}{}{reference}",
                drawn.registry(),
                drawn.repository(),
                if is_digest { "@" } else { ":" }
            )
        );

        // The implied `library/` namespace of the default registry is no namespace.
        let mut namespace = drawn.namespace.as_slice();
        if drawn.registry() == DEFAULT_OCI_REGISTRY
            && namespace.first().is_some_and(|first| first == "library")
        {
            namespace = &namespace[1..];
        }
        // A project's own repository is one segment, and a named one is two.
        let (project, name) = match namespace {
            [] => (Some(drawn.image.as_str()), None),
            [project] => (Some(project.as_str()), Some(drawn.image.as_str())),
            _ => (None, None),
        };
        assert_eq!(parsed.project_repository(), project);
        assert_eq!(parsed.repository_name(), name);

        assert_eq!(parsed.to_string(), drawn.raw);
        assert_eq!(String::from(parsed.clone()), drawn.raw);
        let json = serde_json::to_string(&parsed).unwrap();
        assert_eq!(
            serde_json::from_str::<ImageReference>(&json).unwrap(),
            parsed
        );
    }

    #[hegel::test]
    fn property_validate_registry_accepts_the_default_and_the_expected(tc: TestCase) {
        let drawn = draw(&tc);
        let parsed: ImageReference = drawn.raw.parse().unwrap();
        let expected_host = tc.draw(hegel::one_of!(
            gs::just(drawn.host.clone().unwrap_or_default()),
            gs::from_regex("[a-z0-9]+(\\.[a-z0-9]+)*"),
        ));
        let expected_port = tc.draw(gs::optional(hegel::one_of!(
            gs::just(drawn.port.unwrap_or_default()),
            gs::integers(),
        )));

        let accepted = drawn.registry() == DEFAULT_OCI_REGISTRY
            || (drawn.host.as_deref() == Some(expected_host.as_str())
                && (drawn.port.is_none() || drawn.port == expected_port));
        match parsed.validate_registry(&expected_host, expected_port) {
            Ok(()) => assert!(accepted, "{} is not {expected_host}", drawn.raw),
            Err(err) => {
                assert!(!accepted, "{} is {expected_host}", drawn.raw);
                let message = err.to_string();
                assert!(message.contains(&drawn.registry()), "{message}");
                assert!(message.contains(&expected_host), "{message}");
            },
        }
    }

    #[test]
    fn empty_string_fails() {
        ImageReference::parse("").unwrap_err();
    }

    #[test]
    fn a_bare_name_with_a_digest_is_in_the_library_namespace() {
        let parsed = ImageReference::parse("alpine@sha256:abc123").unwrap();
        assert_eq!(parsed.repository(), "library/alpine");
    }

    // Without a `/` the first component cannot be a registry, so a numeric suffix
    // is a tag, as Docker reads it.
    #[test]
    fn a_bare_name_with_a_numeric_suffix_is_tagged() {
        for name in ["myregistry", "localhost", "registry.io"] {
            let parsed = ImageReference::parse(&format!("{name}:5000")).unwrap();
            assert_eq!(parsed.registry(), DEFAULT_OCI_REGISTRY);
            assert_eq!(parsed.repository(), format!("library/{name}"));
            assert_eq!(parsed.reference(), "5000");
            assert!(!parsed.is_digest(), "{name}");
            assert_eq!(parsed.full_name(), format!("docker.io/library/{name}:5000"));
        }
    }

    // Kills a path that keeps the registry, the tag, or the implied `library/`, any of which
    // would name one repository two ways.
    #[test]
    fn repository_path_drops_the_registry_and_the_reference() {
        for (image, path) in [
            (
                "registry.bencher.dev/my-project/client:v1",
                "my-project/client",
            ),
            (
                "localhost:5000/my-project/client@sha256:abc123",
                "my-project/client",
            ),
            ("my-project/client:pr-42", "my-project/client"),
            ("library/my-project:v1", "my-project"),
            ("alpine:3.18", "alpine"),
            ("ghcr.io/owner/group/repo:latest", "owner/group/repo"),
        ] {
            let ref_ = ImageReference::parse(image).unwrap();
            assert_eq!(ref_.repository_path(), path, "{image}");
        }
    }
}
