use bollard::{
    Docker,
    errors::Error as BollardError,
    models::{
        ContainerCreateBody, ContainerInspectResponse, HostConfig, NetworkConnectRequest,
        PortBinding,
    },
    query_parameters::{
        CreateContainerOptions, CreateImageOptions, InspectImageOptions, StartContainerOptions,
    },
};
use futures_util::TryStreamExt as _;

use super::DockerError;
use crate::{
    CliError,
    bencher::sub::{
        SubCmd,
        compose::{
            Container,
            container::{beside_console, names_console},
            down::stop_containers,
            logs::tail_container_logs,
            network::{NETWORK, create_network, remove_network},
        },
    },
    cli_eprintln, cli_println,
    parser::compose::{CliService, CliUp, CliUpPull},
};

#[derive(Debug, Clone)]
pub struct Up {
    service: CliService,
    detach: bool,
    pull: CliUpPull,
    tag: String,
    api_port: u16,
    console_port: u16,
    api_env: Option<Vec<String>>,
    console_env: Option<Vec<String>>,
    api_volume: Option<Vec<String>>,
    console_volume: Option<Vec<String>>,
}

impl From<CliUp> for Up {
    fn from(up: CliUp) -> Self {
        let CliUp {
            service,
            detach,
            pull,
            tag,
            api_port,
            console_port,
            api_env,
            console_env,
            api_volume,
            console_volume,
        } = up;
        Self {
            service,
            detach,
            pull,
            tag,
            api_port,
            console_port,
            api_env,
            console_env,
            api_volume,
            console_volume,
        }
    }
}

impl SubCmd for Up {
    async fn exec(&self) -> Result<(), CliError> {
        let docker = Docker::connect_with_local_defaults().map_err(DockerError::Daemon)?;
        // https://github.com/fussybeaver/bollard/issues/383
        docker.ping().await.map_err(DockerError::Ping)?;

        // Before anything stops, so a network that is not Bencher's leaves the containers running.
        create_network(&docker).await?;
        stop_containers(&docker, self.service).await?;
        self.pull_images(&docker).await?;
        self.start_containers(&docker).await?;

        cli_println!("{}", self.ready());
        cli_println!("");

        if self.detach {
            cli_println!("Run `bencher down` to stop Bencher Self-Hosted.");
        } else {
            cli_println!("Press Ctrl+C to stop Bencher Self-Hosted.");
            cli_println!("");
            tail_container_logs(&docker, self.service).await;
            stop_containers(&docker, self.service).await?;
            remove_network(&docker).await?;
        }

        Ok(())
    }
}

impl Up {
    /// Where the servers are, and the first run to send the API server, which takes it with no
    /// account and no API key.
    fn ready(&self) -> String {
        let mut lines = vec!["🐰 Bencher Self-Hosted is up and running!".to_owned()];
        if let CliService::All | CliService::Console = self.service {
            let host = Container::url(self.console_port);
            lines.push(format!("Console Server: {host}"));
        }
        if let CliService::All | CliService::Api = self.service {
            let host = Container::url(self.api_port);
            lines.extend([
                format!("API Server: {host}"),
                String::new(),
                "Your first run needs no account and no API key:".to_owned(),
                format!("bencher run --host {host} \"bencher mock\""),
            ]);
        }
        lines.join("\n")
    }

    async fn pull_images(&self, docker: &Docker) -> Result<(), DockerError> {
        if let CliService::All | CliService::Console = self.service {
            pull_image(docker, Container::Console, self.pull, &self.tag).await?;
        }
        if let CliService::All | CliService::Api = self.service {
            pull_image(docker, Container::Api, self.pull, &self.tag).await?;
        }
        Ok(())
    }

    async fn start_containers(&self, docker: &Docker) -> Result<(), DockerError> {
        if let CliService::All | CliService::Api = self.service {
            let console = match self.service {
                CliService::All => true,
                CliService::Api | CliService::Console => {
                    !self.names_console() && is_beside(connect(docker, Container::Console).await)
                },
            };
            let config = container_config(
                Container::Api,
                &self.tag,
                self.api_port,
                self.api_env(console),
                self.api_volume.clone(),
            );
            start_container(docker, Container::Api, config).await?;
        }
        if let CliService::Console = self.service {
            connect(docker, Container::Api).await?;
        }
        if let CliService::All | CliService::Console = self.service {
            let config = container_config(
                Container::Console,
                &self.tag,
                self.console_port,
                self.console_env.clone(),
                self.console_volume.clone(),
            );
            start_container(docker, Container::Console, config).await?;
        }
        Ok(())
    }

