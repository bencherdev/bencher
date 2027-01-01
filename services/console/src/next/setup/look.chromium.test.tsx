import { THEME_ATTRIBUTE } from "@bencherdev/ui/ThemeToggle";
import { afterAll, afterEach, beforeAll, describe, expect, test } from "vitest";
import { page } from "vitest/browser";
import { axeInBothThemes } from "../axe/testing";
import Setup from "../pages/Setup";
import { keepAnswer } from "./answer";
import { PROJECT, READER, STEPS, WIDGETS, apiOf, stepsOf } from "./fixtures";
import { openCase } from "./open";
import { HOLDER, LONG, STATES } from "./states";
import { mountSetup } from "./testing";

const WIDTHS = [360, 390, 1440];
const LONGEST = `${"a".repeat(39)}/${"b".repeat(100)}`;

afterEach(() => {
	document.body.replaceChildren();
	document.documentElement.removeAttribute(THEME_ATTRIBUTE);
	keepAnswer("widgets", undefined);
});

const REQUEST = "6f0c1c1e-3f0a-4a53-9d0c-0d7a3f1f2b10";
const VIEW = `/v0/oauth/authorizations/${REQUEST}`;
/** Each page before an approval: where it is, what it reads, and the tab that is open. */
const BEFORE: Record<
	string,
	{ path?: string; host?: string; byHand?: boolean; project?: object }
> = {
	"the prompt": { path: "/setup" },
	"By hand": { path: "/setup", byHand: true },
	"the prompt names the project": {},
	"By hand names the project": { byHand: true },
	"self-hosted · the prompt": {
		path: "/setup",
		host: "https://api.bencher.acme.dev",
	},
	"self-hosted · By hand": {
		path: "/setup",
		host: "https://api.bencher.acme.dev",
		byHand: true,
	},
	"version 0 · By hand": {
		byHand: true,
		project: { ...WIDGETS, project: { ...WIDGETS.project, bmf_version: 0 } },
	},
	"without Bencher Plus": {
		project: { ...WIDGETS, setup_open: undefined },
	},
	"waiting for the CLI": { path: `/setup?request=${REQUEST}` },
};
const openBefore = async ({
	path,
	host,
	byHand,
	project = WIDGETS,
}: (typeof BEFORE)[string]) => {
	const { api } = apiOf({
		reads: {
			[PROJECT]: () => project,
			[STEPS]: () => stepsOf(),
			[`/v0/console/users/${READER.uuid}`]: () => ({ projects: [] }),
			[VIEW]: () => ({
				device: "ada-mac",
				setup: {
					state: "approved",
					proposal: {
						repositories: [{ repository: `https://github.com/${LONG}` }],
					},
				},
			}),
		},
	});
	const mounted = mountSetup(() => <Setup />, {
		api,
		host,
		...(path ? { path } : {}),
	});
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Set up Bencher");
	if (byHand) {
		await page.getByRole("tab", { name: "By hand" }).click();
	}
	return mounted.dispose;
};
const EVERY: [string, () => Promise<() => void>][] = [
	...Object.entries(BEFORE).map(([name, state]): (typeof EVERY)[number] => [
		name,
		() => openBefore(state),
	]),
	...Object.entries(STATES).map(([name, state]): (typeof EVERY)[number] => [
		name,
		async () => (await openCase(state)).dispose,
	]),
];

const box = (element: Element) => element.getBoundingClientRect();
const isDrawn = (element: Element) => box(element).width > 0;

