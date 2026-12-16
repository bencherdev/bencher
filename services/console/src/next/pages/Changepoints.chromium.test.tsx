import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "../reports/reports.css";
import "../dimensions/dimensions.css";
import "../thresholds/thresholds.css";
import "../alerts/alerts.css";
import { MemoryRouter, Route, createMemoryHistory } from "@solidjs/router";
import { type QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { Suspense } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, test } from "vitest";
import { page } from "vitest/browser";
import {
	ChangepointStatus,
	type JsonConsoleChangepoints,
	type JsonConsoleProject,
} from "../../types/bencher";
import { uuid } from "../alert/testing";
import { type Api, ApiError, type Method } from "../api";
import { createQueryClient } from "../cache";
import {
	CONFIRMED,
	NAME,
	changepointOf,
	changepointsOf,
	rowOf,
} from "../changepoints/testing";
import { PROJECTS_PATH } from "../paths";
import { ProjectContext } from "../project";
import { consoleProjectQuery } from "../queries";
import { bootstrapOf } from "../settings/testing";
import Changepoints from "./Changepoints";

const DAY = 86_400_000;
const LIST = "/v0/console/projects/hashbrown/changepoints";
const BOOTSTRAP = "/v0/console/projects/hashbrown";

let dispose: (() => void) | undefined;

interface Sent {
	method: Method;
	path: string;
	body: unknown;
}

/** An API that answers each read with `read` and each change with `change`, recording both. */
const fakeApi = (
	read: (path: string) => unknown | Promise<unknown>,
	change: (sent: Sent) => unknown | Promise<unknown> = async ({ body }) => body,
) => {
	const reads: string[] = [];
	const sent: Sent[] = [];
	const api: Api = {
		get: async <T,>(path: string) => {
			reads.push(path);
			return { data: (await read(path)) as T, headers: new Headers() };
		},
		send: async <T,>(method: Method, path: string, body?: unknown) => {
			const each = { method, path, body };
			sent.push(each);
			return { data: (await change(each)) as T, headers: new Headers() };
		},
	};
	return { api, reads, sent };
};

/** The list from `list`, the shell's project with `bootstrap`; anything else never answers. */
const answers =
	(
		list: (path: string) => JsonConsoleChangepoints | Promise<never>,
		bootstrap: JsonConsoleProject = {
			...bootstrapOf(),
			active_alerts: 1,
			active_changepoints: 2,
		},
	) =>
	(path: string) =>
		path.startsWith(`${LIST}?`)
			? list(path)
			: path === BOOTSTRAP
				? bootstrap
				: new Promise<never>(() => {});

const mount = (
	api: Api,
	path = `${PROJECTS_PATH}/hashbrown/alerts/changepoints`,
) => {
	const client = createQueryClient();
	client.setDefaultOptions({
		queries: { ...client.getDefaultOptions().queries, retry: false },
	});
	const history = createMemoryHistory();
	history.set({ value: path });
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(
		() => (
			<QueryClientProvider client={client}>
				<MemoryRouter
					history={history}
					base={PROJECTS_PATH}
					root={(props) => (
						<ProjectContext.Provider value={{ api, slug: () => "hashbrown" }}>
							<Suspense fallback={<p>Suspended</p>}>{props.children}</Suspense>
						</ProjectContext.Provider>
					)}
				>
					<Route
						path="/:project/alerts/changepoints"
						component={Changepoints}
					/>
				</MemoryRouter>
			</QueryClientProvider>
		),
		root,
	);
	return { client, history };
};

afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
});

const badge = (client: QueryClient) =>
	client.getQueryData<JsonConsoleProject>(
		consoleProjectQuery({} as Api, "hashbrown").queryKey,
	)?.active_changepoints;
const heading = () => page.getByRole("heading", { level: 1 });
const table = () => page.getByRole("table", { name: "Changepoints" });
const dismiss = () =>
	table().getByRole("button", { name: `Dismiss the changepoint on ${NAME}` });
const restore = () =>
	table().getByRole("button", { name: `Restore the changepoint on ${NAME}` });
const counted = () => page.getByText(/ dismissed · /);

