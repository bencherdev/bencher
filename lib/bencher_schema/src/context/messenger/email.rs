use std::{fmt, sync::Arc, time::Duration};

use bencher_json::Secret;
use bencher_json::system::config::JsonSmtp;
use mail_send::{
    SmtpClientBuilder,
    mail_builder::{
        MessageBuilder,
        headers::{text::Text, url::URL},
    },
};
use slog::Logger;
use tokio::sync::Mutex;

use super::body::{FmtBody as _, one_line};
use super::{Message, message::LIST_UNSUBSCRIBE_POST};

pub const DEFAULT_SMTP_PORT: u16 = 587;
/// How long a send waits on the SMTP server, its connection included, before it gives up.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a send waits for another to finish with the shared connection before it gives up,
/// before its own [`SEND_TIMEOUT`] starts.
const CONNECTION_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct Email {
    client: Arc<Mutex<Client>>,
    from_name: Option<String>,
    #[expect(clippy::struct_field_names, reason = "from_email is more descriptive")]
    from_email: String,
}

impl From<JsonSmtp> for Email {
    fn from(smtp: JsonSmtp) -> Self {
        let JsonSmtp {
            hostname,
            port,
            insecure_host,
            starttls,
            username,
            secret,
            from_name,
            from_email,
        } = smtp;
        let client_builder = ClientBuilder {
            hostname: hostname.into(),
            port: port.unwrap_or(DEFAULT_SMTP_PORT),
            insecure_host: insecure_host.unwrap_or_default(),
            starttls: starttls.unwrap_or(true),
            username: username.into(),
            secret,
        };
        Self {
            client: Arc::new(Mutex::new(client_builder.into())),
            from_name: Some(from_name.into()),
            from_email: from_email.into(),
        }
    }
}

impl Email {
    pub fn send(&self, log: &Logger, message: Message) {
        let from_email = self.from_email.clone();
        let to_email = message.to_email.clone();
        let message_builder = self.message_builder(log, message);

        slog::info!(log, "Spawning email task: from {from_email} to {to_email}");
        let send_log = log.clone();
        let send_client = self.client.clone();
        tokio::spawn(async move {
            let mut client = send_client.lock().await;
            match client.send(&send_log, message_builder).await {
                Ok(()) => {
                    slog::info!(send_log, "Email sent: from {from_email} to {to_email}");
                    #[cfg(feature = "otel")]
                    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::EmailSend);
                },
                Err(err) => {
                    slog::error!(
                        send_log,
                        "Failed to send email from {from_email} to {to_email}: {err}"
                    );
                    #[cfg(feature = "otel")]
                    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::EmailSendFailed);
                    #[cfg(feature = "sentry")]
                    sentry::capture_error(&err);
                },
            }
        });
    }

    /// Send the message and wait until it is sent: for the shared connection for at most
    /// [`CONNECTION_WAIT`], then for the send itself for at most [`SEND_TIMEOUT`].
    /// Its one log line comes before the send and names only its addresses, so nothing logged
    /// depends on how the send went; the caller answers for a failure.
    pub async fn send_and_wait(
        &self,
        log: &Logger,
        message: Message,
    ) -> Result<(), mail_send::Error> {
        self.attempt(log, message).await.map_err(|e| e.error)
    }

    /// Send the message as [`Self::send_and_wait`] does, and say of a failure whether the send had
    /// begun.
    pub async fn attempt(&self, log: &Logger, message: Message) -> Result<(), SendError> {
        slog::info!(
            log,
            "Sending email: from {from_email} to {to_email}",
            from_email = &self.from_email,
            to_email = &message.to_email
        );
        let message_builder = self.message_builder(log, message);
        let mut began = false;
        let sent = match tokio::time::timeout(CONNECTION_WAIT, self.client.lock()).await {
            Ok(mut client) => tokio::time::timeout(SEND_TIMEOUT, async {
                let connection = client.connect(log).await?;
                began = true;
                client.send_on(connection, message_builder).await
            })
            .await
            .unwrap_or_else(|_elapsed| Err(mail_send::Error::Timeout)),
            Err(_elapsed) => Err(mail_send::Error::Timeout),
        };
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(if sent.is_ok() {
            bencher_otel::ApiCounter::EmailSend
        } else {
            bencher_otel::ApiCounter::EmailSendFailed
        });
        sent.map_err(|error| SendError { error, began })
    }

    /// The builder writes ASCII text as it is, line breaks included, so each text in a header goes
    /// through [`header_text`]. It writes the addresses and the link as they are too, but neither
    /// an email address nor a URL can hold a carriage return or a line feed.
    fn message_builder(&self, log: &Logger, message: Message) -> MessageBuilder<'static> {
        let mut message_builder = MessageBuilder::new();

        message_builder = if let Some(name) = &self.from_name {
            message_builder.from((header_text(name), self.from_email.clone()))
        } else {
            message_builder.from(self.from_email.clone())
        };

        message_builder = if let Some(name) = &message.to_name {
            message_builder.to((header_text(name), message.to_email))
        } else {
            message_builder.to(message.to_email)
        };

        if let Some(subject) = &message.subject {
            message_builder = message_builder.subject(header_text(subject));
        }

        if let Some(url) = message.list_unsubscribe {
            message_builder = message_builder
                .header("List-Unsubscribe", URL::new(String::from(url)))
                .header("List-Unsubscribe-Post", Text::new(LIST_UNSUBSCRIBE_POST));
        }

        if let Some(body) = message.body {
            message_builder = message_builder
                .text_body(body.text())
                .html_body(body.html(log));
        }

        message_builder
    }
}

