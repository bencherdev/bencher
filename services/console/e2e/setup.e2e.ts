import type { Page } from "@playwright/test";
import {
	createOwnProject,
	createReader,
	createProject,
	postReport,
} from "./api";
import { axeInBothThemes } from "./axe";
import {
	RELAY,
	consolePath,
	expect,
	persistedQueries,
	seed,
	settle,
	signedIn,
	test,
} from "./fixtures";
import {
	CODE_PAGE,
	codeOn,
	postRun,
	redeem,
	setUp,
	setUpProject,
} from "./init";

const { empty, hashbrown } = seed.projects;

const heading = (page: Page) => page.getByRole("heading", { level: 1 });
const steps = (page: Page) => page.getByRole("list").getByRole("listitem");
const step = (page: Page, name: string) =>
	steps(page).filter({ has: page.getByText(name, { exact: true }) });
const button = (page: Page, name: string) =>
	page.getByRole("button", { name, exact: true });
/** The API paths that the page asks for from now on. */
const asked = (page: Page) => {
	const paths: string[] = [];
	page.on("request", (request) => {
		if (request.url().startsWith(RELAY)) {
			paths.push(new URL(request.url()).pathname);
		}
	});
	return paths;
};

test.describe("a setup from the Bencher CLI", () => {
	// Kills a page that does not follow the CLI from its approval to its first
	// baseline: one that waits for good, that shows a key again, that keeps it in
	// the browser, that never sees the first report, or whose commands are not for
	// this project and server.
	test("the page follows it from the approval to the baseline", async ({
		allowErrors,
		newContext,
		request,
	}) => {
		const reader = await createReader();
		const page = await (
			await newContext({ storageState: signedIn(reader) })
		).newPage();
		const uuid = await setUp(page, `${seed.console_url}${CODE_PAGE}`);
		await button(page, "Approve").click();
		const code = await codeOn(page);

		await page.goto(`/console/setup?request=${uuid}`);
		await expect(page.getByText("Waiting for ada-macbook")).toBeVisible();
		await expect(step(page, "Approved")).toContainText("Waiting for the code");
		await redeem(request, code);
		await expect(page).toHaveURL(/\/console\/projects\/[^/]+\/setup$/);
		await expect(step(page, "Approved")).toContainText("ada-macbook");
		await expect(steps(page)).toHaveCount(5);
		await expect(
			page.getByText("gitlab.com/acme/widgets", { exact: true }),
		).toBeVisible();

		await button(page, "Create key").click();
		const secret = page
			.getByRole("status", { name: "Your new project key" })
			.getByText(/^bencher_run_/);
		await expect(secret).toBeVisible();
		await expect(page.getByText(/glab variable set/)).toBeVisible();
		const key = (await secret.textContent()) ?? "";
		await settle(page);
		expect(
			JSON.stringify(await persistedQueries(page, reader.user.uuid)),
		).not.toContain(key);
		await page.reload();
		await expect(button(page, "New key")).toBeVisible();
		await expect(page.getByText(key)).toHaveCount(0);

		// The suite's server has no runner, so the file runs the benchmarks itself.
		allowErrors(/Hand\./);
		await page.route(/\/Hand\.[^/]+\.js$/, (route) => route.abort());
		await page.getByRole("tab", { name: "By hand" }).click();
		await expect(page.getByRole("alert")).toContainText(
			"The commands did not load",
		);
		await page.unrouteAll();
		await button(page, "Retry").click();
		const file = page.locator("pre").first();
		await expect(file).toContainText(/ {6}--project widgets-[0-9a-f]{8} \\\n/);
		await expect(file).toContainText(`      --host ${seed.api_url} \\\n`);
		await expect(file).toContainText(
			`curl -sSfL ${seed.console_url}/download/install-cli.sh | sh`,
		);
		await expect(button(page, "Copy .gitlab-ci.yml")).toBeVisible();
		await expect(page.getByText("2 · Merge request")).toBeVisible();

		const project = new URL(page.url()).pathname.split("/")[3] ?? "";
		await postRun(request, project, key, {
			hash: "3f1c2ab",
			latency: 1_840_000,
		});
		await expect(step(page, "Baseline")).toContainText("Done", {
			timeout: 15_000,
		});
		await expect(step(page, "Key")).toContainText("Done");
		await expect(
			step(page, "Baseline").getByRole("link", { name: "3f1c2ab" }),
		).toBeVisible();
		await expect(page.getByRole("table", { name: "First result" })).toHaveText(
			/parse\/large\s*1\.84 ms/,
		);
		await expect(
			page.getByRole("link", { name: "1 benchmark in this run" }),
		).toBeVisible();

		// The merge made the baseline there, so the next one is checked.
		await expect(page.getByText("1 · Next merge request")).toBeVisible();

		// The scan waits until nothing moves, and the pulse of a step never ends.
		await page.emulateMedia({ reducedMotion: "reduce" });
		await axeInBothThemes(page, page.url(), () =>
			expect(page.getByRole("table", { name: "First result" })).toBeVisible(),
		);
	});
});

