import { randomUUID } from "node:crypto";
import type { Page } from "@playwright/test";
import { accountPath, shortcutPage } from "../src/next/account/paths";
import { classicRedirect } from "../src/next/classic";
import { CLASSIC_ROUTES, classicPath } from "../src/next/classic-routes";
import { continueWithEmail, pasteCode } from "./door";
import {
	consolePath,
	expect,
	logInTo,
	seed,
	signedIn,
	signedOut,
	test,
} from "./fixtures";
import { finishGitHub, startGitHub } from "./github";

const { hashbrown } = seed.projects;
const UUID = "0e5a0c32-8d3f-4b52-9a7e-3f8e0f1c2d4b";
const PARAMS = {
	project: hashbrown.slug,
	organization: seed.organization.slug,
	user: seed.member.user.slug,
	alert: UUID,
	report: UUID,
	threshold: UUID,
	plot: UUID,
	key: UUID,
	metric: UUID,
	member: UUID,
	token: UUID,
	branch: "main",
	testbed: "ubuntu-latest",
	benchmark: "blake3",
	measure: "latency",
};
// What a released CLI adds to a link, and what only the classic page read.
const SEARCH = "?utm_source=github&utm_campaign=pr%2Bcomments&tab=branches";

// A route of each shell that sends a reader who is not signed in to sign in:
// a project's, an organization's, an account's, and a shortcut's.
const SHELLS = [
	"console/projects/[project]/branches/[branch].astro",
	"console/organizations/[organization]/billing.astro",
	"console/users/[user]/settings.astro",
	"console/users/keys/index.astro",
];

/** The inline scripts in a page's head that send a reader to sign in: one, or none on a public page. */
const gates = (html: string): string[] =>
	(html.split("</head>")[0]?.match(/<script>.*?<\/script>/gs) ?? []).filter(
		(script) => script.includes("/auth/login"),
	);

/** The gate of the page at `to`, once a browser that opens it is sent to sign in with `to` as its way back. */
const provenGate = async (page: Page, to: string) => {
	await page.goto(to);
	await expect.soft(page, to).toHaveURL(logInTo(to));
	const served = gates(await (await page.request.get(to)).text());
	// Without its gate a page can still get there, late, once the API refuses it.
	expect.soft(served, `${to} serves 1 script for sign in`).toHaveLength(1);
	return served;
};

/** Where the server lands `path`, before any page script runs, and whether a reader must sign in there. */
const landing = (path: string, search: string) => {
	const to = classicRedirect({ pathname: path, search });
	if (to) {
		return { to, public: to === "/explore" || to === "/help/" };
	}
	return {
		to: `${path}${search}`,
		public: /^\/perf\/[^/]+(\/embed)?$/.test(path),
	};
};

test.describe("every classic route", () => {
	test.describe("signed in", () => {
		test.use({ storageState: signedIn(seed.member) });

		// Kills a classic route with no page and no redirect, a redirect the
		// server does not make or makes to another page, and a shortcut that
		// does not find the reader.
		test("each lands on its page", async ({ page }) => {
			// Room for every shortcut's wait to run out and the rest still to be read.
			test.setTimeout(120_000);
			for (const route of CLASSIC_ROUTES) {
				const path = classicPath(route, PARAMS);
				const shortcut = shortcutPage(path);
				if (shortcut) {
					const response = await page.goto(`${path}${SEARCH}`);
					expect.soft(response?.status(), route).toBe(200);
					await expect
						.soft(page, route)
						.toHaveURL(accountPath(seed.member.user.slug, shortcut));
					continue;
				}
				// The server answers from the path and query alone, so no page need load.
				const response = await page.request.get(`${path}${SEARCH}`);
				expect.soft(response.status(), route).toBe(200);
				expect
					.soft(response.url(), route)
					.toBe(new URL(landing(path, SEARCH).to, seed.console_url).href);
			}
		});
	});

	test.describe("signed out", () => {
		test.use({ storageState: signedOut });

		// Kills a classic route that a reader who is not signed in reaches with
		// no way back to the page it now lands on, and a public page sent to
		// sign in.
		test("each lands on its page or on sign in for it", async ({ page }) => {
			// Room for every visit's wait to run out and the rest still to be read.
			test.setTimeout(60_000);
			const proven: string[][] = [];
			for (const route of SHELLS) {
				proven.push(
					await provenGate(page, `${classicPath(route, PARAMS)}${SEARCH}`),
				);
			}
			const gate = proven.find((scripts) => scripts.length > 0);
			for (const route of CLASSIC_ROUTES) {
				const path = classicPath(route, PARAMS);
				const { to, public: open } = landing(path, SEARCH);
				// Classic pages, where only a page's own code could send a reader on.
				if (to === "/console" || to === "/explore") {
					const at = open ? to : "/auth/login";
					await page.goto(`${path}${SEARCH}`);
					await expect
						.soft(page, route)
						.toHaveURL((url) => url.pathname === at);
					continue;
				}
				const response = await page.request.get(`${path}${SEARCH}`);
				expect.soft(response.status(), route).toBe(200);
				expect
					.soft(response.url(), route)
					.toBe(new URL(to, seed.console_url).href);
				expect
					.soft(
						gates(await response.text()),
						`${route} serves ${open ? "no script" : "the shells' script"} for sign in`,
					)
					.toEqual(open ? [] : gate);
			}
		});
	});
});

