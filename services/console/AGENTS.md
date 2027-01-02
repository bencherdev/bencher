# Console AGENTS.md

The goal of this file is to describe the common mistakes and confusion points
an agent might face as they work in this codebase.
If you ever encounter something in the project that surprises you,
please alert the developer working with you and indicate that this is the case by editing the `AGENTS.md` file to help prevent future agents from having the same issue.

## Project Overview

**Bencher Console** (`services/console`) - Web UI:

- TypeScript
- Astro
- SolidJS
- Bulma CSS

## Code Style

- Formatted and linted with Biome
- Use SolidJS patterns for reactivity
- Types are generated from Rust via typeshare - do not manually edit `src/types/bencher.ts`
- Use Astro slots and component props for dynamic content. Do not use `set:html` with string interpolation. Astro's native templating keeps content type-safe and eliminates XSS risk.
- When there are significant page-specific styles, extract them to a dedicated partial (e.g., `_pricing.scss`) in `src/styles/` and `@use` it from `styles.scss`.
- Do NOT use emdashes (`—`) in UI copy

## Design System

The visual design language is documented in [`DESIGN.md`](./DESIGN.md): the
docs, the console, and the public plot share
[`@bencherdev/ui`](../../packages/ui/README.md) and its tokens. Read it before
building or restyling a UI surface, and reuse the design system's tokens and
components rather than introducing new colors or spacing values. The landing
and pricing pages keep their `--landing-*` tokens until their own audit.

## Building & Running

```bash
npm run dev
```

Runs at: http://localhost:3000

## Testing

```bash
npm test
```

`npm test` runs `npm run setup && vitest`, and `vitest` (without `run`) can start
in watch mode and never exit, even when output is piped. For non-interactive or
scripted runs (agents, CI-like checks), use a single run instead:

```bash
npx vitest run
```

`vitest.config.ts` defines two projects, and `npx vitest run` runs both:

- `unit` runs every `*.test.ts` and `*.test.tsx` in Node. A file that needs a DOM
  opts into happy-dom with a `// @vitest-environment happy-dom` comment on its first line.
- `browser` runs every `*.chromium.test.tsx` (and `*.chromium.test.ts`) in a real,
  headless Chromium through Vitest browser mode and its Playwright provider. It
  compiles Solid alone: the site's WASM plugin fails when two projects start it
  at once, and components need nothing else but the package `npm run wasm`
  builds, which the formula editor's tests load. Component tests
  for `@bencherdev/ui` and the new console live here. Install the browser once with
  `npx playwright install chromium`.

Run one project with `npx vitest run --project unit` or `--project browser`.
Browser mode opens a 414 by 896 viewport, which is inside the console's narrow
media query, so a test of a desktop layout sets `page.viewport` first.
Playwright hides every scroll bar, so a test file of what a scroll bar moves goes in `SCROLLBAR_TESTS`
in `vitest.config.ts`, which runs it in a browser that shows them.
The `*.browser.test.ts` files are happy-dom tests in the `unit` project, not browser tests.
`vitest.config.ts` sets how long a test and an `expect.poll` may take, long enough for a busy machine,
so give a wait no `timeout` of its own, and use `expect.poll`, not `vi.waitFor`, which stops after 1 second.
A test that counts what a pause in the typing sends drives the clock with `vi.useFakeTimers`:
on a busy machine 2 keys can be further apart than the pause.
Move it with `await vi.advanceTimersByTimeAsync`: `vi.advanceTimersByTime` runs every timer due in 1 step,
so of several searches the page may send only the last, and the count is right by accident.
An `expect.poll` moves a set clock too, by its `interval` after each look that fails, so look once where the exact time counts.
It ends at the first look that is met, so where something must happen only once, or must stay drawn, `await moment()` from `src/next/ui/testing.ts` and look again.
A jump of the clock takes no real time, so let some pass before a check that nothing moved or was drawn.
A table folds, and a name is cut, a frame after it is drawn, so poll for what either decides.
Every frame budget in a browser test goes through `budget` in `src/next/budget.ts`,
which scales it by `BENCHER_SPEED_FACTOR` (1 when unset; the CI job sets it for its slower runners).

### Property tests

