import "@bencherdev/ui/styles.css";
import "../../styles/console.css";
import "../explore.css";
import "../../plot/plot.css";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { type Locator, commands, page, userEvent } from "vitest/browser";
import { axeInBothThemes } from "../../axe/scan";
import {
	BLAKE3,
	CYCLES,
	ENCODE,
	INSTRUCTIONS,
	LATENCY,
	MEASURES,
	OPS,
	doubleCycles,
	latencyRate,
	mountExplore,
} from "./testing";

let explore: ReturnType<typeof mountExplore> | undefined;
// The clock goes on by itself for the page's queries, and `pause` jumps ahead.
beforeEach(() => {
	vi.useFakeTimers({
		toFake: ["setTimeout", "clearTimeout"],
		shouldAdvanceTime: true,
	});
});
afterEach(() => {
	explore?.dispose();
	explore = undefined;
	vi.useRealTimers();
});

const WIDE = 1280;
const PHONE = 390;

const measures = page.getByRole("group", { name: "Measures" });
const row = page.getByRole("group", { name: "Formula" });
const field = {
	expression: row.getByRole("combobox", { name: "Formula" }),
	name: row.getByRole("textbox", { name: "Name" }),
	units: row.getByRole("combobox", { name: "Units" }),
};
const suggestions = row.getByRole("option");
const undo = row.getByRole("button", { name: "Undo" });
const add = measures.getByRole("button", { name: "Add measure" });
const sheet = page.getByRole("dialog", { name: "Query" });
const pill = page.getByText("Unsaved changes");
const value = (title: string) =>
	measures.getByRole("button", { name: `${title}, edit the formula` });

const textOf = (locator: Locator) => locator.element().textContent;
const inputOf = (locator: Locator) => locator.element() as HTMLInputElement;
const titles = () =>
	[...measures.element().querySelectorAll(".ex-val")].map(
		(each) => each.querySelector(".ui-trunc")?.textContent,
	);
const faultIn = () =>
	document.querySelector(".ex-fwrong > .ferror")?.textContent;
const count = () => document.querySelector(".ex-fcount")?.textContent;
const dirty = () =>
	pill
		.elements()
		.some((each) => each.checkVisibility({ visibilityProperty: true }));

/** How long a draft waits to draw. */
const APPLY = 200;
const realTimeout = setTimeout;
/**
 * Longer than a draft waits to draw, and than its answer takes to arrive.
 * The jump takes no real time, and what the browser moves by frames needs some to show.
 */
const pause = async () => {
	await vi.advanceTimersByTimeAsync(APPLY);
	await new Promise((resolve) => realTimeout(resolve, 60));
};
/** Types over the expression in this very task, so a test can act inside the wait. */
const typeNow = (text: string) => {
	const input = inputOf(field.expression);
	input.value = text;
	input.dispatchEvent(new InputEvent("input", { bubbles: true }));
};

/** Mounts Explore at a width, with the Query sheet open on a phone. */
const open = async (
	width: number,
	...given: Parameters<typeof mountExplore>
) => {
	await page.viewport(width, width === PHONE ? 844 : 1200);
	explore = mountExplore(...given);
	if (width === PHONE) {
		await page.getByRole("button", { name: /^measures / }).click();
	}
	await expect.element(measures).toBeVisible();
	return explore;
};
/** `New formula` of the add menu, with `text` in its search. */
const create = async (text = "") => {
	await add.click();
	if (text) {
		await userEvent.keyboard(text);
	}
	await page.getByRole("menuitem", { name: "New formula" }).click();
	await expect.element(field.expression).toHaveFocus();
};
const reopen = async (title: string) => {
	await value(title).click();
	await expect.element(field.expression).toHaveFocus();
};
const type = async (key: keyof typeof field, text: string) => {
	await field[key].fill(text);
	await pause();
};
/** What the editor asks for before a formula opens. */
const LOADING = "/measures?per_page=255";
/** The row's Done, or on a phone the sheet's. */
const done = () =>
	page.getByRole("button", { name: "Done", exact: true }).click();