/// The text as a header holds it: 1 line, with every `=?` split, since a mail client decodes the
/// encoded word that it starts, line breaks included.
fn header_text(text: &str) -> String {
    one_line(text).replace("=?", "= ?")
}

/// Why a send failed.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct SendError {
    #[source]
    pub error: mail_send::Error,
    /// Whether a connection was open and the send had begun on it, so the server may have taken the
    /// message.
    pub began: bool,
}

#[derive(Debug, Clone)]
struct ClientBuilder {
    hostname: String,
    port: u16,
    insecure_host: bool,
    starttls: bool,
    username: String,
    secret: Secret,
}

impl ClientBuilder {
    fn build(&self) -> Result<SmtpClientBuilder<String>, mail_send::Error> {
        let mut builder = SmtpClientBuilder::new(self.hostname.clone(), self.port)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;

        if self.insecure_host {
            builder = builder.allow_invalid_certs();
        }

        Ok(builder
            .implicit_tls(!self.starttls)
            .timeout(SEND_TIMEOUT)
            .credentials((self.username.clone(), String::from(self.secret.clone()))))
    }
}

type Connection = mail_send::SmtpClient<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>;

struct Client {
    builder: ClientBuilder,
    handle: Option<Connection>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("client_builder", &self.builder)
            .field(
                "handle",
                &if self.handle.is_some() {
                    "Connected"
                } else {
                    "Disconnected"
                },
            )
            .finish()
    }
}

impl From<ClientBuilder> for Client {
    fn from(builder: ClientBuilder) -> Self {
        Self {
            builder,
            handle: None,
        }
    }
}

impl Client {
    async fn send(
        &mut self,
        log: &Logger,
        message_builder: MessageBuilder<'_>,
    ) -> Result<(), mail_send::Error> {
        let connection = self.connect(log).await?;
        self.send_on(connection, message_builder).await
    }

    /// The connection that the last send kept, or a new one.
    async fn connect(&mut self, log: &Logger) -> Result<Connection, mail_send::Error> {
        if let Some(mut connection) = self.handle.take() {
            if connection.noop().await.is_ok() {
                return Ok(connection);
            }
            slog::debug!(log, "Refreshing client");
        } else {
            slog::debug!(log, "Creating new client");
        }
        self.builder.build()?.connect().await
    }

    /// The connection is kept only once a send on it succeeds. A send that fails or is cancelled
    /// can leave a transaction open or a reply unread, which would break every send after it, so
    /// the next send connects again.
    async fn send_on(
        &mut self,
        mut connection: Connection,
        message_builder: MessageBuilder<'_>,
    ) -> Result<(), mail_send::Error> {
        connection.send(message_builder).await?;
        self.handle = Some(connection);
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{sync::Arc, time::Duration};

    use bencher_billing::SeriesTier;
    use bencher_json::{
        DateTime, Email as Address, MetricName, ParameterSet, PlanLevel, ResourceName, Scale,
        organization::plan::TiersMode,
        project::{boundary::BoundaryLimit, head::VersionNumber},
        runner::{
            HealthFindingKind, HealthState, JsonHealthFinding, JsonRunnerHealth, MdSyncAction,
            PauseReason,
        },
        system::config::JsonSmtp,
    };
    use chrono::NaiveDate;
    use futures_concurrency::future::{Join as _, Race as _};
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use tokio::{
        io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader},
        net::{TcpListener, TcpStream},
        sync::mpsc,
        time::Instant,
    };
    use tokio_rustls::{
        TlsAcceptor,
        rustls::{
            ServerConfig,
            pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
        },
        server::TlsStream,
    };

    use super::{CONNECTION_WAIT, ClientBuilder, Email, SEND_TIMEOUT};
    use crate::{
        context::{
            AlertDigestBody, Body, Button, ButtonBody, Clipboard, Message, Messenger, NewUserBody,
            RunnerStatusBody, ServerStatsBody, UsageAlertBody,
        },
        model::{
            organization::usage_alert::{BareMetalFacts, SeriesFacts, UsageAlertFacts, UsageFacts},
            runner::RunnerNotice,
            user::digest::{DigestAlert, DigestChange, DigestProject, DigestVersion},
        },
    };

    /// A self-signed certificate for 127.0.0.1, for these tests alone, made with
    /// `openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 36500
    /// -subj /CN=localhost -addext subjectAltName=IP:127.0.0.1 -keyout smtp_key.pem
    /// -out smtp_cert.pem`.
    const SMTP_CERT: &str = include_str!("test/smtp_cert.pem");
    const SMTP_KEY: &str = include_str!("test/smtp_key.pem");

    /// The test server refuses this recipient.
    const REFUSED: &str = "ada@refused.example";
    /// The test server never answers for this recipient.
    const STALLED: &str = "ada@stalled.example";
    /// The test server takes [`SLOW_REPLY`] to take this recipient.
    const SLOW: &str = "ada@slow.example";
    const SLOW_REPLY: Duration = Duration::from_millis(800);
    const DELIVERED: &str = "grace@example.com";
    const CONSOLE: &str = "https://bencher.example/";

