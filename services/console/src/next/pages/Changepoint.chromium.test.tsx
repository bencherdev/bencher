import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "../plot/plot.css";
import "../report/report.css";
import "../dimensions/dimensions.css";
import "../thresholds/thresholds.css";
import "../alerts/alerts.css";
import { MemoryRouter, Route, createMemoryHistory } from "@solidjs/router";
import { type QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { Suspense } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, test } from "vitest";
import { page, userEvent } from "vitest/browser";
import {
	ChangepointStatus,
	type JsonConsoleChangepointDetail,
	type JsonConsoleProject,
} from "../../types/bencher";
import { uuid } from "../alert/testing";
import { type Api, ApiError, type Method } from "../api";
import { createQueryClient } from "../cache";
import {
	CONFIRMED,
	NAME,
	THRESHOLD,
	changepointOf,
	detailOf,
	rowOf,
} from "../changepoints/testing";
import { PROJECTS_PATH } from "../paths";
import { canvasOf, colorCenter, rowsOf, tokenRgb } from "../plot/pixels";
import { ProjectContext } from "../project";
import { consoleProjectQuery } from "../queries";
import { bootstrapOf } from "../settings/testing";
import Changepoint from "./Changepoint";

const DAY = 86_400_000;
const CHANGEPOINT = uuid(1);
const PATH = `${PROJECTS_PATH}/hashbrown/alerts/changepoints/${CHANGEPOINT}`;
const DETAIL = `/v0/console/projects/hashbrown/changepoints/${CHANGEPOINT}`;
const at = (ms: number) => new Date(ms).toISOString();

let dispose: (() => void) | undefined;

interface Sent {
	method: Method;
	path: string;
	body: unknown;
}

const fakeApi = (
	detail: () => JsonConsoleChangepointDetail | Promise<never>,
	change: (sent: Sent) => Promise<unknown> = async ({ body }) => body,
	bootstrap: JsonConsoleProject = {
		...bootstrapOf(),
		active_changepoints: 2,
	},
) => {
	const sent: Sent[] = [];
	const api: Api = {
		get: async <T,>(path: string) => ({
			data: (path === DETAIL
				? await detail()
				: path === "/v0/console/projects/hashbrown"
					? bootstrap
					: await new Promise<never>(() => {})) as T,
			headers: new Headers(),
		}),
		send: async <T,>(method: Method, path: string, body?: unknown) => {
			const each = { method, path, body };
			sent.push(each);
			return { data: (await change(each)) as T, headers: new Headers() };
		},
	};
	return { api, sent };
};

const mount = (api: Api, path = PATH) => {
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
						path="/:project/alerts/changepoints/:changepoint"
						component={Changepoint}
					/>
				</MemoryRouter>
			</QueryClientProvider>
		),
		root,
	);
	return client;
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
const facts = () => page.getByRole("region", { name: "The changepoint" });
const fact = (term: string) =>
	facts()
		.getByRole("term")
		.filter({ hasText: new RegExp(`^${term}$`) })
		.element().nextElementSibling?.textContent;
const history = () => page.getByRole("region", { name: "History" });
const status = () => document.querySelector(".rp-alerts")?.textContent;

