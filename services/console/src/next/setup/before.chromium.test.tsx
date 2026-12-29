import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { QueryClient, focusManager } from "@tanstack/solid-query";
import { createSignal } from "solid-js";
import type { JsonConsoleProject, JsonConsoleUser } from "../../types/bencher";
import { ApiError } from "../api";
import type { Entity } from "../project";
import Setup from "../pages/Setup";
import { batchQuery } from "../runs/query";
import { DEFAULT_SEARCH } from "../reports/search";
import {
	NOW,
	PROJECT,
	READER,
	STEPS,
	WIDGETS,
	apiOf,
	setupOf,
	stepsOf,
	viewed,
} from "./fixtures";
import { initCommand, serverOf, setupPrompt } from "./prompt";
import { POLL } from "./query";
import { leave } from "./Request";
import { SAMPLE, exportLine, runCommand } from "./setup";
import { SAMPLE_V0, runCommandV0 } from "./setupV0";
import { mountSetup } from "./testing";

let dispose: (() => void) | undefined;
beforeEach(async () => {
	await page.viewport(1280, 900);
});
afterEach(() => {
	dispose?.();
	dispose = undefined;
	focusManager.setFocused(undefined);
	vi.useRealTimers();
	vi.restoreAllMocks();
});

type Options = Parameters<typeof apiOf>[0] &
	Omit<Parameters<typeof mountSetup>[1], "api"> & {
		project?: JsonConsoleProject;
		/** Whether the root of a project with no runs draws the page. */
		atRoot?: boolean;
	};
const RUNS = `${PROJECT}/runs`;
const open = ({
	project = WIDGETS,
	atRoot = false,
	reads,
	changes = {},
	...rest
}: Options = {}) => {
	const fake = apiOf({
		reads: {
			[PROJECT]: () => project,
			[STEPS]: () => stepsOf(),
			[RUNS]: () => ({ runs: [], total: 0 }),
			...reads,
		},
		changes,
	});
	const poll = () =>
		batchQuery(fake.api, "widgets", DEFAULT_SEARCH, { page: 1, perPage: 8 });
	const mounted = mountSetup(() => <Setup {...(atRoot ? { poll } : {})} />, {
		api: fake.api,
		...rest,
	});
	dispose = mounted.dispose;
	return { ...fake, ...mounted };
};

const heading = () => page.getByRole("heading", { level: 1 });
const button = (name: string) =>
	page.getByRole("button", { name, exact: true });
const tab = (name: string) => page.getByRole("tab", { name, exact: true });
const readOnly = () => page.getByText("Read only", { exact: true });
/** Each step with what its row says. */
const steps = () =>
	[...document.querySelectorAll("ol > li")].map((step) =>
		[".sr-only", ".su-name", ".su-data", ".su-state"]
			.map((part) => step.querySelector(part)?.textContent ?? "")
			.filter(Boolean)
			.join(" | "),
	);
const BEFORE = [
	"Needs you | Approved | Not approved",
	"Baseline | Not started",
	"Pull request | Not started",
	"Checked | Not started",
];
const blocks = () =>
	[...document.querySelectorAll(".su-block pre")].map(
		(block) => block.textContent,
	);
const primary = () =>
	[...document.querySelectorAll('[data-variant="primary"]')].map((action) =>
		action.getAttribute("aria-label"),
	);

