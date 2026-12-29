# https://hub.docker.com/_/rust
FROM rust:1.100.1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS builder

RUN apt-get update \
    && apt-get install -y \
    # Linker
    clang \
    # JSON parsing
    jq

WORKDIR /tmp/mold
ARG MOLD_VERSION
COPY docker/checksums/mold.sha256 mold.sha256
RUN MOLD_ARCHIVE="mold-${MOLD_VERSION}-$(uname -m)-linux.tar.gz" \
    && curl -L --fail --retry 10 --silent --show-error -O "https://github.com/rui314/mold/releases/download/v${MOLD_VERSION}/${MOLD_ARCHIVE}" \
    && sha256sum --check --ignore-missing mold.sha256 \
    && tar -C /usr/local --strip-components=1 -xzf "${MOLD_ARCHIVE}"
RUN "$(realpath /usr/bin/ld)" != /usr/local/bin/mold && sudo ln -sf /usr/local/bin/mold "$(realpath /usr/bin/ld)"; true

WORKDIR /usr/src/bencher/.cargo
COPY .cargo/config.toml config.toml

WORKDIR /usr/src/bencher/lib
RUN cargo init --lib api_auth
RUN cargo init --lib api_checkout
RUN cargo init --lib api_organizations
RUN cargo init --lib api_projects
RUN cargo init --lib api_run
RUN cargo init --lib api_server
RUN cargo init --lib api_users
RUN cargo init --lib bencher_api_tests
RUN cargo init --lib bencher_boundary
RUN cargo init --lib bencher_client
RUN cargo init --lib bencher_config
RUN cargo init --lib bencher_endpoint
RUN cargo init --lib bencher_logger
RUN cargo init --lib bencher_noise
RUN cargo init --lib bencher_parser
RUN cargo init --lib bencher_rank
RUN cargo init --lib bencher_rbac
RUN cargo init --lib bencher_schema
RUN cargo init --lib bencher_token
COPY lib/bencher_adapter bencher_adapter
COPY lib/bencher_comment bencher_comment
COPY lib/bencher_context bencher_context
COPY lib/bencher_json bencher_json
COPY lib/bencher_valid bencher_valid

WORKDIR /usr/src/bencher/plus
RUN cargo init --lib api_mcp
RUN cargo init --lib api_oauth
RUN cargo init --lib api_oci
RUN cargo init --lib api_runners
RUN cargo init --lib api_specs
RUN cargo init --lib bencher_billing
RUN cargo init --lib bencher_bing_index
RUN cargo init --lib bencher_callback
RUN cargo init --lib bencher_changepoint
RUN cargo init --lib bencher_cimd
RUN cargo init --lib bencher_egress
RUN cargo init --lib bencher_github_client
RUN cargo init --lib bencher_github_post
RUN cargo init --lib bencher_google_client
RUN cargo init --lib bencher_google_index
RUN cargo init --lib bencher_license
RUN cargo init --lib bencher_oci
RUN cargo init --lib bencher_oci_storage
RUN cargo init --lib bencher_output_protocol
RUN cargo init --lib bencher_otel
RUN cargo init --lib bencher_otel_provider
RUN cargo init --lib bencher_rate_limiter
RUN cargo init --lib bencher_turnstile
RUN cargo init --lib bencher_rootfs
RUN cargo init --lib bencher_runner
RUN cargo init --lib bencher_init
RUN cargo init --lib bencher_profiler

WORKDIR /usr/src/bencher/tasks
RUN cargo init --bin bin_version
RUN cargo init --bin gen_docs
RUN cargo init --bin gen_installer
RUN cargo init --bin gen_pkg
RUN cargo init --bin gen_notes
RUN cargo init --bin gen_types
RUN cargo init --bin lint_docker
RUN cargo init --bin merge_tests
RUN cargo init --bin test_api
RUN cargo init --bin test_console
RUN cargo init --bin test_runner
RUN cargo init --bin runner_ops
RUN cargo init --bin update_sandbox

WORKDIR /usr/src/bencher
COPY Cargo.toml Cargo.toml
COPY Cargo.lock Cargo.lock
RUN cargo init xtask

WORKDIR /usr/src/bencher/services
RUN cargo init api
RUN cargo init cli
RUN cargo init runner

# The bencher_client build.rs reads services/api/openapi.json
COPY services/api/openapi.json /usr/src/bencher/services/api/openapi.json

WORKDIR /usr/src/bencher
RUN cargo bench --package bencher_adapter --no-run --message-format=json \
    | jq -r 'select(.executable != null and .target.kind == ["bench"]) | .executable' \
    | xargs -I {} cp {} /usr/local/bin/bench-adapter

FROM debian:bookworm-slim@sha256:b4aa902587c2e61ce789849cb54c332b0400fe27b1ee33af4669e1f7e7c3e22f

COPY --from=builder /usr/local/bin/bench-adapter /usr/local/bin/bench-adapter

ENTRYPOINT ["/usr/local/bin/bench-adapter", "--bench"]
