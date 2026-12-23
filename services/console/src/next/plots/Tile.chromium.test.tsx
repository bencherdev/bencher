import "@bencherdev/ui/styles.css";
import "../plot/plot.css";
import "../styles/console.css";
import "./plots.css";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, test } from "vitest";
import { commands, page } from "vitest/browser";
import { drawnDuring, middle, rowsOf, tokenRgb, xLabels } from "../plot/pixels";
import {
	type JsonConsolePlot,
	PlotLayout,
	PlotPoints,
} from "../../types/bencher";
import { throughputOf, withThroughput } from "../explore/testing";
import { testTile } from "./testing";
import Tile, { drawingOf } from "./Tile";

let dispose: (() => void) | undefined;
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
});

const mount = (tiles: (JsonConsolePlot | undefined)[], failed = false) => {
	// One column, so a grid row stretching its tiles cannot hide a difference.
	const root = document.createElement("div");
	root.style.width = "min(560px, 100%)";
	document.body.append(root);
	dispose = render(
		() =>
			tiles.map((tile, index) => (
				<Tile
					title={`Pin ${index + 1}`}
					tile={tile}
					window="4w"
					failed={failed}
					openHref="#"
					menu={{
						first: index === 0,
						last: index === tiles.length - 1,
						canUnpin: true,
						onRename: () => {},
						onMove: () => {},
						onUnpin: () => {},
					}}
				/>
			)),
		root,
	);
};

const height = (name: string) =>
	page.getByRole("region", { name }).element().getBoundingClientRect().height;

