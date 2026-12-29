import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import {
	MemoryRouter,
	Route,
	createMemoryHistory,
	useParams,
} from "@solidjs/router";
import { QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { Suspense } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, describe, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import {
	GitHubInstallationPermission,
	type JsonGitHubRepositories,
	type JsonGitHubRepository,
	type JsonProjectGitHub,
	LinkedRepositoryReason,
	LinkedRepositoryStatus,
	SetupLink,
} from "../../types/bencher";
import { AccountContext } from "../account/context";
import type { Reader } from "../reader";
import { ApiError } from "../api";
import { RETURN_KEY } from "../astro/githubReturn";
import { type CacheStore, persistCache } from "../cache";
import { CONSOLE_PATH, PROJECTS_PATH } from "../paths";
import { ProjectContext } from "../project";
import Connections, {
	githubQuery,
	hold,
	recheck,
} from "../settings/Connections";
import { type Sent, bootstrapOf, fakeApi } from "../settings/testing";
import { answerFor, keepAnswer } from "../setup/answer";
import { LEFT_KEY, away } from "../setup/left";
import GitHub from "./GitHub";

let dispose: (() => void) | undefined;

afterEach(() => {
	dispose?.();
	dispose = undefined;
	hold(undefined);
	keepAnswer("hashbrown", undefined);
	vi.useRealTimers();
	Reflect.deleteProperty(window, RETURN_KEY);
	localStorage.clear();
	sessionStorage.clear();
	vi.restoreAllMocks();
});

const READER: Reader = {
	uuid: "u",
	name: "Muriel Bagge",
	slug: "muriel-bagge",
};

const GRANT = "eyJhbGciOiJIUzI1NiJ9.eyJyZXBvIjoxfQ.Z3JhbnQ";
const CODE = "github-code";
/** A link state as the API signs one: its claims name the project's UUID. */
const STATE = `eyJhbGciOiJIUzI1NiJ9.${btoa(JSON.stringify({ sub: "u", project: "p" })).replace(/=+$/, "")}.c2ln`;

const EXCHANGED: JsonGitHubRepositories = {
	project: "hashbrown",
	repositories: [
		{
			full_name: "pompeii-llc/hashbrown",
			installation: 1,
			installation_url: "https://github.example/organizations/pompeii-llc",
			permission: GitHubInstallationPermission.Granted,
			grant: GRANT,
		},
	],
};

/**
 * The return page under the console's base, with what its first script took
 * from GitHub's URL, beside the project pages it moves to, which draw
 * Connections; with `persisted`, the cache saves what it holds as the
 * console's does, to a store that keeps it as text.
 */
const open = (
	kept: { code?: string; state?: string; action?: string },
	{
		answer,
		read = async () => answered({}),
		persisted = false,
		cached = [],
	}: {
		answer: (sent: Sent) => Promise<unknown>;
		read?: (path: string) => Promise<never>;
		persisted?: boolean;
		/** What the cache already holds from before the reader left for GitHub, by query key. */
		cached?: [unknown[], unknown][];
	},
) => {
	const { api, sent } = fakeApi(answer, read);
	const client = new QueryClient({
		defaultOptions: {
			queries: { retry: false, staleTime: Number.POSITIVE_INFINITY },
		},
	});
	client.setQueryData(["console", "project", "hashbrown"], bootstrapOf());
	for (const [key, data] of cached) {
		client.setQueryData(key, data);
	}
	const saved: string[] = [];
	const persister = persisted
		? persistCache(client, recording(saved), READER.uuid, "build", {
				delay: 0,
			})
		: undefined;
	Reflect.set(window, RETURN_KEY, kept);
	const history = createMemoryHistory();
	history.set({ value: `${CONSOLE_PATH}/github`, replace: true });
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	const stop = render(
		() => (
			<QueryClientProvider client={client}>
				<AccountContext.Provider
					value={{
						api,
						reader: () => READER,
						keepUser: () => {},
						signOut: () => {},
					}}
				>
					<MemoryRouter history={history} base={CONSOLE_PATH}>
						<Route
							path="/github"
							component={() => (
								<Suspense fallback={<p>Suspended</p>}>
									<GitHub />
								</Suspense>
							)}
						/>
						<Route
							path="/projects/:project/setup"
							component={() => <h1>The setup page</h1>}
						/>
						<Route
							path="/projects/:project/connections"
							component={() => {
								const params = useParams();
								return (
									<ProjectContext.Provider
										value={{
											api,
											slug: () => params.project ?? "",
											route: "/projects",
										}}
									>
										<Suspense fallback={<p>Suspended</p>}>
											<Connections />
										</Suspense>
									</ProjectContext.Provider>
								);
							}}
						/>
					</MemoryRouter>
				</AccountContext.Provider>
			</QueryClientProvider>
		),
		root,
	);
	dispose = () => {
		persister?.stop();
		stop();
		root.remove();
	};
	return { api, sent, history, persister, saved };
};

/** A read's answer, for a `read` stub. */
const answered = (data: unknown) => ({ data, headers: new Headers() }) as never;

// Kills a page that looks for the code and the state in its URL, which its
// first script already emptied, rather than in the page's memory.
// Kills one that takes a person who installed the app on their own trip for an
// administrator.
test("the exchange sends the code and the state the first script kept", async () => {
	for (const action of [undefined, "install"]) {
		const { sent } = open(
			{ code: CODE, state: STATE, ...(action ? { action } : {}) },
			{ answer: () => new Promise(() => {}) },
		);
		await expect.poll(() => sent.length).toBe(1);
		expect(sent[0]).toEqual({
			method: "POST",
			path: "/v0/github/exchange",
			body: { code: CODE, state: STATE },
		});
		dispose?.();
	}
});

// Kills a refusal swallowed or shown without the API's message, and a page
// that strands the reader with no way back to the project the state names.
test("a refused exchange shows the API's message and the way back", async () => {
	open(
		{ code: CODE, state: STATE },
		{
			answer: async () => {
				throw new ApiError(
					400,
					"client",
					JSON.stringify({
						message: "The GitHub link state is not valid: ExpiredSignature",
					}),
				);
			},
		},
	);
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent(
			"Bencher did not read your GitHub repositories: The GitHub link state is not valid: ExpiredSignature",
		);
	await expect
		.element(page.getByRole("link", { name: "Back to the project" }))
		.toHaveAttribute("href", `${PROJECTS_PATH}/p/connections`);
});

// Kills a return with no code sent to the API as if it had one.
test("a return without a code asks the API nothing", async () => {
	const { sent } = open({ state: STATE }, { answer: async () => EXCHANGED });
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Bencher did not read your GitHub repositories");
	await expect
		.element(page.getByRole("link", { name: "Back to the project" }))
		.toBeVisible();
	expect(sent).toEqual([]);
});

// Kills a return with no state sent to the API, which would only refuse it.
test("a return without a state asks the API nothing", async () => {
	const { sent } = open({ code: CODE }, { answer: async () => EXCHANGED });
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Bencher did not read your GitHub repositories");
	expect(sent).toEqual([]);
});

// An administrator who approves the request of somebody else comes from GitHub
// with no state of theirs. Kills one who is told of a failure, or who waits for
// more, and a code of theirs that is exchanged.
test("an administrator who approved the app is told that it is there", async () => {
	for (const kept of [
		{ action: "install" },
		{ action: "update", code: CODE },
	]) {
		const { sent } = open(kept, { answer: async () => EXCHANGED });
		await expect
			.element(page.getByRole("status"))
			.toHaveTextContent("Bencher is installed on GitHub");
		await expect
			.element(page.getByRole("link", { name: "Projects" }))
			.toHaveAttribute("href", PROJECTS_PATH);
		expect(page.getByRole("alert").query()).toBeNull();
		expect(document.querySelector("main .ui-skeleton")).toBeNull();
		expect(sent).toEqual([]);
		dispose?.();
	}
});

// Kills an exchange that does not open the project's Connections with its
// repositories, and grants kept anywhere the browser stores: the persisted
// query cache, localStorage, or sessionStorage.
test("a return opens Connections with the repositories, and no grant is stored", async () => {
	const { history, persister, saved } = open(
		{ code: CODE, state: STATE },
		{
			answer: async () => EXCHANGED,
			read: async (path) =>
				answered(
					path === "/v0/projects/hashbrown/github" ? {} : { authorize: "" },
				),
			persisted: true,
		},
	);
	await expect
		.element(page.getByRole("button", { name: "Link pompeii-llc/hashbrown" }))
		.toBeVisible();
	expect(history.get()).toBe(`${PROJECTS_PATH}/hashbrown/connections`);

	await persister?.flush();
	const stored = saved.join("");
	// The cache saved what the page read, so its store is no empty check.
	expect(stored).toContain(
		JSON.stringify(githubQuery(fakeApi().api, "hashbrown").queryKey),
	);
	expect(stored).not.toContain(GRANT);
	expect(JSON.stringify({ ...localStorage })).not.toContain(GRANT);
	expect(JSON.stringify({ ...sessionStorage })).not.toContain(GRANT);
});

const LINK = "/v0/projects/hashbrown/github";
const DISCONNECTED: JsonProjectGitHub = {
	linked_repository: {
		full_name: "pompeii-llc/hashbrown",
		status: LinkedRepositoryStatus.Disconnected,
		reason: LinkedRepositoryReason.Uninstalled,
		user: { uuid: "u", name: "Muriel Bagge", slug: "muriel-bagge" },
		linked: "2026-09-02T10:00:00Z",
	},
};
const CONNECTED: JsonProjectGitHub = {
	linked_repository: {
		...(DISCONNECTED.linked_repository as NonNullable<
			JsonProjectGitHub["linked_repository"]
		>),
		status: LinkedRepositoryStatus.Connected,
		reason: undefined,
	},
};
const card = () => page.getByRole("region", { name: "GitHub" });

// Kills a return that shows the link the cache held from before the reader
// left for GitHub, where an install reconnected it in the meantime.
test("a return reads the link again rather than the one cached before it", async () => {
	open(
		{ code: CODE, state: STATE },
		{
			answer: async () => EXCHANGED,
			read: async (path) =>
				answered(path === LINK ? CONNECTED : { authorize: "" }),
			cached: [
				[githubQuery(fakeApi().api, "hashbrown").queryKey, DISCONNECTED],
			],
		},
	);
	await expect
		.element(page.getByRole("button", { name: "Link pompeii-llc/hashbrown" }))
		.toBeVisible();
	await expect.element(card()).toHaveTextContent("Connected");
	await expect.element(card()).not.toHaveTextContent("Disconnected");
});

// Kills a return that reads the link only before GitHub tells the API about
// the installation, which can land seconds after the reader is back, and a
// card that keeps reading it after that once.
test("a link the API reconnects soon after the return shows as connected", async () => {
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	let reads = 0;
	open(
		{ code: CODE, state: STATE },
		{
			answer: async () => EXCHANGED,
			read: async (path) => {
				if (path !== LINK) {
					return answered({ authorize: "" });
				}
				reads += 1;
				return answered(reads === 1 ? DISCONNECTED : CONNECTED);
			},
		},
	);
	await expect.element(card()).toHaveTextContent("Disconnected");
	expect(reads).toBe(1);
	await vi.advanceTimersByTimeAsync(4 * recheck.after);
	await expect.element(card()).not.toHaveTextContent("Disconnected");
	await expect.element(card()).toHaveTextContent("Connected");
	expect(reads).toBe(2);
});

/** A link state that the setup page started. */
const SETUP_STATE = `eyJhbGciOiJIUzI1NiJ9.${btoa(JSON.stringify({ sub: "u", project: "p", setup: true })).replace(/=+$/, "")}.c2ln`;
const SETUP_PAGE = `${PROJECTS_PATH}/hashbrown/setup`;
const CI = "/v0/projects/hashbrown/ci";
const NAME = "pompeii-llc/hashbrown";
/** GitHub's answer for the setup's own repository, unless it is told otherwise. */
const setupExchanged = (
	repository: Partial<JsonGitHubRepository> = {},
): JsonGitHubRepositories => ({
	...EXCHANGED,
	setup: true,
	repositories: EXCHANGED.repositories.map((own) => ({
		...own,
		link: SetupLink.Own,
		...repository,
	})),
});
/** An API error as the console reads one. */
const refusal = (status: number, code: string, message = "The API's reason") =>
	new ApiError(
		status,
		status === 404 ? "not_found" : "client",
		JSON.stringify({ message, error_code: code }),
	);
const setupPage = () => page.getByRole("heading", { name: "The setup page" });

describe("a return to a setup", () => {
	/** The return of a trip that the setup page started. */
	const back = ({
		access,
		exchanged = setupExchanged(),
		refuse = {},
		kept = { code: CODE, state: SETUP_STATE },
	}: {
		/** The project's CI access, if it has one. */
		access?: object;
		exchanged?: JsonGitHubRepositories;
		/** The refusals that each change still gets, by its method and path. */
		refuse?: Record<string, ApiError[]>;
		kept?: { code?: string; state?: string; action?: string };
	} = {}) => {
		const reads: string[] = [];
		const opened = open(kept, {
			answer: async ({ method, path }) => {
				const refused = refuse[`${method} ${path}`]?.shift();
				if (refused) {
					throw refused;
				}
				return path === "/v0/github/exchange" ? exchanged : {};
			},
			read: async (path) => {
				reads.push(path);
				if (path === CI) {
					return answered({ access });
				}
				return answered({
					authorize: `https://github.example/login/oauth/authorize?state=${SETUP_STATE}`,
					install: `https://github.example/apps/bencher/installations/new?state=${SETUP_STATE}`,
				});
			},
		});
		const changes = () =>
			opened.sent.map(({ method, path, body }) => [method, path, body]);
		return { ...opened, reads, changes };
	};
	const EXCHANGE = [
		"POST",
		"/v0/github/exchange",
		{ code: CODE, state: SETUP_STATE },
	];
	const LINKED = ["PUT", LINK, { grant: GRANT }];
	const GRANTED = ["PUT", CI, { repository: NAME }];
	const live = { repository: NAME, expiration: "2099-01-01T00:00:00Z" };

	// Kills a trip from the setup page that ends in Connections, or that needs
	// a second press for the link or for the CI access.
	test("the press links the repository, then asks once for the CI access", async () => {
		const { changes, history } = back();
		await expect.element(setupPage()).toBeVisible();
		expect(history.get()).toBe(SETUP_PAGE);
		expect(changes()).toEqual([EXCHANGE, LINKED, GRANTED]);
	});

	// Kills a second access asked for beside one that works.
	test("a live access is not asked for again", async () => {
		for (const access of [live, { last_used: "2026-12-28T10:00:00Z" }]) {
			const { changes } = back({ access });
			await expect.element(setupPage()).toBeVisible();
			expect(changes()).toEqual([EXCHANGE, LINKED]);
			dispose?.();
		}
	});

	// Kills an access that ended, or that nobody used in time, taken for one
	// that works.
	test("an access that ended is asked for again", async () => {
		for (const access of [
			{ ...live, ended: "2026-12-28T10:00:00Z" },
			{ expiration: "2026-12-01T00:00:00Z" },
		]) {
			const { changes } = back({ access });
			await expect.element(setupPage()).toBeVisible();
			expect(changes()).toEqual([EXCHANGE, LINKED, GRANTED]);
			dispose?.();
		}
	});

	// Kills a link to a repository that nobody approved, by its name or by its
	// place in the list, and an answer that the setup page never says.
	test("only the setup's own repository is linked", async () => {
		for (const link of [SetupLink.Change, SetupLink.Refused, undefined]) {
			const { changes, history } = back({
				exchanged: setupExchanged({ link } as Partial<JsonGitHubRepository>),
			});
			await expect.element(setupPage()).toBeVisible();
			expect(history.get()).toBe(SETUP_PAGE);
			expect(changes()).toEqual([EXCHANGE]);
			expect(answerFor("hashbrown")).toEqual({ kind: "missing" });
			dispose?.();
		}
	});

	// Kills a renamed repository that is linked by its old name, or not at all.
	test("the setup's own repository is linked under its new name", async () => {
		const { changes } = back({
			exchanged: setupExchanged({ full_name: "globex/hashbrown" }),
		});
		await expect.element(setupPage()).toBeVisible();
		expect(changes()).toEqual([
			EXCHANGE,
			LINKED,
			["PUT", CI, { repository: "globex/hashbrown" }],
		]);
		expect(answerFor("hashbrown")).toBeUndefined();
	});

	// Kills a link asked for without a grant, and an installation that waits for
	// an approval that nobody tells of.
	test("a repository whose installation needs an approval is not linked", async () => {
		const exchanged = setupExchanged();
		for (const repository of exchanged.repositories) {
			delete repository.grant;
		}
		const { changes } = back({ exchanged });
		await expect.element(setupPage()).toBeVisible();
		expect(changes()).toEqual([EXCHANGE]);
		expect(answerFor("hashbrown")).toEqual({
			kind: "approval",
			href: "https://github.example/organizations/pompeii-llc",
		});
	});

	// Kills an access asked for before the link stands, a refusal that says
	// nothing, and a retry that cannot be pressed.
	test("a refused link says why, asks for no access, and can be tried again", async () => {
		const { changes } = back({
			refuse: { [`PUT ${LINK}`]: [refusal(409, "ci_repository_mismatch")] },
		});
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent(`Bencher did not link ${NAME}: The API's reason`);
		expect(changes()).toEqual([EXCHANGE, LINKED]);
		await expect
			.element(page.getByRole("link", { name: "Back to the setup" }))
			.toHaveAttribute("href", SETUP_PAGE);
		await page.getByRole("button", { name: "Link repository" }).click();
		await expect.element(setupPage()).toBeVisible();
		expect(changes()).toEqual([EXCHANGE, LINKED, LINKED, GRANTED]);
	});

	// Kills a grant that expired sent again for good.
	test("a grant that expired starts the trip again", async () => {
		const left = vi.spyOn(away, "to").mockImplementation(() => {});
		const { reads } = back({
			refuse: { [`PUT ${LINK}`]: [refusal(400, "github_grant_invalid")] },
		});
		await page.getByRole("button", { name: "Link repository" }).click();
		await expect.poll(() => left.mock.calls.length).toBe(1);
		const url = left.mock.calls[0]?.[0] ?? "";
		expect(url).toContain("/login/oauth/authorize");
		expect(reads).toContain(`${LINK}/urls?setup=true`);
		// GitHub names no state after some answers, so this tab keeps the new trip's.
		expect(sessionStorage.getItem(LEFT_KEY)).toBe(
			new URL(url).searchParams.get("state"),
		);
	});

	// Kills a refused access that takes the link back, that hides its reason,
	// or whose next try links again.
	test("a refused access leaves the link, says why, and can be asked for again", async () => {
		const { changes } = back({
			refuse: { [`PUT ${CI}`]: [refusal(503, "github_unreachable")] },
		});
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent(
				`Bencher did not give ${NAME} CI access: The API's reason`,
			);
		expect(changes()).toEqual([EXCHANGE, LINKED, GRANTED]);
		await page.getByRole("button", { name: "Grant CI access" }).click();
		await expect.element(setupPage()).toBeVisible();
		expect(changes()).toEqual([EXCHANGE, LINKED, GRANTED, GRANTED]);
	});

	// Kills a code that expired with no way on but Connections.
	test("a refused exchange starts the trip again", async () => {
		const left = vi.spyOn(away, "to").mockImplementation(() => {});
		back({
			refuse: {
				"POST /v0/github/exchange": [refusal(400, "github_state_invalid")],
			},
		});
		await expect
			.element(page.getByRole("link", { name: "Back to the setup" }))
			.toHaveAttribute("href", `${PROJECTS_PATH}/p/setup`);
		await page.getByRole("button", { name: "Link repository" }).click();
		await expect.poll(() => left.mock.calls.length).toBe(1);
	});

	const INSTALL = "/v0/projects/p/setup/install-request";

	// Kills a request to an administrator told as a failure, or never recorded.
	test("a request to an administrator is recorded, and nothing is linked", async () => {
		const { changes, history } = back({
			kept: { state: SETUP_STATE, action: "request" },
		});
		await expect.element(setupPage()).toBeVisible();
		expect(history.get()).toBe(`${PROJECTS_PATH}/p/setup`);
		expect(changes()).toEqual([["POST", INSTALL, { state: SETUP_STATE }]]);
	});

	// Kills an answer of GitHub without its state that loses the request, and a
	// state that stays for a later one.
	test("a request that comes back with no state uses the one it left with", async () => {
		sessionStorage.setItem(LEFT_KEY, SETUP_STATE);
		const { changes } = back({ kept: { action: "request" } });
		await expect.element(setupPage()).toBeVisible();
		expect(changes()).toEqual([["POST", INSTALL, { state: SETUP_STATE }]]);
		expect(sessionStorage.getItem(LEFT_KEY)).toBeNull();
	});

	// Kills a code from somebody else's link exchanged with this browser's state.
	test("a code that comes back with no state is not exchanged", async () => {
		sessionStorage.setItem(LEFT_KEY, SETUP_STATE);
		const { sent } = back({ kept: { code: CODE } });
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("Bencher did not read your GitHub repositories");
		expect(sent).toEqual([]);
	});

	// Kills an answer that is lost and told as a thing that did not happen, which
	// the API has done.
	test("an answer that is lost says no more than that", async () => {
		const lost = () =>
			new ApiError(undefined, "network", "TypeError: Failed to fetch");
		for (const [refused, kept] of [
			[`PUT ${LINK}`, undefined],
			[`PUT ${CI}`, undefined],
			[`POST ${INSTALL}`, { state: SETUP_STATE, action: "request" }],
		] as const) {
			const { changes } = back({
				...(kept ? { kept } : {}),
				refuse: { [refused]: [lost()] },
			});
			await expect
				.element(page.getByRole("alert"))
				.toHaveTextContent(/^Bencher did not answer/);
			const before = changes().length;
			await page
				.getByRole("alert")
				.getByRole("button", { name: /Link|Grant|Try/ })
				.click();
			await expect.element(setupPage()).toBeVisible();
			expect(changes().length).toBeGreaterThan(before);
			dispose?.();
		}
	});

	test("a request that is refused says why, and can be tried again", async () => {
		const { changes } = back({
			kept: { state: SETUP_STATE, action: "request" },
			refuse: { [`POST ${INSTALL}`]: [refusal(500, "x")] },
		});
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent(
				"Bencher did not record the request to your administrator: The API's reason",
			);
		await page.getByRole("button", { name: "Try again" }).click();
		await expect.element(setupPage()).toBeVisible();
		expect(changes()).toHaveLength(2);
	});
});

/** A cache store that keeps each save as the text it would write. */
const recording = (saved: string[]): CacheStore => ({
	get: async () => undefined,
	set: async (_reader, value) => {
		saved.push(JSON.stringify(value));
	},
	keys: async () => [],
	delete: async () => {},
	clear: async () => {},
});