    fn names_console(&self) -> bool {
        self.api_env.as_deref().is_some_and(names_console)
    }

    /// The API container's environment, by whether a console container is there to answer it.
    fn api_env(&self, console: bool) -> Option<Vec<String>> {
        let env = self.api_env.clone();
        if console {
            Some(beside_console(env))
        } else {
            env
        }
    }
}

async fn pull_image(
    docker: &Docker,
    container: Container,
    pull: CliUpPull,
    tag: &str,
) -> Result<(), DockerError> {
    let image = container.image(tag);
    match pull {
        CliUpPull::Always => {},
        CliUpPull::Missing => {
            if docker
                .inspect_image(&image, None::<InspectImageOptions>)
                .await
                .is_ok()
            {
                return Ok(());
            }
        },
        CliUpPull::Never => return Ok(()),
    }

    cli_println!("Pulling `{image}` image...");
    let options = Some(CreateImageOptions {
        from_image: Some(image.clone()),
        ..Default::default()
    });
    docker
        .create_image(options, None, None)
        .try_collect::<Vec<_>>()
        .await
        .map_err(|err| {
            if let BollardError::DockerStreamError { error } = &err {
                cli_eprintln!("{error}");
                cli_eprintln!("Are you on Windows? Are you running in Linux container mode?");
                cli_eprintln!(r"Try running: & 'C:\Program Files\Docker\Docker\DockerCli.exe' -SwitchLinuxEngine");
            }
            DockerError::CreateImage {
                image,
                err,
            }
        })?;
    Ok(())
}

async fn start_container(
    docker: &Docker,
    container: Container,
    config: ContainerCreateBody,
) -> Result<(), DockerError> {
    cli_println!("Creating `{container}` container...");
    let options = Some(CreateContainerOptions {
        name: Some(container.as_ref().to_owned()),
        ..Default::default()
    });
    docker
        .create_container(options, config)
        .await
        .map_err(|err| DockerError::CreateContainer { container, err })?;

    cli_println!("Starting `{container}` container...");
    docker
        .start_container(container.as_ref(), None::<StartContainerOptions>)
        .await
        .map_err(|err| DockerError::StartContainer { container, err })?;

    cli_println!("");

    Ok(())
}

/// Connect a running container that is off the network, as an older `bencher up`, Docker Compose,
/// or `docker run` leaves it, so the other container reaches it by name. Returns whether the
/// container runs.
async fn connect(docker: &Docker, container: Container) -> Result<bool, DockerError> {
    let Ok(found) = docker.inspect_container(container.as_ref(), None).await else {
        return Ok(false);
    };
    if needs_network(&found) {
        cli_println!("Connecting `{container}` container to `{NETWORK}` network...");
        let config = NetworkConnectRequest {
            container: container.as_ref().to_owned(),
            ..Default::default()
        };
        if let Err(err) = docker.connect_network(NETWORK, config).await
            && !already_connected(&err)
        {
            return Err(DockerError::ConnectNetwork { container, err });
        }
        cli_println!("");
    }
    Ok(is_running(&found))
}

/// Whether a console container runs beside the API container, on the network they share. Only the
/// API server's docs tools need it, so a console that cannot join the network is a warning.
fn is_beside(connected: Result<bool, DockerError>) -> bool {
    connected.unwrap_or_else(|err| {
        cli_eprintln!("Warning: {err}");
        cli_eprintln!(
            "The API server starts without `INTERNAL_CONSOLE_URL`, so its MCP server cannot read the docs."
        );
        false
    })
}

fn is_running(container: &ContainerInspectResponse) -> bool {
    container
        .state
        .as_ref()
        .and_then(|state| state.running)
        .unwrap_or_default()
}

fn needs_network(container: &ContainerInspectResponse) -> bool {
    let on_network = container
        .network_settings
        .as_ref()
        .and_then(|settings| settings.networks.as_ref())
        .is_some_and(|networks| networks.contains_key(NETWORK));
    is_running(container) && !on_network
}

