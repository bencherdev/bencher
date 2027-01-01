import { Show, createSignal } from "solid-js";
import { afterEach, describe, expect, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { ApiError, createApi } from "../api";
import { type Persisted, persistCache } from "../cache";
import Settings from "../pages/Settings";
import { GITLAB, NOW, setupOf } from "../setup/fixtures";
import { moment } from "../ui/testing";
import {
	GRANTED,
	HELD,
	NOT_PROVEN,
	STATES,
	accessOf,
	linkTo,
	repositoryOf,
	stepsOf,
} from "./cardStates";
import Connections, { hold, prefetch, recheck } from "./Connections";
import {
	AUTHORIZE,
	INSTALL,
	NO_APP,
	PATH,
	READS,
	button,
	card,
	list,
	openCard as openOne,
	refusal,
	rowOf,
} from "./openCard";
import { fakeApi, mount } from "./testing";

let dispose: (() => void) | undefined;

afterEach(() => {
	dispose?.();
	dispose = undefined;
	hold(undefined);
	vi.useRealTimers();
	vi.restoreAllMocks();
});

/** The day of the fixtures, for a card with no setup, whose age and end the browser's clock decides. */
const atNow = () =>
	vi.useFakeTimers({ toFake: ["Date"], now: Date.parse(NOW) });

const openCard = async (...args: Parameters<typeof openOne>) => {
	const opened = await openOne(...args);
	dispose = opened.dispose;
	return opened;
};

const LINK = { method: "PUT", path: `${PATH}/github` };
const GIVE = { method: "PUT", path: `${PATH}/ci` };
const REMOVE = { method: "DELETE", path: `${PATH}/ci`, body: undefined };
const WIDGETS = repositoryOf("acme/widgets", { link: "own" });
const GATEWAY = repositoryOf("acme/gateway", { link: "change" });
const DINER = repositoryOf("acme/diner", { link: "refused" });
const NOT_LINKED = stepsOf({ link: "not linked" });
/** Its CI has no access, although a person gave it once. */
const REMOVED = stepsOf({ link: "installed", access: "removed" });
const OLD_LINK = linkTo("acme/old");

const dialog = (name: string) => page.getByRole("alertdialog", { name });
const press = (of: ReturnType<typeof dialog>, name: string) =>
	of.getByRole("button", { name, exact: true }).click();
/** What a row says, without its buttons. */
const textOf = (label: string) => {
	const row = rowOf(label);
	return (
		row &&
		[...row.querySelectorAll(".fvalue > :not(.formacts)")]
			.map(({ textContent }) => textContent)
			.join(" ")
	);
};
const endsOf = (of: ReturnType<typeof dialog>) =>
	[...of.element().querySelectorAll(".kv")].map(({ children }) =>
		[...children].map(({ textContent }) => textContent).join(": "),
	);

// Kills a Link repository that leaves without asking for the link's URLs,
// leaves for the install page, or stays; and one left disabled once it
// leaves, as a Back that restores the page from the browser's cache shows it.
test.each([
	["Link repository", {}, AUTHORIZE],
	["Link repository", { steps: NOT_LINKED }, AUTHORIZE],
	["Install on GitHub", { steps: NOT_LINKED }, INSTALL],
	["Approve on GitHub", { steps: stepsOf({ link: "administrator" }) }, INSTALL],
	[
		"Install on GitHub",
		{
			github: linkTo("acme/widgets", {
				status: "disconnected",
				reason: "removed",
			}),
		},
		INSTALL,
	],
	["Restore on GitHub", STATES["the app is suspended"] ?? {}, INSTALL],
] as const)("%s leaves for GitHub (%#)", async (name, state, url) => {
	const { reads, left, sent } = await openCard(state);
	reads.length = 0;
	await button(name).click();
	await expect.poll(() => left.mock.calls).toEqual([[url]]);
	expect(reads).toEqual([`${PATH}/github/urls`]);
	expect(sent).toEqual([]);
	await expect.element(button(name)).toBeEnabled();
});

// Kills a refused trip to GitHub that does not say why, says it in another
// row, or leaves its button disabled or without the focus, so the reader
// cannot try again.
test.each([
	["Link repository", "Repository", {}],
	["Install on GitHub", "Status", { steps: NOT_LINKED }],
] as const)(
	"a refused trip to GitHub says why in its row and %s works again",
	async (name, row, state) => {
		const { left, server } = await openCard(state);
		server.urls = refusal("The project is not yours to link", { status: 403 });
		await button(name).click();
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent(
				"Bencher did not start the link: The project is not yours to link",
			);
		expect(rowOf(row)?.querySelector("[role=alert]")).not.toBeNull();
		await expect.element(button(name)).toBeEnabled();
		await expect.element(button(name)).toHaveFocus();
		expect(left).not.toHaveBeenCalled();
	},
);

// Kills a trip whose answer comes once the reader is on another page, and
// takes them away from it.
test("a trip that starts late does not take the reader from another page", async () => {
	let answer = () => {};
	const { left, api } = await openCard({});
	vi.spyOn(api, "get").mockImplementation(
		() =>
			new Promise((resolve) => {
				answer = () =>
					resolve({
						data: { authorize: AUTHORIZE },
						headers: new Headers(),
					} as never);
			}),
	);
	await button("Link repository").click();
	dispose?.();
	dispose = undefined;
	answer();
	await new Promise((resolve) => setTimeout(resolve, 0));
	expect(left).not.toHaveBeenCalled();
});

// Kills a server with no Bencher Plus drawn as a project with no link, which
// offers a Link repository the API would refuse, and the API's message
// swallowed.
test("a server without Bencher Plus shows the API's message and no action", async () => {
	const missing = refusal("Not Found", { status: 404 });
	const { api } = fakeApi(undefined, async () => {
		throw missing;
	});
	dispose = mount(() => <Connections />, {
		api,
		path: "/hashbrown/connections",
	}).dispose;
	await expect.element(card()).toHaveTextContent("GitHubNot Found");
	expect(card().getByRole("button").elements()).toHaveLength(0);
});

// Kills a read asked for again, a round after the shell's request, when the
// section draws or prefetches over a refusal the prefetch already heard.
test("each read is asked for once, by the prefetch, also when all are refused", async () => {
	for (const error of [undefined, NO_APP]) {
		const reads: string[] = [];
		const { api } = fakeApi(undefined, async (path) => {
			reads.push(path);
			if (error) {
				throw error;
			}
			return { data: {}, headers: new Headers() } as never;
		});
		const [drawn, draw] = createSignal(false);
		const mounted = mount(
			() => (
				<Show when={drawn()}>
					<Connections />
				</Show>
			),
			{ api, path: "/hashbrown/connections" },
		);
		await prefetch(mounted.client, api, "hashbrown");
		draw(true);
		await expect.element(card()).toHaveTextContent("CI access");
		await prefetch(mounted.client, api, "hashbrown");
		await moment();
		expect(reads).toEqual(READS);
		mounted.dispose();
	}
});

// Kills a card that comes back with what it read before the setup page changed
// it, such as the CI access.
test("each visit reads again what an earlier one read", async () => {
	vi.useFakeTimers({ toFake: ["Date"] });
	const { reads, api, client } = await openCard();
	await prefetch(client, api, "hashbrown");
	expect(reads).toEqual(READS);
	vi.setSystemTime(Date.now() + 6_000);
	await prefetch(client, api, "hashbrown");
	expect(reads).toEqual([...READS, ...READS]);
});

// Kills an age and an end that a wrong clock of the browser makes wrong.
test("the setup's server says what time it is", async () => {
	vi.useFakeTimers({ toFake: ["Date"], now: Date.parse("2027-06-01") });
	await openCard(STATES.granted);
	expect(textOf("Last used")).toBe("2h ago");
	dispose?.();
	await openCard(STATES["the app not installed"]);
	expect(textOf("CI access")).toBe("Not proven");
	expect(rowOf("Ends")).toBeDefined();
});

// Kills a card that asks again by itself, as the setup page does.
test("the card asks for nothing after its reads", async () => {
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval"] });
	const { reads } = await openCard({ steps: NOT_LINKED });
	await vi.advanceTimersByTimeAsync(120_000);
	expect(reads).toEqual(READS);
});

// Kills a card that Settings has read again as the shell's own answer goes
// stale, half a minute after the page opened.
test("Settings reads the card once, also when the shell's answer is old", async () => {
	vi.useFakeTimers({
		toFake: ["Date", "setTimeout", "clearTimeout", "setInterval"],
	});
	const { reads } = await openCard(
		{ steps: NOT_LINKED },
		{
			part: () => <Settings />,
			path: "/console/projects/hashbrown/connections",
			staleTime: 30_000,
		},
	);
	await vi.advanceTimersByTimeAsync(30_100);
	await vi.advanceTimersByTimeAsync(60_000);
	expect(reads).toEqual(READS);
});

// Kills reads that start for a reader the shell's answer says the API refuses.
test("Settings reads nothing for a reader without manage", async () => {
	const { reads } = await openCard(
		{},
		{
			manage: false,
			part: () => <Settings />,
			path: "/console/projects/hashbrown/connections",
		},
	);
	await expect.element(card()).toBeVisible();
	// The page's own import of the section, whose reads would start with it, is over by then.
	await import("./Connections");
	await new Promise((resolve) => setTimeout(resolve, 0));
	expect(reads).toEqual([]);
});

// Kills a link or a CI access that a reload takes from the browser's storage,
// beside steps that it reads again.
test("the browser stores none of the card's reads", async () => {
	const { api, client } = await openCard(STATES.granted);
	let stored: Persisted | undefined;
	const { flush, stop } = persistCache(
		client,
		{
			get: async () => stored,
			set: async (_, value) => {
				stored = value;
			},
			keys: async () => [],
			delete: async () => {},
			clear: async () => {},
		},
		"u",
		"build",
	);
	const keys = () =>
		stored?.state.queries.map(({ queryKey }) => queryKey.join(" "));
	await flush();
	expect(keys()).toEqual(["console project hashbrown"]);

	// Nor what the page has read before the card is there.
	dispose?.();
	client.removeQueries({ queryKey: ["console", "github"] });
	client.removeQueries({ queryKey: ["console", "ci"] });
	client.removeQueries({ queryKey: ["console", "setup-steps"] });
	await prefetch(client, api, "hashbrown");
	await flush();
	expect(keys()).toEqual(["console project hashbrown"]);
	stop();
});

// Kills a request for the link, or a control, for a reader the API would
// refuse, and a missing read-only line.
test("a reader without manage sees the card read only and asks for nothing", async () => {
	list([WIDGETS]);
	const { reads } = await openCard({}, { manage: false });
	await expect.element(card()).toBeVisible();
	expect(card().getByRole("button").elements()).toHaveLength(0);
	expect(card().getByRole("link").elements()).toHaveLength(0);
	expect(page.getByText("Read only", { exact: true }).elements()).toHaveLength(
		1,
	);
	expect(reads).toEqual([]);
});

// Kills a link a reader without manage once saw, still drawn with its
// controls from the cache after the API stopped letting them read it.
test("a reader without manage sees no cached link and no control", async () => {
	const { api, client } = await openCard({}, { manage: false });
	await prefetch(client, api, "hashbrown");
	await expect.element(card()).toBeVisible();
	expect(card().element().querySelector("dl")).toBeNull();
	expect(card().getByRole("button").elements()).toHaveLength(0);
});

describe("the presses", () => {
	// Kills a grant sent by any method but PUT or in any other body, a CI access
	// that the reader of a project with no setup did not ask for, a list left in
	// place once the link is made, and a card that does not show it.
	test("Link sends the grant with PUT alone in a project with no setup", async () => {
		const { sent } = await openCard(
			{ listed: [WIDGETS] },
			{
				answer: async (_, server) => {
					server.github = linkTo();
				},
			},
		);
		await button("Link acme/widgets").click();
		await expect.element(card()).toHaveTextContent("Connected");
		expect(sent).toEqual([{ ...LINK, body: { grant: WIDGETS.grant } }]);
		expect(rowOf("Repositories")).toBeUndefined();
		await expect.element(button("Unlink")).toBeVisible();
		await expect
			.element(page.getByRole("heading", { name: "GitHub" }))
			.toHaveFocus();
	});

	// Kills a setup that needs a second press for the CI access, one that asks
	// for it twice, and a GitLab setup that a link makes the one of a GitHub
	// repository.
	test.each([
		["with no CI access", REMOVED, {}, true],
		["with a CI access that works", NOT_LINKED, GRANTED, false],
		["with no repository", { setup: noRepository() }, {}, true],
		["on GitLab", stepsOf({ ...GITLAB, key: "used" }), {}, false],
	])(
		"Link in a project with a setup %s",
		async (_, steps, ci, asksForAccess) => {
			const { sent } = await openCard(
				{ steps, ci, listed: [WIDGETS] },
				{
					answer: async (change, server) => {
						if (change.path === LINK.path) {
							server.github = linkTo();
						} else {
							server.ci = GRANTED;
						}
					},
				},
			);
			await button("Link acme/widgets").click();
			await expect.element(card()).toHaveTextContent("Connected");
			expect(sent).toEqual([
				{ ...LINK, body: { grant: WIDGETS.grant } },
				...(asksForAccess
					? [{ ...GIVE, body: { repository: "acme/widgets" } }]
					: []),
			]);
		},
	);

	// Kills a link of the holder that ends the wait of the setup's own repository
	// without a word: a CI access for the holder does, and so would a question
	// that says so.
	test.each([
		["as the list has it", undefined],
		["by its name alone, which an older list has as another one", "change"],
	] as const)(
		"Link of the holder, %s, sends the link alone while the setup's own waits",
		async (_, link) => {
			const old = repositoryOf("acme/old", link ? { link } : {});
			const { sent } = await openCard(
				{
					...STATES["back from GitHub, the one that waits open"],
					listed: [repositoryOf("acme/widgets", { link: "change" }), old],
					opens: undefined as never,
				},
				{
					answer: async (_, server) => {
						server.github = OLD_LINK;
					},
				},
			);
			await button("Link acme/old").click();
			await expect.poll(() => textOf("Status")).toBe("Connected");
			expect(page.getByRole("alertdialog").query()).toBeNull();
			expect(sent).toEqual([{ ...LINK, body: { grant: old.grant } }]);
			expect(textOf("Setup")).toBe("acme/widgets No access");
			await expect.element(button("Grant CI access")).toBeEnabled();
		},
	);

	// Kills a refused CI access that undoes the link, or that says so elsewhere.
	test("a refused CI access leaves the link, and says why in its own row", async () => {
		await openCard(
			{ steps: REMOVED, listed: [WIDGETS] },
			{
				answer: async (change, server) => {
					if (change.path === GIVE.path) {
						throw refusal("GitHub did not answer", {
							status: 503,
							code: "github_unreachable",
						});
					}
					server.github = linkTo();
					server.steps = stepsOf({ access: "removed" });
				},
			},
		);
		await button("Link acme/widgets").click();
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent(
				"Bencher did not give acme/widgets CI access: GitHub did not answer",
			);
		expect(rowOf("CI access")?.querySelector("[role=alert]")).not.toBeNull();
		await expect.element(button("Grant CI access")).toBeVisible();
		await expect.element(button("Unlink")).toBeVisible();
	});

	// Kills a link while nobody knows of the setup, which would leave the CI
	// access out without a word.
	test("Link reads a setup that did not load, and sends nothing without it", async () => {
		const { sent, server } = await openCard({
			steps: "failed",
			listed: [WIDGETS],
		});
		await button("Link acme/widgets").click();
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent("Bencher did not answer");
		expect(sent).toEqual([]);

		server.steps = REMOVED;
		await button("Link acme/widgets").click();
		await expect
			.poll(() => sent.map(({ path }) => path))
			.toEqual([LINK.path, GIVE.path]);
	});

	// Kills a link sent for a reader who left while the card read the setup for it.
	test("Link sends nothing once the reader has left the page", async () => {
		const { sent, api, client } = await openCard({
			steps: "failed",
			listed: [WIDGETS],
		});
		let answer = () => {};
		const get = vi.spyOn(api, "get").mockImplementation(
			() =>
				new Promise((resolve) => {
					answer = () =>
						resolve({ data: REMOVED, headers: new Headers() } as never);
				}),
		);
		await button("Link acme/widgets").click();
		await expect.poll(() => get.mock.calls.length).toBe(1);
		dispose?.();
		dispose = undefined;
		answer();
		await expect
			.poll(() => client.getQueryState(["console", "setup-steps", "hashbrown"]))
			.toMatchObject({ fetchStatus: "idle" });
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(sent).toEqual([]);
	});

	// Kills a link the API refuses for a sign-in more than 10 minutes old that
	// only shows the refusal, never asking the reader to sign in again, and one
	// that needs a second press of Link once they have.
	test("a link the API holds for a fresh sign-in asks for one, then links", async () => {
		list([WIDGETS]);
		const puts: string[] = [];
		let asked = 0;
		const api = createApi({
			fetch: async (input, init) => {
				if (init?.method === "PUT") {
					puts.push(String(input));
					return puts.length === 1
						? new Response(JSON.stringify({ error_code: "fresh_sign_in" }), {
								status: 403,
							})
						: new Response(JSON.stringify(linkTo().linked_repository));
				}
				const isLink = String(input).endsWith("/github");
				return new Response(
					JSON.stringify(isLink && puts.length > 1 ? linkTo() : {}),
				);
			},
			onUnauthorized: () => {},
			signInAgain: async () => {
				asked += 1;
				return true;
			},
		});
		dispose = mount(() => <Connections />, {
			api,
			path: "/hashbrown/connections",
		}).dispose;
		await button("Link acme/widgets").click();
		await expect.element(card()).toHaveTextContent("Connected");
		expect(asked).toBe(1);
		expect(puts).toEqual([`/api${LINK.path}`, `/api${LINK.path}`]);
	});

	// Kills a refused link that keeps a list whose grants the API no longer
	// takes, leaving the reader no way to start over without a reload, and a
	// refusal that does not say why.
	test("a refused link drops the list and offers Link repository again", async () => {
		await openCard(
			{ listed: [WIDGETS] },
			{
				answer: async () => {
					throw refusal("The GitHub grant is not valid: ExpiredSignature");
				},
			},
		);
		await button("Link acme/widgets").click();
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent(
				"Bencher did not link acme/widgets: The GitHub grant is not valid: ExpiredSignature",
			);
		await expect.element(button("Link repository")).toBeVisible();
		expect(card().getByRole("list").query()).toBeNull();
	});

	// Kills a button that stays live while its request is on its way, so a
	// second click sends a second request.
	test("a second click while a press is sent sends nothing more", async () => {
		const { sent } = await openCard(
			{ steps: REMOVED, listed: [WIDGETS] },
			{ answer: () => new Promise(() => {}) },
		);
		for (const name of ["Link acme/widgets", "Grant CI access"]) {
			await expect.element(button(name)).toBeVisible();
		}
		await button("Link acme/widgets").click();
		await expect.poll(() => sent.length).toBe(1);
		// A click the browser delivers whatever the button's state.
		for (const name of ["Link acme/widgets", "Grant CI access"]) {
			(button(name).element() as HTMLElement).click();
		}
		expect(sent).toHaveLength(1);
	});

	// Kills an unlink sent without the reader's confirmation, by the wrong
	// method or path, one that waits for the API to show, one that ends the CI
	// access too, and a refusal that leaves the link shown as gone or does not
	// say why.
	test("Unlink confirms, sends DELETE, and puts the link back on a refusal", async () => {
		let refuse: (error: unknown) => void = () => {};
		const { sent } = await openCard(STATES.granted, {
			answer: () =>
				new Promise((_, reject) => {
					refuse = reject;
				}),
		});
		const asked = dialog("Unlink acme/widgets?");
		await button("Unlink").click();
		await press(asked, "Cancel");
		await expect.element(asked).not.toBeInTheDocument();
		await expect.element(button("Unlink")).toHaveFocus();
		expect(sent).toEqual([]);

		await button("Unlink").click();
		await press(asked, "Unlink");
		expect(sent).toEqual([{ ...LINK, method: "DELETE", body: undefined }]);
		await expect.element(button("Link repository")).toBeVisible();

		refuse(refusal("Busy", { status: 503 }));
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent("Bencher did not unlink acme/widgets: Busy");
		expect(textOf("Status")).toContain("Connected");
		await expect.element(button("Unlink")).toBeVisible();
	});

	// Kills a link that comes back with a read from before Unlink, which ends
	// while the API still works on it.
	test("a slow read from before Unlink does not bring the link back", async () => {
		const { client, reads, server } = await openCard(STATES.granted, {
			answer: () => new Promise(() => {}),
		});
		let answer = () => {};
		server.github = new Promise((resolve) => {
			answer = () => resolve(linkTo());
		});
		reads.length = 0;
		void client.invalidateQueries({ queryKey: ["console", "github"] });
		await expect.poll(() => reads).toEqual([READS[0]]);
		server.github = linkTo();
		await button("Unlink").click();
		await press(dialog("Unlink acme/widgets?"), "Unlink");
		await expect.poll(() => rowOf("Status")).toBeUndefined();
		answer();
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(rowOf("Status")).toBeUndefined();
	});

	// Kills an Unlink that ends a link that its dialog does not name, since another
	// tab made it while the dialog was open, also one to the same repository.
	test.each([
		["another repository", linkTo("acme/new"), "acme/new"],
		[
			"the same repository again",
			linkTo("acme/widgets", { linked: NOW }),
			"acme/widgets",
		],
	])(
		"Unlink ends no other link than the one that it asked about: %s",
		async (_, github, name) => {
			const { sent, server, reads } = await openCard(STATES.granted);
			await button("Unlink").click();
			server.github = github;
			reads.length = 0;
			await press(dialog("Unlink acme/widgets?"), "Unlink");
			// Its own read, and then all again.
			await expect.poll(() => reads).toEqual([READS[0], ...READS]);
			await expect.poll(() => textOf("Status")).toBe("Connected");
			expect(textOf("Repository")).toBe(name);
			expect(sent).toEqual([]);

			await button("Unlink").click();
			await press(dialog(`Unlink ${name}?`), "Unlink");
			await expect
				.poll(() => sent)
				.toEqual([{ ...LINK, method: "DELETE", body: undefined }]);
		},
	);

	// Kills an unlink whose card still says that the link proved the CI access.
	test("after Unlink the CI access stays, and reads Not proven", async () => {
		await openCard(STATES.granted, {
			answer: async (_, server) => {
				server.github = {};
				server.ci = NOT_PROVEN;
				server.steps = stepsOf({ link: "installed" });
			},
		});
		await button("Unlink").click();
		await press(dialog("Unlink acme/widgets?"), "Unlink");
		await expect.poll(() => textOf("CI access")).toContain("Not proven");
		expect(textOf("Status")).toContain("Approved on GitHub");
	});

	// Kills a CI access removed without the reader's confirmation, by the wrong
	// method or path, or with the link, and one still shown after it.
	test("Remove confirms, sends DELETE, and leaves the link", async () => {
		const { sent } = await openCard(STATES.granted, {
			answer: async (_, server) => {
				server.ci = {};
				server.steps = stepsOf({ access: "removed" });
			},
		});
		const asked = dialog("Remove CI access for acme/widgets?");
		await button("Remove CI access").click();
		await press(asked, "Cancel");
		expect(sent).toEqual([]);

		await button("Remove CI access").click();
		await press(asked, "Remove");
		await expect.element(button("Grant CI access")).toBeVisible();
		expect(sent).toEqual([REMOVE]);
		expect(textOf("CI access")).toContain("None");
		expect(rowOf("Granted by")).toBeUndefined();
		await expect.element(button("Unlink")).toBeVisible();
	});

	// Kills a Remove that ends the CI access of a repository that its dialog does
	// not name, since another tab moved it there while the dialog was open.
	test("Remove ends no other CI access than the one that it asked about", async () => {
		const { sent, server } = await openCard(STATES.granted);
		await button("Remove CI access").click();
		server.github = {};
		server.ci = accessOf({ uuid: "d" }, "acme/new");
		server.steps = stepsOf({
			repository: "https://github.com/acme/new",
			link: "not linked",
		});
		await press(dialog("Remove CI access for acme/widgets?"), "Remove");
		await expect.poll(() => textOf("Repository")).toBe("acme/new");
		expect(sent).toEqual([]);
		expect(page.getByRole("alertdialog").query()).toBeNull();

		// Nor one that the same repository got since.
		await button("Remove CI access").click();
		server.ci = accessOf({ uuid: "e", created: NOW }, "acme/new");
		await press(dialog("Remove CI access for acme/new?"), "Remove");
		await expect.poll(() => textOf("Granted by")).toContain("Dec 28");
		expect(sent).toEqual([]);

		await button("Remove CI access").click();
		await press(dialog("Remove CI access for acme/new?"), "Remove");
		await expect.poll(() => sent).toEqual([REMOVE]);
	});

	// Kills a Grant CI access that names another repository than its row, asks
	// to replace one, or sends more than one request.
	test.each([
		["the linked one", STATES["no setup, and a link"], "acme/widgets"],
		[
			"the setup's own, on a server with no app",
			STATES["no GitHub App, not used for 7 days"],
			"acme/widgets",
		],
		[
			"the setup's own, after Remove on a server with no app",
			STATES["no GitHub App, removed"],
			"acme/widgets",
		],
		[
			"the new owner's",
			STATES["no GitHub App, the owner changed"],
			"globex/widgets",
		],
		[
			"the new name",
			STATES["the repository was renamed"],
			"acme-robotics/warehouse-routing-simulation",
		],
		[
			"the holder, which has only a link",
			STATES["held by the link of acme/old alone"],
			"acme/old",
		],
		[
			"the one that waits, once acme/old ran out",
			{
				ci: accessOf({ expiration: "2026-12-20T00:00:00Z" }, "acme/old"),
				steps: {
					setup: {
						...setupOf({ link: "not linked" }),
						ci: { access: "key", proven: false, job: "wait" },
					},
				},
			} as const,
			"acme/widgets",
		],
	])("Grant CI access names %s", async (_, state, repository) => {
		const { sent } = await openCard(state, {
			answer: async (_, server) => {
				server.ci = accessOf({}, repository);
				server.steps = stepsOf({
					repository: `https://github.com/${repository}`,
				});
			},
		});
		expect(textOf("Repository")).toBe(repository);
		await button("Grant CI access").click();
		await expect.element(button("Remove CI access")).toBeVisible();
		expect(sent).toEqual([{ ...GIVE, body: { repository } }]);
	});

	// Kills a refused grant that keeps the old name, so each next press is
	// refused too.
	test("after a refusal that names the new owner, the next press sends its name", async () => {
		const { sent, reads } = await openCard(
			STATES["the owner changed on GitHub"],
			{
				answer: async (_, server) => {
					if (sent.length > 1) {
						return;
					}
					server.github = {};
					server.steps = stepsOf({
						access: "owner_changed",
						link: "not linked",
						repository: "https://github.com/globex/widgets",
					});
					throw refusal("The repository is globex/widgets now", {
						code: "ci_repository_moved",
					});
				},
			},
		);
		reads.length = 0;
		await button("Grant CI access").click();
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent(
				"Bencher did not give acme/widgets CI access: The repository is globex/widgets now",
			);
		expect(reads).toEqual(READS);
		expect(textOf("Repository")).toContain("globex/widgets");
		await button("Grant CI access").click();
		await expect.poll(() => sent.length).toBe(2);
		expect(sent[1]?.body).toEqual({ repository: "globex/widgets" });
	});

	// Kills a server with no app that seems to have one that did not load, for as
	// long as the card reads again.
	test("on a server with no app no row comes and goes with a press", async () => {
		const { reads, sent } = await openCard(STATES["no GitHub App, removed"], {
			answer: async (_, server) => {
				server.github = new Promise(() => {});
				server.ci = NOT_PROVEN;
				server.steps = stepsOf({ link: undefined });
			},
		});
		reads.length = 0;
		await button("Grant CI access").click();
		await expect.poll(() => reads).toEqual(READS);
		await expect.poll(() => textOf("CI access")).toBe("Not proven");
		expect(rowOf("Status")).toBeUndefined();
		expect(sent).toHaveLength(1);
	});

	// Kills the reason of an old press that stays beside one that worked.
	test("a press that works after a refused one has no alert", async () => {
		atNow();
		const { sent } = await openCard(STATES["no setup, and a link"], {
			answer: async (_, server) => {
				if (sent.length === 1) {
					throw refusal("Busy", { status: 503 });
				}
				server.ci = NOT_PROVEN;
			},
		});
		await button("Grant CI access").click();
		await expect.element(card().getByRole("alert")).toBeVisible();
		await button("Grant CI access").click();
		await expect.element(button("Remove CI access")).toBeVisible();
		expect(card().getByRole("alert").query()).toBeNull();
	});

	// Kills a lost answer that says the press did nothing: nobody knows.
	test("a lost answer says so, and the reads say what holds", async () => {
		atNow();
		await openCard(STATES["no setup, and a link"], {
			answer: async (_, server) => {
				server.ci = NOT_PROVEN;
				throw new ApiError(undefined, "network", "Failed to fetch");
			},
		});
		await button("Grant CI access").click();
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent("Bencher did not answer");
		await expect.element(button("Remove CI access")).toBeVisible();
	});

	// Kills a change that does not name what ends, one with no confirmation, and
	// one that the API takes for a grant that keeps the other repository.
	test("Change repository names both ends, and sends 1 PUT that replaces", async () => {
		const { sent } = await openCard(STATES["held by acme/old"], {
			answer: async (_, server) => {
				server.github = {};
				server.ci = NOT_PROVEN;
				server.steps = NOT_LINKED;
			},
		});
		const asked = dialog("Change the repository to acme/widgets?");
		await button("Change repository").click();
		expect(endsOf(asked)).toEqual([
			"GitHub: acme/old unlinked",
			"CI access: acme/old removed",
		]);
		await press(asked, "Cancel");
		expect(sent).toEqual([]);

		await button("Change repository").click();
		await press(asked, "Change");
		await expect.poll(() => rowOf("Setup")).toBeUndefined();
		expect(sent).toEqual([
			{ ...GIVE, body: { repository: "acme/widgets", replace: true } },
		]);
		expect(textOf("Repository")).toBe("acme/widgets");
	});

	// Kills a dialog that ends what the other repository does not have.
	test("Change repository names only what the other one has", async () => {
		await openCard({ github: OLD_LINK, steps: stepsOf(HELD) });
		await button("Change repository").click();
		const asked = dialog("Change the repository to acme/widgets?");
		expect(endsOf(asked)).toEqual(["GitHub: acme/old unlinked"]);
	});

	// Kills a change whose dialog leaves out what the card could not read.
	test.each([
		["ci", "CI access"],
		["github", "Status"],
	] as const)(
		"Change repository waits for the read of %s, and then names both ends",
		async (read, label) => {
			const held = STATES["held by acme/old"] ?? {};
			const { server } = await openCard({ ...held, [read]: "failed" });
			expect(textOf("Setup")).toBe("acme/widgets No access");
			expect(button("Change repository").query()).toBeNull();

			server[read] = { github: OLD_LINK, ci: accessOf({}, "acme/old") }[read];
			await button(`Retry ${label}`).click();
			await button("Change repository").click();
			expect(endsOf(dialog("Change the repository to acme/widgets?"))).toEqual([
				"GitHub: acme/old unlinked",
				"CI access: acme/old removed",
			]);
		},
	);

	// Kills a refused change whose row keeps the name that the API refuses.
	test("after a refused change the Setup row has the new owner's name", async () => {
		await openCard(STATES["held by acme/old"], {
			answer: async (_, server) => {
				server.steps = stepsOf({
					...HELD,
					repository: "https://github.com/globex/widgets",
				});
				throw refusal("The repository is globex/widgets now", {
					code: "ci_repository_moved",
				});
			},
		});
		await button("Change repository").click();
		await press(dialog("Change the repository to acme/widgets?"), "Change");
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent(
				"Bencher did not change the repository to acme/widgets: The repository is globex/widgets now",
			);
		expect(rowOf("Setup")?.querySelector("[role=alert]")).not.toBeNull();
		expect(textOf("Setup")).toContain("globex/widgets");
		await expect.element(button("Change repository")).toHaveFocus();
	});

	// Kills an error that goes with the row that it was in.
	test("a refusal shows although its row is gone", async () => {
		await openCard(STATES["held by acme/old"], {
			answer: async (_, server) => {
				server.steps = NOT_LINKED;
				throw refusal("Nothing waits");
			},
		});
		await button("Change repository").click();
		await press(dialog("Change the repository to acme/widgets?"), "Change");
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent("Nothing waits");
		expect(rowOf("Setup")).toBeUndefined();
	});
});

/** A setup of a checkout with no remote. */
function noRepository() {
	return {
		...setupOf({ repository: undefined, link: undefined }),
		server_github: false,
	};
}

describe("the repositories of a return", () => {
	// Kills repositories listed for a project other than the one they were
	// listed for.
	test("a list for another project is not shown", async () => {
		list([WIDGETS], "bagge-farm");
		await openCard();
		await expect.element(button("Link repository")).toBeVisible();
		expect(button("Link acme/widgets").query()).toBeNull();
	});

	// Kills a Link that cannot say which link it ends, since nobody has read it.
	test("the list waits for a link that did not load", async () => {
		const { server } = await openCard({
			github: "failed",
			steps: REMOVED,
			listed: [WIDGETS],
		});
		expect(rowOf("Repositories")).toBeUndefined();
		server.github = {};
		await button("Retry Status").click();
		await expect.element(button("Link acme/widgets")).toBeVisible();
	});

	// Kills a Link offered for a repository with no grant, which the API would
	// refuse, an approval left unmarked or without its way to GitHub, and the
	// list without Install on GitHub for a repository that is not in it.
	test("a repository waiting for approval has no Link and links to its installation", async () => {
		const { grant: _grant, ...waits } = repositoryOf("bagge-farm/diner", {
			installation_url: "https://github.example/settings/installations/2",
			permission: "approval_required",
		});
		const { left } = await openCard({ listed: [WIDGETS, waits] });
		await expect
			.element(
				card().getByRole("link", {
					name: "Approve on GitHub: bagge-farm/diner",
				}),
			)
			.toHaveAttribute(
				"href",
				"https://github.example/settings/installations/2",
			);
		await expect.element(card()).toHaveTextContent("Approval required");
		expect(button("Link bagge-farm/diner").query()).toBeNull();
		await expect.element(button("Link acme/widgets")).toBeVisible();
		// While the list shows, the link is already underway.
		expect(button("Link repository").query()).toBeNull();

		await button("Install on GitHub").click();
		await expect.poll(() => left.mock.calls).toEqual([[INSTALL]]);
	});

	// Kills a setup that starts again with no question, and one that asks for a
	// repository that changes nothing.
	test("one that the setup starts again with asks first, and no other one", async () => {
		const plain = repositoryOf("acme/plain");
		for (const [repository, steps, asks] of [
			[GATEWAY, REMOVED, true],
			[WIDGETS, REMOVED, false],
			[plain, {}, false],
		] as const) {
			const { sent, dispose } = await openCard(
				{ github: OLD_LINK, steps, listed: [repository] },
				{ answer: () => new Promise(() => {}) },
			);
			const { full_name, grant } = repository;
			await button(`Link ${full_name}`).click();
			if (asks) {
				const asked = dialog(`Change the repository to ${full_name}?`);
				expect(endsOf(asked)).toEqual([
					"GitHub: acme/old unlinked",
					"Setup: acme/widgets restarted",
				]);
				expect(sent).toEqual([]);
				await press(asked, "Change");
			}
			await expect.poll(() => sent).toEqual([{ ...LINK, body: { grant } }]);
			dispose();
		}
	});

	// Kills a request that the API refuses, a dialog before the CI access is
	// gone, and a list that goes with it.
	test("one that the API would refuse says who has the CI access, and works after Remove", async () => {
		const { sent } = await openCard(
			{ ci: NOT_PROVEN, steps: NOT_LINKED, listed: [DINER, GATEWAY] },
			{
				answer: async (change, server) => {
					if (change.method === "DELETE") {
						server.ci = {};
						server.steps = REMOVED;
					} else if (change.path === LINK.path) {
						server.github = linkTo("acme/diner");
					} else {
						server.ci = accessOf({}, "acme/diner");
						server.steps = stepsOf({
							repository: "https://github.com/acme/diner",
						});
					}
				},
			},
		);
		const row = () => button("Link acme/diner").element().closest("li");
		await button("Link acme/diner").click();
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent("acme/widgets has CI access");
		expect(row()?.querySelector("[role=alert]")).not.toBeNull();
		await expect
			.element(button("Remove CI access for acme/widgets"))
			.toHaveAttribute("aria-haspopup", "dialog");
		expect(page.getByRole("alertdialog").query()).toBeNull();
		expect(sent).toEqual([]);

		await button("Remove CI access for acme/widgets").click();
		await press(dialog("Remove CI access for acme/widgets?"), "Remove");
		await expect.poll(() => row()?.textContent).not.toContain("has CI access");
		expect(sent).toEqual([REMOVE]);

		await button("Link acme/diner").click();
		await press(dialog("Change the repository to acme/diner?"), "Change");
		await expect.element(card()).toHaveTextContent("Connected");
		expect(sent.slice(1)).toEqual([
			{ ...LINK, body: { grant: DINER.grant } },
			{ ...GIVE, body: { repository: "acme/diner" } },
		]);
	});

	// Kills a dialog that says that the setup's own repository starts its setup
	// again, on the ordinary way back of one that waits.
	test("the setup's own one links at once after Remove", async () => {
		const own = repositoryOf("acme/widgets", { link: "refused" });
		const { sent } = await openCard(
			{
				ci: accessOf({}, "acme/old"),
				steps: stepsOf(HELD),
				listed: [own],
			},
			{
				answer: async (change, server) => {
					if (change.method === "DELETE") {
						server.ci = {};
						server.steps = REMOVED;
					} else if (change.path === LINK.path) {
						server.github = linkTo();
					} else {
						server.ci = GRANTED;
					}
				},
			},
		);
		await button("Link acme/widgets").click();
		await button("Remove CI access for acme/old").click();
		await press(dialog("Remove CI access for acme/old?"), "Remove");
		await expect.element(button("Grant CI access")).toBeVisible();

		await button("Link acme/widgets").click();
		await expect.element(card()).toHaveTextContent("Connected");
		expect(sent.slice(1)).toEqual([
			{ ...LINK, body: { grant: own.grant } },
			{ ...GIVE, body: { repository: "acme/widgets" } },
		]);
	});

	// Kills the same dialog beside the link of a holder whose app is gone, and
	// one that does not name that link.
	test("the setup's own one beside a dead link asks for the link alone", async () => {
		await openCard(STATES["back from GitHub, the one that waits open"]);
		expect(endsOf(dialog("Change the repository to acme/widgets?"))).toEqual([
			"GitHub: acme/old unlinked",
		]);
	});

	// Kills a Link that goes by the list alone once a press on the card has
	// changed the CI access: the API refuses it, and the list goes with it.
	test("after Grant CI access every other one says who has it", async () => {
		atNow();
		const plain = repositoryOf("acme/plain");
		const { sent } = await openCard(
			{ steps: REMOVED, listed: [WIDGETS, GATEWAY, plain] },
			{
				answer: async (_, server) => {
					server.ci = NOT_PROVEN;
					server.steps = stepsOf({ link: "installed" });
				},
			},
		);
		await button("Grant CI access").click();
		await expect.element(button("Remove CI access")).toBeVisible();
		sent.length = 0;
		for (const { full_name } of [GATEWAY, plain]) {
			const link = button(`Link ${full_name}`);
			await link.click();
			await expect
				.poll(() => link.element().closest("li")?.textContent)
				.toContain("acme/widgets has CI access");
			await expect
				.element(button("Remove CI access for acme/widgets"))
				.toBeVisible();
			expect(page.getByRole("alertdialog").query()).toBeNull();
		}
		expect(sent).toEqual([]);
		// The one that has it still links.
		await button("Link acme/widgets").click();
		await expect
			.poll(() => sent)
			.toEqual([{ ...LINK, body: { grant: WIDGETS.grant } }]);
	});

	// Kills a dialog that leaves out the setup, since nobody had read it.
	test("with the setup unread, Link reads it before it asks", async () => {
		const { server, sent } = await openCard({
			steps: "failed",
			listed: [GATEWAY],
		});
		server.steps = REMOVED;
		await button("Link acme/gateway").click();
		const asked = dialog("Change the repository to acme/gateway?");
		await expect.element(asked).toBeVisible();
		expect(endsOf(asked)).toEqual(["Setup: acme/widgets restarted"]);
		expect(sent).toEqual([]);
	});

	// Kills the holder that is turned away under its new name, with a second press
	// that does the same, since nobody read that it is the holder.
	test("with the setup unread, the holder under a new name links", async () => {
		const moved = repositoryOf("acme/moved");
		const { server, sent } = await openCard({
			ci: accessOf({}, "acme/old"),
			steps: "failed",
			listed: [moved],
		});
		await button("Link acme/moved").click();
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent("Bencher did not answer");
		expect(rowOf("Repositories")?.textContent).not.toContain("has CI access");
		server.steps = stepsOf(HELD);
		await button("Link acme/moved").click();
		await expect
			.poll(() => sent)
			.toEqual([{ ...LINK, body: { grant: moved.grant } }]);
	});

	// Kills a Remove that names no repository, and a Link that asks to change a
	// project whose CI access nobody has read.
	test("with the CI access unread, one that the API would refuse only says so", async () => {
		const { sent } = await openCard({
			ci: "failed",
			steps: NOT_LINKED,
			listed: [DINER],
		});
		await button("Link acme/diner").click();
		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent("Another repository has CI access");
		expect(
			card()
				.getByRole("button", { name: /^Remove/ })
				.query(),
		).toBeNull();
		expect(page.getByRole("alertdialog").query()).toBeNull();
		expect(sent).toEqual([]);
	});

	// Kills a recheck armed with no return's list, one that leaves out a read,
	// and one a Link that spends the list does not stop.
	test("the card reads all again only while a return's list stands", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		const { reads } = await openCard();
		await vi.advanceTimersByTimeAsync(2 * recheck.after);
		expect(reads).toEqual(READS);

		reads.length = 0;
		list([WIDGETS]);
		await expect.element(button("Link acme/widgets")).toBeVisible();
		await vi.advanceTimersByTimeAsync(2 * recheck.after);
		expect(reads).toEqual(READS);

		await button("Link acme/widgets").click();
		await expect.element(button("Link repository")).toBeVisible();
		reads.length = 0;
		await vi.advanceTimersByTimeAsync(2 * recheck.after);
		expect(reads).toEqual([]);
	});
});

