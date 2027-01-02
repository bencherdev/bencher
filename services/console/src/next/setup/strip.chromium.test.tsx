import { THEME_ATTRIBUTE } from "@bencherdev/ui/ThemeToggle";
import { focusManager, onlineManager } from "@tanstack/solid-query";
import {
	afterAll,
	afterEach,
	beforeAll,
	beforeEach,
	describe,
	expect,
	test,
	vi,
} from "vitest";
import { page, userEvent } from "vitest/browser";
import type { JsonConsoleProject } from "../../types/bencher";
import { ApiError } from "../api";
import { axeInBothThemes, setTheme } from "../axe/testing";
import Runs from "../pages/Runs";
import { runFixture } from "../runs/testing";
import {
	type Facts,
	PROJECT,
	SETUP,
	STEPS,
	WIDGETS,
	apiOf,
	minutes,
	setupOf,
	stepsOf,
	viewed,
} from "./fixtures";
import { ALLOWED } from "./open";
import { POLL, SLOW_POLL } from "./query";
import { STRIPS, type StripCase } from "./stripStates";
import { mountSetup, pass } from "./testing";
import { away } from "./left";

const RUNS = `${PROJECT}/runs`;
const URLS = "/v0/projects/widgets/github/urls";
const WAITS: Facts = { base: "done", pull: "waiting" };
/** A setup whose row has a press of its own. */
const NOT_LINKED: Facts = { ...WAITS, link: "not linked" };
const INSTALL = "Install on GitHub";
const TRIPS = {
	install: "https://github.com/install?state=s",
	authorize: "https://github.com/authorize?state=s",
};

let dispose: (() => void) | undefined;
let count = 0;
beforeEach(async () => {
	await page.viewport(1440, 900);
});
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
	document.documentElement.removeAttribute(THEME_ATTRIBUTE);
	focusManager.setFocused(undefined);
	onlineManager.setOnline(true);
	sessionStorage.clear();
	vi.useRealTimers();
	vi.restoreAllMocks();
});

/**
 * Runs of a project with a setup, over answers that a test changes. Each has a
 * project of its own, since the page remembers for its whole life which
 * projects have shown their steps.
 */
const open = async (
	facts: Facts | undefined,
	{
		project = WIDGETS,
		reads = {},
		changes = {},
		isShown = true,
	}: {
		project?: JsonConsoleProject;
		reads?: Record<string, (path: string) => unknown>;
		changes?: Record<string, (body: unknown) => unknown>;
		/** Whether the row is there once the page is. */
		isShown?: boolean;
	} = {},
) => {
	count += 1;
	const slug = `widgets-${count}`;
	const own = (paths: Record<string, never> | Record<string, unknown>) =>
		Object.fromEntries(
			Object.entries(paths).map(([path, answer]) => [
				path.replace("projects/widgets", `projects/${slug}`),
				answer,
			]),
		);
	let now = facts;
	let isOpen = project.setup_open;
	const { asked, api, sent } = apiOf({
		reads: own({
			[PROJECT]: () => ({ ...project, setup_open: isOpen }),
			[RUNS]: () => ({ runs: [runFixture(0), runFixture(1)], total: 2 }),
			[STEPS]: () => stepsOf(now && setupOf(now)),
			[`${ALLOWED}/create_role`]: () => ({ allowed: true }),
			...reads,
		}) as Record<string, (path: string) => unknown>,
		changes: own(changes) as Record<string, (body: unknown) => unknown>,
	});
	const mounted = mountSetup(() => <h1>The setup page</h1>, {
		api,
		path: `/projects/${slug}`,
		root: () => <Runs />,
		hasShell: true,
	});
	dispose = mounted.dispose;
	await expect
		.element(page.getByRole("table", { name: "Runs, newest first" }))
		.toBeVisible();
	if (isShown) {
		await expect.element(opener()).toBeVisible();
	}
	return {
		...mounted,
		slug,
		/** The paths that the page has asked for, by this project's usual name. */
		asked: () => asked.map((path) => path.replaceAll(slug, "widgets")),
		sent: () =>
			sent.map(({ method, path, body }) => [
				`${method} ${path.replaceAll(slug, "widgets")}`,
				body,
			]),
		become: (facts: Facts, setupOpen = isOpen) => {
			now = facts;
			isOpen = setupOpen;
		},
	};
};
/** The steps, whose read fails while they are `down`. */
const failing = (facts: Facts) => {
	const steps = { isDown: false };
	return {
		steps,
		reads: {
			[STEPS]: () => {
				if (steps.isDown) {
					throw new ApiError(500, "server", "down");
				}
				return stepsOf(setupOf(facts));
			},
		},
	};
};
const unread = () => strip().getByRole("alert");
const openCase = async ({ facts, manage, isUnread }: StripCase) => {
	const { steps, reads } = failing(facts);
	const opened = await open(facts, {
		...(manage === false ? { project: viewed(true) } : {}),
		reads,
	});
	if (isUnread) {
		steps.isDown = true;
		await opened.client.refetchQueries({
			queryKey: ["console", "setup-steps"],
		});
		await expect.element(unread()).toHaveTextContent("Did not load");
	}
	if (facts.link === "needs push") {
		await expect
			.element(page.getByRole("link", { name: "Invite" }))
			.toBeVisible();
	}
	return opened;
};