Property tests use [Hegel](https://hegel.dev/typescript) (`@hegeldev/hegel`) in the `unit` project.
Each is named `property_<behavior>` and lives in a `*.property.test.ts` file, the name `property.yml` selects them by;
`src/next/generators.ts` holds what several of them draw.

```bash
npx vitest run --project unit .property.test.
```

They read the same variables as the Rust ones: CI runs them with `HEGEL_DERANDOMIZE=true` and `HEGEL_TEST_CASES=100`,
and `property.yml` runs them daily with a fresh seed and 10000 cases.
Set them in the shell or the workflow, since Vitest's `test.env` does not reach the engine in a worker thread.
100 cases seldom reach an exact limit, so give a property an `.example(...)` at each of its limits.
A failure prints a `.reproduceFailure("...")` line that replays it when added to the `hegel.Hegel` builder.
Once it is fixed, replace that line with an `.example(...)` of the failing values: a line that no longer fails fails the test.

Hegel runs native code, and has no build for an Intel Mac.
There every property test fails with `libhegel not found`, and the other tests run.
Leave the property tests out by hand with `npx vitest run -t '^(?!property_)'`, which counts them as skipped, and let CI run them.
Use Node 26.13.0 or later: 26.5.0 to 26.12.0 read some JSON object keys wrongly, which can fail a property at random.

### Built docs

```bash
npm run built
```

Run it after a Cloudflare build (`npm run cloudflare`), and after any change to the docs: `built/*.built.ts` reads every page in `dist/client`
for broken links and anchors, old paths that land nowhere, twins and indexes that lost something, raw Markdown,
and a script or stylesheet of another origin without its hash.
CI runs it on the Cloudflare build, before it uploads it. On a Node build, only `explore.built.ts` fails, since it starts the Worker. `e2e/docs-*.e2e.ts` keeps what needs the server or a browser.

### End to end

```bash
cargo test-console e2e
```

Run from the repository root. It builds the API, the CLI, and the console (Node adapter),
starts both on free ports against a fresh SQLite database in a temporary
directory (in `/dev/shm`, so in memory, on Linux), seeds it
(`tasks/test_console/src/task/e2e/seed.rs`), and runs
Playwright in Chromium over `e2e/*.e2e.ts`. `--skip-console-build` serves the
build in `dist`, and builds it again when it is missing or was not built with the
test Sentry DSN; arguments after `--` go to Playwright. It needs the
console's dependencies (`npm ci`), `wasm-pack`, and Playwright's Chromium
(`npx playwright install chromium`).

Every test fails on an uncaught page error, a `console.error`, or a 4xx or 5xx
response from the console or the API, unless it allows that error by name with
the `allowErrors` fixture (`e2e/fixtures.ts`), as a test of a refusal does. The
fixture records responses: a request that fails before any response, such as
one the network drops or the page aborts, is not recorded.

A page gets no answer from another site: the fixtures refuse each request to one,
but for Turnstile's script, which they answer themselves. A test that needs such a
file routes it on its own page. Only 1 test asks the internet: the one in
`e2e/outside.e2e.ts` that checks the hashes of the real icon files.

```bash
cargo test-console bombadil --time-limit 7m
```

Seeds an API of its own and explores a console against it with
[Bombadil](https://github.com/antithesishq/bombadil), as a reader of nothing, a
reader not signed in, a member, and a server admin, one after another, checking
the properties in `bombadil/spec.ts` on every state it reaches: no page error or
console error; no 4xx or 5xx on the page's own document (not on an API response,
which only the Playwright fixture above checks); axe in both themes on each page
drawn on the design system; no sideways scroll; no dialog, menu, or popover with
a part off the screen that no scroll reaches, or only one sideways; no
`undefined`, `null`, `NaN`, `Infinity`, `Invalid Date`, or `[object Object]` in
the console's text and names, and no `{name}` of a template in the docs', where
those words are prose and code; Back, Forward, and a reload bring a page back.
Its route list comes from the seed
(`tasks/test_console/src/task/e2e/seed.rs`). Each reader first covers its
routes in turn, reloading those that ask for it, and its run ends once it
has. Then the readers share what is left of `--time-limit` to wander: 20 seconds
each and a part of the rest by its routes. So a slow machine wanders less, and
the line `Every route is covered` says how many seconds it had. The run fails
unless each reader scanned every route at 1280 and 390 px, at the route's own
path (or where its presses led) and with the route's marker drawn, an element
only that page or state draws, and compared the page after each reload a route
asks for; it names each route it missed. A press on a link to another app, such
as an editor, leads nowhere, since Chrome's own question about it would take
every later click. When 25 clicks and scrolls in a row reach no page all the
same, the run warns and names the click before them, but passes: its routes are
covered, and the fault is in no page. CI runs it in a job of its
own, Console Bombadil, which CI Success needs and the deploy to dev does not. A
commit where it is red does not deploy to Bencher Cloud. A reader's traces land
in `bombadil/results/<reader>` and
`bombadil/results/<reader>-wander`; open one with
`npx bombadil browser inspect bombadil/results/member`. A browser that dies gets
one more try, and the trace of the try that failed stays beside them, its name
ending in `.failed`. Bombadil needs Chrome or Chromium on the `PATH`, or
`CHROME` naming one. On Linux that browser gets no answer from another site, but
for Turnstile's while Turnstile itself answers, so no other site can hold a run
up or count its visits.

`e2e/frame.e2e.ts` holds the end-to-end suite's one budget in real time. It is a
Playwright project of its own, `frame`, which depends on the rest, so it runs
after them and alone. A filter that names it still runs the rest first;
`cargo test-console e2e -- --project frame --no-deps` runs it without them.

The speed ceilings in `e2e/speed-ceilings.json` fail the suite above them.
They measure the Node adapter build this task serves; the Cloudflare build that
production serves runs a few bytes larger per stylesheet and script.
Set one at the measured value plus a small margin, and only ever lower it.
The one exception is a release: `scripts/tag.sh` adds 50 to each byte ceiling
that is not 0, for the bytes that the new file names of its build move.

## New Console

The console for every project lives under `src/next/`, built on the design
system in [`packages/ui`](../../packages/ui/README.md), not Bulma. Every color
is a token in `packages/ui/src/styles/theme.css`; a test fails when a color
literal appears anywhere in `packages/ui/src`, `src/next`, or the console's
pages under `src/pages/console`, `src/pages/perf`, and `src/pages/auth`. Only
onboarding (`/console/onboard/*`) and help stay classic.
`src/next/Head.astro` belongs in the head of every new console page: it preloads
Inter and sets the theme before the first paint.

Every path under a project is served by
`src/pages/console/projects/[project]/[...path].astro`, which first answers a
classic path with a permanent redirect from `src/next/classic.ts`, built from
the path and query alone. Its inline scripts (`src/next/astro/`) run before any
module loads and read `localStorage` keys that the classic pages also read or
write: `BENCHER_READER`, `BENCHER_THEME`, and `BENCHER_CONSOLE_SHELL`
(`src/next/memory.ts`). `BENCHER_READER` is the reader hint
(`src/next/reader.ts`): the signed in user's UUID, slug, and name, which
authenticates nothing. The session rides in its HttpOnly cookie alone, so no
request from the console carries `Authorization`. A fresh sign-in gives the
session a new cookie. On a path that needs a session, a request on its way with
the old one gets a 401 and goes again, once; a second 401 from `/api` clears
the hint and the cache and goes to sign in with `back`. A path open to the
public answers that request as it answers a reader who is not signed in, so a
private project's data is a 404, which the console does not ask for again until
the reader does. The landing reads `BENCHER_BMF_VERSIONS`, the recency
of the projects the browser has opened, the same way. Change a key or its
shape on both sides at once.

Every page under `/auth` (the door at `/auth/login` and `/auth/signup`, Check
your inbox and a link's page at `/auth/confirm`, consent at `/auth/authorize`,
the Bencher CLI's code page at `/auth/cli`, the provider callbacks, sign out,
and a new email's confirm) is drawn by
`src/next/auth/` in the frame of `src/next/astro/AuthPage.astro`, one entry
module a page. `src/middleware.ts` sends `Referrer-Policy: no-referrer` and
`Cache-Control: no-store` with each, and only the door and Check your inbox
load Turnstile, on a build with `TURNSTILE_SITE_KEY`.
A request that proposes a setup (`bencher init`) is drawn by
`src/next/auth/setup/`, on the consent page and on the CLI's code page. Both
load it, with its stylesheet as text, only for such a request, so any other
consent page is unchanged. It imports nothing that the console's or the consent
page's own chunks hold (`api.ts`, `apiMessage.ts`, `consent.ts`, `Token`,
`Selector`): a shared module would leave those chunks for a file of its own, and
the speed ceilings fail.

The setup page (`src/next/pages/Setup.tsx`) is drawn by `src/next/setup/` at 3
places: a project's `/setup`, the root of a project with no runs, which `Runs`
loads it for, and `/console/setup` for an account with no project or for a
request of `bencher init` that is approved. `setup/steps.ts` turns the API's
answer into the rows, so a state is a test of a function. Its stylesheet is text
that it adopts (`setup.css?inline`), and it reads the API's enums as the words
they are (`Plain` in `setup/query.ts`), so no other page loads any of it. A new
state goes into `setup/states.ts`, which the look tests draw at 3 widths in both
themes. Each project gets a page of its own, since a key that was just made is in
the page's memory alone, and `Runs` leaves the root to a page that shows one. A
server without Bencher Plus sends no `setup_open` with a project, and gets By
hand alone. `useSteps` in `setup/query.ts` reads the steps, for the page
and for the list of runs at the root: every 5 seconds, and every 30 once nothing
has changed for 10 minutes, since all sessions of a person share 1 limit on
requests.

By hand (`setup/Hand.tsx`) loads once a reader opens it. `setup/commands.ts` fills
the docs' own files in, so a change to one of the samples that it imports with
`?raw` can fail its test: each kind of setup has all that a person copies in
`setup/hand/`. After a change that is meant, run
`npx vitest run --project unit src/next/setup/commands -u`, read the difference,
and run what it shows.

While a setup is open, `Runs` has its steps above the list (`setup/Strip.tsx`),
and keeps them until the document loads again, unless they are closed. It learns
of the setup from what the shell has read (`bootstrap` of `ProjectContext`), so
the runs of any other project cost no request more, and it holds the row's room
from then on. `setup/cells.ts` turns the page's rows into the few words that fit,
and a new state goes into `setup/stripStates.ts`. The files that load with `Runs`
are at their speed ceilings, so the setup's views load on their own (`createView`
in `pages/Runs.tsx`), and say so when they do not. What a reader of any project
can see, such as "No runs", stays in `Runs`. The Alerts page's lazy
`alerts/explore.ts` imports no value of `reports/search.ts`, which then shares a
file with the filters that need it.

