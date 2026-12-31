import { experimental_AstroContainer as AstroContainer } from "astro/container";
import { Window } from "happy-dom";
import { beforeEach, describe, expect, test, vi } from "vitest";
import Explore from "../../pages/explore.astro";
import { paintAgo } from "./ago";
import { controls } from "./controls";
import Directory from "./Directory.astro";
import type { Entry } from "./document";

// A self-hosted build, which leaves this at its default.
vi.mock("astro:env/client", () => ({ IS_BENCHER_CLOUD: false }));

const container = await AstroContainer.create();

const entry = (
	repository: string,
	category: Entry["category"],
	more: Partial<Entry>,
): Entry => ({
	slug: repository.replace("/", "-"),
	repository,
	category,
	title: "",
	query: "",
	picture: { file: "git.webp" },
	stars: 0,
	description: "",
	language: "Rust",
	topics: [],
	runs: 1,
	lastRun: Date.UTC(2026, 11, 1) / 1_000,
	...more,
	plot: {
		title: "Read time",
		query: "?branches=b",
		lines: [{ name: "small", slot: 1, points: [[1, 1]] }],
		...more.plot,
	},
});

// The most stars first, as the page hands them over.
const ENTRIES = [
	entry("ada/tape", "Databases", {
		stars: 64_918,
		runs: 9,
		lastRun: Date.UTC(2026, 11, 3) / 1_000,
		description: "Stores rows",
		topics: ["storage"],
	}),
	entry("ada/loom", "Web", {
		stars: 900,
		runs: 27_500,
		lastRun: Date.UTC(2026, 11, 5) / 1_000,
		description: "Weaves pages",
		language: "Zig",
	}),
	entry("bob/reel", "Databases", {
		stars: 12,
		runs: 9,
		lastRun: Date.UTC(2026, 11, 4) / 1_000,
		description: "Reads tape",
	}),
];

let page: Document;
beforeEach(async () => {
	page = new Window().document as unknown as Document;
	page.body.innerHTML = await container.renderToString(Directory, {
		props: { entries: ENTRIES },
	});
});

const byId = <T extends HTMLElement>(id: string) =>
	page.getElementById(id) as T;
const shown = () =>
	[...page.querySelectorAll<HTMLElement>("#dir-grid > li")]
		.filter((card) => !card.hidden)
		.map((card) => card.querySelector("h2")?.textContent?.trim());
const chips = () =>
	Object.fromEntries(
		[...page.querySelectorAll<HTMLButtonElement>("#dir-chips button")].map(
			(chip) => [
				chip.textContent?.replace(/\s+/g, " ").trim(),
				chip.disabled
					? "disabled"
					: chip.getAttribute("aria-pressed") === "true"
						? "on"
						: "off",
			],
		),
	);
const chip = (category: string) =>
	page.querySelector<HTMLButtonElement>(
		`#dir-chips [data-category="${category}"]`,
	);
const event = (type: string) =>
	new (page.defaultView as unknown as typeof globalThis).Event(type);
const type = (text: string) => {
	byId<HTMLInputElement>("dir-search").value = text;
	byId("dir-search").dispatchEvent(event("input"));
};

