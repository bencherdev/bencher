import type { Page } from "@playwright/test";
import { nextSecond } from "./api";
import { axeInBothThemes } from "./axe";
import { createChangepoints, hashOf } from "./changepoints";
import { consolePath, expect, seed, signedIn, tabRow, test } from "./fixtures";

const { hashbrown } = seed.projects;

test.use({ storageState: signedIn(seed.member), timezoneId: "UTC" });

const changepoints = (slug: string, search = "") =>
	`${consolePath(slug, "alerts/changepoints")}${search}`;
const changepointPage = (slug: string, changepoint: string) =>
	`${consolePath(slug, "alerts/changepoints")}/${changepoint}`;
const heading = (page: Page) => page.getByRole("heading", { level: 1 });
const table = (page: Page) => page.getByRole("table", { name: "Changepoints" });
const tabs = (page: Page) => page.getByRole("navigation", { name: "Alerts" });
const status = (page: Page, name: string) =>
	page.getByRole("radio", { name, exact: true });
/** A line as a control that acts on it alone names it. */
const line = (benchmark: string) => `${benchmark} n=0 Latency`;
const version = (number: number) =>
	`v${number} · ${hashOf(number).slice(0, 7)}`;
const pill = (page: Page) => page.locator(".rp-alerts");
/** The API's answer to the next change of one changepoint. */
const patched = (page: Page) =>
	page.waitForResponse(
		(response) =>
			response.request().method() === "PATCH" &&
			response.url().includes("/changepoints/"),
	);

// Kills an Alerts page without its Changepoints tab, a tab that does not
// lead to its list, and a project with no changepoint model that shows no
// list, or one that explains itself.
test("Alerts shows Changepoints beside Boundary Limits, and a project with none lists none", async ({
	page,
}) => {
	await page.goto(consolePath(hashbrown.slug, "alerts"));
	await expect(
		tabs(page).getByRole("link", { name: /^Boundary Limits \d+$/ }),
	).toHaveAttribute("aria-current", "page");
	await tabs(page).getByRole("link", { name: "Changepoints 0" }).click();

	await expect(page).toHaveURL(changepoints(hashbrown.slug));
	await expect(heading(page)).toHaveText("0 active");
	const empty = page.getByRole("heading", { level: 2 });
	await expect(empty).toHaveText("No changepoints");
	await expect(empty.locator("..")).toHaveText("No changepoints");
	await expect(
		tabs(page).getByRole("link", { name: "Changepoints 0" }),
	).toHaveAttribute("aria-current", "page");
	await expect(
		tabRow(page).getByRole("link", { name: /^Alerts/ }),
	).toHaveAttribute("aria-current", "page");
});

// Kills a list that leaves out a status, lists a step that moved apart from
// its successor, orders by anything but when each was confirmed, or filters
// nothing, and a page that leaves out its plot or the chain of its moves.
test("the Changepoints list shows each status, and a row opens its page, its plot, and the chain it moved along", async ({
	page,
	request,
}) => {
	const { project, changepoints: made } = await createChangepoints(request);
	await page.goto(changepoints(project.slug));

	await expect(heading(page)).toHaveText("2 active");
	await expect(
		page.getByText("1 dismissed · 1 silenced · 1 withdrawn", { exact: true }),
	).toBeVisible();
	await expect(
		tabs(page).getByRole("link", { name: "Changepoints 2" }),
	).toBeVisible();
	const rows = table(page).getByRole("row");
	await expect(rows).toHaveCount(3);
	await expect(
		rows
			.nth(1)
			.getByRole("link", { name: `${line("blake3")}, open the changepoint` }),
	).toBeVisible();
	await expect(rows.nth(1)).toContainText("Latency · main · ubuntu-latest");
	await expect(rows.nth(1)).toContainText(version(6));
	await expect(rows.nth(1)).toContainText("+20.0%");
	await expect(rows.nth(1)).toContainText("50.00 ns → 60.00 ns");
	await expect(
		rows
			.nth(2)
			.getByRole("link", { name: `${line("sha256")}, open the changepoint` }),
	).toBeVisible();

	await page.getByRole("button", { name: "branch any" }).click();
	await page.getByRole("menuitemradio", { name: "main" }).click();
	await expect(page).toHaveURL(/[?&]branch=[0-9a-f-]{36}/);
	await expect(rows).toHaveCount(3);

	await status(page, "Withdrawn").check();
	await expect(page).toHaveURL(/[?&]status=withdrawn/);
	await expect(rows).toHaveCount(2);
	await expect(rows.nth(1)).toContainText(version(7));
	await expect(rows.nth(1)).toContainText(/Withdrawn [A-Z][a-z]{2} \d+/);

	await status(page, "Active").check();
	await rows
		.nth(1)
		.getByRole("link", { name: `${line("blake3")}, open the changepoint` })
		.click();
	await expect(page).toHaveURL(changepointPage(project.slug, made.blake3));
	await expect(heading(page)).toHaveText("blake3 n=0");
	await expect(page.getByRole("figure")).toBeVisible();
	const facts = page.getByRole("region", { name: "The changepoint" });
	await expect(facts).toContainText(version(6));
	await expect(facts).toContainText("50.00 ns");
	await expect(facts).toContainText("60.00 ns");
	await expect(
		facts.getByRole("link", {
			name: /^changepoint · upper_boundary 0\.05 · max_sample_size 64 · significance 0\.001.*, open the threshold$/,
		}),
	).toBeVisible();
	const history = page.getByRole("region", { name: "History" });
	await expect(history).toContainText(/Confirmed [A-Z][a-z]{2} \d+/);
	await history.getByRole("link", { name: version(5) }).click();

	await expect(page).toHaveURL(changepointPage(project.slug, made.moved));
	await expect(pill(page)).toHaveText(/^Withdrawn [A-Z][a-z]{2} \d+$/);
	await expect(history.getByRole("link", { name: version(6) })).toHaveAttribute(
		"href",
		changepointPage(project.slug, made.blake3),
	);
});