Connections (`src/next/settings/Connections.tsx`) reads the link, the CI access,
and the setup's steps once for each visit, each on its own, and the browser stores
none of them.
`settings/connections.ts` turns them into the card's rows and buttons, so a state
is a test of a function, and a new one goes into `settings/cardStates.ts`, which
the look tests draw at 3 widths in both themes. The card itself
(`settings/GitHubCard.tsx`) loads once the reads are there, since the page is near
its speed ceilings. It has its own copy of the setup page's words for the same
reason, and a test compares the two.

Every public page outside the console (the landing page, Pricing, Explore,
the docs, the learn posts, and the public plot) draws the public bar,
`src/next/shell/PublicBar.tsx`. The public plot draws it in its own app, with
`src/next/shell/site-bar.css`; a classic page draws it through
`src/next/astro/PublicBar.astro` in `BaseLayout`'s `navbar` slot. The
page below it stays classic, with Bulma, so there the bar brings its own sheet,
`src/next/shell/public-bar.css`: the design system without its page-wide reset,
base, and font, which it applies inside the bar alone, and a rule that hands
the bar's elements back from Bulma's element rules. Its rules and the
console's share `src/next/shell/bar.css`, and the `/auth` frame draws the
same bar emptied, `FrameBar`. The public bar imports nothing the console's
entry holds (the console bar's avatar and Feedback, the queries, the
contexts): a module both reach leaves the console's first load for a file of
its own, and the speed ceilings fail. So its avatar opens the console, and its
Feedback opens `FeedbackDialog`, which reads no console context; the console's
opens `AccountFeedback`, which offers the reader's email.

