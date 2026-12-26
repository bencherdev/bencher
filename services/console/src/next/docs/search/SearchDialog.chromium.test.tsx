import "@bencherdev/ui/styles.css";
import "../docs.css";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { axeInBothThemes } from "../../axe/testing";
import SearchDialog, { type SearchHit, marked } from "./SearchDialog";

const HITS: SearchHit[] = [
	{
		path: "/docs/reference/cli/#threshold",
		title: "CLI",
		heading: "--threshold-test",
		section: "reference",
		snippet: "Statistical Test for a Threshold",
	},
	{
		path: "/docs/concepts/thresholds/",
		title: "Thresholds & Alerts",
		section: "concepts",
		snippet: "Thresholds are how you catch performance regressions.",
	},
	{
		path: "/docs/concepts/thresholds/#multiple-thresholds",
		title: "Thresholds & Alerts",
		heading: "Multiple Thresholds",
		section: "concepts",
		snippet: "It is possible to create multiple Thresholds.",
	},
];

let dispose: (() => void) | undefined;
let closed = 0;
const asked: URL[] = [];

const mount = () => {
	dispose?.();
	document.body.replaceChildren();
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(
		() => (
			<SearchDialog
				onClose={() => {
					closed += 1;
				}}
			/>
		),
		root,
	);
	return () => dispose?.();
};

beforeEach(() => {
	closed = 0;
	asked.length = 0;
	document.documentElement.lang = "en";
	vi.stubGlobal(
		"fetch",
		vi.fn(async (input: string, init: RequestInit) => {
			const url = new URL(input, location.origin);
			asked.push(url);
			expect(new Headers(init.headers).get("Accept")).toBe("application/json");
			const section = url.searchParams.get("section");
			return new Response(
				JSON.stringify({
					hits:
						url.searchParams.get("q") === "nothing"
							? []
							: HITS.filter((hit) => !section || hit.section === section),
				}),
			);
		}),
	);
});

afterEach(() => {
	dispose?.();
	dispose = undefined;
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const box = () => page.getByRole("combobox");
/** Longer than the search waits for the reader to stop typing. */
const PAUSE = 400;

// Kills a search box that is not where the reader types, asks the endpoint
// on every key, asks in another locale, or draws its results out of their
// sections' order.
test("searches the reader's locale as they type, grouped by section", async () => {
	document.documentElement.lang = "de";
	mount();
	await expect.element(box()).toHaveFocus();
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	await userEvent.type(box(), "thresh");
	await vi.advanceTimersByTimeAsync(PAUSE / 4);
	await userEvent.type(box(), "old");
	await vi.advanceTimersByTimeAsync(PAUSE);
	await expect.element(page.getByRole("option").first()).toBeVisible();
	expect(asked).toHaveLength(1);
	expect(asked[0]?.searchParams.get("q")).toBe("threshold");
	expect(asked[0]?.searchParams.get("lang")).toBe("de");
	expect(
		[...document.querySelectorAll('[role="listbox"] [role="group"]')].map(
			(group) => group.getAttribute("aria-label"),
		),
	).toEqual(["Konzepte", "Referenz"]);
	// The dialog's own names are in the reader's locale too.
	await expect
		.element(page.getByRole("listbox", { name: "Ergebnisse" }))
		.toBeVisible();
	await expect
		.element(page.getByRole("group", { name: "Bereich" }))
		.toBeVisible();
	await expect
		.element(page.getByRole("button", { name: "Lernen" }))
		.toBeVisible();
	await expect
		.element(page.getByRole("button", { name: "Schließen" }))
		.toBeVisible();
	await expect
		.element(page.getByRole("option").first())
		.toHaveAttribute("aria-selected", "true");
	expect(
		page.getByRole("option").first().element().querySelector("mark")
			?.textContent,
	).toBe("Threshold");
});

// Kills arrow keys that move nowhere, and an Enter that opens nothing.
test("the arrow keys move through the results, and Enter opens one", async () => {
	const followed: string[] = [];
	const follow = (event: MouseEvent) => {
		const link = (event.target as Element).closest("a");
		if (link) {
			event.preventDefault();
			followed.push(link.getAttribute("href") ?? "");
		}
	};
	document.addEventListener("click", follow);
	mount();
	await userEvent.fill(box().element(), "threshold");
	await expect.element(page.getByRole("option").first()).toBeVisible();
	await userEvent.keyboard("{ArrowDown}");
	await expect
		.element(page.getByRole("option").nth(1))
		.toHaveAttribute("aria-selected", "true");
	await userEvent.keyboard("{Enter}");
	document.removeEventListener("click", follow);
	expect(followed).toEqual(["/docs/concepts/thresholds/#multiple-thresholds"]);
});

// Kills a section chip that narrows nothing, and a search with no results that says nothing.
test("a chip narrows the search, and a query with no results says so", async () => {
	mount();
	await userEvent.fill(box().element(), "threshold");
	await page.getByRole("button", { name: "Reference" }).click();
	await expect
		.element(page.getByRole("button", { name: "Reference" }))
		.toHaveAttribute("aria-pressed", "true");
	await expect.poll(() => page.getByRole("option").elements().length).toBe(1);
	expect(asked.at(-1)?.searchParams.get("section")).toBe("reference");
	await userEvent.clear(box().element());
	await userEvent.fill(box().element(), "nothing");
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent('No results found for "nothing"');
});

// Kills Escape and Close that leave the dialog up.
test("Escape and Close close it", async () => {
	mount();
	await userEvent.keyboard("{Escape}");
	expect(closed).toBe(1);
	await page.getByRole("button", { name: "Close" }).click();
	expect(closed).toBe(2);
});

test("marked marks each word the query starts", () => {
	expect(marked("Thresholds are how", "threshold")).toEqual([
		{ text: "Threshold", mark: true },
		{ text: "s are how", mark: false },
	]);
	expect(marked("no match", "x")).toEqual([{ text: "no match", mark: false }]);
});

// Kills a search dialog that axe finds a fault in, at either width, in either theme.
test("passes axe in both themes", async () => {
	await axeInBothThemes(async () => {
		const close = mount();
		await userEvent.fill(box().element(), "threshold");
		await expect.element(page.getByRole("option").first()).toBeVisible();
		return close;
	});
});
