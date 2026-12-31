# Bencher Design Guide

The docs, the console, and the public plot share one design system:
[`@bencherdev/ui`](../../packages/ui/README.md) and its Bencher theme. Its
tokens are the only colors, sizes, and spaces a page uses, and its components
are the controls a page draws. The docs add no tokens of their own.

The landing and pricing pages keep the `--landing-*` tokens in
[`styles/_landing.scss`](./src/styles/_landing.scss) until their own audit; the
[appendix](#landing-and-pricing) records them.

> Writing rule for this repo: do **not** use em dashes anywhere, including this
> doc. Use a colon, comma, parentheses, or two sentences.

## Contents

1. [Principles](#principles)
2. [The design system](#the-design-system)
3. [A docs page](#a-docs-page)
4. [Prose](#prose)
5. [Blocks](#blocks)
6. [Page actions and the page end](#page-actions-and-the-page-end)
7. [Search](#search)
8. [Where it lives](#where-it-lives)
9. [Checklist](#checklist)
10. [Landing and pricing](#landing-and-pricing)

---

## Principles

1. **One system.** Colors, type, spacing, and components come from
   `@bencherdev/ui`. A docs page and a console page are the same product.
2. **Tokens only.** Every color is a token in
   [`packages/ui/src/styles/theme.css`](../../packages/ui/src/styles/theme.css),
   with its light value under `[data-theme="light"]`; a test fails when a color
   literal appears in `packages/ui/src` or `src/next`. Code follows the theme
   through the same tokens.
3. **No explanatory subtext in the chrome.** The bar, the tabs, the sidebar,
   the page actions, menus, and empty states carry labels, never sentences.
   Prose belongs to the pages.
4. **Labels in the page's language.** The chrome of a page in another locale
   speaks that locale ([`src/next/docs/labels.ts`](./src/next/docs/labels.ts)).
5. **A first paint that does not move.** What the reader chose before (a tab,
   their project in the samples, their harness) is painted before the first
   frame by an inline script, so nothing shifts when the page's script arrives.

## The design system

- **Theme.** Dark by default; `data-theme` on `<html>` is set before the first
  paint from the reader's choice or the system's, and the bar's theme toggle
  flips it. Components never name a theme.
- **Type.** Inter, shipped with the package; code in `--font-family-code`.
- **Components.** Buttons, menus, dialogs, sheets, chips, tables, and the rest
  are documented in the package's README. A static Astro template uses the
  `ui-*` classes directly; an interactive one renders the Solid component.
- **Icons.** The console's set is `Icon` in the package. The docs draw their
  own glyphs in static markup with the same `.ui-icon` recipe
  ([`Glyph.astro`](./src/next/docs/Glyph.astro)), so no page's script carries them.

## A docs page

A docs page is the public bar, a tab row, and three columns
([`src/next/docs/DocsShell.astro`](./src/next/docs/DocsShell.astro)):

| Part           | What it holds                                                                                                         |
| -------------- | --------------------------------------------------------------------------------------------------------------------- |
| Public bar     | The site links, the docs' search field, GitHub, the theme toggle, and Sign in and Sign up or Feedback and the avatar. |
| Tab row        | One tab for each docs section, in the style of the console's tab row; the current section is marked.                  |
| Sidebar        | The current section's pages, 256px, with groups where a section has them (the API's).                                 |
| Reading column | The page, up to 720px.                                                                                                |
| Third column   | The page actions, then On this page, 224px.                                                                           |

- The sidebar and the third column stay in view as the page scrolls, and each
  scrolls on its own.
- A page with no third column (the API, whose operations take the width) runs
  its reading column to 1080px and puts its actions on the title's line. The
  docs home is a search box, which opens the bar's search, over a map of the
  sections and the learn posts, with no sidebar.
- **Breakpoints.** At 1200px and up, all three columns. From 768px to 1199px,
  the table of contents and the page actions fold into the page row under the
  tabs. Below 768px, the phone: the sidebar folds into the page row too, as the
  current page's name, which opens it in a sheet.
- The page row holds, left to right: the page's name (on a phone), then the
  actions as icons, then On this page as an icon with a chevron, whose sheet is
  titled On this page.

## Prose

- 16px Inter at a 1.7 line height (15.5px on a phone), in
  `--color-text-secondary`; headings, bold, and inline code in
  `--color-text-primary`.
- `h1` is the page's heading, `h2` and `h3` are sections and fill On this
  page, `h4` is the deepest. A heading's own link shows on hover and on focus.
- Links in running text are underlined in `--color-text-accent`.
- Inline code is a chip on `--color-background-tag`; in a heading, it is not.

## Blocks

The Markdown pipeline draws these from the docs' MDX
([`markdown.js`](./markdown.js), [`src/next/docs/build/code.mjs`](./src/next/docs/build/code.mjs)),
and the docs' Astro components draw the rest. Their styles are
[`blocks.css`](./src/next/docs/blocks.css).

- **Code.** A block sits in a frame on `--color-syntax-background`, with its
  title (from a fence's `title="..."`) and a copy control labelled in the
  page's language. Its colors are tokens: flags `--color-text-blue`, strings and
  numbers `--color-text-green`, keys `--color-text-teal`, comments
  `--color-text-faint`, punctuation `--color-text-muted`, and the rest
  `--color-text-primary`. The frame draws the background once; nothing inside
  it draws another, so every token holds its contrast.
- **Tabs.** A code block with a variant for each operating system draws its
  tabs in its own head (`CodeTabs`). The browser remembers the reader's choice
  across pages (`BENCHER_DOCS_TABS`), and the tabs open at the reader's own
  system until they choose.
- **Callouts.** A quote that opens with 🐰 is a callout with the Bencher logo in
  place of the rabbit: a tip, or a warning when it opens with a word in capitals
  and a colon (`IMPORTANT:`, `DEPRECATED:`, or their translations).
- **Closers.** `> 🐰 Congrats! ... 🎉` is Congrats, with the logo. A last
  heading that links on with `➡` is the Keep Going card: a small muted label,
  the next page's title, and a chevron.
- **Disclosures.** `<details>` with a chevron, bordered, open in place.
- **Field tables.** A Markdown table is a design system table that scrolls on
  its own track on a phone; an API operation's fields are a list of name, type,
  and Required, over what each is.
- **Numbered steps.** A page's ordered lists number each step in a circle.
- **Samples.** Every sample is written with the project slug
  `project-abc4567-wxyz123456789`. For a signed in reader, each one names their
  main project, as the console's wordmark link finds it in the browser's
  memory, with no API call. A sample never shows a key. A job of GitHub Actions
  signs in with its own token, and any other one names the `BENCHER_API_KEY`
  secret.

## Page actions and the page end

- **Page actions** ([`PageActions.astro`](./src/next/docs/PageActions.astro)):
  a guide's Copy prompt, a split button whose menu connects the MCP, and whose
  prompt is a sentence in the page's language naming the page and the guide's
  task; Connect the MCP on any other page (Claude Code, Cursor, VS Code, and
  the Claude connector); and the page's locale, a menu of the same page in each
  locale, each by its name and its code.
  They are labelled buttons in the third column, on the title's line where a
  page has no third column, and icons in the page row below a wide screen.
- **The page end** ([`PageEnd.astro`](./src/next/docs/PageEnd.astro)): the last
  modified date, in the page's locale, Edit on GitHub, which opens the page's
  MDX, and Report a problem, which opens the docs feedback form
  (`.github/ISSUE_TEMPLATE/docs-feedback.yml`) with the page filled in. The
  docs home and a section's overview have Report a problem alone. The block for
  agents names the same form ([`feedback.md`](./src/next/docs/feedback.md)).

## Search

The search field in the public bar, the `/` key, and the docs home's search
box open search over the reader's locale: a field, a chip for each section,
and the best sections, grouped by section, each with its page, its heading,
and a line of its text with the query's words marked. It asks the same
endpoint agents do, `/.well-known/search?q=`, for JSON
([`src/next/docs/search/`](./src/next/docs/search/)). A docs page ranks above
a learn post that matches as well, and a word matches its plural and its
common endings. On a phone it fills the screen.

## Where it lives

| What                                       | Where                                                                                                                                        |
| ------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------- |
| Tokens, theme, components                  | [`packages/ui`](../../packages/ui/)                                                                                                          |
| The docs' layout, actions, end, and script | [`src/next/docs/`](./src/next/docs/)                                                                                                         |
| The docs' blocks                           | [`markdown.js`](./markdown.js), [`src/next/docs/build/code.mjs`](./src/next/docs/build/code.mjs), [`blocks.css`](./src/next/docs/blocks.css) |
| The public bar                             | [`src/next/shell/PublicBar.tsx`](./src/next/shell/PublicBar.tsx)                                                                             |
| Explore's directory, and its page's frame  | [`src/next/directory/`](./src/next/directory/), [`src/next/astro/PublicPage.astro`](./src/next/astro/PublicPage.astro)                       |
| The tab row                                | [`src/next/shell/tabs.css`](./src/next/shell/tabs.css)                                                                                       |
| Search                                     | [`src/next/docs/search/`](./src/next/docs/search/), [`src/pages/.well-known/search.ts`](./src/pages/.well-known/search.ts)                   |

## Checklist

Before shipping a docs surface, confirm:

- [ ] Every color is a design system token; no literal, and no `--landing-*` token.
- [ ] It reads right in both themes, and axe passes in both, at 1440px and 390px.
- [ ] The chrome carries labels in the page's language, never sentences.
- [ ] Nothing moves on load: what the reader chose before is painted before the first frame.
- [ ] The speed ceilings in `e2e/speed-ceilings.json` still hold.

---

## Landing and pricing

The landing ([`pages/index.astro`](./src/pages/index.astro)) and pricing
([`pages/pricing.astro`](./src/pages/pricing.astro)) pages keep the design
language they were redesigned in, on Bulma and the `--landing-*` tokens, until
their own audit moves them to `@bencherdev/ui`. Their foundations, tokens, and
patterns follow, for work on those pages alone.

### Foundations

#### Theming and dark mode

- Theme is controlled by the `data-theme` attribute on `<html>` (set in
  [`layouts/BaseLayout.astro`](./src/layouts/BaseLayout.astro)), using Bulma's
  scheme system. Dark styles live under `[data-theme="dark"]`.
- Bulma exposes scheme variables that are always safe to use:
  `--bulma-scheme-main`, `--bulma-scheme-main-bis`, `--bulma-background`,
  `--bulma-border`, `--bulma-text`, `--bulma-text-strong`, `--bulma-primary`,
  `--bulma-primary-invert`.
- The redesign adds its own token layer on top (see [Design tokens](#design-tokens)),
  each with a `[data-theme="dark"]` override, declared in
  [`styles/_landing.scss`](./src/styles/_landing.scss).
- In scoped Astro `<style>` blocks, target dark mode with
  `:global([data-theme="dark"]) .my-class { ... }`.

#### Fonts

- **Body / UI:** Inter (Bulma's default body font).
- **Monospace:** always use this exact stack:

  ```
  ui-monospace, SFMono-Regular, "SF Mono", Menlo, Consolas, monospace
  ```

  Used for stat numbers, step numbers, terminal mocks, and code. (It is currently
  repeated inline in several components; see
  [consolidation](#known-inconsistencies-and-consolidation).)

#### Breakpoints

The redesign uses Bulma's breakpoints plus two custom ones. Keep to this set:

| Name             | Min width | Used for                                 |
| ---------------- | --------- | ---------------------------------------- |
| mobile (default) | 0         | single column                            |
| custom-small     | 600px     | 2-up grids (footer, enterprise bullets)  |
| tablet           | 769px     | 2 to 3 column layouts, larger type       |
| custom-mid       | 900px     | pricing 3-up, FAQ 2-up, stewardship 2-up |
| desktop          | 1024px    | wider section padding, 5 harness columns |
| widescreen       | 1216px    | widest section padding                   |

Note Bulma treats `max-width: 768px` as mobile and `min-width: 769px` as tablet.

---

### Design tokens

Canonical token definitions live in
[`styles/_landing.scss`](./src/styles/_landing.scss). Despite the `landing-`
prefix, these are the app-wide tokens; reuse them everywhere (and see the
[consolidation](#known-inconsistencies-and-consolidation) note about the name).

#### Color

**Brand and semantic** (`:root`, same in both themes):

| Token                  | Value     | Meaning                                |
| ---------------------- | --------- | -------------------------------------- |
| `--brand-orange`       | `#ed6704` | Primary accent / CTA fill              |
| `--brand-orange-hover` | `#d25a00` | Hover state for orange fills           |
| `--brand-alert`        | `#ef4444` | Regression / alert / "bad" (red)       |
| `--brand-success`      | `#22c55e` | Improvement / healthy / "good" (green) |

**Neutrals and surfaces** (light value, then dark value):

| Token                          | Light             | Dark                     | Use                          |
| ------------------------------ | ----------------- | ------------------------ | ---------------------------- |
| `--landing-muted`              | `#666`            | `#a0a0a0`                | Body and secondary text      |
| `--landing-eyebrow`            | `#888`            | `#aaa`                   | Eyebrow / micro-label text   |
| `--landing-card-border`        | `rgba(0,0,0,.08)` | `rgba(255,255,255,.1)`   | Subtle dividers / card edges |
| `--landing-card-border-strong` | `rgba(0,0,0,.25)` | `rgba(255,255,255,.32)`  | Defined card edges           |
| `--landing-card-bg`            | `rgba(0,0,0,.02)` | `rgba(255,255,255,.025)` | Faint card fill              |

**Orange tints** (used directly, not yet tokens): the "popular / recommended /
highlight" surfaces use `rgba(237, 103, 4, 0.04)` in light mode and
`rgba(237, 103, 4, 0.08)` in dark mode, with `--brand-orange` borders.

**Data-viz palette** (from the hero
[`RegressionChart.astro`](./src/components/landing/RegressionChart.astro), good
defaults for Perf): dark canvas `#1e1e1e`, grid lines `#333`, axis labels `#888`,
data line teal `#6bbfcf`, threshold boundary orange `#ff7a1a`, regression point
and alert badge `#e26000`, healthy point teal `#6bbfcf`.

**Terminal palette** (from
[`InDevelopment.astro`](./src/components/landing/InDevelopment.astro)): background
`#1a1d23` (light theme) / `#0d1117` (dark), prompt and links `#6bbfcf`, command
text `#e6edf3`, flags and bench names `#c9a76a`, numbers green `#7bd88f`, labels
and dim text `#9ba4b0`, alerts `--brand-alert`.

#### Typography scale

| Role             | Spec                                                                                                                      | Where                 |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------- | --------------------- |
| Hero title       | Bulma `.title.is-1`                                                                                                       | landing hero `h1`     |
| Section title    | Bulma `.title.is-1` (often `max-width: 900px`)                                                                            | section `h2`          |
| Big block title  | `2rem`, weight 700, line-height 1.2 (to `2.5rem` at >= 769px)                                                             | FAQ, Stewardship `h2` |
| Card title       | Bulma `.title.is-5`                                                                                                       | card / step `h3`      |
| Subtitle / lede  | Bulma `.subtitle.is-4` or `.is-5`, color `--landing-muted`                                                                | under section titles  |
| **Eyebrow**      | `0.75`-`0.85rem`, weight 600-700, `letter-spacing: 0.14`-`0.15em`, uppercase, `line-height: 1`, color `--landing-eyebrow` | section labels        |
| Big stat number  | `2.25rem`, weight 600, monospace                                                                                          | stat cards            |
| Price number     | `2.5rem`, weight 700, line-height 1                                                                                       | pricing cards         |
| Body             | line-height `1.5`-`1.6`, color `--landing-muted`                                                                          | paragraphs            |
| Inline code chip | `0.85`-`0.9em`, padding `~0.1em 0.35em`, radius `4px`, faint bg                                                           | prose `code`          |

Helper class: `.landing-eyebrow` (in `_landing.scss`) implements the eyebrow.
Prefer it over re-declaring the styles.

#### Spacing and section padding

Section padding scales with the viewport. The canonical helper is
`.landing-section`:

| Breakpoint | Padding (`.landing-section`) |
| ---------- | ---------------------------- |
| mobile     | `4rem 1.5rem`                |
| >= 769px   | `5rem 2rem`                  |
| >= 1024px  | `5rem 4rem`                  |
| >= 1216px  | `5rem 6rem`                  |

The site footer uses the same horizontal scale (`1.5` / `2` / `4` / `6rem`). The
final call-to-action section is intentionally more generous (`6` / `7` / `8rem`
top, `8` / `9` / `10rem` bottom). The hero uses `max(6rem, 15vh)` top padding and
`min-height: 100vh`.

**Content widths:** `1200px` max for grids, pricing, and the footer; `900px` for
hero / section titles; `720px` for prose ledes; `640px` for the CTA subtitle.
Center with `margin: 0 auto`.

#### Border radius

| Radius  | Applies to                                                   |
| ------- | ------------------------------------------------------------ |
| `4px`   | Code chips, small badges                                     |
| `6px`   | Chart canvas                                                 |
| `8px`   | Buttons / CTAs, terminal card, spec highlight                |
| `12px`  | Standard cards (problem, stat, deploy, testimonial, callout) |
| `14px`  | Large cards (pricing, enterprise, stewardship)               |
| `999px` | Pills / ribbons                                              |

#### Borders

- Default card edge: `1px solid var(--landing-card-border)`.
- Emphasized card edge: `1px solid var(--landing-card-border-strong)`.
- Selected / popular: `2px solid var(--brand-orange)` plus an orange tint fill.
- Dashed `1px var(--landing-card-border)` for spec rows; dividers between
  numbered steps use a `1px` `border-left` at >= 769px.

#### Shadow

Surfaces are mostly flat (border only). Shadows are used only to lift mocks:

- Regression chart: `0 4px 24px rgba(0,0,0,0.4)`; in dark mode swap to an orange
  glow `0 0 48px rgba(255,122,26,0.18)`.
- Terminal card: `0 8px 32px rgba(0,0,0,0.35)`; dark mode adds a hairline ring
  plus `0 10px 40px rgba(0,0,0,0.7)`.
- Recommended deploy card (dark only): orange glow
  `0 0 0 1px rgba(237,103,4,0.15), 0 0 40px rgba(237,103,4,0.1)`.

#### Motion

- Color / background / border transitions: `0.15s ease`.
- Opacity / transform (logo hover, FAQ icon, alert badge): `0.2s ease`.
- Decorative animation (the hero chart) is pure CSS keyframes baked as
  percentages so the loop is stable. Respect `prefers-reduced-motion` for any new
  looping animation.

---

### Layout system

**Standard section skeleton.** Most marketing sections follow this shape:

```astro
<section class="landing-section">
  <p class="landing-eyebrow">SECTION LABEL</p>
  <h2 class="title is-1">Section headline</h2>
  <p class="subtitle is-5 section-sub">Supporting sentence, max-width ~720px.</p>

  <!-- content: a Bulma columns grid or a CSS grid of cards -->
</section>

<style>
  .section-sub {
    color: var(--landing-muted);
  }
</style>
```

- Wrap content in Bulma columns (`.columns`, `.column.is-*`) or a CSS `grid`.
- For equal-height card rows, give the card `height: 100%` (the parent column
  stretches by default).
- Center constrained content with `.columns.is-centered > .column.is-10`.
- Card grids commonly use `grid-template-columns: repeat(3, 1fr)` with
  `gap: 1.5rem` at the relevant breakpoint, single column below it.

---

### Component patterns

Each pattern below points at a reference implementation. Reuse the markup and
classes; do not reinvent.

#### Eyebrow

Uppercase micro-label above a title. Class `.landing-eyebrow`. The hero variant
`.hero-eyebrow` is the same recipe at a slightly different margin.

#### Standard card

Faint fill, 1px border, `1.75rem` padding, `12px` radius. Reference:
`.problem-card` in [`Problem.astro`](./src/components/landing/Problem.astro).

#### Stat card

Eyebrow label, a large monospace number colored by tone, then a muted body line.
Use `--brand-alert` for the "bad" value and `--brand-success` for the "good"
value. Reference: [`BareMetal.astro`](./src/components/landing/BareMetal.astro).

#### Numbered process steps

Monospace `01` / `02` / `03` indices, a `.title.is-5` step title, and a muted
body. Steps are separated by a `1px` `border-left` at >= 769px. Reference:
[`HowItWorks.astro`](./src/components/landing/HowItWorks.astro).

#### Comparison / option cards (with "recommended")

Two cards side by side; the recommended one gets an orange-tinted border, a glow
in dark mode, a small badge, and an orange CTA. The other gets a muted badge and
an outline CTA. Reference:
[`Hosting.astro`](./src/components/landing/Hosting.astro).

#### Badge / pill

Small uppercase label. Outline style for muted (`1px` border, `--landing-muted`),
orange-outline style for accented. Radius `4px`. Reference: `.deploy-badge` in
`Hosting.astro`.

#### Pricing card

`14px` radius large card. The popular variant adds `2px` orange border, an orange
tint fill, and an absolutely-positioned `.pricing-ribbon` pill. Inside: title,
italic tagline, big price number with a muted unit, an orange or outline CTA,
section labels, a feature list with orange `check` / muted `dash` marks, and a
spec list with dashed dividers. Reference:
[`styles/_pricing.scss`](./src/styles/_pricing.scss) and
[`InnerPricingTable.tsx`](./src/components/pricing/InnerPricingTable.tsx).

#### Buttons and CTAs

Two systems coexist; know when to use each.

- **Bulma buttons** (`.button.is-primary.is-medium.is-responsive`) for hero and
  in-flow actions. `is-primary` renders Bulma's primary orange.
- **Custom CTAs** (`.cta-primary`, `.pricing-cta-primary`, `.deploy-cta`): orange
  fill `#fff` text for primary; transparent with a border for secondary. Radius
  `8px`, hover goes to `--brand-orange-hover`. Reference:
  [`CallToAction.astro`](./src/components/landing/CallToAction.astro).

> Caveat: these two systems currently use two slightly different oranges. See
> [consolidation](#known-inconsistencies-and-consolidation).

#### FAQ accordion

Native `<details>` / `<summary>` with a custom plus/minus icon drawn from
pseudo-elements, laid out in a 2-up grid, deep-linkable via URL hash. Reference:
[`FaqItem.astro`](./src/components/pricing/FaqItem.astro) plus the inline script
in [`pricing.astro`](./src/pages/pricing.astro).

#### Testimonial card

Blockquote, then an avatar (32px circle), name, and `@handle`. Reference:
[`Customers.astro`](./src/components/landing/Customers.astro).

#### Trusted-by logo strip

Monochrome logos (color inherits via `currentColor`) at `opacity: 0.5`, going to
`0.8` on hover, `2.5rem` gap. SVGs are inlined at build time. Reference:
[`TrustedBy.astro`](./src/components/landing/TrustedBy.astro).

#### Definition / metadata columns

Groups packed into CSS columns, each read top to bottom: an uppercase label per
group, then a plain list, whose names may be links that keep the text color. A
group never splits across columns. Responsive 2 to 5 columns. Reference:
[`Harnesses.astro`](./src/components/landing/Harnesses.astro).

#### Callout

Icon plus a body paragraph in a bordered, faint-fill box. Reference:
`.pricing-callout` in `_pricing.scss`.

#### Terminal mock

Dark card with a chrome bar (three traffic-light dots and a title), monospace
body with color-coded tokens (prompt, command, flags, numbers, links, alerts). It
is scaled to fit its column by a small script (`mockScale`). Reference:
[`InDevelopment.astro`](./src/components/landing/InDevelopment.astro).

#### Animated data chart

Pure SVG plus CSS keyframes: dark canvas, grid, teal data line that draws in, a
dashed orange threshold, points, and an alert badge at the regression. Reference:
[`RegressionChart.astro`](./src/components/landing/RegressionChart.astro).

#### Footer

Full-width brand block (wordmark, tagline, social), a rule, then a responsive
1 to 4 column link grid using `--landing-muted` text and orange hover. Reference:
[`Footer.astro`](./src/components/site/Footer.astro).

### Known inconsistencies and consolidation

The redesign is internally consistent but left a few rough edges. Fix these as you
extend the system so the rest of Bencher inherits one source of truth.

1. **Three oranges.** Three brand oranges are in play:
   - `#ed6704` as `--brand-orange` (custom CTAs, ribbons, checks).
   - `#e26000` as Bulma `$primary` / `$link` (so `.button.is-primary` and default
     links render this) and as the chart regression point.
   - `#ff7a1a` as the chart threshold line.

   The two primary CTAs on the landing page are different oranges: the hero
   "Benchmark for free" button (Bulma `is-primary`, `#e26000`) and the closing
   "Catch the next regression" button (`.cta-primary`, `#ed6704`). Pick one brand
   orange, set Bulma `$primary` and `--brand-orange` to it, and derive the rest.

2. **Hardcoded eyebrow color.** `#888` is hardcoded for `.hero-eyebrow` /
   `.trusted-by-label` in [`index.astro`](./src/pages/index.astro),
   [`pricing.astro`](./src/pages/pricing.astro), and
   [`TrustedBy.astro`](./src/components/landing/TrustedBy.astro) instead of using
   `--landing-eyebrow`. In dark mode the token is `#aaa`, so these hardcoded spots
   are slightly off. Route them through the token.

3. **Duplicated `.hero-eyebrow` block.** The same style block is copy-pasted in
   `index.astro` and `pricing.astro`. Promote it to a shared class.

4. **Token naming.** The app-wide tokens live in `_landing.scss` and are prefixed
   `--landing-*`, but pricing, the footer, and (going forward) the Console / Perf /
   Docs all depend on them. Consider moving them to a neutral `_tokens.scss`
   (`@use`d first in `styles.scss`) with names that do not imply "landing only,"
   while keeping `--landing-*` as aliases during migration.

5. **Repeated monospace stack.** The monospace font stack is re-declared inline in
   several components. Lift it into a single Sass variable or CSS custom property.

6. **Orange tints are magic numbers.** `rgba(237, 103, 4, 0.04 / 0.08)` appears in
   several places. Promote the popular / highlight tint to a token pair
   (light / dark) so it tracks the chosen brand orange.