    // A refused recipient leaves its connection inside an open transaction, so the next email
    // gets through only on a new connection.
    #[tokio::test]
    async fn refused_recipient_leaves_the_next_email_a_new_connection() {
        let (server, mut seen) = SmtpServer::bind().await;
        let email = server.email();
        let log = discard();
        let sends = async {
            let refused = email.send_and_wait(&log, message(REFUSED)).await;
            assert!(
                matches!(refused, Err(mail_send::Error::UnexpectedReply(_))),
                "{refused:?}"
            );
            email.send_and_wait(&log, message(DELIVERED)).await.unwrap();
        };
        (server.serve(), sends).race().await;
        drop(server);

        assert_eq!(seen.recv().await, Some(Seen::Refused(REFUSED.to_owned())));
        assert_eq!(
            seen.recv().await,
            Some(Seen::Delivered(DELIVERED.to_owned()))
        );
        assert_eq!(seen.recv().await, None);
    }

    // A send cancelled while it waits on a reply, as its timeout cancels it, leaves that reply
    // unread on its connection, so the next email gets through only on a new connection.
    #[tokio::test]
    async fn cancelled_send_leaves_the_next_email_a_new_connection() {
        let (server, mut seen) = SmtpServer::bind().await;
        let email = server.email();
        let log = discard();
        let sends = async {
            let stalled = (
                async { Err::<Option<Seen>, _>(email.send_and_wait(&log, message(STALLED)).await) },
                async { Ok(seen.recv().await) },
            )
                .race()
                .await;
            assert!(matches!(stalled, Ok(Some(Seen::Stalled(_)))), "{stalled:?}");
            email.send_and_wait(&log, message(DELIVERED)).await.unwrap();
        };
        (server.serve(), sends).race().await;
        drop(server);

        assert_eq!(
            seen.recv().await,
            Some(Seen::Delivered(DELIVERED.to_owned()))
        );
        assert_eq!(seen.recv().await, None);
    }

    // A failure says that its send had begun once a connection was open for it, as when a reply
    // never comes or the connection breaks, and not when the server never greets or is gone.
    #[tokio::test]
    async fn a_failure_says_whether_its_send_had_begun() {
        let log = discard();
        for breaks in [false, true] {
            let (server, mut seen) = SmtpServer::bind().await;
            let email = server.email();
            let mut serving = Box::pin(server.serve());
            let mut sending = Box::pin(email.attempt(&log, message(STALLED)));
            let stalled = (
                async {
                    serving.as_mut().await;
                    None
                },
                async {
                    drop(sending.as_mut().await);
                    None
                },
                async { seen.recv().await },
            )
                .race()
                .await;
            assert!(matches!(stalled, Some(Seen::Stalled(_))), "{stalled:?}");
            if breaks {
                drop(serving);
            } else {
                tokio::time::pause();
            }
            let failure = sending.await.unwrap_err();
            assert!(failure.began, "{failure:?}");
            let timed_out = matches!(failure.error, mail_send::Error::Timeout);
            assert_eq!(timed_out, !breaks, "{failure:?}");
            if !breaks {
                tokio::time::resume();
            }
        }

        let (server, _seen) = SmtpServer::bind().await;
        let email = server.email();
        tokio::time::pause();
        let never_greeted = email.attempt(&log, message(DELIVERED)).await.unwrap_err();
        tokio::time::resume();
        drop(server);
        let gone = email.attempt(&log, message(DELIVERED)).await.unwrap_err();
        for failure in [never_greeted, gone] {
            assert!(!failure.began, "{failure:?}");
        }
    }

    // A detached send shares the client, so its refused recipient leaves the next email a new
    // connection too.
    #[tokio::test]
    async fn refused_detached_email_leaves_the_next_email_a_new_connection() {
        let (server, mut seen) = SmtpServer::bind().await;
        let email = server.email();
        let log = discard();
        let sends = async {
            email.send(&log, message(REFUSED));
            assert_eq!(seen.recv().await, Some(Seen::Refused(REFUSED.to_owned())));
            // The detached send holds the client until the refusal reaches it, so this send
            // starts only after it.
            email.send_and_wait(&log, message(DELIVERED)).await.unwrap();
        };
        (server.serve(), sends).race().await;
        drop(server);

        assert_eq!(
            seen.recv().await,
            Some(Seen::Delivered(DELIVERED.to_owned()))
        );
        assert_eq!(seen.recv().await, None);
    }

    // An email's subject and body can carry a link's secret, so a send, whether it waits or not,
    // logs neither, at any level.
    #[tokio::test]
    async fn sends_log_neither_subject_nor_body() {
        const SECRET: &str = "a-link-secret-0123456789";
        let (server, mut seen) = SmtpServer::bind().await;
        let messenger = Messenger::Email(server.email());
        let lines = Lines::default();
        let log = slog::Logger::root(lines.clone(), slog::o!());
        let with_secret = || Message {
            to_name: None,
            to_email: DELIVERED.to_owned(),
            subject: Some(format!("Subject {SECRET}")),
            list_unsubscribe: None,
            body: Some(Body::Button(Box::new(ButtonBody {
                title: SECRET.to_owned(),
                preheader: String::new(),
                greeting: String::new(),
                pre_body: SECRET.to_owned(),
                button: Some(Button {
                    text: "Join".to_owned(),
                    url: format!("https://bencher.example/auth/login#invite={SECRET}"),
                }),
                clipboard: None,
                post_body: String::new(),
                closing: String::new(),
                signature: String::new(),
                settings_url: String::new(),
            }))),
        };
        let sends = async {
            messenger.send(&log, with_secret());
            assert_eq!(
                seen.recv().await,
                Some(Seen::Delivered(DELIVERED.to_owned()))
            );
            messenger.send_and_wait(&log, with_secret()).await.unwrap();
        };
        (server.serve(), sends).race().await;
        drop(server);

        assert_eq!(
            seen.recv().await,
            Some(Seen::Delivered(DELIVERED.to_owned()))
        );
        let logged = lines.logged();
        assert!(
            logged.iter().any(|line| line.contains(DELIVERED)),
            "{logged:?}"
        );
        assert!(
            logged.iter().all(|line| !line.contains(SECRET)),
            "{logged:?}"
        );
    }

