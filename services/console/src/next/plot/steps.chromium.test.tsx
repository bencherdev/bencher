import "@bencherdev/ui/styles.css";
import "./plot.css";
import { THEME_ATTRIBUTE } from "@bencherdev/ui/ThemeToggle";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { page } from "vitest/browser";
import type { MeasureBetter } from "../../types/bencher";
import Plot, { type PlotAlerts, type PlotChangepoints } from "./Plot";
import { middle, near, pixelAt, rowsOf, settle, tokenRgb } from "./pixels";
import { DAY, START, testData, testLine } from "./testing";
import type { PlotChangepoint, PlotData, PlotLine, PlotPoints } from "./types";

let dispose: (() => void) | undefined;

afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
	document.documentElement.removeAttribute(THEME_ATTRIBUTE);
});

beforeEach(async () => {
	await page.viewport(1280, 900);
	document.documentElement.setAttribute(THEME_ATTRIBUTE, "dark");
	// Park the pointer where no plot will mount, so nothing under it is hovered.
	const park = document.createElement("div");
	park.style.cssText =
		"position: fixed; right: 0; bottom: 0; width: 4px; height: 4px";
	document.body.append(park);
	await page.elementLocator(park).hover();
	park.remove();
});

const mount = (props: {
	data: PlotData;
	points?: PlotPoints;
	changepoints?: PlotChangepoints;
	alerts?: PlotAlerts;
	note?: string;
	focused?: string;
	hidden?: string[];
}) => {
	const root = document.createElement("div");
	root.style.width = "900px";
	document.body.append(root);
	const [points, setPoints] = createSignal<PlotPoints | undefined>(
		props.points,
	);
	const [changepoints, setChangepoints] = createSignal(props.changepoints);
	dispose = render(
		() => (
			<Plot
				data={props.data}
				hidden={props.hidden ?? []}
				focused={props.focused}
				onHiddenChange={() => {}}
				onFocusChange={() => {}}
				points={points()}
				changepoints={changepoints()}
				alerts={props.alerts}
				note={props.note}
			/>
		),
		root,
	);
	return {
		setPoints,
		setChangepoints: (next: PlotChangepoints) => setChangepoints(() => next),
	};
};

/** The plot area, its canvas, and its box on the page. */
const plotArea = async () => {
	const area = page.getByRole("group", { name: /lines?,/ });
	await expect.element(area).toBeInTheDocument();
	const over = area.element() as HTMLElement;
	const canvas = over.parentElement?.querySelector("canvas");
	if (!canvas) {
		throw new Error("The plot area has no canvas");
	}
	return { over, canvas, box: over.getBoundingClientRect() };
};

const changepoint = (
	status: PlotChangepoint["status"] = "active",
): PlotChangepoint => ({
	uuid: "changepoint-102",
	version: 102,
	before: 10,
	after: 30,
	status,
});

// One report a day on versions 100 to 104; the line steps from 10 to 30 ns at version 102.
const stepped = (changepoints?: readonly PlotChangepoint[]) =>
	testData([
		testLine({
			id: "stepped",
			y: [10, 10, 30, 30, 30],
			...(changepoints && { changepoints }),
		}),
	]);

/** The rows of `token` down a column just right of the middle point's center, clear of the glyph's step mark. */
const glyphRows = async (token: string) => {
	const { canvas, box } = await plotArea();
	return rowsOf(
		canvas,
		box.left + box.width / 2 + 5,
		box.top,
		box.bottom,
		tokenRgb(token),
	);
};