// Kills a Dismiss, a Restore, or a Dismiss all that the API does not take, a
// count or a tab's count that does not follow, and a change on a page that
// the list does not show.
test("Dismiss, Restore, and Dismiss all change changepoints, and the counts follow", async ({
	page,
	request,
}) => {
	const { project } = await createChangepoints(request);
	await page.goto(changepoints(project.slug));
	// The project has no active alert, so the nav's count is its changepoints'.
	await expect(
		tabRow(page).getByRole("link", { name: "Alerts 2 active" }),
	).toBeVisible();

	// The page shows a change at once; leaving it waits for the API to take the change.
	const landed = patched(page);
	await table(page)
		.getByRole("button", {
			name: `Dismiss the changepoint on ${line("sha256")}`,
		})
		.click();
	await expect(table(page)).toContainText("Dismissed just now");
	await expect(heading(page)).toHaveText("1 active");
	await expect(
		tabs(page).getByRole("link", { name: "Changepoints 1" }),
	).toBeVisible();
	await expect(
		tabRow(page).getByRole("link", { name: "Alerts 1 active" }),
	).toBeVisible();
	expect((await landed).ok()).toBe(true);
	await page.reload();
	await expect(heading(page)).toHaveText("1 active");

	await status(page, "Dismissed").check();
	const restored = patched(page);
	await table(page)
		.getByRole("button", {
			name: `Restore the changepoint on ${line("sha256")}`,
		})
		.click();
	await expect(
		table(page).getByRole("button", {
			name: `Dismiss the changepoint on ${line("sha256")}`,
		}),
	).toBeVisible();
	expect((await restored).ok()).toBe(true);
	// Dismiss all leaves a changepoint changed in the second its list was read in.
	await nextSecond();
	await status(page, "Active").check();
	await expect(heading(page)).toHaveText("2 active");

	await table(page)
		.getByRole("link", { name: `${line("blake3")}, open the changepoint` })
		.click();
	// The list has a Dismiss of the same name, and stays up until the page is drawn.
	await expect(heading(page)).toHaveText("blake3 n=0");
	const dismissed = patched(page);
	await page
		.getByRole("button", {
			name: `Dismiss the changepoint on ${line("blake3")}`,
		})
		.click();
	await expect(pill(page)).toHaveText("Dismissed just now");
	expect((await dismissed).ok()).toBe(true);
	await page.getByRole("link", { name: "Changepoints", exact: true }).click();
	await expect(heading(page)).toHaveText("1 active");

	await page
		.getByRole("button", {
			name: "Dismiss all 1 active changepoints that match the filters",
		})
		.click();
	await page
		.getByRole("dialog", { name: "Dismiss 1 active changepoint?" })
		.getByRole("button", { name: "Dismiss 1 changepoint" })
		.click();
	await expect(heading(page)).toHaveText("0 active");
	await expect(
		page.getByRole("heading", { level: 2, name: "No changepoints" }),
	).toBeVisible();
	await expect(
		tabs(page).getByRole("link", { name: "Changepoints 0" }),
	).toBeVisible();
	await expect(
		tabRow(page).getByRole("link", { name: "Alerts", exact: true }),
	).toBeVisible();
	await status(page, "Dismissed").check();
	await expect(table(page).getByRole("row")).toHaveCount(4);
});

