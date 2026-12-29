import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "../report/report.css";
import "./reports.css";
import { QueryClientProvider } from "@tanstack/solid-query";
import { Suspense, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, test } from "vitest";
import { page, userEvent } from "vitest/browser";
import type { Api } from "../api";
import { createQueryClient } from "../cache";
import { ProjectContext } from "../project";
import Controls from "./Controls";
import {
	ADAPTERS,
	DEFAULT_SEARCH,
	type ReportsSearch,
	customWindow,
	dateValue,
} from "./search";
import { fakeApi, watchFallback } from "./testing";
import { expectNameStartsWithText } from "../ui/testing";

const DAY = 24 * 60 * 60 * 1_000;
const NOW = Date.parse("2026-09-14T12:00:00Z");

let dispose: (() => void) | undefined;
const searches: ReportsSearch[] = [];

/** Controls under a Suspense boundary, as the page sits under the layout's. */
const mount = (
	api: Api,
	initial: ReportsSearch = DEFAULT_SEARCH,
	names: { branch?: string; testbed?: string } = {},
) => {
	searches.length = 0;
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(() => {
		const [search, setSearch] = createSignal(initial);
		return (
			<QueryClientProvider client={createQueryClient()}>
				<ProjectContext.Provider value={{ api, slug: () => "hashbrown" }}>
					<Suspense fallback={<p>Suspended</p>}>
						<main class="page">
							<Controls
								search={search()}
								names={names}
								now={NOW}
								onSearch={(next) => {
									searches.push(next);
									setSearch(next);
								}}
							/>
						</main>
					</Suspense>
				</ProjectContext.Provider>
			</QueryClientProvider>
		);
	}, root);
};

const branch = (name: string, slug: string) => ({ name, slug, uuid: slug });

afterEach(() => {
	dispose?.();
	document.body.replaceChildren();
});

