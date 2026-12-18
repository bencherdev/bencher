// import node from "@astrojs/node";
// import cloudflare from "@astrojs/cloudflare";
import { satteri, satteriHeadingIdsPlugin } from "@astrojs/markdown-satteri";
import mdx from "@astrojs/mdx";
import sitemap from "@astrojs/sitemap";
import solidJs from "@astrojs/solid-js";
import sentry from "@sentry/astro";
import { defineConfig, envField } from "astro/config";
import wasmPack from "vite-plugin-wasm-pack";

import { docsBlocks, headingAutolink } from "./markdown.js";
import {
	BENCHER_THEME,
	SAMPLE_PROJECT,
	docsCode,
} from "./src/next/docs/build/code.mjs";
import nextPreloads from "./src/next/build/preloads.mjs";
import searchIndex from "./src/next/docs/build/search.mjs";
import { sentryEnvironment } from "./src/next/build/sentry.mjs";

const CLIENT = "client";
const SERVER = "server";

const PUBLIC = "public";
const SECRET = "secret";

const BENCHER_CHAT_URL = "https://discord.gg/yGEsdUh7R4";
const BENCHER_CALENDLY_URL = "https://calendly.com/bencher/demo";
const BENCHER_GITHUB_URL = "https://github.com/bencherdev/bencher";

const SENTRY_ENVIRONMENT = sentryEnvironment(process.env.CLOUDFLARE_ENV);

// Modules the console's pages load together, merged into one file per set:
// each extra file costs a request and a gzip dictionary of its own.
const SHARED_FILES = [
	{
		name: "solid",
		priority: 3,
		test: /[\\/]node_modules[\\/]solid-js[\\/](dist[\\/]solid|web[\\/]dist[\\/]web)\.js$/,
	},
	{
		name: "common",
		priority: 2,
		test: /[\\/](packages[\\/]ui[\\/]src[\\/](TextInput|Segmented)\.tsx|src[\\/]next[\\/](plot[\\/]narrow|query[\\/]parameters)\.ts)$/,
	},
	{
		name: "line",
		priority: 1,
		test: /[\\/]src[\\/]next[\\/](query[\\/]line|plot[\\/]format)\.ts$/,
	},
	{
		name: "bar",
		test: /[\\/](packages[\\/]ui[\\/]src[\\/]((Banner|Button|Heading|Icon|Skeleton|ThemeToggle)\.tsx|tail\.ts)|src[\\/]next[\\/](shell[\\/]Tools\.tsx|(handoff|reader|theme)\.ts))$/,
	},
	{
		name: "sheet",
		test: /[\\/]packages[\\/]ui[\\/]src[\\/](Chip|Sheet)\.tsx$/,
	},
	// A Table shares the one size observer with Truncate, without Chip and Sheet.
	{
		name: "resize",
		priority: 1,
		test: /[\\/]packages[\\/]ui[\\/]src[\\/]resize\.ts$/,
	},
	{
		name: "memory",
		test: /[\\/]src[\\/]next[\\/](memory|paths)\.ts$/,
	},
	// The sign-in pages' shared code, which the fresh sign-in dialog loads too.
	{
		name: "auth",
		test: /[\\/]src[\\/](components[\\/]auth[\\/]back|next[\\/]auth[\\/](copy|land|pending))\.ts$/,
	},
	// What that code imports, shared with pages that load none of it, so each
	// stays a file of its own.
	{
		name: "url",
		priority: 1,
		test: /[\\/]src[\\/]util[\\/](base64|webUrl)\.ts$/,
	},
	{
		name: "plan",
		priority: 1,
		test: /[\\/]src[\\/]components[\\/]auth[\\/]auth\.ts$/,
	},
	{
		name: "consent",
		priority: 1,
		test: /[\\/]src[\\/]components[\\/]auth[\\/]authorize[\\/]path\.ts$/,
	},
];