describe("a project that nobody has set up", () => {
	// Kills a prompt that makes a second project, and a page with 2 primary
	// actions or none.
	test("the prompt and By hand name the project", async () => {
		open();
		await expect.element(heading()).toHaveTextContent("Set up Bencher");
		expect(steps()).toEqual(BEFORE);
		const server = serverOf(undefined);
		expect(blocks()).toEqual([setupPrompt(server, "widgets")]);
		expect(primary()).toEqual(["Copy Prompt"]);

		await userEvent.click(tab("By hand"));
		expect(blocks()).toContain("bencher init --project widgets");
		expect(blocks()[0]).toContain(`${location.origin}/download/install-cli.sh`);
		await expect
			.element(page.getByText("registry.bencher.dev", { exact: true }))
			.toBeVisible();
	});

	// Kills a self-hosted person sent to Bencher Cloud.
	test("off Bencher Cloud, each address is the server's", async () => {
		const host = "https://api.bencher.acme.dev";
		open({ host });
		await expect.element(heading()).toBeVisible();
		expect(blocks()).toEqual([setupPrompt(serverOf(host), "widgets")]);
		await userEvent.click(tab("By hand"));
		expect(blocks()).toContain(initCommand(serverOf(host), "widgets"));
		expect(blocks()[0]).toContain(`${location.origin}/download/install-cli.sh`);
	});

	// Kills a page that a person has to load again once they approved.
	test("the first answer with a setup changes the page in place", async () => {
		vi.useFakeTimers({
			toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
		});
		let isApproved = false;
		const { asked } = open({
			reads: { [STEPS]: () => stepsOf(isApproved ? setupOf() : undefined) },
		});
		await expect.element(heading()).toBeVisible();
		const title = heading().element();
		isApproved = true;
		await vi.advanceTimersByTimeAsync(POLL);
		await expect.poll(() => steps()[0]).toContain("Done | Approved");
		expect(asked.filter((path) => path === STEPS)).toHaveLength(2);
		expect(title.textContent).toBe("Set up Bencher");
	});

	test("Copy takes the whole prompt, and says so", async () => {
		const write = vi
			.spyOn(navigator.clipboard, "writeText")
			.mockResolvedValue();
		open();
		await userEvent.click(button("Copy Prompt"));
		await expect.element(button("Copied Prompt")).toHaveTextContent("Copied");
		expect(write).toHaveBeenCalledExactlyOnceWith(
			setupPrompt(serverOf(undefined), "widgets"),
		);
	});

	// Kills a Copy that does nothing on a console over plain HTTP, which has no
	// clipboard, or where the browser refuses it.
	test("where the browser does not copy, Copy selects the text", async () => {
		open();
		await expect.element(button("Copy Prompt")).toBeVisible();
		const breaks = [
			() =>
				vi
					.spyOn(Navigator.prototype, "clipboard", "get")
					.mockReturnValue(undefined as never),
			() =>
				vi
					.spyOn(navigator.clipboard, "writeText")
					.mockRejectedValue(new DOMException("no", "NotAllowedError")),
		];
		for (const breakIt of breaks) {
			getSelection()?.removeAllRanges();
			breakIt();
			await userEvent.click(button("Copy Prompt"));
			await expect
				.poll(() => getSelection()?.toString())
				.toBe(setupPrompt(serverOf(undefined), "widgets"));
			await expect.element(button("Copy Prompt")).toHaveTextContent("Copy");
			vi.restoreAllMocks();
		}
	});

	// Kills tabs that a keyboard cannot move between.
	test("the arrow keys move between the tabs", async () => {
		open();
		await expect.element(tab("With your agent")).toBeVisible();
		(tab("With your agent").element() as HTMLElement).focus();
		await userEvent.keyboard("{ArrowRight}");
		await expect.element(tab("By hand")).toHaveFocus();
		await expect
			.element(tab("By hand"))
			.toHaveAttribute("aria-selected", "true");
		await expect
			.element(page.getByRole("tabpanel", { name: "By hand" }))
			.toBeVisible();
		await userEvent.keyboard("{ArrowRight}");
		await expect.element(tab("With your agent")).toHaveFocus();
		await userEvent.keyboard("{ArrowLeft}");
		await expect.element(tab("By hand")).toHaveFocus();
	});

	// Kills steps that do not load with nothing said, and no way on.
	test("steps that do not load say so, with Retry", async () => {
		let isDown = true;
		open({
			reads: {
				[STEPS]: () => {
					if (isDown) {
						throw new ApiError(500, "server", "down");
					}
					return stepsOf();
				},
			},
		});
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("The setup did not load");
		isDown = false;
		await userEvent.click(button("Retry"));
		await expect.element(heading()).toHaveTextContent("Set up Bencher");
	});
});

describe("who reads", () => {
	// Kills a command that the reader cannot approve.
	test("a member who cannot manage the project sees the steps alone", async () => {
		const { asked } = open({ project: viewed(true) });
		await expect.element(readOnly()).toBeVisible();
		expect(steps()).toEqual(BEFORE);
		expect(blocks()).toEqual([]);
		expect(tab("By hand").query()).toBeNull();
		expect(asked).toContain(STEPS);
	});

	// Kills a request for the setup that the API refuses a stranger, or a prompt
	// for one.
	test("a reader with no role sees at the root that there are no reports", async () => {
		const [entity, setEntity] = createSignal<Entity>();
		const { asked } = open({
			project: viewed(false),
			atRoot: true,
			entity: setEntity,
		});
		await expect.element(heading()).toHaveTextContent("No reports yet");
		// The tab's title says no more than the page.
		expect(entity()).toBeUndefined();
		await expect.element(readOnly()).toBeVisible();
		expect(steps()).toEqual([]);
		expect(blocks()).toEqual([]);
		expect(asked.filter((path) => path.startsWith("/v0/projects/"))).toEqual(
			[],
		);
	});

	test("a reader with no role leaves the setup's address for the root", async () => {
		const { asked, history } = open({ project: viewed(false) });
		await expect.poll(() => history.get()).toBe("/console/projects/widgets");
		expect(asked).toEqual([PROJECT]);
	});

	// Kills a server admin, who can manage every project, taken for a stranger.
	test("a server admin with no role sees the page", async () => {
		const [entity, setEntity] = createSignal<Entity>();
		open({ project: { ...WIDGETS, member: false }, entity: setEntity });
		await expect.element(button("Copy Prompt")).toBeVisible();
		expect(entity()).toMatchObject({
			kind: "Runs",
			name: "Set up Bencher",
		});
	});
});

