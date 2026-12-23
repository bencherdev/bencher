import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "./explore.css";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, test } from "vitest";
import { page } from "vitest/browser";
import { type ExploreQuery, blankQuery } from "../query/query";
import Controls from "./Controls";

let dispose: (() => void) | undefined;
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
});

// Kills a control's label left at the end of a line while its control wraps
// to the next.
for (const width of [320, 390, 768] as const) {
	test(`each view control's label wraps with its control at ${width} px`, async () => {
		await page.viewport(width, 700);
		const root = document.createElement("div");
		document.body.append(root);
		dispose = render(
			() => (
				<main class="page">
					<section class="ex-qp">
						<Controls
							query={{ ...blankQuery(), measures: ["a", "b"] }}
							total={undefined}
							now={() => 0}
							onQuery={() => {}}
						/>
					</section>
				</main>
			),
			root,
		);
		const groups = page.getByRole("radiogroup").elements();
		expect(groups).toHaveLength(5);
		for (const group of groups) {
			const label = group.previousElementSibling as Element;
			expect(label.classList.contains("eyebrow")).toBe(true);
			expect(
				label.getBoundingClientRect().bottom,
				group.ariaLabel ?? "",
			).toBeGreaterThan(group.getBoundingClientRect().top);
		}
		expect(document.documentElement.scrollWidth).toBe(width);
	});
}

// Kills a link's selection drawn short in silence, and one whose count of
// the cross product's lines hides that the chosen lines were cut.
test("a link's lines drawn short say how many of them the plot drew", async () => {
	const root = document.createElement("div");
	document.body.append(root);
	dispose = render(
		() => (
			<Controls
				query={blankQuery()}
				total={72}
				chosen={{ drew: 16, of: 17 }}
				now={() => 0}
				onQuery={() => {}}
			/>
		),
		root,
	);
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent("16 of 17 lines");
});

// Kills a count of the lines a request had to stop at shown as every line, and one that shows
// nothing because fewer than a plot's cap were counted.
test("a count of lines that may have more says so", async () => {
	const [total, setTotal] = createSignal(65_536);
	const root = document.createElement("div");
	document.body.append(root);
	dispose = render(
		() => (
			<Controls
				query={blankQuery()}
				total={total()}
				more
				now={() => 0}
				onQuery={() => {}}
			/>
		),
		root,
	);
	const status = page.getByRole("status");
	await expect.element(status).toHaveTextContent("64 of 65,536+ lines");
	setTotal(12);
	await expect.element(status).toHaveTextContent("12 of 12+ lines");
});

// Kills a Points control that is missing, that sets another view control, or
// that does not go back to Reports.
test("Points sets the view to Median and back to Reports beside the other view controls", async () => {
	const root = document.createElement("div");
	document.body.append(root);
	const queries: ExploreQuery[] = [];
	const [query, setQuery] = createSignal(blankQuery());
	dispose = render(
		() => (
			<Controls
				query={query()}
				total={undefined}
				now={() => 0}
				onQuery={(next) => {
					queries.push(next);
					setQuery(next);
				}}
			/>
		),
		root,
	);
	const points = page.getByRole("radiogroup", { name: "Points" });
	await expect
		.element(points.getByRole("radio", { name: "Reports" }))
		.toBeChecked();
	await points.getByText("Median").click();
	await points.getByText("Reports").click();
	expect(queries).toEqual([
		{ ...blankQuery(), points: "median" },
		blankQuery(),
	]);
	const names = page
		.getByRole("radiogroup")
		.elements()
		.map((group) => group.ariaLabel);
	expect(names.slice(0, 4)).toEqual(["X axis", "Y scale", "Points", "Window"]);
});
