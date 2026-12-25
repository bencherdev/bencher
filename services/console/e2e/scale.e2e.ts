import type { APIRequestContext, Page } from "@playwright/test";
import { createProject, send } from "./api";
import { axeInBothThemes } from "./axe";
import { consolePath, expect, seed, signedIn, test } from "./fixtures";
import type { JsonAlert, JsonMeasure, JsonReport } from "../src/types/bencher";

test.use({ storageState: signedIn(seed.member) });

const BITS = "bits / second (b/s)";

/** A project whose Bandwidth went from 800 Mb/s to 1.2 Gb/s, over its limit of 1 Gb/s, in the report returned. */
const bandwidthProject = async (request: APIRequestContext) => {
	const { slug } = await createProject(request);
	const post = <T>(path: string, body: unknown) =>
		send<T>(
			request,
			"POST",
			`/v0/projects/${slug}/${path}`,
			seed.member.key,
			body,
		);
	await post("measures", { name: "Bandwidth", slug: "bandwidth", units: BITS });
	const run = (minutes: number, value: number) => {
		const start = Date.parse(seed.now) - minutes * 60 * 1_000;
		return post<JsonReport>("reports", {
			branch: "main",
			testbed: "ubuntu-latest",
			start_time: new Date(start).toISOString(),
			end_time: new Date(start + 60_000).toISOString(),
			results: [
				JSON.stringify({
					iperf: [{ parameters: {}, measures: { bandwidth: { value } } }],
				}),
			],
			settings: { adapter: "json" },
			thresholds: {
				models: [
					{
						measure: "bandwidth",
						metric: "value",
						model: { test: "static", upper_boundary: 1e9 },
					},
				],
			},
		});
	};
	await run(120, 8e8);
	const report = await run(60, 1.2e9);
	return { slug, report };
};

// Kills a page that prints a measure in the default of its units, `1.20 Gb/s`,
// or in none, once its owner has given it steps of its own.
test("a measure's changed scale prints on its report, its alert, and its plot", async ({
	page,
	request,
}) => {
	const { slug, report } = await bandwidthProject(request);
	await send(
		request,
		"PATCH",
		`/v0/projects/${slug}/measures/bandwidth`,
		seed.member.key,
		{
			scale: [
				{ factor: 8, units: "bytes / second (B/s)" },
				{ factor: 8e6, units: "megabytes / second (MB/s)" },
			],
		},
	);
	const text = (words: string) => page.getByText(words, { exact: true });

	await page.goto(consolePath(slug, `reports/${report.uuid}`));
	await expect(text("150.00 MB/s")).toBeVisible();
	await expect(text("125.00 MB/s")).toBeVisible();

	const alerts = await request.get(
		`${seed.api_url}/v0/projects/${slug}/alerts`,
		{ headers: { Authorization: `Bearer ${seed.member.key}` } },
	);
	const [alert] = (await alerts.json()) as JsonAlert[];
	await page.goto(consolePath(slug, `alerts/${alert?.uuid}`));
	// The plot's readout prints the value too, once it draws.
	const facts = page.getByRole("region", { name: "The alert" });
	await expect(facts.getByText("150.00 MB/s", { exact: true })).toBeVisible();
	await expect(facts.getByText("125.00 MB/s", { exact: true })).toBeVisible();
	await expect(text("Bandwidth, MB/s")).toBeVisible();

	await page.getByRole("link", { name: /^Open in Explore: / }).click();
	await expect(page).toHaveURL(/\/explore\?/);
	await expect(text("Bandwidth, MB/s")).toBeVisible();
});

const step = (page: Page, factor: string) =>
	page.getByRole("group", { name: `Step ${factor}`, exact: true });

/** Resolves once the API has taken a change of the measure. */
const changed = (page: Page) =>
	page.waitForResponse(
		(response) =>
			response.request().method() === "PATCH" &&
			/\/measures\//.test(response.url()) &&
			response.ok(),
	);

