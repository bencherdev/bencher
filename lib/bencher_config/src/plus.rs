#![cfg(feature = "plus")]

use std::{path::Path, sync::Arc};

use bencher_billing::Biller;
use bencher_github_client::{GitHubActions, GitHubApp, GitHubClient, GitHubHost};
use bencher_google_client::GoogleClient;
use bencher_json::{
    PROD_BENCHER_URL, is_bencher_cloud,
    system::config::{
        JsonCloud, JsonGitHub, JsonGitHubApp, JsonGoogle, JsonPlus, JsonTurnstile, RegistryStorage,
    },
};
use bencher_license::Licensor;
use bencher_oci_storage::OciStorage;
use bencher_schema::{
    context::{Indexer, StatsSettings, Turnstile},
    error::report_error,
};
use slog::{Logger, info};
use tokio::runtime::Handle;
use url::Url;

pub struct Plus {
    pub github_client: Option<GitHubClient>,
    pub github_app: Option<Arc<GitHubApp>>,
    pub github_actions: Arc<GitHubActions>,
    pub google_client: Option<GoogleClient>,
    pub indexer: Option<Indexer>,
    pub stats: StatsSettings,
    pub biller: Option<Biller>,
    pub licensor: Licensor,
    pub turnstile: Option<Turnstile>,
    pub registry_url: Url,
    pub oci_storage: OciStorage,
}

#[derive(Debug, thiserror::Error)]
pub enum PlusError {
    #[error("Failed to handle self-hosted licensing: {0}")]
    LicenseSelfHosted(bencher_license::LicenseError),
    #[error("Failed to handle Bencher Cloud licensing: {0}")]
    LicenseCloud(bencher_license::LicenseError),
    #[error("Invalid GitHub server URL: {0}")]
    GitHubServerUrl(bencher_json::ValidError),
    #[error("The GitHub server URL must not hold a user name or a password")]
    GitHubServerUrlCredentials,
    #[error("Failed to set up the GitHub App: {0}")]
    GitHubApp(bencher_github_client::GitHubAppError),
    #[error("Failed to set up GitHub Actions: {0}")]
    GitHubActions(bencher_github_client::GitHubActionsSetupError),
    #[error("Failed to create Google OAuth redirect URL: {0}")]
    RedirectUrl(url::ParseError),
    #[error("Tried to init Bencher Cloud for other Console URL: {0}")]
    BencherCloud(Url),
    #[error("Failed to setup billing: {}", .0.cause())]
    Billing(bencher_billing::BillingError),
    #[error("{0}")]
    Index(#[from] bencher_schema::context::IndexError),
    #[error("Invalid registry URL: {0}")]
    RegistryUrl(bencher_json::ValidError),
    #[error("Failed to initialize OCI storage: {0}")]
    OciStorage(bencher_oci_storage::OciStorageError),
}

impl Plus {
    #[expect(
        clippy::too_many_lines,
        reason = "registry config adds necessary lines"
    )]
    pub fn new(
        log: &Logger,
        console_url: &Url,
        plus: Option<JsonPlus>,
        database_path: &Path,
    ) -> Result<Self, PlusError> {
        let Some(plus) = plus else {
            // No Plus config, but still provide local OCI storage
            info!(log, "Using local filesystem registry storage");
            let GitHub {
                client: github_client,
                app: github_app,
                actions: github_actions,
            } = GitHub::new(log, None)?;
            return Ok(Self {
                github_client,
                github_app,
                github_actions: Arc::new(github_actions),
                google_client: None,
                indexer: None,
                stats: StatsSettings::default(),
                biller: None,
                licensor: Licensor::self_hosted().map_err(PlusError::LicenseSelfHosted)?,
                turnstile: None,
                registry_url: default_registry_url(console_url),
                oci_storage: OciStorage::try_from_config(
                    log.clone(),
                    None,
                    database_path,
                    None,
                    None,
                    None,
                )
                .map_err(PlusError::OciStorage)?,
            });
        };

        // Initialize registry storage - uses S3 if configured, otherwise local filesystem
        let (registry_url, registry_storage, upload_timeout, max_body_size, max_upload_memory) =
            plus.registry
                .map_or((None, None, None, None, None), |registry| {
                    (
                        registry.url,
                        registry.storage,
                        Some(registry.upload_timeout),
                        Some(registry.max_body_size),
                        Some(registry.max_upload_memory),
                    )
                });
        let registry_url = registry_url
            .map(|url| url.try_into().map_err(PlusError::RegistryUrl))
            .transpose()?
            .unwrap_or_else(|| default_registry_url(console_url));
        match &registry_storage {
            Some(RegistryStorage::File { .. }) | None => {
                info!(log, "Using local filesystem registry storage");
            },
            Some(RegistryStorage::S3 { .. }) => info!(log, "Using S3 registry storage"),
        }
        let oci_storage = OciStorage::try_from_config_with_upload_memory(
            log.clone(),
            registry_storage,
            database_path,
            upload_timeout,
            max_body_size,
            max_upload_memory,
            None,
        )
        .map_err(PlusError::OciStorage)?;

        let GitHub {
            client: github_client,
            app: github_app,
            actions: github_actions,
        } = GitHub::new(log, plus.github)?;

        let google_client = plus
            .google
            .map(
                |JsonGoogle {
                     client_id,
                     client_secret,
                 }| {
                    console_url
                        .join("/auth/google")
                        .map(|redirect_url| {
                            GoogleClient::new(client_id, client_secret, redirect_url)
                        })
                        .map_err(PlusError::RedirectUrl)
                },
            )
            .transpose()?;

        let stats = plus.stats.map_or_default(Into::into);

        let Some(JsonCloud {
            billing,
            license_pem,
            index,
            turnstile,
            ..
        }) = plus.cloud
        else {
            return Ok(Self {
                github_client,
                github_app,
                github_actions: Arc::new(github_actions),
                google_client,
                indexer: None,
                stats,
                biller: None,
                licensor: Licensor::self_hosted().map_err(PlusError::LicenseSelfHosted)?,
                turnstile: None,
                registry_url,
                oci_storage,
            });
        };

        // The only Console URL that should be using the `cloud` section is https://bencher.dev
        if !is_bencher_cloud(console_url) {
            return Err(PlusError::BencherCloud(console_url.clone()));
        }

        let indexer = index.map(TryInto::try_into).transpose()?;

        let biller = Some(
            tokio::task::block_in_place(move || {
                Handle::current().block_on(async { Biller::new(billing).await })
            })
            .map_err(PlusError::Billing)?,
        );
        let licensor = Licensor::bencher_cloud(&license_pem).map_err(PlusError::LicenseCloud)?;

        let turnstile = cloud_turnstile(log, turnstile, console_url);

        Ok(Self {
            github_client,
            github_app,
            github_actions: Arc::new(github_actions),
            google_client,
            indexer,
            stats,
            biller,
            licensor,
            turnstile,
            registry_url,
            oci_storage,
        })
    }
}