Explore is the public page on the design system that is not a docs page:
`src/next/astro/PublicPage.astro` frames it, with the public bar and the site's
footer, whose links it shares with the classic footer
(`src/components/site/footer.ts`). Its cards are `src/next/directory/`; the
console's own Explore is `src/next/explore/`. A person edits the list,
`projects.ts`, and a refresh reads the rest from GitHub and Bencher Cloud. The
page is drawn for each request, from what the last refresh wrote to Workers KV
in production, and from the repository's copy, `document.json`, on the dev site,
on Node, and wherever Workers KV gives no document that matches the schema.
`.github/workflows/explore.yml` runs the refresh each day from `main`, so a new
project shows after the next one. It fails after it writes when a project did
not answer, or left the page since it stopped running Bencher or its plot is
empty: take that project off the list or give it another plot.
`npm run explore` refreshes the repository's copy by hand. It needs `GH_TOKEN`,
and `BENCHER_API_KEY` to read the number of runs; without the key, each project
keeps the number it had, no project leaves for its last run, and a new project
gets no card.

Every docs page (each section's pages, the API reference, and the docs home)
is drawn by `src/next/docs/DocsShell.astro`, a written page through
`DocsLayout`, without Bulma: one stylesheet (`src/next/docs/docs.css`), the
public bar, a tab row of the sections, the section's sidebar, the page, and
the page actions with On this page. The shell renders the page's slot once to
fill On this page from its headings, labels each code block's copy control in
the page's language, and inlines `src/next/docs/paint.ts` after the page's
markup, which paints each tab group at the reader's choice, the quickstart's
harness, and a signed in reader's project in the samples before the first
paint. Its script's modules are preloaded by the link the build writes over
its placeholder (`build/preloads.mjs`), since the pages are prerendered. The
Markdown pipeline draws the blocks: Shiki with the design system's tokens
(`src/next/docs/build/code.mjs`), and `docsBlocks` in `markdown.js` for the
code frames, the callouts, the closers, and the tables. A learn post
goes through `LearnLayout` into the same shell, with no tab row and no sidebar.
A self-hosted build serves the docs and sends a learn post's reader to
bencher.dev (`src/next/docs/html.ts`).

To add to the docs, in all 9 languages (`src/next/docs/locales.test.ts` names what is missing):

- A written page: `src/content/docs-<section>/<lang>/`, and a moved one also in `src/next/docs/moves.json`.
- A harness: its page in `src/content/docs-harnesses/<lang>/<group>/` and how its output reads in `src/content/docs-harness-reads/<lang>/<group>/`.
- An API operation: `src/next/docs/reference/operations.json`.
- An error code: how to fix it in `src/i18n/errors/<lang>.json`.
- A string of the CLI, the API, the harnesses, or the errors: its translation in `src/i18n/source/<lang>/`.

Every account page under `src/pages/console/users/[user]/`, Organizations
(`organizations.astro`) and its New organization form (`organizations/add.astro`)
among them, is served by `src/next/astro/AccountPage.astro`, and an
organization's General by `src/pages/console/organizations/[organization]/settings.astro`.
`/console/organizations` and `/console/organizations/add` are shortcuts to the
reader's own, as `/console/users/settings` is, served by `src/next/astro/Shortcut.astro`.
A classic route a page replaced redirects through `classicRedirect`, and
`src/next/classic-routes.ts` lists every one so a test walks their paths.
Every page loads the app through `src/next/astro/Main.astro`, so they share one entry,
which `src/next/build/preloads.mjs` finds by that component: a page with a script
of its own would split the entry in two. All of them import the same stylesheets, so
they share one sheet; a stylesheet only one of them imports is inlined in its
head.

After the client build, `src/next/build/preloads.mjs` writes the client's module
graph over a placeholder in the server bundle, and the page renders a
`modulepreload` link for every module it will load (`src/next/preloads.ts`), so
module loading is one round deep. A dev server has no graph and renders none.
A page component must live at `src/next/pages/<Name>.tsx` to be found. A lazy
import's preload list leaves out what its importer already loaded.

`SHARED_FILES` in `astro.config.mjs` merges small modules the pages load together
into one file per set, and only lazy chunks keep a name in their file name. A
group takes its modules' imports with it, so a runtime import added to one of
its modules moves into that file; the speed ceilings catch the growth.

A module that a page and a lazy part of it both import moves to a file of its
own, and every other page that shared its old file loads one more. So the formula
editor (`src/next/explore/formula/`), which loads once a formula opens, takes
what it uses of Explore's modules from the page (`shared` in
`src/next/explore/formula.ts`), and imports `lineCapWarning` from the file its
other imports sit in. Its stylesheet is text it draws (`formula.css?inline`), so
no page links it.