// Kills a step the page keeps to itself or sends as the API refuses, one lost when the press that
// leaves its row leaves the page, a page that shows its old steps on the way back, and a Use
// default that leaves the values in the steps it took away.
test("a step changed on a measure's page prints on its report and its plot, until Use default", async ({
	page,
	request,
}) => {
	const { slug, report } = await bandwidthProject(request);
	const text = (words: string) => page.getByText(words, { exact: true });
	const measurePath = consolePath(slug, "measures/bandwidth");
	const reportPath = consolePath(slug, `reports/${report.uuid}`);
	await page.goto(reportPath);
	await expect(text("1.20 Gb/s")).toBeVisible();

	await page.goto(measurePath);
	const gigabits = step(page, "1,000,000,000");
	await gigabits
		.getByRole("textbox", { name: "Units" })
		.fill("megabytes / second (MB/s)");
	await gigabits.getByRole("textbox", { name: "Factor" }).fill("8000000");
	const saved = changed(page);
	await page
		.getByRole("link", { name: "Measures", exact: true })
		.last()
		.click();
	await saved;
	await expect(page.getByRole("table", { name: /measures$/ })).toBeVisible();
	await page.goBack();
	await expect(
		step(page, "8,000,000").getByRole("textbox", { name: "Units" }),
	).toHaveValue("megabytes / second (MB/s)");

	await page.goto(reportPath);
	await expect(text("150.00 MB/s")).toBeVisible();
	await expect(text("125.00 MB/s")).toBeVisible();
	await page
		.getByRole("link", { name: /Open in Explore/ })
		.first()
		.click();
	await expect(page).toHaveURL(/\/explore\?/);
	await expect(text("Bandwidth, MB/s")).toBeVisible();

	await page.goto(measurePath);
	const defaulted = changed(page);
	await page.getByRole("button", { name: "Use default" }).click();
	await expect(step(page, "1,000,000,000")).toBeVisible();
	await expect(step(page, "8,000,000")).toHaveCount(0);
	await defaulted;
	await page.goto(reportPath);
	await expect(text("1.20 Gb/s")).toBeVisible();
});

// Kills a change lost when the press that leaves its row follows a link out of the app.
test("a step changed as a link leaves the app is saved", async ({
	page,
	request,
}) => {
	const { slug } = await createProject(request);
	await send(
		request,
		"POST",
		`/v0/projects/${slug}/measures`,
		seed.member.key,
		{
			name: "Bandwidth",
			slug: "bandwidth",
			units: BITS,
		},
	);
	await page.goto(consolePath(slug, "measures/bandwidth"));
	await step(page, "1,000").getByRole("textbox", { name: "Factor" }).fill("8");
	await page.getByRole("link", { name: "Docs", exact: true }).click();
	await expect(page).toHaveURL(/\/docs\//);
	await expect
		.poll(async () => {
			const measure = await request.get(
				`${seed.api_url}/v0/projects/${slug}/measures/bandwidth`,
				{ headers: { Authorization: `Bearer ${seed.member.key}` } },
			);
			return ((await measure.json()) as JsonMeasure).scale?.[0]?.factor;
		})
		.toBe(8);
});

test.describe("as a reader who is a member of nothing", () => {
	test.use({ storageState: signedIn(seed.outsider) });

	// Kills a control the API would refuse a reader, and a reader who sees no scale.
	test("a measure's page shows its steps and no control", async ({ page }) => {
		await page.goto(
			consolePath(seed.projects.hashbrown.slug, "measures/latency"),
		);
		const units = page.getByRole("region", { name: "Units" });
		await expect(units).toContainText(/1,000\s*ns\s*microseconds \(µs\)/);
		await expect(units.getByRole("textbox")).toHaveCount(0);
		await expect(units.getByRole("button")).toHaveCount(0);
	});
});

// Kills a contrast, a name, or a target that fails only among the page's own styles.
test("a measure's page passes axe in both themes", async ({ page }) => {
	await axeInBothThemes(
		page,
		consolePath(seed.projects.hashbrown.slug, "measures/latency"),
		async () => {
			await expect(step(page, "1,000")).toBeVisible();
		},
	);
});