fn default_registry_url(console_url: &Url) -> Url {
    if is_bencher_cloud(console_url) {
        bencher_json::BENCHER_REGISTRY_URL.clone()
    } else {
        bencher_json::LOCALHOST_BENCHER_REGISTRY_URL.clone()
    }
}

/// The server's one GitHub: sign-in and the GitHub App where they are configured, and GitHub Actions
/// on every server.
struct GitHub {
    client: Option<GitHubClient>,
    app: Option<Arc<GitHubApp>>,
    actions: GitHubActions,
}

impl GitHub {
    fn new(log: &Logger, github: Option<JsonGitHub>) -> Result<Self, PlusError> {
        let Some(JsonGitHub {
            server_url,
            client_id,
            client_secret,
            app,
        }) = github
        else {
            return Ok(Self {
                client: None,
                app: None,
                actions: GitHubActions::new(GitHubHost::default())
                    .map_err(PlusError::GitHubActions)?,
            });
        };
        let host = server_url
            .map(|url| url.try_into().map_err(PlusError::GitHubServerUrl))
            .transpose()?
            .map(github_host)
            .transpose()?
            .unwrap_or_default();
        let app = app
            .map(
                |JsonGitHubApp {
                     slug,
                     private_key,
                     webhook_secret,
                 }| {
                    GitHubApp::new_with_host(
                        client_id.clone(),
                        slug,
                        &private_key,
                        webhook_secret,
                        host.clone(),
                    )
                    .map(Arc::new)
                },
            )
            .transpose()
            .map_err(PlusError::GitHubApp)?;
        let client = GitHubClient::new_with_host(client_id.clone(), client_secret.clone(), &host);
        let actions = GitHubActions::new(host)
            .map_err(PlusError::GitHubActions)?
            .with_client(client_id, client_secret, log.clone());
        Ok(Self {
            client: Some(client),
            app,
            actions,
        })
    }
}

