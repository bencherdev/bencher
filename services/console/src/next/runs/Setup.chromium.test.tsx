import "../public/public.css";
import { focusManager } from "@tanstack/solid-query";
import { afterEach, expect, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import type { Api } from "../api";
import { DEFAULT_SEARCH } from "../reports/search";
import { bootstrapOf, fakeApi, mount } from "../settings/testing";
import { batchKey, batchQuery } from "./query";
import Setup from "./Setup";
import { SAMPLE_V0, runCommandV0 } from "./setupV0";
import { POLL } from "./status";

let dispose: (() => void) | undefined;
afterEach(() => {
	dispose?.();
	dispose = undefined;
	focusManager.setFocused(undefined);
	vi.useRealTimers();
});

const CREATED = {
	uuid: "key-uuid",
	project: "p",
	name: "bencher run",
	creation: "2026-09-02T10:00:00Z",
	expiration: "2026-12-01T10:00:00Z",
	key: "bencher_run_secret",
};
const ACTIVE = ["console", "keys", "hashbrown", "active"];
const BATCH = { page: 1, perPage: 8 };
/** The card, polling the Runs list's first batch, which holds no run. */
const card = (api: Api) => (
	<Setup poll={() => batchQuery(api, "hashbrown", DEFAULT_SEARCH, BATCH)} />
);
const NO_RUNS: [unknown[], unknown] = [
	[...batchKey("hashbrown", DEFAULT_SEARCH, BATCH)],
	{ runs: [], total: 0, batch: BATCH },
];

// Kills a key made with another name or no expiry, a secret kept in the cache
// or shown with Create key still offered, and a Keys list left without the key.
test("Create key makes a key, shows it once with its export line, and lists it", async () => {
	const { api, sent } = fakeApi(async () => CREATED);
	const mounted = mount(() => card(api), {
		api,
		cached: [[ACTIVE, { keys: [], total: 0 }], NO_RUNS],
	});
	dispose = mounted.dispose;
	await userEvent.click(page.getByRole("button", { name: "Create key" }));
	await expect
		.element(page.getByRole("status", { name: "Your new project key" }))
		.toHaveTextContent("bencher_run_secret");
	await expect
		.element(page.getByText("export BENCHER_API_KEY=bencher_run_secret"))
		.toBeVisible();
	await expect
		.element(page.getByRole("button", { name: "Create key" }))
		.not.toBeInTheDocument();
	expect(sent).toEqual([
		{
			method: "POST",
			path: "/v0/projects/hashbrown/keys",
			body: { name: "bencher run", ttl: 90 * 24 * 60 * 60 },
		},
	]);
	expect(mounted.client.getQueryState(ACTIVE)?.isInvalidated).toBe(true);
	expect(
		JSON.stringify(
			mounted.client
				.getQueryCache()
				.getAll()
				.map(({ state }) => state.data),
		),
	).not.toContain("bencher_run_secret");
});

// Kills a refused key that says nothing or leaves Create key stuck.
test("a refused key says so and Create key stays", async () => {
	const { api } = fakeApi(async () => {
		throw new Error("refused");
	});
	dispose = mount(() => card(api), { api, cached: [NO_RUNS] }).dispose;
	await userEvent.click(page.getByRole("button", { name: "Create key" }));
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Bencher did not make the key");
	await expect
		.element(page.getByRole("button", { name: "Create key" }))
		.toBeEnabled();
});

// Kills Create key offered to a reader the API refuses it to.
test("a reader who is not a Maintainer gets the card without Create key", async () => {
	const { api } = fakeApi();
	dispose = mount(() => card(api), {
		api,
		bootstrap: bootstrapOf({ manage: false }),
		cached: [NO_RUNS],
	}).dispose;
	await expect
		.element(page.getByText("Read only", { exact: true }))
		.toBeVisible();
	await expect
		.element(page.getByRole("button", { name: "Create key" }))
		.not.toBeInTheDocument();
});

// Kills a version 0 project taught the version 1 sample and threshold flags,
// which it refuses, and one taught the version 0 card while it is on version 1.
test("each version gets its own sample and command", async () => {
	const { api } = fakeApi();
	const v0 = bootstrapOf();
	dispose = mount(() => card(api), {
		api,
		bootstrap: { ...v0, project: { ...v0.project, bmf_version: 0 } },
		cached: [NO_RUNS],
	}).dispose;
	await expect
		.element(page.getByText("Hashbrown · BMF v0 · no reports yet"))
		.toBeVisible();
	await expect.element(page.getByText(SAMPLE_V0)).toBeInTheDocument();
	await expect
		.element(page.getByText(runCommandV0("hashbrown", undefined)))
		.toBeInTheDocument();
	await expect
		.element(page.getByText("--threshold-metric", { exact: false }))
		.not.toBeInTheDocument();
	dispose();
	dispose = mount(() => card(api), { api, cached: [NO_RUNS] }).dispose;
	await expect
		.element(page.getByText("Hashbrown · BMF v1 · no reports yet"))
		.toBeVisible();
	await expect
		.element(page.getByText("--threshold-metric", { exact: false }))
		.toBeInTheDocument();
});

// Kills a card that never asks again for its first run, keeps asking while
// its tab is hidden, or stops for good once it was.
test("the card asks again while it shows, only while its tab is in view", async () => {
	vi.useFakeTimers({
		toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"],
	});
	let asked = 0;
	const { api } = fakeApi(undefined, async () => {
		asked += 1;
		return { data: { runs: [], total: 0 }, headers: new Headers() } as never;
	});
	dispose = mount(() => card(api), { api, cached: [NO_RUNS] }).dispose;
	await expect
		.element(page.getByRole("button", { name: "Create key" }))
		.toBeVisible();
	await vi.advanceTimersByTimeAsync(POLL);
	expect(asked).toBe(1);

	focusManager.setFocused(false);
	await vi.advanceTimersByTimeAsync(3 * POLL);
	expect(asked).toBe(1);
	focusManager.setFocused(true);
	await vi.advanceTimersByTimeAsync(POLL);
	expect(asked).toBe(2);
});