describe("Plot changepoints", () => {
	// Kills a glyph drawn in the alert marker's color, one off its version or
	// off the line, and an active changepoint drawn muted.
	test("draws an active changepoint's glyph on the line at its version, in its own color", async () => {
		mount({ data: stepped([changepoint()]) });
		await settle();
		const rows = await glyphRows("--color-text-purple");
		expect(rows).not.toHaveLength(0);
		expect(await glyphRows("--color-marker")).toHaveLength(0);
		expect(await glyphRows("--color-text-muted")).toHaveLength(0);
		// The line runs at 30 ns from the glyph's version on, so the glyph sits on it.
		const { box } = await plotArea();
		const line = rowsOf(
			(await plotArea()).canvas,
			box.right - 4,
			box.top,
			box.bottom,
			tokenRgb("--color-data-categorical-1"),
		);
		expect(Math.abs(middle(rows) - middle(line))).toBeLessThan(3);
	});

	// Kills a dismissed changepoint drawn as an active one, and a status the
	// page set that the glyph does not follow.
	test("draws a dismissed changepoint's glyph muted, and follows the status the page holds", async () => {
		const plot = mount({ data: stepped([changepoint("dismissed")]) });
		await settle();
		expect(await glyphRows("--color-text-purple")).toHaveLength(0);
		expect(await glyphRows("--color-text-muted")).not.toHaveLength(0);
		plot.setChangepoints({ status: () => "active" });
		await settle();
		expect(await glyphRows("--color-text-purple")).not.toHaveLength(0);
	});

	// Kills a glyph drawn for a line whose data carries no changepoints, as a server without Plus sends it.
	test("draws no glyph for a line with no changepoints", async () => {
		mount({ data: stepped() });
		await settle();
		expect(await glyphRows("--color-text-purple")).toHaveLength(0);
		expect(await glyphRows("--color-text-muted")).toHaveLength(0);
	});

	// Kills a glyph a click passes through, a readout that leaves out the
	// version, a mean, the change, or the status, a link to another
	// changepoint, and a link on a hover or where the page offers none.
	test("a click on the glyph pins a readout of the changepoint that links to its page", async () => {
		const plot = mount({
			data: stepped([changepoint()]),
			changepoints: { href: (uuid) => `/changepoints/${uuid}` },
		});
		await settle();
		const { over, box } = await plotArea();
		const y = middle(await glyphRows("--color-text-purple")) - box.top;
		const at = { position: { x: box.width / 2, y } };
		const status = page.getByRole("status");
		const link = status.getByRole("link", { name: "Changepoint: blake3" });

		await page.elementLocator(over).hover(at);
		await expect.element(status).toHaveTextContent("30.00 ns");
		await expect.element(link).not.toBeInTheDocument();

		await page.elementLocator(over).click(at);
		await expect
			.element(link)
			.toHaveAttribute("href", "/changepoints/changepoint-102");
		for (const text of ["v102", "10.00 ns → 30.00 ns", "+200.0%", "Active"]) {
			await expect.element(status).toHaveTextContent(text);
		}

		plot.setChangepoints({});
		await expect.element(link).not.toBeInTheDocument();
		await expect.element(status).toHaveTextContent("Changepoint");
	});

	// Kills a pinned changepoint readout that tones its change as a regression whatever the
	// measure says is better.
	test("a pinned changepoint readout tones its change by the direction its measure says is better", async () => {
		for (const [better, tone] of [
			[undefined, "worse"],
			["higher" as MeasureBetter, "better"],
			["lower" as MeasureBetter, "worse"],
		] as const) {
			const data = stepped([changepoint()]);
			mount({
				data: {
					...data,
					measures: data.measures.map((measure) => ({
						...measure,
						...(better && { better }),
					})),
				},
			});
			await settle();
			const { over, box } = await plotArea();
			const y = middle(await glyphRows("--color-text-purple")) - box.top;
			await page
				.elementLocator(over)
				.click({ position: { x: box.width / 2, y } });
			const delta = page.getByRole("status").getByText("+200.0%");
			await expect.element(delta).toHaveAttribute("data-tone", tone);
			dispose?.();
			dispose = undefined;
			document.body.replaceChildren();
		}
	});

	// Kills a readout that names a changepoint at a point that is not its version's.
	test("a pinned readout at another point says nothing of the changepoint", async () => {
		mount({
			data: stepped([changepoint()]),
			changepoints: { href: (uuid) => `/changepoints/${uuid}` },
		});
		await settle();
		const { over, box } = await plotArea();
		await page.elementLocator(over).click({
			position: { x: 1, y: box.height / 2 },
		});
		const status = page.getByRole("status");
		await expect.element(status).toHaveTextContent("10.00 ns");
		await expect.element(status).not.toHaveTextContent("Changepoint");
	});
});

// Versions 100 and 101, three reports each: 10, 50, and 30 ns, then 60, 20, and 40 ns.
const SPREAD: PlotData = {
	x: [0, 1, 2, 3, 4, 5].map((index) => START + index * DAY),
	report: [0, 1, 2, 3, 4, 5],
	reports: [100, 100, 100, 101, 101, 101].map((version, index) => ({
		uuid: `report-${index}`,
		version,
	})),
	measures: [{ name: "Latency", units: "nanoseconds (ns)" }],
	lines: [testLine({ id: "spread", y: [10, 50, 30, 60, 20, 40] })],
};