test.describe("the steps above the runs", () => {
	const strip = (page: Page) =>
		page.getByRole("region", { name: "Setup", exact: true });

	// Kills runs that leave their reader alone with a setup half done, steps that
	// go while the reader looks at their end, and steps that never go.
	test("they stay until the page after the check, or until somebody closes them", async ({
		newContext,
		request,
	}) => {
		const page = await (
			await newContext({ storageState: signedIn(await createReader()) })
		).newPage();
		const project = await setUpProject(page, request);
		await button(page, "Create key").click();
		const key = (await page.getByText(/^bencher_run_/).textContent()) ?? "";
		await postRun(request, project, key, { hash: "3f1c2ab", latency: 100 });
		await page.goto(consolePath(project));
		await expect(heading(page)).toHaveText("1 run");
		await expect(
			strip(page).getByRole("listitem").filter({ hasText: "Merge request" }),
		).toContainText("Waiting");
		await page.emulateMedia({ reducedMotion: "reduce" });
		await axeInBothThemes(page, consolePath(project), () =>
			expect(button(page, "Close the setup steps")).toBeVisible(),
		);

		await button(page, "Close the setup steps").click();
		await expect(strip(page)).toHaveCount(0);
		await page.goto(consolePath(project, "setup"));
		await button(page, "Reopen").click();
		await expect(button(page, "Reopen")).toHaveCount(0);
		await page.getByRole("link", { name: "Runs", exact: true }).click();
		await expect(strip(page)).toBeVisible();

		await postRun(request, project, key, {
			hash: "9d04e7f",
			latency: 200,
			number: 42,
		});
		await expect(
			strip(page).getByRole("listitem").filter({ hasText: "Checked" }),
		).toContainText("1 alert", { timeout: 15_000 });
		// Kills a list that has no run of the pull request until a reload.
		await expect(heading(page)).toHaveText("2 runs");
		await expect(
			strip(page).getByRole("link", { name: "Open merge request" }),
		).toHaveAttribute(
			"href",
			"https://gitlab.com/acme/widgets/-/merge_requests/42",
		);
		await page.getByRole("link", { name: "Explore", exact: true }).click();
		await page.getByRole("link", { name: "Runs", exact: true }).click();
		await expect(strip(page)).toBeVisible();
		await page.reload();
		await expect(
			page.getByRole("table", { name: "Runs, newest first" }),
		).toBeVisible();
		await settle(page);
		await expect(strip(page)).toHaveCount(0);
	});
});

test.describe("code of the setup that does not come", () => {
	const missed = (page: Page) =>
		page.getByRole("alert").filter({ hasText: "The setup did not load" });

	// Kills a gap above the runs with no words and no way on, and runs that move
	// once the steps are there after all, or late.
	test("the runs stay where they are, below Retry or below nothing yet", async ({
		allowErrors,
		newContext,
		request,
	}) => {
		allowErrors(/Strip\./);
		const page = await (
			await newContext({ storageState: signedIn(await createReader()) })
		).newPage();
		const project = await setUpProject(page, request);
		await button(page, "Create key").click();
		const key = (await page.getByText(/^bencher_run_/).textContent()) ?? "";
		await postRun(request, project, key, { hash: "3f1c2ab", latency: 100 });
		const table = page.getByRole("table", { name: "Runs, newest first" });
		const top = async () => (await table.boundingBox())?.y;
		const close = button(page, "Close the setup steps");
		const code = /\/Strip\.[^/]+\.js$/;

		await page.route(code, (route) => route.abort());
		await page.goto(consolePath(project));
		await expect(missed(page)).toBeVisible();
		await expect(table).toBeVisible();
		const place = await top();
		await page.unroute(code);
		await button(page, "Retry").click();
		await expect(close).toBeVisible();
		await expect(missed(page)).toHaveCount(0);
		expect(await top()).toBe(place);

		let release = () => {};
		const held = new Promise<void>((resolve) => {
			release = resolve;
		});
		await page.route(code, async (route) => {
			await held;
			await route.continue();
		});
		await page.goto(consolePath(project));
		await expect(table).toBeVisible();
		expect(await top()).toBe(place);
		await expect(close).toHaveCount(0);
		release();
		await expect(close).toBeVisible();
		expect(await top()).toBe(place);
	});

	// Kills a project with no runs whose root is a skeleton for good.
	test("the root of a project with no runs says so, with Retry", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(/Setup\./);
		const page = await (
			await newContext({ storageState: signedIn(seed.member) })
		).newPage();
		const code = /\/Setup\.[^/]+\.js$/;
		await page.route(code, (route) => route.abort());
		await page.goto(consolePath(empty.slug));
		// Kills a page with no landmark for a reader who jumps to its content.
		await expect(
			page.getByRole("main").and(page.locator(":has([role=alert])")),
		).toBeVisible();
		await expect(missed(page)).toBeVisible();
		await page.unroute(code);
		await button(page, "Retry").click();
		await expect(heading(page)).toHaveText("Set up Bencher");
	});
});