// https://astro.build/config
export default defineConfig({
	// https://docs.astro.build/en/reference/configuration-reference/#site
	site: "https://bencher.dev",
	output: "static",
	// Nothing reads or writes a session, so skip the session runtime entirely.
	// Adapters wire up a default session driver unless this is turned off.
	// https://docs.astro.build/en/guides/sessions/
	session: false,
	// This is needed for WASM
	// https://docs.astro.build/en/reference/configuration-reference/#buildassets
	// https://github.com/withastro/astro/issues/5745
	// https://github.com/nshen/vite-plugin-wasm-pack/blob/5e626b9d387b9e9df87712479df2eb5110af02f7/src/index.ts#L186
	build: {
		assets: "assets",
	},
	// DO NOT REMOVE OR MODIFY: This line is used by adapter.js
	adapter: undefined,
	// https://docs.astro.build/en/guides/environment-variables/#type-safe-environment-variables
	env: {
		schema: {
			// Set whether running as Bencher Cloud or Bencher Self-Hosted
			IS_BENCHER_CLOUD: envField.boolean({
				context: CLIENT,
				access: PUBLIC,
				optional: true,
				default: false,
			}),
			// https://support.google.com/analytics/answer/12270356?hl=en
			GOOGLE_ANALYTICS_ID: envField.string({
				context: CLIENT,
				access: PUBLIC,
				optional: true,
			}),
			// https://developers.cloudflare.com/turnstile/get-started/client-side-rendering/
			TURNSTILE_SITE_KEY: envField.string({
				context: CLIENT,
				access: PUBLIC,
				optional: true,
			}),
			// These values are marked as `secret` because they need to be able to be set by Bencher Self-Hosted users.
			// However, they aren't really secrets in the normal sense of the term.
			// Marking an Astro environment variable as `secret` is the only way to not have it get bundled-in at build time.
			// That is, we need these values to be set and validated at runtime.
			// https://docs.astro.build/en/guides/environment-variables/#variable-types
			BENCHER_API_URL: envField.string({
				context: SERVER,
				access: SECRET,
			}),
			// https://docs.docker.com/desktop/networking/#use-cases-and-workarounds-for-all-platforms
			INTERNAL_API_URL: envField.string({
				context: SERVER,
				access: SECRET,
				optional: true,
			}),
			// Unlike the values above, a secret in the usual sense: the API shares it.
			BENCHER_RELAY_SECRET: envField.string({
				context: SERVER,
				access: SECRET,
				optional: true,
			}),
			// https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authenticating-to-the-rest-api-with-an-oauth-app
			OAUTH_GITHUB: envField.string({
				context: SERVER,
				access: SECRET,
				optional: true,
			}),
			// https://developers.google.com/identity/protocols/oauth2
			OAUTH_GOOGLE: envField.string({
				context: SERVER,
				access: SECRET,
				optional: true,
			}),
		},
	},
	// Do not use any trailing slashes in the paths below
	redirects: {
		"/chat": BENCHER_CHAT_URL,
		"/demo": BENCHER_CALENDLY_URL,
		"/repo": BENCHER_GITHUB_URL,
		// Redirects for old URLs
		"/docs/how-to/quick-start": "/docs/tutorial/quickstart",
		"/[lang]/docs/how-to/quick-start": "/[lang]/docs/tutorial/quickstart",
		"/docs/tutorial/quick-start": "/docs/tutorial/quickstart",
		"/[lang]/docs/tutorial/quick-start": "/[lang]/docs/tutorial/quickstart",
		"/docs/how-to/branch-selection": "/docs/explanation/branches",
		"/docs/explanation/branch-selection": "/docs/explanation/branches",
		// `[lang]` wildcard in redirect destinations does not resolve when the
		// destination is served by a dynamic `[slug]` route, so enumerate
		// locales explicitly for these renames.
		"/de/docs/explanation/branch-selection": "/de/docs/explanation/branches",
		"/es/docs/explanation/branch-selection": "/es/docs/explanation/branches",
		"/fr/docs/explanation/branch-selection": "/fr/docs/explanation/branches",
		"/ja/docs/explanation/branch-selection": "/ja/docs/explanation/branches",
		"/ko/docs/explanation/branch-selection": "/ko/docs/explanation/branches",
		"/pt/docs/explanation/branch-selection": "/pt/docs/explanation/branches",
		"/ru/docs/explanation/branch-selection": "/ru/docs/explanation/branches",
		"/zh/docs/explanation/branch-selection": "/zh/docs/explanation/branches",
		"/docs/tutorial/docker": "/docs/tutorial/self-hosted",
		"/de/docs/tutorial/docker": "/de/docs/tutorial/self-hosted",
		"/es/docs/tutorial/docker": "/es/docs/tutorial/self-hosted",
		"/fr/docs/tutorial/docker": "/fr/docs/tutorial/self-hosted",
		"/ja/docs/tutorial/docker": "/ja/docs/tutorial/self-hosted",
		"/ko/docs/tutorial/docker": "/ko/docs/tutorial/self-hosted",
		"/pt/docs/tutorial/docker": "/pt/docs/tutorial/self-hosted",
		"/ru/docs/tutorial/docker": "/ru/docs/tutorial/self-hosted",
		"/zh/docs/tutorial/docker": "/zh/docs/tutorial/self-hosted",
		// Docs
		"/docs/[lang]": "/[lang]/docs",
		// Tutorial
		"/docs/[lang]/tutorial": "/[lang]/docs/tutorial",
		"/docs/[lang]/tutorial/quick-start": "/[lang]/docs/tutorial/quickstart",
		"/docs/[lang]/tutorial/[slug]": "/[lang]/docs/tutorial/[slug]",
		// How To
		"/docs/[lang]/how-to": "/[lang]/docs/how-to",
		"/docs/[lang]/how-to/[slug]": "/[lang]/docs/how-to/[slug]",
		// Explanation
		"/docs/[lang]/explanation": "/[lang]/docs/explanation",
		"/docs/[lang]/explanation/[slug]": "/[lang]/docs/explanation/[slug]",
		// Reference
		"/docs/[lang]/reference": "/[lang]/docs/reference",
		"/docs/[lang]/reference/api": "/[lang]/docs/reference/api",
		"/docs/[lang]/reference/architecture":
			"/[lang]/docs/reference/architecture",
		"/docs/[lang]/reference/[slug]": "/[lang]/docs/reference/[slug]",
		// Learn
		"/learn/[lang]": "/[lang]/learn",
		"/learn/[lang]/benchmarking": "/[lang]/learn/benchmarking",
		"/learn/[lang]/benchmarking/rust": "/[lang]/learn/benchmarking/rust",
		"/learn/[lang]/benchmarking/rust/[slug]":
			"/[lang]/learn/benchmarking/rust/[slug]",
	},
	// https://docs.astro.build/en/guides/internationalization/
	i18n: {
		defaultLocale: "en",
		locales: ["de", "en", "es", "fr", "ja", "ko", "pt", "ru", "zh"],
		routing: {
			prefixDefaultLocale: false,
		},
	},
	integrations: [
		// https://docs.astro.build/en/guides/integrations-guide/sitemap
		sitemap({
			// https://docs.astro.build/en/guides/integrations-guide/sitemap/#i18n
			i18n: {
				defaultLocale: "en",
				locales: {
					de: "de-DE",
					en: "en-US",
					// The `defaultLocale` value must present in `locales` keys
					es: "es-ES",
					fr: "fr-FR",
					ja: "ja-JP",
					ko: "ko-KR",
					pt: "pt-BR",
					ru: "ru-RU",
					zh: "zh-CN",
				},
			},
			// https://docs.astro.build/en/guides/integrations-guide/sitemap/#filter
			filter: (page) =>
				!(
					page.includes("bencher.dev/console") ||
					page.includes("bencher.dev/perf") ||
					page.includes("bencher.dev/chat") ||
					page.includes("bencher.dev/demo") ||
					page.includes("bencher.dev/repo")
				),
		}),
		// https://docs.astro.build/en/guides/integrations-guide/mdx
		mdx(),
		nextPreloads(),
		searchIndex(),
		// https://docs.astro.build/en/guides/integrations-guide/solid-js/
		solidJs({
			// https://docs.astro.build/en/guides/integrations-guide/solid-js/#devtools
			devtools: true,
		}),
		// https://docs.sentry.io/platforms/javascript/guides/astro/
		// Note that these environment variables cannot be set with `env.schema`:
		// https://docs.astro.build/en/guides/environment-variables/#limitations
		sentry({
			// The Sentry server SDK only supports Node runtimes,
			// so `adapter.js` turns it off for runtimes that are not Node.
			// https://docs.sentry.io/platforms/javascript/guides/astro/
			// DO NOT REMOVE OR MODIFY: This line is used by adapter.js
			enabled: undefined,
			org: "bencher",
			project: "bencher-console",
			authToken: process.env.SENTRY_AUTH_TOKEN,
			sourcemaps: { disable: process.env.SENTRY_UPLOAD !== "true" },
		}),
	],
	vite: {
		// `sentry.client.config.ts` and `sentry.server.config.ts` replace the inits
		// the integration writes, so they read this instead.
		define: {
			"import.meta.env.SENTRY_ENVIRONMENT": JSON.stringify(SENTRY_ENVIRONMENT),
		},
		assetsInclude: ["**/*.sh", "**/*.ps1"],
		plugins: [wasmPack("../../lib/bencher_valid")],
		// `@bencherdev/ui` is linked by path, so its files live outside this package:
		// one copy of Solid keeps reactivity intact, and the dev server serves its fonts.
		resolve: {
			dedupe: ["solid-js", "solid-js/web", "solid-js/store"],
		},
		server: {
			fs: {
				allow: [".", "../../packages/ui"],
			},
		},
		environments: {
			client: {
				build: {
					rolldownOptions: {
						output: {
							// A shared file's name is repeated in every import of it and
							// every preload list, so only lazy pages and parts keep theirs.
							entryFileNames: "assets/[hash].js",
							chunkFileNames: (chunk) =>
								chunk.isDynamicEntry
									? "assets/[name].[hash].js"
									: "assets/[hash].js",
							codeSplitting: { groups: SHARED_FILES },
						},
					},
				},
			},
		},
	},
	// https://docs.astro.build/en/guides/markdown-content/
	markdown: {
		processor: satteri({
			// Passed as factories, not instances: Sätteri calls each one per document,
			// so the heading slugger starts fresh instead of carrying its
			// deduplication counter across every page on the site.
			// Heading ids must be assigned before the autolink can point at them.
			hastPlugins: [
				satteriHeadingIdsPlugin,
				headingAutolink,
				() => docsBlocks({ sample: SAMPLE_PROJECT }),
			],
		}),
		// Code follows the theme through the design system's tokens.
		shikiConfig: {
			theme: BENCHER_THEME,
			transformers: [docsCode()],
		},
	},
});