describe("Plot median view", () => {
	// Kills a median view that still reads each report, and one that reads a
	// version anywhere but its first report.
	test("reads each version's median at its first report", async () => {
		const plot = mount({ data: SPREAD });
		await settle();
		const { over, box } = await plotArea();
		const first = { position: { x: 1, y: box.height / 2 } };
		const status = page.getByRole("status");
		await page.elementLocator(over).hover(first);
		await expect.element(status).toHaveTextContent("10.00 ns");

		// A new view draws the plot area anew, as new data does.
		plot.setPoints("median");
		await settle();
		const median = (await plotArea()).over;
		await page.elementLocator(median).hover(first);
		await expect.element(status).toHaveTextContent("30.00 ns");
		await page.elementLocator(median).hover({
			position: { x: (box.width * 3) / 5, y: box.height / 2 },
		});
		await expect.element(status).toHaveTextContent("40.00 ns");
	});

	// Kills raw points dropped from behind the medians, and drawn at full strength.
	test("draws each report's point faint behind the medians", async () => {
		const plot = mount({ data: SPREAD, points: "median" });
		await settle();
		// The second report, at 50 ns, is no version's median: away from the
		// line that passes its x, only its faint point is drawn there.
		const color = tokenRgb("--color-data-categorical-1");
		const rows = async (alpha: number) => {
			const { canvas, box } = await plotArea();
			return rowsOf(
				canvas,
				box.left + box.width / 5,
				box.top,
				box.bottom,
				color,
				alpha,
			);
		};
		const strong = await rows(200);
		const faint = (await rows(20)).filter((row) =>
			strong.every((line) => Math.abs(line - row) > 4),
		);
		expect(faint).not.toHaveLength(0);
		plot.setPoints("reports");
		await settle();
		const drawn = await rows(200);
		expect(
			faint.some((row) => drawn.some((point) => Math.abs(point - row) <= 2)),
		).toBe(true);
	});

	// Kills a click near an alert marker in the median view that reads its
	// version's median, or the line's point beside it, and one whose readout
	// leaves out the alert.
	test("a click near an alert marker takes its raw point and shows its alert", async () => {
		// The fifth report, at 20 ns, alerted, and is no version's median.
		const alerted: PlotData = {
			...SPREAD,
			lines: [
				testLine({
					id: "spread",
					alerting: true,
					y: [10, 50, 30, 60, 20, 40],
					alerts: [4],
					raised: [{ index: 4, uuid: "alert-4", status: "active" }],
				}),
			],
		};
		mount({
			data: alerted,
			points: "median",
			alerts: { href: (uuid) => `/alerts/${uuid}` },
		});
		await settle();
		const { over, canvas, box } = await plotArea();
		const x = (box.width * 4) / 5;
		const y =
			middle(
				rowsOf(
					canvas,
					box.left + x,
					box.top,
					box.bottom,
					tokenRgb("--color-marker"),
				),
			) - box.top;
		await page.elementLocator(over).click({ position: { x: x + 3, y: y + 3 } });
		const status = page.getByRole("status");
		await expect.element(status).toHaveTextContent("20.00 ns");
		await expect
			.element(status.getByRole("link", { name: "Alert: blake3" }))
			.toHaveAttribute("href", "/alerts/alert-4");
	});

	// Kills a band drawn along the medians, which ends at the last version's
	// first report rather than at the line's last report.
	test("draws the focused line's band along each report's value", async () => {
		const bounded: PlotData = {
			...SPREAD,
			lines: [
				testLine({
					id: "spread",
					y: [10, 50, 30, 60, 20, 40],
					upper: [70, 70, 70, 70, 70, 70],
				}),
			],
		};
		mount({ data: bounded, points: "median", focused: "spread" });
		await settle();
		const { canvas, box } = await plotArea();
		const color = tokenRgb("--color-data-categorical-1");
		// Between the last two reports, clear of their faint points and of the medians' line.
		const column = box.left + box.width * 0.9;
		const band: number[] = [];
		for (let y = Math.ceil(box.top); y < box.bottom; y++) {
			const pixel = pixelAt(canvas, column, y);
			if (pixel.alpha > 15 && pixel.alpha < 120 && near(pixel.rgb, color)) {
				band.push(y);
			}
		}
		expect(band).not.toHaveLength(0);
	});
});