const CREATED = {
	uuid: "key-uuid",
	project: "p",
	name: "bencher run",
	creation: NOW,
	expiration: "2027-03-28T12:00:00Z",
	key: "bencher_run_secret",
};
const KEYS = "POST /v0/projects/widgets/keys";
const withoutPlus = (version: number, project = WIDGETS) => {
	const { setup_open: _, ...rest } = project;
	return { ...rest, project: { ...rest.project, bmf_version: version } };
};

describe("a server without Bencher Plus", () => {
	// Kills steps that such a server never answers, or a request for them.
	test("By hand stands alone, with a key and the first run", async () => {
		const { asked, sent, client } = open({
			project: withoutPlus(1),
			atRoot: true,
			changes: { [KEYS]: () => CREATED },
		});
		const active = ["console", "keys", "widgets", "active"];
		client.setQueryData(active, { keys: [], total: 0 });
		await expect.element(heading()).toHaveTextContent("Set up Bencher");
		expect(steps()).toEqual([]);
		expect(tab("By hand").query()).toBeNull();
		expect(asked).not.toContain(STEPS);
		expect(blocks()).toContain(SAMPLE);
		expect(blocks()).toContain(runCommand("widgets", undefined));

		// Kills a key made with another name or no end, a secret kept in the cache,
		// or a list of keys without it.
		await userEvent.click(button("Create key"));
		await expect
			.element(page.getByRole("status", { name: "Your new project key" }))
			.toHaveTextContent(CREATED.key);
		expect(blocks()).toContain(exportLine(CREATED.key));
		expect(button("Create key").query()).toBeNull();
		expect(sent).toEqual([
			{
				method: "POST",
				path: "/v0/projects/widgets/keys",
				body: { name: "bencher run", ttl: 90 * 24 * 60 * 60 },
			},
		]);
		expect(client.getQueryState(active)?.isInvalidated).toBe(true);
		const kept = client
			.getQueryCache()
			.getAll()
			.map(({ state }) => state.data);
		expect(JSON.stringify(kept)).not.toContain(CREATED.key);
	});

	test("a refused key says so, and Create key stays", async () => {
		open({
			project: withoutPlus(1),
			changes: {
				[KEYS]: () => {
					throw new ApiError(403, "forbidden", '{"message":"No"}');
				},
			},
		});
		await userEvent.click(button("Create key"));
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("Bencher did not make the key: No");
		await expect.element(button("Create key")).toBeEnabled();
	});

	// Kills a key that the reader stores as another project's.
	test("the key of a project is not on the next one's page", async () => {
		// The cache has the other project already, so its page follows at once.
		const { history } = open({
			path: "/projects/gadgets/setup",
			project: withoutPlus(1),
			reads: { "/v0/console/projects/gadgets": () => withoutPlus(1) },
			changes: { [KEYS]: () => CREATED },
		});
		await expect
			.poll(() => blocks())
			.toContain(runCommand("gadgets", undefined));
		history.set({ value: "/console/projects/widgets/setup" });
		await expect
			.poll(() => blocks())
			.toContain(runCommand("widgets", undefined));
		await userEvent.click(button("Create key"));
		const secret = page.getByRole("status", { name: "Your new project key" });
		await expect.element(secret).toBeVisible();
		history.set({ value: "/console/projects/gadgets/setup" });
		await expect
			.poll(() => blocks())
			.toContain(runCommand("gadgets", undefined));
		expect(secret.query()).toBeNull();
		expect(document.body.textContent).not.toContain(CREATED.key);
		await expect.element(button("Create key")).toBeEnabled();
	});

	test("a reader who cannot make a key is offered none", async () => {
		open({ project: withoutPlus(1, viewed(true)) });
		await expect.element(readOnly()).toBeVisible();
		expect(button("Create key").query()).toBeNull();
		expect(blocks()).toContain(SAMPLE);
	});
});