describe.each([WIDE, PHONE])("at %i px", (width) => {
	// Kills a new formula that draws a measure's axis on the way, one that never
	// draws, one that asks before it is typed out, a count of other lines, and a
	// Done that loses the focus.
	test("a throughput is typed from nothing: names bind, units are picked, and Done gives the focus to its value", async () => {
		const page_ = await open(width);
		await create();
		expect(inputOf(field.expression).value).toBe("latency");
		// All of it is selected, so typing replaces it.
		await userEvent.keyboard("1e9 * inp");
		await expect.element(suggestions).toHaveTextContent("input_bytes=65536");
		await userEvent.keyboard("{Enter} / lat");
		await expect.element(suggestions.first()).toHaveTextContent("Latency");
		await userEvent.keyboard("{Tab}");
		expect(inputOf(field.expression).value).toBe("1e9 * input_bytes / latency");
		await expect.poll(count).toBe("2 lines");
		expect(page_.columns()).toEqual(["Latency", "1e9 * input_bytes / latency"]);
		expect(inputOf(field.units).value).toBe("unitless");

		await field.name.fill("Throughput");
		await field.units.click();
		await userEvent.keyboard("bytes / s");
		await expect
			.element(suggestions.first())
			.toHaveTextContent("bytes / second (B/s)");
		await userEvent.keyboard("{ArrowDown}{Enter}");
		expect(inputOf(field.units).value).toBe("bytes / second (B/s)");
		await done();
		await expect.element(row).not.toBeInTheDocument();
		await expect
			.poll(() => page_.query().measures)
			.toEqual([
				LATENCY,
				{
					expression: "1e9 * input_bytes / latency",
					name: "Throughput",
					units: "bytes / second (B/s)",
					variables: {
						input_bytes: { parameter: "input_bytes" },
						latency: { measure: LATENCY },
					},
				},
			]);
		if (width === WIDE) {
			await expect.element(value("Throughput")).toHaveFocus();
		} else {
			await expect.element(sheet).not.toBeInTheDocument();
		}
	});

	// Kills a Done that closes over a fault, one that leaves the reader elsewhere
	// than the field with it, an Undo that forgets any part of the formula, and an
	// Undo on what nobody touched.
	test.each([
		["expression", "1e9 / latency )", "unexpected )"],
		["expression", "1e9 / latency / n", "n is not bound"],
		["name", "n".repeat(65), "name 65 of 64"],
		["units", " ", "no units"],
	] as const)(
		"a fault of the %s holds Done, and Undo puts the formula back",
		async (key, text, said) => {
			const page_ = await open(width, {
				measures: [LATENCY, latencyRate],
				plot: true,
			});
			const before = page_.query();
			await reopen("1e9 / latency");
			await expect.element(undo).not.toBeInTheDocument();
			await type("expression", "2e9 / latency");
			await type(key, text);
			expect(page_.columns()).toEqual(["Latency", "2e9 / latency"]);
			await done();
			await expect.element(field[key]).toHaveFocus();
			// The focus Done moved opens no menu over the fault.
			expect(suggestions.elements()).toEqual([]);
			expect(faultIn()).toBe(said);
			expect(inputOf(field[key]).getAttribute("aria-invalid")).toBe("true");
			expect(dirty()).toBe(true);
			await undo.click();
			await expect.element(row).not.toBeInTheDocument();
			await expect.element(value("1e9 / latency")).toHaveFocus();
			await expect.poll(page_.query).toEqual(before);
			await expect.poll(dirty).toBe(false);
		},
	);

	// Kills an Escape that closes the row from under an open menu, one that keeps
	// an edit the plot has drawn or not, and on a phone one that closes the sheet.
	test("Escape closes a menu, then puts the formula back", async () => {
		const page_ = await open(width, { measures: [LATENCY, latencyRate] });
		const before = page_.query();
		await reopen("1e9 / latency");
		await type("expression", "2e9 / latency");
		await userEvent.keyboard(" + cyc");
		await expect.element(suggestions).toBeVisible();
		await userEvent.keyboard("{Escape}");
		await expect.element(suggestions).not.toBeInTheDocument();
		await expect.element(field.expression).toHaveFocus();
		await userEvent.keyboard("{Escape}");
		await expect.element(value("1e9 / latency")).toHaveFocus();
		await pause();
		expect(page_.query()).toEqual(before);
		if (width === PHONE) {
			await expect.element(sheet).toBeVisible();
			await userEvent.keyboard("{Escape}");
			await expect.element(sheet).not.toBeInTheDocument();
		}
	});

	// Kills an Undo that a closing menu moves from under the mouse.
	test("Undo takes 1 press while a menu is open over it", async () => {
		const page_ = await open(width, { measures: [LATENCY, latencyRate] });
		await reopen("1e9 / latency");
		await field.expression.fill("1e9 / latency ) + cyc");
		await expect.element(suggestions).toHaveTextContent("Cycles");
		await undo.hover();
		await commands.mouseDown();
		await commands.mouseUp();
		await expect.element(row).not.toBeInTheDocument();
		await expect.poll(page_.columns).toEqual(["Latency", "1e9 / latency"]);
	});

	// Kills a draft nobody touched that holds the reader, or that changes the
	// plot, and one edited down to a measure that is lost or keeps a formula's
	// form.
	test("Done drops a new formula nobody touched, and adds one edited to a measure as that measure", async () => {
		const page_ = await open(width);
		const { length } = page_.shown;
		await create();
		expect(faultIn()).toBeUndefined();
		await done();
		await expect.element(row).not.toBeInTheDocument();
		expect(page_.shown).toHaveLength(length);

		if (width === PHONE) {
			await page.getByRole("button", { name: /^measures / }).click();
		} else {
			await expect.element(add).toHaveFocus();
		}
		await create();
		await type("expression", "cycles");
		expect([page_.columns(), faultIn(), count()]).toEqual([
			["Latency"],
			undefined,
			undefined,
		]);
		expect(inputOf(field.units).readOnly).toBe(true);
		expect(inputOf(field.units).value).toBe("cycles");
		await done();
		await expect.poll(() => page_.query().measures).toEqual([LATENCY, CYCLES]);
	});

	// Kills a formula whose variable is a deleted measure drawn as bound, one that
	// holds a reader who changed nothing, and one that offers what is gone.
	test("a deleted measure leaves its variable unbound, and binding it draws again", async () => {
		const page_ = await open(width, {
			measures: [INSTRUCTIONS, latencyRate],
			deleted: [LATENCY],
			plot: true,
		});
		const { length } = page_.shown;
		await reopen("1e9 / latency");
		expect(faultIn()).toBe("latency is not bound");
		await expect.element(undo).not.toBeInTheDocument();
		expect(dirty()).toBe(false);
		await done();
		await expect.element(row).not.toBeInTheDocument();
		expect(page_.shown).toHaveLength(length);

		if (width === PHONE) {
			await page.getByRole("button", { name: /^measures / }).click();
		}
		await reopen("1e9 / latency");
		await row.getByRole("button", { name: "Bind latency" }).click();
		const menu = page.getByRole("menu", { name: "Bind latency" });
		await expect
			.element(menu.getByRole("menuitem", { name: /^Cycles/ }))
			.toBeVisible();
		await expect
			.element(menu.getByRole("menuitem", { name: /^Latency/ }))
			.not.toBeInTheDocument();
		await menu.getByRole("menuitem", { name: /^Cycles/ }).click();
		// The control that opened the menu has the focus back, now that it reads something.
		await expect
			.element(
				row.getByRole("button", { name: "Cycles cycles, read by latency" }),
			)
			.toHaveFocus();
		await expect.poll(count).toBe("2 lines");
		expect(dirty()).toBe(true);
	});

	// Kills an identity's metric that cannot be picked, a named metric that draws
	// nothing, a pick that cannot go back to the Metrics box, and a menu of the
	// names in the box alone.
	test("a variable's metric is picked from every name its measure has", async () => {
		const page_ = await open(width);
		await create();
		const metric = () =>
			row.getByRole("button", { name: /, metric of latency$/ });
		await metric().click();
		const menu = page.getByRole("menu", { name: "Metric of latency" });
		await expect
			.element(menu.getByRole("menuitemradio", { name: /^Metrics box/ }))
			.toHaveAttribute("aria-checked", "true");
		await menu.getByRole("menuitemradio", { name: "p99" }).click();
		await expect.element(metric()).toHaveFocus();
		await expect.poll(count).toBe("2 lines");
		expect(page_.query().measures[1]).toEqual({
			expression: "latency",
			variables: { latency: { measure: LATENCY, metric: "p99" } },
		});
		await metric().click();
		await menu.getByRole("menuitemradio", { name: /^Metrics box/ }).click();
		await pause();
		// Back to what it opened as, it waits again, and what it drew last stays.
		expect(count()).toBeUndefined();
	});

	// Kills a list of units that takes the focus as Tab leaves the field, and a Tab
	// that changes them.
	test("Tab goes through the fields and leaves the units as they are", async () => {
		await open(width, { measures: [LATENCY, latencyRate] });
		await reopen("1e9 / latency");
		await userEvent.keyboard("{Tab}");
		await expect.element(field.name).toHaveFocus();
		await userEvent.keyboard("{Tab}");
		await expect.element(field.units).toHaveFocus();
		const list = row.getByRole("listbox", { name: "Units" });
		await expect.element(list).toBeVisible();
		const { scrollHeight, clientHeight } = list.element();
		expect(scrollHeight).toBeGreaterThan(clientHeight);
		await userEvent.keyboard("{Tab}");
		await expect.element(list).not.toBeInTheDocument();
		await expect
			.element(
				width === WIDE
					? row.getByRole("button", { name: "Done" })
					: row.getByRole("button", { name: /, read by latency$/ }),
			)
			.toHaveFocus();
		expect(inputOf(field.units).value).toBe(OPS);
		await userEvent.keyboard("{Shift>}{Tab}{/Shift}");
		await expect.element(list).toBeVisible();
		await userEvent.keyboard("{Shift>}{Tab}{/Shift}");
		await expect.element(field.name).toHaveFocus();
		await expect.element(list).not.toBeInTheDocument();
	});

	// Kills targets a finger misses, and a row wider than the sheet or the page.
	test("nothing in the row is cut or scrolls the page", async () => {
		await open(width, { measures: [LATENCY, latencyRate] });
		await reopen("1e9 / latency");
		await type(
			"expression",
			`${"1e9 / latency_of_a_whole_hash".padEnd(32, "x")}`,
		);
		await userEvent.keyboard("{Escape}");
		expect(document.documentElement.scrollWidth).toBe(width);
		const box = row.element().getBoundingClientRect();
		for (const control of row.element().querySelectorAll("button, input")) {
			const { height, left, right } = control.getBoundingClientRect();
			expect(left).toBeGreaterThanOrEqual(box.left);
			expect(right).toBeLessThanOrEqual(box.right);
			if (width === PHONE) {
				expect(height, control.outerHTML).toBeGreaterThanOrEqual(44);
			}
		}
	});
});