/// Bencher Cloud's Turnstile, which checks that a person starts each sign-in by email. With no
/// config for it, or with a test secret on the production console, the server still starts, and
/// says so as an error.
fn cloud_turnstile(
    log: &Logger,
    turnstile: Option<JsonTurnstile>,
    console_url: &Url,
) -> Option<Turnstile> {
    let Some(JsonTurnstile { secret }) = turnstile else {
        report_error(log, &TurnstileOff);
        return None;
    };
    let turnstile = Turnstile::new(secret, console_url);
    if turnstile.is_test() && *console_url == *PROD_BENCHER_URL {
        report_error(log, &TurnstileOff);
    }
    Some(turnstile)
}

#[derive(Debug, thiserror::Error)]
#[error(
    "Turnstile checks no sign in by email on Bencher Cloud: its config (`plus.cloud.turnstile`) is missing or holds a test secret"
)]
struct TurnstileOff;

/// A server URL with a user name or a password would put the credential in every GitHub URL,
/// message, and log line.
fn github_host(server_url: Url) -> Result<GitHubHost, PlusError> {
    if server_url.username().is_empty() && server_url.password().is_none() {
        Ok(GitHubHost::new(server_url))
    } else {
        Err(PlusError::GitHubServerUrlCredentials)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    #[cfg(target_os = "linux")]
    use bencher_github_client::{
        GitHubActionsError, GitHubApiError, GitHubClientError, GitHubKeySetError,
        test_server::{Issuer, job_claims},
    };
    use bencher_github_client::{
        GitHubHost,
        test_server::{Server, app_key, install_crypto_provider},
    };
    use bencher_json::DateTime;
    use bencher_json::system::config::{JsonGitHub, JsonGitHubApp, JsonTurnstile};

    #[cfg(target_os = "linux")]
    use url::Url;

    use super::{GitHub, Plus, PlusError, TurnstileOff, cloud_turnstile};

    const WEBHOOK_SECRET: &str = "webhook-secret-marker";
    /// A state in the shape of a JWT.
    const STATE: &str = "aGVhZGVy.cGF5bG9hZA.c2lnbmF0dXJl";

    fn config(private_key: &str) -> JsonGitHub {
        JsonGitHub {
            server_url: None,
            client_id: "Iv1.0123456789abcdef".parse().unwrap(),
            client_secret: "client-secret".parse().unwrap(),
            app: Some(JsonGitHubApp {
                slug: "bencher-test".parse().unwrap(),
                private_key: private_key.parse().unwrap(),
                webhook_secret: WEBHOOK_SECRET.parse().unwrap(),
            }),
        }
    }

    fn discard() -> slog::Logger {
        slog::Logger::root(slog::Discard, slog::o!())
    }

    /// Why the config is refused.
    fn refusal(config: JsonGitHub) -> PlusError {
        match GitHub::new(&discard(), Some(config)) {
            Ok(_) => panic!("The config is not refused"),
            Err(error) => error,
        }
    }

    // Kills a server that checks no GitHub Actions token because it configures no GitHub, or no
    // Plus at all.
    #[test]
    fn a_server_with_no_github_has_actions_on_github_com() {
        install_crypto_provider();
        let dir = tempfile::tempdir().unwrap();
        let log = discard();

        let plus = Plus::new(
            &log,
            &"https://bencher.example".parse().unwrap(),
            None,
            &dir.path().join("bencher.db"),
        )
        .unwrap();
        let GitHub { actions, .. } = GitHub::new(&log, None).unwrap();

        for actions in [plus.github_actions, Arc::new(actions)] {
            assert_eq!(actions.host(), &GitHubHost::default());
        }
    }

    // Kills a repository read by nobody while the server has a client that GitHub allows more.
    #[tokio::test]
    async fn the_config_reads_repositories_as_its_client() {
        let github = Server::start(vec![(404, "{}".to_owned())]).await;
        let mut config = config("not-a-key");
        config.app = None;

        GitHub::new(&discard(), Some(config))
            .unwrap()
            .actions
            .with_base_url(github.base())
            .read_repository(
                DateTime::now(),
                bencher_json::UserUuid::default().into(),
                &"octo-cat/repo".parse().unwrap(),
            )
            .await
            .unwrap();

        let [request] = github.received().await.try_into().ok().unwrap();
        assert_eq!(
            request.header("authorization"),
            Some("Basic SXYxLjAxMjM0NTY3ODlhYmNkZWY6Y2xpZW50LXNlY3JldA==")
        );
    }

    // Kills a config that never builds the app, that hands it any secret but the webhook secret,
    // or that drops a bad key's error.
    #[test]
    fn the_config_builds_the_app() {
        install_crypto_provider();
        let (private_key, _public_key) = app_key();

        let GitHub { client, app, .. } =
            GitHub::new(&discard(), Some(config(private_key.as_ref()))).unwrap();
        let error = refusal(config("not-a-key"));

        assert!(client.is_some());
        assert_eq!(app.unwrap().webhook_secret().as_ref(), WEBHOOK_SECRET);
        assert!(matches!(error, PlusError::GitHubApp(_)), "{error}");
    }

    // Bencher Cloud with no Turnstile config still starts, with an error at start that says so,
    // and with one it says nothing.
    // Kills a missing Turnstile that goes unsaid.
    #[test]
    fn cloud_without_turnstile_logs_an_error() {
        let console_url = "https://bencher.dev".parse().unwrap();

        let errors = Errors::default();
        let log = slog::Logger::root(errors.clone(), slog::o!());
        assert!(cloud_turnstile(&log, None, &console_url).is_none());
        assert_eq!(errors.lines(), [TurnstileOff.to_string()]);

        let errors = Errors::default();
        let log = slog::Logger::root(errors.clone(), slog::o!());
        let configured = JsonTurnstile {
            secret: "a-turnstile-secret".parse().unwrap(),
        };
        assert!(cloud_turnstile(&log, Some(configured), &console_url).is_some());
        assert_eq!(errors.lines(), Vec::<String>::new());
    }

    // Bencher Cloud with a Turnstile test secret, which lets every token through, logs the same
    // error at start as with no Turnstile config, and the dev server, which may use one, says
    // nothing.
    // Kills a test secret that goes unsaid on Bencher Cloud, or said on the dev server.
    #[test]
    fn cloud_with_a_test_secret_logs_the_same_error() {
        let test_secret = || JsonTurnstile {
            secret: "1x0000000000000000000000000000000AA".parse().unwrap(),
        };

        let errors = Errors::default();
        let log = slog::Logger::root(errors.clone(), slog::o!());
        let cloud = "https://bencher.dev".parse().unwrap();
        assert!(cloud_turnstile(&log, Some(test_secret()), &cloud).is_some());
        assert_eq!(errors.lines(), [TurnstileOff.to_string()]);

        let errors = Errors::default();
        let log = slog::Logger::root(errors.clone(), slog::o!());
        let dev = "https://dev.bencher.dev".parse().unwrap();
        assert!(cloud_turnstile(&log, Some(test_secret()), &dev).is_some());
        assert_eq!(errors.lines(), Vec::<String>::new());
    }

    /// Every error line logged.
    #[derive(Clone, Default)]
    struct Errors(Arc<Mutex<Vec<String>>>);

    impl Errors {
        fn lines(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    impl slog::Drain for Errors {
        type Ok = ();
        type Err = slog::Never;

        fn log(
            &self,
            record: &slog::Record<'_>,
            _values: &slog::OwnedKVList,
        ) -> Result<(), slog::Never> {
            if record.level() == slog::Level::Error {
                self.0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(record.msg().to_string());
            }
            Ok(())
        }
    }

    // Kills a config that takes a server URL with a user name or a password, which every GitHub URL,
    // message, and log line would then carry, and a refusal that repeats either.
    #[test]
    fn the_config_refuses_a_server_url_with_credentials() {
        install_crypto_provider();
        let (private_key, _public_key) = app_key();
        for server_url in [
            "https://muriel@github.example.com",
            "https://muriel:hunter2@github.example.com",
            "https://:hunter2@github.example.com",
        ] {
            let mut config = config(private_key.as_ref());
            config.server_url = Some(server_url.parse().unwrap());

            let error = refusal(config);

            assert!(
                matches!(error, PlusError::GitHubServerUrlCredentials),
                "{server_url}: {error}"
            );
            let message = error.to_string();
            assert!(
                !message.contains("muriel") && !message.contains("hunter2"),
                "{message}"
            );
        }
    }

    // Kills a config that drops the server URL, or that keeps it from the app, from GitHub Actions,
    // or from sign-in.
    #[test]
    fn the_config_puts_every_part_on_the_server_url() {
        install_crypto_provider();
        let (private_key, _public_key) = app_key();
        let enterprise = GitHubHost::new("https://github.example.com".parse().unwrap());
        for (server_url, expected) in [
            (None, GitHubHost::default()),
            (Some("https://github.example.com/"), enterprise),
        ] {
            let mut config = config(private_key.as_ref());
            config.server_url = server_url.map(|url| url.parse().unwrap());

            let GitHub {
                client,
                app,
                actions,
            } = GitHub::new(&discard(), Some(config)).unwrap();

            assert_eq!(app.unwrap().host(), &expected, "{server_url:?}");
            assert_eq!(actions.host(), &expected, "{server_url:?}");
            let authorize = client.unwrap().auth_url_with_redirect(
                STATE.parse().unwrap(),
                "https://console.example/github/return".parse().unwrap(),
            );
            assert_eq!(
                authorize.as_str().split('?').next(),
                Some(expected.authorize().as_str()),
                "{server_url:?}"
            );
        }
    }

    // Kills a client that the config builds for GitHub and that does not trust the machine's root
    // certificates, where an operator adds the authority of a GitHub Enterprise Server. Octocrab,
    // which reads the user at sign-in, brings roots of its own and is not checked here. The variable
    // that names the machine's file is the process's, so the test runs itself again in a process of
    // its own; macOS keeps its roots in no file.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_config_builds_github_clients_that_trust_the_machines_roots() {
        const ROOTS: &str = "SSL_CERT_FILE";
        const CERT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/test/github_cert.pem");
        if std::env::var(ROOTS).is_ok_and(|roots| roots == CERT) {
            return the_clients_reach_a_server_with_the_test_certificate().await;
        }

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "plus::tests::the_config_builds_github_clients_that_trust_the_machines_roots",
            ])
            .env(ROOTS, CERT)
            .env_remove("SSL_CERT_DIR")
            .stderr(std::process::Stdio::inherit())
            .output()
            .unwrap();

        let log = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{log}");
        assert!(log.contains("1 passed"), "{log}");
    }

    #[cfg(target_os = "linux")]
    async fn the_clients_reach_a_server_with_the_test_certificate() {
        let not_found = || (404, "{}".to_owned());
        let exchanged = r#"{"access_token": "token", "token_type": "bearer"}"#.to_owned();
        let github = Server::start(vec![
            not_found(),
            not_found(),
            not_found(),
            (200, exchanged),
            not_found(),
        ])
        .await;
        let mut proxy = tokio::task::JoinSet::new();
        let (private_key, _public_key) = app_key();
        let mut config = config(private_key.as_ref());
        config.server_url = Some(with_tls(github.base(), &mut proxy).await.into());
        let GitHub {
            client,
            app,
            actions,
        } = GitHub::new(&discard(), Some(config)).unwrap();
        let now = DateTime::now();
        let console_url = "https://bencher.example".parse().unwrap();
        let repository = "octo-cat/hello-world".parse().unwrap();
        let token = Issuer::new("key").token(&job_claims(
            actions.issuer(),
            "https://bencher.example",
            now,
        ));

        let verified = actions.verify(now, &console_url, &token).await;
        let Err(GitHubActionsError::KeySet(key_set)) = verified else {
            panic!("{verified:?}");
        };
        assert!(
            matches!(*key_set, GitHubKeySetError::Status(_)),
            "{key_set:?}"
        );
        let reader = bencher_json::UserUuid::default().into();
        let read = actions.read_repository(now, reader, &repository).await;
        assert!(matches!(read, Ok(None)), "{read:?}");
        let installation = app.unwrap().repository_installation(now, &repository).await;
        assert!(matches!(installation, Ok(None)), "{installation:?}");
        let repositories = client
            .unwrap()
            .oauth_repositories("code".parse().unwrap(), console_url)
            .await;
        assert!(
            matches!(
                repositories,
                Err(GitHubClientError::Repositories(GitHubApiError::NotFound))
            ),
            "{repositories:?}"
        );
    }

    /// `server` behind TLS with a self-signed certificate for 127.0.0.1, for this test alone, made
    /// with `openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 36500
    /// -subj /CN=localhost -addext subjectAltName=IP:127.0.0.1
    /// -addext basicConstraints=critical,CA:FALSE -keyout github_key.pem -out github_cert.pem`.
    #[cfg(target_os = "linux")]
    async fn with_tls(server: Url, proxy: &mut tokio::task::JoinSet<()>) -> Url {
        use tokio::net::{TcpListener, TcpStream};
        use tokio_rustls::{
            TlsAcceptor,
            rustls::{
                ServerConfig,
                pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
            },
        };

        let cert = CertificateDer::from_pem_slice(include_bytes!("test/github_cert.pem")).unwrap();
        let key = PrivateKeyDer::from_pem_slice(include_bytes!("test/github_key.pem")).unwrap();
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut url = server.clone();
        url.set_scheme("https").unwrap();
        url.set_port(Some(listener.local_addr().unwrap().port()))
            .unwrap();
        let address = server.socket_addrs(|| None).unwrap();
        proxy.spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                if let Ok(mut client) = acceptor.accept(client).await {
                    let mut server = TcpStream::connect(&*address).await.unwrap();
                    let _ended = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                }
            }
        });
        url
    }
}