// Kills a tile whose size follows its lines, so tiles move as each batch
// arrives: no lines yet, one line, a full key, and more lines than it shows.
test("a tile holds one size whatever lines it draws", async () => {
	// Screens tall enough that every tile is near enough to draw.
	for (const [width, screen] of [
		[1280, 2600],
		[390, 2600],
	] as const) {
		await page.viewport(width, screen);
		mount([
			undefined,
			testTile({ lines: 1 }),
			testTile({ lines: 4 }),
			testTile({ lines: 9 }),
		]);
		// The three tiles with lines each draw a canvas.
		await expect
			.poll(() => document.querySelectorAll("canvas").length)
			.toBeGreaterThanOrEqual(3);
		const sizes = ["Pin 1", "Pin 2", "Pin 3", "Pin 4"].map(height);
		expect(sizes[0]).toBeGreaterThan(200);
		expect(new Set(sizes).size, `${width}: ${sizes}`).toBe(1);
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a pinned plot of only its newest points drawn as if it held them all.
test("a tile of a plot that was cut says so", async () => {
	await page.viewport(1280, 900);
	const tile = testTile({ lines: 2 });
	const { perf } = tile;
	mount([
		{ ...tile, perf: { ...perf, window: { ...perf.window, cut: true } } },
	]);
	await expect.element(page.getByText("Newest points")).toBeVisible();
});

// Kills a menu that offers a move a plot cannot make.
test("a tile's menu offers the moves it can make", async () => {
	mount([testTile(), testTile(), testTile()]);
	const moves = async (name: string) => {
		await page.getByRole("button", { name: `More for ${name}` }).click();
		const menu = page.getByRole("menu", { name: `More for ${name}` });
		const state = await Promise.all(
			["Move up", "Move down", "Move to top", "Move to bottom"].map(
				(item) =>
					(
						menu
							.getByRole("menuitem", { name: item })
							.element() as HTMLButtonElement
					).disabled,
			),
		);
		await page.getByRole("button", { name: `More for ${name}` }).click();
		return state;
	};
	expect(await moves("Pin 1")).toEqual([true, false, true, false]);
	expect(await moves("Pin 2")).toEqual([false, false, false, false]);
	expect(await moves("Pin 3")).toEqual([false, true, false, true]);
});

// Kills a tile that draws below the fold, so a page of tiles builds every plot at once.
test("a tile draws its plot only as it nears the screen", async () => {
	await page.viewport(1280, 900);
	const root = document.createElement("div");
	document.body.append(root);
	dispose = render(
		() => (
			<>
				<div style={{ height: "3000px" }} />
				<Tile title="Far" tile={testTile()} window="4w" openHref="#" />
			</>
		),
		root,
	);
	await new Promise((resolve) => setTimeout(resolve, 100));
	expect(document.querySelectorAll("canvas")).toHaveLength(0);
	page.getByRole("region", { name: "Far" }).element().scrollIntoView();
	await expect
		.poll(() => document.querySelectorAll("canvas").length)
		.toBeGreaterThan(0);
});

// Kills a tile that draws no derived line, or lays 2 columns out as the 1 measure among them.
test("a tile draws its pin's formulas, stacked when its pin says so", async () => {
	const tile = testTile();
	const rate = throughputOf("measure-0");
	mount([
		{
			plot: {
				...tile.plot,
				layout: PlotLayout.Stacked,
				formulas: [...tile.plot.formulas, rate],
			},
			perf: withThroughput(tile.perf),
		},
	]);
	const figure = page
		.getByRole("region", { name: "Pin 1" })
		.getByRole("figure");
	await expect
		.element(figure.getByRole("group", { name: "2 lines, Throughput" }))
		.toBeInTheDocument();
	await expect
		.element(figure.getByRole("group", { name: "2 lines, Latency" }))
		.toBeInTheDocument();
});

// Kills a tile that draws every line of its pin, or focuses none, whatever the
// pin saved.
test("a tile hides and focuses the lines its pin saved", async () => {
	const tile = testTile({ lines: 3 });
	const [first, second] = drawingOf(tile).lines;
	tile.plot.hidden = [first?.id ?? ""];
	tile.plot.focus = second?.id ?? "";
	mount([tile]);
	const key = page.getByRole("region", { name: "Pin 1" });
	await expect
		.element(key.getByRole("button", { name: /^1: show its line$/ }))
		.toBeInTheDocument();
	await expect
		.element(key.getByRole("button", { name: /^2: hide its line$/ }))
		.toBeInTheDocument();
	await expect
		.element(key.getByRole("button", { name: /^Clear focus of 2$/ }))
		.toBeInTheDocument();
	await expect
		.element(key.getByRole("button", { name: /^Focus line of 3$/ }))
		.toBeInTheDocument();
});

// Kills a failed tile whose frame still reads as loading inside its figure,
// so a screen reader hears both that it did not load and that it is loading.
test("a tile whose batch failed says so inside its figure, never that it is loading", async () => {
	await page.viewport(1280, 900);
	mount([undefined], true);
	const figure = page.getByRole("figure", { name: "The plot did not load" });
	await expect.element(figure).toBeVisible();
	await expect
		.element(figure.getByRole("img", { name: "The plot did not load" }))
		.toBeVisible();
	expect(
		figure.getByRole("img", { name: "Loading the plot" }).query(),
	).toBeNull();
});

// Kills a tile whose pinned readout on an alert offers neither the alert's page nor Dismiss.
// Kills a tile whose head keeps saying it has an alert once the alert is dismissed.
test("a tile's pinned readout on an alert links to it and dismisses it", async () => {
	await page.viewport(1280, 900);
	const changes: [string, string][] = [];
	const [status, setStatus] = createSignal<"active" | "dismissed">();
	const root = document.createElement("div");
	root.style.width = "560px";
	document.body.append(root);
	dispose = render(
		() => (
			<Tile
				title="Pin 1"
				tile={testTile({ lines: 1, alerting: true })}
				openHref="#"
				alerts={{
					href: (uuid) => `/alerts/${uuid}`,
					status: () => status(),
					change: (uuid) => (next) => {
						changes.push([uuid, next]);
						setStatus(next);
					},
				}}
			/>
		),
		root,
	);
	const plot = page.getByRole("group", { name: /^1 line/ });
	await expect.element(plot).toBeVisible();
	// A click on the alert's marker pins its point and focuses its line.
	const over = plot.element() as HTMLElement;
	const canvas = over.parentElement?.querySelector("canvas");
	const box = over.getBoundingClientRect();
	const x = box.right - 4;
	await expect
		.poll(() =>
			canvas
				? rowsOf(canvas, x, box.top, box.bottom, tokenRgb("--color-marker"))
						.length
				: 0,
		)
		.toBeGreaterThan(0);
	const y = middle(
		rowsOf(
			canvas as HTMLCanvasElement,
			x,
			box.top,
			box.bottom,
			tokenRgb("--color-marker"),
		),
	);
	await page.elementLocator(over).click({
		position: { x: x - box.left, y: y - box.top },
	});
	await expect
		.element(page.getByRole("link", { name: /^Alert: blake3/ }))
		.toHaveAttribute("href", "/alerts/alert-1");
	const flagged = page.getByRole("img", { name: "has an alert" });
	await expect.element(flagged).toBeInTheDocument();
	await page
		.getByRole("button", { name: /^Dismiss the alert on blake3/ })
		.click();
	expect(changes).toEqual([["alert-1", "dismissed"]]);
	await expect.element(flagged).not.toBeInTheDocument();
});

// Kills a tile that draws a Median pin's lines report by report.
test("a tile draws a Median pin's lines as each version's median", async () => {
	await page.viewport(1280, 900);
	const tile = testTile({ lines: 1 });
	tile.plot.points = PlotPoints.Median;
	// Three reports on version 1, at 10, 11, and 12 ns, then two on version 2.
	tile.perf.reports = [1, 1, 1, 2, 2].map((version, index) => ({
		uuid: `report-${index}`,
		version,
	}));
	const root = document.createElement("div");
	root.style.width = "560px";
	document.body.append(root);
	dispose = render(() => <Tile title="Pin 1" tile={tile} openHref="#" />, root);
	const plot = page.getByRole("group", { name: /^1 line/ });
	await expect.element(plot).toBeVisible();
	const box = plot.element().getBoundingClientRect();
	await plot.hover({ position: { x: 2, y: box.height / 2 } });
	await expect.element(page.getByRole("status")).toHaveTextContent("11.00 ns");
});

// Kills a tile whose pinned readout offers no link to the report its point came from.
test("a tile's pinned readout links to its point's report", async () => {
	await page.viewport(1280, 900);
	const root = document.createElement("div");
	root.style.width = "560px";
	document.body.append(root);
	dispose = render(
		() => (
			<Tile
				title="Pin 1"
				tile={testTile({ lines: 1 })}
				openHref="#"
				reportHref={(uuid) => `/reports/${uuid}`}
			/>
		),
		root,
	);
	const plot = page.getByRole("group", { name: /^1 line/ });
	await expect.element(plot).toBeVisible();
	const box = plot.element().getBoundingClientRect();
	await plot.click({ position: { x: box.width - 4, y: box.height / 2 } });
	await expect
		.element(page.getByRole("status").getByRole("link"))
		.toHaveAttribute("href", "/reports/report-4");
});

// Kills a tile head where a long branch squeezes the plot's title, or the
// title pushes the branch's end out.
test("a tile's title and its branch and testbed share the head fairly", async () => {
	const tile = testTile();
	const branch = `release/${"subsystem/".repeat(23)}very-long-leaf`;
	const long = {
		...tile,
		perf: {
			...tile.perf,
			branches: [{ ...tile.perf.branches[0], name: branch }],
		},
	} as JsonConsolePlot;
	for (const width of [1280, 320]) {
		await page.viewport(width, 900);
		mount([long]);
		const head = page
			.getByRole("region", { name: "Pin 1" })
			.element()
			.querySelector(".plots-name") as HTMLElement;
		const [title, cut, dot, testbed] = [...head.children] as HTMLElement[];
		await expect
			.element(cut as HTMLElement)
			.toHaveAttribute("data-tail", "very-long-leaf");
		// A short title and a short testbed stay whole beside the cut branch.
		expect(
			title?.querySelector(".ui-trunc")?.hasAttribute("data-cut"),
			`at ${width}`,
		).toBe(false);
		expect(testbed?.hasAttribute("data-cut"), `at ${width}`).toBe(false);
		expect(dot?.textContent).toBe("·");
		expect(head.getBoundingClientRect().right).toBeLessThanOrEqual(
			(head.parentElement as HTMLElement).getBoundingClientRect().right,
		);
		dispose?.();
		dispose = undefined;
		document.body.replaceChildren();
	}
});

// Kills an opened title that spills out of its 44 px head over the plot.
test("an opened tile title takes the lines it needs, above the plot", async () => {
	await page.viewport(320, 900);
	const tile = testTile({ title: "T".repeat(64) });
	const root = document.createElement("div");
	document.body.append(root);
	dispose = render(
		() => <Tile title={"T".repeat(64)} tile={tile} window="4w" openHref="#" />,
		root,
	);
	const reveal = page.getByRole("button", { name: "T".repeat(64) });
	await reveal.click();
	await expect.element(reveal).toHaveAttribute("aria-expanded", "true");
	const head = root.querySelector(".plots-thead") as HTMLElement;
	const next = head.nextElementSibling as HTMLElement;
	expect(head.getBoundingClientRect().height).toBeGreaterThan(44);
	expect(head.scrollHeight).toBeLessThanOrEqual(head.clientHeight);
	expect(head.getBoundingClientRect().bottom).toBeLessThanOrEqual(
		next.getBoundingClientRect().top,
	);
});

// Kills a tile footer that drops its window while zoomed, and a zoom that
// adds a control or names its span.
test("a tile's footer keeps its window while zoomed, with no zoom control or span", async () => {
	await page.viewport(1280, 900);
	const region = page.getByRole("region", { name: "Pin 1" });
	const plot = region.getByRole("group", { name: /^1 line/ });
	const full = xLabels(
		await drawnDuring(async () => {
			mount([testTile({ lines: 1, points: 10 })]);
			await expect.element(plot).toBeVisible();
		}),
	);
	await expect.element(region.getByText("4w", { exact: true })).toBeVisible();
	const buttons = region.element().querySelectorAll("button").length;
	const text = region.element().textContent;

	const over = plot.element() as HTMLElement;
	const box = over.getBoundingClientRect();
	const spot = (fraction: number) => ({
		position: { x: box.width * fraction, y: box.height - 8 },
	});
	const zoomed = xLabels(
		await drawnDuring(async () => {
			await plot.hover(spot(2.8 / 9));
			await commands.mouseDown();
			await plot.hover(spot(5.2 / 9));
			await commands.mouseUp();
		}),
	);
	expect(zoomed.length).toBeGreaterThan(0);
	expect(zoomed).not.toEqual(full);
	await expect.element(region.getByText("4w", { exact: true })).toBeVisible();
	expect(region.element().querySelectorAll("button")).toHaveLength(buttons);
	expect(region.element().textContent).toBe(text);
});