describe("the add menu", () => {
	// Kills a search that Enter takes nothing from, one that takes a formula over
	// a measure it names, and one that takes a choice of an earlier text.
	test("Enter takes the first measure that matches, or else New formula, with the text", async () => {
		const page_ = await open(WIDE);
		await add.click();
		await userEvent.keyboard("cache{Enter}");
		await expect.poll(page_.columns).toEqual(["Latency", "Cache References"]);
		await expect.element(row).not.toBeInTheDocument();
		await expect.element(add).toHaveFocus();

		await add.click();
		await userEvent.keyboard("1e9 / lat{Enter}");
		await expect.element(field.expression).toHaveFocus();
		expect(inputOf(field.expression).value).toBe("1e9 / lat");
		expect(inputOf(field.expression).selectionStart).toBe(9);
		await expect.element(suggestions.first()).toHaveTextContent("Latency");
	});

	// Kills New formula dropped by a search, below the measures, or missing from
	// the rows the arrows reach; and a mark on another choice than Enter takes.
	test("New formula is first whatever the search holds, and what Enter takes is marked", async () => {
		await open(WIDE);
		await add.click();
		const items = page.getByRole("menuitem");
		const taken = () =>
			document.querySelector(".ui-menu-item[data-active]")?.textContent;
		await expect.element(items.nth(1)).toHaveTextContent("Cyclescycles");
		await expect.element(items.first()).toHaveTextContent("New formula");
		expect(taken()).toBe("New formula");
		await userEvent.keyboard("inst");
		await expect.poll(() => items.elements().length).toBe(2);
		expect(taken()).toBe("Instructionsinstructions");
		expect(
			page
				.getByRole("searchbox")
				.element()
				.getAttribute("aria-activedescendant"),
		).toBe(document.querySelector("[data-active]")?.id);
		await userEvent.keyboard("zzz");
		await expect.poll(taken).toBe("New formula");
		await userEvent.keyboard("{ArrowDown}");
		await expect.element(items.first()).toHaveFocus();
		await userEvent.keyboard("{Escape}");
		await expect.element(add).toHaveFocus();
	});

	// Kills text dropped by the draft that is open, a second draft beside a held
	// one, and text that comes back after it was taken.
	test("text typed for a new formula waits while a fault holds the open one", async () => {
		const page_ = await open(WIDE, { measures: [LATENCY, latencyRate] });
		await reopen("1e9 / latency");
		await type("expression", "1e9 / latency )");
		await add.click();
		await userEvent.keyboard("instructions / cycles{Enter}");
		await expect.element(field.expression).toHaveFocus();
		expect(inputOf(field.expression).value).toBe("1e9 / latency )");
		await type("expression", "2e9 / latency");
		await add.click();
		const search = page.getByRole("searchbox");
		await expect.element(search).toHaveValue("instructions / cycles");
		await userEvent.keyboard("{Enter}");
		await expect.element(field.expression).toHaveValue("instructions / cycles");
		await expect
			.poll(page_.columns)
			.toEqual(["Latency", "2e9 / latency", "instructions / cycles"]);
		await add.click();
		await expect.element(search).toHaveValue("");
	});

	// Kills an open draft counted out of the 8.
	test("the open formula takes its place among the 8 columns", async () => {
		await open(WIDE, {
			measures: MEASURES.slice(0, 7).map(({ uuid }) => uuid),
		});
		await create();
		await expect
			.element(measures.getByRole("button", { name: "Add measure, 8 of 8" }))
			.toBeVisible();
		await measures
			.getByRole("button", { name: "Remove formula Latency" })
			.click();
		await expect.element(add).toHaveFocus();
	});
});

describe("the word at the caret", () => {
	// Kills a menu that stays for the word the caret left, whose pick lands there,
	// and arrows that move the caret in place of the highlight.
	test("is what the menu is for, by the keys and by a press", async () => {
		await open(WIDE);
		await create();
		await field.expression.fill("cy / la");
		await expect.element(suggestions.first()).toHaveTextContent("Latency");
		await userEvent.keyboard("{Home}");
		await expect.element(suggestions).not.toBeInTheDocument();
		await userEvent.keyboard("{ArrowRight}{ArrowRight}c");
		await expect.element(suggestions.first()).toBeVisible();
		await userEvent.keyboard("{Escape}{Backspace}");
		await expect.element(suggestions.first()).toHaveTextContent("Cycles");
		await userEvent.keyboard("{ArrowDown}");
		const highlighted = () =>
			row
				.getByRole("option", { selected: true })
				.elements()
				.map((each) => each.textContent);
		const second = suggestions.elements()[1]?.textContent;
		expect(highlighted()).toEqual([second]);
		expect(
			inputOf(field.expression).getAttribute("aria-activedescendant"),
		).toBe(suggestions.elements()[1]?.id);
		await userEvent.keyboard("{ArrowUp}{Enter}");
		await expect.element(field.expression).toHaveValue("cycles / la");
		expect(inputOf(field.expression).selectionStart).toBe(6);
	});
});