const strip = () => page.getByRole("region", { name: "Setup", exact: true });
const opener = () => strip().getByRole("link").first();
const button = (name: string) =>
	page.getByRole("button", { name, exact: true });
const CLOSE = "Close the setup steps";
const isDrawn = (element: Element) => element.getBoundingClientRect().width > 0;
const cells = () =>
	[...document.querySelectorAll(".su-strip li")].filter(isDrawn);
const texts = (parent: Element | null) =>
	["b", "small", ".muted"].map(
		(part) => parent?.querySelector(part)?.textContent,
	);
const now = () => texts(document.querySelector(".su-strip-now"));
const timers = () =>
	vi.useFakeTimers({
		toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
	});

describe("each state", () => {
	// Kills a row about another step than the one that needs somebody, 2 actions
	// in it, and an action for a reader whom the API refuses.
	for (const [name, state] of Object.entries(STRIPS)) {
		test(name, async () => {
			await page.viewport(390, 900);
			const { slug } = await openCase(state);
			await expect.poll(now).toEqual(state.current);
			const actions = [
				...document.querySelectorAll(".su-strip-act .ui-button"),
			];
			const [label, href] = state.action ?? [];
			expect(
				actions.map((action) => [
					action.getAttribute("aria-label") ?? action.textContent,
					action.getAttribute("href") ?? undefined,
					action.getAttribute("data-variant"),
				]),
			).toEqual(
				label
					? [
							[
								label,
								href?.replace("projects/widgets", `projects/${slug}`),
								state.primary ? "primary" : "secondary",
							],
						]
					: [],
			);
			const isManager = state.manage !== false;
			expect(button(CLOSE).query() !== null).toBe(isManager);
			expect(strip().getByText("Read only").query() !== null).toBe(
				!isManager && !state.isUnread,
			);
			expect(opener().element().getAttribute("href")).toBe(
				`/console/projects/${slug}/setup`,
			);
		});
	}

	// Kills a wide row that hides a step, and a narrow one that shows them all.
	test("a wide screen has every step, and any other the marks of all", async () => {
		await open({ ...WAITS, link: "not linked" });
		expect(cells().map((cell) => texts(cell).slice(0, 2))).toEqual([
			["Approved", "4m ago"],
			["Repository linked", "Not linked"],
			["Baseline", "2m ago"],
			["Pull request", "Waiting 2m"],
			["Checked", "Not started"],
		]);
		// The steps share all the room that there is.
		const last = cells().at(-1)?.getBoundingClientRect().right ?? 0;
		const chevron = document.querySelector(".su-open") as Element;
		expect(chevron.getBoundingClientRect().left - last).toBeLessThan(16);
		const marks = () =>
			[...document.querySelectorAll(".su-strip-marks .su-mark")]
				.filter(isDrawn)
				.map((mark) => mark.getAttribute("data-state"));
		expect(marks()).toEqual([]);
		for (const width of [1279, 768, 390]) {
			await page.viewport(width, 900);
			expect(cells()).toEqual([]);
			expect(marks(), String(width)).toEqual([
				"done",
				"ask",
				"done",
				"now",
				"todo",
			]);
		}
	});
});