    /// Every line logged, its message and its key-value pairs.
    #[derive(Clone, Default)]
    pub struct Lines(Arc<std::sync::Mutex<Vec<String>>>);

    impl Lines {
        pub fn logged(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    impl slog::Drain for Lines {
        type Ok = ();
        type Err = slog::Never;

        fn log(
            &self,
            record: &slog::Record<'_>,
            values: &slog::OwnedKVList,
        ) -> Result<(), slog::Never> {
            use slog::KV as _;

            let mut line = Line(record.msg().to_string());
            let _serialized = record
                .kv()
                .serialize(record, &mut line)
                .and_then(|()| values.serialize(record, &mut line));
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(line.0);
            Ok(())
        }
    }

    struct Line(String);

    impl slog::Serializer for Line {
        fn emit_arguments(
            &mut self,
            key: slog::Key,
            val: &std::fmt::Arguments<'_>,
        ) -> slog::Result {
            use std::fmt::Write as _;

            write!(self.0, " {key}={val}").map_err(slog::Error::Fmt)
        }
    }

    // A server that accepts the connection and never answers holds a send for no longer than the
    // timeout.
    #[tokio::test(start_paused = true)]
    async fn send_and_wait_gives_up_on_a_silent_server() {
        let (port, silent) = silent_server().await;
        let email = Email::from(JsonSmtp {
            hostname: "127.0.0.1".parse().unwrap(),
            port: Some(port),
            insecure_host: None,
            starttls: None,
            username: "bencher".parse().unwrap(),
            secret: "an-smtp-secret".parse().unwrap(),
            from_name: "Bencher".parse().unwrap(),
            from_email: "bencher@example.com".parse().unwrap(),
        });
        let message = Message {
            to_name: None,
            to_email: "ada@example.com".to_owned(),
            subject: Some("Subject".to_owned()),
            list_unsubscribe: None,
            body: None,
        };

        let log = slog::Logger::root(slog::Discard, slog::o!());
        let started = Instant::now();
        let (sent, _accepted) = tokio::join!(email.send_and_wait(&log, message), silent.accept());
        assert!(matches!(sent, Err(mail_send::Error::Timeout)), "{sent:?}");
        assert!(started.elapsed() <= SEND_TIMEOUT, "{:?}", started.elapsed());
    }

    // The connection gives up on a silent server by itself, which bounds the sends nobody waits
    // on.
    #[tokio::test(start_paused = true)]
    async fn connection_gives_up_on_a_silent_server() {
        let (port, silent) = silent_server().await;
        let builder = ClientBuilder {
            hostname: "127.0.0.1".to_owned(),
            port,
            insecure_host: false,
            starttls: true,
            username: "bencher".to_owned(),
            secret: "an-smtp-secret".parse().unwrap(),
        };

        let started = Instant::now();
        let (connected, _accepted) = tokio::join!(
            async { builder.build().unwrap().connect().await.map(drop) },
            silent.accept()
        );
        assert!(
            matches!(connected, Err(mail_send::Error::Timeout)),
            "{connected:?}"
        );
        assert!(started.elapsed() <= SEND_TIMEOUT, "{:?}", started.elapsed());
    }

    // A send waits for the shared connection apart from its own timeout: one that waits behind a
    // slow holder of the connection, then takes longer to send than that wait leaves of the timeout,
    // still sends.
    // Kills a timeout that counts the wait for the connection.
    #[tokio::test(start_paused = true)]
    async fn a_slow_holder_leaves_the_next_send_its_own_timeout() {
        const HELD: Duration = Duration::from_millis(29_500);
        let (server, mut seen) = SmtpServer::bind().await;
        let email = server.email();
        let log = discard();
        let held = Arc::clone(&email.client).lock_owned().await;
        let release = async {
            // The send now waits for the connection.
            tokio::task::yield_now().await;
            tokio::time::advance(HELD).await;
            drop(held);
            // The exchange with the server runs in real time.
            tokio::time::resume();
        };
        let sends = async {
            let (sent, ()) = (email.send_and_wait(&log, message(SLOW)), release)
                .join()
                .await;
            Some(sent)
        };
        let sent = (
            async {
                server.serve().await;
                None
            },
            sends,
        )
            .race()
            .await;
        drop(server);

        assert!(matches!(sent, Some(Ok(()))), "{sent:?}");
        assert_eq!(seen.recv().await, Some(Seen::Delivered(SLOW.to_owned())));
    }

    // A send that never gets the shared connection gives up, in a bounded time of its own.
    #[tokio::test(start_paused = true)]
    async fn the_wait_for_the_connection_is_bounded() {
        let (server, _seen) = SmtpServer::bind().await;
        let email = server.email();
        let _held = Arc::clone(&email.client).lock_owned().await;

        let started = Instant::now();
        let sent = tokio::time::timeout(
            SEND_TIMEOUT * 4,
            email.send_and_wait(&discard(), message(DELIVERED)),
        )
        .await
        .expect("The wait for the connection has no bound");
        assert!(matches!(sent, Err(mail_send::Error::Timeout)), "{sent:?}");
        assert!(
            started.elapsed() <= CONNECTION_WAIT,
            "{:?}",
            started.elapsed()
        );
    }

    /// A listener the test accepts a connection on and never answers.
    async fn silent_server() -> (u16, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        (port, listener)
    }

    /// What the test server did with a recipient.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Seen {
        Refused(String),
        Stalled(String),
        Delivered(String),
    }

