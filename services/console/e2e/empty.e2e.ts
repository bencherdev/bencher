import { createProject, postReport } from "./api";
import { dimensions } from "./explore";
import {
	expect,
	consolePath,
	seed,
	signedIn,
	tabRow,
	test,
	RELAY,
} from "./fixtures";

const { empty, hashbrown } = seed.projects;
const DAY = 24 * 60 * 60 * 1000;

const setup = (page: import("@playwright/test").Page) =>
	page.getByRole("region", { name: "Set up Bencher" });

test.describe("a project's Maintainer", () => {
	test.use({ storageState: signedIn(seed.member) });

	// Kills a project with no reports opened at its root on an empty Runs
	// list, or on "No runs" drawn before the setup replaces it, and a page that
	// never notices the first report or does not give way to the Runs list with
	// that run first.
	test("an empty project's root opens on its setup, and the first report gives way to Runs", async ({
		page,
		request,
	}) => {
		const project = await createProject(request);
		await page.addInitScript(() => {
			const holder = window as Window & { __noRuns?: boolean };
			new MutationObserver(() => {
				holder.__noRuns ||=
					[...document.querySelectorAll("h2")].some(
						(heading) => heading.textContent === "No runs",
					) ||
					[...document.querySelectorAll("h1")].some((heading) =>
						heading.textContent?.includes("0 runs"),
					);
			}).observe(document, { childList: true, subtree: true });
		});
		await page.goto(consolePath(project.slug));
		await expect(setup(page)).toBeVisible();
		await expect(
			tabRow(page).getByRole("link", { name: "Runs" }),
		).toHaveAttribute("aria-current", "page");
		expect(
			await page.evaluate(
				() => (window as Window & { __noRuns?: boolean }).__noRuns,
			),
		).toBeFalsy();
		// The suite's API is not Bencher Cloud, as on a self-hosted server.
		await expect(
			setup(page).getByText(
				`bencher init --project ${project.slug} --host ${seed.api_url}`,
			),
		).toBeVisible();

		await postReport(request, project.slug, {
			start: "2026-09-10T00:00:00Z",
			results: {
				my_benchmark: [
					{ parameters: { size: 64 }, measures: { latency: { value: 88.2 } } },
				],
			},
		});
		await expect(setup(page)).toHaveCount(0, { timeout: 15_000 });
		const rows = page
			.getByRole("table", { name: "Runs, newest first" })
			.getByRole("row")
			.filter({ has: page.getByRole("link") });
		await expect(rows).toHaveCount(1);
		await expect(rows.getByRole("link").first()).toHaveAttribute(
			"href",
			new RegExp(`^${consolePath(project.slug, "runs")}/[0-9a-f-]{36}$`),
		);
	});

	// Kills blank Explore that unmounts the editor on screen for its skeleton
	// while it decides, which empties the page for an API round.
	test("from an Explore link, the Explore tab keeps the editor while blank Explore decides", async ({
		page,
		request,
	}) => {
		const project = await createProject(request);
		await postReport(request, project.slug, {
			start: new Date(Date.parse(seed.now) - DAY).toISOString(),
			results: {
				hash: [
					{ parameters: { size: 1 }, measures: { latency: { value: 1 } } },
				],
			},
		});
		const id = await dimensions(request, project.slug);
		const search = new URLSearchParams({
			branches: id.branch("main"),
			testbeds: id.testbed("ubuntu-latest"),
			benchmarks: id.benchmark("hash"),
			measures: id.measure("Latency"),
		});
		await page.goto(`${consolePath(project.slug, "explore")}?${search}`);
		const query = page.getByRole("region", { name: "Query" });
		await expect(query).toBeVisible();
		const panel = await query.elementHandle();
		await page.evaluate(() => {
			const holder = window as Window & { __skeleton?: boolean };
			new MutationObserver(() => {
				holder.__skeleton ||=
					document.querySelector('main[aria-busy="true"]') !== null;
			}).observe(document.body, { childList: true, subtree: true });
		});
		await page.route(`${RELAY}/**`, async (route) => {
			await new Promise((resolve) => setTimeout(resolve, 800));
			await route.continue();
		});
		await tabRow(page).getByRole("link", { name: "Explore" }).click();
		await expect(
			page.getByRole("region", { name: "Latest runs" }),
		).toBeVisible();
		expect(await panel?.evaluate((element) => element.isConnected)).toBe(true);
		expect(
			await page.evaluate(
				() => (window as Window & { __skeleton?: boolean }).__skeleton,
			),
		).toBeFalsy();
	});

	// Kills blank Explore held on its skeleton for good when its latest runs
	// do not load.
	test("blank Explore draws when its latest runs fail", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^500 GET \/api\/v0\/console\/projects\/hashbrown\/runs\?/);
		await page.route(
			(url) =>
				url.pathname === `/api/v0/console/projects/${hashbrown.slug}/runs` &&
				url.searchParams.get("per_page") === "4",
			(route) => route.fulfill({ status: 500, json: {} }),
		);
		await page.goto(consolePath(hashbrown.slug, "explore"));
		await expect(page.getByRole("region", { name: "Query" })).toBeVisible({
			timeout: 15_000,
		});
	});
});

test.describe("narrow", () => {
	test.use({
		storageState: signedIn(seed.member),
		viewport: { width: 390, height: 844 },
	});

	// Kills a page wider than a phone, and a Copy under 44 px.
	test("the setup fits a phone", async ({ page }) => {
		await page.goto(consolePath(empty.slug));
		const copy = setup(page).getByRole("button", { name: "Copy Prompt" });
		await expect(copy).toBeVisible();
		expect((await copy.boundingBox())?.height).toBeGreaterThanOrEqual(44);
		expect(
			await page.evaluate(
				() => document.documentElement.scrollWidth <= window.innerWidth,
			),
		).toBe(true);
	});
});