describe("the look", () => {
	const box = (element: Element) => element.getBoundingClientRect();
	const middle = (element: Element) => {
		const { left, right } = box(element);
		return [left, right];
	};

	// Kills a step, a mark, or an action that stands over another one, a page
	// that scrolls to the side, and words that are cut with nowhere to read them.
	const nothingIsLost = (name: string) => {
		expect(document.documentElement.scrollWidth, name).toBeLessThanOrEqual(
			innerWidth,
		);
		const row = document.querySelector(".su-strip") as Element;
		const parts = [
			...row.querySelectorAll(
				"b, small, .muted, .su-mark, .su-open, .ui-button, .ro-note",
			),
		].filter(isDrawn);
		for (const part of parts) {
			const own = box(part);
			expect(own.left, name).toBeGreaterThanOrEqual(box(row).left);
			expect(own.right, name).toBeLessThanOrEqual(box(row).right);
			expect(own.bottom, name).toBeLessThanOrEqual(box(row).bottom);
			for (const other of parts) {
				const its = box(other);
				const isApart =
					part === other ||
					own.right <= its.left + 0.5 ||
					its.right <= own.left + 0.5 ||
					own.bottom <= its.top + 0.5 ||
					its.bottom <= own.top + 0.5;
				expect(
					isApart,
					`${name}: ${part.textContent} | ${other.textContent}`,
				).toBe(true);
			}
		}
		for (const words of row.querySelectorAll("b, small")) {
			if (isDrawn(words) && words.scrollWidth > words.clientWidth) {
				expect(words.getAttribute("title"), name).toBe(words.textContent);
			}
		}
	};

	// Kills a state that moves another step under the reader's pointer, and one
	// that moves the runs.
	const nothingMoves = (name: string, seen: Map<number, unknown>) => {
		const steps = cells().length;
		const places = [
			box(document.querySelector("h1") as Element).top,
			...cells().flatMap(middle),
		];
		seen.set(steps, seen.get(steps) ?? places);
		// The room of a reader who cannot act has no Close, and other steps have other rooms.
		if (!/key|CI access|suspended|read only/.test(name)) {
			expect(places, name).toEqual(seen.get(steps));
		}
	};

	// Kills words of the step that the row is about which nobody can read.
	const wordsAreWhole = (name: string) => {
		const words = document.querySelector(".su-strip-now small") as Element;
		if (!words.textContent?.startsWith("Held by")) {
			expect(words.scrollWidth, name).toBeLessThanOrEqual(words.clientWidth);
		}
	};

	// Kills a target that a finger misses.
	const fingersHit = (name: string) => {
		for (const target of document.querySelectorAll(
			".su-strip a, .su-strip button",
		)) {
			expect(
				box(target).height,
				`${name}: ${target.textContent}`,
			).toBeGreaterThanOrEqual(44);
		}
	};

	// Where the first state has its steps, at the widths that compare them.
	const places = new Map<number, Map<number, unknown>>([
		[390, new Map()],
		[1440, new Map()],
	]);
	/** Check the row of `state` at `width`, in both themes. */
	const look = (state: string, width: number) => {
		const marks = document.querySelectorAll(".su-strip-marks .su-mark").length;
		for (const theme of ["light", "dark"] as const) {
			setTheme(theme);
			const name = `${state} at ${width}, ${theme}`;
			// The narrowest screen that has room for every step shows them.
			expect(cells().length, name).toBe(width >= 1280 ? marks : 0);
			if (width !== 1279) {
				nothingIsLost(name);
			}
			if (width < 1280) {
				wordsAreWhole(name);
			}
			const seen = places.get(width);
			if (seen) {
				nothingMoves(name, seen);
			}
			if (width === 390) {
				fingersHit(name);
			}
		}
	};

	// The widths that axe does not scan.
	for (const width of [768, 1279, 1280]) {
		test(`no state covers or cuts a part of the row at ${width}`, async () => {
			await page.viewport(width, 900);
			for (const [name, state] of Object.entries(STRIPS)) {
				await openCase(state);
				await document.fonts.ready;
				look(name, width);
				dispose?.();
			}
		});
	}

	describe("with axe", () => {
		// A pulse never ends, and the scan waits for a page where nothing moves.
		const still = document.createElement("style");
		still.textContent = ".rn-pulse { animation: none; }";
		beforeAll(() => document.head.append(still));
		afterAll(() => still.remove());

		// The layout is checked on the scan's own page, and after it, since a new
		// theme starts transitions of the colors.
		for (const [name, state] of Object.entries(STRIPS)) {
			test(`${name} fits, and passes axe, in both themes`, async () => {
				await axeInBothThemes(
					async (width) => {
						const opened = await openCase(state);
						await document.fonts.ready;
						return () => {
							try {
								look(name, width);
							} finally {
								opened.dispose();
							}
						};
					},
					[1440, 390, 360],
				);
			});
		}
	});
});