/** Every text that its own box cuts, what leaves the screen, and the page's scroll to the side. */
const cut = () => {
	const found: string[] = [];
	if (document.documentElement.scrollWidth > innerWidth) {
		found.push(`the page is ${document.documentElement.scrollWidth} wide`);
	}
	for (const element of document.querySelectorAll<HTMLElement>("main *")) {
		const reads = [...element.childNodes].some(
			(node) => node.nodeType === Node.TEXT_NODE && node.textContent?.trim(),
		);
		if (!reads || !isDrawn(element) || element.closest(".sr-only")) {
			continue;
		}
		const { left, right } = box(element);
		const { overflow, overflowX } = getComputedStyle(element);
		// A file scrolls inside its block, with the keyboard too.
		if (overflowX === "auto" && element.tabIndex === 0) {
			continue;
		}
		const clips =
			overflow !== "visible" &&
			(element.scrollWidth > element.clientWidth ||
				element.scrollHeight > element.clientHeight + 1);
		// A name can be longer than its row, and its title has it whole.
		const title = element.closest<HTMLElement>("[title]")?.title;
		const isWhole = title !== undefined && element.textContent?.includes(title);
		if ((clips && !isWhole) || left < 0 || right > innerWidth) {
			found.push(element.textContent ?? "");
		}
	}
	return found;
};

/** What in a step's row stands over something else of the row, or leaves it. */
const covered = () => {
	const found: string[] = [];
	for (const step of document.querySelectorAll("ol > li")) {
		const name = step.querySelector(".su-name");
		const meta = [...step.querySelectorAll(".su-data, .su-state")].filter(
			isDrawn,
		);
		const actions = [...step.querySelectorAll(".ui-button")].filter(isDrawn);
		if (!name) {
			continue;
		}
		const said = step.textContent;
		// The text itself: a grid cell is as wide as its column.
		const range = document.createRange();
		range.selectNodeContents(name);
		const title = range.getBoundingClientRect();
		for (const part of meta) {
			if (box(part).top < Math.floor(title.bottom)) {
				found.push(`over its name: ${said}`);
			}
			if (box(part).bottom > box(step).bottom + 0.5) {
				found.push(`below its row: ${said}`);
			}
		}
		const [first] = actions;
		for (const right of [title.right, ...meta.map((part) => box(part).right)]) {
			if (first && right > box(first).left) {
				found.push(`under its action: ${said}`);
			}
		}
		for (const action of actions) {
			if (box(action).right > box(step).right + 0.5) {
				found.push(`an action leaves: ${said}`);
			}
		}
	}
	return found;
};

/** Where each step's name stands, in whole pixels from the first one. */
const places = () => {
	const tops = [...document.querySelectorAll("ol > li")].map(
		(step) => box(step).top,
	);
	return tops.map((top) => Math.round(top - (tops[0] ?? 0)));
};

