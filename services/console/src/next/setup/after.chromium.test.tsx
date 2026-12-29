import { focusManager, onlineManager } from "@tanstack/solid-query";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { ApiError, createApi } from "../api";
import { type CacheStore, persistCache } from "../cache";
import Runs from "../pages/Runs";
import Setup from "../pages/Setup";
import { runFixture } from "../runs/testing";
import { answerFor, keepAnswer } from "./answer";
import {
	BASE_REPORT,
	type Facts,
	GITLAB,
	KEY,
	NOW,
	PROJECT,
	SETUP,
	STEPS,
	WIDGETS,
	apiOf,
	metalOf,
	minutes,
	setupOf,
	stepsOf,
} from "./fixtures";
import { ALLOWED, SECRET, openCase } from "./open";
import { detachPrompt, dropKeyPrompt, resumePrompt, serverOf } from "./prompt";
import { POLL, SLOW_POLL, type SetupSteps } from "./query";
import { STATES } from "./states";
import type { Answer } from "./steps";
import { mountSetup, pass } from "./testing";
import { LEFT_KEY, away } from "./left";

let dispose: (() => void) | undefined;
beforeEach(async () => {
	await page.viewport(1280, 900);
});
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
	keepAnswer("widgets", undefined);
	sessionStorage.clear();
	focusManager.setFocused(undefined);
	onlineManager.setOnline(true);
	vi.useRealTimers();
	vi.restoreAllMocks();
});

const timers = () =>
	vi.useFakeTimers({
		toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
	});
/** The page over an answer that a test changes. */
const open = async (
	facts: Facts,
	{
		answer,
		noRunner = false,
		...options
	}: { answer?: Answer; noRunner?: boolean } & Parameters<
		typeof openCase
	>[1] = {},
) => {
	let now: SetupSteps = setupOf(facts);
	const opened = await openCase(
		{ facts, noRunner, primary: undefined, ...(answer ? { answer } : {}) },
		{
			...options,
			reads: { [STEPS]: () => stepsOf(now), ...options.reads },
		},
	);
	dispose = opened.dispose;
	return {
		...opened,
		become: (facts: Facts) => {
			now = setupOf(facts);
		},
		/** How often the page has asked for the steps. */
		asks: () => opened.asked.filter((path) => path === STEPS).length,
	};
};

const button = (name: string) =>
	page.getByRole("button", { name, exact: true });
const link = (name: string) => page.getByRole("link", { name, exact: true });
const alert = () => page.getByRole("alert");
const heading = () => page.getByRole("heading", { level: 1 });
const step = (name: string) =>
	[...document.querySelectorAll<HTMLElement>("ol > li")].find(
		(step) => step.querySelector(".su-name")?.textContent === name,
	);
const said = (name: string) =>
	step(name)?.querySelector(".su-state")?.textContent;
const blocks = () =>
	[...document.querySelectorAll(".su-block pre")].map(
		(block) => block.textContent,
	);
const CI = "/v0/projects/widgets/ci";
const LINK: Facts = { base: "done", pull: "waiting", link: "not linked" };
const refusal = (status: number, code: string, message = "The API's reason") =>
	new ApiError(
		status,
		status === 404 ? "not_found" : "client",
		JSON.stringify({ message, error_code: code }),
	);
const refuse = (error: ApiError) => () => {
	throw error;
};

/** The names of the page's primary actions. */
const primary = () =>
	[...document.querySelectorAll('main [data-variant="primary"]')].map(
		(action) => action.getAttribute("aria-label") ?? action.textContent,
	);

// Kills a page with 2 primary actions, or with none where the person must act.
test("each state has its one primary action", async () => {
	for (const [name, state] of Object.entries(STATES)) {
		const { dispose } = await openCase(state);
		expect(primary(), name).toEqual(state.primary ? [state.primary] : []);
		dispose();
	}
});