describe("the draft on the plot", () => {
	// Kills an entry of the history for each pause, and one pushed by an edit
	// taken back.
	test("an editing session is 1 entry of the history", async () => {
		const page_ = await open(WIDE);
		await create();
		await type("expression", "1e9 / latency");
		await type("expression", "2e9 / latency");
		await type("name", "Rate");
		await done();
		expect(page_.columns()).toEqual(["Latency", "2e9 / latency"]);
		page_.back();
		await expect.poll(page_.columns).toEqual(["Latency"]);
	});

	// Kills a draft drawn at each key, a key that does not start the wait again,
	// and a wait that is shorter or longer.
	test("a draft draws once the reader stops typing", async () => {
		const page_ = await open(WIDE, { measures: [latencyRate] });
		await reopen("1e9 / latency");
		const { length } = page_.shown;
		vi.setTimerTickMode("manual");
		typeNow("2e9 / latency");
		await vi.advanceTimersByTimeAsync(APPLY - 1);
		typeNow("3e9 / latency");
		await vi.advanceTimersByTimeAsync(APPLY - 1);
		expect(page_.shown).toHaveLength(length);
		// A poll would move the clock as well.
		await vi.advanceTimersByTimeAsync(1);
		expect(page_.columns()).toEqual(["3e9 / latency"]);
		expect(page_.shown).toHaveLength(length + 1);
	});

	// Kills a draft whose own link reads as another plot's, which closes it.
	test("a draft draws beside a value that the browser respells", async () => {
		const page_ = await open(WIDE, { metrics: ["p99's"] });
		await create("1e9 / latency");
		await expect.poll(page_.columns).toEqual(["Latency", "1e9 / latency"]);
		await pause();
		await expect.element(row).toBeVisible();
	});

	// Kills a name that stays unbound since it was typed before the variants
	// arrived.
	test("a name typed before the variants arrive binds once they do", async () => {
		const page_ = await open(WIDE, { measures: [] });
		const release = page_.hold("/variants");
		await create("1e9 * input_bytes / latency");
		await pause();
		expect(faultIn()).toBe("input_bytes is not bound");
		release();
		await expect.poll(page_.columns).toEqual(["1e9 * input_bytes / latency"]);
		expect(faultIn()).toBeUndefined();
	});

	// Kills a draft that draws its measure's axis on the way to a formula, and one
	// that takes away what it drew while it has a fault or is only a measure.
	test("only a valid formula reaches the plot, and what it drew last stays", async () => {
		const page_ = await open(WIDE);
		await create();
		const drew = new Set<string>();
		for (const key of "instructions / cycles") {
			await userEvent.keyboard(key);
			await pause();
			drew.add(page_.columns().join(" | "));
		}
		// Each menu that opened by itself left the focus in the field.
		expect(inputOf(field.expression).value).toBe("instructions / cycles");
		expect([...drew]).toEqual(["Latency", "Latency | instructions / cycles"]);
		await type("expression", "instructions /");
		await type("expression", "instructions");
		expect(page_.columns()).toEqual(["Latency", "instructions / cycles"]);
		await userEvent.keyboard("{Escape}");
		await expect.poll(page_.columns).toEqual(["Latency"]);
	});

	// Kills an edit typed back that leaves the plot changed, by a space or by the
	// form it is sent in.
	test("a formula typed back to what it was leaves the plot as it was saved", async () => {
		// With a space that the editor would not send.
		const spaced = { ...latencyRate, expression: " 1e9 / latency" };
		const page_ = await open(WIDE, { measures: [spaced], plot: true });
		const before = page_.query();
		await reopen("1e9 / latency");
		await type("expression", "2e9 / latency");
		await expect.poll(dirty).toBe(true);
		await type("expression", "1e9 / latency");
		await expect.poll(dirty).toBe(false);
		expect(page_.query()).toEqual(before);
	});

	// Kills an edit inside the wait lost by Done, by another formula, or by a
	// measure added or removed beside it.
	test("an edit is kept by whatever comes before it has drawn", async () => {
		const page_ = await open(WIDE, {
			measures: [LATENCY, latencyRate, doubleCycles],
		});
		await reopen("1e9 / latency");
		await field.expression.fill("2e9 / latency");
		await value("cycles * 2").click();
		await expect.element(field.expression).toHaveValue("cycles * 2");
		expect(page_.columns()[1]).toBe("2e9 / latency");
		await field.expression.fill("cycles * 3");
		await measures
			.getByRole("button", { name: "Remove measure Latency" })
			.click();
		await expect.poll(page_.columns).toEqual(["2e9 / latency", "cycles * 3"]);
		// The draft is still its own column, one place up.
		await type("expression", "cycles * 4");
		expect(page_.columns()).toEqual(["2e9 / latency", "cycles * 4"]);
		await field.expression.fill("cycles * 5");
		await add.click();
		await page.getByRole("menuitem", { name: /^Instructions/ }).click();
		await expect
			.poll(page_.columns)
			.toEqual(["2e9 / latency", "cycles * 5", "Instructions"]);
		await field.expression.fill("cycles * 6");
		await done();
		await expect
			.poll(page_.columns)
			.toEqual(["2e9 / latency", "cycles * 6", "Instructions"]);
	});

	// Kills a measure added after a draft that waits, which then draws in its
	// place, and Undo that takes the measure away.
	test("a measure added beside a formula that waits goes before it", async () => {
		const page_ = await open(WIDE);
		await create();
		await add.click();
		await page.getByRole("menuitem", { name: /^Cycles/ }).click();
		await expect.poll(titles).toEqual(["Latency", "Cycles", "Latency"]);
		await type("expression", "1e9 / latency");
		expect(page_.columns()).toEqual(["Latency", "Cycles", "1e9 / latency"]);
		await field.expression.click();
		await userEvent.keyboard("{Escape}");
		await expect.poll(page_.columns).toEqual(["Latency", "Cycles"]);
	});

	// Kills an Escape that leaves the plot without the focus the edit cleared, and
	// one that brings back a focus the reader took away.
	test("Escape gives back the focused line that the edit cleared", async () => {
		const page_ = await open(WIDE, { measures: [LATENCY, latencyRate] });
		const focus = page.getByRole("button", { name: /^Focus line/ }).first();
		await focus.click();
		await expect.poll(() => page_.query().focus).toBeDefined();
		const line = page_.query().focus;
		await reopen("1e9 / latency");
		await type("expression", "2e9 / latency");
		expect(page_.query().focus).toBeUndefined();
		await userEvent.keyboard("{Escape}");
		await expect.poll(() => page_.query().focus).toBe(line);

		await reopen("1e9 / latency");
		await type("name", "Rate");
		// A name draws the same lines, so the focus stays.
		expect(page_.query().focus).toBe(line);
		await page.getByRole("button", { name: /^Clear focus/ }).click();
		await type("expression", "2e9 / latency");
		await field.expression.click();
		await userEvent.keyboard("{Escape}");
		await expect.poll(page_.columns).toEqual(["Latency", "1e9 / latency"]);
		expect(page_.query().focus).toBeUndefined();

		// Cleared by the edit, then chosen and taken away by the reader.
		await focus.click();
		await expect.poll(() => page_.query().focus).toBe(line);
		await reopen("1e9 / latency");
		await type("expression", "2e9 / latency");
		expect(page_.query().focus).toBeUndefined();
		await focus.click();
		await page.getByRole("button", { name: /^Clear focus/ }).click();
		await field.expression.click();
		await userEvent.keyboard("{Escape}");
		await expect.poll(page_.columns).toEqual(["Latency", "1e9 / latency"]);
		expect(page_.query().focus).toBeUndefined();
	});
});

/** Presses `New formula` with `text` in the search, whether or not it opens. */
const ask = async (text: string) => {
	await add.click();
	await page.getByRole("searchbox").fill(text);
	await page.getByRole("menuitem", { name: "New formula" }).click();
};
/** What the add menu's search opens with. */
const waiting = async () => {
	await add.click();
	const { value } = inputOf(page.getByRole("searchbox"));
	await userEvent.keyboard("{Escape}");
	return value;
};