describe("the search and the chips", () => {
	// Kills a chip whose count is not its cards, and one missing before a script runs.
	test("the page arrives with every card and each chip's count", () => {
		expect(shown()).toEqual(["ada/tape", "ada/loom", "bob/reel"]);
		expect(chips()).toEqual({
			"All 3": "on",
			"Databases 2": "off",
			"Web 1": "off",
		});
	});

	// Kills a search that misses a field, that asks for the words in 1 field or
	// in order, or that a capital letter or a space breaks.
	test.each([
		["LOOM", ["ada/loom"]],
		["weaves", ["ada/loom"]],
		["zig", ["ada/loom"]],
		["storage", ["ada/tape"]],
		["databases", ["ada/tape", "bob/reel"]],
		["read time", ["ada/tape", "ada/loom", "bob/reel"]],
		["  rows   ada/ ", ["ada/tape"]],
		["tape", ["ada/tape", "bob/reel"]],
	])("searching %j finds %j", (text, found) => {
		controls(page);
		type(text);
		expect(shown()).toEqual(found);
	});

	// Kills a script that ignores what the reader typed before it ran.
	test("a search typed before the script ran narrows the page", () => {
		byId<HTMLInputElement>("dir-search").value = "loom";
		controls(page);
		expect(shown()).toEqual(["ada/loom"]);
	});

	// Kills counts that ignore the search, a chip that shows an empty page, a
	// chip that a second press does not let go, and a count that is not said.
	test("a chip and the search narrow the page together", () => {
		controls(page);
		type("tape");
		expect(chips()).toEqual({
			"All 2": "on",
			"Databases 2": "off",
			"Web 0": "disabled",
		});
		type("");
		chip("Web")?.click();
		expect(shown()).toEqual(["ada/loom"]);
		expect(byId("dir-count").textContent).toBe("1 project");
		chip("Web")?.click();
		expect(shown()).toHaveLength(3);
		expect(byId("dir-count").textContent).toBe("3 projects");
	});

	// Kills an empty page with no way back.
	test("Clear brings every card back after a search that finds none", () => {
		controls(page);
		chip("Web")?.click();
		type("no such project");
		expect(shown()).toEqual([]);
		expect(byId("dir-none").hidden).toBe(false);
		byId("dir-clear").click();
		expect(shown()).toHaveLength(3);
		expect(byId("dir-none").hidden).toBe(true);
		expect(chips()["All 3"]).toBe("on");
	});
});

describe("the sort", () => {
	// Kills a sort of numbers as text, one that starts from the fewest, and a tie
	// that the stars do not settle.
	test.each([
		["runs", ["ada/loom", "ada/tape", "bob/reel"]],
		["last", ["ada/loom", "bob/reel", "ada/tape"]],
		["stars", ["ada/tape", "ada/loom", "bob/reel"]],
	])("by %s", (by, order) => {
		// Restored by a browser that reloaded the page.
		byId<HTMLSelectElement>("dir-sort").value = "last";
		controls(page);
		expect(shown()).toEqual(["ada/loom", "bob/reel", "ada/tape"]);
		byId<HTMLSelectElement>("dir-sort").value = by;
		byId("dir-sort").dispatchEvent(event("change"));
		expect(shown()).toEqual(order);
	});
});

describe("the last run", () => {
	const day = (n: number, hour = 12) => new Date(2026, 11, n, hour).getTime();
	const saidAt = (now: number, run: number) => {
		const [time] = page.querySelectorAll("time");
		time?.setAttribute("datetime", new Date(run).toISOString());
		paintAgo(page, now);
		return time?.textContent;
	};

	// Kills days counted as 24 hours, where last night reads as today, a time in
	// the future from a slow clock, and a unit with the wrong number.
	test.each([
		["today", day(25, 23), day(25, 1)],
		["yesterday", day(25, 1), day(24, 23)],
		["today", day(25), day(26)],
		["13 days ago", day(25), day(12)],
		["2 weeks ago", day(25), day(11)],
		["3 weeks ago", day(25), day(1)],
	])("reads as %s", (said, now, run) => {
		expect(saidAt(now, run)).toBe(said);
	});

	// Kills a server that writes the time as it stood when the page was built.
	test("is a date until the browser reads it", () => {
		expect(page.querySelector("time")?.textContent).toBe("Dec 3, 2026");
	});
});

// Kills a self-hosted console that lists Bencher Cloud's projects, whose plots it cannot open.
test("a self-hosted console sends Explore to the console", async () => {
	const response = await container.renderToResponse(Explore);
	expect(response.status).toBe(301);
	expect(response.headers.get("location")).toBe("/console");
});
