# Bencher MCP Server

Bencher hosts an MCP (Model Context Protocol) server so AI agents can query
benchmark data and submit results without the `bencher` CLI installed.
It is a Bencher Plus feature, served by the API server itself.
Docs: https://bencher.dev/docs/agents/mcp-server/

**The CLI is the recommended route** when it is available, especially for
running benchmarks (`bencher run` handles adapters, iterations, and CI
integration). Use MCP when the CLI is not installed, when you want structured
tool output instead of shell parsing, or from MCP clients other than a shell.

## Connecting

Bencher is in the Claude connectors directory
(https://claude.ai/directory/bencher), which serves claude.ai, Claude Desktop,
Claude Mobile, and Claude Code. Claude users add the Bencher connector and
sign in with their Bencher account. Claude Code uses the connectors added in
claude.ai when it is logged in with a claude.ai subscription. The connector
reaches Bencher Cloud only.

Bencher is in the OpenAI plugins directory
(https://chatgpt.com/plugins/plugin_asdk_app_6ad5be4f4e108191b3447b372bf3244e),
which serves ChatGPT and Codex. ChatGPT and Codex users add the Bencher plugin
and sign in with their Bencher account. In Codex, the plugin also brings this
skill. The plugin reaches Bencher Cloud only.

Use the URL instead with other MCP clients, with Claude Code without a
claude.ai subscription login, with a self-hosted server, and in CI:

| Deployment | URL |
|------------|-----|
| Bencher Cloud | `https://mcp.bencher.dev/mcp` |
| Self-Hosted (Plus) | `https://<api-host>/mcp` (default: `http://localhost:6610/mcp`) |

There are three ways to call it:

- **OAuth sign-in**: clients with MCP OAuth support (Claude Code, and ChatGPT
  and claude.ai with a self-hosted server added by its URL) connect with no
  credential and sign in when asked.
  The client opens Bencher's consent page in the user's browser, where the user
  signs in and approves the app. The agent never handles a key. A self-hosted
  server offers this only once its `plus.oauth` config section is set.
- **API key**: the same `Authorization: Bearer` credentials as the REST API, a
  project API key (`bencher_run_*`) or a user API key (`bencher_user_*`). Set the
  header in the client's own config; see https://bencher.dev/docs/agents/mcp-server/.
- **Anonymous**: public projects and the docs can be read without any credential. Every
  tool that writes, `submit_run` included, needs OAuth sign-in or an API key.

Claude Code without the connector, signing in with OAuth (run `/mcp` in
Claude Code to sign in when a tool asks):
```bash
claude mcp add --transport http bencher https://mcp.bencher.dev/mcp
```

## OAuth

- Scopes: `projects:read` covers the read tools (`list_*`, `view_*`,
  `query_perf`, `search_docs`, `read_docs`), private projects included.
  `projects:write` covers every other tool and includes read. A request naming neither gets
  `projects:read`. `openid`, `email`, and `profile` (OpenID Connect) are
  offered only when the server has `plus.oauth.signing_key`. The user approves
  every connection, for all of the requested scopes or none.
- A token acts as its user: project roles still decide every project, and it
  never carries server admin authority.
- Access tokens (`bencher_oauth_*`) last 1 hour. Refresh tokens rotate on every
  use and lapse after 30 days unused; presenting a rotated refresh token again
  revokes the connection. A connection lasts at most one year, and one
  approved with a user API key ends when that key is revoked or expires.
- OAuth access tokens are for the MCP server (and the OAuth UserInfo
  endpoint): REST endpoints refuse them with `401`.
- Users see and revoke connections under Connected Apps in the console
  (`/console/users/apps`), while logged in (not with an API key).
- Discovery: protected resource metadata at
  `/.well-known/oauth-protected-resource/mcp`, authorization server metadata at
  `/.well-known/oauth-authorization-server`. Clients register with a Client ID
  Metadata Document (no dynamic client registration), use PKCE (`S256`), and
  never authenticate (public clients only).

## Anonymous Access and Rate Limits

- Anonymous requests share a rate limit per IP address, so everyone behind one
  address (a hosted client's egress included) shares it. Signed-in requests
  are charged to the user, or to a project key's project, never to the IP.
- With OAuth configured, an anonymous tool call that needs a signed-in user
  gets a sign-in challenge instead of an error: reading a private project (a
  nonexistent project or ID answers identically, so a mistyped ID within a
  public project also challenges), any tool that writes (`submit_run`
  included), `list_projects` for an organization's projects, and any tool call
  over the per-IP limit.
- With OAuth configured, the server card (SEP-2127) is at `/mcp/server-card`, and
  every tool declares `_meta.securitySchemes`: `noauth`
  when it works anonymously, and `oauth2` with the scope it needs.

## Tool Surface

The tool surface mirrors what a project API key (`bencher_run_*`) can do:
project-scoped reads and writes, with no delete tools. There are no rename
tools. The docs tools are the only ones that reach outside a single project, and
they read the public docs alone. A user key or an OAuth token gets the same tool
set applied across all of the user's projects.

| Tools | Purpose |
|-------|---------|
| `submit_run` | Submit raw benchmark harness output or BMF JSON; the server parses it (adapter defaults to `magic`) at `bmf_version`, else at the project's BMF version, and creates branches, testbeds, and thresholds on the fly |
| `query_perf` | Query metrics over time |
| `list_projects`, `view_project` | Project discovery |
| `list_reports`, `create_report`, `view_report` | Reports |
| `list_branches`, `create_branch`, `view_branch`, `update_branch` | Branches (no rename with a project key) |
| `list_testbeds`, `create_testbed`, `view_testbed`, `update_testbed` | Testbeds (no rename with a project key) |
| `list_benchmarks`, `create_benchmark`, `view_benchmark`, `update_benchmark` | Benchmarks (no rename with a project key) |
| `list_measures`, `create_measure`, `view_measure`, `update_measure` | Measures (no rename with a project key) |
| `list_thresholds`, `create_threshold`, `view_threshold`, `update_threshold` | Thresholds |
| `list_alerts`, `view_alert`, `update_alert` | Alerts (status-only updates with a project key) |
| `list_changepoints`, `view_changepoint`, `update_changepoint` | Changepoints: versions at which a line stepped, found after the fact by a threshold's changepoint model |
| `list_plots`, `create_plot`, `view_plot`, `update_plot` | Saved dashboard plots |
| `list_jobs`, `view_job` | Bare metal runner jobs (Bencher Plus) |
| `search_docs`, `read_docs` | The Bencher docs: search them, or read one page or section as Markdown |

Notes:
- Look a flag, a config field, or a workflow up with `search_docs` before you write it
  from memory. `search_docs` takes a `query` of 2 to 4 keywords and returns the
  best sections with their URLs. A section over 4,000 characters is cut, and
  `read_docs` returns all of it at its URL. `read_docs` takes such a `url`, or a path
  such as `/docs/concepts/thresholds/`; with an anchor, it returns that section alone.
  A page over 48,000 characters is cut, and ends with a list of the sections left
  out: read each by its anchor. Both answer with Markdown alone, take an optional
  `lang`, and need no credential. They answer from the server's own Console, so a
  self-hosted server answers for its own release, and gives a `503` when the API
  server cannot reach the Console. In Docker, it reaches it at `INTERNAL_CONSOLE_URL`,
  which `bencher up` and Docker Compose set.
- Most tools take a `project` argument that accepts a project slug or UUID.
- List tools return `{ "data": [...], "total_count": N }` and accept the same
  pagination arguments as the REST API (`per_page`, `page`).
- `list_reports` returns counts, without results or alerts, unless `expand` is `true`.
  Then it returns the first report whole, and each next one as long as they all fit in
  65,536 metrics. Read a report that comes back without `results` with `view_report`.
- `query_perf` takes comma-separated UUID lists for `branches`, `testbeds`,
  `benchmarks`, and `measures`; use the list tools to find UUIDs first.
  An optional comma-separated `metrics` list names the metric names to draw;
  without it, each branch, testbed, variant, and measure draws every metric
  name it reported in the window.
  An optional `formulas` array draws calculations over the measures, beside them or
  in place of them, such as
  `{"expression": "1e9 / latency", "units": "operations / second (ops/s)"}`.
  A name in an `expression` reads the measure with that slug, or else the benchmark
  parameter with that key, with `_` for any character other than a lowercase letter
  or a digit. `variables` binds a name to anything else:
  `{"t": {"measure": "<uuid>", "metric": "p99"}}` or `{"n": {"parameter": "Input Size"}}`.
  A formula draws a line for each metric name that every measure it reads reported,
  and none for a variant where a parameter it reads is missing or is not a number.
  No threshold checks its lines. To get alerts when a rate such as `1e9 / latency` falls, with
  no change to the results, give the latency metric that the plot draws a percentage threshold
  with an upper boundary of `d / (1 - d)` for a fall of `d`, so `0.25` for 20%, and
  `--threshold-max-sample-size 1`. To get alerts on the rate itself, report it as a measure of its own,
  and give one of its metrics a threshold with a lower boundary, such as
  `--threshold-metric median`: at BMF version 1, a run without that flag creates no threshold.
  If the harness reports only latency, add the rate to the results before `bencher run`
  sends them. The alert is on that measure's line, not on the formula's.
  Keep the formula on the plot, since it also draws the runs from before the rate was reported.
  Once a run has reported the measure, draw it beside the formula: call `update_plot` with
  both in `formulas`, where `{"expression": "throughput"}` is the measure.
  `create_plot` and `update_plot` take the same `formulas`, and a plot that has them
  needs no `measures`. On `update_plot`, `formulas` replaces everything the plot draws,
  and `measures` alone, which is deprecated, replaces only its measures.
  It returns the plot the console draws: `lines` that index into tables of
  branches, testbeds, benchmarks, variants, measures, formulas, and threshold models,
  with values aligned to shared `points`. `points.x` holds each point's report
  start time in milliseconds, and `points.report` indexes into `reports`, which
  carry each report's version number, and its git hash and commit title when
  it has them. A plot holds at most 64 lines, and `total` counts every line
  the query names, or with `more` only those that one request reads. With
  `window.cut`, older points are left out: query an earlier window for them. The
  result also carries the `project` and a `url` that opens the plot in Bencher.
  An optional `points` of `median` draws the median of each version as the line,
  the points changepoint detection reads; `reports` (the default) draws each report.
- `create_measure` and `update_measure` take a `scale`, the units that values print in
  besides the measure's own, such as `[{"factor": 1000, "units": "kilobytes (KB)"}]` for
  a measure in `bytes (B)`. `factor` is how many of the measure's own units make 1 of the
  step's. A new measure gets the default for its units, `[]` is none, and `null` on
  `update_measure` puts the default back. It changes how a value prints, never the value.
- At BMF version 1, `submit_run` accepts `settings.parameters` as one object of strings, numbers, or booleans to add to every benchmark variant. Its keys must be distinct from each variant's keys, with at most 16 keys combined.
- At BMF version 1, the version every new project starts at, `submit_run`'s
  `thresholds.models` is a list of entries, each naming its `measure`, `metric`,
  optional `parameters` filter, and `model`; a map of measure to model is the
  BMF version 0 shape. `create_threshold` takes a `metric` (default `value`) and a
  `parameters` filter: a version 1 harness measure usually has no `value`, so name
  a metric its adapter writes (see [local-runs.md](./local-runs.md#adapters)).
- `list_changepoints` lists active changepoints unless `status` names `dismissed`,
  `silenced`, or `withdrawn`, and filters by `branch`, `testbed`, `benchmark`, and
  `measure`. `view_changepoint` adds the scans that confirmed it, its threshold's
  changepoint model, and the profiles before and after its step, if the runs have
  any (see [bare-metal.md](./bare-metal.md#profiles)). `update_changepoint` takes `status` `dismissed` or `active` only:
  Bencher sets `silenced` (its head was replaced) and `withdrawn` (its step moved or
  vanished) itself, and those cannot be changed.
- Tool errors carry the REST status code and message
  (e.g. `403: Project keys cannot rename testbeds`).

## Typical Investigation Flow

1. `view_project` to confirm the project.
2. `list_alerts` to find active performance alerts, and `list_changepoints` for the
   steps on the base branch that no alert saw.
3. `view_alert` for the boundary that was exceeded, or `view_changepoint` for a
   step's version, means before and after, and p value.
4. `list_branches` / `list_testbeds` / `list_benchmarks` / `list_measures`
   to collect UUIDs.
5. `query_perf` to pull the metric history around the regression.

## Protocol Details

- Streamable HTTP transport, stateless: each POST is an independent JSON-RPC
  message answered with `application/json`. No SSE, no sessions.
- Protocol versions `2025-03-26` and newer are supported.
- A malformed, invalid, or expired credential fails the whole request with
  HTTP `401` (a well-formed JWT that fails validation is a `400`), so an OAuth
  client refreshes its token or signs in again.
- With OAuth configured, a tool that needs sign-in, or a scope the token lacks,
  answers with a sign-in challenge (HTTP `401` or `403`). Some clients receive it
  as a tool result with `isError: true` instead.
- Other authorization and validation failures (`400`/`403`/`404`) come back
  as tool results with `isError: true` carrying the REST status code and
  message.