describe("while the editor loads", () => {
	// Kills text lost to a load that fails, a message under the sheet, a failure
	// that no later press gets past, and a message that outlives it.
	test.each([WIDE, PHONE])(
		"a load that fails says so over the page, and the text waits: %i px",
		async (width) => {
			const page_ = await open(width);
			const release = page_.hold(LOADING);
			await ask("1e9 / latency");
			await release(new Error("dropped"));
			await expect
				.element(page.getByRole("alert"))
				.toHaveTextContent("The formula editor did not load");
			await expect.element(sheet).not.toBeInTheDocument();
			expect(row.elements()).toEqual([]);
			if (width === PHONE) {
				await page.getByRole("button", { name: /^measures / }).click();
			}
			await add.click();
			await expect
				.element(page.getByRole("searchbox"))
				.toHaveValue("1e9 / latency");
			const releaseAgain = page_.hold(LOADING);
			await userEvent.keyboard("{Enter}");
			// It goes before the row comes, so it moves no field.
			await expect
				.poll(() => document.querySelector('[role="alert"]'))
				.toBeNull();
			expect(row.elements()).toEqual([]);
			releaseAgain();
			await expect.element(field.expression).toHaveValue("1e9 / latency");
			expect(document.querySelector('[role="alert"]')).toBeNull();
			expect(await waiting()).toBe("");
		},
	);

	// Kills text lost to the failed load of a formula that has none.
	test("the text of a new formula waits though another was pressed and the load fails", async () => {
		const page_ = await open(WIDE, { measures: [LATENCY, latencyRate] });
		const release = page_.hold(LOADING);
		await ask("cycles * 2");
		await value("1e9 / latency").click();
		await release(new Error("dropped"));
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("The formula editor did not load");
		expect(await waiting()).toBe("cycles * 2");
	});

	// Kills the text of a new formula lost to one opened before it could, and text
	// that comes back though it opened.
	test("the text of a new formula waits when another opens first", async () => {
		const page_ = await open(WIDE, { measures: [LATENCY, latencyRate] });
		const release = page_.hold(LOADING);
		await ask("cycles * 2");
		await value("1e9 / latency").click();
		release();
		await expect.element(field.expression).toHaveValue("1e9 / latency");
		expect(await waiting()).toBe("cycles * 2");
		await done();
		explore?.dispose();

		const again = await open(WIDE);
		const releaseAgain = again.hold(LOADING);
		await ask("cycles * 2");
		await ask("cycles * 3");
		releaseAgain();
		await expect.element(field.expression).toHaveValue("cycles * 3");
		expect(await waiting()).toBe("cycles * 2");
		// What has opened waits no more.
		await create();
		expect(await waiting()).toBe("");
	});

	// Kills a formula that opens later in a sheet the reader closed, and its text
	// lost.
	test("the sheet's Done leaves the formula closed, and its text waits", async () => {
		const page_ = await open(PHONE);
		const release = page_.hold(LOADING);
		await ask("1e9 / latency");
		await done();
		await expect.element(sheet).not.toBeInTheDocument();
		release();
		await pause();
		expect(page_.columns()).toEqual(["Latency"]);
		await page.getByRole("button", { name: /^measures / }).click();
		await expect.element(measures).toBeVisible();
		expect(row.elements()).toEqual([]);
		expect(await waiting()).toBe("1e9 / latency");
	});

	// Kills a load the reader gave up on that closes the sheet they opened since,
	// for a message about nothing they wait for.
	test("a load given up on fails without a word", async () => {
		const page_ = await open(PHONE);
		const release = page_.hold(LOADING);
		await ask("1e9 / latency");
		await done();
		await expect.element(sheet).not.toBeInTheDocument();
		await page.getByRole("button", { name: /^measures / }).click();
		await expect.element(measures).toBeVisible();
		await release(new Error("dropped"));
		await pause();
		expect(document.querySelector('[role="alert"]')).toBeNull();
		await expect.element(sheet).toBeVisible();
		expect(await waiting()).toBe("1e9 / latency");
	});

	// Kills a new formula that takes the place of a column added since.
	test("a column added stays, and the formula goes after it", async () => {
		const page_ = await open(WIDE);
		const release = page_.hold(LOADING);
		await add.click();
		await userEvent.keyboard("1e9 / latency");
		await page.getByRole("menuitem", { name: "New formula" }).click();
		await add.click();
		await page.getByRole("menuitem", { name: /^Cycles/ }).click();
		await expect.poll(page_.columns).toEqual(["Latency", "Cycles"]);
		release();
		await expect.element(field.expression).toHaveValue("1e9 / latency");
		await expect
			.poll(page_.columns)
			.toEqual(["Latency", "Cycles", "1e9 / latency"]);
	});

	// Kills a formula opened by a place that another column has since, and one
	// opened though the reader removed it.
	test("the formula pressed opens where it is now, or not at all", async () => {
		const page_ = await open(WIDE, {
			measures: [LATENCY, latencyRate, doubleCycles],
		});
		const release = page_.hold(LOADING);
		await value("1e9 / latency").click();
		await measures
			.getByRole("button", { name: "Remove measure Latency" })
			.click();
		release();
		await expect.element(field.expression).toHaveValue("1e9 / latency");
		await done();
		explore?.dispose();

		const again = await open(WIDE, { measures: [latencyRate, doubleCycles] });
		const releaseAgain = again.hold(LOADING);
		await value("1e9 / latency").click();
		await measures
			.getByRole("button", { name: "Remove formula 1e9 / latency" })
			.click();
		releaseAgain();
		await pause();
		expect(row.elements()).toEqual([]);
		expect(again.columns()).toEqual(["cycles * 2"]);
	});

	// Kills a formula past the 8 the query reads, and its text lost.
	test("a new formula whose place was taken waits in the add menu", async () => {
		const page_ = await open(WIDE, {
			measures: MEASURES.slice(0, 7).map(({ uuid }) => uuid),
		});
		const release = page_.hold(LOADING);
		await add.click();
		await userEvent.keyboard("1e9 / latency");
		await page.getByRole("menuitem", { name: "New formula" }).click();
		await add.click();
		await page.getByRole("menuitem", { name: /^Build Time/ }).click();
		await expect.poll(page_.columns).toHaveLength(8);
		release();
		await pause();
		expect(row.elements()).toEqual([]);
		await measures
			.getByRole("button", { name: "Remove measure Build Time" })
			.click();
		await add.click();
		await expect
			.element(page.getByRole("searchbox"))
			.toHaveValue("1e9 / latency");
	});
});

describe("the open formula's cross", () => {
	const cross = measures.getByRole("button", { name: /^Remove formula/ });
	const byMouse = () => cross.click();
	const byKeyboard = async () => {
		(cross.element() as HTMLElement).focus();
		await userEvent.keyboard("{Enter}");
	};

	// Kills a focus left on the cross of a row that goes with the formula.
	test.each([
		["untouched", undefined],
		["edited", "2e9 / latency"],
		["faulty", "2e9 / latency )"],
	])("gives the focus to Add measure: a formula %s", async (_, text) => {
		for (const press of [byMouse, byKeyboard]) {
			const page_ = await open(WIDE, { measures: [LATENCY, latencyRate] });
			await reopen("1e9 / latency");
			if (text) {
				await type("expression", text);
			}
			await press();
			await expect.element(row).not.toBeInTheDocument();
			await expect.element(add).toHaveFocus();
			await expect.poll(page_.columns).toEqual(["Latency"]);
			explore?.dispose();
		}
	});

	test.each([
		["drawn", undefined],
		["drawn, then faulty", "1e9 / latency )"],
	])("gives the focus to Add measure: a new one %s", async (_, text) => {
		for (const press of [byMouse, byKeyboard]) {
			const page_ = await open(WIDE);
			await create("1e9 / latency");
			await expect.poll(page_.columns).toHaveLength(2);
			if (text) {
				await type("expression", text);
			}
			await press();
			await expect.element(row).not.toBeInTheDocument();
			await expect.element(add).toHaveFocus();
			await expect.poll(page_.columns).toEqual(["Latency"]);
			explore?.dispose();
		}
	});

	// Kills a focus that skips the value that takes the place.
	test("gives the focus to the next value's", async () => {
		await open(WIDE, { measures: [latencyRate, CYCLES] });
		await reopen("1e9 / latency");
		await cross.click();
		await expect
			.element(measures.getByRole("button", { name: "Remove measure Cycles" }))
			.toHaveFocus();
	});
});