    /// An SMTP server over implicit TLS that serves one connection at a time. As a mail relay
    /// does, it keeps a transaction open after it refuses the recipient, so a later MAIL on the
    /// same connection is refused as nested.
    pub struct SmtpServer {
        listener: TcpListener,
        acceptor: TlsAcceptor,
        seen: mpsc::Sender<Seen>,
    }

    impl SmtpServer {
        pub async fn bind() -> (Self, mpsc::Receiver<Seen>) {
            let config = ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    vec![CertificateDer::from_pem_slice(SMTP_CERT.as_bytes()).unwrap()],
                    PrivateKeyDer::from_pem_slice(SMTP_KEY.as_bytes()).unwrap(),
                )
                .unwrap();
            let (seen, receiver) = mpsc::channel(8);
            let server = Self {
                listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
                acceptor: TlsAcceptor::from(Arc::new(config)),
                seen,
            };
            (server, receiver)
        }

        /// A client of this server, which takes its self-signed certificate.
        pub fn email(&self) -> Email {
            Email::from(JsonSmtp {
                hostname: "127.0.0.1".parse().unwrap(),
                port: Some(self.listener.local_addr().unwrap().port()),
                insecure_host: Some(true),
                starttls: Some(false),
                username: "bencher".parse().unwrap(),
                secret: "an-smtp-secret".parse().unwrap(),
                from_name: "Bencher".parse().unwrap(),
                from_email: "bencher@example.com".parse().unwrap(),
            })
        }

        /// Serve one connection after another, until dropped or its listener fails.
        pub async fn serve(&self) {
            while let Ok((tcp, _addr)) = self.listener.accept().await {
                if let Ok(tls) = self.acceptor.accept(tcp).await {
                    self.session(BufReader::new(tls)).await;
                }
            }
        }

        /// Answer one connection until the client drops it.
        async fn session(&self, mut stream: BufReader<TlsStream<TcpStream>>) {
            let mut transaction: Option<Vec<String>> = None;
            let mut reply = Some("220 localhost ESMTP");
            loop {
                if let Some(reply) = reply
                    && !Self::reply(&mut stream, reply).await
                {
                    return;
                }
                let Some(line) = Self::line(&mut stream).await else {
                    return;
                };
                reply = if line.starts_with("EHLO") {
                    Some("250-localhost\r\n250 AUTH PLAIN")
                } else if line.starts_with("AUTH PLAIN") {
                    Some("235 2.7.0 Authentication successful")
                } else if line == "NOOP" {
                    Some("250 2.0.0 Ok")
                } else if line.starts_with("MAIL FROM:") {
                    if transaction.is_some() {
                        Some("503 5.5.1 Error: nested MAIL command")
                    } else {
                        transaction = Some(Vec::new());
                        Some("250 2.1.0 Ok")
                    }
                } else if let Some(to) = line
                    .strip_prefix("RCPT TO:<")
                    .and_then(|to| to.strip_suffix('>'))
                {
                    if to == REFUSED {
                        self.seen.send(Seen::Refused(to.to_owned())).await.unwrap();
                        Some("550 5.1.1 Recipient address rejected")
                    } else if to == STALLED {
                        self.seen.send(Seen::Stalled(to.to_owned())).await.unwrap();
                        None
                    } else if let Some(recipients) = &mut transaction {
                        if to == SLOW {
                            tokio::time::sleep(SLOW_REPLY).await;
                        }
                        recipients.push(to.to_owned());
                        Some("250 2.1.5 Ok")
                    } else {
                        Some("503 5.5.1 Error: need MAIL command")
                    }
                } else if line == "DATA" {
                    let Some(recipients) = transaction.take().filter(|r| !r.is_empty()) else {
                        reply = Some("554 5.5.1 Error: no valid recipients");
                        continue;
                    };
                    if !Self::reply(&mut stream, "354 End data with <CR><LF>.<CR><LF>").await {
                        return;
                    }
                    while Self::line(&mut stream)
                        .await
                        .is_some_and(|line| line != ".")
                    {}
                    for to in recipients {
                        self.seen.send(Seen::Delivered(to)).await.unwrap();
                    }
                    Some("250 2.0.0 Ok: queued")
                } else {
                    Some("502 5.5.2 Error: command not recognized")
                };
            }
        }

        async fn reply(stream: &mut BufReader<TlsStream<TcpStream>>, reply: &str) -> bool {
            let tls = stream.get_mut();
            tls.write_all(format!("{reply}\r\n").as_bytes())
                .await
                .is_ok()
                && tls.flush().await.is_ok()
        }

        /// The next line the client sent, or `None` once it is gone.
        async fn line(stream: &mut BufReader<TlsStream<TcpStream>>) -> Option<String> {
            let mut line = String::new();
            match stream.read_line(&mut line).await {
                Ok(0) | Err(_) => None,
                Ok(_) => Some(line.trim_end().to_owned()),
            }
        }
    }