describe("the look", () => {
	for (const width of WIDTHS) {
		// Kills a page that a phone cuts, in any state or theme, and a state of 2
		// lines that covers its step's name.
		test(`nothing is cut or covered at ${width}`, async () => {
			await page.viewport(width, 900);
			for (const [name, open] of EVERY) {
				const dispose = await open();
				await document.fonts.ready;
				for (const theme of ["light", "dark"]) {
					document.documentElement.setAttribute(THEME_ATTRIBUTE, theme);
					expect(cut(), `${name} ${theme}`).toEqual([]);
					expect(covered(), `${name} ${theme}`).toEqual([]);
				}
				dispose();
			}
		});

		// Kills a state that moves a row under the reader's finger. A new name
		// alone, which the reader approves, makes its row grow.
		test(`no state moves a row at ${width}`, async () => {
			await page.viewport(width, 900);
			for (const [name, open] of EVERY) {
				if (name === "the repository was renamed") {
					continue;
				}
				const dispose = await open();
				expect(places(), name).toEqual(places().map((_, index) => index * 64));
				dispose();
			}
		});
	}

	// Kills a new name that the person cannot read before they approve it.
	test("a new name is there in full, however long", async () => {
		const renamed = STATES["the repository was renamed"];
		if (!renamed) {
			throw new Error("No such state");
		}
		for (const width of WIDTHS) {
			await page.viewport(width, 900);
			for (const repository of [HOLDER, LONGEST]) {
				const { dispose } = await openCase({
					...renamed,
					facts: { ...renamed.facts, ci: { repository } },
				});
				await expect.element(page.getByText(repository)).toBeVisible();
				expect(cut()).toEqual([]);
				expect(covered()).toEqual([]);
				dispose();
			}
		}
	});

	// Kills a name that is cut with nowhere to read it whole.
	test("a cut name has its title", async () => {
		await page.viewport(360, 900);
		for (const [state, title] of [
			["a long device name", STATES["a long device name"]?.facts.device],
			["a long repository name", LONG],
			["a long repository name holds the CI access", HOLDER],
		] as const) {
			const { dispose } = await openCase(STATES[state] as never);
			await expect.element(page.getByTitle(title ?? "")).toBeVisible();
			dispose();
		}
	});

	// Kills a branch that pushes its commit, or how its run goes, off the row.
	test("a branch of any length leaves the commit and the state whole", async () => {
		const branch = `release/${"a".repeat(150)}`;
		for (const width of [320, ...WIDTHS]) {
			await page.viewport(width, 900);
			for (const base of [
				"queued",
				"running",
				"in the pull request",
				"failed",
				"done",
			] as const) {
				const { dispose } = await openCase({
					facts: { default_branch: branch, base },
					primary: undefined,
				});
				const name = `${base} at ${width}`;
				expect(cut(), name).toEqual([]);
				expect(covered(), name).toEqual([]);
				const shown = page.getByTitle(branch).element();
				const commit = page.getByRole("link", { name: "3f1c2ab" }).element();
				const state = commit
					.closest("li")
					?.querySelector(".su-state") as Element;
				expect(box(shown).width, name).toBeGreaterThan(20);
				// On a phone the link's box is a finger wide, and its text stays inside.
				expect(box(shown).right, name).toBeLessThan(box(commit).left + 7);
				expect(box(commit).right, name).toBeLessThan(box(state).left);
				expect(box(state).height, name).toBeLessThanOrEqual(24);
				dispose();
			}
		}
	});

	// Kills a wide page with 1 column, and a phone whose steps are not first.
	test("the steps are on the left, and first on a phone", async () => {
		for (const width of WIDTHS) {
			await page.viewport(width, 900);
			const { dispose } = await openCase(STATES["agent at work"] as never);
			const steps = box(page.getByRole("list").element());
			const tabs = box(page.getByRole("tablist").element());
			if (width === 1440) {
				expect(tabs.left).toBeGreaterThan(steps.right);
				expect(tabs.top).toBeLessThan(steps.bottom);
			} else {
				expect(tabs.top).toBeGreaterThanOrEqual(steps.bottom);
			}
			dispose();
		}
	});

	// Kills a target that a finger misses.
	test("every action is at least 44 pixels tall on a phone", async () => {
		await page.viewport(390, 900);
		for (const [name, open] of EVERY) {
			const dispose = await open();
			for (const target of document.querySelectorAll("main a, main button")) {
				expect(
					box(target).height,
					`${name}: ${target.textContent}`,
				).toBeGreaterThanOrEqual(44);
			}
			dispose();
		}
	});
});

describe("axe", () => {
	// A pulse never ends, and the scan waits for a page where nothing moves.
	const still = document.createElement("style");
	still.textContent = ".rn-pulse { animation: none; }";
	beforeAll(() => document.head.append(still));
	afterAll(() => still.remove());

	// Kills a name, a role, or a contrast that a reader cannot use.
	for (const [name, open] of EVERY) {
		test(`${name} passes in both themes`, async () => {
			await axeInBothThemes(open, [1440, 390, 360]);
		});
	}
});

// Kills styles of this page that reach another one of the console.
test("the page's styles leave the rest of the design system as it is", async () => {
	const look = () => {
		const wait = document.createElement("p");
		wait.className = "pu-wait";
		wait.append(document.createElement("span"));
		document.body.append(wait);
		const { padding, color, flexWrap } = getComputedStyle(wait);
		wait.remove();
		return { padding, color, flexWrap };
	};
	const before = look();
	const dispose = await openBefore({});
	expect(look()).toEqual(before);
	dispose();
});