describe("a name bound to nothing", () => {
	// Kills a fault for a word whose menu is open, and one that stays silent
	// once that menu is closed.
	test("is no fault while its menu offers what it may become", async () => {
		await open(WIDE);
		await create();
		await userEvent.keyboard("1e9 * inp");
		await expect.element(suggestions).toHaveTextContent("input_bytes=65536");
		expect(faultIn()).toBeUndefined();
		await userEvent.keyboard("{Escape}");
		await expect.poll(faultIn).toBe("inp is not bound");
	});

	// Kills a name that every object inherits taken for a bound one: as it is
	// typed, by its picker, by its pill, and by what the plot is sent.
	test("may be called constructor", async () => {
		const page_ = await open(WIDE);
		await create("latency * onstructor");
		inputOf(field.expression).setSelectionRange(10, 10);
		await userEvent.keyboard("c");
		await expect.element(suggestions.first()).toBeVisible();
		const loose = row.getByRole("button", { name: "Bind constructor" });
		expect(loose.elements()).toEqual([]);
		await userEvent.keyboard("{Escape}");
		await expect.element(loose).toBeVisible();
		await expect.poll(faultIn).toBe("constructor is not bound");
		await pause();
		expect(page_.columns()).toEqual(["Latency"]);

		await field.expression.fill("2 * latency * constructor");
		const items = page.getByRole("menu", { name: "Bind constructor" });
		await items.getByRole("menuitem").first().click();
		await expect
			.poll(() => page_.query().measures[1])
			.toMatchObject({
				variables: { constructor: { parameter: "input_bytes" } },
			});
	});

	// Kills arrows that cannot reach the picker the field left the focus out of.
	test("has a picker that ArrowDown steps into from the field", async () => {
		const page_ = await open(WIDE);
		await create();
		await field.expression.fill("1e9 * zz / latency");
		const items = page.getByRole("menu", { name: "Bind zz" });
		await expect.element(items).toBeVisible();
		await expect.element(field.expression).toHaveFocus();
		await userEvent.keyboard("{ArrowDown}");
		await expect.element(items.getByRole("menuitem").first()).toHaveFocus();
		await userEvent.keyboard("{Enter}");
		await expect
			.poll(() => page_.query().measures[1])
			.toMatchObject({ variables: { zz: { parameter: "input_bytes" } } });
	});

	// Kills a metric's name whose picker opens on every parameter and measure.
	test("has a picker that starts on the metric it names", async () => {
		await open(WIDE);
		await create();
		await field.expression.fill("p99 / latency");
		const items = page
			.getByRole("menu", { name: "Bind p99" })
			.getByRole("menuitem");
		await expect.element(items).toHaveTextContent("p99Latency");
		await expect.element(page.getByRole("searchbox")).toHaveValue("p99");
	});
});