    // A bulk email's unsubscribe link reaches the mail as both headers RFC 8058 asks for, and an
    // email without one carries neither.
    #[test]
    fn list_unsubscribe_reaches_the_mail_as_both_headers() {
        const URL: &str = "https://bencher.example/api/v0/auth/unsubscribe?token=a.b.c";
        let email = sender("Bencher");
        let written = |list_unsubscribe: Option<&str>| {
            let mut message = message(DELIVERED);
            message.list_unsubscribe = list_unsubscribe.map(|url| url.parse().unwrap());
            email
                .message_builder(&discard(), message)
                .write_to_string()
                .unwrap()
        };

        let bulk = written(Some(URL));
        assert!(
            bulk.contains(&format!("\r\nList-Unsubscribe: <{URL}>\r\n")),
            "{bulk}"
        );
        assert!(
            bulk.contains("\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n"),
            "{bulk}"
        );
        let plain = written(None);
        assert!(!plain.contains("List-Unsubscribe"), "{plain}");
    }

    // A name with line breaks stays inside the headers that show it: it adds none, and it does not
    // end them.
    // Kills a sender, a recipient, or a subject that goes out as it was chosen.
    #[test]
    fn a_name_with_line_breaks_adds_no_header() {
        const NAME: &str = "Acme\r\nX-Name: Grace\r\n\r\nHi";
        assert_eq!(
            wire(&sender(NAME), invitation(NAME)).headers,
            [
                "From: \"Acme X-Name: Grace Hi\" <bencher@example.com>",
                "To: \"Acme X-Name: Grace Hi\" <grace@example.com>",
                "Subject: Invitation to join Acme X-Name: Grace Hi",
            ]
        );
    }

    // A name that holds only control characters is empty, in headers that are still whole.
    // Kills a header whose ends are not trimmed.
    #[test]
    fn a_name_of_control_characters_is_empty() {
        const NAME: &str = "\u{1}\n\u{1}";
        let email = sender(NAME);
        assert_eq!(
            wire(&email, invitation(NAME)).headers,
            [
                "From: \"\" <bencher@example.com>",
                "To: \"\" <grace@example.com>",
                "Subject: Invitation to join",
            ]
        );
        for (_, message) in emails(NAME) {
            wire(&email, message);
        }
    }

    // Every kind of email shows a name of 64 bytes that holds line breaks, of each kind that a mail
    // client may know, or other control characters, as it shows the same name with 1 space in place
    // of each run of them.
    // Kills a header, a line of a text body, or a value in the HTML that shows a name as it was
    // chosen.
    #[test]
    fn every_email_shows_a_name_as_one_line() {
        let email = sender("Bencher");
        for run in [
            "\r\n", "\n", "\r", "\r\n\n", "\0", "\u{1}", "\t", "\u{b}", "\u{c}", "\u{1c}",
            "\u{7f}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            let mut name = format!("Acme{run}X-Name: {run}{run}.Settings: ");
            let rest = "x".repeat(ResourceName::MAX_LEN - name.len());
            name.push_str(&rest);
            let spaced = format!("Acme X-Name:  .Settings: {rest}");
            for ((kind, chosen), (_, spaced)) in emails(&name).into_iter().zip(emails(&spaced)) {
                assert_eq!(
                    wire(&email, chosen),
                    wire(&email, spaced),
                    "{kind}, {run:?}"
                );
            }
            wire(&email, server_stats(&name).1);
        }
    }

    // A name that reads as an encoded word is not one in a header, where a mail client would decode
    // it, line breaks included.
    // Kills a header that leaves an encoded word whole.
    #[test]
    fn a_name_is_no_encoded_word_in_a_header() {
        const NAME: &str = "=?utf-8?Q?Acme=0D=0AX-Name:_Grace?=";
        assert_eq!(
            wire(&sender(NAME), invitation(NAME)).headers,
            [
                "From: \"= ?utf-8?Q?Acme=0D=0AX-Name:_Grace?=\" <bencher@example.com>",
                "To: \"= ?utf-8?Q?Acme=0D=0AX-Name:_Grace?=\" <grace@example.com>",
                "Subject: Invitation to join = ?utf-8?Q?Acme=0D=0AX-Name:_Grace?=",
            ]
        );
    }

    // Whatever a name holds, each email has its own headers and no more, no control character in
    // its text or in its HTML, and as many lines of text as with a plain name.
    #[hegel::test]
    fn property_a_name_adds_no_header_and_no_line(tc: TestCase) {
        let drawn = tc.draw(hegel::one_of!(
            gs::text().max_size(16),
            gs::text()
                .alphabet("\r\n\t\0\u{1}\u{b}\u{c}\u{1c}\u{85}\u{2028}\u{2029} :.=?a")
                .max_size(16)
        ));
        // No name starts or ends in white space.
        let name = drawn.trim();
        tc.assume(!name.is_empty());
        let email = sender("Bencher");
        let every = |name| emails(name).into_iter().chain([server_stats(name)]);
        for ((kind, chosen), (_, plain)) in every(name).zip(every("Acme")) {
            assert_eq!(
                lines(&chosen.to_string()).len(),
                lines(&plain.to_string()).len(),
                "{kind}\n{chosen}"
            );
            wire(&email, chosen);
        }
    }

