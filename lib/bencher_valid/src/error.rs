use crate::{Boundary, ExpressionError, ModelSlot, ModelTest, SampleSize, Search, Window};

#[cfg(feature = "plus")]
pub(crate) const REGEX_ERROR: &str = "Failed to compile regex.";

#[derive(Debug, thiserror::Error)]
pub enum ValidError {
    #[error("Failed to validate resource ID: {0}")]
    ResourceId(String),
    #[error("Failed to validate user name: {0}")]
    UserName(String),
    #[error("Failed to validate slug: {0}")]
    Slug(String),
    #[error("Failed to validate email: {0}")]
    Email(String),
    #[error("Failed to validate date time: {0}")]
    DateTime(i64),
    #[error("Failed to parse date time: {0}")]
    DateTimeStr(std::num::ParseIntError),
    #[error("Failed to validate date time millis: {0}")]
    DateTimeMillis(i64),
    #[error("Failed to validate JWT (JSON Web Token) of {0} characters")]
    Jwt(usize),
    #[error("Failed to validate JWT hash: {0}")]
    JwtHash(String),
    #[error("Failed to validate branch name: {0}")]
    BranchName(String),
    #[error("Failed to validate benchmark name: {0}")]
    BenchmarkName(String),
    #[error("Failed to validate benchmark name prefix: {0}")]
    BenchmarkPrefix(String),
    #[error("Failed to validate metric name: {0}")]
    MetricName(String),
    #[error("Failed to validate name ID: {0:?}")]
    NameId(String),
    #[error("Failed to validate benchmark parameter key: {0}")]
    ParameterKey(String),
    #[error("Failed to validate benchmark parameter value: {0}")]
    ParameterValue(String),
    #[error("Failed to validate expression: {0}")]
    Expression(ExpressionError),
    #[error("Failed to validate variable name: {0}")]
    VariableName(String),
    #[error("Failed to validate non-empty ID: {0}")]
    NonEmpty(String),
    #[error("Failed to validate resource name string: {0}")]
    ResourceName(String),
    #[error("Failed to validate URL: {0}")]
    Url(String),
    #[error("Failed to translate internal URL ({0}): {1}")]
    UrlToUrl(crate::Url, url::ParseError),
    #[error("Failed to validate git hash: {0}")]
    GitHash(String),
    #[error("Failed to validate commit title: {0}")]
    CommitTitle(String),
    #[error("Invalid pull request number: {0}")]
    PullRequestNumber(u64),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OCI image digest: {0}")]
    ImageDigest(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OCI image reference: {0}")]
    ImageReference(String),
    #[error("Failed to validate search ({0} bytes): expected at most {max} bytes", max = Search::MAX_LEN)]
    Search(usize),
    #[error("Failed to validate secret: {0}")]
    Secret(String),
    #[error("Invalid model boundary: {0}")]
    Boundary(f64),
    #[error("Failed to parse model boundary: {0}")]
    BoundaryStr(std::num::ParseFloatError),
    #[error("Invalid model sample size: {0}")]
    SampleSize(u32),
    #[error("Failed to parse model sample size: {0}")]
    SampleSizeStr(std::num::ParseIntError),
    #[error("Invalid model `significance`: {0}. It must be above 0 and below 1.")]
    Significance(f64),
    #[error("Failed to parse model `significance`: {0}")]
    SignificanceStr(std::num::ParseFloatError),
    #[error("Invalid model `confirmations`: {0}. It must be from 1 to 20.")]
    Confirmations(u32),
    #[error("Failed to parse model `confirmations`: {0}")]
    ConfirmationsStr(std::num::ParseIntError),
    #[error("Invalid model window: {0}")]
    Window(u32),
    #[error("Failed to parse model window: {0}")]
    WindowStr(std::num::ParseIntError),
    #[error("Unknown time zone: {0}")]
    TimeZone(String),
    #[error("Invalid hour of the day: {0}")]
    Hour(u8),
    #[error("Failed to parse hour of the day: {0}")]
    HourStr(std::num::ParseIntError),
    #[error("Invalid plot index: {0}")]
    Index(u8),
    #[error("Failed to parse plot index: {0}")]
    IndexStr(std::num::ParseIntError),
    // Both messages spell out `ACCEPTED_BMF_VERSIONS` because they are what a client
    // reads back from a rejected `bmf_version`.
    #[error("Invalid BMF version: {0}. The accepted versions are 0 or 1.")]
    BmfVersion(u64),
    #[error("Failed to parse BMF version: {0}. The accepted versions are 0 or 1.")]
    BmfVersionStr(std::num::ParseIntError),

    #[cfg(feature = "plus")]
    #[error("Invalid CPU count: {0}")]
    Cpu(u32),
    #[cfg(feature = "plus")]
    #[error("Invalid memory size: {0}")]
    Memory(u64),
    #[cfg(feature = "plus")]
    #[error("Invalid disk size: {0}")]
    Disk(u64),
    #[cfg(feature = "plus")]
    #[error("Failed to validate artifact path: {0}")]
    ArtifactPath(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate artifact kind: {0}")]
    ArtifactKind(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate artifact digest (sha256:<64 lowercase hex digits>): {0}")]
    ArtifactDigest(String),
    #[cfg(feature = "plus")]
    #[error("Invalid artifact size, which must fit a signed 64-bit integer: {0}")]
    ArtifactSize(u64),
    #[cfg(feature = "plus")]
    #[error("Invalid timeout: {0}")]
    Timeout(u32),
    #[cfg(feature = "plus")]
    #[error("Failed to parse timeout: {0}")]
    TimeoutStr(std::num::ParseIntError),
    #[cfg(feature = "plus")]
    #[error("Invalid heartbeat timeout: {0}")]
    HeartbeatTimeout(u32),
    #[cfg(feature = "plus")]
    #[error("Invalid poll timeout: {0}")]
    PollTimeout(u32),
    #[cfg(feature = "plus")]
    #[error("Failed to parse poll timeout: {0}")]
    PollTimeoutStr(std::num::ParseIntError),
    #[cfg(feature = "plus")]
    #[error("Invalid grace period: {0}")]
    GracePeriod(u32),
    #[cfg(feature = "plus")]
    #[error("Failed to parse grace period: {0}")]
    GracePeriodStr(std::num::ParseIntError),
    #[cfg(feature = "plus")]
    #[error("Invalid GitHub ID: {0}")]
    GitHubId(u64),
    #[cfg(feature = "plus")]
    #[error("Invalid GitHub repository name: {0}")]
    GitHubRepositoryName(String),
    #[cfg(feature = "plus")]
    #[error("Invalid GitHub App slug: {0}")]
    GitHubAppSlug(String),
    #[cfg(feature = "plus")]
    #[error("Invalid GitHub Actions issuer: {0}")]
    GitHubActionsIssuer(String),

    // A git remote can hold a credential in its URL, and in a name that is a URL. So these errors
    // leave the value out.
    #[cfg(feature = "plus")]
    #[error(
        "Failed to validate repository URL: expected `https://<host>/<path>` with no credential, query, fragment, or `.git`"
    )]
    RepositoryUrl,
    #[cfg(feature = "plus")]
    #[error("Failed to validate repository key: expected a repository URL in lowercase")]
    RepositoryKey,
    #[cfg(feature = "plus")]
    #[error(
        "Failed to validate git remote name: expected at most 64 printable ASCII characters that `git remote add` takes"
    )]
    SetupRemoteName,
    #[cfg(feature = "plus")]
    #[error("Failed to validate coding agent: {0:?}")]
    SetupAgent(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate setup directory: {0:?}")]
    SetupDirectory(String),

    #[cfg(feature = "plus")]
    #[error("Failed to validate architecture: {0}")]
    Architecture(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate operating system: {0}")]
    OperatingSystem(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate sandbox: {0}")]
    Sandbox(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate update channel: {0}")]
    UpdateChannel(String),
    #[error("Failed to validate project key ({0} characters)")]
    ProjectKey(usize),
    #[error("Failed to validate project key hash: {0}")]
    ProjectKeyHash(String),
    #[error("Failed to validate user key ({0} characters)")]
    UserKey(usize),
    #[error("Failed to validate user key hash: {0}")]
    UserKeyHash(String),
    // The token itself is left out: it is a credential.
    #[error("Failed to validate session token")]
    SessionToken,
    #[error("Failed to validate session token hash: {0}")]
    SessionTokenHash(String),
    // The secrets of a sign-in are left out: each is a credential.
    #[error("Failed to validate binding secret")]
    BindingSecret,
    #[error("Failed to validate binding secret hash: {0}")]
    BindingSecretHash(String),
    #[error("Failed to validate link secret")]
    LinkSecret,
    #[error("Failed to validate link secret hash: {0}")]
    LinkSecretHash(String),
    #[error("Failed to validate sign-in code")]
    SignInCode,
    #[error("Failed to validate sign-in code hash: {0}")]
    SignInCodeHash(String),
    // The secret of an invitation is left out: it is a credential.
    #[error("Failed to validate invitation secret")]
    InviteSecret,
    #[error("Failed to validate invitation secret hash: {0}")]
    InviteSecretHash(String),
    // The secret of an email change is left out: it is a credential.
    #[error("Failed to validate email change secret")]
    EmailChangeSecret,
    #[error("Failed to validate email change secret hash: {0}")]
    EmailChangeSecretHash(String),
    #[error("Failed to validate email hash: {0}")]
    EmailHash(String),
    #[error(
        "Failed to validate Bencher API key ({0} characters). Expected prefix `bencher_user_` or `bencher_run_`."
    )]
    BencherKey(usize),
    #[cfg(feature = "plus")]
    #[error("Failed to validate runner key ({0} characters)")]
    RunnerKey(usize),
    #[cfg(feature = "plus")]
    #[error("Failed to validate runner key hash: {0}")]
    RunnerKeyHash(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate CI token ({0} characters)")]
    CiToken(usize),
    #[cfg(feature = "plus")]
    #[error("Failed to validate CI token hash: {0}")]
    CiTokenHash(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth access token")]
    OAuthAccessToken(usize),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth refresh token")]
    OAuthRefreshToken(usize),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth authorization code")]
    OAuthCode(usize),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth token hash: {0}")]
    OAuthTokenHash(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth authorization code hash: {0}")]
    OAuthCodeHash(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth scope: {0}")]
    OAuthScope(String),
    #[cfg(feature = "plus")]
    #[error(
        "Failed to validate OAuth issuer ({0}): expected an `https` origin, or an `http` one for a loopback host"
    )]
    OAuthIssuer(String),
    #[cfg(feature = "plus")]
    #[error(
        "Failed to validate OAuth resource ({0}): expected an `https` URL, or an `http` one for a loopback host, with no query or fragment"
    )]
    OAuthResource(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth client ID: {0}")]
    OAuthClientId(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth redirect URI: {0}")]
    OAuthRedirectUri(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth code challenge: expected 43 base64url characters")]
    OAuthCodeChallenge,
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth code verifier: expected 43 to 128 unreserved characters")]
    OAuthCodeVerifier,
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth state: expected at most 1 KiB")]
    OAuthRequestState,
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth nonce: expected at most 256 bytes")]
    OAuthNonce,
    #[cfg(feature = "plus")]
    #[error(
        "Failed to validate OAuth device ({0}): expected 1 to 64 ASCII letters, digits, `.`, `-`, or `_`, starting with a letter or digit"
    )]
    OAuthDevice(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate OAuth max age: expected a number of seconds")]
    OAuthMaxAge,
    // The secrets of a provider's sign-in are left out: each is a credential.
    #[cfg(feature = "plus")]
    #[error("Failed to validate provider state")]
    ProviderState,
    #[cfg(feature = "plus")]
    #[error("Failed to validate provider state hash: {0}")]
    ProviderStateHash(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate PKCE verifier")]
    PkceVerifier,
    #[cfg(feature = "plus")]
    #[error("Failed to validate provider nonce")]
    ProviderNonce,
    #[cfg(feature = "plus")]
    #[error("Failed to validate provider account ID: {0}")]
    ProviderAccountId(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate SHA-256 hash: {0}")]
    Sha256(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate plan level: {0}")]
    PlanLevel(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate plan status: {0}")]
    PlanStatus(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate payment card brand: {0}")]
    CardBrand(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate payment card number: {0}")]
    CardNumber(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate payment card last four numbers: {0}")]
    LastFour(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate payment card expiration year: {0}")]
    ExpirationYear(i32),
    #[cfg(feature = "plus")]
    #[error("Failed to convert payment card expiration year: {0}")]
    ExpirationYear64(std::num::TryFromIntError),
    #[cfg(feature = "plus")]
    #[error("Failed to validate payment card expiration year: {0}")]
    ExpirationYearStr(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate payment card expiration month: {0}")]
    ExpirationMonth(i32),
    #[cfg(feature = "plus")]
    #[error("Failed to convert payment card expiration month: {0}")]
    ExpirationMonth64(std::num::TryFromIntError),
    #[cfg(feature = "plus")]
    #[error("Failed to validate payment card expiration month: {0}")]
    ExpirationMonthStr(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate payment card CVC: {0}")]
    CardCvc(String),
    #[cfg(feature = "plus")]
    #[error("Failed to validate entitlements: {0}")]
    Entitlements(u32),
    #[cfg(feature = "plus")]
    #[error("Failed to parse entitlements: {0}")]
    EntitlementsStr(std::num::ParseIntError),

    #[error(
        "Invalid model, minimum sample size ({min}) is greater than maximum sample size ({max})"
    )]
    SampleSizes { min: SampleSize, max: SampleSize },
    #[error(
        "Invalid model, sample size ({sample_size}) is below the minimum ({min}) required for the {test} test"
    )]
    TestSampleSize {
        test: ModelTest,
        sample_size: SampleSize,
        min: SampleSize,
    },
    #[error("Invalid model, lower boundary ({lower}) is greater than upper boundary ({upper})")]
    Boundaries { lower: Boundary, upper: Boundary },
    #[error("Invalid model, no boundary provided")]
    NoBoundary,
    #[error(
        "Invalid model, the {test} test checks {checks}, so it belongs in `{belongs}`, not in `{slot}`",
        checks = test.slot().checks(),
        belongs = test.slot()
    )]
    ModelSlot { test: ModelTest, slot: ModelSlot },
    #[error("Invalid model, the {test} test requires `{field}`")]
    ModelFieldRequired {
        test: ModelTest,
        field: &'static str,
    },
    #[error("Invalid model, the {test} test does not take `{field}`")]
    ModelFieldRefused {
        test: ModelTest,
        field: &'static str,
    },
    #[error("Invalid model, the {test} test requires `lower_boundary`, `upper_boundary`, or both")]
    ModelBoundaryRequired { test: ModelTest },
    #[error("Invalid model, `{field}` of the {test} test is {value}, and it must be {expected}")]
    ModelFieldRange {
        test: ModelTest,
        field: &'static str,
        value: f64,
        expected: &'static str,
    },
    #[error("Invalid static model, includes a minimum sample size: {0}")]
    StaticMinSampleSize(SampleSize),
    #[error("Invalid static model, includes a maximum sample size: {0}")]
    StaticMaxSampleSize(SampleSize),
    #[error("Invalid static model, includes a sampling window: {0}")]
    StaticWindow(Window),
    #[error("Invalid percentage boundary: {0}")]
    PercentageBoundary(f64),
    #[error("Invalid statistical boundary: {0}")]
    CdfBoundary(f64),
    #[error("Invalid inter-quartile range boundary: {0}")]
    IqrBoundary(f64),
}