// Kills a version 0 project taught the version 1 sample and thresholds, which
// it refuses.
test("a version 0 project has its own sample and command in By hand", async () => {
	open({
		project: { ...WIDGETS, project: { ...WIDGETS.project, bmf_version: 0 } },
	});
	await expect.element(button("Copy Prompt")).toBeVisible();
	await userEvent.click(tab("By hand"));
	expect(blocks()).toContain(SAMPLE_V0);
	expect(blocks()).toContain(runCommandV0("widgets", undefined));
	await expect.element(tab("By hand")).toHaveFocus();
});

// Kills a page that never asks again for the first run, or that asks while its
// tab is hidden.
test("the root asks again for the first run, only while its tab is in view", async () => {
	vi.useFakeTimers({
		toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
	});
	const { asked } = open({ atRoot: true });
	const runs = () => asked.filter((path) => path.startsWith(RUNS)).length;
	await expect.element(button("Copy Prompt")).toBeVisible();
	expect(runs()).toBe(1);
	await vi.advanceTimersByTimeAsync(POLL);
	expect(runs()).toBe(2);
	focusManager.setFocused(false);
	await vi.advanceTimersByTimeAsync(3 * POLL);
	expect(runs()).toBe(2);
});

const ACCOUNT = `/v0/console/users/${READER.uuid}`;
const projectOf = (slug: string): JsonConsoleUser["projects"][number] => ({
	uuid: `${slug}-uuid`,
	name: slug,
	slug,
	organization: "org",
	bmf_version: 1,
	active_alerts: 0,
	active_changepoints: 0,
});
const accountOf = (...projects: string[]): JsonConsoleUser => ({
	...READER,
	organizations: [{ uuid: "org", name: "Acme", slug: "acme" }],
	projects: projects.map(projectOf),
});

describe("an account", () => {
	const ACCOUNT_PATH = "/setup";

	// Kills a prompt that names a project the account does not have.
	test("the prompt names no project", async () => {
		open({
			path: ACCOUNT_PATH,
			reads: { [ACCOUNT]: () => accountOf("site") },
		});
		await expect.element(heading()).toHaveTextContent("Set up Bencher");
		expect(steps()).toEqual(BEFORE);
		expect(blocks()).toEqual([setupPrompt(serverOf(undefined))]);
	});

	// Kills a tab that stays behind once the CLI made the project, one that asks
	// on a timer, and one that takes a project that was there for a new one.
	test("a project that arrived in the meantime opens at the focus", async () => {
		vi.useFakeTimers({
			toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
		});
		let account = accountOf("site");
		const { asked, client, history } = open({
			path: ACCOUNT_PATH,
			reads: { [ACCOUNT]: () => account },
		});
		await expect.element(heading()).toBeVisible();
		await expect.poll(() => asked).toEqual([ACCOUNT]);
		await vi.advanceTimersByTimeAsync(10 * POLL);
		expect(asked).toEqual([ACCOUNT]);

		focusManager.setFocused(false);
		focusManager.setFocused(true);
		await expect.poll(() => asked).toHaveLength(2);
		await expect.poll(() => client.isFetching()).toBe(0);
		expect(history.get()).toBe("/console/setup");

		account = accountOf("site", "widgets");
		focusManager.setFocused(false);
		focusManager.setFocused(true);
		await expect
			.poll(() => history.get())
			.toBe("/console/projects/widgets/setup");
	});

	// Kills a cache from before the page opened taken for its first answer, so
	// that every newer project looks like one that arrived.
	test("a project that the cache does not know yet has not arrived", async () => {
		const client = new QueryClient();
		client.setQueryData(["console", "user", READER.uuid], accountOf());
		const { history, asked } = open({
			path: ACCOUNT_PATH,
			reads: { [ACCOUNT]: () => accountOf("site", "widgets") },
			client,
		});
		await expect.poll(() => asked).toEqual([ACCOUNT]);
		await expect.poll(() => client.isFetching()).toBe(0);
		await expect.element(heading()).toHaveTextContent("Set up Bencher");
		expect(history.get()).toBe("/console/setup");
	});
});

