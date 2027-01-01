import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { ApiError } from "../api";
import { type CacheStore, persistCache } from "../cache";
import { blocksOf, kindOf } from "./commands";
import {
	type Facts,
	GITLAB,
	KEY,
	PROJECT,
	SETUP,
	STEPS,
	WIDGETS,
	metalOf,
	minutes,
	setupOf,
	stepsOf,
} from "./fixtures";
import { ALLOWED, openCase } from "./open";
import { POLL } from "./query";
import { SAMPLE_V0 } from "./setupV0";

let dispose: (() => void) | undefined;
beforeEach(async () => {
	await page.viewport(1280, 900);
});
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
	vi.useRealTimers();
	vi.restoreAllMocks();
});

const NOT_LINKED: Facts = { link: "not linked" };
const tab = (name: string) => page.getByRole("tab", { name });
const button = (name: string) =>
	page.getByRole("button", { name, exact: true });
const files = () =>
	[...document.querySelectorAll<HTMLElement>(".su-block pre")].map(
		(block) => block.textContent,
	);
const heads = () =>
	[...document.querySelectorAll(".su-block-head > span")].map(
		(head) => head.textContent,
	);
const docs = () =>
	[...document.querySelectorAll(".pu-docs a")].map((link) => [
		link.textContent,
		link.getAttribute("href"),
	]);

const open = async (
	facts: Facts,
	{
		reads = {},
		changes = {},
		...options
	}: Partial<Parameters<typeof openCase>[0]> &
		Parameters<typeof openCase>[1] = {},
) => {
	let now = facts;
	const { project, ...state } = options;
	const opened = await openCase(
		{ facts, byHand: true, primary: undefined, ...state },
		{
			reads: { [STEPS]: () => stepsOf(setupOf(now)), ...reads },
			changes,
			...(project ? { project } : {}),
		},
	);
	dispose = opened.dispose;
	return {
		...opened,
		become: (facts: Facts) => {
			now = facts;
		},
		/** How often the page has asked for what the project can run on. */
		asks: () => opened.asked.filter((path) => path === SETUP).length,
	};
};