describe("the head", () => {
	// Kills a pin of a draft that is not drawn, a draft dropped by a save, a faulty
	// draft that reads as saved, and an Escape past what was saved.
	test("Pin and Save save what is drawn, and a faulty draft stays as an unsaved change", async () => {
		const page_ = await open(WIDE);
		await create("1e9 / latency");
		// Pressed before the draft has drawn, it is what the reader sees that is pinned.
		await page.getByRole("button", { name: "Pin to Plots" }).click();
		await expect.element(page.getByText('Pinned "')).toBeVisible();
		await expect
			.element(
				page.getByText(/^"blake3 .*, Latency and 1e9 \/ latency on main"$/),
			)
			.toBeVisible();
		expect(page_.plots[0]?.formulas).toHaveLength(2);
		expect(dirty()).toBe(false);
		expect(inputOf(field.expression).value).toBe("1e9 / latency");

		await type("expression", "1e9 / latency )");
		await expect.poll(dirty).toBe(true);
		await page.getByRole("button", { name: "Save", exact: true }).click();
		await pause();
		expect(page_.plots[0]?.formulas[1]?.expression).toBe("1e9 / latency");
		expect(dirty()).toBe(true);
		expect(inputOf(field.expression).value).toBe("1e9 / latency )");

		await type("expression", "2e9 / latency");
		await page.getByRole("button", { name: "Save", exact: true }).click();
		await expect.poll(dirty).toBe(false);
		await type("expression", "3e9 / latency");
		await field.expression.click();
		await userEvent.keyboard("{Escape}");
		await expect.poll(page_.columns).toEqual(["Latency", "2e9 / latency"]);
		expect(dirty()).toBe(false);
	});

	// Kills a message taken away for a formula that a fault keeps from opening.
	test("a failed Pin says so until a formula can open", async () => {
		const page_ = await open(WIDE, { measures: [latencyRate, doubleCycles] });
		await reopen("1e9 / latency");
		await type("expression", "1e9 / latency )");
		const release = page_.hold("/plots");
		await page.getByRole("button", { name: "Pin to Plots" }).click();
		await release(new Error("dropped"));
		const alert = page.getByRole("alert");
		await expect.element(alert).toHaveTextContent("did not pin the plot");
		await value("cycles * 2").click();
		await expect.element(field.expression).toHaveFocus();
		expect(inputOf(field.expression).value).toBe("1e9 / latency )");
		await expect.element(alert).toHaveTextContent("did not pin the plot");
		await field.expression.fill("2e9 / latency");
		await value("cycles * 2").click();
		await expect.element(field.expression).toHaveValue("cycles * 2");
		expect(document.querySelector('[role="alert"]')).toBeNull();
	});

	// Kills an edit made while a save is on its way, taken back by its answer.
	test("an edit made while the plot saves is kept, and is unsaved", async () => {
		const page_ = await open(WIDE, { measures: [latencyRate], plot: true });
		await reopen("1e9 / latency");
		await type("expression", "2e9 / latency");
		const release = page_.hold("/plots");
		await page.getByRole("button", { name: "Save", exact: true }).click();
		await type("expression", "3e9 / latency");
		release();
		await expect
			.poll(() => page_.plots[0]?.formulas[0]?.expression)
			.toBe("2e9 / latency");
		await pause();
		expect(page_.columns()).toEqual(["3e9 / latency"]);
		expect(dirty()).toBe(true);
		await field.expression.click();
		await userEvent.keyboard("{Escape}");
		await expect.poll(page_.columns).toEqual(["2e9 / latency"]);
		await expect.poll(dirty).toBe(false);
	});

	// Kills an Escape that takes a pinned formula off the plot, or its focus,
	// since the reader typed on before the pin had landed.
	test("Escape goes back to what was sent, though more was typed before it landed", async () => {
		const page_ = await open(WIDE);
		await create("1e9 / latency");
		await pause();
		await page
			.getByRole("button", { name: /^Focus line/ })
			.first()
			.click();
		await expect.poll(() => page_.query().focus).toBeDefined();
		const line = page_.query().focus;
		const release = page_.hold("/plots");
		await page.getByRole("button", { name: "Pin to Plots" }).click();
		await type("expression", "2e9 / latency");
		expect(page_.query().focus).toBeUndefined();
		release();
		await expect.poll(dirty).toBe(true);
		await field.expression.click();
		await userEvent.keyboard("{Escape}");
		await expect.poll(page_.columns).toEqual(["Latency", "1e9 / latency"]);
		expect(page_.query().focus).toBe(line);
		await expect.poll(dirty).toBe(false);
	});

	// Kills an Escape that gives the plot a focus it was saved without.
	test("Escape after a save leaves out the focus that an edit cleared before it", async () => {
		const page_ = await open(WIDE, { measures: [latencyRate], plot: true });
		await page
			.getByRole("button", { name: /^Focus line/ })
			.first()
			.click();
		await expect.poll(() => page_.query().focus).toBeDefined();
		await reopen("1e9 / latency");
		await type("expression", "2e9 / latency");
		await page.getByRole("button", { name: "Save", exact: true }).click();
		await expect.poll(dirty).toBe(false);
		await type("expression", "3e9 / latency");
		await field.expression.click();
		await userEvent.keyboard("{Escape}");
		await expect.poll(page_.columns).toEqual(["2e9 / latency"]);
		expect(page_.query().focus).toBeUndefined();
		await expect.poll(dirty).toBe(false);
	});

	// Kills a save after which the formula it replaced reads as no edit.
	test("a formula typed back to what it was before a save is an edit", async () => {
		const page_ = await open(WIDE, { measures: [latencyRate], plot: true });
		await reopen("1e9 / latency");
		await type("expression", "2e9 / latency");
		await page.getByRole("button", { name: "Save", exact: true }).click();
		await expect.poll(dirty).toBe(false);
		await type("expression", "1e9 / latency");
		await expect.poll(page_.columns).toEqual(["1e9 / latency"]);
		expect(dirty()).toBe(true);
	});

	// Kills a pin after which the cross puts its formula back.
	test("the cross removes a new formula that was pinned", async () => {
		const page_ = await open(WIDE);
		await create("1e9 / latency");
		await page.getByRole("button", { name: "Pin to Plots" }).click();
		await expect.element(page.getByText('Pinned "')).toBeVisible();
		await measures
			.getByRole("button", { name: "Remove formula 1e9 / latency" })
			.click();
		await expect.element(row).not.toBeInTheDocument();
		await expect.poll(page_.columns).toEqual(["Latency"]);
		expect(dirty()).toBe(true);
	});

	// Kills a Save that leaves out what was typed just before it.
	test("Save inside the wait saves what is typed", async () => {
		const page_ = await open(WIDE, { measures: [latencyRate], plot: true });
		await reopen("1e9 / latency");
		await type("expression", "2e9 / latency");
		const save = page.getByRole("button", { name: "Save", exact: true });
		await expect.element(save).toBeVisible();
		typeNow("3e9 / latency");
		(save.element() as HTMLButtonElement).click();
		await expect
			.poll(() => page_.plots[0]?.formulas[0]?.expression)
			.toBe("3e9 / latency");
	});

	// Kills a Discard or a Clear that leaves the row open over another plot, or
	// lets its draft draw afterward.
	test.each(["Discard", "Clear"])("%s closes the formula", async (name) => {
		const page_ = await open(WIDE, { measures: [latencyRate], plot: true });
		await reopen("1e9 / latency");
		await type("name", "Rate");
		await field.expression.fill("2e9 / latency");
		await page.getByRole("button", { name, exact: true }).click();
		await expect.element(row).not.toBeInTheDocument();
		await pause();
		expect(page_.query().measures).toEqual(
			name === "Clear" ? [] : [latencyRate],
		);
	});

	// Kills text that waits for a plot the reader cleared: held by a fault, or by
	// the load.
	test("Clear takes the text that waits with it", async () => {
		await open(WIDE, { measures: [latencyRate] });
		const clear = page.getByRole("button", { name: "Clear", exact: true });
		await reopen("1e9 / latency");
		await type("expression", "1e9 / latency )");
		await ask("cycles * 2");
		await expect.element(field.expression).toHaveFocus();
		await clear.click();
		await expect.element(row).not.toBeInTheDocument();
		expect(await waiting()).toBe("");
		explore?.dispose();

		const page_ = await open(WIDE);
		const release = page_.hold(LOADING);
		await ask("cycles * 2");
		await clear.click();
		release();
		await pause();
		expect(row.elements()).toEqual([]);
		expect(await waiting()).toBe("");
	});

	// Kills a link followed with a faulty draft open that drops it unasked.
	test("a link off the page asks first while a draft is unsaved", async () => {
		await open(WIDE, { measures: [latencyRate], plot: true });
		await reopen("1e9 / latency");
		await type("expression", "1e9 / latency )");
		await page.getByRole("link", { name: "Plots" }).click();
		await expect.element(page.getByRole("alertdialog")).toBeVisible();
	});
});

describe("the row holds still", () => {
	const place = () => {
		const { x, y, width } = field.expression.element().getBoundingClientRect();
		return [x + scrollX, y + scrollY, width];
	};

	// Kills a layout control, a hint, a value, a pill, or a menu that moves the
	// field under the cursor as it comes and goes.
	test.each([
		["1 to 2 columns", { measures: [LATENCY] }, "1e9 * input_bytes / latency"],
		[
			"2 to 3 columns",
			{ measures: [LATENCY, CYCLES] },
			"1e9 * input_bytes / latency",
		],
		["a pin", { measures: [LATENCY], plot: true }, "instructions / cycles"],
	])("from the first key to the formula: %s", async (_, given, keys) => {
		for (const width of [1024, WIDE, 1440]) {
			await open(width, given);
			await create();
			const from = place();
			for (const key of keys) {
				await userEvent.keyboard(key);
				expect(place(), `${width} ${key}`).toEqual(from);
			}
			await expect.poll(count).toBe("2 lines");
			expect(place(), `${width}`).toEqual(from);
			explore?.dispose();
		}
	});

	// Kills the strip of the line cap arriving over the field, and the strip after
	// a pin leaving from over it.
	test("while the strips over it come and go", async () => {
		const page_ = await open(WIDE, {
			benchmarks: [BLAKE3, ENCODE],
			measures: MEASURES.slice(0, 5).map(({ uuid }) => uuid),
			metrics: [],
		});
		await create();
		let from = place();
		const cap = () => document.querySelector(".ex-cap:not(.ex-idle)");
		expect(cap()).toBeNull();
		await type("expression", "1e9 / latency");
		await expect.poll(() => cap()?.textContent).toBe("60 of 64 lines");
		expect(place()).toEqual(from);
		await type("expression", "1e9 / latency )");
		expect(place()).toEqual(from);

		await page.getByRole("button", { name: "Pin to Plots" }).click();
		const strip = () => document.querySelector(".ex-confirm");
		await expect.poll(strip).not.toBeNull();
		from = place();
		await type("expression", "2e9 / latency");
		expect(strip()?.classList).toContain("ex-idle");
		expect(place()).toEqual(from);
		await done();
		await expect.poll(strip).toBeNull();
		expect(page_.columns()[5]).toBe("2e9 / latency");
	});
});