// Kills a chip named apart from what it shows ("Filter by branch, any" over
// "branch any"), wide or narrow, which voice control cannot reach by its words.
test("every chip's name starts with the text it shows, at either width", async () => {
	const { api } = fakeApi(() => ({ data: [] }));
	for (const [width, window] of [
		[1280, DEFAULT_SEARCH.window],
		[390, DEFAULT_SEARCH.window],
		[390, customWindow("2026-08-18", "2026-09-14") as ReportsSearch["window"]],
	] as const) {
		await page.viewport(width, 720);
		mount(api, { ...DEFAULT_SEARCH, window });
		const chips = [...document.querySelectorAll(".ui-chip")].filter((chip) =>
			chip.checkVisibility(),
		);
		expect(chips.length).toBeGreaterThan(1);
		for (const chip of chips) {
			expectNameStartsWithText(chip);
		}
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills options read while they load, which suspends the page: it leaves the
// screen, and the search box loses the focus and what was typed.
test("a filter menu whose options are loading leaves the page and the focus alone", async () => {
	await page.viewport(1280, 720);
	const { api } = fakeApi(() => new Promise<never>(() => {}));
	mount(api);
	const suspended = () => document.body.textContent?.includes("Suspended");

	await page.getByRole("button", { name: "branch any" }).click();
	const search = page.getByRole("searchbox", { name: "Search branches" });
	await expect.element(search).toHaveFocus();
	await userEvent.keyboard("fea");
	await new Promise((resolve) => setTimeout(resolve, 400));
	await userEvent.keyboard("t");

	await expect.element(search).toHaveFocus();
	await expect.element(search).toHaveValue("feat");
	expect(suspended()).toBe(false);
	await expect
		.element(page.getByRole("menuitemradio", { name: "Any branch" }))
		.toBeVisible();
});

// Kills a filter menu whose options, arriving or changing, put the layout's
// fallback in place of the page.
test("options that arrive and change never take the page out", async () => {
	await page.viewport(1280, 720);
	const { api } = fakeApi(async (url) => {
		await new Promise((resolve) => setTimeout(resolve, 50));
		const text = url.searchParams.get("search") ?? "";
		return {
			data: {
				branches: [
					branch("main", "main"),
					branch("feature-simd", "feature-simd"),
				].filter(({ name }) => name.includes(text)),
			},
		};
	});
	const stop = watchFallback();
	mount(api);

	await page.getByRole("button", { name: "branch any" }).click();
	await expect
		.element(page.getByRole("menuitemradio", { name: "main" }))
		.toBeVisible();
	await userEvent.keyboard("fea");
	await expect
		.element(page.getByRole("menuitemradio", { name: "main" }))
		.not.toBeInTheDocument();
	await expect
		.element(page.getByRole("searchbox", { name: "Search branches" }))
		.toHaveFocus();
	expect(stop()).toBe(false);
});

// Kills a search box whose text never reaches the API, for branches or
// testbeds, and a search that asks for anything but the most recently used.
test("the branch and testbed menus ask the API for the most recently used matching what is typed", async () => {
	await page.viewport(1280, 720);
	const { api, requests } = fakeApi(() => ({
		data: { branches: [], testbeds: [] },
	}));
	mount(api);
	const asked = (resource: string, text: string) =>
		requests.some(
			(url) =>
				url.pathname === `/v0/console/projects/hashbrown/${resource}` &&
				url.searchParams.get("sort") === "last_used" &&
				url.searchParams.get("search") === text,
		);

	await page.getByRole("button", { name: "branch any" }).click();
	await userEvent.keyboard("fea");
	await expect.poll(() => asked("branches", "fea")).toBe(true);
	await userEvent.keyboard("{Escape}");

	await page.getByRole("button", { name: "testbed any" }).click();
	await userEvent.keyboard("mac");
	await expect.poll(() => asked("testbeds", "mac")).toBe(true);
});

// Kills a branch or a testbed menu that sends a longer text than the API takes.
test("the branch and testbed menus cut a pasted text to what the API takes", async () => {
	await page.viewport(1280, 720);
	const { api, requests } = fakeApi(() => ({
		data: { branches: [], testbeds: [] },
	}));
	mount(api);
	for (const [filter, resource] of [
		["branch", "branches"],
		["testbed", "testbeds"],
	] as const) {
		await page.getByRole("button", { name: `${filter} any` }).click();
		await page.getByRole("searchbox").fill("a".repeat(2000));
		await expect
			.poll(
				() =>
					requests
						.filter(({ pathname }) => pathname.endsWith(`/${resource}`))
						.at(-1)
						?.searchParams.get("search")?.length,
			)
			.toBe(1024);
		await userEvent.keyboard("{Escape}");
	}
});

// Kills options that blink empty while a new search loads, and a pick that
// writes anything but the slug.
test("options stay while the next search loads, and a pick filters by slug", async () => {
	await page.viewport(1280, 720);
	const { api } = fakeApi((url) =>
		url.searchParams.get("search") === "412"
			? new Promise<never>(() => {})
			: {
					data: {
						branches: [
							branch("main", "main"),
							branch("412/merge", "412-merge"),
						],
					},
				},
	);
	mount(api);

	await page.getByRole("button", { name: "branch any" }).click();
	const merge = page.getByRole("menuitemradio", { name: "412/merge" });
	await expect.element(merge).toBeVisible();
	await userEvent.keyboard("412");
	await new Promise((resolve) => setTimeout(resolve, 400));
	await expect.element(merge).toBeVisible();

	await merge.click();
	expect(searches.at(-1)?.branch).toBe("412-merge");
});

// Kills a branch menu that stops at its first options with no word of the
// rest, which the search reaches.
test("a branch menu that stops says how many more its search reaches", async () => {
	const { api } = fakeApi(() => ({
		data: {
			total: 207,
			branches: Array.from({ length: 32 }, (_, n) =>
				branch(`release/${n}`, `release-${n}`),
			),
		},
	}));
	mount(api);
	await page.getByRole("button", { name: "branch any" }).click();
	await expect
		.element(page.getByRole("menuitem", { name: "175 more" }))
		.toBeDisabled();
});

// Kills chips that show the slug of a branch or testbed whose name differs.
test("the chips name the branch and the testbed", async () => {
	await page.viewport(1280, 720);
	const { api } = fakeApi(() => ({ data: [] }));
	mount(
		api,
		{ ...DEFAULT_SEARCH, branch: "412-merge", testbed: "linux-x86-64" },
		{ branch: "412/merge", testbed: "Linux x86 64" },
	);

	await expect
		.element(page.getByRole("button", { name: "branch 412/merge" }))
		.toHaveTextContent("branch 412/merge");
	await expect
		.element(page.getByRole("button", { name: "testbed Linux x86 64" }))
		.toBeVisible();
});

// Kills a Clear drawn with no filter set, or missing once one is.
test("Clear is drawn only while a filter is set", async () => {
	await page.viewport(1280, 720);
	const { api } = fakeApi(() => ({ data: [] }));
	mount(api);
	const clear = page.getByRole("button", { name: "Clear filters" });
	expect(clear.query()).toBeNull();

	await page.getByRole("button", { name: "alerts any" }).click();
	await page.getByRole("menuitemradio", { name: "With active alerts" }).click();
	await expect.element(clear).toBeVisible();
	await clear.click();
	expect(clear.query()).toBeNull();
});

// Kills a Clear that leaves a filter (the active alerts one included) or
// resets the window, one that searches more than once, and one that drops
// the focus with itself.
test("Clear clears every filter in one search, keeps the window, and leaves the focus on the first filter", async () => {
	await page.viewport(1280, 720);
	const { api } = fakeApi(() => ({ data: [] }));
	const window = { kind: "rolling", days: 7 } as const;
	mount(
		api,
		{
			window,
			branch: "main",
			testbed: "macos",
			adapter: "magic",
			alerts: true,
		},
		{ branch: "main", testbed: "macOS" },
	);

	await page.getByRole("button", { name: "Clear filters" }).click();
	expect(searches).toEqual([{ window, alerts: false }]);
	await expect
		.element(page.getByRole("button", { name: /^branch / }))
		.toHaveFocus();
});

// Kills a Clear missing from a phone's bar or its Filters sheet while one
// filter is set, a target under 44 px there, and a focus that falls with Clear
// rather than moving to Filters, or to the first filter in the sheet, which
// stays open.
test("on a phone, Clear in the bar and in the Filters sheet is a 44 px target that clears every filter", async () => {
	await page.viewport(390, 844);
	const { api } = fakeApi(() => ({ data: [] }));
	const filtered: ReportsSearch = { ...DEFAULT_SEARCH, adapter: "magic" };
	const cleared = [{ window: DEFAULT_SEARCH.window, alerts: false }];
	const target = (button: HTMLElement) => {
		const { width, height } = button.getBoundingClientRect();
		expect(Math.min(width, height)).toBeGreaterThanOrEqual(44);
	};

	mount(api, filtered);
	const inBar = page.getByRole("button", { name: "Clear filters" });
	target(inBar.element() as HTMLElement);
	await inBar.click();
	expect(searches).toEqual(cleared);
	await expect
		.element(page.getByRole("button", { name: "Filters, none applied" }))
		.toHaveFocus();
	dispose?.();
	document.body.replaceChildren();

	mount(api, filtered);
	await page.getByRole("button", { name: "Filters, 1 applied" }).click();
	const sheet = page.getByRole("dialog", { name: "Filters" });
	const inSheet = sheet.getByRole("button", { name: "Clear filters" });
	target(inSheet.element() as HTMLElement);
	await inSheet.click();
	expect(searches).toEqual(cleared);
	await expect
		.element(sheet.getByRole("button", { name: /^branch / }))
		.toHaveFocus();
	await expect.element(sheet).toBeVisible();
});

// Kills an adapter filter without a search box, a search that leaves the
// fixed list whole, minds case, or asks the API, and options the keyboard
// cannot pick.
test("the adapter filter narrows as you type, asks nothing, and picks from the keyboard", async () => {
	await page.viewport(1280, 720);
	const { api, requests } = fakeApi(() => ({ data: [] }));
	mount(api);

	await page.getByRole("button", { name: "adapter any" }).click();
	const search = page.getByRole("searchbox", { name: "Search adapters" });
	await expect.element(search).toHaveFocus();
	await search.fill("GUNG");
	await expect
		.poll(() =>
			[...document.querySelectorAll('[role="menuitemradio"]')].map(
				(item) => item.textContent,
			),
		)
		.toEqual([
			"Any adapter",
			"rust_gungraun",
			"rust_gungraun_json",
			"rust_gungraun_stdout",
		]);
	await userEvent.keyboard("{ArrowDown}{ArrowDown}{Enter}");
	expect(searches).toEqual([{ ...DEFAULT_SEARCH, adapter: "rust_gungraun" }]);
	expect(requests).toEqual([]);
});

// Kills a custom window that does not start as the four weeks ending today.
test("Custom starts as the four weeks ending today", async () => {
	await page.viewport(1280, 720);
	const { api } = fakeApi(() => ({ data: [] }));
	mount(api);

	await page.getByRole("radio", { name: "Custom" }).click();
	expect(searches.at(-1)?.window).toEqual(
		customWindow(dateValue(NOW - 27 * DAY), dateValue(NOW)),
	);
});

// Kills a From that moves the end, or a To that moves the start.
test("From moves the start of a custom range and To its end", async () => {
	await page.viewport(1280, 720);
	const { api } = fakeApi(() => ({ data: [] }));
	const range = customWindow("2026-08-01", "2026-08-31");
	mount(api, { ...DEFAULT_SEARCH, window: range ?? DEFAULT_SEARCH.window });

	await page.getByLabelText("From", { exact: true }).fill("2026-08-10");
	expect(searches.at(-1)?.window).toEqual(
		customWindow("2026-08-10", "2026-08-31"),
	);
	await page.getByLabelText("To", { exact: true }).fill("2026-08-20");
	expect(searches.at(-1)?.window).toEqual(
		customWindow("2026-08-10", "2026-08-20"),
	);
});

// Kills filter menus in the phone's Filters sheet that open past the bottom
// of the screen, where options are reached only by scrolling the sheet, or
// beside their chip rather than below it, and, on a short phone where the
// sheet scrolls, a menu left partly out of view.
test("on a phone, every option of a filter menu in the Filters sheet is on screen or a scroll of the menu away", async () => {
	const { api } = fakeApi(() => new Promise<never>(() => {}));
	for (const [width, height] of [
		[390, 844],
		[375, 560],
	] as const) {
		await page.viewport(width, height);
		mount(api);
		await page.getByRole("button", { name: "Filters, none applied" }).click();
		const sheet = page.getByRole("dialog", { name: "Filters" });

		for (const [name, count] of [
			["adapter", ADAPTERS.length + 1],
			["alerts", 2],
		] as const) {
			const chip = sheet.getByRole("button", {
				name: new RegExp(`^${name} `),
			});
			await chip.click();
			const list = page
				.getByRole("menu", { name: `Filter by ${name}` })
				.element() as HTMLElement;
			expect(list.getBoundingClientRect().top).toBeGreaterThanOrEqual(
				chip.element().getBoundingClientRect().bottom,
			);
			const items = [
				...list.querySelectorAll<HTMLElement>('[role="menuitemradio"]'),
			];
			expect(items).toHaveLength(count);
			for (const item of items) {
				list.scrollTop +=
					item.getBoundingClientRect().top - list.getBoundingClientRect().top;
				const box = item.getBoundingClientRect();
				const hit = document.elementFromPoint(
					box.left + box.width / 2,
					box.top + box.height / 2,
				);
				expect(
					hit !== null && item.contains(hit),
					`${height}: ${item.textContent}`,
				).toBe(true);
			}
			await userEvent.keyboard("{Escape}");
			await expect.element(sheet).toBeVisible();
		}
		dispose?.();
		dispose = undefined;
		document.body.replaceChildren();
	}
});