// Kills a Dismiss, a Restore, or a Dismiss all offered to a reader who cannot
// edit the project, on the list or on a changepoint's page.
test.describe("a reader who cannot edit", () => {
	test.use({ storageState: signedIn(seed.outsider) });

	test("sees the changepoints and changes none", async ({ page, request }) => {
		const { project, changepoints: made } = await createChangepoints(request);
		await page.goto(changepoints(project.slug));
		await expect(page.getByText("Read only", { exact: true })).toBeVisible();
		await expect(heading(page)).toHaveText("2 active");
		await expect(table(page).getByRole("row")).toHaveCount(3);
		await expect(
			page.getByRole("button", { name: /Dismiss|Restore/ }),
		).toHaveCount(0);

		await status(page, "Dismissed").check();
		await expect(table(page)).toContainText("Dismissed ");
		await expect(
			page.getByRole("button", { name: /Dismiss|Restore/ }),
		).toHaveCount(0);

		await page.goto(changepointPage(project.slug, made.sha256));
		await expect(pill(page)).toHaveText("Active");
		await expect(page.getByText("Read only", { exact: true })).toBeVisible();
		await expect(
			page.getByRole("button", { name: /the changepoint on/ }),
		).toHaveCount(0);
	});
});

// Kills a hand change offered on a changepoint that only the server changes,
// and one the API takes.
test("a silenced or a withdrawn changepoint offers no change, and the API refuses one", async ({
	page,
	request,
}) => {
	const { project, changepoints: made } = await createChangepoints(request);
	await page.goto(changepoints(project.slug, "?status=silenced"));
	await expect(table(page)).toContainText("Silenced: branch head replaced");
	await expect(table(page).getByRole("button")).toHaveCount(0);

	await page.goto(changepointPage(project.slug, made.withdrawn));
	await expect(pill(page)).toHaveText(/^Withdrawn /);
	await expect(
		page.getByRole("button", { name: /the changepoint on/ }),
	).toHaveCount(0);

	for (const changepoint of [made.silenced, made.withdrawn]) {
		const response = await request.fetch(
			`${seed.api_url}/v0/projects/${project.slug}/changepoints/${changepoint}`,
			{
				method: "PATCH",
				headers: { Authorization: `Bearer ${seed.member.key}` },
				data: { status: "dismissed" },
			},
		);
		expect(response.status()).toBe(400);
	}
});

// Kills a contrast or structure failure in either theme, on a list with rows
// no longer active.
test("Changepoints pass axe in both themes", async ({ page, request }) => {
	const { project } = await createChangepoints(request);
	await axeInBothThemes(
		page,
		changepoints(project.slug, "?status=dismissed"),
		async () => {
			await expect(table(page)).toContainText(/Dismissed [A-Z][a-z]{2} \d+/);
		},
	);
});

// Kills a contrast or structure failure in either theme, on a changepoint's
// page with its plot.
test("a changepoint passes axe in both themes", async ({ page, request }) => {
	const { project, changepoints: made } = await createChangepoints(request);
	await axeInBothThemes(
		page,
		changepointPage(project.slug, made.blake3),
		async () => {
			await expect(page.getByRole("figure")).toBeVisible();
			await expect(page.getByRole("region", { name: "History" })).toBeVisible();
		},
	);
});

test.describe("on a phone", () => {
	test.use({ viewport: { width: 390, height: 844 } });

	// Kills a list or a page wider than a phone.
	test("the list and a changepoint's page fit a phone's width", async ({
		page,
		request,
	}) => {
		const { project, changepoints: made } = await createChangepoints(request);
		for (const path of [
			changepoints(project.slug),
			changepointPage(project.slug, made.blake3),
		]) {
			await page.goto(path);
			await expect(heading(page)).toBeVisible();
			await expect(page.getByText(/Loading the changepoint/)).toHaveCount(0);
			const width = await page.evaluate(
				() => document.documentElement.scrollWidth,
			);
			expect(width).toBeLessThanOrEqual(390);
		}
	});
});
