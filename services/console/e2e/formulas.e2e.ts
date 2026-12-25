import type { APIRequestContext, Page } from "@playwright/test";
import type { JsonMeasure } from "../src/types/bencher";
import { decodeQuery, encodeQuery } from "../src/next/query/query";
import { createProject, listPlots, postReport } from "./api";
import { axeInBothThemes } from "./axe";
import { dimensions, explore } from "./explore";
import {
	consolePath,
	expect,
	seed,
	signedIn,
	signedOut,
	test,
} from "./fixtures";
import { DAY, embedLink, publicPath } from "./public";

const { iterations } = seed.projects;
/** The seed's pin of the iterations project's latency and the rate a formula calculates from it. */
const PIN = "blake3, Latency and Hash rate on main";

const plot = (page: Page) => page.getByRole("figure");
const measures = (page: Page) => page.getByRole("group", { name: "Measures" });
const row = (page: Page) => page.getByRole("group", { name: "Formula" });
const field = (page: Page, name: "Formula" | "Units") =>
	row(page).getByRole("combobox", { name });
/** `New formula` of the add menu, with `text` in its search. */
const newFormula = async (page: Page, text = "") => {
	await measures(page).getByRole("button", { name: "Add measure" }).click();
	await page.getByRole("searchbox").fill(text);
	await page.getByRole("menuitem", { name: "New formula" }).click();
	await expect(field(page, "Formula")).toBeFocused();
};
const query = (page: Page) => decodeQuery(new URL(page.url()).search);

const rateOf = (latency: string) => ({
	expression: "(1e9 + 0) * input_bytes / latency",
	name: "Hash rate",
	units: "bytes / second (B/s)",
	variables: {
		input_bytes: { parameter: "input_bytes" },
		latency: { measure: latency },
	},
});

/** A project whose `benchmark` ran at 2 sizes on each of `starts`, and Explore's query of its rate. */
const hashed = async (
	request: APIRequestContext,
	starts: string[],
	benchmark = "hash",
) => {
	const project = await createProject(request);
	for (const start of starts) {
		await postReport(request, project.slug, {
			start,
			results: {
				[benchmark]: [
					{
						parameters: { input_bytes: 1024 },
						measures: { latency: { value: 512 } },
					},
					{
						parameters: { input_bytes: 4096 },
						measures: { latency: { value: 1024 } },
					},
				],
			},
		});
	}
	const id = await dimensions(request, project.slug);
	const latency = id.measure("Latency");
	return {
		project,
		latency,
		rate: rateOf(latency),
		query: {
			branches: [{ uuid: id.branch("main") }],
			testbeds: [{ uuid: id.testbed("ubuntu-latest") }],
			benchmarks: [id.benchmark(benchmark)],
		},
	};
};
const STARTS = ["2026-09-10T00:00:00Z", "2026-09-11T00:00:00Z"];

