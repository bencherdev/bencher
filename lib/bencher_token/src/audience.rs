use std::fmt;

const AUDIENCE_API_KEY: &str = "api_key";
const AUDIENCE_OCI_PUBLIC: &str = "oci_public";
const AUDIENCE_OCI_AUTH: &str = "oci_auth";
const AUDIENCE_OCI_PROJECT: &str = "oci_project";
const AUDIENCE_OCI_RUNNER: &str = "oci_runner";
const AUDIENCE_OCI_PUSH: &str = "oci_push";
const AUDIENCE_REGISTRY_CREDENTIAL: &str = "registry_credential";
const AUDIENCE_GITHUB_STATE: &str = "github_state";
const AUDIENCE_GITHUB_GRANT: &str = "github_grant";
const AUDIENCE_UNSUBSCRIBE: &str = "unsubscribe";
const AUDIENCE_RUNNER_ARTIFACT: &str = "runner_artifact";

#[derive(Debug, Copy, Clone)]
pub enum Audience {
    ApiKey,
    OciPublic,
    OciAuth,
    OciProject,
    OciRunner,
    /// A project's registry token for a push alone, which deletes nothing.
    OciPush,
    /// The password that Docker holds, which gets [`Self::OciPush`] tokens.
    RegistryCredential,
    GitHubState,
    GitHubGrant,
    Unsubscribe,
    RunnerArtifact,
}

impl Audience {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ApiKey => AUDIENCE_API_KEY,
            Self::OciPublic => AUDIENCE_OCI_PUBLIC,
            Self::OciAuth => AUDIENCE_OCI_AUTH,
            Self::OciProject => AUDIENCE_OCI_PROJECT,
            Self::OciRunner => AUDIENCE_OCI_RUNNER,
            Self::OciPush => AUDIENCE_OCI_PUSH,
            Self::RegistryCredential => AUDIENCE_REGISTRY_CREDENTIAL,
            Self::GitHubState => AUDIENCE_GITHUB_STATE,
            Self::GitHubGrant => AUDIENCE_GITHUB_GRANT,
            Self::Unsubscribe => AUDIENCE_UNSUBSCRIBE,
            Self::RunnerArtifact => AUDIENCE_RUNNER_ARTIFACT,
        }
    }
}

impl fmt::Display for Audience {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl From<Audience> for String {
    fn from(audience: Audience) -> Self {
        audience.to_string()
    }
}
