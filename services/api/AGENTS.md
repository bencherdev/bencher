# API Server AGENTS.md

The goal of this file is to describe the common mistakes and confusion points
an agent might face as they work in this codebase.
If you ever encounter something in the project that surprises you,
please alert the developer working with you and indicate that this is the case by editing the `AGENTS.md` file to help prevent future agents from having the same issue.

## Project Overview

**Bencher API Server** (`services/api`) - REST API backend:
- Rust
- Dropshot
- Diesel
- SQLite
- Litestream

## Building & Running

```bash
cargo run
```

Runs at: http://localhost:6610

## Testing

Running the seed tests:

1. Stop the API server if it's running.
2. Delete the existing database at `services/api/data/bencher.db` if it exists.
3. Run the API server from `services/api` in one terminal, with its output in a file: `cargo run > data/api.log 2>&1`.
4. In another terminal, pass that file as `--api-log`, since a new key needs a browser session signed in within the last 10 minutes and the seed signs in by the code the API writes to its log:
  - Bencher Cloud: `cargo test-api seed --is-bencher-cloud --api-log services/api/data/api.log`
  - Bencher Self-Hosted: `cargo test-api seed --api-log services/api/data/api.log`
  - If running in a separate `jj` workspace (no `.git` directory), add `--no-git`. The anonymous report tests derive the project name from the git repo; without git they fall back to `"Project"` instead of `"bencher"`, and the `--no-git` flag adjusts assertions accordingly.

## Generate Types

Always run after API changes!
Generates OpenAPI spec and TypeScript types for the console.

```bash
cargo gen-types
```

### Generate OpenAPI Spec

```bash
cargo gen-spec
```

Outputs to: [`services/api/openapi.json`](./openapi.json)

### Generate TypeScript Types

```bash
cargo gen-ts
```

Outputs to: [`services/console/src/types/bencher.ts`](../console/src/types/bencher.ts)

## Secrets in Requests

An endpoint whose body holds a secret, a token, a key, or a code takes it as a `SecretBody` of `bencher_endpoint`, not as Dropshot's `TypedBody`: serde quotes what it cannot read, and the refusal goes to the answer and to the log. Anything else that parses a secret, such as a form, reads it as an `Unquoted`. `no_endpoint_that_takes_a_secret_quotes_its_body` in `api_server` sends a body of the wrong type to every endpoint, and lists those that take no secret and those that take no JSON.

## Database

SQLite database at `services/api/data/bencher.db`. Migrations live in `lib/bencher_schema/migrations/`. If a migration is already in the `cloud` branch, it has been applied to production.

Some migrations call SQL functions the API registers on its connection, such as `jwt_hash` and `jwt_refused`, so the `diesel` CLI cannot run them. Any connection that runs the migrations needs `bencher_schema::register_migration_functions` first: `run_migrations` and the test server's `db_conn` call it, and a test that runs them on a connection of its own must too. `jwt_refused` judges legacy tokens by the server's token key, which the API's startup passes through `run_migrations_with_token_key`; with no key, as `run_migrations` runs, the migration that hashes legacy tokens revokes every one still live.

A row ID that code holds from one transaction to a later one, as from a read to the write that follows it, must name its own row or none. Such a table's key is `INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL`, which never gives a deleted row's ID to a later row, and a migration that rebuilds the table keeps the keyword. It also copies the table's row of `sqlite_sequence` to the new table before the rows. A new table has it too, unless no code holds its IDs. `a_table_gives_no_id_again_unless_it_is_listed` in `bencher_schema` lists the tables without it. Code holds the IDs of only 2 of them, and never finds a row by the held ID alone:

- `head_version`, held by a start point. A write of one goes through `StartPoint::version_ids`, which finds the row by its head and its version too, and a read finds it through its head in 1 statement.
- `report_benchmark`, held by a report's delete. `delete_report_benchmarks` finds the rows by their report too.

A migration runs in a transaction, where `PRAGMA foreign_keys = off` does nothing, and a `DROP TABLE` with foreign keys on deletes the rows of every child table that cascades. `run_migrations` turns them off first, and anything else that runs a migration must too.

### Database Access Macros

Three macros control database access patterns:
- `public_conn!()` - Read-only public access (optionally takes a `PublicUser`)
- `auth_conn!()` - Read-only authenticated access
- `write_conn!()` - Single writer access

All have single-use and expanded closure-like forms for multiple uses in the same scope.

If performing multiple database writes in a row, create a Diesel transaction with the `write_conn!()` macro.

## Feature Flags

- `plus` - Bencher Plus (commercial) features
- `sentry` - Sentry error tracking
- `otel` - OpenTelemetry observability

Default builds include all features. Build without: `cargo build --no-default-features`

## OCI Registry (Plus Feature)

The API server includes an OCI Distribution Spec compliant container registry,
registered at `/v2/` paths.

## CI Tokens (Plus Feature)

A GitHub Actions job of a repository with CI access exchanges GitHub's OIDC token for a `bencher_ci_` token, which works for 15 minutes and for one project.
Every endpoint refuses it with `ci_token_not_allowed`, unless its handler takes `PubCiBearerToken` with `ApiActor::from_ci_token`, or calls `ApiActor::new_with_ci`.

`an_operation_refuses_a_ci_token_unless_it_is_listed` in `bencher_api_tests` sends the token to every operation of `openapi.json`, so a new endpoint is refused with no change there, and one that takes the token fails the test until it is in `ALLOWED`.
Before you open an endpoint to the token:

- A job has no permission: `is_allowed_actor_auth` refuses `ApiActor::Ci` for each one. `is_allowed_actor_pub` allows it its own project alone, and the endpoint judges what the job changes there, as `proj_branch_patch` and the artifact uploads do.
- Hold what the job made by `ci_access_id` and never by the token, as a long run gets a new token on its way.
- The number of a pull request that a job sends is a claim. Only the one in the token is GitHub's.

## MCP Server (Plus Feature)

The API server includes a stateless MCP (Model Context Protocol) server
(`plus/api_mcp`), registered at `POST /mcp` (`unpublished`, so it does not
appear in the OpenAPI spec). On Bencher Cloud it is fronted by
`mcp.bencher.dev`, a DNS alias for the API server; routing is purely path-based.

Its tools call the same `pub` `*_inner` functions as the REST endpoints in
`lib/api_projects` and `lib/api_run`, and the tool surface deliberately mirrors
what a project API key (`bencher_run_`) can do.

### MCP Sync

When changing any `ApiActor`-accepting endpoint (its params, semantics, or the
set of operations a `bencher_run_` key can perform), also update:

- The corresponding tool in `plus/api_mcp/src/tools/`
- The Bencher skill docs: `plugins/bencher/skills/bencher/mcp.md`

When changing OAuth sign-in (`plus/api_oauth`, the `plus.oauth` config, or the
scopes and challenges in `plus/api_mcp`), also update `plugins/bencher/skills/bencher/mcp.md`,
all nine `services/console/src/content/docs-agents/*/mcp-server.mdx` pages, and all
nine `services/console/src/chunks/docs-reference/server-config/*/plus-oauth.mdx`
chunks.

MCP tool input types must not be recursive: tool schemas are generated with
`schemars` `inline_subschemas`, which recurses without bound, so a recursive
input type would overflow the stack at schema generation time.
