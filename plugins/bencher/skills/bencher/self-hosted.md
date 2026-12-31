# Self-Hosted Bencher

Run your own Bencher instance using Docker Compose via the CLI.

## Quick Start

```bash
bencher up --detach
```

This starts the API server (port 6610) and Console (port 3000) in the background.

## First Run

A first run needs no account and no API key. The server creates an unclaimed project for the results:

```bash
bencher run --host http://localhost:6610 "bencher mock"
```

To claim the project, open the `Claim this project` link from the output and create an account on the server.
Without SMTP configured, the server sends no email: the sign-in code is in `docker logs bencher_api`.
Once the project is claimed, each run needs a sign-in, CI access, or an API key.

## Point the CLI at Your Instance

```bash
export BENCHER_HOST=http://localhost:6610
```

Or pass `--host http://localhost:6610` on each command.

All `bencher run` and resource commands respect `BENCHER_HOST`.

## Container Management

### Start

```bash
# Start all services in background
bencher up --detach

# Start only the API
bencher up api --detach

# Pin to a specific version tag (defaults to the CLI's own version)
bencher up --tag vX.Y.Z

# Custom ports, published only: see below
bencher up --api-port 8080 --console-port 8081
```

The 2 port flags alone do not move the servers: the Console still calls the API at port `6610`, and
the API still names port `3000` for the Console and `6610` for its registry. Also pass
`--console-env BENCHER_API_URL=http://localhost:8080`, and a whole `BENCHER_CONFIG` with
`console.url` and `plus.registry.url`. For the complete example, see
https://bencher.dev/docs/reference/bencher-compose/#other-ports

### Logs

`bencher logs` prints the log and then follows it until Ctrl+C, so it does not return.
To print the log and return, use `docker logs`:

```bash
# Console only
docker logs bencher_console

# API only
docker logs bencher_api
```

### Stop

```bash
# Stop all
bencher down

# Stop only the console
bencher down console
```

The database is in the API server container, at `/var/lib/bencher/data`. Unless that directory is mounted,
the next `bencher up` starts with an empty database, after `bencher down` or without it. To keep the data,
pass the same mount on every `bencher up`:

```bash
bencher up --detach --api-volume "$PWD/bencher-data:/var/lib/bencher/data"
```

## Configuration

### Environment Variables

Pass environment variables to containers. The API server is configured by a JSON
config file, not individual settings variables. Write the config file, mount it
into the container with `--api-volume`, and point `BENCHER_CONFIG_PATH` at its
path inside the container with `--api-env`.
See https://bencher.dev/docs/reference/server-config/ for the config JSON schema.

### Volumes

Mount host paths into containers:
```bash
bencher up --api-volume /host/path/bencher-data:/var/lib/bencher/data
```

## Services

| Service | Default Port | Purpose |
|---------|-------------|---------|
| `api` | 6610 | REST API server |
| `console` | 3000 | Web UI |
| `all` | Both | Default: starts everything |

## Initial Setup

To set up a server for a team, after `bencher up`:

1. Open `http://localhost:3000`
2. Create your admin account through the console
3. Create an organization and project
4. Set a repository up with `bencher init --host <url>`. For CI access, `console.url` has to be the
   console's real address, and each server needs one of its own.

## Full Documentation

See https://bencher.dev/docs/start/bencher-self-hosted/ for the complete self-hosted tutorial
including production deployment and upgrades, and
https://bencher.dev/docs/concepts/bencher-self-hosted/ for disaster recovery.