    // The address of a sender and of a recipient goes into its header as it is, so it can hold
    // neither a carriage return nor a line feed.
    #[test]
    fn an_address_holds_no_line_break() {
        for address in [
            "ada\r\nX-Name: a@b.example",
            "\"ada\r\nX-Name: \"@b.example",
            "\"ada\nX-Name: \"@b.example",
            "\"ada\\\nX-Name: \"@b.example",
            "\"ada\\\rX-Name: \"@b.example",
            "ada@b.example\r\nX-Name: a@b.example",
            "ada@[b\r\nX-Name: a]",
        ] {
            assert!(address.parse::<Address>().is_err(), "{address:?}");
        }
    }

    /// An email as it is on the wire.
    #[derive(Debug, PartialEq, Eq)]
    struct Wire {
        /// The sender, the recipient, and the subject, each with its folds undone.
        headers: Vec<String>,
        text: String,
        html: String,
    }

    /// The email has the headers that every email has and no more, its body starts right after
    /// them, and no part of the body holds a control character but the line breaks of the encoding.
    fn wire(email: &Email, message: Message) -> Wire {
        let mut names = vec!["From", "To", "Subject"];
        if message.list_unsubscribe.is_some() {
            names.extend(["List-Unsubscribe", "List-Unsubscribe-Post"]);
        }
        names.extend(["Message-ID", "Date", "MIME-Version", "Content-Type"]);

        let wire = email
            .message_builder(&discard(), message)
            .write_to_string()
            .unwrap();
        let (head, body) = wire.split_once("\r\n\r\n").unwrap();
        let head = head.replace("\r\n\t", "\t");
        let mut headers = lines(&head);
        assert_eq!(
            headers
                .iter()
                .map(|header| header.split(": ").next().unwrap())
                .collect::<Vec<_>>(),
            names,
            "{wire}"
        );
        let (_, boundary) = headers.last().unwrap().split_once("boundary=").unwrap();
        let delimiter = format!("\r\n--{}", boundary.trim_matches('"'));
        let parts = body.split(&delimiter).collect::<Vec<_>>();
        let ["", text, html, "--\r\n"] = parts.as_slice() else {
            panic!("{wire}");
        };
        for part in [text, html] {
            let line = part.replace("\r\n", "");
            assert!(!line.contains(char::is_control), "{part:?}");
        }
        headers.truncate(3);
        Wire {
            headers: headers.into_iter().map(ToOwned::to_owned).collect(),
            text: (*text).to_owned(),
            html: (*html).to_owned(),
        }
    }

    /// The lines of the text for a reader that takes every character that ends a line in Unicode
    /// or in ASCII to end one.
    fn lines(text: &str) -> Vec<&str> {
        text.split("\r\n")
            .flat_map(|line| {
                line.split([
                    '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}',
                    '\u{2028}', '\u{2029}',
                ])
            })
            .collect()
    }

    /// An email of each kind that shows a name, with `name` in every place where it shows one,
    /// except [`server_stats`], where JSON escapes some control characters itself.
    fn emails(name: &str) -> Vec<(&'static str, Message)> {
        let runner = |notice| {
            let body = RunnerStatusBody {
                admin: name.to_owned(),
                runner: name.to_owned(),
                notice,
            };
            named(name, body.subject(), Body::RunnerStatus(body))
        };
        let finding = JsonHealthFinding {
            device: name.to_owned(),
            kind: HealthFindingKind::Other(name.to_owned()),
            state: HealthState::Other(name.to_owned()),
        };
        let digest = digest(name);
        vec![
            ("invitation", invitation(name)),
            (
                "new user",
                named(
                    name,
                    "New Bencher User".to_owned(),
                    Body::NewUser(NewUserBody {
                        admin: name.to_owned(),
                        console_url: CONSOLE.parse().unwrap(),
                        name: name.to_owned(),
                        email: name.to_owned(),
                        invited: true,
                        method: "GitHub".to_owned(),
                        github: Some(CONSOLE.parse().unwrap()),
                    }),
                ),
            ),
            (
                "runner health",
                runner(RunnerNotice::Health {
                    was: Some(HealthState::Other(name.to_owned())),
                    health: JsonRunnerHealth {
                        state: HealthState::Other(name.to_owned()),
                        findings: vec![finding.clone()],
                        arrays: Vec::new(),
                        nvme: Vec::new(),
                    },
                    new: vec![finding],
                }),
            ),
            (
                "runner paused",
                runner(RunnerNotice::LongPause {
                    since: DateTime::TEST,
                    reasons: vec![PauseReason::Raid {
                        array: name.to_owned(),
                        action: MdSyncAction::Other(name.to_owned()),
                        done: None,
                        total: None,
                        speed: None,
                    }],
                }),
            ),
            (
                "runner ready",
                runner(RunnerNotice::PauseEnded {
                    since: DateTime::TEST,
                }),
            ),
            (
                "alert digest",
                Message {
                    list_unsubscribe: Some(CONSOLE.parse().unwrap()),
                    ..named(name, digest.subject(), Body::AlertDigest(digest))
                },
            ),
            ("series alert", usage_alert(name, false, series())),
            (
                "series alert in the trial",
                usage_alert(name, true, series()),
            ),
            ("bare metal alert", usage_alert(name, false, bare_metal())),
            (
                "bare metal alert in the trial",
                usage_alert(name, true, bare_metal()),
            ),
        ]
    }

    fn server_stats(name: &str) -> (&'static str, Message) {
        let body = ServerStatsBody {
            server_stats: serde_json::to_string_pretty(&json!({ "organizations": [name] }))
                .unwrap(),
        };
        let subject = "Bencher Cloud Server Stats".to_owned();
        (
            "server stats",
            named(name, subject, Body::ServerStats(body)),
        )
    }