test.describe("a member", () => {
	test.use({ storageState: signedIn(seed.member), timezoneId: "UTC" });

	// Kills a saved formula that draws no line on Plots or in Explore, opens as a
	// changed pin, or reads out a threshold it cannot have.
	test("a pinned formula draws on Plots and opens in Explore as it was saved", async ({
		page,
	}) => {
		await page.goto(consolePath(iterations.slug, "plots"));
		const tile = page.getByRole("region", { name: PIN, exact: true });
		await expect(tile.getByRole("figure")).toHaveAccessibleName(
			"2 lines over 4w",
		);
		await expect(
			tile.getByRole("group", { name: "2 lines, Latency and Hash rate" }),
		).toBeVisible();

		await tile.getByRole("link", { name: "Open" }).click();
		await expect(plot(page)).toHaveAccessibleName("2 lines");
		await expect(measures(page)).toContainText("Hash ratebytes / second (B/s)");
		await expect(page.getByText("Unsaved changes")).toHaveCount(0);
		await page.getByRole("button", { name: "Focus line of Hash rate" }).click();
		await page.getByRole("group", { name: /^2 lines, / }).focus();
		await page.keyboard.press("End");
		const readout = plot(page).getByRole("status");
		// 65,536 bytes in each of the newest run's 18.68, 25.30, and 20.43 ns.
		for (const rate of ["3.51 TB/s", "2.59 TB/s", "3.21 TB/s"]) {
			await expect(readout).toContainText(rate);
		}
		await expect(readout).not.toContainText("threshold");
	});

	// Kills a formula lost or moved by the link, by Pin, or by the API; a hidden
	// derived line shown again by a reload; and a `+` read as a space on the way.
	test("a link's formula draws, hides, and pins in its place", async ({
		page,
		request,
	}) => {
		const {
			project,
			latency,
			rate,
			query: lines,
		} = await hashed(request, STARTS);
		await page.goto(
			explore(project.slug, { ...lines, measures: [rate, latency] }),
		);
		await expect(plot(page)).toHaveAccessibleName("4 lines");
		await expect(
			page.getByRole("group", { name: "4 lines, Hash rate and Latency" }),
		).toBeVisible();
		await expect(measures(page)).toContainText("two y axes");
		await page
			.getByRole("button", { name: "4096 Hash rate: hide its line" })
			.click();
		const shown = page.getByRole("button", {
			name: "4096 Hash rate: show its line",
		});
		await expect(shown).toBeVisible();
		await page.reload();
		await expect(shown).toBeVisible();
		expect(query(page).measures).toEqual([rate, latency]);

		await page.getByRole("button", { name: "Pin to Plots" }).click();
		await expect(
			page.getByRole("heading", {
				level: 1,
				name: "hash, Hash rate and Latency on main",
			}),
		).toBeVisible();
		await expect(page.getByText("Unsaved changes")).toHaveCount(0);
		await expect(shown).toBeVisible();
		const [pin] = await listPlots(request, project.slug);
		expect(pin?.formulas).toEqual([
			rate,
			{ expression: "m", variables: { m: { measure: latency } } },
		]);
		expect(pin?.hidden).toHaveLength(1);
	});

	// Kills a formula removed from the box that Save keeps on the pin, a change of
	// formulas that marks nothing, and a formula of its own that cannot draw.
	test("removing a column marks the pin, and Save and Save as new write what is left", async ({
		page,
		request,
	}) => {
		const {
			project,
			latency,
			rate,
			query: lines,
		} = await hashed(request, STARTS);
		await page.goto(
			explore(project.slug, { ...lines, measures: [latency, rate] }),
		);
		await page.getByRole("button", { name: "Pin to Plots" }).click();
		// Back goes to the pin, which an edit made before it is one would not.
		await expect(page.getByText('Pinned "')).toBeVisible();
		await measures(page)
			.getByRole("button", { name: "Remove measure Latency" })
			.click();
		await expect(page.getByText("Unsaved changes")).toBeVisible();
		await expect(
			page.getByRole("group", { name: "2 lines, Hash rate" }),
		).toBeVisible();
		await page.getByRole("button", { name: "Save", exact: true }).click();
		await expect(page.getByText("Unsaved changes")).toHaveCount(0);
		const saved = async () =>
			(await listPlots(request, project.slug)).map(({ formulas }) => formulas);
		expect(await saved()).toEqual([[rate]]);

		await page.goBack();
		await expect(plot(page)).toHaveAccessibleName("4 lines");
		await page.getByRole("button", { name: "Save as new" }).click();
		await expect(page.getByText('Saved as new "')).toBeVisible();
		expect(await saved()).toEqual([
			[{ expression: "m", variables: { m: { measure: latency } } }, rate],
			[rate],
		]);
	});

	// Kills an Undo that loses a formula or its place, and one that does not say
	// why a plot of a deleted measure stays unpinned.
	test("Undo pins an unpinned formula again in its place, or says its measure is gone", async ({
		allowErrors,
		page,
		request,
	}) => {
		allowErrors(/^404 POST \/api\/v0\/projects\/[^/]+\/plots$/);
		const {
			project,
			latency,
			rate,
			query: lines,
		} = await hashed(request, STARTS);
		const headers = { Authorization: `Bearer ${seed.member.key}` };
		const at = `${seed.api_url}/v0/projects/${project.slug}`;
		const spare = (await (
			await request.post(`${at}/measures`, {
				headers,
				data: { name: "Spare", units: "spares" },
			})
		).json()) as JsonMeasure;
		const ratio = {
			expression: "latency / spare",
			units: "unitless",
			variables: {
				latency: { measure: latency },
				spare: { measure: spare.uuid },
			},
		};
		await page.goto(
			explore(project.slug, { ...lines, measures: [rate, latency, ratio] }),
		);
		await page.getByRole("button", { name: "Pin to Plots" }).click();
		await expect(page.getByText('Pinned "')).toBeVisible();
		const title = "hash, Hash rate and Latency on main";
		const formulas = async () =>
			(await listPlots(request, project.slug)).map(({ formulas }) => formulas);
		const [before] = await formulas();

		await page.goto(consolePath(project.slug, "plots"));
		const unpinAndUndo = async () => {
			await page.getByRole("button", { name: `More for ${title}` }).click();
			await page.getByRole("menuitem", { name: "Unpin" }).click();
			await expect(page.getByText(`Unpinned "${title}"`)).toBeVisible();
			await page.getByRole("button", { name: "Undo" }).click();
		};
		await unpinAndUndo();
		await expect(page.getByRole("region", { name: title })).toBeVisible();
		await expect.poll(formulas).toEqual([before]);

		const deleted = await request.delete(`${at}/measures/${spare.uuid}`, {
			headers,
		});
		expect(deleted.ok()).toBe(true);
		await page.reload();
		await unpinAndUndo();
		await expect(page.getByRole("alert")).toHaveText(
			"Bencher did not pin the plot again: a measure is gone",
		);
		expect(await formulas()).toEqual([]);
	});

	// Kills an editor whose names, metrics, or units the API does not take, one
	// whose parser loads with the page, and a pin that opens as another formula
	// than was typed.
	test("a latency plotted becomes a named throughput, which is pinned, opened again, and edited", async ({
		page,
		request,
	}) => {
		const { project, latency, query: lines } = await hashed(request, STARTS);
		const loaded: string[] = [];
		page.on("request", (sent) => {
			if (sent.url().endsWith(".wasm")) {
				loaded.push(sent.url());
			}
		});
		await page.goto(
			explore(project.slug, {
				...lines,
				measures: [latency],
				metrics: ["value"],
			}),
		);
		await expect(plot(page)).toHaveAccessibleName("2 lines");
		await expect(
			page.getByRole("button", { name: "Pin to Plots" }),
		).toBeEnabled();
		expect(loaded).toEqual([]);

		await newFormula(page);
		expect(loaded).toHaveLength(1);
		await page.keyboard.type("1e9 * inp");
		await expect(row(page).getByRole("option")).toHaveText(/^input_bytes=/);
		await page.keyboard.press("Enter");
		await page.keyboard.type(" / lat");
		await expect(row(page).getByRole("option")).toHaveText(/^Latency/);
		await page.keyboard.press("Enter");
		await expect(plot(page)).toHaveAccessibleName("4 lines");
		await expect(row(page).getByText("2 lines")).toBeVisible();
		await row(page).getByRole("textbox", { name: "Name" }).fill("Throughput");
		await field(page, "Units").click();
		await page.keyboard.type("bytes / sec");
		await row(page)
			.getByRole("option", { name: "bytes / second (B/s)" })
			.click();
		await row(page).getByRole("button", { name: "Done" }).click();
		await expect(
			page.getByRole("group", { name: "4 lines, Latency and Throughput" }),
		).toBeVisible();
		const throughput = {
			expression: "1e9 * input_bytes / latency",
			name: "Throughput",
			units: "bytes / second (B/s)",
			variables: {
				input_bytes: { parameter: "input_bytes" },
				latency: { measure: latency },
			},
		};
		expect(query(page).measures).toEqual([latency, throughput]);

		await page.getByRole("button", { name: "Pin to Plots" }).click();
		await expect(page.getByText('Pinned "')).toBeVisible();
		await page.goto(consolePath(project.slug, "plots"));
		await page.getByRole("link", { name: /^Open hash, / }).click();
		const value = measures(page).getByRole("button", {
			name: "Throughput, edit the formula",
		});
		await value.click();
		await expect(field(page, "Formula")).toHaveValue(throughput.expression);
		await expect(page.getByText("Unsaved changes")).toBeHidden();
		await field(page, "Formula").fill("1e6 * input_bytes / latency");
		await expect(page.getByText("Unsaved changes")).toBeVisible();
		await page.getByRole("button", { name: "Save", exact: true }).click();
		await expect(page.getByText("Unsaved changes")).toBeHidden();
		const [pin] = await listPlots(request, project.slug);
		expect(pin?.formulas[1]).toEqual({
			...throughput,
			expression: "1e6 * input_bytes / latency",
		});
		await field(page, "Formula").press("Escape");
		await expect(value).toBeFocused();
		await expect(plot(page)).toHaveAccessibleName("4 lines");
	});

	// Kills a Back that leaves a formula open whose place on the plot is gone, or
	// that goes through each pause of the typing.
	test("Back takes an editing session away in 1 step, and closes the formula", async ({
		page,
		request,
	}) => {
		const { project, latency, query: lines } = await hashed(request, STARTS);
		await page.goto(explore(project.slug, { ...lines, measures: [latency] }));
		await newFormula(page, "1e9 / latency");
		await expect(plot(page)).toHaveAccessibleName("4 lines");
		await field(page, "Formula").fill("2e9 / latency");
		await expect
			.poll(() => query(page).measures[1])
			.toMatchObject({ expression: "2e9 / latency" });
		await page.goBack();
		await expect(row(page)).toHaveCount(0);
		await expect(plot(page)).toHaveAccessibleName("2 lines");
		expect(query(page).measures).toEqual([latency]);
		await page.goForward();
		await expect(plot(page)).toHaveAccessibleName("4 lines");
		await expect(row(page)).toHaveCount(0);
	});

	// Kills a formula left open over the plot that Forward brings back, which
	// typing in it would then change.
	test("Forward to the plot last shown closes a formula opened since", async ({
		page,
		request,
	}) => {
		const { project, latency, query: lines } = await hashed(request, STARTS);
		await page.goto(explore(project.slug, { ...lines, measures: [latency] }));
		await newFormula(page, "1e9 / latency");
		await row(page).getByRole("button", { name: "Done" }).click();
		await expect(plot(page)).toHaveAccessibleName("4 lines");
		await page.goBack();
		await expect(plot(page)).toHaveAccessibleName("2 lines");
		await newFormula(page);
		await page.goForward();
		await expect(row(page)).toHaveCount(0);
		await expect(plot(page)).toHaveAccessibleName("4 lines");
		await expect(measures(page)).toContainText("1e9 / latency");
	});

	// Kills a formula nobody touched left open over blank Explore, by the tab or
	// by a pick in the start lists.
	test("a formula closes as the Explore tab or a start list brings another plot", async ({
		page,
		request,
	}) => {
		const {
			project,
			latency,
			rate,
			query: lines,
		} = await hashed(request, STARTS);
		await page.goto(
			explore(project.slug, { ...lines, measures: [latency, rate] }),
		);
		await measures(page)
			.getByRole("button", { name: "Hash rate, edit the formula" })
			.click();
		await expect(field(page, "Formula")).toBeFocused();
		await page.getByRole("link", { name: "Explore", exact: true }).click();
		const runs = page.getByRole("region", { name: "Latest runs" });
		await expect(runs).toBeVisible();
		await expect(row(page)).toHaveCount(0);
		await expect(measures(page)).not.toContainText("Hash rate");

		await newFormula(page);
		await runs
			.getByRole("button", { name: /^main, run / })
			.first()
			.click();
		await runs.getByRole("button", { name: /^1 main · / }).click();
		await page.getByRole("menuitem", { name: "hash", exact: true }).click();
		await expect(plot(page)).toHaveAccessibleName("2 lines");
		await expect(row(page)).toHaveCount(0);
	});

	// Kills an editor that breaks or says nothing when its code or its parser does
	// not arrive, one that never asks for either again, and a message that outlives
	// the failure.
	test("an editor that did not load says so, and loads on the next press", async ({
		allowErrors,
		page,
		request,
	}) => {
		allowErrors(
			/Failed to load resource|ERR_FAILED|WebAssembly|dynamically imported/,
		);
		const { project, latency, query: lines } = await hashed(request, STARTS);
		await page.goto(explore(project.slug, { ...lines, measures: [latency] }));
		await expect(plot(page)).toHaveAccessibleName("2 lines");
		const alert = page.getByRole("alert");
		for (const file of ["**/*.js", "**/*.wasm"]) {
			let asked = 0;
			await page.route(file, (route) => {
				asked += 1;
				return route.abort();
			});
			await measures(page).getByRole("button", { name: "Add measure" }).click();
			await page.getByRole("menuitem", { name: "New formula" }).click();
			await expect(alert).toHaveText("The formula editor did not load");
			expect(asked).toBeGreaterThan(0);
			await page.unroute(file);
		}
		await newFormula(page);
		await expect(alert).toHaveCount(0);
	});

	// Kills a row, a menu, or a formula's value that a reader of either theme or
	// on a phone cannot use.
	test("axe finds nothing with a formula open", async ({ page, request }) => {
		const {
			project,
			latency,
			rate,
			query: lines,
		} = await hashed(request, STARTS);
		await axeInBothThemes(
			page,
			explore(project.slug, { ...lines, measures: [latency, rate] }),
			async () => {
				await expect(field(page, "Formula")).toBeVisible();
				await expect(row(page).getByText("2 lines")).toBeVisible();
			},
			async () => {
				if (page.viewportSize()?.width === 390) {
					await page.getByRole("button", { name: /^measures / }).click();
				}
				await measures(page)
					.getByRole("button", { name: "Hash rate, edit the formula" })
					.click();
			},
		);
	});

	// Kills a page that drops or repairs a formula the API refuses, which draws a
	// plot the link did not ask for, or that breaks on one that is not JSON.
	test("a formula that does not parse is refused, and one that is not JSON is dropped", async ({
		allowErrors,
		page,
		request,
	}) => {
		allowErrors(/^400 GET \/api\/v0\/console\/projects\/[^/]+\/perf\?/);
		const {
			project,
			latency,
			rate,
			query: lines,
		} = await hashed(request, STARTS);
		await page.goto(
			explore(project.slug, {
				...lines,
				measures: [{ ...rate, expression: "1e9 / latency +" }],
			}),
		);
		await expect(page.getByText("The API refused this query")).toBeVisible();
		await page.goto(
			`${explore(project.slug, { ...lines, measures: [latency] })}&formulas={"expression":`,
		);
		await expect(plot(page)).toHaveAccessibleName("2 lines");
		expect(query(page).measures).toEqual([latency]);
	});

	test.describe("narrow", () => {
		test.use({ viewport: { width: 390, height: 844 } });

		// Kills a chip or a sheet that leaves a formula out on a phone.
		test("the measures chip and its sheet name a formula", async ({ page }) => {
			await page.goto(consolePath(iterations.slug, "plots"));
			await page.getByRole("link", { name: `Open ${PIN} in Explore` }).click();
			const chip = page.getByRole("button", { name: /^measures / });
			await expect(chip).toHaveText("measures Latency, Hash rate");
			await chip.click();
			await expect(
				page
					.getByRole("dialog", { name: "Query" })
					.getByRole("button", { name: "Remove formula Hash rate" }),
			).toBeVisible();
		});

		// Kills a sheet that leaves no room for the row, or whose Done loses the
		// formula typed in it.
		test("a formula is typed in the sheet, and its Done draws it", async ({
			page,
			request,
		}) => {
			const { project, latency, query: lines } = await hashed(request, STARTS);
			await page.goto(explore(project.slug, { ...lines, measures: [latency] }));
			const chip = page.getByRole("button", { name: /^measures / });
			await chip.click();
			await newFormula(page, "1e9 / latency");
			await expect(field(page, "Formula")).toBeInViewport({ ratio: 1 });
			await page
				.getByRole("dialog", { name: "Query" })
				.getByRole("button", { name: "Done" })
				.click();
			await expect(plot(page)).toHaveAccessibleName("4 lines");
			await expect(chip).toHaveText("measures Latency, 1e9 / latency");
			await expect(chip).toBeFocused();
		});

		// Kills an expression cut by its head on the chip, which would keep only
		// what follows its last division.
		test("the measures chip cuts a long expression at its end", async ({
			page,
			request,
		}) => {
			const {
				project,
				rate,
				query: lines,
			} = await hashed(request, STARTS, `${"my_crate::".repeat(20)}hash`);
			const { name: _name, ...unnamed } = rate;
			const expression = `(${"input_bytes + ".repeat(8)}1) / latency`;
			await page.goto(
				explore(project.slug, {
					...lines,
					measures: [{ ...unnamed, expression }],
				}),
			);
			const chip = (dimension: string) =>
				page
					.getByRole("button", { name: new RegExp(`^${dimension} `) })
					.locator(".ui-trunc");
			// Every cut is measured at once, so the measures' is too once a path's end shows.
			await expect(chip("benchmarks")).toHaveAttribute("data-tail", "hash");
			await expect(chip("measures")).toHaveText(expression);
			const spare = await chip("measures").evaluate((value) => {
				const text = document.createRange();
				text.selectNodeContents(value);
				return (
					value.getBoundingClientRect().width -
					text.getBoundingClientRect().width
				);
			});
			expect(spare).toBeLessThan(0);
			await expect(chip("measures")).not.toHaveAttribute("data-tail");
		});
	});
});

test.describe("signed out", () => {
	// The API reads back three months from its own clock for a reader who is not signed in.
	test.use({ storageState: signedOut, freezeClock: false });

	// Kills a public page or an embed that draws no derived line, or a public page
	// that does not show what the line is calculated by.
	test("the public plot and the embed draw a formula, and the public plot shows its expression", async ({
		page,
		request,
	}) => {
		const {
			project,
			rate,
			query: lines,
		} = await hashed(
			request,
			[2, 1].map((days) => new Date(Date.now() - days * DAY).toISOString()),
		);
		const search = encodeQuery({
			...decodeQuery(""),
			...lines,
			measures: [rate],
		});
		await page.goto(publicPath(project.slug, search));
		await expect(
			page.getByRole("group", { name: "2 lines, Hash rate" }),
		).toBeVisible();
		await page.getByRole("button", { name: "Show query" }).click();
		await expect(measures(page)).toContainText(
			`Hash ratebytes / second (B/s)${rate.expression}`,
		);

		await page.goto(embedLink(project.slug, search));
		await expect(
			page.getByRole("group", { name: "2 lines, Hash rate" }),
		).toBeVisible();
	});
});
