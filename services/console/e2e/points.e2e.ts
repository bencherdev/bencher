import type { APIRequestContext, Page } from "@playwright/test";
import { lineKey } from "../src/next/query/line";
import { createProject, postReport } from "./api";
import { createChangepoints, hashOf } from "./changepoints";
import { dimensions, explore } from "./explore";
import {
	consolePath,
	expect,
	seed,
	signedIn,
	signedOut,
	test,
} from "./fixtures";
import { publicPath } from "./public";

test.use({ storageState: signedIn(seed.member), timezoneId: "UTC" });

const HOUR = 60 * 60 * 1000;

const points = (page: Page) => page.getByRole("radiogroup", { name: "Points" });
const changepointPage = (slug: string, changepoint: string) =>
	`${consolePath(slug, "alerts/changepoints")}/${changepoint}`;

/** The readout of the one line's plot, pinned by the keys at the report `steps` after its first. */
const readAt = async (page: Page, steps: number) => {
	await page.getByRole("group", { name: /^1 line,/ }).focus();
	await page.keyboard.press("Home");
	for (let step = 0; step < steps; step += 1) {
		await page.keyboard.press("ArrowRight");
	}
	return page.getByRole("figure").getByRole("status");
};

// Kills an Explore without the Points control, a choice the link does not
// keep, an Explore or a changepoint's page that draws each report whatever
// Points says, a glyph whose readout does not open its changepoint, and a
// changepoint page that opens in Reports or does not keep Reports in its link.
test("Explore and a changepoint's page draw and keep Points, and a glyph's readout opens its changepoint", async ({
	page,
	request,
}) => {
	const { project, changepoints } = await createChangepoints(request);
	const id = await dimensions(request, project.slug);
	const line = {
		branch: id.branch("main"),
		testbed: id.testbed("ubuntu-latest"),
		benchmark: id.benchmark("sha256"),
		parameters: { n: 0 },
		measure: id.measure("Latency"),
		metric: "value",
	};
	// Focused, so its readout reads its glyph as a click on its point would.
	await page.goto(
		explore(project.slug, {
			branches: [{ uuid: line.branch }],
			testbeds: [{ uuid: line.testbed }],
			benchmarks: [line.benchmark],
			measures: [line.measure],
			focus: lineKey(line),
		}),
	);
	await expect(page.getByRole("figure")).toHaveAccessibleName("1 line");
	await expect(
		points(page).getByRole("radio", { name: "Reports" }),
	).toBeChecked();
	// Version 7, the eighth report, first ran at 130 ns, then at 121 and 120 ns.
	await expect(await readAt(page, 7)).toContainText("130.00 ns");
	await points(page).getByText("Median").click();
	await expect(page).toHaveURL(/[?&]points=median(&|$)/);
	await page.reload();
	await expect(
		points(page).getByRole("radio", { name: "Median" }),
	).toBeChecked();
	await expect(await readAt(page, 7)).toContainText("121.00 ns");

	// sha256 steps at version 5, the sixth of the line's versions.
	const readout = await readAt(page, 5);
	await expect(readout).toContainText("v5");
	await expect(readout).toContainText("100.00 ns → 130.00 ns");
	await expect(readout).toContainText("Active");
	await readout.getByRole("link", { name: /^Changepoint: / }).click();

	await expect(page).toHaveURL(
		changepointPage(project.slug, changepoints.sha256),
	);
	await expect(
		points(page).getByRole("radio", { name: "Median" }),
	).toBeChecked();
	await expect(await readAt(page, 7)).toContainText("121.00 ns");
	await points(page).getByText("Reports").click();
	await expect(page).toHaveURL(
		`${changepointPage(project.slug, changepoints.sha256)}?points=reports`,
	);
	await page.reload();
	await expect(
		points(page).getByRole("radio", { name: "Reports" }),
	).toBeChecked();
	await expect(await readAt(page, 7)).toContainText("130.00 ns");
	await page.goBack();
	await expect(
		points(page).getByRole("radio", { name: "Median" }),
	).toBeChecked();
});

/**
 * A project of one line that reported in the last two days: its first version
 * at 10 ns, then its second three times, at 40, 21, and 20 ns, so its median
 * there, 21 ns, is neither its first value, its last, nor its mean. The API
 * reaches back three months from its own clock for a reader who is not signed
 * in.
 */
const repeatedVersion = async (request: APIRequestContext) => {
	const project = await createProject(request);
	for (const [hoursAgo, version, value] of [
		[48, 1, 10],
		[24, 2, 40],
		[23, 2, 21],
		[22, 2, 20],
	] as const) {
		await postReport(request, project.slug, {
			hash: hashOf(version),
			start: new Date(Date.now() - hoursAgo * HOUR).toISOString(),
			results: {
				hash: [{ parameters: { size: 1 }, measures: { latency: { value } } }],
			},
		});
	}
	const id = await dimensions(request, project.slug);
	const search = `?${new URLSearchParams({
		branches: id.branch("main"),
		testbeds: id.testbed("ubuntu-latest"),
		benchmarks: id.benchmark("hash"),
		measures: id.measure("Latency"),
	})}`;
	return { project, search };
};

test.describe("the public plot", () => {
	test.use({ storageState: signedOut, freezeClock: false });

	// Kills a public plot without the Points control, a choice its link does
	// not keep, and a public plot that draws each report whatever Points says.
	test("draws and keeps Points in its link", async ({ page, request }) => {
		const { project, search } = await repeatedVersion(request);
		await page.goto(publicPath(project.slug, search));
		await expect(page.getByRole("figure")).toHaveAccessibleName("1 line");
		await expect(
			points(page).getByRole("radio", { name: "Reports" }),
		).toBeChecked();
		await expect(await readAt(page, 1)).toContainText("40.00 ns");
		await points(page).getByText("Median").click();
		await expect(page).toHaveURL(/[?&]points=median(&|$)/);
		await expect(await readAt(page, 1)).toContainText("21.00 ns");
		await page.reload();
		await expect(
			points(page).getByRole("radio", { name: "Median" }),
		).toBeChecked();
		await expect(await readAt(page, 1)).toContainText("21.00 ns");
	});
});