describe("the list below", () => {
	// Kills a list that moves once the steps arrive, or when the code does.
	test("it stays where it is while the row loads", async () => {
		let answer: (steps: unknown) => void = () => {};
		await open(undefined, {
			isShown: false,
			reads: {
				[STEPS]: () =>
					new Promise((resolve) => {
						answer = resolve;
					}),
			},
		});
		const top = () =>
			document.querySelector("table")?.getBoundingClientRect().top;
		await expect
			.poll(() => document.querySelector(".su-strip .ui-skeleton"))
			.not.toBeNull();
		for (const width of [390, 1440]) {
			await page.viewport(width, 900);
			const height = width === 390 ? 112 : 68;
			const room = document.querySelector(".reports-setup") as Element;
			await expect.poll(() => room.getBoundingClientRect().height).toBe(height);
			// Before the row's code is there, the page itself keeps the room.
			expect(getComputedStyle(room).minHeight).toBe(`${height}px`);
		}
		const before = top();
		answer(stepsOf(setupOf(WAITS)));
		await expect.element(opener()).toBeVisible();
		expect(top()).toBe(before);
	});

	// Kills a request or a row for a project that nobody sets up.
	test("an old project asks for no more than it did", async () => {
		const { asked } = await open(undefined, {
			project: { ...WIDGETS, setup_open: false },
			isShown: false,
		});
		await expect.element(page.getByText("2 runs")).toBeVisible();
		expect(
			asked()
				.map((path) => path.split("?")[0])
				.sort(),
		).toEqual([PROJECT, RUNS]);
		expect(strip().query()).toBeNull();
		expect(document.querySelector(".reports-setup")).toBeNull();
	});
});