A stylesheet imported anywhere in a page's module graph, a lazy page's chunk
included, is linked from that page's head and blocks its first paint. One that
both the console and the public plot import leaves each page's sheet for a file (or, when small,
an inline style) of its own, so the console's page imports the design system's
stylesheet and every page's styles, and the public plot imports only
`src/next/public/page.css`, which gathers what it draws.

## MCP App

`src/next/mcp/` is the page that an MCP host draws for the MCP server's `query_perf`.
`npm run mcp` builds it with `vite.mcp.config.ts` into one HTML file,
`plus/api_mcp/ui/perf.html`, which the server embeds. The file is committed and CI
rebuilds it, so a change to the page, the embed, the plot, or anything they import
ships with the file `npm run mcp` rebuilds.

## Sentry

The browser SDK loads from `sentry.client.config.ts` as a dynamic import, so no
page waits on it to paint; on the new console's pages it waits for the load
event and an idle moment. Errors raised before it arrives are queued and sent once it does.

## Formatting

```bash
npx biome format --write .
```

## Linting

```bash
npx biome lint .
```

Import organization is an assist in Biome 2, and `biome.jsonc` turns assists off
because the console does not enforce it. `npx biome ci .` therefore runs exactly
what CI runs.

Biome config lives in `biome.jsonc`, not `biome.json`. Biome refuses a
`biome.json` that contains comments.