describe("what a formula cannot draw", () => {
	// Kills a count of every variant, one that takes a string for a number, and a
	// formula that draws nothing with no sign of it.
	test("a parameter that is not a number on every variant says on how many it is", async () => {
		await open(WIDE, { benchmarks: [ENCODE] });
		await create("1e9 * payload / latency");
		await expect
			.element(
				row.getByRole("button", {
					name: "payload= 1 of 3 variants, read by payload",
				}),
			)
			.toBeVisible();
		await expect.poll(count).toBe("1 line");
		explore?.dispose();

		await open(WIDE, { benchmarks: [ENCODE], sets: [{ payload: "4k" }] });
		await create("1e9 * payload / latency");
		await expect.poll(count).toBe("0 lines");
		expect(document.querySelector(".ex-fcount")?.classList).toContain(
			"ex-zero",
		);
	});
});

describe("a finger", () => {
	/** Milliseconds after which a tap pairs with none before it. */
	const ALONE = 600;
	const tapOn = async (locator: Locator) => {
		await expect.element(locator).toBeVisible();
		locator.element().scrollIntoView({ block: "center" });
		const { left, top, width, height } = locator
			.element()
			.getBoundingClientRect();
		await commands.tap(
			{ id: 1, x: left + width / 2, y: top + height / 2 },
			ALONE,
		);
	};

	// Kills a press lost to a menu that closes under it and moves its target, and
	// a control a finger cannot reach in the sheet.
	test("adds, binds, holds, and undoes a formula in the sheet", async () => {
		const page_ = await open(PHONE);
		await tapOn(add);
		await tapOn(page.getByRole("menuitem", { name: "New formula" }));
		await expect.element(field.expression).toHaveFocus();
		await userEvent.keyboard("p9");
		await tapOn(suggestions.filter({ hasText: "p99" }));
		await userEvent.keyboard(" / zz");
		// The menu that opened by itself left the focus in the field.
		await expect.element(field.expression).toHaveFocus();
		const bind = page.getByRole("menu", { name: "Bind zz" });
		await tapOn(bind.getByRole("menuitem").filter({ hasText: "input_bytes=" }));
		await expect.poll(count).toBe("2 lines");
		expect(page_.query().measures[1]).toMatchObject({
			expression: "p99 / zz",
			variables: {
				p99: { measure: LATENCY, metric: "p99" },
				zz: { parameter: "input_bytes" },
			},
		});
		await tapOn(field.expression);
		await userEvent.keyboard("{End} ) + cyc");
		await expect.element(suggestions).toHaveTextContent("Cycles");
		// With a menu open over what is under it, in 1 press.
		await tapOn(undo);
		await expect.element(row).not.toBeInTheDocument();
		await expect.poll(page_.columns).toEqual(["Latency"]);
	});

	// Kills a picker that opens by itself under the end of the sheet, and one that
	// takes the focus as it is brought into view.
	test("sees the picker of a name bound to nothing", async () => {
		for (const width of [PHONE, 320]) {
			await page.viewport(width, 844);
			explore = mountExplore();
			await page.getByRole("button", { name: /^measures / }).click();
			await tapOn(add);
			await tapOn(page.getByRole("menuitem", { name: "New formula" }));
			await expect.element(field.expression).toHaveFocus();
			await userEvent.keyboard("1e9 * n / latency");
			await expect
				.element(page.getByRole("menu", { name: "Bind n" }))
				.toBeVisible();
			const body = sheet.element().querySelector(".ui-sheet-body");
			const { bottom } = (body as Element).getBoundingClientRect();
			await expect
				.poll(
					() =>
						row
							.element()
							.querySelector(".ex-floose > .ui-menu")
							?.getBoundingClientRect().bottom,
				)
				.toBeLessThan(bottom + 1);
			await expect.element(field.expression).toHaveFocus();
			await expect.element(field.expression).toBeInViewport({ ratio: 1 });
			explore.dispose();
		}
	});

	// Kills a phone's Back that takes a sheet and the fault in it away at the
	// second press, which no page can refuse, or that skips the menu or the formula.
	test("a phone's Back closes a menu, then the formula, and never the sheet over a fault", async () => {
		const page_ = await open(PHONE, { measures: [latencyRate] });
		const dialog = sheet.element() as HTMLDialogElement;
		await tapOn(value("1e9 / latency"));
		await type("expression", "1e9 / latency )");
		dialog.close();
		await expect.element(sheet).toBeVisible();
		expect(dialog.matches(":modal")).toBe(true);
		expect(inputOf(field.expression).value).toBe("1e9 / latency )");

		const back = () =>
			dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
		await field.units.click();
		await expect.element(suggestions.first()).toBeVisible();
		expect(back()).toBe(false);
		await expect.element(suggestions).not.toBeInTheDocument();
		await expect.element(row).toBeVisible();
		expect(back()).toBe(false);
		await expect.element(row).not.toBeInTheDocument();
		expect(page_.columns()).toEqual(["1e9 / latency"]);
		expect(back()).toBe(true);
	});

	// Kills a press on the dimmed page that closes the sheet over a fault, and one
	// that a formula nobody touched holds.
	test("the dimmed page is the sheet's Done", async () => {
		await open(PHONE, { measures: [latencyRate] });
		await tapOn(value("1e9 / latency"));
		await type("expression", "1e9 / latency )");
		await commands.tap({ id: 1, x: 195, y: 12 }, ALONE);
		await expect.element(field.expression).toHaveFocus();
		await expect.element(sheet).toBeVisible();
		await tapOn(undo);
		await commands.tap({ id: 1, x: 195, y: 12 }, ALONE);
		await expect.element(sheet).not.toBeInTheDocument();
	});
});

// Kills an editor offered to a reader who cannot edit.
test("a reader who cannot edit sees a formula and nothing that opens it", async () => {
	await open(WIDE, { measures: [LATENCY, latencyRate] }, { canEdit: false });
	await expect.poll(titles).toEqual(["Latency", "1e9 / latency"]);
	expect(textOf(measures)).toContain(OPS);
	expect(measures.getByRole("button").elements()).toEqual([]);
});

// Kills a field, a menu, or a pill that a screen reader cannot tell apart, or
// whose name is not what it shows.
test("the row passes axe, with each of its menus open", async () => {
	const states: (() => Promise<unknown>)[] = [
		() => type("name", "Rate"),
		() => type("expression", "1e9 / latency )"),
		async () => {
			await field.expression.fill("1e9 / la");
			await expect.element(suggestions.first()).toBeVisible();
		},
		async () => {
			await field.expression.fill("1e9 / zz");
			await expect
				.element(page.getByRole("menu", { name: "Bind zz" }))
				.toBeVisible();
		},
		() => field.units.click(),
		() => row.getByRole("button", { name: /, metric of latency$/ }).click(),
		() => add.click(),
	];
	for (const state of states) {
		await axeInBothThemes(
			async (width) => {
				await open(width, { measures: [LATENCY, latencyRate] });
				await reopen("1e9 / latency");
				await state();
				return () => explore?.dispose();
			},
			[WIDE, PHONE],
		);
	}
});
