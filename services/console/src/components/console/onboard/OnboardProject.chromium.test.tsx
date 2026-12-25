import { AxiosError, AxiosHeaders, type AxiosResponse } from "axios";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { JsonNewProject, JsonProject } from "../../../types/bencher";
import OnboardProject from "./OnboardProject";

const { httpGet, httpPost, captureException } = vi.hoisted(() => ({
	httpGet: vi.fn(),
	httpPost: vi.fn(),
	captureException: vi.fn(),
}));

vi.mock("@sentry/astro", () => ({ captureException }));
vi.mock("bencher_valid", () => ({ new_slug: (name: string) => name }));
vi.mock("../../../util/http", () => ({
	httpGet,
	httpPost,
	httpPatch: vi.fn(),
}));
vi.mock("../../../util/valid", () => ({
	// Any value but undefined: the wasm has loaded.
	init_valid: async () => ({}),
	validPlanLevel: () => true,
	validResourceName: () => true,
}));
vi.mock("../../field/Field", () => ({ default: () => null }));
vi.mock("../../../util/auth", () => ({
	authUser: () => ({ uuid: "reader-uuid", slug: "reader", name: "Reader" }),
}));
vi.mock("../../../util/url", () => ({
	useSearchParams: () => [{}, () => {}],
}));

const PROJECTS = "/v0/organizations/acme/projects";

const conflict = () => {
	const config = { headers: new AxiosHeaders() };
	return new AxiosError("Conflict", undefined, config, undefined, {
		status: 409,
		config,
	} as AxiosResponse);
};

/**
 * An API whose organization has no project yet. It answers the first `tabs`
 * lists together, and a list leaves out a project whose creation is still in
 * flight, so each tab reads that there is none before any creates one. It
 * refuses a second project of the same name.
 */
const emptyOrganization = (tabs: number) => {
	const created: Pick<JsonProject, "name" | "slug">[] = [];
	const statuses: number[] = [];
	const names = new Set<string>();
	let lists = 0;
	let open = () => {};
	const opened = new Promise<void>((resolve) => {
		open = resolve;
	});
	httpGet.mockImplementation(async (path: string) => {
		expect(path).toBe(PROJECTS);
		const data = [...created];
		lists += 1;
		if (lists === tabs) {
			open();
		}
		await opened;
		return { data };
	});
	httpPost.mockImplementation(async (path: string, data: JsonNewProject) => {
		expect(path).toBe(PROJECTS);
		const taken = names.has(data.name);
		names.add(data.name);
		statuses.push(taken ? 409 : 201);
		// Longer than a lock takes to pass to the other tab, so a creation that
		// does not hold the lock is still in flight when that tab lists.
		await new Promise((resolve) => setTimeout(resolve, 100));
		if (taken) {
			throw conflict();
		}
		const project = { name: data.name, slug: "readers-project" };
		created.push(project);
		return { data: project };
	});
	return { created, statuses };
};

const disposers: (() => void)[] = [];
beforeEach(() => {
	localStorage.setItem(
		"BENCHER_ORGANIZATION",
		JSON.stringify({ uuid: "acme-uuid", name: "Acme", slug: "acme" }),
	);
});
afterEach(() => {
	for (const dispose of disposers.splice(0)) {
		dispose();
	}
	document.body.replaceChildren();
	localStorage.clear();
	vi.restoreAllMocks();
	vi.clearAllMocks();
});

const openTab = () => {
	const tab = document.createElement("div");
	document.body.append(tab);
	disposers.push(render(() => <OnboardProject />, tab));
	return tab;
};

const shownSlug = (tab: HTMLElement) =>
	tab.querySelector("pre .code")?.textContent;

// Kills a tab that creates the first project while another tab does, and one
// that shows no project when another browser, or a tab with no locks to wait
// on, created it first.
test.each([
	["with locks", [201]],
	["without locks", [201, 409]],
])(
	"2 tabs opened at once show the same first project, %s",
	async (locks, statuses) => {
		if (locks === "without locks") {
			vi.spyOn(navigator, "locks", "get").mockReturnValue(
				undefined as unknown as LockManager,
			);
		}
		const consoleError = vi.spyOn(console, "error");
		const api = emptyOrganization(2);
		const tabs = [openTab(), openTab()];

		await vi.waitFor(() =>
			expect(tabs.map(shownSlug)).toEqual([
				"readers-project",
				"readers-project",
			]),
		);
		expect(api.created).toHaveLength(1);
		expect(api.statuses).toEqual(statuses);
		expect(consoleError).not.toHaveBeenCalled();
		expect(captureException).not.toHaveBeenCalled();
	},
);