test.describe("classic onboarding", () => {
	const ONBOARDING = CLASSIC_ROUTES.filter((route) =>
		route.startsWith("console/onboard/"),
	).map((route) => classicPath(route, PARAMS));

	// Kills a server that answers a classic step from anything but its path and
	// plan, sends any other plan to the page that sells one, or asks who reads.
	for (const [who, state] of [
		["signed in", signedIn(seed.member)],
		["signed out", signedOut],
	] as const) {
		test(`each step goes on with its plan, ${who}`, async ({ newContext }) => {
			const { request } = await newContext({ storageState: state });
			for (const path of ONBOARDING) {
				for (const [query, to] of [
					["", "/console/setup"],
					["?plan=pro", "/console?plan=pro"],
					["?plan=free", "/console/setup"],
					["?plan=premium", "/console/setup"],
				]) {
					const from = `${seed.console_url}${path}${query}`;
					const answer = await request.get(from, { maxRedirects: 0 });
					expect.soft(answer.status(), from).toBe(301);
					expect.soft(answer.headers().location, from).toBe(to);
				}
			}
		});
	}

	test.describe("signed out", () => {
		test.use({ storageState: signedOut });

		// Kills a plan lost on the way through the sign in, and a way back that
		// names a step which is gone.
		test("a new account goes on from a step with its plan, and from an old way back", async ({
			page,
			newContext,
		}) => {
			const signUpOn = async (page: Page) => {
				const email = `step-${randomUUID().slice(0, 8)}@nowhere.example`;
				const { code } = await continueWithEmail(page, email);
				await pasteCode(page, code);
			};
			await page.goto("/console/onboard/plan?plan=pro");
			await expect(page).toHaveURL(logInTo("/console?plan=pro"));
			await signUpOn(page);
			await expect(page).toHaveURL(
				/\/console\/organizations\/[^/]+\/billing\?plan=pro$/,
			);

			const other = await (
				await newContext({ storageState: signedOut })
			).newPage();
			await other.goto(logInTo("/console/onboard/key"));
			await signUpOn(other);
			await expect(other).toHaveURL("/console/setup");
		});
	});
});

