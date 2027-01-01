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
	seed,
	settle,
	signedIn,
	test,
} from "./fixtures";

const { empty, hashbrown } = seed.projects;

const heading = (page: Page) => page.getByRole("heading", { level: 1 });
const steps = (page: Page) => page.getByRole("list").getByRole("listitem");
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