// Kills a page that leaves out the line, the plot, the version, the means,
// the change, the p value, or the model, or names the model without a way to
// its threshold.
test("a changepoint's page shows its line, its plot, its means, its change, and its model", async () => {
	const { api } = fakeApi(() => detailOf(1));
	mount(api);

	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("blake3 input=64KiB simd=avx2 threads=1");
	await expect.element(page.getByRole("figure")).toBeVisible();
	await expect.element(facts()).toBeVisible();
	expect(status()).toBe("Active");
	expect(document.querySelector(".ph-sub")?.textContent).toBe(
		"Latency · main · ubuntu-latest",
	);
	expect(fact("Version")).toBe("v12 · 9c1f2e4");
	expect(fact("Before")).toBe("18.00 µs");
	expect(fact("After")).toBe("19.80 µs");
	expect(fact("Change")).toBe("↑ +10.0% worse");
	expect(fact("p value")).toBe("0.000012");
	const model = facts().getByRole("link", {
		name: "changepoint · upper_boundary 0.05 · max_sample_size 64 · significance 0.001 · confirmations 5, open the threshold",
	});
	await expect
		.element(model)
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/thresholds/${THRESHOLD}`,
		);
});

// Kills a history that leaves out when the changepoint was found or
// confirmed, how it ended, the steps it moved from, or the one it moved to,
// and a chain whose links lead anywhere but each changepoint's page.
test("a changepoint's history holds its scans' span, how it ended, and the chain of its moves", async () => {
	const older = rowOf(
		changepointOf(
			5,
			{
				status: ChangepointStatus.Withdrawn,
				modified: at(CONFIRMED - DAY),
			},
			{ number: 11, hash: "aaaaaa1" },
		),
		CONFIRMED - 2 * DAY,
	);
	const newer = rowOf(
		changepointOf(6, {}, { number: 13, hash: "bbbbbb2" }),
		CONFIRMED + DAY,
	);
	const { api } = fakeApi(() =>
		detailOf(1, {
			changepoint: rowOf(
				changepointOf(1, {
					status: ChangepointStatus.Withdrawn,
					modified: at(CONFIRMED + DAY),
				}),
			),
			supersedes: [older],
			superseded_by: newer,
		}),
	);
	mount(api);

	await expect.element(history()).toBeVisible();
	expect(
		history()
			.getByRole("listitem")
			.elements()
			.map((item) => item.textContent),
	).toEqual([
		"Moved to v13 · bbbbbb2 Sep 14",
		"Withdrawn Sep 14",
		"Confirmed Sep 13",
		"Found Sep 9",
		"Moved from v11 · aaaaaa1 Sep 12",
	]);
	await expect
		.element(history().getByRole("link", { name: "v13 · bbbbbb2" }))
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/alerts/changepoints/${uuid(6)}`,
		);
	await expect
		.element(history().getByRole("link", { name: "v11 · aaaaaa1" }))
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/alerts/changepoints/${uuid(5)}`,
		);
	expect(status()).toBe("Withdrawn Sep 14");
});

// Kills a Dismiss or a Restore sent anywhere but the changepoint's status, a
// page that does not show it at once, and a badge that does not follow.
test("Dismiss and Restore change the changepoint where it is shown", async () => {
	const { api, sent } = fakeApi(() => detailOf(1));
	const client = mount(api);

	await page
		.getByRole("button", { name: `Dismiss the changepoint on ${NAME}` })
		.click();
	await expect
		.element(
			page.getByRole("button", { name: `Restore the changepoint on ${NAME}` }),
		)
		.toBeVisible();
	expect(status()).toBe("Dismissed just now");
	expect(sent).toEqual([
		{
			method: "PATCH",
			path: `/v0/projects/hashbrown/changepoints/${CHANGEPOINT}`,
			body: { status: "dismissed" },
		},
	]);
	expect(badge(client)).toBe(1);

	await page
		.getByRole("button", { name: `Restore the changepoint on ${NAME}` })
		.click();
	await expect
		.element(
			page.getByRole("button", { name: `Dismiss the changepoint on ${NAME}` }),
		)
		.toBeVisible();
	expect(sent.at(-1)?.body).toEqual({ status: "active" });
	expect(badge(client)).toBe(2);
});

// Kills a refused change left on the page as if it went through.
test("a refused change puts the changepoint back and says so", async () => {
	const { api } = fakeApi(
		() => detailOf(1),
		() => Promise.reject(new ApiError(400, "client", "Bad Request")),
	);
	mount(api);

	await page
		.getByRole("button", { name: `Dismiss the changepoint on ${NAME}` })
		.click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("The changepoint did not change");
	expect(status()).toBe("Active");
});

// Kills a hand change offered on a changepoint that only the server changes.
test("a silenced changepoint says why and offers no change", async () => {
	const { api } = fakeApi(() =>
		detailOf(1, {
			changepoint: rowOf(
				changepointOf(1, { status: ChangepointStatus.Silenced }),
			),
		}),
	);
	mount(api);

	await expect.element(facts()).toBeVisible();
	expect(status()).toBe("Silenced: branch head replaced");
	expect(
		page.getByRole("button", { name: /changepoint on/ }).elements(),
	).toEqual([]);
});

// Kills a Dismiss or a Restore offered to a reader who may only read, and a
// page that does not say it is read only.
test("a reader who may only read changes nothing", async () => {
	for (const status of [
		ChangepointStatus.Active,
		ChangepointStatus.Dismissed,
	]) {
		const { api } = fakeApi(
			() => detailOf(1, { changepoint: rowOf(changepointOf(1, { status })) }),
			undefined,
			{ ...bootstrapOf({ edit: false }), active_changepoints: 1 },
		);
		mount(api);

		await expect.element(facts()).toBeVisible();
		await expect
			.element(page.getByText("Read only", { exact: true }))
			.toBeVisible();
		expect(
			page.getByRole("button", { name: /changepoint on/ }).elements(),
			status,
		).toEqual([]);
		dispose?.();
		dispose = undefined;
		document.body.replaceChildren();
	}
});

// Kills a history that leaves out a Restore after the confirming scan.
test("a changepoint restored after it was confirmed says so in its history", async () => {
	const { api } = fakeApi(() =>
		detailOf(1, {
			changepoint: rowOf(changepointOf(1, { modified: at(CONFIRMED + DAY) })),
		}),
	);
	mount(api);

	await expect.element(history()).toBeVisible();
	expect(
		history()
			.getByRole("listitem")
			.elements()
			.map((item) => item.textContent),
	).toEqual(["Restored Sep 14", "Confirmed Sep 13", "Found Sep 9"]);
	expect(status()).toBe("Active");
});

// Kills a link to no changepoint drawn as a load that never ends.
test("a changepoint that does not exist is not found", async () => {
	const { api } = fakeApi(() =>
		Promise.reject(new ApiError(404, "not_found", "Not Found")),
	);
	mount(api);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Changepoint not found");

	dispose?.();
	document.body.replaceChildren();
	mount(
		fakeApi(() => detailOf(1)).api,
		`${PROJECTS_PATH}/hashbrown/alerts/changepoints/nope`,
	);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Changepoint not found");
});

/** The page with its own changepoint marked on its line, at version 3, the plot's middle report. */
const ownGlyph = (): JsonConsoleChangepointDetail => {
	const detail = detailOf(1);
	return {
		...detail,
		perf: {
			...detail.perf,
			lines: detail.perf.lines.map((line) => ({
				...line,
				changepoints: [
					{
						uuid: CHANGEPOINT,
						version: 3,
						mean_before: 18_000,
						mean_after: 19_800,
						status: ChangepointStatus.Active,
					},
				],
			})),
		},
	};
};

/** The plot area's canvas and box, and the middle of its glyph in the step color, if one is drawn. */
const plotGlyph = async () => {
	const area = page.getByRole("group", { name: /lines?,/ });
	await expect.element(area).toBeVisible();
	const over = area.element() as HTMLElement;
	const canvas = canvasOf(over);
	const box = over.getBoundingClientRect();
	return {
		canvas,
		box,
		glyph: colorCenter(canvas, box, tokenRgb("--color-text-purple")),
	};
};

// Kills the page's own glyph linked to the page it is on, and a glyph or a
// pinned readout that keeps the status the page loaded with after a Dismiss.
test("a changepoint's own glyph links nowhere, and its glyph and readout follow a Dismiss", async () => {
	const { api } = fakeApi(ownGlyph);
	mount(api);

	await expect.poll(async () => (await plotGlyph()).glyph).toBeDefined();
	const { canvas, box, glyph } = await plotGlyph();
	const area = page.getByRole("group", { name: /^1 line,/ });
	(area.element() as HTMLElement).focus();
	await userEvent.keyboard("{Home}{ArrowRight}{ArrowRight}");
	const readout = page.getByRole("figure").getByRole("status");
	await expect.element(readout).toHaveTextContent("v3");
	await expect.element(readout).toHaveTextContent("Active");
	expect(
		readout.getByRole("link", { name: /^Changepoint: / }).elements(),
	).toEqual([]);
	// Right of the step mark, inside the glyph.
	const mutedRows = () =>
		rowsOf(
			canvas,
			(glyph?.x ?? 0) + 5,
			box.top,
			box.bottom,
			tokenRgb("--color-text-muted"),
		).length;
	expect(mutedRows()).toBe(0);

	await page
		.getByRole("button", { name: `Dismiss the changepoint on ${NAME}` })
		.click();
	await expect.poll(mutedRows).toBeGreaterThan(0);
	expect((await plotGlyph()).glyph).toBeUndefined();
	await expect.element(readout).toHaveTextContent("Dismissed");
});