test.describe("a released CLI's pull request comment", () => {
	const head = "11111111-1111-4111-8111-111111111111";
	const spec = "22222222-2222-4222-8222-222222222222";
	const model = "33333333-3333-4333-8333-333333333333";
	const utm = new URLSearchParams({
		utm_medium: "referral",
		utm_source: "github",
		utm_content: "comment",
		utm_campaign: "pr+comments",
		utm_term: hashbrown.slug,
	});
	const perf = new URLSearchParams({
		branches: UUID,
		heads: head,
		testbeds: UUID,
		specs: spec,
		benchmarks: UUID,
		measures: UUID,
		start_time: "1757000000000",
		end_time: "1757800000000",
		report: UUID,
		upper_boundary: "true",
	});
	const explore = `?branches=${UUID}&heads=${head}&testbeds=${UUID}&specs=${spec}&benchmarks=${UUID}&measures=${UUID}&start_time=1757000000000&end_time=1757800000000&report=${UUID}`;

	/** Each link as the CLI writes it, under `base`, with where it lands. */
	const links = (base: string, plot: string): [string, string][] => {
		const resource = (rest: string, query = "") =>
			`${base}/${rest}?${query}${query ? "&" : ""}${utm}`;
		const project = consolePath(hashbrown.slug).replace(/\/$/, "");
		return [
			[`${base}?${utm}`, base.startsWith("/perf") ? base : project],
			[
				`${plot}?${perf}`,
				base.startsWith("/perf")
					? `${base}${explore}`
					: `${project}/explore${explore}`,
			],
			[resource(`reports/${UUID}`), `${project}/reports/${UUID}`],
			[resource("branches/main", `head=${head}`), `${project}/branches/main`],
			[
				resource("testbeds/ubuntu-latest", `spec=${spec}`),
				`${project}/testbeds/ubuntu-latest`,
			],
			[resource("benchmarks/blake3"), `${project}/benchmarks/blake3`],
			[resource("measures/latency"), `${project}/measures/latency`],
			[
				resource(`thresholds/${UUID}`, `model=${model}`),
				`${project}/thresholds/${UUID}`,
			],
			[resource(`alerts/${UUID}`), `${project}/alerts/${UUID}`],
			[`${project}/thresholds/add?${utm}`, `${project}/thresholds`],
		];
	};
	const comments = {
		public: links(`/perf/${hashbrown.slug}`, `/perf/${hashbrown.slug}`),
		private: links(
			`/console/projects/${hashbrown.slug}`,
			`/console/projects/${hashbrown.slug}/perf`,
		),
	};

	const isPublic = ({ pathname }: URL) => pathname.startsWith("/perf/");
	const isPublicPlot = (to: URL) => isPublic(to) && to.search !== "";

	for (const [kind, shapes] of Object.entries(comments)) {
		test.describe(`for a ${kind} project, signed in`, () => {
			test.use({ storageState: signedIn(seed.member) });

			// Kills a released CLI's link that lands anywhere but the page that
			// replaced its classic page, a plot link that keeps the classic query
			// or loses its lines, and tracking that changes the page it lands on.
			test("each link lands on its page", async ({ page }) => {
				for (const [link, to] of shapes) {
					const expected = new URL(to, seed.console_url);
					if (isPublicPlot(expected)) {
						// The page writes Explore's query once it reads the link's.
						await page.goto(link);
						await expect(page, link).toHaveURL(expected.href);
						continue;
					}
					const response = await page.request.get(link);
					expect(response.status(), link).toBe(200);
					const landed = new URL(response.url());
					expect(landed.pathname, link).toBe(expected.pathname);
					if (expected.search) {
						expect(landed.search, link).toBe(expected.search);
					}
				}
			});
		});

		test.describe(`for a ${kind} project, signed out`, () => {
			test.use({ storageState: signedOut });

			// Kills a link a reader who is not signed in follows to sign in with
			// no way back to the page it lands on, and the public plot sent there.
			test("each link lands on its page or on sign in for it", async ({
				page,
			}) => {
				const gate = await provenGate(
					page,
					consolePath(hashbrown.slug, "branches/main"),
				);
				for (const [link, to] of shapes) {
					const expected = new URL(to, seed.console_url);
					if (isPublicPlot(expected)) {
						await page.goto(link);
						await expect(page, link).toHaveURL(
							(url) => url.pathname === expected.pathname,
						);
						continue;
					}
					const response = await page.request.get(link);
					expect(response.status(), link).toBe(200);
					expect(new URL(response.url()).pathname, link).toBe(
						expected.pathname,
					);
					expect(
						gates(await response.text()),
						`${link} lands on a page with ${isPublic(expected) ? "no script" : "the shells' script"} for sign in`,
					).toEqual(isPublic(expected) ? [] : gate);
				}
			});
		});
	}
});

test.describe("a classic public page, signed out", () => {
	test.use({ storageState: signedOut });

	// Kills a classic public page that strands a reader who is not signed in,
	// and a sign in that forgets the console page it now lands on.
	test("lands on sign in and returns to the console page", async ({ page }) => {
		const to = consolePath(hashbrown.slug, "branches/main");
		await page.goto(`/perf/${hashbrown.slug}/branches/main?head=${UUID}`);
		await expect(page).toHaveURL(logInTo(to));
		const { state } = await startGitHub(page, logInTo(to));
		await finishGitHub(page, state);

		await expect(page).toHaveURL(to);
		await expect(page.getByRole("heading", { level: 1 })).toContainText("main");
	});
});