/// Docker's answer to connecting a container already on the network, by another run since the
/// inspect.
fn already_connected(err: &BollardError) -> bool {
    let BollardError::DockerResponseServerError {
        status_code: 403,
        message,
    } = err
    else {
        return false;
    };
    message.contains("already exists")
}

/// The container `bencher up` creates, on the network the two containers share.
fn container_config(
    container: Container,
    tag: &str,
    port: u16,
    env: Option<Vec<String>>,
    volume: Option<Vec<String>>,
) -> ContainerCreateBody {
    let tcp_port = format!("{port}/tcp", port = container.internal_port());
    let host_config = Some(HostConfig {
        port_bindings: Some(literally::hmap! {
            tcp_port.clone() => Some(vec![PortBinding {
                host_ip: Some("0.0.0.0".to_owned()),
                host_port: Some(port.to_string()),
            }]),
        }),
        publish_all_ports: Some(true),
        binds: volume,
        network_mode: Some(NETWORK.to_owned()),
        ..Default::default()
    });
    ContainerCreateBody {
        image: Some(container.image(tag)),
        host_config,
        env: container.env(env),
        exposed_ports: Some(vec![tcp_port]),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use bollard::{
        errors::Error as BollardError,
        models::{ContainerInspectResponse, ContainerState, EndpointSettings, NetworkSettings},
    };

    use clap::Parser as _;

    use super::{
        CliUp, Container, DockerError, Up, already_connected, container_config, is_beside,
        is_running, needs_network,
    };

    const RELAY_TO_API: &str = "INTERNAL_API_URL=http://bencher_api:6610";
    const USER_RELAY: &str = "INTERNAL_API_URL=https://api.example.com";

    fn ready(args: &[&str]) -> String {
        let args = std::iter::once("up").chain(args.iter().copied());
        Up::from(CliUp::try_parse_from(args).unwrap()).ready()
    }

    // Kills a `bencher up` that leaves its user to look for an account before a first run, and one
    // that sends that run to a port the API server is not on.
    #[test]
    fn ready_gives_a_first_run_at_the_api_servers_own_port() {
        assert_eq!(
            ready(&["--console-port", "3001", "--api-port", "6611"]),
            "🐰 Bencher Self-Hosted is up and running!
Console Server: http://localhost:3001
API Server: http://localhost:6611

Your first run needs no account and no API key:
bencher run --host http://localhost:6611 \"bencher mock\""
        );
        assert_eq!(
            ready(&["api"]),
            "🐰 Bencher Self-Hosted is up and running!
API Server: http://localhost:6610

Your first run needs no account and no API key:
bencher run --host http://localhost:6610 \"bencher mock\""
        );
    }

    // Kills a first run offered by a `bencher up` that started no API server to take it.
    #[test]
    fn ready_gives_no_first_run_without_an_api_server() {
        assert_eq!(
            ready(&["console"]),
            "🐰 Bencher Self-Hosted is up and running!
Console Server: http://localhost:3000"
        );
    }

    fn env(container: Container, env: &[&str]) -> Option<Vec<String>> {
        container_config(
            container,
            "latest",
            1234,
            (!env.is_empty()).then(|| env.iter().copied().map(ToOwned::to_owned).collect()),
            None,
        )
        .env
    }

    fn container(running: bool, networks: &[&str]) -> ContainerInspectResponse {
        ContainerInspectResponse {
            state: Some(ContainerState {
                running: Some(running),
                ..Default::default()
            }),
            network_settings: Some(NetworkSettings {
                networks: Some(
                    networks
                        .iter()
                        .map(|network| ((*network).to_owned(), EndpointSettings::default()))
                        .collect(),
                ),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    // Kills a container left on Docker's default bridge, where the console cannot reach the API
    // container by its name.
    #[test]
    fn both_containers_join_the_shared_network() {
        for container in [Container::Api, Container::Console] {
            let network_mode = container_config(container, "latest", 1234, None, None)
                .host_config
                .and_then(|host_config| host_config.network_mode);
            assert_eq!(network_mode.as_deref(), Some("bencher"), "{container}");
        }
    }

    // Kills a console left to relay to its own `localhost`, where no API listens, one that relays
    // to the API container in place of a remote API its user named, one that reads the first of
    // two values where Docker takes the last, and one that overrides the relay its user named.
    #[test]
    fn the_console_relays_to_the_api_container_unless_its_api_is_remote() {
        assert_eq!(
            env(Container::Console, &[]),
            Some(vec![RELAY_TO_API.to_owned()])
        );
        for local in [
            "BENCHER_API_URL=http://localhost:6610",
            "BENCHER_API_URL=http://LOCALHOST:7000",
            "BENCHER_API_URL=http://127.0.0.1:6610",
            "BENCHER_API_URL=http://127.5.6.7:6610",
            "BENCHER_API_URL=http://[::1]:6610",
            "BENCHER_API_URL=http://[::ffff:127.0.0.1]:6610",
            "BENCHER_API_URL=http://0.0.0.0:6610",
            "BENCHER_API_URL=http://[::]:6610",
            "BENCHER_API_URL=http://localhost.:6610",
        ] {
            assert_eq!(
                env(Container::Console, &[local]),
                Some(vec![local.to_owned(), RELAY_TO_API.to_owned()]),
                "{local}"
            );
        }
        for remote in [
            "BENCHER_API_URL=https://api.example.com",
            "BENCHER_API_URL=http://10.0.0.5:6610",
            "BENCHER_API_URL=http://[2001:db8::1]:6610",
            "BENCHER_API_URL=http://localhost.example.com",
        ] {
            assert_eq!(
                env(Container::Console, &[remote]),
                Some(vec![remote.to_owned()]),
                "{remote}"
            );
        }
        let remote = "BENCHER_API_URL=https://api.example.com";
        let local = "BENCHER_API_URL=http://localhost:6610";
        assert_eq!(
            env(Container::Console, &[remote, local]),
            Some(vec![
                remote.to_owned(),
                local.to_owned(),
                RELAY_TO_API.to_owned()
            ])
        );
        assert_eq!(
            env(Container::Console, &[local, remote]),
            Some(vec![local.to_owned(), remote.to_owned()])
        );
        for named in [
            vec![USER_RELAY],
            vec!["BENCHER_API_URL=http://localhost:6610", USER_RELAY],
            vec!["BENCHER_API_URL=https://api.example.com", USER_RELAY],
        ] {
            assert_eq!(
                env(Container::Console, &named),
                Some(named.iter().copied().map(ToOwned::to_owned).collect()),
                "{named:?}"
            );
        }
        assert_eq!(env(Container::Api, &[]), None);
    }

    // Kills a console handed an empty API URL, which Docker passes over the image's default and
    // the console rejects as missing, one handed an empty relay, which the console ignores in
    // place of the API container, one that keeps an earlier value Docker would not take, one that
    // touches an empty value a later one overrides, and one that changes the API's environment.
    #[test]
    fn an_empty_api_url_is_left_out_for_the_default() {
        let remote = "BENCHER_API_URL=https://api.example.com";
        for (user, console) in [
            (vec!["BENCHER_API_URL="], vec![RELAY_TO_API]),
            (vec![remote, "BENCHER_API_URL="], vec![RELAY_TO_API]),
            (
                vec!["BENCHER_API_URL=", remote],
                vec!["BENCHER_API_URL=", remote],
            ),
            (vec!["INTERNAL_API_URL="], vec![RELAY_TO_API]),
            (vec![USER_RELAY, "INTERNAL_API_URL="], vec![RELAY_TO_API]),
            (vec![remote, "INTERNAL_API_URL="], vec![remote]),
        ] {
            assert_eq!(
                env(Container::Console, &user),
                Some(console.iter().copied().map(ToOwned::to_owned).collect()),
                "{user:?}"
            );
        }
        let empty = ["BENCHER_API_URL=", "INTERNAL_API_URL="];
        assert_eq!(
            env(Container::Api, &empty),
            Some(empty.iter().copied().map(ToOwned::to_owned).collect())
        );
    }

    // Kills an API server left to read the docs from its own `localhost`, one that is sent to a
    // console container in place of the address its user named, or to one that does not run, and
    // one handed an empty address, or an earlier one that Docker would not take.
    #[test]
    fn the_api_reaches_the_console_container_unless_its_user_names_another_address() {
        const TO_CONSOLE: &str = "INTERNAL_CONSOLE_URL=http://bencher_console:3000";
        const USER: &str = "INTERNAL_CONSOLE_URL=http://10.0.0.5:3000";
        const EMPTY: &str = "INTERNAL_CONSOLE_URL=";
        const OTHER: &str = "BENCHER_CONFIG_PATH=/etc/bencher/other.json";
        for (user, beside, alone) in [
            (vec![], vec![TO_CONSOLE], None),
            (vec![OTHER], vec![OTHER, TO_CONSOLE], Some(vec![OTHER])),
            (vec![USER], vec![USER], Some(vec![USER])),
            (vec![EMPTY], vec![TO_CONSOLE], Some(vec![EMPTY])),
            (vec![USER, EMPTY], vec![TO_CONSOLE], Some(vec![USER, EMPTY])),
            (
                vec![EMPTY, USER],
                vec![EMPTY, USER],
                Some(vec![EMPTY, USER]),
            ),
        ] {
            let args = std::iter::once("up").chain(user.iter().flat_map(|var| ["--api-env", *var]));
            let up = Up::from(CliUp::try_parse_from(args).unwrap());
            let owned = |env: Vec<&str>| env.into_iter().map(ToOwned::to_owned).collect::<Vec<_>>();
            assert_eq!(up.api_env(true), Some(owned(beside)), "{user:?}");
            assert_eq!(up.api_env(false), alone.map(owned), "{user:?}");
        }
    }

    // Kills a `bencher up api` that leaves the API server down for a console container that cannot
    // join the network, and one that connects a console its user already named an address for.
    #[test]
    fn a_console_that_cannot_join_the_network_does_not_stop_the_api() {
        let refused = DockerError::ConnectNetwork {
            container: Container::Console,
            err: BollardError::DockerResponseServerError {
                status_code: 403,
                message: "container sharing network namespace with another container or host cannot be connected to any other network".to_owned(),
            },
        };
        assert!(!is_beside(Err(refused)));
        assert!(!is_beside(Ok(false)));
        assert!(is_beside(Ok(true)));

        let names_console = |env: &[&str]| {
            let args = std::iter::once("up")
                .chain(["api"])
                .chain(env.iter().flat_map(|var| ["--api-env", *var]));
            Up::from(CliUp::try_parse_from(args).unwrap()).names_console()
        };
        assert!(names_console(&[
            "INTERNAL_CONSOLE_URL=http://10.0.0.5:3000"
        ]));
        for env in [
            vec![],
            vec!["INTERNAL_CONSOLE_URL="],
            vec![
                "INTERNAL_CONSOLE_URL=http://10.0.0.5:3000",
                "INTERNAL_CONSOLE_URL=",
            ],
            vec!["BENCHER_CONFIG_PATH=/etc/bencher/other.json"],
        ] {
            assert!(!names_console(&env), "{env:?}");
        }
    }

    // Kills a `bencher up api` that counts a stopped console container, or none, as one to reach.
    #[test]
    fn only_a_running_container_is_there_to_reach() {
        assert!(is_running(&container(true, &["bencher"])));
        assert!(!is_running(&container(false, &["bencher"])));
        assert!(!is_running(&ContainerInspectResponse::default()));
    }

    // Kills a `bencher up console` that leaves a running API container off the network, one that
    // connects a container already on it, and one that connects a stopped container.
    #[test]
    fn only_a_running_api_container_off_the_network_needs_it() {
        assert!(needs_network(&container(true, &["bridge"])));
        assert!(needs_network(&container(true, &[])));
        assert!(!needs_network(&container(true, &["bridge", "bencher"])));
        assert!(!needs_network(&container(false, &["bridge"])));
        assert!(!needs_network(&ContainerInspectResponse::default()));
    }

    // Kills a `bencher up console` that fails when another run connected the API container since
    // its inspect, and one that hides every other refusal.
    #[test]
    fn a_container_already_on_the_network_counts_as_connected() {
        let refusal = |status_code, message: &str| BollardError::DockerResponseServerError {
            status_code,
            message: message.to_owned(),
        };
        assert!(already_connected(&refusal(
            403,
            "endpoint with name bencher_api already exists in network bencher"
        )));
        assert!(!already_connected(&refusal(
            403,
            "container sharing network namespace with another container cannot be connected"
        )));
        assert!(!already_connected(&refusal(
            404,
            "No such container: bencher_api"
        )));
    }
}