test.describe("an account with no project", () => {
	// Kills a new account sent to a page of an organization, one with no prompt,
	// and a tab that stays behind once the CLI made the project.
	test("/console opens the setup, which goes on to the project that arrives", async ({
		newContext,
		request,
	}) => {
		const reader = await createReader();
		const page = await (
			await newContext({ storageState: signedIn(reader) })
		).newPage();
		await page.goto("/console");
		await expect(page).toHaveURL("/console/setup");
		await expect(page).toHaveTitle("Setup | Bencher");
		await expect(heading(page)).toHaveText("Set up Bencher");
		await expect(steps(page)).toHaveCount(4);
		await expect(page.getByRole("tabpanel")).toContainText(
			`run \`bencher init --host ${seed.api_url}\`.`,
		);

		const project = await createOwnProject(request, reader);
		await page.evaluate(() =>
			window.dispatchEvent(new Event("visibilitychange")),
		);
		await expect(page).toHaveURL(consolePath(project.slug, "setup"));
		await expect(page.getByRole("tabpanel")).toContainText(
			`--project ${project.slug} `,
		);
	});

	test("the page passes axe in both themes, and fits a phone", async ({
		newContext,
	}) => {
		const page = await (
			await newContext({ storageState: signedIn(await createReader()) })
		).newPage();
		await axeInBothThemes(page, "/console/setup", () =>
			expect(button(page, "Copy Prompt")).toBeVisible(),
		);
		await page.setViewportSize({ width: 360, height: 800 });
		await page.getByRole("tab", { name: "By hand" }).click();
		await expect(page.getByText("registry", { exact: true })).toBeVisible();
		expect(
			await page.evaluate(
				() => document.documentElement.scrollWidth <= innerWidth,
			),
		).toBe(true);
	});
});

test.describe("a member", () => {
	test.use({ storageState: signedIn(seed.member) });

	// Kills a project that reports already asked to set itself up.
	test("the root of a project with reports asks for no steps", async ({
		page,
	}) => {
		const paths = asked(page);
		await page.goto(consolePath(hashbrown.slug));
		await expect(
			page.getByRole("table", { name: "Runs, newest first" }),
		).toBeVisible();
		await settle(page);
		expect(paths.filter((path) => path.includes("/setup"))).toEqual([]);
	});

	// Kills a page that keeps its own address after the first report, or a root
	// that does.
	test("the first report gives the root to Runs, and the setup keeps its address", async ({
		page,
		request,
	}) => {
		const project = await createProject(request);
		await page.goto(consolePath(project.slug, "setup"));
		await expect(button(page, "Copy Prompt")).toBeVisible();
		await postReport(request, project.slug, {
			start: seed.now,
			results: { hash: [{ measures: { latency: { value: 1 } } }] },
		});
		await page.reload();
		await expect(button(page, "Copy Prompt")).toBeVisible();
		await page.getByRole("link", { name: "Runs", exact: true }).click();
		await expect(heading(page)).toHaveText("1 run");
	});
});

test.describe("a reader with no role", () => {
	test.use({ storageState: signedIn(seed.outsider) });

	// Kills a prompt or a request for the setup that the API refuses this reader.
	test("sees no setup at the root, nor at the setup's address", async ({
		page,
	}) => {
		const paths = asked(page);
		for (const path of ["", "setup"]) {
			await page.goto(consolePath(empty.slug, path));
			await expect(heading(page)).toHaveText("No reports yet");
			await expect(page.getByText("Read only", { exact: true })).toBeVisible();
			await expect(page.getByRole("tab")).toHaveCount(0);
		}
		expect(
			paths.filter((path) => path.startsWith("/api/v0/projects/")),
		).toEqual([]);
	});
});

test.describe("/console", () => {
	test.use({ storageState: signedIn(seed.admin) });

	// Kills a console that does not load with nothing said and no way on.
	test("a read that fails has Retry", async ({ allowErrors, page }) => {
		allowErrors(/400/);
		const account = `${RELAY}/v0/console/users/${seed.admin.user.uuid}`;
		await page.route(account, (route) =>
			route.fulfill({ status: 400, json: { message: "down" } }),
		);
		await page.goto("/console");
		await expect(page.getByRole("alert")).toContainText(
			"The console did not load",
		);
		await page.unroute(account);
		await button(page, "Retry").click();
		await expect(page).toHaveURL(consolePath(seed.admin_newest.slug));
	});
});