describe("Plot changepoint glyph hits", () => {
	// Version 101's step, whose glyph sits at its median, 40 ns, off its first report's 60 ns.
	const spreadStep: PlotChangepoint = {
		uuid: "changepoint-101",
		version: 101,
		before: 30,
		after: 40,
		status: "active",
	};
	const pinsTheGlyph = async (x: number) => {
		const { over, canvas, box } = await plotArea();
		const y = middle(
			rowsOf(
				canvas,
				box.left + x + 5,
				box.top,
				box.bottom,
				tokenRgb("--color-text-purple"),
			),
		);
		await page.elementLocator(over).click({ position: { x, y: y - box.top } });
		return page.getByRole("status");
	};

	// Kills a click on a glyph that reads the line's point under it instead,
	// which misses a glyph away from its first report's value.
	test("a click on a glyph off its line's point pins its changepoint", async () => {
		mount({
			data: {
				...SPREAD,
				lines: [
					testLine({
						id: "spread",
						y: [10, 50, 30, 60, 20, 40],
						changepoints: [spreadStep],
					}),
					testLine({
						id: "flat",
						benchmark: "sha256",
						y: [70, 70, 70, 70, 70, 70],
					}),
				],
			},
			changepoints: { href: (uuid) => `/changepoints/${uuid}` },
		});
		await settle();
		const { box } = await plotArea();
		const status = await pinsTheGlyph((box.width * 3) / 5);
		await expect
			.element(status.getByRole("link", { name: /^Changepoint: / }))
			.toHaveAttribute("href", "/changepoints/changepoint-101");
	});

	// Kills a click on a glyph that takes another line's point under it.
	test("a click on a glyph over another line's point pins its changepoint", async () => {
		mount({
			data: testData([
				testLine({
					id: "stepped",
					y: [10, 10, 30, 30, 30],
					changepoints: [changepoint()],
				}),
				testLine({
					id: "crossing",
					benchmark: "sha256",
					y: [20, 20, 30, 20, 20],
				}),
			]),
			changepoints: { href: (uuid) => `/changepoints/${uuid}` },
		});
		await settle();
		const { box } = await plotArea();
		const status = await pinsTheGlyph(box.width / 2);
		await expect
			.element(status.getByRole("link", { name: /^Changepoint: / }))
			.toHaveAttribute("href", "/changepoints/changepoint-102");
	});

	// Kills a hidden line's glyph drawn over the lines still shown.
	test("draws no glyph for a hidden line", async () => {
		mount({
			data: testData([
				testLine({
					id: "stepped",
					y: [10, 10, 30, 30, 30],
					changepoints: [changepoint()],
				}),
				testLine({ id: "twin", benchmark: "sha256", y: [10, 10, 30, 30, 30] }),
			]),
			hidden: ["stepped"],
		});
		await settle();
		expect(await glyphRows("--color-text-purple")).toHaveLength(0);
		expect(await glyphRows("--color-text-muted")).toHaveLength(0);
	});

	// Kills a cursor left at the report under the pointer when the pointer is
	// on a glyph whose report is the one beside it.
	test("the pointer on a glyph moves the cursor to the glyph's report", async () => {
		// 121 reports a day apart, the line stepping from 10 to 30 ns at version 130, the 31st.
		mount({
			data: testData([
				testLine({
					id: "dense",
					y: Array.from({ length: 121 }, (_, index) => (index < 30 ? 10 : 30)),
					changepoints: [
						{
							uuid: "changepoint-130",
							version: 130,
							before: 10,
							after: 30,
							status: "active",
						},
					],
				}),
			]),
		});
		await settle();
		const { over, canvas, box } = await plotArea();
		const spacing = box.width / 120;
		const glyph = box.left + spacing * 30;
		const y = middle(
			rowsOf(
				canvas,
				glyph + 5,
				box.top,
				box.bottom,
				tokenRgb("--color-text-purple"),
			),
		);
		// Past halfway to the next report, yet still on the glyph.
		await page.elementLocator(over).hover({
			position: { x: glyph - box.left + spacing * 0.75, y: y - box.top },
		});
		await expect.poll(() => document.querySelector(".pl-ring")).toBeTruthy();
		const ring = document.querySelector(".pl-ring")?.getBoundingClientRect();
		expect(
			Math.abs((ring?.left ?? 0) + (ring?.width ?? 0) / 2 - glyph),
		).toBeLessThan(2);
	});
});

/** The box of each item in the plot's axes rows. */
const axesItems = () =>
	[...document.querySelectorAll(".pl-axes > *")].map((item) => {
		const { left, top, width, height } = item.getBoundingClientRect();
		return { text: item.textContent, left, top, width, height };
	});

describe("Plot axes row with Points", () => {
	// Kills a label in the axes row that moves, appears, or goes when the
	// Points view changes, which the controls row alone may show.
	test("switching between Reports and Median moves no label in the axes row", async () => {
		const alerted: PlotLine = testLine({
			id: "alerted",
			alerting: true,
			y: [10, 10, 30, 10, 10],
			upper: [20, 20, 20, 20, 20],
			alerts: [2],
			changepoints: [changepoint()],
		});
		const plot = mount({
			data: testData([alerted]),
			note: "4w",
			focused: "alerted",
		});
		await settle();
		const before = axesItems();
		expect(before.map(({ text }) => text)).toContain("4w");
		plot.setPoints("median");
		await settle();
		expect(axesItems()).toEqual(before);
	});
});
