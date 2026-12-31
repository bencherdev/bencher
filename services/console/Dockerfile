# https://hub.docker.com/_/rust
FROM --platform=$BUILDPLATFORM rust:1.100.1-trixie@sha256:df62ac7989cb1de3fe91497ed50fdb5148534baafcb75bdabef0a5f7b965f7a2 AS wasm-builder

# `wasm-pack` downloads `wasm-opt` and `wasm-bindgen` unchecked, unless they are here already.
WORKDIR /tmp/wasm-pack
ARG WASM_PACK_VERSION
# The `wasm-opt` that `wasm-pack` would download. arm64 Linux has none, so `build_wasm.sh` does without it there.
ARG BINARYEN_VERSION=111
COPY docker/checksums/wasm-pack.sha256 docker/checksums/binaryen.sha256 ./
RUN WASM_PACK="wasm-pack-v${WASM_PACK_VERSION}-$(uname -m)-unknown-linux-musl" \
    && curl -L --fail --retry 10 --silent --show-error -O "https://github.com/rustwasm/wasm-pack/releases/download/v${WASM_PACK_VERSION}/${WASM_PACK}.tar.gz" \
    && sha256sum --check --ignore-missing wasm-pack.sha256 \
    && tar -C /usr/local/bin --strip-components=1 -xzf "${WASM_PACK}.tar.gz" "${WASM_PACK}/wasm-pack"
RUN if [ "$(uname -m)" = "x86_64" ]; then \
        curl -L --fail --retry 10 --silent --show-error -O "https://github.com/WebAssembly/binaryen/releases/download/version_${BINARYEN_VERSION}/binaryen-version_${BINARYEN_VERSION}-x86_64-linux.tar.gz" \
        && sha256sum --check --ignore-missing binaryen.sha256 \
        && tar -C /usr/local --strip-components=1 -xzf "binaryen-version_${BINARYEN_VERSION}-x86_64-linux.tar.gz" "binaryen-version_${BINARYEN_VERSION}/bin/wasm-opt"; \
    fi

WORKDIR /usr/src/bencher/lib
RUN cargo init --lib api_auth
RUN cargo init --lib api_checkout
RUN cargo init --lib api_organizations
RUN cargo init --lib api_projects
RUN cargo init --lib api_run
RUN cargo init --lib api_server
RUN cargo init --lib api_users
RUN cargo init --lib bencher_adapter
RUN cargo init --lib bencher_boundary
RUN cargo init --lib bencher_comment
RUN cargo init --lib bencher_config
RUN cargo init --lib bencher_context
RUN cargo init --lib bencher_endpoint
RUN cargo init --lib bencher_json
RUN cargo init --lib bencher_logger
RUN cargo init --lib bencher_noise
RUN cargo init --lib bencher_parser
RUN cargo init --lib bencher_rank
RUN cargo init --lib bencher_rbac
RUN cargo init --lib bencher_token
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
RUN cargo install wasm-bindgen-cli --locked --version "$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)"

WORKDIR /usr/src/bencher/services
RUN cargo init api
RUN cargo init cli
RUN cargo init runner

WORKDIR /usr/src/bencher/services/console
COPY services/console/build_wasm.sh build_wasm.sh
RUN chmod +x build_wasm.sh
RUN ./build_wasm.sh --mode no-install

# https://hub.docker.com/_/node
FROM node:26.15.0-trixie@sha256:dbb2466ce9312874d6fb2e7424c0b85a11ba3da17d1c322d0760c78c47d031ff AS builder
COPY services/api/openapi.json /usr/src/bencher/services/api/openapi.json
COPY services/api/groups.json /usr/src/bencher/services/api/groups.json
COPY services/cli/cli.json /usr/src/bencher/services/cli/cli.json
COPY lib/bencher_adapter/harnesses.json /usr/src/bencher/lib/bencher_adapter/harnesses.json
COPY lib/bencher_json/errors.json /usr/src/bencher/lib/bencher_json/errors.json
COPY lib/bencher_json/setup_prompt.txt /usr/src/bencher/lib/bencher_json/setup_prompt.txt
COPY services/cli/templates/output /usr/src/bencher/services/cli/templates/output
COPY services/runner/templates/output /usr/src/bencher/services/runner/templates/output
COPY --from=wasm-builder /usr/src/bencher/lib/bencher_valid/pkg /usr/src/bencher/lib/bencher_valid/pkg
COPY packages/ui /usr/src/bencher/packages/ui

WORKDIR /usr/src/bencher/services/console
COPY services/console/package-lock.json package-lock.json
COPY services/console/package.json package.json
COPY services/console/.npmrc .npmrc

RUN npm ci

COPY services/console/diagrams/output diagrams/output
COPY services/console/diagrams/*.mmd diagrams/
COPY plugins/bencher/skills /usr/src/bencher/plugins/bencher/skills
COPY services/console/public public
COPY services/console/src src
COPY services/console/astro.config.mjs astro.config.mjs
COPY services/console/adapter.js adapter.js
COPY services/console/markdown.js markdown.js
COPY services/console/site.js site.js
COPY services/console/tsconfig.json tsconfig.json
COPY services/console/.env.runtime .env.runtime

RUN npm run node

# https://hub.docker.com/_/node
FROM node:26.15.0-trixie@sha256:dbb2466ce9312874d6fb2e7424c0b85a11ba3da17d1c322d0760c78c47d031ff AS packager
COPY --from=builder /usr/src/bencher/services/console/dist /usr/src/bencher/services/console/dist
COPY --from=builder /usr/src/bencher/services/console/package-lock.json /usr/src/bencher/services/console/package-lock.json
COPY --from=builder /usr/src/bencher/services/console/package.json /usr/src/bencher/services/console/package.json
COPY --from=builder /usr/src/bencher/services/console/.npmrc /usr/src/bencher/services/console/.npmrc

WORKDIR /usr/src/bencher/services/console
# https://github.com/withastro/astro/issues/7247#issuecomment-1576200139
# https://github.com/GoogleContainerTools/distroless/blob/main/examples/nodejs/Dockerfile
RUN npm ci --omit=dev

# https://github.com/GoogleContainerTools/distroless/tree/main/nodejs
FROM gcr.io/distroless/nodejs26-debian13@sha256:a307edfda334371b461bf80568737212ebe54ce19db8d52a258b97b89d9350ed
COPY --from=packager /usr/src/bencher/services/console /usr/src/bencher

ENV HOST=0.0.0.0
ENV PORT=3000
ENV BENCHER_API_URL=http://localhost:6610
# By default Node refuses past 16 KB of request line and headers, which a URL the console relays reaches with its cookies.
ENV NODE_OPTIONS="${NODE_OPTIONS:+${NODE_OPTIONS} }--max-http-header-size=32768"
EXPOSE 3000

CMD ["/usr/src/bencher/dist/server/entry.mjs"]