describe("the commands", () => {
	// Kills a tab whose commands are for another project, host, or branch.
	test("each block is there in its order, for this project and server", async () => {
		const host = "https://api.bencher.acme.dev";
		await open(NOT_LINKED, { host });
		const setup = setupOf(NOT_LINKED);
		const blocks = blocksOf(
			setup,
			kindOf(setup, {
				server: { api: host, install: "" },
				project: "widgets",
				bareMetal: metalOf("api.bencher.acme.dev"),
			}),
		);
		expect(files()).toEqual(blocks.map(({ text }) => text));
		expect(heads()).toEqual([
			"1 · Dockerfile",
			"2 · .dockerignore",
			"3 · Baseline",
			"4 · .github/workflows/base_bare_metal_benchmarks.yml",
			"5 · .github/workflows/pr_bare_metal_benchmarks.yml",
			"6 · Pull request",
		]);
	});

	// Kills a file that loses its indents, or its end, on its way to the person.
	test("Copy takes the whole file, and says so", async () => {
		const write = vi
			.spyOn(navigator.clipboard, "writeText")
			.mockResolvedValue();
		await open(NOT_LINKED);
		const path = ".github/workflows/pr_bare_metal_benchmarks.yml";
		await userEvent.click(button(`Copy ${path}`));
		await expect.element(button(`Copied ${path}`)).toBeVisible();
		expect(write).toHaveBeenCalledExactlyOnceWith(files()[4]);
		expect(files()[4]).toContain("\n    permissions:\n      contents: read\n");
	});

	// Kills a file whose long line is cut, and one that only a mouse can scroll.
	test("a file scrolls inside its block, with the keyboard too", async () => {
		await page.viewport(390, 900);
		await open(NOT_LINKED);
		const file = document.querySelectorAll<HTMLElement>(".su-block pre")[4];
		if (!file) {
			throw new Error("No file");
		}
		expect(file.scrollWidth).toBeGreaterThan(file.clientWidth);
		// Not every browser gives what scrolls the focus by itself.
		expect(file.getAttribute("tabindex")).toBe("0");
		file.focus();
		expect(document.activeElement).toBe(file);
		expect(document.documentElement.scrollWidth).toBeLessThanOrEqual(390);
	});

	// Kills a poll that takes away what the person has selected, and a command of
	// a step that is over.
	test("an answer leaves the blocks in place, until a step is over", async () => {
		vi.useFakeTimers({
			toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
		});
		const { asked, become } = await open(NOT_LINKED);
		const polls = () => asked.filter((path) => path === STEPS).length;
		const block = document.querySelectorAll(".su-block pre")[2] as HTMLElement;
		getSelection()?.selectAllChildren(block);
		const selected = getSelection()?.toString();
		expect(selected).toContain("git switch main");
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(polls).toBe(2);
		await vi.advanceTimersByTimeAsync(100);
		expect(block.isConnected).toBe(true);
		expect(getSelection()?.toString()).toBe(selected);

		become({ ...NOT_LINKED, base: "running" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect
			.poll(heads)
			.toEqual([
				"1 · Dockerfile",
				"2 · .dockerignore",
				"3 · .github/workflows/base_bare_metal_benchmarks.yml",
				"4 · .github/workflows/pr_bare_metal_benchmarks.yml",
				"5 · Pull request",
			]);
	});
});

describe("what the project can run on", () => {
	const PLAN = "The plan did not load";
	const down = () => {
		throw new ApiError(503, "server", JSON.stringify({ message: PLAN }));
	};

	// Kills a page that waits for Stripe before it shows a step, or that asks
	// Stripe for a reader who has an agent, or with each poll.
	test("it is read once, when By hand opens", async () => {
		const { asks } = await open({}, { byHand: false });
		expect(asks()).toBe(0);
		await userEvent.click(tab("By hand"));
		await expect.element(page.getByText("3 · Baseline")).toBeVisible();
		await userEvent.click(tab("With your agent"));
		await userEvent.click(tab("By hand"));
		await expect.element(page.getByText("3 · Baseline")).toBeVisible();
		window.dispatchEvent(new Event("visibilitychange"));
		window.dispatchEvent(new Event("focus"));
		expect(asks()).toBe(1);
	});

	// Kills steps that go with Stripe, and commands with no way to come back.
	test("a failure leaves the steps, with Retry", async () => {
		let isDown = true;
		const { asks } = await open(
			{},
			{
				reads: {
					[SETUP]: () => (isDown ? down() : { bare_metal: metalOf() }),
				},
			},
		);
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("The commands did not load");
		expect(document.querySelectorAll("ol > li")).toHaveLength(5);
		expect(files()).toEqual([]);
		isDown = false;
		await userEvent.click(button("Retry"));
		await expect.element(page.getByText("3 · Baseline")).toBeVisible();
		expect(page.getByRole("alert").query()).toBeNull();
		expect(asks()).toBe(2);
	});

	// Kills files that need a key with no way to one.
	test("with no runner, a setup that has no key gets the way to one", async () => {
		await open(NOT_LINKED, { noRunner: true });
		await expect
			.element(page.getByRole("link", { name: "Create key" }))
			.toHaveAttribute("href", "/console/projects/widgets/keys");
		expect(heads()[0]).toBe("1 · Secret");
		expect(docs()).toEqual([
			["GitHub Actions", "/docs/guides/github-actions/"],
		]);
		// Kills a way to a key beside none of the commands that need it.
		const harness = page.getByLabelText("Harness");
		await userEvent.selectOptions(harness, "Go · go test -bench");
		await expect.poll(heads).toEqual([]);
		expect(page.getByRole("link", { name: "Create key" }).query()).toBeNull();
		// Kills a second key for a setup whose own is live.
		for (const [facts, first] of [
			[
				{ ...NOT_LINKED, key: "created" },
				"1 · .github/workflows/base_benchmarks.yml",
			],
			[{ link: "linked", key: "replaced" }, "1 · Secret"],
			[
				{ link: "linked", key: "used" },
				"1 · .github/workflows/base_benchmarks.yml",
			],
		] as const) {
			dispose?.();
			await open(facts, { noRunner: true });
			expect(page.getByRole("link", { name: "Create key" }).query()).toBeNull();
			expect(heads()[0]).toBe(first);
		}
	});
});

// Kills a reader who is told to wait for a runner that no job needs, and one
// whose first pull request ends the commands before anything is checked.
test("with no runner, each pull request leads to the next step, and nothing waits for a runner", async () => {
	vi.useFakeTimers({
		toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
	});
	const COMPARED: Facts = { check: "not compared" };
	for (const [facts, name] of [
		[{ link: undefined, key: "used" }, "pull"],
		[{ ...GITLAB, key: "used" }, "merge"],
	] as const) {
		const { become } = await open(facts, { noRunner: true });
		const line = () => document.querySelector(".su-wait")?.textContent;
		for (const [state, block] of [
			[{ ...COMPARED, base: "after the merge" }, "1 · Merge #42"],
			[{ ...COMPARED, base: "just done" }, `1 · Next ${name} request`],
		] as const) {
			become({ ...facts, ...state });
			await vi.advanceTimersByTimeAsync(POLL);
			await expect.poll(heads).toEqual([block]);
			expect(line()).toBe("Last request just now");
			await userEvent.click(tab("With your agent"));
			expect(line()).toContain("Waiting for the agent");
			await userEvent.click(tab("By hand"));
			await expect.poll(heads).toEqual([block]);
		}
		// Kills a merge that only a person with Criterion hears of, and a choice of
		// the harness beside commands that are the same for all.
		expect(page.getByLabelText("Harness").query()).toBeNull();
		become(facts);
		await vi.advanceTimersByTimeAsync(POLL);
		await userEvent.selectOptions(
			page.getByLabelText("Harness"),
			"Go · go test -bench",
		);
		await expect.poll(heads).toEqual([]);
		become({ ...facts, ...COMPARED, base: "after the merge" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(heads).toEqual(["1 · Merge #42"]);
		// A key is in use, so nobody is sent to make one.
		expect(page.getByRole("link", { name: "Create key" }).query()).toBeNull();
		become({ ...facts, base: "done", check: "done" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(() => tab("By hand").query()).toBeNull();
		dispose?.();
	}
});

describe("without push access", () => {
	const FORK: Facts = {
		link: undefined,
		push: false,
		pull: "fork",
		check: "fork",
	};
	const lines = () =>
		[...document.querySelectorAll('[role="tabpanel"] .su-line')].map((line) =>
			[...line.children].map((part) => part.textContent).filter(Boolean),
		);
	const invites = () => page.getByRole("link", { name: "Invite" });
	const MEMBERS = "/console/organizations/acme/members";

	// Kills commands that GitHub refuses the person of a fork, and a page that
	// leaves them with nobody to ask.
	test("somebody who can push does the rest, and the reader invites them", async () => {
		await open(FORK, { noRunner: true });
		expect(lines()).toEqual([
			["Key", "Create key"],
			["Secret", "BENCHER_API_KEY", "Needs push access", "Invite"],
			["Next pull request", "Needs push access"],
		]);
		expect(heads()).toEqual([
			"1 · .github/workflows/base_benchmarks.yml",
			"2 · .github/workflows/pr_benchmarks.yml",
			"3 · Pull request",
		]);
		await expect.element(invites()).toHaveAttribute("href", MEMBERS);
		expect(files().join()).not.toContain("gh secret");
		dispose?.();

		await open({ ...FORK, base: "just done" }, { noRunner: true });
		expect(lines()).toEqual([
			["Next pull request", "Needs push access", "Invite"],
		]);
		expect(files()).toEqual([]);
	});

	// Kills Invite beside the key that was just made, and again below it.
	test("while the page shows the key, Invite is beside it alone", async () => {
		await open({ ...FORK, key: "created" }, { noRunner: true });
		expect(lines()).toEqual([
			["Next pull request", "Needs push access", "Invite"],
		]);
		await userEvent.click(button("New key"));
		await expect.element(page.getByText("Shown once")).toBeVisible();
		await expect.element(invites()).toHaveAttribute("href", MEMBERS);
		expect(invites().elements()).toHaveLength(1);
		expect(lines()).toEqual([["Next pull request", "Needs push access"]]);
	});

	// Kills the same Invite twice, and one for a reader whom its page refuses.
	test("Invite is on the page once, and only for a reader who may", async () => {
		const done: Facts = { ...FORK, base: "just done" };
		await open({ ...done, link: "needs push" }, { noRunner: true });
		expect(lines()).toEqual([["Next pull request", "Needs push access"]]);
		expect(invites().elements()).toHaveLength(1);
		dispose?.();
		await open(done, {
			noRunner: true,
			reads: { [`${ALLOWED}/create_role`]: () => ({ allowed: false }) },
		});
		expect(lines()).toEqual([["Next pull request", "Needs push access"]]);
		expect(invites().query()).toBeNull();
		dispose?.();
		// After Checked the page has the form.
		const left: Facts = { base: "done", check: "done", key: "used" };
		await open({ ...left, link: "linked", push: false }, { byHand: false });
		expect(lines()).toEqual([
			[
				"After the merge",
				"gh secret delete BENCHER_API_KEY",
				"Needs push access",
			],
		]);
		expect(invites().query()).toBeNull();
		await expect.element(button("Send invite")).toBeVisible();
	});
});

// Kills a pull request that nothing was compared with, and no word of what to
// look at.
test("a pull request that does not fit its baseline has what to check", async () => {
	for (const options of [{}, { noRunner: true }] as const) {
		await open({ base: "done", check: "not compared" }, options);
		expect(heads()).toEqual([]);
		expect(docs().slice(0, 4)).toEqual([
			["Testbed", "/docs/concepts/testbeds/"],
			["Thresholds", "/docs/concepts/thresholds/"],
			["Start point", "/docs/concepts/branches/"],
			["GitHub Actions", "/docs/guides/github-actions/"],
		]);
		dispose?.();
	}
	await open({ base: "done", pull: "waiting" });
	expect(docs().map(([label]) => label)).not.toContain("Testbed");
});

// Kills the setup asked for by the slug that the project has now, which is not
// the one of the page's address after a rename, and an answer that a later visit
// would draw from the browser's storage.
test("what the project can run on is read by the page's address, and never stored", async () => {
	const project = {
		...WIDGETS,
		project: { ...WIDGETS.project, slug: "gadgets" },
	};
	const { asked, client } = await open(NOT_LINKED, { project });
	expect(asked.filter((path) => path.endsWith("/setup"))).toEqual([SETUP]);
	expect(files()[2]).toContain("--project gadgets \\\n");
	const saved: string[] = [];
	const store: CacheStore = {
		get: async () => undefined,
		set: async (_reader, value) => {
			saved.push(JSON.stringify(value));
		},
		keys: async () => [],
		delete: async () => {},
		clear: async () => {},
	};
	const persister = persistCache(client, store, "u", "build", { delay: 0 });
	await persister.flush();
	persister.stop();
	expect(saved.join()).toContain("gadgets");
	expect(saved.join()).not.toContain("registry.bencher.dev");
});

describe("the harness", () => {
	// Kills commands of Criterion for a person who has another harness.
	test("another harness has its page in place of the commands", async () => {
		await open(NOT_LINKED);
		const harness = page.getByLabelText("Harness");
		await expect.element(harness).toHaveDisplayValue("Rust · Criterion");
		await userEvent.selectOptions(harness, "Go · go test -bench");
		await expect.poll(files).toEqual([]);
		expect(docs()[0]).toEqual([
			"Go · go test -bench",
			"/docs/harnesses/go/go-test-bench/",
		]);
		// Kills a choice that is gone once the reader looks at the other tab.
		await userEvent.click(tab("With your agent"));
		await userEvent.click(tab("By hand"));
		await expect.element(harness).toHaveDisplayValue("Go · go test -bench");
		expect(files()).toEqual([]);
		await userEvent.selectOptions(harness, "Rust · Criterion");
		await expect.poll(() => files().length).toBe(6);
		expect(docs().map(([label]) => label)).toEqual([
			"GitHub Actions",
			"Images",
			"Bare metal",
		]);
	});
});

// Kills a guide of another host than the person's own.
test("By hand links the guide of the repository's host", async () => {
	for (const [facts, guide] of [
		[{}, "/docs/guides/github-actions/"],
		[GITLAB, "/docs/guides/gitlab-ci-cd/"],
		[{ ...GITLAB, provider: "other" }, "/docs/guides/track-benchmarks/"],
	] as const) {
		await open(facts);
		expect(docs()[0]?.[1]).toBe(guide);
		dispose?.();
	}
});

// Kills a note that looks like a command, and one that leaves a gap in the numbers.
test("a note has no number and nothing to copy", async () => {
	await open({ ...GITLAB, provider: "other", key: "created" });
	expect(heads().slice(3)).toEqual([
		"4 · Secret name",
		"5 · Base branch job",
		"6 · Pull request job",
		"7 · Pull request",
	]);
	const note = page.getByText("Never run it for a fork");
	await expect.element(note).toBeVisible();
	expect(note.element().closest(".su-block")).toBeNull();
});

// Kills thresholds that the API refuses for a version 0 project.
test("a version 0 project keeps its own sample and command", async () => {
	const project = {
		...WIDGETS,
		project: { ...WIDGETS.project, bmf_version: 0 },
	};
	const { asked } = await open(NOT_LINKED, { project });
	expect(files()).toContain(SAMPLE_V0);
	expect(files().join("\n")).not.toContain("changepoint");
	expect(asked).not.toContain(SETUP);
});

// Kills a tab that goes before the key's secret does, one with an empty tab
// beside it, and one that stays for good.
test("after Checked, By hand stays alone until the key is revoked", async () => {
	const left: Facts = {
		base: "done",
		check: "done",
		key: "used",
		link: "just linked",
	};
	const { become } = await open(left, {
		byHand: false,
		reads: {
			[PROJECT]: () => WIDGETS,
			[`/v0/projects/widgets/keys/${KEY}`]: () => ({
				uuid: KEY,
				name: "BENCHER_API_KEY",
				creation: minutes(3),
				expiration: "2163-03-01T00:00:00Z",
			}),
		},
		changes: {
			[`DELETE /v0/projects/widgets/keys/${KEY}`]: () => {
				become({ ...left, key: undefined });
				return {};
			},
		},
	});
	await expect.poll(heads).toEqual(["1 · After the merge"]);
	expect(files()).toEqual(["gh secret delete BENCHER_API_KEY"]);
	expect(document.querySelectorAll('[role="tab"]')).toHaveLength(1);
	// Kills a tab that an arrow key leaves for the one that is not there.
	(tab("By hand").element() as HTMLElement).focus();
	await userEvent.keyboard("{ArrowLeft}");
	await expect.element(tab("By hand")).toHaveFocus();
	expect(files()).toEqual(["gh secret delete BENCHER_API_KEY"]);
	await userEvent.click(button("Revoke"));
	await userEvent.click(
		page.getByRole("alertdialog").getByRole("button", { name: "Revoke key" }),
	);
	await expect.poll(() => tab("By hand").query()).toBeNull();
	expect(files()).toEqual([]);
});

// Kills By hand alone while an agent can still change the workflows, and tabs
// that stay after Checked for a key that CI uses.
test("after Checked, By hand is alone only for a key that nothing needs", async () => {
	const checked: Facts = { base: "done", check: "done", key: "used" };
	await open(
		{ ...checked, link: "just linked", change: "drop_key" },
		{ byHand: false },
	);
	await expect.element(tab("By hand")).toBeVisible();
	await expect
		.element(tab("With your agent"))
		.toHaveAttribute("aria-selected", "true");
	dispose?.();
	await open({ ...checked, link: "not linked" }, { byHand: false });
	expect(document.querySelectorAll('[role="tab"]')).toHaveLength(0);
});

// Kills an empty tab after Checked on a server with no runner, whose workflows
// need the key, and tabs that come first and then go.
test("after Checked with no runner there are no tabs", async () => {
	vi.useFakeTimers({
		toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
	});
	const tabs = () =>
		[...document.querySelectorAll('[role="tab"]')].map(
			(tab) => tab.textContent,
		);
	const left: Facts = {
		base: "done",
		check: "done",
		key: "used",
		link: "just linked",
	};
	for (const change of ["drop_key", undefined] as const) {
		let most = 0;
		const watch = new MutationObserver(() => {
			most = Math.max(most, tabs().length);
		});
		watch.observe(document.body, { childList: true, subtree: true });
		const { asks } = await open(
			{ ...left, change },
			{ byHand: false, noRunner: true },
		);
		expect(asks()).toBe(1);
		watch.disconnect();
		expect(most).toBe(0);
		dispose?.();
	}

	// The reader of By hand sees it go with its last command.
	const { become } = await open(
		{ ...left, check: undefined, pull: "waiting" },
		{ noRunner: true },
	);
	expect(tabs()).toHaveLength(2);
	become({ ...left, change: "drop_key" });
	await vi.advanceTimersByTimeAsync(POLL);
	await expect.poll(tabs).toEqual([]);
	expect(page.getByRole("alert").query()).toBeNull();
});

// Kills 2 errors for 1 read that failed, and none.
test("what did not load says so once, in each tab", async () => {
	const { asks } = await open(
		{ base: "done", pull: "waiting", key: "replaced", change: "drop_key" },
		{
			byHand: false,
			reads: {
				[SETUP]: () => {
					throw new Error("down");
				},
			},
		},
	);
	const alerts = () =>
		page
			.getByRole("alert")
			.elements()
			.map((alert) => alert.querySelector(".grow")?.textContent);
	await expect.poll(alerts).toEqual(["The setup did not load"]);
	await userEvent.click(tab("By hand"));
	await expect.poll(alerts).toEqual(["The commands did not load"]);
	await userEvent.click(tab("With your agent"));
	await expect.poll(alerts).toEqual(["The setup did not load"]);
	const before = asks();
	await userEvent.click(button("Retry"));
	await expect.poll(asks).toBeGreaterThan(before);
});
