import type { Route } from "@playwright/test";
import {
	SHELL_KEY,
	crumb,
	expect,
	consolePath,
	persistedQueries,
	seed,
	settle,
	signedIn,
	tabRow,
	test,
	RELAY,
} from "./fixtures";

const { hashbrown } = seed.projects;
const TABS = ["Explore", "Plots", "Runs", "Alerts", "Thresholds", "Settings"];

test.describe("without JavaScript", () => {
	test.use({ javaScriptEnabled: false, storageState: signedIn(seed.member) });

	// Kills a shell that needs JavaScript to draw, and a current tab taken from
	// anything but the path.
	test("a cold deep link draws the bar and the tab row with Runs current", async ({
		page,
	}) => {
		await page.goto(consolePath(hashbrown.slug, "runs"));

		await expect(
			page.getByRole("banner").getByRole("link", { name: "Bencher, home" }),
		).toBeVisible();
		await expect(crumb(page, hashbrown.slug)).toBeVisible();
		for (const tab of TABS) {
			await expect(
				tabRow(page).getByRole("link", { name: tab, exact: true }),
			).toBeVisible();
		}
		await expect(tabRow(page).locator('[aria-current="page"]')).toHaveText(
			"Runs",
		);
	});
});

test.describe("signed in", () => {
	test.use({ storageState: signedIn(seed.member) });

	// Kills a crumb drawn from the slug, and an Alerts count that is not the
	// active alerts of this project (the seed also holds a dismissed one).
	test("the crumb names the organization and the project, and Alerts counts the active alerts", async ({
		page,
	}) => {
		await page.goto(consolePath(hashbrown.slug, "runs"));

		await expect(
			crumb(page, `${seed.organization.name} / ${hashbrown.name}`),
		).toBeVisible();
		await expect(
			tabRow(page).getByRole("link", { name: "Alerts 1 active" }),
		).toBeVisible();
	});

	// Kills tab links that reload the document, shell data fetched per page,
	// and a client-side navigation a screen reader does not hear.
	test("switching tabs routes on the client and fetches nothing already cached", async ({
		page,
	}) => {
		await page.goto(consolePath(hashbrown.slug, "runs"));
		await expect(
			tabRow(page).getByRole("link", { name: "Alerts 1 active" }),
		).toBeVisible();
		await settle(page);

		const documents: string[] = [];
		const api: string[] = [];
		page.on("request", (request) => {
			if (request.resourceType() === "document") {
				documents.push(request.url());
			} else if (request.url().startsWith(RELAY)) {
				api.push(request.url());
			}
		});
		await tabRow(page).getByRole("link", { name: "Settings" }).click();

		await expect(page).toHaveURL(consolePath(hashbrown.slug, "settings"));
		await expect(
			page.getByRole("heading", { level: 1, name: "General" }),
		).toBeVisible();
		await expect(tabRow(page).locator('[aria-current="page"]')).toHaveText(
			"Settings",
		);
		await expect(page.getByRole("status")).toHaveText(
			`Settings | ${hashbrown.name} | Bencher`,
		);
		await settle(page);
		expect(documents).toEqual([]);
		expect(api).toEqual([]);
	});

	// Kills a cache that is not persisted, or is restored only after the API
	// answers, and a spinner over data already seen.
	test("a warm reload paints the names from the cache before the API answers", async ({
		page,
	}) => {
		await page.goto(consolePath(hashbrown.slug, "runs"));
		await expect(
			tabRow(page).getByRole("link", { name: "Alerts 1 active" }),
		).toBeVisible();
		await expect.poll(() => persistedQueries(page)).toBeGreaterThan(0);

		const held: Route[] = [];
		await page.route(`${RELAY}/**`, (route) => {
			held.push(route);
		});
		await page.reload();

		await expect(
			crumb(page, `${seed.organization.name} / ${hashbrown.name}`),
		).toBeVisible();
		await expect(
			tabRow(page).getByRole("link", { name: "Alerts 1 active" }),
		).toBeVisible();
		await expect(page.locator('[aria-busy="true"]')).toHaveCount(0);
		expect(held.length).toBeGreaterThan(0);

		await page.unrouteAll({ behavior: "ignoreErrors" });
	});

	// Kills an app that drops the focus a reader gave the static page.
	test("a tab focused before the app loads keeps the focus", async ({
		page,
	}) => {
		let release = () => {};
		const released = new Promise<void>((resolve) => {
			release = resolve;
		});
		await page.route("**/*.js", async (route) => {
			await released;
			await route.continue();
		});
		await page.goto(consolePath(hashbrown.slug, "runs"), {
			waitUntil: "commit",
		});
		const plots = tabRow(page).getByRole("link", { name: "Plots" });
		await plots.focus();

		release();

		await expect(
			page.getByRole("heading", { level: 1, name: "Runs" }),
		).toBeVisible();
		await expect(plots).toBeFocused();
	});

	// Kills a first paint that waits for the app to name the project or to
	// show the Alerts tab's count.
	test("a returning reader's first paint names the project and counts its alerts before any module loads", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^uncaught Failed to fetch dynamically imported module: /);
		await page.goto(consolePath(hashbrown.slug, "runs"));
		await expect(
			tabRow(page).getByRole("link", { name: "Alerts 1 active" }),
		).toBeVisible();

		await page.route("**/*.js", (route) => route.abort());
		await page.reload();

		await expect(
			crumb(page, `${seed.organization.name} / ${hashbrown.name}`),
		).toBeVisible();
		const alerts = tabRow(page).getByRole("link", { name: "Alerts 1 active" });
		await expect(alerts).toBeVisible();
		await expect(alerts.getByText("1", { exact: true })).toBeVisible();
	});

	// Kills a first paint of the shell before it is filled, which then moves as
	// the names and the count arrive: here the document stalls right before the
	// script that fills it, as a slow parse or network can.
	test("a returning reader's first paint is the filled shell, however late its filling script arrives", async ({
		page,
	}) => {
		const path = consolePath(hashbrown.slug, "runs");
		await page.goto(path);
		await expect(
			tabRow(page).getByRole("link", { name: "Alerts 1 active" }),
		).toBeVisible();
		await expect
			.poll(() => page.evaluate((key) => localStorage.getItem(key), SHELL_KEY))
			.not.toBeNull();

		await page.route(
			(url) => url.pathname === path,
			async (route) => {
				const response = await route.fetch();
				const html = await response.text();
				const fill = html.lastIndexOf("<script", html.indexOf(SHELL_KEY));
				await route.fulfill({
					response,
					body: `${html.slice(0, fill)}<script src="/stall.js"></script>${html.slice(fill)}`,
				});
			},
		);
		await page.route("**/stall.js", async (route) => {
			await new Promise((resolve) => setTimeout(resolve, 1_000));
			await route.fulfill({ contentType: "text/javascript", body: "" });
		});
		await page.addInitScript((organization) => {
			new MutationObserver((_, observer) => {
				const org = document.querySelector('[data-shell="org"]');
				if (org?.textContent === organization) {
					(window as Window & { filledAt?: number }).filledAt =
						performance.now();
					observer.disconnect();
				}
			}).observe(document, { childList: true, subtree: true });
		}, seed.organization.name);
		await page.reload();

		await expect(
			crumb(page, `${seed.organization.name} / ${hashbrown.name}`),
		).toBeVisible();
		const firstPaint = () =>
			page.evaluate(
				() =>
					performance.getEntriesByName("first-contentful-paint")[0]?.startTime,
			);
		await expect.poll(firstPaint).toBeDefined();
		const filledAt = await page.evaluate(
			() => (window as Window & { filledAt?: number }).filledAt,
		);
		expect(filledAt).toBeDefined();
		expect(await firstPaint()).toBeGreaterThan(filledAt ?? Number.NaN);
	});
});