// Kills a row that leaves out its line, its version, its change, or when it
// was confirmed, a link to anything but its page, and a count read from
// anything but the active changepoints.
test("lists each changepoint with its line, version, change, and when it was confirmed", async () => {
	const { api, reads } = fakeApi(
		answers(() => changepointsOf([rowOf(changepointOf(1))])),
	);
	mount(api);

	await expect
		.element(
			table().getByRole("link", { name: `${NAME}, open the changepoint` }),
		)
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/alerts/changepoints/${uuid(1)}`,
		);
	const row = table().getByRole("row").nth(1);
	await expect.element(row).toHaveTextContent(/Latency · main · ubuntu-latest/);
	await expect.element(row).toHaveTextContent(/v12 · 9c1f2e4/);
	await expect.element(row).toHaveTextContent(/\+10\.0%/);
	await expect.element(row).toHaveTextContent(/18\.00 µs → 19\.80 µs/);
	await expect.element(row).toHaveTextContent(/Sep 13/);
	await expect.element(heading()).toHaveTextContent("1 active");
	expect(reads.filter((path) => path.startsWith(LIST))).toEqual([
		expect.stringMatching(
			/^\/v0\/console\/projects\/hashbrown\/changepoints\?status=active&offset=0&per_page=\d+$/,
		),
	]);
});

// Kills a tab row that draws one list only, a count that is not the list's
// own active one, and a current tab that is not this list's.
test("the Alerts tab's two lists sit side by side, each with its active count", async () => {
	const { api } = fakeApi(answers(() => changepointsOf([])));
	mount(api);

	const tabs = page.getByRole("navigation", { name: "Alerts" });
	await expect
		.element(tabs.getByRole("link", { name: "Boundary Limits 1" }))
		.toHaveAttribute("href", `${PROJECTS_PATH}/hashbrown/alerts`);
	const current = tabs.getByRole("link", { name: "Changepoints 2" });
	await expect
		.element(current)
		.toHaveAttribute("href", `${PROJECTS_PATH}/hashbrown/alerts/changepoints`);
	await expect.element(current).toHaveAttribute("aria-current", "page");
});

// Kills a tab count drawn in full past 99, where the shell's badge stops.
test("each tab's count stops at 99+", async () => {
	const { api } = fakeApi(
		answers(() => changepointsOf([]), {
			...bootstrapOf(),
			active_alerts: 100,
			active_changepoints: 99,
		}),
	);
	mount(api);

	const tabs = page.getByRole("navigation", { name: "Alerts" });
	await expect
		.element(
			tabs.getByRole("link", { name: "Boundary Limits 99+", exact: true }),
		)
		.toBeVisible();
	await expect
		.element(tabs.getByRole("link", { name: "Changepoints 99", exact: true }))
		.toBeVisible();
});

// Kills a tab count that touches its label, as it does when the space before
// it is a whitespace node that the tab's flex layout drops.
test.each([1280, 390])(
	"at %i px each tab's count starts 6px after its label",
	async (width) => {
		const { innerWidth, innerHeight } = window;
		await page.viewport(width, 800);
		try {
			const { api } = fakeApi(answers(() => changepointsOf([])));
			mount(api);
			const tabs = page.getByRole("navigation", { name: "Alerts" });
			await expect
				.element(tabs.getByRole("link", { name: "Boundary Limits 1" }))
				.toBeVisible();
			const links = [
				...document.querySelectorAll('nav[aria-label="Alerts"] a'),
			];
			expect(links).toHaveLength(2);
			for (const link of links) {
				const label = document.createRange();
				label.selectNodeContents(link.firstChild as Node);
				const count = document.createRange();
				count.selectNodeContents(link.lastElementChild as Element);
				expect(
					count.getBoundingClientRect().left -
						label.getBoundingClientRect().right,
				).toBeGreaterThanOrEqual(6);
			}
		} finally {
			await page.viewport(innerWidth, innerHeight);
		}
	},
);

// Kills a status that the list does not ask the API for, or leaves out of its
// link, and a filter in the link the list does not send.
test("the status and the filters in the link pick what the list asks for", async () => {
	const branch = uuid(20);
	const { api, reads } = fakeApi(
		answers((path) =>
			path.includes("status=withdrawn")
				? changepointsOf([
						rowOf(
							changepointOf(4, {
								status: ChangepointStatus.Withdrawn,
								modified: new Date(CONFIRMED + DAY).toISOString(),
							}),
						),
					])
				: changepointsOf([rowOf(changepointOf(1))]),
		),
	);
	const { history } = mount(
		api,
		`${PROJECTS_PATH}/hashbrown/alerts/changepoints?branch=${branch}`,
	);
	await expect.element(dismiss()).toBeVisible();
	expect(reads.at(-1)).toContain(`branch=${branch}`);

	await page.getByRole("radio", { name: "Withdrawn" }).click();
	await expect.element(table()).toHaveTextContent(/Withdrawn Sep 14/);
	expect(reads.at(-1)).toContain("status=withdrawn");
	expect(reads.at(-1)).toContain(`branch=${branch}`);
	expect(new URLSearchParams(history.get().split("?")[1]).get("status")).toBe(
		"withdrawn",
	);
});

// Kills a version in the link that the list does not send, a chip that does
// not name the version the API read, in its text and its label, and a chip
// that leaves the version on.
test("a version in the link filters the list, and its chip takes it off", async () => {
	const version = uuid(30);
	const { api, reads } = fakeApi(
		answers((path) =>
			path.includes(`version=${version}`)
				? {
						...changepointsOf([rowOf(changepointOf(1))]),
						version: { number: 12, hash: "9c1f2e4a0b" },
					}
				: changepointsOf([rowOf(changepointOf(1)), rowOf(changepointOf(2))]),
		),
	);
	const { history } = mount(
		api,
		`${PROJECTS_PATH}/hashbrown/alerts/changepoints?version=${version}`,
	);
	const chip = page.getByRole("button", {
		name: "Remove the version filter v12 · 9c1f2e4",
	});
	await expect.element(chip).toBeVisible();
	await expect.element(chip).toHaveTextContent("v12 · 9c1f2e4");
	expect(reads.at(-1)).toContain(`version=${version}`);

	await chip.click();
	await expect.element(heading()).toHaveTextContent("2 active");
	expect(reads.at(-1)).not.toContain("version=");
	expect(history.get()).not.toContain("version=");
	await expect.element(chip).not.toBeInTheDocument();
});

// Kills a Dismiss or a Restore sent anywhere but the changepoint's own
// status, a row that leaves or does not change in place, and an active or a
// dismissed count or a badge that does not follow.
test("Dismiss and Restore change a row in place and move the counts", async () => {
	const { api, sent } = fakeApi(
		answers(() => changepointsOf([rowOf(changepointOf(1))])),
	);
	const { client } = mount(api);

	await dismiss().click();
	await expect.element(restore()).toBeVisible();
	await expect.element(table()).toHaveTextContent(/Dismissed just now/);
	await expect.element(heading()).toHaveTextContent("0 active");
	await expect
		.element(counted())
		.toHaveTextContent("1 dismissed · 0 silenced · 0 withdrawn");
	expect(sent).toEqual([
		{
			method: "PATCH",
			path: `/v0/projects/hashbrown/changepoints/${uuid(1)}`,
			body: { status: "dismissed" },
		},
	]);
	expect(badge(client)).toBe(1);

	await restore().click();
	await expect.element(dismiss()).toBeVisible();
	await expect.element(heading()).toHaveTextContent("1 active");
	await expect
		.element(counted())
		.toHaveTextContent("0 dismissed · 0 silenced · 0 withdrawn");
	expect(sent.at(-1)?.body).toEqual({ status: "active" });
	expect(badge(client)).toBe(2);
});

// Kills a refused change left on screen or on the badge as if it went
// through, and one that says nothing.
test("a refused change puts the row and the badge back and says so", async () => {
	const { api } = fakeApi(
		answers(() => changepointsOf([rowOf(changepointOf(1))])),
		() => Promise.reject(new ApiError(400, "client", "Bad Request")),
	);
	const { client } = mount(api);

	await dismiss().click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("The changepoint did not change");
	await expect.element(dismiss()).toBeVisible();
	await expect.element(heading()).toHaveTextContent("1 active");
	expect(badge(client)).toBe(2);
});

// Kills a hand change offered on a changepoint that only the server changes.
test("a silenced or a withdrawn changepoint says why and offers no change", async () => {
	const { api } = fakeApi(
		answers(() =>
			changepointsOf([
				rowOf(changepointOf(3, { status: ChangepointStatus.Silenced })),
				rowOf(
					changepointOf(4, {
						status: ChangepointStatus.Withdrawn,
						modified: new Date(CONFIRMED + DAY).toISOString(),
					}),
				),
			]),
		),
	);
	mount(api);

	await expect
		.element(table())
		.toHaveTextContent(/Silenced: branch head replaced/);
	await expect.element(table()).toHaveTextContent(/Withdrawn Sep 14/);
	expect(
		table()
			.getByRole("button", { name: /changepoint on/ })
			.elements(),
	).toEqual([]);
});

// Kills a Dismiss all that changes without asking, reaches past the filters
// or the read, or leaves the list and the badge as they were.
test("Dismiss all asks, dismisses the active changepoints the list counted, and reads the list again", async () => {
	const branch = uuid(20);
	const { api, reads, sent } = fakeApi(
		answers(() =>
			changepointsOf([rowOf(changepointOf(1)), rowOf(changepointOf(2))]),
		),
		async () => ({ changed: 2 }),
	);
	const { client } = mount(
		api,
		`${PROJECTS_PATH}/hashbrown/alerts/changepoints?branch=${branch}`,
	);

	await page
		.getByRole("button", {
			name: "Dismiss all 2 active changepoints that match the filters",
		})
		.click();
	const dialog = page.getByRole("dialog", {
		name: "Dismiss 2 active changepoints?",
	});
	await expect.element(dialog).toBeVisible();
	expect(sent).toEqual([]);
	const before = reads.length;
	await dialog.getByRole("button", { name: "Dismiss 2 changepoints" }).click();
	await expect.poll(() => reads.length).toBeGreaterThan(before);
	expect(sent).toEqual([
		{
			method: "PATCH",
			path: LIST,
			body: {
				status: "dismissed",
				filter: { status: "active", branch, end_time: CONFIRMED + DAY },
			},
		},
	]);
	expect(badge(client)).toBe(0);
});

// Kills an empty list drawn as a load or an error, one that explains itself,
// and a tab row left off when there is nothing to list.
test("a project with no changepoints shows an empty list under both tabs", async () => {
	const { api } = fakeApi(
		answers(() => changepointsOf([])),
		undefined,
	);
	mount(api);

	const empty = page.getByRole("heading", {
		level: 2,
		name: "No changepoints",
	});
	await expect.element(empty).toBeVisible();
	expect(empty.element().parentElement?.textContent).toBe("No changepoints");
	await expect
		.element(page.getByRole("navigation", { name: "Alerts" }))
		.toBeVisible();
	await expect.element(heading()).toHaveTextContent("0 active");
});

// Kills a server without Bencher Plus, which serves no changepoint list,
// drawn as a list that failed to load rather than as an empty one.
test("a server that serves no changepoint list shows an empty list", async () => {
	const { api } = fakeApi(
		answers(() => Promise.reject(new ApiError(404, "not_found", "Not Found")), {
			...bootstrapOf(),
			active_alerts: 1,
			active_changepoints: 0,
		}),
	);
	mount(api);

	await expect
		.element(page.getByRole("heading", { level: 2, name: "No changepoints" }))
		.toBeVisible();
	await expect.element(heading()).toHaveTextContent("0 active");
	expect(page.getByRole("alert").elements()).toEqual([]);
	await expect
		.element(page.getByRole("button", { name: /^Dismiss all/ }))
		.toBeDisabled();
});

// Kills a Dismiss, a Restore, or a Dismiss all offered to a reader who may
// only read.
test("a reader who may only read changes nothing", async () => {
	const { api } = fakeApi(
		answers(
			(path) =>
				changepointsOf([
					rowOf(
						changepointOf(1, {
							status: path.includes("status=dismissed")
								? ChangepointStatus.Dismissed
								: ChangepointStatus.Active,
						}),
					),
				]),
			{
				...bootstrapOf({ edit: false }),
				active_changepoints: 1,
			},
		),
	);
	mount(api);

	await expect
		.element(page.getByText("Read only", { exact: true }))
		.toBeVisible();
	await expect.element(table()).toHaveTextContent(/v12/);
	expect(page.getByRole("button", { name: /Dismiss/ }).elements()).toEqual([]);

	await page.getByRole("radio", { name: "Dismissed" }).click();
	await expect.element(table()).toHaveTextContent(/Dismissed Sep 13/);
	expect(
		page.getByRole("button", { name: /Dismiss|Restore/ }).elements(),
	).toEqual([]);
});

// Kills a failed list drawn as an empty one, or with no way to ask again.
test("a list that did not load says so and asks again", async () => {
	let fail = true;
	const { api } = fakeApi(
		answers(() =>
			fail
				? Promise.reject(new ApiError(500, "server", "Server Error"))
				: changepointsOf([rowOf(changepointOf(1))]),
		),
	);
	mount(api);

	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Changepoints did not load");
	fail = false;
	await page.getByRole("button", { name: "Retry" }).click();
	await expect.element(dismiss()).toBeVisible();
});

// Kills a list the reader moved to before a change landed, left as it read
// before the change.
test("a change that lands after the reader moved to another status reads that status again", async () => {
	let land = () => {};
	let restored = false;
	const { api } = fakeApi(
		answers((path) =>
			path.includes("status=dismissed")
				? changepointsOf(
						[rowOf(changepointOf(1, { status: ChangepointStatus.Dismissed }))],
						{ active: 1 },
					)
				: changepointsOf(
						restored
							? [rowOf(changepointOf(1)), rowOf(changepointOf(2))]
							: [rowOf(changepointOf(2))],
					),
		),
		() =>
			new Promise((resolve) => {
				land = () => {
					restored = true;
					resolve({});
				};
			}),
	);
	mount(api, `${PROJECTS_PATH}/hashbrown/alerts/changepoints?status=dismissed`);

	await restore().click();
	await page.getByRole("radio", { name: "Active" }).click();
	await expect.element(heading()).toHaveTextContent("1 active");
	land();
	await expect.element(heading()).toHaveTextContent("2 active");
	await expect.poll(() => table().getByRole("row").elements().length).toBe(3);
});