describe("a read that fails", () => {
	// Kills a read that fails with the others, a Retry that asks for more than
	// its own, and one that takes the rows or the focus away while it asks.
	test.each([
		["Status", "github", 0, "Connected"],
		["CI access", "ci", 1, "Granted"],
		["Setup", "steps", 2, undefined],
	] as const)(
		"of the row %s has its own Retry",
		async (label, read, at, word) => {
			const { server, reads } = await openCard({
				...STATES.granted,
				[read]: "failed",
			});
			expect(textOf(label)).toMatch(/^Did not load/);
			expect(
				card()
					.getByRole("button", { name: /^Retry/ })
					.elements(),
			).toHaveLength(1);
			reads.length = 0;
			await button(`Retry ${label}`).click();
			await expect.poll(() => reads).toEqual([READS[at]]);
			await expect.element(button(`Retry ${label}`)).toHaveFocus();
			expect(rowOf("Repository")).toBeDefined();

			server[read] = { github: linkTo(), ci: GRANTED, steps: stepsOf() }[read];
			await button(`Retry ${label}`).click();
			await expect.poll(() => textOf(label)).toBe(word);
			// What took the button's place has the focus, or the card once its row is gone.
			const place = () =>
				document.activeElement?.closest(".formrow") ??
				document.activeElement?.textContent;
			await expect.poll(place).toBe(rowOf(label) ?? "GitHub");
		},
	);

	// Kills a card that waits for good, or says that there is nothing, on an
	// answer that is no object, which only something before the API sends.
	test.each([
		["Status", "github"],
		["CI access", "ci"],
		["Setup", "steps"],
	] as const)(
		"of the row %s is also an answer with nothing",
		async (label, read) => {
			const { server } = await openCard({ ...STATES.granted, [read]: null });
			expect(textOf(label)).toBe("Did not load");
			server[read] = { github: linkTo(), ci: GRANTED, steps: stepsOf() }[read];
			await button(`Retry ${label}`).click();
			await expect
				.poll(() => rowOf(label)?.textContent ?? "")
				.not.toContain("Did not load");
		},
	);

	// Kills an answer from before a press, shown as what holds after it.
	test("after a press leaves no word of before it", async () => {
		await openCard(STATES.granted, {
			answer: async (_, server) => {
				server.ci = refusal("Busy", { status: 503 });
			},
		});
		await button("Remove CI access").click();
		await press(dialog("Remove CI access for acme/widgets?"), "Remove");
		await expect.poll(() => textOf("CI access")).toMatch(/^Did not load/);
		expect(button("Remove CI access").query()).toBeNull();
	});

	// Kills a page that is empty until the slowest read is there, with nothing
	// that says so, and a card that draws before each read has answered.
	test.each(READS)(
		"the card waits for %s behind 1 skeleton",
		async (slowest) => {
			const answer = { data: {}, headers: new Headers() } as never;
			let release = () => {};
			const { api } = fakeApi(undefined, (path) =>
				path === slowest
					? new Promise((resolve) => {
							release = () => resolve(answer);
						})
					: Promise.resolve(answer),
			);
			const mounted = mount(() => <Connections />, {
				api,
				path: "/hashbrown/connections",
			});
			dispose = mounted.dispose;
			await expect.poll(() => mounted.client.isFetching()).toBe(1);
			// The card's own code would else be what it waits for.
			await import("./GitHubCard");
			await new Promise((resolve) => setTimeout(resolve, 0));
			expect(card().element().querySelectorAll(".ui-skeleton")).toHaveLength(1);
			expect(card().element().querySelector(".formrow")).toBeNull();

			release();
			await expect.poll(() => rowOf("Repository")).toBeDefined();
		},
	);
});

// Kills a dialog that Escape does not leave, or that acts on the way out.
test("Escape leaves each dialog with nothing sent, and the focus on its button", async () => {
	const { sent } = await openCard(STATES["held by acme/old"]);
	for (const name of ["Unlink", "Remove CI access", "Change repository"]) {
		await expect
			.element(button(name))
			.toHaveAttribute("aria-haspopup", "dialog");
		await button(name).click();
		await expect.element(page.getByRole("alertdialog")).toBeVisible();
		await userEvent.keyboard("{Escape}");
		await expect.element(page.getByRole("alertdialog")).not.toBeInTheDocument();
		await expect.element(button(name)).toHaveFocus();
	}
	expect(sent).toEqual([]);
});