Biome 2 only parses the frontmatter of an `.astro` file, so anything imported or
bound for use in the template below it looks unused. The unused-symbol rules are
turned off for `.astro` files to keep that noise out of the report.

## Cloudflare Deploy

The Cloudflare adapter resolves `wrangler.jsonc` **at build time** and writes the
deployable config to `dist/server/wrangler.json`, pointed at by
`.wrangler/deploy/config.json`. So the Wrangler environment is chosen by
`CLOUDFLARE_ENV` during the build, and `--env` on the deploy selects nothing.
Building without `CLOUDFLARE_ENV` and deploying with `--env dev` deploys the
**production** config.

To deploy by hand:

```bash
CLOUDFLARE_ENV=dev npm run cloudflare && npm run deploy-target dev-console && npx wrangler deploy --env dev
```

`npm run deploy-target <worker-name>` asserts that the built
`dist/server/wrangler.json` really is the Worker you mean to deploy, and that
`.wrangler/deploy/config.json` still exists and points at it. The redirect is
checked because it is hidden, so it is the piece most easily lost in transit:
artifact uploads skip hidden files unless told otherwise, and without it
Wrangler falls back to the source `wrangler.jsonc`, whose entry point it does
not find.
The build job and both deploy jobs run it, and so should any manual deploy: it
is the only thing standing between a forgotten `CLOUDFLARE_ENV` and a
production overwrite.

The deploy jobs run `deploy_version.sh` in place of `wrangler deploy`, since the
token of each can change only its own Worker, and no domain. So a changed route
or custom domain does not come with a deploy: a person applies it, with the
command that `wrangler.jsonc` names.

Both deploy jobs also stop before the deploy when the Worker has no
`BENCHER_RELAY_SECRET`, by its name in `npx wrangler secret list`: the API
honors no session that a relay without the secret passes on. A new environment
needs the secret, and its Worker, before its first deploy from CI.

The binding `EXPLORE` in `wrangler.jsonc` has the ID of the Workers KV namespace
`console-explore`, so that no deploy needs the binding of the one before it.
Without the ID, Wrangler takes the namespace from the binding of the deploy
before, and tries to make a new one where that deploy has no such binding.