describe("a request of the Bencher CLI", () => {
	const REQUEST = "6f0c1c1e-3f0a-4a53-9d0c-0d7a3f1f2b10";
	const VIEW = `/v0/oauth/authorizations/${REQUEST}`;
	const APPROVAL = `/auth/authorize?request=${REQUEST}`;
	const path = `/setup?request=${REQUEST}`;
	const requestOf = (state: string, more: object = {}) => ({
		uuid: REQUEST,
		device: "ada-mac",
		setup: {
			state,
			proposal: {
				repositories: [
					{
						repository: "https://github.com/acme/widgets",
						remotes: ["origin"],
					},
				],
			},
			...more,
		},
	});
	const timers = () =>
		vi.useFakeTimers({
			toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
		});
	const left = () => vi.spyOn(leave, "to").mockImplementation(() => {});

	// Kills a page that a person has to leave by hand, or that offers the
	// approval before the CLI had its time.
	test("the page waits for the CLI, and opens the project by itself", async () => {
		timers();
		let state = "approved";
		const { asked, history } = open({
			path,
			reads: {
				[VIEW]: () =>
					requestOf(state, state === "redeemed" ? { project: "p-uuid" } : {}),
			},
		});
		await expect
			.element(page.getByText("Waiting for ada-mac", { exact: true }))
			.toBeVisible();
		await expect
			.element(page.getByText("github.com/acme/widgets"))
			.toBeVisible();
		expect(steps()).toEqual([
			"Needs you | Approved | ada-mac | Waiting for the code",
			"Repository linked | Not started",
			...BEFORE.slice(1),
		]);
		expect(page.getByRole("link", { name: "Continue" }).query()).toBeNull();

		await vi.advanceTimersByTimeAsync(30_000);
		await expect
			.element(page.getByRole("link", { name: "Continue" }))
			.toHaveAttribute("href", APPROVAL);
		expect(new Set(asked)).toEqual(new Set([VIEW]));

		state = "redeemed";
		await vi.advanceTimersByTimeAsync(2_000);
		await expect
			.poll(() => history.get())
			.toBe("/console/projects/p-uuid/setup");
	});

	test("a project that is gone again leaves the way to a new one", async () => {
		const { history } = open({
			path,
			reads: {
				[VIEW]: () => requestOf("redeemed"),
				[ACCOUNT]: () => accountOf(),
			},
		});
		await expect.poll(() => history.get()).toBe("/console/setup");
		await expect.element(button("Copy Prompt")).toBeVisible();
	});

	// Kills a page that waits for good for a request that nobody can finish.
	test("a request in any other state goes to its approval", async () => {
		const to = left();
		for (const state of ["pending", "checkout", "denied", "ended"]) {
			to.mockClear();
			open({ path, reads: { [VIEW]: () => requestOf(state) } });
			await expect.poll(() => to.mock.calls).toEqual([[APPROVAL]]);
			dispose?.();
		}
	});

	test("a request that the API does not know goes there too", async () => {
		const to = left();
		open({
			path,
			reads: {
				[VIEW]: () => {
					throw new ApiError(404, "not_found", "{}");
				},
			},
		});
		await expect.poll(() => to.mock.calls).toEqual([[APPROVAL]]);
	});

	test("a request that does not load has a way on", async () => {
		open({
			path,
			reads: {
				[VIEW]: () => {
					throw new ApiError(503, "server", "down");
				},
			},
		});
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("The setup did not load");
		await expect
			.element(page.getByRole("link", { name: "Continue" }))
			.toHaveAttribute("href", APPROVAL);
	});

	// Kills a repository on this server's GitHub that is named with its host here
	// and without it a moment later, once the project is there.
	test("a repository on the server's own GitHub is named without its host", async () => {
		const repository = "https://github.com/acme/widgets";
		const github = { id: 1, owner_id: 2, private: false };
		open({
			path,
			reads: {
				[VIEW]: () =>
					requestOf("approved", {
						proposal: { repositories: [{ repository, github }] },
					}),
			},
		});
		await expect
			.element(page.getByText("acme/widgets", { exact: true }))
			.toBeVisible();
	});

	// Kills a page that names one of several repositories, which nobody here knows.
	test("of several repositories the page names none", async () => {
		const repository = "https://github.com/ada/widgets";
		open({
			path,
			reads: {
				[VIEW]: () =>
					requestOf("approved", {
						proposal: { repositories: [{ repository }, { repository }] },
					}),
			},
		});
		await expect
			.element(page.getByText("Waiting for ada-mac", { exact: true }))
			.toBeVisible();
		expect(page.getByText("github.com/").query()).toBeNull();
	});
});