    fn invitation(name: &str) -> Message {
        named(
            name,
            format!("Invitation to join {name}"),
            Body::Button(Box::new(ButtonBody {
                title: format!("Invitation to join {name}"),
                preheader: name.to_owned(),
                greeting: format!("Ahoy {name}!"),
                pre_body: format!("Accept the invitation from {name} to join {name}."),
                button: Some(Button {
                    text: format!("Join {name}"),
                    url: CONSOLE.to_owned(),
                }),
                clipboard: Some(Clipboard {
                    text: name.to_owned(),
                    target: name.to_owned(),
                }),
                post_body: name.to_owned(),
                closing: name.to_owned(),
                signature: name.to_owned(),
                settings_url: CONSOLE.to_owned(),
            })),
        )
    }

    /// A digest of 1 alert and 1 changepoint.
    fn digest(name: &str) -> AlertDigestBody {
        const UUID: &str = "00000000-0000-0000-0000-00000000000a";
        let resource = || name.parse::<ResourceName>().unwrap();
        // A branch's name takes only some of the line breaks.
        let branch = name.parse().unwrap_or_else(|_| "main".parse().unwrap());
        let parameters = serde_json::from_value::<ParameterSet>(json!({ name: name })).unwrap();
        let alert = DigestAlert {
            uuid: UUID.parse().unwrap(),
            benchmark: name.parse().unwrap(),
            parameters,
            measure: resource(),
            metric: name.parse().unwrap(),
            units: resource(),
            scale: Scale::for_units(&resource()),
            branch,
            testbed: resource(),
            value: 2.0,
            lower_limit: None,
            upper_limit: Some(1.0),
            side: BoundaryLimit::Upper,
            created: DateTime::TEST,
        };
        let change = DigestChange {
            benchmark: alert.benchmark.clone(),
            parameters: alert.parameters.clone(),
            measure: resource(),
            metric: MetricName::value(),
            units: resource(),
            // The means print in the units of this step.
            scale: serde_json::from_value(json!([{ "factor": 0.5, "units": name }])).unwrap(),
            branch: alert.branch.clone(),
            testbed: resource(),
            mean_before: 0.5,
            mean_after: 0.75,
            supersedes: None,
        };
        let project = DigestProject {
            uuid: UUID.parse().unwrap(),
            slug: "acme".parse().unwrap(),
            name: resource(),
            alerts: vec![alert],
            more: 0,
            outstanding: 0,
            versions: vec![DigestVersion {
                uuid: UUID.parse().unwrap(),
                number: VersionNumber(1),
                hash: None,
                up: 1,
                down: 0,
                measures: vec![resource()],
                changes: vec![change],
                first_measured: None,
            }],
            more_versions: 0,
            changepoints: 1,
        };
        AlertDigestBody::new(
            &CONSOLE.parse().unwrap(),
            &"ada".parse().unwrap(),
            vec![project],
            &"aaaa.bbbb.cccc".parse().unwrap(),
            DateTime::TEST,
        )
    }

    fn usage_alert(name: &str, trial: bool, usage: UsageFacts) -> Message {
        let date = |month, day| NaiveDate::from_ymd_opt(2026, month, day).unwrap();
        let body = UsageAlertBody::new(
            &CONSOLE.parse().unwrap(),
            &name.parse().unwrap(),
            &"acme".parse().unwrap(),
            [date(11, 3), date(12, 3)],
            UsageAlertFacts {
                level: PlanLevel::Pro,
                trial,
                cancel_at_period_end: false,
                usage,
            },
            &"aaaa.bbbb.cccc".parse().unwrap(),
        );
        Message {
            list_unsubscribe: Some(CONSOLE.parse().unwrap()),
            ..named(name, body.subject(), Body::UsageAlert(body))
        }
    }

    /// A count past the last bound, whose email offers an Enterprise plan too.
    fn series() -> UsageFacts {
        UsageFacts::Series(Box::new(SeriesFacts {
            active_series: 512,
            bound: 500,
            price: 20_480,
            price_before: Some(20_000),
            mode: TiersMode::Volume,
            tier: SeriesTier {
                up_to: None,
                unit_amount: Some("40".parse().unwrap()),
                flat_amount: None,
            },
            next: None,
        }))
    }

    fn bare_metal() -> UsageFacts {
        UsageFacts::BareMetal(BareMetalFacts {
            used: 8_000,
            amount: 10_000,
        })
    }

    fn named(name: &str, subject: String, body: Body) -> Message {
        Message {
            to_name: Some(name.to_owned()),
            to_email: DELIVERED.to_owned(),
            subject: Some(subject),
            list_unsubscribe: None,
            body: Some(body),
        }
    }

    fn sender(from_name: &str) -> Email {
        Email::from(JsonSmtp {
            hostname: "127.0.0.1".parse().unwrap(),
            port: None,
            insecure_host: None,
            starttls: None,
            username: "bencher".parse().unwrap(),
            secret: "an-smtp-secret".parse().unwrap(),
            from_name: from_name.parse().unwrap(),
            from_email: "bencher@example.com".parse().unwrap(),
        })
    }

    fn message(to_email: &str) -> Message {
        Message {
            to_name: None,
            to_email: to_email.to_owned(),
            subject: Some("Subject".to_owned()),
            list_unsubscribe: None,
            body: None,
        }
    }

    fn discard() -> slog::Logger {
        slog::Logger::root(slog::Discard, slog::o!())
    }
}