describe("the poll", () => {
	// Kills a page that asks for good, in a hidden tab, after the end, or after a
	// close; and one that never asks again after Reopen.
	test("it stops in a hidden tab, and goes on in view", async () => {
		timers();
		const { asks } = await open({});
		expect(asks()).toBe(1);
		await vi.advanceTimersByTimeAsync(4_900);
		expect(asks()).toBe(1);
		await vi.advanceTimersByTimeAsync(100);
		await expect.poll(asks).toBe(2);
		focusManager.setFocused(false);
		await vi.advanceTimersByTimeAsync(3 * POLL);
		expect(asks()).toBe(2);
		focusManager.setFocused(true);
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(asks).toBeGreaterThan(2);
	});

	const MINUTE = 60_000;
	const LULL = 10 * MINUTE;
	/** The page over a server whose clock goes on with the test's. */
	const openAt = async (facts: Facts) => {
		vi.useFakeTimers({
			toFake: [
				"setTimeout",
				"clearTimeout",
				"setInterval",
				"clearInterval",
				"Date",
			],
			now: Date.parse(NOW),
		});
		let now = facts;
		const opened = await open(facts, {
			reads: {
				[STEPS]: () =>
					stepsOf({ ...setupOf(now), now: new Date().toISOString() }),
			},
		});
		/** How often the page asks within so long, give or take 1, since what a test waits for moves the clock too. */
		const asksIn = async (ms: number) => {
			const before = opened.asks();
			await pass(ms);
			return opened.asks() - before;
		};
		const asksEvery = async (poll: number, ms: number) => {
			const difference = (await asksIn(ms)) - ms / poll;
			expect(Math.abs(difference), `${difference} asks`).toBeLessThanOrEqual(1);
		};
		return {
			...opened,
			asksIn,
			asksEvery,
			become: (facts: Facts) => {
				now = facts;
			},
		};
	};

	// Kills a page that a person leaves open for a day, and whose polls then stop
	// every other page of theirs: all their sessions share 16384 requests a day.
	test("a page that stays open for a day asks less once nothing changes", async () => {
		const { asked, asksEvery } = await openAt({});
		await asksEvery(POLL, LULL);
		const day = 24 * 60 * MINUTE;
		await asksEvery(SLOW_POLL, day - LULL);
		expect(asked.length).toBeGreaterThan(2_900);
		expect(asked.length).toBeLessThan(3_000);
	}, 120_000);

	// Kills a page that stays slow while the setup moves again, or while somebody
	// is there; and one that never slows down again.
	test("a change, a press, and a return to the tab bring the quick polls back", async () => {
		const { asksIn, asksEvery, become } = await openAt(LINK);
		const isSlow = async () => {
			await pass(LULL + SLOW_POLL);
			await asksEvery(SLOW_POLL, 5 * MINUTE);
		};
		const isQuick = () => asksEvery(POLL, 5 * MINUTE);
		for (const [name, stir] of [
			[
				"a change",
				async () => {
					become({ ...LINK, device: "ada-air" });
					await pass(SLOW_POLL);
				},
			],
			["a press", () => userEvent.click(page.getByText("Approved"))],
			[
				"a return",
				async () => {
					focusManager.setFocused(false);
					expect(await asksIn(5 * MINUTE)).toBe(0);
					focusManager.setFocused(true);
				},
			],
		] as const) {
			await isSlow();
			await stir();
			await isQuick().catch((error) => {
				throw new Error(name, { cause: error });
			});
		}
		await isSlow();
	}, 60_000);

	// Kills a click that starts the polls of a page that the reader has left.
	test("a page that is left hears no click", async () => {
		await openAt({});
		dispose?.();
		dispose = undefined;
		const timers = vi.getTimerCount();
		document.body.click();
		expect(vi.getTimerCount()).toBe(timers);
	});

	test("it stops at Checked", async () => {
		timers();
		const { asks, become } = await open({ base: "done", pull: "running" });
		become({ base: "done", check: "done" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.element(link("Open pull request")).toBeVisible();
		await vi.advanceTimersByTimeAsync(5 * POLL);
		expect(asks()).toBe(2);
	});

	test("it stops once the steps are closed, and goes on after Reopen", async () => {
		timers();
		const closed: Facts = {
			...LINK,
			closed: { at: minutes(120), user: "Lee Moss" },
		};
		const { asks, become, sent } = await open(closed, {
			changes: { [`PATCH ${SETUP}`]: () => become(LINK) },
		});
		await expect.element(page.getByText("Lee Moss")).toBeVisible();
		await expect.element(page.getByText("2h ago")).toBeVisible();
		// Kills an action beside Reopen, which would change a setup that is closed.
		expect(
			[...document.querySelectorAll("main button")].map(
				(button) => button.textContent,
			),
		).toEqual(["Reopen"]);
		await vi.advanceTimersByTimeAsync(5 * POLL);
		expect(asks()).toBe(1);

		await userEvent.click(button("Reopen"));
		await expect.element(button("Install on GitHub")).toBeVisible();
		expect(sent).toEqual([
			{ method: "PATCH", path: SETUP, body: { closed: false } },
		]);
		const before = asks();
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(asks).toBeGreaterThan(before);
	});

	// Kills a page that a failed poll takes away, and one that goes on counting
	// from an old answer with nothing said, as if nothing had come since.
	test("a poll that fails says so, and leaves the last answer as it was", async () => {
		vi.useFakeTimers({
			toFake: [
				"setTimeout",
				"clearTimeout",
				"setInterval",
				"clearInterval",
				"Date",
			],
			now: Date.parse(NOW),
		});
		let isDown = false;
		await open(LINK, {
			reads: {
				[STEPS]: () => {
					if (isDown) {
						throw refusal(500, "x");
					}
					return stepsOf(setupOf(LINK));
				},
			},
		});
		expect(alert().query()).toBeNull();
		isDown = true;
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.element(alert()).toHaveTextContent("The setup did not load");
		await vi.advanceTimersByTimeAsync(10 * 60_000);
		await expect.element(button("Install on GitHub")).toBeVisible();
		expect(said("Approved")).toBe("4m ago");
		expect(said("Pull request")).toBe("Waiting 2m");
		await expect.element(page.getByText("Last request just now")).toBeVisible();

		isDown = false;
		await userEvent.click(button("Retry"));
		await expect.poll(() => alert().query()).toBeNull();
		await vi.advanceTimersByTimeAsync(4_000);
		await expect.element(button("Install on GitHub")).toBeVisible();
	});

	// Kills a page that a browser with no network leaves counting: it never asks,
	// so nothing fails.
	test("with no network the page says so, until it is back", async () => {
		timers();
		await open(LINK);
		onlineManager.setOnline(false);
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.element(alert()).toHaveTextContent("The setup did not load");
		onlineManager.setOnline(true);
		await expect.poll(() => alert().query()).toBeNull();
	});
});

// Kills an age that counts from the browser's clock, or that stands still
// between 2 answers.
test("an age counts from the server's clock, whatever the browser's says", async () => {
	for (const off of [-60, 60]) {
		vi.useFakeTimers({
			toFake: [
				"setTimeout",
				"clearTimeout",
				"setInterval",
				"clearInterval",
				"Date",
			],
			now: Date.parse(NOW) + off * 60_000,
		});
		await open({ base: "done", check: "done", device: "ada-mac" });
		expect(said("Approved")).toBe("4m ago");
		await vi.advanceTimersByTimeAsync(61_000);
		await expect.poll(() => said("Approved")).toBe("5m ago");
		dispose?.();
		vi.useRealTimers();
	}
});

// Kills a row drawn anew by each answer, which takes the focus of a keyboard.
test("an answer leaves the focus where it is", async () => {
	timers();
	const { asks } = await open(LINK);
	const install = button("Install on GitHub").element() as HTMLElement;
	install.focus();
	await vi.advanceTimersByTimeAsync(POLL + 1_000);
	await expect.poll(asks).toBe(2);
	expect(document.activeElement).toBe(install);
});

describe("the key", () => {
	const MAKE = `POST ${SETUP}/key`;
	const CREATED = { uuid: KEY, name: "BENCHER_API_KEY", key: SECRET };
	const secret = () => page.getByText(SECRET, { exact: true });

	/** The page of a setup on GitLab, whose key a press makes. */
	const make = async (made: Facts = { ...GITLAB, key: "created" }) => {
		const opened = await open(GITLAB, {
			changes: {
				[MAKE]: () => {
					opened.become(made);
					return CREATED;
				},
			},
		});
		await userEvent.click(button("Create key"));
		return opened;
	};

	// Kills a key that is never shown, or whose command is another provider's.
	test("Create key shows it once, beside the command that stores it", async () => {
		const { sent } = await make();
		await expect.element(secret()).toBeVisible();
		await expect.element(page.getByText("Shown once")).toBeVisible();
		expect(blocks()[0]).toBe(
			`printf 'Key: ' && read -rs KEY && printf %s "$KEY" | glab variable set BENCHER_API_KEY --masked`,
		);
		await expect.poll(() => said("Key")).toBe("Waiting 3m");
		expect(sent).toEqual([
			{ method: "POST", path: `${SETUP}/key`, body: undefined },
		]);
		const write = vi
			.spyOn(navigator.clipboard, "writeText")
			.mockResolvedValue();
		await userEvent.click(button("Copy the key"));
		expect(write).toHaveBeenCalledExactlyOnceWith(SECRET);
	});

	// Kills a key on a command line, which a shell keeps, or a command that is not
	// the provider's.
	test("each provider has its own command, which asks for the key", async () => {
		for (const [provider, block] of [
			["github", "gh secret set BENCHER_API_KEY"],
			["other", "BENCHER_API_KEY"],
		] as const) {
			await make({ ...GITLAB, provider, key: "created" });
			await expect.element(secret()).toBeVisible();
			expect(blocks()[0]).toBe(block);
			dispose?.();
		}
	});

	// Kills a command that GitHub refuses a person who cannot push, a key whose
	// secret nobody names, and Invite twice or in 1 of the 2 tabs.
	test("without push access somebody else stores it, whom the reader invites", async () => {
		const FORK: Facts = {
			key: "created",
			push: false,
			pull: "fork",
			check: "fork",
		};
		/** What stands above the tabs. */
		const lines = () =>
			[...document.querySelectorAll(".su-now > .su-line")].map((line) =>
				[...line.children].map((part) => part.textContent).filter(Boolean),
			);
		const invites = () =>
			page.getByRole("link", { name: "Invite" }).elements().length;
		for (const [facts, allowed, invite] of [
			[{ ...FORK, link: undefined }, true, ["Invite"]],
			// The row of the link has it.
			[{ ...FORK, link: "needs push" }, true, []],
			[{ ...FORK, link: undefined }, false, []],
		] as const) {
			await open(facts, {
				reads: {
					[`${ALLOWED}/create_role`]: () => ({ allowed }),
					[STEPS]: () => stepsOf(setupOf(facts)),
				},
				changes: { [MAKE]: () => CREATED },
			});
			await userEvent.click(button("New key"));
			await expect.element(secret()).toBeVisible();
			for (const name of ["With your agent", "By hand"]) {
				await userEvent.click(page.getByRole("tab", { name }));
				expect(lines(), name).toEqual([
					["Secret", "BENCHER_API_KEY", "Needs push access", ...invite],
				]);
				expect(document.body.textContent).not.toContain("gh secret");
				await expect.element(secret()).toBeVisible();
				expect(invites(), name).toBe(allowed ? 1 : 0);
			}
			await expect.element(page.getByText("1 · Key")).toBeVisible();
			dispose?.();
		}
	});

	// Kills a page whose buttons stay off, with no word, for an answer that
	// something between the browser and the API has emptied.
	test("an answer without the key says that none came", async () => {
		for (const body of [undefined, null, {}]) {
			const { asks } = await open(GITLAB, {
				changes: { [MAKE]: () => body },
			});
			const before = asks();
			await userEvent.click(button("Create key"));
			await expect
				.element(alert())
				.toHaveTextContent(/^Bencher did not answer$/);
			await expect.element(button("Create key")).toBeEnabled();
			expect(asks()).toBe(before + 1);
			dispose?.();
		}
	});

	// Kills a list of keys in Settings without the new one.
	test("the lists of keys are read again", async () => {
		const { client, become } = await open(GITLAB, {
			changes: {
				[MAKE]: () => {
					become({ ...GITLAB, key: "created" });
					return CREATED;
				},
			},
		});
		const active = ["console", "keys", "widgets", "active"];
		client.setQueryData(active, {});
		await userEvent.click(button("Create key"));
		await expect.element(secret()).toBeVisible();
		expect(client.getQueryState(active)?.isInvalidated).toBe(true);
	});

	// Kills a read from before the key that lands after it, and takes it away.
	test("a read in flight when the key arrives changes nothing", async () => {
		timers();
		let isMade = false;
		let isSlow = false;
		let land = (_: unknown) => {};
		const { asks } = await open(GITLAB, {
			reads: {
				[STEPS]: () =>
					isSlow && !isMade
						? new Promise((resolve) => {
								land = resolve;
							})
						: stepsOf(
								setupOf({ ...GITLAB, key: isMade ? "created" : "not created" }),
							),
			},
			changes: {
				[MAKE]: () => {
					isMade = true;
					return CREATED;
				},
			},
		});
		isSlow = true;
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(asks).toBe(2);
		await userEvent.click(button("Create key"));
		await expect.poll(() => said("Key")).toBe("Waiting 3m");
		land(stepsOf(setupOf(GITLAB)));
		await vi.advanceTimersByTimeAsync(1_000);
		expect(said("Key")).toBe("Waiting 3m");
		await expect.element(secret()).toBeVisible();
	});

	// Kills a key said not to be made beside the row that has it.
	test("an answer that is lost says no more than that", async () => {
		const { become } = await open(GITLAB, {
			changes: {
				[MAKE]: () => {
					become({ ...GITLAB, key: "created" });
					throw new ApiError(
						undefined,
						"network",
						"TypeError: Failed to fetch",
					);
				},
			},
		});
		await userEvent.click(button("Create key"));
		await expect.element(alert()).toHaveTextContent(/^Bencher did not answer$/);
		await expect.element(button("New key")).toBeVisible();
	});

	// Kills a keyboard that starts at the top of the page after each press.
	test("a press that takes its button away leaves the focus on the page", async () => {
		const { become } = await open(GITLAB, {
			changes: {
				[MAKE]: () => {
					become({ ...GITLAB, key: "created" });
					return CREATED;
				},
			},
		});
		(button("Create key").element() as HTMLElement).focus();
		await userEvent.keyboard("{Enter}");
		await expect.element(secret()).toBeVisible();
		await expect.element(heading()).toHaveFocus();
	});

	// Kills a secret that a stored cache, or the page's own, still has.
	test("it is in no cache, and gone once the page is", async () => {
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
		const { client } = await make();
		const persister = persistCache(client, store, "u", "build", { delay: 0 });
		await expect.element(secret()).toBeVisible();
		await persister.flush();
		await expect.poll(() => saved.length).toBeGreaterThan(0);
		persister.stop();
		expect(saved.join()).not.toContain(SECRET);
		// Kills steps of an open setup stored, which a later visit would draw first.
		expect(saved.join()).not.toContain("setup-steps");
		expect(
			JSON.stringify(
				client
					.getQueryCache()
					.getAll()
					.map(({ state }) => state.data),
			),
		).not.toContain(SECRET);

		dispose?.();
		await open({ ...GITLAB, key: "created" });
		expect(secret().query()).toBeNull();
		await expect.element(button("New key")).toBeVisible();
	});

	// Kills an old key that a person stores after another tab replaced it.
	test("a key of another tab, and one that was used, show no secret", async () => {
		const other = "00000000-0000-4000-8000-0000000000d2";
		for (const [facts, uuid] of [
			[{ ...GITLAB, key: "created" }, other],
			[{ ...GITLAB, key: "used" }, KEY],
		] as const) {
			timers();
			let isMade = false;
			let isLater = false;
			const { asks } = await open(GITLAB, {
				reads: {
					[STEPS]: () => {
						const setup = setupOf(
							isLater ? facts : isMade ? { ...GITLAB, key: "created" } : GITLAB,
						);
						if (isLater && setup.key) {
							setup.key.uuid = uuid;
						}
						return stepsOf(setup);
					},
				},
				changes: {
					[MAKE]: () => {
						isMade = true;
						return CREATED;
					},
				},
			});
			await userEvent.click(button("Create key"));
			await expect.element(secret()).toBeVisible();
			isLater = true;
			const before = asks();
			await vi.advanceTimersByTimeAsync(POLL);
			await expect.poll(asks).toBeGreaterThan(before);
			await expect.poll(() => secret().query()).toBeNull();
			dispose?.();
			vi.useRealTimers();
		}
	});

	/** CI access that came before anything used the key, and that no job has used yet. */
	const REPLACED: Facts = {
		link: "not linked",
		key: "replaced",
		ci: { access: "granted" },
		change: "drop_key",
	};

	// Kills a key that is lost once CI access comes, although the workflows of a
	// server with no runner need it, and a row with no way to another one.
	test("with no runner, a key that CI access came in place of stays until it is used", async () => {
		timers();
		const ended: Facts = { access: "removed", link: "not linked" };
		const { become } = await open(
			{ ...ended, key: "created" },
			{
				noRunner: true,
				changes: {
					[MAKE]: () => CREATED,
					[`PUT ${CI}`]: () => {
						become(REPLACED);
						return {};
					},
				},
			},
		);
		await userEvent.click(button("New key"));
		await expect.element(secret()).toBeVisible();
		await userEvent.click(button("Grant CI access"));
		await expect.poll(() => step("CI access")).toBeUndefined();
		await vi.advanceTimersByTimeAsync(POLL);
		expect(secret().query()).not.toBeNull();
		expect(said("Key")).toBe("Waiting 3m");
		become({ link: "not linked", key: "used" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(() => secret().query()).toBeNull();
		dispose?.();

		// The page that loads again has no key to show, and makes another one.
		for (const facts of [REPLACED, { ...ended, key: "replaced" }] as const) {
			await open(facts, { noRunner: true });
			await expect.element(button("New key")).toBeVisible();
			expect(said("Key")).toBe("Created 3m ago");
			dispose?.();
		}
	});

	// Kills a key that waits for good, although CI works with the access that took its place.
	test("with no runner, a key goes once CI has signed in without it, and at Checked", async () => {
		timers();
		const checked: Facts = { base: "done", check: "done" };
		for (const over of [
			{ ...REPLACED, change: undefined, base: "running" },
			{ ...REPLACED, change: undefined, ...checked },
			// What was compared came with a credential of a person.
			{ ...REPLACED, ...checked },
		] satisfies Facts[]) {
			const { become } = await open(
				{ access: "removed", link: "not linked", key: "created" },
				{ noRunner: true, changes: { [MAKE]: () => CREATED } },
			);
			await userEvent.click(button("New key"));
			become(REPLACED);
			await vi.advanceTimersByTimeAsync(POLL);
			await expect.poll(() => step("CI access")).toBeUndefined();
			await expect.element(secret()).toBeVisible();
			expect(primary()).toEqual(["Copy Terminal"]);

			const isOver = async () => {
				await expect.poll(() => said("Key")).toBe("Created 3m ago");
				expect(step("Key")?.textContent).toContain("Done");
				expect(secret().query()).toBeNull();
				expect(blocks()).toEqual([]);
				expect(button("New key").query()).toBeNull();
			};
			become(over);
			await vi.advanceTimersByTimeAsync(POLL);
			await isOver();
			dispose?.();
			await open(over, { noRunner: true });
			await isOver();
			dispose?.();
		}
	});

	// Kills a key that is lost for good because the page does not know yet if the
	// server has a runner.
	test("a key that CI access came in place of stays until the page knows of a runner", async () => {
		timers();
		let land = (_: unknown) => {};
		let isDown = true;
		const { become, asked } = await open(
			{ access: "removed", link: "not linked", key: "created" },
			{
				changes: { [MAKE]: () => CREATED },
				reads: {
					[SETUP]: () =>
						new Promise((resolve, reject) => {
							land = isDown ? () => reject(refusal(503, "x")) : resolve;
						}),
				},
			},
		);
		await userEvent.click(button("New key"));
		await expect.element(secret()).toBeVisible();
		become(REPLACED);
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(() => asked.includes(SETUP)).toBe(true);
		await expect.poll(() => step("CI access")).toBeUndefined();
		expect(secret().query()).not.toBeNull();
		// Nobody is asked to store it before the page knows.
		expect(said("Key")).toBe("Created 3m ago");
		land(undefined);
		await expect.element(alert()).toHaveTextContent("The setup did not load");
		expect(secret().query()).not.toBeNull();
		isDown = false;
		await userEvent.click(button("Retry"));
		expect(secret().query()).not.toBeNull();
		land({ bare_metal: metalOf() });
		await expect.poll(() => secret().query()).toBeNull();
		await expect.element(button("Revoke")).toBeVisible();
	});

	// Kills a key that stays for good beside the access that took its place.
	test("with a runner, a key goes once CI access came in place of it", async () => {
		timers();
		const { become } = await open(
			{ access: "removed", link: "not linked", key: "created" },
			{ changes: { [MAKE]: () => CREATED } },
		);
		await userEvent.click(button("New key"));
		await expect.element(secret()).toBeVisible();
		become(REPLACED);
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(() => secret().query()).toBeNull();
		await expect.element(button("Revoke")).toBeVisible();
	});

	// Kills a key that is lost because the read after it failed.
	test("the key shows also when the steps do not load after it", async () => {
		let isMade = false;
		await open(GITLAB, {
			reads: {
				[STEPS]: () => {
					if (isMade) {
						throw refusal(500, "x");
					}
					return stepsOf(setupOf(GITLAB));
				},
			},
			changes: {
				[MAKE]: () => {
					isMade = true;
					return CREATED;
				},
			},
		});
		await userEvent.click(button("Create key"));
		await expect.element(secret()).toBeVisible();
	});

	test("a refused key says why", async () => {
		await open(GITLAB, {
			changes: { [MAKE]: refuse(refusal(403, "permission_denied")) },
		});
		await userEvent.click(button("Create key"));
		await expect
			.element(alert())
			.toHaveTextContent("Bencher did not make the key: The API's reason");
		await expect.element(button("Create key")).toBeEnabled();
	});

	// Kills a change made before the person proved that it is them.
	test("an old sign-in gets the dialog, and then the same press goes on", async () => {
		const log: string[] = [];
		let isFresh = false;
		const api = createApi({
			onUnauthorized: () => {},
			signInAgain: async () => {
				log.push("Sign in again");
				isFresh = true;
				return true;
			},
			fetch: (async (url: string, init: RequestInit) => {
				const path = url.replace("/api", "");
				if (init.method) {
					log.push(`${init.method} ${path}`);
					return isFresh
						? Response.json(CREATED)
						: Response.json({ error_code: "fresh_sign_in" }, { status: 403 });
				}
				return Response.json(
					path === PROJECT
						? WIDGETS
						: stepsOf(
								setupOf({
									...GITLAB,
									key: isFresh ? "created" : "not created",
								}),
							),
				);
			}) as typeof fetch,
		});
		dispose = mountSetup(() => <Setup />, { api }).dispose;
		await userEvent.click(button("Create key"));
		await expect.element(secret()).toBeVisible();
		expect(log).toEqual([
			`POST ${SETUP}/key`,
			"Sign in again",
			`POST ${SETUP}/key`,
		]);
	});

	const ROW = {
		uuid: KEY,
		name: "BENCHER_API_KEY",
		creation: minutes(3),
		expiration: "2163-03-01T00:00:00Z",
	};
	const KEY_PATH = `/v0/projects/widgets/keys/${KEY}`;

	// Kills a key that a press revokes with no question, or a row that stays.
	test("Revoke asks first, and then takes the row away", async () => {
		const { sent, become, client } = await open(
			{ ...LINK, link: "linked", key: "replaced" },
			{
				reads: { [KEY_PATH]: () => ROW },
				changes: {
					[`DELETE ${KEY_PATH}`]: () => become({ ...LINK, link: "linked" }),
				},
			},
		);
		client.setQueryData(["console", "keys", "widgets", "active"], {});
		await userEvent.click(button("Revoke"));
		const dialog = page.getByRole("alertdialog", {
			name: "Revoke BENCHER_API_KEY?",
		});
		await expect.element(dialog).toHaveTextContent("Never");
		await userEvent.click(dialog.getByRole("button", { name: "Cancel" }));
		expect(sent).toEqual([]);
		// Kills a keyboard that starts at the top of the page after the dialog.
		await expect.element(button("Revoke")).toHaveFocus();
		await userEvent.keyboard("{Enter}");
		await expect.element(dialog).toBeVisible();
		await expect.element(button("Revoke")).toBeEnabled();
		await userEvent.keyboard("{Escape}");
		await expect.element(button("Revoke")).toHaveFocus();

		await userEvent.click(button("Revoke"));
		await userEvent.click(dialog.getByRole("button", { name: "Revoke key" }));
		await expect.poll(() => step("Key")).toBeUndefined();
		expect(sent.map(({ method, path }) => `${method} ${path}`)).toEqual([
			`DELETE ${KEY_PATH}`,
		]);
		expect(
			client.getQueryState(["console", "keys", "widgets", "active"])
				?.isInvalidated,
		).toBe(true);
	});
});

describe("the CI access", () => {
	// Kills a grant for another name than the one the row shows.
	test("Grant CI access sends the name of the row", async () => {
		const { become, sent } = await open(
			{ ...LINK, access: "renamed", ci: { repository: "acme/gadgets" } },
			{ changes: { [`PUT ${CI}`]: () => become(LINK) } },
		);
		expect(step("CI access")?.textContent).toContain("acme/gadgets");
		await userEvent.click(button("Grant CI access"));
		await expect.poll(() => step("CI access")).toBeUndefined();
		expect(sent).toEqual([
			{ method: "PUT", path: CI, body: { repository: "acme/gadgets" } },
		]);
	});

	// Kills a refusal with no reason, and a row that keeps the name of an owner
	// who no longer has the repository.
	test("a repository that moved shows its new name for the next press", async () => {
		const { become, sent } = await open(
			{ ...LINK, access: "owner_changed" },
			{
				changes: {
					[`PUT ${CI}`]: () => {
						become({
							...LINK,
							access: "owner_changed",
							ci: { repository: "globex/widgets" },
						});
						throw refusal(409, "ci_repository_moved");
					},
				},
			},
		);
		await userEvent.click(button("Grant CI access"));
		await expect
			.element(alert())
			.toHaveTextContent(
				"Bencher did not give acme/widgets CI access: The API's reason",
			);
		await userEvent.click(button("Grant CI access"));
		await expect.poll(() => sent.length).toBe(2);
		expect(sent[1]?.body).toEqual({ repository: "globex/widgets" });
	});

	// Kills 2 presses at once, and a failure of an old press beside a new one.
	test("while a press runs, no other one starts", async () => {
		let answer = refuse(refusal(403, "x"));
		const { sent } = await open(
			{ ...LINK, access: "owner_changed" },
			{ changes: { [`PUT ${CI}`]: () => answer() } },
		);
		await userEvent.click(button("Grant CI access"));
		await expect.element(alert()).toBeVisible();
		await expect.element(button("Create key")).toBeEnabled();
		answer = () => new Promise(() => {}) as never;
		await userEvent.click(button("Grant CI access"));
		await expect.element(button("Grant CI access")).toBeDisabled();
		await expect.element(button("Create key")).toBeDisabled();
		await expect.element(button("Install on GitHub")).toBeDisabled();
		expect(alert().query()).toBeNull();
		expect(sent).toHaveLength(2);
	});
});

describe("GitHub", () => {
	const URLS = "/v0/projects/widgets/github/urls?setup=true";
	const STATE = "https://github.example/login/oauth/authorize?state=signed";
	const INSTALL =
		"https://github.example/apps/bencher/installations/new?state=signed";
	const urls = { [URLS]: () => ({ authorize: STATE, install: INSTALL }) };
	const leaves = () => vi.spyOn(away, "to").mockImplementation(() => {});

	// Kills a trip to the wrong page, or one whose state the tab does not keep.
	test("each action leaves for its own page of GitHub", async () => {
		const to = leaves();
		for (const [facts, name, url] of [
			[LINK, "Install on GitHub", INSTALL],
			[LINK, "Link repository", STATE],
			[{ ...LINK, link: "administrator" }, "Approve on GitHub", INSTALL],
			[{ ...LINK, link: "administrator" }, "Link repository", STATE],
			[{ ...LINK, link: "needs push" }, "Link repository", STATE],
			[{ ...LINK, link: "suspended" }, "Restore on GitHub", INSTALL],
			[
				{ ...LINK, link: "suspended", access: "suspended" },
				"Restore on GitHub",
				INSTALL,
			],
		] as const) {
			to.mockClear();
			sessionStorage.clear();
			await open(facts, { reads: urls });
			await userEvent.click(button(name));
			await expect.poll(() => to.mock.calls).toEqual([[url]]);
			expect(sessionStorage.getItem(LEFT_KEY)).toBe("signed");
			// The state is in no link, from which a browser could send it on.
			expect(document.body.innerHTML).not.toContain("state=signed");
			dispose?.();
		}
	});

	// Kills an old answer of GitHub that the page has again after the next trip.
	test("a trip forgets what GitHub answered to the last one", async () => {
		const to = leaves();
		await open(LINK, { answer: { kind: "missing" }, reads: urls });
		await userEvent.click(button("Link repository"));
		await expect.poll(() => to.mock.calls).toHaveLength(1);
		expect(answerFor("widgets")).toBeUndefined();
	});

	// Kills a way to the members for a reader whom their page refuses.
	test("Invite opens the organization's members, for a reader who may invite", async () => {
		const facts: Facts = { ...LINK, link: "needs push" };
		await open(facts);
		await expect
			.element(link("Invite"))
			.toHaveAttribute("href", "/console/organizations/acme/members");
		dispose?.();
		await open(facts, {
			reads: { [`${ALLOWED}/create_role`]: () => ({ allowed: false }) },
		});
		await expect.element(button("Link repository")).toBeVisible();
		expect(link("Invite").query()).toBeNull();
	});

	test("a trip that does not start says why", async () => {
		const to = leaves();
		await open(LINK, {
			reads: { [URLS]: refuse(refusal(404, "github_not_configured")) },
		});
		await userEvent.click(button("Link repository"));
		await expect
			.element(alert())
			.toHaveTextContent("Bencher did not start the link: The API's reason");
		expect(to).not.toHaveBeenCalled();
	});

	// Kills an answer that hides where another repository is chosen, and one
	// that outlives what it was about.
	test("GitHub's answer stays until the link's step changes", async () => {
		timers();
		const { become } = await open(LINK, { answer: { kind: "missing" } });
		await expect
			.element(link("Another repository"))
			.toHaveAttribute("href", "/console/projects/widgets/connections");
		expect(said("Repository linked")).toBe("Not offered by GitHub");
		await vi.advanceTimersByTimeAsync(POLL);
		expect(said("Repository linked")).toBe("Not offered by GitHub");

		become({ ...LINK, link: "administrator" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect
			.poll(() => said("Repository linked"))
			.toBe("Waiting for an administrator");
		expect(link("Another repository").query()).toBeNull();
		expect(answerFor("widgets")).toBeUndefined();
	});

	test("the block stands beside each state that still needs a link", async () => {
		for (const [name, isShown] of [
			["not linked", true],
			["installed", true],
			["administrator", true],
			["needs push", true],
			["uninstalled", true],
			["linked", false],
			["todo", false],
		] as const) {
			await open({ ...LINK, link: name }, { answer: { kind: "missing" } });
			expect(link("Another repository").query() !== null, name).toBe(isShown);
			dispose?.();
		}
	});

	test("an answer for another project changes nothing here", async () => {
		await open(LINK);
		keepAnswer("gadgets", { kind: "missing" });
		expect(said("Repository linked")).toBe("Not proven");
		keepAnswer("gadgets", undefined);
	});

	test("an installation that needs an approval opens its page", async () => {
		await open(LINK, {
			answer: { kind: "approval", href: "https://github.example/settings/1" },
		});
		await expect
			.element(link("Approve on GitHub"))
			.toHaveAttribute("href", "https://github.example/settings/1");
		await expect
			.element(link("Approve on GitHub"))
			.toHaveAttribute("rel", "noopener noreferrer");
	});
});

describe("beside the steps", () => {
	const run = () => link("Run");
	const docs = () => link("Docs");

	// Kills an error with no way to its run or its page, or with one that is not there.
	test("a failure names its code, its run, and its page", async () => {
		await open({ base: "failed" });
		await expect.element(alert()).toHaveTextContent("job_failed");
		await expect
			.element(run())
			.toHaveAttribute(
				"href",
				"/console/projects/widgets/runs/00000000-0000-4000-8000-0000000000b2",
			);
		await expect
			.element(docs())
			.toHaveAttribute("href", "/docs/reference/errors/job_failed/");
		dispose?.();

		await open({ base: "refused" });
		await expect.element(alert()).toHaveTextContent("bandwidth_limit");
		expect(run().query()).toBeNull();
		dispose?.();

		await open({ base: "done", pull: "no results" });
		await expect.element(alert()).toHaveTextContent("No results");
		await expect.element(run()).toBeVisible();
		await expect
			.element(docs())
			.toHaveAttribute("href", "/docs/concepts/adapters/");
	});

	// Kills a first result that asks for each poll, that repeats a benchmark, or
	// that stays once the pull request has one.
	test("the first result has 3 benchmarks, and is read once", async () => {
		timers();
		const { asked, become } = await open({ base: "done", pull: "waiting" });
		const table = page.getByRole("table", { name: "First result" });
		await expect.element(table).toBeVisible();
		expect(
			[...document.querySelectorAll("tbody tr")].map((row) =>
				[...row.children].map((cell) => cell.textContent),
			),
		).toEqual([
			["parse/large", "1.84 ms"],
			["parse/small", "88.20 µs"],
			["render/page", "4.07 ms"],
		]);
		await expect
			.element(link("12 benchmarks in this run"))
			.toHaveAttribute(
				"href",
				`/console/projects/widgets/reports/${BASE_REPORT}`,
			);
		await vi.advanceTimersByTimeAsync(3 * POLL);
		expect(asked.filter((path) => path.includes("/reports/"))).toHaveLength(1);
		become({ base: "done", check: "not compared" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(() => table.query()).toBeNull();
	});

	test("a first result that does not load leaves the steps, with Retry", async () => {
		let isDown = true;
		await open(
			{ base: "done", pull: "waiting" },
			{
				reads: {
					[`${PROJECT}/reports/${BASE_REPORT}`]: () => {
						if (isDown) {
							throw refusal(500, "x");
						}
						return {
							lines: [],
							benchmarks: [],
							measures: [],
							counts: { benchmarks: 1 },
						};
					},
				},
			},
		);
		await expect
			.element(alert())
			.toHaveTextContent("The first result did not load");
		expect(step("Baseline")).toBeDefined();
		isDown = false;
		await userEvent.click(button("Retry"));
		await expect.element(link("1 benchmark in this run")).toBeVisible();
	});

	const SERVER = serverOf(undefined);

	// Kills a prompt that stays once its change is made, or another one's.
	test("each late change has its prompt, which goes with it", async () => {
		timers();
		const done: Facts = { base: "done", pull: "done", check: "not compared" };
		for (const [change, prompt] of [
			["detach", detachPrompt(SERVER, "widgets", "main")],
			["drop_key", dropKeyPrompt(SERVER, "widgets", "main")],
		] as const) {
			const { become } = await open({ ...done, change });
			expect(blocks()).toEqual([prompt]);
			become(done);
			await vi.advanceTimersByTimeAsync(POLL);
			await expect.poll(blocks).toEqual([]);
			dispose?.();
		}
	});

	// Kills a prompt that breaks the only workflows of a server with no runner,
	// and tabs with nothing in them.
	test("with no runner nothing asks for a late change, or for the end of the key", async () => {
		const late: Facts = { key: "used", link: "just linked", base: "done" };
		for (const change of ["drop_key", "detach", undefined] as const) {
			for (const [facts, tabs] of [
				[{ ...late, pull: "waiting", change }, 2],
				[{ ...late, check: "done", change }, 0],
			] as const) {
				await openCase({ facts, noRunner: true, primary: undefined }).then(
					(opened) => {
						dispose = opened.dispose;
					},
				);
				expect(blocks()).toEqual([]);
				expect(button("Revoke").query()).toBeNull();
				expect(page.getByRole("tab").elements()).toHaveLength(tabs);
				expect(document.body.textContent).not.toMatch(
					/id-token|--detach|secret delete/,
				);
				dispose?.();
			}
		}
	});

	// Kills the same prompt before the page knows of a runner, and a page that
	// never says that it could not read it.
	test("a late change waits until the page knows of a runner", async () => {
		const late: Facts = { ...LINK, link: "linked", change: "detach" };
		for (const facts of [late, { ...late, check: "done", pull: undefined }]) {
			let land = (_: unknown) => {};
			let isDown = true;
			await open(facts as Facts, {
				reads: {
					[SETUP]: () =>
						new Promise((resolve, reject) => {
							land = isDown ? () => reject(refusal(503, "x")) : resolve;
						}),
				},
			});
			expect(blocks()).toEqual([]);
			expect(alert().query()).toBeNull();
			land(undefined);
			await expect.element(alert()).toHaveTextContent("The setup did not load");
			expect(blocks()).toEqual([]);
			isDown = false;
			await userEvent.click(button("Retry"));
			land({ bare_metal: metalOf() });
			await expect
				.poll(blocks)
				.toEqual([detachPrompt(SERVER, "widgets", "main")]);
			expect(alert().query()).toBeNull();
			dispose?.();
		}
	});

	// Kills a page that asks Stripe for a setup that is over.
	test("a setup with nothing late does not ask what the project can run on", async () => {
		for (const facts of [
			{},
			{ base: "done", check: "done" },
			{ base: "done", check: "done", key: "used", link: "not linked" },
			// Nobody can change the workflows of a setup that is closed from here.
			{
				base: "done",
				closed: { at: minutes(120), user: "Lee Moss" },
				key: "used",
				link: "linked",
			},
		] satisfies Facts[]) {
			const { asked, client } = await open(facts);
			await expect.poll(() => client.isFetching()).toBe(0);
			expect(asked).not.toContain(SETUP);
			dispose?.();
		}
	});

	// Kills a person who waits for an agent while a job runs, or for a runner once
	// the job is over.
	test("the page says whom it waits for", async () => {
		for (const [facts, name] of [
			[{ base: "queued" }, "runner"],
			[{ base: "running" }, "runner"],
			[{ base: "in the pull request", pull: "running" }, "runner"],
			[{ base: "done", pull: "running" }, "runner"],
			[{}, "agent"],
			[{ base: "done", pull: "waiting" }, "agent"],
			[{ base: "failed" }, "agent"],
		] as const) {
			await open(facts);
			await expect
				.element(page.getByText(/^Waiting for the/))
				.toHaveTextContent(`Waiting for the ${name}`);
			dispose?.();
		}
	});

	// Kills a Copied beside a text that nobody copied.
	test("Copied goes when the prompt is another one", async () => {
		timers();
		vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue();
		const { become } = await open({ quiet: true, base: "failed" });
		await userEvent.click(button("Copy Prompt"));
		await expect.element(button("Copied Prompt")).toBeVisible();
		become({ quiet: true });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect
			.poll(blocks)
			.toEqual([resumePrompt(SERVER, "widgets", undefined)]);
		await expect.element(button("Copy Prompt")).toHaveTextContent("Copy");
	});

	// Kills an edit of the workflows asked for while the agent repairs them.
	test("a failure comes before a late change", async () => {
		await open({ base: "done", pull: "failed", change: "detach" });
		await expect.element(alert()).toHaveTextContent("job_failed");
		expect(blocks()).toEqual([]);
	});

	test("after Checked the tabs stay only for a late change", async () => {
		const checked: Facts = { base: "done", check: "done" };
		await open({ ...checked, change: "detach" });
		expect(blocks()).toEqual([detachPrompt(SERVER, "widgets", "main")]);
		expect(page.getByText(/^Last request/).query()).toBeNull();
		dispose?.();
		await open(checked);
		expect(page.getByRole("tab").query()).toBeNull();
	});

	test("a quiet agent gets the prompt to go on, with the newest error", async () => {
		const quiet: Facts = { quiet: true, last_request: minutes(6) };
		for (const [facts, newest] of [
			[quiet, undefined],
			[{ ...quiet, base: "failed" }, { code: "job_failed" }],
			[{ ...quiet, base: "no results" }, { code: undefined }],
			[
				{ ...quiet, change: "drop_key", link: "linked", key: "used" },
				undefined,
			],
		] as const) {
			await open(facts);
			expect(blocks()).toEqual([resumePrompt(SERVER, "widgets", newest)]);
			await expect.element(page.getByText("Last request 6m ago")).toBeVisible();
			dispose?.();
		}
	});

	// Kills a way on in the prompt that leaves a person with another host behind.
	test("By hand links the guide of the repository's host", async () => {
		for (const [provider, guide] of [
			["github", "/docs/guides/github-actions/"],
			["gitlab", "/docs/guides/gitlab-ci-cd/"],
			["other", "/docs/guides/track-benchmarks/"],
		] as const) {
			await open({ provider });
			await userEvent.click(page.getByRole("tab", { name: "By hand" }));
			await expect
				.poll(() => document.querySelector(".pu-docs a")?.getAttribute("href"))
				.toBe(guide);
			dispose?.();
		}
	});
});

describe("Invite", () => {
	const MEMBERS =
		"/v0/organizations/00000000-0000-4000-8000-00000000000a/members";
	const checked: Facts = { base: "done", check: "done" };
	const email = () => page.getByRole("textbox", { name: "Email" });

	// Kills an invitation with another role, or a second one from a double press.
	test("it sends today's invitation, and says to whom", async () => {
		const { sent } = await open(checked, {
			changes: { [`POST ${MEMBERS}`]: () => undefined },
		});
		await expect
			.element(page.getByRole("heading", { name: "Invite to Acme" }))
			.toBeVisible();
		await expect.element(button("Send invite")).toBeDisabled();
		await userEvent.fill(email(), "lee@acme.dev");
		await userEvent.click(button("Send invite"));
		await expect
			.element(page.getByText("Invitation sent to lee@acme.dev"))
			.toBeVisible();
		await expect.element(email()).toHaveValue("");
		expect(sent).toEqual([
			{
				method: "POST",
				path: MEMBERS,
				body: { email: "lee@acme.dev", role: "leader" },
			},
		]);
	});

	// Kills an invitation that a double Enter sends twice.
	test("a form that is sent again while it runs sends nothing", async () => {
		const { sent } = await open(checked);
		await userEvent.fill(email(), "lee@acme.dev");
		const form = document.querySelector("form");
		form?.requestSubmit();
		form?.requestSubmit();
		await expect.element(button("Send invite")).toBeDisabled();
		expect(sent).toHaveLength(1);
	});

	// Kills an answer that erases what the reader typed in the meantime.
	test("the next address stays when the answer comes", async () => {
		let answer = (_: unknown) => {};
		await open(checked, {
			changes: {
				[`POST ${MEMBERS}`]: () =>
					new Promise((resolve) => {
						answer = resolve;
					}),
			},
		});
		await userEvent.fill(email(), "lee@acme.dev");
		await userEvent.click(button("Send invite"));
		await userEvent.fill(email(), "kim@acme.dev");
		answer(undefined);
		await expect
			.element(page.getByText("Invitation sent to lee@acme.dev"))
			.toBeVisible();
		await expect.element(email()).toHaveValue("kim@acme.dev");
		await expect.element(button("Send invite")).toBeEnabled();
	});

	// Kills an invitation offered before there is anything to show.
	test("before Checked nobody is asked to invite", async () => {
		const { asked } = await open({ base: "done", pull: "done" });
		await expect.element(page.getByText(/^Last request/)).toBeVisible();
		expect(email().query()).toBeNull();
		expect(asked.filter((path) => path.startsWith(ALLOWED))).toEqual([]);
	});

	test("a refused invitation says why, and keeps the address", async () => {
		await open(checked, {
			changes: { [`POST ${MEMBERS}`]: refuse(refusal(409, "x")) },
		});
		await userEvent.fill(email(), "lee@acme.dev");
		await userEvent.click(button("Send invite"));
		await expect
			.element(alert())
			.toHaveTextContent(
				"Bencher did not send the invitation: The API's reason",
			);
		await expect.element(email()).toHaveValue("lee@acme.dev");
	});

	test("a reader who may not invite is not asked to", async () => {
		const { asked } = await open(checked, {
			reads: { [`${ALLOWED}/create_role`]: () => ({ allowed: false }) },
		});
		await expect
			.poll(() => asked.filter((path) => path.startsWith(ALLOWED)).length)
			.toBeGreaterThan(0);
		expect(email().query()).toBeNull();
	});
});

describe("from one project to another", () => {
	const MAKE = `POST ${SETUP}/key`;
	const CREATED = { uuid: KEY, name: "BENCHER_API_KEY", key: SECRET };
	const secret = () => page.getByText(SECRET, { exact: true });
	const GADGETS: Facts = {
		...GITLAB,
		repository: "https://gitlab.com/acme/gadgets",
	};
	const OTHER = PROJECT.replace("widgets", "gadgets");
	const RUNS = `${PROJECT}/runs`;

	/** The page of widgets after a look at that of gadgets, whose steps the cache then has. */
	const visit = async (
		at: "" | "/setup",
		{
			facts = GITLAB,
			reads,
			changes = {},
		}: Pick<Parameters<typeof apiOf>[0], "reads" | "changes"> & {
			facts?: Facts;
		},
	) => {
		let now = facts;
		let isRead = false;
		const fake = apiOf({
			reads: {
				[PROJECT]: () => WIDGETS,
				[OTHER]: () => ({
					...WIDGETS,
					project: { ...WIDGETS.project, name: "gadgets", slug: "gadgets" },
				}),
				[STEPS]: () => stepsOf(setupOf(now)),
				[STEPS.replace("widgets", "gadgets")]: () => {
					if (isRead) {
						// A slow read, during which the page has the old answer.
						return new Promise(() => {});
					}
					isRead = true;
					return stepsOf(setupOf(GADGETS));
				},
				[SETUP]: () => ({ bare_metal: metalOf() }),
				[RUNS]: () => ({ runs: [], total: 0 }),
				[`${OTHER}/runs`]: () => ({ runs: [], total: 0 }),
				...reads,
			},
			changes,
		});
		const mounted = mountSetup(() => <Setup />, {
			api: fake.api,
			path: `/projects/gadgets${at}`,
			root: () => <Runs />,
		});
		dispose = mounted.dispose;
		const go = async (project: string) => {
			mounted.history.set({ value: `/console/projects/${project}${at}` });
			await expect
				.element(
					page.getByText(`gitlab.com/acme/${project}`, { exact: true }).first(),
				)
				.toBeVisible();
		};
		await expect.element(button("Create key")).toBeVisible();
		await go("widgets");
		return {
			...fake,
			...mounted,
			go,
			become: (facts: Facts) => {
				now = facts;
			},
		};
	};
	/** The page of gadgets has its own state and nothing of widgets. */
	const isUntouched = async () => {
		await expect.element(button("Create key")).toBeEnabled();
		expect(secret().query()).toBeNull();
		expect(blocks().filter((block) => block?.includes("glab"))).toEqual([]);
		expect(alert().query()).toBeNull();
		expect(page.getByRole("alertdialog").query()).toBeNull();
	};

	for (const at of ["", "/setup"] as const) {
		const where = at === "" ? "the root" : "the setup's address";

		// Kills the key of a project that a person stores as another one's secret.
		test(`at ${where}, a key that was made stays behind`, async () => {
			const { go, become } = await visit(at, {
				changes: {
					[MAKE]: () => {
						become({ ...GITLAB, key: "created" });
						return CREATED;
					},
				},
			});
			await userEvent.click(button("Create key"));
			await expect.element(secret()).toBeVisible();
			await go("gadgets");
			await isUntouched();
		});

		test(`at ${where}, a failure stays behind`, async () => {
			const { go } = await visit(at, {
				changes: { [MAKE]: refuse(refusal(403, "x")) },
			});
			await userEvent.click(button("Create key"));
			await expect.element(alert()).toBeVisible();
			await go("gadgets");
			await isUntouched();
		});

		// Kills an answer that arrives on the page of another project.
		test(`at ${where}, a press in flight ends on its own page`, async () => {
			for (const end of ["made", "refused"] as const) {
				let settle = () => {};
				const { go } = await visit(at, {
					changes: {
						[MAKE]: () =>
							new Promise((resolve, reject) => {
								settle = () =>
									end === "made"
										? resolve(CREATED)
										: reject(refusal(403, "permission_denied"));
							}),
					},
				});
				await userEvent.click(button("Create key"));
				await expect.element(button("Create key")).toBeDisabled();
				await go("gadgets");
				await isUntouched();
				settle();
				await new Promise((resolve) => setTimeout(resolve, 100));
				await isUntouched();
				dispose?.();
			}
		});

		test(`at ${where}, the question of a revoke stays behind`, async () => {
			const { go } = await visit(at, {
				facts: {
					key: "replaced",
					repository: GITLAB.repository,
					server_github: false,
				},
				reads: {
					[`/v0/projects/widgets/keys/${KEY}`]: () => ({
						uuid: KEY,
						name: "BENCHER_API_KEY",
						creation: minutes(3),
						expiration: "2163-03-01T00:00:00Z",
					}),
				},
			});
			await userEvent.click(button("Revoke"));
			await expect.element(page.getByRole("alertdialog")).toBeVisible();
			await go("gadgets");
			await isUntouched();
		});
	}

	// Kills a trip that takes the reader from a page where they started none.
	test("a trip whose page was left goes nowhere", async () => {
		const to = vi.spyOn(away, "to").mockImplementation(() => {});
		let answer = (_: unknown) => {};
		const { go } = await visit("/setup", {
			facts: {
				...LINK,
				repository: GITLAB.repository,
				server_github: false,
			},
			reads: {
				"/v0/projects/widgets/github/urls": () =>
					new Promise((resolve) => {
						answer = resolve;
					}),
			},
		});
		await userEvent.click(button("Link repository"));
		await go("gadgets");
		const url = "https://github.example/login?state=signed";
		answer({ authorize: url, install: url });
		await new Promise((resolve) => setTimeout(resolve, 100));
		expect(to).not.toHaveBeenCalled();
		expect(sessionStorage.getItem(LEFT_KEY)).toBeNull();
	});

	// Kills a root whose list of runs goes on asking at the quick pace.
	test("at the root the list of runs slows down with the steps", async () => {
		timers();
		const { asked } = await visit("", {});
		const polls = () => asked.filter((path) => path.startsWith(RUNS)).length;
		await expect.element(heading()).toBeVisible();
		await pass(10 * 60_000);
		expect(polls()).toBeGreaterThan(110);
		const before = polls();
		await pass(10 * SLOW_POLL);
		expect(polls() - before).toBeGreaterThan(8);
		expect(polls() - before).toBeLessThan(12);
	});

	// Kills a first report that takes away a key which nobody has stored yet, and
	// a root that never gives way.
	test("at the root a run takes the page's place once the key is no longer needed", async () => {
		timers();
		let isRun = false;
		const { become, go, asked } = await visit("", {
			reads: {
				[RUNS]: () =>
					isRun ? { runs: [runFixture(0)], total: 1 } : { runs: [], total: 0 },
			},
			changes: {
				[MAKE]: () => {
					become({ ...GITLAB, key: "created" });
					return CREATED;
				},
			},
		});
		const list = page.getByRole("table", { name: "Runs, newest first" });
		await userEvent.click(button("Create key"));
		await expect.element(secret()).toBeVisible();
		isRun = true;
		become({ ...GITLAB, key: "created", base: "done", pull: "waiting" });
		const runs = () => asked.filter((path) => path.startsWith(RUNS)).length;
		const before = runs();
		await vi.advanceTimersByTimeAsync(2 * POLL);
		await expect.poll(runs).toBeGreaterThan(before);
		await expect.poll(() => said("Baseline")).toBe("2m ago");
		await expect.element(secret()).toBeVisible();
		expect(list.query()).toBeNull();

		become({ ...GITLAB, key: "used", base: "done", pull: "waiting" });
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.element(list).toBeVisible();
		expect(secret().query()).toBeNull();
		await go("gadgets");
	});

	// Kills a root that a key holds after the reader has left it, which draws the
	// setup again before the runs.
	test("a key that was left holds no root", async () => {
		timers();
		const GIZMOS = PROJECT.replace("widgets", "gizmos");
		let isRun = false;
		const { asked, become, history } = await visit("", {
			reads: {
				[GIZMOS]: () => WIDGETS,
				[`${GIZMOS}/runs`]: () => ({ runs: [runFixture(1)], total: 1 }),
				[RUNS]: () =>
					isRun ? { runs: [runFixture(0)], total: 1 } : { runs: [], total: 0 },
			},
			changes: {
				[MAKE]: () => {
					become({ ...GITLAB, key: "created" });
					return CREATED;
				},
			},
		});
		const count = (start: string) =>
			asked.filter((path) => path.startsWith(start)).length;
		await userEvent.click(button("Create key"));
		await expect.element(secret()).toBeVisible();
		isRun = true;
		const before = count(RUNS);
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(() => count(RUNS)).toBeGreaterThan(before);
		await expect.element(secret()).toBeVisible();

		const first = () =>
			document.querySelector("table a")?.getAttribute("href") ?? "";
		history.set({ value: "/console/projects/gizmos" });
		await expect.poll(first).toContain(runFixture(1).uuid);
		const steps = count(STEPS);
		history.set({ value: "/console/projects/widgets" });
		await expect.poll(first).toContain(runFixture(0).uuid);
		expect(count(STEPS)).toBe(steps);
	});
});

// Kills an action, a code, or a prompt for a reader whom the API refuses.
test("a reader who cannot manage the project sees the steps, and no way to act", async () => {
	for (const name of ["read only · in progress", "read only · checked"]) {
		const state = STATES[name];
		if (!state) {
			throw new Error(`No state ${name}`);
		}
		const { dispose, asked } = await openCase(state);
		await expect
			.element(page.getByText("Read only", { exact: true }))
			.toBeVisible();
		expect(document.querySelectorAll("main button")).toHaveLength(0);
		expect(document.querySelectorAll("main .ui-button")).toHaveLength(0);
		expect(blocks()).toEqual([]);
		expect(asked).toEqual([PROJECT, STEPS]);
		dispose();
	}
});

// Kills a page that Stripe takes down.
test("the page reads no plan", async () => {
	const { asked } = await open({});
	expect(asked).not.toContain(SETUP);
	expect(apiOf({}).asked).toEqual([]);
});