`<name>Runtime.ts` is a module's version for Node, and `<name>Runtime.cloudflare.ts`
beside it the Worker's, which `src/next/build/runtime.mjs` lists and puts in its
place where another module imports `./<name>Runtime`.

`workerd` disallowing WebAssembly code generation (which Shiki needs) is why
`prerenderEnvironment` is `"node"`.

`adapter.js` rewrites `astro.config.mjs` in place by matching four marker lines
(`// import node ...`, `// import cloudflare ...`, `adapter: undefined,`, and
`enabled: undefined,`). Keep those lines intact, and restore `astro.config.mjs`
after any local build: it is easy to commit the mutated file by accident.

## Console Setup

Runs Typeshare, WASM, and copies files to set up the console.

```bash
npm run setup
```

### Generate Types

```bash
npm run typeshare
```

### Generate WASM

```bash
npm run wasm
```

## Playwright MCP Screenshots

When using the Playwright MCP tools, always write screenshots to the `.playwright-mcp/` directory at the repo root so they stay out of the working tree.

## Diagrams

Architecture and schema diagrams are defined as Mermaid `.mmd` files in `diagrams/` and pre-rendered to SVGs in `diagrams/output/` using `@mermaid-js/mermaid-cli`.

`npm run diagrams` is **not** run automatically by `npm run dev` or `npm run setup` because `mmdc` output is not deterministic and would produce noisy diffs on every dev startup. When modifying `.mmd` files, run `npm run diagrams` manually and commit the updated SVGs.

`mmdc` draws in Puppeteer's own browser. No package's install script runs here (`.npmrc`), so install that browser once with `npx puppeteer browsers install chrome-headless-shell`.

`diagrams/config.json` keeps Mermaid's `dagre` layout. The default of Mermaid 12 is another one, which places every node of a flowchart, state, or ER diagram anew.

`schema.svg` is drawn with Mermaid 11.4.1 (`@mermaid-js/mermaid-cli` 11.12.0): the installed version draws an ER diagram with other classes, whose lines `docs.css` does not color, so they vanish in the dark theme, in a file 4 times the size.

## Documentation

Available locally at [`services/console/src/content/`](./src/content/) or online at https://bencher.dev/docs/.

### Modified Date

When updating a content page (`src/content/`) or any chunk it imports (`src/chunks/`), also update the `modified` field in the content page's frontmatter to the current date.

### i18n

When adding a new documentation update the chunks in all 9 language directories
(`en`, `de`, `es`, `fr`, `ja`, `ko`, `pt`, `ru`, `zh`)

### Docs Search

`/.well-known/search?q=` is a server route (`src/pages/.well-known/search.ts`),
on the Worker on Bencher Cloud and on Node when self-hosted, as the API relay
at `/api` is. It searches one locale's docs and learn posts (`lang`, English
by default), narrowed to a section with `section`, and answers the best
sections as Markdown, each with its URL and score, or as JSON to a client that
accepts it (`{ query, lang, hits }`, each hit with its `url` and `path`). Each
URL is absolute on Bencher Cloud, on the request's own origin, and
root-relative on a self-hosted server, which reads no header to learn its
address. A locale whose index is missing or broken answers 503. The bar's
search field, the `/` key, and the docs home's search box open the same
search (`src/next/docs/search/SearchDialog.tsx`) over the reader's locale.

The build writes the index: after the pages render, `src/next/docs/build/search.mjs`
cuts each docs page's `[data-search-body]` and each learn post's into its
sections as Markdown, builds each locale's index (`src/next/docs/search/terms.mjs`,
which also reads a query's terms), and writes it beside the pages as a static
file (`/_search/<lang>.json`), not into the server bundle, so a server only
parses it. The server reads a locale's when it first searches it, from the
Worker's assets on Bencher Cloud and from disk on Node
(`src/next/docs/search/searchRuntime*.ts`, which the build picks by
adapter), and holds it from then on: each is 5 to 8 MB of heap. The searches
that arrive before it is parsed share one read of the file. On a Worker, only
the request that made a promise can settle it, so a promise that requests share
must outlive its own (`waitUntil`), and a request that waits for one needs a
time limit. A dev server has no index, so its search answers 503; build to
search.