describe("a run that the steps have first", () => {
	const lists = (asked: () => string[]) =>
		asked().filter((path) => path.startsWith(`${RUNS}?`)).length;
	const count = () => page.getByRole("heading", { level: 1 });

	// Kills a row that says a pull request is checked, above a list that has no
	// run of it until a reload, and a list that is read with every poll.
	test("the list reads its newest runs once for each", async () => {
		timers();
		let total = 2;
		const { asked, become } = await open(WAITS, {
			reads: {
				[RUNS]: () => ({
					runs: Array.from({ length: total }, (_, index) => runFixture(index)),
					total,
				}),
			},
		});
		await expect.element(count()).toHaveTextContent("2 runs");
		expect(lists(asked)).toBe(1);

		total = 3;
		become({ base: "done", pull: "running" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.element(count()).toHaveTextContent("3 runs");
		await vi.advanceTimersByTimeAsync(2 * POLL);
		become({ base: "done", check: "alert" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect
			.element(page.getByRole("link", { name: "Open pull request" }))
			.toBeVisible();
		expect(lists(asked)).toBe(2);
	});

	// Kills a list that is read before the results of a report are, and then
	// shows none of them.
	test("a report that comes with its results is listed once they are read", async () => {
		timers();
		const { asked, become } = await open(WAITS);
		become({ base: "done", pull: "arriving" });
		await vi.advanceTimersByTimeAsync(2 * POLL);
		expect(lists(asked)).toBe(1);
		become({ base: "done", check: "not compared" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(() => lists(asked)).toBe(2);
	});
});

// Kills a list that reads all that its reader has scrolled through for each run
// that starts.
test("a run that starts reads the newest batch again, and no other one", async () => {
	timers();
	const total = 200;
	const { asked, become } = await open(WAITS, {
		reads: {
			[RUNS]: (path) => {
				const params = new URL(path, location.origin).searchParams;
				const size = Number(params.get("per_page"));
				const first = (Number(params.get("page")) - 1) * size;
				return {
					runs: Array.from({ length: size }, (_, index) =>
						runFixture(first + index),
					),
					total,
				};
			},
		},
	});
	const reads = (batch: number) =>
		asked().filter((path) => path.includes(`&page=${batch}`)).length;
	await expect.poll(() => reads(1)).toBe(1);
	window.scrollTo({ top: document.body.scrollHeight, behavior: "instant" });
	await expect.poll(() => reads(2)).toBe(1);
	window.scrollTo({ top: 0, behavior: "instant" });
	become({ base: "done", pull: "running" });
	await vi.advanceTimersByTimeAsync(POLL);
	await expect.poll(() => reads(1)).toBe(2);
	await vi.advanceTimersByTimeAsync(100);
	expect(reads(2)).toBe(1);
});

// Kills a row that keeps the last project's steps, or the styles that each new
// row adds to the document again.
test("the row of the next project has its own steps", async () => {
	await page.viewport(390, 900);
	const other = "gadgets-of-the-next-project";
	const path = (path: string) => path.replace("widgets", other);
	const { client, history } = await open(
		{ ...WAITS, link: "not linked" },
		{
			reads: {
				[path(PROJECT)]: () => WIDGETS,
				[path(RUNS)]: () => ({ runs: [runFixture(0)], total: 1 }),
				[path(STEPS)]: () => stepsOf(setupOf({ base: "running" })),
			},
		},
	);
	expect(now()).toEqual(["Repository linked", "Not linked", "2 of 5"]);
	const sheets = document.adoptedStyleSheets.length;
	// The reader has been there before, so Runs knows the project at once and keeps the row's place.
	client.setQueryData(["console", "project", other], WIDGETS);
	history.set({ value: `/console/projects/${other}` });
	await expect.poll(now).toEqual(["Baseline", "Running 1m", "3 of 5"]);
	expect(opener().element().getAttribute("href")).toBe(
		`/console/projects/${other}/setup`,
	);
	expect(document.adoptedStyleSheets).toHaveLength(sheets);
});

describe("the poll", () => {
	const polls = (asked: () => string[]) =>
		asked().filter((path) => path === STEPS).length;

	// Kills a row that asks for good, in a hidden tab or after Checked, and one
	// that takes itself away while the reader looks at its end.
	test("it stops in a hidden tab and at Checked, and the row stays", async () => {
		timers();
		const { asked, become, client, slug, history } = await open(WAITS);
		focusManager.setFocused(false);
		await vi.advanceTimersByTimeAsync(3 * POLL);
		expect(polls(asked)).toBe(1);
		focusManager.setFocused(true);
		become({ base: "done", check: "done" }, false);
		await vi.advanceTimersByTimeAsync(POLL);
		await expect
			.element(page.getByRole("link", { name: "Open pull request" }))
			.toBeVisible();
		const after = polls(asked);
		await vi.advanceTimersByTimeAsync(3 * POLL);
		expect(polls(asked)).toBe(after);

		// The project says now that no setup is open.
		await client.refetchQueries({ queryKey: ["console", "project", slug] });
		await expect.element(opener()).toBeVisible();
		history.set({ value: `/console/projects/${slug}/setup` });
		await expect.element(page.getByText("The setup page")).toBeVisible();
		history.set({ value: `/console/projects/${slug}` });
		await expect.element(opener()).toBeVisible();
	});

	// Kills a row that asks every 5 seconds for as long as Runs is open, which
	// all sessions of its reader pay for.
	test("a row that stays open asks less once nothing changes", async () => {
		timers();
		const { asked } = await open(WAITS);
		const MINUTE = 60_000;
		const LULL = 10 * MINUTE;
		const others = () => asked().length - polls(asked);
		await pass(LULL);
		const quick = polls(asked);
		expect(quick).toBeGreaterThan(LULL / POLL - 2);
		const known = others();
		expect(known).toBeLessThan(10);
		await pass(LULL);
		const slow = polls(asked) - quick;
		expect(Math.abs(slow - LULL / SLOW_POLL)).toBeLessThan(2);
		// The rest of the page asks for nothing by itself.
		expect(others()).toBe(known);
		// Kills a row that stays slow for a reader who is back.
		await userEvent.click(page.getByRole("heading", { name: "Runs" }));
		await pass(MINUTE);
		expect(polls(asked) - quick - slow).toBeGreaterThan(MINUTE / POLL - 2);
	});

	// Kills a row that stays for the readers who did not close it.
	test("a close by somebody else takes the row away, and a reopen brings it back", async () => {
		timers();
		const { become, client, slug } = await open(WAITS);
		become({ ...WAITS, closed: { at: minutes(0), user: "Lee Moss" } }, false);
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(() => strip().query()).toBeNull();
		expect(document.querySelector(".reports-setup")).toBeNull();
		become(WAITS, true);
		// The console's own client asks for nothing again that it has just read.
		client.setDefaultOptions({
			queries: { retry: false, staleTime: Number.POSITIVE_INFINITY },
		});
		await client.refetchQueries({ queryKey: ["console", "project", slug] });
		await expect.element(opener()).toBeVisible();
	});
});

describe("a press", () => {
	test("Close closes the steps for everybody", async () => {
		const opened = await open(WAITS, {
			changes: {
				[`PATCH ${SETUP}`]: () =>
					opened.become(
						{ ...WAITS, closed: { at: minutes(0), user: "Ada Park" } },
						false,
					),
			},
		});
		await userEvent.click(button(CLOSE));
		await expect.poll(() => strip().query()).toBeNull();
		expect(opened.sent()).toEqual([[`PATCH ${SETUP}`, { closed: true }]]);
		// Kills a keyboard that starts at the top of the page after the row is gone.
		await expect.element(page.getByRole("heading", { level: 1 })).toHaveFocus();
	});

	test("a refusal says why, and the row stays", async () => {
		let answer = (): unknown => {
			throw new ApiError(
				409,
				"client",
				JSON.stringify({ message: "The API's reason" }),
			);
		};
		const { asked } = await open(NOT_LINKED, {
			reads: { [URLS]: () => answer() },
		});
		await userEvent.click(button(INSTALL));
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("Bencher did not start the link: The API's reason");
		await expect.element(button(INSTALL)).toBeEnabled();

		// Kills a second press of the same button, or of the other one, and the
		// reason of the last press beside the next one.
		answer = () => new Promise(() => {});
		await userEvent.click(button(INSTALL));
		await expect.element(button(INSTALL)).toBeDisabled();
		await expect.element(button(CLOSE)).toBeDisabled();
		expect(page.getByRole("alert").query()).toBeNull();
		expect(asked().filter((path) => path.startsWith(URLS))).toHaveLength(2);
	});

	// Kills a keyboard that starts at the top of the page after each press.
	test("the focus stays in the row, on what took the button's place", async () => {
		const enter = async (name: string) => {
			(button(name).element() as HTMLElement).focus();
			await userEvent.keyboard("{Enter}");
		};
		// The browser takes the focus from a button that is off a frame later.
		const wait = () => new Promise((resolve) => setTimeout(resolve, 100));
		let fail = () => {};
		const refuse = () =>
			new Promise((_, reject) => {
				fail = () => reject(new Error("down"));
			});
		vi.spyOn(away, "to").mockImplementation(() => {});
		await open(NOT_LINKED, {
			reads: { [URLS]: refuse },
			changes: { [`PATCH ${SETUP}`]: refuse },
		});
		for (const name of [INSTALL, CLOSE]) {
			await enter(name);
			await expect.poll(() => document.activeElement).toBe(document.body);
			fail();
			await expect.element(page.getByRole("alert")).toBeVisible();
			await expect.element(button(name)).toHaveFocus();
		}
		dispose?.();

		for (const [facts, next] of [
			[WAITS, opener],
			[{ ...WAITS, link: "installed" }, () => button("Link repository")],
		] as const) {
			const opened = await open(NOT_LINKED, {
				reads: {
					[URLS]: async () => {
						await wait();
						opened.become(facts);
						return TRIPS;
					},
				},
			});
			await enter(INSTALL);
			await expect.element(next()).toHaveFocus();
			dispose?.();
		}

		// Kills a pointer's press that starts to show a focus, in a browser that gives a pressed button none.
		const tapped = await open(NOT_LINKED, {
			reads: {
				[URLS]: () => {
					tapped.become(WAITS);
					return TRIPS;
				},
			},
		});
		(button(INSTALL).element() as HTMLElement).click();
		await expect.poll(() => button(INSTALL).query()).toBeNull();
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(document.activeElement).toBe(document.body);
		dispose?.();

		// Kills a press that takes the focus from where the reader went meanwhile.
		let answer: (done: unknown) => void = () => {};
		await open(NOT_LINKED, {
			reads: {
				[URLS]: () =>
					new Promise((resolve) => {
						answer = resolve;
					}),
			},
		});
		await enter(INSTALL);
		const field = page.getByRole("link", { name: /^9c1f2e4/ }).first();
		(field.element() as HTMLElement).focus();
		answer(TRIPS);
		await expect.element(button(INSTALL)).toBeEnabled();
		await new Promise((resolve) => setTimeout(resolve, 50));
		await expect.element(field).toHaveFocus();
	});

	// Kills a press in Runs that gives CI access to a repository which the row does not name.
	test("Grant CI access opens the setup page, and gives nothing by itself", async () => {
		const opened = await open({ ...WAITS, access: "unused" });
		await userEvent.click(page.getByRole("link", { name: "Grant CI access" }));
		await expect.element(page.getByText("The setup page")).toBeVisible();
		expect(opened.sent()).toEqual([]);
	});

	// Kills a page that takes the reader to GitHub from where they went meanwhile.
	test("a trip to GitHub ends once the reader left the runs", async () => {
		const to = vi.spyOn(away, "to").mockImplementation(() => {});
		let answer: (urls: unknown) => void = () => {};
		const { history, slug } = await open(NOT_LINKED, {
			reads: {
				[URLS]: () =>
					new Promise((resolve) => {
						answer = resolve;
					}),
			},
		});
		await userEvent.click(button(INSTALL));
		history.set({ value: `/console/projects/${slug}/setup` });
		await expect.element(page.getByText("The setup page")).toBeVisible();
		answer(TRIPS);
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(to).not.toHaveBeenCalled();
	});

	test("each trip to GitHub leaves for its own page", async () => {
		const to = vi.spyOn(away, "to").mockImplementation(() => {});
		for (const [link, label, url] of [
			["not linked", INSTALL, "install"],
			["installed", "Link repository", "authorize"],
		] as const) {
			await open({ ...WAITS, link }, { reads: { [URLS]: () => TRIPS } });
			await userEvent.click(button(label));
			await expect
				.poll(() => to.mock.lastCall)
				.toEqual([`https://github.com/${url}?state=s`]);
			dispose?.();
		}
	});
});

// Kills a row with no way on after a read that failed, and Runs that goes with it.
test("steps that do not load say so, with Retry", async () => {
	let isDown = true;
	const facts: Facts = { ...WAITS, link: "not linked" };
	await open(facts, {
		isShown: false,
		reads: {
			[STEPS]: () => {
				if (isDown) {
					throw new Error("down");
				}
				return stepsOf(setupOf(facts));
			},
		},
	});
	await expect
		.element(strip().getByRole("alert"))
		.toHaveTextContent("The setup did not load");
	// Kills a keyboard that a Retry sends to the top of the page.
	(button("Retry").element() as HTMLElement).focus();
	await userEvent.keyboard("{Enter}");
	await expect.element(button("Retry")).toHaveFocus();
	isDown = false;
	await userEvent.keyboard("{Enter}");
	await expect.element(button("Install on GitHub")).toHaveFocus();
	expect(page.getByRole("alert").query()).toBeNull();
});

// Kills a row whose last answer looks like the newest one, with ages that go on,
// and one whose failure moves the runs or has no way on.
test("a later read that fails says so in the row, with Retry, and nothing moves", async () => {
	vi.useFakeTimers({
		toFake: [
			"setTimeout",
			"clearTimeout",
			"setInterval",
			"clearInterval",
			"Date",
		],
	});
	const { steps, reads } = failing({ base: "done", pull: "running" });
	await open({}, { reads });
	const top = () =>
		document.querySelector("table")?.getBoundingClientRect().top;
	const words = () => cells().map((cell) => texts(cell)[1]);
	const before = top();
	expect(words()[3]).toBe("Running 48s");
	await vi.advanceTimersByTimeAsync(2_000);
	expect(words()[3]).toBe("Running 50s");

	steps.isDown = true;
	await vi.advanceTimersByTimeAsync(POLL);
	await expect.element(unread()).toHaveTextContent("Did not load");
	expect(words()[3]).toBe("Running 48s");
	await vi.advanceTimersByTimeAsync(3 * POLL);
	expect(words()[3]).toBe("Running 48s");
	expect(top()).toBe(before);
	await expect.element(opener()).toBeVisible();
	await expect.element(button(CLOSE)).toBeEnabled();

	steps.isDown = false;
	(button("Retry").element() as HTMLElement).focus();
	await userEvent.keyboard("{Enter}");
	await expect.poll(() => unread().query()).toBeNull();
	expect(top()).toBe(before);
	await vi.advanceTimersByTimeAsync(0);
	await expect.element(opener()).toHaveFocus();
});

// Kills a row that a browser with no network leaves as it is: it never asks, so
// nothing fails.
test("with no network the row says so, until it is back", async () => {
	timers();
	await open(WAITS);
	onlineManager.setOnline(false);
	await vi.advanceTimersByTimeAsync(POLL);
	await expect.element(unread()).toHaveTextContent("Did not load");
	onlineManager.setOnline(true);
	await expect.poll(() => unread().query()).toBeNull();
});

describe("somebody who can push", () => {
	const INVITES = `${ALLOWED}/create_role`;

	// Kills a request of every reader for what only 1 state needs.
	test("only a setup that needs one asks whether the reader may invite", async () => {
		const { asked } = await open({ ...WAITS, link: "not linked" });
		expect(asked()).not.toContain(INVITES);
	});

	// Kills an Invite that goes away once the page knows better.
	test("until the page knows that the reader may, there is no Invite", async () => {
		const { asked } = await open(
			{ ...WAITS, link: "needs push" },
			{ reads: { [INVITES]: () => new Promise(() => {}) } },
		);
		await expect.poll(asked).toContain(INVITES);
		await expect.element(button("Link repository")).toBeVisible();
		expect(page.getByRole("link", { name: "Invite" }).query()).toBeNull();
	});

	// Kills a way to a page that refuses the reader.
	test("a reader who may not invite links the repository instead", async () => {
		const { asked } = await open(
			{ ...WAITS, link: "needs push" },
			{ reads: { [INVITES]: () => ({ allowed: false }) } },
		);
		await expect.poll(asked).toContain(INVITES);
		await expect.element(button("Link repository")).toBeVisible();
		expect(page.getByRole("link", { name: "Invite" }).query()).toBeNull();
	});
});

// Kills an age that counts from the browser's own clock, and one that goes back
// with it.
test("an age counts from the server's clock", async () => {
	vi.useFakeTimers({
		toFake: [
			"setTimeout",
			"clearTimeout",
			"setInterval",
			"clearInterval",
			"Date",
		],
	});
	await page.viewport(390, 900);
	await open(WAITS);
	expect(now()[1]).toBe("Waiting 2m");
	vi.setSystemTime(Date.now() - 60 * 60_000);
	await vi.advanceTimersByTimeAsync(1_000);
	expect(now()[1]).toBe("Waiting 2m");
});
