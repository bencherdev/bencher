import "../reports/reports.css";
import "./dimensions.css";
import { focusManager } from "@tanstack/solid-query";
import { render } from "solid-js/web";
import { afterEach, expect, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import type { JsonConsoleBranchRow } from "../../types/bencher";
import { type Api, ApiError } from "../api";
import { type Sent, bootstrapOf, mount } from "../settings/testing";
import {
	FLOOR_WIDTHS,
	STRESS,
	columnEdges,
	expectFoldAt,
	expectNameStartsWithText,
	expectRowOpens,
	moment,
	nameFloor,
	sizeTo,
} from "../ui/testing";
import List from "./List";
import type { Row } from "./data";
import RowTable from "./RowTable";

let dispose: (() => void) | undefined;

afterEach(() => {
	dispose?.();
	dispose = undefined;
	window.scrollTo({ top: 0 });
	vi.useRealTimers();
});

const DAY = 24 * 60 * 60 * 1_000;
const NOW = Date.parse("2026-09-14T00:00:00Z");

const row = (
	name: string,
	fields: Partial<JsonConsoleBranchRow> = {},
): JsonConsoleBranchRow => ({
	uuid: `uuid-${name}`,
	name,
	slug: name,
	created: NOW - 30 * DAY,
	last_report: NOW - DAY,
	thresholds: 0,
	held_thresholds: 0,
	...fields,
});

const ACTIVE = [
	row("devel"),
	row("feature-simd", { thresholds: 1, start_point: "main" }),
	row("main", { thresholds: 2 }),
];

/** An API whose lists answer from `lists` and whose changes wait for `answer`. */
const api = ({
	lists = (search: URLSearchParams) =>
		search.get("archived") === "true"
			? [
					row("gone", {
						archived: NOW - 2 * DAY,
						thresholds: 1,
						held_thresholds: 1,
					}),
				]
			: ACTIVE,
	answer = async () => undefined,
	hold = () => Promise.resolve(),
}: {
	lists?: (search: URLSearchParams) => JsonConsoleBranchRow[];
	answer?: (sent: Sent) => Promise<unknown>;
	/** What a list read waits for before it answers. */
	hold?: (search: URLSearchParams) => Promise<void>;
} = {}) => {
	const sent: Sent[] = [];
	const reads: URL[] = [];
	const fake: Api = {
		get: async <T,>(path: string) => {
			const url = new URL(path, "http://api.test");
			reads.push(url);
			await hold(url.searchParams);
			const branches = lists(url.searchParams);
			return {
				data: {
					total: branches.length,
					active: 3,
					archived: 1,
					branches,
				} as T,
				headers: new Headers(),
			};
		},
		send: async <T,>(method: Sent["method"], path: string, body?: unknown) => {
			const change = { method, path, body };
			sent.push(change);
			return { data: (await answer(change)) as T, headers: new Headers() };
		},
	};
	return { api: fake, sent, reads };
};

const show = (fake: Api, { edit = true, path = "/hashbrown/branches" } = {}) =>
	mount(() => <List dimension="branches" perPage={26} edit={edit} />, {
		api: fake,
		path,
		bootstrap: bootstrapOf({ edit }),
	});

const branches = () => page.getByRole("table", { name: "Active branches" });
const rowOf = (name: string) =>
	branches()
		.getByRole("row")
		.filter({ has: page.getByRole("link", { name, exact: true }) });

// Kills an archive that waits for the API before the row changes, totals
// that wait too, and a refused archive left showing as archived.
test("archiving dims the row at once, and a refusal puts it back and says why", async () => {
	let refuse: (error: unknown) => void = () => {};
	const fake = api({
		answer: () =>
			new Promise((_, reject) => {
				refuse = reject;
			}),
	});
	dispose = show(fake.api).dispose;

	await page.getByRole("button", { name: "Archive feature-simd" }).click();
	const impact = page.getByRole("group", { name: "Archive feature-simd" });
	await expect
		.element(impact)
		.toHaveTextContent("Hides its lines and archives 1 threshold");
	await impact.getByRole("button", { name: "Archive", exact: true }).click();

	await expect
		.element(rowOf("feature-simd"))
		.toHaveTextContent(/Archived just now/);
	await expect
		.element(page.getByRole("radio", { name: "Active 2" }))
		.toBeInTheDocument();
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent("Archived with 1 threshold");
	await expect
		.poll(() => fake.sent)
		.toEqual([
			{
				method: "PATCH",
				path: "/v0/projects/hashbrown/branches/uuid-feature-simd",
				body: { archived: true },
			},
		]);

	refuse(new ApiError(409, "client", '{"message":"Busy"}'));
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Not archived: Busy");
	await expect
		.element(
			rowOf("feature-simd").getByRole("button", {
				name: "Archive feature-simd",
			}),
		)
		.toBeVisible();
	await expect
		.element(page.getByRole("radio", { name: "Active 3" }))
		.toBeInTheDocument();
});

// Kills an Undo sent before the archive it undoes, which the API would apply
// in the wrong order and leave the branch archived.
test("an Undo before the archive lands is sent after it", async () => {
	const answers: (() => void)[] = [];
	const fake = api({
		answer: () =>
			new Promise((resolve) => {
				answers.push(() => resolve(undefined));
			}),
	});
	dispose = show(fake.api).dispose;

	await page.getByRole("button", { name: "Archive devel" }).click();
	await page
		.getByRole("group", { name: "Archive devel" })
		.getByRole("button", { name: "Archive", exact: true })
		.click();
	// The confirm left with the impact line; the focus moves to the row's Undo.
	await expect
		.poll(() => document.activeElement?.getAttribute("aria-label"))
		.toBe("Undo, devel");
	await page.getByRole("button", { name: "Undo, devel" }).click();
	await expect
		.element(rowOf("devel").getByRole("button", { name: "Archive devel" }))
		.toBeVisible();
	await expect.poll(() => fake.sent.length).toBe(1);

	answers[0]?.();
	await expect
		.poll(() => fake.sent.map(({ body }) => body))
		.toEqual([{ archived: true }, { archived: false }]);
	answers[1]?.();
	await expect
		.element(page.getByRole("radio", { name: "Active 3" }))
		.toBeInTheDocument();
});

// Kills an Unarchive that claims every threshold back while another
// dimension holds one.
test("unarchiving says which thresholds come back and which stay", async () => {
	const fake = api();
	dispose = show(fake.api, {
		path: "/hashbrown/branches?archived=true",
	}).dispose;
	await page.getByRole("button", { name: "Unarchive gone" }).click();
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent(
			"Unarchived with 1 threshold · 1 threshold still archived",
		);
	await expect
		.element(page.getByRole("button", { name: "Undo, gone" }))
		.toBeVisible();
	expect(fake.sent.map(({ body }) => body)).toEqual([{ archived: false }]);
});

// Kills Archive or Unarchive drawn for a reader the API would refuse.
test("a reader who cannot edit sees when a row was archived, and no control", async () => {
	const fake = api();
	dispose = show(fake.api, { edit: false }).dispose;
	await expect.element(rowOf("main")).toBeVisible();
	expect(page.getByRole("button", { name: /Archive/ }).elements()).toEqual([]);

	await page.getByRole("radio", { name: /^Archived/ }).click();
	await expect
		.element(page.getByRole("table", { name: "Archived branches" }))
		.toHaveTextContent(/Archived Sep 12/);
	expect(page.getByRole("button", { name: /Unarchive/ }).elements()).toEqual(
		[],
	);
});

// Kills a refine that drops the rows on screen for a skeleton.
test("the rows stay, marked busy, until the other status answers", async () => {
	let release = () => {};
	const held = new Promise<void>((resolve) => {
		release = resolve;
	});
	const fake = api({
		hold: (search) =>
			search.get("archived") === "true" ? held : Promise.resolve(),
	});
	dispose = show(fake.api).dispose;
	await expect.element(rowOf("main")).toBeVisible();

	await page.getByRole("radio", { name: /^Archived/ }).click();
	const kept = page.getByRole("table", { name: "Archived branches" });
	await expect.element(kept).toHaveAttribute("aria-busy", "true");
	await expect.element(kept.getByRole("link", { name: "main" })).toBeVisible();

	release();
	await expect.element(kept.getByRole("link", { name: "gone" })).toBeVisible();
	await expect.element(kept).not.toHaveAttribute("aria-busy");
});

// Kills a list that draws every row it holds instead of the rows in view.
test("a long list draws only the rows on screen", async () => {
	const many = Array.from({ length: 300 }, (_, index) =>
		row(`branch-${String(index).padStart(3, "0")}`),
	);
	await page.viewport(1280, 720);
	const fake = api({ lists: () => many });
	dispose = mount(
		() => <List dimension="branches" perPage={300} edit={true} />,
		{ api: fake.api, path: "/hashbrown/branches" },
	).dispose;
	await expect.element(rowOf("branch-000")).toBeVisible();
	const drawn = branches().getByRole("link").elements().length;
	expect(drawn).toBeGreaterThan(5);
	expect(drawn).toBeLessThan(60);

	const body = document.querySelector("tbody") as HTMLElement;
	window.scrollTo({ top: body.getBoundingClientRect().top + 280 * 40 });
	await expect
		.element(branches().getByRole("link", { name: "branch-280" }))
		.toBeInTheDocument();
	expect(
		branches().getByRole("link", { name: "branch-000" }).elements(),
	).toEqual([]);
});

/** Longer than the filter waits for the reader to stop typing. */
const PAUSE = 400;

// Kills a filter sent on every keystroke, or never, and a filter that finds
// nothing without saying so or offering the way back.
test("the filter asks once the typing stops, and an empty answer offers to clear it", async () => {
	const fake = api({
		lists: (search) => (search.get("search") ? [] : ACTIVE),
	});
	dispose = show(fake.api).dispose;
	await expect.element(rowOf("main")).toBeVisible();
	const before = fake.reads.length;

	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	const filter = page.getByRole("searchbox", { name: "Filter branches" });
	await userEvent.type(filter, "si");
	await vi.advanceTimersByTimeAsync(PAUSE / 4);
	await userEvent.type(filter, "md");
	await vi.advanceTimersByTimeAsync(PAUSE);
	await expect
		.element(page.getByText("No branches", { exact: true }))
		.toBeVisible();
	const searched = fake.reads
		.slice(before)
		.map((url) => url.searchParams.get("search"));
	expect(searched).toEqual(["simd"]);

	await page.getByRole("button", { name: "Clear the filter" }).click();
	await expect.element(rowOf("main")).toBeVisible();
	await expect
		.element(page.getByRole("searchbox", { name: "Filter branches" }))
		.toHaveValue("");
});

// Kills an archive that refetches the list on screen once it lands, which
// would drop the dimmed row and its Undo, and one that leaves the rest of the
// project stale.
test("a landed archive keeps its row dimmed with Undo, with no new read of the list", async () => {
	const fake = api();
	const mounted = show(fake.api);
	dispose = mounted.dispose;
	await expect.element(rowOf("main")).toBeVisible();
	const before = fake.reads.length;
	await page.getByRole("button", { name: "Archive main" }).click();
	await page
		.getByRole("group", { name: "Archive main" })
		.getByRole("button", { name: "Archive", exact: true })
		.click();
	await expect.poll(() => fake.sent.length).toBe(1);
	// The change has landed and the page has had its chance to refetch.
	await new Promise((resolve) => setTimeout(resolve, 200));
	await expect
		.element(rowOf("main").getByRole("button", { name: "Undo, main" }))
		.toBeVisible();
	expect(fake.reads.slice(before)).toEqual([]);
	// The rest of the project, such as the shell's alert count, is stale.
	expect(
		mounted.client.getQueryState(["console", "project", "hashbrown"])
			?.isInvalidated,
	).toBe(true);
});

// Kills a list that stops at its first batch, and one that asks for the next
// batch before the reader scrolls toward it.
test("the next batch loads as the reader nears the end", async () => {
	await page.viewport(1280, 720);
	const many = Array.from({ length: 60 }, (_, index) =>
		row(`branch-${String(index).padStart(3, "0")}`),
	);
	const reads: URL[] = [];
	const fake: Api = {
		get: async <T,>(path: string) => {
			const url = new URL(path, "http://api.test");
			reads.push(url);
			const offset = Number(url.searchParams.get("offset"));
			const perPage = Number(url.searchParams.get("per_page"));
			return {
				data: {
					total: many.length,
					active: many.length,
					archived: 0,
					branches: many.slice(offset, offset + perPage),
				} as T,
				headers: new Headers(),
			};
		},
		send: async () => {
			throw new Error("no changes");
		},
	};
	dispose = mount(
		() => <List dimension="branches" perPage={26} edit={true} />,
		{ api: fake, path: "/hashbrown/branches" },
	).dispose;
	await expect.element(rowOf("branch-000")).toBeVisible();
	expect(reads.map((url) => url.searchParams.get("offset"))).toEqual(["0"]);

	const body = document.querySelector("tbody") as HTMLElement;
	window.scrollTo({ top: body.getBoundingClientRect().top + 26 * 40 });
	await expect
		.element(branches().getByRole("link", { name: "branch-030" }))
		.toBeInTheDocument();
	expect(reads.map((url) => url.searchParams.get("offset"))).toEqual([
		"0",
		"26",
	]);
});

const numbered = (count: number) =>
	Array.from({ length: count }, (_, index) =>
		row(`branch-${String(index).padStart(3, "0")}`),
	);

/**
 * An API that pages its active rows as the console list does, by offset or
 * else by page, and applies each change once `hold` lets it through.
 */
const pagingApi = (
	all: JsonConsoleBranchRow[],
	{
		hold = () => Promise.resolve(),
		wait = () => Promise.resolve(),
		shift = 0,
		fail = () => false,
	}: {
		hold?: (sent: Sent) => Promise<void>;
		/** What a read at this offset waits for before it answers. */
		wait?: (offset: number) => Promise<void>;
		/** Rows each later batch starts early, as when another reader unarchives one. */
		shift?: number;
		/** Whether a read at this offset fails. */
		fail?: (offset: number) => boolean;
	} = {},
) => {
	const archived = new Set<string>();
	const reads: URL[] = [];
	const sent: Sent[] = [];
	const fake: Api = {
		get: async <T,>(path: string) => {
			const url = new URL(path, "http://api.test");
			reads.push(url);
			const perPage = Number(url.searchParams.get("per_page"));
			const asked = url.searchParams.has("offset")
				? Number(url.searchParams.get("offset"))
				: (Number(url.searchParams.get("page") ?? "1") - 1) * perPage;
			await wait(asked);
			if (fail(asked)) {
				throw new ApiError(503, "server", "{}");
			}
			const offset = asked > 0 ? asked - shift : 0;
			const active = all.filter((each) => !archived.has(each.uuid));
			return {
				data: {
					total: active.length,
					active: active.length,
					archived: archived.size,
					branches: active.slice(offset, offset + perPage),
				} as T,
				headers: new Headers(),
			};
		},
		send: async <T,>(method: Sent["method"], path: string, body?: unknown) => {
			const change = { method, path, body };
			sent.push(change);
			await hold(change);
			const uuid = path.split("/").at(-1) ?? "";
			if ((body as { archived: boolean }).archived) {
				archived.add(uuid);
			} else {
				archived.delete(uuid);
			}
			return { data: undefined as T, headers: new Headers() };
		},
	};
	return { api: fake, archived, reads, sent };
};

const offsets = (reads: URL[]) =>
	reads.map((url) => url.searchParams.get("offset"));

/** Scroll the list so the row at `index` sits near the top of the screen. */
const scrollToRow = (index: number) => {
	const body = document.querySelector("tbody") as HTMLElement;
	window.scrollTo({
		top: body.getBoundingClientRect().top + window.scrollY + index * 40 - 80,
	});
};

const archiveRow = async (name: string) => {
	await page.getByRole("button", { name: `Archive ${name}` }).click();
	await page
		.getByRole("group", { name: `Archive ${name}` })
		.getByRole("button", { name: "Archive", exact: true })
		.click();
};

const drawn = (name: string) =>
	branches().getByRole("link", { name, exact: true }).elements().length;

/** Scroll toward the row at `index`, as the batches on the way load, until `name` is drawn once. */
const scrollUntilDrawn = (index: number, name: string) =>
	expect
		.poll(() => {
			scrollToRow(index);
			return drawn(name);
		})
		.toBe(1);

// Kills a next batch asked for by page, which skips one row for each row
// archived on screen, and a list that stops once its drawn rows, dimmed ones
// too, reach the total.
test("after archiving on screen, the next batches bring every row once, none skipped", async () => {
	await page.viewport(1280, 720);
	const all = numbered(60);
	const fake = pagingApi(all);
	dispose = show(fake.api).dispose;
	await expect.element(rowOf("branch-000")).toBeVisible();
	const archived = all.slice(1, 11).map(({ name }) => name);
	for (const name of archived) {
		await archiveRow(name);
	}
	await expect.poll(() => fake.archived.size).toBe(archived.length);

	for (const [index, { name }] of all.entries()) {
		await scrollUntilDrawn(index, name);
	}
	expect(offsets(fake.reads)).toEqual(["0", "16", "42"]);
});

// Kills a next batch asked for while a change is on its way: an Undo shown
// at once but not yet applied would make the offset skip a row.
test("the next batch waits for a change on its way, then starts after the rows still in view", async () => {
	await page.viewport(1280, 720);
	let release = () => {};
	const fake = pagingApi(numbered(60), {
		hold: (sent) =>
			(sent.body as { archived: boolean }).archived
				? Promise.resolve()
				: new Promise((resolve) => {
						release = resolve;
					}),
	});
	dispose = show(fake.api).dispose;
	await expect.element(rowOf("branch-000")).toBeVisible();
	await archiveRow("branch-001");
	await expect.poll(() => fake.archived.size).toBe(1);
	await page.getByRole("button", { name: "Undo, branch-001" }).click();
	await expect.poll(() => fake.sent.length).toBe(2);

	await scrollUntilDrawn(25, "branch-025");
	await new Promise((resolve) => setTimeout(resolve, 200));
	expect(offsets(fake.reads)).toEqual(["0"]);
	release();
	await scrollUntilDrawn(26, "branch-026");
	expect(offsets(fake.reads)).toEqual(["0", "26"]);
	expect(drawn("branch-025")).toBe(1);
});

// Kills a next batch cancelled by a change and never asked for again, which
// left the list without its later rows, and one asked for twice.
test("a change while the next batch loads asks for that batch again, after the change", async () => {
	await page.viewport(1280, 720);
	let release = () => {};
	const gate = new Promise<void>((resolve) => {
		release = resolve;
	});
	const fake = pagingApi(numbered(60), {
		wait: (offset) => (offset > 0 ? gate : Promise.resolve()),
	});
	dispose = show(fake.api).dispose;
	await expect.element(rowOf("branch-000")).toBeVisible();
	scrollToRow(25);
	await expect.poll(() => offsets(fake.reads)).toEqual(["0", "26"]);
	await archiveRow("branch-020");
	await expect.poll(() => fake.archived.size).toBe(1);
	release();
	await scrollUntilDrawn(26, "branch-026");
	await moment();
	expect(offsets(fake.reads)).toEqual(["0", "26", "25"]);
});

// Kills a row drawn twice when the API's rows shift between batches, as when
// another reader unarchives one.
test("a row that two batches both hold is drawn once", async () => {
	await page.viewport(1280, 720);
	const fake = pagingApi(numbered(60), { shift: 1 });
	dispose = show(fake.api).dispose;
	await expect.element(rowOf("branch-000")).toBeVisible();
	scrollToRow(22);
	await expect
		.element(branches().getByRole("link", { name: "branch-030" }))
		.toBeInTheDocument();
	expect(drawn("branch-025")).toBe(1);
});

// Kills a row archived in place that returning to the window takes away with
// its Undo, once the list's fresh answer leaves it out; a row count that drops
// it; and an Undo there that moves no total, the cache no longer holding the
// row.
test("a row archived in place keeps its place and its Undo when returning to the window reads the list again", async () => {
	await page.viewport(1280, 720);
	const all = numbered(60);
	const fake = pagingApi(all);
	dispose = show(fake.api).dispose;
	await expect.element(rowOf("branch-000")).toBeVisible();
	await archiveRow("branch-001");
	await expect.poll(() => fake.archived.size).toBe(1);
	const before = fake.reads.length;
	focusManager.setFocused(false);
	focusManager.setFocused(true);
	try {
		await expect.poll(() => fake.reads.length).toBeGreaterThan(before);
		await new Promise((resolve) => setTimeout(resolve, 200));
	} finally {
		focusManager.setFocused(undefined);
	}

	await expect
		.element(rowOf("branch-001"))
		.toHaveTextContent(/Archived just now/);
	await expect
		.element(rowOf("branch-001"))
		.toHaveAttribute("aria-rowindex", "3");
	await expect.element(branches()).toHaveAttribute("aria-rowcount", "61");
	for (const [index, { name }] of all.entries()) {
		await scrollUntilDrawn(index, name);
	}
	scrollToRow(0);
	await page.getByRole("button", { name: "Undo, branch-001" }).click();
	await expect
		.element(page.getByRole("radio", { name: "Active 60" }))
		.toBeInTheDocument();
	await expect.poll(() => fake.archived.size).toBe(0);
});

// Kills a row changed in place drawn in a view it was not changed in, which
// the API's answer for that view leaves out.
test("a row archived in place is drawn only under the filter it was archived under", async () => {
	const fake = api({
		lists: (search) =>
			search.get("search") === "simd" ? [row("feature-simd")] : ACTIVE,
	});
	dispose = show(fake.api).dispose;
	await archiveRow("devel");
	await expect.poll(() => fake.sent.length).toBe(1);
	await userEvent.type(
		page.getByRole("searchbox", { name: "Filter branches" }),
		"simd",
	);
	await expect.element(rowOf("main")).not.toBeInTheDocument();
	await expect.element(rowOf("feature-simd")).toBeVisible();
	expect(drawn("devel")).toBe(0);
});

/** The dates are read at a fixed time, in the year of the fixtures. */
const READ_AT = Date.parse("2026-11-01T00:00:00Z");

// Kills a refused Undo on a row the list was read again without that leaves
// the totals where the Undo moved them: the cache no longer holds the row, so
// they move back from the state the row was shown in.
test("under Archived, a refused Undo on a row the list was read again without puts the totals back", async () => {
	vi.useFakeTimers({ toFake: ["Date"] });
	vi.setSystemTime(READ_AT);
	const names = ["old-1", "old-2", "old-3"];
	const archived = new Set(names.map((name) => `uuid-${name}`));
	let refuse = false;
	const reads: URL[] = [];
	const fake: Api = {
		get: async <T,>(path: string) => {
			const url = new URL(path, "http://api.test");
			reads.push(url);
			const listed = url.searchParams.get("archived") === "true";
			const branches = names
				.filter((name) => archived.has(`uuid-${name}`) === listed)
				.map((name) => row(name, listed ? { archived: NOW - 2 * DAY } : {}));
			return {
				data: {
					total: branches.length,
					active: names.length - archived.size,
					archived: archived.size,
					branches,
				} as T,
				headers: new Headers(),
			};
		},
		send: async <T,>(_method: Sent["method"], path: string, body?: unknown) => {
			if (refuse) {
				throw new ApiError(409, "client", '{"message":"Busy"}');
			}
			const uuid = path.split("/").at(-1) ?? "";
			if ((body as { archived: boolean }).archived) {
				archived.add(uuid);
			} else {
				archived.delete(uuid);
			}
			return { data: undefined as T, headers: new Headers() };
		},
	};
	dispose = show(fake, { path: "/hashbrown/branches?archived=true" }).dispose;
	const table = page.getByRole("table", { name: "Archived branches" });
	await page.getByRole("button", { name: "Unarchive old-2" }).click();
	await expect.poll(() => archived.size).toBe(2);
	const before = reads.length;
	focusManager.setFocused(false);
	focusManager.setFocused(true);
	try {
		await expect.poll(() => reads.length).toBeGreaterThan(before);
		await new Promise((resolve) => setTimeout(resolve, 200));
	} finally {
		focusManager.setFocused(undefined);
	}
	await expect
		.element(table.getByRole("button", { name: "Undo, old-2" }))
		.toBeVisible();

	refuse = true;
	await table.getByRole("button", { name: "Undo, old-2" }).click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Not archived: Busy");
	await expect
		.element(page.getByRole("radio", { name: "Archived 2" }))
		.toBeInTheDocument();
	await expect
		.element(page.getByRole("radio", { name: "Active 1" }))
		.toBeInTheDocument();
	await expect.element(table).toHaveTextContent(/Unarchived just now/);
});

// Kills a refusal that rolls a row back over the Undo already queued after
// it, which left the totals at "Active 4" and "Archived 0" over three rows.
test("a refused archive whose Undo is queued leaves the row and the totals as the reader left them", async () => {
	const pending: { resolve: () => void; reject: (error: unknown) => void }[] =
		[];
	const fake = api({
		answer: () =>
			new Promise((resolve, reject) => {
				pending.push({ resolve: () => resolve(undefined), reject });
			}),
	});
	dispose = show(fake.api).dispose;
	await archiveRow("devel");
	await expect
		.element(page.getByRole("radio", { name: "Active 2" }))
		.toBeInTheDocument();
	await page.getByRole("button", { name: "Undo, devel" }).click();
	await expect.poll(() => fake.sent.length).toBe(1);

	pending[0]?.reject(new ApiError(409, "client", '{"message":"Busy"}'));
	await expect.poll(() => fake.sent.length).toBe(2);
	pending[1]?.resolve();
	await expect
		.element(page.getByRole("radio", { name: "Active 3" }))
		.toBeInTheDocument();
	await expect
		.element(page.getByRole("radio", { name: "Archived 1" }))
		.toBeInTheDocument();
	await expect
		.element(rowOf("devel").getByRole("button", { name: "Archive devel" }))
		.toBeVisible();
});

// Kills a refusal that rolls its row back while a later change on the row is
// queued, which left the row active once that later archive landed.
test("a refused archive leaves the row to the later changes queued on it", async () => {
	const pending: { resolve: () => void; reject: (error: unknown) => void }[] =
		[];
	const fake = api({
		answer: () =>
			new Promise((resolve, reject) => {
				pending.push({ resolve: () => resolve(undefined), reject });
			}),
	});
	dispose = show(fake.api).dispose;
	await archiveRow("devel");
	await page.getByRole("button", { name: "Undo, devel" }).click();
	await archiveRow("devel");
	await expect.poll(() => fake.sent.length).toBe(1);

	pending[0]?.reject(new ApiError(409, "client", '{"message":"Busy"}'));
	await expect.poll(() => fake.sent.length).toBe(2);
	pending[1]?.resolve();
	await expect.poll(() => fake.sent.length).toBe(3);
	pending[2]?.resolve();
	await expect.element(rowOf("devel")).toHaveTextContent(/Archived just now/);
	await expect
		.element(page.getByRole("radio", { name: "Active 2" }))
		.toBeInTheDocument();
	await expect
		.element(page.getByRole("radio", { name: "Archived 2" }))
		.toBeInTheDocument();
});

// Kills a refused Undo that puts the row back as it was before the archive
// rather than as the API last confirmed it.
test("a refused Undo after the archive landed shows the row archived again", async () => {
	let calls = 0;
	const fake = api({
		answer: async () => {
			calls += 1;
			if (calls === 2) {
				throw new ApiError(409, "client", '{"message":"Busy"}');
			}
		},
	});
	dispose = show(fake.api).dispose;
	await archiveRow("devel");
	await expect.poll(() => fake.sent.length).toBe(1);
	await page.getByRole("button", { name: "Undo, devel" }).click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Not unarchived: Busy");
	await expect.element(rowOf("devel")).toHaveTextContent(/Archived just now/);
	await expect
		.element(page.getByRole("radio", { name: "Active 2" }))
		.toBeInTheDocument();
	await expect
		.element(page.getByRole("radio", { name: "Archived 2" }))
		.toBeInTheDocument();
});

// Kills an impact line that leaves the focus on Archive, an Escape it
// ignores, and an Undo that drops the focus with the button it replaces.
test("the focus follows the row through its impact line, Escape, and Undo", async () => {
	const fake = api();
	dispose = show(fake.api).dispose;
	const focused = () =>
		document.activeElement?.getAttribute("aria-label") ??
		document.activeElement?.textContent;

	await page.getByRole("button", { name: "Archive main" }).click();
	await expect.poll(focused).toBe("Archive");
	expect(
		document.activeElement?.closest("fieldset")?.getAttribute("aria-label"),
	).toBe("Archive main");
	await userEvent.keyboard("{Escape}");
	await expect
		.poll(() => page.getByRole("group", { name: "Archive main" }).elements())
		.toEqual([]);
	await expect.poll(focused).toBe("Archive main");
	expect(document.activeElement?.closest("fieldset")).toBeNull();

	await archiveRow("main");
	await expect.poll(focused).toBe("Undo, main");
	await page.getByRole("button", { name: "Undo, main" }).click();
	await expect.poll(focused).toBe("Archive main");
});

// Kills an impact line left open over the other status's rows while they
// load.
test("switching status closes an open impact line", async () => {
	let release = () => {};
	const held = new Promise<void>((resolve) => {
		release = resolve;
	});
	const fake = api({
		hold: (search) =>
			search.get("archived") === "true" ? held : Promise.resolve(),
	});
	dispose = show(fake.api).dispose;
	await page.getByRole("button", { name: "Archive main" }).click();
	await expect
		.element(page.getByRole("group", { name: "Archive main" }))
		.toBeVisible();
	await page.getByRole("radio", { name: /^Archived/ }).click();
	await expect
		.element(page.getByRole("table", { name: "Archived branches" }))
		.toHaveAttribute("aria-busy", "true");
	expect(page.getByRole("group", { name: "Archive main" }).elements()).toEqual(
		[],
	);
	release();
});

// Kills a filter written to the link with the spaces typed around it.
test("the filter's link holds the text without its spaces", async () => {
	const fake = api();
	const mounted = show(fake.api);
	dispose = mounted.dispose;
	await expect.element(rowOf("main")).toBeVisible();
	await userEvent.type(
		page.getByRole("searchbox", { name: "Filter branches" }),
		" simd ",
	);
	await expect
		.poll(() => mounted.history.get())
		.toBe("/hashbrown/branches?search=simd");
});

// Kills a sort direction named by anything but the order it shows first, for
// sorting by name and by date.
test("the sort direction is named by the order it shows", async () => {
	const fake = api();
	dispose = show(fake.api).dispose;
	await expect.element(rowOf("main")).toBeVisible();
	const direction = () =>
		document.querySelector<HTMLButtonElement>("button.dm-direction");
	await expect.element(page.getByText("A to Z")).toBeVisible();
	expectNameStartsWithText(direction());
	await page.getByRole("radio", { name: "Created" }).click();
	await expect.element(page.getByText("Newest first")).toBeVisible();
	expectNameStartsWithText(direction());
});

// Kills a first load that fails behind a skeleton forever.
test("a list that does not load says so, and Retry loads it", async () => {
	let failing = true;
	const fake = api({
		hold: async () => {
			if (failing) {
				throw new ApiError(503, "server", "{}");
			}
		},
	});
	dispose = show(fake.api).dispose;
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Branches did not load");
	failing = false;
	await page.getByRole("button", { name: "Retry" }).click();
	await expect.element(rowOf("main")).toBeVisible();
});

// Kills a next batch that fails without saying so or offering Retry.
test("a next batch that does not load says so, and Retry loads it", async () => {
	await page.viewport(1280, 720);
	let failing = true;
	const fake = pagingApi(numbered(60), {
		fail: (offset) => offset > 0 && failing,
	});
	dispose = show(fake.api).dispose;
	await expect.element(rowOf("branch-000")).toBeVisible();
	scrollToRow(25);
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("These rows did not load");
	failing = false;
	await page.getByRole("button", { name: "Retry" }).click();
	await expect
		.element(branches().getByRole("link", { name: "branch-030" }))
		.toBeInTheDocument();
});

// Kills a row only its name opens, a row whose link covers the rows around it,
// and an Archive under the row's link, wide or folded on a phone.
test("a row opens its branch from anywhere on it, and Archive keeps its own click", async () => {
	for (const [width, height] of [
		[1280, 720],
		[390, 844],
	] as const) {
		await page.viewport(width, height);
		dispose = show(api().api).dispose;
		await expect.element(rowOf("main")).toBeVisible();
		for (const { name } of ACTIVE) {
			expectRowOpens(
				rowOf(name).element(),
				`/console/projects/hashbrown/branches/${name}`,
			);
		}
		dispose?.();
		dispose = undefined;
	}
});

// Kills a dimension list laid out by the rows drawn (an auto layout), whose
// columns shift as rows of other widths scroll into view, at desktop and on a small laptop.
test("columns hold still as rows of other widths scroll into view", async () => {
	const many = Array.from({ length: 300 }, (_, index) =>
		index < 100
			? row(`branch-${String(index).padStart(3, "0")}`)
			: row(`feature/a-branch-with-a-rather-long-name-${index}`, {
					thresholds: 1_234,
					start_point: "a-start-point-with-a-long-name",
				}),
	);
	for (const width of [1280, 1024]) {
		await page.viewport(width, 720);
		const fake = api({ lists: () => many });
		dispose = mount(
			() => <List dimension="branches" perPage={300} edit={true} />,
			{ api: fake.api, path: "/hashbrown/branches" },
		).dispose;
		await expect.element(rowOf("branch-000")).toBeVisible();
		const before = columnEdges(branches().element());
		expect(before.cells).toEqual(before.headers);
		const body = document.querySelector("tbody") as HTMLElement;
		window.scrollTo({
			top: body.getBoundingClientRect().top + window.scrollY + 280 * 40,
		});
		await expect
			.element(
				branches().getByRole("link", {
					name: /^feature\/a-branch-with-a-rather-long-name-280/,
				}),
			)
			.toBeInTheDocument();
		const after = columnEdges(branches().element());
		expect(after.headers).toEqual(before.headers);
		expect(after.cells).toEqual(before.headers);
		window.scrollTo({ top: 0 });
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a dimension list that does not fold on a phone (an auto layout there),
// whose rows' cells follow the widest rows drawn beside them.
test("on a phone, each row folds on its own, whatever rows are drawn beside it", async () => {
	await page.viewport(390, 720);
	const firstRow = async (rows: JsonConsoleBranchRow[]) => {
		const fake = api({ lists: () => rows });
		dispose = mount(
			() => <List dimension="branches" perPage={300} edit={true} />,
			{ api: fake.api, path: "/hashbrown/branches" },
		).dispose;
		await expect.element(rowOf("branch-000")).toBeVisible();
		const { cells } = columnEdges(branches().element());
		dispose?.();
		dispose = undefined;
		document.body.replaceChildren();
		return cells;
	};
	const short = Array.from({ length: 20 }, (_, index) =>
		row(`branch-${String(index).padStart(3, "0")}`),
	);
	const long = Array.from({ length: 19 }, (_, index) =>
		row(`feature/a-branch-with-a-rather-long-name-${index}`, {
			thresholds: 1_234,
			start_point: "a-start-point-with-a-long-name",
		}),
	);
	expect(await firstRow([...short.slice(0, 1), ...long])).toEqual(
		await firstRow(short),
	);
});

// Kills a dimension list that keeps its columns where its name falls under 16
// characters (a fold at a fixed screen width, or none), with its Thresholds
// column and without, and one that scrolls sideways in its own track instead.
test("a dimension list holds 16 characters of name, or folds", async () => {
	const held: Record<string, unknown> = {};
	for (const dimension of ["branches", "benchmarks"] as const) {
		for (const width of FLOOR_WIDTHS) {
			await page.viewport(width, 720);
			const table = await showRows(dimension, rows(dimension));
			held[`${dimension} ${width}`] = nameFloor(table, nameOf(dimension));
			dispose?.();
			dispose = undefined;
			document.body.replaceChildren();
		}
	}
	const folded = { name: "folded", sideways: false };
	const fine = { name: "held", sideways: false };
	expect(held).toEqual({
		"branches 320": folded,
		"branches 768": folded,
		"branches 1024": fine,
		"branches 1440": fine,
		"benchmarks 320": folded,
		"benchmarks 768": fine,
		"benchmarks 1024": fine,
		"benchmarks 1440": fine,
	});
});

// Kills a dimension list that folds a pixel late or early, keeps its columns
// beside a page's rail at 768, and keeps a branch's count on its name's line
// where it leaves the name under 16 characters.
test("a dimension list folds at its own width, and its count gives way to the name", async () => {
	await page.viewport(1440, 720);
	const branches = await showRows("branches", rows("branches"));
	expectFoldAt(branches, "Branch", 931);
	// 317 is the widest box where Chromium's two lines leave the name short; the band holds for WebKit's wider ch.
	for (const width of [317, 322]) {
		sizeTo(branches, width);
		expect(nameFloor(branches, ""), `at ${width}`).toEqual({
			name: "folded",
			sideways: false,
		});
	}
	document.body.style.width = "";
	dispose?.();
	document.body.replaceChildren();
	const benchmarks = await showRows("benchmarks", rows("benchmarks"));
	expectFoldAt(benchmarks, "Benchmark", 711);
	sizeTo(benchmarks, 474);
	expect(nameFloor(benchmarks, "")).toEqual({
		name: "folded",
		sideways: false,
	});
	document.body.style.width = "";
});

// Kills an impact line that keeps to its row's name column once folded.
test("a folded row's impact line takes the whole row", async () => {
	await page.viewport(320, 720);
	const table = await showRows(
		"branches",
		rows("branches"),
		rows("branches")[0]?.uuid,
	);
	const impact = table.querySelector('td[data-fold="full"]') as HTMLElement;
	const row = impact.parentElement as HTMLElement;
	const style = getComputedStyle(row);
	expect(impact.getBoundingClientRect().width).toBeCloseTo(
		row.clientWidth -
			Number.parseFloat(style.paddingLeft) -
			Number.parseFloat(style.paddingRight),
		0,
	);
});

// Kills a dimension list whose rows not drawn keep the height of rows that
// no longer fold, once its own box narrows with the screen unchanged.
test("rows not drawn follow a dimension list that folds", async () => {
	await page.viewport(1440, 640);
	const table = await showRows(
		"branches",
		Array.from({ length: 100 }, (_, index) => row(`branch-${index}`)),
	);
	const body = table.querySelector("tbody") as HTMLElement;
	const box = table.closest(".ui-table-scroll")?.parentElement as HTMLElement;
	box.style.width = "1000px";
	await expect
		.poll(() => Math.round(body.getBoundingClientRect().height))
		.toBe(100 * 40);
	box.style.width = "600px";
	await expect
		.poll(() => Math.round(body.getBoundingClientRect().height))
		.toBe(100 * 60);
});

// Kills an actions column too narrow for a date of another year, whose ellipsis
// takes Unarchive's place, a date column that cuts such a date, and one that
// makes its row taller to hold it.
test("a row archived in another year shows its dates and Unarchive whole", async () => {
	vi.useFakeTimers({ toFake: ["Date"] });
	vi.setSystemTime(READ_AT);
	for (const dimension of ["branches", "benchmarks"] as const) {
		await page.viewport(1280, 720);
		const [first] = rows(dimension);
		const months = Array.from({ length: 12 }, (_, month) => {
			const at = new Date(2025, month, 10, 12).getTime();
			const uuid = `uuid-${month}`;
			return {
				...(first as Row),
				uuid,
				created: at,
				last_report: at,
				archived: at,
			};
		});
		const table = await showRows(dimension, months, undefined, true);
		const scroll = table.closest(".ui-table-scroll") as HTMLElement;
		const fold = Number.parseFloat(
			scroll.style.getPropertyValue("--ui-table-fold"),
		);
		for (const width of [scroll.clientWidth, fold + 1]) {
			sizeTo(table, width);
			const drawn = [...table.querySelectorAll("tr[data-uuid]")];
			expect(drawn.length).toBe(12);
			for (const row of drawn) {
				const at = `${dimension} at ${width}: ${row.textContent}`;
				expect(row.textContent, at).toMatch(/Archived \w+ 10, 2025·Unarchive$/);
				expect(row.getBoundingClientRect().height, at).toBe(40);
				for (const date of row.querySelectorAll('[data-fold="hide"]')) {
					const text = document.createRange();
					text.selectNodeContents(date);
					expect(text.getBoundingClientRect().right, at).toBeLessThan(
						innerRight(date) + 0.5,
					);
				}
				const button = row.querySelector(".dm-act button") as HTMLElement;
				const box = button.getBoundingClientRect();
				expect(box.right, at).toBeLessThan(
					innerRight(button.parentElement as HTMLElement) + 0.5,
				);
				// `elementFromPoint` still finds a button that an ellipsis hides.
				const [hit] = document.elementsFromPoint(
					box.x + box.width / 2,
					box.y + box.height / 2,
				);
				expect(hit, at).toBe(button);
			}
		}
		document.body.style.width = "";
		dispose?.();
		dispose = undefined;
		document.body.replaceChildren();
	}
});

/** The right edge of what `cell` holds, inside its padding. */
const innerRight = (cell: Element) =>
	cell.getBoundingClientRect().right -
	Number.parseFloat(getComputedStyle(cell).paddingRight);

/** A dimension's rows in their table alone, active or `archived`, `arming` one's impact line open. */
const showRows = async (
	dimension: "branches" | "benchmarks",
	shown: Row[],
	arming?: string,
	archived = false,
) => {
	const root = document.body.appendChild(document.createElement("div"));
	dispose = render(
		() => (
			<RowTable
				slug="hashbrown"
				dimension={dimension}
				archived={archived}
				rows={shown}
				total={shown.length}
				edit={true}
				arming={arming}
				busy={false}
				loading={false}
				onRetry={undefined}
				onRange={() => {}}
				onArm={() => {}}
				onChange={() => {}}
			/>
		),
		root,
	);
	const table = page.getByRole("table", { name: /^(Active|Archived) / });
	await expect.element(table).toBeVisible();
	await expect
		.poll(() => table.element().querySelectorAll("tr[aria-rowindex]").length)
		.toBeGreaterThan(0);
	await document.fonts.ready;
	return table.element();
};

const nameOf = (dimension: "branches" | "benchmarks") =>
	dimension === "branches" ? "Branch" : "Benchmark";

/** Rows at the caps; a benchmark has no thresholds. */
const rows = (dimension: "branches" | "benchmarks"): Row[] =>
	[row(STRESS.branch, { thresholds: 999 }), row(STRESS.name)].map(
		({ thresholds, held_thresholds, ...rest }) =>
			dimension === "branches"
				? { ...rest, thresholds, held_thresholds }
				: { ...rest, variants: 999 },
	);