A page about a command names it in `data-search-command`, which each of its
sections keeps: a harness's page gives the program and the subcommand of its own
command, such as `cargo bench`, so a query that holds them ranks its sections in
full.

### Markdown Twins

Each docs page and learn post, in every locale, has a Markdown twin beside it,
as `<page>.md` and `<page>/index.md`, written by the build
(`src/next/docs/build/agents.mjs`) from the built page, so chunks and
components arrive resolved. Each twin has frontmatter (title, description,
canonical URL, locale, and last modified, which a generated page has none of)
and the page's body as Markdown (`src/next/docs/build/markdown.mjs`, which
search's sections share), with no nav or chrome; its links to other pages lead
to their twins, a published post's links to old paths included. A twin is a
static file: Bencher Cloud serves it from the Worker's assets, and Node from
disk, with no code of its own. A page that only sends the reader on gets a twin
that links where it goes. Cloudflare applies a redirect before it looks for a
file, so the build stops on one in `astro.config.mjs` that would hide a twin.

A docs component draws with a `dz-` class, and the build stops on a `dz-` class
the twins have no Markdown form for: give a new component its form in
`build/markdown.mjs`, and list each component a page's MDX imports in
`build/forms.mjs`, which a test checks. The page actions copy, view, or open a
page's twin in a chat (`src/next/docs/PageActions.astro`).

Each twin starts with the block for agents (`build/block.mjs`): search instead
of crawl, the section's `llms.txt`, and what changed since a model's training,
which is `src/next/docs/stale.md`. A release that changes a default changes
that file.

The build indexes the twins (`build/llms.mjs`): each docs section's `llms.txt`
in its sidebar's order, `/learn/llms.txt`, `/llms.txt` over them with what
changed since training and the discovery links, and `/llms-full.txt` with every
English twin. Each entry links the English twin alone, and 1 line at the top
says where the other languages are, so the build stops on a page that is not in
each of them. A page whose sidebar group holds its own headings, as the errors'
does, stands in its index for the pages under it. The sections are search's (`build/search.mjs`), each named by its
built sidebar.

The build also writes the discovery files (`build/discovery.mjs`): each of the
Bencher plugin's skills as an archive (`/.well-known/agent-skills/<name>.tar.gz`),
each of its files (`/.well-known/agent-skills/<name>/<file>`, where the setup
prompt sends an agent to `setup.md`), and their index (`/.well-known/agent-skills/index.json`, and
`/.well-known/skills/index.json`), the changelog's Atom feed
(`/changelog.atom`), and on Bencher Cloud the AI Catalog
(`/.well-known/ai-catalog.json`) with the MCP server card inline (SEP-2127) and
the headers (`_headers`). `/.well-known/api-catalog` (RFC 9727) is a server
route. `robots.txt` has a content signal for each docs, learn, and `llms.txt`
path, and none for the rest of the site, and `_headers` sends the same signals.

Each twin is served, at both of its paths, with a `Link` header that names its
page as canonical, so a search engine ranks the page and not its twin:
`_headers` sends it on Bencher Cloud, and `src/next/docs/canonical.node.ts`,
loaded with the Node adapter's server, on Node.

### Changelog

The changelog lives at [`services/console/src/chunks/docs-reference/changelog/en/changelog.mdx`](./src/chunks/docs-reference/changelog/en/changelog.mdx).
It is imported by the content pages in [`services/console/src/content/docs-reference/{lang}/changelog.mdx`](./src/content/docs-reference/{lang}/changelog.mdx).
There is also a symlink at the repo root (`changelog.md`) that points to this file.

When adding a changelog entry:

1. If no `## Pending` section exists at the top, add one (e.g. `## Pending \`vX.Y.Z\``) above the latest released version.
2. Append your entry to the **bottom** of the `Pending` section so entries stay in chronological order.
3. Do not remove or reorder existing entries.

`scripts/tag.sh` turns the `Pending` heading into the release's, with its date:
``## `vX.Y.Z` (YYYY-MM-DD)``. The Atom feed reads the date, and the heading's
link stays its version alone (`releaseIds` in `markdown.js`).