test.describe("the classic bar", () => {
	test.describe("signed out", () => {
		test.use({ storageState: signedOut });

		// Kills a classic bar that asks a reader to log in, in words other than
		// the door's, before its script runs or after.
		test("offers Sign in and Sign up", async ({ page, request }) => {
			const served = await (await request.get("/pricing")).text();
			expect(served).toMatch(/href="\/auth\/login"[^>]*>\s*Sign in\s*</);
			await page.goto("/pricing");
			const signIn = page.locator('a[href="/auth/login"]').first();
			await expect(signIn).toHaveText("Sign in");
			await page.waitForLoadState("networkidle");
			await expect(signIn).toHaveText("Sign in");
			await expect(page.locator('a[href="/auth/signup"]').first()).toHaveText(
				"Sign up",
			);
			await expect(page.getByText("Log in", { exact: true })).toHaveCount(0);
		});
	});
});

test.describe("the public surface", () => {
	// Kills a robots.txt that hides the public plot or its embed, with or
	// without a query, from crawlers, or opens the console and the classic
	// public pages to them.
	test("robots.txt allows the public plot and its embed and disallows the console", async ({
		request,
	}) => {
		const allowed = crawlable(await (await request.get("/robots.txt")).text());
		const embed = `/perf/${hashbrown.slug}/embed`;
		expect(allowed(`/perf/${hashbrown.slug}`)).toBe(true);
		expect(
			allowed(`/perf/${hashbrown.slug}?branches=${UUID}&x_axis=version`),
		).toBe(true);
		expect(allowed(embed)).toBe(true);
		expect(allowed(`${embed}?branches=${UUID}&measures=${UUID}`)).toBe(true);
		expect(allowed(`/perf/${hashbrown.slug}/reports/${UUID}`)).toBe(false);
		expect(allowed(`/perf/${hashbrown.slug}/plots`)).toBe(false);
		expect(allowed("/console")).toBe(false);
		expect(allowed(consolePath(hashbrown.slug, "explore"))).toBe(false);
		expect(allowed("/explore")).toBe(true);
	});

	// Kills a sitemap that lists a console page, a classic public page, or the
	// public projects list.
	test("the sitemap lists no console page", async ({ request }) => {
		const index = await (await request.get("/sitemap-index.xml")).text();
		const sitemaps = [...index.matchAll(/<loc>([^<]+)<\/loc>/g)].map(
			([, loc]) => new URL(loc ?? "").pathname,
		);
		expect(sitemaps.length).toBeGreaterThan(0);
		const pages = (
			await Promise.all(
				sitemaps.map(async (sitemap) =>
					[
						...(
							await (await request.get(sitemap)).text()
						).matchAll(/<loc>([^<]+)<\/loc>/g),
					].map(([, loc]) => new URL(loc ?? "").pathname),
				),
			)
		).flat();
		expect(pages.length).toBeGreaterThan(0);
		expect(
			pages.filter((path) => /^\/(console|perf)(\/|$)/.test(path)),
		).toEqual([]);
	});
});

/**
 * Whether a crawler may fetch a path and query under the `User-agent: *`
 * rules: the longest matching pattern wins, Allow on a tie, `*` matches any
 * run and a trailing `$` ends the match.
 */
const crawlable = (robots: string) => {
	const rules = robots
		.split("\n")
		.map((line) => /^(Allow|Disallow):\s*(\S+)/.exec(line.trim()))
		.flatMap((match) =>
			match?.[1] && match[2]
				? [{ allow: match[1] === "Allow", pattern: match[2] }]
				: [],
		);
	const matches = (pattern: string, path: string) =>
		new RegExp(
			`^${pattern
				.replace(/\$$/, "")
				.split("*")
				.map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
				.join(".*")}${pattern.endsWith("$") ? "$" : ""}`,
		).test(path);
	return (path: string) => {
		const [best] = rules
			.filter(({ pattern }) => matches(pattern, path))
			.sort(
				(a, b) =>
					b.pattern.length - a.pattern.length ||
					Number(b.allow) - Number(a.allow),
			);
		return best?.allow ?? true;
	};
};
